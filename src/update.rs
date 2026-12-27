//! 自动更新：检查版本清单、下载发布包、SHA-256 校验、解包替换二进制并重启。
//!
//! 清单格式（由 scripts/build-release.sh 生成 dist/latest.json）：
//! ```json
//! {
//!   "version": "0.1.1",
//!   "published_at": "2026-12-24T00:00:00Z",
//!   "notes": "...",
//!   "platforms": {
//!     "x86_64": {"url": "https://.../NSGoGoGo-Home-0.1.1-linux-x86_64.tar.gz",
//!                "sha256": "...", "binary_path": "NSGoGoGo-Home-0.1.1-linux-x86_64/NSGoGoGo-Home"},
//!     "aarch64": { ... }
//!   }
//! }
//! ```

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::config::UpdateConfig;
use crate::home_settings::HomeSettings;
use crate::util::{hex_decode, sha256_hex, unix_ms};

const MANIFEST_MAX_BYTES: usize = 512 * 1024;
const PACKAGE_MAX_BYTES: usize = 128 * 1024 * 1024;
/// 官方 GitHub 清单访问失败时的备用清单（仓库 main 分支根目录随每次发布更新）。
const FALLBACK_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/latest.json";
/// 更新检查失败后的重试间隔（避免失败状态一直保留到 24 小时后的下一次定时检查）。
const FAILURE_RETRY_MS: u64 = 15 * 60 * 1000;
/// 本机常见代理软件的混合/SOCKS/HTTP 监听地址（仅在端口确实在监听时尝试）。
/// v2rayN 7.x 混合端口 10808 同时支持 HTTP CONNECT 与 SOCKS5；旧版 10808 SOCKS / 10809 HTTP；
/// Clash 系 7890 / 7897 为混合端口；1080 为通用 SOCKS。
const AUTO_LOCAL_PROXIES: &[(&str, u16)] = &[
    ("socks5h://127.0.0.1:10808", 10808),
    ("http://127.0.0.1:10808", 10808),
    ("http://127.0.0.1:10809", 10809),
    ("http://127.0.0.1:7890", 7890),
    ("http://127.0.0.1:7897", 7897),
    ("socks5h://127.0.0.1:1080", 1080),
];

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateStatus {
    pub enabled: bool,
    pub manifest_url: String,
    pub auto_install: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub last_check_ms: u64,
    pub last_error: Option<String>,
    pub checking: bool,
    pub applying: bool,
    pub release_notes: Option<String>,
    pub published_at: Option<String>,
    pub last_applied_version: Option<String>,
    pub restart_required: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    pub platforms: HashMap<String, Platform>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Platform {
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub binary_path: Option<String>,
    /// 更新包类型：`tar.gz`（Linux/OpenWrt 默认）或 `exe`（Windows 单文件）。
    #[serde(default)]
    pub kind: Option<String>,
}

/// Windows 启动器待应用的更新标记（位于 `data_dir/updates/pending.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingUpdate {
    pub version: String,
    pub staged_exe: String,
    pub sha256: String,
    #[serde(default)]
    pub created_ms: u64,
}

pub fn pending_update_path(data_dir: &Path) -> PathBuf {
    data_dir.join("updates").join("pending.json")
}

pub fn write_pending_update(data_dir: &Path, pending: &PendingUpdate) -> Result<(), String> {
    let path = pending_update_path(data_dir);
    let data = serde_json::to_vec_pretty(pending).map_err(|err| format!("编码更新标记失败: {err}"))?;
    crate::secure::write_atomic(&path, &data, 0o600)
        .map_err(|err| format!("写入更新标记失败: {err}"))
}

pub fn read_pending_update(data_dir: &Path) -> Option<PendingUpdate> {
    let path = pending_update_path(data_dir);
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_pending_update(data_dir: &Path) {
    let _ = std::fs::remove_file(pending_update_path(data_dir));
}

struct BusyGuard<'a>(&'a AtomicBool);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct UpdateManager {
    cfg: RwLock<UpdateConfig>,
    data_dir: PathBuf,
    settings_path: PathBuf,
    status: Mutex<UpdateStatus>,
    /// 默认客户端：遵循系统代理（Windows 下为 WinINET 系统代理）。
    client: reqwest::Client,
    /// 直连客户端：绕过系统代理，用于系统代理未启动/配置失效时回退。
    direct_client: reqwest::Client,
    busy: AtomicBool,
    wake: Notify,
    /// 主程序等待该通知后重新执行新二进制。
    pub restart: Notify,
}

impl UpdateManager {
    pub fn new(cfg: &UpdateConfig, data_dir: PathBuf, settings_path: PathBuf) -> Arc<Self> {
        let user_agent = format!("NSGoGoGo-Home/{}", env!("CARGO_PKG_VERSION"));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(user_agent.clone())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(user_agent)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mut cfg = cfg.clone();
        if cfg.manifest_url.trim().is_empty() {
            cfg.manifest_url = crate::config::DEFAULT_UPDATE_MANIFEST_URL.to_string();
        }
        let status = UpdateStatus {
            enabled: cfg.enabled,
            manifest_url: cfg.manifest_url.clone(),
            auto_install: cfg.auto_install,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            ..UpdateStatus::default()
        };
        Arc::new(Self {
            cfg: RwLock::new(cfg),
            data_dir,
            settings_path,
            status: Mutex::new(status),
            client,
            direct_client,
            busy: AtomicBool::new(false),
            wake: Notify::new(),
            restart: Notify::new(),
        })
    }

    pub fn config(&self) -> UpdateConfig {
        self.cfg
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 面板修改自动更新项后调用；清单地址变化时触发立即重新检查。
    pub fn set_config(&self, enabled: bool, manifest_url: &str, auto_install: bool) {
        let trimmed = manifest_url.trim();
        let url = if trimmed.is_empty() {
            crate::config::DEFAULT_UPDATE_MANIFEST_URL.to_string()
        } else {
            trimmed.to_string()
        };
        let changed_url;
        {
            let mut cfg = self
                .cfg
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            changed_url = cfg.manifest_url != url;
            cfg.enabled = enabled;
            cfg.manifest_url = url.clone();
            cfg.auto_install = auto_install;
        }
        {
            let mut st = self
                .status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            st.enabled = enabled;
            st.manifest_url = url;
            st.auto_install = auto_install;
            if changed_url {
                st.last_check_ms = 0;
                st.latest_version = None;
                st.has_update = false;
                st.last_error = None;
            }
        }
        self.wake.notify_one();
    }

    fn acquire(&self) -> Result<BusyGuard<'_>, String> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| BusyGuard(&self.busy))
            .map_err(|_| "已有更新检查/安装任务在运行，请稍后再试".to_string())
    }

    /// 手动或定时检查一次。
    pub async fn check_now(&self) -> Result<UpdateStatus, String> {
        let _guard = self.acquire()?;
        {
            let mut st = self.lock_status();
            st.checking = true;
            st.last_error = None;
        }
        let result = self.check_inner().await;
        {
            let mut st = self.lock_status();
            st.checking = false;
            if let Err(err) = &result {
                st.last_error = Some(err.clone());
            }
        }
        self.wake.notify_one();
        result.map(|_| self.snapshot())
    }

    async fn check_inner(&self) -> Result<(), String> {
        let cfg = self.config();
        let url = if cfg.manifest_url.trim().is_empty() {
            crate::config::DEFAULT_UPDATE_MANIFEST_URL.to_string()
        } else {
            cfg.manifest_url.trim().to_string()
        };
        let text = self.fetch_manifest(&url).await?;
        let manifest: Manifest =
            serde_json::from_str(&text).map_err(|err| format!("更新清单 JSON 无效: {err}"))?;
        let arch = current_arch();
        let _platform = pick_platform(&manifest, arch, crate::autostart::platform())?;
        let now = unix_ms();
        let current = env!("CARGO_PKG_VERSION");
        let has_update = version_is_newer(&manifest.version, current);
        {
            let mut st = self.lock_status();
            st.current_version = current.to_string();
            st.latest_version = Some(manifest.version.clone());
            st.has_update = has_update;
            st.release_notes = manifest.notes.clone();
            st.published_at = manifest.published_at.clone();
            st.last_check_ms = now;
            st.last_error = None;
        }
        Ok(())
    }

    /// 更新检查/下载使用的网络通道：系统代理 → 配置过的上游代理 → 本机在监听的常见代理端口 → 直连。
    /// 这样在系统代理关闭但 v2rayN/Clash 内核仍在运行时也能走本机代理访问 GitHub；代理端口只按当前
    /// 本机监听状态临时探测，不写死任何用户/地区信息。
    async fn network_clients(&self) -> Vec<(String, reqwest::Client)> {
        let user_agent = format!("NSGoGoGo-Home/{}", env!("CARGO_PKG_VERSION"));
        let mut out = vec![("系统代理".to_string(), self.client.clone())];
        let mut urls: Vec<String> = Vec::new();
        if let Ok(Some(settings)) = HomeSettings::load(&self.settings_path) {
            for upstream in settings.upstreams {
                let proxy = upstream.proxy.trim();
                if !proxy.is_empty() && !urls.iter().any(|u| u == proxy) {
                    urls.push(proxy.to_string());
                }
            }
        }
        let mut checked_ports: Vec<(u16, bool)> = Vec::new();
        for (url, port) in AUTO_LOCAL_PROXIES {
            let open = if let Some((_, open)) = checked_ports.iter().find(|(p, _)| p == port) {
                *open
            } else {
                let open = tokio::time::timeout(
                    Duration::from_millis(150),
                    tokio::net::TcpStream::connect(("127.0.0.1", *port)),
                )
                .await
                .is_ok_and(|result| result.is_ok());
                checked_ports.push((*port, open));
                open
            };
            if open && !urls.iter().any(|u| u == *url) {
                urls.push((*url).to_string());
            }
        }
        for url in urls {
            let Ok(proxy) = reqwest::Proxy::all(&url) else {
                continue;
            };
            let Ok(client) = reqwest::Client::builder()
                .proxy(proxy)
                .timeout(Duration::from_secs(30))
                .connect_timeout(Duration::from_secs(6))
                .redirect(reqwest::redirect::Policy::limited(5))
                .user_agent(user_agent.clone())
                .build()
            else {
                continue;
            };
            let label = if url.contains("127.0.0.1") {
                format!("本机代理 {url}")
            } else {
                format!("配置代理 {url}")
            };
            out.push((label, client));
        }
        out.push(("直连".to_string(), self.direct_client.clone()));
        out
    }

    async fn fetch_manifest_once(client: &reqwest::Client, url: &str) -> Result<String, String> {
        let response = client
            .get(url)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|err| format!("请求更新清单失败: {err}"))?;
        if !response.status().is_success() {
            return Err(format!("更新清单返回 HTTP {}", response.status()));
        }
        if response
            .content_length()
            .is_some_and(|len| len > MANIFEST_MAX_BYTES as u64)
        {
            return Err("更新清单文件过大".to_string());
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|err| format!("读取更新清单失败: {err}"))?;
        if bytes.len() > MANIFEST_MAX_BYTES {
            return Err("更新清单文件过大".to_string());
        }
        String::from_utf8(bytes.to_vec()).map_err(|err| format!("更新清单不是 UTF-8: {err}"))
    }

    /// 官方清单按系统代理/配置代理/本机代理/直连依次尝试，均失败再试仓库 main 的备用 raw 清单；
    /// 自定义清单只尝试给定 URL。
    async fn fetch_manifest(&self, url: &str) -> Result<String, String> {
        let candidates = manifest_candidates(url);
        let clients = self.network_clients().await;
        let mut errors: Vec<String> = Vec::new();
        for candidate in &candidates {
            let label = if candidate == url {
                "清单"
            } else {
                "备用清单"
            };
            for (mode, client) in &clients {
                match Self::fetch_manifest_once(client, candidate).await {
                    Ok(text) => {
                        if candidate != url || mode != "系统代理" {
                            tracing::warn!(
                                url = %candidate,
                                mode = %mode,
                                "更新清单通过备用通道获取"
                            );
                        }
                        return Ok(text);
                    }
                    Err(err) => errors.push(format!("{label}/{mode}: {err}")),
                }
            }
        }
        let detail = errors
            .last()
            .map(String::as_str)
            .unwrap_or("没有可用通道");
        Err(format!(
            "无法连接更新服务器（GitHub），请检查网络或确认代理软件已启动（已尝试系统代理、本机代理、直连与备用清单）。详情：{detail}"
        ))
    }

    /// 一次下载尝试；返回 Err((retryable, message))，校验失败/包过大不重试。
    async fn download_package_once(
        client: &reqwest::Client,
        url: &str,
        expected_sha: &str,
    ) -> std::result::Result<Vec<u8>, (bool, String)> {
        let response = client
            .get(url)
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .map_err(|err| (true, format!("下载更新包失败: {err}")))?;
        if !response.status().is_success() {
            return Err((
                true,
                format!("下载更新包返回 HTTP {}", response.status()),
            ));
        }
        if response
            .content_length()
            .is_some_and(|len| len > PACKAGE_MAX_BYTES as u64)
        {
            return Err((false, "更新包过大".to_string()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|err| (true, format!("读取更新包失败: {err}")))?;
        if bytes.len() > PACKAGE_MAX_BYTES {
            return Err((false, "更新包过大".to_string()));
        }
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(expected_sha.trim()) {
            return Err((
                false,
                format!(
                    "更新包 SHA-256 校验失败（期望 {}，实际 {actual}）",
                    expected_sha.trim()
                ),
            ));
        }
        Ok(bytes.to_vec())
    }

    async fn download_package(&self, url: &str, expected_sha: &str) -> Result<Vec<u8>, String> {
        let mut last_error = String::from("没有可用通道");
        for (mode, client) in self.network_clients().await {
            match Self::download_package_once(&client, url, expected_sha).await {
                Ok(bytes) => return Ok(bytes),
                Err((false, err)) => return Err(err),
                Err((true, err)) => {
                    tracing::warn!(mode = %mode, error = %err, "下载更新包失败，尝试下一通道");
                    last_error = format!("{mode}: {err}");
                }
            }
        }
        Err(format!(
            "下载更新包失败（已尝试系统代理、配置/本机代理与直连）：{last_error}"
        ))
    }

    pub async fn apply_now(self: &Arc<Self>) -> Result<(UpdateStatus, bool), String> {
        let _guard = self.acquire()?;
        {
            let mut st = self.lock_status();
            st.applying = true;
            st.last_error = None;
        }
        let result = self.apply_inner().await;
        {
            let mut st = self.lock_status();
            st.applying = false;
            if let Err(err) = &result {
                st.last_error = Some(err.clone());
            }
        }
        self.wake.notify_one();
        result
    }

    async fn apply_inner(self: &Arc<Self>) -> Result<(UpdateStatus, bool), String> {
        if !self.snapshot().has_update {
            self.check_inner().await?;
        }
        let cfg = self.config();
        let status = self.snapshot();
        if !status.has_update {
            return Ok((status, false));
        }
        let url = if cfg.manifest_url.trim().is_empty() {
            crate::config::DEFAULT_UPDATE_MANIFEST_URL.to_string()
        } else {
            cfg.manifest_url.trim().to_string()
        };
        let text = self.fetch_manifest(&url).await?;
        let manifest: Manifest =
            serde_json::from_str(&text).map_err(|err| format!("更新清单 JSON 无效: {err}"))?;
        if !version_is_newer(&manifest.version, env!("CARGO_PKG_VERSION")) {
            let mut st = self.lock_status();
            st.has_update = false;
            st.latest_version = Some(manifest.version);
            return Ok((st.clone(), false));
        }
        let platform = pick_platform(&manifest, current_arch(), crate::autostart::platform())?;
        let package = self
            .download_package(&platform.url, &platform.sha256)
            .await?;
        let version = manifest.version.clone();
        let expected_sha = sha256_hex(&package);
        let kind = platform
            .kind
            .as_deref()
            .unwrap_or(if cfg!(windows) { "exe" } else { "tar.gz" });
        // Windows 版只能使用 exe 包；不允许在 Windows 上走 tar 解包路径（避免任何控制台子进程）。
        if cfg!(windows) && kind != "exe" {
            return Err("Windows 版仅支持 exe 格式的更新包".to_string());
        }
        if kind == "exe" {
            if !cfg!(windows) {
                return Err("该更新包是 Windows 可执行文件，当前平台无法安装".to_string());
            }
            let work_dir = self.data_dir.join("updates");
            let stage_version = version.clone();
            let stage_sha = expected_sha.clone();
            let staged = tokio::task::spawn_blocking(move || {
                stage_executable_update(
                    &package,
                    &stage_version,
                    &stage_sha,
                    &work_dir,
                )
            })
            .await
            .map_err(|err| format!("更新暂存任务异常: {err}"))??;
            write_pending_update(
                &self.data_dir,
                &PendingUpdate {
                    version: version.clone(),
                    staged_exe: staged.to_string_lossy().into_owned(),
                    sha256: expected_sha.clone(),
                    created_ms: unix_ms(),
                },
            )?;
            {
                let mut st = self.lock_status();
                st.last_applied_version = Some(version.clone());
                st.has_update = false;
                st.latest_version = Some(version.clone());
                st.last_check_ms = unix_ms();
                st.release_notes = manifest.notes.clone();
                st.restart_required = true;
            }
            if cfg.restart {
                let manager = self.clone();
                tokio::spawn(async move {
                    // 给 HTTP 响应留出发送时间，再由启动器应用更新并重启。
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    manager.restart.notify_one();
                });
            }
            return Ok((self.snapshot(), true));
        }
        let binary_rel = platform.binary_path.clone();
        let target = match cfg.binary_path.clone() {
            Some(path) => path,
            None => {
                std::env::current_exe().map_err(|err| format!("无法定位当前可执行文件: {err}"))?
            }
        };
        let target_cmp = same_file_target(&target);
        let self_exe = std::env::current_exe().ok();
        let is_self = self_exe
            .as_ref()
            .is_some_and(|exe| same_file_target(exe) == target_cmp);
        let work_dir = self.data_dir.join("updates");
        let target_for_install = target.clone();
        tokio::task::spawn_blocking(move || {
            install_package_bytes(
                &package,
                &expected_sha,
                binary_rel.as_deref(),
                &target_for_install,
                &work_dir,
            )
        })
        .await
        .map_err(|err| format!("更新安装任务异常: {err}"))??;
        {
            let mut st = self.lock_status();
            st.last_applied_version = Some(version.clone());
            st.has_update = false;
            st.latest_version = Some(version.clone());
            st.last_check_ms = unix_ms();
            st.release_notes = manifest.notes.clone();
            if is_self {
                st.restart_required = true;
            }
        }
        if is_self && cfg.restart {
            let manager = self.clone();
            tokio::spawn(async move {
                // 给 HTTP 响应留出发送时间，再通知主程序 re-exec。
                tokio::time::sleep(Duration::from_millis(900)).await;
                manager.restart.notify_one();
            });
        }
        Ok((self.snapshot(), true))
    }

    fn lock_status(&self) -> std::sync::MutexGuard<'_, UpdateStatus> {
        self.status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 后台定时检查；发现新版本且开启自动安装时自动替换并重启。
    pub fn spawn_scheduler(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let manager = self.clone();
        tokio::spawn(async move {
            loop {
                let cfg = manager.config();
                let status = manager.snapshot();
                let base_interval_ms = cfg.interval_hours.max(1).saturating_mul(3_600_000);
                let interval_ms = if status.last_error.is_some() {
                    base_interval_ms.min(FAILURE_RETRY_MS)
                } else {
                    base_interval_ms
                };
                let due = cfg.enabled
                    && !cfg.manifest_url.trim().is_empty()
                    && (status.last_check_ms == 0
                        || unix_ms().saturating_sub(status.last_check_ms) >= interval_ms);
                if due {
                    match manager.check_now().await {
                        Ok(st) if st.has_update && manager.config().auto_install => {
                            if let Err(err) = manager.apply_now().await {
                                tracing::warn!(%err, "自动更新安装失败");
                                manager.lock_status().last_error = Some(err);
                            } else {
                                tracing::info!(
                                    version = ?st.latest_version,
                                    "自动更新已安装，准备重启"
                                );
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            // 失败也记录检查时间，避免每 30 秒重复请求。
                            let mut st = manager.lock_status();
                            st.last_check_ms = unix_ms();
                            st.last_error = Some(err);
                        }
                    }
                }
                let sleep = tokio::time::sleep(Duration::from_secs(30));
                tokio::pin!(sleep);
                tokio::select! {
                    _ = &mut sleep => {}
                    _ = manager.wake.notified() => {}
                }
            }
        })
    }
}

fn manifest_candidates(url: &str) -> Vec<String> {
    let trimmed = url.trim();
    let mut out = vec![trimmed.to_string()];
    if trimmed == crate::config::DEFAULT_UPDATE_MANIFEST_URL {
        out.push(FALLBACK_MANIFEST_URL.to_string());
    }
    out
}

pub fn current_arch() -> &'static str {
    #[cfg(target_arch = "arm")]
    {
        // OpenWrt/嵌入式 armv7（arm_cortex-a7 等）统一使用 armv7 键。
        "armv7"
    }
    #[cfg(target_arch = "mips")]
    {
        if cfg!(target_endian = "little") {
            "mipsel"
        } else {
            "mips"
        }
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "mips")))]
    {
        std::env::consts::ARCH
    }
}

fn pick_platform<'a>(
    manifest: &'a Manifest,
    arch: &str,
    os: &str,
) -> Result<&'a Platform, String> {
    let aliases: &[&str] = match arch {
        "x86_64" => &["x86_64", "amd64", "x64"],
        "aarch64" => &["aarch64", "arm64"],
        "armv7" => &["armv7", "armv7l", "arm_cortex-a7_neon-vfpv4"],
        "mipsel" => &["mipsel", "mipsel_24kc"],
        _ => &[],
    };
    let mut keys: Vec<String> = Vec::new();
    match os {
        "windows" => {
            keys.push(format!("windows-{arch}"));
            keys.push(format!("{arch}-windows"));
            for alias in aliases {
                keys.push(format!("windows-{alias}"));
            }
        }
        "openwrt" => {
            keys.push(format!("openwrt-{arch}"));
            keys.push(arch.to_string());
            keys.extend(aliases.iter().map(|alias| alias.to_string()));
        }
        _ => {
            keys.push(format!("linux-{arch}"));
            keys.push(format!("linux-{arch}-musl"));
            keys.push(arch.to_string());
            keys.extend(aliases.iter().map(|alias| alias.to_string()));
        }
    }
    for key in keys {
        if let Some(platform) = manifest.platforms.get(&key) {
            validate_platform(platform)?;
            return Ok(platform);
        }
    }
    Err(format!(
        "更新清单不包含当前平台 {os}/{arch} 的发布包"
    ))
}

fn validate_platform(platform: &Platform) -> Result<(), String> {
    let parsed: reqwest::Url = platform
        .url
        .parse()
        .map_err(|_| "更新包 URL 无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("更新包 URL 必须是 http(s):// 地址".to_string());
    }
    let sha = platform.sha256.trim();
    if sha.len() != 64 || hex_decode(sha).is_none() {
        return Err("更新包 sha256 不是 64 位十六进制".to_string());
    }
    if let Some(kind) = &platform.kind
        && !matches!(kind.as_str(), "tar.gz" | "exe")
    {
        return Err("更新包 kind 只能是 tar.gz 或 exe".to_string());
    }
    if let Some(rel) = &platform.binary_path {
        validate_relative_path(rel)?;
    }
    Ok(())
}

fn validate_relative_path(rel: &str) -> Result<(), String> {
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err("binary_path 不能是绝对路径".to_string());
    }
    for component in path.components() {
        if matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err("binary_path 不能包含 .. 或根目录".to_string());
        }
    }
    Ok(())
}

/// 比较版本号（忽略前缀 v 与非数字后缀）；仅当 latest 比 current 新时返回 true。
pub fn version_is_newer(latest: &str, current: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let mut a = parse(latest);
    let mut b = parse(current);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

fn same_file_target(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 校验并安装更新包字节流（同步，供后台阻塞任务和单测使用）。
pub fn install_package_bytes(
    package: &[u8],
    expected_sha: &str,
    binary_path: Option<&str>,
    target: &Path,
    work_root: &Path,
) -> Result<(), String> {
    let actual = sha256_hex(package);
    if !actual.eq_ignore_ascii_case(expected_sha.trim()) {
        return Err("更新包 SHA-256 校验失败".to_string());
    }
    if package.len() > PACKAGE_MAX_BYTES {
        return Err("更新包过大".to_string());
    }
    std::fs::create_dir_all(work_root).map_err(|err| format!("创建更新目录失败: {err}"))?;
    let work = work_root.join(format!("apply-{}-{}", env!("CARGO_PKG_VERSION"), unix_ms()));
    let extract = work.join("extract");
    std::fs::create_dir_all(&extract).map_err(|err| format!("创建解包目录失败: {err}"))?;
    let archive = work.join("package.tar.gz");
    std::fs::write(&archive, package).map_err(|err| format!("写入更新包失败: {err}"))?;
    let result = (|| -> Result<(), String> {
        let output = std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&extract)
            .output()
            .map_err(|err| format!("调用 tar 解包失败: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "解包更新包失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let binary = match binary_path {
            Some(rel) => {
                validate_relative_path(rel)?;
                extract.join(rel)
            }
            None => find_binary(&extract)?,
        };
        let meta =
            std::fs::metadata(&binary).map_err(|err| format!("更新包中未找到可执行文件: {err}"))?;
        if !meta.is_file() {
            return Err("更新包中的二进制不是普通文件".to_string());
        }
        let bytes = std::fs::read(&binary).map_err(|err| format!("读取新二进制失败: {err}"))?;
        if bytes.is_empty() {
            return Err("更新包中的二进制为空".to_string());
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|err| format!("创建目标目录失败: {err}"))?;
        let file_name = target
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "目标可执行文件名无效".to_string())?;
        let new_path = parent.join(format!("{file_name}.new-{}", std::process::id()));
        crate::secure::write_atomic(&new_path, &bytes, 0o755)
            .map_err(|err| format!("写入新二进制失败: {err}"))?;
        if target.exists() {
            let backup = parent.join(format!("{file_name}.previous"));
            let _ = std::fs::copy(target, backup);
        }
        crate::secure::replace_file(&new_path, target).map_err(|err| {
            let _ = std::fs::remove_file(&new_path);
            format!("替换可执行文件失败（需要写权限）: {err}")
        })?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// 校验并暂存 Windows 单文件更新包（写入 data_dir/updates/NSGoGoGo-Home-<ver>.exe）。
fn stage_executable_update(
    package: &[u8],
    version: &str,
    expected_sha: &str,
    work_root: &Path,
) -> Result<PathBuf, String> {
    let actual = sha256_hex(package);
    if !actual.eq_ignore_ascii_case(expected_sha.trim()) {
        return Err("更新包 SHA-256 校验失败".to_string());
    }
    if package.len() > PACKAGE_MAX_BYTES || package.len() < 0x40 {
        return Err("Windows 更新包大小无效".to_string());
    }
    if &package[..2] != b"MZ" {
        return Err("Windows 更新包不是有效的 PE 可执行文件".to_string());
    }
    let pe_offset = u32::from_le_bytes([package[0x3c], package[0x3d], package[0x3e], package[0x3f]]) as usize;
    if pe_offset + 4 > package.len() || &package[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return Err("Windows 更新包 PE 头无效".to_string());
    }
    std::fs::create_dir_all(work_root).map_err(|err| format!("创建更新目录失败: {err}"))?;
    let safe_version: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let staged = work_root.join(format!("NSGoGoGo-Home-{safe_version}.exe"));
    crate::secure::write_atomic(&staged, package, 0o755)
        .map_err(|err| format!("写入暂存可执行文件失败: {err}"))?;
    let _ = actual;
    Ok(staged)
}

fn find_binary(root: &Path) -> Result<PathBuf, String> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 {
            continue;
        }
        let entries = std::fs::read_dir(&dir).map_err(|err| format!("遍历解包目录失败: {err}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "NSGoGoGo-Home" || name.starts_with("NSGoGoGo-Home-"))
            {
                return Ok(path);
            }
        }
    }
    Err("更新包中未找到 NSGoGoGo-Home 可执行文件".to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn manifest_candidates_adds_raw_fallback_only_for_official_url() {
        let official = manifest_candidates(crate::config::DEFAULT_UPDATE_MANIFEST_URL);
        assert_eq!(official.len(), 2);
        assert_eq!(official[1], FALLBACK_MANIFEST_URL);
        let custom = manifest_candidates("https://example.com/latest.json");
        assert_eq!(custom, vec!["https://example.com/latest.json".to_string()]);
    }

    use super::*;

    #[test]
    fn version_comparison() {
        assert!(version_is_newer("0.1.1", "0.1.0"));
        assert!(version_is_newer("0.2.0", "0.1.9"));
        assert!(!version_is_newer("0.1.0", "0.1.0"));
        assert!(!version_is_newer("0.1.0", "0.1.1"));
        assert!(version_is_newer("v1.0.0", "0.9.9"));
        assert!(version_is_newer("1.0.1", "1.0"));
        assert!(!version_is_newer("1.0.0-beta", "1.0.0"));
        assert!(!version_is_newer("1.0", "1.0.0"));
    }

    #[test]
    fn manifest_selects_platform_and_rejects_bad_sha() {
        let manifest: Manifest = serde_json::from_str(
            r#"{
              "version": "0.2.0",
              "platforms": {
                "x86_64": {"url":"https://example.com/a.tar.gz","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                "aarch64": {"url":"https://example.com/b.tar.gz","sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "windows-x86_64": {"url":"https://example.com/a.exe","sha256":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","kind":"exe"}
              }
            }"#,
        )
        .unwrap();
        assert!(
            pick_platform(&manifest, "x86_64", "linux")
                .unwrap()
                .url
                .contains("/a.tar.gz")
        );
        assert!(
            pick_platform(&manifest, "aarch64", "linux")
                .unwrap()
                .url
                .contains("/b.tar.gz")
        );
        assert!(
            pick_platform(&manifest, "x86_64", "windows")
                .unwrap()
                .url
                .contains("/a.exe")
        );
        assert!(pick_platform(&manifest, "aarch64", "windows").is_err());

        let bad: Manifest = serde_json::from_str(
            r#"{"version":"0.2.0","platforms":{"x86_64":{"url":"ftp://x/a","sha256":"zz"}}}"#,
        )
        .unwrap();
        assert!(pick_platform(&bad, "x86_64", "linux").is_err());
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nsgg-home-update-{tag}-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn installs_verified_package_and_replaces_target() {
        let dir = temp_dir("install");
        let stage = dir.join("stage/NSGoGoGo-Home-9.9.9-linux-x86_64");
        std::fs::create_dir_all(&stage).unwrap();
        let fake_bin = b"#!/bin/sh\necho new-version\n";
        std::fs::write(stage.join("NSGoGoGo-Home"), fake_bin).unwrap();
        let archive = dir.join("pkg.tar.gz");
        let status = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(dir.join("stage"))
            .arg("NSGoGoGo-Home-9.9.9-linux-x86_64")
            .status()
            .unwrap();
        assert!(status.success());
        let package = std::fs::read(&archive).unwrap();
        let sha = sha256_hex(&package);
        let target = dir.join("bin/NSGoGoGo-Home");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old").unwrap();

        // 错误 sha 必须拒绝且保留旧文件
        assert!(
            install_package_bytes(&package, &"0".repeat(64), None, &target, &dir.join("work"))
                .is_err()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        install_package_bytes(
            &package,
            &sha,
            Some("NSGoGoGo-Home-9.9.9-linux-x86_64/NSGoGoGo-Home"),
            &target,
            &dir.join("work"),
        )
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), fake_bin);
        assert_eq!(
            std::fs::read(dir.join("bin/NSGoGoGo-Home.previous")).unwrap(),
            b"old"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn install_auto_discovers_binary_and_rejects_traversal() {
        let dir = temp_dir("discover");
        let stage = dir.join("stage/NSGoGoGo-Home-1.0.0-linux-aarch64");
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("NSGoGoGo-Home"), b"binary").unwrap();
        let archive = dir.join("pkg.tar.gz");
        assert!(
            std::process::Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(dir.join("stage"))
                .arg("NSGoGoGo-Home-1.0.0-linux-aarch64")
                .status()
                .unwrap()
                .success()
        );
        let package = std::fs::read(&archive).unwrap();
        let sha = sha256_hex(&package);
        let target = dir.join("target/NSGoGoGo-Home");
        assert!(
            install_package_bytes(
                &package,
                &sha,
                Some("../escape"),
                &target,
                &dir.join("work")
            )
            .is_err()
        );
        install_package_bytes(&package, &sha, None, &target, &dir.join("work")).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"binary");
        std::fs::remove_dir_all(&dir).ok();
    }
    #[tokio::test]
    async fn network_clients_include_configured_upstream_proxy_between_system_and_direct() {
        let dir = temp_dir("proxy_clients");
        let settings_path = dir.join("home-settings.json");
        let mut settings = HomeSettings::default();
        settings.upstreams[0].proxy = "socks5h://127.0.0.1:12345".to_string();
        settings.save(&settings_path).unwrap();
        let cfg = UpdateConfig::default();
        let manager = UpdateManager::new(&cfg, dir.clone(), settings_path);
        let clients = manager.network_clients().await;
        let labels: Vec<&str> = clients.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels.first().copied(), Some("系统代理"));
        assert_eq!(labels.last().copied(), Some("直连"));
        assert!(labels.iter().any(|label| label.contains("socks5h://127.0.0.1:12345")), "{labels:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

}

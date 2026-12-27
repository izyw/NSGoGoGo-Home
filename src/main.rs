#![recursion_limit = "256"]
#![allow(dead_code)]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod acl;
mod acme;
#[cfg(any(test, feature = "alloc-probe"))]
mod alloc_probe;
mod auth;
mod autostart;
mod cache;
#[cfg(all(test, feature = "alloc-probe"))]
mod cache_bench;
mod cert;
mod config;
mod dashboard;
mod diagnostics;
mod ecs;
mod experience;
mod fastpath;
mod gateway;
mod health;
mod home_dns;
mod home_panel;
mod logbuf;
mod browser_dns;
mod netcheck;
mod home_settings;
mod hosts;
mod local_forward;
mod metrics;
mod panel;
mod privacy;
mod querylog;
mod querytrace;
mod quic;
mod resolver;
mod router;
mod secure;
mod server;
mod tunnel;
mod tunnel_quic;
mod update;
mod upstream;
mod util;
mod views;
#[cfg(windows)]
mod windows_app;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
#[cfg(unix)]
use anyhow::bail;
use arc_swap::ArcSwap;
use clap::Parser;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::auth::AdminStore;
use crate::cache::DnsCache;
use crate::config::Config;
use crate::ecs::EcsSettings;
use crate::health::RuntimeStatus;
use crate::home_panel::{HomeInfo, HomePanelState, LoginGuard, SessionStore, StatsCollector};
use crate::home_settings::HomeSettings;
use crate::hosts::LocalHosts;
use crate::local_forward::LocalForward;
use crate::metrics::Metrics;
use crate::querylog::QueryLog;
use crate::resolver::Resolver;
use crate::router::Router;
use crate::update::UpdateManager;
use crate::upstream::UpstreamPool;
use crate::views::ViewsRuntime;

// 高并发下 musl 默认分配器的全局锁竞争明显；mimalloc 线程本地缓存可显著降低
// 多核缓存命中路径的 malloc/free 热点（静态链接、无额外运行时依赖）。
#[cfg(not(feature = "alloc-probe"))]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(feature = "alloc-probe")]
#[global_allocator]
static GLOBAL_ALLOC: alloc_probe::CountingAlloc = alloc_probe::CountingAlloc;

#[derive(Parser, Debug, Clone)]
#[command(
    name = "NSGoGoGo-Home",
    version,
    about = "NSGoGoGo Home — 家庭/小型局域网加密 DNS 转发网关（53 入口 + DoH/DoH3/DoT/DoQ 上游 + 管理面板）"
)]
pub(crate) struct Cli {
    /// 配置文件路径（Linux 默认 /etc/nsgogogo-home/config.toml；Windows 默认 %LOCALAPPDATA%\\NSGoGoGo Home\\config.toml）
    #[arg(short, long)]
    pub(crate) config: Option<PathBuf>,

    /// 只校验配置并打印启动摘要，不启动服务
    #[arg(long)]
    pub(crate) check: bool,

    /// 内部使用：Windows 后台服务子进程（由小型启动窗口拉起）
    #[arg(long, hide = true)]
    pub(crate) server: bool,

    /// 内部使用：由启动器管理生命周期（标准输入关闭时优雅退出）
    #[arg(long, hide = true)]
    pub(crate) managed: bool,

    /// 内部使用：登录自启时直接隐藏到托盘（不显示启动窗口）
    #[arg(long, hide = true)]
    pub(crate) hidden: bool,

    /// 内部使用（Windows）：开机前置后台服务监管模式（无窗口、由计划任务启动）
    #[arg(long, hide = true)]
    pub(crate) service: bool,

    /// Windows：注册开机前置后台服务计划任务（需管理员）
    #[arg(long, hide = true)]
    pub(crate) install_service: bool,

    /// Windows：删除开机前置后台服务计划任务（需管理员）
    #[arg(long, hide = true)]
    pub(crate) uninstall_service: bool,
}

#[cfg(not(windows))]
#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    server_main(cli).await
}

#[cfg(windows)]
fn main() {
    let cli = Cli::parse();
    std::process::exit(crate::windows_app::entry(cli));
}

pub(crate) async fn server_main(cli: Cli) -> Result<()> {
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // 与 NSGoGoGo 相同：避免 hickory 在 info 级别输出完整查询名。
    for directive in [
        "hickory_server=error",
        "hickory_net=error",
        "hickory_proto=error",
    ] {
        if let Ok(directive) = directive.parse() {
            filter = filter.add_directive(directive);
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(false)
        .with_writer(|| crate::logbuf::LogWriter)
        .init();

    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    #[cfg(windows)]
    if cli.managed {
        std::thread::Builder::new()
            .name("nsgg-stdin-watch".to_string())
            .spawn(|| {
                use std::io::Read;
                let mut buf = [0u8; 1];
                let _ = std::io::stdin().read(&mut buf);
                request_shutdown();
            })
            .ok();
    }

    let config_path = cli
        .config
        .clone()
        .unwrap_or_else(crate::config::default_config_path);
    let mut cfg = Config::load(&config_path)?;
    let settings_path = home_settings::settings_path(&cfg);

    if cli.check {
        print_check_summary(&cfg, &config_path, &settings_path);
        return Ok(());
    }

    prepare_dirs(&cfg.home.data_dir)?;

    // 首次启动：把 config.toml 的上游（或内置默认）固化为面板可编辑的 home-settings.json。
    let settings = HomeSettings::load_or_from_config(&settings_path, &cfg)?;
    if !settings_path.exists() {
        settings
            .save(&settings_path)
            .with_context(|| format!("写入默认 Home 设置失败: {}", settings_path.display()))?;
        info!(path = %settings_path.display(), "已生成面板可编辑设置文件");
        settings
            .apply(&mut cfg)
            .map_err(|err| anyhow::anyhow!("应用默认 Home 设置失败: {err}"))?;
    }

    // Windows 默认 listen=0.0.0.0 常被系统 ICS（SharedAccess，0.0.0.0:53）占用；
    // 自动回退到仅本机 127.0.0.1（同时监听 [::1]）并写回配置，避免普通用户首次启动直接失败。
    #[cfg(windows)]
    ensure_windows_dns_bindable(&mut cfg, &config_path).await?;

    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("NSGoGoGo-Home"));
    let admin = Arc::new(AdminStore::load_or_create(
        cfg.home.data_dir.join("admin.json"),
    )?);
    let update = UpdateManager::new(
        &cfg.update,
        cfg.home.data_dir.clone(),
        crate::home_settings::settings_path(&cfg),
    );

    let ecs = EcsSettings::from_config(&cfg.ecs)?;
    let performance = cfg.performance.clone();
    let fastest_ip = cfg.fastest_ip.clone();
    let initial_pool = UpstreamPool::new(&cfg.upstreams, &cfg.groups, ecs.clone(), &performance)?;
    let foreign_available = initial_pool.has_foreign() || cfg.group_available("foreign");
    let upstream_names = initial_pool.names();
    let pool = Arc::new(ArcSwap::from_pointee(initial_pool));
    let (router, access, hosts, local_forward, views) =
        dynamic_from_config(&cfg, foreign_available)?;
    let domestic_count = router.len();
    let overrides_count = router.override_count();
    let hosts_count = hosts.len();
    let local_forward_active = local_forward.is_active();
    let views_count = views.len();
    let runtime_status = RuntimeStatus::new(domestic_count, overrides_count, hosts_count);
    info!(
        domestic_domains = domestic_count,
        router_overrides = overrides_count,
        local_hosts = hosts_count,
        local_forward = local_forward_active,
        views = views_count,
        foreign_available,
        upstreams = ?upstream_names,
        "routing rules loaded"
    );

    let started = Instant::now();
    // 乐观缓存默认关闭：关闭时有效 stale 窗口为 0（过期即清除/回源），
    // 开启后才使用 stale_secs（默认 12h）与 stale_reply_ttl_secs（默认 10s）。
    let effective_stale_secs = if cfg.cache.optimistic {
        cfg.cache.stale_secs
    } else {
        0
    };
    let cache = DnsCache::new(
        cfg.cache.max_entries,
        cfg.cache.min_ttl_secs,
        cfg.cache.max_ttl_secs,
        effective_stale_secs,
    )
    .with_detailed_metrics(cfg.cache.detailed_metrics)
    .with_max_bytes(cfg.cache.max_bytes)
    .with_stale_reply_ttl(cfg.cache.stale_reply_ttl_secs)
    .with_servfail_cache(performance.servfail_cache_secs)
    .with_persist(cfg.cache.persist_path.clone());
    if cache.persist_path().is_some() {
        match cache.persist_load() {
            Ok(loaded) if loaded > 0 => info!(loaded, "cache snapshot loaded"),
            Ok(_) => {}
            Err(err) => warn!(%err, "加载缓存快照失败，使用空缓存启动"),
        }
    }
    let metrics = Arc::new(Metrics::default());
    let query_log = if cfg.query_log.enabled {
        let log = QueryLog::new(&cfg.query_log);
        info!(
            max_entries = log.max_entries(),
            geo_enabled = log.geo_enabled(),
            "in-memory query log enabled (not persisted)"
        );
        Some(log)
    } else {
        None
    };
    let resolver = Arc::new(Resolver::new(
        router,
        pool.clone(),
        cache.clone(),
        access,
        hosts,
        local_forward,
        views,
        ecs,
        metrics.clone(),
        cfg.cache.stale_policy,
        Duration::from_millis(cfg.cache.stale_verify_timeout_ms),
        None,
        performance.clone(),
        fastest_ip,
        query_log.clone(),
    ));

    resolver.spawn_keep_hot_loop();
    if cfg.performance.prewarm {
        let pool_warm = pool.clone();
        tokio::spawn(async move {
            pool_warm.load_full().prewarm().await;
        });
    }
    if cache.persist_path().is_some() {
        let cache_save = cache.clone();
        let persist_interval = Duration::from_secs(cfg.cache.persist_interval_secs.max(10));
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(persist_interval);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                interval.tick().await;
                let saver = cache_save.clone();
                match tokio::task::spawn_blocking(move || saver.persist_save()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(err)) => warn!(%err, "保存缓存快照失败"),
                    Err(err) => warn!(%err, "缓存快照任务异常"),
                }
            }
        });
    }

    let reload_notify = Arc::new(Notify::new());
    let info = Arc::new(HomeInfo {
        service: "NSGoGoGo Home",
        version: env!("CARGO_PKG_VERSION"),
        listen: cfg.home.listen.clone(),
        dns_port: cfg.home.dns_port,
        panel_listen: cfg.home.panel_listen.clone(),
        panel_port: cfg.home.panel_port,
        data_dir: cfg.home.data_dir.clone(),
        language: cfg.home.language.clone(),
        config_path: config_path.clone(),
        settings_path: settings_path.clone(),
    });
    let panel_state = HomePanelState {
        resolver: resolver.clone(),
        query_log: query_log.clone(),
        admin,
        sessions: Arc::new(SessionStore::new()),
        login_guard: Arc::new(LoginGuard::new()),
        settings_guard: Arc::new(AsyncMutex::new(())),
        update: update.clone(),
        base_config: Arc::new(cfg.clone()),
        info: info.clone(),
        stats: StatsCollector::new(),
        started,
        reload_notify: reload_notify.clone(),
    };
    panel_state.spawn_stats_collector();

    let panel_addr = parse_addr(
        &cfg.home.panel_listen,
        cfg.home.panel_port,
        "home.panel_listen",
    )?;
    let panel_serve_state = panel_state.clone();
    tokio::spawn(async move {
        if let Err(err) = home_panel::serve(panel_addr, panel_serve_state).await {
            warn!(%err, "Web 管理面板服务退出");
        }
    });
    let _update_scheduler = update.spawn_scheduler();

    // 配置/设置/规则/ACL 热重载（约 3 秒检查一次，或面板保存时立即通知）。
    {
        let config_path = config_path.clone();
        let settings_path = settings_path.clone();
        let resolver_reload = resolver.clone();
        let update_reload = update.clone();
        let initial_cfg = cfg.clone();
        tokio::spawn(async move {
            reload_loop(
                config_path,
                settings_path,
                resolver_reload,
                update_reload,
                reload_notify,
                runtime_status,
                initial_cfg,
            )
            .await;
        });
    }

    let dns_addr = parse_addr(&cfg.home.listen, cfg.home.dns_port, "home.listen")?;
    print_startup(&cfg, &panel_addr, &dns_addr, &settings_path);

    // Windows 家庭网络常由路由器 RA 下发 IPv6 DNS（如 fe80::1），Windows 会优先走 IPv6 DNS，
    // 即使 IPv4 DNS 填了 127.0.0.1 也可能绕过 Home。监听 127.0.0.1 时自动顺带监听 [::1]:53，
    // 这样用户可把 IPv6 DNS 也设为 ::1，让系统解析真正落到 Home。绑定失败不影响 IPv4。
    if let Some(v6_cfg) = ipv6_loopback_companion(&cfg.home) {
        let v6_resolver = resolver.clone();
        tokio::spawn(async move {
            if let Err(err) = home_dns::run(&v6_cfg, v6_resolver).await {
                warn!(error = %format!("{err:#}"), "IPv6 回环 DNS [::1] 监听未启用，Home 继续通过 IPv4 工作");
            }
        });
    }

    let mut restart = false;
    let dns_result = {
        let dns_home = cfg.home.clone();
        let dns_resolver = resolver.clone();
        let update_restart = update.clone();
        tokio::select! {
            result = home_dns::run(&dns_home, dns_resolver) => Some(result),
            _ = update_restart.restart.notified() => {
                info!("更新已安装，准备重启进程");
                restart = true;
                None
            }
            _ = shutdown_signal() => {
                info!("收到退出信号，正在保存缓存快照并退出");
                None
            }
        }
    };

    if cache.persist_path().is_some() {
        let saver = cache.clone();
        match tokio::task::spawn_blocking(move || saver.persist_save()).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => warn!(%err, "退出前保存缓存快照失败"),
            Err(err) => warn!(%err, "退出前缓存快照任务异常"),
        }
    }
    if let Some(result) = dns_result {
        result.context("LAN DNS 服务退出")?;
    }
    if restart {
        exec_restart(&exe_path)?;
    }
    Ok(())
}

#[cfg(windows)]
async fn ensure_windows_dns_bindable(cfg: &mut crate::config::Config, config_path: &Path) -> Result<()> {
    let listen = cfg.home.listen.trim().to_string();
    if !matches!(listen.as_str(), "0.0.0.0" | "::") {
        return Ok(());
    }
    let port = cfg.home.dns_port;
    let wildcard = parse_addr(&listen, port, "home.listen")?;
    let wildcard_ok = std::net::UdpSocket::bind(wildcard).is_ok()
        && std::net::TcpListener::bind(wildcard).is_ok();
    if wildcard_ok {
        return Ok(());
    }
    let loopback: std::net::SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .map_err(|e| anyhow::anyhow!("解析回环地址失败: {e}"))?;
    let loopback_ok = std::net::UdpSocket::bind(loopback).is_ok()
        && std::net::TcpListener::bind(loopback).is_ok();
    if !loopback_ok {
        anyhow::bail!(
            "DNS 端口 {port} 无法绑定 {listen} 或 127.0.0.1（可能被 Windows 共享/ICS 或其他程序占用）；请在设置里换一个 DNS 端口或关闭占用 53 端口的服务"
        );
    }
    cfg.home.listen = "127.0.0.1".to_string();
    if let Ok(text) = std::fs::read_to_string(config_path) {
        let updated = crate::config::update_home_listen_toml(&text, "127.0.0.1");
        let base = config_path.parent().unwrap_or_else(|| Path::new("."));
        if crate::config::Config::parse_str(&updated, base, false).is_ok()
            && let Err(err) = crate::secure::write_atomic(config_path, updated.as_bytes(), 0o600)
        {
            warn!(error = %format!("{err:#}"), "写回自动回退的 listen 失败，使用内存中的 127.0.0.1");
        }
    }
    warn!(
        "0.0.0.0:{port} 被占用（常见于 Windows 共享/ICS），已自动改为仅本机 127.0.0.1:{port}（并监听 [::1]:{port}）；如手机/其它设备也要用，请释放 53 端口后把 home.listen 改回 0.0.0.0"
    );
    Ok(())
}

/// 当主 DNS 监听为 IPv4 回环 127.0.0.1 时，生成一份仅把 listen 改为 ::1 的配置作为伴随监听。
fn ipv6_loopback_companion(home: &crate::config::HomeConfig) -> Option<crate::config::HomeConfig> {
    let ip: std::net::IpAddr = home.listen.trim().parse().ok()?;
    if ip != std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
        return None;
    }
    let mut cfg = home.clone();
    cfg.listen = "::1".to_string();
    Some(cfg)
}

/// 等待 Ctrl-C 或 SIGTERM（systemd / procd 停止服务时发 SIGTERM），
/// 让主流程有机会在退出前保存缓存快照并正常收尾。
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    let requested = shutdown_requested();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
        _ = requested => {}
    }
}

fn shutdown_notify() -> &'static Notify {
    static NOTIFY: OnceLock<Notify> = OnceLock::new();
    NOTIFY.get_or_init(Notify::new)
}

/// 请求主服务优雅退出（Windows 启动器关闭子进程 stdin / 网页“重启服务”触发），
/// 让主循环有机会保存缓存快照并收尾。
pub(crate) fn request_shutdown() {
    shutdown_notify().notify_one();
}

async fn shutdown_requested() {
    shutdown_notify().notified().await;
}

static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 请求在本进程退出后由 Windows 启动器重新拉起服务（退出码 75）。
pub(crate) fn request_restart() {
    RESTART_REQUESTED.store(true, Ordering::SeqCst);
}

pub(crate) fn take_restart_requested() -> bool {
    RESTART_REQUESTED.swap(false, Ordering::SeqCst)
}

fn prepare_dirs(data_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("创建数据目录失败: {}", data_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o750));
    }
    Ok(())
}

fn parse_addr(ip: &str, port: u16, label: &str) -> Result<std::net::SocketAddr> {
    let ip: std::net::IpAddr = ip
        .parse()
        .with_context(|| format!("{label} 不是合法 IP: {ip}"))?;
    Ok(std::net::SocketAddr::new(ip, port))
}

fn print_startup(
    cfg: &Config,
    panel_addr: &std::net::SocketAddr,
    dns_addr: &std::net::SocketAddr,
    settings_path: &Path,
) {
    let addresses = home_panel::local_addresses();
    info!(
        dns = %dns_addr,
        panel = %format!("http://{panel_addr}"),
        lan_ips = ?addresses,
        data_dir = %cfg.home.data_dir.display(),
        "NSGoGoGo Home {} 已启动：请把局域网设备的 DNS 设置为本机地址（UDP/TCP {}），浏览器打开面板登录（默认 admin / admin）",
        env!("CARGO_PKG_VERSION"),
        cfg.home.dns_port
    );
    info!(settings = %settings_path.display(), "面板设置文件");
}

fn print_check_summary(cfg: &Config, config_path: &Path, settings_path: &Path) {
    let settings = HomeSettings::load_or_from_config(settings_path, cfg).ok();
    let upstreams = settings.map(|s| s.upstreams).unwrap_or_default();
    println!("配置有效: {}", config_path.display());
    println!(
        "局域网 DNS: {}:{}（UDP/TCP，供局域网设备填写为 DNS）",
        cfg.home.listen, cfg.home.dns_port
    );
    println!(
        "Web 管理面板: http://{}:{}（HTTP，账号默认 admin/admin，首次登录后请修改密码）",
        cfg.home.panel_listen, cfg.home.panel_port
    );
    println!("数据目录: {}", cfg.home.data_dir.display());
    println!("设置文件: {}", settings_path.display());
    if cfg.home.trust_ecs_client {
        println!("客户端识别: 信任回环转发器的完整 EDNS Client Subnet（OpenWrt/dnsmasq 模式）");
    }
    println!(
        "国内上游 ({}): {}",
        upstreams.iter().filter(|u| u.group == "domestic").count(),
        upstreams
            .iter()
            .filter(|u| u.group == "domestic")
            .map(|u| format!("{} {} [{}]", u.protocol, u.address, u.bootstrap))
            .collect::<Vec<_>>()
            .join("; ")
    );
    println!(
        "国外上游 ({}): {}",
        upstreams.iter().filter(|u| u.group == "foreign").count(),
        upstreams
            .iter()
            .filter(|u| u.group == "foreign")
            .map(|u| format!("{} {} [{}]", u.protocol, u.address, u.bootstrap))
            .collect::<Vec<_>>()
            .join("; ")
    );
    println!(
        "国内域名规则: {}；默认路由: {}；回退: {}",
        if cfg.router.domestic_files.is_empty() {
            "内嵌 10 万+ 后缀表".to_string()
        } else {
            cfg.router.domestic_files.join(", ")
        },
        cfg.router.default_route,
        cfg.router.fallback
    );
    println!(
        "缓存: {} 条 / {} 字节上限；查询日志: {}（最多 {} 条）；自动更新: {}（清单 {}）",
        cfg.cache.max_entries,
        cfg.cache.max_bytes,
        if cfg.query_log.enabled {
            "启用"
        } else {
            "关闭"
        },
        cfg.query_log.max_entries,
        if cfg.update.enabled {
            "启用"
        } else {
            "关闭"
        },
        if cfg.update.manifest_url.trim().is_empty() {
            "未配置"
        } else {
            cfg.update.manifest_url.as_str()
        }
    );
}

#[cfg(unix)]
fn exec_restart(exe: &Path) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let err = std::process::Command::new(exe).args(&args).exec();
    bail!("重启新版本失败（{}）: {err}", exe.display());
}

#[cfg(windows)]
fn exec_restart(_exe: &Path) -> Result<()> {
    request_restart();
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn exec_restart(_exe: &Path) -> Result<()> {
    std::process::exit(0);
}

fn domestic_rules_override_path(cfg: &Config) -> PathBuf {
    cfg.home.data_dir.join("domestic-domains.txt")
}

/// 面板手动更新规则后保存到 data_dir/domestic-domains.txt；配置了 domestic_files 时优先使用用户配置。
fn effective_domestic_files(cfg: &Config) -> Vec<String> {
    if !cfg.router.domestic_files.is_empty() {
        return cfg.router.domestic_files.clone();
    }
    let override_path = domestic_rules_override_path(cfg);
    if override_path.is_file() {
        vec![override_path.to_string_lossy().into_owned()]
    } else {
        Vec::new()
    }
}

fn dynamic_from_config(
    cfg: &Config,
    foreign_available: bool,
) -> Result<(
    Router,
    crate::acl::AccessControl,
    LocalHosts,
    LocalForward,
    ViewsRuntime,
)> {
    let domestic_files = effective_domestic_files(cfg);
    let router = Router::load(
        &domestic_files,
        &cfg.router.default_route,
        cfg.router.fallback,
        foreign_available,
        &cfg.router_overrides,
    )?;
    let access = crate::acl::AccessControl::from_config_with_abuse(&cfg.acl, &cfg.abuse)?;
    let hosts = LocalHosts::from_config(&cfg.hosts)?;
    let local_forward = LocalForward::from_config(&cfg.local_forward)?;
    let views = ViewsRuntime::from_config(&cfg.views)?;
    Ok((router, access, hosts, local_forward, views))
}

fn file_sig(path: &Path) -> (u128, u64) {
    std::fs::metadata(path)
        .map(|meta| {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (mtime, meta.len())
        })
        .unwrap_or((0, 0))
}

fn reload_signature(cfg: &Config, config_path: &Path, settings_path: &Path) -> Vec<(u128, u64)> {
    let mut sigs = vec![file_sig(config_path), file_sig(settings_path)];
    if let Some(path) = &cfg.acl.allow_file {
        sigs.push(file_sig(path));
    }
    if cfg.router.domestic_files.is_empty() {
        sigs.push(file_sig(&domestic_rules_override_path(cfg)));
    } else {
        for file in &cfg.router.domestic_files {
            sigs.push(file_sig(Path::new(file)));
        }
    }
    sigs
}

async fn reload_loop(
    config_path: PathBuf,
    settings_path: PathBuf,
    resolver: Arc<Resolver>,
    update: Arc<UpdateManager>,
    reload_notify: Arc<Notify>,
    runtime: RuntimeStatus,
    initial_cfg: Config,
) {
    let mut cfg = initial_cfg;
    let mut last_sig = reload_signature(&cfg, &config_path, &settings_path);
    let mut ticker = tokio::time::interval(Duration::from_secs(3));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;

    #[cfg(unix)]
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();

    loop {
        #[cfg(unix)]
        let forced = if let Some(signal) = sighup.as_mut() {
            tokio::select! {
                _ = ticker.tick() => false,
                _ = reload_notify.notified() => true,
                _ = signal.recv() => true,
            }
        } else {
            tokio::select! {
                _ = ticker.tick() => false,
                _ = reload_notify.notified() => true,
            }
        };
        #[cfg(not(unix))]
        let forced = tokio::select! {
            _ = ticker.tick() => false,
            _ = reload_notify.notified() => true,
        };

        let sig = reload_signature(&cfg, &config_path, &settings_path);
        if !forced && sig == last_sig {
            continue;
        }
        let path = config_path.clone();
        let loaded = tokio::task::spawn_blocking(move || Config::load(&path)).await;
        let new_cfg = match loaded {
            Ok(Ok(new_cfg)) => new_cfg,
            Ok(Err(err)) => {
                runtime.mark_reload_failure();
                warn!(%err, "配置/设置热重载失败，保留当前运行配置");
                continue;
            }
            Err(err) => {
                runtime.mark_reload_failure();
                warn!(%err, "配置热重载任务异常，保留当前运行配置");
                continue;
            }
        };
        let cfg_for_build = new_cfg.clone();
        let built = tokio::task::spawn_blocking(move || -> Result<_> {
            let new_ecs = EcsSettings::from_config(&cfg_for_build.ecs)?;
            let new_pool = UpstreamPool::new(
                &cfg_for_build.upstreams,
                &cfg_for_build.groups,
                new_ecs.clone(),
                &cfg_for_build.performance,
            )?;
            let new_foreign = new_pool.has_foreign() || cfg_for_build.group_available("foreign");
            let (router, access, hosts, local_forward, views) =
                dynamic_from_config(&cfg_for_build, new_foreign)?;
            Ok((new_ecs, new_pool, router, access, hosts, local_forward, views))
        })
        .await;
        match built {
            Ok(Ok((new_ecs, new_pool, router, access, hosts, local_forward, views))) => {
                let domains = router.len();
                let overrides = router.override_count();
                let hosts_count = hosts.len();
                let local_forward_active = local_forward.is_active();
                let names = new_pool.names();
                let prewarm = new_cfg.performance.prewarm;
                resolver.apply_runtime(
                    new_pool.clone(),
                    new_ecs,
                    new_cfg.performance.clone(),
                    new_cfg.fastest_ip.clone(),
                    router,
                    access,
                    hosts,
                    local_forward,
                    views,
                );
                if prewarm {
                    tokio::spawn(async move {
                        new_pool.prewarm().await;
                    });
                }
                let current_update = update.config();
                if current_update.enabled != new_cfg.update.enabled
                    || current_update.manifest_url != new_cfg.update.manifest_url
                    || current_update.auto_install != new_cfg.update.auto_install
                {
                    update.set_config(
                        new_cfg.update.enabled,
                        &new_cfg.update.manifest_url,
                        new_cfg.update.auto_install,
                    );
                }
                runtime.mark_reload_success(domains, overrides, hosts_count);
                cfg = new_cfg;
                last_sig = reload_signature(&cfg, &config_path, &settings_path);
                info!(
                    domains,
                    overrides,
                    hosts = hosts_count,
                    local_forward = local_forward_active,
                    upstreams = ?names,
                    "配置/上游设置已热重载"
                );
            }
            Ok(Err(err)) => {
                runtime.mark_reload_failure();
                warn!(%err, "配置热重载失败（上游池/规则/ACL/hosts 构建失败），保留当前运行配置");
            }
            Err(err) => {
                runtime.mark_reload_failure();
                warn!(%err, "配置热重载构建任务异常，保留当前运行配置");
            }
        }
    }
}

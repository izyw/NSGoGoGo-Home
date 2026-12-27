use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum UsageProfile {
    #[default]
    Personal,
    Public,
}

impl UsageProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Public => "public",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum StalePolicy {
    /// 过期缓存立即返回旧值并在后台刷新（延迟最低，类似 MosDNS lazy cache / SmartDNS serve-expired）。
    #[default]
    Immediate,
    Failure,
    /// 过期缓存存在时先等待上游刷新（最多 stale_verify_timeout_ms），拿到新答案就返回新答案，
    /// 超时或失败才返回旧值；后台刷新继续完成。偏新鲜度优先时可选用。
    Verify,
}

impl StalePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Failure => "failure",
            Self::Verify => "verify",
        }
    }
}

/// NSGoGoGo Home：家庭/小型局域网 DNS 网关设置。
#[derive(Debug, Clone, Deserialize)]
pub struct HomeConfig {
    /// 局域网明文 DNS（UDP/TCP 53）监听地址。
    #[serde(default = "default_home_listen")]
    pub listen: String,
    /// 局域网明文 DNS 端口（默认 53；非 root 测试可改高位端口）。
    #[serde(default = "default_home_dns_port")]
    pub dns_port: u16,
    /// 可视化管理面板监听地址。
    #[serde(default = "default_home_panel_listen")]
    pub panel_listen: String,
    /// 可视化管理面板端口（默认 3000，HTTP；Windows 启动器在占用时自动顺延）。
    #[serde(default = "default_home_panel_port")]
    pub panel_port: u16,
    /// 数据目录：管理员账号、面板设置、缓存快照、更新包。
    #[serde(default = "default_home_data_dir")]
    pub data_dir: PathBuf,
    /// 默认界面语言：zh-CN 或 en。
    #[serde(default = "default_home_language")]
    pub language: String,
    /// 仅用于 OpenWrt/dnsmasq 转发器模式：信任来自回环地址且携带完整 ECS（/32 或 /128）
    /// 的请求，用其中的客户端 IP 作为真实来源（ACL、限速、缓存分区、查询日志）。
    #[serde(default)]
    pub trust_ecs_client: bool,
    /// 面板可编辑设置文件；空 = data_dir/home-settings.json。
    #[serde(default)]
    pub settings_file: Option<PathBuf>,
    /// UDP 监听 worker/socket 数量（SO_REUSEPORT 多 socket 分担收包）；0 = 自动（CPU 核数，1–4）。
    #[serde(default = "default_home_udp_workers")]
    pub udp_workers: usize,
}

impl HomeConfig {
    /// 有效 UDP worker 数：0=自动（CPU 核数，限制 1–4），否则限制 1–8。
    pub fn effective_udp_workers(&self) -> usize {
        if self.udp_workers > 0 {
            self.udp_workers.clamp(1, 8)
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .clamp(1, 4)
        }
    }
}

impl Default for HomeConfig {
    fn default() -> Self {
        Self {
            listen: default_home_listen(),
            dns_port: default_home_dns_port(),
            panel_listen: default_home_panel_listen(),
            panel_port: default_home_panel_port(),
            data_dir: default_home_data_dir(),
            language: default_home_language(),
            trust_ecs_client: false,
            settings_file: None,
            udp_workers: default_home_udp_workers(),
        }
    }
}

fn default_home_udp_workers() -> usize {
    0
}

fn default_home_listen() -> String {
    "0.0.0.0".to_string()
}
fn default_home_dns_port() -> u16 {
    53
}
fn default_home_panel_listen() -> String {
    #[cfg(windows)]
    {
        "127.0.0.1".to_string()
    }
    #[cfg(not(windows))]
    {
        "0.0.0.0".to_string()
    }
}

fn default_home_panel_port() -> u16 {
    3000
}

/// Windows 便携运行根目录：`%LOCALAPPDATA%\NSGoGoGo Home`（无需管理员写权限）。
#[cfg(windows)]
pub fn windows_base_dir() -> PathBuf {
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")))
        .unwrap_or_else(|| PathBuf::from("."));
    root.join("NSGoGoGo Home")
}

/// 默认配置文件路径：Linux/OpenWrt `/etc/nsgogogo-home/config.toml`；Windows `%LOCALAPPDATA%\NSGoGoGo Home\config.toml`。
pub fn default_config_path() -> PathBuf {
    #[cfg(windows)]
    {
        windows_base_dir().join("config.toml")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/nsgogogo-home/config.toml")
    }
}

/// Windows 运行日志文件路径（启动器子进程标准输出/错误重定向到此文件，供网页“日志/调试”读取）。
#[cfg(windows)]
pub fn windows_log_dir() -> PathBuf {
    windows_base_dir().join("logs")
}

fn default_home_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        windows_base_dir().join("data")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/var/lib/nsgogogo-home")
    }
}
fn default_home_language() -> String {
    "zh-CN".to_string()
}

/// 官方 GitHub Release 的最新版本清单地址；配置留空时回退到该地址。
pub const DEFAULT_UPDATE_MANIFEST_URL: &str =
    "https://github.com/izyw/NSGoGoGo-Home/releases/latest/download/latest.json";

fn default_update_manifest_url() -> String {
    DEFAULT_UPDATE_MANIFEST_URL.to_string()
}

/// 国内域名规则默认下载地址（面板手动更新规则时使用）。
pub const DEFAULT_UPDATE_RULES_URL: &str =
    "https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/rules/domestic-domains.txt";

fn default_update_rules_url() -> String {
    DEFAULT_UPDATE_RULES_URL.to_string()
}

/// 自动更新设置。`manifest_url` 为空时使用官方 GitHub 清单。
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 版本清单 JSON 地址（http/https）；留空使用官方 GitHub Release 清单。
    #[serde(default = "default_update_manifest_url")]
    pub manifest_url: String,
    /// 国内域名规则下载地址（仅面板手动更新规则时使用，默认官方 GitHub raw 文件）。
    #[serde(default = "default_update_rules_url")]
    pub rules_url: String,
    #[serde(default = "default_update_interval_hours")]
    pub interval_hours: u64,
    /// 发现新版本后自动下载、校验并替换（默认开启；需配置 manifest_url）。
    #[serde(default = "default_true")]
    pub auto_install: bool,
    /// 测试/自定义安装位置；空 = 当前可执行文件。
    #[serde(default)]
    pub binary_path: Option<PathBuf>,
    /// 替换当前可执行文件后自动重启进程（默认开启）。
    #[serde(default = "default_true")]
    pub restart: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            manifest_url: default_update_manifest_url(),
            rules_url: default_update_rules_url(),
            interval_hours: default_update_interval_hours(),
            auto_install: true,
            binary_path: None,
            restart: true,
        }
    }
}
fn default_update_interval_hours() -> u64 {
    24
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub usage_profile: UsageProfile,
    /// NSGoGoGo Home 专属设置：局域网明文 DNS 监听、管理面板与数据目录。
    #[serde(default)]
    pub home: HomeConfig,
    /// 自动更新设置。
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub tls: TlsConfig,
    #[serde(default)]
    pub acl: AclConfig,
    #[serde(default)]
    pub ecs: EcsConfig,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default)]
    pub upstreams: Vec<UpstreamConfig>,
    #[serde(default)]
    pub groups: GroupsConfig,
    #[serde(default)]
    pub router: RouterConfig,
    /// 本地域名条件转发（例如 OpenWrt 直连模式下把 .lan / DHCP 本地域名交给 dnsmasq）。
    #[serde(default)]
    pub local_forward: LocalForwardConfig,
    #[serde(default)]
    pub router_overrides: RouterOverrides,
    #[serde(default)]
    pub hosts: Vec<HostRecordConfig>,
    /// 按客户端来源 CIDR 的 Views（分组/ECS/限速覆盖）；顺序匹配，先匹配者生效。
    #[serde(default)]
    pub views: Vec<ViewConfig>,
    /// 前缀感知限速与动态封禁（公开档启用；个人默认关闭）。
    #[serde(default)]
    pub abuse: AbuseConfig,
    #[serde(default)]
    pub tunnel: TunnelConfig,
    #[serde(default)]
    pub acme: AcmeConfig,
    #[serde(default)]
    pub health: HealthConfig,
    /// 可视化 Web 面板（默认关闭；安装脚本会开启并生成 token）。
    #[serde(default)]
    pub panel: PanelConfig,
    /// 面板“最近 DNS 解析记录”（默认关闭；仅内存保存，不写磁盘）。
    #[serde(default)]
    pub query_log: QueryLogConfig,
    #[serde(default)]
    pub performance: PerformanceConfig,
    /// 最快 IP 测速选路（可选，默认关闭；类似 SmartDNS speed-check）。
    #[serde(default)]
    pub fastest_ip: FastestIpConfig,
}

/// 最快 IP 测路：对上游返回的多个 A/AAAA 候选并发 TCP 连接测速，选最先连通的 IP。
#[derive(Debug, Clone, Deserialize)]
pub struct FastestIpConfig {
    /// 是否启用（默认关闭；开启后仅对含 2 个以上同类型 A/AAAA 记录的应答生效）。
    #[serde(default)]
    pub enabled: bool,
    /// 探测 TCP 端口列表（默认 [443, 80]）；所有 IP×端口并发连接，最先成功者胜出。
    #[serde(default = "default_fastest_ip_ports")]
    pub ports: Vec<u16>,
    /// 单次选路的总时间预算（毫秒，默认 300）；超过预算仍未成功则不修改应答。
    #[serde(default = "default_fastest_ip_timeout_ms")]
    pub timeout_ms: u64,
    /// 每次最多探测的候选 IP 数（默认 8）。
    #[serde(default = "default_fastest_ip_max_candidates")]
    pub max_candidates: usize,
}

impl Default for FastestIpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ports: default_fastest_ip_ports(),
            timeout_ms: default_fastest_ip_timeout_ms(),
            max_candidates: default_fastest_ip_max_candidates(),
        }
    }
}

fn default_fastest_ip_ports() -> Vec<u16> {
    vec![443, 80]
}
fn default_fastest_ip_timeout_ms() -> u64 {
    300
}
fn default_fastest_ip_max_candidates() -> usize {
    8
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen_ip")]
    pub listen_ip: String,
    #[serde(default = "default_doh_port")]
    pub doh_port: u16,
    #[serde(default = "default_dot_port")]
    pub dot_port: u16,
    #[serde(default = "default_doq_port")]
    pub doq_port: u16,
    #[serde(default = "default_doh_path")]
    pub doh_path: String,
    #[serde(default = "default_handshake_timeout_ms")]
    pub handshake_timeout_ms: u64,
    /// UDP 监听 socket 数量（DoH3/DoQ 使用 SO_REUSEPORT 多 socket 分担收包）。
    #[serde(default = "default_udp_workers")]
    pub udp_workers: usize,
    /// 每个 UDP socket 的收发缓冲区大小（KB）。
    #[serde(default = "default_udp_socket_buffer_kb")]
    pub udp_socket_buffer_kb: usize,
    /// TCP 监听 socket 数量（DoH/DoT 使用 SO_REUSEPORT 多 listener；1 = 关闭）
    #[serde(default = "default_tcp_workers")]
    pub tcp_workers: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen_ip: default_listen_ip(),
            doh_port: default_doh_port(),
            dot_port: default_dot_port(),
            doq_port: default_doq_port(),
            doh_path: default_doh_path(),
            handshake_timeout_ms: default_handshake_timeout_ms(),
            udp_workers: default_udp_workers(),
            udp_socket_buffer_kb: default_udp_socket_buffer_kb(),
            tcp_workers: default_tcp_workers(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct TlsConfig {
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
    /// 仅在兼容极旧客户端时显式允许 DoH/DoT 使用 TLS 1.2；默认仅 TLS 1.3。
    #[serde(default)]
    pub allow_tls12: bool,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            cert_path: default_home_data_dir().join("cert.pem"),
            key_path: default_home_data_dir().join("key.pem"),
            allow_tls12: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AclConfig {
    /// 允许访问的来源网段；留空表示不限制来源（仍然有限速）。
    #[serde(default)]
    pub allow: Vec<String>,
    /// 可选：从文件读取额外允许网段（每行一个 CIDR 或 IP，# 开头为注释）；修改后自动热重载。
    #[serde(default)]
    pub allow_file: Option<PathBuf>,
    #[serde(default = "default_rate_qps")]
    pub rate_limit_qps: f64,
    #[serde(default = "default_rate_burst")]
    pub rate_limit_burst: f64,
}

impl Default for AclConfig {
    fn default() -> Self {
        Self {
            allow: Vec::new(),
            allow_file: None,
            rate_limit_qps: default_rate_qps(),
            rate_limit_burst: default_rate_burst(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct EcsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_ipv4_prefix")]
    pub ipv4_prefix: u8,
    #[serde(default = "default_ipv6_prefix")]
    pub ipv6_prefix: u8,
    /// 当客户端来源是回环/内网地址时使用的 ECS 子网，例如 "192.0.2.0/24"。
    #[serde(default)]
    pub fallback_subnet: Option<String>,
}

impl Default for EcsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ipv4_prefix: default_ipv4_prefix(),
            ipv6_prefix: default_ipv6_prefix(),
            fallback_subnet: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CacheConfig {
    #[serde(default = "default_cache_max_entries")]
    pub max_entries: u64,
    #[serde(default = "default_cache_min_ttl")]
    pub min_ttl_secs: u32,
    #[serde(default = "default_cache_max_ttl")]
    pub max_ttl_secs: u32,
    /// 乐观缓存总开关（默认关闭，类似 AdGuard Home 的 cache_optimistic）：
    /// 开启后过期条目在 stale_secs 窗口内仍立即返回旧值（TTL=stale_reply_ttl_secs）并后台刷新。
    #[serde(default)]
    pub optimistic: bool,
    #[serde(default = "default_cache_stale")]
    pub stale_secs: u64,
    /// stale 返回策略：immediate=过期立即回旧值并后台刷新；failure=先查上游，失败才回旧值；
    /// verify=先等上游刷新最多 stale_verify_timeout_ms，成功回新答案，超时才回旧值
    #[serde(default)]
    pub stale_policy: StalePolicy,
    /// verify 策略等待上游刷新的最长时间（毫秒）
    #[serde(default = "default_stale_verify_timeout_ms")]
    pub stale_verify_timeout_ms: u64,
    /// stale 响应中返回的 TTL（秒），默认 30
    #[serde(default = "default_stale_reply_ttl")]
    pub stale_reply_ttl_secs: u32,
    /// 是否开启精细缓存指标（淘汰/加权大小/负缓存统计）；公开 profile 开启
    #[serde(default)]
    pub detailed_metrics: bool,
    /// 可选：按字节容量限制（Moka weigher）；>0 时覆盖 max_entries，0 表示按条目数限制。
    #[serde(default)]
    pub max_bytes: u64,
    /// 可选：将内存缓存快照到磁盘，重启后热启动。
    #[serde(default)]
    pub persist_path: Option<PathBuf>,
    #[serde(default = "default_cache_persist_interval")]
    pub persist_interval_secs: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_entries: default_cache_max_entries(),
            min_ttl_secs: default_cache_min_ttl(),
            max_ttl_secs: default_cache_max_ttl(),
            optimistic: false,
            stale_secs: default_cache_stale(),
            stale_policy: StalePolicy::Immediate,
            stale_verify_timeout_ms: default_stale_verify_timeout_ms(),
            stale_reply_ttl_secs: default_stale_reply_ttl(),
            detailed_metrics: false,
            max_bytes: 0,
            persist_path: None,
            persist_interval_secs: default_cache_persist_interval(),
        }
    }
}

/// 并发上游响应的选择策略（对应 OxiDNS 的 forward 语义选择思路）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamSelection {
    /// 第一个有效响应立即获胜（原行为）。
    Fastest,
    /// 正向应答立即返回；负向应答最多等待 `upstream_selection_wait_ms` 看是否有正向应答。
    #[default]
    Balanced,
    /// 优先等待正向应答；负向应答最多等待 `upstream_selection_wait_ms`。
    PreferPositive,
    /// 负向应答需要同一类别达到票数门槛；正向应答立即返回。
    Consensus,
}

impl UpstreamSelection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fastest => "fastest",
            Self::Balanced => "balanced",
            Self::PreferPositive => "prefer_positive",
            Self::Consensus => "consensus",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PerformanceConfig {
    /// 启动时预热各上游连接。
    #[serde(default = "default_true")]
    pub prewarm: bool,
    /// 命中新鲜缓存时，若剩余 TTL 已进入最后一段，则后台提前刷新。
    #[serde(default = "default_true")]
    pub prefetch: bool,
    #[serde(default = "default_prefetch_remaining_pct")]
    pub prefetch_remaining_percent: u8,
    #[serde(default = "default_prefetch_min_ttl_secs")]
    pub prefetch_min_ttl_secs: u32,
    /// 预取热度门槛：同一 key 第 N 次新鲜命中后才允许预取（personal=1 等效不设门槛，public=2）
    #[serde(default = "default_prefetch_min_hits")]
    pub prefetch_min_hits: u32,
    /// 热门度时间窗（秒）：>0 时用“当前时间窗内命中次数”判断热度（public=60）；0=用累计命中（personal 兼容）
    #[serde(default)]
    pub prefetch_window_secs: u64,
    /// 记录预取成功/失败/新 TTL 是否延长（公开 profile 开启）
    #[serde(default)]
    pub prefetch_track_ttl: bool,
    /// 热点站点保持热缓存（默认关闭）：对时间窗内多次访问的 key 在 TTL 到期前后台刷新，
    /// 只服务新鲜应答（不返回旧数据），会增加少量上游查询；可在面板「设置 → 缓存设置」开启。
    #[serde(default)]
    pub keep_hot: bool,
    /// 热点判定时间窗（秒，默认 600；窗口内命中次数达到 keep_hot_min_hits 才保持热缓存）
    #[serde(default = "default_keep_hot_window_secs")]
    pub keep_hot_window_secs: u64,
    /// 热点判定最少命中次数（默认 3；含首次未命中，同一 key 达到该次数后才会后台保持热缓存）
    #[serde(default = "default_keep_hot_min_hits")]
    pub keep_hot_min_hits: u32,
    /// 允许保持热缓存的最小原始 TTL（秒，默认 30；更短 TTL 的 key 不主动刷新，避免放大上游）
    #[serde(default = "default_keep_hot_min_ttl_secs")]
    pub keep_hot_min_ttl_secs: u32,
    /// 最多同时保持的热 key 数（默认 64，1–1024）
    #[serde(default = "default_keep_hot_max_keys")]
    pub keep_hot_max_keys: usize,
    /// 后台刷新只选一个健康上游，而不是整组并发（公开 profile 开启）
    #[serde(default)]
    pub background_refresh_preferred: bool,
    /// 可选：上游失败后短时缓存失败状态，避免重复打上游（秒；0=关闭）
    #[serde(default)]
    pub servfail_cache_secs: u64,
    /// 主组超过该毫秒数仍未返回时，提前启动备用组（0 表示禁用 hedge，只在主组失败后回退）。
    #[serde(default = "default_hedge_delay_ms")]
    pub hedge_delay_ms: u64,
    /// 国内路由也启用跨组 hedge（默认开启；备用组为国外组）。
    #[serde(default = "default_true")]
    pub hedge_domestic: bool,
    #[serde(default = "default_breaker_failures")]
    pub circuit_breaker_failures: u32,
    #[serde(default = "default_breaker_cooldown_secs")]
    pub circuit_breaker_cooldown_secs: u64,
    #[serde(default = "default_upstream_keepalive_secs")]
    pub upstream_keepalive_secs: u64,
    /// 同一分组每批并发询问的上游数量上限（默认 2；批内失败后继续下一批）
    #[serde(default = "default_upstream_max_parallel")]
    pub upstream_max_parallel: usize,
    /// 并发上游响应选择策略（默认 balanced）
    #[serde(default)]
    pub upstream_selection: UpstreamSelection,
    /// balanced/prefer_positive/consensus 等待正向应答或负向票数的上限（毫秒，0..=3000，默认 200）
    #[serde(default = "default_upstream_selection_wait_ms")]
    pub upstream_selection_wait_ms: u64,
    /// consensus 模式下同一类负向应答需要的票数（1..=4，默认 2）
    #[serde(default = "default_upstream_consensus_votes")]
    pub upstream_consensus_votes: u8,
    /// 加密 DNS 传输的 EDNS(0) Padding（RFC 7830/8467，默认开启）。
    #[serde(default = "default_true")]
    pub edns_padding: bool,
    /// EDNS Padding 对齐块大小（64..=468，默认 468；仅在 edns_padding=true 时生效）。
    #[serde(default = "default_edns_padding_block")]
    pub edns_padding_block_size: usize,
    /// IPv6 不可用/不稳定时过滤 AAAA（默认关闭）：AAAA 查询直接返回 NOERROR 空应答；
    /// HTTPS/SVCB 应答移除 ipv6hint 参数并清除 AD 位。开启前请阅读面板/文档的 DNSSEC 提示。
    #[serde(default)]
    pub filter_aaaa: bool,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            prewarm: true,
            prefetch: true,
            prefetch_remaining_percent: default_prefetch_remaining_pct(),
            prefetch_min_ttl_secs: default_prefetch_min_ttl_secs(),
            prefetch_min_hits: default_prefetch_min_hits(),
            prefetch_window_secs: 0,
            prefetch_track_ttl: false,
            keep_hot: false,
            keep_hot_window_secs: default_keep_hot_window_secs(),
            keep_hot_min_hits: default_keep_hot_min_hits(),
            keep_hot_min_ttl_secs: default_keep_hot_min_ttl_secs(),
            keep_hot_max_keys: default_keep_hot_max_keys(),
            background_refresh_preferred: false,
            servfail_cache_secs: 0,
            hedge_delay_ms: default_hedge_delay_ms(),
            hedge_domestic: true,
            circuit_breaker_failures: default_breaker_failures(),
            circuit_breaker_cooldown_secs: default_breaker_cooldown_secs(),
            upstream_keepalive_secs: default_upstream_keepalive_secs(),
            upstream_max_parallel: default_upstream_max_parallel(),
            upstream_selection: UpstreamSelection::default(),
            upstream_selection_wait_ms: default_upstream_selection_wait_ms(),
            upstream_consensus_votes: default_upstream_consensus_votes(),
            edns_padding: true,
            edns_padding_block_size: default_edns_padding_block(),
            filter_aaaa: false,
        }
    }
}

/// 面板修改上游地址的持久化覆盖项（仅地址/引导 IP，不改协议、分组等配置）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpstreamOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamConfig {
    pub name: String,
    #[serde(default = "default_doh")]
    pub protocol: String,
    /// DoH 上游的完整 URL，例如 https://dns.alidns.com/dns-query
    #[serde(default)]
    pub url: Option<String>,
    /// DoT 上游的 TLS 主机名，例如 dns.alidns.com
    #[serde(default)]
    pub host: Option<String>,
    /// 固定连接的引导 IP:端口，避免依赖系统 DNS 解析上游主机名。
    /// 明文 DNS（udp/tcp）上游不需要 bootstrap，地址直接写在 host 中。
    #[serde(default)]
    pub bootstrap: String,
    /// 是否向上游发送 ECS（客户端子网）。
    #[serde(default = "default_true")]
    pub ecs: bool,
    #[serde(default = "default_upstream_timeout_ms")]
    pub timeout_ms: u64,
    /// 可选代理（仅 DoH 支持，例如 socks5h://127.0.0.1:1070 或 http://127.0.0.1:1080）。
    /// 特殊情况："direct" 强制直连（忽略系统代理）；"system" 跟随系统代理。
    /// 留空时：仅在国内分组的 DoH 上游强制直连，其余沿用系统代理以兼容旧配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
}

/// 规整并校验每个上游的代理地址（仅 DoH 支持，支持 http/https/socks5/socks5h）。
pub fn normalize_upstream_proxy(protocol: &str, proxy: &str) -> std::result::Result<String, String> {
    let text = proxy.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if text.len() > 512 {
        return Err("代理地址过长".to_string());
    }
    if protocol != "doh" {
        return Err("代理目前仅支持 DoH 上游".to_string());
    }
    let lower = text.to_ascii_lowercase();
    if matches!(lower.as_str(), "direct" | "system") {
        return Ok(lower);
    }
    let parsed: reqwest::Url = text
        .parse()
        .map_err(|_| "代理地址不是合法 URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
        return Err("代理协议只支持 http/https/socks5/socks5h".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("代理地址缺少主机名".to_string());
    }
    if parsed.port().is_none() {
        return Err("代理地址必须显式填写端口（如 socks5h://127.0.0.1:1070）".to_string());
    }
    Ok(text.to_string())
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GroupsConfig {
    #[serde(default)]
    pub domestic: Vec<String>,
    #[serde(default)]
    pub foreign: Vec<String>,
    /// 可选命名自定义分组：在 `[groups]` 下额外写 `mygroup = ["upstream_a", "upstream_b"]`（TOML flatten）
    #[serde(flatten)]
    pub custom: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ViewConfig {
    /// View 名称（唯一，非空）
    pub name: String,
    /// 匹配的客户端来源 CIDR/IP；按配置顺序，首个匹配生效
    #[serde(default)]
    pub cidrs: Vec<String>,
    /// domestic 路由使用的上游组；空=默认 domestic 组
    #[serde(default)]
    pub domestic_group: Option<String>,
    /// foreign 路由使用的上游组；空=默认 foreign 组
    #[serde(default)]
    pub foreign_group: Option<String>,
    /// 覆盖此 View 的 ECS 开关；None=沿用全局 [ecs] enabled
    #[serde(default)]
    pub ecs: Option<bool>,
    /// 此 View 内每 IP 限速覆盖（需同时提供 qps 和 burst）
    #[serde(default)]
    pub rate_limit_qps: Option<f64>,
    #[serde(default)]
    pub rate_limit_burst: Option<f64>,
}

/// 前缀感知限速 + 动态封禁。默认关闭；公开档由安装向导开启。
#[derive(Debug, Clone, Deserialize)]
pub struct AbuseConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_abuse_prefix_v4")]
    pub prefix_v4: u8,
    #[serde(default = "default_abuse_prefix_v6")]
    pub prefix_v6: u8,
    /// 每个前缀聚合令牌桶速率/突发（QPS）
    #[serde(default = "default_abuse_prefix_qps")]
    pub prefix_qps: f64,
    #[serde(default = "default_abuse_prefix_burst")]
    pub prefix_burst: f64,
    /// 统计窗口（秒），用于缓存未命中比例/响应字节率
    #[serde(default = "default_abuse_window_secs")]
    pub window_secs: u64,
    /// 窗口内至少收到多少次请求后才评估 miss 比例/字节率
    #[serde(default = "default_abuse_min_requests")]
    pub min_requests: u64,
    /// 窗口内缓存未命中比例达到该值触发违规（0..=1）
    #[serde(default = "default_abuse_miss_threshold")]
    pub cache_miss_threshold: f64,
    /// 窗口内平均响应字节率上限（bytes/sec；0=关闭）
    #[serde(default = "default_abuse_max_bytes_per_sec")]
    pub max_bytes_per_sec: f64,
    /// 动态封禁时长（秒）
    #[serde(default = "default_abuse_block_secs")]
    pub block_secs: u64,
    /// 触发封禁所需违规次数
    #[serde(default = "default_abuse_violation_threshold")]
    pub violation_threshold: u32,
    /// 违规计数衰减时间（秒）
    #[serde(default = "default_abuse_decay_secs")]
    pub violation_decay_secs: u64,
    /// 豁免 CIDR/IP 白名单（loopback 总是自动豁免）
    #[serde(default)]
    pub whitelist: Vec<String>,
}

impl Default for AbuseConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            prefix_v4: default_abuse_prefix_v4(),
            prefix_v6: default_abuse_prefix_v6(),
            prefix_qps: default_abuse_prefix_qps(),
            prefix_burst: default_abuse_prefix_burst(),
            window_secs: default_abuse_window_secs(),
            min_requests: default_abuse_min_requests(),
            cache_miss_threshold: default_abuse_miss_threshold(),
            max_bytes_per_sec: default_abuse_max_bytes_per_sec(),
            block_secs: default_abuse_block_secs(),
            violation_threshold: default_abuse_violation_threshold(),
            violation_decay_secs: default_abuse_decay_secs(),
            whitelist: Vec::new(),
        }
    }
}

/// 双机隧道传输选择：默认 auto（优先专用 QUIC 二进制帧，失败依次回退 H3、HTTP2）。
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TunnelTransport {
    /// 优先专用 QUIC 二进制帧协议；失败时兼容回退 H3（QUIC），再回退 H2（TLS/TCP）
    #[default]
    Auto,
    /// 仅使用专用 QUIC 二进制帧协议（ALPN nsgg-tunnel/1，无 HTTP/HPACK 开销）
    #[serde(alias = "quic")]
    Frame,
    /// 仅使用 HTTP/3（QUIC）上的 DoH 风格隧道（0.1.4 兼容路径）
    H3,
    /// 仅使用 HTTP/2 over TLS/TCP（兼容旧版本或 UDP 被限速的线路）
    H2,
}

impl TunnelTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Frame => "frame",
            Self::H3 => "h3",
            Self::H2 => "h2",
        }
    }
}

/// 可选双机对等隧道：默认关闭。开启后优先用专用 QUIC 二进制帧（无 HTTP/HPACK 开销），失败兼容回退 H3/TLS·HTTP2 在 A/B 之间转发指定分组。
/// 方向由本机 `forward_groups` 决定：客户端 → 本机 A → 对端 B（或反向）。
#[derive(Debug, Clone, Deserialize)]
pub struct TunnelConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub node_id: String,
    #[serde(default = "default_tunnel_listen")]
    pub listen: String,
    #[serde(default)]
    pub peer_id: String,
    #[serde(default)]
    pub peer_addr: Option<String>,
    #[serde(default = "default_tunnel_key_file")]
    pub key_file: PathBuf,
    #[serde(default)]
    pub forward_groups: Vec<String>,
    #[serde(default)]
    pub accept_groups: Vec<String>,
    /// 可选：信任自签/私有 CA 的证书文件（仅测试或私有部署；生产使用公网 IP 证书）
    #[serde(default)]
    pub ca_cert_path: Option<PathBuf>,
    /// 传输模式：auto（默认，H3 优先 + H2 回退）/ h3 / h2
    #[serde(default)]
    pub transport: TunnelTransport,
}

impl Default for TunnelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            node_id: String::new(),
            listen: default_tunnel_listen(),
            peer_id: String::new(),
            peer_addr: None,
            key_file: default_tunnel_key_file(),
            forward_groups: Vec::new(),
            accept_groups: Vec::new(),
            ca_cert_path: None,
            transport: TunnelTransport::Auto,
        }
    }
}

/// 本地域名条件转发：命中 zones 后缀的查询直接交给本机 dnsmasq 等本地解析器，
/// 不走国内/国外加密上游。用于 OpenWrt 方法二（Home 直接监听局域网 53）。
#[derive(Debug, Clone, Deserialize)]
pub struct LocalForwardConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 本地解析器地址（IP:端口）；OpenWrt 直连模式通常是 dnsmasq 的 127.0.0.1:53。
    #[serde(default = "default_local_forward_address")]
    pub address: String,
    /// 需要条件转发的域名后缀（如 lan、home.arpa、168.192.in-addr.arpa）。
    #[serde(default = "default_local_forward_zones")]
    pub zones: Vec<String>,
    #[serde(default = "default_local_forward_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_local_forward_address() -> String {
    "127.0.0.1:53".to_string()
}

fn default_local_forward_zones() -> Vec<String> {
    vec![
        "lan".to_string(),
        "home.arpa".to_string(),
        "local".to_string(),
        "10.in-addr.arpa".to_string(),
        "168.192.in-addr.arpa".to_string(),
        "16.172.in-addr.arpa".to_string(),
        "17.172.in-addr.arpa".to_string(),
        "18.172.in-addr.arpa".to_string(),
        "19.172.in-addr.arpa".to_string(),
        "20.172.in-addr.arpa".to_string(),
        "21.172.in-addr.arpa".to_string(),
        "22.172.in-addr.arpa".to_string(),
        "23.172.in-addr.arpa".to_string(),
        "24.172.in-addr.arpa".to_string(),
        "25.172.in-addr.arpa".to_string(),
        "26.172.in-addr.arpa".to_string(),
        "27.172.in-addr.arpa".to_string(),
        "28.172.in-addr.arpa".to_string(),
        "29.172.in-addr.arpa".to_string(),
        "30.172.in-addr.arpa".to_string(),
        "31.172.in-addr.arpa".to_string(),
        "d.f.ip6.arpa".to_string(),
    ]
}

fn default_local_forward_timeout_ms() -> u64 {
    1500
}

impl Default for LocalForwardConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            address: default_local_forward_address(),
            zones: default_local_forward_zones(),
            timeout_ms: default_local_forward_timeout_ms(),
        }
    }
}

impl LocalForwardConfig {
    /// 校验并规整：地址必须是 IP:端口，zone 必须是非空域名后缀。
    pub fn validate(&self) -> Result<()> {
        if self.enabled {
            let addr: SocketAddr = self
                .address
                .trim()
                .parse()
                .with_context(|| format!("local_forward.address 不是合法 IP:端口: {}", self.address))?;
            if addr.port() == 0 {
                bail!("local_forward.address 端口不能为 0");
            }
            if !(100..=10_000).contains(&self.timeout_ms) {
                bail!("local_forward.timeout_ms 必须在 100..=10000 毫秒之间");
            }
            if self.zones.is_empty() {
                bail!("local_forward.zones 不能为空（启用本地转发时至少要有一个域名后缀）");
            }
        }
        if self.zones.len() > 128 {
            bail!("local_forward.zones 最多允许 128 条");
        }
        for zone in &self.zones {
            let zone = zone.trim().trim_start_matches("*.").trim_end_matches('.');
            if zone.is_empty()
                || zone.len() > 253
                || zone
                    .chars()
                    .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            {
                bail!("local_forward.zones 中的域名后缀不合法: {}", zone);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RouterConfig {
    #[serde(default)]
    pub domestic_files: Vec<String>,
    #[serde(default = "default_route")]
    pub default_route: String,
    #[serde(default = "default_true")]
    pub fallback: bool,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            domestic_files: Vec::new(),
            default_route: default_route(),
            fallback: true,
        }
    }
}

/// 自定义路由覆盖：优先于内置国内域名后缀表。
/// `foreign` 中的域名/后缀强制走海外上游组；`domestic` 强制走国内上游组。
#[derive(Debug, Clone, Deserialize, Default)]
pub struct RouterOverrides {
    #[serde(default)]
    pub domestic: Vec<String>,
    #[serde(default)]
    pub foreign: Vec<String>,
}

/// 本地 hosts 静态记录：命中后直接返回，不询问上游。
#[derive(Debug, Clone, Deserialize)]
pub struct HostRecordConfig {
    pub name: String,
    pub ip: String,
    #[serde(default = "default_host_ttl")]
    pub ttl_secs: u32,
}

fn default_host_ttl() -> u32 {
    60
}

#[derive(Debug, Clone, Deserialize)]
pub struct AcmeConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_acme_directory")]
    pub directory_url: String,
    #[serde(default = "default_acme_profile")]
    pub profile: String,
    /// 证书所覆盖的公网 IP；留空时尝试从腾讯云元数据接口获取。
    #[serde(default)]
    pub ip: Option<String>,
    /// 可选：自定义 ACME 目录的根证书（仅用于 Pebble 等测试环境）。
    #[serde(default)]
    pub ca_root_path: Option<PathBuf>,
    #[serde(default = "default_account_path")]
    pub account_path: PathBuf,
    #[serde(default = "default_check_interval_secs")]
    pub check_interval_secs: u64,
    #[serde(default = "default_renew_before_hours")]
    pub renew_before_hours: u64,
    #[serde(default = "default_http01_bind")]
    pub http01_bind: String,
    /// 续期前执行的命令（例如打开安全组/防火墙的 80 端口）。
    #[serde(default)]
    pub open_80_command: Option<String>,
    /// 续期后执行的命令（例如关闭 80 端口，恢复静默丢弃）。
    #[serde(default)]
    pub close_80_command: Option<String>,
}

impl Default for AcmeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            directory_url: default_acme_directory(),
            profile: default_acme_profile(),
            ip: None,
            ca_root_path: None,
            account_path: default_account_path(),
            check_interval_secs: default_check_interval_secs(),
            renew_before_hours: default_renew_before_hours(),
            http01_bind: default_http01_bind(),
            open_80_command: None,
            close_80_command: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct HealthConfig {
    #[serde(default = "default_health_listen")]
    pub listen: String,
    /// 是否启用本机管理接口（/admin/*：状态、清缓存、触发重载）。默认开启但仅限安全鉴权。
    #[serde(default = "default_true")]
    pub admin_enabled: bool,
    /// 管理 token（Bearer / X-Admin-Token）；配置后即使本机访问也必须携带。
    #[serde(default)]
    pub admin_token: Option<String>,
    /// 管理 token 文件（推荐；权限 600；非空文件首尾空白会去掉）
    #[serde(default)]
    pub admin_token_file: Option<PathBuf>,
    /// 可选：限制允许访问 /admin/* 的来源 CIDR/IP（空=不额外限制；仍需满足 token/loopback 规则）
    #[serde(default)]
    pub admin_allow: Vec<String>,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            listen: default_health_listen(),
            admin_enabled: true,
            admin_token: None,
            admin_token_file: None,
            admin_allow: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PanelConfig {
    /// 是否启用内置 Web 可视化面板；默认关闭，安装脚本会启用。
    #[serde(default)]
    pub enabled: bool,
    /// 面板监听地址；对公网提供时填 0.0.0.0（必须配置 token）。
    #[serde(default = "default_panel_listen")]
    pub listen: String,
    #[serde(default = "default_panel_port")]
    pub port: u16,
    /// 面板访问 token（Authorization: Bearer / X-Admin-Token）。
    #[serde(default)]
    pub token: Option<String>,
    /// 面板 token 文件（推荐；安装脚本生成 /etc/nsgogogo/panel.token）。
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// 可选来源 CIDR 白名单；空=不限制来源（仍需 token）。
    #[serde(default)]
    pub allow: Vec<String>,
    /// 历史采样间隔（秒）
    #[serde(default = "default_panel_sample_interval")]
    pub sample_interval_secs: u64,
    /// 内存中保留的历史采样点数（默认 15s × 5760 = 24h）
    #[serde(default = "default_panel_history_points")]
    pub history_points: usize,
    /// 历史统计持久化文件；空=仅内存。
    #[serde(default)]
    pub history_file: Option<PathBuf>,
    /// 面板使用现有 IP 证书提供 HTTPS（默认 false 兼容旧配置；安装脚本默认开启）。
    #[serde(default)]
    pub tls: bool,
    /// 面板修改上游地址后的 JSON 覆盖文件；空则放到 panel.history_file 同目录（upstream-overrides.json）。
    #[serde(default)]
    pub upstream_override_file: Option<PathBuf>,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: default_panel_listen(),
            port: default_panel_port(),
            token: None,
            token_file: None,
            allow: Vec::new(),
            sample_interval_secs: default_panel_sample_interval(),
            history_points: default_panel_history_points(),
            history_file: None,
            tls: false,
            upstream_override_file: None,
        }
    }
}

fn default_panel_listen() -> String {
    "0.0.0.0".to_string()
}
fn default_panel_port() -> u16 {
    18081
}
fn default_panel_sample_interval() -> u64 {
    15
}
fn default_panel_history_points() -> usize {
    5760
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryLogConfig {
    /// 是否在面板展示最近 DNS 解析记录；默认关闭（隐私优先）。
    #[serde(default)]
    pub enabled: bool,
    /// 内存环形缓冲保留的最近记录条数（默认 500；10..=5000）。
    #[serde(default = "default_query_log_max_entries")]
    pub max_entries: usize,
    /// 是否为应答中的公网 IP 异步查询地理位置（默认开启；仅发送应答 IP 给 geo_endpoint）。
    #[serde(default = "default_query_log_geo_enabled")]
    pub geo_enabled: bool,
    /// ip-api 兼容批量查询接口（POST JSON IP 数组，返回 JSON 数组，含 status/query/country/regionName/city/isp）。
    #[serde(default = "default_query_log_geo_endpoint")]
    pub geo_endpoint: String,
    /// 成功地理位置缓存秒数（默认 7 天；失败结果固定短缓存约 10 分钟）。
    #[serde(default = "default_query_log_geo_cache_secs")]
    pub geo_cache_secs: u64,
}

impl Default for QueryLogConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_entries: default_query_log_max_entries(),
            geo_enabled: default_query_log_geo_enabled(),
            geo_endpoint: default_query_log_geo_endpoint(),
            geo_cache_secs: default_query_log_geo_cache_secs(),
        }
    }
}

fn default_query_log_max_entries() -> usize {
    2000
}
fn default_query_log_geo_enabled() -> bool {
    true
}
fn default_query_log_geo_endpoint() -> String {
    "http://ip-api.com/batch?fields=status,message,query,country,regionName,city,isp,org&lang=zh-CN"
        .to_string()
}
fn default_query_log_geo_cache_secs() -> u64 {
    604_800
}

fn default_listen_ip() -> String {
    "0.0.0.0".to_string()
}
fn default_doh_port() -> u16 {
    27461
}
fn default_dot_port() -> u16 {
    39217
}
fn default_doq_port() -> u16 {
    39217
}
fn default_doh_path() -> String {
    "/dns-query".to_string()
}
fn default_handshake_timeout_ms() -> u64 {
    5000
}
fn default_udp_workers() -> usize {
    1
}
fn default_udp_socket_buffer_kb() -> usize {
    4096
}
fn default_tcp_workers() -> usize {
    1
}
fn default_stale_reply_ttl() -> u32 {
    10
}
fn default_stale_verify_timeout_ms() -> u64 {
    200
}
fn default_upstream_max_parallel() -> usize {
    2
}
fn default_upstream_selection_wait_ms() -> u64 {
    200
}
fn default_upstream_consensus_votes() -> u8 {
    2
}
fn default_keep_hot_window_secs() -> u64 {
    120
}

fn default_keep_hot_min_hits() -> u32 {
    3
}

fn default_keep_hot_min_ttl_secs() -> u32 {
    30
}

fn default_keep_hot_max_keys() -> usize {
    64
}

fn default_prefetch_min_hits() -> u32 {
    1
}
fn default_abuse_prefix_v4() -> u8 {
    24
}
fn default_abuse_prefix_v6() -> u8 {
    64
}
fn default_abuse_prefix_qps() -> f64 {
    3000.0
}
fn default_abuse_prefix_burst() -> f64 {
    6000.0
}
fn default_abuse_window_secs() -> u64 {
    10
}
fn default_abuse_min_requests() -> u64 {
    50
}
fn default_abuse_miss_threshold() -> f64 {
    0.9
}
fn default_abuse_max_bytes_per_sec() -> f64 {
    20.0 * 1024.0 * 1024.0
}
fn default_abuse_block_secs() -> u64 {
    60
}
fn default_abuse_violation_threshold() -> u32 {
    3
}
fn default_abuse_decay_secs() -> u64 {
    120
}
fn default_tunnel_listen() -> String {
    "0.0.0.0:28443".to_string()
}
fn default_tunnel_key_file() -> PathBuf {
    default_home_data_dir().join("tunnel.key")
}
fn default_rate_qps() -> f64 {
    50.0
}
fn default_rate_burst() -> f64 {
    100.0
}
fn default_true() -> bool {
    true
}
fn default_ipv4_prefix() -> u8 {
    24
}
fn default_ipv6_prefix() -> u8 {
    56
}
fn default_cache_max_entries() -> u64 {
    100_000
}
fn default_cache_min_ttl() -> u32 {
    1
}
fn default_cache_max_ttl() -> u32 {
    3600
}
fn default_cache_stale() -> u64 {
    43200
}
fn default_cache_persist_interval() -> u64 {
    60
}
fn default_prefetch_remaining_pct() -> u8 {
    20
}
fn default_edns_padding_block() -> usize {
    crate::privacy::EDNS_PADDING_BLOCK
}
fn default_prefetch_min_ttl_secs() -> u32 {
    30
}
fn default_hedge_delay_ms() -> u64 {
    300
}
fn default_breaker_failures() -> u32 {
    3
}
fn default_breaker_cooldown_secs() -> u64 {
    30
}
fn default_upstream_keepalive_secs() -> u64 {
    25
}
fn default_doh() -> String {
    "doh".to_string()
}
fn default_upstream_timeout_ms() -> u64 {
    2500
}
fn default_route() -> String {
    "foreign".to_string()
}
fn default_acme_directory() -> String {
    "https://acme-v02.api.letsencrypt.org/directory".to_string()
}
fn default_acme_profile() -> String {
    "shortlived".to_string()
}
fn default_account_path() -> PathBuf {
    default_home_data_dir().join("acme-account.json")
}
fn default_check_interval_secs() -> u64 {
    300
}
fn default_renew_before_hours() -> u64 {
    24
}
fn default_http01_bind() -> String {
    "0.0.0.0:5002".to_string()
}
fn default_health_listen() -> String {
    "127.0.0.1:18080".to_string()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        Self::parse_str(&text, base, true)
    }

    /// 解析并校验配置文本（供网页完整配置编辑器预检）；`base` 用于解析相对路径。
    pub fn parse_str(text: &str, base: &Path, apply_saved_settings: bool) -> Result<Self> {
        let mut cfg: Config = toml::from_str(text).with_context(|| "解析 TOML 配置失败")?;
        cfg.resolve_paths(base);
        let original = cfg.clone();
        match cfg.apply_upstream_overrides() {
            Ok(1..) => tracing::info!(
                path = ?cfg.panel.upstream_override_file,
                "已应用面板保存的上游地址覆盖"
            ),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, path = ?cfg.panel.upstream_override_file, "上游地址覆盖文件无效，已使用 config.toml 原地址");
                cfg = original;
            }
        }
        // NSGoGoGo Home：面板保存的上游/更新设置优先于 config.toml 中的静态默认值。
        if apply_saved_settings {
            crate::home_settings::apply_to_config(&mut cfg)?;
        }
        if cfg.update.manifest_url.trim().is_empty() {
            cfg.update.manifest_url = DEFAULT_UPDATE_MANIFEST_URL.to_string();
        }
        cfg.validate()?;
        Ok(cfg)
    }

    fn resolve_paths(&mut self, base: &Path) {
        self.home.data_dir = resolve(base, &self.home.data_dir);
        self.home.settings_file = Some(match self.home.settings_file.clone() {
            Some(path) => resolve(base, &path),
            None => self.home.data_dir.join("home-settings.json"),
        });
        if let Some(path) = self.update.binary_path.clone() {
            self.update.binary_path = Some(resolve(base, &path));
        }
        self.tls.cert_path = resolve(base, &self.tls.cert_path);
        self.tls.key_path = resolve(base, &self.tls.key_path);
        if let Some(path) = self.cache.persist_path.clone() {
            self.cache.persist_path = Some(resolve(base, &path));
        }
        if let Some(path) = self.acl.allow_file.clone() {
            self.acl.allow_file = Some(resolve(base, &path));
        }
        if let Some(path) = self.health.admin_token_file.clone() {
            self.health.admin_token_file = Some(resolve(base, &path));
        }
        self.acme.account_path = resolve(base, &self.acme.account_path);
        if let Some(root) = &self.acme.ca_root_path {
            self.acme.ca_root_path = Some(resolve(base, root));
        }
        self.tunnel.key_file = resolve(base, &self.tunnel.key_file);
        if let Some(path) = self.tunnel.ca_cert_path.clone() {
            self.tunnel.ca_cert_path = Some(resolve(base, &path));
        }
        self.router.domestic_files = self
            .router
            .domestic_files
            .iter()
            .map(|p| resolve(base, Path::new(p)).to_string_lossy().into_owned())
            .collect();
        if let Some(path) = self.panel.history_file.clone() {
            self.panel.history_file = Some(resolve(base, &path));
        }
        if let Some(path) = self.panel.upstream_override_file.clone() {
            self.panel.upstream_override_file = Some(resolve(base, &path));
        } else if self.panel.enabled {
            let state_dir = self.home.data_dir.clone();
            self.panel.upstream_override_file = Some(state_dir.join("upstream-overrides.json"));
        }
    }

    /// 应用面板保存的上游地址覆盖文件（JSON: name -> {url|host, bootstrap}）。
    /// 任何字段格式非法都整体回退到 config.toml 原地址，避免写坏文件导致启动/热重载失败。
    fn apply_upstream_overrides(&mut self) -> Result<usize> {
        let Some(path) = self.panel.upstream_override_file.clone() else {
            return Ok(0);
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("读取上游覆盖文件失败: {}", path.display()));
            }
        };
        if text.trim().is_empty() {
            return Ok(0);
        }
        let overrides: HashMap<String, UpstreamOverride> = serde_json::from_str(&text)
            .with_context(|| format!("解析上游覆盖文件 JSON 失败: {}", path.display()))?;
        if overrides.is_empty() {
            return Ok(0);
        }
        let mut applied = 0usize;
        for (name, ov) in overrides {
            let Some(up) = self.upstreams.iter_mut().find(|u| u.name == name) else {
                continue;
            };
            match up.protocol.as_str() {
                "doh" | "doh3" => {
                    if let Some(url) = ov.url.as_deref() {
                        let url = url.trim();
                        let parsed: reqwest::Url = url
                            .parse()
                            .with_context(|| format!("上游 {name} 覆盖 URL 不合法"))?;
                        if parsed.scheme() != "https" || parsed.host_str().is_none() {
                            bail!("上游 {name} 覆盖 URL 必须是合法 https:// 地址");
                        }
                        if !parsed.username().is_empty() || parsed.password().is_some() {
                            bail!("上游 {name} 覆盖 URL 不允许含用户信息");
                        }
                        up.url = Some(url.to_string());
                        applied += 1;
                    }
                }
                "dot" | "doq" => {
                    if let Some(host) = ov.host.as_deref() {
                        let host = host.trim();
                        if host.is_empty()
                            || host.len() > 253
                            || host.contains("://")
                            || host.contains('/')
                            || host.chars().any(char::is_whitespace)
                        {
                            bail!("上游 {name} 覆盖 host 不合法");
                        }
                        rustls::pki_types::ServerName::try_from(host.to_string()).map_err(
                            |_| anyhow::anyhow!("上游 {name} 覆盖 host 不是合法主机名/IP"),
                        )?;
                        up.host = Some(host.to_string());
                        applied += 1;
                    }
                }
                _ => {}
            }
            if let Some(bootstrap) = ov.bootstrap.as_deref() {
                let bootstrap = bootstrap.trim();
                let addr: SocketAddr = bootstrap
                    .parse()
                    .with_context(|| format!("上游 {name} 覆盖 bootstrap 不是合法 IP:端口"))?;
                if addr.port() == 0 {
                    bail!("上游 {name} 覆盖 bootstrap 端口不能为 0");
                }
                up.bootstrap = bootstrap.to_string();
                applied += 1;
            }
        }
        Ok(applied)
    }

    fn validate(&self) -> Result<()> {
        self.validate_home()?;
        self.local_forward.validate()?;
        if self.upstreams.is_empty() {
            bail!("至少需要配置一个上游 [[upstreams]]");
        }
        let mut names = std::collections::HashSet::new();
        for up in &self.upstreams {
            if up.name.trim().is_empty() {
                bail!("上游 name 不能为空");
            }
            if !names.insert(up.name.clone()) {
                bail!("上游名称重复: {}", up.name);
            }
            match up.protocol.as_str() {
                "doh" | "doh3" => {
                    let url = up.url.as_deref().ok_or_else(|| {
                        anyhow::anyhow!("{} 上游 {} 缺少 url", up.protocol.to_uppercase(), up.name)
                    })?;
                    if !url.starts_with("https://") {
                        bail!(
                            "{} 上游 {} 的 url 必须使用 https://",
                            up.protocol.to_uppercase(),
                            up.name
                        );
                    }
                }
                "dot" | "doq" => {
                    if up.host.as_deref().unwrap_or("").is_empty() {
                        bail!("{} 上游 {} 缺少 host", up.protocol.to_uppercase(), up.name);
                    }
                }
                "udp" | "tcp" => {
                    let host = up.host.as_deref().unwrap_or("").trim();
                    let addr: SocketAddr = host.parse().with_context(|| {
                        format!(
                            "{} 明文上游 {} 的 host 必须是 IP:端口（例如 223.5.5.5:53）",
                            up.protocol.to_uppercase(),
                            up.name
                        )
                    })?;
                    if addr.port() == 0 {
                        bail!("明文上游 {} 的端口不能为 0", up.name);
                    }
                    if addr.ip().is_unspecified() || addr.ip().is_multicast() {
                        bail!("明文上游 {} 的地址不能是未指定/组播地址", up.name);
                    }
                }
                other => bail!(
                    "上游 {} 的 protocol 只能是 doh、doh3、dot、doq、udp 或 tcp，当前为 {other}",
                    up.name
                ),
            }
            if !matches!(up.protocol.as_str(), "udp" | "tcp") {
                up.bootstrap
                    .parse::<SocketAddr>()
                    .with_context(|| format!("上游 {} 的 bootstrap 不是合法的 IP:端口", up.name))?;
            }
            if let Some(proxy) = up.proxy.as_deref() {
                normalize_upstream_proxy(&up.protocol, proxy)
                    .map_err(|err| anyhow::anyhow!("上游 {} 的代理无效: {err}", up.name))?;
            }
        }
        for (label, group) in [
            ("domestic", &self.groups.domestic),
            ("foreign", &self.groups.foreign),
        ] {
            for name in group {
                if !names.contains(name) {
                    bail!("groups.{label} 引用了不存在的上游: {name}");
                }
            }
        }
        for (label, group) in &self.groups.custom {
            if label.is_empty()
                || label == "domestic"
                || label == "foreign"
                || !label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                bail!("groups 自定义分组名不合法: {label}");
            }
            if group.is_empty() {
                bail!("groups.{label} 不能为空");
            }
            for name in group {
                if !names.contains(name) {
                    bail!("groups.{label} 引用了不存在的上游: {name}");
                }
            }
        }
        if self.groups.domestic.is_empty()
            && self.groups.foreign.is_empty()
            && !self.tunnel_forwards("domestic")
            && !self.tunnel_forwards("foreign")
        {
            bail!(
                "至少需要配置 groups.domestic / groups.foreign 或由 tunnel.forward_groups 转发一个组"
            );
        }
        // Views 校验
        if self.views.len() > 64 {
            bail!("views 最多允许 64 条");
        }
        let mut view_names = HashSet::new();
        for view in &self.views {
            let view_name = view.name.trim();
            if view_name.is_empty() {
                bail!("views[].name 不能为空");
            }
            if !view_names.insert(view_name.to_string()) {
                bail!("views[].name 重复: {view_name}");
            }
            if view.cidrs.is_empty() {
                bail!("views.{view_name}.cidrs 不能为空");
            }
            for cidr in &view.cidrs {
                crate::acl::parse_allow_entry(cidr)
                    .with_context(|| format!("views.{view_name}.cidrs 不合法: {cidr}"))?;
            }
            let group_available = |group: &str| -> bool {
                match group {
                    "domestic" | "foreign" => self.group_available(group),
                    other => self.groups.custom.get(other).is_some_and(|g| !g.is_empty()),
                }
            };
            for (field, value) in [
                ("domestic_group", view.domestic_group.as_deref()),
                ("foreign_group", view.foreign_group.as_deref()),
            ] {
                if let Some(group) = value
                    && (group.trim().is_empty() || !group_available(group))
                {
                    bail!("views.{view_name}.{field} 引用了不可用的上游组: {group}");
                }
            }
            match (view.rate_limit_qps, view.rate_limit_burst) {
                (Some(qps), Some(burst)) => {
                    if qps <= 0.0 || burst <= 0.0 {
                        bail!("views.{view_name} 的限速参数必须大于 0");
                    }
                }
                (None, None) => {}
                _ => bail!("views.{view_name} 的 rate_limit_qps 与 rate_limit_burst 必须同时配置"),
            }
        }
        if self.performance.prefetch_window_secs > 86_400 {
            bail!("performance.prefetch_window_secs 不能超过 86400");
        }
        if !(1..=86_400).contains(&self.performance.keep_hot_window_secs) {
            bail!("performance.keep_hot_window_secs 必须在 1–86400 秒之间");
        }
        if !(1..=100).contains(&self.performance.keep_hot_min_hits) {
            bail!("performance.keep_hot_min_hits 必须在 1–100 之间");
        }
        if self.performance.keep_hot_min_ttl_secs == 0 || self.performance.keep_hot_min_ttl_secs > 86_400 {
            bail!("performance.keep_hot_min_ttl_secs 必须在 1–86400 秒之间");
        }
        if !(1..=1024).contains(&self.performance.keep_hot_max_keys) {
            bail!("performance.keep_hot_max_keys 必须在 1–1024 之间");
        }
        if self.fastest_ip.enabled {
            if self.fastest_ip.ports.is_empty()
                || self.fastest_ip.ports.len() > 4
                || self.fastest_ip.ports.contains(&0)
            {
                bail!("fastest_ip.ports 需要 1–4 个非零端口（如 [443, 80]）");
            }
            if !(50..=2000).contains(&self.fastest_ip.timeout_ms) {
                bail!("fastest_ip.timeout_ms 必须在 50..=2000 毫秒之间");
            }
            if !(2..=16).contains(&self.fastest_ip.max_candidates) {
                bail!("fastest_ip.max_candidates 必须在 2..=16 之间");
            }
        }
        if self.performance.edns_padding
            && !(64..=crate::privacy::EDNS_PADDING_BLOCK)
                .contains(&self.performance.edns_padding_block_size)
        {
            bail!(
                "performance.edns_padding_block_size 必须在 64..={} 字节之间",
                crate::privacy::EDNS_PADDING_BLOCK
            );
        }
        // 前缀限速/动态封禁校验
        let abuse = &self.abuse;
        if abuse.prefix_v4 > 32 || abuse.prefix_v6 > 128 {
            bail!("abuse.prefix_v4 必须在 0..=32，abuse.prefix_v6 必须在 0..=128");
        }
        if abuse.prefix_qps <= 0.0 || abuse.prefix_burst <= 0.0 {
            bail!("abuse.prefix_qps / prefix_burst 必须大于 0");
        }
        if !(1..=60).contains(&abuse.window_secs) {
            bail!("abuse.window_secs 必须在 1..=60");
        }
        if abuse.min_requests == 0 {
            bail!("abuse.min_requests 必须大于 0");
        }
        if !(0.0..=1.0).contains(&abuse.cache_miss_threshold) {
            bail!("abuse.cache_miss_threshold 必须在 0..=1");
        }
        if abuse.max_bytes_per_sec < 0.0 {
            bail!("abuse.max_bytes_per_sec 不能为负");
        }
        if abuse.block_secs == 0
            || abuse.violation_threshold == 0
            || abuse.violation_decay_secs == 0
        {
            bail!("abuse.block_secs / violation_threshold / violation_decay_secs 必须大于 0");
        }
        for entry in &abuse.whitelist {
            crate::acl::parse_allow_entry(entry)
                .with_context(|| format!("abuse.whitelist 中的网段不合法: {entry}"))?;
        }
        for entry in &self.health.admin_allow {
            crate::acl::parse_allow_entry(entry)
                .with_context(|| format!("health.admin_allow 中的网段不合法: {entry}"))?;
        }
        // 可视化面板校验
        let panel = &self.panel;
        if panel.enabled {
            let listen_ip: std::net::IpAddr = panel
                .listen
                .parse()
                .with_context(|| format!("panel.listen 不是合法 IP: {}", panel.listen))?;
            if !(1024..=65535).contains(&panel.port) {
                bail!("panel.port 必须在 1024-65535");
            }
            if matches!(panel.port, 53 | 80 | 443 | 853 | 5002) {
                bail!("panel.port 不能使用保留端口 53/80/443/853/5002");
            }
            let health_port = self
                .health
                .listen
                .parse::<SocketAddr>()
                .ok()
                .map(|addr| addr.port());
            if Some(panel.port) == health_port
                || panel.port == self.server.doh_port
                || panel.port == self.server.dot_port
                || panel.port == self.server.doq_port
            {
                bail!("panel.port 与现有 DNS/健康检查端口冲突: {}", panel.port);
            }
            if self.tunnel.enabled
                && self
                    .tunnel
                    .listen
                    .parse::<SocketAddr>()
                    .ok()
                    .is_some_and(|addr| addr.port() == panel.port)
            {
                bail!("panel.port 与 tunnel.listen 端口冲突: {}", panel.port);
            }
            for entry in &panel.allow {
                crate::acl::parse_allow_entry(entry)
                    .with_context(|| format!("panel.allow 中的网段不合法: {entry}"))?;
            }
            let has_token = panel
                .token
                .as_deref()
                .is_some_and(|token| !token.trim().is_empty())
                || panel.token_file.is_some();
            if !listen_ip.is_loopback() && !has_token {
                bail!("panel.listen 绑定非回环地址时必须配置 panel.token 或 panel.token_file");
            }
            if panel.sample_interval_secs == 0 || panel.sample_interval_secs > 3600 {
                bail!("panel.sample_interval_secs 必须在 1..=3600");
            }
            if !(60..=20_000).contains(&panel.history_points) {
                bail!("panel.history_points 必须在 60..=20000");
            }
        }
        if self.server.doh_port == 0 || self.server.dot_port == 0 || self.server.doq_port == 0 {
            bail!("端口号不能为 0");
        }
        if self.server.doh_port == self.server.dot_port {
            bail!("server.doh_port 与 server.dot_port 不能相同（DoH 与 DoT 都使用 TCP）");
        }
        if self.server.doh_port == self.server.doq_port {
            bail!("server.doh_port 与 server.doq_port 不能相同（DoH3 与 DoQ 都使用 UDP）");
        }
        if self.server.tcp_workers == 0 || self.server.tcp_workers > 64 {
            bail!("server.tcp_workers 必须在 1..=64");
        }
        if !(10..=5000).contains(&self.cache.stale_verify_timeout_ms) {
            bail!("cache.stale_verify_timeout_ms 必须在 10..=5000 毫秒");
        }
        if self.performance.upstream_max_parallel == 0 || self.performance.upstream_max_parallel > 8
        {
            bail!("performance.upstream_max_parallel 必须在 1..=8");
        }
        if self.performance.upstream_selection_wait_ms > 3_000 {
            bail!("performance.upstream_selection_wait_ms 必须在 0..=3000");
        }
        if self.performance.upstream_consensus_votes == 0
            || self.performance.upstream_consensus_votes > 4
        {
            bail!("performance.upstream_consensus_votes 必须在 1..=4");
        }
        self.validate_tunnel()?;
        if !self.server.doh_path.starts_with('/') {
            bail!("server.doh_path 必须以 / 开头");
        }
        if self.ecs.ipv4_prefix > 32 {
            bail!("ecs.ipv4_prefix 不能超过 32");
        }
        if self.ecs.ipv6_prefix > 128 {
            bail!("ecs.ipv6_prefix 不能超过 128");
        }
        if let Some(subnet) = &self.ecs.fallback_subnet {
            subnet
                .parse::<ipnet::IpNet>()
                .with_context(|| format!("ecs.fallback_subnet 不合法: {subnet}"))?;
        }
        if !matches!(self.router.default_route.as_str(), "domestic" | "foreign") {
            bail!("router.default_route 只能是 domestic 或 foreign");
        }
        if self.acl.rate_limit_qps <= 0.0 || self.acl.rate_limit_burst <= 0.0 {
            bail!("限速参数必须大于 0");
        }
        for entry in &self.acl.allow {
            crate::acl::parse_allow_entry(entry)
                .with_context(|| format!("acl.allow 中的网段不合法: {entry}"))?;
        }
        for (label, list) in [
            ("domestic", &self.router_overrides.domestic),
            ("foreign", &self.router_overrides.foreign),
        ] {
            for entry in list {
                let trimmed = entry.trim().trim_end_matches('.');
                if trimmed.is_empty()
                    || trimmed.chars().any(|c| c.is_whitespace() || c == '/')
                    || trimmed.contains("..")
                {
                    bail!("router_overrides.{label} 中的域名不合法: {entry}");
                }
            }
        }
        for host in &self.hosts {
            let name = host.name.trim().trim_end_matches('.');
            if name.is_empty()
                || name.chars().any(|c| c.is_whitespace() || c == '/')
                || name.contains("..")
            {
                bail!("hosts 中的域名不合法: {}", host.name);
            }
            host.ip
                .parse::<std::net::IpAddr>()
                .with_context(|| format!("hosts 中 {} 的 IP 不合法: {}", host.name, host.ip))?;
            if host.ttl_secs == 0 {
                bail!("hosts 中 {} 的 ttl_secs 必须大于 0", host.name);
            }
        }
        self.acme
            .http01_bind
            .parse::<SocketAddr>()
            .with_context(|| "acme.http01_bind 不是合法的 IP:端口")?;
        let health_addr = self
            .health
            .listen
            .parse::<SocketAddr>()
            .with_context(|| "health.listen 不是合法的 IP:端口")?;
        let has_health_token = self
            .health
            .admin_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
            || self.health.admin_token_file.is_some();
        if self.health.admin_enabled && !health_addr.ip().is_loopback() && !has_health_token {
            bail!(
                "health.listen 监听非回环地址时必须配置 health.admin_token 或 health.admin_token_file，避免管理接口无鉴权暴露"
            );
        }
        if self.acme.enabled && self.acme.renew_before_hours == 0 {
            bail!("acme.renew_before_hours 必须大于 0");
        }
        if !(10..=5_000).contains(&self.query_log.max_entries) {
            bail!(
                "query_log.max_entries 必须在 10..=5000 之间（当前 {}）",
                self.query_log.max_entries
            );
        }
        if self.query_log.geo_cache_secs < 60 {
            bail!("query_log.geo_cache_secs 不能小于 60 秒");
        }
        if self.query_log.geo_enabled {
            let endpoint = self.query_log.geo_endpoint.trim();
            if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
                bail!("query_log.geo_endpoint 必须以 http:// 或 https:// 开头");
            }
        }
        Ok(())
    }

    fn validate_home(&self) -> Result<()> {
        let listen: std::net::IpAddr = self
            .home
            .listen
            .parse()
            .with_context(|| format!("home.listen 不是合法 IP: {}", self.home.listen))?;
        let panel_ip: std::net::IpAddr = self.home.panel_listen.parse().with_context(|| {
            format!("home.panel_listen 不是合法 IP: {}", self.home.panel_listen)
        })?;
        if listen.is_unspecified()
            && panel_ip.is_unspecified()
            && self.home.dns_port == self.home.panel_port
        {
            bail!("home.dns_port 与 home.panel_port 不能相同");
        }
        if self.home.dns_port == self.home.panel_port {
            bail!("home.dns_port 与 home.panel_port 不能相同");
        }
        if self.home.data_dir.as_os_str().is_empty() {
            bail!("home.data_dir 不能为空");
        }
        if !matches!(self.home.language.as_str(), "zh-CN" | "en") {
            bail!("home.language 只能是 zh-CN 或 en");
        }
        if self.update.interval_hours == 0 || self.update.interval_hours > 24 * 30 {
            bail!("update.interval_hours 必须在 1..=720 之间");
        }
        let url = self.update.manifest_url.trim();
        if !url.is_empty() {
            let parsed: reqwest::Url = url
                .parse()
                .with_context(|| format!("update.manifest_url 不是合法 URL: {url}"))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                bail!("update.manifest_url 必须以 http:// 或 https:// 开头");
            }
            if parsed.host_str().is_none() {
                bail!("update.manifest_url 缺少主机名");
            }
        }
        let rules_url = self.update.rules_url.trim();
        if rules_url.is_empty() {
            bail!("update.rules_url 不能为空");
        }
        let parsed: reqwest::Url = rules_url
            .parse()
            .with_context(|| format!("update.rules_url 不是合法 URL: {rules_url}"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            bail!("update.rules_url 必须是带主机名的 http:// 或 https:// 地址");
        }
        Ok(())
    }

    fn validate_tunnel(&self) -> Result<()> {
        let tunnel = &self.tunnel;
        if !tunnel.enabled {
            return Ok(());
        }
        if tunnel.node_id.trim().is_empty() {
            bail!("启用 tunnel 时 tunnel.node_id 不能为空");
        }
        let tunnel_addr: SocketAddr = tunnel
            .listen
            .parse()
            .with_context(|| format!("tunnel.listen 不合法: {}", tunnel.listen))?;
        let tunnel_port = tunnel_addr.port();
        if tunnel_port == self.server.doh_port
            || tunnel_port == self.server.dot_port
            || tunnel_port == self.server.doq_port
            || Some(tunnel_port)
                == self
                    .health
                    .listen
                    .parse::<SocketAddr>()
                    .ok()
                    .map(|addr| addr.port())
        {
            bail!("tunnel.listen 端口 {tunnel_port} 与 DNS/健康检查端口冲突");
        }
        if self.panel.enabled && tunnel_port == self.panel.port {
            bail!("tunnel.listen 端口 {tunnel_port} 与 panel.port 冲突");
        }
        if tunnel_port == 0 {
            bail!("tunnel.listen 端口不能为 0");
        }
        for (name, groups) in [
            ("forward_groups", &tunnel.forward_groups),
            ("accept_groups", &tunnel.accept_groups),
        ] {
            for group in groups {
                if !matches!(group.as_str(), "domestic" | "foreign") {
                    bail!("tunnel.{name} 只能包含 domestic 或 foreign，当前为 {group}");
                }
            }
        }
        if tunnel.forward_groups.is_empty() && tunnel.accept_groups.is_empty() {
            bail!("tunnel 已启用，但 forward_groups 和 accept_groups 都为空");
        }
        for group in &tunnel.forward_groups {
            if tunnel.accept_groups.contains(group) {
                bail!("tunnel 的 forward_groups 与 accept_groups 不能包含同一个组: {group}");
            }
        }
        if tunnel
            .forward_groups
            .iter()
            .any(|g| tunnel.accept_groups.contains(g))
        {
            bail!("tunnel 的 forward_groups 与 accept_groups 不能重叠");
        }
        for group in &tunnel.accept_groups {
            let has_local = match group.as_str() {
                "domestic" => !self.groups.domestic.is_empty(),
                "foreign" => !self.groups.foreign.is_empty(),
                _ => false,
            };
            if !has_local {
                bail!("tunnel.accept_groups 包含 {group}，但本机没有该组的本地上游");
            }
        }
        if !tunnel.forward_groups.is_empty()
            && tunnel.peer_addr.as_deref().unwrap_or("").trim().is_empty()
        {
            bail!("tunnel.forward_groups 非空时必须配置 tunnel.peer_addr");
        }
        if let Some(addr) = &tunnel.peer_addr {
            addr.parse::<SocketAddr>()
                .with_context(|| format!("tunnel.peer_addr 不是合法的 IP:端口: {addr}"))?;
        }
        if tunnel.key_file.as_os_str().is_empty() {
            bail!("tunnel.key_file 不能为空");
        }
        Ok(())
    }

    pub fn handshake_timeout(&self) -> Duration {
        Duration::from_millis(self.server.handshake_timeout_ms)
    }

    pub fn tunnel_forwards(&self, group: &str) -> bool {
        self.tunnel.enabled && self.tunnel.forward_groups.iter().any(|g| g == group)
    }

    /// 某个路由组是否有可用解析路径：本地上游，或已启用隧道转发。
    pub fn group_available(&self, group: &str) -> bool {
        match group {
            "domestic" => !self.groups.domestic.is_empty() || self.tunnel_forwards("domestic"),
            "foreign" => !self.groups.foreign.is_empty() || self.tunnel_forwards("foreign"),
            _ => false,
        }
    }
}

fn resolve(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_batch_defaults_stale_immediate_and_admin_on() {
        let cache = CacheConfig::default();
        assert!(!cache.optimistic);
        assert_eq!(cache.stale_secs, 43200);
        assert_eq!(cache.stale_reply_ttl_secs, 10);
        assert_eq!(cache.stale_policy, StalePolicy::Immediate);
        assert_eq!(cache.stale_verify_timeout_ms, 200);
        let perf = PerformanceConfig::default();
        assert_eq!(perf.upstream_max_parallel, 2);
        assert_eq!(perf.upstream_selection, UpstreamSelection::Balanced);
        assert_eq!(perf.upstream_selection_wait_ms, 200);
        assert_eq!(perf.upstream_consensus_votes, 2);
        let health = HealthConfig::default();
        assert!(health.admin_enabled);
        assert!(health.admin_token.is_none());
        assert_eq!(StalePolicy::Verify.as_str(), "verify");
        assert_eq!(perf.prefetch_window_secs, 0);
        let abuse = AbuseConfig::default();
        assert!(!abuse.enabled);
        assert_eq!(abuse.prefix_v4, 24);
        assert_eq!(abuse.prefix_v6, 64);
    }

    #[test]
    fn panel_config_requires_token_on_public_listen_and_rejects_bad_ports() {
        let mut cfg: Config =
            toml::from_str(include_str!("../config/legacy-nsgogogo.toml.example")).unwrap();
        cfg.panel.enabled = true;
        cfg.panel.listen = "0.0.0.0".into();
        cfg.panel.token = None;
        cfg.panel.token_file = None;
        assert!(cfg.validate().is_err());
        cfg.panel.token = Some("panel-test-token".into());
        cfg.panel.port = cfg.server.doh_port;
        assert!(cfg.validate().is_err());
        cfg.panel.port = 18081;
        assert!(cfg.validate().is_ok());
        cfg.panel.listen = "127.0.0.1".into();
        cfg.panel.token = None;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn tunnel_transport_defaults_parses_and_rejects_port_conflict() {
        let mut cfg: Config =
            toml::from_str(include_str!("../config/legacy-nsgogogo.toml.example")).unwrap();
        assert_eq!(cfg.tunnel.transport, TunnelTransport::Auto);
        cfg.tunnel.enabled = true;
        cfg.tunnel.node_id = "node-a".into();
        cfg.tunnel.peer_id = "node-b".into();
        cfg.tunnel.forward_groups = vec!["foreign".into()];
        cfg.tunnel.peer_addr = Some("203.0.113.5:28443".into());
        cfg.tunnel.listen = "0.0.0.0:28443".into();
        cfg.tunnel.key_file = "/tmp/nsgg-test-tunnel.key".into();
        cfg.validate().unwrap();
        // 隧道同端口同时绑定 TCP 与 UDP，不能与 DoH/DoT/DoQ 等端口重复。
        cfg.tunnel.listen = format!("0.0.0.0:{}", cfg.server.doh_port);
        assert!(cfg.validate().is_err());
        cfg.tunnel.listen = "0.0.0.0:28443".into();
        let toml_h3 = include_str!("../config/legacy-nsgogogo.toml.example").replace(
            "enabled = false\n# transport",
            "enabled = false\ntransport = \"h3\"\n# transport",
        );
        let parsed: Config = toml::from_str(&toml_h3).unwrap();
        assert_eq!(parsed.tunnel.transport, TunnelTransport::H3);
        assert_eq!(TunnelTransport::Auto.as_str(), "auto");
    }

    #[test]
    fn custom_groups_and_views_deserialize() {
        #[derive(serde::Deserialize)]
        struct Doc {
            groups: GroupsConfig,
            views: Vec<ViewConfig>,
            abuse: AbuseConfig,
        }
        let doc: Doc = toml::from_str(
            r#"
[groups]
domestic = ["alidns"]
foreign = ["cloudflare"]
child = ["cloudflare", "google"]

[abuse]
enabled = true
prefix_qps = 123.0

[[views]]
name = "office"
cidrs = ["203.0.113.0/24"]
foreign_group = "child"
ecs = false
rate_limit_qps = 10.0
rate_limit_burst = 20.0
"#,
        )
        .unwrap();
        assert_eq!(doc.groups.custom["child"], vec!["cloudflare", "google"]);
        assert_eq!(doc.views[0].foreign_group.as_deref(), Some("child"));
        assert_eq!(doc.views[0].ecs, Some(false));
        assert!(doc.abuse.enabled);
        assert_eq!(doc.abuse.prefix_qps, 123.0);
        assert_eq!(doc.abuse.prefix_burst, 6000.0);
    }

    #[test]
    fn upstream_override_file_applies_url_host_and_bootstrap() {
        let dir = std::env::temp_dir().join(format!(
            "nsgg-upstream-override-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("overrides.json");
        std::fs::write(
            &path,
            r#"{
              "alidns": {"url": "https://dns.alidns.com/dns-query?x=1", "bootstrap": "223.5.5.5:443"},
              "google": {"url": "https://dns.google/dns-query?x=2", "bootstrap": "8.8.8.8:443"}
            }"#,
        )
        .unwrap();
        let mut cfg: Config =
            toml::from_str(include_str!("../config/legacy-nsgogogo.toml.example")).unwrap();
        cfg.panel.upstream_override_file = Some(path.clone());
        let applied = cfg.apply_upstream_overrides().unwrap();
        assert!(applied >= 4);
        let alidns = cfg.upstreams.iter().find(|u| u.name == "alidns").unwrap();
        assert_eq!(
            alidns.url.as_deref(),
            Some("https://dns.alidns.com/dns-query?x=1")
        );
        assert_eq!(alidns.bootstrap, "223.5.5.5:443");
        let google = cfg.upstreams.iter().find(|u| u.name == "google").unwrap();
        assert_eq!(google.bootstrap, "8.8.8.8:443");
        std::fs::write(&path, r#"{"alidns":{"url":"http://bad"}}"#).unwrap();
        let mut bad: Config =
            toml::from_str(include_str!("../config/legacy-nsgogogo.toml.example")).unwrap();
        bad.panel.upstream_override_file = Some(path);
        assert!(bad.apply_upstream_overrides().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}


/// 在给定运行根目录下生成 Windows 默认配置文本（纯函数，Linux 单测可验证模板与路径转义）。
pub fn windows_default_config_toml_for(base: &Path, panel_port: u16) -> String {
    fn toml_path(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
    }
    let data = base.join("data");
    let cache = data.join("cache.bin");
    include_str!("../config/home.toml.example")
        .replace("panel_listen = \"0.0.0.0\"", "panel_listen = \"127.0.0.1\"")
        .replace("panel_port = 3000", &format!("panel_port = {panel_port}"))
        .replace(
            "data_dir = \"/var/lib/nsgogogo-home\"",
            &format!("data_dir = \"{}\"", toml_path(&data)),
        )
        .replace(
            "persist_path = \"/var/lib/nsgogogo-home/cache.bin\"",
            &format!("persist_path = \"{}\"", toml_path(&cache)),
        )
}

/// Windows 首次启动生成的默认配置：127.0.0.1:3000 网页面板、用户目录数据路径。
#[cfg(windows)]
pub fn windows_default_config_toml(panel_port: u16) -> String {
    windows_default_config_toml_for(&windows_base_dir(), panel_port)
}

/// 更新 TOML 文本中 `[home]` 段的 `panel_listen` / `panel_port`，保留其他配置与注释。
/// 供 Windows 小型启动窗口设置网页端口使用。
pub fn update_home_panel_toml(text: &str, listen: &str, port: u16) -> String {
    let listen_line = format!("panel_listen = \"{listen}\"");
    let port_line = format!("panel_port = {port}");
    let mut out: Vec<String> = Vec::new();
    let mut in_home = false;
    let mut seen_home = false;
    let mut wrote_listen = false;
    let mut wrote_port = false;
    let flush_missing = |out: &mut Vec<String>, wrote_listen: &mut bool, wrote_port: &mut bool| {
        if !*wrote_listen {
            out.push(listen_line.clone());
            *wrote_listen = true;
        }
        if !*wrote_port {
            out.push(port_line.clone());
            *wrote_port = true;
        }
    };
    for line in text.lines() {
        let trimmed = line.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_home {
                flush_missing(&mut out, &mut wrote_listen, &mut wrote_port);
            }
            in_home = header == "[home]";
            if in_home {
                seen_home = true;
                wrote_listen = false;
                wrote_port = false;
            }
        } else if in_home {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "panel_listen" {
                out.push(listen_line.clone());
                wrote_listen = true;
                continue;
            }
            if key == "panel_port" {
                out.push(port_line.clone());
                wrote_port = true;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if in_home {
        flush_missing(&mut out, &mut wrote_listen, &mut wrote_port);
    }
    if !seen_home {
        out.insert(0, String::new());
        out.insert(0, "[home]".to_string());
        out.insert(1, listen_line);
        out.insert(2, port_line);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 更新 TOML 文本中 `[update]` 段的 `rules_url`，保留其他配置与注释。
/// 若缺少 `[update]` 段或 `rules_url` 键则补入。
pub fn update_rules_url_toml(text: &str, url: &str) -> String {
    let escaped = url.replace('\\', "\\\\").replace('"', "\\\"");
    let rules_line = format!("rules_url = \"{escaped}\"");
    let mut out: Vec<String> = Vec::new();
    let mut in_update = false;
    let mut seen_update = false;
    let mut wrote = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_update && !wrote {
                out.push(rules_line.clone());
            }
            in_update = header == "[update]";
            if in_update {
                seen_update = true;
                wrote = false;
            }
            out.push(line.to_string());
            continue;
        }
        if in_update {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "rules_url" {
                out.push(rules_line.clone());
                wrote = true;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if in_update && !wrote {
        out.push(rules_line.clone());
    }
    if !seen_update {
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[update]".to_string());
        out.push(rules_line);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 将 `[home]` 段的 `listen` 行替换为给定地址，保留其它配置与注释；缺少该键或段时补入。
pub fn update_home_listen_toml(text: &str, listen: &str) -> String {
    let line_value = format!("listen = \"{}\"", listen.replace('\\', "\\\\").replace('\"', "\\\""));
    let mut out: Vec<String> = Vec::new();
    let mut in_home = false;
    let mut seen_home = false;
    let mut wrote = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_home && !wrote {
                out.push(line_value.clone());
            }
            in_home = header == "[home]";
            if in_home {
                seen_home = true;
                wrote = false;
            }
            out.push(line.to_string());
            continue;
        }
        if in_home {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "listen" {
                out.push(line_value.clone());
                wrote = true;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if in_home && !wrote {
        out.push(line_value.clone());
    }
    if !seen_home {
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[home]".to_string());
        out.push(line_value);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 将 `[router_overrides]` 的 `domestic` 行替换为给定的域名列表（单行数组）；保留其它配置与注释。
/// 若缺少该键则插到段末；缺少 `[router_overrides]` 段则追加。写入前调用方仍会做完整 TOML 校验。
pub fn update_router_overrides_domestic_toml(text: &str, domains: &[String]) -> String {
    let escaped: Vec<String> = domains
        .iter()
        .map(|d| format!("\"{}\"", d.replace('\\', "\\\\").replace('\"', "\\\"")))
        .collect();
    let line_value = format!("domestic = [{}]", escaped.join(", "));
    let mut out: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut seen_section = false;
    let mut wrote = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_section && !wrote {
                out.push(line_value.clone());
            }
            in_section = header == "[router_overrides]";
            if in_section {
                seen_section = true;
                wrote = false;
            }
            out.push(line.to_string());
            continue;
        }
        if in_section {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "domestic" {
                out.push(line_value.clone());
                wrote = true;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if in_section && !wrote {
        out.push(line_value.clone());
    }
    if !seen_section {
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[router_overrides]".to_string());
        out.push(line_value);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 更新 TOML 文本中 `[cache]` 段的 `optimistic`，保留其他配置与注释；缺少 `[cache]` 或键时补入。
pub fn update_cache_optimistic_toml(text: &str, optimistic: bool) -> String {
    let optimistic_line = format!("optimistic = {optimistic}");
    let mut out: Vec<String> = Vec::new();
    let mut in_cache = false;
    let mut seen_cache = false;
    let mut wrote = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_cache && !wrote {
                out.push(optimistic_line.clone());
            }
            in_cache = header == "[cache]";
            if in_cache {
                seen_cache = true;
                wrote = false;
            }
            out.push(line.to_string());
            continue;
        }
        if in_cache {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "optimistic" {
                out.push(optimistic_line.clone());
                wrote = true;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if in_cache && !wrote {
        out.push(optimistic_line.clone());
    }
    if !seen_cache {
        if out.last().is_some_and(|line| !line.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[cache]".to_string());
        out.push(optimistic_line);
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

/// 写入 `[performance].filter_aaaa`（网络体检一键开启 AAAA 过滤用），保留其它内容与注释。
pub fn update_filter_aaaa_toml(text: &str, enabled: bool) -> String {
    let line = format!("filter_aaaa = {enabled}");
    let mut out: Vec<String> = Vec::new();
    let mut in_perf = false;
    let mut seen_perf = false;
    let mut wrote = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        let header = trimmed.split('#').next().unwrap_or("").trim();
        if header.starts_with('[') {
            if in_perf && !wrote {
                out.push(line.clone());
            }
            in_perf = header == "[performance]";
            if in_perf {
                seen_perf = true;
                wrote = false;
            }
            out.push(raw.to_string());
            continue;
        }
        if in_perf {
            let key = trimmed.split('=').next().unwrap_or("").trim();
            if key == "filter_aaaa" {
                out.push(line.clone());
                wrote = true;
                continue;
            }
        }
        out.push(raw.to_string());
    }
    if in_perf && !wrote {
        out.push(line);
    }
    if !seen_perf {
        if out.last().is_some_and(|l| !l.trim().is_empty()) {
            out.push(String::new());
        }
        out.push("[performance]".to_string());
        out.push(format!("filter_aaaa = {enabled}"));
    }
    let mut result = out.join("\n");
    result.push('\n');
    result
}

#[cfg(test)]
mod windows_config_tests {

    #[test]
    fn update_filter_aaaa_toggles_and_preserves_other_settings() {
        let original = include_str!("../config/home.toml.example");
        let enabled = update_filter_aaaa_toml(original, true);
        assert!(enabled.contains("filter_aaaa = true"));
        assert!(!enabled.contains("filter_aaaa = false"));
        assert!(enabled.contains("hedge_domestic = true"));
        let reparsed = crate::config::Config::parse_str(&enabled, std::path::Path::new("."), false).unwrap();
        assert!(reparsed.performance.filter_aaaa);
        let missing = "[performance]\nhedge_delay_ms = 300\n";
        let inserted = update_filter_aaaa_toml(missing, true);
        assert!(inserted.contains("[performance]\nhedge_delay_ms = 300\nfilter_aaaa = true\n"));
    }
    use super::*;

    #[test]
    fn update_cache_optimistic_replaces_and_preserves_comments() {
        let original = include_str!("../config/home.toml.example");
        let out = update_cache_optimistic_toml(original, true);
        assert_eq!(out.matches("optimistic = true").count(), 1);
        assert!(!out.contains("optimistic = false"));
        assert!(out.contains("stale_reply_ttl_secs = 10"));
        let again = update_cache_optimistic_toml(&out, false);
        assert_eq!(again.matches("optimistic = false").count(), 1);
        assert!(!again.contains("optimistic = true"));
    }

    #[test]
    fn update_cache_optimistic_inserts_missing_key_and_section() {
        let without_key = "[cache]\nmax_entries = 1000\n";
        let out = update_cache_optimistic_toml(without_key, true);
        assert!(out.contains("[cache]\nmax_entries = 1000\noptimistic = true"));
        let no_cache = "[home]\nlisten = \"0.0.0.0\"\n";
        let out2 = update_cache_optimistic_toml(no_cache, true);
        assert!(out2.contains("[cache]\noptimistic = true"));
        assert_eq!(out2.matches("[cache]").count(), 1);
    }

    #[test]
    fn update_home_listen_replaces_only_home_listen_and_roundtrips() {
        let original = include_str!("../config/home.toml.example");
        let out = update_home_listen_toml(original, "127.0.0.1");
        assert!(out.lines().any(|l| l == "listen = \"127.0.0.1\""));
        assert!(out.lines().any(|l| l.starts_with("panel_listen = \"0.0.0.0\"") || l.starts_with("panel_listen = \"")));
        let cfg = Config::parse_str(&out, std::path::Path::new("."), false).expect("parses");
        assert_eq!(cfg.home.listen, "127.0.0.1");
        let original_cfg = Config::parse_str(original, std::path::Path::new("."), false).expect("orig parses");
        assert_eq!(cfg.home.panel_listen, original_cfg.home.panel_listen);
        let no_key = "[home]\npanel_listen = \"127.0.0.1\"\n[other]\nx = 1\n";
        let out2 = update_home_listen_toml(no_key, "127.0.0.1");
        assert!(out2.contains("panel_listen = \"127.0.0.1\"\nlisten = \"127.0.0.1\"\n[other]"));
    }

    #[test]
    fn update_router_overrides_domestic_replaces_line_and_roundtrips() {
        let original = include_str!("../config/home.toml.example");
        let domains = vec![
            "www.apple.com".to_string(),
            "support.apple.com".to_string(),
            "www.icloud.com".to_string(),
            "www.bing.com".to_string(),
        ];
        let out = update_router_overrides_domestic_toml(original, &domains);
        assert!(out.contains("domestic = [\"www.apple.com\", \"support.apple.com\", \"www.icloud.com\", \"www.bing.com\"]"));
        assert!(out.contains("foreign = []"));
        assert_eq!(out.matches("domestic = [\"www.apple.com\"").count(), 1);
        assert!(out.contains("domestic = [\"alidns\", \"dnspod\"]"));
        let base = std::path::Path::new(".");
        let cfg = Config::parse_str(&out, base, false).expect("updated toml parses");
        assert_eq!(cfg.router_overrides.domestic, domains);
        // 缺键时插入到段内；不破坏其它段
        let no_key = "[home]\nlisten = \"0.0.0.0\"\n[router_overrides]\nforeign = []\n";
        let out2 = update_router_overrides_domestic_toml(no_key, &domains);
        assert!(out2.contains("foreign = []\ndomestic = ["));
        let no_sec = "[home]\nlisten = \"0.0.0.0\"\n";
        let out3 = update_router_overrides_domestic_toml(no_sec, &["example.cn".to_string()]);
        assert!(out3.contains("[router_overrides]\ndomestic = [\"example.cn\"]"));
    }

    #[test]
    fn update_rules_url_preserves_rest_and_roundtrips() {
        let original = include_str!("../config/home.toml.example");
        let url = "https://example.com/custom-domains.txt";
        let out = update_rules_url_toml(original, url);
        assert_eq!(out.matches("rules_url =").count(), 1);
        assert!(out.contains("rules_url = \"https://example.com/custom-domains.txt\""));
        assert!(out.contains("auto_install ="));
        let cfg = Config::parse_str(&out, Path::new("/tmp"), false).unwrap();
        assert_eq!(cfg.update.rules_url, url);
    }

    #[test]
    fn update_rules_url_inserts_missing_section() {
        let template = include_str!("../config/home.toml.example");
        let lines: Vec<&str> = template.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.trim() == "[update]")
            .expect("template has [update]");
        let end = lines
            .iter()
            .position(|line| line.trim() == "[[upstreams]]")
            .expect("template has [[upstreams]]");
        let text = lines
            .iter()
            .enumerate()
            .filter(|(index, _)| *index < start || *index >= end)
            .map(|(_, line)| *line)
            .collect::<Vec<_>>()
            .join("\n");
        let out = update_rules_url_toml(&text, "https://example.com/rules.txt");
        assert!(out.contains("[update]\nrules_url = \"https://example.com/rules.txt\""));
        let cfg = Config::parse_str(&out, Path::new("/tmp"), false).unwrap();
        assert_eq!(cfg.update.rules_url, "https://example.com/rules.txt");
    }

    fn strip_home_section(text: &str) -> String {
        let start = text.find("[home]").expect("template has [home]");
        let next = text[start..]
            .find("\n[")
            .map(|i| start + i + 1)
            .expect("template has section after [home]");
        format!("{}{}", &text[..start], &text[next..])
    }

    #[test]
    fn update_home_panel_toml_replaces_and_preserves_rest() {
        let base = Path::new(r"C:\Test Home");
        let template = windows_default_config_toml_for(base, 8080)
            .replace("panel_listen = \"127.0.0.1\"", "panel_listen = \"0.0.0.0\"");
        let out = update_home_panel_toml(&template, "127.0.0.1", 3001);
        assert!(out.contains("panel_port = 3001\n"));
        assert!(out.contains("panel_listen = \"127.0.0.1\"\n"));
        assert!(!out.contains("panel_port = 8080"));
        assert!(out.contains("# NSGoGoGo Home 示例配置"));
        let cfg = Config::parse_str(&out, Path::new("."), false).expect("updated config valid");
        assert_eq!(cfg.home.panel_port, 3001);
        assert_eq!(cfg.home.panel_listen, "127.0.0.1");
        assert_eq!(cfg.home.dns_port, 53);
        assert_eq!(cfg.home.listen, "0.0.0.0");
    }

    #[test]
    fn update_home_panel_toml_inserts_missing_keys_and_section() {
        let base = Path::new(r"C:\Test Home");
        let template = windows_default_config_toml_for(base, 3000);
        let missing_keys: String = template
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !(t.starts_with("panel_listen") || t.starts_with("panel_port"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let out = update_home_panel_toml(&missing_keys, "127.0.0.1", 3002);
        let cfg = Config::parse_str(&out, Path::new("."), false).expect("inserted keys valid");
        assert_eq!(cfg.home.panel_port, 3002);
        assert_eq!(cfg.home.panel_listen, "127.0.0.1");

        let no_home = strip_home_section(&template);
        assert!(!no_home.contains("[home]"));
        let out2 = update_home_panel_toml(&no_home, "127.0.0.1", 3003);
        assert!(out2.starts_with("[home]\npanel_listen = \"127.0.0.1\"\npanel_port = 3003\n"));
        let cfg2 = Config::parse_str(&out2, Path::new("."), false).expect("inserted section valid");
        assert_eq!(cfg2.home.panel_port, 3003);
        assert_eq!(cfg2.home.panel_listen, "127.0.0.1");
    }

    #[test]
    fn windows_default_template_is_valid_with_user_paths() {
        let base = Path::new(r"C:\Users\测试 用户\AppData\Local\NSGoGoGo Home");
        let text = windows_default_config_toml_for(base, 3000);
        assert!(text.contains("panel_listen = \"127.0.0.1\""));
        assert!(text.contains("panel_port = 3000"));
        let expected_dir = format!(
            "data_dir = \"{}\"",
            base.join("data").to_string_lossy().replace('\\', "\\\\")
        );
        assert!(text.contains(&expected_dir), "missing escaped data_dir: {expected_dir}");
        let expected_cache = format!(
            "persist_path = \"{}\"",
            base.join("data")
                .join("cache.bin")
                .to_string_lossy()
                .replace('\\', "\\\\")
        );
        assert!(text.contains(&expected_cache), "missing escaped persist_path: {expected_cache}");
        let cfg = Config::parse_str(&text, Path::new("."), false).expect("windows default template valid");
        assert_eq!(cfg.home.panel_port, 3000);
        assert_eq!(cfg.home.panel_listen, "127.0.0.1");
        assert_eq!(cfg.home.dns_port, 53);
        assert_eq!(cfg.home.udp_workers, 0);
        let resolved = cfg.home.data_dir.to_string_lossy();
        assert!(resolved.contains("NSGoGoGo Home") && resolved.ends_with("data"), "resolved={resolved}");
    }

    #[test]
    fn keep_hot_defaults_false_and_validates_ranges() {
        let perf = PerformanceConfig::default();
        assert!(!perf.keep_hot);
        assert_eq!(perf.keep_hot_window_secs, 120);
        assert_eq!(perf.keep_hot_min_hits, 3);
        assert_eq!(perf.keep_hot_min_ttl_secs, 30);
        assert_eq!(perf.keep_hot_max_keys, 64);
        let template = include_str!("../config/home.toml.example");
        let mut cfg = Config::parse_str(template, Path::new("."), false).unwrap();
        assert!(!cfg.performance.keep_hot);
        let enabled = template.replace("keep_hot = false", "keep_hot = true");
        let parsed = Config::parse_str(&enabled, Path::new("."), false).unwrap();
        assert!(parsed.performance.keep_hot);
        cfg.performance.keep_hot_window_secs = 0;
        assert!(cfg.validate().is_err());
        cfg.performance.keep_hot_window_secs = 120;
        cfg.performance.keep_hot_min_hits = 0;
        assert!(cfg.validate().is_err());
        cfg.performance.keep_hot_min_hits = 3;
        cfg.performance.keep_hot_min_ttl_secs = 0;
        assert!(cfg.validate().is_err());
        cfg.performance.keep_hot_min_ttl_secs = 30;
        cfg.performance.keep_hot_max_keys = 0;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn filter_aaaa_defaults_false_and_roundtrips_true() {
        assert!(!PerformanceConfig::default().filter_aaaa);
        let text = std::fs::read_to_string(Path::new("config/home.toml.example")).unwrap();
        let cfg = Config::parse_str(&text, Path::new("."), false).unwrap();
        assert!(!cfg.performance.filter_aaaa);
        assert!(text.contains("filter_aaaa = false"));
        let enabled = text.replace("filter_aaaa = false", "filter_aaaa = true");
        let reparsed = Config::parse_str(&enabled, Path::new("."), false).unwrap();
        assert!(reparsed.performance.filter_aaaa);
    }

    #[test]
    fn hedge_domestic_defaults_true_and_roundtrips_false() {
        assert!(PerformanceConfig::default().hedge_domestic);
        assert_eq!(PerformanceConfig::default().hedge_delay_ms, 300);
        let text = std::fs::read_to_string(Path::new("config/home.toml.example")).unwrap();
        let cfg = Config::parse_str(&text, Path::new("."), false).unwrap();
        assert!(cfg.performance.hedge_domestic);
        let legacy = text.replace("hedge_domestic = true\n", "");
        let legacy_cfg = Config::parse_str(&legacy, Path::new("."), false).unwrap();
        assert!(legacy_cfg.performance.hedge_domestic);
        assert_eq!(legacy_cfg.performance.hedge_delay_ms, 300);
        let disabled = text.replace("hedge_domestic = true", "hedge_domestic = false");
        let reparsed = Config::parse_str(&disabled, Path::new("."), false).unwrap();
        assert!(!reparsed.performance.hedge_domestic);
    }

    #[test]
    fn upstream_proxy_accepts_direct_and_system_only_for_doh() {
        assert_eq!(normalize_upstream_proxy("doh", "direct").unwrap(), "direct");
        assert_eq!(normalize_upstream_proxy("doh", "SYSTEM").unwrap(), "system");
        assert!(normalize_upstream_proxy("udp", "direct").is_err());
        assert!(normalize_upstream_proxy("doh", "socks5h://127.0.0.1:1070").is_ok());
    }

    #[test]
    fn updated_windows_template_roundtrips_port_change() {
        let base = Path::new(r"C:\NSGoGoGo Home");
        let text = windows_default_config_toml_for(base, 3000);
        let out = update_home_panel_toml(&text, "127.0.0.1", 3001);
        let cfg = Config::parse_str(&out, Path::new("."), false).expect("round-trip config valid");
        assert_eq!(cfg.home.panel_port, 3001);
        assert_eq!(cfg.home.panel_listen, "127.0.0.1");
        assert_eq!(cfg.home.dns_port, 53);
    }
}

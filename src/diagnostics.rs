//! 高级 DNS 诊断（面板工具箱）的数据结构与只读探测辅助说明。
//!
//! 诊断请求不读取/写入 DNS 缓存，也不写入查询日志；逐个上游对比时不改动上游健康统计。

use serde::Serialize;

/// 诊断应答中的一条记录（OPT 等伪记录不包含在内）。
#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseAnswer {
    pub name: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub ttl: u32,
    pub value: String,
}

/// 一次诊断尝试（一个上游、或本机 hosts/条件转发）。
#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseAttempt {
    /// 上游名称；本机 hosts 为 `hosts`，条件转发为转发地址。
    pub upstream: String,
    /// 上游协议；本机规则为 `local`。
    pub protocol: String,
    /// 是否收到可解析的 DNS 响应（NXDOMAIN 等负向但合法响应仍为 true）。
    pub ok: bool,
    pub rcode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub latency_ms: f64,
    /// 最多保留前 [`MAX_DIAGNOSE_ANSWERS`] 条应答，防止超大应答撑爆面板。
    pub answers: Vec<DiagnoseAnswer>,
    pub answers_total: usize,
}

/// 一次完整诊断输出。
#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseReport {
    pub mode: String,
    pub rule: String,
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    pub hedge: bool,
    pub fallback: bool,
    pub attempts: Vec<DiagnoseAttempt>,
    pub total_ms: f64,
}

/// 单个诊断最多返回的应答条数（其余在 answers_total 中计数）。
pub const MAX_DIAGNOSE_ANSWERS: usize = 64;

/// 限制“并发对比全部上游”的最大上游数量，避免异常配置把面板请求放大。
pub const MAX_DIAGNOSE_UPSTREAMS: usize = 64;

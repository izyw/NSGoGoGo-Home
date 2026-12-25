//! 查询决策追踪：记录一次解析走过的路由规则、分组、上游、并发选择结果与阶段耗时。
//!
//! 该结构附加在内存查询日志条目中（不写磁盘），用于面板展示和 CSV 导出。

use serde::Serialize;

fn is_false(v: &bool) -> bool {
    !*v
}

/// 附加到查询记录的轻量决策追踪。
#[derive(Debug, Clone, Default, Serialize)]
pub struct QueryTrace {
    /// 路由规则：如 `domestic_suffix`、`override_foreign`、`default_foreign`、`hosts`、`cache`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// 命中的上游分组（domestic / foreign / 自定义组名）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 实际返回结果的上游名称。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// 选择结果描述：如 `balanced:positive`、`consensus:negative_quorum`、`hedge:secondary`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<String>,
    /// 本次是否启动了跨组 hedge。
    #[serde(skip_serializing_if = "is_false")]
    pub hedge: bool,
    /// 是否使用了备用组 fallback。
    #[serde(skip_serializing_if = "is_false")]
    pub fallback: bool,
    /// 缓存查询阶段耗时（毫秒）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_ms: Option<f64>,
    /// 上游查询阶段耗时（毫秒）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_ms: Option<f64>,
    /// 请求总耗时（毫秒）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_ms: Option<f64>,
}

/// 上游分组/跨组选择的决策结果，供 Resolver 组装 `QueryTrace`。
#[derive(Debug, Clone, Default)]
pub struct UpstreamDecision {
    pub group: Option<String>,
    pub upstream: Option<String>,
    pub selection: String,
    pub hedge: bool,
    pub fallback: bool,
}

impl UpstreamDecision {
    pub fn new(selection: impl Into<String>) -> Self {
        Self {
            selection: selection.into(),
            ..Self::default()
        }
    }
}

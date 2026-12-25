use std::net::IpAddr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use ipnet::IpNet;

use crate::acl::parse_allow_entry;
use crate::config::ViewConfig;

/// 编译后的客户端 View。字段使用 Arc<str>，按请求克隆时只复制引用计数。
#[derive(Debug, Clone)]
pub struct ViewDef {
    #[allow(dead_code)]
    pub id: u16,
    #[allow(dead_code)]
    pub name: Arc<str>,
    /// 缓存分区标签：由 View 名称 + 上游组 + ECS 覆盖稳定哈希得到；
    /// 热重载调整 View 顺序/内容时不会误用旧缓存（0=默认全局策略）。
    pub cache_tag: u32,
    pub cidrs: Vec<IpNet>,
    pub domestic_group: Option<Arc<str>>,
    pub foreign_group: Option<Arc<str>>,
    pub ecs: Option<bool>,
    pub rate_limit: Option<(f64, f64)>,
}

impl ViewDef {
    pub fn domestic_group(&self) -> &str {
        self.domestic_group.as_deref().unwrap_or("domestic")
    }

    pub fn foreign_group(&self) -> &str {
        self.foreign_group.as_deref().unwrap_or("foreign")
    }
}

/// FNV-1a 32 位哈希；0 保留给“无 View”，哈希为 0 时强制改为 1。
fn view_cache_tag(name: &str, domestic: &str, foreign: &str, ecs: Option<bool>) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for part in [name, domestic, foreign] {
        for byte in part.as_bytes() {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(16_777_619);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(16_777_619);
    }
    let ecs_marker = match ecs {
        None => 0u8,
        Some(false) => 1,
        Some(true) => 2,
    };
    hash ^= u32::from(ecs_marker);
    hash = hash.wrapping_mul(16_777_619);
    if hash == 0 { 1 } else { hash }
}

#[derive(Debug, Clone, Default)]
pub struct ViewsRuntime {
    views: Vec<ViewDef>,
}

impl ViewsRuntime {
    pub fn from_config(configs: &[ViewConfig]) -> Result<Self> {
        let mut views = Vec::with_capacity(configs.len());
        for (index, cfg) in configs.iter().enumerate() {
            let name = cfg.name.trim();
            if name.is_empty() {
                bail!("views[].name 不能为空");
            }
            if cfg.cidrs.is_empty() {
                bail!("views.{name}.cidrs 不能为空");
            }
            let mut cidrs = Vec::with_capacity(cfg.cidrs.len());
            for raw in &cfg.cidrs {
                cidrs.push(
                    parse_allow_entry(raw)
                        .with_context(|| format!("views.{name}.cidrs 不合法: {raw}"))?,
                );
            }
            let rate_limit = match (cfg.rate_limit_qps, cfg.rate_limit_burst) {
                (Some(qps), Some(burst)) => {
                    if qps <= 0.0 || burst <= 0.0 {
                        bail!("views.{name} 的限速参数必须大于 0");
                    }
                    Some((qps, burst))
                }
                (None, None) => None,
                _ => bail!("views.{name} 的 rate_limit_qps 与 rate_limit_burst 必须同时配置"),
            };
            let id = u16::try_from(index + 1).context("views 数量过多")?;
            let cache_tag = view_cache_tag(
                name,
                cfg.domestic_group.as_deref().unwrap_or("domestic"),
                cfg.foreign_group.as_deref().unwrap_or("foreign"),
                cfg.ecs,
            );
            views.push(ViewDef {
                id,
                name: Arc::from(name),
                cache_tag,
                cidrs,
                domestic_group: cfg.domestic_group.as_deref().map(Arc::from),
                foreign_group: cfg.foreign_group.as_deref().map(Arc::from),
                ecs: cfg.ecs,
                rate_limit,
            });
        }
        Ok(Self { views })
    }

    pub fn len(&self) -> usize {
        self.views.len()
    }

    /// 按配置顺序返回首个匹配来源 IP 的 View。
    pub fn find(&self, ip: IpAddr) -> Option<&ViewDef> {
        self.views
            .iter()
            .find(|view| view.cidrs.iter().any(|net| net.contains(&ip)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(name: &str, cidr: &str) -> ViewConfig {
        ViewConfig {
            name: name.to_string(),
            cidrs: vec![cidr.to_string()],
            domestic_group: None,
            foreign_group: None,
            ecs: None,
            rate_limit_qps: None,
            rate_limit_burst: None,
        }
    }

    #[test]
    fn first_matching_view_wins_and_keeps_id() {
        let runtime = ViewsRuntime::from_config(&[
            view("office", "203.0.113.0/24"),
            view("office2", "203.0.113.7/32"),
        ])
        .unwrap();
        let matched = runtime.find("203.0.113.7".parse().unwrap()).unwrap();
        assert_eq!(matched.id, 1);
        assert_eq!(&*matched.name, "office");
        assert!(runtime.find("198.51.100.1".parse().unwrap()).is_none());
        assert_eq!(runtime.len(), 2);
    }
}

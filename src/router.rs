use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::RouterOverrides;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Domestic,
    Foreign,
}

impl Route {
    #[allow(dead_code)]
    pub fn group(self) -> &'static str {
        match self {
            Route::Domestic => "domestic",
            Route::Foreign => "foreign",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Router {
    domestic: HashSet<String>,
    override_domestic: HashSet<String>,
    override_foreign: HashSet<String>,
    default_route: Route,
    fallback: bool,
    foreign_available: bool,
}

impl Router {
    pub fn load(
        files: &[String],
        default_route: &str,
        fallback: bool,
        foreign_available: bool,
        overrides: &RouterOverrides,
    ) -> Result<Self> {
        let mut domestic = HashSet::new();
        if files.is_empty() {
            // Home 默认内嵌国内域名后缀表，开箱即用，无需额外安装规则文件。
            let count =
                load_rules_text(&mut domestic, include_str!("../rules/domestic-domains.txt"));
            tracing::info!(domains = count, "loaded embedded domestic domain rules");
        }
        for file in files {
            let path = Path::new(file);
            let text = fs::read_to_string(path)
                .with_context(|| format!("读取国内域名规则失败: {}", path.display()))?;
            let count = load_rules_text(&mut domestic, &text);
            tracing::info!(path = %path.display(), domains = count, "loaded domestic domain rules");
        }
        let default_route = match default_route {
            "domestic" => Route::Domestic,
            "foreign" => Route::Foreign,
            other => bail!("未知的默认路由: {other}"),
        };
        let to_set = |items: &[String]| -> HashSet<String> {
            items
                .iter()
                .map(|s| normalize_domain(s))
                .filter(|s| !s.is_empty())
                .collect()
        };
        let override_domestic = to_set(&overrides.domestic);
        let override_foreign = to_set(&overrides.foreign);
        Ok(Self {
            domestic,
            override_domestic,
            override_foreign,
            default_route,
            fallback,
            foreign_available,
        })
    }

    pub fn fallback(&self) -> bool {
        self.fallback
    }

    pub fn route_for(&self, name: &str) -> Route {
        self.route_with_rule(name).0
    }

    /// 返回路由结果以及命中的规则类型，用于查询决策追踪。
    /// 规则名：override_foreign / override_domestic / domestic_suffix /
    /// default_domestic / default_foreign / fallback_domestic。
    pub fn route_with_rule(&self, name: &str) -> (Route, &'static str) {
        let normalized = normalize_domain(name);
        if normalized.is_empty() {
            return (self.default_route, self.default_rule());
        }
        if suffix_matches(&self.override_foreign, &normalized) {
            return (Route::Foreign, "override_foreign");
        }
        if suffix_matches(&self.override_domestic, &normalized) {
            return (Route::Domestic, "override_domestic");
        }
        if suffix_matches(&self.domestic, &normalized) {
            return (Route::Domestic, "domestic_suffix");
        }
        if self.default_route == Route::Foreign && !self.foreign_available && self.fallback {
            return (Route::Domestic, "fallback_domestic");
        }
        (self.default_route, self.default_rule())
    }

    fn default_rule(&self) -> &'static str {
        match self.default_route {
            Route::Domestic => "default_domestic",
            Route::Foreign => "default_foreign",
        }
    }

    #[allow(dead_code)]
    pub fn is_domestic(&self, name: &str) -> bool {
        let normalized = normalize_domain(name);
        if normalized.is_empty() {
            return false;
        }
        !suffix_matches(&self.override_foreign, &normalized)
            && (suffix_matches(&self.override_domestic, &normalized)
                || suffix_matches(&self.domestic, &normalized))
    }

    pub fn len(&self) -> usize {
        self.domestic.len()
    }

    pub fn override_count(&self) -> usize {
        self.override_domestic.len() + self.override_foreign.len()
    }
}

fn load_rules_text(domestic: &mut HashSet<String>, text: &str) -> usize {
    let mut count = 0usize;
    for line in text.lines() {
        if let Some(domain) = parse_rule_line(line) {
            domestic.insert(domain);
            count += 1;
        }
    }
    count
}

/// 校验手动下载的国内规则文本：至少 1000 条、最多 100 万条有效后缀，避免把 HTML/错误页写入。
pub fn validate_domestic_rules(text: &str) -> Result<usize> {
    let mut unique = HashSet::new();
    for line in text.lines() {
        if let Some(domain) = parse_rule_line(line) {
            if domain.len() > 253
                || domain
                    .chars()
                    .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
            {
                continue;
            }
            unique.insert(domain);
        }
    }
    let count = unique.len();
    if count < 1000 {
        bail!("规则文件有效后缀过少（{count} 条，至少需要 1000 条），可能下载到错误页面");
    }
    if count > 1_000_000 {
        bail!("规则文件有效后缀过多（{count} 条，最多允许 1000000 条）");
    }
    Ok(count)
}

fn normalize_domain(name: &str) -> String {
    name.trim()
        .trim_start_matches("*.")
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn suffix_matches(set: &HashSet<String>, normalized: &str) -> bool {
    if set.is_empty() {
        return false;
    }
    let bytes = normalized.as_bytes();
    let mut start = 0usize;
    loop {
        let suffix = &normalized[start..];
        if set.contains(suffix) {
            return true;
        }
        match bytes[start..].iter().position(|b| *b == b'.') {
            Some(pos) => start += pos + 1,
            None => return false,
        }
    }
}

fn parse_rule_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let token = trimmed.split_whitespace().next()?;
    let domain = if let Some(rest) = token.strip_prefix("server=/") {
        // 兼容 dnsmasq-china-list 的 server=/example.com/114.114.114.114 格式
        rest.split('/').next().unwrap_or("")
    } else if let Some(rest) = token.strip_prefix("domain:") {
        rest
    } else {
        token
    };
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() || domain.contains('/') {
        None
    } else {
        Some(domain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router() -> Router {
        Router {
            domestic: ["baidu.com", "qq.com", "xn--fiqs8s"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            override_domestic: HashSet::new(),
            override_foreign: HashSet::new(),
            default_route: Route::Foreign,
            fallback: true,
            foreign_available: true,
        }
    }

    #[test]
    fn suffix_matching_works() {
        let r = router();
        assert!(r.is_domestic("baidu.com"));
        assert!(r.is_domestic("www.baidu.com."));
        assert!(r.is_domestic("a.b.qq.com"));
        assert!(!r.is_domestic("notbaidu.com"));
        assert!(!r.is_domestic("baidu.com.evil.example"));
        assert_eq!(r.route_for("www.baidu.com"), Route::Domestic);
        assert_eq!(r.route_for("example.com"), Route::Foreign);
    }

    #[test]
    fn falls_back_to_domestic_without_foreign_group() {
        let mut r = router();
        r.foreign_available = false;
        assert_eq!(r.route_for("example.com"), Route::Domestic);
    }

    #[test]
    fn overrides_take_precedence() {
        let mut r = router();
        r.override_foreign.insert("baidu.com".into());
        r.override_domestic.insert("example.com".into());
        assert_eq!(r.route_for("www.baidu.com"), Route::Foreign);
        assert_eq!(r.route_for("api.example.com"), Route::Domestic);
        assert_eq!(r.route_for("other.com"), Route::Foreign);
    }

    #[test]
    fn loads_embedded_domestic_rules_when_no_files_configured() {
        let router = Router::load(&[], "foreign", true, true, &RouterOverrides::default()).unwrap();
        assert!(router.len() > 10_000);
        assert_eq!(router.route_for("www.baidu.com"), Route::Domestic);
        assert_eq!(router.route_for("www.google.com"), Route::Foreign);
    }

    #[test]
    fn parses_dnsmasq_rule_line() {
        assert_eq!(
            parse_rule_line("server=/example.com/114.114.114.114").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            parse_rule_line("domain:test.cn # comment").as_deref(),
            Some("test.cn")
        );
        assert_eq!(parse_rule_line("# comment"), None);
    }
    #[test]
    fn route_with_rule_reports_matched_rule() {
        let overrides = RouterOverrides {
            domestic: vec!["example.com".into()],
            foreign: vec!["www.baidu.com".into()],
        };
        let r = Router::load(&[], "foreign", true, true, &overrides).unwrap();
        assert_eq!(
            r.route_with_rule("www.example.com"),
            (Route::Domestic, "override_domestic")
        );
        assert_eq!(
            r.route_with_rule("www.baidu.com"),
            (Route::Foreign, "override_foreign")
        );
        assert_eq!(
            r.route_with_rule("www.google.com"),
            (Route::Foreign, "default_foreign")
        );
        let fallback = Router::load(&[], "foreign", true, false, &RouterOverrides::default()).unwrap();
        assert_eq!(
            fallback.route_with_rule("www.google.com"),
            (Route::Domestic, "fallback_domestic")
        );
    }

    #[test]
    fn validates_downloaded_domestic_rules() {
        let mut text = String::from("# comment\n");
        for i in 0..1200 {
            text.push_str(&format!("dom{i}.example.cn\n"));
        }
        assert_eq!(validate_domestic_rules(&text).unwrap(), 1200);
        assert!(validate_domestic_rules("<html>error</html>").is_err());
        assert!(validate_domestic_rules("a.cn\nb.cn\n").is_err());
    }

}

//! 打开网页体验体检：从运行 NSGoGoGo Home 的设备出发，测常用网站的真实感知路径。
//!
//! 每个站点依次测量：绕过缓存的真实分流 DNS（A + AAAA 并发）、IPv4 候选 IP 的 TCP 连接、
//! HTTPS 首字节（TTFB，包含 TCP + TLS + 服务端首包）以及 IPv6 的 TCP 连通性。
//! 这里只做用户手动触发的主动探测：不写查询日志/缓存，结果只返回给面板；HTTP 探测不走代理，
//! 因为用户浏览器打开网页的链路是 Home 所在设备直连目标站点（国外站点需要客户端代理时该项失败属正常）。

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hickory_server::proto::op::{Message, MessageType, OpCode, Query};
use hickory_server::proto::rr::{Name, RecordType};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::diagnostics::DiagnoseAnswer;
use crate::ecs::is_public_ip;
use crate::resolver::Resolver;
use crate::util::unix_ms;

/// 默认体检站点：国内 4 个 + 国外 4 个。
pub const DEFAULT_DOMAINS: &[&str] = &[
    "www.baidu.com",
    "www.taobao.com",
    "www.bilibili.com",
    "www.jd.com",
    "www.microsoft.com",
    "www.apple.com",
    "www.cloudflare.com",
    "www.amazon.com",
];
pub const MAX_DOMAINS: usize = 12;
const MAX_IPV4_PROBES: usize = 4;
const MAX_IPV6_PROBES: usize = 2;
const TARGET_CONCURRENCY: usize = 4;
const TARGET_TIMEOUT_SECS: u64 = 9;
const TCP_TIMEOUT_MS: u64 = 1500;
const IPV6_TCP_TIMEOUT_MS: u64 = 1200;
const HTTP_TIMEOUT_MS: u64 = 3500;
const HTTP_CONNECT_TIMEOUT_MS: u64 = 1500;
const DNS_SLOW_MS: f64 = 300.0;
const TTFB_SLOW_MS: f64 = 1500.0;

#[derive(Debug, Clone, Serialize)]
pub struct ExperienceIpResult {
    pub ip: String,
    pub family: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExperienceTargetResult {
    pub domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// 冷 DNS 查询耗时（毫秒，A 记录），走当前真实分流，不读缓存。
    pub dns_ms: f64,
    pub dns_ok: bool,
    pub dns_rcode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_ip: Option<String>,
    pub ips: Vec<ExperienceIpResult>,
    pub ipv6_answers: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6_ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6_connect_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipv6_error: Option<String>,
    /// AAAA 存在但 IPv6 TCP 连接超时（而不是立刻网络不可达）；只有这种情况才建议排查 IPv6。
    pub ipv6_timed_out: bool,
    /// 面板映射为本地化建议：dns_failed / dns_slow / no_ipv4 / connect_failed /
    /// https_failed / ttfb_slow / ipv6_issue / timeout。
    pub advice: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExperienceSummary {
    pub total: usize,
    pub dns_ok: usize,
    pub reachable: usize,
    pub failed: usize,
    pub dns_slow: usize,
    pub ipv6_issues: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_p50_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_p50_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExperienceReport {
    pub generated_at_ms: u64,
    pub duration_ms: f64,
    pub default_domains: Vec<String>,
    pub summary: ExperienceSummary,
    pub targets: Vec<ExperienceTargetResult>,
}

/// 校验并规范化面板提交的域名列表；空输入返回默认站点。
pub fn normalize_domains(raw: Option<&[String]>) -> Result<Vec<String>, String> {
    let mut input: Vec<String> = Vec::new();
    if let Some(items) = raw {
        for item in items {
            for part in item.split(|c: char| c == ',' || c == '，' || c == ';' || c.is_whitespace()) {
                let part = part.trim();
                if !part.is_empty() {
                    input.push(part.to_string());
                }
            }
        }
    }
    let use_default = input.is_empty();
    let source: Vec<String> = if use_default {
        DEFAULT_DOMAINS.iter().map(|d| (*d).to_string()).collect()
    } else {
        input
    };
    if source.len() > MAX_DOMAINS {
        return Err(format!("最多一次体检 {MAX_DOMAINS} 个站点"));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(source.len());
    for raw_domain in source {
        let domain = normalize_one(&raw_domain)?;
        if seen.insert(domain.clone()) {
            out.push(domain);
        }
    }
    if out.is_empty() {
        return Err("没有可测试的域名".to_string());
    }
    Ok(out)
}

fn normalize_one(raw: &str) -> Result<String, String> {
    let mut value = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if let Some(rest) = value.strip_prefix("https://").or_else(|| value.strip_prefix("http://")) {
        value = rest.split('/').next().unwrap_or("").to_string();
    }
    if value.is_empty()
        || value.len() > 253
        || value.parse::<IpAddr>().is_ok()
        || !value.contains('.')
        || value.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    {
        return Err(format!("无效域名: {raw}"));
    }
    Ok(value)
}

struct DnsOutcome {
    ok: bool,
    rcode: String,
    error: Option<String>,
    latency_ms: f64,
    rule: Option<String>,
    group: Option<String>,
    upstream: Option<String>,
    answers: Vec<DiagnoseAnswer>,
}

async fn dns_lookup(resolver: &Resolver, domain: &str, rtype: RecordType) -> DnsOutcome {
    let name = match Name::from_ascii(format!("{domain}.")) {
        Ok(name) => name,
        Err(err) => {
            return DnsOutcome {
                ok: false,
                rcode: "ERROR".to_string(),
                error: Some(format!("域名无效: {err}")),
                latency_ms: 0.0,
                rule: None,
                group: None,
                upstream: None,
                answers: Vec::new(),
            };
        }
    };
    let mut msg = Message::new(rand::random::<u16>(), MessageType::Query, OpCode::Query);
    msg.add_query(Query::query(name, rtype));
    msg.metadata.recursion_desired = true;
    match resolver
        .diagnose(&msg, IpAddr::V4(Ipv4Addr::LOCALHOST), "auto", None)
        .await
    {
        Ok(report) => {
            let attempt = report.attempts.first();
            let rcode = attempt
                .map(|item| item.rcode.clone())
                .unwrap_or_else(|| "ERROR".to_string());
            let mut error = attempt.and_then(|item| item.error.clone());
            if error.is_none() && rcode != "NOERROR" {
                error = Some(format!("RCODE {rcode}"));
            }
            DnsOutcome {
                ok: attempt.is_some_and(|item| item.ok) && rcode == "NOERROR",
                rcode,
                error,
                latency_ms: round_ms(report.total_ms),
                rule: Some(report.rule),
                group: Some(report.group),
                upstream: attempt.map(|item| item.upstream.clone()),
                answers: attempt.map(|item| item.answers.clone()).unwrap_or_default(),
            }
        }
        Err(err) => DnsOutcome {
            ok: false,
            rcode: "ERROR".to_string(),
            error: Some(truncate(&format!("{err:#}"), 180)),
            latency_ms: 0.0,
            rule: None,
            group: None,
            upstream: None,
            answers: Vec::new(),
        },
    }
}

fn unique_public_ips(answers: &[DiagnoseAnswer], want_v6: bool) -> Vec<IpAddr> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for answer in answers {
        let Ok(ip) = answer.value.parse::<IpAddr>() else {
            continue;
        };
        let matches_family = if want_v6 {
            matches!(ip, IpAddr::V6(_))
        } else {
            matches!(ip, IpAddr::V4(_))
        };
        if matches_family && is_public_ip(ip) && seen.insert(ip) {
            out.push(ip);
        }
    }
    out
}

async fn probe_ipv4(domain: &str, ip: Ipv4Addr) -> ExperienceIpResult {
    let addr = SocketAddr::new(IpAddr::V4(ip), 443);
    let connect_started = Instant::now();
    let connect_result = tokio::time::timeout(
        Duration::from_millis(TCP_TIMEOUT_MS),
        TcpStream::connect(addr),
    )
    .await;
    let connect_ms = round_ms(connect_started.elapsed().as_secs_f64() * 1000.0);
    match connect_result {
        Ok(Ok(stream)) => drop(stream),
        Ok(Err(err)) => {
            return ExperienceIpResult {
                ip: ip.to_string(),
                family: "v4".to_string(),
                connect_ms: Some(connect_ms),
                ttfb_ms: None,
                status: None,
                ok: false,
                error: Some(truncate(&format!("TCP 失败: {err}"), 160)),
            };
        }
        Err(_) => {
            return ExperienceIpResult {
                ip: ip.to_string(),
                family: "v4".to_string(),
                connect_ms: None,
                ttfb_ms: None,
                status: None,
                ok: false,
                error: Some("TCP 连接超时".to_string()),
            };
        }
    }

    let builder = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(HTTP_TIMEOUT_MS))
        .connect_timeout(Duration::from_millis(HTTP_CONNECT_TIMEOUT_MS))
        .resolve(domain, addr)
        .user_agent("NSGoGoGo-Home-Experience/1.0");
    let client = match builder.build() {
        Ok(client) => client,
        Err(err) => {
            return ExperienceIpResult {
                ip: ip.to_string(),
                family: "v4".to_string(),
                connect_ms: Some(connect_ms),
                ttfb_ms: None,
                status: None,
                ok: false,
                error: Some(truncate(&format!("HTTPS 客户端失败: {err}"), 160)),
            };
        }
    };
    let started = Instant::now();
    let response = client
        .get(format!("https://{domain}/"))
        .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml,*/*;q=0.8")
        .send()
        .await;
    match response {
        Ok(resp) => ExperienceIpResult {
            ip: ip.to_string(),
            family: "v4".to_string(),
            connect_ms: Some(connect_ms),
            ttfb_ms: Some(round_ms(started.elapsed().as_secs_f64() * 1000.0)),
            status: Some(resp.status().as_u16()),
            ok: true,
            error: None,
        },
        Err(err) => ExperienceIpResult {
            ip: ip.to_string(),
            family: "v4".to_string(),
            connect_ms: Some(connect_ms),
            ttfb_ms: Some(round_ms(started.elapsed().as_secs_f64() * 1000.0)),
            status: None,
            ok: false,
            error: Some(truncate(&format!("HTTPS/TLS 失败: {err}"), 180)),
        },
    }
}

async fn probe_ipv6_connect(ip: Ipv6Addr) -> (bool, f64, Option<String>, bool) {
    let addr = SocketAddr::new(IpAddr::V6(ip), 443);
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_millis(IPV6_TCP_TIMEOUT_MS),
        TcpStream::connect(addr),
    )
    .await;
    let elapsed = round_ms(started.elapsed().as_secs_f64() * 1000.0);
    match result {
        Ok(Ok(stream)) => {
            drop(stream);
            (true, elapsed, None, false)
        }
        Ok(Err(err)) => (false, elapsed, Some(truncate(&format!("{err}"), 120)), false),
        Err(_) => (false, elapsed, Some("IPv6 TCP 连接超时".to_string()), true),
    }
}

async fn probe_target(resolver: Arc<Resolver>, domain: String) -> ExperienceTargetResult {
    let (a, aaaa) = tokio::join!(
        dns_lookup(&resolver, &domain, RecordType::A),
        dns_lookup(&resolver, &domain, RecordType::AAAA)
    );
    let v4 = unique_public_ips(&a.answers, false);
    let mut v6: Vec<IpAddr> = unique_public_ips(&aaaa.answers, true);
    v6.truncate(MAX_IPV6_PROBES);
    let ipv6_answers = v6.len();

    let mut ipv6_set = JoinSet::new();
    for ip in &v6 {
        if let IpAddr::V6(v6ip) = ip {
            let v6ip = *v6ip;
            ipv6_set.spawn(probe_ipv6_connect(v6ip));
        }
    }
    let ipv6_handle = tokio::spawn(async move {
        let mut ok = false;
        let mut best: Option<f64> = None;
        let mut errors: Vec<String> = Vec::new();
        let mut timed_out = false;
        while let Some(joined) = ipv6_set.join_next().await {
            match joined {
                Ok((success, ms, err, timeout)) => {
                    if success {
                        ok = true;
                        best = Some(best.map_or(ms, |prev| prev.min(ms)));
                    } else {
                        timed_out |= timeout;
                        if let Some(err) = err {
                            errors.push(err);
                        }
                    }
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        (ok, best, errors.into_iter().next(), timed_out)
    });

    let mut ip_set = JoinSet::new();
    for (index, ip) in v4.iter().take(MAX_IPV4_PROBES).enumerate() {
        let domain = domain.clone();
        if let IpAddr::V4(v4ip) = ip {
            let v4ip = *v4ip;
            ip_set.spawn(async move { (index, probe_ipv4(&domain, v4ip).await) });
        }
    }
    let mut ips: Vec<(usize, ExperienceIpResult)> = Vec::new();
    while let Some(joined) = ip_set.join_next().await {
        if let Ok(item) = joined {
            ips.push(item);
        }
    }
    ips.sort_by_key(|(index, _)| *index);
    let ips: Vec<ExperienceIpResult> = ips.into_iter().map(|(_, item)| item).collect();

    let (ipv6_ok, ipv6_connect_ms, ipv6_error, ipv6_timed_out) = match ipv6_handle.await {
        Ok((ok, best, err, timed_out)) if ipv6_answers > 0 => {
            (Some(ok), best, if ok { None } else { err }, timed_out)
        }
        Ok(_) => (None, None, None, false),
        Err(err) => (Some(false), None, Some(format!("IPv6 检测任务失败: {err}")), false),
    };

    let best = ips
        .iter()
        .filter(|item| item.ok)
        .filter_map(|item| item.ttfb_ms.map(|ttfb| (ttfb, item.ip.clone())))
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let any_connect_ok = ips.iter().any(|item| item.connect_ms.is_some() && (item.ok || item.ttfb_ms.is_some()));
    let any_https_ok = ips.iter().any(|item| item.ok);
    let advice = classify_advice(
        a.ok,
        a.latency_ms,
        !v4.is_empty(),
        any_connect_ok,
        any_https_ok,
        best.as_ref().map(|(ttfb, _)| *ttfb),
        ipv6_answers,
        ipv6_ok,
        ipv6_timed_out,
    );

    ExperienceTargetResult {
        domain,
        group: a.group.clone(),
        rule: a.rule.clone(),
        upstream: a.upstream.clone(),
        dns_ms: a.latency_ms,
        dns_ok: a.ok,
        dns_rcode: a.rcode.clone(),
        dns_error: if a.ok { None } else { a.error.clone() },
        ttfb_ms: best.as_ref().map(|(ttfb, _)| *ttfb),
        best_ip: best.map(|(_, ip)| ip),
        ips,
        ipv6_answers,
        ipv6_ok,
        ipv6_connect_ms,
        ipv6_error,
        ipv6_timed_out,
        advice,
    }
}

/// 根据实测结果生成建议代码；保持纯函数以便单测。
#[allow(clippy::too_many_arguments)]
fn classify_advice(
    dns_ok: bool,
    dns_ms: f64,
    has_public_v4: bool,
    any_connect_ok: bool,
    any_https_ok: bool,
    best_ttfb_ms: Option<f64>,
    ipv6_answers: usize,
    ipv6_ok: Option<bool>,
    ipv6_timed_out: bool,
) -> Vec<String> {
    let mut advice = Vec::new();
    if !dns_ok {
        advice.push("dns_failed".to_string());
    } else if dns_ms >= DNS_SLOW_MS {
        advice.push("dns_slow".to_string());
    }
    if dns_ok {
        if !has_public_v4 {
            advice.push("no_ipv4".to_string());
        } else if !any_connect_ok {
            advice.push("connect_failed".to_string());
        } else if !any_https_ok {
            advice.push("https_failed".to_string());
        } else if best_ttfb_ms.is_some_and(|ms| ms >= TTFB_SLOW_MS) {
            advice.push("ttfb_slow".to_string());
        }
    }
    if ipv6_answers > 0 && ipv6_ok == Some(false) && ipv6_timed_out {
        advice.push("ipv6_issue".to_string());
    }
    advice
}

pub async fn run_experience(resolver: Arc<Resolver>, domains: Vec<String>) -> ExperienceReport {
    let started = Instant::now();
    let semaphore = Arc::new(Semaphore::new(TARGET_CONCURRENCY));
    let mut set = JoinSet::new();
    for (index, domain) in domains.iter().cloned().enumerate() {
        let permit = semaphore
            .clone()
            .acquire_owned()
            .await
            .expect("experience semaphore closed");
        let resolver = resolver.clone();
        set.spawn(async move {
            let _permit = permit;
            let result = match tokio::time::timeout(
                Duration::from_secs(TARGET_TIMEOUT_SECS),
                probe_target(resolver, domain),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => ExperienceTargetResult {
                    domain: String::new(),
                    group: None,
                    rule: None,
                    upstream: None,
                    dns_ms: 0.0,
                    dns_ok: false,
                    dns_rcode: "ERROR".to_string(),
                    dns_error: Some("体验体检超时".to_string()),
                    ttfb_ms: None,
                    best_ip: None,
                    ips: Vec::new(),
                    ipv6_answers: 0,
                    ipv6_ok: None,
                    ipv6_connect_ms: None,
                    ipv6_error: None,
                    ipv6_timed_out: false,
                    advice: vec!["timeout".to_string()],
                },
            };
            (index, result)
        });
    }
    let mut collected: Vec<(usize, ExperienceTargetResult)> = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((index, mut result)) => {
                if result.domain.is_empty() {
                    result.domain = domains.get(index).cloned().unwrap_or_default();
                }
                collected.push((index, result));
            }
            Err(err) => tracing::warn!(%err, "experience probe task failed"),
        }
    }
    collected.sort_by_key(|(index, _)| *index);
    let targets: Vec<ExperienceTargetResult> = collected.into_iter().map(|(_, item)| item).collect();
    let summary = summarize(&targets);
    ExperienceReport {
        generated_at_ms: unix_ms(),
        duration_ms: round_ms(started.elapsed().as_secs_f64() * 1000.0),
        default_domains: DEFAULT_DOMAINS.iter().map(|d| (*d).to_string()).collect(),
        summary,
        targets,
    }
}

fn summarize(targets: &[ExperienceTargetResult]) -> ExperienceSummary {
    let mut dns_ok = 0;
    let mut reachable = 0;
    let mut dns_slow = 0;
    let mut ipv6_issues = 0;
    let mut dns_values = Vec::new();
    let mut ttfb_values = Vec::new();
    for target in targets {
        if target.dns_ok {
            dns_ok += 1;
        }
        if target.ttfb_ms.is_some() {
            reachable += 1;
            ttfb_values.push(target.ttfb_ms.unwrap_or(0.0));
        }
        if target.dns_ok {
            dns_values.push(target.dns_ms);
        }
        for code in &target.advice {
            if code == "dns_slow" {
                dns_slow += 1;
            }
            if code == "ipv6_issue" {
                ipv6_issues += 1;
            }
        }
    }
    ExperienceSummary {
        total: targets.len(),
        dns_ok,
        reachable,
        failed: targets.len().saturating_sub(reachable),
        dns_slow,
        ipv6_issues,
        dns_p50_ms: percentile(&mut dns_values, 0.5),
        ttfb_p50_ms: percentile(&mut ttfb_values, 0.5),
    }
}

fn percentile(values: &mut [f64], q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pos = (values.len() - 1) as f64 * q.clamp(0.0, 1.0);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - pos.floor();
    let value = values[lo] * (1.0 - frac) + values[hi] * frac;
    Some(round_ms(value))
}

fn round_ms(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn truncate(value: &str, max_chars: usize) -> String {
    let mut out: String = value.chars().take(max_chars).collect();
    if value.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_domains_defaults_and_dedup() {
        assert_eq!(normalize_domains(None).unwrap().len(), DEFAULT_DOMAINS.len());
        assert!(normalize_domains(Some(&[])).unwrap().len() == DEFAULT_DOMAINS.len());
        let out = normalize_domains(Some(&["Example.COM., https://www.baidu.com/x,example.com".to_string()])).unwrap();
        assert_eq!(out, vec!["example.com".to_string(), "www.baidu.com".to_string()]);
    }

    #[test]
    fn normalize_domains_rejects_bad_input_and_over_limit() {
        assert!(normalize_domains(Some(&["bad domain".to_string()])).is_err());
        assert!(normalize_domains(Some(&["1.1.1.1".to_string()])).is_err());
        assert!(normalize_domains(Some(&[":".to_string()])).is_err());
        let many: Vec<String> = (0..=MAX_DOMAINS).map(|i| format!("d{i}.example.com")).collect();
        assert!(normalize_domains(Some(&many)).is_err());
    }

    #[test]
    fn classify_advice_flags_slow_dns_and_ipv6() {
        let slow = classify_advice(true, 350.0, true, true, true, Some(200.0), 2, Some(false), true);
        assert_eq!(slow, vec!["dns_slow", "ipv6_issue"]);
        let dns_failed = classify_advice(false, 10.0, false, false, false, None, 0, None, false);
        assert_eq!(dns_failed, vec!["dns_failed"]);
        let connect_failed = classify_advice(true, 20.0, true, false, false, None, 0, None, false);
        assert_eq!(connect_failed, vec!["connect_failed"]);
        let https_failed = classify_advice(true, 20.0, true, true, false, None, 0, None, false);
        assert_eq!(https_failed, vec!["https_failed"]);
        let slow_ttfb = classify_advice(true, 20.0, true, true, true, Some(1600.0), 1, Some(true), false);
        assert_eq!(slow_ttfb, vec!["ttfb_slow"]);
        let healthy = classify_advice(true, 20.0, true, true, true, Some(200.0), 0, None, false);
        assert!(healthy.is_empty());
    }

    #[test]
    fn summarize_counts_and_percentiles() {
        let mk = |domain: &str, dns_ms: f64, ttfb: Option<f64>, advice: Vec<&str>| ExperienceTargetResult {
            domain: domain.to_string(),
            group: None, rule: None, upstream: None,
            dns_ms, dns_ok: !advice.contains(&"dns_failed"), dns_rcode: "NOERROR".to_string(), dns_error: None,
            ttfb_ms: ttfb, best_ip: ttfb.map(|_| "1.1.1.1".to_string()), ips: Vec::new(),
            ipv6_answers: 0, ipv6_ok: None, ipv6_connect_ms: None, ipv6_error: None, ipv6_timed_out: false,
            advice: advice.into_iter().map(String::from).collect(),
        };
        let s = summarize(&[
            mk("a.com", 20.0, Some(100.0), vec![]),
            mk("b.com", 320.0, Some(1600.0), vec!["dns_slow", "ttfb_slow"]),
            mk("c.com", 0.0, None, vec!["dns_failed", "ipv6_issue"]),
        ]);
        assert_eq!(s.total, 3);
        assert_eq!(s.dns_ok, 2);
        assert_eq!(s.reachable, 2);
        assert_eq!(s.failed, 1);
        assert_eq!(s.dns_slow, 1);
        assert_eq!(s.ipv6_issues, 1);
        assert_eq!(s.dns_p50_ms, Some(170.0));
        assert_eq!(s.ttfb_p50_ms, Some(850.0));
    }
}

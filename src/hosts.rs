use std::collections::HashMap;
use std::net::IpAddr;

use anyhow::{Context, Result, bail};
use hickory_server::proto::op::{Edns, Message, MessageType, Metadata, ResponseCode};
use hickory_server::proto::rr::rdata::{A, AAAA};
use hickory_server::proto::rr::{RData, Record, RecordType};

use crate::config::HostRecordConfig;

#[derive(Debug, Clone)]
struct HostAddr {
    ip: IpAddr,
    ttl: u32,
}

/// 本地 hosts 静态记录。命中后直接返回 A/AAAA，不查询上游，也不依赖 ECS。
#[derive(Debug, Clone, Default)]
pub struct LocalHosts {
    records: HashMap<String, Vec<HostAddr>>,
    count: usize,
}

impl LocalHosts {
    pub fn from_config(records: &[HostRecordConfig]) -> Result<Self> {
        let mut map: HashMap<String, Vec<HostAddr>> = HashMap::new();
        let mut count = 0usize;
        for record in records {
            let name = normalize_name(&record.name);
            if name.is_empty() {
                bail!("hosts 条目缺少域名");
            }
            let ip: IpAddr = record
                .ip
                .parse()
                .with_context(|| format!("hosts 中 {name} 的 IP 不合法: {}", record.ip))?;
            if record.ttl_secs == 0 {
                bail!("hosts 中 {name} 的 ttl_secs 必须大于 0");
            }
            map.entry(name).or_default().push(HostAddr {
                ip,
                ttl: record.ttl_secs,
            });
            count += 1;
        }
        Ok(Self {
            records: map,
            count,
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// 命中本地 hosts 时返回响应；注意：已知名字但查询类型不匹配时返回 NoError/NODATA，
    /// 不会继续向公网上游泄漏该本地域名。
    pub fn resolve(&self, request: &Message) -> Option<Message> {
        let query = request.queries.first()?;
        let normalized = normalize_name(&query.name().to_string());
        let entries = self.records.get(&normalized)?;
        let qtype = query.query_type();

        let mut response = Message::new(
            request.metadata.id,
            MessageType::Response,
            request.metadata.op_code,
        );
        response.metadata = Metadata::response_from_request(&request.metadata);
        response.metadata.response_code = ResponseCode::NoError;
        response.metadata.authoritative = true;
        response.metadata.recursion_available = true;
        response.add_query(query.clone());

        match qtype {
            RecordType::A => {
                for entry in entries {
                    if let IpAddr::V4(ip) = entry.ip {
                        response.add_answer(Record::from_rdata(
                            query.name().clone(),
                            entry.ttl,
                            RData::A(A(ip)),
                        ));
                    }
                }
            }
            RecordType::AAAA => {
                for entry in entries {
                    if let IpAddr::V6(ip) = entry.ip {
                        response.add_answer(Record::from_rdata(
                            query.name().clone(),
                            entry.ttl,
                            RData::AAAA(AAAA(ip)),
                        ));
                    }
                }
            }
            _ => {}
        }
        if let Some(request_edns) = request.edns.as_ref() {
            let mut edns = Edns::new();
            edns.set_max_payload(1232);
            if request_edns.flags().dnssec_ok {
                edns.set_dnssec_ok(true);
            }
            response.edns = Some(edns);
        }
        Some(response)
    }
}

fn normalize_name(name: &str) -> String {
    name.trim().trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, MessageType, OpCode, Query};
    use hickory_server::proto::rr::Name;
    use std::str::FromStr;

    fn query(name: &str, qtype: RecordType) -> Message {
        let mut msg = Message::new(7, MessageType::Query, OpCode::Query);
        msg.add_query(Query::query(Name::from_str(name).unwrap(), qtype));
        msg.edns = Some(Edns::new());
        msg
    }

    #[test]
    fn local_hosts_answer_and_nodata() {
        let hosts = LocalHosts::from_config(&[HostRecordConfig {
            name: "nas.home.".into(),
            ip: "192.168.1.10".into(),
            ttl_secs: 60,
        }])
        .unwrap();
        let response = hosts.resolve(&query("NAS.home.", RecordType::A)).unwrap();
        assert_eq!(response.answers.len(), 1);
        assert_eq!(response.answers[0].ttl, 60);
        assert_eq!(response.metadata.response_code, ResponseCode::NoError);
        // 已知本地名字的 AAAA 返回 NODATA，而不是继续转发公网
        let nodata = hosts
            .resolve(&query("nas.home.", RecordType::AAAA))
            .unwrap();
        assert!(nodata.answers.is_empty());
        assert_eq!(nodata.metadata.response_code, ResponseCode::NoError);
        // 未知名字不命中
        assert!(
            hosts
                .resolve(&query("unknown.example.", RecordType::A))
                .is_none()
        );
    }

    #[test]
    fn local_hosts_ipv6_mixed_edns_and_case() {
        let hosts = LocalHosts::from_config(&[
            HostRecordConfig {
                name: "Host.Home.".into(),
                ip: "192.168.1.10".into(),
                ttl_secs: 30,
            },
            HostRecordConfig {
                name: "host.home".into(),
                ip: "fd00::10".into(),
                ttl_secs: 45,
            },
        ])
        .unwrap();
        assert_eq!(hosts.len(), 2);

        let a = hosts.resolve(&query("HOST.home.", RecordType::A)).unwrap();
        assert_eq!(a.answers.len(), 1);
        assert_eq!(a.answers[0].ttl, 30);

        let aaaa = hosts
            .resolve(&query("host.home.", RecordType::AAAA))
            .unwrap();
        assert_eq!(aaaa.answers.len(), 1);
        assert_eq!(aaaa.answers[0].ttl, 45);
        assert_eq!(
            aaaa.answers[0].data,
            RData::AAAA(AAAA("fd00::10".parse().unwrap()))
        );

        // 带 DO 位的请求，响应 OPT 保留 DO；不带 EDNS 的请求不生成 OPT。
        let mut do_query = query("host.home.", RecordType::A);
        do_query.edns.as_mut().unwrap().set_dnssec_ok(true);
        let do_response = hosts.resolve(&do_query).unwrap();
        assert!(do_response.edns.as_ref().unwrap().flags().dnssec_ok);

        let mut plain = query("host.home.", RecordType::A);
        plain.edns = None;
        let plain_response = hosts.resolve(&plain).unwrap();
        assert!(plain_response.edns.is_none());
    }
}

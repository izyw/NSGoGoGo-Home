use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EcsKey {
    None,
    V4(u32, u8),
    V6(u128, u8),
}

impl EcsKey {
    pub fn prefix_len(self) -> Option<u8> {
        match self {
            Self::None => None,
            Self::V4(_, prefix) | Self::V6(_, prefix) => Some(prefix),
        }
    }

    /// 将当前 ECS 子网放宽到更短前缀（prefix 必须不大于当前前缀）；地址按新前缀掩码。
    pub fn broadened(self, prefix: u8) -> Option<Self> {
        match self {
            Self::None => None,
            Self::V4(addr, current) if prefix <= current && prefix <= 32 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                Some(Self::V4(addr & mask, prefix))
            }
            Self::V6(addr, current) if prefix <= current && prefix <= 128 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                Some(Self::V6(addr & mask, prefix))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EcsSettings {
    pub enabled: bool,
    pub ipv4_prefix: u8,
    pub ipv6_prefix: u8,
    fallback: Option<(IpAddr, u8)>,
}

impl EcsSettings {
    pub fn from_config(cfg: &crate::config::EcsConfig) -> Result<Self> {
        let fallback = match &cfg.fallback_subnet {
            Some(subnet) => {
                let net: ipnet::IpNet = subnet
                    .parse()
                    .with_context(|| format!("解析 ecs.fallback_subnet 失败: {subnet}"))?;
                Some((net.addr(), net.prefix_len()))
            }
            None => None,
        };
        Ok(Self {
            enabled: cfg.enabled,
            ipv4_prefix: cfg.ipv4_prefix.min(32),
            ipv6_prefix: cfg.ipv6_prefix.min(128),
            fallback,
        })
    }

    /// 返回带指定 enabled 状态的副本（供按客户端 Views 覆盖 ECS 开关）。
    pub fn with_enabled(&self, enabled: bool) -> Self {
        let mut out = self.clone();
        out.enabled = enabled;
        out
    }

    /// 返回 (客户端子网地址, 前缀长度)。对于内网/回环来源，使用配置的 fallback_subnet。
    pub fn for_client(&self, ip: IpAddr) -> Option<(IpAddr, u8)> {
        if !self.enabled {
            return None;
        }
        if is_public_ip(ip) {
            return Some(match ip {
                IpAddr::V4(_) => (ip, self.ipv4_prefix),
                IpAddr::V6(_) => (ip, self.ipv6_prefix),
            });
        }
        self.fallback
    }

    /// 缓存键使用的规范化 ECS 子网：按前缀掩码，同一网段共享缓存。
    pub fn cache_key(&self, ip: IpAddr) -> EcsKey {
        match self.for_client(ip) {
            None => EcsKey::None,
            Some((IpAddr::V4(v4), prefix)) => {
                let prefix = prefix.min(32);
                let raw = u32::from(v4);
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                EcsKey::V4(raw & mask, prefix)
            }
            Some((IpAddr::V6(v6), prefix)) => {
                let prefix = prefix.min(128);
                let raw = u128::from(v6);
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                EcsKey::V6(raw & mask, prefix)
            }
        }
    }
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let private = ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast();
    let cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
    let benchmark = o[0] == 198 && (18..=19).contains(&o[1]);
    let reserved = o[0] == 0 || o[0] >= 240;
    !(private || cgnat || benchmark || reserved)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let seg = ip.segments();
    let unique_local = (seg[0] & 0xfe00) == 0xfc00;
    let link_local = (seg[0] & 0xffc0) == 0xfe80;
    let documentation = seg[0] == 0x2001 && seg[1] == 0x0db8;
    let ipv4_mapped = ip.to_ipv4_mapped().is_some();
    !(unique_local || link_local || documentation || ipv4_mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_private_detection() {
        assert!(is_public_ip("1.1.1.2".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("100.64.1.1".parse().unwrap()));
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_public_ip("fd00::1".parse().unwrap()));
    }

    #[test]
    fn cache_key_masks_host_bits() {
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig {
            enabled: true,
            ipv4_prefix: 24,
            ipv6_prefix: 56,
            fallback_subnet: None,
        })
        .unwrap();
        assert_eq!(
            ecs.cache_key("1.1.1.2".parse().unwrap()),
            ecs.cache_key("1.1.1.200".parse().unwrap())
        );
        assert_ne!(
            ecs.cache_key("1.1.1.2".parse().unwrap()),
            ecs.cache_key("1.1.2.2".parse().unwrap())
        );
    }
}

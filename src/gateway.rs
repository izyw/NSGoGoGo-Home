//! 本机默认 IPv4 网关检测：用于面板「本地网关 UDP」快捷预设，让国内 DNS 查询先走路由器/运营商缓存。
//! 仅做本机只读探测，不发送 DNS 查询；检测失败返回 None。

use std::net::Ipv4Addr;

/// 读取 `/proc/net/route` 并选出默认路由中 metric 最小的网关（Linux / OpenWrt）。
fn parse_proc_net_route(content: &str) -> Option<String> {
    let mut best: Option<(u32, Ipv4Addr)> = None;
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 8 || cols[0] == "lo" {
            continue;
        }
        let Ok(destination) = u32::from_str_radix(cols[1], 16) else {
            continue;
        };
        if destination != 0 {
            continue;
        }
        let Ok(flags) = u32::from_str_radix(cols[3], 16) else {
            continue;
        };
        if flags & 0x1 == 0 {
            continue;
        }
        let Ok(raw_gateway) = u32::from_str_radix(cols[2], 16) else {
            continue;
        };
        if raw_gateway == 0 {
            continue;
        }
        let gateway = Ipv4Addr::from(raw_gateway.swap_bytes());
        if gateway.is_unspecified() || gateway.is_loopback() {
            continue;
        }
        let metric = cols[6].parse::<u32>().unwrap_or(u32::MAX);
        if best.is_none_or(|(current, _)| metric < current) {
            best = Some((metric, gateway));
        }
    }
    best.map(|(_, gateway)| gateway.to_string())
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_route_print(content: &str) -> Option<String> {
    let mut best: Option<(u32, Ipv4Addr)> = None;
    for line in content.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 || cols[0] != "0.0.0.0" || cols[1] != "0.0.0.0" {
            continue;
        }
        let Ok(gateway) = cols[2].parse::<Ipv4Addr>() else {
            continue;
        };
        if gateway.is_unspecified() || gateway.is_loopback() {
            continue;
        }
        let metric = cols[4].parse::<u32>().unwrap_or(u32::MAX);
        if best.is_none_or(|(current, _)| metric < current) {
            best = Some((metric, gateway));
        }
    }
    best.map(|(_, gateway)| gateway.to_string())
}

#[cfg(target_os = "windows")]
fn detect_windows_gateway() -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // `route.exe print -4` 比 PowerShell Get-NetRoute 快一个数量级（约 0.1–0.2s vs 2–3s），
    // 且默认路由行都是 ASCII 数字，不受系统语言影响。
    let output = Command::new("route.exe")
        .args(["print", "-4"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_windows_route_print(&text)
}

/// 读取本机浏览器系统代理（Windows 的 WinINET `ProxyEnable/ProxyServer`；其它平台不做推断）。
/// 返回 `Some(server)` 仅在代理开启时；用于网络体检提示“浏览器经代理时 DNS 不经过 Home”。
pub fn detect_system_proxy() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::Registry::{
            HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
        };
        fn wide(value: &str) -> Vec<u16> {
            value.encode_utf16().chain(std::iter::once(0)).collect()
        }
        let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
        let value_enable = wide("ProxyEnable");
        let mut enabled: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value_enable.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut enabled as *mut u32).cast(),
                &mut size,
            )
        };
        if rc != 0 || enabled == 0 {
            return None;
        }
        let value_server = wide("ProxyServer");
        let mut size = 0u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value_server.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != 0 || size == 0 {
            return Some("Windows system proxy".to_string());
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut out_size = size;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value_server.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut out_size,
            )
        };
        if rc != 0 {
            return Some("Windows system proxy".to_string());
        }
        let len = (out_size as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..len])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        Some(if text.is_empty() {
            "Windows system proxy".to_string()
        } else {
            text
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

pub fn detect_default_gateway_v4() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        detect_windows_gateway()
    }
    #[cfg(target_os = "linux")]
    {
        let content = std::fs::read_to_string("/proc/net/route").ok()?;
        parse_proc_net_route(&content)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_route_print_and_ignores_on_link() {
        let sample = "===========================================================================
Interface List
 17...80 ea 07 a3 19 b0 ......Wireless LAN
===========================================================================

IPv4 Route Table
===========================================================================
Active Routes:
Network Destination        Netmask          Gateway       Interface  Metric
          0.0.0.0          0.0.0.0      192.168.1.1      192.168.1.3     55
      192.168.1.0    255.255.255.0         On-link       192.168.1.3    311
          0.0.0.0          0.0.0.0      10.10.0.1       10.10.0.2     25
===========================================================================
";
        assert_eq!(parse_windows_route_print(sample).as_deref(), Some("10.10.0.1"));
        assert_eq!(parse_windows_route_print("no default route"), None);
    }

    #[test]
    fn parses_linux_default_route_with_lowest_metric() {
        let content = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t50\t00000000\t0\t0\t0\n\
eth1\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(parse_proc_net_route(content).as_deref(), Some("192.168.1.1"));

        let no_default = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
eth0\t0001A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\n";
        assert_eq!(parse_proc_net_route(no_default), None);
    }
}

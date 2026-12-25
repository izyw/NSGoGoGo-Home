use std::time::{SystemTime, UNIX_EPOCH};

/// 小写十六进制编码（无需额外依赖）。
pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let value = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for pair in pairs {
        out.push((value(pair[0])? << 4) | value(pair[1])?);
    }
    Some(out)
}

/// SHA-256 十六进制摘要（自动更新包校验等使用）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    hex_encode(digest.as_ref())
}

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn unix_secs() -> u64 {
    unix_ms() / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip_and_sha256_vector() {
        assert_eq!(hex_encode(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(hex_decode("00abFF").unwrap(), vec![0x00, 0xab, 0xff]);
        assert!(hex_decode("0").is_none());
        // 标准测试向量：abc 的 SHA-256
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}


/// 绑定 TCP 监听套接字并启用地址复用，避免 Windows 上旧连接处于 TIME_WAIT 时无法复用固定端口。
/// 调用方在抢占已由其它进程监听的端口前，应先用 `TcpStream::connect_timeout` 确认无人监听。
pub fn bind_tcp_listener_reuse(addr: std::net::SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let domain = if addr.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
    let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_reuse_address(true)?;
    socket.bind(&addr.into())?;
    socket.listen(1024)?;
    Ok(socket.into())
}

/// 判断本机地址端口是否有活跃监听者（能连上即认为被占用）。
fn port_has_listener(addr: std::net::SocketAddr) -> bool {
    use std::net::TcpStream;
    use std::time::Duration;
    TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok()
}

/// 从 `start` 起尝试获取可用 TCP 端口，返回第一个可用端口（默认网页端口 3000 被占用时顺延）。
/// 只有存在活跃监听者或即使启用地址复用也无法绑定时才顺延；TIME_WAIT 的残留连接不会导致端口漂移。
pub fn pick_available_port(host: std::net::IpAddr, start: u16) -> Result<u16, String> {
    use std::net::SocketAddr;
    let start = start.max(1);
    for port in start..=u16::MAX {
        let addr = SocketAddr::new(host, port);
        if port_has_listener(addr) {
            continue;
        }
        if bind_tcp_listener_reuse(addr).is_ok() {
            return Ok(port);
        }
    }
    Err(format!("从端口 {start} 起到 65535 没有可用端口"))
}

#[cfg(test)]
mod port_tests {
    use super::*;

    #[test]
    fn pick_available_port_skips_occupied_port() {
        use std::net::{IpAddr, Ipv4Addr, TcpListener};
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let occupied = held.local_addr().unwrap().port();
        let picked = pick_available_port(IpAddr::V4(Ipv4Addr::LOCALHOST), occupied).unwrap();
        assert!(picked > occupied);
        // 绑定成功验证确实可用
        let _again = TcpListener::bind((Ipv4Addr::LOCALHOST, picked)).unwrap();
    }
}

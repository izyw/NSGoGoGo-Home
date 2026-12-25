//! 明文 UDP 缓存命中快路径：
//! - 极简解析查询（单问题、A/AAAA、可选 OPT），提取缓存键与 EDNS/ECS 元数据；
//! - 缓存条目预编码 wire 模板 + TTL 偏移表，命中时只复制、修补 ID/flags/question/TTL 后直接发送，
//!   绕过 hickory `Message` 克隆、TTL 遍历与重新编码；
//! - 模板/字段任何不符合预期都返回 `None`，由原有 hickory/Resolver 路径处理（安全回退）。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use hickory_server::proto::op::Message;
use hickory_server::proto::rr::{Name, RecordType};

type TtlOffsets = Box<[(u16, u32)]>;

#[derive(Debug)]
pub struct WireTemplate {
    bytes: Box<[u8]>,
    ttl_offsets: TtlOffsets,
    question_end: u16,
}

impl WireTemplate {
    pub fn from_message(message: &Message) -> Option<Arc<Self>> {
        let wire = message.to_vec().ok()?;
        Self::from_wire(wire)
    }

    pub fn from_wire(wire: Vec<u8>) -> Option<Arc<Self>> {
        let (ttl_offsets, question_end) = parse_wire_layout(&wire)?;
        Some(Arc::new(Self {
            bytes: wire.into_boxed_slice(),
            ttl_offsets,
            question_end,
        }))
    }

    /// 复用已分配的 wire 缓冲区构建模板；解析失败时原样归还字节（缓存改存原始 wire 回退）。
    pub fn from_wire_boxed(wire: Box<[u8]>) -> Result<Arc<Self>, Box<[u8]>> {
        match parse_wire_layout(&wire) {
            Some((ttl_offsets, question_end)) => Ok(Arc::new(Self {
                bytes: wire,
                ttl_offsets,
                question_end,
            })),
            None => Err(wire),
        }
    }

    /// 完整 DNS wire（含原始 ID/问题/应答与 EDNS 段），用于缓存持久化或按需重建 `Message`。
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// 从模板保存的 wire 解码回 hickory `Message`（慢路径/差分测试/持久化）。
    pub fn decode_message(&self) -> Option<Message> {
        Message::from_vec(&self.bytes).ok()
    }

    /// 由带 EDNS 的模板派生去除 OPT 的模板；供没有发送 EDNS 的客户端按需使用。
    pub fn without_edns(&self) -> Option<Arc<Self>> {
        let mut plain = self.decode_message()?;
        if plain.edns.is_none() {
            return Some(Arc::new(Self {
                bytes: self.bytes.clone(),
                ttl_offsets: self.ttl_offsets.clone(),
                question_end: self.question_end,
            }));
        }
        plain.edns = None;
        Self::from_message(&plain)
    }

    pub fn wire_len(&self) -> usize {
        self.bytes.len()
    }

    pub fn ttl_offsets_len(&self) -> usize {
        self.ttl_offsets.len()
    }
}

#[derive(Debug, Clone)]
pub struct ParsedFastQuery {
    pub req_flags: u16,
    pub question_end: usize,
    pub name: Name,
    pub qtype: RecordType,
    pub has_edns: bool,
    pub udp_payload: u16,
    pub dnssec_ok: bool,
    pub effective_src: IpAddr,
}

/// 响应修补所需的少量 Copy 字段（name 可移入 CacheKey，无需 clone）。
#[derive(Debug, Clone, Copy)]
pub struct FastReplyMeta {
    pub req_flags: u16,
    pub question_end: usize,
    pub has_edns: bool,
    pub udp_payload: u16,
}

impl ParsedFastQuery {
    pub fn reply_meta(&self) -> FastReplyMeta {
        FastReplyMeta {
            req_flags: self.req_flags,
            question_end: self.question_end,
            has_edns: self.has_edns,
            udp_payload: self.udp_payload,
        }
    }
}

/// 解析 UDP 明文查询；只接受单问题、AN/NS 为空、AR 为 0 或 1 个 OPT 的
/// 标准查询且 qtype 为 A/AAAA。任何异常返回 None 走原 hickory 路径（由其生成 FORMERR 等）。
pub fn parse_fast_query(
    raw: &[u8],
    peer: IpAddr,
    trust_ecs_client: bool,
) -> Option<ParsedFastQuery> {
    if raw.len() < 12 {
        return None;
    }
    let req_flags = u16::from_be_bytes([raw[2], raw[3]]);
    if req_flags & 0x8000 != 0 || (req_flags >> 11) & 0x0f != 0 {
        return None;
    }
    let qd = u16::from_be_bytes([raw[4], raw[5]]);
    let an = u16::from_be_bytes([raw[6], raw[7]]);
    let ns = u16::from_be_bytes([raw[8], raw[9]]);
    let ar = u16::from_be_bytes([raw[10], raw[11]]);
    if qd != 1 || an != 0 || ns != 0 || ar > 1 {
        return None;
    }

    let mut pos = 12usize;
    // 栈上小写化并在固定数组中记录 label 边界：热路径零堆分配构造 Name 输入。
    let mut lower = [0u8; 256];
    let mut lower_len = 0usize;
    let mut bounds = [(0usize, 0usize); 128];
    let mut label_count = 0usize;
    let mut wire_len = 0usize;
    loop {
        if pos >= raw.len() {
            return None;
        }
        let len = raw[pos];
        if len == 0 {
            pos += 1;
            break;
        }
        if len & 0xc0 != 0 || len > 63 {
            return None;
        }
        let len = len as usize;
        pos += 1;
        if pos + len > raw.len() {
            return None;
        }
        wire_len += 1 + len;
        if wire_len > 255 || label_count >= bounds.len() || lower_len + len > lower.len() {
            return None;
        }
        let start = lower_len;
        for &b in &raw[pos..pos + len] {
            lower[lower_len] = b.to_ascii_lowercase();
            lower_len += 1;
        }
        bounds[label_count] = (start, lower_len);
        label_count += 1;
        pos += len;
    }
    if pos + 4 > raw.len() {
        return None;
    }
    let qtype_raw = u16::from_be_bytes([raw[pos], raw[pos + 1]]);
    let qclass = u16::from_be_bytes([raw[pos + 2], raw[pos + 3]]);
    pos += 4;
    if qclass != 1 {
        return None;
    }
    let qtype = match qtype_raw {
        1 => RecordType::A,
        28 => RecordType::AAAA,
        _ => return None,
    };
    let question_end = pos;

    let mut has_edns = false;
    let mut udp_payload = 512u16;
    let mut dnssec_ok = false;
    let mut ecs_ip = None;
    if ar == 1 {
        if pos >= raw.len() || raw[pos] != 0 {
            return None;
        }
        pos += 1;
        if pos + 10 > raw.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([raw[pos], raw[pos + 1]]);
        if rtype != 41 {
            return None;
        }
        udp_payload = u16::from_be_bytes([raw[pos + 2], raw[pos + 3]]);
        let ttl = u32::from_be_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]);
        dnssec_ok = ttl & 0x8000 != 0;
        let rdlen = u16::from_be_bytes([raw[pos + 8], raw[pos + 9]]) as usize;
        pos += 10;
        let rdata_end = pos.checked_add(rdlen)?;
        if rdata_end > raw.len() {
            return None;
        }
        if trust_ecs_client && peer.is_loopback() {
            match parse_ecs_option(&raw[pos..rdata_end]) {
                Ok(ip) => ecs_ip = ip,
                Err(()) => return None,
            }
        }
        pos = rdata_end;
        has_edns = true;
    }
    if pos != raw.len() {
        return None;
    }

    let name = Name::from_labels(
        bounds[..label_count]
            .iter()
            .map(|&(start, end)| &lower[start..end]),
    )
    .ok()?;
    let effective_src = if trust_ecs_client && peer.is_loopback() {
        ecs_ip.unwrap_or(peer)
    } else {
        peer
    };
    Some(ParsedFastQuery {
        req_flags,
        question_end,
        name,
        qtype,
        has_edns,
        udp_payload,
        dnssec_ok,
        effective_src,
    })
}

/// EDNS Client Subnet option（code=8）：只有完整 /32 IPv4 或 /128 IPv6 才会作为可信客户端地址。
fn parse_ecs_option(rdata: &[u8]) -> Result<Option<IpAddr>, ()> {
    let mut pos = 0usize;
    while pos + 4 <= rdata.len() {
        let code = u16::from_be_bytes([rdata[pos], rdata[pos + 1]]);
        let len = u16::from_be_bytes([rdata[pos + 2], rdata[pos + 3]]) as usize;
        pos += 4;
        let end = pos.checked_add(len).ok_or(())?;
        if end > rdata.len() {
            return Err(());
        }
        if code == 8 {
            let data = &rdata[pos..end];
            if data.len() < 4 {
                return Err(());
            }
            let family = u16::from_be_bytes([data[0], data[1]]);
            let source_prefix = data[2];
            let addr = &data[4..];
            return match family {
                1 if source_prefix == 32 && addr.len() >= 4 => Ok(Some(IpAddr::V4(Ipv4Addr::new(
                    addr[0], addr[1], addr[2], addr[3],
                )))),
                2 if source_prefix == 128 && addr.len() >= 16 => {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(&addr[..16]);
                    Ok(Some(IpAddr::V6(Ipv6Addr::from(octets))))
                }
                _ => Ok(None),
            };
        }
        pos = end;
    }
    Ok(None)
}

/// 用预编码模板生成最终 UDP 响应：修补 ID、header flags、客户端原始 question 字节与 TTL。
pub fn build_fast_reply(
    template: &WireTemplate,
    raw_query: &[u8],
    meta: FastReplyMeta,
    elapsed: u32,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(template.bytes.len().max(512));
    build_fast_reply_into(template, raw_query, meta, elapsed, &mut out)?;
    Some(out)
}

/// 写入调用方复用的输出缓冲区（阻塞 UDP 数据面每线程复用，避免每包分配）。
pub fn build_fast_reply_into(
    template: &WireTemplate,
    raw_query: &[u8],
    meta: FastReplyMeta,
    elapsed: u32,
    out: &mut Vec<u8>,
) -> Option<()> {
    let max_payload = if meta.has_edns {
        (meta.udp_payload as usize).max(512)
    } else {
        512
    };
    build_fast_reply_into_limit(template, raw_query, meta, elapsed, max_payload, out)
}

/// 指定最大 wire 长度的模板修补：UDP 受客户端 EDNS payload/512 限制；TCP 允许到 65535。
pub fn build_fast_reply_into_limit(
    template: &WireTemplate,
    raw_query: &[u8],
    meta: FastReplyMeta,
    elapsed: u32,
    max_payload: usize,
    out: &mut Vec<u8>,
) -> Option<()> {
    let template_question_end = template.question_end as usize;
    let template_q_len = template_question_end.checked_sub(12)?;
    let query_q_len = meta.question_end.checked_sub(12)?;
    if template_q_len != query_q_len || meta.question_end > raw_query.len() {
        return None;
    }
    if template.bytes.len() > max_payload {
        return None;
    }
    out.clear();
    out.extend_from_slice(&template.bytes);
    out[0..2].copy_from_slice(&raw_query[0..2]);
    let template_flags = u16::from_be_bytes([template.bytes[2], template.bytes[3]]);
    let req = meta.req_flags;
    let flags = 0x8000u16
        | (req & 0x7800)
        | (template_flags & 0x0400)
        | (template_flags & 0x0200)
        | (req & 0x0100)
        | 0x0080
        | (template_flags & 0x0020)
        | (req & 0x0010)
        | (template_flags & 0x000f);
    out[2..4].copy_from_slice(&flags.to_be_bytes());
    out[12..template_question_end].copy_from_slice(&raw_query[12..meta.question_end]);
    for &(offset, base_ttl) in template.ttl_offsets.iter() {
        let offset = offset as usize;
        if offset + 4 > out.len() {
            return None;
        }
        let ttl = base_ttl.saturating_sub(elapsed);
        out[offset..offset + 4].copy_from_slice(&ttl.to_be_bytes());
    }
    Some(())
}

fn skip_name(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    let mut labels = 0usize;
    loop {
        if pos >= bytes.len() {
            return None;
        }
        let len = bytes[pos];
        if len & 0xc0 == 0xc0 {
            if pos + 1 >= bytes.len() {
                return None;
            }
            return Some(pos + 2);
        }
        if len & 0xc0 != 0 {
            return None;
        }
        if len == 0 {
            return Some(pos + 1);
        }
        let len = len as usize;
        if len > 63 {
            return None;
        }
        pos = pos.checked_add(1 + len)?;
        if pos > bytes.len() {
            return None;
        }
        labels += 1;
        if labels > 127 {
            return None;
        }
    }
}

fn parse_wire_layout(wire: &[u8]) -> Option<(TtlOffsets, u16)> {
    if wire.len() < 12 || wire.len() > u16::MAX as usize {
        return None;
    }
    let qd = u16::from_be_bytes([wire[4], wire[5]]) as usize;
    let an = u16::from_be_bytes([wire[6], wire[7]]) as usize;
    let ns = u16::from_be_bytes([wire[8], wire[9]]) as usize;
    let ar = u16::from_be_bytes([wire[10], wire[11]]) as usize;
    if qd != 1 {
        return None;
    }
    let mut pos = 12usize;
    pos = skip_name(wire, pos)?;
    if pos + 4 > wire.len() {
        return None;
    }
    pos += 4;
    let question_end = u16::try_from(pos).ok()?;
    let mut ttl_offsets = Vec::with_capacity(an + ns + ar);
    for _ in 0..(an + ns + ar) {
        pos = skip_name(wire, pos)?;
        if pos + 10 > wire.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([wire[pos], wire[pos + 1]]);
        let ttl_offset = u16::try_from(pos + 4).ok()?;
        let ttl_pos = ttl_offset as usize;
        let ttl = u32::from_be_bytes([
            wire[ttl_pos],
            wire[ttl_pos + 1],
            wire[ttl_pos + 2],
            wire[ttl_pos + 3],
        ]);
        let rdlen = u16::from_be_bytes([wire[pos + 8], wire[pos + 9]]) as usize;
        let end = pos.checked_add(10)?.checked_add(rdlen)?;
        if end > wire.len() {
            return None;
        }
        // OPT（41）的 TTL 字段是扩展 RCODE/flags；TSIG（250）也没有普通 TTL。
        if rtype != 41 && rtype != 250 {
            ttl_offsets.push((ttl_offset, ttl));
        }
        pos = end;
    }
    if pos != wire.len() {
        return None;
    }
    Some((ttl_offsets.into_boxed_slice(), question_end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{MessageType, Metadata, OpCode};
    use hickory_server::proto::rr::rdata::A;
    use hickory_server::proto::rr::{RData, Record};

    fn response_with_a(ttl: u32) -> Message {
        let mut msg = Message::new(0x1234, MessageType::Response, OpCode::Query);
        msg.metadata = Metadata::new(0x1234, MessageType::Response, OpCode::Query);
        let query = hickory_server::proto::op::Query::query(
            Name::from_ascii("example.com.").unwrap(),
            RecordType::A,
        );
        msg.add_query(query);
        msg.add_answer(Record::from_rdata(
            Name::from_ascii("example.com.").unwrap(),
            ttl,
            RData::A(A::new(93, 184, 215, 14)),
        ));
        msg
    }

    fn raw_query(id: u16, edns: bool) -> Vec<u8> {
        let mut q = Vec::new();
        q.extend_from_slice(&id.to_be_bytes());
        q.extend_from_slice(&0x0100u16.to_be_bytes()); // RD
        q.extend_from_slice(&1u16.to_be_bytes());
        q.extend_from_slice(&0u16.to_be_bytes());
        q.extend_from_slice(&0u16.to_be_bytes());
        q.extend_from_slice(&(if edns { 1u16 } else { 0u16 }).to_be_bytes());
        // example.com
        for label in ["example", "com"] {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&1u16.to_be_bytes());
        q.extend_from_slice(&1u16.to_be_bytes());
        if edns {
            q.push(0);
            q.extend_from_slice(&41u16.to_be_bytes());
            q.extend_from_slice(&1232u16.to_be_bytes());
            q.extend_from_slice(&0u32.to_be_bytes());
            q.extend_from_slice(&0u16.to_be_bytes());
        }
        q
    }

    #[test]
    fn template_patches_ttl_and_question_case() {
        let msg = response_with_a(300);
        let template = WireTemplate::from_message(&msg).expect("wire template");
        assert_eq!(template.ttl_offsets_len(), 1);
        let raw = raw_query(0xbeef, false);
        let parsed = parse_fast_query(&raw, "127.0.0.1".parse().unwrap(), false).unwrap();
        let reply = build_fast_reply(&template, &raw, parsed.reply_meta(), 40).unwrap();
        assert_eq!(&reply[0..2], &[0xbe, 0xef]);
        assert_eq!(reply[2] & 0x80, 0x80); // QR
        assert_eq!(reply[2] & 0x01, 0x01); // RD echo
        assert_eq!(reply[3] & 0x80, 0x80); // RA
        let ttl_off = template.ttl_offsets[0].0 as usize;
        let ttl = u32::from_be_bytes([
            reply[ttl_off],
            reply[ttl_off + 1],
            reply[ttl_off + 2],
            reply[ttl_off + 3],
        ]);
        assert_eq!(ttl, 260);
    }

    #[test]
    fn build_fast_reply_into_reuses_buffer_without_stale_bytes() {
        let msg = response_with_a(300);
        let template = WireTemplate::from_message(&msg).expect("wire template");
        let raw = raw_query(0xbeef, false);
        let parsed = parse_fast_query(&raw, "127.0.0.1".parse().unwrap(), false).unwrap();
        let mut out = Vec::with_capacity(512);
        out.extend_from_slice(&[0xAA; 32]);
        assert!(
            build_fast_reply_into(&template, &raw, parsed.reply_meta(), 10, &mut out).is_some()
        );
        let len1 = out.len();
        assert_eq!(len1, template.wire_len());
        assert!(
            build_fast_reply_into(&template, &raw, parsed.reply_meta(), 20, &mut out).is_some()
        );
        assert_eq!(out.len(), len1);
        assert_eq!(&out[0..2], &[0xbe, 0xef]);
    }

    #[test]
    fn edns_query_parses_and_ecs_trust() {
        let mut q = raw_query(1, true);
        // 在 OPT rdata 中放入完整 IPv4 ECS：family=1, source=32, scope=0, 192.0.2.9
        let mut rdata = Vec::new();
        rdata.extend_from_slice(&8u16.to_be_bytes()); // option code ECS
        rdata.extend_from_slice(&8u16.to_be_bytes()); // option len
        rdata.extend_from_slice(&1u16.to_be_bytes()); // family IPv4
        rdata.push(32); // source prefix
        rdata.push(0); // scope
        rdata.extend_from_slice(&[192, 0, 2, 9]);
        // 更新 OPT rdlen 与 ARCOUNT 之后追加 rdata
        let opt_len_off = q.len() - 2;
        q[opt_len_off..opt_len_off + 2].copy_from_slice(&(rdata.len() as u16).to_be_bytes());
        q.extend_from_slice(&rdata);
        let parsed = parse_fast_query(&q, "127.0.0.1".parse().unwrap(), true).unwrap();
        assert!(parsed.has_edns);
        assert_eq!(parsed.effective_src, "192.0.2.9".parse::<IpAddr>().unwrap());
        let parsed_untrusted = parse_fast_query(&q, "127.0.0.1".parse().unwrap(), false).unwrap();
        assert_eq!(
            parsed_untrusted.effective_src,
            "127.0.0.1".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn rejects_non_a_or_malformed() {
        let mut q = raw_query(1, false);
        // 错 qtype（MX=15）
        let off = q.len() - 4;
        q[off..off + 2].copy_from_slice(&15u16.to_be_bytes());
        assert!(parse_fast_query(&q, "127.0.0.1".parse().unwrap(), false).is_none());
        assert!(parse_fast_query(&[0u8; 4], "127.0.0.1".parse().unwrap(), false).is_none());
    }
}

#[cfg(test)]
mod wire_layout_extra_tests {
    use super::*;
    use hickory_server::proto::op::{Edns, MessageType, OpCode, Query};

    fn msg_with_edns() -> Message {
        let mut msg = Message::new(1, MessageType::Response, OpCode::Query);
        let name = Name::from_ascii("example.com.").unwrap();
        msg.add_query(Query::query(name.clone(), RecordType::A));
        msg.add_answer(hickory_server::proto::rr::Record::from_rdata(
            name,
            300,
            hickory_server::proto::rr::RData::A("192.0.2.8".parse().unwrap()),
        ));
        msg.edns = Some(Edns::new());
        msg
    }

    #[test]
    fn wire_template_roundtrips_and_derives_plain() {
        let template = WireTemplate::from_message(&msg_with_edns()).unwrap();
        let decoded = template.decode_message().unwrap();
        assert!(decoded.edns.is_some());
        assert_eq!(decoded.answers.len(), 1);
        let plain = template.without_edns().unwrap();
        let decoded_plain = plain.decode_message().unwrap();
        assert!(decoded_plain.edns.is_none());
        assert_eq!(decoded_plain.answers.len(), 1);
        assert!(WireTemplate::from_wire(vec![0u8; 65_536]).is_none());
    }
}

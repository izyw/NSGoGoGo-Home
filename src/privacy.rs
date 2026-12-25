//! 日志隐私与加密 DNS 流量元数据最小化辅助。
//!
//! 查询域名默认绝不写入日志：日志里只出现本进程随机密钥生成的短哈希标签，
//! 同一进程内可用于关联同一次故障排查，但无法离线反推出域名。只有显式设置
//! `NSGOGOGO_LOG_QNAME=1`（仅用于本机排查）才会输出原始查询名。

use std::collections::hash_map::RandomState;
use std::env;
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

use anyhow::Result;
use hickory_server::proto::op::Message;
use hickory_server::proto::rr::rdata::opt::{EdnsCode, EdnsOption};

/// EDNS(0) Padding option code (RFC 7830)。
pub const EDNS_PADDING_CODE: u16 = 12;
/// RFC 8467 推荐的 TLS/QUIC 加密 DNS 消息填充块大小。
pub const EDNS_PADDING_BLOCK: usize = 468;
/// 超过该大小的大响应不做填充，避免把响应放大到不合理尺寸。
const EDNS_PADDING_MAX_MESSAGE: usize = 4096;

fn reveal_qname() -> bool {
    static REVEAL: OnceLock<bool> = OnceLock::new();
    *REVEAL.get_or_init(|| {
        env::var("NSGOGOGO_LOG_QNAME")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false)
    })
}

fn name_tag_with(name: &str, reveal: bool) -> String {
    let normalized = name.trim().trim_end_matches('.').to_ascii_lowercase();
    if reveal {
        return normalized;
    }
    // RandomState 为每个进程生成随机 SipHash 密钥；日志标签不可跨进程关联，
    // 也不能通过离线字典从标签反推域名。
    static SALT: OnceLock<RandomState> = OnceLock::new();
    let salt = SALT.get_or_init(RandomState::new);
    let mut hasher = salt.build_hasher();
    hasher.write(normalized.as_bytes());
    format!("q#{:016x}", hasher.finish())
}

/// 日志中显示用的查询名：默认返回随机化短哈希标签，只有显式调试开关才返回原文。
pub fn qname_for_log(name: &str) -> String {
    name_tag_with(name, reveal_qname())
}

/// 供测试使用：显式控制是否显示原文。
#[cfg(test)]
pub fn qname_for_log_with(name: &str, reveal: bool) -> String {
    name_tag_with(name, reveal)
}

/// 按 hickory-server 响应实际编码路径估算最终 wire 长度。
///
/// 关键点：
/// - 问题区来自请求的原始 wire 字节（不压缩），本函数用 Uncompressed 单独测量问题区长度；
/// - hickory-server 响应编码器不会把 answer/authority/additional 的第一个名称压缩到问题区
///   （`QueriesEmitAndCount` 的缓存行为），但从第二个同名记录起会互相压缩；
/// - `Message::to_vec()` 默认会把名称压缩到问题区，直接测会少算 17 字节/首记录；
///   纯 Uncompressed 又会多算后续同名记录，所以拆成“问题区 Uncompressed + 记录区 Compressed”
///   （记录区清空 queries 后压缩表为空，首个名称自然不压缩，后续同名压缩）。
fn message_len_like_response(msg: &mut Message) -> Result<usize> {
    use hickory_server::proto::serialize::binary::{BinEncodable, BinEncoder, NameEncoding};

    // 为了与 hickory-server 实际响应编码长度一致，仍需分“问题区（不压缩）”和
    // “记录区（空压缩表起算 + 名称压缩）”两段测量；但这里不再 clone 整个 Message：
    // 通过临时移出/归还各段，用同一块缓冲区完成两次测量，避免缓存命中路径上
    // 每次响应都深拷贝全部记录并额外分配两个 Vec。
    let answers = std::mem::take(&mut msg.answers);
    let authorities = std::mem::take(&mut msg.authorities);
    let additionals = std::mem::take(&mut msg.additionals);
    let signature = msg.signature.take();
    let edns = msg.edns.take();

    let mut buf = Vec::with_capacity(512);
    let question_result = {
        let mut encoder = BinEncoder::new(&mut buf);
        encoder.set_name_encoding(NameEncoding::Uncompressed);
        msg.emit(&mut encoder)
    };

    msg.answers = answers;
    msg.authorities = authorities;
    msg.additionals = additionals;
    msg.signature = signature;
    msg.edns = edns;
    question_result?;
    let question_len = buf.len();

    let queries = std::mem::take(&mut msg.queries);
    buf.clear();
    let records_result = {
        let mut encoder = BinEncoder::new(&mut buf);
        encoder.set_name_encoding(NameEncoding::Compressed);
        msg.emit(&mut encoder)
    };
    msg.queries = queries;
    records_result?;
    let records_len = buf.len();

    Ok(question_len + records_len - 12)
}

/// 将 DNS 消息的 EDNS Padding 选项补齐到 `block` 字节的整数倍（RFC 7830/8467）。
///
/// - 会先移除已有的 Padding 选项（客户端/上游带来的），避免重复叠加；
/// - 结果超过 `EDNS_PADDING_MAX_MESSAGE` 时放弃填充，返回当前未填充长度；
/// - 返回值是最终序列化后的 wire 长度（便于测试校验 `len % block == 0`）。
pub fn pad_edns_message(msg: &mut Message, block: usize) -> Result<usize> {
    if block < 2 {
        return message_len_like_response(msg);
    }
    let mut edns = msg.edns.take().unwrap_or_default();
    edns.set_version(0);
    edns.options_mut().remove(EdnsCode::Padding);
    msg.edns = Some(edns);

    // 当前不含 Padding 选项的基线长度；新增一个 Unknown(12, n) 的固定开销是 4 字节
    // （option-code 2 + option-length 2）。基线已经不含 Padding，补上后长度是确定的
    // 算术增量，无需为了重新测量再序列化一次整条响应。
    let base_len = message_len_like_response(msg)?;
    let pad_len = (block - ((base_len + 4) % block)) % block;

    let mut edns = msg.edns.take().unwrap_or_default();
    edns.options_mut()
        .insert(EdnsOption::Unknown(EDNS_PADDING_CODE, vec![0u8; pad_len]));
    msg.edns = Some(edns);
    let padded_len = base_len + 4 + pad_len;
    if padded_len > EDNS_PADDING_MAX_MESSAGE {
        // 大响应：移除填充，保持原长度（记录在案，不改变 DNS 语义）。
        let mut edns = msg.edns.take().unwrap_or_default();
        edns.options_mut().remove(EdnsCode::Padding);
        msg.edns = Some(edns);
        return Ok(base_len);
    }
    Ok(padded_len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, Message, MessageType, OpCode, Query};
    use hickory_server::proto::rr::{Name, RData, Record, RecordType, rdata::A};

    #[test]
    fn qname_is_hashed_by_default_and_stable_within_process() {
        let tag1 = qname_for_log_with("Example.COM.", false);
        let tag2 = qname_for_log_with("example.com", false);
        assert_eq!(tag1, tag2);
        assert!(tag1.starts_with("q#"));
        assert!(!tag1.contains("example"));
        assert!(!tag1.contains("Example"));
        assert_ne!(tag1, qname_for_log_with("example.org", false));
        assert_eq!(qname_for_log_with("Example.COM.", true), "example.com");
    }

    #[test]
    fn edns_padding_reaches_block_multiple_and_replaces_old_padding() {
        let mut msg = Message::new(0x1234, MessageType::Query, OpCode::Query);
        msg.metadata.recursion_desired = true;
        msg.add_query(Query::query(
            Name::from_ascii("example.com.").unwrap(),
            RecordType::A,
        ));
        msg.edns = Some(Edns::new());
        let len = pad_edns_message(&mut msg, EDNS_PADDING_BLOCK).unwrap();
        assert_eq!(len % EDNS_PADDING_BLOCK, 0);
        // 验证 EDNS Padding 选项存在且长度与整体块一致。
        let edns_len = msg
            .edns
            .as_ref()
            .unwrap()
            .options()
            .get(EdnsCode::Padding)
            .map(|opt| opt.len() as usize);
        assert!(edns_len.is_some());
        // 再次填充必须以同样块大小结束，且不叠加两份 Padding。
        let again = pad_edns_message(&mut msg, EDNS_PADDING_BLOCK).unwrap();
        assert_eq!(again, len);
        assert_eq!(again % EDNS_PADDING_BLOCK, 0);
    }

    #[test]
    fn edns_padding_response_with_answer_still_hits_block_multiple() {
        // 回归：响应编码器不压缩 answer 名称，不能按 Message::to_vec 的压缩长度估算。
        let mut msg = Message::new(0x1234, MessageType::Response, OpCode::Query);
        msg.add_query(Query::query(
            Name::from_ascii("localtest.example.").unwrap(),
            RecordType::A,
        ));
        msg.add_answer(Record::from_rdata(
            Name::from_ascii("localtest.example.").unwrap(),
            60,
            RData::A(A::new(192, 0, 2, 7)),
        ));
        // 第二个同名 answer 在服务端编码里会被压缩成 2 字节指针；估算器必须同时正确处理
        // “首个名称不压缩 + 后续同名压缩”，否则填充长度会偏离 468 的整数倍。
        msg.add_answer(Record::from_rdata(
            Name::from_ascii("localtest.example.").unwrap(),
            60,
            RData::A(A::new(192, 0, 2, 8)),
        ));
        msg.edns = Some(Edns::new());
        let len = pad_edns_message(&mut msg, EDNS_PADDING_BLOCK).unwrap();
        assert_eq!(len, EDNS_PADDING_BLOCK, "padded len={len}");
        let edns_len = msg
            .edns
            .as_ref()
            .unwrap()
            .options()
            .get(EdnsCode::Padding)
            .map(|opt| opt.len() as usize)
            .unwrap();
        assert_eq!(edns_len, 369);
    }

    #[test]
    fn edns_padding_skips_huge_messages() {
        let mut msg = Message::new(1, MessageType::Query, OpCode::Query);
        msg.add_query(Query::query(
            Name::from_ascii("example.com.").unwrap(),
            RecordType::A,
        ));
        let mut edns = Edns::new();
        edns.options_mut().insert(EdnsOption::Unknown(
            65000,
            vec![7u8; EDNS_PADDING_MAX_MESSAGE],
        ));
        msg.edns = Some(edns);
        let before = msg.to_vec().unwrap().len();
        let after = pad_edns_message(&mut msg, EDNS_PADDING_BLOCK).unwrap();
        assert_eq!(after, before);
        assert!(
            msg.edns
                .as_ref()
                .unwrap()
                .options()
                .get(EdnsCode::Padding)
                .is_none()
        );
    }
}

//! 进程内日志环形缓冲：所有平台共用，供网页面板“配置与调试”页展示最近日志。
//! 日志同时写入 stdout（Windows 子进程由启动器重定向到日志文件；Linux 输出到终端/journal）。

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Mutex, OnceLock};

const MAX_LINES: usize = 1500;
const MAX_LINE_CHARS: usize = 4096;
const MAX_BYTES: usize = 384 * 1024;

struct LogBuffer {
    lines: VecDeque<String>,
    bytes: usize,
    partial: String,
}

static BUFFER: OnceLock<Mutex<LogBuffer>> = OnceLock::new();

fn buffer() -> &'static Mutex<LogBuffer> {
    BUFFER.get_or_init(|| {
        Mutex::new(LogBuffer {
            lines: VecDeque::new(),
            bytes: 0,
            partial: String::new(),
        })
    })
}

fn trim_line(line: &str) -> String {
    let trimmed = line.strip_suffix('\r').unwrap_or(line);
    if trimmed.chars().count() <= MAX_LINE_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_LINE_CHARS - 1).collect();
    out.push('…');
    out
}

fn push_line(buf: &mut LogBuffer, line: &str) {
    let line = trim_line(line);
    buf.bytes += line.len();
    buf.lines.push_back(line);
    while (buf.lines.len() > MAX_LINES || buf.bytes > MAX_BYTES) && buf.lines.len() > 1 {
        if let Some(old) = buf.lines.pop_front() {
            buf.bytes = buf.bytes.saturating_sub(old.len());
        }
    }
    if buf.bytes > MAX_BYTES && buf.lines.len() == 1 {
        let only = buf.lines.pop_front();
        if let Some(mut s) = only {
            s.truncate(MAX_BYTES.min(4096));
            buf.bytes = s.len();
            buf.lines.push_back(s);
        }
    }
}

pub fn push_chunk(chunk: &[u8]) {
    if chunk.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(chunk);
    let mut buf = buffer()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for part in text.split_inclusive('\n') {
        buf.partial.push_str(part);
        if buf.partial.ends_with('\n') {
            let line = std::mem::take(&mut buf.partial);
            push_line(&mut buf, line.trim_end_matches('\n'));
        }
        if buf.partial.chars().count() >= MAX_LINE_CHARS {
            let partial = std::mem::take(&mut buf.partial);
            push_line(&mut buf, &partial);
        }
    }
}

/// 取最近 `limit` 行日志（最多 1000 行）。
pub fn tail(limit: usize) -> Vec<String> {
    let limit = limit.clamp(1, 1000);
    let buf = buffer()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let skip = buf.lines.len().saturating_sub(limit);
    buf.lines.iter().skip(skip).cloned().collect()
}

/// tracing 输出写入器：同时写 stdout 和内存环形缓冲。
pub struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        push_chunk(buf);
        let _ = io::stdout().write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stdout().flush();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_returns_latest_lines_in_order() {
        let marker = format!("logbuf-test-{}-{}", std::process::id(), rand::random::<u32>());
        for i in 0..5 {
            push_chunk(format!("{marker}-{i}\n").as_bytes());
        }
        let lines = tail(1000);
        let found: Vec<&String> = lines.iter().filter(|l| l.contains(&marker)).collect();
        assert_eq!(found.len(), 5);
        assert!(found[0].ends_with("-0"));
        assert!(found[4].ends_with("-4"));
    }
}

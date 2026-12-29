use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// 日志文件最大保留行数，防止极端大日志导致输出膨胀。
const MAX_LOG_LINES: usize = 100_000;

/// `.log` 离线解析器：单遍剥离 ANSI 转义序列、折叠连续完全相同行，并输出 `log` 代码围栏。
pub struct LogParser;

impl FormatParser for LogParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Log, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");

        let mut cleaned_lines: Vec<String> = Vec::new();
        let mut ansi_removed_total = 0usize;
        let mut collapsed_total = 0usize;
        let mut truncated = false;

        let mut prev_line: Option<String> = None;
        let mut repeat_count = 0usize;

        for (seen_lines, raw_line) in normalized.lines().enumerate() {
            if seen_lines >= MAX_LOG_LINES {
                truncated = true;
                break;
            }

            let (stripped, removed) = strip_ansi_escape_counted(raw_line);
            ansi_removed_total += removed;
            let line = stripped.trim_end().to_string();

            if let Some(ref prev) = prev_line {
                if *prev == line {
                    repeat_count += 1;
                    continue;
                }
                flush_repeated_run(&mut cleaned_lines, prev, repeat_count, &mut collapsed_total);
            }
            prev_line = Some(line);
            repeat_count = 1;
        }

        if let Some(prev) = prev_line {
            flush_repeated_run(
                &mut cleaned_lines,
                &prev,
                repeat_count,
                &mut collapsed_total,
            );
        }

        // 剥离首尾多余空行
        while cleaned_lines.first().is_some_and(String::is_empty) {
            cleaned_lines.remove(0);
        }
        while cleaned_lines.last().is_some_and(String::is_empty) {
            cleaned_lines.pop();
        }

        if ansi_removed_total > 0 {
            doc.meta
                .warnings
                .push(format!("已剥离 {ansi_removed_total} 处 ANSI 转义序列。"));
        }
        if collapsed_total > 0 {
            doc.meta
                .warnings
                .push(format!("已折叠 {collapsed_total} 行连续重复日志。"));
        }
        if truncated {
            doc.meta
                .warnings
                .push(format!("日志行数超过上限 {MAX_LOG_LINES}，已截断。"));
        }

        if !cleaned_lines.is_empty() {
            doc.blocks.push(Block::CodeBlock {
                lang: Some(String::from("log")),
                code: cleaned_lines.join("\n"),
            });
        }
        Ok(doc)
    }
}

fn flush_repeated_run(
    out: &mut Vec<String>,
    line: &str,
    count: usize,
    collapsed_total: &mut usize,
) {
    out.push(line.to_string());
    if count > 1 {
        let extra = count - 1;
        *collapsed_total += extra;
        // 连续空行直接压缩为单空行，避免产生无意义提示
        if !line.is_empty() {
            out.push(format!("[... repeated {extra} more times]"));
        }
    }
}

/// 单遍状态机剥离 ANSI 转义序列（CSI / OSC / 常见双字节 ESC 序列），UTF-8 安全且零正则。
#[must_use]
pub(crate) fn strip_ansi_escape(input: &str) -> String {
    strip_ansi_escape_counted(input).0
}

fn strip_ansi_escape_counted(input: &str) -> (String, usize) {
    if !input.as_bytes().contains(&0x1B) {
        return (input.to_string(), 0);
    }

    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut removed = 0usize;
    let mut safe_start = 0usize;

    while i < len {
        if bytes[i] != 0x1B {
            i += 1;
            continue;
        }
        if safe_start < i {
            out.push_str(&input[safe_start..i]);
        }
        removed += 1;
        i += 1;

        if i >= len {
            safe_start = len;
            break;
        }

        match bytes[i] {
            // CSI: ESC [ ... (final byte 0x40..=0x7E)
            b'[' => {
                i += 1;
                while i < len {
                    let b = bytes[i];
                    i += 1;
                    if (0x40..=0x7E).contains(&b) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... (BEL 0x07 or ST ESC \)
            b']' => {
                i += 1;
                while i < len {
                    let b = bytes[i];
                    if b == 0x07 {
                        i += 1;
                        break;
                    }
                    if b == 0x1B && i + 1 < len && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            // 字符集指定序列：ESC ( X / ESC ) X 等
            b'(' | b')' | b'*' | b'+' => {
                i = (i + 2).min(len);
            }
            _ => {
                // 单字节 ESC 控制序列，跳过紧邻的一字节
                i = (i + 1).min(len);
            }
        }
        // 确保 safe_start 落在合法 UTF-8 边界上
        while i < len && !input.is_char_boundary(i) {
            i += 1;
        }
        safe_start = i;
    }

    if safe_start < len {
        out.push_str(&input[safe_start..len]);
    }
    (out, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_collapses_consecutive_duplicates() {
        let input = "\x1b[32mINFO\x1b[0m server started\n\
                     \x1b[33mWARN\x1b[0m retry connection\n\
                     WARN retry connection\n\
                     WARN retry connection\n\
                     \x1b]8;;https://example.com\x07ERROR failed\x1b]8;;\x07\n";
        let doc = LogParser
            .parse(input.as_bytes(), "app.log", &Limits::default())
            .expect("log parses");

        assert_eq!(doc.meta.format, FormatKind::Log);
        let Block::CodeBlock { lang, code } = &doc.blocks[0] else {
            panic!("expected code block");
        };
        assert_eq!(lang.as_deref(), Some("log"));
        assert!(!code.contains('\x1b'));
        assert!(code.contains("INFO server started"));
        assert!(code.contains("WARN retry connection"));
        assert!(code.contains("[... repeated 2 more times]"));
        assert!(code.contains("ERROR failed"));
        assert!(doc.meta.warnings.iter().any(|w| w.contains("ANSI")));
        assert!(doc.meta.warnings.iter().any(|w| w.contains("2 行连续重复")));
    }

    #[test]
    fn handles_utf8_and_empty_log() {
        let doc = LogParser
            .parse(b"\n   \r\n", "empty.log", &Limits::default())
            .expect("empty log parses");
        assert!(doc.blocks.is_empty());

        let utf8 = "\x1b[31m错误\x1b[0m：连接超时\n";
        let doc = LogParser
            .parse(utf8.as_bytes(), "cn.log", &Limits::default())
            .expect("utf8 log parses");
        let Block::CodeBlock { code, .. } = &doc.blocks[0] else {
            panic!("expected code block");
        };
        assert_eq!(code, "错误：连接超时");
    }
}

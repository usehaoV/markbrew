use crate::ir::{Block, Document, PipelineReport};
use crate::traits::TransformPass;

/// 剥离 Markdown 超链接 `[文字](url)` 与图片 `![alt](url)`，仅保留可读文本，自动跳过围栏代码块与行内代码。
#[derive(Debug, Default, Clone, Copy)]
pub struct StripLinksPass;

impl TransformPass for StripLinksPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport) {
        let mut stripped = 0usize;
        for block in &mut doc.blocks {
            match block {
                Block::Heading { text, .. } | Block::Paragraph(text) | Block::Quote(text) => {
                    let (out, count) = strip_markdown_links(text);
                    *text = out;
                    stripped += count;
                }
                Block::List { items, .. } => {
                    for item in items {
                        let (out, count) = strip_markdown_links(item);
                        *item = out;
                        stripped += count;
                    }
                }
                Block::Table { headers, rows } => {
                    for cell in headers {
                        let (out, count) = strip_markdown_links(cell);
                        *cell = out;
                        stripped += count;
                    }
                    for row in rows {
                        for cell in row {
                            let (out, count) = strip_markdown_links(cell);
                            *cell = out;
                            stripped += count;
                        }
                    }
                }
                Block::CodeBlock { .. } | Block::SectionBreak { .. } | Block::ThematicBreak => {}
            }
        }
        report.links_stripped += stripped;
    }
}

/// 对任意 Markdown 字符串剥离超链接，返回 `(新文本, 剥离数量)`。
#[must_use]
pub fn strip_markdown_links(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    let mut total = 0usize;

    for (line_idx, line) in input.lines().enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(line);
            continue;
        }
        let (cleaned, count) = strip_links_in_line(line);
        out.push_str(&cleaned);
        total += count;
    }

    (out, total)
}

fn strip_links_in_line(line: &str) -> (String, usize) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut count = 0usize;

    while i < len {
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(end) = find_closing_ticks_in_line(bytes, i + tick_count, tick_count) {
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
            out.push_str(&line[i..i + tick_count]);
            i += tick_count;
            continue;
        }
        if bytes[i] == b'[' || (bytes[i] == b'!' && i + 1 < len && bytes[i + 1] == b'[') {
            let is_image = bytes[i] == b'!';
            let bracket_start = if is_image { i + 1 } else { i };
            if let Some((label, after_paren)) = parse_inline_md_link(line, bracket_start) {
                if !is_image || !label.is_empty() {
                    out.push_str(label);
                }
                count += 1;
                i = after_paren;
                continue;
            }
        }
        if let Some(ch) = line[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, count)
}

fn find_closing_ticks_in_line(bytes: &[u8], start: usize, tick_count: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] == b'`' {
            let run = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
            if run == tick_count {
                return Some(pos + run);
            }
            pos += run;
            continue;
        }
        pos += 1;
    }
    None
}

fn parse_inline_md_link(line: &str, bracket_start: usize) -> Option<(&str, usize)> {
    let rest = &line[bracket_start + 1..];
    let close_bracket = rest.find(']')?;
    let label = &rest[..close_bracket];
    let after_bracket = bracket_start + 1 + close_bracket + 1;
    let tail = line.get(after_bracket..)?;
    if !tail.starts_with('(') {
        return None;
    }
    let close_paren = tail.find(')')?;
    Some((label, after_bracket + close_paren + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_links_without_touching_inline_or_fenced_code() {
        let input = "访问 [markbrew](https://example.com) 并保留 `[a](b)`。\n```md\n[keep](https://example.com)\n```";
        let (cleaned, count) = strip_markdown_links(input);
        assert_eq!(count, 1);
        assert!(cleaned.contains("访问 markbrew 并保留 `[a](b)`。"));
        assert!(cleaned.contains("[keep](https://example.com)"));
    }

    #[test]
    fn handles_unclosed_and_double_backticks_without_locking_line() {
        let input = "异常反引号` 后仍应剥离 [文档](https://example.com)，但保护 ``[keep](https://example.org)``。";
        let (cleaned, count) = strip_markdown_links(input);
        assert_eq!(count, 1);
        assert_eq!(
            cleaned,
            "异常反引号` 后仍应剥离 文档，但保护 ``[keep](https://example.org)``。"
        );
    }
}

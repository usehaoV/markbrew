use htmd::HtmlToMarkdown;

use crate::error::CoreError;
use crate::ir::{Document, FormatKind};
use crate::limits::Limits;
use crate::parser::md_blocks::markdown_to_blocks;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// HTML 离线解析器：剔除脚本／样式噪音并紧凑化表格与列表后进入 `Document` IR。
pub struct HtmlParser;

impl FormatParser for HtmlParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Html, bytes.len());
        let html = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        if html.trim().is_empty() {
            return Ok(doc);
        }
        doc.meta.title = extract_html_title(&html);

        let converter = HtmlToMarkdown::builder()
            .skip_tags(vec![
                "script", "style", "noscript", "svg", "iframe", "canvas", "template", "head",
            ])
            .build();
        let raw = converter
            .convert(&html)
            .map_err(|err| CoreError::ParseError {
                format: "HTML",
                detail: err.to_string(),
            })?;
        let compact = compact_html_markdown(&raw);
        doc.blocks = markdown_to_blocks(&compact);
        Ok(doc)
    }
}

/// 线性提取 HTML `<title>...</title>` 文本（大小写不敏感，零正则）。
fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_open = lower[start_tag..].find('>')? + start_tag + 1;
    let end_tag = lower[after_open..].find("</title>")? + after_open;
    let title = html.get(after_open..end_tag)?.trim();
    if title.is_empty() {
        return None;
    }
    Some(
        title
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// 收紧 `htmd` 生成的宽对齐表格与多余列表缩进，输出紧凑标准 Markdown 供 IR 切分。
fn compact_html_markdown(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut in_fence = false;

    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            lines.push(line.trim_end().to_string());
            continue;
        }
        if in_fence {
            lines.push(line.to_string());
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3 {
            let inner = &trimmed[1..trimmed.len() - 1];
            let cells: Vec<String> = inner
                .split('|')
                .map(|cell| {
                    let c = cell.trim();
                    if !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':') {
                        let left = c.starts_with(':');
                        let right = c.ends_with(':');
                        match (left, right) {
                            (true, true) => String::from(":---:"),
                            (true, false) => String::from(":---"),
                            (false, true) => String::from("---:"),
                            (false, false) => String::from("---"),
                        }
                    } else {
                        c.to_string()
                    }
                })
                .collect();
            lines.push(format!("| {} |", cells.join(" | ")));
            continue;
        }

        let indent_len = line.len() - line.trim_start_matches(' ').len();
        let rest = &line[indent_len..];
        if let Some(after_star) = rest.strip_prefix("* ") {
            lines.push(format!(
                "{}- {}",
                &line[..indent_len],
                after_star.trim_start()
            ));
            continue;
        }
        lines.push(line.trim_end().to_string());
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Block;

    #[test]
    fn parses_html_skipping_script_and_style() {
        let html = b"<html><head><title>Ignore</title><style>body{color:red}</style></head>\
            <body><script>alert(1)</script><h1>Markbrew</h1><p>Pure <strong>Rust</strong>, \
            <a href=\"https://example.com\">Docs</a>.</p>\
            <table><thead><tr><th>Lang</th><th>Time</th></tr></thead>\
            <tbody><tr><td>Rust</td><td>1ms</td></tr></tbody></table></body></html>";
        let doc = HtmlParser
            .parse(html, "page.html", &Limits::default())
            .expect("html parses");
        assert_eq!(doc.meta.title.as_deref(), Some("Ignore"));
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Table { .. })));
        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("Markbrew"));
        assert!(rendered.contains("**Rust**"));
        assert!(!rendered.contains("alert(1)"));
        assert!(!rendered.contains("color:red"));
    }
}

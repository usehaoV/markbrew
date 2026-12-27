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
        doc.meta.author = extract_html_author(&html);
        doc.blocks = convert_html_to_blocks(&html)?;
        Ok(doc)
    }
}

/// 将 HTML / XHTML 文本片段剔除脚本与样式噪音后转换为 `Document` IR 块列表（供 `HtmlParser` 与 `EpubParser` 复用）。
pub(crate) fn convert_html_to_blocks(html: &str) -> Result<Vec<crate::ir::Block>, CoreError> {
    let converter = HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "noscript", "svg", "iframe", "canvas", "template", "head",
        ])
        .build();
    let raw = converter
        .convert(html)
        .map_err(|err| CoreError::ParseError {
            format: "HTML",
            detail: err.to_string(),
        })?;
    let compact = compact_html_markdown(&raw);
    Ok(markdown_to_blocks(&compact))
}

/// 线性提取 HTML `<title>...</title>` 文本（大小写不敏感，零正则）。
pub(crate) fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_open = lower[start_tag..].find('>')? + start_tag + 1;
    let end_tag = lower[after_open..].find("</title>")? + after_open;
    let title = html.get(after_open..end_tag)?.trim();
    if title.is_empty() {
        return None;
    }
    Some(decode_basic_html_entities(title))
}

/// 线性提取 `<head>` 内 `<meta name="author" content="...">`（支持属性乱序与单/双/无引号，零正则）。
fn extract_html_author(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let search_scope = if let Some(head_start) = lower.find("<head") {
        let head_end = lower[head_start..]
            .find("</head>")
            .map_or(html.len().min(head_start + 16_384), |off| head_start + off);
        &html[head_start..head_end]
    } else {
        let end = floor_char_boundary(html, html.len().min(16_384));
        &html[..end]
    };
    let lower_scope = search_scope.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel) = lower_scope[cursor..].find("<meta") {
        let tag_start = cursor + rel;
        let after_meta = tag_start + 5;
        let Some(next_ch) = lower_scope[after_meta..].chars().next() else {
            break;
        };
        if !next_ch.is_ascii_whitespace() {
            cursor = after_meta;
            continue;
        }
        let Some(rel_end) = lower_scope[after_meta..].find('>') else {
            break;
        };
        let tag_body = &search_scope[after_meta..after_meta + rel_end];
        let name_val = extract_html_attr(tag_body, "name");
        if name_val.is_some_and(|v| v.eq_ignore_ascii_case("author"))
            && let Some(content) = extract_html_attr(tag_body, "content")
        {
            let cleaned = decode_basic_html_entities(content);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
        cursor = after_meta + rel_end + 1;
    }

    None
}

fn extract_html_attr<'a>(attrs: &'a str, target: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let target_bytes = target.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'/' {
            break;
        }

        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &bytes[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let slice = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
                i += 1;
            }
            &attrs[val_start..i]
        };

        if name.eq_ignore_ascii_case(target_bytes) {
            return Some(value.trim());
        }
    }

    None
}

fn decode_basic_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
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

    #[test]
    fn extracts_meta_author_in_various_attribute_orders() {
        let html = br#"<html><head>
            <meta content="Alice &amp; Bob" NAME='Author' />
            <title>Doc</title>
        </head><body><meta name="author" content="Wrong Body Author"></body></html>"#;
        let doc = HtmlParser
            .parse(html, "article.html", &Limits::default())
            .expect("html parses");
        assert_eq!(doc.meta.author.as_deref(), Some("Alice & Bob"));

        let data_name_only = br#"<html><head>
            <meta data-name="author" content="Not Author">
        </head><body><p>Hello</p></body></html>"#;
        let doc2 = HtmlParser
            .parse(data_name_only, "plain.html", &Limits::default())
            .expect("html parses");
        assert_eq!(doc2.meta.author, None);
    }
}

use std::collections::HashSet;
use std::rc::Rc;

use htmd::HtmlToMarkdown;
use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, parse_document};
use markup5ever_rcdom::{Node, NodeData, RcDom};

use crate::error::CoreError;
use crate::ir::{
    Block, Document, FormatKind, HiddenAction, HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy,
};
use crate::limits::Limits;
use crate::parser::md_blocks::markdown_to_blocks;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::{FormatParser, ParseContext};

const HTML_SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "svg", "iframe", "canvas", "template", "head",
];

/// HTML 离线解析器：剔除脚本／样式噪音并紧凑化表格与列表后进入 `Document` IR。
pub struct HtmlParser;

impl FormatParser for HtmlParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        self.parse_with_context(bytes, name, limits, &ParseContext::default())
    }

    fn parse_with_context(
        &self,
        bytes: &[u8],
        name: &str,
        limits: &Limits,
        ctx: &ParseContext,
    ) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Html, bytes.len());
        let html = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        if html.trim().is_empty() {
            return Ok(doc);
        }
        doc.meta.title = extract_html_title(&html);
        doc.meta.author = extract_html_author(&html);
        let (blocks, findings) = convert_html_to_blocks_with_ctx(&html, limits, ctx)?;
        doc.blocks = blocks;
        doc.pending_hidden = findings;
        Ok(doc)
    }
}

/// 将 HTML / XHTML 文本片段剔除脚本与样式噪音后转换为 `Document` IR 块列表（供 `HtmlParser` 与 `EpubParser` 复用）。
pub(crate) fn convert_html_to_blocks(html: &str) -> Result<Vec<Block>, CoreError> {
    let converter = build_html_converter();
    let raw = converter
        .convert(html)
        .map_err(|err| CoreError::ParseError {
            format: "HTML",
            detail: err.to_string(),
        })?;
    let compact = compact_html_markdown(&raw);
    Ok(markdown_to_blocks(&compact))
}

/// 带可见性策略的 HTML / XHTML 解析入口：快路径无 `hidden`/`style` 时直接复用原转换路径。
pub(crate) fn convert_html_to_blocks_with_ctx(
    html: &str,
    limits: &Limits,
    ctx: &ParseContext,
) -> Result<(Vec<Block>, Vec<HiddenFinding>), CoreError> {
    if !may_contain_hidden_markup(html) {
        return Ok((convert_html_to_blocks(html)?, Vec::new()));
    }

    let dom = parse_document(RcDom::default(), ParseOpts::default()).one(html);
    let isolate_hidden = ctx.hidden_policy != HiddenPolicy::Keep;
    let action = if isolate_hidden {
        HiddenAction::Isolated
    } else {
        HiddenAction::Kept
    };
    let preview_buf_cap = limits.max_hidden_preview_chars.saturating_mul(2).max(256);

    let mut hidden_ptrs: HashSet<usize> = HashSet::new();
    let mut parents_to_prune: Vec<Rc<Node>> = Vec::new();
    let mut seen_parents: HashSet<usize> = HashSet::new();
    let mut findings: Vec<HiddenFinding> = Vec::new();

    let mut stack: Vec<(Rc<Node>, Option<Rc<Node>>)> = vec![(Rc::clone(&dom.document), None)];
    let mut elem_seq = 0usize;

    while let Some((node, parent_opt)) = stack.pop() {
        let mut should_descend = false;
        let mut hidden_info: Option<(String, &'static str)> = None;

        match &node.data {
            NodeData::Element { name, attrs, .. } => {
                let tag = name.local.as_ref();
                if HTML_SKIP_TAGS.contains(&tag) {
                    continue;
                }
                elem_seq = elem_seq.saturating_add(1);
                if let Some(reason) = detect_html_hidden_reason(&attrs.borrow()) {
                    hidden_info = Some((tag.to_string(), reason));
                } else {
                    should_descend = true;
                }
            }
            NodeData::Document => {
                should_descend = true;
            }
            _ => {}
        }

        if let Some((tag, reason)) = hidden_info {
            let (char_count, preview) =
                collect_hidden_subtree_text(&node, ctx.capture_hidden_preview, preview_buf_cap);
            if char_count > 0 {
                findings.push(HiddenFinding {
                    kind: HiddenKind::HiddenHtmlElement,
                    basis: HiddenBasis::SpecRule,
                    action,
                    count: 1,
                    char_count,
                    location: format!("<{tag}> #{elem_seq} ({reason})"),
                    preview,
                });
            }
            if isolate_hidden {
                hidden_ptrs.insert(Rc::as_ptr(&node) as usize);
                if let Some(parent) = parent_opt {
                    let parent_ptr = Rc::as_ptr(&parent) as usize;
                    if seen_parents.insert(parent_ptr) {
                        parents_to_prune.push(parent);
                    }
                }
            }
            continue;
        }

        if should_descend {
            let children_snapshot: Vec<Rc<Node>> = node.children.borrow().iter().cloned().collect();
            for child in children_snapshot.into_iter().rev() {
                stack.push((child, Some(Rc::clone(&node))));
            }
        }
    }

    if !isolate_hidden {
        return Ok((convert_html_to_blocks(html)?, findings));
    }

    for parent in parents_to_prune {
        parent
            .children
            .borrow_mut()
            .retain(|child| !hidden_ptrs.contains(&(Rc::as_ptr(child) as usize)));
    }

    let converter = build_html_converter();
    let raw = converter
        .convert(dom.document)
        .map_err(|err| CoreError::ParseError {
            format: "HTML",
            detail: err.to_string(),
        })?;
    let compact = compact_html_markdown(&raw);
    Ok((markdown_to_blocks(&compact), findings))
}

fn build_html_converter() -> HtmlToMarkdown {
    HtmlToMarkdown::builder()
        .skip_tags(HTML_SKIP_TAGS.to_vec())
        .build()
}

fn may_contain_hidden_markup(html: &str) -> bool {
    contains_ascii_ignore_case(html, b"hidden") || contains_ascii_ignore_case(html, b"style")
}

fn contains_ascii_ignore_case(haystack: &str, needle: &[u8]) -> bool {
    let bytes = haystack.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    bytes
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn detect_html_hidden_reason(attrs: &[html5ever::Attribute]) -> Option<&'static str> {
    if attrs
        .iter()
        .any(|attr| str::eq_ignore_ascii_case(&attr.name.local, "hidden"))
    {
        return Some("attr=hidden");
    }

    for attr in attrs {
        if str::eq_ignore_ascii_case(&attr.name.local, "style")
            && let Some(reason) = detect_inline_style_hidden(&attr.value)
        {
            return Some(reason);
        }
    }

    None
}

fn detect_inline_style_hidden(style: &str) -> Option<&'static str> {
    for decl in style.split(';') {
        let Some((raw_prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = raw_prop.trim().to_ascii_lowercase();
        let mut val = raw_val.trim().to_ascii_lowercase();
        if let Some(before_important) = val.strip_suffix("important") {
            let trimmed = before_important.trim_end();
            if let Some(clean_val) = trimmed.strip_suffix('!') {
                val = clean_val.trim_end().to_string();
            }
        }
        match (prop.as_str(), val.as_str()) {
            ("display", "none") => return Some("style=display:none"),
            ("visibility", "hidden") => return Some("style=visibility:hidden"),
            ("visibility", "collapse") => return Some("style=visibility:collapse"),
            _ => {}
        }
    }
    None
}

fn collect_hidden_subtree_text(
    root: &Rc<Node>,
    capture_preview: bool,
    preview_cap: usize,
) -> (usize, Option<String>) {
    let mut char_count = 0usize;
    let mut preview = String::new();
    let mut stack: Vec<Rc<Node>> = Vec::new();

    {
        let children = root.children.borrow();
        for child in children.iter().rev() {
            stack.push(Rc::clone(child));
        }
    }

    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } => {
                let text = contents.borrow();
                for token in text.split_whitespace() {
                    char_count = char_count.saturating_add(token.chars().count());
                    if capture_preview && preview.chars().count() < preview_cap {
                        if !preview.is_empty() {
                            preview.push(' ');
                        }
                        let remain = preview_cap.saturating_sub(preview.chars().count());
                        for ch in token.chars().take(remain) {
                            preview.push(ch);
                        }
                    }
                }
            }
            NodeData::Element { name, .. } => {
                if HTML_SKIP_TAGS.contains(&name.local.as_ref()) {
                    continue;
                }
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push(Rc::clone(child));
                }
            }
            _ => {
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push(Rc::clone(child));
                }
            }
        }
    }

    let preview_opt = (capture_preview && !preview.is_empty()).then_some(preview);
    (char_count, preview_opt)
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

    #[test]
    fn isolates_hidden_attr_including_hidden_false_and_inline_styles() {
        let html = br#"<html><body>
            <p>VISIBLE_INTRO</p>
            <div hidden>CANARY_BOOL</div>
            <div hidden="false">CANARY_FALSE</div>
            <span style="DISPLAY: None !important">CANARY_DISPLAY</span>
            <p style="visibility: hidden">CANARY_VIS</p>
            <p style="visibility: collapse">CANARY_COLLAPSE</p>
            <div hidden><p>NESTED_CHILD</p></div>
            <div hidden>   </div>
            <p hidden>SIB1</p><p hidden>SIB2</p>
            <span aria-hidden="true">VISIBLE_ICON</span>
            <p>VISIBLE_OUTRO</p>
        </body></html>"#;

        let isolated = HtmlParser
            .parse_with_context(
                html,
                "page.html",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("html isolate parses");
        // htmd 会对正文下划线做 Markdown 转义（如 `\_`），Debug 输出中对应 `\\_`。
        let rendered = format!("{:?}", isolated.blocks).replace("\\\\_", "_");
        assert!(rendered.contains("VISIBLE_INTRO"), "got: {rendered}");
        assert!(rendered.contains("VISIBLE_ICON"), "got: {rendered}");
        assert!(rendered.contains("VISIBLE_OUTRO"), "got: {rendered}");
        for canary in [
            "CANARY_BOOL",
            "CANARY_FALSE",
            "CANARY_DISPLAY",
            "CANARY_VIS",
            "CANARY_COLLAPSE",
            "NESTED_CHILD",
            "SIB1",
            "SIB2",
        ] {
            assert!(!rendered.contains(canary), "canary leaked: {canary}");
        }
        // 8 个非空隐藏外层节点（空 whitespace-only div 与嵌套子 p 不计）
        assert_eq!(isolated.pending_hidden.len(), 8);
        assert!(isolated.pending_hidden.iter().all(|f| {
            f.kind == HiddenKind::HiddenHtmlElement
                && f.basis == HiddenBasis::SpecRule
                && f.action == HiddenAction::Isolated
                && f.preview.is_none()
        }));

        let keep_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Keep,
            ..ParseContext::default()
        };
        let kept = HtmlParser
            .parse_with_context(html, "page.html", &Limits::default(), &keep_ctx)
            .expect("html keep parses");
        let kept_rendered = format!("{:?}", kept.blocks).replace("\\\\_", "_");
        assert!(
            kept_rendered.contains("CANARY_BOOL"),
            "got: {kept_rendered}"
        );
        assert!(
            kept_rendered.contains("CANARY_FALSE"),
            "got: {kept_rendered}"
        );
        assert_eq!(kept.pending_hidden.len(), 8);
        assert!(
            kept.pending_hidden
                .iter()
                .all(|f| f.action == HiddenAction::Kept)
        );
    }

    #[test]
    fn html_show_hidden_preview_is_redacted_through_pipeline() {
        let html = br#"<html><body><p>Normal</p><div hidden>Contact secret@example.com</div></body></html>"#;
        let opts = crate::pipeline::PipelineOptions {
            show_hidden: true,
            redact: true,
            ..crate::pipeline::PipelineOptions::default()
        };
        let out =
            crate::pipeline::convert_bytes("secret.html", html, &opts).expect("pipeline succeeds");
        assert!(out.markdown.contains("Normal"));
        assert!(!out.markdown.contains("secret@example.com"));
        let summary = out.report.hidden.expect("hidden summary present");
        let preview = summary.findings[0]
            .preview
            .as_deref()
            .expect("preview captured");
        assert!(preview.contains("[REDACTED:EMAIL]"));
        assert!(!preview.contains("secret@example.com"));
    }

    #[test]
    fn clean_html_fast_path_has_no_hidden_findings() {
        let html = b"<html><body><h1>Title</h1><p>Clean paragraph.</p></body></html>";
        assert!(!may_contain_hidden_markup("<h1>Title</h1><p>Clean.</p>"));
        let doc = HtmlParser
            .parse(html, "clean.html", &Limits::default())
            .expect("clean html parses");
        assert!(doc.pending_hidden.is_empty());
    }
}

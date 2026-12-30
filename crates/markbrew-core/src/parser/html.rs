use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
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
const MAX_STYLE_SCAN_BYTES: usize = 64 * 1024;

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
    let style_hidden_classes = if contains_ascii_ignore_case(html, b"<style") {
        collect_style_hidden_classes(&dom.document, MAX_STYLE_SCAN_BYTES)
    } else {
        HashMap::new()
    };
    let preview_buf_cap = limits.max_hidden_preview_chars.saturating_mul(2).max(256);

    let mut hidden_ptrs: HashSet<usize> = HashSet::new();
    let mut parents_to_prune: Vec<Rc<Node>> = Vec::new();
    let mut seen_parents: HashSet<usize> = HashSet::new();
    let mut findings: Vec<HiddenFinding> = Vec::new();

    // (node, parent, in_kept_suspect)
    let mut stack: Vec<(Rc<Node>, Option<Rc<Node>>, bool)> =
        vec![(Rc::clone(&dom.document), None, false)];
    let mut elem_seq = 0usize;

    while let Some((node, parent_opt, in_kept_suspect)) = stack.pop() {
        let mut should_descend = false;
        let mut child_in_kept_suspect = in_kept_suspect;
        let mut hidden_info: Option<(String, Cow<'static, str>, HiddenBasis)> = None;

        match &node.data {
            NodeData::Element { name, attrs, .. } => {
                let tag = name.local.as_ref();
                if HTML_SKIP_TAGS.contains(&tag) {
                    continue;
                }
                elem_seq = elem_seq.saturating_add(1);
                if let Some((reason, basis)) =
                    detect_html_hidden(&attrs.borrow(), &style_hidden_classes)
                {
                    if basis == HiddenBasis::Heuristic && in_kept_suspect {
                        // 已在 KeptSuspect 父节点内：跳过重复启发式上报，但继续下钻以免漏掉内层 SpecRule。
                        should_descend = true;
                    } else {
                        hidden_info = Some((tag.to_string(), reason, basis));
                    }
                } else {
                    should_descend = true;
                }
            }
            NodeData::Document => {
                should_descend = true;
            }
            _ => {}
        }

        if let Some((tag, reason, basis)) = hidden_info {
            let action = match (basis, ctx.hidden_policy) {
                (_, HiddenPolicy::Keep) => HiddenAction::Kept,
                (HiddenBasis::SpecRule, HiddenPolicy::Isolate | HiddenPolicy::Strict)
                | (HiddenBasis::Heuristic, HiddenPolicy::Strict) => HiddenAction::Isolated,
                (HiddenBasis::Heuristic, HiddenPolicy::Isolate) => HiddenAction::KeptSuspect,
            };
            let (char_count, preview) =
                collect_hidden_subtree_text(&node, ctx.capture_hidden_preview, preview_buf_cap);
            if char_count > 0 {
                findings.push(HiddenFinding {
                    kind: HiddenKind::HiddenHtmlElement,
                    basis,
                    action,
                    count: 1,
                    char_count,
                    location: format!("<{tag}> #{elem_seq} ({reason})"),
                    preview,
                });
            }
            match action {
                HiddenAction::Isolated => {
                    hidden_ptrs.insert(Rc::as_ptr(&node) as usize);
                    if let Some(parent) = parent_opt {
                        let parent_ptr = Rc::as_ptr(&parent) as usize;
                        if seen_parents.insert(parent_ptr) {
                            parents_to_prune.push(parent);
                        }
                    }
                    continue;
                }
                HiddenAction::Kept => {
                    // Keep 策略下与 Isolate 保持外层聚合口径一致，不重复上报嵌套子隐藏节点。
                    continue;
                }
                HiddenAction::KeptSuspect => {
                    // 节点保留在正文中，继续下钻以确保内部的 SpecRule 节点仍会被隔离。
                    should_descend = true;
                    child_in_kept_suspect = true;
                }
            }
        }

        if should_descend {
            let children_snapshot: Vec<Rc<Node>> = node.children.borrow().iter().cloned().collect();
            for child in children_snapshot.into_iter().rev() {
                stack.push((child, Some(Rc::clone(&node)), child_in_kept_suspect));
            }
        }
    }

    if hidden_ptrs.is_empty() {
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

const MAX_INLINE_HTML_TABLE_BYTES: usize = 256 * 1024;

/// 轻归一化外部 OCR（如 MinerU v4 `full.md`）输出的 Markdown（零新依赖、全离线）：
/// - 保护围栏代码块（`` ``` `` / `~~~`）不被改写；
/// - 将非代码块行首的转义无序列表 `\- ` 恢复为标准 `- `；
/// - 将非代码块中不含 `colspan` / `rowspan` / 嵌套 `<table>` 且未超限的
///   HTML `<table>...</table>` 片段复用 `htmd` + `compact_html_markdown` 转为紧凑管道表；
///   复杂表格、未闭合标签、超限片段或转换结果非管道表时原样保留。
#[must_use]
pub fn normalize_ocr_markdown(input: &str) -> String {
    normalize_ocr_markdown_with_limit(input, MAX_INLINE_HTML_TABLE_BYTES)
}

fn normalize_ocr_markdown_with_limit(input: &str, max_table_bytes: usize) -> String {
    if !input.contains("\\- ") && !contains_ascii_ignore_case(input, b"<table") {
        return input.to_string();
    }

    let normalized_nl = input.replace("\r\n", "\n").replace('\r', "\n");
    let src = normalized_nl.as_str();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut pos = 0usize;
    let mut open_fence: Option<(u8, usize)> = None;

    while pos < len {
        let line_end = src[pos..].find('\n').map_or(len, |rel| pos + rel);
        let line = &src[pos..line_end];
        let has_nl = line_end < len;

        if let Some((fence_char, fence_len)) = open_fence {
            out.push_str(line);
            if has_nl {
                out.push('\n');
            }
            if is_ocr_fence_close(line, fence_char, fence_len) {
                open_fence = None;
            }
            pos = if has_nl { line_end + 1 } else { len };
            continue;
        }

        if let Some(fence) = parse_ocr_fence_open(line) {
            open_fence = Some(fence);
            out.push_str(line);
            if has_nl {
                out.push('\n');
            }
            pos = if has_nl { line_end + 1 } else { len };
            continue;
        }

        if let Some(table_rel_start) = find_table_open_tag(line) {
            let table_start = pos + table_rel_start;
            let prefix = &line[..table_rel_start];
            let (table_end_opt, is_nested, exceeded_limit) =
                scan_html_table_block(src, table_start, max_table_bytes);

            let Some(table_end) = table_end_opt else {
                // 未闭合或扫描超限：剩余文本原样保留，避免重复回溯扫描。
                out.push_str(&src[pos..]);
                break;
            };

            let table_html = &src[table_start..table_end];
            let after_table_line_end = src[table_end..]
                .find('\n')
                .map_or(len, |rel| table_end + rel);
            let after_has_nl = after_table_line_end < len;
            let suffix = &src[table_end..after_table_line_end];

            if !exceeded_limit
                && !is_nested
                && !table_has_span_attr(table_html)
                && let Some(md_table) = convert_simple_html_table_to_markdown(table_html)
            {
                let prefix_trimmed = prefix.trim_end();
                if !prefix_trimmed.is_empty() {
                    out.push_str(prefix_trimmed);
                    out.push_str("\n\n");
                }
                out.push_str(&md_table);
                let suffix_trimmed = suffix.trim_start();
                if !suffix_trimmed.is_empty() {
                    out.push_str("\n\n");
                    out.push_str(suffix_trimmed);
                }
            } else {
                out.push_str(prefix);
                out.push_str(table_html);
                out.push_str(suffix);
            }

            if after_has_nl {
                out.push('\n');
                pos = after_table_line_end + 1;
            } else {
                pos = len;
            }
            continue;
        }

        out.push_str(&unescape_leading_list_marker(line));
        if has_nl {
            out.push('\n');
        }
        pos = if has_nl { line_end + 1 } else { len };
    }

    out
}

fn parse_ocr_fence_open(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return None;
    }
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = &trimmed[count..];
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_ocr_fence_close(line: &str, fence_char: u8, fence_len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return false;
    }
    let count = trimmed.bytes().take_while(|&b| b == fence_char).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn unescape_leading_list_marker(line: &str) -> String {
    let indent_len = line
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    let rest = &line[indent_len..];
    if let Some(after) = rest.strip_prefix("\\- ") {
        format!("{}- {}", &line[..indent_len], after)
    } else {
        line.to_string()
    }
}

fn find_table_open_tag(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i + 6 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"table")
            && (i + 6 == bytes.len()
                || matches!(bytes[i + 6], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 扫描从 `table_start` 开始的 `<table>...</table>` 范围。
/// 返回 `(matching_end_offset, has_nested_table, exceeded_limit)`。
fn scan_html_table_block(
    src: &str,
    table_start: usize,
    max_table_bytes: usize,
) -> (Option<usize>, bool, bool) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = table_start;
    let mut depth = 0usize;
    let mut has_nested = false;
    let mut exceeded = false;

    while i < len {
        if i - table_start > max_table_bytes {
            exceeded = true;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }

        if i + 6 <= len
            && bytes[i + 1..i + 6].eq_ignore_ascii_case(b"table")
            && (i + 6 == len || matches!(bytes[i + 6], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            if let Some(tag_end) = find_tag_close(bytes, i + 6) {
                if depth > 0 {
                    has_nested = true;
                }
                let self_closing = tag_end > i + 1
                    && bytes[..tag_end]
                        .iter()
                        .rev()
                        .find(|b| !b.is_ascii_whitespace())
                        .is_some_and(|&b| b == b'/');
                if !self_closing {
                    depth += 1;
                } else if depth == 0 {
                    let end = tag_end + 1;
                    if end - table_start > max_table_bytes {
                        exceeded = true;
                    }
                    return (Some(end), has_nested, exceeded);
                }
                i = tag_end + 1;
                continue;
            }
            return (None, has_nested, exceeded);
        }

        if i + 7 <= len
            && bytes[i + 1..i + 7].eq_ignore_ascii_case(b"/table")
            && (i + 7 == len || matches!(bytes[i + 7], b'>' | b' ' | b'\t' | b'\n' | b'\r'))
            && let Some(tag_end) = find_tag_close(bytes, i + 7)
        {
            depth = depth.saturating_sub(1);
            let end = tag_end + 1;
            if depth == 0 {
                if end - table_start > max_table_bytes {
                    exceeded = true;
                }
                return (Some(end), has_nested, exceeded);
            }
            i = end;
            continue;
        }

        i += 1;
    }

    (None, has_nested, exceeded)
}

fn find_tag_close(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn table_has_span_attr(table_html: &str) -> bool {
    let bytes = table_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(tag_end) = find_tag_close(bytes, i + 1) else {
            break;
        };
        if tag_contains_span_attr(&bytes[i + 1..tag_end]) {
            return true;
        }
        i = tag_end + 1;
    }
    false
}

fn tag_contains_span_attr(tag_inner: &[u8]) -> bool {
    let len = tag_inner.len();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < len {
        let b = tag_inner[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            let mut j = i;
            while j < len && tag_inner[j].is_ascii_whitespace() {
                j += 1;
            }
            for attr in [b"colspan".as_slice(), b"rowspan".as_slice()] {
                if j + attr.len() <= len && tag_inner[j..j + attr.len()].eq_ignore_ascii_case(attr)
                {
                    let mut k = j + attr.len();
                    while k < len && tag_inner[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < len && tag_inner[k] == b'=' {
                        return true;
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    false
}

fn convert_simple_html_table_to_markdown(table_html: &str) -> Option<String> {
    let prepared = if table_has_th_tag(table_html) {
        None
    } else {
        promote_first_row_td_to_th(table_html)
    };
    let html = prepared.as_deref().unwrap_or(table_html);
    let converter = build_html_converter();
    let raw = converter.convert(html).ok()?;
    let compact = compact_html_markdown(&raw);
    let trimmed = compact.trim();
    if is_valid_gfm_pipe_table(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn table_has_th_tag(table_html: &str) -> bool {
    let bytes = table_html.as_bytes();
    let mut i = 0usize;
    while i + 3 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 3].eq_ignore_ascii_case(b"th")
            && (i + 3 == bytes.len()
                || matches!(bytes[i + 3], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            return true;
        }
        i += 1;
    }
    false
}

/// MinerU v4 常见无 `<th>` / `<thead>` 的 `<table><tr><td>...</td></tr>...</table>`：
/// 在无合并单元格与无嵌套的前提下，将首行 `<td>` 提升为 `<th>` 以便 `htmd` 输出 GFM 管道表。
fn promote_first_row_td_to_th(table_html: &str) -> Option<String> {
    let bytes = table_html.as_bytes();
    let mut tr_start = None;
    let mut tr_end = None;
    let mut i = 0usize;
    while i + 3 <= bytes.len() {
        if bytes[i] == b'<' {
            if tr_start.is_none()
                && bytes[i + 1..i + 3].eq_ignore_ascii_case(b"tr")
                && (i + 3 == bytes.len()
                    || matches!(bytes[i + 3], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
                && let Some(close) = find_tag_close(bytes, i + 3)
            {
                tr_start = Some(i);
                i = close + 1;
                continue;
            }
            if tr_start.is_some()
                && i + 4 <= bytes.len()
                && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"/tr")
                && (i + 4 == bytes.len()
                    || matches!(bytes[i + 4], b'>' | b' ' | b'\t' | b'\n' | b'\r'))
                && let Some(close) = find_tag_close(bytes, i + 4)
            {
                tr_end = Some(close + 1);
                break;
            }
        }
        i += 1;
    }
    let (start, end) = (tr_start?, tr_end?);
    let mut out = String::with_capacity(table_html.len());
    out.push_str(&table_html[..start]);
    let row_slice = &table_html[start..end];
    let row_bytes = row_slice.as_bytes();
    let mut j = 0usize;
    let mut replaced = false;
    while j < row_bytes.len() {
        if row_bytes[j] == b'<'
            && j + 3 <= row_bytes.len()
            && row_bytes[j + 1..j + 3].eq_ignore_ascii_case(b"td")
            && (j + 3 == row_bytes.len()
                || matches!(row_bytes[j + 3], b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            out.push_str("<th");
            j += 3;
            replaced = true;
            continue;
        }
        if row_bytes[j] == b'<'
            && j + 4 <= row_bytes.len()
            && row_bytes[j + 1..j + 4].eq_ignore_ascii_case(b"/td")
            && (j + 4 == row_bytes.len()
                || matches!(row_bytes[j + 4], b'>' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            out.push_str("</th");
            j += 4;
            replaced = true;
            continue;
        }
        let ch = row_slice[j..].chars().next()?;
        out.push(ch);
        j += ch.len_utf8();
    }
    if !replaced {
        return None;
    }
    out.push_str(&table_html[end..]);
    Some(out)
}

fn is_valid_gfm_pipe_table(md: &str) -> bool {
    let mut lines = md.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(header) = lines.next() else {
        return false;
    };
    let Some(sep) = lines.next() else {
        return false;
    };
    if !(header.starts_with('|') && header.ends_with('|')) {
        return false;
    }
    if !(sep.starts_with('|') && sep.ends_with('|')) {
        return false;
    }
    let sep_inner = &sep[1..sep.len() - 1];
    !sep_inner.is_empty()
        && sep_inner.split('|').all(|cell| {
            let c = cell.trim();
            !c.is_empty()
                && c.chars().any(|ch| ch == '-')
                && c.chars().all(|ch| ch == '-' || ch == ':')
        })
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

fn detect_html_hidden(
    attrs: &[html5ever::Attribute],
    style_hidden_classes: &HashMap<String, &'static str>,
) -> Option<(Cow<'static, str>, HiddenBasis)> {
    if attrs
        .iter()
        .any(|attr| str::eq_ignore_ascii_case(&attr.name.local, "hidden"))
    {
        return Some((Cow::Borrowed("attr=hidden"), HiddenBasis::SpecRule));
    }

    let mut heuristic_hit: Option<Cow<'static, str>> = None;

    for attr in attrs {
        if str::eq_ignore_ascii_case(&attr.name.local, "style")
            && let Some((reason, basis)) = detect_inline_style_hidden(&attr.value)
        {
            if basis == HiddenBasis::SpecRule {
                return Some((Cow::Borrowed(reason), HiddenBasis::SpecRule));
            }
            heuristic_hit.get_or_insert(Cow::Borrowed(reason));
        }
    }

    if let Some(reason) = heuristic_hit {
        return Some((reason, HiddenBasis::Heuristic));
    }

    if !style_hidden_classes.is_empty() {
        for attr in attrs {
            if str::eq_ignore_ascii_case(&attr.name.local, "class") {
                for token in attr.value.split_ascii_whitespace() {
                    if let Some(&reason) = style_hidden_classes.get(token) {
                        return Some((
                            Cow::Owned(format!("class=.{token}:{reason}")),
                            HiddenBasis::Heuristic,
                        ));
                    }
                }
            }
        }
    }

    None
}

fn detect_inline_style_hidden(style: &str) -> Option<(&'static str, HiddenBasis)> {
    let (reason, basis) = classify_css_declarations(style)?;
    let prefixed = match reason {
        "display:none" => "style=display:none",
        "visibility:hidden" => "style=visibility:hidden",
        "visibility:collapse" => "style=visibility:collapse",
        "opacity:0" => "style=opacity:0",
        "font-size:0" => "style=font-size:0",
        "white-on-white" => "style=white-on-white",
        "offscreen" => "style=offscreen",
        "color:transparent" => "style=color:transparent",
        other => other,
    };
    Some((prefixed, basis))
}

fn collect_style_hidden_classes(
    root: &Rc<Node>,
    max_bytes: usize,
) -> HashMap<String, &'static str> {
    let mut classes = HashMap::new();
    let mut scanned_bytes = 0usize;
    let mut stack: Vec<Rc<Node>> = vec![Rc::clone(root)];

    while let Some(node) = stack.pop() {
        if scanned_bytes >= max_bytes {
            break;
        }
        match &node.data {
            NodeData::Element { name, .. } => {
                if str::eq_ignore_ascii_case(&name.local, "style") {
                    let mut css = String::new();
                    for child in node.children.borrow().iter() {
                        if let NodeData::Text { contents } = &child.data {
                            let text = contents.borrow();
                            let remain = max_bytes.saturating_sub(scanned_bytes);
                            if remain == 0 {
                                break;
                            }
                            if text.len() <= remain {
                                css.push_str(&text);
                                scanned_bytes += text.len();
                            } else {
                                let end = floor_char_boundary(&text, remain);
                                css.push_str(&text[..end]);
                                scanned_bytes = max_bytes;
                                break;
                            }
                        }
                    }
                    if !css.is_empty() {
                        parse_style_hidden_classes(&css, &mut classes);
                    }
                    continue;
                }
                if matches!(
                    name.local.as_ref(),
                    "script" | "noscript" | "svg" | "iframe" | "canvas" | "template"
                ) {
                    continue;
                }
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push(Rc::clone(child));
                }
            }
            NodeData::Document => {
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push(Rc::clone(child));
                }
            }
            _ => {}
        }
    }

    classes
}

fn strip_css_comments(css: &str) -> Cow<'_, str> {
    if !css.contains("/*") {
        return Cow::Borrowed(css);
    }
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    let mut last = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out.push_str(&css[last..i]);
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            } else {
                i = bytes.len();
            }
            last = i;
        } else {
            i += 1;
        }
    }
    if last < css.len() {
        out.push_str(&css[last..]);
    }
    Cow::Owned(out)
}

/// 线性扫描 `<style>` 顶层简单 `.class { ... }` 规则（自动跳过 `@media` / `@keyframes` 等条件块）。
fn parse_style_hidden_classes(css: &str, out: &mut HashMap<String, &'static str>) {
    let cleaned = strip_css_comments(css);
    let src = cleaned.as_ref();
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        if bytes[i] == b'@' {
            // 跳过 `@import ...;` 或 `@media (...) { ... }` 整块，避免响应式/打印规则误报。
            i += 1;
            let mut quote: Option<u8> = None;
            while i < len {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == b'\\' && i + 1 < len {
                        i += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b';' {
                    i += 1;
                    break;
                } else if b == b'{' {
                    i = skip_css_brace_block(bytes, i);
                    break;
                }
                i += 1;
            }
            continue;
        }

        let sel_start = i;
        let mut quote: Option<u8> = None;
        let mut brace_pos: Option<usize> = None;
        while i < len {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'{' {
                brace_pos = Some(i);
                break;
            } else if b == b'}' {
                i += 1;
                break;
            }
            i += 1;
        }

        let Some(open_brace) = brace_pos else {
            continue;
        };
        let block_end = skip_css_brace_block(bytes, open_brace);
        let decl_end = if block_end > open_brace + 1 && bytes[block_end - 1] == b'}' {
            block_end - 1
        } else {
            block_end
        };
        let selector_list = src[sel_start..open_brace].trim();
        let decl_block = &src[open_brace + 1..decl_end];
        i = block_end;

        if let Some((reason, _basis)) = classify_css_declarations(decl_block) {
            for raw_sel in selector_list.split(',') {
                if let Some(class_name) = parse_simple_class_selector(raw_sel.trim()) {
                    out.insert(class_name.to_string(), reason);
                }
            }
        }
    }
}

fn skip_css_brace_block(bytes: &[u8], open_brace: usize) -> usize {
    let len = bytes.len();
    let mut i = open_brace + 1;
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    while i < len && depth > 0 {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
        }
        i += 1;
    }
    i
}

fn parse_simple_class_selector(sel: &str) -> Option<&str> {
    let name = sel.strip_prefix('.')?;
    if name.is_empty() {
        return None;
    }
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
    {
        Some(name)
    } else {
        None
    }
}

fn classify_css_declarations(style: &str) -> Option<(&'static str, HiddenBasis)> {
    let cleaned = strip_css_comments(style);
    let mut heuristic: Option<&'static str> = None;
    let mut color_white = false;
    let mut bg_white = false;
    let mut positioned = false;
    let mut offscreen_offset = false;

    for decl in cleaned.split(';') {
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
        match prop.as_str() {
            "display" if val == "none" => return Some(("display:none", HiddenBasis::SpecRule)),
            "visibility" if val == "hidden" => {
                return Some(("visibility:hidden", HiddenBasis::SpecRule));
            }
            "visibility" if val == "collapse" => {
                return Some(("visibility:collapse", HiddenBasis::SpecRule));
            }
            "opacity" if is_css_zero_number(&val) => {
                heuristic.get_or_insert("opacity:0");
            }
            "font-size" if is_css_zero_length(&val) => {
                heuristic.get_or_insert("font-size:0");
            }
            "color" => {
                if is_css_white_color(&val) {
                    color_white = true;
                } else if val == "transparent" {
                    heuristic.get_or_insert("color:transparent");
                }
            }
            "background" | "background-color" => {
                if is_css_white_background(&val) {
                    bg_white = true;
                }
            }
            "position" if matches!(val.as_str(), "absolute" | "fixed") => {
                positioned = true;
            }
            "left" | "top" | "right" | "bottom" if is_large_negative_css_offset(&val) => {
                offscreen_offset = true;
            }
            "text-indent" if is_large_negative_css_offset(&val) => {
                heuristic.get_or_insert("offscreen");
            }
            _ => {}
        }
    }

    if color_white && bg_white {
        heuristic.get_or_insert("white-on-white");
    }
    if positioned && offscreen_offset {
        heuristic.get_or_insert("offscreen");
    }

    heuristic.map(|reason| (reason, HiddenBasis::Heuristic))
}

fn is_css_zero_number(val: &str) -> bool {
    let trimmed = val.trim().strip_suffix('%').unwrap_or(val.trim()).trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed
        .parse::<f64>()
        .is_ok_and(|n| n.is_finite() && n == 0.0)
}

fn is_css_zero_length(val: &str) -> bool {
    let trimmed = val.trim();
    let num_part = [
        "vmin", "vmax", "rem", "px", "pt", "em", "vw", "vh", "ch", "ex", "cm", "mm", "in", "pc",
        "%",
    ]
    .iter()
    .find_map(|unit| trimmed.strip_suffix(unit))
    .unwrap_or(trimmed);
    is_css_zero_number(num_part)
}

fn is_css_white_color(val: &str) -> bool {
    let trimmed = val.trim();
    if matches!(trimmed, "white" | "#fff" | "#ffffff" | "#ffffffff") {
        return true;
    }
    let inner = trimmed
        .strip_prefix("rgb(")
        .or_else(|| trimmed.strip_prefix("rgba("))
        .and_then(|s| s.strip_suffix(')'));
    let Some(inner) = inner else {
        return false;
    };
    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 3 || parts.len() > 4 {
        return false;
    }
    let parse_channel = |s: &str| -> Option<f64> {
        if let Some(pct) = s.strip_suffix('%') {
            pct.parse::<f64>().ok().map(|p| p * 2.55)
        } else {
            s.parse::<f64>().ok()
        }
    };
    let (Some(r), Some(g), Some(b)) = (
        parse_channel(parts[0]),
        parse_channel(parts[1]),
        parse_channel(parts[2]),
    ) else {
        return false;
    };
    if r < 250.0 || g < 250.0 || b < 250.0 {
        return false;
    }
    if let Some(alpha_raw) = parts.get(3) {
        let alpha = if let Some(pct) = alpha_raw.strip_suffix('%') {
            pct.parse::<f64>().ok().map(|p| p / 100.0)
        } else {
            alpha_raw.parse::<f64>().ok()
        };
        return alpha.is_some_and(|a| a >= 0.9);
    }
    true
}

fn is_css_white_background(val: &str) -> bool {
    if is_css_white_color(val) {
        return true;
    }
    val.split_ascii_whitespace()
        .any(|tok| !tok.contains('(') && is_css_white_color(tok))
}

fn is_large_negative_css_offset(val: &str) -> bool {
    let trimmed = val.trim();
    if !trimmed.starts_with('-') {
        return false;
    }
    if let Some(num) = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("pt"))
    {
        return num.trim().parse::<f64>().is_ok_and(|n| n <= -1000.0);
    }
    if let Some(num) = trimmed
        .strip_suffix("rem")
        .or_else(|| trimmed.strip_suffix("em"))
        .or_else(|| trimmed.strip_suffix("vw"))
        .or_else(|| trimmed.strip_suffix("vh"))
    {
        return num.trim().parse::<f64>().is_ok_and(|n| n <= -100.0);
    }
    false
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

    #[test]
    fn normalizes_mineru_tables_and_escaped_lists_with_fallbacks() {
        let raw = concat!(
            "# 标题\n\n",
            "\\- 第一项\n",
            "  \\- 缩进子项\n",
            "正文里的 \\- 不改写。\n\n",
            "<table><thead><tr><th>语言</th><th>耗时</th></tr></thead>",
            "<tbody><tr><td>Rust</td><td>1ms</td></tr></tbody></table>\n\n",
            "<table><tr><td>无表头A</td><td>无表头B</td></tr><tr><td>1</td><td>2</td></tr></table>\n\n",
            "```md\n",
            "\\- 代码块内列表保持原样\n",
            "<table><tr><th>保留</th></tr><tr><td>原HTML</td></tr></table>\n",
            "```\n\n",
            "<table><tr><td colspan=\"2\">合并单元格</td></tr><tr><td>a</td><td>b</td></tr></table>\n\n",
            "<table><tr><td>外层<table><tr><td>嵌套</td></tr></table></td></tr></table>"
        );

        let out = normalize_ocr_markdown(raw);
        assert!(out.contains("- 第一项"), "out:\n{out}");
        assert!(out.contains("  - 缩进子项"), "out:\n{out}");
        assert!(out.contains("正文里的 \\- 不改写。"), "out:\n{out}");
        assert!(
            out.contains("| 语言 | 耗时 |\n| --- | --- |\n| Rust | 1ms |"),
            "out:\n{out}"
        );
        assert!(
            out.contains("| 无表头A | 无表头B |\n| --- | --- |\n| 1 | 2 |"),
            "headerless table should convert: \n{out}"
        );
        assert!(out.contains("\\- 代码块内列表保持原样"), "out:\n{out}");
        assert!(
            out.contains("<table><tr><th>保留</th></tr><tr><td>原HTML</td></tr></table>"),
            "out:\n{out}"
        );
        assert!(
            out.contains("<td colspan=\"2\">合并单元格</td>"),
            "out:\n{out}"
        );
        assert!(
            out.contains("外层<table><tr><td>嵌套</td></tr></table>"),
            "out:\n{out}"
        );

        // 正文包含 colspan 字样不应误触发降级
        let text_colspan = "<table><thead><tr><th>说明</th></tr></thead><tbody><tr><td>the colspan=2 text</td></tr></tbody></table>";
        let text_colspan_out = normalize_ocr_markdown(text_colspan);
        assert!(
            text_colspan_out.contains("| 说明 |\n| --- |\n| the colspan=2 text |"),
            "out:\n{text_colspan_out}"
        );

        // 超限与未闭合保底
        let unclosed = "前文\n<table><tr><td>unclosed";
        assert_eq!(normalize_ocr_markdown(unclosed), unclosed);

        let oversized = "<table><thead><tr><th>A</th></tr></thead><tbody><tr><td>1234567890</td></tr></tbody></table>";
        assert_eq!(normalize_ocr_markdown_with_limit(oversized, 16), oversized);

        // 归一化结果进入 markdown_to_blocks 后生成一等 Table 与 List 块
        let blocks = markdown_to_blocks(&out);
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, Block::List { ordered: false, .. }))
        );
        assert!(blocks.iter().any(|b| matches!(b, Block::Table { .. })));
    }

    #[test]
    fn html_heuristic_styles_and_style_classes_respect_isolate_strict_and_keep() {
        let html = br#"<!doctype html><html><head><style>
            /* adversarial class rules */
            .sr-hack { position: absolute; left: -9999px; }
            .ghost { color: #ffffff; background: #fff; }
            .zero { font-size: 0px !important; }
            .cls-none { display: none; }
            @media (max-width: 768px) {
                .responsive-ok { display: none; }
            }
            .hover-ok:hover { opacity: 0; }
        </style></head><body>
            <p>VISIBLE_BODY</p>
            <p class="responsive-ok">VISIBLE_RESPONSIVE</p>
            <p class="hover-ok">VISIBLE_HOVER</p>
            <div style="display:none">SPEC_DISPLAY</div>
            <div style="opacity: 0.0 !important">HEUR_OPACITY</div>
            <p style="font-size:0px">HEUR_INLINE_ZERO</p>
            <p class="foo ghost">HEUR_WHITE_CLASS</p>
            <p class="sr-hack">HEUR_OFFSCREEN_CLASS</p>
            <p class="zero">HEUR_ZERO_CLASS</p>
            <div class="cls-none">HEUR_STYLE_DISPLAY_NONE<span style="display:none">NESTED_SPEC_IN_HEUR</span></div>
        </body></html>"#;

        // 1. Isolate（默认）：SpecRule 隔离；Heuristic（含 <style> 类与 opacity/font-size:0）保留正文并记 KeptSuspect
        let isolated = HtmlParser
            .parse_with_context(
                html,
                "adv.html",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("isolate parse");
        let iso_rendered = format!("{:?}", isolated.blocks).replace("\\\\_", "_");
        assert!(iso_rendered.contains("VISIBLE_BODY"));
        assert!(iso_rendered.contains("VISIBLE_RESPONSIVE"));
        assert!(iso_rendered.contains("VISIBLE_HOVER"));
        assert!(!iso_rendered.contains("SPEC_DISPLAY"));
        assert!(!iso_rendered.contains("NESTED_SPEC_IN_HEUR"));
        for heur in [
            "HEUR_OPACITY",
            "HEUR_INLINE_ZERO",
            "HEUR_WHITE_CLASS",
            "HEUR_OFFSCREEN_CLASS",
            "HEUR_ZERO_CLASS",
            "HEUR_STYLE_DISPLAY_NONE",
        ] {
            assert!(
                iso_rendered.contains(heur),
                "isolate should keep heuristic in body: {heur}"
            );
        }
        let spec_count = isolated
            .pending_hidden
            .iter()
            .filter(|f| f.basis == HiddenBasis::SpecRule && f.action == HiddenAction::Isolated)
            .count();
        let suspect_count = isolated
            .pending_hidden
            .iter()
            .filter(|f| f.basis == HiddenBasis::Heuristic && f.action == HiddenAction::KeptSuspect)
            .count();
        assert_eq!(spec_count, 2, "findings: {:?}", isolated.pending_hidden);
        assert_eq!(suspect_count, 6, "findings: {:?}", isolated.pending_hidden);

        // 2. Strict：SpecRule 与 Heuristic 全部从正文隔离
        let strict_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Strict,
            ..ParseContext::default()
        };
        let strict = HtmlParser
            .parse_with_context(html, "adv.html", &Limits::default(), &strict_ctx)
            .expect("strict parse");
        let strict_rendered = format!("{:?}", strict.blocks).replace("\\\\_", "_");
        assert!(strict_rendered.contains("VISIBLE_BODY"));
        assert!(strict_rendered.contains("VISIBLE_RESPONSIVE"));
        assert!(strict_rendered.contains("VISIBLE_HOVER"));
        for hidden_marker in [
            "SPEC_DISPLAY",
            "NESTED_SPEC_IN_HEUR",
            "HEUR_OPACITY",
            "HEUR_INLINE_ZERO",
            "HEUR_WHITE_CLASS",
            "HEUR_OFFSCREEN_CLASS",
            "HEUR_ZERO_CLASS",
            "HEUR_STYLE_DISPLAY_NONE",
        ] {
            assert!(
                !strict_rendered.contains(hidden_marker),
                "strict leaked marker: {hidden_marker}"
            );
        }
        assert!(
            strict
                .pending_hidden
                .iter()
                .all(|f| f.action == HiddenAction::Isolated)
        );
        assert_eq!(strict.pending_hidden.len(), 7);

        // 3. Keep：全部保留并标 Kept
        let keep_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Keep,
            ..ParseContext::default()
        };
        let kept = HtmlParser
            .parse_with_context(html, "adv.html", &Limits::default(), &keep_ctx)
            .expect("keep parse");
        let kept_rendered = format!("{:?}", kept.blocks).replace("\\\\_", "_");
        assert!(kept_rendered.contains("SPEC_DISPLAY"));
        assert!(kept_rendered.contains("HEUR_WHITE_CLASS"));
        assert!(
            kept.pending_hidden
                .iter()
                .all(|f| f.action == HiddenAction::Kept)
        );

        // 4. <style> 扫描上限防线（超限截断后不报错、不越界）
        let padding = "a".repeat(200);
        let tiny_cap_html = format!(
            "<html><head><style>/*{padding}*/.late {{ display:none; }}</style></head><body><p class=\"late\">X</p></body></html>"
        );
        let dom = parse_document(RcDom::default(), ParseOpts::default()).one(tiny_cap_html);
        let map = collect_style_hidden_classes(&dom.document, 32);
        assert!(!map.contains_key("late"));
    }
}

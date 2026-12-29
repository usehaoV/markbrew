use crate::ir::{Block, CnFormatStats, Document, PipelineReport};
use crate::text::{is_ascii_alnum, is_cjk, is_cjk_closer};
use crate::traits::TransformPass;

/// 中文排版净化规则开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CnFormatOptions {
    pub fix_spacing: bool,
    pub fix_dash: bool,
    pub fix_punctuation: bool,
    pub trim_whitespace: bool,
}

impl Default for CnFormatOptions {
    fn default() -> Self {
        Self {
            fix_spacing: true,
            fix_dash: true,
            fix_punctuation: true,
            trim_whitespace: true,
        }
    }
}

/// 中文排版净化 Pass：在保护代码块、行内代码、链接、URL、HTML 标签与模板变量的前提下执行 4 项规则。
#[derive(Debug, Default, Clone, Copy)]
pub struct CnFormatPass {
    pub options: CnFormatOptions,
}

impl CnFormatPass {
    #[must_use]
    pub const fn new(options: CnFormatOptions) -> Self {
        Self { options }
    }
}

impl TransformPass for CnFormatPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport) {
        let mut total = CnFormatStats::default();

        for block in &mut doc.blocks {
            match block {
                Block::Heading { text, .. } | Block::Paragraph(text) | Block::Quote(text) => {
                    let (formatted, stats) = format_chinese_text(text, self.options);
                    *text = formatted;
                    merge_stats(&mut total, &stats);
                }
                Block::List { items, .. } => {
                    for item in items {
                        let (formatted, stats) = format_chinese_text(item, self.options);
                        *item = formatted;
                        merge_stats(&mut total, &stats);
                    }
                }
                Block::Table { headers, rows } => {
                    for cell in headers {
                        let (formatted, stats) = format_chinese_text(cell, self.options);
                        *cell = formatted;
                        merge_stats(&mut total, &stats);
                    }
                    for row in rows {
                        for cell in row {
                            let (formatted, stats) = format_chinese_text(cell, self.options);
                            *cell = formatted;
                            merge_stats(&mut total, &stats);
                        }
                    }
                }
                Block::CodeBlock { .. } => {
                    total.protected_blocks += 1;
                }
                Block::SectionBreak { .. } | Block::ThematicBreak => {}
            }
        }

        report.cn_format = Some(total);
    }
}

fn merge_stats(acc: &mut CnFormatStats, delta: &CnFormatStats) {
    acc.spacing_fixes += delta.spacing_fixes;
    acc.dash_fixes += delta.dash_fixes;
    acc.punctuation_fixes += delta.punctuation_fixes;
    acc.whitespace_fixes += delta.whitespace_fixes;
    acc.protected_blocks += delta.protected_blocks;
    acc.changed |= delta.changed;
}

#[derive(Debug, PartialEq, Eq)]
enum Segment<'a> {
    Prose(&'a str),
    Protected(&'a str),
    LinkTarget(&'a str),
    FencedCode(&'a str),
}

/// 纯函数中文排版净化接口（单遍 O(N)，自带 Markdown 保护区切分）。
#[must_use]
pub fn format_chinese_text(raw: &str, opts: CnFormatOptions) -> (String, CnFormatStats) {
    let normalized_nl = raw.replace("\r\n", "\n");
    let input = normalized_nl.as_str();
    let segments = split_segments(input);

    let mut stats = CnFormatStats::default();
    let mut out = String::with_capacity(input.len() + 32);
    let mut after_link_target = false;

    for seg in segments {
        match seg {
            Segment::FencedCode(s) | Segment::Protected(s) => {
                stats.protected_blocks += 1;
                after_link_target = false;
                out.push_str(s);
            }
            Segment::LinkTarget(s) => {
                stats.protected_blocks += 1;
                after_link_target = true;
                out.push_str(s);
            }
            Segment::Prose(s) => {
                let s = if opts.fix_punctuation && after_link_target {
                    trim_space_before_cjk_punct(s, &mut stats)
                } else {
                    s
                };
                after_link_target = false;
                let mut current = s.to_string();
                if opts.fix_dash {
                    let (fixed, count) = fix_em_dashes(&current);
                    stats.dash_fixes += count;
                    current = fixed;
                }
                if opts.fix_punctuation {
                    let (fixed, count) = fix_cn_punctuation(&current);
                    stats.punctuation_fixes += count;
                    let (fixed, ws_count) = remove_spaces_before_cjk_punct(&fixed);
                    stats.whitespace_fixes += ws_count;
                    current = fixed;
                }
                if opts.fix_spacing {
                    let (fixed, count) = fix_cjk_latin_spacing(&current);
                    stats.spacing_fixes += count;
                    current = fixed;
                }
                if opts.trim_whitespace {
                    let (fixed, count) = clean_prose_whitespace(&current);
                    stats.whitespace_fixes += count;
                    current = fixed;
                }
                out.push_str(&current);
            }
        }
    }

    stats.changed = out != input;
    (out, stats)
}

/// 第一层切分：隔离围栏代码块；对非代码区切分行内保护区。
fn split_segments(input: &str) -> Vec<Segment<'_>> {
    let mut result = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut prose_start = 0usize;

    while pos < len {
        let line_start = pos;
        let line_end = match input[pos..].find('\n') {
            Some(rel) => pos + rel + 1,
            None => len,
        };
        let line = &input[line_start..line_end];

        if let Some((fence_byte, fence_len)) = detect_fence_open(line) {
            if prose_start < line_start {
                split_inline_protected(&input[prose_start..line_start], &mut result);
            }
            let block_start = line_start;
            pos = line_end;
            while pos < len {
                let next_end = match input[pos..].find('\n') {
                    Some(rel) => pos + rel + 1,
                    None => len,
                };
                let next_line = &input[pos..next_end];
                pos = next_end;
                if is_fence_close(next_line, fence_byte, fence_len) {
                    break;
                }
            }
            result.push(Segment::FencedCode(&input[block_start..pos]));
            prose_start = pos;
            continue;
        }

        pos = line_end;
    }

    if prose_start < len {
        split_inline_protected(&input[prose_start..len], &mut result);
    }

    result
}

fn detect_fence_open(line: &str) -> Option<(u8, usize)> {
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
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_fence_close(line: &str, fence_byte: u8, fence_len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return false;
    }
    let count = trimmed.bytes().take_while(|&b| b == fence_byte).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

/// 第二层切分：在单遍 O(N) 内隔离行内代码、数学公式 `$...$` / `$$...$$`、URL、Markdown 链接目标 `](...)`、HTML 标签与 `{{变量}}`。
fn split_inline_protected<'a>(chunk: &'a str, out: &mut Vec<Segment<'a>>) {
    let bytes = chunk.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut prose_start = 0usize;

    while i < len {
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(end) = find_closing_ticks(chunk, i + tick_count, tick_count) {
                if prose_start < i {
                    out.push(Segment::Prose(&chunk[prose_start..i]));
                }
                out.push(Segment::Protected(&chunk[i..end]));
                i = end;
                prose_start = i;
                continue;
            }
        }

        if bytes[i] == b'$'
            && !is_escaped_dollar(bytes, i)
            && let Some(end) = find_math_span_end(chunk, i)
        {
            if prose_start < i {
                out.push(Segment::Prose(&chunk[prose_start..i]));
            }
            out.push(Segment::Protected(&chunk[i..end]));
            i = end;
            prose_start = i;
            continue;
        }

        if bytes[i] == b']'
            && i + 1 < len
            && bytes[i + 1] == b'('
            && let Some(end) = find_closing_paren(chunk, i + 2)
        {
            if prose_start < i + 1 {
                out.push(Segment::Prose(&chunk[prose_start..i + 1]));
            }
            out.push(Segment::LinkTarget(&chunk[i + 1..end]));
            i = end;
            prose_start = i;
            continue;
        }

        if chunk[i..].starts_with("https://")
            || chunk[i..].starts_with("http://")
            || chunk[i..].starts_with("file://")
        {
            let end = scan_url_end(chunk, i);
            if prose_start < i {
                out.push(Segment::Prose(&chunk[prose_start..i]));
            }
            out.push(Segment::Protected(&chunk[i..end]));
            i = end;
            prose_start = i;
            continue;
        }

        if chunk[i..].starts_with("{{")
            && let Some(end) = find_template_var_end(chunk, i + 2)
        {
            if prose_start < i {
                out.push(Segment::Prose(&chunk[prose_start..i]));
            }
            out.push(Segment::Protected(&chunk[i..end]));
            i = end;
            prose_start = i;
            continue;
        }

        if chunk[i..].starts_with("{++")
            || chunk[i..].starts_with("++}")
            || chunk[i..].starts_with("{--")
            || chunk[i..].starts_with("--}")
        {
            if prose_start < i {
                out.push(Segment::Prose(&chunk[prose_start..i]));
            }
            out.push(Segment::Protected(&chunk[i..i + 3]));
            i += 3;
            prose_start = i;
            continue;
        }

        if bytes[i] == b'<'
            && let Some(end) = find_html_tag_end(chunk, i)
        {
            if prose_start < i {
                out.push(Segment::Prose(&chunk[prose_start..i]));
            }
            out.push(Segment::Protected(&chunk[i..end]));
            i = end;
            prose_start = i;
            continue;
        }

        let ch = chunk[i..].chars().next().expect("valid utf-8 boundary");
        i += ch.len_utf8();
    }

    if prose_start < len {
        out.push(Segment::Prose(&chunk[prose_start..len]));
    }
}

fn find_closing_ticks(s: &str, mut pos: usize, tick_count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    while pos < len {
        if bytes[pos] == b'\n' && pos + 1 < len && bytes[pos + 1] == b'\n' {
            return None;
        }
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

fn is_escaped_dollar(bytes: &[u8], pos: usize) -> bool {
    let mut backslashes = 0usize;
    let mut idx = pos;
    while idx > 0 && bytes[idx - 1] == b'\\' {
        backslashes += 1;
        idx -= 1;
    }
    backslashes % 2 == 1
}

fn find_math_span_end(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();

    // 块级公式 $$...$$
    if start + 1 < len && bytes[start + 1] == b'$' {
        if start + 2 < len && bytes[start + 2] == b'$' {
            return None;
        }
        let body_start = start + 2;
        let mut pos = body_start;
        while pos + 1 < len {
            if bytes[pos] == b'\n' && bytes[pos + 1] == b'\n' {
                return None;
            }
            if bytes[pos] == b'$' && bytes[pos + 1] == b'$' && !is_escaped_dollar(bytes, pos) {
                let body = &s[body_start..pos];
                if body.trim().is_empty() {
                    return None;
                }
                return Some(pos + 2);
            }
            pos += 1;
        }
        return None;
    }

    // 行内公式 $...$（按 Pandoc/GFM 规则避开货币写法如 $50 和 $100）
    if start > 0 && bytes[start - 1].is_ascii_digit() {
        return None;
    }
    let body_start = start + 1;
    if body_start >= len {
        return None;
    }
    let first_ch = s[body_start..].chars().next()?;
    if first_ch.is_whitespace() || first_ch == '$' {
        return None;
    }

    let mut pos = body_start;
    while pos < len {
        if bytes[pos] == b'\n' {
            return None;
        }
        if bytes[pos] == b'$' && !is_escaped_dollar(bytes, pos) {
            if pos + 1 < len && (bytes[pos + 1] == b'$' || bytes[pos + 1].is_ascii_digit()) {
                return None;
            }
            let body = &s[body_start..pos];
            if body.is_empty() || body.chars().last().is_some_and(char::is_whitespace) {
                return None;
            }
            if looks_like_currency_span(body) {
                return None;
            }
            return Some(pos + 1);
        }
        pos += 1;
    }
    None
}

fn looks_like_currency_span(body: &str) -> bool {
    let first_is_digit = body.as_bytes().first().is_some_and(u8::is_ascii_digit);
    if !first_is_digit {
        return false;
    }
    let has_cjk = body.chars().any(is_cjk);
    let has_math_ops = body.chars().any(|c| {
        matches!(
            c,
            '\\' | '=' | '^' | '_' | '+' | '-' | '*' | '/' | '<' | '>' | '(' | ')' | '{' | '}'
        )
    });
    has_cjk && !has_math_ops
}

fn find_closing_paren(s: &str, mut pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut depth = 1usize;
    while pos < len {
        match bytes[pos] {
            b'\n' => return None,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + 1);
                }
            }
            _ => {}
        }
        pos += 1;
    }
    None
}

fn scan_url_end(s: &str, start: usize) -> usize {
    let mut pos = start;
    while pos < s.len() {
        let ch = s[pos..].chars().next().expect("valid utf-8 boundary");
        if ch.is_whitespace()
            || is_cjk(ch)
            || matches!(
                ch,
                ')' | ']' | '>' | '"' | '\'' | '，' | '。' | '；' | '！' | '？' | '）' | '】'
            )
        {
            break;
        }
        pos += ch.len_utf8();
    }
    pos
}

fn find_template_var_end(s: &str, mut pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    while pos + 1 < len {
        if bytes[pos] == b'\n' {
            return None;
        }
        if bytes[pos] == b'}' && bytes[pos + 1] == b'}' {
            return Some(pos + 2);
        }
        pos += 1;
    }
    None
}

fn find_html_tag_end(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if start + 2 >= bytes.len() {
        return None;
    }
    let second = bytes[start + 1];
    if !(second.is_ascii_alphabetic() || second == b'/' || second == b'!') {
        return None;
    }
    let mut pos = start + 2;
    while pos < bytes.len() {
        if bytes[pos] == b'\n' || bytes[pos] == b'<' {
            return None;
        }
        if bytes[pos] == b'>' {
            return Some(pos + 1);
        }
        pos += 1;
    }
    None
}

fn trim_space_before_cjk_punct<'a>(s: &'a str, stats: &mut CnFormatStats) -> &'a str {
    let trimmed = s.trim_start_matches(' ');
    if trimmed.len() == s.len() {
        return s;
    }
    if trimmed.chars().next().is_some_and(is_cjk_punct_no_space) {
        stats.whitespace_fixes += 1;
        trimmed
    } else {
        s
    }
}

fn is_cjk_punct_no_space(c: char) -> bool {
    matches!(
        c,
        '，' | '。' | '、' | '；' | '：' | '！' | '？' | '）' | '】' | '》' | '”' | '’'
    )
}

/// 移除正文段内紧邻中文闭标点前的半角空格（不触碰行首缩进、换行或跨段 URL 后空格）。
fn remove_spaces_before_cjk_punct(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut fixes = 0usize;
    let mut i = 0usize;
    let mut at_line_start = true;

    while i < len {
        if bytes[i] == b' ' && !at_line_start {
            let start = i;
            while i < len && bytes[i] == b' ' {
                i += 1;
            }
            if i < len
                && let Some(next_ch) = input[i..].chars().next()
                && is_cjk_punct_no_space(next_ch)
            {
                fixes += 1;
                continue;
            }
            out.push_str(&input[start..i]);
            continue;
        }

        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
        if ch == '\n' {
            at_line_start = true;
        } else if ch != ' ' && ch != '\t' {
            at_line_start = false;
        }
    }

    (out, fixes)
}

/// 将全角破折号替换为 ` -- `，并单遍 O(N) 折叠紧邻多余半角空格，绝不误伤 `--flag`。
fn fix_em_dashes(input: &str) -> (String, usize) {
    let em_pair = "\u{2014}\u{2014}";
    let count = input.matches(em_pair).count();
    let replaced = if count > 0 {
        input.replace(em_pair, " -- ")
    } else {
        input.to_string()
    };
    let collapsed = collapse_standalone_dash_spaces(&replaced);
    (collapsed, count)
}

fn collapse_standalone_dash_spaces(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b' ' {
            let start = i;
            while i < len && bytes[i] == b' ' {
                i += 1;
            }
            let is_standalone_dash = i + 1 < len
                && bytes[i] == b'-'
                && bytes[i + 1] == b'-'
                && (i + 2 == len || bytes[i + 2] == b' ' || bytes[i + 2] == b'\n');
            if is_standalone_dash {
                out.push(' ');
            } else {
                out.push_str(&s[start..i]);
            }
            continue;
        }

        if i + 1 < len
            && bytes[i] == b'-'
            && bytes[i + 1] == b'-'
            && (i + 2 == len || bytes[i + 2] == b' ' || bytes[i + 2] == b'\n')
        {
            out.push_str("--");
            i += 2;
            if i < len && bytes[i] == b' ' {
                while i < len && bytes[i] == b' ' {
                    i += 1;
                }
                out.push(' ');
            }
            continue;
        }

        let ch = s[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// 将紧邻中文的误用半角标点转为全角，并吞掉其后单个多余半角空格；不触碰英文句、小数与时间。
fn fix_cn_punctuation(input: &str) -> (String, usize) {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut out = String::with_capacity(input.len() + 16);
    let mut fixes = 0usize;
    let mut i = 0usize;

    while i < len {
        let cur = chars[i];
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        let next = if i + 1 < len {
            Some(chars[i + 1])
        } else {
            None
        };

        let after_cn = prev.is_some_and(|p| is_cjk(p) || is_cjk_closer(p));
        let mapped = if after_cn {
            match cur {
                ',' => Some('，'),
                '!' => Some('！'),
                '?' => Some('？'),
                ';' => Some('；'),
                ':' => {
                    let followed_by_slashes = next == Some('/') && chars.get(i + 2) == Some(&'/');
                    if followed_by_slashes {
                        None
                    } else {
                        Some('：')
                    }
                }
                _ => None,
            }
        } else {
            None
        };

        if let Some(full_width) = mapped {
            out.push(full_width);
            fixes += 1;
            if next == Some(' ')
                && let Some(after_space) = chars.get(i + 2)
                && *after_space != '\n'
                && *after_space != ' '
            {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        out.push(cur);
        i += 1;
    }

    (out, fixes)
}

fn fix_cjk_latin_spacing(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len() + 16);
    let mut prev_char: Option<char> = None;
    let mut fixes = 0usize;

    for cur in input.chars() {
        if let Some(prev) = prev_char {
            let need_space =
                (is_cjk(prev) && is_ascii_alnum(cur)) || (is_ascii_alnum(prev) && is_cjk(cur));
            if need_space {
                out.push(' ');
                fixes += 1;
            }
        }
        out.push(cur);
        prev_char = Some(cur);
    }

    (out, fixes)
}

/// 清理行尾多余空白，并将连续 3 个及以上换行压缩为最多 2 个。
fn clean_prose_whitespace(input: &str) -> (String, usize) {
    let mut lines_out = String::with_capacity(input.len());
    let mut fixes = 0usize;

    for piece in input.split_inclusive('\n') {
        if let Some(body) = piece.strip_suffix('\n') {
            let trimmed = body.trim_end_matches([' ', '\t']);
            if trimmed.len() != body.len() {
                fixes += 1;
            }
            lines_out.push_str(trimmed);
            lines_out.push('\n');
        } else {
            let trimmed = piece.trim_end_matches([' ', '\t']);
            if trimmed.len() != piece.len() {
                fixes += 1;
            }
            lines_out.push_str(trimmed);
        }
    }

    let mut out = String::with_capacity(lines_out.len());
    let mut nl_run = 0usize;
    for ch in lines_out.chars() {
        if ch == '\n' {
            nl_run += 1;
            if nl_run <= 2 {
                out.push('\n');
            } else if nl_run == 3 {
                fixes += 1;
            }
        } else {
            nl_run = 0;
            out.push(ch);
        }
    }

    (out, fixes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn fixes_spacing_dash_and_cn_punctuation() {
        let input = "用Rust写AI工具\u{2014}\u{2014}真快, 而且14:30准时上线!";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(
            formatted,
            "用 Rust 写 AI 工具 -- 真快，而且 14:30 准时上线！"
        );
        assert_eq!(stats.dash_fixes, 1);
        assert_eq!(stats.punctuation_fixes, 2);
        assert!(stats.spacing_fixes >= 5);
        assert!(stats.changed);
    }

    #[test]
    fn protects_markdown_code_blocks_inline_code_and_urls() {
        let input = "参考[Rust手册](https://example.com/a\u{2014}\u{2014}b)和`let x=1,y=2;`以及https://example.org/v1?a=1,b=2\n\n```rust\nlet msg = \"用Rust写,别改代码!\";\n```\n";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert!(formatted.contains("[Rust 手册](https://example.com/a\u{2014}\u{2014}b)"));
        assert!(formatted.contains("`let x=1,y=2;`"));
        assert!(formatted.contains("https://example.org/v1?a=1,b=2"));
        assert!(formatted.contains("let msg = \"用Rust写,别改代码!\";"));
        assert!(stats.protected_blocks >= 4);
    }

    #[test]
    fn keeps_cli_flags_and_numbers_untouched() {
        let input = "运行 cargo build --release 参数，耗时 1,200 ms。";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(formatted, input);
        assert!(!stats.changed);
    }

    #[test]
    fn removes_space_between_markdown_link_and_cjk_punctuation() {
        let input = "参考 [https://example.org/markbrew](https://example.org/markbrew) 。\n裸链接https://example.org/a 。\n英文 [site](https://example.org) ok。";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(
            formatted,
            "参考 [https://example.org/markbrew](https://example.org/markbrew)。\n裸链接https://example.org/a 。\n英文 [site](https://example.org) ok。"
        );
        assert!(stats.whitespace_fixes >= 1);
    }

    #[test]
    fn removes_inline_spaces_before_cjk_punctuation_in_prose() {
        let input = "参数 a ：值 ，测试 **加粗** 。\n  。保留行首缩进\n第 1 项 、第 2 项 ）结束 ！";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(
            formatted,
            "参数 a：值，测试 **加粗**。\n  。保留行首缩进\n第 1 项、第 2 项）结束！"
        );
        assert_eq!(stats.whitespace_fixes, 6);
    }

    #[test]
    fn protects_inline_and_display_latex_math_without_breaking_currency() {
        let input =
            "公式$E=mc^2,a--b$结束,块级$$\n\\frac{a,b}{c--d}\n$$以及单行$$x_1+y_2,z=0$$完成!";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(
            formatted,
            "公式$E=mc^2,a--b$结束，块级$$\n\\frac{a,b}{c--d}\n$$以及单行$$x_1+y_2,z=0$$完成！"
        );
        assert_eq!(stats.protected_blocks, 3);

        let currency = "成本$50和预算$100\u{2014}\u{2014}对比清晰,差距很大!";
        let (formatted_currency, currency_stats) =
            format_chinese_text(currency, CnFormatOptions::default());
        assert_eq!(
            formatted_currency,
            "成本$50 和预算$100 -- 对比清晰，差距很大！"
        );
        assert_eq!(currency_stats.protected_blocks, 0);
    }

    #[test]
    fn collapses_massive_spaces_around_dash_in_linear_time() {
        let mut payload = " ".repeat(40_000);
        payload.push_str("--");
        payload.push_str(&" ".repeat(40_000));
        let started = Instant::now();
        let (formatted, _) = format_chinese_text(
            &payload,
            CnFormatOptions {
                fix_spacing: false,
                fix_dash: true,
                fix_punctuation: false,
                trim_whitespace: false,
            },
        );
        assert_eq!(formatted, " -- ");
        assert!(started.elapsed().as_millis() < 500);
    }

    #[test]
    fn preserves_critic_markup_delimiters_while_formatting_inner_prose() {
        let input = "合同{++新增Clause条款,请确认!++}{--删除内容--}";
        let (formatted, stats) = format_chinese_text(input, CnFormatOptions::default());
        assert_eq!(
            formatted,
            "合同{++新增 Clause 条款，请确认！++}{--删除内容--}"
        );
        assert_eq!(stats.protected_blocks, 4);
    }
}

use encoding_rs::Encoding;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::sniffer::is_rtf_magic;
use crate::text::sanitize_source_name;
use crate::traits::FormatParser;

const MAX_RTF_DEPTH: usize = 128;

/// 基础 `.rtf` 离线解析器：单遍 O(N) 提取纯文本、常见换行/制表符、`\uN` / `\'XX` 编码与 `info` 标题/作者。
pub struct RtfParser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Destination {
    Body,
    Info,
    InfoTitle,
    InfoAuthor,
    Skip,
}

#[derive(Debug, Clone, Copy)]
struct RtfState {
    dest: Destination,
    uc_skip: usize,
    just_opened: bool,
    pending_star: bool,
    codepage: &'static Encoding,
}

struct RtfDecoder {
    blocks: Vec<Block>,
    body: String,
    title: String,
    author: String,
    raw_bytes: Vec<u8>,
    pending_high_surrogate: Option<u16>,
    active_dest: Destination,
    active_codepage: &'static Encoding,
    in_table_row: bool,
    current_row: Vec<String>,
    pending_table: Vec<Vec<String>>,
}

struct ParsedRtf {
    blocks: Vec<Block>,
    title: Option<String>,
    author: Option<String>,
    warnings: Vec<String>,
}

impl RtfDecoder {
    fn new(codepage: &'static Encoding) -> Self {
        Self {
            blocks: Vec::new(),
            body: String::new(),
            title: String::new(),
            author: String::new(),
            raw_bytes: Vec::new(),
            pending_high_surrogate: None,
            active_dest: Destination::Body,
            active_codepage: codepage,
            in_table_row: false,
            current_row: Vec::new(),
            pending_table: Vec::new(),
        }
    }

    fn flush_raw(&mut self) {
        if self.raw_bytes.is_empty() {
            return;
        }
        let (decoded, _, _) = self.active_codepage.decode(&self.raw_bytes);
        match self.active_dest {
            Destination::Body => self.body.push_str(&decoded),
            Destination::InfoTitle => self.title.push_str(&decoded),
            Destination::InfoAuthor => self.author.push_str(&decoded),
            Destination::Info | Destination::Skip => {}
        }
        self.raw_bytes.clear();
    }

    fn set_context(&mut self, dest: Destination, codepage: &'static Encoding) {
        if self.active_dest != dest || self.active_codepage != codepage {
            self.flush_raw();
            self.active_dest = dest;
            self.active_codepage = codepage;
        }
    }

    fn push_byte(&mut self, b: u8) {
        if self.pending_high_surrogate.is_some() {
            self.pending_high_surrogate = None;
        }
        if matches!(
            self.active_dest,
            Destination::Body | Destination::InfoTitle | Destination::InfoAuthor
        ) {
            self.raw_bytes.push(b);
        }
    }

    fn push_char(&mut self, ch: char) {
        self.flush_raw();
        if self.pending_high_surrogate.is_some() {
            self.pending_high_surrogate = None;
        }
        match self.active_dest {
            Destination::Body => self.body.push(ch),
            Destination::InfoTitle => self.title.push(ch),
            Destination::InfoAuthor => self.author.push(ch),
            Destination::Info | Destination::Skip => {}
        }
    }

    fn push_str(&mut self, s: &str) {
        self.flush_raw();
        if self.pending_high_surrogate.is_some() {
            self.pending_high_surrogate = None;
        }
        self.push_str_direct(s);
    }

    fn push_str_direct(&mut self, s: &str) {
        match self.active_dest {
            Destination::Body => self.body.push_str(s),
            Destination::InfoTitle => self.title.push_str(s),
            Destination::InfoAuthor => self.author.push_str(s),
            Destination::Info | Destination::Skip => {}
        }
    }

    fn push_unicode_unit(&mut self, unit: u16) {
        self.flush_raw();
        if !matches!(
            self.active_dest,
            Destination::Body | Destination::InfoTitle | Destination::InfoAuthor
        ) {
            self.pending_high_surrogate = None;
            return;
        }

        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high_surrogate = Some(unit);
            return;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(high) = self.pending_high_surrogate.take() {
                let code =
                    0x10000 + (((u32::from(high) - 0xD800) << 10) | (u32::from(unit) - 0xDC00));
                if let Some(ch) = char::from_u32(code) {
                    self.push_str_direct(&ch.to_string());
                }
            }
            return;
        }

        self.pending_high_surrogate = None;
        if let Some(ch) = char::from_u32(u32::from(unit)) {
            let mut buf = [0u8; 4];
            self.push_str_direct(ch.encode_utf8(&mut buf));
        }
    }

    fn push_space_collapsed(&mut self) {
        self.flush_raw();
        if self.pending_high_surrogate.is_some() {
            self.pending_high_surrogate = None;
        }
        let target = match self.active_dest {
            Destination::Body => &mut self.body,
            Destination::InfoTitle => &mut self.title,
            Destination::InfoAuthor => &mut self.author,
            Destination::Info | Destination::Skip => return,
        };
        if !target.is_empty() && !target.ends_with([' ', '\n', '\r', '\t']) {
            target.push(' ');
        }
    }

    fn flush_body_paragraphs(&mut self) {
        let trimmed = self.body.trim();
        if trimmed.is_empty() {
            self.body.clear();
            return;
        }
        self.blocks.extend(split_body_into_paragraphs(&self.body));
        self.body.clear();
    }

    fn flush_pending_table(&mut self, limits: &Limits, warnings: &mut Vec<String>) {
        if self.pending_table.is_empty() {
            return;
        }
        let mut raw_rows = std::mem::take(&mut self.pending_table);
        let max_cols = raw_rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .min(limits.max_table_cols);
        let mut truncated = raw_rows.iter().any(|r| r.len() > limits.max_table_cols);
        if raw_rows.len() > limits.max_table_rows.saturating_add(1) {
            raw_rows.truncate(limits.max_table_rows.saturating_add(1));
            truncated = true;
        }
        if max_cols == 0 {
            return;
        }
        for row in &mut raw_rows {
            row.truncate(max_cols);
            while row.len() < max_cols {
                row.push(String::new());
            }
        }
        if truncated {
            warnings.push(format!(
                "RTF 中部分表格超出安全上限（最大 {} 行 × {} 列），已自动截断。",
                limits.max_table_rows, limits.max_table_cols
            ));
        }
        let headers = raw_rows.remove(0);
        self.blocks.push(Block::Table {
            headers,
            rows: raw_rows,
        });
    }

    fn start_table_row(&mut self, limits: &Limits, warnings: &mut Vec<String>) {
        if self.active_dest != Destination::Body {
            return;
        }
        self.flush_raw();
        if !self.in_table_row && !self.body.trim().is_empty() {
            self.flush_pending_table(limits, warnings);
            self.flush_body_paragraphs();
        } else {
            self.body.clear();
        }
        if !self.current_row.is_empty() {
            let row = std::mem::take(&mut self.current_row);
            self.pending_table.push(row);
        }
        self.in_table_row = true;
    }

    fn push_table_cell(&mut self) {
        if self.active_dest != Destination::Body {
            return;
        }
        if !self.in_table_row && self.pending_table.is_empty() && self.current_row.is_empty() {
            // 非表格上下文中的孤立 \cell 退化为单个普通空格，避免残留原始 \t。
            self.push_space_collapsed();
            return;
        }
        self.flush_raw();
        self.in_table_row = true;
        let cell = normalize_rtf_cell(&self.body);
        self.current_row.push(cell);
        self.body.clear();
    }

    fn finish_table_row(&mut self) {
        if self.active_dest != Destination::Body {
            return;
        }
        if !self.in_table_row && self.current_row.is_empty() {
            return;
        }
        self.flush_raw();
        if !self.body.trim().is_empty() {
            let cell = normalize_rtf_cell(&self.body);
            self.current_row.push(cell);
        }
        self.body.clear();
        if !self.current_row.is_empty() {
            let row = std::mem::take(&mut self.current_row);
            self.pending_table.push(row);
        }
        self.in_table_row = false;
    }

    fn handle_paragraph_break(&mut self, limits: &Limits, warnings: &mut Vec<String>) {
        if self.active_dest != Destination::Body {
            return;
        }
        self.flush_raw();
        if self.in_table_row {
            self.push_char('\n');
            return;
        }
        if !self.pending_table.is_empty() && !self.body.trim().is_empty() {
            self.flush_pending_table(limits, warnings);
            self.flush_body_paragraphs();
        } else {
            self.push_str("\n\n");
        }
    }

    fn finish(mut self, limits: &Limits) -> ParsedRtf {
        self.flush_raw();
        let mut warnings = Vec::new();
        if self.in_table_row || !self.current_row.is_empty() {
            if !self.body.trim().is_empty() {
                let cell = normalize_rtf_cell(&self.body);
                self.current_row.push(cell);
                self.body.clear();
            }
            if !self.current_row.is_empty() {
                let row = std::mem::take(&mut self.current_row);
                self.pending_table.push(row);
            }
        }
        if !self.pending_table.is_empty() {
            self.flush_pending_table(limits, &mut warnings);
        }
        self.flush_body_paragraphs();
        let title = {
            let t = self.title.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        let author = {
            let a = self.author.trim();
            if a.is_empty() {
                None
            } else {
                Some(a.to_string())
            }
        };
        ParsedRtf {
            blocks: self.blocks,
            title,
            author,
            warnings,
        }
    }
}

impl FormatParser for RtfParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        if !is_rtf_magic(bytes) {
            return Err(CoreError::InvalidMagic {
                expected: "RTF ({\\rtf)",
                detail: String::from("文件头缺少 {\\rtf 标识，不是有效的 RTF 文档。"),
            });
        }

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Rtf, bytes.len());
        let parsed = parse_rtf_bytes(bytes, limits)?;
        doc.meta.title = parsed.title;
        doc.meta.author = parsed.author;
        doc.meta.warnings.extend(parsed.warnings);
        doc.blocks = parsed.blocks;
        Ok(doc)
    }
}

fn parse_rtf_bytes(bytes: &[u8], limits: &Limits) -> Result<ParsedRtf, CoreError> {
    let default_cp = encoding_rs::WINDOWS_1252;
    let mut stack = vec![RtfState {
        dest: Destination::Body,
        uc_skip: 1,
        just_opened: false,
        pending_star: false,
        codepage: default_cp,
    }];
    let mut decoder = RtfDecoder::new(default_cp);
    let mut warnings = Vec::new();
    let mut i = 0usize;
    let mut skip_chars = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        let state = *stack.last().expect("rtf stack non-empty");
        decoder.set_context(state.dest, state.codepage);

        if skip_chars > 0 {
            if b == b'\\' {
                if i + 3 < bytes.len()
                    && bytes[i + 1] == b'\''
                    && decode_hex_pair(bytes[i + 2], bytes[i + 3]).is_some()
                {
                    i += 4;
                    skip_chars -= 1;
                    continue;
                }
                // 遇到非 hex 转义控制字时立即终止 fallback 跳过，防止吞掉结构命令。
                skip_chars = 0;
            } else if matches!(b, b'{' | b'}') {
                skip_chars = 0;
            } else if matches!(b, b'\r' | b'\n') {
                i += 1;
                continue;
            } else {
                i += 1;
                skip_chars -= 1;
                continue;
            }
        }

        match b {
            b'{' => {
                if stack.len() >= MAX_RTF_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "RTF",
                        detail: format!("RTF 花括号嵌套深度超过安全上限（{MAX_RTF_DEPTH}）。"),
                    });
                }
                let parent = *stack.last().expect("non-empty");
                let child_dest = if parent.dest == Destination::Info {
                    Destination::Skip
                } else {
                    parent.dest
                };
                stack.push(RtfState {
                    dest: child_dest,
                    uc_skip: parent.uc_skip,
                    just_opened: true,
                    pending_star: false,
                    codepage: parent.codepage,
                });
                i += 1;
            }
            b'}' => {
                decoder.flush_raw();
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                if next.is_ascii_alphabetic() {
                    let word_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = &bytes[word_start..i];

                    // 可选带符号十进制数字参数
                    let num_start = i;
                    if i < bytes.len() && bytes[i] == b'-' {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let param = if i > num_start {
                        std::str::from_utf8(&bytes[num_start..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                    } else {
                        None
                    };
                    // 消费规范规定的单个分隔空格
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }

                    let parent_dest = stack
                        .len()
                        .checked_sub(2)
                        .map_or(Destination::Body, |idx| stack[idx].dest);
                    let cur = stack.last_mut().expect("non-empty");
                    let was_just_opened = cur.just_opened;
                    let had_star = cur.pending_star;
                    cur.just_opened = false;
                    cur.pending_star = false;

                    if had_star {
                        cur.dest = Destination::Skip;
                        decoder.set_context(cur.dest, cur.codepage);
                        continue;
                    }

                    if was_just_opened {
                        if parent_dest == Destination::Info {
                            if word == b"title" {
                                cur.dest = Destination::InfoTitle;
                                decoder.set_context(cur.dest, cur.codepage);
                                continue;
                            }
                            if word == b"author" {
                                cur.dest = Destination::InfoAuthor;
                                decoder.set_context(cur.dest, cur.codepage);
                                continue;
                            }
                        }
                        if word == b"info" {
                            cur.dest = Destination::Info;
                            decoder.set_context(cur.dest, cur.codepage);
                            continue;
                        }
                        if is_skipped_destination(word) {
                            cur.dest = Destination::Skip;
                            decoder.set_context(cur.dest, cur.codepage);
                            continue;
                        }
                    }

                    match word {
                        b"ansicpg" => {
                            if let Some(cp) = param {
                                let enc = codepage_to_encoding(cp);
                                for st in &mut stack {
                                    st.codepage = enc;
                                }
                                decoder.set_context(stack.last().expect("non-empty").dest, enc);
                            }
                        }
                        b"uc" => {
                            if let Some(n) = param
                                && n >= 0
                            {
                                stack.last_mut().expect("non-empty").uc_skip = (n as usize).min(16);
                            }
                        }
                        b"u" => {
                            if let Some(n) = param {
                                let unit = n.rem_euclid(65_536) as u16;
                                let uc = stack.last().expect("non-empty").uc_skip;
                                decoder.push_unicode_unit(unit);
                                skip_chars = uc;
                            }
                        }
                        b"trowd" => decoder.start_table_row(limits, &mut warnings),
                        b"intbl" => {
                            if param != Some(0)
                                && stack.last().expect("non-empty").dest == Destination::Body
                            {
                                decoder.in_table_row = true;
                            }
                        }
                        b"par" | b"sect" | b"page" => {
                            decoder.handle_paragraph_break(limits, &mut warnings);
                        }
                        b"line" => decoder.push_char('\n'),
                        b"row" => decoder.finish_table_row(),
                        b"cell" => decoder.push_table_cell(),
                        b"tab" => decoder.push_space_collapsed(),
                        b"emdash" => decoder.push_char('—'),
                        b"endash" => decoder.push_char('–'),
                        b"lquote" => decoder.push_char('‘'),
                        b"rquote" => decoder.push_char('’'),
                        b"ldblquote" => decoder.push_char('“'),
                        b"rdblquote" => decoder.push_char('”'),
                        b"bullet" => decoder.push_char('•'),
                        b"emspace" | b"enspace" | b"qmspace" => decoder.push_char(' '),
                        _ => {}
                    }
                } else {
                    i += 1;
                    let cur = stack.last_mut().expect("non-empty");
                    match next {
                        b'*' => {
                            if cur.just_opened {
                                cur.pending_star = true;
                            }
                        }
                        b'\'' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                            if i + 1 < bytes.len()
                                && let Some(val) = decode_hex_pair(bytes[i], bytes[i + 1])
                            {
                                decoder.push_byte(val);
                                i += 2;
                            }
                        }
                        b'\\' | b'{' | b'}' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                            decoder.push_byte(next);
                        }
                        b'~' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                            decoder.push_char(' ');
                        }
                        b'_' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                            decoder.push_char('-');
                        }
                        b'-' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                        }
                        b'\r' | b'\n' => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                            decoder.handle_paragraph_break(limits, &mut warnings);
                        }
                        _ => {
                            cur.just_opened = false;
                            cur.pending_star = false;
                        }
                    }
                }
            }
            other => {
                let cur = stack.last_mut().expect("non-empty");
                cur.just_opened = false;
                cur.pending_star = false;
                if other == b'\t' && cur.dest == Destination::Body {
                    decoder.push_space_collapsed();
                } else {
                    decoder.push_byte(other);
                }
                i += 1;
            }
        }
    }

    let mut parsed = decoder.finish(limits);
    warnings.extend(parsed.warnings);
    parsed.warnings = warnings;
    Ok(parsed)
}

fn is_skipped_destination(word: &[u8]) -> bool {
    matches!(
        word,
        b"fonttbl"
            | b"colortbl"
            | b"stylesheet"
            | b"pict"
            | b"object"
            | b"header"
            | b"headerl"
            | b"headerr"
            | b"headerf"
            | b"footer"
            | b"footerl"
            | b"footerr"
            | b"footerf"
            | b"themedata"
            | b"colorschememapping"
            | b"datastore"
            | b"latentstyles"
            | b"rsidtbl"
            | b"listtable"
            | b"listoverridetable"
            | b"generator"
            | b"xmlnstbl"
            | b"revtbl"
            | b"mmathPr"
    )
}

fn codepage_to_encoding(cp: i32) -> &'static Encoding {
    match cp {
        936 => encoding_rs::GBK,
        54936 => encoding_rs::GB18030,
        950 => encoding_rs::BIG5,
        932 => encoding_rs::SHIFT_JIS,
        949 => encoding_rs::EUC_KR,
        65001 => encoding_rs::UTF_8,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        874 => encoding_rs::WINDOWS_874,
        _ => encoding_rs::WINDOWS_1252,
    }
}

fn decode_hex_pair(hi: u8, lo: u8) -> Option<u8> {
    let h = hex_val(hi)?;
    let l = hex_val(lo)?;
    Some((h << 4) | l)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_rtf_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | ' ') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn split_body_into_paragraphs(raw: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current_lines: Vec<String> = Vec::new();

    for line in raw.replace("\r\n", "\n").split('\n') {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !current_lines.is_empty() {
                blocks.push(Block::Paragraph(current_lines.join("\n")));
                current_lines.clear();
            }
            continue;
        }
        current_lines.push(trimmed.trim_start().to_string());
    }
    if !current_lines.is_empty() {
        blocks.push(Block::Paragraph(current_lines.join("\n")));
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtf_unicode_gbk_hex_and_info_metadata() {
        // "中文" in GBK is D6 D0 CE C4; \u27979? is '测', \u-28203? -> 37333 ('釕' - test negative wrap with U+8BD5 '试' = -29739)
        let rtf = concat!(
            r"{\rtf1\ansi\ansicpg936\deff0",
            r"{\fonttbl{\f0 SimSun;}}",
            r"{\info{\title RTF \u26679?\u26412?}{\author markbrew-rtf}{\operator ignore-me}}",
            r"{\*\generator IgnoreGen 1.0}",
            r"Hello\tab World\par",
            r"\'d6\'d0\'ce\'c4\u27979?\u-29739?\line ",
            r"Escaped \{braces\} and \\slash\\.\par",
            r"}"
        );

        let doc = RtfParser
            .parse(rtf.as_bytes(), "sample.rtf", &Limits::default())
            .expect("rtf parses");
        assert_eq!(doc.meta.format, FormatKind::Rtf);
        assert_eq!(doc.meta.title.as_deref(), Some("RTF 样本"));
        assert_eq!(doc.meta.author.as_deref(), Some("markbrew-rtf"));

        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("Hello World"), "blocks: {rendered}");
        assert!(!rendered.contains("\\t"), "blocks: {rendered}");
        assert!(rendered.contains("中文测试"), "blocks: {rendered}");
        assert!(
            rendered.contains("Escaped {braces} and \\\\slash\\\\."),
            "blocks: {rendered}"
        );
        assert!(!rendered.contains("SimSun"));
        assert!(!rendered.contains("ignore-me"));
        assert!(!rendered.contains("IgnoreGen"));
    }

    #[test]
    fn converts_rtf_table_rows_and_degrades_orphan_cell_and_tabs() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0",
            r"Intro\tab\tab line\cell tail\par",
            r"\trowd\cellx2000\cellx4000\intbl Col A\cell Col B\cell\row ",
            r"\trowd\cellx2000\cellx4000\intbl Val 1\par line2\cell Val 2\cell\row ",
            r"After table.\par",
            r"}"
        );

        let doc = RtfParser
            .parse(rtf.as_bytes(), "table.rtf", &Limits::default())
            .expect("rtf table parses");
        let debug = format!("{:?}", doc.blocks);
        assert!(!debug.contains("\\t"), "unexpected raw tab: {debug}");

        assert_eq!(doc.blocks.len(), 3, "blocks: {debug}");
        assert!(matches!(&doc.blocks[0], Block::Paragraph(p) if p == "Intro line tail"));
        assert!(matches!(
            &doc.blocks[1],
            Block::Table { headers, rows }
                if headers == &vec!["Col A".to_string(), "Col B".to_string()]
                    && rows == &vec![vec!["Val 1 line2".to_string(), "Val 2".to_string()]]
        ));
        assert!(matches!(&doc.blocks[2], Block::Paragraph(p) if p == "After table."));
    }

    #[test]
    fn enforces_table_limits_for_rtf_tables() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0",
            r"\trowd\intbl A\cell B\cell C\cell\row",
            r"\trowd\intbl 1\cell 2\cell 3\cell\row",
            r"\trowd\intbl 4\cell 5\cell 6\cell\row",
            r"}"
        );
        let limits = Limits {
            max_table_cols: 2,
            max_table_rows: 1,
            ..Limits::default()
        };
        let doc = RtfParser
            .parse(rtf.as_bytes(), "big_table.rtf", &limits)
            .expect("parse truncated table");
        assert!(!doc.meta.warnings.is_empty());
        assert!(matches!(
            &doc.blocks[0],
            Block::Table { headers, rows }
                if headers.len() == 2 && rows.len() == 1
        ));
    }

    #[test]
    fn rejects_invalid_rtf_magic_and_deep_nesting() {
        let bad = RtfParser.parse(b"not an rtf", "bad.rtf", &Limits::default());
        assert!(matches!(bad, Err(CoreError::InvalidMagic { .. })));

        let mut deep = String::from(r"{\rtf1");
        deep.push_str(&"{".repeat(140));
        deep.push_str(&"}".repeat(141));
        let err = RtfParser
            .parse(deep.as_bytes(), "deep.rtf", &Limits::default())
            .expect_err("deep rtf should fail");
        assert!(matches!(err, CoreError::ParseError { format: "RTF", .. }));
    }
}

use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::emitter::markdown::render_block;
use crate::error::CoreError;
use crate::ir::{
    Block, Document, FormatKind, HiddenAction, HiddenBasis, HiddenFinding, HiddenKind,
    HiddenPolicy, TrackChangesMode,
};
use crate::limits::Limits;
use crate::parser::omml::{OmmlEvent, render_omml_events};
use crate::parser::zip_guard::{
    populate_ooxml_core_meta, preflight_zip_archive, read_zip_entry_string,
};
use crate::text::sanitize_source_name;
use crate::traits::{FormatParser, ParseContext};

/// Word `.docx` 离线解析器：提取标题、行内格式、关系表超链接、有序／无序列表与表格至 `Document` IR。
pub struct DocxParser;

impl FormatParser for DocxParser {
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
        preflight_zip_archive(bytes, "word/document.xml", limits)?;

        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "DOCX",
                detail: format!("压缩结构读取失败：{err}"),
            })?;

        let doc_xml = read_zip_entry_string(&mut archive, "word/document.xml", limits)?
            .ok_or_else(|| CoreError::ParseError {
                format: "DOCX",
                detail: String::from("缺少 word/document.xml 正文。"),
            })?;

        let rels_map =
            match read_zip_entry_string(&mut archive, "word/_rels/document.xml.rels", limits)? {
                Some(xml) => parse_docx_rels(&xml),
                None => HashMap::new(),
            };
        let ordered_nums = match read_zip_entry_string(&mut archive, "word/numbering.xml", limits)?
        {
            Some(xml) => parse_docx_ordered_num_ids(&xml),
            None => HashMap::new(),
        };

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Docx, bytes.len());
        populate_ooxml_core_meta(&mut archive, limits, &mut doc.meta);

        let mut note_blocks: Vec<Block> = Vec::new();
        let mut note_hidden: Vec<HiddenFinding> = Vec::new();
        let mut note_warnings: Vec<String> = Vec::new();

        let (footnote_labels, fn_blocks) = parse_optional_notes_part(
            &mut archive,
            "word/footnotes.xml",
            "word/_rels/footnotes.xml.rels",
            NotePartKind::Footnote,
            &ordered_nums,
            limits,
            ctx,
            &mut note_hidden,
            &mut note_warnings,
        )?;
        note_blocks.extend(fn_blocks);

        let (endnote_labels, en_blocks) = parse_optional_notes_part(
            &mut archive,
            "word/endnotes.xml",
            "word/_rels/endnotes.xml.rels",
            NotePartKind::Endnote,
            &ordered_nums,
            limits,
            ctx,
            &mut note_hidden,
            &mut note_warnings,
        )?;
        note_blocks.extend(en_blocks);

        let (_, comment_blocks) = parse_optional_notes_part(
            &mut archive,
            "word/comments.xml",
            "word/_rels/comments.xml.rels",
            NotePartKind::Comment,
            &ordered_nums,
            limits,
            ctx,
            &mut note_hidden,
            &mut note_warnings,
        )?;
        note_blocks.extend(comment_blocks);

        parse_docx_document_xml(
            &doc_xml,
            &rels_map,
            &ordered_nums,
            &footnote_labels,
            &endnote_labels,
            limits,
            ctx,
            &mut doc,
        )?;
        doc.blocks.extend(note_blocks);
        doc.pending_hidden.extend(note_hidden);
        doc.meta.warnings.extend(note_warnings);
        Ok(doc)
    }
}

#[derive(Default)]
struct DocxParagraph {
    heading_level: Option<u8>,
    is_list_item: bool,
    list_level: usize,
    list_num_id: Option<String>,
    text: String,
}

fn parse_docx_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if e.local_name().as_ref() == "Relationship" {
                    let mut id = String::new();
                    let mut target = String::new();
                    for attr in e.attributes().flatten() {
                        match attr.key.local_name().as_ref() {
                            "Id" => {
                                if let Ok(v) = attr.normalized_value(XmlVersion::Implicit1_0) {
                                    id = v.into_owned();
                                }
                            }
                            "Target" => {
                                if let Ok(v) = attr.normalized_value(XmlVersion::Implicit1_0) {
                                    target = v.into_owned();
                                }
                            }
                            _ => {}
                        }
                    }
                    if !id.is_empty()
                        && (target.starts_with("https://")
                            || target.starts_with("http://")
                            || target.starts_with("mailto:"))
                    {
                        map.insert(id, target);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    map
}

/// 从 `word/numbering.xml` 提取各 `numId` 是否为有序列表。
fn parse_docx_ordered_num_ids(xml: &str) -> HashMap<String, bool> {
    let mut abstract_ordered: HashMap<String, bool> = HashMap::new();
    let mut num_to_abstract: HashMap<String, String> = HashMap::new();

    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();
    let mut cur_abstract: Option<String> = None;
    let mut cur_num: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "abstractNum" => cur_abstract = find_xml_attr(&e, "abstractNumId"),
                "num" => cur_num = find_xml_attr(&e, "numId"),
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "numFmt" => {
                    if let Some(ref abs_id) = cur_abstract
                        && !abstract_ordered.contains_key(abs_id)
                        && let Some(val) = find_xml_attr(&e, "val")
                    {
                        let is_ordered = matches!(
                            val.as_str(),
                            "decimal"
                                | "lowerLetter"
                                | "upperLetter"
                                | "lowerRoman"
                                | "upperRoman"
                                | "chineseCounting"
                                | "chineseCountingThousand"
                        );
                        abstract_ordered.insert(abs_id.clone(), is_ordered);
                    }
                }
                "abstractNumId" => {
                    if let Some(ref num_id) = cur_num
                        && let Some(val) = find_xml_attr(&e, "val")
                    {
                        num_to_abstract.insert(num_id.clone(), val);
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "abstractNum" => cur_abstract = None,
                "num" => cur_num = None,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let mut result = HashMap::new();
    for (num_id, abs_id) in num_to_abstract {
        if let Some(&ordered) = abstract_ordered.get(&abs_id) {
            result.insert(num_id, ordered);
        }
    }
    result
}

fn find_xml_attr(e: &quick_xml::events::BytesStart<'_>, local_name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == local_name
            && let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0)
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn parse_heading_style(style_val: &str) -> Option<u8> {
    let trimmed = style_val.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if lower == "subtitle" {
        return Some(2);
    }
    if let Some(rest) = lower.strip_prefix("heading")
        && let Ok(level) = rest.trim().parse::<u8>()
        && (1..=6).contains(&level)
    {
        return Some(level);
    }
    if let Some(rest) = trimmed.strip_prefix("标题")
        && let Ok(level) = rest.trim().parse::<u8>()
        && (1..=6).contains(&level)
    {
        return Some(level);
    }
    if let Ok(level) = trimmed.parse::<u8>()
        && (1..=6).contains(&level)
    {
        return Some(level);
    }
    None
}

fn is_truthy_word_flag(val: Option<String>) -> bool {
    match val {
        None => true,
        Some(v) => {
            let lower = v.trim().to_ascii_lowercase();
            !matches!(lower.as_str(), "0" | "false" | "off" | "none")
        }
    }
}

const MAX_XML_DEPTH: usize = 128;
const MAX_ALT_CONTENT_EVENTS: usize = 50_000;
const MAX_NOTES_PER_PART: usize = 512;

const WORD_NS_TRANSITIONAL: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WORD_NS_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
const MATH_NS_TRANSITIONAL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const MATH_NS_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/math";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DocxNs {
    Word,
    Math,
    Mc,
    Other,
}

fn classify_docx_ns(resolved: &ResolveResult<'_>) -> DocxNs {
    match resolved {
        ResolveResult::Bound(ns) => match ns.as_ref() {
            WORD_NS_TRANSITIONAL | WORD_NS_STRICT => DocxNs::Word,
            MATH_NS_TRANSITIONAL | MATH_NS_STRICT => DocxNs::Math,
            MC_NS => DocxNs::Mc,
            _ => DocxNs::Other,
        },
        ResolveResult::Unbound | ResolveResult::Unknown(_) => DocxNs::Other,
    }
}

#[derive(Debug, Clone)]
enum BufferedDocxEvent {
    Start {
        ns: DocxNs,
        local: String,
        attrs: Vec<(String, String)>,
    },
    Empty {
        ns: DocxNs,
        local: String,
        attrs: Vec<(String, String)>,
    },
    End {
        ns: DocxNs,
        local: String,
    },
    Text(String),
}

impl BufferedDocxEvent {
    fn attr(&self, local_name: &str) -> Option<&str> {
        let attrs = match self {
            Self::Start { attrs, .. } | Self::Empty { attrs, .. } => attrs,
            _ => return None,
        };
        attrs
            .iter()
            .find(|(k, _)| k == local_name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct HiddenBucket {
    char_count: usize,
    preview: String,
}

impl HiddenBucket {
    fn record(&mut self, text: &str, capture_preview: bool, preview_cap: usize) {
        self.char_count = self.char_count.saturating_add(text.chars().count());
        if capture_preview && self.preview.chars().count() < preview_cap {
            if !self.preview.is_empty() {
                self.preview.push(' ');
            }
            let remain = preview_cap.saturating_sub(self.preview.chars().count());
            for ch in text.chars().take(remain) {
                self.preview.push(ch);
            }
        }
    }
}

#[derive(Default)]
struct ParaHiddenAccum {
    vanish: HiddenBucket,
    web_hidden: HiddenBucket,
    white_font: HiddenBucket,
    tiny_font: HiddenBucket,
}

impl ParaHiddenAccum {
    fn flush_into(
        self,
        out: &mut Vec<HiddenFinding>,
        base_location: &str,
        policy: HiddenPolicy,
        capture_preview: bool,
    ) {
        let spec_action = match policy {
            HiddenPolicy::Keep => HiddenAction::Kept,
            HiddenPolicy::Isolate | HiddenPolicy::Strict => HiddenAction::Isolated,
        };
        let heuristic_action = match policy {
            HiddenPolicy::Keep => HiddenAction::Kept,
            HiddenPolicy::Isolate => HiddenAction::KeptSuspect,
            HiddenPolicy::Strict => HiddenAction::Isolated,
        };
        let entries = [
            (
                self.vanish,
                HiddenKind::HiddenRun,
                HiddenBasis::SpecRule,
                spec_action,
                base_location.to_string(),
            ),
            (
                self.web_hidden,
                HiddenKind::HiddenRun,
                HiddenBasis::Heuristic,
                heuristic_action,
                format!("{base_location} (webHidden)"),
            ),
            (
                self.white_font,
                HiddenKind::WhiteFontText,
                HiddenBasis::Heuristic,
                heuristic_action,
                base_location.to_string(),
            ),
            (
                self.tiny_font,
                HiddenKind::TinyFontText,
                HiddenBasis::Heuristic,
                heuristic_action,
                base_location.to_string(),
            ),
        ];

        for (bucket, kind, basis, action, location) in entries {
            if bucket.char_count == 0 {
                continue;
            }
            out.push(HiddenFinding {
                kind,
                basis,
                action,
                count: 1,
                char_count: bucket.char_count,
                location,
                preview: (capture_preview && !bucket.preview.is_empty()).then_some(bucket.preview),
            });
        }
    }
}

fn is_non_white_hex_fill(val: &str) -> bool {
    let upper = val.trim().to_ascii_uppercase();
    if upper.is_empty() || upper == "AUTO" || upper == "NONE" || upper == "FFFFFF" {
        return false;
    }
    upper.len() == 6 && upper.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackChangeKind {
    Ins,
    Del,
    MoveFrom,
    MoveTo,
}

impl TrackChangeKind {
    fn from_local(local: &str) -> Option<Self> {
        match local {
            "ins" => Some(Self::Ins),
            "del" => Some(Self::Del),
            "moveFrom" => Some(Self::MoveFrom),
            "moveTo" => Some(Self::MoveTo),
            _ => None,
        }
    }
}

struct TrackChangeFrame {
    kind: TrackChangeKind,
    author: Option<String>,
    date: Option<String>,
    buf: String,
    in_hyperlink_at_open: bool,
}

fn sanitize_track_meta_field(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !matches!(c, '[' | ']')).collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

fn shorten_iso_date(raw: &str) -> Option<String> {
    let cleaned = sanitize_track_meta_field(raw)?;
    if cleaned.len() >= 10
        && cleaned.as_bytes()[4] == b'-'
        && cleaned.as_bytes()[7] == b'-'
        && cleaned.as_bytes()[..4].iter().all(u8::is_ascii_digit)
        && cleaned.as_bytes()[5..7].iter().all(u8::is_ascii_digit)
        && cleaned.as_bytes()[8..10].iter().all(u8::is_ascii_digit)
    {
        Some(cleaned[..10].to_string())
    } else {
        Some(cleaned)
    }
}

fn format_track_change(tc: TrackChangeFrame) -> Option<String> {
    if tc.buf.trim().is_empty() {
        return None;
    }
    let mut meta_parts: Vec<String> = Vec::new();
    match tc.kind {
        TrackChangeKind::MoveFrom => meta_parts.push(String::from("移出")),
        TrackChangeKind::MoveTo => meta_parts.push(String::from("移入")),
        TrackChangeKind::Ins | TrackChangeKind::Del => {}
    }
    if let Some(a) = tc.author {
        meta_parts.push(a);
    }
    if let Some(d) = tc.date {
        meta_parts.push(d);
    }
    let meta_suffix = if meta_parts.is_empty() {
        String::new()
    } else {
        format!("[{}]", meta_parts.join(", "))
    };
    let formatted = match tc.kind {
        TrackChangeKind::Ins | TrackChangeKind::MoveTo => {
            format!("{{++{}++}}{meta_suffix}", tc.buf)
        }
        TrackChangeKind::Del | TrackChangeKind::MoveFrom => {
            format!("{{--{}--}}{meta_suffix}", tc.buf)
        }
    };
    Some(formatted)
}

struct ParaFrame {
    para: DocxParagraph,
    para_seq: usize,
    in_p_pr: bool,
    in_p_r_pr: bool,
    para_shd_dark: bool,
    para_default_vanish: bool,
    para_default_web_hidden: bool,
    para_default_color: Option<String>,
    para_default_sz_half_pt: Option<u32>,
    in_num_pr: bool,
    in_r: bool,
    in_r_pr: bool,
    in_t: bool,
    run_bold: bool,
    run_italic: bool,
    run_mono: bool,
    run_vanish: bool,
    run_web_hidden: bool,
    run_color: Option<String>,
    run_shd_dark: bool,
    run_sz_half_pt: Option<u32>,
    run_text: String,
    active_hyperlink_url: Option<String>,
    hyperlink_text: String,
    track_stack: Vec<TrackChangeFrame>,
    hidden_acc: ParaHiddenAccum,
    pending_textbox_blocks: Vec<Block>,
    table_depth_at_open: usize,
    in_tc_at_open: bool,
    in_txbx_at_open: bool,
}

impl ParaFrame {
    fn new(
        para_seq: usize,
        table_depth_at_open: usize,
        in_tc_at_open: bool,
        in_txbx_at_open: bool,
    ) -> Self {
        Self {
            para: DocxParagraph::default(),
            para_seq,
            in_p_pr: false,
            in_p_r_pr: false,
            para_shd_dark: false,
            para_default_vanish: false,
            para_default_web_hidden: false,
            para_default_color: None,
            para_default_sz_half_pt: None,
            in_num_pr: false,
            in_r: false,
            in_r_pr: false,
            in_t: false,
            run_bold: false,
            run_italic: false,
            run_mono: false,
            run_vanish: false,
            run_web_hidden: false,
            run_color: None,
            run_shd_dark: false,
            run_sz_half_pt: None,
            run_text: String::new(),
            active_hyperlink_url: None,
            hyperlink_text: String::new(),
            track_stack: Vec::new(),
            hidden_acc: ParaHiddenAccum::default(),
            pending_textbox_blocks: Vec::new(),
            table_depth_at_open,
            in_tc_at_open,
            in_txbx_at_open,
        }
    }

    fn location_label(&self, prefix: Option<&str>) -> String {
        if let Some(p) = prefix {
            if self.in_txbx_at_open {
                format!("{p} textbox p#{}", self.para_seq)
            } else if self.in_tc_at_open && self.table_depth_at_open == 1 {
                format!("{p} table cell p#{}", self.para_seq)
            } else {
                format!("{p} p#{}", self.para_seq)
            }
        } else if self.in_txbx_at_open {
            format!("textbox p#{}", self.para_seq)
        } else if self.in_tc_at_open && self.table_depth_at_open == 1 {
            format!("table cell p#{}", self.para_seq)
        } else {
            format!("body p#{}", self.para_seq)
        }
    }
}

struct DocxParseState<'a> {
    rels_map: &'a HashMap<String, String>,
    ordered_nums: &'a HashMap<String, bool>,
    footnote_labels: &'a HashMap<String, String>,
    endnote_labels: &'a HashMap<String, String>,
    location_prefix: Option<&'a str>,
    limits: &'a Limits,
    ctx: &'a ParseContext,
    preview_cap: usize,
    doc: &'a mut Document,
    doc_bg_dark: bool,
    del_depth: usize,
    para_seq: usize,
    para_stack: Vec<ParaFrame>,
    txbx_stack: Vec<Vec<Block>>,
    omath_depth: usize,
    omath_is_para: bool,
    omath_events: Vec<OmmlEvent>,
    omath_warned_tags: HashSet<String>,
    table_depth: usize,
    table_rows: Vec<Vec<String>>,
    cur_row: Vec<String>,
    cur_cell_paras: Vec<String>,
    in_tc: bool,
    in_tc_pr: bool,
    cell_shd_dark: bool,
    truncated_table_rows: bool,
    truncated_table_cols: bool,
}

impl<'a> DocxParseState<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        rels_map: &'a HashMap<String, String>,
        ordered_nums: &'a HashMap<String, bool>,
        footnote_labels: &'a HashMap<String, String>,
        endnote_labels: &'a HashMap<String, String>,
        location_prefix: Option<&'a str>,
        limits: &'a Limits,
        ctx: &'a ParseContext,
        doc: &'a mut Document,
    ) -> Self {
        Self {
            rels_map,
            ordered_nums,
            footnote_labels,
            endnote_labels,
            location_prefix,
            limits,
            ctx,
            preview_cap: limits.max_hidden_preview_chars.saturating_mul(2).max(256),
            doc,
            doc_bg_dark: false,
            del_depth: 0,
            para_seq: 0,
            para_stack: Vec::new(),
            txbx_stack: Vec::new(),
            omath_depth: 0,
            omath_is_para: false,
            omath_events: Vec::new(),
            omath_warned_tags: HashSet::new(),
            table_depth: 0,
            table_rows: Vec::new(),
            cur_row: Vec::new(),
            cur_cell_paras: Vec::new(),
            in_tc: false,
            in_tc_pr: false,
            cell_shd_dark: false,
            truncated_table_rows: false,
            truncated_table_cols: false,
        }
    }

    fn append_text_to_active_para(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.active_hyperlink_url.is_some()
                && !frame
                    .track_stack
                    .last()
                    .is_some_and(|t| t.in_hyperlink_at_open)
            {
                frame.hyperlink_text.push_str(text);
            } else if let Some(tc) = frame.track_stack.last_mut() {
                tc.buf.push_str(text);
            } else {
                frame.para.text.push_str(text);
            }
        } else {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if let Some(txbx) = self.txbx_stack.last_mut() {
                    txbx.push(Block::Paragraph(trimmed.to_string()));
                } else {
                    self.doc.blocks.push(Block::Paragraph(trimmed.to_string()));
                }
            }
        }
    }

    fn apply_event(&mut self, event: &BufferedDocxEvent) {
        match event {
            BufferedDocxEvent::Start { ns, local, attrs } => match (ns, local.as_str()) {
                (DocxNs::Word, "del" | "moveFrom")
                    if self.ctx.track_changes == TrackChangesMode::Accept =>
                {
                    self.del_depth += 1;
                }
                _ if self.del_depth > 0 => {}
                (DocxNs::Word, local_name @ ("ins" | "del" | "moveFrom" | "moveTo"))
                    if self.ctx.track_changes == TrackChangesMode::Markup =>
                {
                    if let Some(frame) = self.para_stack.last_mut()
                        && !frame.in_r_pr
                        && !frame.in_p_r_pr
                        && let Some(kind) = TrackChangeKind::from_local(local_name)
                    {
                        let author = event.attr("author").and_then(sanitize_track_meta_field);
                        let date = event.attr("date").and_then(shorten_iso_date);
                        let in_hyperlink_at_open = frame.active_hyperlink_url.is_some();
                        frame.track_stack.push(TrackChangeFrame {
                            kind,
                            author,
                            date,
                            buf: String::new(),
                            in_hyperlink_at_open,
                        });
                    }
                }
                (DocxNs::Word, "background") => {
                    if let Some(color) = event.attr("color")
                        && is_non_white_hex_fill(color)
                    {
                        self.doc_bg_dark = true;
                    }
                }
                (DocxNs::Math, "oMath" | "oMathPara") => {
                    if self.omath_depth == 0 {
                        self.omath_is_para = local == "oMathPara";
                        self.omath_events.clear();
                    }
                    self.omath_depth += 1;
                    self.omath_events.push(OmmlEvent::Start {
                        is_math_ns: true,
                        local: local.clone(),
                        attrs: attrs.clone(),
                    });
                }
                _ if self.omath_depth > 0 => {
                    self.omath_events.push(OmmlEvent::Start {
                        is_math_ns: *ns == DocxNs::Math,
                        local: local.clone(),
                        attrs: attrs.clone(),
                    });
                }
                (DocxNs::Word, "txbxContent") => {
                    self.txbx_stack.push(Vec::new());
                }
                (DocxNs::Word, "tbl") if self.txbx_stack.is_empty() => {
                    self.table_depth += 1;
                    if self.table_depth == 1 {
                        self.table_rows.clear();
                    }
                }
                (DocxNs::Word, "tr") if self.txbx_stack.is_empty() && self.table_depth == 1 => {
                    self.cur_row.clear();
                }
                (DocxNs::Word, "tc") if self.txbx_stack.is_empty() && self.table_depth == 1 => {
                    self.in_tc = true;
                    self.in_tc_pr = false;
                    self.cell_shd_dark = false;
                    self.cur_cell_paras.clear();
                }
                (DocxNs::Word, "tcPr") if self.in_tc && self.txbx_stack.is_empty() => {
                    self.in_tc_pr = true;
                }
                (DocxNs::Word, "p") => {
                    self.para_seq = self.para_seq.saturating_add(1);
                    let in_txbx = !self.txbx_stack.is_empty();
                    self.para_stack.push(ParaFrame::new(
                        self.para_seq,
                        self.table_depth,
                        self.in_tc,
                        in_txbx,
                    ));
                }
                (DocxNs::Word, "pPr") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_p_pr = true;
                    }
                }
                (DocxNs::Word, "numPr") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_p_pr
                    {
                        frame.in_num_pr = true;
                        frame.para.is_list_item = true;
                    }
                }
                (DocxNs::Word, "hyperlink") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.active_hyperlink_url = event
                            .attr("id")
                            .and_then(|id| self.rels_map.get(id).cloned());
                        frame.hyperlink_text.clear();
                    }
                }
                (DocxNs::Word, "r") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_r = true;
                        frame.run_bold = false;
                        frame.run_italic = false;
                        frame.run_mono = false;
                        frame.run_vanish = frame.para_default_vanish;
                        frame.run_web_hidden = frame.para_default_web_hidden;
                        frame.run_color = frame.para_default_color.clone();
                        frame.run_shd_dark = false;
                        frame.run_sz_half_pt = frame.para_default_sz_half_pt;
                        frame.run_text.clear();
                    }
                }
                (DocxNs::Word, "rPr") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        if frame.in_r {
                            frame.in_r_pr = true;
                        } else if frame.in_p_pr {
                            frame.in_p_r_pr = true;
                        }
                    }
                }
                (DocxNs::Word, "t") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r
                    {
                        frame.in_t = true;
                    }
                }
                (DocxNs::Word, "delText") if self.ctx.track_changes == TrackChangesMode::Markup => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r
                    {
                        frame.in_t = true;
                    }
                }
                (DocxNs::Word, "b") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r_pr
                    {
                        frame.run_bold = is_truthy_word_flag(event.attr("val").map(str::to_owned));
                    }
                }
                (DocxNs::Word, "i") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r_pr
                    {
                        frame.run_italic =
                            is_truthy_word_flag(event.attr("val").map(str::to_owned));
                    }
                }
                (DocxNs::Word, "vanish") => self.apply_vanish(event),
                (DocxNs::Word, "webHidden") => self.apply_web_hidden(event),
                (DocxNs::Word, "color") => self.apply_color(event),
                (DocxNs::Word, "sz") => self.apply_sz(event),
                (DocxNs::Word, "shd") => self.apply_shd(event),
                (DocxNs::Word, "pStyle") => self.apply_p_style(event),
                (DocxNs::Word, "outlineLvl") => self.apply_outline_lvl(event),
                (DocxNs::Word, "ilvl") => self.apply_ilvl(event),
                (DocxNs::Word, "numId") => self.apply_num_id(event),
                (DocxNs::Word, "rFonts") => self.apply_r_fonts(event),
                (DocxNs::Word, "footnoteReference") => self.apply_note_reference(event, false),
                (DocxNs::Word, "endnoteReference") => self.apply_note_reference(event, true),
                _ => {}
            },
            BufferedDocxEvent::Empty { ns, local, attrs } => match (ns, local.as_str()) {
                _ if self.del_depth > 0 => {}
                _ if self.omath_depth > 0 => {
                    self.omath_events.push(OmmlEvent::Empty {
                        is_math_ns: *ns == DocxNs::Math,
                        local: local.clone(),
                        attrs: attrs.clone(),
                    });
                }
                (DocxNs::Word, "background") => {
                    if let Some(color) = event.attr("color")
                        && is_non_white_hex_fill(color)
                    {
                        self.doc_bg_dark = true;
                    }
                }
                (DocxNs::Word, "pStyle") => self.apply_p_style(event),
                (DocxNs::Word, "outlineLvl") => self.apply_outline_lvl(event),
                (DocxNs::Word, "ilvl") => self.apply_ilvl(event),
                (DocxNs::Word, "numId") => self.apply_num_id(event),
                (DocxNs::Word, "b") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r_pr
                    {
                        frame.run_bold = is_truthy_word_flag(event.attr("val").map(str::to_owned));
                    }
                }
                (DocxNs::Word, "i") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r_pr
                    {
                        frame.run_italic =
                            is_truthy_word_flag(event.attr("val").map(str::to_owned));
                    }
                }
                (DocxNs::Word, "vanish") => self.apply_vanish(event),
                (DocxNs::Word, "webHidden") => self.apply_web_hidden(event),
                (DocxNs::Word, "color") => self.apply_color(event),
                (DocxNs::Word, "sz") => self.apply_sz(event),
                (DocxNs::Word, "shd") => self.apply_shd(event),
                (DocxNs::Word, "rFonts") => self.apply_r_fonts(event),
                (DocxNs::Word, "footnoteReference") => self.apply_note_reference(event, false),
                (DocxNs::Word, "endnoteReference") => self.apply_note_reference(event, true),
                (DocxNs::Word, "tab") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r
                    {
                        frame.run_text.push('\t');
                    }
                }
                (DocxNs::Word, "br" | "cr") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r
                    {
                        frame.run_text.push('\n');
                    }
                }
                _ => {}
            },
            BufferedDocxEvent::Text(text) => {
                if self.del_depth > 0 {
                    return;
                }
                if self.omath_depth > 0 {
                    self.omath_events.push(OmmlEvent::Text(text.clone()));
                } else if let Some(frame) = self.para_stack.last_mut()
                    && frame.in_t
                {
                    frame.run_text.push_str(text);
                }
            }
            BufferedDocxEvent::End { ns, local } => match (ns, local.as_str()) {
                (DocxNs::Word, "del" | "moveFrom")
                    if self.ctx.track_changes == TrackChangesMode::Accept =>
                {
                    self.del_depth = self.del_depth.saturating_sub(1);
                }
                _ if self.del_depth > 0 => {}
                (DocxNs::Word, "ins" | "del" | "moveFrom" | "moveTo")
                    if self.ctx.track_changes == TrackChangesMode::Markup =>
                {
                    if let Some(frame) = self.para_stack.last_mut()
                        && !frame.in_r_pr
                        && !frame.in_p_r_pr
                        && let Some(tc) = frame.track_stack.pop()
                    {
                        let to_hyperlink = tc.in_hyperlink_at_open;
                        if let Some(formatted) = format_track_change(tc) {
                            if let Some(parent) = frame.track_stack.last_mut() {
                                parent.buf.push_str(&formatted);
                            } else if to_hyperlink {
                                frame.hyperlink_text.push_str(&formatted);
                            } else {
                                frame.para.text.push_str(&formatted);
                            }
                        }
                    }
                }
                (DocxNs::Math, "oMath" | "oMathPara") if self.omath_depth > 0 => {
                    self.omath_events.push(OmmlEvent::End {
                        is_math_ns: true,
                        local: local.clone(),
                    });
                    self.omath_depth -= 1;
                    if self.omath_depth == 0 {
                        let events = std::mem::take(&mut self.omath_events);
                        let in_table_cell = self
                            .para_stack
                            .last()
                            .is_some_and(|f| f.in_tc_at_open && f.table_depth_at_open == 1)
                            || self.in_tc;
                        let display = self.omath_is_para && !in_table_cell;
                        if let Some(formula) = render_omml_events(
                            &events,
                            display,
                            &mut self.omath_warned_tags,
                            &mut self.doc.meta.warnings,
                        ) {
                            self.append_text_to_active_para(&formula);
                        }
                    }
                }
                _ if self.omath_depth > 0 => {
                    self.omath_events.push(OmmlEvent::End {
                        is_math_ns: *ns == DocxNs::Math,
                        local: local.clone(),
                    });
                }
                (DocxNs::Word, "t") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_t = false;
                    }
                }
                (DocxNs::Word, "delText") if self.ctx.track_changes == TrackChangesMode::Markup => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_t = false;
                    }
                }
                (DocxNs::Word, "rPr") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        if frame.in_r_pr {
                            frame.in_r_pr = false;
                        } else if frame.in_p_r_pr {
                            frame.in_p_r_pr = false;
                        }
                    }
                }
                (DocxNs::Word, "r") => {
                    if let Some(frame) = self.para_stack.last_mut()
                        && frame.in_r
                    {
                        frame.in_r = false;
                        let policy = self.ctx.hidden_policy;
                        let capture = self.ctx.capture_hidden_preview;
                        let preview_cap = self.preview_cap;
                        let trimmed_run = frame.run_text.trim();
                        let mut skip_output = false;

                        if !trimmed_run.is_empty() {
                            if frame.run_vanish {
                                frame
                                    .hidden_acc
                                    .vanish
                                    .record(trimmed_run, capture, preview_cap);
                                if policy != HiddenPolicy::Keep {
                                    skip_output = true;
                                }
                            } else if frame.run_web_hidden {
                                frame.hidden_acc.web_hidden.record(
                                    trimmed_run,
                                    capture,
                                    preview_cap,
                                );
                                if policy == HiddenPolicy::Strict {
                                    skip_output = true;
                                }
                            } else if frame.run_color.as_deref() == Some("FFFFFF")
                                && !self.doc_bg_dark
                                && !self.cell_shd_dark
                                && !frame.para_shd_dark
                                && !frame.run_shd_dark
                            {
                                frame.hidden_acc.white_font.record(
                                    trimmed_run,
                                    capture,
                                    preview_cap,
                                );
                                if policy == HiddenPolicy::Strict {
                                    skip_output = true;
                                }
                            } else if frame.run_sz_half_pt.is_some_and(|v| v <= 2) {
                                frame.hidden_acc.tiny_font.record(
                                    trimmed_run,
                                    capture,
                                    preview_cap,
                                );
                                if policy == HiddenPolicy::Strict {
                                    skip_output = true;
                                }
                            }
                        }

                        if !skip_output {
                            let styled = format_docx_run(
                                &frame.run_text,
                                frame.run_bold,
                                frame.run_italic,
                                frame.run_mono,
                            );
                            if frame.active_hyperlink_url.is_some()
                                && !frame
                                    .track_stack
                                    .last()
                                    .is_some_and(|t| t.in_hyperlink_at_open)
                            {
                                frame.hyperlink_text.push_str(&styled);
                            } else if let Some(tc) = frame.track_stack.last_mut() {
                                tc.buf.push_str(&styled);
                            } else {
                                frame.para.text.push_str(&styled);
                            }
                        }
                        frame.run_text.clear();
                    }
                }
                (DocxNs::Word, "hyperlink") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        if let Some(url) = frame.active_hyperlink_url.take() {
                            let label = frame.hyperlink_text.trim();
                            if !label.is_empty() {
                                let link_md = format!("[{label}]({url})");
                                if let Some(tc) = frame.track_stack.last_mut() {
                                    tc.buf.push_str(&link_md);
                                } else {
                                    frame.para.text.push_str(&link_md);
                                }
                            }
                        } else if !frame.hyperlink_text.is_empty() {
                            if let Some(tc) = frame.track_stack.last_mut() {
                                tc.buf.push_str(&frame.hyperlink_text);
                            } else {
                                frame.para.text.push_str(&frame.hyperlink_text);
                            }
                        }
                        frame.hyperlink_text.clear();
                    }
                }
                (DocxNs::Word, "numPr") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_num_pr = false;
                    }
                }
                (DocxNs::Word, "pPr") => {
                    if let Some(frame) = self.para_stack.last_mut() {
                        frame.in_p_pr = false;
                    }
                }
                (DocxNs::Word, "txbxContent") => {
                    if let Some(blocks) = self.txbx_stack.pop() {
                        if let Some(outer) = self.para_stack.last_mut() {
                            outer.pending_textbox_blocks.extend(blocks);
                        } else {
                            self.doc.blocks.extend(blocks);
                        }
                    }
                }
                (DocxNs::Word, "p") => {
                    if let Some(frame) = self.para_stack.pop() {
                        let base_loc = frame.location_label(self.location_prefix);
                        frame.hidden_acc.flush_into(
                            &mut self.doc.pending_hidden,
                            &base_loc,
                            self.ctx.hidden_policy,
                            self.ctx.capture_hidden_preview,
                        );
                        let trimmed = frame.para.text.trim();
                        if !trimmed.is_empty() {
                            if frame.in_txbx_at_open {
                                if let Some(txbx) = self.txbx_stack.last_mut() {
                                    push_docx_paragraph(txbx, &frame.para, self.ordered_nums);
                                }
                            } else if frame.in_tc_at_open && frame.table_depth_at_open == 1 {
                                self.cur_cell_paras.push(trimmed.to_string());
                            } else if frame.table_depth_at_open == 0 {
                                push_docx_paragraph(
                                    &mut self.doc.blocks,
                                    &frame.para,
                                    self.ordered_nums,
                                );
                            }
                        }
                        if !frame.pending_textbox_blocks.is_empty() {
                            if let Some(txbx) = self.txbx_stack.last_mut() {
                                txbx.extend(frame.pending_textbox_blocks);
                            } else {
                                self.doc.blocks.extend(frame.pending_textbox_blocks);
                            }
                        }
                    }
                }
                (DocxNs::Word, "tcPr") => {
                    self.in_tc_pr = false;
                }
                (DocxNs::Word, "tc") if self.txbx_stack.is_empty() && self.table_depth == 1 => {
                    self.in_tc = false;
                    self.in_tc_pr = false;
                    self.cell_shd_dark = false;
                    if self.cur_row.len() < self.limits.max_table_cols {
                        self.cur_row.push(self.cur_cell_paras.join("\n"));
                    } else {
                        self.truncated_table_cols = true;
                    }
                    self.cur_cell_paras.clear();
                }
                (DocxNs::Word, "tr") if self.txbx_stack.is_empty() && self.table_depth == 1 => {
                    if !self.cur_row.is_empty() {
                        if self.table_rows.len() < self.limits.max_table_rows {
                            self.table_rows.push(std::mem::take(&mut self.cur_row));
                        } else {
                            self.truncated_table_rows = true;
                            self.cur_row.clear();
                        }
                    }
                }
                (DocxNs::Word, "tbl") if self.txbx_stack.is_empty() => {
                    if self.table_depth == 1 && !self.table_rows.is_empty() {
                        let mut iter = self.table_rows.drain(..);
                        if let Some(headers) = iter.next() {
                            let rows: Vec<Vec<String>> = iter.collect();
                            self.doc.blocks.push(Block::Table { headers, rows });
                        }
                    }
                    self.table_depth = self.table_depth.saturating_sub(1);
                }
                _ => {}
            },
        }
    }

    fn apply_p_style(&mut self, event: &BufferedDocxEvent) {
        if let Some(frame) = self.para_stack.last_mut()
            && frame.in_p_pr
            && let Some(val) = event.attr("val")
            && let Some(level) = parse_heading_style(val)
        {
            frame.para.heading_level = Some(level);
        }
    }

    fn apply_outline_lvl(&mut self, event: &BufferedDocxEvent) {
        if let Some(frame) = self.para_stack.last_mut()
            && frame.in_p_pr
            && let Some(val) = event.attr("val")
            && let Ok(lvl) = val.parse::<u8>()
            && lvl < 6
            && frame.para.heading_level.is_none()
        {
            frame.para.heading_level = Some(lvl + 1);
        }
    }

    fn apply_ilvl(&mut self, event: &BufferedDocxEvent) {
        if let Some(frame) = self.para_stack.last_mut()
            && frame.in_num_pr
            && let Some(val) = event.attr("val")
            && let Ok(lvl) = val.parse::<usize>()
        {
            frame.para.list_level = lvl.min(4);
        }
    }

    fn apply_num_id(&mut self, event: &BufferedDocxEvent) {
        if let Some(frame) = self.para_stack.last_mut()
            && frame.in_num_pr
            && let Some(val) = event.attr("val")
        {
            if val == "0" {
                frame.para.is_list_item = false;
            } else {
                frame.para.list_num_id = Some(val.to_string());
            }
        }
    }

    fn apply_r_fonts(&mut self, event: &BufferedDocxEvent) {
        if let Some(frame) = self.para_stack.last_mut()
            && frame.in_r_pr
            && let Some(font) = event.attr("ascii").or_else(|| event.attr("hAnsi"))
            && is_monospace_font(font)
        {
            frame.run_mono = true;
        }
    }

    fn apply_vanish(&mut self, event: &BufferedDocxEvent) {
        let val = is_truthy_word_flag(event.attr("val").map(str::to_owned));
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.in_r_pr {
                frame.run_vanish = val;
            } else if frame.in_p_r_pr {
                frame.para_default_vanish = val;
            }
        }
    }

    fn apply_web_hidden(&mut self, event: &BufferedDocxEvent) {
        let val = is_truthy_word_flag(event.attr("val").map(str::to_owned));
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.in_r_pr {
                frame.run_web_hidden = val;
            } else if frame.in_p_r_pr {
                frame.para_default_web_hidden = val;
            }
        }
    }

    fn apply_color(&mut self, event: &BufferedDocxEvent) {
        let Some(raw) = event.attr("val") else {
            return;
        };
        let upper = raw.trim().to_ascii_uppercase();
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.in_r_pr {
                frame.run_color = Some(upper);
            } else if frame.in_p_r_pr {
                frame.para_default_color = Some(upper);
            }
        }
    }

    fn apply_sz(&mut self, event: &BufferedDocxEvent) {
        let Some(raw) = event.attr("val") else {
            return;
        };
        let Ok(sz) = raw.trim().parse::<u32>() else {
            return;
        };
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.in_r_pr {
                frame.run_sz_half_pt = Some(sz);
            } else if frame.in_p_r_pr {
                frame.para_default_sz_half_pt = Some(sz);
            }
        }
    }

    fn apply_note_reference(&mut self, event: &BufferedDocxEvent, is_endnote: bool) {
        let Some(id) = event.attr("id") else {
            return;
        };
        let label = if is_endnote {
            self.endnote_labels.get(id)
        } else {
            self.footnote_labels.get(id)
        };
        if let Some(label) = label
            && let Some(frame) = self.para_stack.last_mut()
            && frame.in_r
        {
            frame.run_text.push_str(label);
        }
    }

    fn apply_shd(&mut self, event: &BufferedDocxEvent) {
        let Some(fill) = event.attr("fill") else {
            return;
        };
        if !is_non_white_hex_fill(fill) {
            return;
        }
        if let Some(frame) = self.para_stack.last_mut() {
            if frame.in_r_pr {
                frame.run_shd_dark = true;
                return;
            }
            if frame.in_p_pr && !frame.in_p_r_pr {
                frame.para_shd_dark = true;
                return;
            }
        }
        if self.in_tc_pr && self.txbx_stack.is_empty() {
            self.cell_shd_dark = true;
        }
    }
}

fn collect_attrs(e: &quick_xml::events::BytesStart<'_>) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    for attr in e.attributes().flatten() {
        if let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0) {
            attrs.push((attr.key.local_name().as_ref().to_string(), val.into_owned()));
        }
    }
    attrs
}

#[derive(Default)]
struct BranchStats {
    has_textbox: bool,
    has_omath: bool,
    has_text: bool,
}

fn record_branch_stat(stats: &mut BranchStats, event: &BufferedDocxEvent) {
    match event {
        BufferedDocxEvent::Start { ns, local, .. } | BufferedDocxEvent::Empty { ns, local, .. } => {
            match (ns, local.as_str()) {
                (DocxNs::Word, "txbxContent") => stats.has_textbox = true,
                (DocxNs::Math, "oMath" | "oMathPara") => stats.has_omath = true,
                _ => {}
            }
        }
        BufferedDocxEvent::Text(t) if !t.trim().is_empty() => stats.has_text = true,
        _ => {}
    }
}

fn choose_alternate_branch(
    first_choice: Option<(Vec<BufferedDocxEvent>, BranchStats)>,
    fallback: Option<(Vec<BufferedDocxEvent>, BranchStats)>,
) -> Vec<BufferedDocxEvent> {
    match (first_choice, fallback) {
        (Some((c_events, c_stats)), Some((f_events, f_stats))) => {
            if c_stats.has_textbox && f_stats.has_textbox {
                return f_events;
            }
            let f_has_content = f_stats.has_textbox || f_stats.has_omath || f_stats.has_text;
            let c_has_content = c_stats.has_textbox || c_stats.has_omath || c_stats.has_text;
            if f_has_content || !c_has_content {
                f_events
            } else {
                c_events
            }
        }
        (None, Some((f_events, _))) => f_events,
        (Some((c_events, _)), None) => c_events,
        (None, None) => Vec::new(),
    }
}

fn read_alternate_content_events(
    reader: &mut NsReader<&[u8]>,
    buf: &mut Vec<u8>,
    tag_stack: &mut Vec<String>,
    total_events: &mut usize,
) -> Result<Vec<BufferedDocxEvent>, CoreError> {
    let mut first_choice: Option<(Vec<BufferedDocxEvent>, BranchStats)> = None;
    let mut fallback: Option<(Vec<BufferedDocxEvent>, BranchStats)> = None;

    enum ActiveBranch {
        None,
        CaptureChoice(Vec<BufferedDocxEvent>, BranchStats),
        SkipChoice,
        CaptureFallback(Vec<BufferedDocxEvent>, BranchStats),
    }

    let mut active = ActiveBranch::None;
    let base_depth = tag_stack.len();

    loop {
        buf.clear();
        let (resolved, ev) =
            reader
                .read_resolved_event_into(buf)
                .map_err(|err| CoreError::ParseError {
                    format: "DOCX",
                    detail: format!("正文 XML 解析失败：{err}"),
                })?;

        match ev {
            Event::Start(e) => {
                if tag_stack.len() >= MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "DOCX",
                        detail: format!("XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
                    });
                }
                let qname = e.name().as_ref().to_string();
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();
                tag_stack.push(qname);

                if tag_stack.len() == base_depth + 1 && ns == DocxNs::Mc {
                    match local.as_str() {
                        "Choice" => {
                            active = if first_choice.is_none() {
                                ActiveBranch::CaptureChoice(Vec::new(), BranchStats::default())
                            } else {
                                ActiveBranch::SkipChoice
                            };
                            continue;
                        }
                        "Fallback" => {
                            active = if fallback.is_none() {
                                ActiveBranch::CaptureFallback(Vec::new(), BranchStats::default())
                            } else {
                                ActiveBranch::SkipChoice
                            };
                            continue;
                        }
                        _ => {}
                    }
                }

                if ns == DocxNs::Mc && local == "AlternateContent" {
                    let nested =
                        read_alternate_content_events(reader, buf, tag_stack, total_events)?;
                    match &mut active {
                        ActiveBranch::CaptureChoice(list, stats)
                        | ActiveBranch::CaptureFallback(list, stats) => {
                            for ne in nested {
                                record_branch_stat(stats, &ne);
                                list.push(ne);
                            }
                        }
                        _ => {}
                    }
                    continue;
                }

                let buffered = BufferedDocxEvent::Start {
                    ns,
                    local,
                    attrs: collect_attrs(&e),
                };
                match &mut active {
                    ActiveBranch::CaptureChoice(list, stats)
                    | ActiveBranch::CaptureFallback(list, stats) => {
                        *total_events += 1;
                        if *total_events > MAX_ALT_CONTENT_EVENTS {
                            return Err(CoreError::ParseError {
                                format: "DOCX",
                                detail: format!(
                                    "mc:AlternateContent 事件数量超过安全上限（{MAX_ALT_CONTENT_EVENTS}）。"
                                ),
                            });
                        }
                        record_branch_stat(stats, &buffered);
                        list.push(buffered);
                    }
                    _ => {}
                }
            }
            Event::Empty(e) => {
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();
                let buffered = BufferedDocxEvent::Empty {
                    ns,
                    local,
                    attrs: collect_attrs(&e),
                };
                match &mut active {
                    ActiveBranch::CaptureChoice(list, stats)
                    | ActiveBranch::CaptureFallback(list, stats) => {
                        *total_events += 1;
                        if *total_events > MAX_ALT_CONTENT_EVENTS {
                            return Err(CoreError::ParseError {
                                format: "DOCX",
                                detail: format!(
                                    "mc:AlternateContent 事件数量超过安全上限（{MAX_ALT_CONTENT_EVENTS}）。"
                                ),
                            });
                        }
                        record_branch_stat(stats, &buffered);
                        list.push(buffered);
                    }
                    _ => {}
                }
            }
            Event::Text(e) => {
                let text = e.xml_content(XmlVersion::Implicit1_0).into_owned();
                let buffered = BufferedDocxEvent::Text(text);
                match &mut active {
                    ActiveBranch::CaptureChoice(list, stats)
                    | ActiveBranch::CaptureFallback(list, stats) => {
                        record_branch_stat(stats, &buffered);
                        list.push(buffered);
                    }
                    _ => {}
                }
            }
            Event::GeneralRef(e) => {
                let text = if let Ok(Some(ch)) = e.resolve_char_ref() {
                    Some(ch.to_string())
                } else {
                    let name = e.xml_content(XmlVersion::Implicit1_0);
                    quick_xml::escape::resolve_xml_entity(&name).map(str::to_owned)
                };
                if let Some(t) = text {
                    let buffered = BufferedDocxEvent::Text(t);
                    match &mut active {
                        ActiveBranch::CaptureChoice(list, stats)
                        | ActiveBranch::CaptureFallback(list, stats) => {
                            record_branch_stat(stats, &buffered);
                            list.push(buffered);
                        }
                        _ => {}
                    }
                }
            }
            Event::End(e) => {
                let name_buf = e.name();
                let qname = name_buf.as_ref();
                if tag_stack.last().is_some_and(|open| open.as_str() == qname) {
                    tag_stack.pop();
                }
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();

                if tag_stack.len() == base_depth - 1
                    && ns == DocxNs::Mc
                    && local == "AlternateContent"
                {
                    break;
                }
                if tag_stack.len() == base_depth && ns == DocxNs::Mc {
                    match local.as_str() {
                        "Choice" => {
                            if let ActiveBranch::CaptureChoice(list, stats) =
                                std::mem::replace(&mut active, ActiveBranch::None)
                            {
                                first_choice = Some((list, stats));
                            } else {
                                active = ActiveBranch::None;
                            }
                            continue;
                        }
                        "Fallback" => {
                            if let ActiveBranch::CaptureFallback(list, stats) =
                                std::mem::replace(&mut active, ActiveBranch::None)
                            {
                                fallback = Some((list, stats));
                            } else {
                                active = ActiveBranch::None;
                            }
                            continue;
                        }
                        _ => {}
                    }
                }

                let buffered = BufferedDocxEvent::End { ns, local };
                match &mut active {
                    ActiveBranch::CaptureChoice(list, _)
                    | ActiveBranch::CaptureFallback(list, _) => {
                        list.push(buffered);
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(choose_alternate_branch(first_choice, fallback))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotePartKind {
    Footnote,
    Endnote,
    Comment,
}

impl NotePartKind {
    const fn entry_tag(self) -> &'static str {
        match self {
            Self::Footnote => "footnote",
            Self::Endnote => "endnote",
            Self::Comment => "comment",
        }
    }

    const fn section_label(self) -> &'static str {
        match self {
            Self::Footnote => "脚注",
            Self::Endnote => "尾注",
            Self::Comment => "批注",
        }
    }

    const fn location_base(self) -> &'static str {
        match self {
            Self::Footnote => "footnote",
            Self::Endnote => "endnote",
            Self::Comment => "comment",
        }
    }

    const fn format_error_label(self) -> &'static str {
        match self {
            Self::Footnote => "脚注 XML",
            Self::Endnote => "尾注 XML",
            Self::Comment => "批注 XML",
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_optional_notes_part(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    xml_path: &str,
    rels_path: &str,
    kind: NotePartKind,
    ordered_nums: &HashMap<String, bool>,
    limits: &Limits,
    ctx: &ParseContext,
    out_hidden: &mut Vec<HiddenFinding>,
    out_warnings: &mut Vec<String>,
) -> Result<(HashMap<String, String>, Vec<Block>), CoreError> {
    let Some(xml) = read_zip_entry_string(archive, xml_path, limits)? else {
        return Ok((HashMap::new(), Vec::new()));
    };
    let rels_map = match read_zip_entry_string(archive, rels_path, limits)? {
        Some(rels_xml) => parse_docx_rels(&rels_xml),
        None => HashMap::new(),
    };
    parse_docx_notes_xml(
        &xml,
        &rels_map,
        ordered_nums,
        kind,
        limits,
        ctx,
        out_hidden,
        out_warnings,
    )
}

fn is_skipped_note_type(note_type: Option<&str>) -> bool {
    matches!(
        note_type.map(str::trim),
        Some("separator" | "continuationSeparator" | "continuationNotice")
    )
}

pub(crate) fn format_comment_paragraph(
    display_idx: usize,
    author: Option<&str>,
    date: Option<&str>,
    body: &str,
) -> String {
    let author = author.map(str::trim).filter(|s| !s.is_empty());
    let date = date.map(str::trim).filter(|s| !s.is_empty());
    match (author, date) {
        (Some(a), Some(d)) => format!("[批注 #{display_idx} | {a}, {d}]：{body}"),
        (Some(a), None) => format!("[批注 #{display_idx} | {a}]：{body}"),
        (None, Some(d)) => format!("[批注 #{display_idx} | {d}]：{body}"),
        (None, None) => format!("[批注 #{display_idx}]：{body}"),
    }
}

fn blocks_to_note_body(blocks: &[Block], kind: NotePartKind) -> String {
    let parts: Vec<String> = blocks
        .iter()
        .filter_map(|b| render_block(b, true))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    match kind {
        NotePartKind::Footnote | NotePartKind::Endnote => parts.join("\n  "),
        NotePartKind::Comment => parts.join("\n"),
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_docx_notes_xml(
    xml: &str,
    rels_map: &HashMap<String, String>,
    ordered_nums: &HashMap<String, bool>,
    kind: NotePartKind,
    limits: &Limits,
    ctx: &ParseContext,
    out_hidden: &mut Vec<HiddenFinding>,
    out_warnings: &mut Vec<String>,
) -> Result<(HashMap<String, String>, Vec<Block>), CoreError> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut tag_stack: Vec<String> = Vec::new();

    let empty_labels = HashMap::new();
    let mut label_map: HashMap<String, String> = HashMap::new();
    let mut section_items: Vec<Block> = Vec::new();
    let mut display_idx = 0usize;
    let mut truncated_warned = false;

    struct ActiveNote {
        id: String,
        author: Option<String>,
        date: Option<String>,
        doc: Document,
        loc_prefix: String,
        depth: usize,
        events: Vec<BufferedDocxEvent>,
    }

    let mut active: Option<ActiveNote> = None;

    loop {
        buf.clear();
        let (resolved, ev) =
            reader
                .read_resolved_event_into(&mut buf)
                .map_err(|err| CoreError::ParseError {
                    format: "DOCX",
                    detail: format!("{}解析失败：{err}", kind.format_error_label()),
                })?;

        match ev {
            Event::Start(e) => {
                if tag_stack.len() >= MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "DOCX",
                        detail: format!("XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
                    });
                }
                let qname = e.name().as_ref().to_string();
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();
                tag_stack.push(qname);

                if active.is_none() && ns == DocxNs::Word && local == kind.entry_tag() {
                    let attrs = collect_attrs(&e);
                    let note_type = attrs
                        .iter()
                        .find(|(k, _)| k == "type")
                        .map(|(_, v)| v.as_str());
                    if kind != NotePartKind::Comment && is_skipped_note_type(note_type) {
                        continue;
                    }
                    if display_idx >= MAX_NOTES_PER_PART {
                        if !truncated_warned {
                            out_warnings.push(format!(
                                "Word {}数量超过 {} 条安全上限，超出部分已截断。",
                                kind.section_label(),
                                MAX_NOTES_PER_PART
                            ));
                            truncated_warned = true;
                        }
                        continue;
                    }
                    let id = attrs
                        .iter()
                        .find(|(k, _)| k == "id")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    let author = attrs
                        .iter()
                        .find(|(k, _)| k == "author")
                        .map(|(_, v)| v.clone());
                    let date = attrs
                        .iter()
                        .find(|(k, _)| k == "date")
                        .map(|(_, v)| v.clone());
                    let loc_id = if id.is_empty() {
                        (display_idx + 1).to_string()
                    } else {
                        id.clone()
                    };
                    active = Some(ActiveNote {
                        id,
                        author,
                        date,
                        doc: Document::new(String::new(), FormatKind::Docx, 0),
                        loc_prefix: format!("{} #{loc_id}", kind.location_base()),
                        depth: tag_stack.len(),
                        events: Vec::new(),
                    });
                    continue;
                }

                if let Some(ref mut note) = active {
                    if ns == DocxNs::Mc && local == "AlternateContent" {
                        let mut total_events = 0usize;
                        let selected = read_alternate_content_events(
                            &mut reader,
                            &mut buf,
                            &mut tag_stack,
                            &mut total_events,
                        )?;
                        note.events.extend(selected);
                        continue;
                    }
                    note.events.push(BufferedDocxEvent::Start {
                        ns,
                        local,
                        attrs: collect_attrs(&e),
                    });
                }
            }
            Event::Empty(e) => {
                if let Some(ref mut note) = active {
                    note.events.push(BufferedDocxEvent::Empty {
                        ns: classify_docx_ns(&resolved),
                        local: e.local_name().as_ref().to_string(),
                        attrs: collect_attrs(&e),
                    });
                }
            }
            Event::Text(e) => {
                if let Some(ref mut note) = active {
                    let text = e.xml_content(XmlVersion::Implicit1_0).into_owned();
                    note.events.push(BufferedDocxEvent::Text(text));
                }
            }
            Event::GeneralRef(e) => {
                if let Some(ref mut note) = active {
                    let text = if let Ok(Some(ch)) = e.resolve_char_ref() {
                        Some(ch.to_string())
                    } else {
                        let name = e.xml_content(XmlVersion::Implicit1_0);
                        quick_xml::escape::resolve_xml_entity(&name).map(str::to_owned)
                    };
                    if let Some(t) = text {
                        note.events.push(BufferedDocxEvent::Text(t));
                    }
                }
            }
            Event::End(e) => {
                let name_buf = e.name();
                let qname = name_buf.as_ref();
                let depth_before_pop = tag_stack.len();
                if tag_stack.last().is_some_and(|open| open.as_str() == qname) {
                    tag_stack.pop();
                }
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();

                let closing_note = active.as_ref().is_some_and(|note| {
                    depth_before_pop == note.depth
                        && ns == DocxNs::Word
                        && local == kind.entry_tag()
                });
                if closing_note {
                    if let Some(mut note) = active.take() {
                        let mut state = DocxParseState::new(
                            rels_map,
                            ordered_nums,
                            &empty_labels,
                            &empty_labels,
                            Some(&note.loc_prefix),
                            limits,
                            ctx,
                            &mut note.doc,
                        );
                        for ev in &note.events {
                            state.apply_event(ev);
                        }
                        out_hidden.extend(note.doc.pending_hidden);
                        out_warnings.extend(note.doc.meta.warnings);

                        let body = blocks_to_note_body(&note.doc.blocks, kind);
                        if !body.is_empty() {
                            display_idx += 1;
                            let text = match kind {
                                NotePartKind::Footnote => {
                                    let label = format!("[^{display_idx}]");
                                    if !note.id.is_empty() {
                                        label_map.insert(note.id, label.clone());
                                    }
                                    format!("{label}: {body}")
                                }
                                NotePartKind::Endnote => {
                                    let label = format!("[^e{display_idx}]");
                                    if !note.id.is_empty() {
                                        label_map.insert(note.id, label.clone());
                                    }
                                    format!("{label}: {body}")
                                }
                                NotePartKind::Comment => format_comment_paragraph(
                                    display_idx,
                                    note.author.as_deref(),
                                    note.date.as_deref(),
                                    &body,
                                ),
                            };
                            section_items.push(Block::Paragraph(text));
                        }
                    }
                    continue;
                }

                if let Some(ref mut note) = active {
                    note.events.push(BufferedDocxEvent::End { ns, local });
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if section_items.is_empty() {
        return Ok((label_map, Vec::new()));
    }

    let mut out_blocks = Vec::with_capacity(section_items.len() + 1);
    out_blocks.push(Block::SectionBreak {
        label: Some(String::from(kind.section_label())),
    });
    out_blocks.extend(section_items);
    Ok((label_map, out_blocks))
}

#[allow(clippy::too_many_arguments)]
fn parse_docx_document_xml(
    xml: &str,
    rels_map: &HashMap<String, String>,
    ordered_nums: &HashMap<String, bool>,
    footnote_labels: &HashMap<String, String>,
    endnote_labels: &HashMap<String, String>,
    limits: &Limits,
    ctx: &ParseContext,
    doc: &mut Document,
) -> Result<(), CoreError> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut tag_stack: Vec<String> = Vec::new();
    let mut state = DocxParseState::new(
        rels_map,
        ordered_nums,
        footnote_labels,
        endnote_labels,
        None,
        limits,
        ctx,
        doc,
    );

    loop {
        buf.clear();
        let (resolved, ev) =
            reader
                .read_resolved_event_into(&mut buf)
                .map_err(|err| CoreError::ParseError {
                    format: "DOCX",
                    detail: format!("正文 XML 解析失败：{err}"),
                })?;

        match ev {
            Event::Start(e) => {
                if tag_stack.len() >= MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "DOCX",
                        detail: format!("XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
                    });
                }
                let qname = e.name().as_ref().to_string();
                let ns = classify_docx_ns(&resolved);
                let local = e.local_name().as_ref().to_string();
                tag_stack.push(qname);

                if ns == DocxNs::Mc && local == "AlternateContent" {
                    let mut total_events = 0usize;
                    let selected = read_alternate_content_events(
                        &mut reader,
                        &mut buf,
                        &mut tag_stack,
                        &mut total_events,
                    )?;
                    for se in &selected {
                        state.apply_event(se);
                    }
                    continue;
                }

                let buffered = BufferedDocxEvent::Start {
                    ns,
                    local,
                    attrs: collect_attrs(&e),
                };
                state.apply_event(&buffered);
            }
            Event::Empty(e) => {
                let buffered = BufferedDocxEvent::Empty {
                    ns: classify_docx_ns(&resolved),
                    local: e.local_name().as_ref().to_string(),
                    attrs: collect_attrs(&e),
                };
                state.apply_event(&buffered);
            }
            Event::Text(e) => {
                let text = e.xml_content(XmlVersion::Implicit1_0).into_owned();
                state.apply_event(&BufferedDocxEvent::Text(text));
            }
            Event::GeneralRef(e) => {
                let text = if let Ok(Some(ch)) = e.resolve_char_ref() {
                    Some(ch.to_string())
                } else {
                    let name = e.xml_content(XmlVersion::Implicit1_0);
                    quick_xml::escape::resolve_xml_entity(&name).map(str::to_owned)
                };
                if let Some(t) = text {
                    state.apply_event(&BufferedDocxEvent::Text(t));
                }
            }
            Event::End(e) => {
                let name_buf = e.name();
                let qname = name_buf.as_ref();
                if tag_stack.last().is_some_and(|open| open.as_str() == qname) {
                    tag_stack.pop();
                }
                let buffered = BufferedDocxEvent::End {
                    ns: classify_docx_ns(&resolved),
                    local: e.local_name().as_ref().to_string(),
                };
                state.apply_event(&buffered);
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let truncated_rows = state.truncated_table_rows;
    let truncated_cols = state.truncated_table_cols;
    if truncated_rows {
        doc.meta.warnings.push(format!(
            "Word 表格超过 {} 行上限，超出部分已自动截断。",
            limits.max_table_rows
        ));
    }
    if truncated_cols {
        doc.meta.warnings.push(format!(
            "Word 表格超过 {} 列上限，超出列已自动截断。",
            limits.max_table_cols
        ));
    }

    Ok(())
}

fn push_docx_paragraph(
    blocks: &mut Vec<Block>,
    p: &DocxParagraph,
    ordered_nums: &HashMap<String, bool>,
) {
    let body = p.text.trim();
    if let Some(level) = p.heading_level {
        let clean_heading = body
            .strip_prefix("**")
            .and_then(|s| s.strip_suffix("**"))
            .unwrap_or(body);
        blocks.push(Block::Heading {
            level: level.clamp(1, 6),
            text: clean_heading.to_string(),
        });
        return;
    }

    if p.is_list_item {
        let is_ordered = p
            .list_num_id
            .as_deref()
            .and_then(|id| ordered_nums.get(id))
            .copied()
            .unwrap_or(false);

        if p.list_level > 0 {
            let indent = "  ".repeat(p.list_level);
            let bullet = if is_ordered { "1. " } else { "- " };
            if let Some(Block::List { items, .. }) = blocks.last_mut()
                && let Some(last_item) = items.last_mut()
            {
                last_item.push('\n');
                last_item.push_str(&indent);
                last_item.push_str(bullet);
                last_item.push_str(body);
                return;
            }
        }

        if let Some(Block::List { ordered, items }) = blocks.last_mut()
            && *ordered == is_ordered
        {
            items.push(body.to_string());
            return;
        }

        blocks.push(Block::List {
            ordered: is_ordered,
            items: vec![body.to_string()],
        });
        return;
    }

    blocks.push(Block::Paragraph(body.to_string()));
}

fn is_monospace_font(font: &str) -> bool {
    let lower = font.to_ascii_lowercase();
    lower.contains("courier")
        || lower.contains("consolas")
        || lower.contains("menlo")
        || lower.contains("monaco")
        || lower.contains("mono")
        || lower.contains("fira code")
        || lower.contains("cascadia")
}

fn format_docx_run(text: &str, bold: bool, italic: bool, mono: bool) -> String {
    if text.is_empty() || text.trim().is_empty() {
        return text.to_string();
    }
    let leading_len = text.len() - text.trim_start().len();
    let trailing_len = text.len() - text.trim_end().len();
    let leading = &text[..leading_len];
    let trailing = &text[text.len() - trailing_len..];
    let core = text.trim();

    let wrapped = if mono && !core.contains('`') && !core.contains('\n') {
        format!("`{core}`")
    } else if bold && italic {
        format!("***{core}***")
    } else if bold {
        format!("**{core}**")
    } else if italic {
        format!("*{core}*")
    } else {
        core.to_string()
    };

    format!("{leading}{wrapped}{trailing}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, data) in entries {
                writer.start_file(*name, options).expect("start zip entry");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_docx_into_structured_ir() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>项目周报 &amp; 进展</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>重点</w:t></w:r>
      <w:r><w:t xml:space="preserve">：访问 </w:t></w:r>
      <w:hyperlink r:id="rId1"><w:r><w:t>markbrew</w:t></w:r></w:hyperlink>
    </w:p>
    <w:p>
      <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
      <w:r><w:t>完成文档转换</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>模块</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>状态</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>DOCX</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>已通过</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Target="https://example.com"/>
</Relationships>"#;

        let bytes = make_zip(&[
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
        ]);

        let doc = DocxParser
            .parse(&bytes, "report.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(doc.meta.format, FormatKind::Docx);
        assert_eq!(doc.blocks.len(), 4);
        assert_eq!(
            doc.blocks[0],
            Block::Heading {
                level: 1,
                text: String::from("项目周报 & 进展"),
            }
        );
        assert_eq!(
            doc.blocks[1],
            Block::Paragraph(String::from(
                "**重点**：访问 [markbrew](https://example.com)"
            ))
        );
        assert_eq!(
            doc.blocks[2],
            Block::List {
                ordered: false,
                items: vec![String::from("完成文档转换")],
            }
        );
        assert_eq!(
            doc.blocks[3],
            Block::Table {
                headers: vec![String::from("模块"), String::from("状态")],
                rows: vec![vec![String::from("DOCX"), String::from("已通过")]],
            }
        );
    }

    #[test]
    fn blocks_zip_bomb_with_custom_limits() {
        let limits = Limits {
            max_zip_single_entry_bytes: 1024 * 1024,
            max_zip_total_uncompressed_bytes: 2 * 1024 * 1024,
            ..Limits::default()
        };
        let payload = vec![b'A'; 1024 * 1024 + 512];
        let bomb = make_zip(&[("word/document.xml", &payload)]);
        assert!(bomb.len() < 100_000);

        let err = DocxParser
            .parse(&bomb, "bomb.docx", &limits)
            .expect_err("zip bomb should be blocked");
        assert!(matches!(err, CoreError::SecurityLimitExceeded(_)));
    }

    #[test]
    fn nested_textbox_preserves_outer_paragraph_before_and_after() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t xml:space="preserve">before </w:t></w:r>
      <w:drawing>
        <w:txbxContent>
          <w:p><w:r><w:t>inside box</w:t></w:r></w:p>
        </w:txbxContent>
      </w:drawing>
      <w:r><w:t xml:space="preserve">after</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "textbox.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph(String::from("before after")),
                Block::Paragraph(String::from("inside box")),
            ]
        );
    }

    #[test]
    fn alternate_content_picks_single_branch_by_content() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <mc:AlternateContent>
      <mc:Choice Requires="wps">
        <w:p><w:txbxContent><w:p><w:r><w:t>ChoiceBox</w:t></w:r></w:p></w:txbxContent></w:p>
      </mc:Choice>
      <mc:Fallback>
        <w:p><w:txbxContent><w:p><w:r><w:t>FallbackBox</w:t></w:r></w:p></w:txbxContent></w:p>
      </mc:Fallback>
    </mc:AlternateContent>
    <mc:AlternateContent>
      <mc:Choice Requires="wps">
        <w:p><w:r><w:t>OnlyChoice</w:t></w:r></w:p>
      </mc:Choice>
      <mc:Fallback>
        <w:p><w:r><w:t></w:t></w:r></w:p>
      </mc:Fallback>
    </mc:AlternateContent>
    <mc:AlternateContent>
      <mc:Choice Requires="m">
        <w:p><m:oMath><m:r><m:t>a+b</m:t></m:r></m:oMath></w:p>
      </mc:Choice>
      <mc:Fallback>
        <w:p/>
      </mc:Fallback>
    </mc:AlternateContent>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "alt.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph(String::from("FallbackBox")),
                Block::Paragraph(String::from("OnlyChoice")),
                Block::Paragraph(String::from("$a+b$")),
            ]
        );
    }

    #[test]
    fn omml_math_preserves_outer_paragraph_and_inline_text() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t xml:space="preserve">Formula </w:t></w:r>
      <m:oMath>
        <m:r><m:t>E=</m:t></m:r>
        <m:r><m:t>mc^2</m:t></m:r>
      </m:oMath>
      <w:r><w:t xml:space="preserve"> done</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "math.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(String::from("Formula $E=mc^2$ done"))]
        );
    }

    #[test]
    fn omml_converts_core_math_operators_and_display_blocks() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t>行内</w:t></w:r>
      <m:oMath>
        <m:f>
          <m:num><m:r><m:t>α</m:t></m:r><m:r><m:t>x+1</m:t></m:r></m:num>
          <m:den><m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup></m:den>
        </m:f>
      </m:oMath>
      <w:r><w:t>结束</w:t></w:r>
    </w:p>
    <w:p>
      <m:oMathPara>
        <m:oMath>
          <m:nary>
            <m:naryPr><m:chr m:val="∑"/></m:naryPr>
            <m:sub><m:r><m:t>i=1</m:t></m:r></m:sub>
            <m:sup><m:r><m:t>n</m:t></m:r></m:sup>
            <m:e>
              <m:rad>
                <m:radPr><m:degHide m:val="1"/></m:radPr>
                <m:e><m:sSub><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sub><m:r><m:t>i</m:t></m:r></m:sub></m:sSub></m:e>
              </m:rad>
            </m:e>
          </m:nary>
        </m:oMath>
      </m:oMathPara>
    </w:p>
    <w:p>
      <m:oMathPara>
        <m:oMath>
          <m:d>
            <m:dPr><m:begChr m:val="["/><m:endChr m:val="]"/></m:dPr>
            <m:e>
              <m:m>
                <m:mr><m:e><m:r><m:t>1</m:t></m:r></m:e><m:e><m:r><m:t>2</m:t></m:r></m:e></m:mr>
                <m:mr><m:e><m:r><m:t>3</m:t></m:r></m:e><m:e><m:acc><m:accPr><m:chr m:val="&#x0302;"/></m:accPr><m:e><m:r><m:t>y</m:t></m:r></m:e></m:acc></m:e></m:mr>
              </m:m>
            </m:e>
          </m:d>
        </m:oMath>
      </m:oMathPara>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>项目</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>公式</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>均值</w:t></w:r></w:p></w:tc>
        <w:tc>
          <w:p>
            <m:oMathPara>
              <m:oMath>
                <m:bar><m:barPr><m:pos m:val="top"/></m:barPr><m:e><m:r><m:t>x</m:t></m:r></m:e></m:bar>
              </m:oMath>
            </m:oMathPara>
          </w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "math_full.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph(String::from(r"行内$\frac{\alpha x+1}{x^2}$结束")),
                Block::Paragraph(String::from(r"$$\sum_{i=1}^n \sqrt{x_i}$$")),
                Block::Paragraph(String::from(
                    r"$$\left[\begin{matrix}1 & 2 \\ 3 & \hat{y}\end{matrix}\right]$$"
                )),
                Block::Table {
                    headers: vec![String::from("项目"), String::from("公式")],
                    rows: vec![vec![String::from("均值"), String::from(r"$\overline{x}$")]],
                },
            ]
        );
        assert!(doc.meta.warnings.is_empty());
    }

    #[test]
    fn omml_unknown_operator_falls_back_to_text_with_deduped_warning() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <m:oMath>
        <m:customOp><m:r><m:t>foo</m:t></m:r></m:customOp>
        <m:r><m:t>+</m:t></m:r>
        <m:customOp><m:r><m:t>bar</m:t></m:r></m:customOp>
      </m:oMath>
    </w:p>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "math_unknown.docx", &Limits::default())
            .expect("docx parses");

        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(String::from("$foo+bar$"))]
        );
        assert_eq!(doc.meta.warnings.len(), 1);
        assert!(doc.meta.warnings[0].contains("<m:customOp>"));
    }

    #[test]
    fn omml_survives_cn_format_pass_unmodified() {
        use crate::ir::PipelineReport;
        use crate::traits::TransformPass;
        use crate::transform::cn_format::CnFormatPass;

        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t>公式</w:t></w:r>
      <m:oMath>
        <m:f>
          <m:num><m:r><m:t>a,b</m:t></m:r></m:num>
          <m:den><m:r><m:t>c−d</m:t></m:r></m:den>
        </m:f>
      </m:oMath>
      <w:r><w:t>结果清晰,写法规范!</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let mut doc = DocxParser
            .parse(&bytes, "math_cn.docx", &Limits::default())
            .expect("docx parses");
        let mut report = PipelineReport::default();
        CnFormatPass::default().apply(&mut doc, &mut report);

        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(String::from(
                r"公式$\frac{a,b}{c-d}$结果清晰，写法规范！"
            ))]
        );
    }

    #[test]
    fn rejects_excessive_xml_depth_guardrail() {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
        );
        for _ in 0..130 {
            xml.push_str("<w:sdt>");
        }
        xml.push_str("<w:p><w:r><w:t>deep</w:t></w:r></w:p>");
        for _ in 0..130 {
            xml.push_str("</w:sdt>");
        }
        xml.push_str("</w:body></w:document>");

        let bytes = make_zip(&[("word/document.xml", xml.as_bytes())]);
        let err = DocxParser
            .parse(&bytes, "deep.docx", &Limits::default())
            .expect_err("deep nesting must fail");
        match err {
            CoreError::ParseError { format, detail } => {
                assert_eq!(format, "DOCX");
                assert!(detail.contains("128"), "unexpected detail: {detail}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn parses_strict_ooxml_namespace_docx() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main">
  <w:body>
    <w:p><w:r><w:t>Strict Word</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);
        let doc = DocxParser
            .parse(&bytes, "strict.docx", &Limits::default())
            .expect("strict docx parses");
        assert_eq!(
            doc.blocks,
            vec![Block::Paragraph(String::from("Strict Word"))]
        );
    }

    #[test]
    fn isolates_vanish_aggregates_runs_cleans_hyperlinks_and_blocks_del() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:r><w:t>Hello </w:t></w:r>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>VAN1 </w:t></w:r>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>VAN2</w:t></w:r>
      <w:del><w:r><w:delText>DEL_TEXT</w:delText></w:r><w:r><w:t>DEL_T</w:t></w:r></w:del>
      <w:ins><w:r><w:t>INS_OK</w:t></w:r></w:ins>
    </w:p>
    <w:p>
      <w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr>
      <w:r><w:t>INHERITED_VAN</w:t></w:r>
      <w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>OVERRIDE_OK</w:t></w:r>
    </w:p>
    <w:p>
      <w:hyperlink r:id="rId1">
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>SECRET_LINK</w:t></w:r>
      </w:hyperlink>
      <w:hyperlink r:id="rId1">
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>HID_</w:t></w:r>
        <w:r><w:t>VisibleLink</w:t></w:r>
      </w:hyperlink>
    </w:p>
  </w:body>
</w:document>"#;
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com"/>
</Relationships>"#;
        let bytes = make_zip(&[
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
        ]);

        let isolated = DocxParser
            .parse_with_context(
                &bytes,
                "vanish.docx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("docx isolate");
        let rendered = format!("{:?}", isolated.blocks);
        assert!(rendered.contains("Hello INS_OK"), "got: {rendered}");
        assert!(rendered.contains("OVERRIDE_OK"), "got: {rendered}");
        assert!(
            rendered.contains("[VisibleLink](https://example.com)"),
            "got: {rendered}"
        );
        assert!(!rendered.contains("[]("), "empty link leaked: {rendered}");
        for secret in [
            "VAN1",
            "VAN2",
            "DEL_TEXT",
            "DEL_T",
            "INHERITED_VAN",
            "SECRET_LINK",
            "HID_",
        ] {
            assert!(!rendered.contains(secret), "leaked {secret}: {rendered}");
        }
        // 按段落聚合：3 个段落各 1 条 HiddenRun（SpecRule），不会按碎片 run 拆分
        assert_eq!(isolated.pending_hidden.len(), 3);
        assert!(isolated.pending_hidden.iter().all(|f| {
            f.kind == HiddenKind::HiddenRun
                && f.basis == HiddenBasis::SpecRule
                && f.action == HiddenAction::Isolated
                && f.preview.is_none()
        }));

        let keep_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Keep,
            ..ParseContext::default()
        };
        let kept = DocxParser
            .parse_with_context(&bytes, "vanish.docx", &Limits::default(), &keep_ctx)
            .expect("docx keep");
        let kept_rendered = format!("{:?}", kept.blocks);
        assert!(kept_rendered.contains("VAN1"));
        assert!(!kept_rendered.contains("DEL_TEXT"));
        assert!(
            kept.pending_hidden
                .iter()
                .all(|f| f.action == HiddenAction::Kept)
        );
    }

    #[test]
    fn docx_heuristics_respect_dark_shading_and_strict_mode() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:rPr><w:color w:val="FFFFFF"/></w:rPr><w:t>WHITE_SUSPECT</w:t></w:r></w:p>
    <w:p><w:r><w:rPr><w:webHidden/></w:rPr><w:t>WEB_HID</w:t></w:r></w:p>
    <w:p><w:r><w:rPr><w:sz w:val="2"/></w:rPr><w:t>TINY_TXT</w:t></w:r></w:p>
    <w:p>
      <w:pPr><w:shd w:val="clear" w:fill="333333"/></w:pPr>
      <w:r><w:rPr><w:color w:val="FFFFFF"/></w:rPr><w:t>DARK_PARA_OK</w:t></w:r>
    </w:p>
    <w:tbl><w:tr><w:tc>
      <w:tcPr><w:shd w:val="clear" w:fill="1F4E79"/></w:tcPr>
      <w:p><w:r><w:rPr><w:color w:val="FFFFFF"/></w:rPr><w:t>DARK_HDR_OK</w:t></w:r></w:p>
    </w:tc></w:tr></w:tbl>
  </w:body>
</w:document>"#;
        let bytes = make_zip(&[("word/document.xml", doc_xml.as_bytes())]);

        let isolated = DocxParser
            .parse_with_context(
                &bytes,
                "heur.docx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("docx isolate");
        let iso_rendered = format!("{:?}", isolated.blocks);
        for text in [
            "WHITE_SUSPECT",
            "WEB_HID",
            "TINY_TXT",
            "DARK_PARA_OK",
            "DARK_HDR_OK",
        ] {
            assert!(iso_rendered.contains(text), "missing {text}");
        }
        assert_eq!(isolated.pending_hidden.len(), 3);
        assert!(isolated.pending_hidden.iter().all(|f| {
            f.basis == HiddenBasis::Heuristic && f.action == HiddenAction::KeptSuspect
        }));

        let strict_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Strict,
            ..ParseContext::default()
        };
        let strict = DocxParser
            .parse_with_context(&bytes, "heur.docx", &Limits::default(), &strict_ctx)
            .expect("docx strict");
        let strict_rendered = format!("{:?}", strict.blocks);
        assert!(strict_rendered.contains("DARK_PARA_OK"));
        assert!(strict_rendered.contains("DARK_HDR_OK"));
        for secret in ["WHITE_SUSPECT", "WEB_HID", "TINY_TXT"] {
            assert!(!strict_rendered.contains(secret), "leaked {secret}");
        }
        assert!(
            strict
                .pending_hidden
                .iter()
                .all(|f| f.action == HiddenAction::Isolated)
        );
    }

    #[test]
    fn parses_footnotes_endnotes_and_comments_respecting_hidden_policy_and_redact() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>正文引用</w:t></w:r>
      <w:r><w:footnoteReference w:id="2"/></w:r>
      <w:r><w:t>以及尾注</w:t></w:r>
      <w:r><w:endnoteReference w:id="1"/></w:r>
      <w:r><w:t>还有空脚注</w:t></w:r>
      <w:r><w:footnoteReference w:id="9"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:t>SEP_IGNORE</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2">
    <w:p>
      <w:r><w:footnoteRef/></w:r>
      <w:r><w:t>这是脚注内容</w:t></w:r>
      <w:del><w:r><w:delText>FN_DEL</w:delText></w:r></w:del>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>FN_HIDDEN</w:t></w:r>
    </w:p>
  </w:footnote>
  <w:footnote w:id="9">
    <w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>ONLY_HIDDEN_FN</w:t></w:r></w:p>
  </w:footnote>
</w:footnotes>"#;

        let endnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:endnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:t>CONT_IGNORE</w:t></w:r></w:p></w:endnote>
  <w:endnote w:id="1">
    <w:p><w:r><w:endnoteRef/></w:r><w:r><w:t>尾注说明</w:t></w:r></w:p>
  </w:endnote>
</w:endnotes>"#;

        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="1" w:author="reviewer@example.com" w:date="2026-12-29T10:30:00Z">
    <w:p>
      <w:r><w:t>请联系 owner@example.com 核对</w:t></w:r>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>CMT_HIDDEN</w:t></w:r>
    </w:p>
  </w:comment>
  <w:comment w:id="2">
    <w:p><w:r><w:t>无元数据批注</w:t></w:r></w:p>
  </w:comment>
</w:comments>"#;

        let bytes = make_zip(&[
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/footnotes.xml", footnotes_xml.as_bytes()),
            ("word/endnotes.xml", endnotes_xml.as_bytes()),
            ("word/comments.xml", comments_xml.as_bytes()),
        ]);

        let isolated = DocxParser
            .parse_with_context(
                &bytes,
                "notes.docx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("docx with notes parses");
        let rendered = format!("{:?}", isolated.blocks);
        assert!(
            rendered.contains("正文引用[^1]以及尾注[^e1]还有空脚注"),
            "got: {rendered}"
        );
        assert!(
            !rendered.contains("[^2]"),
            "dangling hidden footnote anchor leaked: {rendered}"
        );
        assert!(rendered.contains("[^1]: 这是脚注内容"), "got: {rendered}");
        assert!(rendered.contains("[^e1]: 尾注说明"), "got: {rendered}");
        assert!(
            rendered.contains("[批注 #1 | reviewer@example.com, 2026-12-29T10:30:00Z]：请联系 owner@example.com 核对"),
            "got: {rendered}"
        );
        assert!(
            rendered.contains("[批注 #2]：无元数据批注"),
            "got: {rendered}"
        );
        for blocked in [
            "SEP_IGNORE",
            "CONT_IGNORE",
            "FN_DEL",
            "FN_HIDDEN",
            "ONLY_HIDDEN_FN",
            "CMT_HIDDEN",
        ] {
            assert!(!rendered.contains(blocked), "leaked {blocked}: {rendered}");
        }
        assert_eq!(isolated.pending_hidden.len(), 3);
        assert!(
            isolated
                .pending_hidden
                .iter()
                .any(|f| f.location.starts_with("footnote #2"))
        );
        assert!(
            isolated
                .pending_hidden
                .iter()
                .any(|f| f.location.starts_with("footnote #9"))
        );
        assert!(
            isolated
                .pending_hidden
                .iter()
                .any(|f| f.location.starts_with("comment #1"))
        );

        // 走完整管道开启脱敏，确认批注作者邮箱与正文邮箱一并脱敏
        let opts = crate::pipeline::PipelineOptions {
            redact: true,
            ..crate::pipeline::PipelineOptions::default()
        };
        let out = crate::pipeline::convert_bytes("notes.docx", &bytes, &opts)
            .expect("pipeline with notes succeeds");
        assert!(
            !out.markdown.contains("reviewer@example.com"),
            "md:\n{}",
            out.markdown
        );
        assert!(
            !out.markdown.contains("owner@example.com"),
            "md:\n{}",
            out.markdown
        );
        assert!(
            out.markdown.contains("[REDACTED:EMAIL]"),
            "md:\n{}",
            out.markdown
        );

        // Keep 模式下隐藏脚注恢复输出并挂上锚点，但 w:del 仍保持剔除
        let keep_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Keep,
            ..ParseContext::default()
        };
        let kept = DocxParser
            .parse_with_context(&bytes, "notes.docx", &Limits::default(), &keep_ctx)
            .expect("docx keep notes parses");
        let kept_rendered = format!("{:?}", kept.blocks);
        assert!(
            kept_rendered.contains("正文引用[^1]以及尾注[^e1]还有空脚注[^2]"),
            "got: {kept_rendered}"
        );
        assert!(kept_rendered.contains("FN_HIDDEN"));
        assert!(kept_rendered.contains("ONLY_HIDDEN_FN"));
        assert!(kept_rendered.contains("CMT_HIDDEN"));
        assert!(!kept_rendered.contains("FN_DEL"));
    }

    #[test]
    fn supports_docx_track_changes_accept_and_markup_modes() {
        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p>
      <w:pPr><w:rPr><w:ins w:id="99" w:author="忽略" w:date="2026-01-01T00:00:00Z"/></w:rPr></w:pPr>
      <w:r><w:t>甲方</w:t></w:r>
      <w:del w:id="1" w:author="法务[A]" w:date="2026-12-29T10:20:30Z">
        <w:r><w:delText>旧条款</w:delText></w:r>
      </w:del>
      <w:ins w:id="2" w:author="法务B" w:date="2026-12-29T11:00:00Z">
        <w:r><w:t>新条款</w:t></w:r>
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>SECRET_VANISH</w:t></w:r>
        <w:hyperlink r:id="rId1"><w:r><w:t>附件</w:t></w:r></w:hyperlink>
      </w:ins>
      <w:moveFrom w:id="3" w:author="审阅人" w:date="2026-12-29T12:00:00Z">
        <w:r><w:delText>移走</w:delText></w:r>
      </w:moveFrom>
      <w:moveTo w:id="4" w:author="审阅人" w:date="2026-12-29T12:05:00Z">
        <w:r><w:t>移来</w:t></w:r>
      </w:moveTo>
    </w:p>
    <w:p>
      <w:r><w:t>联系</w:t></w:r>
      <w:ins w:id="5"><w:r><w:t>ops@example.com,请确认!</w:t></w:r></w:ins>
    </w:p>
  </w:body>
</w:document>"#;
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/doc"/>
</Relationships>"#;
        let bytes = make_zip(&[
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/_rels/document.xml.rels", rels_xml.as_bytes()),
        ]);

        // 1. 默认 Accept 模式保持 Human-View：剔除 del / moveFrom，保留 ins / moveTo，仍隔离 vanish
        let accept_out = crate::pipeline::convert_bytes(
            "track.docx",
            &bytes,
            &crate::pipeline::PipelineOptions::default(),
        )
        .expect("accept mode succeeds");
        assert!(
            accept_out
                .markdown
                .contains("甲方新条款[附件](https://example.org/doc)移来")
        );
        for blocked in ["旧条款", "移走", "SECRET_VANISH", "{++", "{--"] {
            assert!(
                !accept_out.markdown.contains(blocked),
                "leaked {blocked}: {}",
                accept_out.markdown
            );
        }

        // 2. Markup 模式 + 中文排版 + 脱敏：CriticMarkup 完整，vanish 仍隔离，邮箱仍脱敏
        let markup_opts = crate::pipeline::PipelineOptions {
            track_changes: TrackChangesMode::Markup,
            clean_cn: true,
            redact: true,
            ..crate::pipeline::PipelineOptions::default()
        };
        let markup_out = crate::pipeline::convert_bytes("track.docx", &bytes, &markup_opts)
            .expect("markup mode succeeds");
        assert!(
            markup_out
                .markdown
                .contains("{--旧条款--}[法务 A, 2026-12-29]"),
            "md:\n{}",
            markup_out.markdown
        );
        assert!(
            markup_out
                .markdown
                .contains("{++新条款[附件](https://example.org/doc)++}[法务 B, 2026-12-29]"),
            "md:\n{}",
            markup_out.markdown
        );
        assert!(
            markup_out
                .markdown
                .contains("{--移走--}[移出，审阅人，2026-12-29]"),
            "md:\n{}",
            markup_out.markdown
        );
        assert!(
            markup_out
                .markdown
                .contains("{++移来++}[移入，审阅人，2026-12-29]"),
            "md:\n{}",
            markup_out.markdown
        );
        assert!(
            markup_out
                .markdown
                .contains("{++[REDACTED:EMAIL],请确认！++}"),
            "md:\n{}",
            markup_out.markdown
        );
        assert!(!markup_out.markdown.contains("ops@example.com"));
        assert!(!markup_out.markdown.contains("SECRET_VANISH"));
    }
}

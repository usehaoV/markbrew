use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::{
    Block, Document, FormatKind, HiddenAction, HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy,
};
use crate::limits::Limits;
use crate::parser::omml::{OmmlEvent, render_omml_events};
use crate::parser::zip_guard::{
    populate_ooxml_core_meta, preflight_zip_archive, read_zip_entry_string,
};
use crate::text::sanitize_source_name;
use crate::traits::{FormatParser, ParseContext};

/// PowerPoint `.pptx` 离线解析器：按放映顺序提取每页标题、正文、多级列表、表格与演讲者备注至 `Document` IR。
pub struct PptxParser;

impl FormatParser for PptxParser {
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
        preflight_zip_archive(bytes, "ppt/presentation.xml", limits)?;

        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "PPTX",
                detail: format!("压缩结构读取失败：{err}"),
            })?;

        let pres_xml = read_zip_entry_string(&mut archive, "ppt/presentation.xml", limits)?
            .ok_or_else(|| CoreError::ParseError {
                format: "PPTX",
                detail: String::from("缺少 ppt/presentation.xml 演示文稿清单。"),
            })?;
        let pres_rels_xml =
            read_zip_entry_string(&mut archive, "ppt/_rels/presentation.xml.rels", limits)?;
        let slide_size = parse_slide_size(&pres_xml);

        let mut slide_paths = resolve_slide_paths(&pres_xml, pres_rels_xml.as_deref());
        if slide_paths.is_empty() {
            slide_paths = fallback_scan_slide_paths(&archive);
        }

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Pptx, bytes.len());
        populate_ooxml_core_meta(&mut archive, limits, &mut doc.meta);
        if slide_size.is_none() {
            doc.meta.warnings.push(String::from(
                "无法确定幻灯片画布尺寸（p:sldSz），已跳过画布外文本检测。",
            ));
        }
        if slide_paths.is_empty() {
            doc.meta
                .warnings
                .push(String::from("演示文稿中未检测到有效幻灯片页面。"));
            return Ok(doc);
        }

        let isolate_hidden = ctx.hidden_policy != HiddenPolicy::Keep;
        let mut rendered_slides = 0usize;
        let mut isolated_hidden_slides = 0usize;
        let mut excluded_notes_slides = 0usize;
        let mut excluded_notes_chars = 0usize;
        let mut omath_warned_tags = HashSet::new();

        for (idx, slide_path) in slide_paths.iter().enumerate() {
            let slide_num = idx + 1;
            let Some(slide_xml) = read_zip_entry_string(&mut archive, slide_path, limits)? else {
                doc.meta.warnings.push(format!(
                    "第 {slide_num} 页幻灯片（{slide_path}）缺失，已跳过。"
                ));
                continue;
            };

            let slide_hidden = is_slide_hidden(&slide_xml);
            if slide_hidden && isolate_hidden {
                isolated_hidden_slides += 1;
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenSlide,
                    basis: HiddenBasis::SpecRule,
                    action: HiddenAction::Isolated,
                    count: 1,
                    char_count: 0,
                    location: format!("slide {slide_num} ({slide_path})"),
                    preview: None,
                });
                continue;
            }

            let rels_path = slide_rels_path(slide_path);
            let slide_rels = match read_zip_entry_string(&mut archive, &rels_path, limits)? {
                Some(xml) => parse_relationships(&xml),
                None => Vec::new(),
            };

            let mut hyperlink_map = HashMap::new();
            let mut notes_path: Option<String> = None;
            let slide_dir = parent_dir(slide_path);

            for rel in slide_rels {
                if rel.target.starts_with("https://")
                    || rel.target.starts_with("http://")
                    || rel.target.starts_with("mailto:")
                {
                    hyperlink_map.insert(rel.id, rel.target);
                } else if rel.rel_type.contains("notesSlide") || rel.target.contains("notesSlides/")
                {
                    notes_path = Some(resolve_ooxml_path(slide_dir, &rel.target));
                }
            }

            let parsed = parse_slide_xml(
                slide_num,
                &slide_xml,
                &hyperlink_map,
                slide_size,
                limits,
                ctx,
                &mut omath_warned_tags,
                &mut doc.meta.warnings,
                &mut doc.pending_hidden,
            )?;
            let notes_text = match notes_path.as_deref() {
                Some(path) => match read_zip_entry_string(&mut archive, path, limits)? {
                    Some(xml) => parse_notes_xml(&xml)?,
                    None => None,
                },
                None => None,
            };

            if slide_hidden {
                let mut slide_chars = count_blocks_chars(&parsed.blocks);
                if let Some(ref title) = parsed.title {
                    slide_chars = slide_chars.saturating_add(title.chars().count());
                }
                if let Some(ref notes) = notes_text {
                    slide_chars = slide_chars.saturating_add(notes.chars().count());
                }
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenSlide,
                    basis: HiddenBasis::SpecRule,
                    action: HiddenAction::Kept,
                    count: 1,
                    char_count: slide_chars,
                    location: format!("slide {slide_num} ({slide_path})"),
                    preview: None,
                });
            }

            let keep_notes = if ctx.exclude_notes {
                if let Some(ref notes) = notes_text {
                    excluded_notes_slides += 1;
                    excluded_notes_chars = excluded_notes_chars
                        .saturating_add(notes.chars().filter(|c| !c.is_whitespace()).count());
                }
                None
            } else {
                notes_text
            };

            let has_content =
                parsed.title.is_some() || !parsed.blocks.is_empty() || keep_notes.is_some();
            if !has_content {
                continue;
            }

            rendered_slides += 1;
            let section_label = match parsed.title {
                Some(title) => format!("Slide {slide_num}: {title}"),
                None => format!("Slide {slide_num}"),
            };
            doc.blocks.push(Block::SectionBreak {
                label: Some(section_label),
            });
            doc.blocks.extend(parsed.blocks);

            if let Some(notes) = keep_notes {
                doc.blocks.push(Block::Quote(format!("Notes:\n{notes}")));
            }
        }

        if isolated_hidden_slides > 0 {
            doc.meta
                .warnings
                .push(format!("已隔离 {isolated_hidden_slides} 页隐藏幻灯片。"));
        }
        if excluded_notes_slides > 0 {
            doc.meta.warnings.push(format!(
                "已按选项排除 {excluded_notes_slides} 页演讲者备注（约 {excluded_notes_chars} 字符）。"
            ));
        }

        doc.meta.section_count = rendered_slides;
        if rendered_slides == 0 {
            doc.meta
                .warnings
                .push(String::from("所有幻灯片均为空文本内容。"));
        }

        Ok(doc)
    }
}

fn parse_slide_size(pres_xml: &str) -> Option<(i64, i64)> {
    let mut reader = NsReader::from_str(pres_xml);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let Ok((resolved, ev)) = reader.read_resolved_event_into(&mut buf) else {
            break;
        };
        let ns = classify_pptx_ns(&resolved);
        match ev {
            Event::Start(e) | Event::Empty(e)
                if ns == PptxNs::Pml && e.local_name().as_ref() == "sldSz" =>
            {
                let cx = find_xml_attr(&e, "cx")?.trim().parse::<i64>().ok()?;
                let cy = find_xml_attr(&e, "cy")?.trim().parse::<i64>().ok()?;
                if cx > 0 && cy > 0 {
                    return Some((cx, cy));
                }
                return None;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    None
}

fn is_slide_hidden(slide_xml: &str) -> bool {
    let mut reader = NsReader::from_str(slide_xml);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let Ok((resolved, ev)) = reader.read_resolved_event_into(&mut buf) else {
            return false;
        };
        let ns = classify_pptx_ns(&resolved);
        match ev {
            Event::Start(e) | Event::Empty(e)
                if ns == PptxNs::Pml && e.local_name().as_ref() == "sld" =>
            {
                return find_xml_attr(&e, "show").is_some_and(|v| {
                    matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false")
                });
            }
            Event::Start(_) | Event::Empty(_) | Event::Eof => return false,
            _ => {}
        }
    }
}

fn count_blocks_chars(blocks: &[Block]) -> usize {
    let mut total = 0usize;
    for block in blocks {
        match block {
            Block::Heading { text, .. } | Block::Paragraph(text) | Block::Quote(text) => {
                total = total.saturating_add(text.chars().count());
            }
            Block::List { items, .. } => {
                for item in items {
                    total = total.saturating_add(item.chars().count());
                }
            }
            Block::Table { headers, rows } => {
                for h in headers {
                    total = total.saturating_add(h.chars().count());
                }
                for row in rows {
                    for cell in row {
                        total = total.saturating_add(cell.chars().count());
                    }
                }
            }
            Block::CodeBlock { code, .. } => {
                total = total.saturating_add(code.chars().count());
            }
            Block::SectionBreak { .. } | Block::ThematicBreak => {}
        }
    }
    total
}

fn is_attr_hidden_true(e: &quick_xml::events::BytesStart<'_>) -> bool {
    find_xml_attr(e, "hidden")
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true"))
}

fn is_bbox_off_slide(
    off: Option<(i64, i64)>,
    ext: Option<(i64, i64)>,
    slide_w: i64,
    slide_h: i64,
) -> bool {
    let (Some((x, y)), Some((cx, cy))) = (off, ext) else {
        return false;
    };
    if cx < 0 || cy < 0 {
        return false;
    }
    x.saturating_add(cx) <= 0 || y.saturating_add(cy) <= 0 || x >= slide_w || y >= slide_h
}

fn append_pptx_preview(buf: &mut String, text: &str, max_chars: usize) {
    let cur = buf.chars().count();
    if cur >= max_chars {
        return;
    }
    if !buf.is_empty() {
        buf.push(' ');
    }
    let remain = max_chars.saturating_sub(buf.chars().count());
    for ch in text.chars().take(remain) {
        buf.push(ch);
    }
}

struct Relationship {
    id: String,
    rel_type: String,
    target: String,
}

fn parse_relationships(xml: &str) -> Vec<Relationship> {
    let mut rels = Vec::new();
    let mut reader = XmlReader::from_str(xml);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "Relationship" {
                    let id = find_xml_attr(&e, "Id").unwrap_or_default();
                    let rel_type = find_xml_attr(&e, "Type").unwrap_or_default();
                    let target = find_xml_attr(&e, "Target").unwrap_or_default();
                    if !id.is_empty() && !target.is_empty() {
                        rels.push(Relationship {
                            id,
                            rel_type,
                            target,
                        });
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    rels
}

/// 按 `ppt/presentation.xml` 中的 `<p:sldIdLst>` 放映顺序解析幻灯片路径。
fn resolve_slide_paths(pres_xml: &str, pres_rels_xml: Option<&str>) -> Vec<String> {
    let Some(rels_xml) = pres_rels_xml else {
        return Vec::new();
    };
    let rel_map: HashMap<String, String> = parse_relationships(rels_xml)
        .into_iter()
        .map(|r| (r.id, r.target))
        .collect();

    let mut slide_paths = Vec::new();
    let mut reader = XmlReader::from_str(pres_xml);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "sldId"
                    && let Some(rel_id) = find_rel_id_attr(&e)
                    && let Some(target) = rel_map.get(&rel_id)
                {
                    slide_paths.push(resolve_ooxml_path("ppt", target));
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    slide_paths
}

fn fallback_scan_slide_paths(archive: &ZipArchive<Cursor<&[u8]>>) -> Vec<String> {
    let mut slides: Vec<(usize, String)> = Vec::new();
    for name_res in archive.file_names() {
        let Ok(name) = name_res else {
            continue;
        };
        let path = name.as_ref();
        if let Some(rest) = path.strip_prefix("ppt/slides/slide")
            && let Some(num_str) = rest.strip_suffix(".xml")
            && let Ok(num) = num_str.parse::<usize>()
        {
            slides.push((num, path.to_string()));
        }
    }
    slides.sort_by_key(|(num, _)| *num);
    slides.into_iter().map(|(_, path)| path).collect()
}

fn slide_rels_path(slide_path: &str) -> String {
    match slide_path.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{slide_path}.rels"),
    }
}

fn parent_dir(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

/// 纯内存规范化 OOXML 内部相对路径（支持 `../` 与前导 `/`），绝不触碰磁盘路径。
fn resolve_ooxml_path(base_dir: &str, target: &str) -> String {
    let cleaned = target.replace('\\', "/");
    let mut parts: Vec<&str> = if cleaned.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };

    for seg in cleaned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }

    parts.join("/")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceholderKind {
    Title,
    Subtitle,
    Noise,
    Body,
}

#[derive(Default)]
struct SlideParagraph {
    text: String,
    list_level: usize,
    explicit_bullet: Option<bool>, // Some(true)=ordered, Some(false)=unordered, None=plain
    bullet_none: bool,
}

struct ParsedSlide {
    title: Option<String>,
    blocks: Vec<Block>,
}

const MAX_XML_DEPTH: usize = 128;

const PML_NS_TRANSITIONAL: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const PML_NS_STRICT: &str = "http://purl.oclc.org/ooxml/presentationml/main";
const DML_NS_TRANSITIONAL: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const DML_NS_STRICT: &str = "http://purl.oclc.org/ooxml/drawingml/main";
const MATH_NS_TRANSITIONAL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
const MATH_NS_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/math";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PptxNs {
    Pml,
    Dml,
    Math,
    Mc,
    Other,
}

fn classify_pptx_ns(resolved: &ResolveResult<'_>) -> PptxNs {
    match resolved {
        ResolveResult::Bound(ns) => match ns.as_ref() {
            PML_NS_TRANSITIONAL | PML_NS_STRICT => PptxNs::Pml,
            DML_NS_TRANSITIONAL | DML_NS_STRICT => PptxNs::Dml,
            MATH_NS_TRANSITIONAL | MATH_NS_STRICT => PptxNs::Math,
            MC_NS => PptxNs::Mc,
            _ => PptxNs::Other,
        },
        ResolveResult::Unbound | ResolveResult::Unknown(_) => PptxNs::Other,
    }
}

#[derive(Default)]
struct AltContentState {
    choice_saw_omath: bool,
    in_choice: bool,
    in_fallback: bool,
}

fn collect_omml_attrs(e: &quick_xml::events::BytesStart<'_>) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    for attr in e.attributes().flatten() {
        if let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0) {
            attrs.push((attr.key.local_name().as_ref().to_string(), val.into_owned()));
        }
    }
    attrs
}

struct ShapeFrame {
    shape_seq: usize,
    ph_kind: PlaceholderKind,
    in_tx_body: bool,
    in_nv_sp_pr: bool,
    in_sp_pr: bool,
    in_xfrm: bool,
    spec_hidden_shape: bool,
    is_direct_child: bool,
    xfrm_off: Option<(i64, i64)>,
    xfrm_ext: Option<(i64, i64)>,
    tiny_chars: usize,
    tiny_preview: String,
    paras: Vec<SlideParagraph>,
}

#[allow(clippy::too_many_arguments)]
fn parse_slide_xml(
    slide_num: usize,
    xml: &str,
    hyperlink_map: &HashMap<String, String>,
    slide_size: Option<(i64, i64)>,
    limits: &Limits,
    ctx: &ParseContext,
    omath_warned_tags: &mut HashSet<String>,
    warnings: &mut Vec<String>,
    pending_hidden: &mut Vec<HiddenFinding>,
) -> Result<ParsedSlide, CoreError> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut tag_stack: Vec<String> = Vec::new();

    let mut title: Option<String> = None;
    let mut blocks: Vec<Block> = Vec::new();

    let isolate_hidden = ctx.hidden_policy != HiddenPolicy::Keep;
    let strict_isolate = ctx.hidden_policy == HiddenPolicy::Strict;
    let preview_cap = limits.max_hidden_preview_chars.saturating_mul(2).max(256);

    // 形状帧栈（支持组合形状 p:grpSp 内嵌套多个 p:sp 互不覆盖，并传递组级 hidden）
    let mut shape_stack: Vec<ShapeFrame> = Vec::new();
    let mut group_hidden_stack: Vec<bool> = Vec::new();
    let mut in_nv_grp_sp_pr = false;
    let mut shape_seq = 0usize;

    // 表格状态
    let mut in_tbl = false;
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut in_tc = false;
    let mut cell_paras: Vec<String> = Vec::new();
    let mut truncated_rows = false;
    let mut truncated_cols = false;

    // 段落与 Run 状态（形状文本与表格单元格共用）
    let mut cur_para: Option<SlideParagraph> = None;
    let mut in_p_pr = false;
    let mut in_r = false;
    let mut in_r_pr = false;
    let mut in_t = false;
    let mut run_bold = false;
    let mut run_italic = false;
    let mut run_mono = false;
    let mut run_tiny_font = false;
    let mut run_hyperlink: Option<String> = None;
    let mut run_text = String::new();

    // OMML 公式与精简 mc:AlternateContent 分支过滤状态
    let mut omath_depth = 0usize;
    let mut omath_is_para = false;
    let mut omath_events: Vec<OmmlEvent> = Vec::new();
    let mut alt_stack: Vec<AltContentState> = Vec::new();
    let mut skip_fallback_depth = 0usize;

    loop {
        buf.clear();
        let (resolved, ev) =
            reader
                .read_resolved_event_into(&mut buf)
                .map_err(|err| CoreError::ParseError {
                    format: "PPTX",
                    detail: format!("幻灯片 XML 解析失败：{err}"),
                })?;
        let ns = classify_pptx_ns(&resolved);

        match ev {
            Event::Start(e) => {
                if tag_stack.len() >= MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "PPTX",
                        detail: format!("XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
                    });
                }
                tag_stack.push(e.name().as_ref().to_string());
                if skip_fallback_depth > 0 {
                    skip_fallback_depth += 1;
                    continue;
                }
                let local_name = e.local_name();
                let local = local_name.as_ref();
                if omath_depth > 0 {
                    if ns == PptxNs::Math && matches!(local, "oMath" | "oMathPara") {
                        omath_depth += 1;
                    }
                    omath_events.push(OmmlEvent::Start {
                        is_math_ns: ns == PptxNs::Math,
                        local: local.to_string(),
                        attrs: collect_omml_attrs(&e),
                    });
                    continue;
                }
                match (ns, local) {
                    (PptxNs::Mc, "AlternateContent") => {
                        alt_stack.push(AltContentState::default());
                    }
                    (PptxNs::Mc, "Choice") => {
                        if let Some(state) = alt_stack.last_mut()
                            && !state.in_choice
                            && !state.in_fallback
                        {
                            state.in_choice = true;
                        }
                    }
                    (PptxNs::Mc, "Fallback") => {
                        if let Some(state) = alt_stack.last_mut()
                            && !state.in_choice
                            && !state.in_fallback
                        {
                            state.in_fallback = true;
                            if state.choice_saw_omath {
                                skip_fallback_depth = 1;
                            }
                        }
                    }
                    (PptxNs::Math, "oMath" | "oMathPara") => {
                        for state in &mut alt_stack {
                            if state.in_choice {
                                state.choice_saw_omath = true;
                            }
                        }
                        omath_is_para = local == "oMathPara";
                        omath_events.clear();
                        omath_depth = 1;
                        omath_events.push(OmmlEvent::Start {
                            is_math_ns: true,
                            local: local.to_string(),
                            attrs: collect_omml_attrs(&e),
                        });
                    }
                    (PptxNs::Pml, "grpSp") if !in_tbl => {
                        let inherited = group_hidden_stack.last().copied().unwrap_or(false);
                        group_hidden_stack.push(inherited);
                    }
                    (PptxNs::Pml, "nvGrpSpPr") if shape_stack.is_empty() => {
                        in_nv_grp_sp_pr = true;
                    }
                    (PptxNs::Pml, "sp") if !in_tbl => {
                        shape_seq = shape_seq.saturating_add(1);
                        let inherited_hidden = group_hidden_stack.last().copied().unwrap_or(false);
                        let is_direct_child = group_hidden_stack.is_empty();
                        shape_stack.push(ShapeFrame {
                            shape_seq,
                            ph_kind: PlaceholderKind::Body,
                            in_tx_body: false,
                            in_nv_sp_pr: false,
                            in_sp_pr: false,
                            in_xfrm: false,
                            spec_hidden_shape: inherited_hidden,
                            is_direct_child,
                            xfrm_off: None,
                            xfrm_ext: None,
                            tiny_chars: 0,
                            tiny_preview: String::new(),
                            paras: Vec::new(),
                        });
                    }
                    (PptxNs::Pml, "nvSpPr") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_nv_sp_pr = true;
                        }
                    }
                    (PptxNs::Pml, "spPr") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_sp_pr = true;
                        }
                    }
                    (PptxNs::Dml, "xfrm") => {
                        if let Some(frame) = shape_stack.last_mut()
                            && frame.in_sp_pr
                        {
                            frame.in_xfrm = true;
                        }
                    }
                    (PptxNs::Dml, "off") => {
                        if let Some(frame) = shape_stack.last_mut()
                            && frame.in_xfrm
                            && let (Some(x), Some(y)) = (
                                find_xml_attr(&e, "x").and_then(|v| v.parse::<i64>().ok()),
                                find_xml_attr(&e, "y").and_then(|v| v.parse::<i64>().ok()),
                            )
                        {
                            frame.xfrm_off = Some((x, y));
                        }
                    }
                    (PptxNs::Dml, "ext") => {
                        if let Some(frame) = shape_stack.last_mut()
                            && frame.in_xfrm
                            && let (Some(cx), Some(cy)) = (
                                find_xml_attr(&e, "cx").and_then(|v| v.parse::<i64>().ok()),
                                find_xml_attr(&e, "cy").and_then(|v| v.parse::<i64>().ok()),
                            )
                        {
                            frame.xfrm_ext = Some((cx, cy));
                        }
                    }
                    (PptxNs::Pml, "cNvPr") => {
                        if is_attr_hidden_true(&e) {
                            if let Some(frame) = shape_stack.last_mut()
                                && frame.in_nv_sp_pr
                            {
                                frame.spec_hidden_shape = true;
                            } else if in_nv_grp_sp_pr
                                && let Some(flag) = group_hidden_stack.last_mut()
                            {
                                *flag = true;
                            }
                        }
                    }
                    (PptxNs::Pml, "ph") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.ph_kind =
                                classify_placeholder(find_xml_attr(&e, "type").as_deref());
                        }
                    }
                    (PptxNs::Pml, "txBody") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_tx_body = true;
                        }
                    }
                    (PptxNs::Dml, "tbl") => {
                        in_tbl = true;
                        table_rows.clear();
                    }
                    (PptxNs::Dml, "tr") if in_tbl => {
                        cur_row.clear();
                    }
                    (PptxNs::Dml, "tc") if in_tbl => {
                        in_tc = true;
                        cell_paras.clear();
                    }
                    (PptxNs::Dml, "p")
                        if in_tc || shape_stack.last().is_some_and(|f| f.in_tx_body) =>
                    {
                        cur_para = Some(SlideParagraph::default());
                    }
                    (PptxNs::Dml, "pPr") if cur_para.is_some() => {
                        in_p_pr = true;
                        if let Some(lvl_str) = find_xml_attr(&e, "lvl")
                            && let Ok(lvl) = lvl_str.parse::<usize>()
                            && let Some(p) = cur_para.as_mut()
                        {
                            p.list_level = lvl.min(4);
                        }
                    }
                    (PptxNs::Dml, "buNone") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.bullet_none = true;
                        }
                    }
                    (PptxNs::Dml, "buAutoNum") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.explicit_bullet = Some(true);
                        }
                    }
                    (PptxNs::Dml, "buChar") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.explicit_bullet = Some(false);
                        }
                    }
                    (PptxNs::Dml, "r") if cur_para.is_some() => {
                        in_r = true;
                        run_bold = false;
                        run_italic = false;
                        run_mono = false;
                        run_tiny_font = false;
                        run_hyperlink = None;
                        run_text.clear();
                    }
                    (PptxNs::Dml, "rPr") if in_r => {
                        in_r_pr = true;
                        apply_run_pr_attrs(&e, &mut run_bold, &mut run_italic, &mut run_tiny_font);
                    }
                    (PptxNs::Dml, "latin" | "cs") if in_r_pr => {
                        if let Some(face) = find_xml_attr(&e, "typeface")
                            && is_monospace_font(&face)
                        {
                            run_mono = true;
                        }
                    }
                    (PptxNs::Dml, "hlinkClick") if in_r_pr => {
                        if let Some(rel_id) = find_rel_id_attr(&e)
                            && let Some(url) = hyperlink_map.get(&rel_id)
                        {
                            run_hyperlink = Some(url.clone());
                        }
                    }
                    (PptxNs::Dml, "t") if in_r => {
                        in_t = true;
                    }
                    _ => {}
                }
            }
            Event::Empty(e) => {
                if skip_fallback_depth > 0 {
                    continue;
                }
                let local_name = e.local_name();
                let local = local_name.as_ref();
                if omath_depth > 0 {
                    omath_events.push(OmmlEvent::Empty {
                        is_math_ns: ns == PptxNs::Math,
                        local: local.to_string(),
                        attrs: collect_omml_attrs(&e),
                    });
                    continue;
                }
                match (ns, local) {
                    (PptxNs::Dml, "off") => {
                        if let Some(frame) = shape_stack.last_mut()
                            && frame.in_xfrm
                            && let (Some(x), Some(y)) = (
                                find_xml_attr(&e, "x").and_then(|v| v.parse::<i64>().ok()),
                                find_xml_attr(&e, "y").and_then(|v| v.parse::<i64>().ok()),
                            )
                        {
                            frame.xfrm_off = Some((x, y));
                        }
                    }
                    (PptxNs::Dml, "ext") => {
                        if let Some(frame) = shape_stack.last_mut()
                            && frame.in_xfrm
                            && let (Some(cx), Some(cy)) = (
                                find_xml_attr(&e, "cx").and_then(|v| v.parse::<i64>().ok()),
                                find_xml_attr(&e, "cy").and_then(|v| v.parse::<i64>().ok()),
                            )
                        {
                            frame.xfrm_ext = Some((cx, cy));
                        }
                    }
                    (PptxNs::Pml, "cNvPr") => {
                        if is_attr_hidden_true(&e) {
                            if let Some(frame) = shape_stack.last_mut()
                                && frame.in_nv_sp_pr
                            {
                                frame.spec_hidden_shape = true;
                            } else if in_nv_grp_sp_pr
                                && let Some(flag) = group_hidden_stack.last_mut()
                            {
                                *flag = true;
                            }
                        }
                    }
                    (PptxNs::Pml, "ph") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.ph_kind =
                                classify_placeholder(find_xml_attr(&e, "type").as_deref());
                        }
                    }
                    (PptxNs::Dml, "pPr") if cur_para.is_some() => {
                        if let Some(lvl_str) = find_xml_attr(&e, "lvl")
                            && let Ok(lvl) = lvl_str.parse::<usize>()
                            && let Some(p) = cur_para.as_mut()
                        {
                            p.list_level = lvl.min(4);
                        }
                    }
                    (PptxNs::Dml, "buNone") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.bullet_none = true;
                        }
                    }
                    (PptxNs::Dml, "buAutoNum") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.explicit_bullet = Some(true);
                        }
                    }
                    (PptxNs::Dml, "buChar") if in_p_pr => {
                        if let Some(p) = cur_para.as_mut() {
                            p.explicit_bullet = Some(false);
                        }
                    }
                    (PptxNs::Dml, "rPr") if in_r => {
                        apply_run_pr_attrs(&e, &mut run_bold, &mut run_italic, &mut run_tiny_font);
                    }
                    (PptxNs::Dml, "latin" | "cs") if in_r_pr => {
                        if let Some(face) = find_xml_attr(&e, "typeface")
                            && is_monospace_font(&face)
                        {
                            run_mono = true;
                        }
                    }
                    (PptxNs::Dml, "hlinkClick") if in_r_pr => {
                        if let Some(rel_id) = find_rel_id_attr(&e)
                            && let Some(url) = hyperlink_map.get(&rel_id)
                        {
                            run_hyperlink = Some(url.clone());
                        }
                    }
                    (PptxNs::Dml, "br") if cur_para.is_some() => {
                        if in_r {
                            run_text.push('\n');
                        } else if let Some(p) = cur_para.as_mut() {
                            p.text.push('\n');
                        }
                    }
                    (PptxNs::Dml, "tab") if cur_para.is_some() => {
                        if in_r {
                            run_text.push('\t');
                        } else if let Some(p) = cur_para.as_mut() {
                            p.text.push('\t');
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(e) => {
                if skip_fallback_depth > 0 {
                    continue;
                }
                if omath_depth > 0 {
                    let decoded = e.xml_content(XmlVersion::Implicit1_0);
                    omath_events.push(OmmlEvent::Text(decoded.into_owned()));
                } else if in_t {
                    let decoded = e.xml_content(XmlVersion::Implicit1_0);
                    run_text.push_str(&decoded);
                }
            }
            Event::GeneralRef(e) => {
                if skip_fallback_depth > 0 {
                    continue;
                }
                let resolved_ref = if let Ok(Some(ch)) = e.resolve_char_ref() {
                    Some(ch.to_string())
                } else {
                    let name = e.xml_content(XmlVersion::Implicit1_0);
                    quick_xml::escape::resolve_xml_entity(&name).map(str::to_owned)
                };
                if let Some(text) = resolved_ref {
                    if omath_depth > 0 {
                        omath_events.push(OmmlEvent::Text(text));
                    } else if in_t {
                        run_text.push_str(&text);
                    }
                }
            }
            Event::End(e) => {
                let name_buf = e.name();
                let qname = name_buf.as_ref();
                if tag_stack.last().is_some_and(|open| open.as_str() == qname) {
                    tag_stack.pop();
                }
                if skip_fallback_depth > 0 {
                    skip_fallback_depth -= 1;
                    if skip_fallback_depth == 0
                        && let Some(state) = alt_stack.last_mut()
                    {
                        state.in_fallback = false;
                    }
                    continue;
                }
                let local_name = e.local_name();
                let local = local_name.as_ref();
                if omath_depth > 0 {
                    omath_events.push(OmmlEvent::End {
                        is_math_ns: ns == PptxNs::Math,
                        local: local.to_string(),
                    });
                    if ns == PptxNs::Math && matches!(local, "oMath" | "oMathPara") {
                        omath_depth -= 1;
                        if omath_depth == 0 {
                            let events = std::mem::take(&mut omath_events);
                            let display = omath_is_para && !in_tc;
                            if let Some(formula) =
                                render_omml_events(&events, display, omath_warned_tags, warnings)
                                && let Some(p) = cur_para.as_mut()
                            {
                                p.text.push_str(&formula);
                            }
                        }
                    }
                    continue;
                }
                match (ns, local) {
                    (PptxNs::Mc, "Choice") => {
                        if let Some(state) = alt_stack.last_mut() {
                            state.in_choice = false;
                        }
                    }
                    (PptxNs::Mc, "Fallback") => {
                        if let Some(state) = alt_stack.last_mut() {
                            state.in_fallback = false;
                        }
                    }
                    (PptxNs::Mc, "AlternateContent") => {
                        alt_stack.pop();
                    }
                    (PptxNs::Dml, "t") => in_t = false,
                    (PptxNs::Dml, "rPr") => in_r_pr = false,
                    (PptxNs::Dml, "r") if in_r => {
                        in_r = false;
                        let trimmed_run = run_text.trim();
                        let mut skip_run = false;
                        if run_tiny_font && !trimmed_run.is_empty() && !in_tc {
                            if let Some(frame) = shape_stack.last_mut()
                                && !frame.spec_hidden_shape
                            {
                                frame.tiny_chars =
                                    frame.tiny_chars.saturating_add(trimmed_run.chars().count());
                                if ctx.capture_hidden_preview {
                                    append_pptx_preview(
                                        &mut frame.tiny_preview,
                                        trimmed_run,
                                        preview_cap,
                                    );
                                }
                            }
                            if strict_isolate {
                                skip_run = true;
                            }
                        }

                        if !skip_run {
                            let mut styled =
                                format_pptx_run(&run_text, run_bold, run_italic, run_mono);
                            if let Some(url) = run_hyperlink.take() {
                                let label = styled.trim();
                                if !label.is_empty() {
                                    styled = format!("[{label}]({url})");
                                }
                            }
                            if let Some(p) = cur_para.as_mut() {
                                p.text.push_str(&styled);
                            }
                        } else {
                            run_hyperlink = None;
                        }
                        run_text.clear();
                    }
                    (PptxNs::Dml, "pPr") => in_p_pr = false,
                    (PptxNs::Dml, "p") => {
                        if let Some(p) = cur_para.take() {
                            let trimmed = p.text.trim();
                            if !trimmed.is_empty() {
                                if in_tc {
                                    cell_paras.push(trimmed.to_string());
                                } else if let Some(frame) = shape_stack.last_mut()
                                    && frame.in_tx_body
                                {
                                    frame.paras.push(p);
                                }
                            }
                        }
                    }
                    (PptxNs::Dml, "tc") if in_tbl => {
                        in_tc = false;
                        if cur_row.len() < limits.max_table_cols {
                            cur_row.push(cell_paras.join("\n"));
                        } else {
                            truncated_cols = true;
                        }
                        cell_paras.clear();
                    }
                    (PptxNs::Dml, "tr") if in_tbl => {
                        if !cur_row.is_empty() {
                            if table_rows.len() < limits.max_table_rows {
                                table_rows.push(std::mem::take(&mut cur_row));
                            } else {
                                truncated_rows = true;
                                cur_row.clear();
                            }
                        }
                    }
                    (PptxNs::Dml, "tbl") if in_tbl => {
                        in_tbl = false;
                        if !table_rows.is_empty() {
                            let mut iter = table_rows.drain(..);
                            if let Some(headers) = iter.next() {
                                blocks.push(Block::Table {
                                    headers,
                                    rows: iter.collect(),
                                });
                            }
                        }
                    }
                    (PptxNs::Pml, "nvSpPr") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_nv_sp_pr = false;
                        }
                    }
                    (PptxNs::Pml, "spPr") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_sp_pr = false;
                        }
                    }
                    (PptxNs::Dml, "xfrm") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_xfrm = false;
                        }
                    }
                    (PptxNs::Pml, "nvGrpSpPr") if shape_stack.is_empty() => {
                        in_nv_grp_sp_pr = false;
                    }
                    (PptxNs::Pml, "grpSp") if !in_tbl => {
                        group_hidden_stack.pop();
                    }
                    (PptxNs::Pml, "txBody") => {
                        if let Some(frame) = shape_stack.last_mut() {
                            frame.in_tx_body = false;
                        }
                    }
                    (PptxNs::Pml, "sp") if !in_tbl => {
                        if let Some(mut frame) = shape_stack.pop() {
                            let is_off_slide = frame.is_direct_child
                                && !frame.spec_hidden_shape
                                && slide_size.is_some_and(|(sw, sh)| {
                                    is_bbox_off_slide(frame.xfrm_off, frame.xfrm_ext, sw, sh)
                                });
                            let frame_text: String = frame
                                .paras
                                .iter()
                                .map(|p| p.text.trim())
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join(" ");
                            let frame_chars = frame_text.chars().count();

                            if frame.spec_hidden_shape {
                                if frame_chars > 0 {
                                    let preview = if ctx.capture_hidden_preview {
                                        let mut buf = String::new();
                                        append_pptx_preview(&mut buf, &frame_text, preview_cap);
                                        (!buf.is_empty()).then_some(buf)
                                    } else {
                                        None
                                    };
                                    pending_hidden.push(HiddenFinding {
                                        kind: HiddenKind::HiddenShape,
                                        basis: HiddenBasis::SpecRule,
                                        action: if isolate_hidden {
                                            HiddenAction::Isolated
                                        } else {
                                            HiddenAction::Kept
                                        },
                                        count: 1,
                                        char_count: frame_chars,
                                        location: format!(
                                            "slide {slide_num} shape #{}",
                                            frame.shape_seq
                                        ),
                                        preview,
                                    });
                                }
                                if isolate_hidden {
                                    continue;
                                }
                            } else if is_off_slide {
                                if frame_chars > 0 {
                                    let preview = if ctx.capture_hidden_preview {
                                        let mut buf = String::new();
                                        append_pptx_preview(&mut buf, &frame_text, preview_cap);
                                        (!buf.is_empty()).then_some(buf)
                                    } else {
                                        None
                                    };
                                    let action = match ctx.hidden_policy {
                                        HiddenPolicy::Keep => HiddenAction::Kept,
                                        HiddenPolicy::Isolate => HiddenAction::KeptSuspect,
                                        HiddenPolicy::Strict => HiddenAction::Isolated,
                                    };
                                    pending_hidden.push(HiddenFinding {
                                        kind: HiddenKind::OffSlideText,
                                        basis: HiddenBasis::Heuristic,
                                        action,
                                        count: 1,
                                        char_count: frame_chars,
                                        location: format!(
                                            "slide {slide_num} shape #{} (off-slide)",
                                            frame.shape_seq
                                        ),
                                        preview,
                                    });
                                }
                                if strict_isolate {
                                    continue;
                                }
                            } else if frame.tiny_chars > 0 {
                                let action = match ctx.hidden_policy {
                                    HiddenPolicy::Keep => HiddenAction::Kept,
                                    HiddenPolicy::Isolate => HiddenAction::KeptSuspect,
                                    HiddenPolicy::Strict => HiddenAction::Isolated,
                                };
                                pending_hidden.push(HiddenFinding {
                                    kind: HiddenKind::TinyFontText,
                                    basis: HiddenBasis::Heuristic,
                                    action,
                                    count: 1,
                                    char_count: frame.tiny_chars,
                                    location: format!(
                                        "slide {slide_num} shape #{} (tiny-font)",
                                        frame.shape_seq
                                    ),
                                    preview: (ctx.capture_hidden_preview
                                        && !frame.tiny_preview.is_empty())
                                    .then_some(frame.tiny_preview),
                                });
                            }

                            flush_shape_paragraphs(
                                frame.ph_kind,
                                &mut frame.paras,
                                &mut title,
                                &mut blocks,
                            );
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if truncated_rows {
        warnings.push(format!(
            "幻灯片表格超过 {} 行上限，超出部分已自动截断。",
            limits.max_table_rows
        ));
    }
    if truncated_cols {
        warnings.push(format!(
            "幻灯片表格超过 {} 列上限，超出列已自动截断。",
            limits.max_table_cols
        ));
    }

    Ok(ParsedSlide { title, blocks })
}

fn flush_shape_paragraphs(
    ph_kind: PlaceholderKind,
    paras: &mut Vec<SlideParagraph>,
    slide_title: &mut Option<String>,
    blocks: &mut Vec<Block>,
) {
    if paras.is_empty() || ph_kind == PlaceholderKind::Noise {
        paras.clear();
        return;
    }

    match ph_kind {
        PlaceholderKind::Title => {
            let joined = paras
                .drain(..)
                .map(|p| clean_heading_text(&p.text))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.is_empty() {
                if slide_title.is_none() {
                    *slide_title = Some(joined);
                } else {
                    blocks.push(Block::Heading {
                        level: 3,
                        text: joined,
                    });
                }
            }
        }
        PlaceholderKind::Subtitle => {
            let joined = paras
                .drain(..)
                .map(|p| clean_heading_text(&p.text))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !joined.is_empty() {
                blocks.push(Block::Heading {
                    level: 3,
                    text: joined,
                });
            }
        }
        PlaceholderKind::Body => {
            for p in paras.drain(..) {
                let body = p.text.trim();
                if body.is_empty() {
                    continue;
                }
                let list_ordered = if p.bullet_none {
                    None
                } else if let Some(ordered) = p.explicit_bullet {
                    Some(ordered)
                } else if p.list_level > 0 {
                    Some(false)
                } else {
                    None
                };

                if let Some(is_ordered) = list_ordered {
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
                            continue;
                        }
                    }

                    if let Some(Block::List { ordered, items }) = blocks.last_mut()
                        && *ordered == is_ordered
                    {
                        items.push(body.to_string());
                        continue;
                    }

                    blocks.push(Block::List {
                        ordered: is_ordered,
                        items: vec![body.to_string()],
                    });
                } else {
                    blocks.push(Block::Paragraph(body.to_string()));
                }
            }
        }
        PlaceholderKind::Noise => {
            paras.clear();
        }
    }
}

fn parse_notes_xml(xml: &str) -> Result<Option<String>, CoreError> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut in_sp = false;
    let mut is_noise_ph = false;
    let mut in_tx_body = false;
    let mut in_p = false;
    let mut in_t = false;
    let mut cur_para = String::new();
    let mut lines: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "sp" => {
                    in_sp = true;
                    is_noise_ph = false;
                }
                "ph" if in_sp => {
                    if let Some(t) = find_xml_attr(&e, "type") {
                        is_noise_ph =
                            matches!(t.as_str(), "sldImg" | "sldNum" | "dt" | "ftr" | "hdr");
                    }
                }
                "txBody" if in_sp && !is_noise_ph => in_tx_body = true,
                "p" if in_tx_body => {
                    in_p = true;
                    cur_para.clear();
                }
                "t" if in_p => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "ph" if in_sp => {
                    if let Some(t) = find_xml_attr(&e, "type") {
                        is_noise_ph =
                            matches!(t.as_str(), "sldImg" | "sldNum" | "dt" | "ftr" | "hdr");
                    }
                }
                "br" if in_p => cur_para.push('\n'),
                "tab" if in_p => cur_para.push('\t'),
                _ => {}
            },
            Ok(Event::Text(e)) if in_t => {
                let decoded = e.xml_content(XmlVersion::Implicit1_0);
                cur_para.push_str(&decoded);
            }
            Ok(Event::GeneralRef(e)) if in_t => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    cur_para.push(ch);
                } else {
                    let name = e.xml_content(XmlVersion::Implicit1_0);
                    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(&name) {
                        cur_para.push_str(resolved);
                    }
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "p" if in_p => {
                    in_p = false;
                    let trimmed = cur_para.trim();
                    if !trimmed.is_empty() {
                        lines.push(trimmed.to_string());
                    }
                    cur_para.clear();
                }
                "txBody" => in_tx_body = false,
                "sp" => {
                    in_sp = false;
                    in_tx_body = false;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "PPTX",
                    detail: format!("演讲者备注 XML 解析失败：{err}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    if lines.is_empty() {
        Ok(None)
    } else {
        Ok(Some(lines.join("\n")))
    }
}

fn classify_placeholder(ph_type: Option<&str>) -> PlaceholderKind {
    match ph_type {
        Some("title" | "ctrTitle") => PlaceholderKind::Title,
        Some("subTitle") => PlaceholderKind::Subtitle,
        Some("sldNum" | "dt" | "ftr" | "hdr" | "sldImg") => PlaceholderKind::Noise,
        _ => PlaceholderKind::Body,
    }
}

fn apply_run_pr_attrs(
    e: &quick_xml::events::BytesStart<'_>,
    bold: &mut bool,
    italic: &mut bool,
    tiny_font: &mut bool,
) {
    if let Some(b) = find_xml_attr(e, "b") {
        *bold = !matches!(b.to_ascii_lowercase().as_str(), "0" | "false");
    }
    if let Some(i) = find_xml_attr(e, "i") {
        *italic = !matches!(i.to_ascii_lowercase().as_str(), "0" | "false");
    }
    if let Some(sz) = find_xml_attr(e, "sz").and_then(|v| v.trim().parse::<u32>().ok()) {
        *tiny_font = sz < 150;
    }
}

fn clean_heading_text(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**"))
        .unwrap_or(trimmed)
        .trim()
        .to_string()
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

fn format_pptx_run(text: &str, bold: bool, italic: bool, mono: bool) -> String {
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

/// 精确提取 OOXML 关系引用属性（如 `r:id="rId2"`），避免与同元素上的数值 `id="256"` 冲突。
fn find_rel_id_attr(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    let mut fallback = None;
    for attr in e.attributes().flatten() {
        let qname = attr.key.as_ref();
        if qname == "r:id" || qname.ends_with(":id") {
            if let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0) {
                return Some(val.into_owned());
            }
        } else if attr.key.local_name().as_ref() == "id"
            && fallback.is_none()
            && let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0)
        {
            fallback = Some(val.into_owned());
        }
    }
    fallback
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
    fn parses_pptx_respecting_slide_order_tables_lists_links_and_notes() {
        // 刻意让 sldIdLst 先引用 slide2 再引用 slide1，验证按放映顺序解析
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId2"/>
    <p:sldId id="257" r:id="rId1"/>
  </p:sldIdLst>
</p:presentation>"#;

        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;

        let slide2_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>markbrew 架构概览</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="subTitle"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>纯 Rust 零依赖文档萃取</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>1</a:t></a:r></a:p></p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;

        let slide1_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>核心指标 &amp; 能力</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
      <p:txBody>
        <a:p>
          <a:pPr lvl="0"><a:buChar char="•"/></a:pPr>
          <a:r><a:rPr b="1"/><a:t>零 Python 依赖</a:t></a:r>
          <a:r><a:t>：访问 </a:t></a:r>
          <a:r><a:rPr><a:hlinkClick r:id="rIdLink"/></a:rPr><a:t>文档站</a:t></a:r>
        </a:p>
        <a:p>
          <a:pPr lvl="1"><a:buChar char="•"/></a:pPr>
          <a:r><a:t>单二进制分发</a:t></a:r>
        </a:p>
      </p:txBody>
    </p:sp>
    <p:graphicFrame><a:graphic><a:graphicData>
      <a:tbl>
        <a:tr>
          <a:tc><a:txBody><a:p><a:r><a:t>版本</a:t></a:r></a:p></a:txBody></a:tc>
          <a:tc><a:txBody><a:p><a:r><a:t>体积</a:t></a:r></a:p></a:txBody></a:tc>
        </a:tr>
        <a:tr>
          <a:tc><a:txBody><a:p><a:r><a:t>Slim</a:t></a:r></a:p></a:txBody></a:tc>
          <a:tc><a:txBody><a:p><a:r><a:t>2.4 MiB</a:t></a:r></a:p></a:txBody></a:tc>
        </a:tr>
      </a:tbl>
    </a:graphicData></a:graphic></p:graphicFrame>
  </p:spTree></p:cSld>
</p:sld>"#;

        let slide1_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/>
  <Relationship Id="rIdNotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;

        let notes1_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
         xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>2</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>现场演示冷启动速度对比</a:t></a:r></a:p></p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:notes>"#;

        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1_xml.as_bytes()),
            ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
            ("ppt/slides/slide2.xml", slide2_xml.as_bytes()),
            ("ppt/notesSlides/notesSlide1.xml", notes1_xml.as_bytes()),
        ]);

        let doc = PptxParser
            .parse(&bytes, "deck.pptx", &Limits::default())
            .expect("pptx parses");

        assert_eq!(doc.meta.format, FormatKind::Pptx);
        assert_eq!(doc.meta.section_count, 2);
        assert_eq!(
            doc.blocks[0],
            Block::SectionBreak {
                label: Some(String::from("Slide 1: markbrew 架构概览")),
            }
        );
        assert_eq!(
            doc.blocks[1],
            Block::Heading {
                level: 3,
                text: String::from("纯 Rust 零依赖文档萃取"),
            }
        );
        assert_eq!(
            doc.blocks[2],
            Block::SectionBreak {
                label: Some(String::from("Slide 2: 核心指标 & 能力")),
            }
        );
        assert_eq!(
            doc.blocks[3],
            Block::List {
                ordered: false,
                items: vec![String::from(
                    "**零 Python 依赖**：访问 [文档站](https://example.com)\n  - 单二进制分发"
                )],
            }
        );
        assert_eq!(
            doc.blocks[4],
            Block::Table {
                headers: vec![String::from("版本"), String::from("体积")],
                rows: vec![vec![String::from("Slim"), String::from("2.4 MiB")]],
            }
        );
        assert_eq!(
            doc.blocks[5],
            Block::Quote(String::from("Notes:\n现场演示冷启动速度对比"))
        );
    }

    #[test]
    fn blocks_pptx_zip_bomb() {
        let limits = Limits {
            max_zip_single_entry_bytes: 512 * 1024,
            max_zip_total_uncompressed_bytes: 1024 * 1024,
            ..Limits::default()
        };
        let payload = vec![b'B'; 512 * 1024 + 512];
        let bomb = make_zip(&[
            ("ppt/presentation.xml", b"<p:presentation/>"),
            ("ppt/slides/slide1.xml", &payload),
        ]);
        let err = PptxParser
            .parse(&bomb, "bomb.pptx", &limits)
            .expect_err("zip bomb should be blocked");
        assert!(matches!(err, CoreError::SecurityLimitExceeded(_)));
    }

    #[test]
    fn group_shape_preserves_nested_shapes_without_overwrite() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let slide1_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:grpSp>
      <p:sp><p:txBody><a:p><a:r><a:t>Shape A</a:t></a:r></a:p></p:txBody></p:sp>
      <p:sp><p:txBody><a:p><a:r><a:t>Shape B</a:t></a:r></a:p></p:txBody></p:sp>
      <p:grpSp>
        <p:sp><p:txBody><a:p><a:r><a:t>Nested Shape C</a:t></a:r></a:p></p:txBody></p:sp>
      </p:grpSp>
    </p:grpSp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1_xml.as_bytes()),
        ]);
        let doc = PptxParser
            .parse(&bytes, "group.pptx", &Limits::default())
            .expect("pptx parses");
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("Shape A")))
        );
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("Shape B")))
        );
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("Nested Shape C")))
        );
    }

    #[test]
    fn parses_strict_ooxml_namespace_pptx() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://purl.oclc.org/ooxml/presentationml/main"
                xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let slide1_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://purl.oclc.org/ooxml/presentationml/main"
       xmlns:a="http://purl.oclc.org/ooxml/drawingml/main">
  <p:cSld><p:spTree>
    <p:sp><p:txBody><a:p><a:r><a:t>Strict Slide Text</a:t></a:r></a:p></p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1_xml.as_bytes()),
        ]);
        let doc = PptxParser
            .parse(&bytes, "strict.pptx", &Limits::default())
            .expect("strict pptx parses");
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("Strict Slide Text")))
        );
    }

    #[test]
    fn rejects_excessive_xml_depth_in_pptx() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let mut slide = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree>"#,
        );
        for _ in 0..130 {
            slide.push_str("<p:grpSp>");
        }
        slide.push_str("<p:sp><p:txBody><a:p><a:r><a:t>deep</a:t></a:r></a:p></p:txBody></p:sp>");
        for _ in 0..130 {
            slide.push_str("</p:grpSp>");
        }
        slide.push_str("</p:spTree></p:cSld></p:sld>");

        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide.as_bytes()),
        ]);
        let err = PptxParser
            .parse(&bytes, "deep.pptx", &Limits::default())
            .expect_err("deep pptx must fail");
        match err {
            CoreError::ParseError { format, detail } => {
                assert_eq!(format, "PPTX");
                assert!(detail.contains("128"), "unexpected detail: {detail}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn isolates_hidden_slide_hidden_shape_and_hidden_group_preserving_numbers() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
    <p:sldId id="258" r:id="rId3"/>
  </p:sldIdLst>
  <p:sldSz cx="9144000" cy="6858000"/>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide3.xml"/>
</Relationships>"#;
        let slide1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp><p:txBody><a:p><a:r><a:t>SLIDE1_OK</a:t></a:r></a:p></p:txBody></p:sp>
    <p:sp>
      <p:nvSpPr><p:cNvPr id="2" name="h" hidden="1"/></p:nvSpPr>
      <p:txBody><a:p><a:r><a:t>HID_SHAPE</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:grpSp>
      <p:nvGrpSpPr><p:cNvPr id="3" name="g" hidden="true"/></p:nvGrpSpPr>
      <p:sp><p:txBody><a:p><a:r><a:t>HID_GROUP_CHILD</a:t></a:r></a:p></p:txBody></p:sp>
    </p:grpSp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let slide2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" show="0">
  <p:cSld><p:spTree>
    <p:sp><p:txBody><a:p><a:r><a:t>HID_SLIDE_BODY</a:t></a:r></a:p></p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let slide2_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide2.xml"/>
</Relationships>"#;
        let notes2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
         xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>HID_SLIDE_NOTE</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#;
        let slide3 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp><p:txBody><a:p><a:r><a:t>SLIDE3_OK</a:t></a:r></a:p></p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;

        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
            ("ppt/slides/slide2.xml", slide2.as_bytes()),
            ("ppt/slides/_rels/slide2.xml.rels", slide2_rels.as_bytes()),
            ("ppt/notesSlides/notesSlide2.xml", notes2.as_bytes()),
            ("ppt/slides/slide3.xml", slide3.as_bytes()),
        ]);

        let doc = PptxParser
            .parse_with_context(
                &bytes,
                "deck.pptx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("pptx isolate");
        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("SLIDE1_OK"));
        assert!(rendered.contains("Slide 3"));
        assert!(!rendered.contains("Slide 2"));
        assert!(rendered.contains("SLIDE3_OK"));
        for secret in [
            "HID_SHAPE",
            "HID_GROUP_CHILD",
            "HID_SLIDE_BODY",
            "HID_SLIDE_NOTE",
        ] {
            assert!(!rendered.contains(secret), "leaked {secret}");
        }
        assert_eq!(doc.meta.section_count, 2);
        assert_eq!(doc.pending_hidden.len(), 3);
        assert!(
            doc.pending_hidden.iter().all(|f| {
                f.basis == HiddenBasis::SpecRule && f.action == HiddenAction::Isolated
            })
        );
        assert!(doc.meta.warnings.iter().any(|w| w.contains("隐藏幻灯片")));
    }

    #[test]
    fn pptx_heuristics_and_exclude_notes() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
  <p:sldSz cx="9144000" cy="6858000"/>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let slide1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree>
    <p:sp>
      <p:spPr><a:xfrm><a:off x="-5000000" y="100"/><a:ext cx="1000000" cy="500000"/></a:xfrm></p:spPr>
      <p:txBody><a:p><a:r><a:t>OFF_SLIDE_TXT</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:spPr><a:xfrm><a:off x="-100000" y="100"/><a:ext cx="1000000" cy="500000"/></a:xfrm></p:spPr>
      <p:txBody><a:p><a:r><a:t>PARTIAL_BLEED_OK</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:txBody><a:p><a:r><a:rPr sz="100"/><a:t>TINY_SLIDE_TXT</a:t></a:r></a:p></p:txBody>
    </p:sp>
    <p:sp>
      <p:txBody><a:p><a:r><a:rPr><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:rPr><a:t>WHITE_DARK_CARD_OK</a:t></a:r></a:p></p:txBody>
    </p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let slide1_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;
        let notes1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
         xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>SPEAKER_NOTE</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#;

        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
            ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
            ("ppt/notesSlides/notesSlide1.xml", notes1.as_bytes()),
        ]);

        let iso_ctx = ParseContext {
            exclude_notes: true,
            ..ParseContext::default()
        };
        let iso = PptxParser
            .parse_with_context(&bytes, "heur.pptx", &Limits::default(), &iso_ctx)
            .expect("pptx iso");
        let iso_rendered = format!("{:?}", iso.blocks);
        assert!(iso_rendered.contains("PARTIAL_BLEED_OK"));
        assert!(iso_rendered.contains("WHITE_DARK_CARD_OK"));
        assert!(iso_rendered.contains("OFF_SLIDE_TXT"));
        assert!(iso_rendered.contains("TINY_SLIDE_TXT"));
        assert!(!iso_rendered.contains("SPEAKER_NOTE"));
        assert!(iso.meta.warnings.iter().any(|w| w.contains("演讲者备注")));
        assert_eq!(iso.pending_hidden.len(), 2);
        assert!(iso.pending_hidden.iter().all(|f| {
            f.basis == HiddenBasis::Heuristic && f.action == HiddenAction::KeptSuspect
        }));

        let strict_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Strict,
            ..ParseContext::default()
        };
        let strict = PptxParser
            .parse_with_context(&bytes, "heur.pptx", &Limits::default(), &strict_ctx)
            .expect("pptx strict");
        let strict_rendered = format!("{:?}", strict.blocks);
        assert!(strict_rendered.contains("PARTIAL_BLEED_OK"));
        assert!(strict_rendered.contains("WHITE_DARK_CARD_OK"));
        assert!(strict_rendered.contains("SPEAKER_NOTE"));
        assert!(!strict_rendered.contains("OFF_SLIDE_TXT"));
        assert!(!strict_rendered.contains("TINY_SLIDE_TXT"));
    }

    #[test]
    fn pptx_omml_converts_inline_display_table_and_dedupes_unknown_warnings() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
  </p:sldIdLst>
  <p:sldSz cx="9144000" cy="6858000"/>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
        let slide1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <p:cSld><p:spTree>
    <p:sp><p:txBody>
      <a:p>
        <a:r><a:t>设</a:t></a:r>
        <a14:m><m:oMath>
          <m:sSup><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sup><m:r><m:t>2</m:t></m:r></m:sup></m:sSup>
          <m:r><m:t>+1</m:t></m:r>
        </m:oMath></a14:m>
        <a:r><a:t>为正。</a:t></a:r>
      </a:p>
      <a:p>
        <a14:m><m:oMathPara><m:oMath>
          <m:f><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>
        </m:oMath></m:oMathPara></a14:m>
      </a:p>
      <a:p>
        <a14:m><m:oMath><m:weirdOp><m:r><m:t>alpha&amp;beta</m:t></m:r></m:weirdOp></m:oMath></a14:m>
      </a:p>
    </p:txBody></p:sp>
    <p:graphicFrame><a:graphic><a:graphicData>
      <a:tbl>
        <a:tr><a:tc><a:txBody><a:p><a:r><a:t>公式</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
        <a:tr><a:tc><a:txBody><a:p>
          <a14:m><m:oMathPara><m:oMath>
            <m:sSub><m:e><m:r><m:t>x</m:t></m:r></m:e><m:sub><m:r><m:t>1</m:t></m:r></m:sub></m:sSub>
          </m:oMath></m:oMathPara></a14:m>
        </a:p></a:txBody></a:tc></a:tr>
      </a:tbl>
    </a:graphicData></a:graphic></p:graphicFrame>
  </p:spTree></p:cSld>
</p:sld>"#;
        let slide2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <p:cSld><p:spTree>
    <p:sp><p:txBody>
      <a:p>
        <a14:m><m:oMath><m:weirdOp><m:r><m:t>second</m:t></m:r></m:weirdOp></m:oMath></a14:m>
      </a:p>
    </p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
            ("ppt/slides/slide2.xml", slide2.as_bytes()),
        ]);

        let doc = PptxParser
            .parse(&bytes, "math.pptx", &Limits::default())
            .expect("pptx math parses");
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("设$x^2+1$为正。")))
        );
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from(r"$$\frac{a}{b}$$")))
        );
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("$alpha&beta$")))
        );
        assert!(
            doc.blocks
                .contains(&Block::Paragraph(String::from("$second$")))
        );
        assert!(doc.blocks.contains(&Block::Table {
            headers: vec![String::from("公式")],
            rows: vec![vec![String::from("$x_1$")]],
        }));
        let weird_warnings: Vec<_> = doc
            .meta
            .warnings
            .iter()
            .filter(|w| w.contains("weirdOp"))
            .collect();
        assert_eq!(weird_warnings.len(), 1, "warnings: {:?}", doc.meta.warnings);

        let (formatted, _) = crate::transform::cn_format::format_chinese_text(
            "设$x^2+1$为正。",
            crate::transform::cn_format::CnFormatOptions::default(),
        );
        assert!(formatted.contains("$x^2+1$"), "formatted: {formatted}");
    }

    #[test]
    fn pptx_mc_alternate_content_skips_fallback_when_choice_has_omath() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
  <p:sldSz cx="9144000" cy="6858000"/>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let slide1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <p:cSld><p:spTree>
    <p:sp><p:txBody>
      <mc:AlternateContent>
        <mc:Choice Requires="a14">
          <a:p><a14:m><m:oMathPara><m:oMath><m:r><m:t>E=mc^2</m:t></m:r></m:oMath></m:oMathPara></a14:m></a:p>
        </mc:Choice>
        <mc:Fallback>
          <a:p><a:r><a:t>FALLBACK_DUP_TEXT</a:t></a:r></a:p>
        </mc:Fallback>
      </mc:AlternateContent>
      <mc:AlternateContent>
        <mc:Choice Requires="x">
          <a:p><a:r><a:t>NON_MATH_CHOICE</a:t></a:r></a:p>
        </mc:Choice>
        <mc:Fallback>
          <a:p><a:r><a:t>NON_MATH_FALLBACK</a:t></a:r></a:p>
        </mc:Fallback>
      </mc:AlternateContent>
    </p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
        ]);

        let doc = PptxParser
            .parse(&bytes, "alt.pptx", &Limits::default())
            .expect("pptx alt parses");
        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("$$E=mc^2$$"), "blocks: {rendered}");
        assert!(
            !rendered.contains("FALLBACK_DUP_TEXT"),
            "fallback should be skipped: {rendered}"
        );
        assert!(rendered.contains("NON_MATH_CHOICE"), "blocks: {rendered}");
        assert!(
            rendered.contains("NON_MATH_FALLBACK"),
            "non-math fallback preserved: {rendered}"
        );
    }

    #[test]
    fn pptx_omml_in_hidden_shape_is_isolated() {
        let pres_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst>
  <p:sldSz cx="9144000" cy="6858000"/>
</p:presentation>"#;
        let pres_rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
        let slide1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
       xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <p:cSld><p:spTree>
    <p:sp>
      <p:nvSpPr><p:cNvPr id="2" name="secret" hidden="1"/></p:nvSpPr>
      <p:txBody><a:p><a14:m><m:oMath><m:r><m:t>SECRET_MATH</m:t></m:r></m:oMath></a14:m></a:p></p:txBody>
    </p:sp>
    <p:sp><p:txBody><a:p><a:r><a:t>VISIBLE</a:t></a:r></a:p></p:txBody></p:sp>
  </p:spTree></p:cSld>
</p:sld>"#;
        let bytes = make_zip(&[
            ("ppt/presentation.xml", pres_xml.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
            ("ppt/slides/slide1.xml", slide1.as_bytes()),
        ]);

        let doc = PptxParser
            .parse_with_context(
                &bytes,
                "hidmath.pptx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("pptx hidden math parses");
        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("VISIBLE"));
        assert!(!rendered.contains("SECRET_MATH"));
        assert_eq!(doc.pending_hidden.len(), 1);
        assert_eq!(doc.pending_hidden[0].action, HiddenAction::Isolated);
    }
}

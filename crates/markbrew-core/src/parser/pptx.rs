use std::collections::HashMap;
use std::io::Cursor;

use quick_xml::events::Event;
use quick_xml::{Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::zip_guard::{
    populate_ooxml_core_meta, preflight_zip_archive, read_zip_entry_string,
};
use crate::text::sanitize_source_name;
use crate::traits::FormatParser;

/// PowerPoint `.pptx` 离线解析器：按放映顺序提取每页标题、正文、多级列表、表格与演讲者备注至 `Document` IR。
pub struct PptxParser;

impl FormatParser for PptxParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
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

        let mut slide_paths = resolve_slide_paths(&pres_xml, pres_rels_xml.as_deref());
        if slide_paths.is_empty() {
            slide_paths = fallback_scan_slide_paths(&archive);
        }

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Pptx, bytes.len());
        populate_ooxml_core_meta(&mut archive, limits, &mut doc.meta);
        if slide_paths.is_empty() {
            doc.meta
                .warnings
                .push(String::from("演示文稿中未检测到有效幻灯片页面。"));
            return Ok(doc);
        }

        let mut rendered_slides = 0usize;
        for (idx, slide_path) in slide_paths.iter().enumerate() {
            let slide_num = idx + 1;
            let Some(slide_xml) = read_zip_entry_string(&mut archive, slide_path, limits)? else {
                doc.meta.warnings.push(format!(
                    "第 {slide_num} 页幻灯片（{slide_path}）缺失，已跳过。"
                ));
                continue;
            };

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

            let parsed =
                parse_slide_xml(&slide_xml, &hyperlink_map, limits, &mut doc.meta.warnings)?;
            let notes_text = match notes_path.as_deref() {
                Some(path) => match read_zip_entry_string(&mut archive, path, limits)? {
                    Some(xml) => parse_notes_xml(&xml)?,
                    None => None,
                },
                None => None,
            };

            let has_content =
                parsed.title.is_some() || !parsed.blocks.is_empty() || notes_text.is_some();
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

            if let Some(notes) = notes_text {
                doc.blocks.push(Block::Quote(format!("Notes:\n{notes}")));
            }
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

fn parse_slide_xml(
    xml: &str,
    hyperlink_map: &HashMap<String, String>,
    limits: &Limits,
    warnings: &mut Vec<String>,
) -> Result<ParsedSlide, CoreError> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut title: Option<String> = None;
    let mut blocks: Vec<Block> = Vec::new();

    // 形状状态
    let mut in_sp = false;
    let mut ph_kind = PlaceholderKind::Body;
    let mut in_tx_body = false;
    let mut shape_paras: Vec<SlideParagraph> = Vec::new();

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
    let mut run_hyperlink: Option<String> = None;
    let mut run_text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "sp" if !in_tbl => {
                    in_sp = true;
                    ph_kind = PlaceholderKind::Body;
                    shape_paras.clear();
                }
                "ph" if in_sp => {
                    ph_kind = classify_placeholder(find_xml_attr(&e, "type").as_deref());
                }
                "txBody" if in_sp => {
                    in_tx_body = true;
                }
                "tbl" => {
                    in_tbl = true;
                    table_rows.clear();
                }
                "tr" if in_tbl => {
                    cur_row.clear();
                }
                "tc" if in_tbl => {
                    in_tc = true;
                    cell_paras.clear();
                }
                "p" if in_tx_body || in_tc => {
                    cur_para = Some(SlideParagraph::default());
                }
                "pPr" if cur_para.is_some() => {
                    in_p_pr = true;
                    if let Some(lvl_str) = find_xml_attr(&e, "lvl")
                        && let Ok(lvl) = lvl_str.parse::<usize>()
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.list_level = lvl.min(4);
                    }
                }
                "buNone" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.bullet_none = true;
                    }
                }
                "buAutoNum" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.explicit_bullet = Some(true);
                    }
                }
                "buChar" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.explicit_bullet = Some(false);
                    }
                }
                "r" if cur_para.is_some() => {
                    in_r = true;
                    run_bold = false;
                    run_italic = false;
                    run_mono = false;
                    run_hyperlink = None;
                    run_text.clear();
                }
                "rPr" if in_r => {
                    in_r_pr = true;
                    apply_run_pr_attrs(&e, &mut run_bold, &mut run_italic);
                }
                "latin" | "cs" if in_r_pr => {
                    if let Some(face) = find_xml_attr(&e, "typeface")
                        && is_monospace_font(&face)
                    {
                        run_mono = true;
                    }
                }
                "hlinkClick" if in_r_pr => {
                    if let Some(rel_id) = find_rel_id_attr(&e)
                        && let Some(url) = hyperlink_map.get(&rel_id)
                    {
                        run_hyperlink = Some(url.clone());
                    }
                }
                "t" if in_r => {
                    in_t = true;
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "ph" if in_sp => {
                    ph_kind = classify_placeholder(find_xml_attr(&e, "type").as_deref());
                }
                "pPr" if cur_para.is_some() => {
                    if let Some(lvl_str) = find_xml_attr(&e, "lvl")
                        && let Ok(lvl) = lvl_str.parse::<usize>()
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.list_level = lvl.min(4);
                    }
                }
                "buNone" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.bullet_none = true;
                    }
                }
                "buAutoNum" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.explicit_bullet = Some(true);
                    }
                }
                "buChar" if in_p_pr => {
                    if let Some(p) = cur_para.as_mut() {
                        p.explicit_bullet = Some(false);
                    }
                }
                "rPr" if in_r => {
                    apply_run_pr_attrs(&e, &mut run_bold, &mut run_italic);
                }
                "latin" | "cs" if in_r_pr => {
                    if let Some(face) = find_xml_attr(&e, "typeface")
                        && is_monospace_font(&face)
                    {
                        run_mono = true;
                    }
                }
                "hlinkClick" if in_r_pr => {
                    if let Some(rel_id) = find_rel_id_attr(&e)
                        && let Some(url) = hyperlink_map.get(&rel_id)
                    {
                        run_hyperlink = Some(url.clone());
                    }
                }
                "br" if cur_para.is_some() => {
                    if in_r {
                        run_text.push('\n');
                    } else if let Some(p) = cur_para.as_mut() {
                        p.text.push('\n');
                    }
                }
                "tab" if cur_para.is_some() => {
                    if in_r {
                        run_text.push('\t');
                    } else if let Some(p) = cur_para.as_mut() {
                        p.text.push('\t');
                    }
                }
                _ => {}
            },
            Ok(Event::Text(e)) if in_t => {
                let decoded = e.xml_content(XmlVersion::Implicit1_0);
                run_text.push_str(&decoded);
            }
            Ok(Event::GeneralRef(e)) if in_t => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    run_text.push(ch);
                } else {
                    let name = e.xml_content(XmlVersion::Implicit1_0);
                    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(&name) {
                        run_text.push_str(resolved);
                    }
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "rPr" => in_r_pr = false,
                "r" if in_r => {
                    in_r = false;
                    let mut styled = format_pptx_run(&run_text, run_bold, run_italic, run_mono);
                    if let Some(url) = run_hyperlink.take() {
                        let label = styled.trim();
                        if !label.is_empty() {
                            styled = format!("[{label}]({url})");
                        }
                    }
                    if let Some(p) = cur_para.as_mut() {
                        p.text.push_str(&styled);
                    }
                    run_text.clear();
                }
                "pPr" => in_p_pr = false,
                "p" => {
                    if let Some(p) = cur_para.take() {
                        let trimmed = p.text.trim();
                        if !trimmed.is_empty() {
                            if in_tc {
                                cell_paras.push(trimmed.to_string());
                            } else if in_tx_body {
                                shape_paras.push(p);
                            }
                        }
                    }
                }
                "tc" if in_tbl => {
                    in_tc = false;
                    if cur_row.len() < limits.max_table_cols {
                        cur_row.push(cell_paras.join("\n"));
                    } else {
                        truncated_cols = true;
                    }
                    cell_paras.clear();
                }
                "tr" if in_tbl => {
                    if !cur_row.is_empty() {
                        if table_rows.len() < limits.max_table_rows {
                            table_rows.push(std::mem::take(&mut cur_row));
                        } else {
                            truncated_rows = true;
                            cur_row.clear();
                        }
                    }
                }
                "tbl" if in_tbl => {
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
                "txBody" => in_tx_body = false,
                "sp" if in_sp => {
                    in_sp = false;
                    in_tx_body = false;
                    flush_shape_paragraphs(ph_kind, &mut shape_paras, &mut title, &mut blocks);
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "PPTX",
                    detail: format!("幻灯片 XML 解析失败：{err}"),
                });
            }
            _ => {}
        }
        buf.clear();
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

fn apply_run_pr_attrs(e: &quick_xml::events::BytesStart<'_>, bold: &mut bool, italic: &mut bool) {
    if let Some(b) = find_xml_attr(e, "b") {
        *bold = !matches!(b.to_ascii_lowercase().as_str(), "0" | "false");
    }
    if let Some(i) = find_xml_attr(e, "i") {
        *italic = !matches!(i.to_ascii_lowercase().as_str(), "0" | "false");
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
}

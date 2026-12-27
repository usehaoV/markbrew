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

/// Word `.docx` 离线解析器：提取标题、行内格式、关系表超链接、有序／无序列表与表格至 `Document` IR。
pub struct DocxParser;

impl FormatParser for DocxParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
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
        parse_docx_document_xml(&doc_xml, &rels_map, &ordered_nums, limits, &mut doc)?;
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

fn parse_docx_document_xml(
    xml: &str,
    rels_map: &HashMap<String, String>,
    ordered_nums: &HashMap<String, bool>,
    limits: &Limits,
    doc: &mut Document,
) -> Result<(), CoreError> {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut cur_para: Option<DocxParagraph> = None;
    let mut in_p_pr = false;
    let mut in_num_pr = false;
    let mut in_r = false;
    let mut in_r_pr = false;
    let mut in_t = false;
    let mut run_bold = false;
    let mut run_italic = false;
    let mut run_mono = false;
    let mut run_text = String::new();

    let mut active_hyperlink_url: Option<String> = None;
    let mut hyperlink_text = String::new();

    let mut table_depth = 0usize;
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell_paras: Vec<String> = Vec::new();
    let mut in_tc = false;
    let mut truncated_table_rows = false;
    let mut truncated_table_cols = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "tbl" => {
                    table_depth += 1;
                    if table_depth == 1 {
                        table_rows.clear();
                    }
                }
                "tr" if table_depth == 1 => cur_row.clear(),
                "tc" if table_depth == 1 => {
                    in_tc = true;
                    cur_cell_paras.clear();
                }
                "p" => cur_para = Some(DocxParagraph::default()),
                "pPr" if cur_para.is_some() => in_p_pr = true,
                "numPr" if in_p_pr => {
                    in_num_pr = true;
                    if let Some(p) = cur_para.as_mut() {
                        p.is_list_item = true;
                    }
                }
                "hyperlink" if cur_para.is_some() => {
                    let rel_id = find_xml_attr(&e, "id");
                    active_hyperlink_url = rel_id.and_then(|id| rels_map.get(&id).cloned());
                    hyperlink_text.clear();
                }
                "r" if cur_para.is_some() => {
                    in_r = true;
                    run_bold = false;
                    run_italic = false;
                    run_mono = false;
                    run_text.clear();
                }
                "rPr" if in_r => in_r_pr = true,
                "t" if in_r => in_t = true,
                "b" if in_r_pr => run_bold = is_truthy_word_flag(find_xml_attr(&e, "val")),
                "i" if in_r_pr => run_italic = is_truthy_word_flag(find_xml_attr(&e, "val")),
                "pStyle" if in_p_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Some(level) = parse_heading_style(&val)
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.heading_level = Some(level);
                    }
                }
                "outlineLvl" if in_p_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Ok(lvl) = val.parse::<u8>()
                        && lvl < 6
                        && let Some(p) = cur_para.as_mut()
                        && p.heading_level.is_none()
                    {
                        p.heading_level = Some(lvl + 1);
                    }
                }
                "ilvl" if in_num_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Ok(lvl) = val.parse::<usize>()
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.list_level = lvl.min(4);
                    }
                }
                "numId" if in_num_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Some(p) = cur_para.as_mut()
                    {
                        if val == "0" {
                            p.is_list_item = false;
                        } else {
                            p.list_num_id = Some(val);
                        }
                    }
                }
                "rFonts" if in_r_pr => {
                    if let Some(font) =
                        find_xml_attr(&e, "ascii").or_else(|| find_xml_attr(&e, "hAnsi"))
                        && is_monospace_font(&font)
                    {
                        run_mono = true;
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "pStyle" if in_p_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Some(level) = parse_heading_style(&val)
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.heading_level = Some(level);
                    }
                }
                "outlineLvl" if in_p_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Ok(lvl) = val.parse::<u8>()
                        && lvl < 6
                        && let Some(p) = cur_para.as_mut()
                        && p.heading_level.is_none()
                    {
                        p.heading_level = Some(lvl + 1);
                    }
                }
                "ilvl" if in_num_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Ok(lvl) = val.parse::<usize>()
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.list_level = lvl.min(4);
                    }
                }
                "numId" if in_num_pr => {
                    if let Some(val) = find_xml_attr(&e, "val")
                        && let Some(p) = cur_para.as_mut()
                    {
                        if val == "0" {
                            p.is_list_item = false;
                        } else {
                            p.list_num_id = Some(val);
                        }
                    }
                }
                "b" if in_r_pr => run_bold = is_truthy_word_flag(find_xml_attr(&e, "val")),
                "i" if in_r_pr => run_italic = is_truthy_word_flag(find_xml_attr(&e, "val")),
                "rFonts" if in_r_pr => {
                    if let Some(font) =
                        find_xml_attr(&e, "ascii").or_else(|| find_xml_attr(&e, "hAnsi"))
                        && is_monospace_font(&font)
                    {
                        run_mono = true;
                    }
                }
                "tab" if in_r => run_text.push('\t'),
                "br" | "cr" if in_r => run_text.push('\n'),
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
                    let styled = format_docx_run(&run_text, run_bold, run_italic, run_mono);
                    if active_hyperlink_url.is_some() {
                        hyperlink_text.push_str(&styled);
                    } else if let Some(p) = cur_para.as_mut() {
                        p.text.push_str(&styled);
                    }
                    run_text.clear();
                }
                "hyperlink" => {
                    if let Some(url) = active_hyperlink_url.take() {
                        let label = hyperlink_text.trim();
                        if !label.is_empty()
                            && let Some(p) = cur_para.as_mut()
                        {
                            p.text.push_str(&format!("[{label}]({url})"));
                        }
                    } else if !hyperlink_text.is_empty()
                        && let Some(p) = cur_para.as_mut()
                    {
                        p.text.push_str(&hyperlink_text);
                    }
                    hyperlink_text.clear();
                }
                "numPr" => in_num_pr = false,
                "pPr" => in_p_pr = false,
                "p" => {
                    if let Some(p) = cur_para.take() {
                        let trimmed = p.text.trim();
                        if !trimmed.is_empty() {
                            if in_tc && table_depth == 1 {
                                cur_cell_paras.push(trimmed.to_string());
                            } else if table_depth == 0 {
                                push_docx_paragraph(&mut doc.blocks, &p, ordered_nums);
                            }
                        }
                    }
                }
                "tc" if table_depth == 1 => {
                    in_tc = false;
                    if cur_row.len() < limits.max_table_cols {
                        cur_row.push(cur_cell_paras.join("\n"));
                    } else {
                        truncated_table_cols = true;
                    }
                    cur_cell_paras.clear();
                }
                "tr" if table_depth == 1 => {
                    if !cur_row.is_empty() {
                        if table_rows.len() < limits.max_table_rows {
                            table_rows.push(std::mem::take(&mut cur_row));
                        } else {
                            truncated_table_rows = true;
                            cur_row.clear();
                        }
                    }
                }
                "tbl" => {
                    if table_depth == 1 && !table_rows.is_empty() {
                        let mut iter = table_rows.drain(..);
                        if let Some(headers) = iter.next() {
                            let rows: Vec<Vec<String>> = iter.collect();
                            doc.blocks.push(Block::Table { headers, rows });
                        }
                    }
                    table_depth = table_depth.saturating_sub(1);
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "DOCX",
                    detail: format!("正文 XML 解析失败：{err}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    if truncated_table_rows {
        doc.meta.warnings.push(format!(
            "Word 表格超过 {} 行上限，超出部分已自动截断。",
            limits.max_table_rows
        ));
    }
    if truncated_table_cols {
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
}

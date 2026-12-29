use std::io::Cursor;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::docx::format_comment_paragraph;
use crate::parser::zip_guard::{preflight_zip_archive, read_zip_entry_string};
use crate::text::sanitize_source_name;
use crate::traits::FormatParser;

const MAX_XML_DEPTH: usize = 128;

/// ODT（OpenDocument Text）离线解析器：提取 `meta.xml` 元数据及 `content.xml` 标题/段落/列表/表格。
pub struct OdtParser;

impl FormatParser for OdtParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        preflight_zip_archive(bytes, "content.xml", limits)?;

        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "ODT",
                detail: format!("无法打开 ODT 压缩文档：{err}"),
            })?;

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Odt, bytes.len());
        populate_odt_meta(&mut archive, limits, &mut doc.meta);

        let content_xml =
            read_zip_entry_string(&mut archive, "content.xml", limits)?.ok_or_else(|| {
                CoreError::ParseError {
                    format: "ODT",
                    detail: String::from("ODT 缺少 content.xml。"),
                }
            })?;

        doc.blocks = parse_odt_content_xml(&content_xml, limits)?;
        Ok(doc)
    }
}

fn populate_odt_meta(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    limits: &Limits,
    meta: &mut crate::ir::DocMeta,
) {
    let Ok(Some(xml)) = read_zip_entry_string(archive, "meta.xml", limits) else {
        return;
    };

    let mut reader = XmlReader::from_str(&xml);
    let mut depth = 0usize;
    let mut active: Option<&'static str> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    break;
                }
                active = match e.local_name().as_ref() {
                    "title" => Some("title"),
                    "creator" | "initial-creator" => Some("author"),
                    "creation-date" => Some("created_at"),
                    _ => None,
                };
                if active.is_some() {
                    text_buf.clear();
                }
            }
            Ok(Event::Text(t)) if active.is_some() => {
                text_buf.push_str(&t.xml_content(XmlVersion::Implicit1_0));
            }
            Ok(Event::GeneralRef(g)) if active.is_some() => append_general_ref(&mut text_buf, &g),
            Ok(Event::End(_)) => {
                if let Some(field) = active.take() {
                    let val = text_buf.trim();
                    if !val.is_empty() {
                        match field {
                            "title" if meta.title.is_none() => meta.title = Some(val.to_string()),
                            "author" if meta.author.is_none() => {
                                meta.author = Some(val.to_string())
                            }
                            "created_at" if meta.created_at.is_none() => {
                                meta.created_at = Some(val.to_string());
                            }
                            _ => {}
                        }
                    }
                    text_buf.clear();
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
}

struct TableState {
    rows: Vec<Vec<String>>,
}

struct OdtNoteCapture {
    is_endnote: bool,
    in_body: bool,
    in_sub_para: bool,
    cur_sub_para: String,
    paras: Vec<String>,
    nested_depth: usize,
}

#[derive(Default)]
struct OdtAnnotationCapture {
    in_creator: bool,
    in_date: bool,
    in_sub_para: bool,
    author: String,
    date: String,
    cur_sub_para: String,
    paras: Vec<String>,
    nested_depth: usize,
}

fn push_trimmed_note_para(target: &mut Vec<String>, buf: &mut String) {
    let trimmed = buf.trim();
    if !trimmed.is_empty() {
        target.push(trimmed.to_string());
    }
    buf.clear();
}

fn parse_odt_content_xml(xml: &str, limits: &Limits) -> Result<Vec<Block>, CoreError> {
    let mut reader = XmlReader::from_str(xml);
    let mut blocks = Vec::new();
    let mut depth = 0usize;
    let mut in_body = false;

    let mut cur_heading_level: Option<u8> = None;
    let mut cur_para = String::new();
    let mut in_para = false;
    let mut active_link_url: Option<String> = None;
    let mut active_link_text = String::new();

    let mut list_depth = 0usize;
    let mut list_items: Vec<String> = Vec::new();
    let mut cur_list_item = String::new();

    let mut table_state: Option<TableState> = None;
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_cell = false;
    let mut cur_cell_repeat = 1usize;

    let mut active_note: Option<OdtNoteCapture> = None;
    let mut active_annotation: Option<OdtAnnotationCapture> = None;
    let mut footnote_idx = 0usize;
    let mut endnote_idx = 0usize;
    let mut comment_idx = 0usize;
    let mut footnote_items: Vec<Block> = Vec::new();
    let mut endnote_items: Vec<Block> = Vec::new();
    let mut comment_items: Vec<Block> = Vec::new();

    let append_text = |text: &str,
                       link_active: bool,
                       link_buf: &mut String,
                       para_buf: &mut String,
                       active_para: bool| {
        if !active_para {
            return;
        }
        if link_active {
            link_buf.push_str(text);
        } else {
            para_buf.push_str(text);
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "ODT",
                        detail: format!(
                            "ODT content.xml 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"
                        ),
                    });
                }
                let local = e.local_name();
                if let Some(note) = active_note.as_mut() {
                    match local.as_ref() {
                        "note" => note.nested_depth += 1,
                        "note-body" if note.nested_depth == 0 => note.in_body = true,
                        "p" if note.in_body && note.nested_depth == 0 => {
                            note.in_sub_para = true;
                            note.cur_sub_para.clear();
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(ann) = active_annotation.as_mut() {
                    match local.as_ref() {
                        "annotation" => ann.nested_depth += 1,
                        "creator" if ann.nested_depth == 0 => {
                            ann.in_creator = true;
                            ann.author.clear();
                        }
                        "date" if ann.nested_depth == 0 => {
                            ann.in_date = true;
                            ann.date.clear();
                        }
                        "p" if ann.nested_depth == 0 => {
                            ann.in_sub_para = true;
                            ann.cur_sub_para.clear();
                        }
                        _ => {}
                    }
                    continue;
                }
                match local.as_ref() {
                    "text" if !in_body => in_body = true,
                    "note" if in_body => {
                        let is_endnote = find_attr(&e, "note-class")
                            .is_some_and(|c| c.eq_ignore_ascii_case("endnote"));
                        active_note = Some(OdtNoteCapture {
                            is_endnote,
                            in_body: false,
                            in_sub_para: false,
                            cur_sub_para: String::new(),
                            paras: Vec::new(),
                            nested_depth: 0,
                        });
                    }
                    "annotation" if in_body => {
                        active_annotation = Some(OdtAnnotationCapture::default());
                    }
                    "h" if in_body => {
                        let level = find_attr(&e, "outline-level")
                            .and_then(|s| s.parse::<u8>().ok())
                            .unwrap_or(1)
                            .clamp(1, 6);
                        cur_heading_level = Some(level);
                        in_para = true;
                        cur_para.clear();
                    }
                    "p" if in_body => {
                        in_para = true;
                        cur_para.clear();
                    }
                    "a" if in_para => {
                        active_link_url = find_attr(&e, "href");
                        active_link_text.clear();
                    }
                    "list" if in_body && table_state.is_none() => {
                        list_depth += 1;
                        if list_depth == 1 {
                            list_items.clear();
                        }
                    }
                    "list-item" if list_depth > 0 && table_state.is_none() => {
                        if list_depth == 1 {
                            cur_list_item.clear();
                        }
                    }
                    "table" if in_body && table_state.is_none() => {
                        table_state = Some(TableState { rows: Vec::new() });
                    }
                    "table-row" if table_state.is_some() => {
                        cur_row.clear();
                    }
                    "table-cell" if table_state.is_some() => {
                        in_cell = true;
                        cur_cell.clear();
                        cur_cell_repeat = find_attr(&e, "number-columns-repeated")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(1)
                            .max(1);
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let local = e.local_name();
                if let Some(note) = active_note.as_mut() {
                    if note.in_sub_para && note.nested_depth == 0 {
                        match local.as_ref() {
                            "s" => {
                                let count = find_attr(&e, "c")
                                    .and_then(|s| s.parse::<usize>().ok())
                                    .unwrap_or(1)
                                    .min(64);
                                note.cur_sub_para.extend(std::iter::repeat_n(' ', count));
                            }
                            "tab" => note.cur_sub_para.push('\t'),
                            "line-break" => note.cur_sub_para.push('\n'),
                            _ => {}
                        }
                    }
                    continue;
                }
                if let Some(ann) = active_annotation.as_mut() {
                    if ann.in_sub_para && ann.nested_depth == 0 {
                        match local.as_ref() {
                            "s" => {
                                let count = find_attr(&e, "c")
                                    .and_then(|s| s.parse::<usize>().ok())
                                    .unwrap_or(1)
                                    .min(64);
                                ann.cur_sub_para.extend(std::iter::repeat_n(' ', count));
                            }
                            "tab" => ann.cur_sub_para.push('\t'),
                            "line-break" => ann.cur_sub_para.push('\n'),
                            _ => {}
                        }
                    }
                    continue;
                }
                match local.as_ref() {
                    "s" if in_para => {
                        let count = find_attr(&e, "c")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(64);
                        let spaces = " ".repeat(count);
                        append_text(
                            &spaces,
                            active_link_url.is_some(),
                            &mut active_link_text,
                            &mut cur_para,
                            in_para,
                        );
                    }
                    "tab" if in_para => append_text(
                        "\t",
                        active_link_url.is_some(),
                        &mut active_link_text,
                        &mut cur_para,
                        in_para,
                    ),
                    "line-break" if in_para => append_text(
                        "\n",
                        active_link_url.is_some(),
                        &mut active_link_text,
                        &mut cur_para,
                        in_para,
                    ),
                    "table-cell" if table_state.is_some() => {
                        let repeat = find_attr(&e, "number-columns-repeated")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(limits.max_table_cols.saturating_sub(cur_row.len()));
                        for _ in 0..repeat {
                            cur_row.push(String::new());
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(note) = active_note.as_mut() {
                    if note.in_sub_para && note.nested_depth == 0 {
                        note.cur_sub_para
                            .push_str(&t.xml_content(XmlVersion::Implicit1_0));
                    }
                    continue;
                }
                if let Some(ann) = active_annotation.as_mut() {
                    if ann.nested_depth == 0 {
                        let raw = t.xml_content(XmlVersion::Implicit1_0);
                        if ann.in_creator {
                            ann.author.push_str(&raw);
                        } else if ann.in_date {
                            ann.date.push_str(&raw);
                        } else if ann.in_sub_para {
                            ann.cur_sub_para.push_str(&raw);
                        }
                    }
                    continue;
                }
                if in_para {
                    let raw = t.xml_content(XmlVersion::Implicit1_0);
                    append_text(
                        &raw,
                        active_link_url.is_some(),
                        &mut active_link_text,
                        &mut cur_para,
                        in_para,
                    );
                }
            }
            Ok(Event::GeneralRef(g)) => {
                if let Some(note) = active_note.as_mut() {
                    if note.in_sub_para && note.nested_depth == 0 {
                        append_general_ref(&mut note.cur_sub_para, &g);
                    }
                    continue;
                }
                if let Some(ann) = active_annotation.as_mut() {
                    if ann.nested_depth == 0 {
                        if ann.in_creator {
                            append_general_ref(&mut ann.author, &g);
                        } else if ann.in_date {
                            append_general_ref(&mut ann.date, &g);
                        } else if ann.in_sub_para {
                            append_general_ref(&mut ann.cur_sub_para, &g);
                        }
                    }
                    continue;
                }
                if in_para {
                    if active_link_url.is_some() {
                        append_general_ref(&mut active_link_text, &g);
                    } else {
                        append_general_ref(&mut cur_para, &g);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name();
                if let Some(note) = active_note.as_mut() {
                    match local.as_ref() {
                        "note" if note.nested_depth > 0 => {
                            note.nested_depth -= 1;
                        }
                        "p" if note.in_sub_para && note.nested_depth == 0 => {
                            note.in_sub_para = false;
                            push_trimmed_note_para(&mut note.paras, &mut note.cur_sub_para);
                        }
                        "note-body" if note.nested_depth == 0 => {
                            note.in_body = false;
                        }
                        "note" if note.nested_depth == 0 => {
                            if let Some(finished) = active_note.take() {
                                let body = finished.paras.join("\n  ");
                                if !body.is_empty() {
                                    let label = if finished.is_endnote {
                                        endnote_idx += 1;
                                        let lbl = format!("[^e{endnote_idx}]");
                                        endnote_items
                                            .push(Block::Paragraph(format!("{lbl}: {body}")));
                                        lbl
                                    } else {
                                        footnote_idx += 1;
                                        let lbl = format!("[^{footnote_idx}]");
                                        footnote_items
                                            .push(Block::Paragraph(format!("{lbl}: {body}")));
                                        lbl
                                    };
                                    append_text(
                                        &label,
                                        active_link_url.is_some(),
                                        &mut active_link_text,
                                        &mut cur_para,
                                        in_para,
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                    depth = depth.saturating_sub(1);
                    continue;
                }
                if let Some(ann) = active_annotation.as_mut() {
                    match local.as_ref() {
                        "annotation" if ann.nested_depth > 0 => {
                            ann.nested_depth -= 1;
                        }
                        "creator" if ann.nested_depth == 0 => ann.in_creator = false,
                        "date" if ann.nested_depth == 0 => ann.in_date = false,
                        "p" if ann.in_sub_para && ann.nested_depth == 0 => {
                            ann.in_sub_para = false;
                            push_trimmed_note_para(&mut ann.paras, &mut ann.cur_sub_para);
                        }
                        "annotation" if ann.nested_depth == 0 => {
                            if let Some(finished) = active_annotation.take() {
                                let body = finished.paras.join("\n");
                                if !body.is_empty() {
                                    comment_idx += 1;
                                    let text = format_comment_paragraph(
                                        comment_idx,
                                        Some(&finished.author),
                                        Some(&finished.date),
                                        &body,
                                    );
                                    comment_items.push(Block::Paragraph(text));
                                }
                            }
                        }
                        _ => {}
                    }
                    depth = depth.saturating_sub(1);
                    continue;
                }
                match local.as_ref() {
                    "a" if active_link_url.is_some() => {
                        let url = active_link_url.take().unwrap_or_default();
                        let label = active_link_text.trim();
                        if !label.is_empty() && !url.is_empty() {
                            cur_para.push('[');
                            cur_para.push_str(label);
                            cur_para.push_str("](");
                            cur_para.push_str(&url);
                            cur_para.push(')');
                        } else {
                            cur_para.push_str(&active_link_text);
                        }
                        active_link_text.clear();
                    }
                    "h" if in_body => {
                        let text = cur_para.trim().to_string();
                        if !text.is_empty() {
                            blocks.push(Block::Heading {
                                level: cur_heading_level.unwrap_or(1),
                                text,
                            });
                        }
                        cur_heading_level = None;
                        in_para = false;
                        cur_para.clear();
                    }
                    "p" if in_body => {
                        let text = cur_para.trim().to_string();
                        if !text.is_empty() {
                            if in_cell {
                                if !cur_cell.is_empty() {
                                    cur_cell.push(' ');
                                }
                                cur_cell.push_str(&text);
                            } else if list_depth > 0 && table_state.is_none() {
                                if !cur_list_item.is_empty() {
                                    cur_list_item.push('\n');
                                }
                                if list_depth > 1 {
                                    let indent = "  ".repeat(list_depth - 1);
                                    cur_list_item.push_str(&indent);
                                    cur_list_item.push_str("- ");
                                }
                                cur_list_item.push_str(&text);
                            } else {
                                blocks.push(Block::Paragraph(text));
                            }
                        }
                        in_para = false;
                        cur_para.clear();
                    }
                    "list-item" if list_depth == 1 && table_state.is_none() => {
                        let item = cur_list_item.trim().to_string();
                        if !item.is_empty() {
                            list_items.push(item);
                        }
                        cur_list_item.clear();
                    }
                    "list" if list_depth > 0 && table_state.is_none() => {
                        if list_depth == 1 && !list_items.is_empty() {
                            blocks.push(Block::List {
                                ordered: false,
                                items: std::mem::take(&mut list_items),
                            });
                        }
                        list_depth -= 1;
                    }
                    "table-cell" if in_cell => {
                        let val = cur_cell.trim().to_string();
                        let remaining = limits.max_table_cols.saturating_sub(cur_row.len());
                        let capped = cur_cell_repeat.min(remaining);
                        for _ in 0..capped {
                            cur_row.push(val.clone());
                        }
                        in_cell = false;
                        cur_cell.clear();
                        cur_cell_repeat = 1;
                    }
                    "table-row" if table_state.is_some() => {
                        // 裁掉行尾纯空填充列（ODF 常见 trailing repeated empty cell）
                        while cur_row.last().is_some_and(String::is_empty) {
                            cur_row.pop();
                        }
                        if !cur_row.is_empty()
                            && let Some(ts) = table_state.as_mut()
                            && ts.rows.len() < limits.max_table_rows
                        {
                            ts.rows.push(std::mem::take(&mut cur_row));
                        }
                        cur_row.clear();
                    }
                    "table" if table_state.is_some() => {
                        if let Some(mut ts) = table_state.take()
                            && !ts.rows.is_empty()
                        {
                            let headers = ts.rows.remove(0);
                            blocks.push(Block::Table {
                                headers,
                                rows: ts.rows,
                            });
                        }
                    }
                    "text" if in_body && depth == 3 => in_body = false,
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "ODT",
                    detail: format!("解析 ODT content.xml 失败：{err}"),
                });
            }
            _ => {}
        }
    }

    if !footnote_items.is_empty() {
        blocks.push(Block::SectionBreak {
            label: Some(String::from("脚注")),
        });
        blocks.extend(footnote_items);
    }
    if !endnote_items.is_empty() {
        blocks.push(Block::SectionBreak {
            label: Some(String::from("尾注")),
        });
        blocks.extend(endnote_items);
    }
    if !comment_items.is_empty() {
        blocks.push(Block::SectionBreak {
            label: Some(String::from("批注")),
        });
        blocks.extend(comment_items);
    }

    Ok(blocks)
}

fn append_general_ref(buf: &mut String, g: &quick_xml::events::BytesRef<'_>) {
    if let Ok(Some(ch)) = g.resolve_char_ref() {
        buf.push(ch);
    } else {
        let name = g.xml_content(XmlVersion::Implicit1_0);
        if let Some(resolved) = quick_xml::escape::resolve_xml_entity(&name) {
            buf.push_str(resolved);
        }
    }
}

fn find_attr(e: &BytesStart<'_>, local_name: &str) -> Option<String> {
    for attr_res in e.attributes() {
        let Ok(attr) = attr_res else {
            continue;
        };
        if attr.key.local_name().as_ref() == local_name
            && let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0)
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in files {
                writer.start_file(*name, opts).expect("start file");
                writer.write_all(data).expect("write data");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_odt_meta_headings_lists_links_and_tables() {
        let bytes = build_zip(&[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            (
                "meta.xml",
                r#"<?xml version="1.0"?>
                <office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
                    xmlns:dc="http://purl.org/dc/elements/1.1/"
                    xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0">
                  <office:meta>
                    <dc:title>ODT 样本标题</dc:title>
                    <meta:initial-creator>markbrew-odt</meta:initial-creator>
                    <meta:creation-date>2026-12-27T10:00:00</meta:creation-date>
                  </office:meta>
                </office:document-meta>"#
                    .as_bytes(),
            ),
            (
                "content.xml",
                r#"<?xml version="1.0"?>
                <office:document-content
                    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
                    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
                    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
                    xmlns:xlink="http://www.w3.org/1999/xlink">
                  <office:body>
                    <office:text>
                      <text:h text:outline-level="1">文档概览</text:h>
                      <text:p>支持 <text:a xlink:href="https://example.org">外链</text:a> 与 A &amp; B。</text:p>
                      <text:list>
                        <text:list-item><text:p>第一项</text:p></text:list-item>
                        <text:list-item><text:p>第二项</text:p></text:list-item>
                      </text:list>
                      <table:table>
                        <table:table-header-rows>
                          <table:table-row>
                            <table:table-cell><text:p>格式</text:p></table:table-cell>
                            <table:table-cell><text:p>状态</text:p></table:table-cell>
                          </table:table-row>
                        </table:table-header-rows>
                        <table:table-row>
                          <table:table-cell><text:p>ODT</text:p></table:table-cell>
                          <table:table-cell><text:p>已支持</text:p></table:table-cell>
                          <table:table-cell table:number-columns-repeated="5"/>
                        </table:table-row>
                      </table:table>
                    </office:text>
                  </office:body>
                </office:document-content>"#
                    .as_bytes(),
            ),
        ]);

        let doc = OdtParser
            .parse(&bytes, "sample.odt", &Limits::default())
            .expect("odt parses");
        assert_eq!(doc.meta.format, FormatKind::Odt);
        assert_eq!(doc.meta.title.as_deref(), Some("ODT 样本标题"));
        assert_eq!(doc.meta.author.as_deref(), Some("markbrew-odt"));
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Heading { level: 1, text } if text == "文档概览"))
        );
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Paragraph(t) if t.contains("[外链](https://example.org)") && t.contains("A & B"))));
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::List { items, .. } if items.len() == 2))
        );
        assert!(doc.blocks.iter().any(|b| matches!(b, Block::Table { headers, rows } if headers == &["格式", "状态"] && rows == &[vec!["ODT", "已支持"]])));
    }

    #[test]
    fn parses_odt_footnotes_endnotes_and_annotations() {
        let content = r#"<?xml version="1.0"?>
        <office:document-content
            xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
            xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
            xmlns:dc="http://purl.org/dc/elements/1.1/">
          <office:body>
            <office:text>
              <text:p>合同条款<text:note text:id="ftn1" text:note-class="footnote">
                <text:note-citation>1</text:note-citation>
                <text:note-body><text:p>脚注解释<text:s c="1"/>A &amp; B</text:p></text:note-body>
              </text:note>以及尾注<text:note text:id="end1" text:note-class="endnote">
                <text:note-citation>i</text:note-citation>
                <text:note-body><text:p>尾注说明</text:p></text:note-body>
              </text:note><office:annotation>
                <dc:creator>法务甲</dc:creator>
                <dc:date>2026-12-29T10:00:00Z</dc:date>
                <text:p>请核对金额</text:p>
                <text:p>第二行批注</text:p>
              </office:annotation>正文结束</text:p>
              <office:annotation>
                <dc:creator>法务乙</dc:creator>
                <text:p>独立段落批注</text:p>
              </office:annotation>
              <office:annotation>
                <text:p>   </text:p>
              </office:annotation>
            </office:text>
          </office:body>
        </office:document-content>"#;
        let bytes = build_zip(&[("content.xml", content.as_bytes())]);
        let doc = OdtParser
            .parse(&bytes, "notes.odt", &Limits::default())
            .expect("odt with notes parses");
        assert!(
            doc.blocks.iter().any(
                |b| matches!(b, Block::Paragraph(t) if t == "合同条款[^1]以及尾注[^e1]正文结束")
            )
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::SectionBreak { label: Some(l) } if l == "脚注"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph(t) if t == "[^1]: 脚注解释 A & B"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::SectionBreak { label: Some(l) } if l == "尾注"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph(t) if t == "[^e1]: 尾注说明"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::SectionBreak { label: Some(l) } if l == "批注"))
        );
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            Block::Paragraph(t) if t == "[批注 #1 | 法务甲, 2026-12-29T10:00:00Z]：请核对金额\n第二行批注"
        )));
        assert!(doc.blocks.iter().any(|b| matches!(
            b,
            Block::Paragraph(t) if t == "[批注 #2 | 法务乙]：独立段落批注"
        )));
        assert!(
            !doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph(t) if t.contains("[批注 #3")))
        );
    }

    #[test]
    fn rejects_deeply_nested_odt_xml() {
        let mut content = String::from("<office:document-content><office:body><office:text>");
        for _ in 0..140 {
            content.push_str("<text:list><text:list-item>");
        }
        for _ in 0..140 {
            content.push_str("</text:list-item></text:list>");
        }
        content.push_str("</office:text></office:body></office:document-content>");
        let bytes = build_zip(&[("content.xml", content.as_bytes())]);
        let err = OdtParser
            .parse(&bytes, "deep.odt", &Limits::default())
            .expect_err("deep odt fails");
        assert!(matches!(err, CoreError::ParseError { format: "ODT", .. }));
    }
}

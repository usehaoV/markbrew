use std::collections::HashMap;
use std::io::Cursor;

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{NsReader, XmlVersion};
use zip::ZipArchive;

use crate::limits::Limits;
use crate::parser::zip_guard::{read_zip_entry_string, resolve_ooxml_part_path};

pub(crate) const MAX_HIDDEN_RANGES_PER_SHEET: usize = 200_000;
const MAX_XML_DEPTH: usize = 128;

const REL_NS_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

#[derive(Debug, Clone)]
pub(crate) struct SheetMeta {
    pub(crate) state: String,
    pub(crate) state_hidden: bool,
    pub(crate) part_path: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct SheetVisibility {
    pub(crate) hidden_rows: Vec<(u32, u32)>,
    pub(crate) hidden_cols: Vec<(u32, u32)>,
}

impl SheetVisibility {
    pub(crate) fn is_row_hidden(&self, row1: u32) -> bool {
        is_in_intervals(&self.hidden_rows, row1)
    }

    pub(crate) fn is_col_hidden(&self, col1: u32) -> bool {
        is_in_intervals(&self.hidden_cols, col1)
    }
}

/// 解析 `xl/workbook.xml` 与 `xl/_rels/workbook.xml.rels`，提取各工作表的可见状态与 XML 部件路径。
pub(crate) fn parse_workbook_sheet_meta(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    limits: &Limits,
    warnings: &mut Vec<String>,
) -> HashMap<String, SheetMeta> {
    let mut result = HashMap::new();
    let workbook_xml = match read_zip_entry_string(archive, "xl/workbook.xml", limits) {
        Ok(Some(xml)) => xml,
        Ok(None) => return result,
        Err(err) => {
            warnings.push(format!("工作表可见性预扫跳过（workbook.xml）：{err}"));
            return result;
        }
    };

    let rel_map = match read_zip_entry_string(archive, "xl/_rels/workbook.xml.rels", limits) {
        Ok(Some(xml)) => parse_workbook_rels(&xml),
        Ok(None) => HashMap::new(),
        Err(err) => {
            warnings.push(format!("工作表关系表读取跳过：{err}"));
            HashMap::new()
        }
    };

    let mut reader = NsReader::from_str(&workbook_xml);
    let mut buf = Vec::new();
    let mut tag_stack: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                if tag_stack.len() >= MAX_XML_DEPTH {
                    warnings.push(String::from(
                        "workbook.xml 嵌套层级过深，已跳过可见性预扫。",
                    ));
                    return HashMap::new();
                }
                let qname = e.name();
                tag_stack.push(qname.as_ref().to_string());
                if let Some((name, meta)) = extract_sheet_meta(&reader, &e, &rel_map) {
                    result.insert(name, meta);
                }
            }
            Ok(Event::Empty(e)) => {
                if let Some((name, meta)) = extract_sheet_meta(&reader, &e, &rel_map) {
                    result.insert(name, meta);
                }
            }
            Ok(Event::End(e)) => {
                let end_name = e.name();
                if let Some(pos) = tag_stack
                    .iter()
                    .rposition(|n| n.as_str() == end_name.as_ref())
                {
                    tag_stack.truncate(pos);
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                warnings.push(format!("workbook.xml 可见性预扫失败，已回退旧行为：{err}"));
                return HashMap::new();
            }
            _ => {}
        }
        buf.clear();
    }

    result
}

/// 流式扫描单个 worksheet XML，提取合并后的隐藏行/列闭区间（1-based）。
pub(crate) fn scan_sheet_visibility(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    part_path: &str,
    limits: &Limits,
    warnings: &mut Vec<String>,
) -> SheetVisibility {
    let xml = match read_zip_entry_string(archive, part_path, limits) {
        Ok(Some(xml)) => xml,
        Ok(None) => return SheetVisibility::default(),
        Err(err) => {
            warnings.push(format!("工作表可见性扫描跳过（{part_path}）：{err}"));
            return SheetVisibility::default();
        }
    };

    let mut hidden_rows = Vec::new();
    let mut hidden_cols = Vec::new();
    let mut truncated = false;
    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut depth = 0usize;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    warnings.push(format!(
                        "工作表部件 {part_path} XML 嵌套层级过深，已终止可见性预扫。"
                    ));
                    break;
                }
                handle_sheet_vis_element(&e, &mut hidden_rows, &mut hidden_cols, &mut truncated);
            }
            Ok(Event::Empty(e)) => {
                handle_sheet_vis_element(&e, &mut hidden_rows, &mut hidden_cols, &mut truncated);
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) => break,
            Err(err) => {
                warnings.push(format!("工作表部件 {part_path} 可见性解析跳过：{err}"));
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    if truncated {
        warnings.push(format!(
            "工作表部件 {part_path} 隐藏行列区间超过 {MAX_HIDDEN_RANGES_PER_SHEET} 条上限，超出部分已截断。"
        ));
    }

    merge_intervals(&mut hidden_rows);
    merge_intervals(&mut hidden_cols);
    SheetVisibility {
        hidden_rows,
        hidden_cols,
    }
}

fn handle_sheet_vis_element(
    e: &BytesStart<'_>,
    hidden_rows: &mut Vec<(u32, u32)>,
    hidden_cols: &mut Vec<(u32, u32)>,
    truncated: &mut bool,
) {
    match e.local_name().as_ref() {
        "col" => {
            if !is_attr_true(e, "hidden") {
                return;
            }
            if hidden_cols.len() >= MAX_HIDDEN_RANGES_PER_SHEET {
                *truncated = true;
                return;
            }
            let min = find_attr_u32(e, "min").unwrap_or(0);
            let max = find_attr_u32(e, "max").unwrap_or(min);
            if min >= 1 && max >= min {
                hidden_cols.push((min, max));
            }
        }
        "row" => {
            if !is_attr_true(e, "hidden") {
                return;
            }
            if hidden_rows.len() >= MAX_HIDDEN_RANGES_PER_SHEET {
                *truncated = true;
                return;
            }
            if let Some(r) = find_attr_u32(e, "r")
                && r >= 1
            {
                hidden_rows.push((r, r));
            }
        }
        _ => {}
    }
}

fn parse_workbook_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "Relationship"
                    && let (Some(id), Some(target)) =
                        (find_attr_local(&e, "Id"), find_attr_local(&e, "Target"))
                    && let Some(resolved) = resolve_ooxml_part_path("xl", &target)
                    && resolved.starts_with("xl/")
                {
                    map.insert(id, resolved);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    map
}

fn extract_sheet_meta(
    reader: &NsReader<&[u8]>,
    e: &BytesStart<'_>,
    rel_map: &HashMap<String, String>,
) -> Option<(String, SheetMeta)> {
    if e.local_name().as_ref() != "sheet" {
        return None;
    }

    let mut name = None;
    let mut state = String::from("visible");
    let mut rel_id = None;

    for attr in e.attributes().flatten() {
        let val = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .ok()
            .map(|v| v.into_owned())
            .unwrap_or_default();
        let (ns, local) = reader.resolver().resolve_attribute(attr.key);
        let local_name = local.as_ref();
        match (ns, local_name) {
            (ResolveResult::Unbound, "name") => name = Some(val),
            (ResolveResult::Unbound, "state") => {
                if !val.trim().is_empty() {
                    state = val.trim().to_string();
                }
            }
            (ResolveResult::Bound(ns_uri), "id")
                if ns_uri.as_ref() == REL_NS_TRANSITIONAL || ns_uri.as_ref() == REL_NS_STRICT =>
            {
                rel_id = Some(val);
            }
            _ => {
                if attr.key.as_ref() == "r:id" && rel_id.is_none() {
                    rel_id = Some(val);
                }
            }
        }
    }

    let sheet_name = name?;
    let state_hidden =
        state.eq_ignore_ascii_case("hidden") || state.eq_ignore_ascii_case("veryHidden");
    let part_path = rel_id.and_then(|id| rel_map.get(&id).cloned());
    Some((
        sheet_name,
        SheetMeta {
            state,
            state_hidden,
            part_path,
        },
    ))
}

fn find_attr_local(e: &BytesStart<'_>, target: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == target {
            return attr
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned());
        }
    }
    None
}

fn find_attr_u32(e: &BytesStart<'_>, target: &str) -> Option<u32> {
    find_attr_local(e, target)?.trim().parse::<u32>().ok()
}

fn is_attr_true(e: &BytesStart<'_>, target: &str) -> bool {
    find_attr_local(e, target).is_some_and(|v| {
        let trimmed = v.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

pub(crate) fn merge_intervals(intervals: &mut Vec<(u32, u32)>) {
    if intervals.len() <= 1 {
        return;
    }
    intervals.sort_unstable();
    let mut write = 0usize;
    for read in 1..intervals.len() {
        let cur = intervals[write];
        let next = intervals[read];
        if next.0 <= cur.1.saturating_add(1) {
            intervals[write].1 = cur.1.max(next.1);
        } else {
            write += 1;
            intervals[write] = next;
        }
    }
    intervals.truncate(write + 1);
}

pub(crate) fn is_in_intervals(sorted: &[(u32, u32)], value: u32) -> bool {
    let idx = sorted.partition_point(|&(start, _)| start <= value);
    idx > 0 && value <= sorted[idx - 1].1
}

/// 将 1-based 列号格式化为 Excel 列标（`1 -> A`, `26 -> Z`, `27 -> AA`）。
pub(crate) fn col_index_to_letters(mut col1: u32) -> String {
    if col1 == 0 {
        return String::from("?");
    }
    let mut chars = Vec::new();
    while col1 > 0 {
        let rem = (col1 - 1) % 26;
        chars.push((b'A' + rem as u8) as char);
        col1 = (col1 - 1) / 26;
    }
    chars.into_iter().rev().collect()
}

/// 将有序的 1-based 索引列表压缩为紧凑区间描述（如 `2-4, 10`）。
pub(crate) fn format_compact_ranges(indices: &[u32], as_col: bool) -> String {
    if indices.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut start = indices[0];
    let mut end = indices[0];

    let fmt_one = |v: u32| {
        if as_col {
            col_index_to_letters(v)
        } else {
            v.to_string()
        }
    };

    for &val in &indices[1..] {
        if val <= end.saturating_add(1) {
            end = val;
        } else {
            if start == end {
                parts.push(fmt_one(start));
            } else {
                parts.push(format!("{}-{}", fmt_one(start), fmt_one(end)));
            }
            start = val;
            end = val;
            if parts.len() >= 8 {
                parts.push(String::from("..."));
                return parts.join(", ");
            }
        }
    }

    if start == end {
        parts.push(fmt_one(start));
    } else {
        parts.push(format!("{}-{}", fmt_one(start), fmt_one(end)));
    }
    parts.join(", ")
}

use std::collections::BTreeSet;
use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};

use crate::error::CoreError;
use crate::ir::{
    Block, Document, FormatKind, HiddenAction, HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy,
};
use crate::limits::Limits;
use crate::parser::xlsx_visibility::{
    format_compact_ranges, parse_workbook_sheet_meta, scan_sheet_visibility,
};
use crate::parser::zip_guard::{populate_ooxml_core_meta, preflight_zip_archive};
use crate::text::sanitize_source_name;
use crate::traits::{FormatParser, ParseContext};

/// Excel `.xlsx` 离线解析器：按工作表提取 `SectionBreak` 与 `Table` 至 `Document` IR。
pub struct XlsxParser;

impl FormatParser for XlsxParser {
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
        preflight_zip_archive(bytes, "xl/workbook.xml", limits)?;

        let mut workbook: Xlsx<_> =
            open_workbook_from_rs(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "XLSX",
                detail: format!("工作簿解析失败：{err}"),
            })?;

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Xlsx, bytes.len());
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).ok();
        let sheet_metas = if let Some(ref mut zip_archive) = archive {
            populate_ooxml_core_meta(zip_archive, limits, &mut doc.meta);
            parse_workbook_sheet_meta(zip_archive, limits, &mut doc.meta.warnings)
        } else {
            Default::default()
        };

        let sheet_names = workbook.sheet_names();
        if sheet_names.is_empty() {
            doc.meta
                .warnings
                .push(String::from("工作簿中未检测到有效工作表。"));
            return Ok(doc);
        }

        let isolate_hidden = ctx.hidden_policy != HiddenPolicy::Keep;
        let action = if isolate_hidden {
            HiddenAction::Isolated
        } else {
            HiddenAction::Kept
        };
        let preview_buf_cap = limits.max_hidden_preview_chars.saturating_mul(2).max(256);

        let mut non_empty_sheets = 0usize;
        for sheet_name in sheet_names {
            let meta = sheet_metas.get(&sheet_name);
            let is_hidden_sheet = meta.is_some_and(|m| m.state_hidden);

            if is_hidden_sheet && isolate_hidden {
                let state = meta.map_or("hidden", |m| m.state.as_str());
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenSheet,
                    basis: HiddenBasis::SpecRule,
                    action: HiddenAction::Isolated,
                    count: 1,
                    char_count: 0,
                    location: format!("sheet \"{sheet_name}\" (state={state})"),
                    preview: None,
                });
                continue;
            }

            let range = match workbook.worksheet_range(&sheet_name) {
                Ok(r) => r,
                Err(err) => {
                    doc.meta
                        .warnings
                        .push(format!("工作表「{sheet_name}」读取跳过：{err}"));
                    continue;
                }
            };

            if is_hidden_sheet {
                let state = meta.map_or("hidden", |m| m.state.as_str());
                let sheet_chars = count_range_chars(&range);
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenSheet,
                    basis: HiddenBasis::SpecRule,
                    action: HiddenAction::Kept,
                    count: 1,
                    char_count: sheet_chars,
                    location: format!("sheet \"{sheet_name}\" (state={state})"),
                    preview: None,
                });
            }

            let vis = if !is_hidden_sheet
                && let Some(ref mut zip_archive) = archive
                && let Some(part_path) = meta.and_then(|m| m.part_path.as_deref())
            {
                scan_sheet_visibility(zip_archive, part_path, limits, &mut doc.meta.warnings)
            } else {
                Default::default()
            };

            let (start_row0, start_col0) = range.start().unwrap_or((0, 0));
            let mut rows: Vec<Vec<String>> = Vec::new();
            let mut truncated_rows = false;
            let mut truncated_cols = false;

            let mut hidden_rows_with_data: Vec<u32> = Vec::new();
            let mut hidden_row_chars = 0usize;
            let mut hidden_row_preview = String::new();
            let mut hidden_cols_with_data: BTreeSet<u32> = BTreeSet::new();
            let mut hidden_col_chars = 0usize;
            let mut hidden_col_preview = String::new();

            for (r_off, raw_row) in range.rows().enumerate() {
                let abs_row = start_row0.saturating_add(1).saturating_add(r_off as u32);
                let row_hidden = !is_hidden_sheet && vis.is_row_hidden(abs_row);

                if row_hidden {
                    let mut row_chars = 0usize;
                    for cell in raw_row {
                        let text = format_excel_cell(cell);
                        if !text.is_empty() {
                            row_chars = row_chars.saturating_add(text.chars().count());
                            if ctx.capture_hidden_preview {
                                append_preview_fragment(
                                    &mut hidden_row_preview,
                                    &text,
                                    preview_buf_cap,
                                );
                            }
                        }
                    }
                    if row_chars > 0 {
                        hidden_rows_with_data.push(abs_row);
                        hidden_row_chars = hidden_row_chars.saturating_add(row_chars);
                    }
                    if isolate_hidden {
                        continue;
                    }
                }

                let mut row: Vec<String> = Vec::new();
                let mut visible_col_count = 0usize;

                for (c_off, cell) in raw_row.iter().enumerate() {
                    let abs_col = start_col0.saturating_add(1).saturating_add(c_off as u32);
                    let col_hidden = !is_hidden_sheet && vis.is_col_hidden(abs_col);

                    if col_hidden && !row_hidden {
                        let text = format_excel_cell(cell);
                        if !text.is_empty() {
                            hidden_cols_with_data.insert(abs_col);
                            hidden_col_chars =
                                hidden_col_chars.saturating_add(text.chars().count());
                            if ctx.capture_hidden_preview {
                                append_preview_fragment(
                                    &mut hidden_col_preview,
                                    &text,
                                    preview_buf_cap,
                                );
                            }
                        }
                        if isolate_hidden {
                            continue;
                        }
                        if visible_col_count < limits.max_table_cols {
                            row.push(text);
                        } else {
                            truncated_cols = true;
                        }
                        visible_col_count += 1;
                        continue;
                    }

                    if visible_col_count < limits.max_table_cols {
                        row.push(format_excel_cell(cell));
                    } else {
                        truncated_cols = true;
                    }
                    visible_col_count += 1;
                }

                while row.last().is_some_and(String::is_empty) {
                    row.pop();
                }
                if row.is_empty() {
                    continue;
                }
                if rows.len() >= limits.max_table_rows {
                    truncated_rows = true;
                    break;
                }
                rows.push(row);
            }

            if !hidden_rows_with_data.is_empty() {
                let range_desc = format_compact_ranges(&hidden_rows_with_data, false);
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenRow,
                    basis: HiddenBasis::SpecRule,
                    action,
                    count: hidden_rows_with_data.len(),
                    char_count: hidden_row_chars,
                    location: format!("sheet \"{sheet_name}\" rows {range_desc}"),
                    preview: (!hidden_row_preview.is_empty()).then_some(hidden_row_preview),
                });
            }
            if !hidden_cols_with_data.is_empty() {
                let cols_vec: Vec<u32> = hidden_cols_with_data.into_iter().collect();
                let range_desc = format_compact_ranges(&cols_vec, true);
                doc.pending_hidden.push(HiddenFinding {
                    kind: HiddenKind::HiddenColumn,
                    basis: HiddenBasis::SpecRule,
                    action,
                    count: cols_vec.len(),
                    char_count: hidden_col_chars,
                    location: format!("sheet \"{sheet_name}\" cols {range_desc}"),
                    preview: (!hidden_col_preview.is_empty()).then_some(hidden_col_preview),
                });
            }

            if rows.is_empty() {
                continue;
            }
            if truncated_rows {
                doc.meta.warnings.push(format!(
                    "工作表「{sheet_name}」超过 {} 行上限，仅保留前 {} 行。",
                    limits.max_table_rows, limits.max_table_rows
                ));
            }
            if truncated_cols {
                doc.meta.warnings.push(format!(
                    "工作表「{sheet_name}」超过 {} 列上限，超出列已自动截断。",
                    limits.max_table_cols
                ));
            }

            non_empty_sheets += 1;
            doc.blocks.push(Block::SectionBreak {
                label: Some(sheet_name.trim().to_string()),
            });
            let mut iter = rows.into_iter();
            if let Some(headers) = iter.next() {
                doc.blocks.push(Block::Table {
                    headers,
                    rows: iter.collect(),
                });
            }
        }

        doc.meta.section_count = non_empty_sheets;
        if non_empty_sheets == 0 {
            doc.meta
                .warnings
                .push(String::from("所有工作表均为空内容。"));
        }

        Ok(doc)
    }
}

fn count_range_chars(range: &calamine::Range<Data>) -> usize {
    let mut total = 0usize;
    for row in range.rows() {
        for cell in row {
            total = total.saturating_add(format_excel_cell(cell).chars().count());
        }
    }
    total
}

fn append_preview_fragment(buf: &mut String, text: &str, max_chars: usize) {
    let cur_chars = buf.chars().count();
    if cur_chars >= max_chars {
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

fn format_excel_cell(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if f.fract().abs() < 1e-9 && f.abs() < 1e15 {
                format!("{f:.0}")
            } else {
                let s = format!("{f:.6}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        Data::Bool(b) => {
            if *b {
                String::from("TRUE")
            } else {
                String::from("FALSE")
            }
        }
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.trim().to_string(),
        Data::Error(err) => format!("#ERR({err})"),
    }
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
    fn parses_minimal_xlsx_into_section_and_table_ir() {
        let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="清单" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

        let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>名称</t></is></c>
      <c r="B1" t="inlineStr"><is><t>耗时</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>markbrew</t></is></c>
      <c r="B2"><v>42</v></c>
    </row>
  </sheetData>
</worksheet>"#;

        let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;

        let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

        let bytes = make_zip(&[
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", root_rels.as_bytes()),
            ("xl/workbook.xml", workbook_xml.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ]);

        let doc = XlsxParser
            .parse(&bytes, "sheet.xlsx", &Limits::default())
            .expect("xlsx parses");

        assert_eq!(doc.meta.format, FormatKind::Xlsx);
        assert_eq!(doc.meta.section_count, 1);
        assert_eq!(
            doc.blocks[0],
            Block::SectionBreak {
                label: Some(String::from("清单")),
            }
        );
        assert_eq!(
            doc.blocks[1],
            Block::Table {
                headers: vec![String::from("名称"), String::from("耗时")],
                rows: vec![vec![String::from("markbrew"), String::from("42")]],
            }
        );
        assert!(doc.pending_hidden.is_empty());
    }

    fn make_multi_sheet_xlsx(
        workbook_xml: &str,
        rels_xml: &str,
        sheets: &[(&str, &str)],
    ) -> Vec<u8> {
        let mut overrides = String::from(
            r#"<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
        );
        for (path, _) in sheets {
            overrides.push_str(&format!(
                r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
            ));
        }
        let content_types = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  {overrides}
</Types>"#
        );
        let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

        let mut entries: Vec<(&str, &[u8])> = vec![
            ("[Content_Types].xml", content_types.as_bytes()),
            ("_rels/.rels", root_rels.as_bytes()),
            ("xl/workbook.xml", workbook_xml.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels_xml.as_bytes()),
        ];
        for (path, xml) in sheets {
            entries.push((path, xml.as_bytes()));
        }
        make_zip(&entries)
    }

    #[test]
    fn isolates_hidden_and_very_hidden_sheets_and_keeps_in_keep_mode() {
        let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Visible" sheetId="1" r:id="rId1"/>
    <sheet name="Draft" sheetId="2" state="hidden" r:id="rId2"/>
    <sheet name="Vault" sheetId="3" state="veryHidden" r:id="rId3"/>
  </sheets>
</workbook>"#;
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet3.xml"/>
</Relationships>"#;
        let s1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>PUBLIC_CELL</t></is></c></row></sheetData>
</worksheet>"#;
        let s2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>SECRET_HIDDEN_SHEET</t></is></c></row></sheetData>
</worksheet>"#;
        let s3 = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>SECRET_VERY_HIDDEN</t></is></c></row></sheetData>
</worksheet>"#;

        let bytes = make_multi_sheet_xlsx(
            workbook_xml,
            rels_xml,
            &[
                ("xl/worksheets/sheet1.xml", s1),
                ("xl/worksheets/sheet2.xml", s2),
                ("xl/worksheets/sheet3.xml", s3),
            ],
        );

        let isolated = XlsxParser
            .parse_with_context(
                &bytes,
                "wb.xlsx",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("xlsx isolate");
        let rendered = format!("{:?}", isolated.blocks);
        assert!(rendered.contains("PUBLIC_CELL"));
        assert!(!rendered.contains("SECRET_HIDDEN_SHEET"));
        assert!(!rendered.contains("SECRET_VERY_HIDDEN"));
        assert_eq!(isolated.meta.section_count, 1);
        assert_eq!(isolated.pending_hidden.len(), 2);
        assert!(isolated.pending_hidden.iter().all(|f| {
            f.kind == HiddenKind::HiddenSheet
                && f.basis == HiddenBasis::SpecRule
                && f.action == HiddenAction::Isolated
                && f.char_count == 0
                && f.preview.is_none()
        }));
        assert!(isolated.pending_hidden[0].location.contains("state=hidden"));
        assert!(
            isolated.pending_hidden[1]
                .location
                .contains("state=veryHidden")
        );

        let keep_ctx = ParseContext {
            hidden_policy: HiddenPolicy::Keep,
            ..ParseContext::default()
        };
        let kept = XlsxParser
            .parse_with_context(&bytes, "wb.xlsx", &Limits::default(), &keep_ctx)
            .expect("xlsx keep");
        let kept_rendered = format!("{:?}", kept.blocks);
        assert!(kept_rendered.contains("SECRET_HIDDEN_SHEET"));
        assert!(kept_rendered.contains("SECRET_VERY_HIDDEN"));
        assert_eq!(kept.meta.section_count, 3);
        assert!(kept.pending_hidden.iter().all(|f| {
            f.kind == HiddenKind::HiddenSheet && f.action == HiddenAction::Kept && f.char_count > 0
        }));
    }

    #[test]
    fn isolates_hidden_rows_and_cols_with_non_a1_start_and_preserves_row_quota() {
        let workbook_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Data" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
        // Data starts at B3 (col 2, row 3); col C (3) hidden; row 4 hidden; row 8 hidden but empty;
        // col 1 hidden="0" (must NOT hide); huge col range 10..1048576 hidden (O(1) memory).
        let sheet_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cols>
    <col min="1" max="1" hidden="0"/>
    <col min="3" max="3" hidden="true"/>
    <col min="10" max="1048576" hidden="1"/>
  </cols>
  <sheetData>
    <row r="3">
      <c r="B3" t="inlineStr"><is><t>H1</t></is></c>
      <c r="C3" t="inlineStr"><is><t>SECRET_COL_HDR</t></is></c>
      <c r="D3" t="inlineStr"><is><t>H2</t></is></c>
    </row>
    <row r="4" hidden="1">
      <c r="B4" t="inlineStr"><is><t>SECRET_ROW_CELL</t></is></c>
      <c r="C4" t="inlineStr"><is><t>BOTH_HIDDEN_ROW_WINS</t></is></c>
      <c r="D4" t="inlineStr"><is><t>SECRET_ROW_CELL2</t></is></c>
    </row>
    <row r="5">
      <c r="B5" t="inlineStr"><is><t>V1</t></is></c>
      <c r="C5" t="inlineStr"><is><t>SECRET_COL_VAL</t></is></c>
      <c r="D5" t="inlineStr"><is><t>V2</t></is></c>
    </row>
    <row r="8" hidden="1">
      <c r="B8" t="inlineStr"><is><t>   </t></is></c>
    </row>
  </sheetData>
</worksheet>"#;

        let bytes = make_multi_sheet_xlsx(
            workbook_xml,
            rels_xml,
            &[("xl/worksheets/sheet1.xml", sheet_xml)],
        );

        let limits = Limits {
            max_table_rows: 2,
            ..Limits::default()
        };
        let doc = XlsxParser
            .parse_with_context(&bytes, "non_a1.xlsx", &limits, &ParseContext::default())
            .expect("xlsx parses");
        assert_eq!(
            doc.blocks[1],
            Block::Table {
                headers: vec![String::from("H1"), String::from("H2")],
                rows: vec![vec![String::from("V1"), String::from("V2")]],
            }
        );
        let row_finding = doc
            .pending_hidden
            .iter()
            .find(|f| f.kind == HiddenKind::HiddenRow)
            .expect("hidden row finding");
        assert_eq!(row_finding.count, 1);
        assert!(row_finding.location.contains("rows 4"));
        assert!(!row_finding.location.contains('8'));
        assert!(!row_finding.location.contains("SECRET_ROW_CELL"));

        let col_finding = doc
            .pending_hidden
            .iter()
            .find(|f| f.kind == HiddenKind::HiddenColumn)
            .expect("hidden col finding");
        assert_eq!(col_finding.count, 1);
        assert!(col_finding.location.contains("cols C"));
        assert!(!col_finding.location.contains("SECRET_COL"));
    }
}

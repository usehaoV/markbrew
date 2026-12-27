use std::io::Cursor;

use calamine::{Data, Reader, Xlsx, open_workbook_from_rs};

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::zip_guard::{populate_ooxml_core_meta, preflight_zip_archive};
use crate::text::sanitize_source_name;
use crate::traits::FormatParser;

/// Excel `.xlsx` 离线解析器：按工作表提取 `SectionBreak` 与 `Table` 至 `Document` IR。
pub struct XlsxParser;

impl FormatParser for XlsxParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        preflight_zip_archive(bytes, "xl/workbook.xml", limits)?;

        let mut workbook: Xlsx<_> =
            open_workbook_from_rs(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "XLSX",
                detail: format!("工作簿解析失败：{err}"),
            })?;

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Xlsx, bytes.len());
        if let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) {
            populate_ooxml_core_meta(&mut archive, limits, &mut doc.meta);
        }
        let sheet_names = workbook.sheet_names();
        if sheet_names.is_empty() {
            doc.meta
                .warnings
                .push(String::from("工作簿中未检测到有效工作表。"));
            return Ok(doc);
        }

        let mut non_empty_sheets = 0usize;
        for sheet_name in sheet_names {
            let range = match workbook.worksheet_range(&sheet_name) {
                Ok(r) => r,
                Err(err) => {
                    doc.meta
                        .warnings
                        .push(format!("工作表「{sheet_name}」读取跳过：{err}"));
                    continue;
                }
            };

            let mut rows: Vec<Vec<String>> = Vec::new();
            let mut truncated_rows = false;
            let mut truncated_cols = false;

            for raw_row in range.rows() {
                if raw_row.len() > limits.max_table_cols {
                    truncated_cols = true;
                }
                let mut row: Vec<String> = raw_row
                    .iter()
                    .take(limits.max_table_cols)
                    .map(format_excel_cell)
                    .collect();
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
    }
}

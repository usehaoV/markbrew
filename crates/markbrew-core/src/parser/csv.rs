use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::sniffer::count_unquoted_delimiter;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// CSV / TSV 离线解析器：自动识别 `,` / `\t` / `;` 分隔符并生成 `Block::Table`。
pub struct CsvParser;

impl FormatParser for CsvParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Csv, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let clean = text.trim_start_matches('\u{FEFF}');
        if clean.trim().is_empty() {
            return Ok(doc);
        }

        let delim = detect_csv_delimiter(clean);
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delim)
            .has_headers(false)
            .flexible(true)
            .from_reader(clean.as_bytes());

        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut truncated_rows = false;
        let mut truncated_cols = false;

        for record_res in reader.records() {
            let record = record_res.map_err(|err| CoreError::ParseError {
                format: "CSV",
                detail: err.to_string(),
            })?;
            let mut row: Vec<String> = record
                .iter()
                .take(limits.max_table_cols)
                .map(|cell| cell.trim().to_string())
                .collect();
            if record.len() > limits.max_table_cols {
                truncated_cols = true;
            }
            if row.iter().all(String::is_empty) {
                continue;
            }
            if rows.len() >= limits.max_table_rows {
                truncated_rows = true;
                break;
            }
            while row.last().is_some_and(String::is_empty) {
                row.pop();
            }
            rows.push(row);
        }

        if truncated_rows {
            doc.meta.warnings.push(format!(
                "表格行数超过 {} 行上限，仅保留前 {} 行。",
                limits.max_table_rows, limits.max_table_rows
            ));
        }
        if truncated_cols {
            doc.meta.warnings.push(format!(
                "表格列数超过 {} 列上限，超出列已自动截断。",
                limits.max_table_cols
            ));
        }

        let mut iter = rows.into_iter();
        if let Some(headers) = iter.next() {
            doc.blocks.push(Block::Table {
                headers,
                rows: iter.collect(),
            });
        }

        Ok(doc)
    }
}

fn detect_csv_delimiter(text: &str) -> u8 {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(5)
        .collect();
    if lines.is_empty() {
        return b',';
    }

    let candidates = *b",\t;";
    let mut best = b',';
    let mut best_score = 0usize;
    for &delim in &candidates {
        let score: usize = lines
            .iter()
            .map(|line| count_unquoted_delimiter(line, delim as char))
            .sum();
        if score > best_score {
            best_score = score;
            best = delim;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csv_and_tsv_into_table_block() {
        let csv_bytes =
            "工具,语言,特点\n文档转 Markdown,Rust,纯内存不落盘\n排版净化,Rust,不伤代码块"
                .as_bytes();
        let doc = CsvParser
            .parse(csv_bytes, "tools.csv", &Limits::default())
            .expect("csv parses");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(
            doc.blocks[0],
            Block::Table {
                headers: vec!["工具".into(), "语言".into(), "特点".into()],
                rows: vec![
                    vec![
                        "文档转 Markdown".into(),
                        "Rust".into(),
                        "纯内存不落盘".into()
                    ],
                    vec!["排版净化".into(), "Rust".into(), "不伤代码块".into()],
                ],
            }
        );
    }
}

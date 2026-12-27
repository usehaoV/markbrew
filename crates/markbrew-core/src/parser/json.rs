use std::collections::BTreeSet;

use serde_json::Value;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// 顶层对象键数上限：超过时回退为单个 `json` 代码块，避免大字典生成数百个标题。
const MAX_EXPANDED_OBJECT_KEYS: usize = 30;

/// JSON 离线解析器：将规则扁平对象数组转为 Markdown 表格，复杂嵌套结构保持为保真 `json` 代码块。
pub struct JsonParser;

impl FormatParser for JsonParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Json, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(doc);
        }

        let value: Value = serde_json::from_str(trimmed).map_err(|err| CoreError::ParseError {
            format: "JSON",
            detail: format!("JSON 解析失败：{err}"),
        })?;

        doc.blocks = json_to_blocks(&value, limits);
        Ok(doc)
    }
}

fn json_to_blocks(value: &Value, limits: &Limits) -> Vec<Block> {
    match value {
        Value::Array(items) => {
            if let Some((headers, rows)) = try_build_flat_object_table(items, limits) {
                return vec![Block::Table { headers, rows }];
            }
            if !items.is_empty() && items.iter().all(is_scalar) {
                return vec![Block::List {
                    ordered: false,
                    items: items.iter().map(format_json_scalar).collect(),
                }];
            }
            vec![json_code_block(value)]
        }
        Value::Object(map) if !map.is_empty() && map.len() <= MAX_EXPANDED_OBJECT_KEYS => {
            let mut blocks = Vec::with_capacity(map.len() * 2);
            for (key, val) in map {
                blocks.push(Block::Heading {
                    level: 2,
                    text: key.clone(),
                });
                blocks.push(json_value_to_block(val, limits));
            }
            blocks
        }
        _ => vec![json_code_block(value)],
    }
}

fn json_value_to_block(val: &Value, limits: &Limits) -> Block {
    if is_scalar(val) {
        return Block::Paragraph(format_json_scalar(val));
    }
    if let Value::Array(items) = val {
        if let Some((headers, rows)) = try_build_flat_object_table(items, limits) {
            return Block::Table { headers, rows };
        }
        if !items.is_empty() && items.iter().all(is_scalar) {
            return Block::List {
                ordered: false,
                items: items.iter().map(format_json_scalar).collect(),
            };
        }
    }
    json_code_block(val)
}

fn try_build_flat_object_table(
    items: &[Value],
    limits: &Limits,
) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    if items.is_empty() || items.len() > limits.max_table_rows {
        return None;
    }

    let mut header_set = BTreeSet::new();
    let mut first_keys: Option<BTreeSet<&str>> = None;
    let mut has_shared_key = items.len() == 1;

    for item in items {
        let obj = item.as_object()?;
        if obj.is_empty() {
            return None;
        }
        if !obj.values().all(is_scalar) {
            return None;
        }
        if let Some(ref first) = first_keys {
            if obj.keys().any(|k| first.contains(k.as_str())) {
                has_shared_key = true;
            }
        } else {
            first_keys = Some(obj.keys().map(String::as_str).collect());
        }
        for key in obj.keys() {
            header_set.insert(key.clone());
            if header_set.len() > limits.max_table_cols {
                return None;
            }
        }
    }

    if header_set.is_empty() || !has_shared_key {
        return None;
    }

    let headers: Vec<String> = header_set.into_iter().collect();
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            let obj = item.as_object().expect("validated object above");
            headers
                .iter()
                .map(|key| match obj.get(key) {
                    Some(val) => format_json_scalar(val),
                    None => String::new(),
                })
                .collect()
        })
        .collect();

    Some((headers, rows))
}

const fn is_scalar(val: &Value) -> bool {
    matches!(
        val,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
    )
}

fn format_json_scalar(val: &Value) -> String {
    match val {
        Value::Null => String::from("null"),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) if s.is_empty() => String::from("\"\""),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(val).unwrap_or_default(),
    }
}

fn json_code_block(val: &Value) -> Block {
    let code = serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string());
    Block::CodeBlock {
        lang: Some(String::from("json")),
        code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_object_with_table_and_nested_code_block() {
        let input = br#"{
            "summary": "Release report",
            "items": [
                {"name": "alpha", "count": 2},
                {"name": "beta", "count": 5}
            ],
            "tags": ["rust", "cli"],
            "meta": {"nested": {"flag": true}}
        }"#;
        let doc = JsonParser
            .parse(input, "report.json", &Limits::default())
            .expect("json parses");

        assert_eq!(doc.meta.format, FormatKind::Json);
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Table { headers, rows } if headers == &["count", "name"] && rows.len() == 2))
        );
        assert!(doc.blocks.iter().any(
            |b| matches!(b, Block::List { ordered: false, items } if items == &["rust", "cli"])
        ));
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::CodeBlock { lang: Some(l), .. } if l == "json"))
        );
    }

    #[test]
    fn converts_root_array_of_flat_objects_to_table() {
        let input = br#"[{"id": 1, "status": "ok"}, {"id": 2, "status": "fail"}]"#;
        let doc = JsonParser
            .parse(input, "rows.json", &Limits::default())
            .expect("json parses");
        assert_eq!(doc.blocks.len(), 1);
        assert!(matches!(
            &doc.blocks[0],
            Block::Table { headers, rows } if headers == &["id", "status"] && rows.len() == 2
        ));
    }

    #[test]
    fn rejects_invalid_json_and_falls_back_on_large_dictionary() {
        let err = JsonParser
            .parse(b"{broken", "bad.json", &Limits::default())
            .expect_err("invalid json fails");
        assert!(matches!(err, CoreError::ParseError { format: "JSON", .. }));

        let mut map = serde_json::Map::new();
        for i in 0..35 {
            map.insert(format!("k{i:02}"), Value::from(i));
        }
        let big = serde_json::to_vec(&Value::Object(map)).expect("serialize map");
        let doc = JsonParser
            .parse(&big, "dict.json", &Limits::default())
            .expect("large dict parses");
        assert_eq!(doc.blocks.len(), 1);
        assert!(matches!(
            &doc.blocks[0],
            Block::CodeBlock { lang: Some(l), .. } if l == "json"
        ));
    }
}

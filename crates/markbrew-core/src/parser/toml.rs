use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::yaml::{MAX_CONFIG_LINES, normalize_config_text};
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// 零新依赖 TOML 离线解析器：保真规范化空白并输出带 `toml` 语法标注的代码围栏。
pub struct TomlParser;

impl FormatParser for TomlParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Toml, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let (code, truncated) = normalize_config_text(&text, MAX_CONFIG_LINES);

        if truncated {
            doc.meta
                .warnings
                .push(format!("TOML 行数超过上限 {MAX_CONFIG_LINES}，已截断。"));
        }

        if code.is_empty() {
            return Ok(doc);
        }

        let (tables, has_unclosed_header) = scan_toml_hints(&code);
        if has_unclosed_header {
            doc.meta.warnings.push(String::from(
                "检测到未闭合的 TOML 表头（`[`），请检查语法。",
            ));
        }

        doc.meta.section_count = tables.max(1);
        doc.blocks.push(Block::CodeBlock {
            lang: Some(String::from("toml")),
            code,
        });
        Ok(doc)
    }
}

fn scan_toml_hints(code: &str) -> (usize, bool) {
    let mut tables = 0usize;
    let mut has_unclosed_header = false;
    let mut in_multiline: Option<&'static str> = None;

    for line in code.lines() {
        if let Some(delim) = in_multiline {
            if line.contains(delim) {
                in_multiline = None;
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("[[") {
            if rest.contains("]]") {
                tables += 1;
            } else {
                has_unclosed_header = true;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            if rest.contains(']') {
                tables += 1;
            } else {
                has_unclosed_header = true;
            }
            continue;
        }
        if let Some((_, val)) = trimmed.split_once('=') {
            let v = val.trim();
            if v.starts_with("\"\"\"") && v[3..].find("\"\"\"").is_none() {
                in_multiline = Some("\"\"\"");
            } else if v.starts_with("'''") && v[3..].find("'''").is_none() {
                in_multiline = Some("'''");
            }
        }
    }

    (tables, has_unclosed_header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_toml_and_counts_tables() {
        let input =
            "\r\n[package]  \r\nname = \"markbrew\"\r\n\r\n[[bin]]\r\nname = \"markbrew\"\r\n\r\n";
        let doc = TomlParser
            .parse(input.as_bytes(), "Cargo.toml", &Limits::default())
            .expect("toml parses");

        assert_eq!(doc.meta.format, FormatKind::Toml);
        assert_eq!(doc.meta.section_count, 2);
        let Block::CodeBlock { lang, code } = &doc.blocks[0] else {
            panic!("expected toml code block");
        };
        assert_eq!(lang.as_deref(), Some("toml"));
        assert!(code.starts_with("[package]\nname = \"markbrew\""));
        assert!(doc.meta.warnings.is_empty());
    }

    #[test]
    fn ignores_brackets_inside_multiline_strings_and_warns_unclosed_header() {
        let good = "note = \"\"\"\n[not a table\n\"\"\"\n";
        let doc = TomlParser
            .parse(good.as_bytes(), "good.toml", &Limits::default())
            .expect("good toml parses");
        assert!(doc.meta.warnings.is_empty());

        let bad = "[broken_header\nkey = 1\n";
        let doc = TomlParser
            .parse(bad.as_bytes(), "bad.toml", &Limits::default())
            .expect("bad toml still preserved");
        assert!(doc.meta.warnings.iter().any(|w| w.contains("未闭合")));
    }
}

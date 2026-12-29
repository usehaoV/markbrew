use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// 配置文件（YAML / TOML）最大保留行数。
pub(crate) const MAX_CONFIG_LINES: usize = 50_000;

/// 零新依赖 YAML 离线解析器：保真规范化空白并输出带 `yaml` 语法标注的代码围栏。
pub struct YamlParser;

impl FormatParser for YamlParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Yaml, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let (code, truncated) = normalize_config_text(&text, MAX_CONFIG_LINES);

        if truncated {
            doc.meta
                .warnings
                .push(format!("YAML 行数超过上限 {MAX_CONFIG_LINES}，已截断。"));
        }

        if code.is_empty() {
            return Ok(doc);
        }

        let (top_keys, doc_count, has_tab_indent) = scan_yaml_hints(&code);
        if has_tab_indent {
            doc.meta
                .warnings
                .push(String::from("检测到行首制表符缩进，可能不符合 YAML 规范。"));
        }
        if doc_count > 1 {
            doc.meta.warnings.push(format!(
                "检测到多文档 YAML（{doc_count} 段，顶层键约 {top_keys} 个）。"
            ));
        }

        doc.meta.section_count = doc_count.max(1);
        doc.blocks.push(Block::CodeBlock {
            lang: Some(String::from("yaml")),
            code,
        });
        Ok(doc)
    }
}

/// 统一换行、剥离行尾空白与首尾空行，并按 `max_lines` 截断。
pub(crate) fn normalize_config_text(text: &str, max_lines: usize) -> (String, bool) {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = Vec::new();
    let mut truncated = false;

    for line in normalized.lines() {
        if lines.len() >= max_lines {
            truncated = true;
            break;
        }
        lines.push(line.trim_end());
    }

    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    (lines.join("\n"), truncated)
}

fn scan_yaml_hints(code: &str) -> (usize, usize, bool) {
    let mut top_keys = 0usize;
    let mut doc_markers = 0usize;
    let mut has_content = false;
    let mut has_tab_indent = false;

    for line in code.lines() {
        if line.starts_with('\t') {
            has_tab_indent = true;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed == "---" {
            doc_markers += 1;
            continue;
        }
        if trimmed == "..." {
            continue;
        }
        has_content = true;
        if !line.starts_with([' ', '\t', '-'])
            && let Some((key, _)) = trimmed.split_once(':')
            && !key.trim().is_empty()
        {
            top_keys += 1;
        }
    }

    let doc_count = if doc_markers > 0 {
        doc_markers
    } else if has_content {
        1
    } else {
        0
    };
    (top_keys, doc_count, has_tab_indent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_yaml_and_preserves_fence() {
        let input = "\nname: markbrew   \r\nversion: 0.6.0\r\nfeatures:\r\n  - pdf\r\n\r\n";
        let doc = YamlParser
            .parse(input.as_bytes(), "config.yaml", &Limits::default())
            .expect("yaml parses");

        assert_eq!(doc.meta.format, FormatKind::Yaml);
        assert_eq!(doc.meta.section_count, 1);
        let Block::CodeBlock { lang, code } = &doc.blocks[0] else {
            panic!("expected yaml code block");
        };
        assert_eq!(lang.as_deref(), Some("yaml"));
        assert_eq!(code, "name: markbrew\nversion: 0.6.0\nfeatures:\n  - pdf");
    }

    #[test]
    fn warns_on_tab_indent_and_multi_doc() {
        let input = "---\na: 1\n---\n\tb: 2\n";
        let doc = YamlParser
            .parse(input.as_bytes(), "multi.yml", &Limits::default())
            .expect("multi yaml parses");
        assert_eq!(doc.meta.section_count, 2);
        assert!(doc.meta.warnings.iter().any(|w| w.contains("制表符")));
        assert!(doc.meta.warnings.iter().any(|w| w.contains("多文档")));
    }
}

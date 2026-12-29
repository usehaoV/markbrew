use serde::Serialize;

use crate::error::CoreError;
use crate::ir::{Chunk, DocMeta, Document, PipelineReport};
use crate::traits::Emitter;

/// 结构化 JSON 渲染器：输出文档元数据、最终 Markdown、可选切块与管道统计报告。
#[derive(Debug, Clone, Copy)]
pub struct JsonEmitter {
    pub pretty: bool,
    pub preserve_tables: bool,
}

impl Default for JsonEmitter {
    fn default() -> Self {
        Self {
            pretty: true,
            preserve_tables: true,
        }
    }
}

#[derive(Serialize)]
struct JsonDocumentPayload<'a> {
    meta: &'a DocMeta,
    markdown: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunks: Option<&'a [Chunk]>,
    report: &'a PipelineReport,
}

impl Emitter for JsonEmitter {
    fn emit(
        &self,
        doc: &Document,
        chunks: Option<&[Chunk]>,
        report: &PipelineReport,
    ) -> Result<String, CoreError> {
        let mut markdown = crate::emitter::markdown::MarkdownEmitter {
            preserve_tables: self.preserve_tables,
            frontmatter: false,
        }
        .emit(doc, None, report)?;

        if report.truncated && markdown.chars().count() > report.char_count {
            markdown = markdown.chars().take(report.char_count).collect();
        }

        let payload = JsonDocumentPayload {
            meta: &doc.meta,
            markdown,
            chunks,
            report,
        };

        let rendered = if self.pretty {
            serde_json::to_string_pretty(&payload)
        } else {
            serde_json::to_string(&payload)
        }
        .map_err(|e| CoreError::ParseError {
            format: doc.meta.format.as_str(),
            detail: format!("JSON 序列化失败：{e}"),
        })?;

        Ok(rendered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Block, FormatKind};

    #[test]
    fn emits_structured_json_with_and_without_chunks() {
        let mut doc = Document::new(String::from("note.md"), FormatKind::Txt, 32);
        doc.blocks.push(Block::Heading {
            level: 1,
            text: String::from("标题"),
        });
        doc.blocks.push(Block::Paragraph(String::from("正文内容")));
        let report = PipelineReport::default();

        let without_chunks = JsonEmitter::default()
            .emit(&doc, None, &report)
            .expect("json emit succeeds");
        let parsed: serde_json::Value =
            serde_json::from_str(&without_chunks).expect("valid json output");
        assert_eq!(parsed["meta"]["source_name"], "note.md");
        assert_eq!(parsed["markdown"], "# 标题\n\n正文内容");
        assert!(parsed.get("chunks").is_none());

        let chunks = vec![Chunk {
            index: 0,
            heading_path: vec![String::from("标题")],
            section_label: None,
            content: String::from("# 标题\n\n正文内容"),
            token_count: Some(8),
            char_start: Some(0),
            char_end: Some(10),
            chunk_level: None,
            parent_index: None,
            section_labels: Vec::new(),
            page_start: None,
            page_end: None,
            block_types: Vec::new(),
        }];
        let with_chunks = JsonEmitter::default()
            .emit(&doc, Some(&chunks), &report)
            .expect("json emit with chunks succeeds");
        let parsed_chunks: serde_json::Value =
            serde_json::from_str(&with_chunks).expect("valid json output");
        assert_eq!(parsed_chunks["chunks"][0]["index"], 0);
        assert_eq!(parsed_chunks["chunks"][0]["heading_path"][0], "标题");
    }

    #[test]
    fn truncates_markdown_when_report_is_truncated() {
        let mut doc = Document::new(String::from("long.md"), FormatKind::Txt, 64);
        doc.blocks.push(Block::Paragraph(String::from(
            "这是一段用于验证 JSON 截断一致性的较长中文正文内容。",
        )));
        let report = PipelineReport {
            truncated: true,
            char_count: 10,
            ..PipelineReport::default()
        };

        let out = JsonEmitter::default()
            .emit(&doc, None, &report)
            .expect("json emit succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid json output");
        assert_eq!(parsed["report"]["truncated"], true);
        assert_eq!(parsed["report"]["char_count"], 10);
        assert_eq!(
            parsed["markdown"].as_str().map(|s| s.chars().count()),
            Some(10)
        );
    }
}

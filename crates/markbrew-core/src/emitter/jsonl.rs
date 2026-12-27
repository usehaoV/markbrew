use serde::Serialize;

use crate::error::CoreError;
use crate::ir::{Chunk, Document, FormatKind, PipelineReport};
use crate::text::sha256_hex;
use crate::traits::Emitter;

/// JSONL 输出 Schema 版本号，供 RAG 管道做兼容性校验。
pub const JSONL_SCHEMA_VERSION: u32 = 1;

/// JSON Lines (JSONL) 渲染器：
/// - 传入切块时，每条切块输出为独立一行紧凑 JSON（面向向量库／RAG 批处理流）；
/// - 未切块时，整篇文档输出为单行紧凑 JSON。
#[derive(Debug, Clone, Copy)]
pub struct JsonlEmitter {
    pub preserve_tables: bool,
}

impl Default for JsonlEmitter {
    fn default() -> Self {
        Self {
            preserve_tables: true,
        }
    }
}

#[derive(Serialize)]
struct JsonlChunkRecord<'a> {
    schema_version: u32,
    chunk_id: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_sha256: Option<&'a str>,
    source: &'a str,
    format: FormatKind,
    chunk_index: usize,
    chunk_count: usize,
    heading_path: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    section_label: Option<&'a str>,
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_count: Option<usize>,
}

#[derive(Serialize)]
struct JsonlDocRecord<'a> {
    schema_version: u32,
    source: &'a str,
    format: FormatKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_count: Option<usize>,
    markdown: String,
    char_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_count: Option<usize>,
    warnings: &'a [String],
}

impl Emitter for JsonlEmitter {
    fn emit(
        &self,
        doc: &Document,
        chunks: Option<&[Chunk]>,
        report: &PipelineReport,
    ) -> Result<String, CoreError> {
        if let Some(chunk_slice) = chunks
            && !chunk_slice.is_empty()
        {
            let mut lines = Vec::with_capacity(chunk_slice.len());
            let total = chunk_slice.len();
            for chunk in chunk_slice {
                let content_sha = sha256_hex(chunk.content.as_bytes());
                let doc_key = doc.meta.sha256.as_deref().unwrap_or(&doc.meta.source_name);
                let chunk_id =
                    sha256_hex(format!("{doc_key}:{}:{content_sha}", chunk.index).as_bytes());
                let record = JsonlChunkRecord {
                    schema_version: JSONL_SCHEMA_VERSION,
                    chunk_id: chunk_id[..16].to_string(),
                    sha256: content_sha,
                    doc_sha256: doc.meta.sha256.as_deref(),
                    source: &doc.meta.source_name,
                    format: doc.meta.format,
                    chunk_index: chunk.index,
                    chunk_count: total,
                    heading_path: &chunk.heading_path,
                    section_label: chunk.section_label.as_deref(),
                    content: &chunk.content,
                    token_count: chunk.token_count,
                };
                let line = serde_json::to_string(&record).map_err(|e| CoreError::ParseError {
                    format: doc.meta.format.as_str(),
                    detail: format!("JSONL 序列化失败：{e}"),
                })?;
                lines.push(line);
            }
            return Ok(lines.join("\n"));
        }

        let markdown = crate::emitter::markdown::MarkdownEmitter {
            preserve_tables: self.preserve_tables,
            frontmatter: false,
        }
        .emit(doc, None, report)?;
        let char_count = markdown.chars().count();
        let record = JsonlDocRecord {
            schema_version: JSONL_SCHEMA_VERSION,
            source: &doc.meta.source_name,
            format: doc.meta.format,
            sha256: doc.meta.sha256.as_deref(),
            title: doc.meta.title.as_deref(),
            author: doc.meta.author.as_deref(),
            page_count: doc.meta.page_count,
            markdown,
            char_count,
            token_count: report.tokens.as_ref().map(|t| t.token_count),
            warnings: &doc.meta.warnings,
        };
        serde_json::to_string(&record).map_err(|e| CoreError::ParseError {
            format: doc.meta.format.as_str(),
            detail: format!("JSONL 序列化失败：{e}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Block;

    #[test]
    fn emits_one_line_per_chunk_or_single_document_line() {
        let mut doc = Document::new(String::from("docs/spec.pdf"), FormatKind::Pdf, 128);
        doc.blocks.push(Block::Paragraph(String::from("示例内容")));
        let report = PipelineReport::default();

        let single = JsonlEmitter::default()
            .emit(&doc, None, &report)
            .expect("single jsonl line succeeds");
        assert_eq!(single.lines().count(), 1);
        let doc_val: serde_json::Value = serde_json::from_str(&single).expect("valid json line");
        assert_eq!(doc_val["schema_version"], JSONL_SCHEMA_VERSION);
        assert_eq!(doc_val["source"], "docs/spec.pdf");
        assert_eq!(doc_val["format"], "PDF");
        assert_eq!(doc_val["markdown"], "示例内容");

        let chunks = vec![
            Chunk {
                index: 0,
                heading_path: vec![String::from("第一章")],
                section_label: Some(String::from("Page 1")),
                content: String::from("第一块"),
                token_count: Some(4),
            },
            Chunk {
                index: 1,
                heading_path: vec![String::from("第二章")],
                section_label: Some(String::from("Page 2")),
                content: String::from("第二块"),
                token_count: Some(4),
            },
        ];
        let multi = JsonlEmitter::default()
            .emit(&doc, Some(&chunks), &report)
            .expect("chunk jsonl lines succeed");
        let lines: Vec<&str> = multi.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: serde_json::Value = serde_json::from_str(lines[0]).expect("line 0 valid");
        let second: serde_json::Value = serde_json::from_str(lines[1]).expect("line 1 valid");
        assert_eq!(first["schema_version"], JSONL_SCHEMA_VERSION);
        assert_eq!(first["chunk_id"].as_str().map(str::len), Some(16));
        assert_eq!(first["sha256"].as_str().map(str::len), Some(64));
        assert_ne!(first["chunk_id"], second["chunk_id"]);
        assert_eq!(first["chunk_index"], 0);
        assert_eq!(first["chunk_count"], 2);
        assert_eq!(second["chunk_index"], 1);
        assert_eq!(second["section_label"], "Page 2");
    }
}

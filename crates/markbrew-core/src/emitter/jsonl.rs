use std::collections::HashMap;

use serde::Serialize;

use crate::error::CoreError;
use crate::ir::{Chunk, ChunkLevel, Document, FormatKind, PipelineReport};
use crate::text::sha256_hex;
use crate::traits::Emitter;

/// JSONL 输出 Schema 版本号，供 RAG 管道做兼容性校验。
pub const JSONL_SCHEMA_VERSION: u32 = 1;

fn slice_is_empty<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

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
    #[serde(skip_serializing_if = "Option::is_none")]
    prev_chunk_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_chunk_id: Option<&'a str>,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_sha256: Option<&'a str>,
    source: &'a str,
    format: FormatKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    chunk_index: usize,
    chunk_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    chunk_level: Option<ChunkLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_chunk_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    char_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    char_end: Option<usize>,
    heading_path: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    section_label: Option<&'a str>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    section_labels: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    page_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_end: Option<usize>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    block_types: &'a [String],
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
            let doc_key = doc.meta.sha256.as_deref().unwrap_or(&doc.meta.source_name);
            let mut hashes: Vec<(String, String)> = Vec::with_capacity(total);
            let mut id_by_index: HashMap<usize, usize> = HashMap::with_capacity(total);
            for (pos, chunk) in chunk_slice.iter().enumerate() {
                let content_sha = sha256_hex(chunk.content.as_bytes());
                let full_id =
                    sha256_hex(format!("{doc_key}:{}:{content_sha}", chunk.index).as_bytes());
                hashes.push((content_sha, full_id[..16].to_string()));
                id_by_index.insert(chunk.index, pos);
            }

            let has_hierarchy = chunk_slice.iter().any(|c| c.chunk_level.is_some());
            let mut prev_pos: Vec<Option<usize>> = vec![None; total];
            let mut next_pos: Vec<Option<usize>> = vec![None; total];
            if has_hierarchy {
                let mut last_parent: Option<usize> = None;
                let mut last_child: Option<usize> = None;
                for (pos, chunk) in chunk_slice.iter().enumerate() {
                    let slot = match chunk.chunk_level {
                        Some(ChunkLevel::Parent) => &mut last_parent,
                        Some(ChunkLevel::Child) => &mut last_child,
                        None => continue,
                    };
                    if let Some(prev) = *slot {
                        prev_pos[pos] = Some(prev);
                        next_pos[prev] = Some(pos);
                    }
                    *slot = Some(pos);
                }
            } else {
                for pos in 0..total {
                    prev_pos[pos] = pos.checked_sub(1);
                    if pos + 1 < total {
                        next_pos[pos] = Some(pos + 1);
                    }
                }
            }

            for (pos, chunk) in chunk_slice.iter().enumerate() {
                let (content_sha, chunk_id) = &hashes[pos];
                let prev_chunk_id = prev_pos[pos].map(|i| hashes[i].1.as_str());
                let next_chunk_id = next_pos[pos].map(|i| hashes[i].1.as_str());
                let parent_chunk_id = chunk
                    .parent_index
                    .and_then(|pi| id_by_index.get(&pi).copied())
                    .map(|i| hashes[i].1.as_str());
                let record = JsonlChunkRecord {
                    schema_version: JSONL_SCHEMA_VERSION,
                    chunk_id: chunk_id.clone(),
                    prev_chunk_id,
                    next_chunk_id,
                    sha256: content_sha.clone(),
                    doc_sha256: doc.meta.sha256.as_deref(),
                    source: &doc.meta.source_name,
                    format: doc.meta.format,
                    title: doc.meta.title.as_deref(),
                    author: doc.meta.author.as_deref(),
                    chunk_index: chunk.index,
                    chunk_count: total,
                    chunk_level: chunk.chunk_level,
                    parent_chunk_id,
                    char_start: chunk.char_start,
                    char_end: chunk.char_end,
                    heading_path: &chunk.heading_path,
                    section_label: chunk.section_label.as_deref(),
                    section_labels: &chunk.section_labels,
                    page_start: chunk.page_start,
                    page_end: chunk.page_end,
                    block_types: &chunk.block_types,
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
                char_start: Some(0),
                char_end: Some(3),
                chunk_level: None,
                parent_index: None,
                section_labels: vec![String::from("Page 1")],
                page_start: Some(1),
                page_end: Some(1),
                block_types: vec![String::from("heading"), String::from("text")],
            },
            Chunk {
                index: 1,
                heading_path: vec![String::from("第二章")],
                section_label: Some(String::from("Page 2")),
                content: String::from("第二块"),
                token_count: Some(4),
                char_start: Some(5),
                char_end: Some(8),
                chunk_level: None,
                parent_index: None,
                section_labels: vec![String::from("Page 2")],
                page_start: Some(2),
                page_end: Some(2),
                block_types: vec![String::from("table")],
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
        assert!(first.get("chunk_level").is_none());
        assert!(first.get("parent_chunk_id").is_none());
        assert!(first.get("prev_chunk_id").is_none());
        assert_eq!(first["next_chunk_id"], second["chunk_id"]);
        assert_eq!(first["char_start"], 0);
        assert_eq!(first["char_end"], 3);
        assert_eq!(second["chunk_index"], 1);
        assert_eq!(second["prev_chunk_id"], first["chunk_id"]);
        assert!(second.get("next_chunk_id").is_none());
        assert_eq!(second["char_start"], 5);
        assert_eq!(second["char_end"], 8);
        assert_eq!(second["section_label"], "Page 2");
        assert_eq!(first["section_labels"], serde_json::json!(["Page 1"]));
        assert_eq!(first["page_start"], 1);
        assert_eq!(first["page_end"], 1);
        assert_eq!(first["block_types"], serde_json::json!(["heading", "text"]));
        assert_eq!(second["block_types"], serde_json::json!(["table"]));

        // 单 chunk 不输出 prev_chunk_id / next_chunk_id，缺失偏移时省略 char_start / char_end
        let single_chunk = vec![Chunk {
            index: 0,
            heading_path: Vec::new(),
            section_label: None,
            content: String::from("唯一块"),
            token_count: Some(3),
            char_start: None,
            char_end: None,
            chunk_level: None,
            parent_index: None,
            section_labels: Vec::new(),
            page_start: None,
            page_end: None,
            block_types: Vec::new(),
        }];
        let single_chunk_jsonl = JsonlEmitter::default()
            .emit(&doc, Some(&single_chunk), &report)
            .expect("single chunk jsonl succeeds");
        let only: serde_json::Value =
            serde_json::from_str(&single_chunk_jsonl).expect("single chunk json valid");
        assert_eq!(only["schema_version"], JSONL_SCHEMA_VERSION);
        assert!(only.get("prev_chunk_id").is_none());
        assert!(only.get("next_chunk_id").is_none());
        assert!(only.get("char_start").is_none());
        assert!(only.get("char_end").is_none());
        assert!(only.get("chunk_level").is_none());
        assert!(only.get("parent_chunk_id").is_none());
        assert!(only.get("section_labels").is_none());
        assert!(only.get("page_start").is_none());
        assert!(only.get("page_end").is_none());
        assert!(only.get("block_types").is_none());
        assert!(only.get("title").is_none());
        assert!(only.get("author").is_none());
    }

    #[test]
    fn emits_parent_child_links_with_same_level_siblings() {
        let doc = Document::new(String::from("docs/spec.pdf"), FormatKind::Pdf, 128);
        let report = PipelineReport::default();
        let chunks = vec![
            Chunk {
                index: 0,
                heading_path: vec![String::from("第一章")],
                section_label: None,
                content: String::from("父块 A"),
                token_count: Some(10),
                char_start: Some(0),
                char_end: Some(4),
                chunk_level: Some(ChunkLevel::Parent),
                parent_index: None,
                section_labels: Vec::new(),
                page_start: None,
                page_end: None,
                block_types: Vec::new(),
            },
            Chunk {
                index: 1,
                heading_path: vec![String::from("第一章")],
                section_label: None,
                content: String::from("子块 A1"),
                token_count: Some(5),
                char_start: Some(0),
                char_end: Some(2),
                chunk_level: Some(ChunkLevel::Child),
                parent_index: Some(0),
                section_labels: Vec::new(),
                page_start: None,
                page_end: None,
                block_types: Vec::new(),
            },
            Chunk {
                index: 2,
                heading_path: vec![String::from("第二章")],
                section_label: None,
                content: String::from("父块 B"),
                token_count: Some(10),
                char_start: Some(6),
                char_end: Some(10),
                chunk_level: Some(ChunkLevel::Parent),
                parent_index: None,
                section_labels: Vec::new(),
                page_start: None,
                page_end: None,
                block_types: Vec::new(),
            },
            Chunk {
                index: 3,
                heading_path: vec![String::from("第二章")],
                section_label: None,
                content: String::from("子块 B1"),
                token_count: Some(5),
                char_start: Some(6),
                char_end: Some(8),
                chunk_level: Some(ChunkLevel::Child),
                parent_index: Some(2),
                section_labels: Vec::new(),
                page_start: None,
                page_end: None,
                block_types: Vec::new(),
            },
        ];

        let out = JsonlEmitter::default()
            .emit(&doc, Some(&chunks), &report)
            .expect("parent-child jsonl");
        let parsed: Vec<serde_json::Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid line"))
            .collect();
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0]["schema_version"], JSONL_SCHEMA_VERSION);
        assert_eq!(parsed[0]["chunk_level"], "parent");
        assert!(parsed[0].get("parent_chunk_id").is_none());
        assert!(parsed[0].get("prev_chunk_id").is_none());
        assert_eq!(parsed[0]["next_chunk_id"], parsed[2]["chunk_id"]);

        assert_eq!(parsed[1]["chunk_level"], "child");
        assert_eq!(parsed[1]["parent_chunk_id"], parsed[0]["chunk_id"]);
        assert!(parsed[1].get("prev_chunk_id").is_none());
        assert_eq!(parsed[1]["next_chunk_id"], parsed[3]["chunk_id"]);

        assert_eq!(parsed[2]["chunk_level"], "parent");
        assert_eq!(parsed[2]["prev_chunk_id"], parsed[0]["chunk_id"]);
        assert!(parsed[2].get("next_chunk_id").is_none());

        assert_eq!(parsed[3]["chunk_level"], "child");
        assert_eq!(parsed[3]["parent_chunk_id"], parsed[2]["chunk_id"]);
        assert_eq!(parsed[3]["prev_chunk_id"], parsed[1]["chunk_id"]);
        assert!(parsed[3].get("next_chunk_id").is_none());
    }
}

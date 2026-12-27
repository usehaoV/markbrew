use crate::error::CoreError;
use crate::ir::{Document, FormatKind};
use crate::limits::Limits;
use crate::parser::md_blocks::markdown_to_blocks;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

/// 纯文本 / Markdown 离线解析器：容错解码并映射为统一 `Document` IR。
pub struct TxtParser;

impl FormatParser for TxtParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Txt, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        doc.blocks = markdown_to_blocks(&text);
        Ok(doc)
    }
}

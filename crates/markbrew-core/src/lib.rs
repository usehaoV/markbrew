pub mod chunker;
pub mod emitter;
pub mod error;
pub mod hidden;
pub mod inspect;
pub mod ir;
pub mod limits;
pub mod ocr;
pub mod parser;
pub mod pipeline;
pub mod sniffer;
pub mod text;
pub mod tokens;
pub mod traits;
pub mod transform;

pub use chunker::{ChunkOptions, chunk_document};
pub use emitter::json::JsonEmitter;
pub use emitter::jsonl::JsonlEmitter;
pub use emitter::markdown::MarkdownEmitter;
pub use error::CoreError;
pub use hidden::{build_hidden_blocked_error, should_fail_on_hidden, summarize_hidden};
pub use inspect::{
    InspectDeepInfo, InspectOptions, InspectReport, OutlineEntry, PdfInspectInfo,
    SecurityInspectInfo, ZipInspectInfo, inspect_bytes, inspect_file,
};
pub use ir::{
    Block, Chunk, ChunkLevel, CnFormatStats, DocMeta, Document, FormatKind, HiddenAction,
    HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy, HiddenSummary, ModelEstimate,
    PipelineReport, RedactionFinding, RedactionReport, TokenReport, TrackChangesMode,
};
pub use limits::Limits;
pub use ocr::{
    DEFAULT_OCR_CONCURRENCY, DEFAULT_OCR_MAX_PAGES, DEFAULT_OCR_MIN_CHARS, OcrDryRunPage,
    OcrDryRunReport, OcrPageImage, OcrPageRequest, OcrProvider, PdfOcrOptions,
};
pub use parser::html::normalize_ocr_markdown;
pub use parser::pdf::{PageRange, parse_page_ranges, plan_pdf_ocr_dry_run};
pub use pipeline::{
    PipelineOptions, PipelineOutput, convert_bytes, convert_bytes_with_ocr, convert_file,
    convert_file_with_ocr,
};
pub use tokens::{TokenEncoding, count_tokens_for_chunking, meter_tokens};
pub use traits::{Emitter, FormatParser, ParseContext, TransformPass};
pub use transform::cn_format::{CnFormatOptions, CnFormatPass, format_chinese_text};
pub use transform::redact::{RedactPass, redact_sensitive_data};
pub use transform::strip_links::{StripLinksPass, strip_markdown_links};

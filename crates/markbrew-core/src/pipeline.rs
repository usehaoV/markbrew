use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::chunker::{ChunkOptions, chunk_document};
use crate::emitter::markdown::MarkdownEmitter;
use crate::error::CoreError;
use crate::hidden::{build_hidden_blocked_error, should_fail_on_hidden, summarize_hidden};
use crate::ir::{Chunk, Document, FormatKind, HiddenPolicy, PipelineReport, TrackChangesMode};
use crate::limits::Limits;
use crate::ocr::PdfOcrOptions;
use crate::parser::parse_by_format_with_context_and_ocr;
use crate::parser::pdf::parse_page_ranges;
use crate::sniffer::detect_format;
use crate::text::sha256_hex;
use crate::tokens::{TokenEncoding, meter_tokens};
use crate::traits::{Emitter, ParseContext, TransformPass};
use crate::transform::cn_format::{CnFormatOptions, CnFormatPass};
use crate::transform::redact::RedactPass;
use crate::transform::strip_links::StripLinksPass;

/// 高阶转换与净化管道配置。
#[derive(Debug, Clone)]
pub struct PipelineOptions {
    pub format_override: Option<FormatKind>,
    pub pages: Option<String>,
    pub frontmatter: bool,
    pub strip_links: bool,
    pub clean_cn: bool,
    pub cn_options: CnFormatOptions,
    pub redact: bool,
    pub preserve_tables: bool,
    pub count_tokens: bool,
    pub token_encoding: TokenEncoding,
    pub chunk_tokens: Option<usize>,
    pub chunk_parent_tokens: Option<usize>,
    pub chunk_overlap: usize,
    pub chunk_context: bool,
    pub hidden_policy: HiddenPolicy,
    pub fail_on_hidden: bool,
    pub show_hidden: bool,
    pub exclude_notes: bool,
    pub track_changes: TrackChangesMode,
    pub limits: Limits,
}

impl Default for PipelineOptions {
    fn default() -> Self {
        Self {
            format_override: None,
            pages: None,
            frontmatter: false,
            strip_links: false,
            clean_cn: false,
            cn_options: CnFormatOptions::default(),
            redact: false,
            preserve_tables: true,
            count_tokens: false,
            token_encoding: TokenEncoding::default(),
            chunk_tokens: None,
            chunk_parent_tokens: None,
            chunk_overlap: 0,
            chunk_context: false,
            hidden_policy: HiddenPolicy::default(),
            fail_on_hidden: false,
            show_hidden: false,
            exclude_notes: false,
            track_changes: TrackChangesMode::default(),
            limits: Limits::default(),
        }
    }
}

/// 管道执行产物：包含结构化 `Document` IR、最终 Markdown、可选语义切块与详细统计报告。
#[derive(Debug, Clone)]
pub struct PipelineOutput {
    pub document: Document,
    pub markdown: String,
    pub chunks: Option<Vec<Chunk>>,
    pub report: PipelineReport,
}

/// 从内存字节流运行完整离线转换与净化管道（未挂载外部 OCR 路由器）。
pub fn convert_bytes(
    source_name: &str,
    bytes: &[u8],
    opts: &PipelineOptions,
) -> Result<PipelineOutput, CoreError> {
    convert_bytes_with_ocr(source_name, bytes, opts, None)
}

/// 从内存字节流运行完整转换与净化管道（可显式传入外部 OCR 路由器，默认不启用）。
pub fn convert_bytes_with_ocr(
    source_name: &str,
    bytes: &[u8],
    opts: &PipelineOptions,
    ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<PipelineOutput, CoreError> {
    if bytes.is_empty() {
        return Err(CoreError::EmptyInput);
    }
    if bytes.len() > opts.limits.max_input_bytes {
        return Err(CoreError::InputTooLarge {
            limit: opts.limits.max_input_bytes,
            actual: bytes.len(),
        });
    }
    if opts.chunk_overlap > 0 && opts.chunk_tokens.is_none() {
        return Err(CoreError::InvalidOption(String::from(
            "使用 --chunk-overlap 时必须同时指定 --chunk-tokens。",
        )));
    }
    if opts.chunk_context && opts.chunk_tokens.is_none() {
        return Err(CoreError::InvalidOption(String::from(
            "使用 --chunk-context 时必须同时指定 --chunk-tokens。",
        )));
    }
    if let Some(parent_tokens) = opts.chunk_parent_tokens {
        if parent_tokens == 0 {
            return Err(CoreError::InvalidOption(String::from(
                "--chunk-parent-tokens 必须为大于 0 的正整数。",
            )));
        }
        let Some(child_tokens) = opts.chunk_tokens else {
            return Err(CoreError::InvalidOption(String::from(
                "使用 --chunk-parent-tokens 时必须同时指定 --chunk-tokens。",
            )));
        };
        if parent_tokens <= child_tokens {
            return Err(CoreError::InvalidOption(format!(
                "--chunk-parent-tokens ({parent_tokens}) 必须大于 --chunk-tokens ({child_tokens})。"
            )));
        }
    }

    let started = Instant::now();
    let parsed_pages = match opts.pages.as_deref() {
        Some(raw) => Some(parse_page_ranges(raw)?),
        None => None,
    };
    let format = detect_format(source_name, bytes, opts.format_override)?;
    let parse_ctx = ParseContext {
        hidden_policy: opts.hidden_policy,
        capture_hidden_preview: opts.show_hidden,
        exclude_notes: opts.exclude_notes,
        track_changes: opts.track_changes,
    };
    let mut doc = parse_by_format_with_context_and_ocr(
        format,
        bytes,
        source_name,
        &opts.limits,
        parsed_pages.as_deref(),
        &parse_ctx,
        ocr,
    )?;
    doc.meta.sha256 = Some(sha256_hex(bytes));
    let mut report = PipelineReport::default();

    // 在任何正文 Pass / Chunk 之前结算隐藏发现并执行 `--fail-on-hidden` 拦截，避免无效计算与原文泄漏。
    let pending_hidden = std::mem::take(&mut doc.pending_hidden);
    let hidden_summary = summarize_hidden(
        pending_hidden,
        opts.hidden_policy,
        opts.redact,
        &opts.limits,
    );
    if opts.fail_on_hidden
        && let Some(ref summary) = hidden_summary
        && should_fail_on_hidden(summary, opts.hidden_policy)
    {
        return Err(build_hidden_blocked_error(summary));
    }
    report.hidden = hidden_summary;

    // 按固定语义顺序执行 TransformPass：剥离外链 -> 中文排版净化 -> 隐私脱敏
    if opts.strip_links {
        StripLinksPass.apply(&mut doc, &mut report);
    }
    if opts.clean_cn {
        CnFormatPass::new(opts.cn_options).apply(&mut doc, &mut report);
    }
    if opts.redact {
        RedactPass.apply(&mut doc, &mut report);
    }

    let chunks = if let Some(max_tokens) = opts.chunk_tokens {
        Some(chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens,
                parent_max_tokens: opts.chunk_parent_tokens,
                overlap_tokens: opts.chunk_overlap,
                encoding: opts.token_encoding,
                preserve_tables: opts.preserve_tables,
                inject_context: opts.chunk_context,
            },
        )?)
    } else {
        None
    };

    let emitter = MarkdownEmitter {
        preserve_tables: opts.preserve_tables,
        frontmatter: opts.frontmatter,
    };
    let mut markdown = emitter.emit(&doc, chunks.as_deref(), &report)?;

    if let Some(max_chars) = opts.limits.max_output_chars
        && markdown.chars().count() > max_chars
    {
        markdown = markdown.chars().take(max_chars).collect();
        report.truncated = true;
        doc.meta.warnings.push(format!(
            "输出 Markdown 超过 {max_chars} 字符上限，尾部内容已截断。"
        ));
    }

    if opts.count_tokens {
        report.tokens = Some(meter_tokens(&markdown, opts.token_encoding)?);
    }

    let (heading_count, table_count) = doc.count_structures();
    report.char_count = markdown.chars().count();
    report.line_count = if markdown.is_empty() {
        0
    } else {
        markdown.lines().count()
    };
    report.heading_count = heading_count;
    report.table_count = table_count;
    report.elapsed_us = started.elapsed().as_micros();

    Ok(PipelineOutput {
        document: doc,
        markdown,
        chunks,
        report,
    })
}

/// 读取本地文件并执行完整离线转换与净化管道。
pub fn convert_file(path: &Path, opts: &PipelineOptions) -> Result<PipelineOutput, CoreError> {
    convert_file_with_ocr(path, opts, None)
}

/// 读取本地文件并执行完整转换与净化管道（可显式传入外部 OCR 路由器）。
pub fn convert_file_with_ocr(
    path: &Path,
    opts: &PipelineOptions,
    ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<PipelineOutput, CoreError> {
    let meta = fs::metadata(path)?;
    if meta.len() > opts.limits.max_input_bytes as u64 {
        return Err(CoreError::InputTooLarge {
            limit: opts.limits.max_input_bytes,
            actual: usize::try_from(meta.len()).unwrap_or(usize::MAX),
        });
    }
    let bytes = fs::read(path)?;
    let source_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("untitled");
    convert_bytes_with_ocr(source_name, &bytes, opts, ocr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_full_html_pipeline_with_strip_links_cn_format_and_redact() {
        let html = r#"<html><body>
            <h1>测试报告</h1>
            <p>用Rust访问<a href="https://example.com">官方文档</a>, 联系dev@example.com或13800138000即可!</p>
            <pre><code class="language-rust">let token = "sk-1234567890abcdefghij"; // 用Rust写,别改标点!</code></pre>
        </body></html>"#
            .as_bytes();

        let opts = PipelineOptions {
            strip_links: true,
            clean_cn: true,
            redact: true,
            count_tokens: cfg!(feature = "tokens"),
            ..PipelineOptions::default()
        };

        let out = convert_bytes("report.html", html, &opts).expect("pipeline succeeds");
        assert_eq!(out.document.meta.format, FormatKind::Html);
        assert!(
            out.markdown
                .contains("用 Rust 访问官方文档，联系 [REDACTED:EMAIL] 或 [REDACTED:PHONE] 即可！")
        );
        assert!(!out.markdown.contains("https://example.com"));
        assert!(out.markdown.contains("[REDACTED:API_KEY]"));
        assert!(out.markdown.contains("用Rust写,别改标点!"));
        assert_eq!(out.report.links_stripped, 1);
        assert_eq!(
            out.report.redaction.as_ref().map(|r| r.total_redactions),
            Some(3)
        );
        #[cfg(feature = "tokens")]
        assert!(
            out.report
                .tokens
                .as_ref()
                .is_some_and(|t| t.token_count > 0)
        );
    }

    #[test]
    fn respects_configurable_input_limit() {
        let opts = PipelineOptions {
            limits: Limits {
                max_input_bytes: 10,
                ..Limits::default()
            },
            ..PipelineOptions::default()
        };
        let err = convert_bytes("note.txt", b"0123456789abcdef", &opts)
            .expect_err("oversized input should fail");
        assert!(matches!(
            err,
            CoreError::InputTooLarge {
                limit: 10,
                actual: 16
            }
        ));
    }

    #[test]
    fn json_emitter_omits_hidden_field_for_clean_document() {
        let out = convert_bytes(
            "clean.txt",
            b"Hello clean world",
            &PipelineOptions::default(),
        )
        .expect("clean pipeline");
        assert!(out.report.hidden.is_none());
        let json_str = crate::emitter::json::JsonEmitter::default()
            .emit(&out.document, out.chunks.as_deref(), &out.report)
            .expect("emit json");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid json");
        assert!(parsed["report"].get("hidden").is_none());
    }

    #[test]
    fn json_emitter_matches_pipeline_max_output_chars_truncation() {
        let input = "第一段用于触发输出截断的中文测试内容，确保 md 与 json 输出长度完全一致。";
        let opts = PipelineOptions {
            limits: Limits {
                max_output_chars: Some(12),
                ..Limits::default()
            },
            ..PipelineOptions::default()
        };
        let out = convert_bytes("note.txt", input.as_bytes(), &opts).expect("pipeline succeeds");
        assert!(out.report.truncated);
        assert_eq!(out.report.char_count, 12);
        assert_eq!(out.markdown.chars().count(), 12);

        let json_str = crate::emitter::json::JsonEmitter::default()
            .emit(&out.document, out.chunks.as_deref(), &out.report)
            .expect("json emit succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid json");
        assert_eq!(parsed["markdown"].as_str(), Some(out.markdown.as_str()));
        assert_eq!(parsed["report"]["truncated"], true);
        assert_eq!(parsed["report"]["char_count"], 12);
    }

    #[test]
    fn rejects_chunk_context_without_chunk_tokens() {
        let opts = PipelineOptions {
            chunk_context: true,
            ..PipelineOptions::default()
        };
        let err = convert_bytes("note.txt", b"hello", &opts)
            .expect_err("chunk_context without chunk_tokens must fail");
        assert!(matches!(err, CoreError::InvalidOption(_)));
    }
}

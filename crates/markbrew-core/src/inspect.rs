use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::{
    Block, Document, FormatKind, HiddenPolicy, HiddenSummary, RedactionReport, TokenReport,
};
use crate::limits::Limits;
use crate::parser::zip_guard::populate_ooxml_core_meta;
use crate::pipeline::{PipelineOptions, convert_bytes};
use crate::sniffer::detect_format;
use crate::text::sha256_hex;
use crate::tokens::TokenEncoding;

const MAX_OUTLINE_ENTRIES: usize = 200;
#[cfg(feature = "pdf")]
const PDF_SAMPLE_HEAD_PAGES: usize = 3;

/// 文档轻量体检与可选深度检查参数。
#[derive(Debug, Clone)]
pub struct InspectOptions {
    pub format_override: Option<FormatKind>,
    pub deep: bool,
    pub security: bool,
    pub show_hidden: bool,
    pub redact: bool,
    pub count_tokens: bool,
    pub token_encoding: TokenEncoding,
    pub pages: Option<String>,
    pub limits: Limits,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            format_override: None,
            deep: false,
            security: false,
            show_hidden: false,
            redact: false,
            count_tokens: true,
            token_encoding: TokenEncoding::default(),
            pages: None,
            limits: Limits::default(),
        }
    }
}

/// ZIP 归档安全与体量统计（适用于 `.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipInspectInfo {
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub largest_entry_bytes: u64,
    pub encrypted_entries: usize,
    pub exceeds_limits: bool,
}

/// PDF 轻量预检结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfInspectInfo {
    pub page_count: usize,
    pub sampled_pages: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_layer_detected: Option<bool>,
    pub encrypted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// 文档大纲标题条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutlineEntry {
    pub level: u8,
    pub text: String,
}

/// `--deep` 深度解析指标（不含正文原文，避免意外泄露敏感内容）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectDeepInfo {
    pub elapsed_us: u128,
    pub char_count: usize,
    pub line_count: usize,
    pub heading_count: usize,
    pub table_count: usize,
    pub section_count: usize,
    pub outline: Vec<OutlineEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redaction: Option<RedactionReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<TokenReport>,
}

/// `--security` 隐藏内容安全体检结果（不回显正文 Markdown）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityInspectInfo {
    pub full_scan: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<HiddenSummary>,
}

/// `markbrew inspect` 结构化诊断报告。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectReport {
    pub source_name: String,
    pub input_bytes: usize,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<FormatKind>,
    pub supported: bool,
    pub feature_enabled: bool,
    pub encrypted: bool,
    pub needs_ocr: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zip: Option<ZipInspectInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf: Option<PdfInspectInfo>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep: Option<InspectDeepInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityInspectInfo>,
}

/// 对内存字节流执行离线轻量体检（可选 `--deep` 触发完整解析与统计）。
pub fn inspect_bytes(
    source_name: &str,
    bytes: &[u8],
    opts: &InspectOptions,
) -> Result<InspectReport, CoreError> {
    if bytes.is_empty() {
        return Err(CoreError::EmptyInput);
    }
    if bytes.len() > opts.limits.max_input_bytes {
        return Err(CoreError::InputTooLarge {
            limit: opts.limits.max_input_bytes,
            actual: bytes.len(),
        });
    }

    let mut report = InspectReport {
        source_name: source_name.to_string(),
        input_bytes: bytes.len(),
        sha256: sha256_hex(bytes),
        format: None,
        supported: false,
        feature_enabled: true,
        encrypted: false,
        needs_ocr: false,
        title: None,
        author: None,
        created_at: None,
        zip: None,
        pdf: None,
        warnings: Vec::new(),
        error: None,
        deep: None,
        security: None,
    };

    let format = match detect_format(source_name, bytes, opts.format_override) {
        Ok(kind) => kind,
        Err(err) => {
            let msg = err.to_string();
            report.warnings.push(msg.clone());
            report.error = Some(msg);
            return Ok(report);
        }
    };

    report.format = Some(format);
    report.supported = true;

    match format {
        FormatKind::Docx
        | FormatKind::Xlsx
        | FormatKind::Pptx
        | FormatKind::Epub
        | FormatKind::Odt => {
            inspect_zip(format, bytes, &opts.limits, &mut report);
        }
        FormatKind::Pdf => {
            inspect_pdf(bytes, &mut report);
        }
        _ => {}
    }

    if opts.deep && report.supported && !report.encrypted {
        run_deep_inspect(source_name, bytes, opts, &mut report);
    }

    if opts.security && report.supported && !report.encrypted {
        run_security_inspect(source_name, bytes, opts, &mut report);
    }

    Ok(report)
}

/// 读取本地文件并执行离线轻量体检。
pub fn inspect_file(path: &Path, opts: &InspectOptions) -> Result<InspectReport, CoreError> {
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
    inspect_bytes(source_name, &bytes, opts)
}

fn inspect_zip(format: FormatKind, bytes: &[u8], limits: &Limits, report: &mut InspectReport) {
    let mut archive = match ZipArchive::new(Cursor::new(bytes)) {
        Ok(a) => a,
        Err(err) => {
            let msg = format!("压缩文档结构损坏或无法打开：{err}");
            report.supported = false;
            report.warnings.push(msg.clone());
            report.error = Some(msg);
            return;
        }
    };

    let entry_count = archive.len();
    let mut total_uncompressed_bytes = 0u64;
    let mut largest_entry_bytes = 0u64;
    let mut encrypted_entries = 0usize;
    let mut exceeds_limits = entry_count > limits.max_zip_entries;

    if exceeds_limits {
        report.warnings.push(format!(
            "文档内部条目过多（{entry_count} > {}），已触发安全预警。",
            limits.max_zip_entries
        ));
    }

    let mut scratch = [0u8; 8192];
    let mut read_aborted = false;

    for idx in 0..entry_count {
        let mut entry = match archive.by_index(idx) {
            Ok(file) => file,
            Err(zip::result::ZipError::UnsupportedArchive(msg))
                if msg.to_ascii_lowercase().contains("password")
                    || msg.to_ascii_lowercase().contains("encrypt") =>
            {
                encrypted_entries += 1;
                continue;
            }
            Err(err) => {
                let msg = format!("无法读取压缩条目：{err}");
                report.supported = false;
                report.warnings.push(msg.clone());
                report.error = Some(msg);
                break;
            }
        };

        if entry.encrypted() {
            encrypted_entries += 1;
            continue;
        }
        if entry.is_dir() {
            continue;
        }

        let declared_size = entry.size();
        if declared_size > largest_entry_bytes {
            largest_entry_bytes = declared_size;
        }
        if declared_size > limits.max_zip_single_entry_bytes {
            exceeds_limits = true;
            read_aborted = true;
            report.warnings.push(format!(
                "单条解压声明体积超过安全上限（{declared_size} > {} 字节）。",
                limits.max_zip_single_entry_bytes
            ));
            continue;
        }
        if read_aborted {
            total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(declared_size);
            if total_uncompressed_bytes > limits.max_zip_total_uncompressed_bytes {
                exceeds_limits = true;
            }
            continue;
        }

        let mut entry_read = 0u64;
        let mut limited = (&mut entry).take(limits.max_zip_single_entry_bytes.saturating_add(1));
        loop {
            match limited.read(&mut scratch) {
                Ok(0) => break,
                Ok(n) => {
                    entry_read = entry_read.saturating_add(n as u64);
                    total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(n as u64);
                    if entry_read > largest_entry_bytes {
                        largest_entry_bytes = entry_read;
                    }
                    if entry_read > limits.max_zip_single_entry_bytes {
                        exceeds_limits = true;
                        read_aborted = true;
                        report.warnings.push(format!(
                            "单条解压实际体积超过安全上限（{} 字节），已停止继续解压体检。",
                            limits.max_zip_single_entry_bytes
                        ));
                        break;
                    }
                    if total_uncompressed_bytes > limits.max_zip_total_uncompressed_bytes {
                        exceeds_limits = true;
                        read_aborted = true;
                        report.warnings.push(format!(
                            "累计解压实际体积超过安全上限（{} 字节），已停止继续解压体检。",
                            limits.max_zip_total_uncompressed_bytes
                        ));
                        break;
                    }
                }
                Err(err) => {
                    let msg = format!("解压校验失败：{err}");
                    report.supported = false;
                    report.warnings.push(msg.clone());
                    report.error = Some(msg);
                    read_aborted = true;
                    break;
                }
            }
        }
    }

    if encrypted_entries > 0 {
        report.encrypted = true;
        report.supported = false;
        let msg = format!("文档包含 {encrypted_entries} 个加密条目，无法离线解析。");
        report.warnings.push(msg.clone());
        report.error = Some(msg);
    } else if exceeds_limits {
        report.supported = false;
        if report.error.is_none() {
            report.error = Some(String::from("压缩文档超出安全预检上限。"));
        }
    } else if matches!(
        format,
        FormatKind::Docx | FormatKind::Xlsx | FormatKind::Pptx
    ) {
        let mut temp_doc = Document::new(report.source_name.clone(), format, report.input_bytes);
        populate_ooxml_core_meta(&mut archive, limits, &mut temp_doc.meta);
        report.title = temp_doc.meta.title;
        report.author = temp_doc.meta.author;
        report.created_at = temp_doc.meta.created_at;
    }

    report.zip = Some(ZipInspectInfo {
        entry_count,
        total_uncompressed_bytes,
        largest_entry_bytes,
        encrypted_entries,
        exceeds_limits,
    });
}

#[cfg(feature = "pdf")]
fn inspect_pdf(bytes: &[u8], report: &mut InspectReport) {
    use pdf_oxide::PdfDocument;

    use crate::parser::pdf::map_pdf_error;

    let pdf_doc = match PdfDocument::from_bytes(bytes.to_vec()).map_err(map_pdf_error) {
        Ok(doc) => doc,
        Err(CoreError::EncryptedOrProtected(msg)) => {
            report.encrypted = true;
            report.supported = false;
            report.warnings.push(msg.clone());
            report.error = Some(msg);
            report.pdf = Some(PdfInspectInfo {
                page_count: 0,
                sampled_pages: 0,
                text_layer_detected: None,
                encrypted: true,
                title: None,
                author: None,
                created_at: None,
            });
            return;
        }
        Err(err) => {
            let msg = err.to_string();
            report.supported = false;
            report.warnings.push(msg.clone());
            report.error = Some(msg);
            return;
        }
    };

    let page_count = match pdf_doc.page_count().map_err(map_pdf_error) {
        Ok(count) => count,
        Err(err) => {
            let msg = err.to_string();
            report.supported = false;
            report.warnings.push(msg.clone());
            report.error = Some(msg);
            return;
        }
    };

    if page_count == 0 {
        let msg = String::from("PDF 结构损坏或不包含任何有效页面（0 页）。");
        report.supported = false;
        report.warnings.push(msg.clone());
        report.error = Some(msg);
        return;
    }

    let (title, author, created_at) = match pdf_doc.document_info() {
        Ok(info) => (
            info.title
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            info.author
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            info.creation_date
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        ),
        Err(_) => (None, None, None),
    };

    // 抽样最多 5 页（前 3 页；若均无文本层且总页数 > 3，补抽中间页与末页）判断是否存在可用文本层。
    // 使用 pdf_oxide 0.3.83+ 的单页 `has_text_layer`：跳过整文档页眉页脚扫描与 Markdown 渲染，
    // 且不会把空文本对象、纯空格、裁剪路径或画布外文本误判为可用文本层。
    let mut sample_indices: Vec<usize> = (0..page_count.min(PDF_SAMPLE_HEAD_PAGES)).collect();
    if page_count > PDF_SAMPLE_HEAD_PAGES {
        for extra_idx in [page_count / 2, page_count - 1] {
            if extra_idx >= PDF_SAMPLE_HEAD_PAGES && !sample_indices.contains(&extra_idx) {
                sample_indices.push(extra_idx);
            }
        }
    }

    let mut text_found = false;
    let mut sampled_pages = 0usize;

    for idx in sample_indices {
        sampled_pages += 1;
        match pdf_doc.has_text_layer(idx) {
            Ok(true) => {
                text_found = true;
                break;
            }
            Ok(false) => {}
            Err(err) => {
                if let CoreError::EncryptedOrProtected(msg) = map_pdf_error(err) {
                    report.encrypted = true;
                    report.supported = false;
                    report.warnings.push(msg.clone());
                    report.error = Some(msg);
                    report.pdf = Some(PdfInspectInfo {
                        page_count,
                        sampled_pages,
                        text_layer_detected: None,
                        encrypted: true,
                        title,
                        author,
                        created_at,
                    });
                    return;
                }
            }
        }
    }

    if !text_found {
        report.needs_ocr = true;
        report.warnings.push(format!(
            "抽样检查 {sampled_pages}/{page_count} 页均未检测到可用文本层（疑似扫描件），建议先 OCR 后再转换。"
        ));
    }

    report.title = title.clone();
    report.author = author.clone();
    report.created_at = created_at.clone();
    report.pdf = Some(PdfInspectInfo {
        page_count,
        sampled_pages,
        text_layer_detected: Some(text_found),
        encrypted: false,
        title,
        author,
        created_at,
    });
}

#[cfg(not(feature = "pdf"))]
fn inspect_pdf(_bytes: &[u8], report: &mut InspectReport) {
    report.feature_enabled = false;
    report.supported = false;
    let msg = String::from(
        "当前构建未启用 pdf 特性，无法检查 PDF 页数或文本层（请使用默认构建或添加 `--features pdf`）。",
    );
    report.warnings.push(msg.clone());
    report.error = Some(msg);
}

fn run_deep_inspect(
    source_name: &str,
    bytes: &[u8],
    opts: &InspectOptions,
    report: &mut InspectReport,
) {
    let pipeline_opts = PipelineOptions {
        format_override: opts.format_override,
        pages: opts.pages.clone(),
        redact: opts.redact,
        count_tokens: opts.count_tokens && cfg!(feature = "tokens"),
        token_encoding: opts.token_encoding,
        limits: opts.limits,
        ..PipelineOptions::default()
    };

    match convert_bytes(source_name, bytes, &pipeline_opts) {
        Ok(output) => {
            if report.format == Some(FormatKind::Pdf) {
                report.needs_ocr = false;
                if let Some(ref mut pdf) = report.pdf {
                    pdf.text_layer_detected = Some(true);
                }
            }
            if report.title.is_none() {
                report.title = output.document.meta.title.clone();
            }
            if report.author.is_none() {
                report.author = output.document.meta.author.clone();
            }
            if report.created_at.is_none() {
                report.created_at = output.document.meta.created_at.clone();
            }
            for w in &output.document.meta.warnings {
                if !report.warnings.contains(w) {
                    report.warnings.push(w.clone());
                }
            }

            let outline = extract_outline(&output.document);
            report.deep = Some(InspectDeepInfo {
                elapsed_us: output.report.elapsed_us,
                char_count: output.report.char_count,
                line_count: output.report.line_count,
                heading_count: output.report.heading_count,
                table_count: output.report.table_count,
                section_count: output.document.meta.section_count,
                outline,
                title: output.document.meta.title,
                author: output.document.meta.author,
                created_at: output.document.meta.created_at,
                redaction: output.report.redaction,
                tokens: output.report.tokens,
            });
        }
        Err(CoreError::NeedsOcr { hint, pages }) => {
            report.needs_ocr = true;
            if let Some(ref mut pdf) = report.pdf {
                pdf.text_layer_detected = Some(false);
            }
            let msg = format!("PDF 包含 {pages} 页但未提取到可用文本层：{hint}");
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
        Err(CoreError::EncryptedOrProtected(msg)) => {
            report.encrypted = true;
            report.supported = false;
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
        Err(err) => {
            let msg = err.to_string();
            report.supported = false;
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
    }
}

fn run_security_inspect(
    source_name: &str,
    bytes: &[u8],
    opts: &InspectOptions,
    report: &mut InspectReport,
) {
    let supports_layout_audit = matches!(
        report.format,
        Some(
            FormatKind::Docx
                | FormatKind::Xlsx
                | FormatKind::Pptx
                | FormatKind::Html
                | FormatKind::Epub
                | FormatKind::Pdf
        )
    );

    if !supports_layout_audit {
        report.security = Some(SecurityInspectInfo {
            full_scan: false,
            hidden: None,
        });
        let msg = String::from("该格式不支持版式隐藏审计（纯文本或结构化文本按原样处理）。");
        if !report.warnings.contains(&msg) {
            report.warnings.push(msg);
        }
        return;
    }

    let pipeline_opts = PipelineOptions {
        format_override: opts.format_override,
        pages: opts.pages.clone(),
        hidden_policy: HiddenPolicy::Keep,
        show_hidden: opts.show_hidden,
        redact: opts.redact,
        count_tokens: false,
        limits: opts.limits,
        ..PipelineOptions::default()
    };

    match convert_bytes(source_name, bytes, &pipeline_opts) {
        Ok(output) => {
            for w in &output.document.meta.warnings {
                if !report.warnings.contains(w) {
                    report.warnings.push(w.clone());
                }
            }
            report.security = Some(SecurityInspectInfo {
                full_scan: true,
                hidden: output.report.hidden,
            });
        }
        Err(CoreError::NeedsOcr { hint, pages }) => {
            report.needs_ocr = true;
            if let Some(ref mut pdf) = report.pdf {
                pdf.text_layer_detected = Some(false);
            }
            let msg = format!("PDF 包含 {pages} 页但未提取到可用文本层：{hint}");
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
        Err(CoreError::EncryptedOrProtected(msg)) => {
            report.encrypted = true;
            report.supported = false;
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
        Err(err) => {
            let msg = err.to_string();
            report.supported = false;
            if !report.warnings.contains(&msg) {
                report.warnings.push(msg.clone());
            }
            report.error = Some(msg);
        }
    }
}

fn extract_outline(doc: &Document) -> Vec<OutlineEntry> {
    doc.blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading { level, text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(OutlineEntry {
                        level: *level,
                        text: trimmed.to_string(),
                    })
                }
            }
            _ => None,
        })
        .take(MAX_OUTLINE_ENTRIES)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_markdown_lightweight_and_deep_without_echoing_secrets() {
        let content = "# 标题一\n\n联系邮箱 dev@example.com，手机 13800138000。\n\n## 子标题\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
        let light = inspect_bytes("note.md", content.as_bytes(), &InspectOptions::default())
            .expect("light inspect succeeds");
        assert_eq!(light.format, Some(FormatKind::Txt));
        assert!(light.supported);
        assert!(!light.encrypted);
        assert!(!light.needs_ocr);
        assert_eq!(light.sha256.len(), 64);
        assert!(light.deep.is_none());

        let deep_opts = InspectOptions {
            deep: true,
            redact: true,
            ..InspectOptions::default()
        };
        let deep = inspect_bytes("note.md", content.as_bytes(), &deep_opts)
            .expect("deep inspect succeeds");
        let deep_info = deep.deep.expect("deep info populated");
        assert_eq!(deep_info.outline.len(), 2);
        assert_eq!(deep_info.outline[0].text, "标题一");
        assert_eq!(deep_info.table_count, 1);
        let redaction = deep_info
            .redaction
            .as_ref()
            .expect("redaction stats populated");
        assert_eq!(redaction.total_redactions, 2);
        let serialized = serde_json::to_string(&deep_info).expect("serialize deep info");
        assert!(!serialized.contains("dev@example.com"));
        assert!(!serialized.contains("13800138000"));
    }

    #[test]
    fn reports_unsupported_format_and_binary_payload_as_diagnostic() {
        let unsupported = inspect_bytes("legacy.doc", b"dummy", &InspectOptions::default())
            .expect("inspect returns diagnostic report");
        assert!(!unsupported.supported);
        assert!(unsupported.error.is_some());

        let binary = inspect_bytes("data.txt", b"abc\0def", &InspectOptions::default())
            .expect("inspect returns diagnostic report");
        assert!(!binary.supported);
        assert!(binary.error.is_some());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn inspects_scanned_and_normal_pdf_fixtures() {
        let scanned_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/pdf/09_scanned_image_only.pdf");
        let scanned =
            inspect_file(&scanned_path, &InspectOptions::default()).expect("inspect scanned pdf");
        assert_eq!(scanned.format, Some(FormatKind::Pdf));
        assert!(scanned.supported);
        assert!(scanned.needs_ocr);
        assert_eq!(
            scanned.pdf.as_ref().and_then(|p| p.text_layer_detected),
            Some(false)
        );

        let mixed_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/pdf/03_cn_en_mixed.pdf");
        let mixed =
            inspect_file(&mixed_path, &InspectOptions::default()).expect("inspect mixed pdf");
        assert_eq!(mixed.format, Some(FormatKind::Pdf));
        assert!(mixed.supported);
        assert!(!mixed.needs_ocr);
        assert_eq!(
            mixed.pdf.as_ref().and_then(|p| p.text_layer_detected),
            Some(true)
        );
    }

    #[cfg(feature = "pdf")]
    fn build_minimal_pdf(content_stream: &str) -> Vec<u8> {
        let mut out = Vec::from(b"%PDF-1.4\n".as_slice());
        let mut offsets = vec![0usize];

        let mut push_obj = |id: usize, body: &str| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
        };

        push_obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        push_obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        push_obj(
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        );
        push_obj(4, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        push_obj(
            5,
            &format!(
                "<< /Length {} >>\nstream\n{content_stream}\nendstream",
                content_stream.len()
            ),
        );

        let xref_offset = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        out
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn inspect_pdf_treats_empty_whitespace_clipped_and_offpage_text_as_no_text_layer() {
        let non_visible_cases = [
            ("empty_text_object.pdf", "BT ET"),
            (
                "whitespace_only.pdf",
                "BT /F1 12 Tf 72 700 Td (     ) Tj ET",
            ),
            (
                "offpage_only.pdf",
                "BT /F1 12 Tf 900 900 Td (OFF_PAGE) Tj ET",
            ),
            (
                "clipped_only.pdf",
                "q 0 0 1 1 re W n BT /F1 12 Tf 72 580 Td (CLIPPED) Tj ET Q",
            ),
        ];

        for (name, stream) in non_visible_cases {
            let bytes = build_minimal_pdf(stream);
            let report =
                inspect_bytes(name, &bytes, &InspectOptions::default()).expect("inspect succeeds");
            assert_eq!(report.format, Some(FormatKind::Pdf), "case {name}");
            assert!(report.supported, "case {name}");
            assert!(report.needs_ocr, "case {name} should require OCR");
            assert_eq!(
                report.pdf.as_ref().and_then(|p| p.text_layer_detected),
                Some(false),
                "case {name} should not detect usable text layer"
            );
        }

        let visible_pdf = build_minimal_pdf("BT /F1 12 Tf 72 700 Td (Hello markbrew) Tj ET");
        let visible = inspect_bytes("visible.pdf", &visible_pdf, &InspectOptions::default())
            .expect("inspect visible pdf");
        assert!(!visible.needs_ocr);
        assert_eq!(
            visible.pdf.as_ref().and_then(|p| p.text_layer_detected),
            Some(true)
        );
    }
}

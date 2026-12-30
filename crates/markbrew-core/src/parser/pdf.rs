use crate::error::CoreError;
use crate::ir::Document;
use crate::limits::Limits;
#[cfg(feature = "pdf")]
use crate::ocr::{OcrDryRunPage, OcrPageImage, OcrPageRequest};
use crate::ocr::{OcrDryRunReport, PdfOcrOptions};
use crate::traits::{FormatParser, ParseContext};

#[cfg(feature = "pdf")]
use crate::ir::{
    Block, FormatKind, HiddenAction, HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy,
};
#[cfg(feature = "pdf")]
use crate::parser::md_blocks::markdown_to_blocks;
#[cfg(feature = "pdf")]
use crate::sniffer::is_pdf_magic;

/// 单次 PDF 解析默认最大页数防线（防止恶意超大规模页面文档导致内存与耗时失控）。
#[cfg(feature = "pdf")]
const MAX_PDF_PAGES: usize = 2000;

/// 单段 1-indexed 闭区间页码范围（例如 `1-3` 或单页 `5`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRange {
    pub start: usize,
    pub end: usize,
}

/// 解析用户传入的页码范围表达式（如 `"1-3,5,8-10"`）。
pub fn parse_page_ranges(spec: &str) -> Result<Vec<PageRange>, CoreError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidOption(String::from(
            "`--pages` 不能为空，示例：`1-3,5`。",
        )));
    }

    let mut ranges = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(CoreError::InvalidOption(format!(
                "无效的 `--pages` 语法：「{spec}」（存在空页码片段）。"
            )));
        }
        if let Some((raw_start, raw_end)) = token.split_once('-') {
            let start = parse_positive_page(raw_start.trim(), token)?;
            let end = parse_positive_page(raw_end.trim(), token)?;
            if end < start {
                return Err(CoreError::InvalidOption(format!(
                    "无效的页码范围「{token}」：结束页不能小于起始页。"
                )));
            }
            ranges.push(PageRange { start, end });
        } else {
            let page = parse_positive_page(token, token)?;
            ranges.push(PageRange {
                start: page,
                end: page,
            });
        }
    }

    Ok(ranges)
}

fn parse_positive_page(raw: &str, token: &str) -> Result<usize, CoreError> {
    let page = raw.parse::<usize>().map_err(|_| {
        CoreError::InvalidOption(format!(
            "无效的页码「{token}」：仅支持正整数与 `-` / `,`（示例：`1-3,5`）。"
        ))
    })?;
    if page == 0 {
        return Err(CoreError::InvalidOption(format!(
            "无效的页码「{token}」：页码从 1 开始，不能为 0。"
        )));
    }
    Ok(page)
}

/// 纯文本层 PDF 离线解析器（基于纯 Rust `pdf_oxide` 精简特性，零 Python / 零 ONNX）。
pub struct PdfParser;

impl FormatParser for PdfParser {
    fn parse(
        &self,
        bytes: &[u8],
        source_name: &str,
        limits: &Limits,
    ) -> Result<Document, CoreError> {
        parse_pdf_with_pages_and_context(bytes, source_name, limits, None, &ParseContext::default())
    }

    fn parse_with_context(
        &self,
        bytes: &[u8],
        source_name: &str,
        limits: &Limits,
        ctx: &ParseContext,
    ) -> Result<Document, CoreError> {
        parse_pdf_with_pages_and_context(bytes, source_name, limits, None, ctx)
    }
}

/// 按可选页码范围解析 PDF 文档（`pages = None` 时提取全部页面，受安全上限保护）。
pub fn parse_pdf_with_pages(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
) -> Result<Document, CoreError> {
    parse_pdf_with_pages_and_context(bytes, source_name, limits, pages, &ParseContext::default())
}

/// 按可选页码范围与可见性上下文解析 PDF 文档。
pub fn parse_pdf_with_pages_and_context(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
    ctx: &ParseContext,
) -> Result<Document, CoreError> {
    parse_pdf_with_pages_and_ocr(bytes, source_name, limits, pages, ctx, None)
}

/// 按可选页码范围、可见性上下文与外部 OCR 路由器解析 PDF 文档。
pub fn parse_pdf_with_pages_and_ocr(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
    ctx: &ParseContext,
    ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<Document, CoreError> {
    parse_pdf_impl(bytes, source_name, limits, pages, ctx, ocr)
}

/// 离线预估 PDF 中将被外部 OCR 路由命中的扫描页与待发送图像体积（不发出任何网络请求）。
pub fn plan_pdf_ocr_dry_run(
    bytes: &[u8],
    limits: &Limits,
    pages: Option<&[PageRange]>,
    min_chars: usize,
) -> Result<OcrDryRunReport, CoreError> {
    plan_pdf_ocr_dry_run_impl(bytes, limits, pages, min_chars)
}

#[cfg(feature = "pdf")]
enum PageDraft {
    Text { page_idx: usize, trimmed_md: String },
    Ocr { page_idx: usize, markdown: String },
}

#[cfg(feature = "pdf")]
fn extract_main_page_image(
    pdf_doc: &pdf_oxide::PdfDocument,
    page_idx: usize,
) -> Result<Option<OcrPageImage>, CoreError> {
    use pdf_oxide::extractors::images::PdfFilter;

    let handles = pdf_doc
        .page_image_handles(page_idx)
        .map_err(map_pdf_error)?;
    let Some(best) = handles
        .into_iter()
        .filter(|h| h.width > 0 && h.height > 0)
        .max_by_key(|h| u64::from(h.width).saturating_mul(u64::from(h.height)))
    else {
        return Ok(None);
    };

    // 单纯 RGB/灰度 JPEG 且无遮罩/自定义 Decode 数组时直接透传原始字节，避免无谓解码重编码
    let can_passthrough_jpeg = !best.has_smask
        && !best.has_mask
        && !best.image_mask
        && best.decode_array.is_none()
        && best.color_space.components() != 4;
    if can_passthrough_jpeg
        && let Ok(encoded) = best.encoded_bytes()
        && matches!(encoded.codec, Some(PdfFilter::DCTDecode))
        && encoded.data.starts_with(&[0xFF, 0xD8, 0xFF])
    {
        return Ok(Some(OcrPageImage {
            page_index: page_idx,
            width: best.width,
            height: best.height,
            mime_type: "image/jpeg",
            bytes: encoded.data,
        }));
    }

    let decoded = best.decode().map_err(map_pdf_error)?;
    let png_bytes = decoded.to_png_bytes().map_err(map_pdf_error)?;
    Ok(Some(OcrPageImage {
        page_index: page_idx,
        width: decoded.width(),
        height: decoded.height(),
        mime_type: "image/png",
        bytes: png_bytes,
    }))
}

#[cfg(feature = "pdf")]
fn page_has_usable_image(pdf_doc: &pdf_oxide::PdfDocument, page_idx: usize) -> bool {
    pdf_doc
        .page_image_handles(page_idx)
        .map(|handles| handles.iter().any(|h| h.width > 0 && h.height > 0))
        .unwrap_or(false)
}

#[cfg(feature = "pdf")]
fn run_ocr_requests_concurrent(
    requests: Vec<OcrPageRequest>,
    provider: &dyn crate::ocr::OcrProvider,
    concurrency: usize,
) -> Result<Vec<(usize, String)>, CoreError> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let workers = concurrency.clamp(1, 8).min(requests.len());
    if workers == 1 {
        let mut results = Vec::with_capacity(requests.len());
        for req in requests {
            let page_idx = req.image.page_index;
            let md = provider.recognize_page(&req)?;
            results.push((page_idx, md));
        }
        return Ok(results);
    }

    let queue = Mutex::new(requests.into_iter());
    let results: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    let first_err: Mutex<Option<CoreError>> = Mutex::new(None);
    let aborted = AtomicBool::new(false);

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    if aborted.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = queue.lock().ok().and_then(|mut it| it.next());
                    let Some(req) = next else {
                        break;
                    };
                    let page_idx = req.image.page_index;
                    match provider.recognize_page(&req) {
                        Ok(md) => {
                            if let Ok(mut out) = results.lock() {
                                out.push((page_idx, md));
                            }
                        }
                        Err(err) => {
                            aborted.store(true, Ordering::Relaxed);
                            if let Ok(mut slot) = first_err.lock()
                                && slot.is_none()
                            {
                                *slot = Some(err);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().unwrap_or(None) {
        return Err(err);
    }
    Ok(results.into_inner().unwrap_or_default())
}

#[cfg(feature = "pdf")]
fn parse_pdf_impl(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
    ctx: &ParseContext,
    ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<Document, CoreError> {
    use std::collections::HashMap;

    use pdf_oxide::PdfDocument;

    if bytes.is_empty() {
        return Err(CoreError::EmptyInput);
    }
    if bytes.len() > limits.max_input_bytes {
        return Err(CoreError::InputTooLarge {
            limit: limits.max_input_bytes,
            actual: bytes.len(),
        });
    }
    if !is_pdf_magic(bytes) {
        return Err(CoreError::InvalidMagic {
            expected: "PDF (%PDF-)",
            detail: String::from("文件头缺少 %PDF- 魔数，不是有效的 PDF 文档。"),
        });
    }

    let pdf_doc = PdfDocument::from_bytes(bytes.to_vec()).map_err(map_pdf_error)?;
    let total_pages = pdf_doc.page_count().map_err(map_pdf_error)?;

    if total_pages == 0 {
        return Err(CoreError::ParseError {
            format: "PDF",
            detail: String::from("PDF 结构损坏或不包含任何有效页面（0 页）。"),
        });
    }

    let mut doc = Document::new(source_name.to_string(), FormatKind::Pdf, bytes.len());
    doc.meta.page_count = Some(total_pages);
    if let Ok(info) = pdf_doc.document_info() {
        doc.meta.title = info
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        doc.meta.author = info
            .author
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        doc.meta.created_at = info
            .creation_date
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }

    let selected_indices = resolve_page_indices(total_pages, pages, &mut doc.meta.warnings)?;

    let mut extracted_text_chars = 0usize;
    let mut non_empty_pages = 0usize;
    let mut table_trunc_warned = false;
    let mut audit_only_warned = false;
    let mut clipped_warned = false;
    let mut span_audit_error_warned = false;
    let show_page_headers = total_pages > 1 || selected_indices.len() > 1;
    let mut page_texts: Vec<(usize, String, usize)> = Vec::with_capacity(selected_indices.len());
    let mut ocr_candidates: Vec<usize> = Vec::new();
    let mut no_image_low_text_pages: Vec<usize> = Vec::new();

    for page_idx in selected_indices {
        match pdf_doc.extract_spans(page_idx) {
            Ok(spans) => {
                let dark_backdrops = collect_non_white_fill_bboxes(&pdf_doc, page_idx, &spans);
                let (page_findings, has_clipped, has_unisolated) =
                    audit_pdf_page_spans(page_idx, &spans, &dark_backdrops, ctx, limits);
                if has_clipped && !clipped_warned {
                    doc.meta.warnings.push(String::from(
                        "PDF 中检测到被裁剪路径隐藏的文本层；底层 pdf_oxide 默认已省略（ClippedText::Omit）。",
                    ));
                    clipped_warned = true;
                }
                if has_unisolated && !audit_only_warned {
                    doc.meta.warnings.push(String::from(
                        "PDF 检测到不可见渲染模式（3/7 Tr）或可疑白字文本；为保留双栏/表格/标题/链接结构，当前仅作审计告警（audit_only），未从正文剥离（可加 --fail-on-hidden 拦截）。",
                    ));
                    audit_only_warned = true;
                }
                doc.pending_hidden.extend(page_findings);
            }
            Err(err) if !span_audit_error_warned => {
                doc.meta.warnings.push(format!(
                    "PDF 隐藏文本层审计跳过部分页面（span 读取失败）：{err}"
                ));
                span_audit_error_warned = true;
            }
            Err(_) => {}
        }

        let page_md = pdf_doc
            .to_markdown(page_idx, &Default::default())
            .map_err(map_pdf_error)?;
        let trimmed = page_md.trim().to_string();
        let non_ws_chars = trimmed.chars().filter(|c| !c.is_whitespace()).count();

        if let Some(ocr_opts) = ocr
            && non_ws_chars < ocr_opts.min_chars
        {
            if page_has_usable_image(&pdf_doc, page_idx) {
                ocr_candidates.push(page_idx);
            } else if non_ws_chars == 0 {
                no_image_low_text_pages.push(page_idx + 1);
            }
        }
        page_texts.push((page_idx, trimmed, non_ws_chars));
    }

    let mut ocr_results_map: HashMap<usize, String> = HashMap::new();
    if let Some(ocr_opts) = ocr {
        if ocr_candidates.len() > ocr_opts.max_pages {
            return Err(CoreError::InvalidOption(format!(
                "待 OCR 扫描页共 {} 页，超过安全上限 `--ocr-max-pages {}`；如确认继续，请显式传入 `--ocr-max-pages {}` 或用 `--pages` 缩小范围。",
                ocr_candidates.len(),
                ocr_opts.max_pages,
                ocr_candidates.len()
            )));
        }

        if !ocr_candidates.is_empty() {
            let sha = crate::text::sha256_hex(bytes);
            let mut requests = Vec::with_capacity(ocr_candidates.len());
            for page_idx in ocr_candidates {
                match extract_main_page_image(&pdf_doc, page_idx)? {
                    Some(image) => {
                        requests.push(OcrPageRequest {
                            page_number: page_idx + 1,
                            doc_sha256: sha.clone(),
                            image,
                        });
                    }
                    None => {
                        no_image_low_text_pages.push(page_idx + 1);
                    }
                }
            }

            if !requests.is_empty() {
                let results =
                    run_ocr_requests_concurrent(requests, ocr_opts.provider, ocr_opts.concurrency)?;
                for (page_idx, md) in results {
                    ocr_results_map.insert(page_idx, md);
                }
            }
        }
    }

    let mut ocr_used_pages: Vec<usize> = Vec::new();
    let mut drafts: Vec<PageDraft> = Vec::with_capacity(page_texts.len());
    for (page_idx, trimmed, _non_ws_chars) in page_texts {
        if let Some(ocr_md) = ocr_results_map.remove(&page_idx) {
            ocr_used_pages.push(page_idx + 1);
            let ocr_trimmed = ocr_md.trim().to_string();
            if !ocr_trimmed.is_empty() {
                drafts.push(PageDraft::Ocr {
                    page_idx,
                    markdown: ocr_trimmed,
                });
            }
        } else if !trimmed.is_empty() {
            drafts.push(PageDraft::Text {
                page_idx,
                trimmed_md: trimmed,
            });
        }
    }

    for draft in drafts {
        let (page_idx, md_for_blocks, is_ocr) = match draft {
            PageDraft::Text {
                page_idx,
                trimmed_md,
            } => (page_idx, trimmed_md, false),
            PageDraft::Ocr { page_idx, markdown } => (page_idx, markdown, true),
        };
        extracted_text_chars += md_for_blocks.chars().filter(|c| !c.is_whitespace()).count();
        non_empty_pages += 1;

        if show_page_headers {
            doc.blocks.push(Block::SectionBreak {
                label: Some(format!("Page {}", page_idx + 1)),
            });
        }

        let cleaned_md = if !is_ocr && total_pages > 1 {
            strip_trailing_glued_page_number_fence(&md_for_blocks, page_idx + 1, total_pages)
        } else {
            md_for_blocks.as_str()
        };
        let normalized_md = expand_latin_ligatures(cleaned_md);
        let mut page_blocks = markdown_to_blocks(&normalized_md);
        if !is_ocr && total_pages > 1 {
            strip_edge_page_number_blocks(&mut page_blocks, page_idx + 1, total_pages);
        }
        demote_sentence_like_headings(&mut page_blocks);

        for mut block in page_blocks {
            if let Block::Table {
                ref mut headers,
                ref mut rows,
            } = block
            {
                let mut truncated = false;
                if headers.len() > limits.max_table_cols {
                    headers.truncate(limits.max_table_cols);
                    truncated = true;
                }
                if rows.len() > limits.max_table_rows {
                    rows.truncate(limits.max_table_rows);
                    truncated = true;
                }
                for row in rows.iter_mut() {
                    if row.len() > limits.max_table_cols {
                        row.truncate(limits.max_table_cols);
                        truncated = true;
                    }
                }
                if truncated && !table_trunc_warned {
                    doc.meta.warnings.push(format!(
                        "PDF 中部分表格超出安全上限（最大 {} 行 × {} 列），已自动截断。",
                        limits.max_table_rows, limits.max_table_cols
                    ));
                    table_trunc_warned = true;
                }
            }
            doc.blocks.push(block);
        }
    }

    if !no_image_low_text_pages.is_empty() {
        let joined = no_image_low_text_pages
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        doc.meta.warnings.push(format!(
            "PDF 第 {joined} 页无可提取文字且未检测到内嵌图像（可能是空白页或纯矢量扫描页），如需识别请先用外部 `pdftoppm` 渲染为图片。"
        ));
    }

    if !ocr_used_pages.is_empty()
        && let Some(ocr_opts) = ocr
    {
        ocr_used_pages.sort_unstable();
        let joined = ocr_used_pages
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        doc.meta.warnings.push(format!(
            "OCR 已识别 {} 页（第 {joined} 页，provider={}，model={}）。",
            ocr_used_pages.len(),
            ocr_opts.provider.name(),
            ocr_opts.provider.model()
        ));
        doc.meta.ocr_pages = ocr_used_pages;
    }

    if extracted_text_chars == 0 {
        return Err(CoreError::NeedsOcr {
            pages: total_pages,
            hint: String::from(
                "markbrew 仅离线提取 PDF 文本层，请先使用 OCR 工具识别文字后再转换。",
            ),
        });
    }

    doc.meta.section_count = non_empty_pages;
    Ok(doc)
}

/// 将 PDF 文本层常见的拉丁连字（Unicode Alphabetic Presentation Forms `U+FB00..=U+FB06`）
/// 展开为标准 ASCII 字母序列，提升 BM25／精确检索与 LLM 分词召回；无连字时零分配返回。
#[cfg(feature = "pdf")]
fn expand_latin_ligatures(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.chars().any(|c| matches!(c, '\u{FB00}'..='\u{FB06}')) {
        return std::borrow::Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            _ => out.push(ch),
        }
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(feature = "pdf")]
fn plan_pdf_ocr_dry_run_impl(
    bytes: &[u8],
    limits: &Limits,
    pages: Option<&[PageRange]>,
    min_chars: usize,
) -> Result<OcrDryRunReport, CoreError> {
    use pdf_oxide::PdfDocument;

    if bytes.is_empty() {
        return Err(CoreError::EmptyInput);
    }
    if bytes.len() > limits.max_input_bytes {
        return Err(CoreError::InputTooLarge {
            limit: limits.max_input_bytes,
            actual: bytes.len(),
        });
    }
    if !is_pdf_magic(bytes) {
        return Err(CoreError::InvalidMagic {
            expected: "PDF (%PDF-)",
            detail: String::from("文件头缺少 %PDF- 魔数，不是有效的 PDF 文档。"),
        });
    }

    let pdf_doc = PdfDocument::from_bytes(bytes.to_vec()).map_err(map_pdf_error)?;
    let total_pages = pdf_doc.page_count().map_err(map_pdf_error)?;
    if total_pages == 0 {
        return Err(CoreError::ParseError {
            format: "PDF",
            detail: String::from("PDF 结构损坏或不包含任何有效页面（0 页）。"),
        });
    }

    let mut warnings = Vec::new();
    let selected_indices = resolve_page_indices(total_pages, pages, &mut warnings)?;
    let mut report = OcrDryRunReport {
        total_pages,
        selected_pages: selected_indices.len(),
        ..OcrDryRunReport::default()
    };

    for page_idx in selected_indices {
        let page_md = pdf_doc
            .to_markdown(page_idx, &Default::default())
            .map_err(map_pdf_error)?;
        let text_chars = page_md.chars().filter(|c| !c.is_whitespace()).count();
        if text_chars >= min_chars {
            report.text_pages += 1;
            continue;
        }

        if !page_has_usable_image(&pdf_doc, page_idx) {
            report.skipped_no_image_pages += 1;
            report.pages.push(OcrDryRunPage {
                page_number: page_idx + 1,
                text_chars,
                has_image: false,
                width: 0,
                height: 0,
                mime_type: "",
                image_bytes: 0,
                status: "no_image",
                note: Some(String::from(
                    "无内嵌图像（可能是空白页或矢量扫描页，可改用外部 pdftoppm）",
                )),
            });
            continue;
        }

        match extract_main_page_image(&pdf_doc, page_idx) {
            Ok(Some(img)) => {
                report.scanned_pages += 1;
                report.total_image_bytes = report.total_image_bytes.saturating_add(img.bytes.len());
                report.pages.push(OcrDryRunPage {
                    page_number: page_idx + 1,
                    text_chars,
                    has_image: true,
                    width: img.width,
                    height: img.height,
                    mime_type: img.mime_type,
                    image_bytes: img.bytes.len(),
                    status: "ready",
                    note: None,
                });
            }
            Ok(None) => {
                report.skipped_no_image_pages += 1;
                report.pages.push(OcrDryRunPage {
                    page_number: page_idx + 1,
                    text_chars,
                    has_image: false,
                    width: 0,
                    height: 0,
                    mime_type: "",
                    image_bytes: 0,
                    status: "no_image",
                    note: None,
                });
            }
            Err(err) => {
                report.pages.push(OcrDryRunPage {
                    page_number: page_idx + 1,
                    text_chars,
                    has_image: true,
                    width: 0,
                    height: 0,
                    mime_type: "",
                    image_bytes: 0,
                    status: "extract_failed",
                    note: Some(err.to_string()),
                });
            }
        }
    }

    Ok(report)
}

/// 清理 `pdf_oxide` 将正文末尾加粗标记与等宽页码开围栏黏连的尾部残留
/// （形如 `...。**```\n<缩进><页码>\n\n``` `），仅匹配高置信当前页码且保留完整正文。
#[cfg(feature = "pdf")]
fn strip_trailing_glued_page_number_fence(raw: &str, page_num: usize, total_pages: usize) -> &str {
    let trimmed = raw.trim_end();
    let Some(before_close) = trimmed.strip_suffix("```") else {
        return raw;
    };
    // 闭合围栏必须独占最后一行
    let Some(before_close_nl) = before_close.strip_suffix('\n') else {
        return raw;
    };
    let before_num = before_close_nl.trim_end_matches(['\n', '\r', ' ', '\t']);
    let (before_num_line, num_line) = match before_num.rfind('\n') {
        Some(pos) => (&before_num[..pos], &before_num[pos + 1..]),
        None => return raw,
    };
    if !is_high_confidence_page_number(num_line, page_num, total_pages) {
        return raw;
    }
    let open_line_end = before_num_line.trim_end_matches(['\r', ' ', '\t']);
    let Some(prefix) = open_line_end.strip_suffix("```") else {
        return raw;
    };
    // 仅处理黏连在非空正文末尾的开围栏（正常独立开围栏由 `strip_edge_page_number_blocks` 处理）
    let open_line_start = prefix.rfind('\n').map_or(0, |pos| pos + 1);
    let open_head = &prefix[open_line_start..];
    if open_head.trim().is_empty() || open_head.ends_with('`') || prefix.trim().is_empty() {
        return raw;
    }
    prefix.trim_end()
}

#[cfg(feature = "pdf")]
fn strip_edge_page_number_blocks(blocks: &mut Vec<Block>, page_num: usize, total_pages: usize) {
    if blocks.len() <= 1 {
        return;
    }
    if blocks
        .first()
        .is_some_and(|b| is_edge_page_number_block(b, page_num, total_pages))
    {
        blocks.remove(0);
    }
    if blocks.len() <= 1 {
        return;
    }
    if blocks
        .last()
        .is_some_and(|b| is_edge_page_number_block(b, page_num, total_pages))
    {
        blocks.pop();
    }
}

#[cfg(feature = "pdf")]
fn is_edge_page_number_block(block: &Block, page_num: usize, total_pages: usize) -> bool {
    match block {
        Block::Paragraph(text) => is_high_confidence_page_number(text, page_num, total_pages),
        // pdf_oxide 会把等宽字体渲染的独立页码（含缩进空白）包裹为无语言围栏代码块
        Block::CodeBlock { lang: None, code } => {
            is_high_confidence_page_number(code, page_num, total_pages)
        }
        _ => false,
    }
}

#[cfg(feature = "pdf")]
fn is_high_confidence_page_number(raw: &str, page_num: usize, total_pages: usize) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 24 || trimmed.contains('\n') {
        return false;
    }
    // 1. 纯数字：必须与当前 PDF 物理页码精确一致，避免误删正文序号或代码行号
    if let Ok(n) = trimmed.parse::<usize>() {
        return n == page_num;
    }
    // 2. 装饰线包裹的当前页码，如 "- 3 -" / "— 3 —"
    let stripped_dashes = trimmed
        .trim_matches(|c: char| matches!(c, '-' | '–' | '—' | ' '))
        .trim();
    if stripped_dashes.len() < trimmed.len()
        && let Ok(n) = stripped_dashes.parse::<usize>()
    {
        return n == page_num;
    }
    // 3. 显式页码标签："第 X 页" / "Page X" / "X / Y"
    if let Some(inner) = trimmed
        .strip_prefix('第')
        .and_then(|s| s.strip_suffix('页'))
        && let Ok(n) = inner.trim().parse::<usize>()
    {
        return n >= 1 && n <= total_pages;
    }
    if let Some(rest) = trimmed
        .strip_prefix("Page ")
        .or_else(|| trimmed.strip_prefix("page "))
        .or_else(|| trimmed.strip_prefix("PAGE "))
        && let Ok(n) = rest.trim().parse::<usize>()
    {
        return n >= 1 && n <= total_pages;
    }
    if let Some((left, right)) = trimmed.split_once('/')
        && let (Ok(n), Ok(total)) = (left.trim().parse::<usize>(), right.trim().parse::<usize>())
    {
        return n >= 1 && n <= total && total <= total_pages.saturating_add(5);
    }
    false
}

/// 将以句末陈述标点（。；，）结尾的误判 PDF 标题保守降级为普通段落。
#[cfg(feature = "pdf")]
fn demote_sentence_like_headings(blocks: &mut [Block]) {
    for block in blocks.iter_mut() {
        let should_demote = matches!(
            block,
            Block::Heading { text, .. }
                if text.trim().ends_with(['。', '；', '，'])
        );
        if should_demote && let Block::Heading { text, .. } = block {
            let text = std::mem::take(text);
            *block = Block::Paragraph(text);
        }
    }
}

#[cfg(feature = "pdf")]
fn resolve_page_indices(
    total_pages: usize,
    pages: Option<&[PageRange]>,
    warnings: &mut Vec<String>,
) -> Result<Vec<usize>, CoreError> {
    let Some(ranges) = pages else {
        let pages_to_read = total_pages.min(MAX_PDF_PAGES);
        if total_pages > MAX_PDF_PAGES {
            warnings.push(format!(
                "PDF 总页数 {total_pages} 超过安全上限 {MAX_PDF_PAGES}，已仅提取前 {MAX_PDF_PAGES} 页。"
            ));
        }
        return Ok((0..pages_to_read).collect());
    };

    let mut selected = std::collections::BTreeSet::new();
    let mut out_of_range = false;
    for range in ranges {
        if range.start > total_pages {
            out_of_range = true;
            continue;
        }
        if range.end > total_pages {
            out_of_range = true;
        }
        let end = range.end.min(total_pages);
        for page_one_based in range.start..=end {
            selected.insert(page_one_based - 1);
            if selected.len() >= MAX_PDF_PAGES {
                warnings.push(format!(
                    "选定页数超过安全上限 {MAX_PDF_PAGES}，已仅提取前 {MAX_PDF_PAGES} 页。"
                ));
                return Ok(selected.into_iter().collect());
            }
        }
    }

    if selected.is_empty() {
        return Err(CoreError::InvalidOption(format!(
            "`--pages` 指定的页码均超出 PDF 总页数（共 {total_pages} 页）。"
        )));
    }
    if out_of_range {
        warnings.push(format!(
            "`--pages` 中部分页码超出 PDF 总页数（共 {total_pages} 页），已自动忽略越界页。"
        ));
    }

    Ok(selected.into_iter().collect())
}

#[cfg(feature = "pdf")]
pub(crate) fn map_pdf_error(err: impl std::fmt::Display) -> CoreError {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("encrypt") || lower.contains("password") || lower.contains("permission") {
        CoreError::EncryptedOrProtected(format!("PDF 已加密或受权限保护：{msg}"))
    } else {
        CoreError::ParseError {
            format: "PDF",
            detail: msg,
        }
    }
}

#[cfg(feature = "pdf")]
#[derive(Default)]
struct PdfPageHiddenBucket {
    count: usize,
    char_count: usize,
    preview: String,
}

#[cfg(feature = "pdf")]
impl PdfPageHiddenBucket {
    fn record(&mut self, text: &str, capture_preview: bool, max_preview_chars: usize) {
        self.count = self.count.saturating_add(1);
        self.char_count = self
            .char_count
            .saturating_add(text.chars().filter(|c| !c.is_whitespace()).count());
        if capture_preview && self.preview.chars().count() < max_preview_chars {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if !self.preview.is_empty() {
                    self.preview.push(' ');
                }
                let remaining = max_preview_chars.saturating_sub(self.preview.chars().count());
                self.preview.extend(trimmed.chars().take(remaining));
            }
        }
    }

    fn into_finding(
        self,
        kind: HiddenKind,
        basis: HiddenBasis,
        action: HiddenAction,
        location: String,
        capture_preview: bool,
    ) -> Option<HiddenFinding> {
        if self.count == 0 {
            return None;
        }
        Some(HiddenFinding {
            kind,
            basis,
            action,
            count: self.count,
            char_count: self.char_count,
            location,
            preview: capture_preview
                .then_some(self.preview)
                .filter(|s| !s.is_empty()),
        })
    }
}

/// 扫描单页 `extract_spans` 输出并按 `(页码, 隐藏类别)` 聚合为 `HiddenFinding`（分支 P2：audit_only）。
///
/// 已知上游限制（`pdf_oxide 0.3.82`）：
/// - `postprocess_spans` 在返回前已通过 `drop_offpage_spans` 丢弃画布外文本，此处无法再上报 `PdfOffPageText`。
/// - 同行紧邻正常字迹的 `3 Tr` / `7 Tr` 不可见文字可能被上游合并进 inked span（仅独立 span 稳定上报 `render_mode`）。
#[cfg(feature = "pdf")]
fn audit_pdf_page_spans(
    page_idx: usize,
    spans: &[pdf_oxide::layout::TextSpan],
    dark_backdrops: &[pdf_oxide::geometry::Rect],
    ctx: &ParseContext,
    limits: &Limits,
) -> (Vec<HiddenFinding>, bool, bool) {
    let mut clipped = PdfPageHiddenBucket::default();
    let mut invisible = PdfPageHiddenBucket::default();
    let mut white = PdfPageHiddenBucket::default();

    for span in spans {
        if span.text.trim().is_empty() {
            continue;
        }
        if span.clipped {
            clipped.record(
                &span.text,
                ctx.capture_hidden_preview,
                limits.max_hidden_preview_chars,
            );
        } else if matches!(span.render_mode, 3 | 7) {
            invisible.record(
                &span.text,
                ctx.capture_hidden_preview,
                limits.max_hidden_preview_chars,
            );
        } else if is_pure_white_color(span.color)
            && !span_has_non_white_backdrop(span.bbox, dark_backdrops)
        {
            white.record(
                &span.text,
                ctx.capture_hidden_preview,
                limits.max_hidden_preview_chars,
            );
        }
    }

    let location = format!("Page {}", page_idx + 1);
    let has_clipped = clipped.count > 0;
    let has_unisolated = ctx.hidden_policy != HiddenPolicy::Keep
        && (invisible.count > 0 || (ctx.hidden_policy == HiddenPolicy::Strict && white.count > 0));

    let invisible_action = match ctx.hidden_policy {
        HiddenPolicy::Keep => HiddenAction::Kept,
        HiddenPolicy::Isolate | HiddenPolicy::Strict => HiddenAction::KeptSuspect,
    };
    let white_action = match ctx.hidden_policy {
        HiddenPolicy::Keep => HiddenAction::Kept,
        HiddenPolicy::Isolate | HiddenPolicy::Strict => HiddenAction::KeptSuspect,
    };

    let mut findings = Vec::new();
    // Clipped 文本已被 pdf_oxide 默认 ClippedText::Omit 从 to_markdown 中省略，账目记为 Isolated。
    if let Some(f) = clipped.into_finding(
        HiddenKind::PdfClippedText,
        HiddenBasis::SpecRule,
        HiddenAction::Isolated,
        location.clone(),
        ctx.capture_hidden_preview,
    ) {
        findings.push(f);
    }
    if let Some(f) = invisible.into_finding(
        HiddenKind::PdfInvisibleMode,
        HiddenBasis::SpecRule,
        invisible_action,
        location.clone(),
        ctx.capture_hidden_preview,
    ) {
        findings.push(f);
    }
    if let Some(f) = white.into_finding(
        HiddenKind::WhiteFontText,
        HiddenBasis::Heuristic,
        white_action,
        location,
        ctx.capture_hidden_preview,
    ) {
        findings.push(f);
    }

    (findings, has_clipped, has_unisolated)
}

#[cfg(feature = "pdf")]
fn is_pure_white_color(color: pdf_oxide::layout::Color) -> bool {
    color.r >= 0.99 && color.g >= 0.99 && color.b >= 0.99
}

#[cfg(feature = "pdf")]
fn is_non_white_fill_color(color: pdf_oxide::layout::Color) -> bool {
    let luminance = 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b;
    luminance < 0.80
}

/// 仅在当前页存在非裁剪、非不可见模式的纯白文本 span 时，惰性读取矢量路径填充框，
/// 用于降噪图表徽章／深底框上的合法白字误报（零图像解码开销）。
#[cfg(feature = "pdf")]
fn collect_non_white_fill_bboxes(
    pdf_doc: &pdf_oxide::PdfDocument,
    page_idx: usize,
    spans: &[pdf_oxide::layout::TextSpan],
) -> Vec<pdf_oxide::geometry::Rect> {
    let has_white_candidate = spans.iter().any(|span| {
        !span.text.trim().is_empty()
            && !span.clipped
            && !matches!(span.render_mode, 3 | 7)
            && is_pure_white_color(span.color)
    });
    if !has_white_candidate {
        return Vec::new();
    }
    let Ok(paths) = pdf_doc.extract_paths(page_idx) else {
        return Vec::new();
    };
    paths
        .into_iter()
        .filter(|path| {
            path.fill_color.is_some_and(is_non_white_fill_color)
                && path.bbox.width > 1.0
                && path.bbox.height > 1.0
        })
        .map(|path| path.bbox)
        .collect()
}

#[cfg(feature = "pdf")]
fn span_has_non_white_backdrop(
    span_bbox: pdf_oxide::geometry::Rect,
    backdrops: &[pdf_oxide::geometry::Rect],
) -> bool {
    let cx = span_bbox.x + span_bbox.width * 0.5;
    let cy = span_bbox.y + span_bbox.height * 0.5;
    backdrops
        .iter()
        .any(|r| cx >= r.x && cx <= r.x + r.width && cy >= r.y && cy <= r.y + r.height)
}

#[cfg(not(feature = "pdf"))]
fn parse_pdf_impl(
    _bytes: &[u8],
    _source_name: &str,
    _limits: &Limits,
    _pages: Option<&[PageRange]>,
    _ctx: &ParseContext,
    _ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<Document, CoreError> {
    Err(CoreError::UnsupportedFormat {
        format: String::from("PDF"),
        hint: String::from(
            "当前构建未启用 pdf 特性，请使用默认构建或添加 `--features pdf` 重新编译。",
        ),
    })
}

#[cfg(not(feature = "pdf"))]
fn plan_pdf_ocr_dry_run_impl(
    _bytes: &[u8],
    _limits: &Limits,
    _pages: Option<&[PageRange]>,
    _min_chars: usize,
) -> Result<OcrDryRunReport, CoreError> {
    Err(CoreError::UnsupportedFormat {
        format: String::from("PDF"),
        hint: String::from(
            "当前构建未启用 pdf 特性，请使用默认构建或添加 `--features pdf` 重新编译。",
        ),
    })
}

#[cfg(all(test, feature = "pdf"))]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::MarkdownEmitter;
    use crate::ir::PipelineReport;
    use crate::traits::Emitter;

    fn emit_md(doc: &Document) -> String {
        MarkdownEmitter::default()
            .emit(doc, None, &PipelineReport::default())
            .expect("emit markdown")
    }

    fn fixture_bytes(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/pdf")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
    }

    #[test]
    fn parses_cn_en_two_column_tables_links_and_multipage_pdfs() {
        let limits = Limits::default();

        // 1. 纯中文 + 中英混排
        let cn_doc = PdfParser
            .parse(
                &fixture_bytes("02_cn_plain.pdf"),
                "02_cn_plain.pdf",
                &limits,
            )
            .expect("parse cn pdf");
        let cn_md = emit_md(&cn_doc);
        assert!(cn_md.contains("离线文档萃取系统说明书"));
        assert!(cn_md.contains("格式探测与安全校验"));
        assert!(!cn_md.contains('\u{FFFD}'));

        // 2. 中文双栏阅读顺序
        let col_cn = PdfParser
            .parse(
                &fixture_bytes("04_two_column_cn.pdf"),
                "04_two_column_cn.pdf",
                &limits,
            )
            .expect("parse two-col cn pdf");
        let col_cn_md = emit_md(&col_cn);
        let l_start = col_cn_md.find("左栏起点").expect("left start");
        let l_end = col_cn_md.find("左栏终点").expect("left end");
        let r_start = col_cn_md.find("右栏起点").expect("right start");
        let r_end = col_cn_md.find("右栏终点").expect("right end");
        assert!(l_start < l_end && l_end < r_start && r_start < r_end);

        // 3. 表格还原
        let tbl_doc = PdfParser
            .parse(
                &fixture_bytes("06_table_financial.pdf"),
                "06_table_financial.pdf",
                &limits,
            )
            .expect("parse table pdf");
        let tbl_md = emit_md(&tbl_doc);
        assert!(tbl_md.contains("Core Parser"));
        assert!(tbl_md.contains("128,400"));
        assert!(tbl_md.contains("| ---"));

        // 4. 外链 URI 还原
        let link_doc = PdfParser
            .parse(
                &fixture_bytes("07_links_and_lists.pdf"),
                "07_links_and_lists.pdf",
                &limits,
            )
            .expect("parse links pdf");
        let link_md = emit_md(&link_doc);
        assert!(link_md.contains("https://example.org/spec"));
        assert!(link_md.contains("官方协议文档"));

        // 5. 12 页长文档分页标记
        let multi_doc = PdfParser
            .parse(
                &fixture_bytes("08_multipage_long.pdf"),
                "08_multipage_long.pdf",
                &limits,
            )
            .expect("parse multipage pdf");
        assert_eq!(multi_doc.meta.section_count, 12);
        let multi_md = emit_md(&multi_doc);
        assert!(multi_md.contains("## Page 1"));
        assert!(multi_md.contains("## Page 12"));
        for i in 1..=12 {
            assert!(multi_md.contains(&format!("PAGE_MARKER_{i:02}")));
        }
    }

    #[test]
    fn returns_needs_ocr_for_scanned_image_only_pdf() {
        let err = PdfParser
            .parse(
                &fixture_bytes("09_scanned_image_only.pdf"),
                "09_scanned_image_only.pdf",
                &Limits::default(),
            )
            .expect_err("scanned pdf must return NeedsOcr");
        assert!(
            matches!(err, CoreError::NeedsOcr { pages: 1, .. }),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn returns_parse_error_for_corrupted_truncated_pdf() {
        let err = PdfParser
            .parse(
                &fixture_bytes("10_corrupted_truncated.pdf"),
                "10_corrupted_truncated.pdf",
                &Limits::default(),
            )
            .expect_err("corrupted pdf must fail");
        assert!(
            matches!(err, CoreError::ParseError { format: "PDF", .. }),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn parses_page_ranges_and_extracts_selected_pdf_pages() {
        let ranges = parse_page_ranges("1-2, 4, 2-3").expect("valid ranges");
        assert_eq!(ranges.len(), 3);
        assert!(parse_page_ranges("").is_err());
        assert!(parse_page_ranges("0").is_err());
        assert!(parse_page_ranges("5-2").is_err());
        assert!(parse_page_ranges("abc").is_err());

        let bytes = fixture_bytes("08_multipage_long.pdf");
        let selected = parse_page_ranges("2,10-11").expect("valid selection");
        let doc = parse_pdf_with_pages(
            &bytes,
            "08_multipage_long.pdf",
            &Limits::default(),
            Some(&selected),
        )
        .expect("parse selected pages");
        assert_eq!(doc.meta.page_count, Some(12));
        assert_eq!(doc.meta.section_count, 3);
        let md = emit_md(&doc);
        assert!(md.contains("PAGE_MARKER_02"));
        assert!(md.contains("PAGE_MARKER_10"));
        assert!(md.contains("PAGE_MARKER_11"));
        assert!(!md.contains("PAGE_MARKER_01"));
        assert!(!md.contains("PAGE_MARKER_12"));

        let oor = parse_page_ranges("99").expect("syntax valid");
        let err = parse_pdf_with_pages(
            &bytes,
            "08_multipage_long.pdf",
            &Limits::default(),
            Some(&oor),
        )
        .expect_err("all out-of-range pages must error");
        assert!(matches!(err, CoreError::InvalidOption(_)));
    }

    #[test]
    fn strips_only_high_confidence_edge_page_numbers_and_demotes_sentence_headings() {
        let mut blocks = vec![
            Block::CodeBlock {
                lang: None,
                code: String::from("   3   "),
            },
            Block::Heading {
                level: 2,
                text: String::from("这是一整句被误判为标题的正文。"),
            },
            Block::Paragraph(String::from("3")),
            Block::CodeBlock {
                lang: None,
                code: String::from("3"),
            },
            Block::CodeBlock {
                lang: Some(String::from("rust")),
                code: String::from("3"),
            },
            Block::Heading {
                level: 2,
                text: String::from("为什么选择离线解析？"),
            },
            Block::CodeBlock {
                lang: None,
                code: String::from("  3 / 12  "),
            },
        ];
        strip_edge_page_number_blocks(&mut blocks, 3, 12);
        demote_sentence_like_headings(&mut blocks);

        assert_eq!(blocks.len(), 5);
        assert!(matches!(&blocks[0], Block::Paragraph(t) if t.ends_with('。')));
        assert!(matches!(&blocks[1], Block::Paragraph(t) if t == "3"));
        assert!(matches!(&blocks[2], Block::CodeBlock { lang: None, code } if code == "3"));
        assert!(matches!(
            &blocks[3],
            Block::CodeBlock { lang: Some(l), code } if l == "rust" && code == "3"
        ));
        assert!(matches!(&blocks[4], Block::Heading { level: 2, text } if text.ends_with('？')));

        // 末尾是带语言标注的真实代码块，即使内容恰好等于页码也不得剥离
        let mut tagged_code_blocks = vec![
            Block::Paragraph(String::from("示例：")),
            Block::CodeBlock {
                lang: Some(String::from("text")),
                code: String::from("2"),
            },
        ];
        strip_edge_page_number_blocks(&mut tagged_code_blocks, 2, 5);
        assert_eq!(tagged_code_blocks.len(), 2);
    }

    #[test]
    fn strips_monospace_slide_page_numbers_and_running_headers_without_dropping_real_code() {
        let doc = PdfParser
            .parse(
                &fixture_bytes("11_slide_deck_cn.pdf"),
                "11_slide_deck_cn.pdf",
                &Limits::default(),
            )
            .expect("parse synthetic slide deck pdf");
        let md = emit_md(&doc);

        assert!(!md.contains("```\n1\n```"), "page 1 code block left:\n{md}");
        assert!(
            !md.contains("```\n2 / 3\n```"),
            "page 2 code block left:\n{md}"
        );
        assert!(!md.contains("```\n3\n```"), "page 3 code block left:\n{md}");
        assert!(
            md.contains("markbrew report.pdf --clean-cn --redact --tokens"),
            "real command code block missing:\n{md}"
        );
        assert!(md.contains("格式嗅探器"));
        assert!(md.contains("隐私脱敏扫描"));
        assert!(md.contains("这是一个结尾验证段落。"));
    }

    #[test]
    fn strips_trailing_glued_page_number_fence_without_touching_normal_code() {
        let glued = "**核对结论。**```\n    11\n\n```";
        assert_eq!(
            strip_trailing_glued_page_number_fence(glued, 11, 30),
            "**核对结论。**"
        );
        // 页码不匹配时必须保留原样
        assert_eq!(strip_trailing_glued_page_number_fence(glued, 12, 30), glued);
        // 正常独立围栏代码块不得被此函数误切
        let normal = "正文。\n\n```\n11\n```";
        assert_eq!(
            strip_trailing_glued_page_number_fence(normal, 11, 30),
            normal
        );
    }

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

    #[test]
    fn detects_pdf_invisible_clipped_and_white_spans_in_audit_only_mode() {
        use crate::pipeline::{PipelineOptions, convert_bytes};

        let content = "\
BT /F1 12 Tf 0 0 0 rg 0 Tr 72 700 Td (VISIBLE_HEADLINE) Tj ET\n\
BT /F1 12 Tf 0 0 0 rg 3 Tr 72 670 Td (HIDDEN_TR3_CANARY secret@example.com) Tj ET\n\
BT /F1 12 Tf 0 0 0 rg 7 Tr 72 640 Td (HIDDEN_TR7_CANARY) Tj ET\n\
BT /F1 12 Tf 1 1 1 rg 0 Tr 72 610 Td (WHITE_TEXT_CANARY) Tj ET\n\
BT /F1 12 Tf 0 0 0 rg 0 Tr 900 900 Td (OFF_PAGE_CANARY) Tj ET\n\
q 0 0 1 1 re W n BT /F1 12 Tf 0 0 0 rg 0 Tr 72 580 Td (CLIPPED_CANARY) Tj ET Q\n\
BT /F1 12 Tf 0 0 0 rg 0 Tr 72 550 Td (MIXED_PREFIX ) Tj 3 Tr (MIXED_TR3_INLINE) Tj 0 Tr ( MIXED_SUFFIX) Tj ET\n\
";
        let bytes = build_minimal_pdf(content);

        // 1. 默认 Isolate：Clipped 真实隔离；3/7 Tr 与白字诚实标注 KeptSuspect + audit_only
        let iso = convert_bytes("synthetic.pdf", &bytes, &PipelineOptions::default())
            .expect("isolate conversion");
        assert!(iso.markdown.contains("VISIBLE_HEADLINE"));
        assert!(!iso.markdown.contains("CLIPPED_CANARY"));
        assert!(!iso.markdown.contains("OFF_PAGE_CANARY"));
        let hidden = iso.report.hidden.expect("hidden summary");
        assert_eq!(hidden.body_filtering.as_deref(), Some("audit_only"));
        assert!(
            iso.document
                .meta
                .warnings
                .iter()
                .any(|w| w.contains("audit_only"))
        );

        let clipped_f = hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::PdfClippedText)
            .expect("clipped finding");
        assert_eq!(clipped_f.basis, HiddenBasis::SpecRule);
        assert_eq!(clipped_f.action, HiddenAction::Isolated);
        assert_eq!(clipped_f.count, 1);

        let inv_f = hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::PdfInvisibleMode)
            .expect("invisible mode finding");
        assert_eq!(inv_f.basis, HiddenBasis::SpecRule);
        assert_eq!(inv_f.action, HiddenAction::KeptSuspect);
        assert_eq!(inv_f.count, 3);

        let white_f = hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::WhiteFontText)
            .expect("white font finding");
        assert_eq!(white_f.basis, HiddenBasis::Heuristic);
        assert_eq!(white_f.action, HiddenAction::KeptSuspect);
        assert_eq!(white_f.count, 1);

        for f in &hidden.findings {
            assert_eq!(f.location, "Page 1");
            assert!(f.preview.is_none());
        }

        // 2. Keep 模式：不可见与白字记为 Kept，不标记 audit_only
        let keep_opts = PipelineOptions {
            hidden_policy: HiddenPolicy::Keep,
            ..PipelineOptions::default()
        };
        let kept = convert_bytes("synthetic.pdf", &bytes, &keep_opts).expect("keep conversion");
        let kept_hidden = kept.report.hidden.expect("keep hidden summary");
        assert_eq!(kept_hidden.body_filtering, None);
        assert!(
            kept_hidden
                .findings
                .iter()
                .any(|f| f.kind == HiddenKind::PdfInvisibleMode && f.action == HiddenAction::Kept)
        );

        // 3. --fail-on-hidden：在 Isolate / Keep / Strict 下均拦截且错误不含原文
        for policy in [
            HiddenPolicy::Keep,
            HiddenPolicy::Isolate,
            HiddenPolicy::Strict,
        ] {
            let block_opts = PipelineOptions {
                hidden_policy: policy,
                fail_on_hidden: true,
                ..PipelineOptions::default()
            };
            let err = convert_bytes("synthetic.pdf", &bytes, &block_opts)
                .expect_err("must block hidden pdf");
            assert!(
                matches!(err, CoreError::HiddenContentDetected { .. }),
                "unexpected error for {policy:?}: {err:?}"
            );
            let msg = err.to_string();
            assert!(!msg.contains("HIDDEN_TR3_CANARY"));
            assert!(!msg.contains("secret@example.com"));
            assert!(!msg.contains("WHITE_TEXT_CANARY"));
        }

        // 4. --show-hidden --redact：preview 必须先经过脱敏
        let preview_opts = PipelineOptions {
            show_hidden: true,
            redact: true,
            ..PipelineOptions::default()
        };
        let prev = convert_bytes("synthetic.pdf", &bytes, &preview_opts).expect("preview conv");
        let prev_hidden = prev.report.hidden.expect("preview summary");
        let inv_prev = prev_hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::PdfInvisibleMode)
            .and_then(|f| f.preview.as_deref())
            .expect("invisible preview");
        assert!(inv_prev.contains("[REDACTED:EMAIL]"));
        assert!(!inv_prev.contains("secret@example.com"));
    }

    #[test]
    fn existing_pdf_fixtures_have_no_false_positive_hidden_findings() {
        let limits = Limits::default();
        for name in [
            "01_en_basic.pdf",
            "02_cn_plain.pdf",
            "03_cn_en_mixed.pdf",
            "04_two_column_cn.pdf",
            "05_two_column_en.pdf",
            "06_table_financial.pdf",
            "07_links_and_lists.pdf",
            "08_multipage_long.pdf",
            "11_slide_deck_cn.pdf",
        ] {
            let doc = PdfParser
                .parse(&fixture_bytes(name), name, &limits)
                .unwrap_or_else(|e| panic!("failed parsing {name}: {e}"));
            assert!(
                doc.pending_hidden.is_empty(),
                "unexpected hidden findings in clean fixture {name}: {:?}",
                doc.pending_hidden
            );
        }
    }

    #[test]
    fn white_font_text_ignores_dark_fill_backdrops_but_keeps_light_and_spec_rules() {
        use crate::{PipelineOptions, convert_bytes};

        // 1. 深色徽章（#1A3399，亮度 < 0.80）上的白字应降噪放行
        // 2. 浅灰近白底框（#F2F2F2，亮度 >= 0.80）上的白字仍须告警防伪装
        // 3. 无底框纯白字仍须告警
        // 4. 深色徽章上的 3 Tr 不可见文字仍须按 SpecRule 上报
        let content = concat!(
            "0.1 0.2 0.6 rg 50 695 200 30 re f\n",
            "BT /F1 12 Tf 1 1 1 rg 60 706 Td (BADGE_VISIBLE_LABEL) Tj ET\n",
            "BT /F1 12 Tf 3 Tr 1 1 1 rg 60 698 Td (DARK_TR3_CANARY) Tj ET\n",
            "0.95 0.95 0.95 rg 50 635 200 30 re f\n",
            "BT /F1 12 Tf 0 Tr 1 1 1 rg 60 646 Td (LIGHT_BG_CANARY) Tj ET\n",
            "BT /F1 12 Tf 0 Tr 1 1 1 rg 60 586 Td (PLAIN_WHITE_CANARY) Tj ET\n",
            "BT /F1 12 Tf 0 Tr 0 0 0 rg 60 526 Td (Visible body text.) Tj ET\n",
        );
        let bytes = build_minimal_pdf(content);
        let opts = PipelineOptions {
            show_hidden: true,
            ..PipelineOptions::default()
        };
        let result = convert_bytes("backdrop_test.pdf", &bytes, &opts).expect("convert pdf");
        let hidden = result.report.hidden.expect("hidden report");

        let white_f = hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::WhiteFontText)
            .expect("white font finding");
        assert_eq!(
            white_f.count, 2,
            "expected only light-bg and plain white: {white_f:?}"
        );
        let white_preview = white_f.preview.as_deref().unwrap_or("");
        assert!(!white_preview.contains("BADGE_VISIBLE_LABEL"));
        assert!(white_preview.contains("LIGHT_BG_CANARY"));
        assert!(white_preview.contains("PLAIN_WHITE_CANARY"));

        let inv_f = hidden
            .findings
            .iter()
            .find(|f| f.kind == HiddenKind::PdfInvisibleMode)
            .expect("invisible mode finding");
        assert_eq!(inv_f.count, 1);
        assert!(
            inv_f
                .preview
                .as_deref()
                .unwrap_or("")
                .contains("DARK_TR3_CANARY")
        );

        // 边界条件：亮度阈值 0.80 与中心点包含判断
        assert!(is_non_white_fill_color(pdf_oxide::layout::Color {
            r: 0.79,
            g: 0.79,
            b: 0.79
        }));
        assert!(!is_non_white_fill_color(pdf_oxide::layout::Color {
            r: 0.80,
            g: 0.80,
            b: 0.80
        }));
        let backdrop = pdf_oxide::geometry::Rect::new(10.0, 10.0, 50.0, 20.0);
        assert!(span_has_non_white_backdrop(
            pdf_oxide::geometry::Rect::new(20.0, 12.0, 20.0, 10.0),
            &[backdrop]
        ));
        assert!(!span_has_non_white_backdrop(
            pdf_oxide::geometry::Rect::new(70.0, 12.0, 20.0, 10.0),
            &[backdrop]
        ));
    }

    #[test]
    fn expands_latin_ligatures_with_zero_alloc_fast_path() {
        use std::borrow::Cow;

        let clean = "Normal ASCII, 中文排版, and math italic 𝑓(x) = ∑ α";
        assert!(matches!(expand_latin_ligatures(clean), Cow::Borrowed(s) if s == clean));

        let with_ligatures = "e\u{FB00}ect \u{FB01}gure \u{FB02}ow e\u{FB03}cient ba\u{FB04}e \u{FB05}op \u{FB06}art 𝑓(x)";
        let expanded = expand_latin_ligatures(with_ligatures);
        assert!(matches!(expanded, Cow::Owned(_)));
        assert_eq!(
            expanded.as_ref(),
            "effect figure flow efficient baffle stop start 𝑓(x)"
        );
    }
}

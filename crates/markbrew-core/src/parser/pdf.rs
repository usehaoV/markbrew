use crate::error::CoreError;
use crate::ir::Document;
use crate::limits::Limits;
use crate::traits::FormatParser;

#[cfg(feature = "pdf")]
use crate::ir::{Block, FormatKind};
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
        parse_pdf_with_pages(bytes, source_name, limits, None)
    }
}

/// 按可选页码范围解析 PDF 文档（`pages = None` 时提取全部页面，受安全上限保护）。
pub fn parse_pdf_with_pages(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
) -> Result<Document, CoreError> {
    parse_pdf_impl(bytes, source_name, limits, pages)
}

#[cfg(feature = "pdf")]
fn parse_pdf_impl(
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[PageRange]>,
) -> Result<Document, CoreError> {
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
    let show_page_headers = total_pages > 1 || selected_indices.len() > 1;

    for page_idx in selected_indices {
        let page_md = pdf_doc
            .to_markdown(page_idx, &Default::default())
            .map_err(map_pdf_error)?;
        let trimmed = page_md.trim();
        if trimmed.is_empty() {
            continue;
        }

        extracted_text_chars += trimmed.chars().filter(|c| !c.is_whitespace()).count();
        non_empty_pages += 1;

        if show_page_headers {
            doc.blocks.push(Block::SectionBreak {
                label: Some(format!("Page {}", page_idx + 1)),
            });
        }

        let cleaned_md = if total_pages > 1 {
            strip_trailing_glued_page_number_fence(trimmed, page_idx + 1, total_pages)
        } else {
            trimmed
        };
        let mut page_blocks = markdown_to_blocks(cleaned_md);
        if total_pages > 1 {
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

#[cfg(not(feature = "pdf"))]
fn parse_pdf_impl(
    _bytes: &[u8],
    _source_name: &str,
    _limits: &Limits,
    _pages: Option<&[PageRange]>,
) -> Result<Document, CoreError> {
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
}

pub mod csv;
pub mod docx;
pub mod eml;
pub mod epub;
pub mod html;
pub mod ipynb;
pub mod json;
pub mod log;
pub mod md_blocks;
pub mod odt;
mod omml;
pub mod pdf;
pub mod pptx;
pub mod rtf;
pub mod toml;
pub mod txt;
pub mod xlsx;
mod xlsx_visibility;
pub mod xml;
pub mod yaml;
pub mod zip_guard;

use crate::error::CoreError;
use crate::ir::{Document, FormatKind};
use crate::limits::Limits;
use crate::ocr::PdfOcrOptions;
use crate::traits::{FormatParser, ParseContext};

/// 按已识别的格式与上下文分发到对应 `FormatParser` 并执行解析（PDF 可按页码范围与可选 OCR 路由处理）。
pub fn parse_by_format_with_context_and_ocr(
    format: FormatKind,
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[pdf::PageRange]>,
    ctx: &ParseContext,
    ocr: Option<&PdfOcrOptions<'_>>,
) -> Result<Document, CoreError> {
    match format {
        FormatKind::Docx => docx::DocxParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Xlsx => xlsx::XlsxParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Pptx => pptx::PptxParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Epub => epub::EpubParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Odt => odt::OdtParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Pdf => {
            pdf::parse_pdf_with_pages_and_ocr(bytes, source_name, limits, pages, ctx, ocr)
        }
        FormatKind::Csv => csv::CsvParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Html => html::HtmlParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Json => json::JsonParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Xml => xml::XmlParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Eml => eml::EmlParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Rtf => rtf::RtfParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Ipynb => ipynb::IpynbParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Yaml => yaml::YamlParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Toml => toml::TomlParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Log => log::LogParser.parse_with_context(bytes, source_name, limits, ctx),
        FormatKind::Txt => txt::TxtParser.parse_with_context(bytes, source_name, limits, ctx),
    }
}

/// 按已识别的格式与上下文分发到对应 `FormatParser` 并执行解析（PDF 可按页码范围过滤）。
pub fn parse_by_format_with_context(
    format: FormatKind,
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[pdf::PageRange]>,
    ctx: &ParseContext,
) -> Result<Document, CoreError> {
    parse_by_format_with_context_and_ocr(format, bytes, source_name, limits, pages, ctx, None)
}

/// 按已识别的格式分发到对应 `FormatParser` 并执行解析（PDF 可按页码范围过滤）。
pub fn parse_by_format_with_pages(
    format: FormatKind,
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[pdf::PageRange]>,
) -> Result<Document, CoreError> {
    parse_by_format_with_context(
        format,
        bytes,
        source_name,
        limits,
        pages,
        &ParseContext::default(),
    )
}

/// 按已识别的格式分发到对应 `FormatParser` 并执行解析。
pub fn parse_by_format(
    format: FormatKind,
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
) -> Result<Document, CoreError> {
    parse_by_format_with_pages(format, bytes, source_name, limits, None)
}

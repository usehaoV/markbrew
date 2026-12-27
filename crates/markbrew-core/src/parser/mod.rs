pub mod csv;
pub mod docx;
pub mod eml;
pub mod epub;
pub mod html;
pub mod json;
pub mod md_blocks;
pub mod odt;
pub mod pdf;
pub mod pptx;
pub mod rtf;
pub mod txt;
pub mod xlsx;
pub mod xml;
pub mod zip_guard;

use crate::error::CoreError;
use crate::ir::{Document, FormatKind};
use crate::limits::Limits;
use crate::traits::FormatParser;

/// 按已识别的格式分发到对应 `FormatParser` 并执行解析（PDF 可按页码范围过滤）。
pub fn parse_by_format_with_pages(
    format: FormatKind,
    bytes: &[u8],
    source_name: &str,
    limits: &Limits,
    pages: Option<&[pdf::PageRange]>,
) -> Result<Document, CoreError> {
    match format {
        FormatKind::Docx => docx::DocxParser.parse(bytes, source_name, limits),
        FormatKind::Xlsx => xlsx::XlsxParser.parse(bytes, source_name, limits),
        FormatKind::Pptx => pptx::PptxParser.parse(bytes, source_name, limits),
        FormatKind::Epub => epub::EpubParser.parse(bytes, source_name, limits),
        FormatKind::Odt => odt::OdtParser.parse(bytes, source_name, limits),
        FormatKind::Pdf => pdf::parse_pdf_with_pages(bytes, source_name, limits, pages),
        FormatKind::Csv => csv::CsvParser.parse(bytes, source_name, limits),
        FormatKind::Html => html::HtmlParser.parse(bytes, source_name, limits),
        FormatKind::Json => json::JsonParser.parse(bytes, source_name, limits),
        FormatKind::Xml => xml::XmlParser.parse(bytes, source_name, limits),
        FormatKind::Eml => eml::EmlParser.parse(bytes, source_name, limits),
        FormatKind::Rtf => rtf::RtfParser.parse(bytes, source_name, limits),
        FormatKind::Txt => txt::TxtParser.parse(bytes, source_name, limits),
    }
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

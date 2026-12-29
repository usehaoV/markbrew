use std::io::Cursor;

use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::FormatKind;
use crate::text::sanitize_source_name;

/// 魔数优先、扩展名辅助的离线文档格式嗅探器。
pub fn detect_format(
    source_name: &str,
    bytes: &[u8],
    format_override: Option<FormatKind>,
) -> Result<FormatKind, CoreError> {
    if bytes.is_empty() {
        return Err(CoreError::EmptyInput);
    }

    if let Some(kind) = format_override {
        validate_magic_for_kind(kind, bytes)?;
        return Ok(kind);
    }

    let clean_name = sanitize_source_name(source_name);
    let ext = clean_name
        .rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase())
        .unwrap_or_default();

    // 若扩展名明确，先匹配再校验魔数防止伪造后缀
    if !ext.is_empty() {
        let kind = match ext.as_str() {
            "docx" => FormatKind::Docx,
            "xlsx" => FormatKind::Xlsx,
            "pptx" => FormatKind::Pptx,
            "epub" => FormatKind::Epub,
            "odt" => FormatKind::Odt,
            "pdf" => FormatKind::Pdf,
            "csv" | "tsv" => FormatKind::Csv,
            "html" | "htm" => FormatKind::Html,
            "json" => FormatKind::Json,
            "xml" => FormatKind::Xml,
            "eml" => FormatKind::Eml,
            "rtf" => FormatKind::Rtf,
            "ipynb" => FormatKind::Ipynb,
            "yaml" | "yml" => FormatKind::Yaml,
            "toml" => FormatKind::Toml,
            "log" => FormatKind::Log,
            "txt" | "md" | "markdown" => FormatKind::Txt,
            "doc" | "xls" | "ppt" => {
                return Err(CoreError::UnsupportedFormat {
                    format: format!(".{ext}"),
                    hint: String::from(
                        "暂不支持老旧二进制 Office 格式，请先另存为 .docx / .xlsx / .pptx。",
                    ),
                });
            }
            other => {
                return Err(CoreError::UnsupportedFormat {
                    format: format!(".{other}"),
                    hint: String::from(
                        "当前仅支持 .docx / .xlsx / .pptx / .epub / .odt / .pdf / .csv / .tsv / .html / .json / .xml / .eml / .rtf / .ipynb / .yaml / .yml / .toml / .log / .txt / .md。",
                    ),
                });
            }
        };
        validate_magic_for_kind(kind, bytes)?;
        return Ok(kind);
    }

    // 无扩展名（如 stdin 管道或裸文件名）：先按魔数识别，再按文本特征嗅探
    if is_pdf_magic(bytes) {
        return Ok(FormatKind::Pdf);
    }

    if is_zip_magic(bytes) {
        return sniff_zip_office_format(bytes);
    }

    if is_rtf_magic(bytes) {
        return Ok(FormatKind::Rtf);
    }

    if bytes.contains(&0) {
        return Err(CoreError::BinaryContentInText);
    }

    let sample_bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Some(kind) = sniff_json_or_ipynb_bytes(sample_bytes) {
        return Ok(kind);
    }
    let sample = String::from_utf8_lossy(&sample_bytes[..sample_bytes.len().min(8192)]);
    Ok(detect_text_format(&sample))
}

#[must_use]
pub fn is_zip_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x50, 0x4B, 0x03, 0x04]) || bytes.starts_with(&[0x50, 0x4B, 0x05, 0x06])
}

#[must_use]
pub fn is_pdf_magic(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

#[must_use]
pub fn is_rtf_magic(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{\\rtf")
}

fn validate_magic_for_kind(kind: FormatKind, bytes: &[u8]) -> Result<(), CoreError> {
    match kind {
        FormatKind::Docx
        | FormatKind::Xlsx
        | FormatKind::Pptx
        | FormatKind::Epub
        | FormatKind::Odt => {
            if !is_zip_magic(bytes) {
                return Err(CoreError::InvalidMagic {
                    expected: "ZIP (PK\\x03\\x04)",
                    detail: format!("该文件不是有效的 {} 压缩文档格式。", kind.as_str()),
                });
            }
            Ok(())
        }
        FormatKind::Pdf => {
            if !is_pdf_magic(bytes) {
                return Err(CoreError::InvalidMagic {
                    expected: "PDF (%PDF-)",
                    detail: String::from("该文件头缺少 %PDF- 魔数，不是有效的 PDF 文档。"),
                });
            }
            Ok(())
        }
        FormatKind::Rtf => {
            if !is_rtf_magic(bytes) {
                return Err(CoreError::InvalidMagic {
                    expected: "RTF ({\\rtf)",
                    detail: String::from("文件头缺少 {\\rtf 标识，不是有效的 RTF 文档。"),
                });
            }
            Ok(())
        }
        FormatKind::Csv
        | FormatKind::Html
        | FormatKind::Json
        | FormatKind::Xml
        | FormatKind::Eml
        | FormatKind::Ipynb
        | FormatKind::Yaml
        | FormatKind::Toml
        | FormatKind::Log
        | FormatKind::Txt => {
            if bytes.contains(&0) {
                return Err(CoreError::BinaryContentInText);
            }
            Ok(())
        }
    }
}

fn sniff_zip_office_format(bytes: &[u8]) -> Result<FormatKind, CoreError> {
    let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| CoreError::ParseError {
        format: "ZIP",
        detail: String::from("压缩文档结构损坏或无法读取目录表。"),
    })?;

    let mut has_epub_container = false;
    let mut has_odt_content = false;
    for name_res in archive.file_names() {
        let Ok(name) = name_res else {
            continue;
        };
        if name.as_ref() == "word/document.xml" {
            return Ok(FormatKind::Docx);
        }
        if name.as_ref() == "xl/workbook.xml" {
            return Ok(FormatKind::Xlsx);
        }
        if name.as_ref() == "ppt/presentation.xml" {
            return Ok(FormatKind::Pptx);
        }
        if name.as_ref() == "META-INF/container.xml" {
            has_epub_container = true;
        }
        if name.as_ref() == "content.xml" {
            has_odt_content = true;
        }
    }
    if has_odt_content {
        return Ok(FormatKind::Odt);
    }
    if has_epub_container {
        return Ok(FormatKind::Epub);
    }

    Err(CoreError::UnsupportedFormat {
        format: String::from("ZIP"),
        hint: String::from(
            "检测到普通 ZIP 归档，未包含可识别的 DOCX / XLSX / PPTX / EPUB / ODT 文档结构。",
        ),
    })
}

/// 对纯文本输入进行轻量启发式格式判断（JSON / XML / HTML / CSV / TXT）。
#[must_use]
pub fn detect_text_format(content: &str) -> FormatKind {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return FormatKind::Txt;
    }
    if looks_like_ipynb(trimmed) {
        return FormatKind::Ipynb;
    }
    if looks_like_json(trimmed) {
        return FormatKind::Json;
    }
    if looks_like_xml(trimmed) {
        return FormatKind::Xml;
    }
    if looks_like_eml(trimmed) {
        return FormatKind::Eml;
    }
    if looks_like_html(trimmed) {
        return FormatKind::Html;
    }
    if looks_like_csv(trimmed) {
        return FormatKind::Csv;
    }
    FormatKind::Txt
}

#[must_use]
pub fn looks_like_json(s: &str) -> bool {
    let trimmed = s.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
}

#[must_use]
pub fn looks_like_ipynb(s: &str) -> bool {
    let trimmed = s.trim();
    if !trimmed.starts_with('{') {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(trimmed).is_ok_and(|v| is_ipynb_json_value(&v))
}

fn is_ipynb_json_value(val: &serde_json::Value) -> bool {
    val.as_object().is_some_and(|obj| {
        obj.contains_key("nbformat") && obj.get("cells").is_some_and(serde_json::Value::is_array)
    })
}

fn sniff_json_or_ipynb_bytes(bytes: &[u8]) -> Option<FormatKind> {
    let &first = bytes.iter().find(|b| !b.is_ascii_whitespace())?;
    if first != b'{' && first != b'[' {
        return None;
    }
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let val = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
    if is_ipynb_json_value(&val) {
        Some(FormatKind::Ipynb)
    } else {
        Some(FormatKind::Json)
    }
}

#[must_use]
pub fn looks_like_xml(s: &str) -> bool {
    let bytes = s.trim_start().as_bytes();
    bytes.len() >= 5 && bytes[..5].eq_ignore_ascii_case(b"<?xml")
}

/// 保守识别 RFC 5322 邮件：头部块须含 `From:` 且至少再命中 2 个标准邮件头。
#[must_use]
pub fn looks_like_eml(s: &str) -> bool {
    let mut has_from = false;
    let mut extra_headers = 0usize;
    let mut header_lines = 0usize;

    for raw_line in s.lines().take(40) {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            break;
        }
        if (line.starts_with(' ') || line.starts_with('\t')) && header_lines > 0 {
            continue;
        }
        let Some((name, _)) = line.split_once(':') else {
            return false;
        };
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
        header_lines += 1;
        match name.to_ascii_lowercase().as_str() {
            "from" => has_from = true,
            "to" | "cc" | "subject" | "date" | "message-id" | "mime-version" | "content-type" => {
                extra_headers += 1;
            }
            _ => {}
        }
    }

    has_from && extra_headers >= 2
}

#[must_use]
pub fn looks_like_html(s: &str) -> bool {
    let lower = s
        .chars()
        .take(4096)
        .collect::<String>()
        .to_ascii_lowercase();
    const HTML_MARKERS: &[&str] = &[
        "<!doctype html",
        "<html",
        "<body",
        "<div",
        "<p>",
        "<p ",
        "<h1",
        "<h2",
        "<h3",
        "<h4",
        "<table",
        "<tr",
        "<td",
        "<th",
        "<ul",
        "<ol",
        "<li",
        "<br",
        "<strong",
        "<em",
        "<a ",
        "<section",
        "<article",
        "<blockquote",
        "<pre",
    ];
    HTML_MARKERS.iter().any(|m| lower.contains(m)) && lower.contains('>')
}

#[must_use]
pub fn looks_like_csv(s: &str) -> bool {
    let lines: Vec<&str> = s
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(6)
        .collect();
    if lines.len() < 2 {
        return false;
    }
    if lines[0].starts_with('#') || lines[0].starts_with('|') {
        return false;
    }
    for delim in [',', '\t', ';'] {
        let counts: Vec<usize> = lines
            .iter()
            .map(|line| count_unquoted_delimiter(line, delim))
            .collect();
        if counts[0] >= 1 && counts.iter().all(|&c| c == counts[0]) {
            return true;
        }
    }
    false
}

#[must_use]
pub fn count_unquoted_delimiter(line: &str, delim: char) -> usize {
    let mut in_quotes = false;
    let mut count = 0usize;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && ch == delim {
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_pdf_and_rejects_spoofed_magic() {
        let fake_docx = detect_format("fake.docx", b"not a zip", None);
        assert!(matches!(fake_docx, Err(CoreError::InvalidMagic { .. })));

        let fake_pdf = detect_format("fake.pdf", b"not a pdf", None);
        assert!(matches!(fake_pdf, Err(CoreError::InvalidMagic { .. })));

        let pdf = detect_format("doc.pdf", b"%PDF-1.7\n...", None).expect("pdf ext");
        assert_eq!(pdf, FormatKind::Pdf);

        let stdin_pdf = detect_format("-", b"%PDF-1.7\n...", None).expect("pdf stdin");
        assert_eq!(stdin_pdf, FormatKind::Pdf);
    }

    #[test]
    fn sniffs_stdin_html_csv_and_txt() {
        assert_eq!(
            detect_format("-", b"<h1>Hello</h1><p>World</p>", None).expect("html"),
            FormatKind::Html
        );
        assert_eq!(
            detect_format("-", b"a,b,c\n1,2,3\n", None).expect("csv"),
            FormatKind::Csv
        );
        assert_eq!(
            detect_format("-", b"# Markdown\n\nPlain text.", None).expect("txt"),
            FormatKind::Txt
        );
        assert_eq!(
            detect_format("-", br#"{"ok": true}"#, None).expect("json"),
            FormatKind::Json
        );
        assert_eq!(
            detect_format("-", br#"<?xml version="1.0"?><root><p>Hi</p></root>"#, None)
                .expect("xml"),
            FormatKind::Xml
        );
        // 首字符为多字节 UTF-8 时不得因字节切片 panic
        assert_eq!(
            detect_format("-", "<h1>中文标题</h1><p>测试</p>".as_bytes(), None).expect("cn html"),
            FormatKind::Html
        );
        assert_eq!(
            detect_format("-", "中文纯文本内容".as_bytes(), None).expect("cn txt"),
            FormatKind::Txt
        );
        assert_eq!(
            detect_format("-", br#"{\rtf1\ansi Hello\par}"#, None).expect("rtf"),
            FormatKind::Rtf
        );
        assert_eq!(
            detect_format(
                "-",
                b"From: dev@example.com\r\nTo: team@example.com\r\nSubject: Hi\r\n\r\nBody",
                None
            )
            .expect("eml"),
            FormatKind::Eml
        );
        assert!(matches!(
            detect_format("fake.rtf", b"not rtf", None),
            Err(CoreError::InvalidMagic { .. })
        ));
        assert_eq!(
            detect_format("-", br#"{"nbformat": 4, "cells": []}"#, None).expect("ipynb stdin"),
            FormatKind::Ipynb
        );
        // 显式 .json 扩展名不抢普通 JSON 语义
        assert_eq!(
            detect_format("data.json", br#"{"nbformat": 4, "cells": []}"#, None)
                .expect("explicit json ext"),
            FormatKind::Json
        );
        assert_eq!(
            detect_format("config.yaml", b"a: 1\n", None).expect("yaml ext"),
            FormatKind::Yaml
        );
        assert_eq!(
            detect_format("config.yml", b"a: 1\n", None).expect("yml ext"),
            FormatKind::Yaml
        );
        assert_eq!(
            detect_format("Cargo.toml", b"[package]\nname = \"x\"\n", None).expect("toml ext"),
            FormatKind::Toml
        );
        assert_eq!(
            detect_format("app.log", b"INFO ok\n", None).expect("log ext"),
            FormatKind::Log
        );
    }
}

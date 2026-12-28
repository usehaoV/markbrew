use std::collections::HashMap;
use std::io::Cursor;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::html::{convert_html_to_blocks_with_ctx, extract_html_title};
use crate::parser::zip_guard::{preflight_zip_archive, read_zip_entry_string};
use crate::text::sanitize_source_name;
use crate::traits::{FormatParser, ParseContext};

const MAX_XML_DEPTH: usize = 128;

/// EPUB 离线解析器：按 OPF spine 顺序提取 XHTML 正文，保留章节分隔与核心元数据。
pub struct EpubParser;

impl FormatParser for EpubParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        self.parse_with_context(bytes, name, limits, &ParseContext::default())
    }

    fn parse_with_context(
        &self,
        bytes: &[u8],
        name: &str,
        limits: &Limits,
        ctx: &ParseContext,
    ) -> Result<Document, CoreError> {
        preflight_zip_archive(bytes, "META-INF/container.xml", limits)?;

        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
                format: "EPUB",
                detail: format!("无法打开 EPUB 压缩文档：{err}"),
            })?;

        let container_xml = read_zip_entry_string(&mut archive, "META-INF/container.xml", limits)?
            .ok_or_else(|| CoreError::ParseError {
                format: "EPUB",
                detail: String::from("缺少 META-INF/container.xml。"),
            })?;

        let opf_raw_path = parse_container_opf_path(&container_xml)?;
        let opf_path = resolve_safe_zip_path("", &opf_raw_path)?;
        let opf_dir = parent_zip_dir(&opf_path);

        let opf_xml = read_zip_entry_string(&mut archive, &opf_path, limits)?.ok_or_else(|| {
            CoreError::ParseError {
                format: "EPUB",
                detail: format!("未找到 OPF 包描述文件：{opf_path}"),
            }
        })?;

        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Epub, bytes.len());
        let package = parse_opf_package(&opf_xml, &mut doc.meta)?;

        let mut chapter_count = 0usize;
        for idref in &package.spine {
            let Some(item) = package.manifest.get(idref) else {
                doc.meta
                    .warnings
                    .push(format!("OPF spine 引用了缺失的 manifest 条目：{idref}"));
                continue;
            };
            if !is_html_manifest_item(&item.media_type, &item.href) {
                continue;
            }
            let chapter_path = resolve_safe_zip_path(opf_dir, &item.href)?;
            let Some(xhtml) = read_zip_entry_string(&mut archive, &chapter_path, limits)? else {
                doc.meta
                    .warnings
                    .push(format!("缺少 EPUB 章节文件：{chapter_path}"));
                continue;
            };

            let (chapter_blocks, mut chapter_findings) =
                convert_html_to_blocks_with_ctx(&xhtml, limits, ctx)?;
            for finding in &mut chapter_findings {
                finding.location = format!("{chapter_path}: {}", finding.location);
            }
            doc.pending_hidden.extend(chapter_findings);
            if chapter_blocks.is_empty() {
                continue;
            }

            if chapter_count > 0 {
                let starts_with_heading =
                    matches!(chapter_blocks.first(), Some(Block::Heading { .. }));
                let label = if starts_with_heading {
                    None
                } else {
                    extract_html_title(&xhtml)
                };
                doc.blocks.push(Block::SectionBreak { label });
            } else if !matches!(chapter_blocks.first(), Some(Block::Heading { .. }))
                && let Some(title) = extract_html_title(&xhtml)
                && doc.meta.title.as_deref() != Some(title.as_str())
            {
                doc.blocks.push(Block::Heading {
                    level: 2,
                    text: title,
                });
            }

            doc.blocks.extend(chapter_blocks);
            chapter_count += 1;
        }

        doc.meta.section_count = chapter_count;
        Ok(doc)
    }
}

struct ManifestItem {
    href: String,
    media_type: String,
}

struct OpfPackage {
    manifest: HashMap<String, ManifestItem>,
    spine: Vec<String>,
}

fn parse_container_opf_path(xml: &str) -> Result<String, CoreError> {
    let mut reader = XmlReader::from_str(xml);
    let mut depth = 0usize;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                check_xml_depth(depth, "EPUB")?;
                if e.local_name().as_ref() == "rootfile"
                    && let Some(path) = find_attr(&e, "full-path")
                {
                    return Ok(path);
                }
            }
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "rootfile"
                    && let Some(path) = find_attr(&e, "full-path")
                {
                    return Ok(path);
                }
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "EPUB",
                    detail: format!("解析 META-INF/container.xml 失败：{err}"),
                });
            }
            _ => {}
        }
    }

    Err(CoreError::ParseError {
        format: "EPUB",
        detail: String::from("META-INF/container.xml 中缺少 rootfile full-path。"),
    })
}

fn parse_opf_package(xml: &str, meta: &mut crate::ir::DocMeta) -> Result<OpfPackage, CoreError> {
    let mut reader = XmlReader::from_str(xml);
    let mut depth = 0usize;
    let mut in_metadata = false;
    let mut active_meta_field: Option<&'static str> = None;
    let mut meta_buf = String::new();

    let mut manifest = HashMap::new();
    let mut spine = Vec::new();

    let flush_meta =
        |field: &mut Option<&'static str>, buf: &mut String, meta: &mut crate::ir::DocMeta| {
            if let Some(name) = field.take() {
                let val = buf.trim();
                if !val.is_empty() {
                    match name {
                        "title" if meta.title.is_none() => meta.title = Some(val.to_string()),
                        "author" if meta.author.is_none() => meta.author = Some(val.to_string()),
                        "created_at" if meta.created_at.is_none() => {
                            meta.created_at = Some(val.to_string());
                        }
                        _ => {}
                    }
                }
            }
            buf.clear();
        };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                check_xml_depth(depth, "EPUB")?;
                match e.local_name().as_ref() {
                    "metadata" => in_metadata = true,
                    "title" if in_metadata => {
                        active_meta_field = Some("title");
                        meta_buf.clear();
                    }
                    "creator" if in_metadata => {
                        active_meta_field = Some("author");
                        meta_buf.clear();
                    }
                    "date" if in_metadata => {
                        active_meta_field = Some("created_at");
                        meta_buf.clear();
                    }
                    "item" => register_manifest_item(&e, &mut manifest),
                    "itemref" => {
                        if let Some(idref) = find_attr(&e, "idref") {
                            spine.push(idref);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "item" => register_manifest_item(&e, &mut manifest),
                "itemref" => {
                    if let Some(idref) = find_attr(&e, "idref") {
                        spine.push(idref);
                    }
                }
                _ => {}
            },
            Ok(Event::Text(t)) if active_meta_field.is_some() => {
                meta_buf.push_str(&t.xml_content(XmlVersion::Implicit1_0));
            }
            Ok(Event::GeneralRef(g)) if active_meta_field.is_some() => {
                if let Ok(Some(ch)) = g.resolve_char_ref() {
                    meta_buf.push(ch);
                } else {
                    let name = g.xml_content(XmlVersion::Implicit1_0);
                    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(&name) {
                        meta_buf.push_str(resolved);
                    }
                }
            }
            Ok(Event::End(e)) => {
                match e.local_name().as_ref() {
                    "metadata" => {
                        flush_meta(&mut active_meta_field, &mut meta_buf, meta);
                        in_metadata = false;
                    }
                    "title" | "creator" | "date" if in_metadata => {
                        flush_meta(&mut active_meta_field, &mut meta_buf, meta);
                    }
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "EPUB",
                    detail: format!("解析 OPF 包描述文件失败：{err}"),
                });
            }
            _ => {}
        }
    }

    Ok(OpfPackage { manifest, spine })
}

fn register_manifest_item(e: &BytesStart<'_>, manifest: &mut HashMap<String, ManifestItem>) {
    if let (Some(id), Some(href)) = (find_attr(e, "id"), find_attr(e, "href")) {
        let media_type = find_attr(e, "media-type").unwrap_or_default();
        manifest.insert(id, ManifestItem { href, media_type });
    }
}

fn is_html_manifest_item(media_type: &str, href: &str) -> bool {
    let mt = media_type.to_ascii_lowercase();
    if mt.contains("xhtml") || mt.contains("html") {
        return true;
    }
    let clean = href.split(['#', '?']).next().unwrap_or(href);
    let lower = clean.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn parent_zip_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// 将相对 OPF 目录的引用归一化为安全 ZIP 条目路径，拦截目录穿越与非法分隔符。
pub(crate) fn resolve_safe_zip_path(base_dir: &str, raw_href: &str) -> Result<String, CoreError> {
    let stripped = raw_href.split(['#', '?']).next().unwrap_or(raw_href).trim();
    let decoded = percent_decode_utf8(stripped)?;
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.contains('\\')
        || decoded.contains('\0')
        || decoded.contains(':')
    {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "EPUB 包含不安全的内部路径引用：{raw_href}"
        )));
    }

    let mut stack: Vec<&str> = Vec::new();
    for seg in base_dir.split('/') {
        if !seg.is_empty() && seg != "." {
            stack.push(seg);
        }
    }
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(CoreError::SecurityLimitExceeded(format!(
                        "EPUB 内部路径越界（拒绝目录穿越）：{raw_href}"
                    )));
                }
            }
            other => stack.push(other),
        }
    }

    if stack.is_empty() {
        return Err(CoreError::ParseError {
            format: "EPUB",
            detail: format!("EPUB 内部引用路径为空：{raw_href}"),
        });
    }

    Ok(stack.join("/"))
}

fn percent_decode_utf8(input: &str) -> Result<String, CoreError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| CoreError::ParseError {
        format: "EPUB",
        detail: format!("EPUB 路径编码不是有效 UTF-8：{input}"),
    })
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn find_attr(e: &BytesStart<'_>, local_name: &str) -> Option<String> {
    for attr_res in e.attributes() {
        let Ok(attr) = attr_res else {
            continue;
        };
        if attr.key.local_name().as_ref() == local_name
            && let Ok(val) = attr.normalized_value(XmlVersion::Implicit1_0)
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn check_xml_depth(depth: usize, format: &'static str) -> Result<(), CoreError> {
    if depth > MAX_XML_DEPTH {
        return Err(CoreError::ParseError {
            format,
            detail: format!("{format} 内部 XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in files {
                writer.start_file(*name, opts).expect("start file");
                writer.write_all(data).expect("write data");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_epub_in_spine_order_with_metadata_and_section_breaks() {
        let bytes = build_zip(&[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?>
                <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
                  <rootfiles>
                    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
                  </rootfiles>
                </container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<?xml version="1.0"?>
                <package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>离线电子书样本</dc:title>
                    <dc:creator>markbrew-author</dc:creator>
                    <dc:date>2026-12-27</dc:date>
                  </metadata>
                  <manifest>
                    <item id="ch2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
                    <item id="ch1" href="text/ch%201.xhtml" media-type="application/xhtml+xml"/>
                  </manifest>
                  <spine>
                    <itemref idref="ch1"/>
                    <itemref idref="ch2"/>
                  </spine>
                </package>"#
                    .as_bytes(),
            ),
            (
                "OEBPS/text/ch 1.xhtml",
                r#"<html><head><title>第一章</title></head><body><h1>第一章</h1><p>开篇内容。</p></body></html>"#
                    .as_bytes(),
            ),
            (
                "OEBPS/text/ch2.xhtml",
                r#"<html><head><title>第二章</title></head><body><p>收尾内容。</p></body></html>"#
                    .as_bytes(),
            ),
        ]);

        let doc = EpubParser
            .parse(&bytes, "book.epub", &Limits::default())
            .expect("epub parses");
        assert_eq!(doc.meta.format, FormatKind::Epub);
        assert_eq!(doc.meta.title.as_deref(), Some("离线电子书样本"));
        assert_eq!(doc.meta.author.as_deref(), Some("markbrew-author"));
        assert_eq!(doc.meta.created_at.as_deref(), Some("2026-12-27"));
        assert_eq!(doc.meta.section_count, 2);

        let rendered = format!("{:?}", doc.blocks);
        let pos1 = rendered.find("开篇内容").expect("ch1 present");
        let pos2 = rendered.find("收尾内容").expect("ch2 present");
        assert!(pos1 < pos2, "spine order preserved");
        assert!(rendered.contains("SectionBreak { label: Some(\"第二章\") }"));
    }

    #[test]
    fn rejects_epub_path_traversal_and_percent_encoded_escape() {
        assert!(matches!(
            resolve_safe_zip_path("OEBPS", "../../etc/passwd"),
            Err(CoreError::SecurityLimitExceeded(_))
        ));
        assert!(matches!(
            resolve_safe_zip_path("OEBPS", "%2e%2e/%2e%2e/secret.xhtml"),
            Err(CoreError::SecurityLimitExceeded(_))
        ));
        assert_eq!(
            resolve_safe_zip_path("OEBPS", "../shared/ch1.xhtml").expect("valid relative"),
            "shared/ch1.xhtml"
        );
    }

    #[test]
    fn epub_isolates_hidden_html_in_chapter_with_chapter_location() {
        let bytes = build_zip(&[
            ("mimetype", b"application/epub+zip"),
            (
                "META-INF/container.xml",
                br#"<?xml version="1.0"?>
                <container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
                  <rootfiles>
                    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
                  </rootfiles>
                </container>"#,
            ),
            (
                "OEBPS/content.opf",
                br#"<?xml version="1.0"?>
                <package xmlns="http://www.idpf.org/2007/opf" version="3.0">
                  <manifest>
                    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
                  </manifest>
                  <spine><itemref idref="ch1"/></spine>
                </package>"#,
            ),
            (
                "OEBPS/text/ch1.xhtml",
                br#"<html><body><p>VISIBLE_CH</p><div hidden>EPUB_CANARY</div></body></html>"#,
            ),
        ]);

        let doc = EpubParser
            .parse_with_context(
                &bytes,
                "book.epub",
                &Limits::default(),
                &ParseContext::default(),
            )
            .expect("epub parses");
        let rendered = format!("{:?}", doc.blocks).replace("\\\\_", "_");
        assert!(rendered.contains("VISIBLE_CH"), "got: {rendered}");
        assert!(!rendered.contains("EPUB_CANARY"));
        assert_eq!(doc.pending_hidden.len(), 1);
        assert!(
            doc.pending_hidden[0]
                .location
                .starts_with("OEBPS/text/ch1.xhtml:")
        );
    }
}

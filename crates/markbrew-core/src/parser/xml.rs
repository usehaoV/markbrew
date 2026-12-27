use quick_xml::events::Event;
use quick_xml::{Reader as XmlReader, XmlVersion};

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

const MAX_XML_DEPTH: usize = 128;
const MAX_XML_NODES: usize = 200_000;

/// XML 离线解析器：校验良构性、剥离声明与注释噪音并按统一缩进输出为保真 `xml` 代码块。
pub struct XmlParser;

impl FormatParser for XmlParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Xml, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        if text.trim().is_empty() {
            return Ok(doc);
        }

        let formatted = format_xml_clean(&text)?;
        if formatted.is_empty() {
            doc.meta
                .warnings
                .push(String::from("XML 文档未包含任何元素节点。"));
            return Ok(doc);
        }

        doc.blocks.push(Block::CodeBlock {
            lang: Some(String::from("xml")),
            code: formatted,
        });
        Ok(doc)
    }
}

fn format_xml_clean(input: &str) -> Result<String, CoreError> {
    let mut reader = XmlReader::from_str(input);
    let mut out = String::with_capacity(input.len().min(65_536));
    let mut depth: usize = 0;
    let mut node_count: usize = 0;
    let mut saw_element = false;

    let mut pending_open: Option<String> = None;
    let mut pending_text = String::new();

    let flush_open_as_container =
        |out: &mut String, depth: &mut usize, pending_open: &mut Option<String>| {
            if let Some(open) = pending_open.take() {
                push_indent(out, *depth);
                out.push_str(&open);
                out.push('\n');
                *depth += 1;
            }
        };

    let flush_text_block = |out: &mut String, depth: usize, pending_text: &mut String| {
        let trimmed = pending_text.trim();
        if !trimmed.is_empty() {
            push_indent(out, depth);
            out.push_str(trimmed);
            out.push('\n');
        }
        pending_text.clear();
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                saw_element = true;
                node_count += 1;
                if node_count > MAX_XML_NODES {
                    return Err(CoreError::ParseError {
                        format: "XML",
                        detail: format!("XML 节点数量超过安全上限（{MAX_XML_NODES}）。"),
                    });
                }
                if pending_open.is_some() {
                    flush_open_as_container(&mut out, &mut depth, &mut pending_open);
                }
                flush_text_block(&mut out, depth, &mut pending_text);
                if depth >= MAX_XML_DEPTH {
                    return Err(CoreError::ParseError {
                        format: "XML",
                        detail: format!("XML 嵌套层级超过安全上限（{MAX_XML_DEPTH}）。"),
                    });
                }
                let raw = e.as_ref();
                pending_open = Some(format!("<{raw}>"));
            }
            Ok(Event::Empty(e)) => {
                saw_element = true;
                node_count += 1;
                if node_count > MAX_XML_NODES {
                    return Err(CoreError::ParseError {
                        format: "XML",
                        detail: format!("XML 节点数量超过安全上限（{MAX_XML_NODES}）。"),
                    });
                }
                if pending_open.is_some() {
                    flush_open_as_container(&mut out, &mut depth, &mut pending_open);
                }
                flush_text_block(&mut out, depth, &mut pending_text);
                let raw = e.as_ref().trim_end();
                push_indent(&mut out, depth);
                out.push('<');
                out.push_str(raw);
                out.push_str(" />\n");
            }
            Ok(Event::End(e)) => {
                let raw_name = e.as_ref().trim();
                if let Some(open) = pending_open.take() {
                    let trimmed = pending_text.trim();
                    push_indent(&mut out, depth);
                    out.push_str(&open);
                    if !trimmed.is_empty() && !trimmed.contains('\n') {
                        out.push_str(trimmed);
                        out.push_str("</");
                        out.push_str(raw_name);
                        out.push_str(">\n");
                    } else if trimmed.is_empty() {
                        out.push_str("</");
                        out.push_str(raw_name);
                        out.push_str(">\n");
                    } else {
                        out.push('\n');
                        for line in trimmed.lines() {
                            let l = line.trim();
                            if !l.is_empty() {
                                push_indent(&mut out, depth + 1);
                                out.push_str(l);
                                out.push('\n');
                            }
                        }
                        push_indent(&mut out, depth);
                        out.push_str("</");
                        out.push_str(raw_name);
                        out.push_str(">\n");
                    }
                    pending_text.clear();
                } else {
                    flush_text_block(&mut out, depth, &mut pending_text);
                    depth = depth.saturating_sub(1);
                    push_indent(&mut out, depth);
                    out.push_str("</");
                    out.push_str(raw_name);
                    out.push_str(">\n");
                }
            }
            Ok(Event::Text(e)) => {
                pending_text.push_str(e.as_ref());
            }
            Ok(Event::GeneralRef(e)) => {
                let name = e.xml_content(XmlVersion::Implicit1_0);
                pending_text.push('&');
                pending_text.push_str(&name);
                pending_text.push(';');
            }
            Ok(Event::CData(e)) => {
                pending_text.push_str("<![CDATA[");
                pending_text.push_str(e.as_ref());
                pending_text.push_str("]]>");
            }
            Ok(Event::Decl(_) | Event::Comment(_) | Event::PI(_) | Event::DocType(_)) => {}
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "XML",
                    detail: format!("XML 解析失败：{err}"),
                });
            }
        }
    }

    if !saw_element {
        return Ok(String::new());
    }

    if pending_open.is_some() || depth != 0 {
        return Err(CoreError::ParseError {
            format: "XML",
            detail: String::from("XML 存在未闭合的标签。"),
        });
    }

    Ok(out.trim_end().to_string())
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_xml_stripping_decl_and_comments_preserving_entities() {
        let input = br#"<?xml version="1.0" encoding="UTF-8"?>
<!-- comment noise -->
<config env="prod"><name>A &amp; B</name><flag enabled="true"/><note><![CDATA[raw <tag>]]></note></config>"#;
        let doc = XmlParser
            .parse(input, "app.xml", &Limits::default())
            .expect("xml parses");
        assert_eq!(doc.meta.format, FormatKind::Xml);
        let Block::CodeBlock { lang, code } = &doc.blocks[0] else {
            panic!("expected xml code block");
        };
        assert_eq!(lang.as_deref(), Some("xml"));
        assert!(!code.contains("comment noise"));
        assert!(!code.contains("<?xml"));
        assert!(code.contains("  <name>A &amp; B</name>"));
        assert!(code.contains("  <flag enabled=\"true\" />"));
        assert!(code.contains("  <note><![CDATA[raw <tag>]]></note>"));
    }

    #[test]
    fn rejects_unclosed_and_overly_deep_xml() {
        let unclosed = XmlParser
            .parse(b"<root><item>x</root>", "bad.xml", &Limits::default())
            .expect_err("mismatched tags fail");
        assert!(matches!(
            unclosed,
            CoreError::ParseError { format: "XML", .. }
        ));

        let mut deep = String::new();
        for _ in 0..140 {
            deep.push_str("<a>");
        }
        for _ in 0..140 {
            deep.push_str("</a>");
        }
        let err = XmlParser
            .parse(deep.as_bytes(), "deep.xml", &Limits::default())
            .expect_err("deep xml fails");
        assert!(matches!(err, CoreError::ParseError { format: "XML", .. }));
    }
}

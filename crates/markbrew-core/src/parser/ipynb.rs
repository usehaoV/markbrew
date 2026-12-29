use serde_json::Value;

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::log::strip_ansi_escape;
use crate::parser::md_blocks::markdown_to_blocks;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

const MAX_CELLS: usize = 2_000;
const MAX_TEXT_OUTPUT_LINES: usize = 80;
const MAX_TEXT_OUTPUT_CHARS: usize = 4_000;
const MAX_ERROR_FRAMES: usize = 10;
const MAX_ERROR_CHARS: usize = 2_000;

/// Jupyter Notebook (`.ipynb`) 离线解析器（平衡模式）：
/// - 保留 Markdown 单元格（经 `md_blocks` 转为一等 IR，正常走后续 `TransformPass`）
/// - 保留代码单元格（按 metadata 选择语言，附执行计数 `In [n]:`）
/// - 保留精简 `text/plain` / `stream` 输出与限长 `error` traceback（均先剥离 ANSI）
/// - 跳过 base64 图片等二进制输出并在正文与 `warnings` 中提示数量（不触发 `hidden` 隔离）
pub struct IpynbParser;

impl FormatParser for IpynbParser {
    fn parse(&self, bytes: &[u8], name: &str, _limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Ipynb, bytes.len());
        let text = decode_text_bytes(bytes, &mut doc.meta.warnings)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(doc);
        }

        let root: Value = serde_json::from_str(trimmed).map_err(|err| CoreError::ParseError {
            format: "IPYNB",
            detail: format!("Notebook JSON 解析失败：{err}"),
        })?;
        let obj = root.as_object().ok_or_else(|| CoreError::ParseError {
            format: "IPYNB",
            detail: String::from("Notebook 根节点必须为 JSON 对象。"),
        })?;

        let cells =
            obj.get("cells")
                .and_then(Value::as_array)
                .ok_or_else(|| CoreError::ParseError {
                    format: "IPYNB",
                    detail: String::from("Notebook 缺少有效的 `cells` 数组。"),
                })?;

        let metadata = obj.get("metadata").and_then(Value::as_object);
        if let Some(title) = metadata
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            doc.meta.title = Some(title.to_string());
        }

        let default_lang = extract_default_lang(metadata);
        let mut skipped_binary_outputs = 0usize;
        let mut truncated_outputs = 0usize;
        let mut processed_cells = 0usize;

        for (idx, cell_val) in cells.iter().enumerate() {
            if idx >= MAX_CELLS {
                doc.meta
                    .warnings
                    .push(format!("Notebook 单元格数超过上限 {MAX_CELLS}，已截断。"));
                break;
            }
            let Some(cell) = cell_val.as_object() else {
                continue;
            };
            processed_cells += 1;

            let cell_type = cell
                .get("cell_type")
                .and_then(Value::as_str)
                .unwrap_or("code");
            let source = join_json_string_or_array(cell.get("source"));

            match cell_type {
                "markdown" => {
                    if !source.trim().is_empty() {
                        doc.blocks.extend(markdown_to_blocks(&source));
                    }
                }
                "raw" => {
                    let trimmed_src = source.trim_end();
                    if !trimmed_src.is_empty() {
                        doc.blocks.push(Block::CodeBlock {
                            lang: Some(String::from("text")),
                            code: trimmed_src.to_string(),
                        });
                    }
                }
                _ => {
                    let exec_count = cell.get("execution_count").and_then(Value::as_u64);
                    let outputs = cell.get("outputs").and_then(Value::as_array);
                    let has_outputs = outputs.is_some_and(|arr| !arr.is_empty());
                    let code_trimmed = source.trim_end();

                    if code_trimmed.is_empty() && !has_outputs {
                        continue;
                    }

                    let label = match exec_count {
                        Some(n) => format!("In [{n}]:"),
                        None => String::from("In []:"),
                    };
                    doc.blocks.push(Block::Paragraph(label));

                    if !code_trimmed.is_empty() {
                        let cell_lang = cell
                            .get("metadata")
                            .and_then(Value::as_object)
                            .and_then(|m| m.get("language"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&default_lang);
                        doc.blocks.push(Block::CodeBlock {
                            lang: Some(cell_lang.to_ascii_lowercase()),
                            code: code_trimmed.to_string(),
                        });
                    }

                    if let Some(arr) = outputs {
                        for output_val in arr {
                            let Some(output) = output_val.as_object() else {
                                continue;
                            };
                            let (block_opt, skipped, was_truncated) = process_output(output);
                            skipped_binary_outputs += skipped;
                            if was_truncated {
                                truncated_outputs += 1;
                            }
                            if let Some(block) = block_opt {
                                doc.blocks.push(block);
                            }
                        }
                    }
                }
            }
        }

        if skipped_binary_outputs > 0 {
            let msg = format!("已跳过 {skipped_binary_outputs} 个图片／二进制输出。");
            doc.blocks.push(Block::Paragraph(format!("[{msg}]")));
            doc.meta.warnings.push(msg);
        }
        if truncated_outputs > 0 {
            doc.meta.warnings.push(format!(
                "已按长度／行数上限精简 {truncated_outputs} 段单元格输出。"
            ));
        }

        doc.meta.section_count = processed_cells.max(1);
        Ok(doc)
    }
}

fn extract_default_lang(metadata: Option<&serde_json::Map<String, Value>>) -> String {
    metadata
        .and_then(|m| m.get("kernelspec"))
        .and_then(Value::as_object)
        .and_then(|k| k.get("language"))
        .and_then(Value::as_str)
        .or_else(|| {
            metadata
                .and_then(|m| m.get("language_info"))
                .and_then(Value::as_object)
                .and_then(|l| l.get("name"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| String::from("python"))
}

fn join_json_string_or_array(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.replace("\r\n", "\n").replace('\r', "\n"),
        Some(Value::Array(items)) => {
            let mut out = String::new();
            for item in items {
                if let Some(s) = item.as_str() {
                    out.push_str(s);
                }
            }
            out.replace("\r\n", "\n").replace('\r', "\n")
        }
        _ => String::new(),
    }
}

/// 返回 `(可选文本块, 跳过的图片或二进制输出数量, 是否发生截断)`。
fn process_output(output: &serde_json::Map<String, Value>) -> (Option<Block>, usize, bool) {
    let output_type = output
        .get("output_type")
        .and_then(Value::as_str)
        .unwrap_or("");

    match output_type {
        "stream" => {
            let raw = join_json_string_or_array(output.get("text"));
            let clean = strip_ansi_escape(&raw);
            let trimmed = clean.trim_end();
            if trimmed.is_empty() {
                return (None, 0, false);
            }
            let stream_name = output
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("stdout");
            let prefixed = if stream_name == "stderr" {
                format!("[stderr]\n{trimmed}")
            } else {
                trimmed.to_string()
            };
            let (code, truncated) =
                truncate_text_output(&prefixed, MAX_TEXT_OUTPUT_LINES, MAX_TEXT_OUTPUT_CHARS);
            (
                Some(Block::CodeBlock {
                    lang: Some(String::from("text")),
                    code,
                }),
                0,
                truncated,
            )
        }
        "execute_result" | "display_data" => {
            let Some(data) = output.get("data").and_then(Value::as_object) else {
                return (None, 0, false);
            };
            let skipped = data.keys().filter(|mime| is_binary_mime(mime)).count();
            let plain_raw = join_json_string_or_array(data.get("text/plain"));
            let plain_clean = strip_ansi_escape(&plain_raw);
            let trimmed = plain_clean.trim_end();
            if trimmed.is_empty() {
                return (None, skipped, false);
            }
            let (code, truncated) =
                truncate_text_output(trimmed, MAX_TEXT_OUTPUT_LINES, MAX_TEXT_OUTPUT_CHARS);
            (
                Some(Block::CodeBlock {
                    lang: Some(String::from("text")),
                    code,
                }),
                skipped,
                truncated,
            )
        }
        "error" => {
            let ename = output
                .get("ename")
                .and_then(Value::as_str)
                .unwrap_or("Error");
            let evalue = output.get("evalue").and_then(Value::as_str).unwrap_or("");
            let mut lines = Vec::new();
            let header = if evalue.is_empty() {
                strip_ansi_escape(ename)
            } else {
                format!(
                    "{}: {}",
                    strip_ansi_escape(ename),
                    strip_ansi_escape(evalue)
                )
            };
            lines.push(header);

            let mut truncated = false;
            if let Some(tb) = output.get("traceback").and_then(Value::as_array) {
                let mut frames = Vec::new();
                for frame in tb {
                    if let Some(s) = frame.as_str() {
                        let clean = strip_ansi_escape(s);
                        let t = clean.trim_end();
                        if !t.is_empty() {
                            frames.push(t.to_string());
                        }
                    }
                }
                if frames.len() > MAX_ERROR_FRAMES {
                    let omitted = frames.len() - MAX_ERROR_FRAMES;
                    frames.truncate(MAX_ERROR_FRAMES);
                    frames.push(format!("[... omitted {omitted} traceback frames]"));
                    truncated = true;
                }
                lines.extend(frames);
            }

            let joined = lines.join("\n");
            let (code, char_trunc) = truncate_text_output(&joined, usize::MAX, MAX_ERROR_CHARS);
            (
                Some(Block::CodeBlock {
                    lang: Some(String::from("text")),
                    code,
                }),
                0,
                truncated || char_trunc,
            )
        }
        _ => (None, 0, false),
    }
}

fn is_binary_mime(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.starts_with("image/")
        || lower.starts_with("audio/")
        || lower.starts_with("video/")
        || lower == "application/pdf"
}

fn truncate_text_output(text: &str, max_lines: usize, max_chars: usize) -> (String, bool) {
    let mut lines: Vec<&str> = text.lines().collect();
    let mut truncated = false;
    let mut extra_note: Option<String> = None;

    if lines.len() > max_lines {
        let omitted = lines.len() - max_lines;
        lines.truncate(max_lines);
        extra_note = Some(format!("[... truncated {omitted} lines]"));
        truncated = true;
    }

    let mut out = lines.join("\n");
    if out.chars().count() > max_chars {
        let kept: String = out.chars().take(max_chars).collect();
        let omitted_chars = out.chars().count() - max_chars;
        out = format!("{kept}\n[... truncated {omitted_chars} chars]");
        truncated = true;
    } else if let Some(note) = extra_note {
        out.push('\n');
        out.push_str(&note);
    }

    (out, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notebook_balanced_mode_and_skips_base64_images() {
        let nb = r##"{
            "nbformat": 4,
            "metadata": {
                "title": "Demo Notebook",
                "kernelspec": {"language": "python"}
            },
            "cells": [
                {
                    "cell_type": "markdown",
                    "source": ["# 实验记录\n", "\n", "包含说明文本。"]
                },
                {
                    "cell_type": "code",
                    "execution_count": 3,
                    "source": ["import math\n", "print(math.pi)\n"],
                    "outputs": [
                        {
                            "output_type": "stream",
                            "name": "stdout",
                            "text": ["3.14159\n"]
                        },
                        {
                            "output_type": "display_data",
                            "data": {
                                "image/png": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB...",
                                "text/plain": ["<Figure size 640x480>"]
                            }
                        }
                    ]
                },
                {
                    "cell_type": "code",
                    "execution_count": 4,
                    "source": ["1 / 0"],
                    "outputs": [
                        {
                            "output_type": "error",
                            "ename": "ZeroDivisionError",
                            "evalue": "division by zero",
                            "traceback": ["\u001b[31mZeroDivisionError\u001b[0m: division by zero"]
                        }
                    ]
                }
            ]
        }"##;

        let doc = IpynbParser
            .parse(nb.as_bytes(), "demo.ipynb", &Limits::default())
            .expect("ipynb parses");

        assert_eq!(doc.meta.format, FormatKind::Ipynb);
        assert_eq!(doc.meta.title.as_deref(), Some("Demo Notebook"));
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Heading { level: 1, text } if text == "实验记录"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph(p) if p == "In [3]:"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::CodeBlock { lang: Some(l), code } if l == "python" && code.contains("math.pi")))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::CodeBlock { code, .. } if code.contains("3.14159")))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::CodeBlock { code, .. } if code.contains("ZeroDivisionError") && !code.contains('\x1b')))
        );
        assert!(
            !doc.blocks
                .iter()
                .any(|b| format!("{b:?}").contains("iVBORw0KGgo"))
        );
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph(p) if p.contains("已跳过 1 个图片")))
        );
        assert!(
            doc.meta
                .warnings
                .iter()
                .any(|w| w.contains("已跳过 1 个图片"))
        );
    }

    #[test]
    fn rejects_invalid_notebook_json() {
        let err = IpynbParser
            .parse(
                br#"{"not_a_notebook": true}"#,
                "bad.ipynb",
                &Limits::default(),
            )
            .expect_err("missing cells fails");
        assert!(matches!(
            err,
            CoreError::ParseError {
                format: "IPYNB",
                ..
            }
        ));
    }
}

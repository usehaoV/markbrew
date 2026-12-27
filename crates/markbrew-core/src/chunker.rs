use crate::emitter::markdown::{normalize_markdown, render_block};
use crate::error::CoreError;
use crate::ir::{Block, Chunk, Document};
use crate::tokens::{TokenEncoding, count_tokens_for_chunking};

/// 标题感知语义切块配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkOptions {
    pub max_tokens: usize,
    pub overlap_tokens: usize,
    pub encoding: TokenEncoding,
    pub preserve_tables: bool,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        Self {
            max_tokens: 512,
            overlap_tokens: 0,
            encoding: TokenEncoding::default(),
            preserve_tables: true,
        }
    }
}

#[derive(Debug, Clone)]
struct RenderedAtom {
    text: String,
    protected: bool,
    kind_label: &'static str,
}

#[derive(Debug, Clone)]
struct RawChunk {
    heading_path: Vec<String>,
    section_label: Option<String>,
    parts: Vec<String>,
    overlap_tail: Option<String>,
}

/// 按标题与章节边界对 `Document` IR 执行语义切块：
/// - 追踪 H1--H6 面包屑与 `SectionBreak` 章节标签；
/// - 保护代码块与表格不被腰斩（单块超预算时原样保留并记录告警）；
/// - 超长普通文本按句子／换行／字符安全边界拆分；
/// - 支持相邻块安全文本重叠（`overlap_tokens`）。
pub fn chunk_document(doc: &mut Document, opts: &ChunkOptions) -> Result<Vec<Chunk>, CoreError> {
    if opts.max_tokens == 0 {
        return Err(CoreError::InvalidOption(String::from(
            "--chunk-tokens 必须为大于 0 的正整数。",
        )));
    }
    if opts.overlap_tokens >= opts.max_tokens {
        return Err(CoreError::InvalidOption(format!(
            "--chunk-overlap ({}) 必须小于 --chunk-tokens ({})。",
            opts.overlap_tokens, opts.max_tokens
        )));
    }

    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut current_section: Option<String> = None;

    let mut pending_heading_blocks: Vec<String> = Vec::new();
    let mut current_parts: Vec<String> = Vec::new();
    let mut current_tokens: usize = 0;
    let mut current_has_body = false;
    let mut current_heading_path: Vec<String> = Vec::new();
    let mut current_section_label: Option<String> = None;
    let mut current_last_safe_text: Option<String> = None;

    let mut raw_chunks: Vec<RawChunk> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    let flush_current = |parts: &mut Vec<String>,
                         tokens: &mut usize,
                         has_body: &mut bool,
                         heading_path: &Vec<String>,
                         section_label: &Option<String>,
                         last_safe: &mut Option<String>,
                         out: &mut Vec<RawChunk>| {
        if !parts.is_empty() {
            out.push(RawChunk {
                heading_path: heading_path.clone(),
                section_label: section_label.clone(),
                parts: std::mem::take(parts),
                overlap_tail: last_safe.take(),
            });
            *tokens = 0;
            *has_body = false;
        }
    };

    for block in &doc.blocks {
        match block {
            Block::SectionBreak { label } => {
                let normalized_label = label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);

                if current_has_body {
                    flush_current(
                        &mut current_parts,
                        &mut current_tokens,
                        &mut current_has_body,
                        &current_heading_path,
                        &current_section_label,
                        &mut current_last_safe_text,
                        &mut raw_chunks,
                    );
                }

                if normalized_label.is_some() {
                    current_section = normalized_label;
                    heading_stack.clear();
                    current_heading_path.clear();
                    current_section_label = current_section.clone();
                }

                if let Some(rendered) = render_block(block, opts.preserve_tables) {
                    pending_heading_blocks.push(rendered);
                }
            }
            Block::Heading { level, text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }

                if current_has_body {
                    flush_current(
                        &mut current_parts,
                        &mut current_tokens,
                        &mut current_has_body,
                        &current_heading_path,
                        &current_section_label,
                        &mut current_last_safe_text,
                        &mut raw_chunks,
                    );
                }

                let clamped_level = (*level).clamp(1, 6);
                while heading_stack
                    .last()
                    .is_some_and(|(top_level, _)| *top_level >= clamped_level)
                {
                    heading_stack.pop();
                }
                heading_stack.push((clamped_level, trimmed.to_string()));
                current_heading_path = heading_stack.iter().map(|(_, t)| t.clone()).collect();
                current_section_label = current_section.clone();

                if let Some(rendered) = render_block(block, opts.preserve_tables) {
                    pending_heading_blocks.push(rendered);
                }
            }
            _ => {
                let Some(rendered) = render_block(block, opts.preserve_tables) else {
                    continue;
                };

                let (protected, kind_label) = match block {
                    Block::CodeBlock { .. } => (true, "代码块"),
                    Block::Table { .. } => (true, "表格"),
                    _ => (false, "文本段"),
                };

                let atoms = if protected {
                    vec![RenderedAtom {
                        text: rendered,
                        protected: true,
                        kind_label,
                    }]
                } else {
                    split_oversized_text(&rendered, opts.max_tokens, opts.encoding)
                        .into_iter()
                        .map(|piece| RenderedAtom {
                            text: piece,
                            protected: false,
                            kind_label,
                        })
                        .collect()
                };

                for atom in atoms {
                    if !pending_heading_blocks.is_empty() {
                        let headings_joined = pending_heading_blocks.join("\n\n");
                        let headings_tokens =
                            count_tokens_for_chunking(&headings_joined, opts.encoding);
                        if current_parts.is_empty() {
                            current_heading_path =
                                heading_stack.iter().map(|(_, t)| t.clone()).collect();
                            current_section_label = current_section.clone();
                        }
                        current_parts.append(&mut pending_heading_blocks);
                        current_tokens = current_tokens.saturating_add(headings_tokens);
                    } else if current_parts.is_empty() {
                        current_heading_path =
                            heading_stack.iter().map(|(_, t)| t.clone()).collect();
                        current_section_label = current_section.clone();
                    }

                    let atom_tokens = count_tokens_for_chunking(&atom.text, opts.encoding);

                    if atom.protected && atom_tokens > opts.max_tokens {
                        warnings.push(format!(
                            "切块保护：单个{}（约 {} tokens）超过上限 {}，已保持完整未拆分。",
                            atom.kind_label, atom_tokens, opts.max_tokens
                        ));
                        if current_has_body {
                            flush_current(
                                &mut current_parts,
                                &mut current_tokens,
                                &mut current_has_body,
                                &current_heading_path,
                                &current_section_label,
                                &mut current_last_safe_text,
                                &mut raw_chunks,
                            );
                            current_heading_path =
                                heading_stack.iter().map(|(_, t)| t.clone()).collect();
                            current_section_label = current_section.clone();
                        }
                        current_parts.push(atom.text);
                        current_tokens = current_tokens.saturating_add(atom_tokens);
                        current_has_body = true;
                        flush_current(
                            &mut current_parts,
                            &mut current_tokens,
                            &mut current_has_body,
                            &current_heading_path,
                            &current_section_label,
                            &mut current_last_safe_text,
                            &mut raw_chunks,
                        );
                        continue;
                    }

                    if current_has_body
                        && current_tokens.saturating_add(atom_tokens) > opts.max_tokens
                    {
                        flush_current(
                            &mut current_parts,
                            &mut current_tokens,
                            &mut current_has_body,
                            &current_heading_path,
                            &current_section_label,
                            &mut current_last_safe_text,
                            &mut raw_chunks,
                        );
                        current_heading_path =
                            heading_stack.iter().map(|(_, t)| t.clone()).collect();
                        current_section_label = current_section.clone();
                    }

                    if !atom.protected {
                        current_last_safe_text = Some(atom.text.clone());
                    }
                    current_parts.push(atom.text);
                    current_tokens = current_tokens.saturating_add(atom_tokens);
                    current_has_body = true;
                }
            }
        }
    }

    if !pending_heading_blocks.is_empty() {
        if current_parts.is_empty() {
            current_heading_path = heading_stack.iter().map(|(_, t)| t.clone()).collect();
            current_section_label = current_section.clone();
        }
        current_parts.append(&mut pending_heading_blocks);
    }

    flush_current(
        &mut current_parts,
        &mut current_tokens,
        &mut current_has_body,
        &current_heading_path,
        &current_section_label,
        &mut current_last_safe_text,
        &mut raw_chunks,
    );

    doc.meta.warnings.extend(warnings);

    // 构造最终 Chunk 列表，并在启用 overlap_tokens 时附带前块末尾安全文本。
    let mut result = Vec::with_capacity(raw_chunks.len());
    let mut prev_overlap: Option<String> = None;

    for (idx, raw) in raw_chunks.into_iter().enumerate() {
        let base_body = normalize_markdown(&raw.parts.join("\n\n"));
        let content = if idx > 0
            && opts.overlap_tokens > 0
            && let Some(ref prefix) = prev_overlap
            && !prefix.is_empty()
            && !base_body.starts_with(prefix)
        {
            normalize_markdown(&format!("{prefix}\n\n{base_body}"))
        } else {
            base_body
        };

        let token_count = count_tokens_for_chunking(&content, opts.encoding);
        prev_overlap = if opts.overlap_tokens > 0 {
            raw.overlap_tail
                .as_deref()
                .map(|tail| extract_overlap_suffix(tail, opts.overlap_tokens, opts.encoding))
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        result.push(Chunk {
            index: idx,
            heading_path: raw.heading_path,
            section_label: raw.section_label,
            content,
            token_count: Some(token_count),
        });
    }

    Ok(result)
}

/// 若单个普通文本块超过 Token 预算，优先按换行与中英文句界切分，最后兜底按字符安全切分。
fn split_oversized_text(text: &str, max_tokens: usize, encoding: TokenEncoding) -> Vec<String> {
    if count_tokens_for_chunking(text, encoding) <= max_tokens {
        return vec![text.to_string()];
    }

    let units = split_into_sentences(text);
    let mut out = Vec::new();
    let mut current = String::new();

    for unit in units {
        let trimmed = unit.trim();
        if trimmed.is_empty() {
            continue;
        }

        if count_tokens_for_chunking(trimmed, encoding) > max_tokens {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            out.extend(split_by_char_budget(trimmed, max_tokens, encoding));
            continue;
        }

        if current.is_empty() {
            current.push_str(trimmed);
            continue;
        }

        let candidate = join_sentence_fragments(&current, trimmed);
        if count_tokens_for_chunking(&candidate, encoding) <= max_tokens {
            current = candidate;
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(trimmed);
        }
    }

    if !current.is_empty() {
        out.push(current);
    }

    if out.is_empty() {
        vec![text.to_string()]
    } else {
        out
    }
}

fn split_into_sentences(text: &str) -> Vec<String> {
    let mut units = Vec::new();
    let mut buf = String::new();

    for ch in text.chars() {
        buf.push(ch);
        if matches!(ch, '。' | '！' | '？' | '；' | '\n') {
            if !buf.trim().is_empty() {
                units.push(std::mem::take(&mut buf));
            } else {
                buf.clear();
            }
        } else if matches!(ch, '.' | '!' | '?') {
            // 仅把后面可能接空白的英文句末留在当前片段；借助下一字符自然合并或在结尾收口
            if buf.chars().count() >= 12 {
                units.push(std::mem::take(&mut buf));
            }
        }
    }

    if !buf.trim().is_empty() {
        units.push(buf);
    }
    units
}

fn join_sentence_fragments(left: &str, right: &str) -> String {
    let needs_space = left
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '!' | '?' | ',' | ';'))
        && right
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    if needs_space {
        format!("{left} {right}")
    } else {
        format!("{left}{right}")
    }
}

fn split_by_char_budget(text: &str, max_tokens: usize, encoding: TokenEncoding) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }

    let mut pieces = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        let mut lo = 1usize;
        let mut hi = chars.len() - start;
        let mut best = 1usize;

        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let slice: String = chars[start..start + mid].iter().collect();
            if count_tokens_for_chunking(&slice, encoding) <= max_tokens {
                best = mid;
                lo = mid + 1;
            } else {
                if mid == 1 {
                    break;
                }
                hi = mid - 1;
            }
        }

        let piece: String = chars[start..start + best].iter().collect();
        let trimmed = piece.trim();
        if !trimmed.is_empty() {
            pieces.push(trimmed.to_string());
        }
        start += best;
    }

    pieces
}

fn extract_overlap_suffix(text: &str, overlap_tokens: usize, encoding: TokenEncoding) -> String {
    if overlap_tokens == 0 || text.trim().is_empty() {
        return String::new();
    }
    // 绝不把含围栏或表格竖线的片段带入 overlap
    if text.contains("```") || text.contains("~~~") || text.starts_with('|') {
        return String::new();
    }
    if count_tokens_for_chunking(text, encoding) <= overlap_tokens {
        return text.trim().to_string();
    }

    let sentences = split_into_sentences(text);
    let mut selected: Vec<String> = Vec::new();
    for sentence in sentences.into_iter().rev() {
        let trimmed = sentence.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = if selected.is_empty() {
            trimmed.to_string()
        } else {
            let mut next = vec![trimmed.to_string()];
            next.extend(selected.iter().cloned());
            next.join(" ")
        };
        if count_tokens_for_chunking(&candidate, encoding) <= overlap_tokens {
            selected.insert(0, trimmed.to_string());
        } else {
            break;
        }
    }

    if !selected.is_empty() {
        return selected.join(" ");
    }

    // 兜底按尾部字符窗口截取
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 1usize;
    let mut hi = chars.len();
    let mut best = 1usize;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let slice: String = chars[chars.len() - mid..].iter().collect();
        if count_tokens_for_chunking(&slice, encoding) <= overlap_tokens {
            best = mid;
            lo = mid + 1;
        } else {
            if mid == 1 {
                break;
            }
            hi = mid - 1;
        }
    }
    chars[chars.len() - best..]
        .iter()
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::FormatKind;

    #[test]
    fn tracks_heading_breadcrumbs_and_section_labels() {
        let mut doc = Document::new(String::from("guide.md"), FormatKind::Txt, 256);
        doc.blocks = vec![
            Block::SectionBreak {
                label: Some(String::from("Page 1")),
            },
            Block::Heading {
                level: 1,
                text: String::from("总览"),
            },
            Block::Heading {
                level: 2,
                text: String::from("架构设计"),
            },
            Block::Paragraph(String::from("核心管线包含解析、净化与渲染三段。")),
            Block::Heading {
                level: 2,
                text: String::from("性能目标"),
            },
            Block::Paragraph(String::from("冷启动时间低于 20 毫秒。")),
        ];

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 128,
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
            },
        )
        .expect("chunking succeeds");

        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].heading_path, vec!["总览", "架构设计"]);
        assert_eq!(chunks[0].section_label.as_deref(), Some("Page 1"));
        assert!(chunks[0].content.contains("# 总览"));
        assert!(chunks[0].content.contains("## 架构设计"));
        assert_eq!(chunks[1].heading_path, vec!["总览", "性能目标"]);
        assert!(chunks[1].content.contains("冷启动时间低于 20 毫秒。"));
    }

    #[test]
    fn protects_oversized_code_block_and_table_with_warning() {
        let mut doc = Document::new(String::from("spec.md"), FormatKind::Txt, 512);
        let big_code = (0..25)
            .map(|i| format!("let value_{i} = compute_something({i}, \"markbrew_payload\");"))
            .collect::<Vec<_>>()
            .join("\n");
        doc.blocks = vec![
            Block::Heading {
                level: 1,
                text: String::from("示例"),
            },
            Block::CodeBlock {
                lang: Some(String::from("rust")),
                code: big_code.clone(),
            },
            Block::Table {
                headers: vec![
                    String::from("项目"),
                    String::from("耗时"),
                    String::from("内存占用"),
                ],
                rows: (0..12)
                    .map(|i| {
                        vec![
                            format!("样本文档_{i}"),
                            format!("{i}.5ms"),
                            format!("{}MiB", 10 + i),
                        ]
                    })
                    .collect(),
            },
        ];

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 40,
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
            },
        )
        .expect("chunking succeeds");

        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].content.contains("```rust"));
        assert!(chunks[0].content.contains(&big_code));
        assert!(chunks[1].content.contains("| 项目 | 耗时 | 内存占用 |"));
        assert!(chunks[1].content.contains("| 样本文档_11 |"));
        assert_eq!(doc.meta.warnings.len(), 2);
        assert!(doc.meta.warnings[0].contains("代码块"));
        assert!(doc.meta.warnings[1].contains("表格"));
    }

    #[test]
    fn splits_long_paragraph_with_overlap_and_rejects_invalid_options() {
        let mut doc = Document::new(String::from("long.txt"), FormatKind::Txt, 512);
        let long_para = (1..=16)
            .map(|i| format!("第{i}句说明 markbrew 在纯离线环境下执行高速文档转换与净化。"))
            .collect::<String>();
        doc.blocks = vec![Block::Paragraph(long_para)];

        let err = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 30,
                overlap_tokens: 30,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
            },
        )
        .expect_err("overlap >= max_tokens must fail");
        assert!(matches!(err, CoreError::InvalidOption(_)));

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 60,
                overlap_tokens: 18,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
            },
        )
        .expect("chunking with overlap succeeds");

        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.token_count.unwrap_or(0) > 0));
        // 验证第 2 块开头携带第 1 块末尾的句子上下文
        assert!(chunks[1].content.contains("句说明 markbrew"));
    }
}

use crate::emitter::markdown::{MarkdownEmitter, normalize_markdown, render_block};
use crate::error::CoreError;
use crate::ir::{Block, Chunk, Document, PipelineReport};
use crate::tokens::{TokenEncoding, count_tokens_for_chunking};
use crate::traits::Emitter;

/// 标题感知语义切块配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkOptions {
    pub max_tokens: usize,
    pub overlap_tokens: usize,
    pub encoding: TokenEncoding,
    pub preserve_tables: bool,
    pub inject_context: bool,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        Self {
            max_tokens: 512,
            overlap_tokens: 0,
            encoding: TokenEncoding::default(),
            preserve_tables: true,
            inject_context: false,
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

                let is_list = matches!(block, Block::List { .. });
                let atoms = if protected {
                    vec![RenderedAtom {
                        text: rendered,
                        protected: true,
                        kind_label,
                    }]
                } else {
                    let pieces = if is_list {
                        split_oversized_list(&rendered, opts.max_tokens, opts.encoding)
                    } else {
                        split_oversized_text(&rendered, opts.max_tokens, opts.encoding)
                    };
                    pieces
                        .into_iter()
                        .map(|piece| RenderedAtom {
                            text: piece,
                            protected: false,
                            kind_label,
                        })
                        .collect()
                };

                for (atom_idx, atom) in atoms.into_iter().enumerate() {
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

                    let list_atom_break = is_list && atom_idx > 0;
                    if current_has_body
                        && (list_atom_break
                            || current_tokens.saturating_add(atom_tokens) > opts.max_tokens)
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

    // 构造最终 Chunk 列表：定位非重叠主体字符区间，按需附带 overlap 与面包屑上下文头后重算 token_count。
    let full_md = MarkdownEmitter {
        preserve_tables: opts.preserve_tables,
        frontmatter: false,
    }
    .emit(doc, None, &PipelineReport::default())?;
    let mut byte_cursor = 0usize;
    let mut char_cursor = 0usize;

    let mut result = Vec::with_capacity(raw_chunks.len());
    let mut prev_overlap: Option<String> = None;

    for (idx, raw) in raw_chunks.into_iter().enumerate() {
        let base_body = normalize_markdown(&raw.parts.join("\n\n"));
        let (char_start, char_end) =
            find_chunk_char_span(&full_md, &mut byte_cursor, &mut char_cursor, &base_body);

        let mut content = if idx > 0
            && opts.overlap_tokens > 0
            && let Some(ref prefix) = prev_overlap
            && !prefix.is_empty()
            && !base_body.starts_with(prefix)
        {
            normalize_markdown(&format!("{prefix}\n\n{base_body}"))
        } else {
            base_body
        };

        if opts.inject_context && !raw.heading_path.is_empty() {
            let ctx_header = format!("[上下文：{}]", raw.heading_path.join(" > "));
            content = if content.is_empty() {
                ctx_header
            } else {
                format!("{ctx_header}\n\n{content}")
            };
        }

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
            char_start,
            char_end,
        });
    }

    Ok(result)
}

/// 在无 frontmatter 渲染正文中按单调游标定位 `base_body` 的 Unicode 字符左闭右开区间 `[start, end)`。
/// 优先精确子串匹配；若超长段落句界重组改写了空白符，则退化为非空白字符流对齐。
/// 失配时返回 `(None, None)` 并将游标推至末尾，避免伪造偏移、误匹配前文重复片段或退化为 `O(K × N)` 扫描。
fn find_chunk_char_span(
    full_md: &str,
    byte_cursor: &mut usize,
    char_cursor: &mut usize,
    base_body: &str,
) -> (Option<usize>, Option<usize>) {
    if base_body.is_empty() {
        return (Some(*char_cursor), Some(*char_cursor));
    }

    let Some(tail) = full_md.get(*byte_cursor..) else {
        return (None, None);
    };
    if tail.is_empty() {
        return (None, None);
    }

    if let Some(rel_byte) = tail.find(base_body) {
        let start_byte = *byte_cursor + rel_byte;
        let end_byte = start_byte + base_body.len();
        let char_start = *char_cursor + tail[..rel_byte].chars().count();
        let char_end = char_start + base_body.chars().count();
        *byte_cursor = end_byte;
        *char_cursor = char_end;
        return (Some(char_start), Some(char_end));
    }

    if let Some((end_byte, start_char, end_char)) = align_non_whitespace_span(tail, base_body) {
        let char_start = *char_cursor + start_char;
        let char_end = *char_cursor + end_char;
        *byte_cursor += end_byte;
        *char_cursor = char_end;
        return (Some(char_start), Some(char_end));
    }

    *byte_cursor = full_md.len();
    *char_cursor += tail.chars().count();
    (None, None)
}

fn align_non_whitespace_span(tail: &str, needle: &str) -> Option<(usize, usize, usize)> {
    let mut target_chars = needle.chars().filter(|c| !c.is_whitespace());
    let expected = target_chars.next()?;

    let mut hay_iter = tail.char_indices().enumerate();

    for (char_idx, (byte_idx, ch)) in hay_iter.by_ref() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == expected {
            let start_char = char_idx;
            let mut end_byte = byte_idx + ch.len_utf8();
            let mut end_char = char_idx + 1;

            for next_expected in target_chars.by_ref() {
                let matched = loop {
                    let (n_char_idx, (n_byte_idx, n_ch)) = hay_iter.next()?;
                    if n_ch.is_whitespace() {
                        continue;
                    }
                    break (n_char_idx, n_byte_idx, n_ch);
                };
                if matched.2 != next_expected {
                    return None;
                }
                end_byte = matched.1 + matched.2.len_utf8();
                end_char = matched.0 + 1;
            }
            return Some((end_byte, start_char, end_char));
        }
        // 仅允许跳过游标起始处的空白符，首非空白字符不匹配时直接放弃避免误跳到后文。
        return None;
    }

    None
}

/// 若超长列表块超过 Token 预算，按行边界切分并保留 `\n` 分隔符，避免相邻列表项粘连；
/// 单行列表项自身仍超预算时，再退化为普通文本句界／字符安全切分。
fn split_oversized_list(text: &str, max_tokens: usize, encoding: TokenEncoding) -> Vec<String> {
    if count_tokens_for_chunking(text, encoding) <= max_tokens {
        return vec![text.to_string()];
    }

    let mut out = Vec::new();
    let mut current = String::new();
    let mut pending_blank = false;

    for line in text.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.trim().is_empty() {
            if !current.is_empty() {
                pending_blank = true;
            }
            continue;
        }

        if count_tokens_for_chunking(trimmed_end, encoding) > max_tokens {
            let mut pieces = split_oversized_text(trimmed_end, max_tokens, encoding).into_iter();
            if let Some(first) = pieces.next() {
                if current.is_empty() {
                    current = first;
                } else {
                    let sep = if pending_blank { "\n\n" } else { "\n" };
                    let candidate = format!("{current}{sep}{first}");
                    if count_tokens_for_chunking(&candidate, encoding) <= max_tokens {
                        current = candidate;
                    } else {
                        out.push(std::mem::take(&mut current));
                        current = first;
                    }
                }
                pending_blank = false;
            }
            for piece in pieces {
                out.push(std::mem::take(&mut current));
                current = piece;
            }
            continue;
        }

        if current.is_empty() {
            current.push_str(trimmed_end);
            pending_blank = false;
            continue;
        }

        let sep = if pending_blank { "\n\n" } else { "\n" };
        let candidate = format!("{current}{sep}{trimmed_end}");
        if count_tokens_for_chunking(&candidate, encoding) <= max_tokens {
            current = candidate;
            pending_blank = false;
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(trimmed_end);
            pending_blank = false;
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
                inject_context: false,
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
                inject_context: false,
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
                inject_context: false,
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
                inject_context: false,
            },
        )
        .expect("chunking with overlap succeeds");

        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.token_count.unwrap_or(0) > 0));
        // 验证第 2 块开头携带第 1 块末尾的句子上下文
        assert!(chunks[1].content.contains("句说明 markbrew"));
    }

    #[test]
    fn injects_context_header_recomputes_tokens_and_skips_empty_heading_path() {
        let mut doc = Document::new(String::from("ctx.md"), FormatKind::Txt, 256);
        doc.blocks = vec![
            Block::Paragraph(String::from("无标题导语段落。")),
            Block::Heading {
                level: 1,
                text: String::from("总览"),
            },
            Block::Heading {
                level: 2,
                text: String::from("核心设计"),
            },
            Block::Paragraph(String::from("中文与 Rust 混合正文。")),
        ];

        let mut doc_no_ctx = doc.clone();
        let plain_chunks = chunk_document(
            &mut doc_no_ctx,
            &ChunkOptions {
                max_tokens: 64,
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect("plain chunks");

        let ctx_chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 64,
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: true,
            },
        )
        .expect("context chunks");

        assert_eq!(ctx_chunks.len(), plain_chunks.len());
        let no_heading = ctx_chunks
            .iter()
            .find(|c| c.heading_path.is_empty())
            .expect("leading paragraph without heading");
        assert!(
            !no_heading.content.starts_with("[上下文："),
            "empty heading_path must not inject context: {}",
            no_heading.content
        );

        let with_heading_idx = ctx_chunks
            .iter()
            .position(|c| c.heading_path == vec!["总览", "核心设计"])
            .expect("heading chunk");
        let with_heading = &ctx_chunks[with_heading_idx];
        assert!(
            with_heading
                .content
                .starts_with("[上下文：总览 > 核心设计]\n\n"),
            "content: {}",
            with_heading.content
        );
        assert_eq!(
            with_heading.token_count,
            Some(count_tokens_for_chunking(
                &with_heading.content,
                TokenEncoding::O200kBase
            ))
        );
        assert!(
            with_heading.token_count.unwrap_or(0)
                > plain_chunks[with_heading_idx].token_count.unwrap_or(0)
        );
        assert_eq!(
            with_heading.char_start,
            plain_chunks[with_heading_idx].char_start
        );
        assert_eq!(
            with_heading.char_end,
            plain_chunks[with_heading_idx].char_end
        );
    }

    #[test]
    fn tracks_monotonic_unicode_char_spans_with_overlap_and_context() {
        let mut doc = Document::new(String::from("unicode.md"), FormatKind::Txt, 512);
        doc.blocks = vec![
            Block::Heading {
                level: 1,
                text: String::from("中文章节"),
            },
            Block::Paragraph(
                (1..=10)
                    .map(|i| format!("第{i}句测试多字节中文字符偏移定位与 overlap 隔离。"))
                    .collect::<String>(),
            ),
        ];
        let full_md = MarkdownEmitter {
            preserve_tables: true,
            frontmatter: false,
        }
        .emit(&doc, None, &PipelineReport::default())
        .expect("full md");

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 45,
                overlap_tokens: 16,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: true,
            },
        )
        .expect("chunks with overlap and context");

        assert!(chunks.len() >= 2);
        let full_chars: Vec<char> = full_md.chars().collect();
        let mut prev_end = 0usize;
        for chunk in &chunks {
            let start = chunk.char_start.expect("char_start");
            let end = chunk.char_end.expect("char_end");
            assert!(
                start >= prev_end,
                "spans must be non-overlapping: {start} < {prev_end}"
            );
            assert!(start < end, "non-empty span expected: {start}..{end}");
            assert!(end <= full_chars.len(), "end {end} > {}", full_chars.len());
            let sliced: String = full_chars[start..end].iter().collect();
            assert!(
                chunk.content.starts_with("[上下文：中文章节]\n\n"),
                "context header missing: {}",
                chunk.content
            );
            assert!(
                chunk.content.ends_with(&sliced),
                "chunk content must end with base body slice\ncontent: {}\nsliced: {sliced}",
                chunk.content
            );
            prev_end = end;
        }
    }

    #[test]
    fn find_chunk_char_span_returns_none_on_mismatch_and_prevents_false_rematch() {
        let full_md = "dup\n\nalpha\n\nbeta\n\ndup";
        let full_len = full_md.len();
        let full_chars = full_md.chars().count();

        // 1. 正常精确匹配（含重复文本片段按顺序单调前进）
        let mut bc = 0;
        let mut cc = 0;
        assert_eq!(
            find_chunk_char_span(full_md, &mut bc, &mut cc, "dup"),
            (Some(0), Some(3))
        );
        assert_eq!(
            find_chunk_char_span(full_md, &mut bc, &mut cc, "alpha"),
            (Some(5), Some(10))
        );
        assert_eq!(
            find_chunk_char_span(full_md, &mut bc, &mut cc, "beta"),
            (Some(12), Some(16))
        );
        assert_eq!(
            find_chunk_char_span(full_md, &mut bc, &mut cc, "dup"),
            (Some(18), Some(21))
        );
        assert_eq!(bc, full_len);
        assert_eq!(cc, full_chars);

        // 2. 非空白字符流对齐路径（游标处空白改写）
        let ws_md = "第一行\n\n第二行";
        let mut bc = 0;
        let mut cc = 0;
        assert_eq!(
            find_chunk_char_span(ws_md, &mut bc, &mut cc, "第一行 第二行"),
            (Some(0), Some(ws_md.chars().count()))
        );

        // 3. 失配返回 (None, None) 并终止后续游标对齐，避免误匹配前文重复片段
        let mismatch_md = "repeat_token\n\nmiddle_section\n\nrepeat_token";
        let mut bc = 0;
        let mut cc = 0;
        assert_eq!(
            find_chunk_char_span(mismatch_md, &mut bc, &mut cc, "not_present_in_doc"),
            (None, None)
        );
        assert_eq!(bc, mismatch_md.len());
        assert_eq!(cc, mismatch_md.chars().count());
        assert_eq!(
            find_chunk_char_span(mismatch_md, &mut bc, &mut cc, "repeat_token"),
            (None, None)
        );
    }

    #[test]
    fn splits_oversized_unordered_and_ordered_lists_preserving_newlines_and_spans() {
        for (ordered, prefix_check) in [(false, "- "), (true, ". ")] {
            let mut doc = Document::new(String::from("list.md"), FormatKind::Txt, 512);
            let items: Vec<String> = (1..=10)
                .map(|i| format!("第{i}项内容描述纯离线文档转换与中文排版"))
                .collect();
            doc.blocks = vec![Block::List { ordered, items }];

            let full_md = MarkdownEmitter {
                preserve_tables: true,
                frontmatter: false,
            }
            .emit(&doc, None, &PipelineReport::default())
            .expect("full md");

            let chunks = chunk_document(
                &mut doc,
                &ChunkOptions {
                    max_tokens: 45,
                    overlap_tokens: 0,
                    encoding: TokenEncoding::O200kBase,
                    preserve_tables: true,
                    inject_context: false,
                },
            )
            .expect("list chunks");

            assert!(
                chunks.len() >= 2,
                "ordered={ordered} must split into >= 2 chunks"
            );
            let full_chars: Vec<char> = full_md.chars().collect();
            let mut prev_end = 0usize;
            for chunk in &chunks {
                for line in chunk.content.lines() {
                    if ordered {
                        let dot = line.find(prefix_check).expect("ordered list prefix '. '");
                        assert!(
                            dot > 0 && line[..dot].chars().all(|c| c.is_ascii_digit()),
                            "invalid ordered list line: {line}"
                        );
                        assert_eq!(
                            line[dot + 2..].matches(". ").count(),
                            0,
                            "glued ordered items in line: {line}"
                        );
                    } else {
                        assert!(
                            line.starts_with(prefix_check),
                            "invalid unordered list line: {line}"
                        );
                        assert!(
                            !line[2..].contains("- "),
                            "glued unordered items in line: {line}"
                        );
                    }
                }

                let start = chunk.char_start.expect("char_start");
                let end = chunk.char_end.expect("char_end");
                assert!(
                    start >= prev_end,
                    "non-monotonic spans: {start} < {prev_end}"
                );
                let sliced: String = full_chars[start..end].iter().collect();
                assert_eq!(
                    chunk.content, sliced,
                    "ordered={ordered} chunk must exactly match full_md slice"
                );
                prev_end = end;
            }
        }
    }

    #[test]
    fn splits_oversized_single_list_item_without_breaking_following_items() {
        let mut doc = Document::new(String::from("mixed-list.md"), FormatKind::Txt, 512);
        let long_item = (1..=8)
            .map(|i| format!("第{i}句说明超长列表项按句界拆分。"))
            .collect::<String>();
        doc.blocks = vec![Block::List {
            ordered: false,
            items: vec![
                String::from("简短前项"),
                long_item,
                String::from("简短后项"),
            ],
        }];

        let full_md = MarkdownEmitter {
            preserve_tables: true,
            frontmatter: false,
        }
        .emit(&doc, None, &PipelineReport::default())
        .expect("full md");

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 35,
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect("mixed list chunks");

        assert!(chunks.len() >= 3);
        let full_chars: Vec<char> = full_md.chars().collect();
        let mut prev_end = 0usize;
        for chunk in &chunks {
            let start = chunk.char_start.expect("char_start");
            let end = chunk.char_end.expect("char_end");
            assert!(start >= prev_end);
            let sliced: String = full_chars[start..end].iter().collect();
            assert_eq!(chunk.content, sliced);
            prev_end = end;
        }
        let last = chunks.last().expect("last chunk");
        assert!(
            last.content.lines().any(|line| line == "- 简短后项"),
            "following item must stay on its own list line: {}",
            last.content
        );
    }
}

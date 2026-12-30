use crate::emitter::markdown::{
    MarkdownEmitter, normalize_markdown, render_block, render_table_parts,
};
use crate::error::CoreError;
use crate::ir::{Block, Chunk, ChunkLevel, Document, PipelineReport};
use crate::tokens::{TokenEncoding, count_tokens_for_chunking};
use crate::traits::Emitter;

/// 标题感知语义切块配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkOptions {
    pub max_tokens: usize,
    /// 可选：启用父子块切块并指定父块 Token 上限（必须严格大于 `max_tokens`）。
    pub parent_max_tokens: Option<usize>,
    pub overlap_tokens: usize,
    pub encoding: TokenEncoding,
    pub preserve_tables: bool,
    pub inject_context: bool,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        Self {
            max_tokens: 512,
            parent_max_tokens: None,
            overlap_tokens: 0,
            encoding: TokenEncoding::default(),
            preserve_tables: true,
            inject_context: false,
        }
    }
}

#[derive(Debug, Clone)]
enum SourceItem {
    Heading {
        rendered: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        is_continuation: bool,
    },
    CodeBlock {
        rendered: String,
    },
    List {
        rendered: String,
    },
    Quote {
        rendered: String,
    },
    Text {
        rendered: String,
    },
}

#[derive(Debug, Clone)]
struct RenderedAtom {
    text: String,
    /// 若 `text` 含合成的重复表头，记录其在无 frontmatter 原文中的真实对应片段用于游标对齐。
    span_text: Option<String>,
    protected: bool,
    kind_label: &'static str,
    block_type: &'static str,
    source: Option<SourceItem>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BlockTypeFlags {
    heading: bool,
    text: bool,
    table: bool,
    code: bool,
    list: bool,
    quote: bool,
}

impl BlockTypeFlags {
    fn record(&mut self, block_type: &str) {
        match block_type {
            "heading" => self.heading = true,
            "text" => self.text = true,
            "table" => self.table = true,
            "code" => self.code = true,
            "list" => self.list = true,
            "quote" => self.quote = true,
            _ => {}
        }
    }

    fn to_vec(self) -> Vec<String> {
        let mut out = Vec::new();
        if self.heading {
            out.push(String::from("heading"));
        }
        if self.text {
            out.push(String::from("text"));
        }
        if self.table {
            out.push(String::from("table"));
        }
        if self.code {
            out.push(String::from("code"));
        }
        if self.list {
            out.push(String::from("list"));
        }
        if self.quote {
            out.push(String::from("quote"));
        }
        out
    }
}

fn parse_section_page_number(label: &str) -> Option<usize> {
    let trimmed = label.trim();
    if let Some(rest) = trimmed.strip_prefix("Page ") {
        let n = rest.trim().parse::<usize>().ok()?;
        return (n > 0).then_some(n);
    }
    if let Some(rest) = trimmed.strip_prefix("Slide ") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        let remainder = &rest[digits.len()..];
        if !remainder.is_empty()
            && !remainder.starts_with(':')
            && !remainder.starts_with(char::is_whitespace)
        {
            return None;
        }
        let n = digits.parse::<usize>().ok()?;
        return (n > 0).then_some(n);
    }
    None
}

fn compute_page_range(labels: &[String]) -> (Option<usize>, Option<usize>) {
    let mut min_p: Option<usize> = None;
    let mut max_p: Option<usize> = None;
    for label in labels {
        if let Some(n) = parse_section_page_number(label) {
            min_p = Some(min_p.map_or(n, |cur| cur.min(n)));
            max_p = Some(max_p.map_or(n, |cur| cur.max(n)));
        }
    }
    (min_p, max_p)
}

struct TableAtom {
    atom: RenderedAtom,
    row_start: usize,
    row_end: usize,
    is_continuation: bool,
}

#[derive(Debug, Clone)]
struct RawChunk {
    heading_path: Vec<String>,
    section_label: Option<String>,
    section_labels: Vec<String>,
    block_types: Vec<String>,
    parts: Vec<String>,
    span_parts: Vec<String>,
    has_synthetic_header: bool,
    overlap_tail: Option<String>,
    sources: Vec<SourceItem>,
}

struct ChunkAccumulator {
    pending_heading_blocks: Vec<String>,
    pending_has_heading: bool,
    parts: Vec<String>,
    span_parts: Vec<String>,
    has_synthetic_header: bool,
    tokens: usize,
    has_body: bool,
    heading_path: Vec<String>,
    section_label: Option<String>,
    section_labels: Vec<String>,
    block_types: BlockTypeFlags,
    last_safe_text: Option<String>,
    sources: Vec<SourceItem>,
    raw_chunks: Vec<RawChunk>,
    warnings: Vec<String>,
    capture_sources: bool,
}

impl ChunkAccumulator {
    fn new(
        heading_path: Vec<String>,
        section_label: Option<String>,
        capture_sources: bool,
    ) -> Self {
        Self {
            pending_heading_blocks: Vec::new(),
            pending_has_heading: false,
            parts: Vec::new(),
            span_parts: Vec::new(),
            has_synthetic_header: false,
            tokens: 0,
            has_body: false,
            heading_path,
            section_label,
            section_labels: Vec::new(),
            block_types: BlockTypeFlags::default(),
            last_safe_text: None,
            sources: Vec::new(),
            raw_chunks: Vec::new(),
            warnings: Vec::new(),
            capture_sources,
        }
    }

    fn record_section_label(&mut self, label: &Option<String>) {
        if let Some(raw) = label {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !self.section_labels.iter().any(|l| l == trimmed) {
                self.section_labels.push(trimmed.to_string());
            }
        }
    }

    fn flush(&mut self) {
        if !self.parts.is_empty() {
            if self.section_labels.is_empty() {
                let fallback = self.section_label.clone();
                self.record_section_label(&fallback);
            }
            self.raw_chunks.push(RawChunk {
                heading_path: self.heading_path.clone(),
                section_label: self.section_label.clone(),
                section_labels: std::mem::take(&mut self.section_labels),
                block_types: self.block_types.to_vec(),
                parts: std::mem::take(&mut self.parts),
                span_parts: std::mem::take(&mut self.span_parts),
                has_synthetic_header: std::mem::take(&mut self.has_synthetic_header),
                overlap_tail: self.last_safe_text.take(),
                sources: std::mem::take(&mut self.sources),
            });
            self.block_types = BlockTypeFlags::default();
            self.pending_has_heading = false;
            self.tokens = 0;
            self.has_body = false;
        }
    }

    fn push_atom_parts(&mut self, atom: RenderedAtom) {
        if !atom.protected {
            self.last_safe_text = Some(atom.text.clone());
        }
        self.block_types.record(atom.block_type);
        if let Some(span_text) = atom.span_text {
            self.span_parts.push(span_text);
            self.has_synthetic_header = true;
        } else {
            self.span_parts.push(atom.text.clone());
        }
        if self.capture_sources
            && let Some(source) = atom.source
        {
            self.sources.push(source);
        }
        self.parts.push(atom.text);
    }

    fn push_pending_headings(&mut self, heading_path: &[String], section_label: &Option<String>) {
        if !self.pending_heading_blocks.is_empty() {
            if self.parts.is_empty() {
                self.heading_path = heading_path.to_vec();
                self.section_label = section_label.clone();
            }
            self.record_section_label(section_label);
            if self.pending_has_heading {
                self.block_types.heading = true;
                self.pending_has_heading = false;
            }
            self.span_parts
                .extend(self.pending_heading_blocks.iter().cloned());
            if self.capture_sources {
                for h in &self.pending_heading_blocks {
                    self.sources.push(SourceItem::Heading {
                        rendered: h.clone(),
                    });
                }
            }
            self.parts.append(&mut self.pending_heading_blocks);
        }
    }

    fn first_atom_budget(&self, budget: usize, encoding: TokenEncoding) -> usize {
        if self.pending_heading_blocks.is_empty() {
            return budget;
        }
        let headings_joined = self.pending_heading_blocks.join("\n\n");
        let headings_tokens = count_tokens_for_chunking(&headings_joined, encoding);
        let sep_tokens = count_tokens_for_chunking("\n\n", encoding);
        let remain = budget.saturating_sub(headings_tokens.saturating_add(sep_tokens));
        if remain == 0 { budget } else { remain }
    }

    fn push_atoms(
        &mut self,
        atoms: Vec<RenderedAtom>,
        force_break_after_first: bool,
        heading_path: &[String],
        section_label: &Option<String>,
        max_tokens: usize,
        encoding: TokenEncoding,
    ) {
        let sep_tokens = count_tokens_for_chunking("\n\n", encoding);
        for (atom_idx, atom) in atoms.into_iter().enumerate() {
            if !self.pending_heading_blocks.is_empty() {
                let headings_joined = self.pending_heading_blocks.join("\n\n");
                let headings_tokens = count_tokens_for_chunking(&headings_joined, encoding);
                self.push_pending_headings(heading_path, section_label);
                self.tokens = self.tokens.saturating_add(headings_tokens);
            } else if self.parts.is_empty() {
                self.heading_path = heading_path.to_vec();
                self.section_label = section_label.clone();
            }

            let atom_tokens = count_tokens_for_chunking(&atom.text, encoding);

            if atom.protected && atom_tokens > max_tokens {
                self.warnings.push(format!(
                    "切块保护：单个{}（约 {} tokens）超过上限 {}，已保持完整未拆分。",
                    atom.kind_label, atom_tokens, max_tokens
                ));
                if self.has_body {
                    self.flush();
                    self.heading_path = heading_path.to_vec();
                    self.section_label = section_label.clone();
                }
                self.record_section_label(section_label);
                let extra_sep = if self.parts.is_empty() { 0 } else { sep_tokens };
                self.push_atom_parts(atom);
                self.tokens = self
                    .tokens
                    .saturating_add(extra_sep)
                    .saturating_add(atom_tokens);
                self.has_body = true;
                self.flush();
                continue;
            }

            let force_atom_break = force_break_after_first && atom_idx > 0;
            let extra_sep = if self.parts.is_empty() { 0 } else { sep_tokens };
            if self.has_body
                && (force_atom_break
                    || self
                        .tokens
                        .saturating_add(extra_sep)
                        .saturating_add(atom_tokens)
                        > max_tokens)
            {
                self.flush();
                self.heading_path = heading_path.to_vec();
                self.section_label = section_label.clone();
            }

            let final_sep = if self.parts.is_empty() { 0 } else { sep_tokens };
            self.record_section_label(section_label);
            self.push_atom_parts(atom);
            self.tokens = self
                .tokens
                .saturating_add(final_sep)
                .saturating_add(atom_tokens);
            self.has_body = true;
        }
    }

    fn finish(
        mut self,
        heading_path: &[String],
        section_label: &Option<String>,
    ) -> (Vec<RawChunk>, Vec<String>) {
        self.push_pending_headings(heading_path, section_label);
        self.flush();
        (self.raw_chunks, self.warnings)
    }
}

/// 按标题与章节边界对 `Document` IR 执行语义切块：
/// - 追踪 H1--H6 面包屑与 `SectionBreak` 章节标签；
/// - 保护代码块不被腰斩；超大表格按行拆分并自动重复表头（单行加表头仍超预算时保留完整并告警）；
/// - 超长普通文本按句子／换行／字符安全边界拆分；列表与引用按行保留 `\n` 结构；
/// - 支持相邻块安全文本重叠（`overlap_tokens`）与可选父子块层级切块（`parent_max_tokens`）。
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
    if let Some(parent_max) = opts.parent_max_tokens {
        if parent_max == 0 {
            return Err(CoreError::InvalidOption(String::from(
                "--chunk-parent-tokens 必须为大于 0 的正整数。",
            )));
        }
        if parent_max <= opts.max_tokens {
            return Err(CoreError::InvalidOption(format!(
                "--chunk-parent-tokens ({parent_max}) 必须大于 --chunk-tokens ({})。",
                opts.max_tokens
            )));
        }
    }

    let full_md = MarkdownEmitter {
        preserve_tables: opts.preserve_tables,
        frontmatter: false,
    }
    .emit(doc, None, &PipelineReport::default())?;

    if let Some(parent_max) = opts.parent_max_tokens {
        let (parent_raw_chunks, _parent_warnings) = pack_document_blocks(
            &doc.blocks,
            parent_max,
            opts.encoding,
            opts.preserve_tables,
            true,
            opts.inject_context,
        );

        let mut p_byte_cursor = 0usize;
        let mut p_char_cursor = 0usize;
        let mut c_byte_cursor = 0usize;
        let mut c_char_cursor = 0usize;
        let mut next_index = 0usize;
        let mut result = Vec::new();
        let mut child_warnings = Vec::new();

        for parent_raw in parent_raw_chunks {
            let parent_heading_path = parent_raw.heading_path.clone();
            let parent_section_label = parent_raw.section_label.clone();
            let parent_sources = parent_raw.sources.clone();

            let parent_chunks = emit_raw_chunks(
                vec![parent_raw],
                &full_md,
                &mut p_byte_cursor,
                &mut p_char_cursor,
                0,
                opts.encoding,
                opts.inject_context,
                &mut next_index,
                Some(ChunkLevel::Parent),
                None,
            );
            let parent_idx = parent_chunks[0].index;
            result.extend(parent_chunks);

            let (child_raw_chunks, warnings) = pack_source_items(
                &parent_sources,
                &parent_heading_path,
                &parent_section_label,
                opts.max_tokens,
                opts.encoding,
                opts.preserve_tables,
                opts.inject_context,
            );
            child_warnings.extend(warnings);
            let child_chunks = emit_raw_chunks(
                child_raw_chunks,
                &full_md,
                &mut c_byte_cursor,
                &mut c_char_cursor,
                opts.overlap_tokens,
                opts.encoding,
                opts.inject_context,
                &mut next_index,
                Some(ChunkLevel::Child),
                Some(parent_idx),
            );
            result.extend(child_chunks);
        }

        doc.meta.warnings.extend(child_warnings);
        return Ok(result);
    }

    let (raw_chunks, warnings) = pack_document_blocks(
        &doc.blocks,
        opts.max_tokens,
        opts.encoding,
        opts.preserve_tables,
        false,
        opts.inject_context,
    );
    doc.meta.warnings.extend(warnings);

    let mut byte_cursor = 0usize;
    let mut char_cursor = 0usize;
    let mut next_index = 0usize;
    Ok(emit_raw_chunks(
        raw_chunks,
        &full_md,
        &mut byte_cursor,
        &mut char_cursor,
        opts.overlap_tokens,
        opts.encoding,
        opts.inject_context,
        &mut next_index,
        None,
        None,
    ))
}

fn format_context_header(heading_path: &[String]) -> Option<String> {
    if heading_path.is_empty() {
        None
    } else {
        Some(format!("[上下文：{}]", heading_path.join(" > ")))
    }
}

fn effective_chunk_budget(
    max_tokens: usize,
    heading_path: &[String],
    inject_context: bool,
    encoding: TokenEncoding,
) -> usize {
    if !inject_context {
        return max_tokens;
    }
    let Some(header) = format_context_header(heading_path) else {
        return max_tokens;
    };
    let header_with_sep = format!("{header}\n\n");
    let overhead = count_tokens_for_chunking(&header_with_sep, encoding);
    max_tokens.saturating_sub(overhead).max(1)
}

fn pack_document_blocks(
    blocks: &[Block],
    max_tokens: usize,
    encoding: TokenEncoding,
    preserve_tables: bool,
    capture_sources: bool,
    inject_context: bool,
) -> (Vec<RawChunk>, Vec<String>) {
    let mut heading_stack: Vec<(u8, String)> = Vec::new();
    let mut current_section: Option<String> = None;
    let mut current_heading_path: Vec<String> = Vec::new();
    let mut acc = ChunkAccumulator::new(Vec::new(), None, capture_sources);

    for block in blocks {
        match block {
            Block::SectionBreak { label } => {
                let normalized_label = label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);

                if acc.has_body {
                    acc.flush();
                }

                if normalized_label.is_some() {
                    current_section = normalized_label;
                    heading_stack.clear();
                    current_heading_path.clear();
                    acc.heading_path.clear();
                    acc.section_label = current_section.clone();
                }

                if let Some(rendered) = render_block(block, preserve_tables) {
                    acc.pending_heading_blocks.push(rendered);
                }
            }
            Block::Heading { level, text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }

                if acc.has_body {
                    acc.flush();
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
                acc.heading_path = current_heading_path.clone();
                acc.section_label = current_section.clone();

                if let Some(rendered) = render_block(block, preserve_tables) {
                    acc.pending_heading_blocks.push(rendered);
                    acc.pending_has_heading = true;
                }
            }
            Block::Table { headers, rows } => {
                let budget = effective_chunk_budget(
                    max_tokens,
                    &current_heading_path,
                    inject_context,
                    encoding,
                );
                let table_atoms =
                    split_oversized_table(headers, rows, preserve_tables, budget, encoding, false);
                if table_atoms.is_empty() {
                    continue;
                }
                let atoms = table_atoms
                    .into_iter()
                    .map(|ta| {
                        let mut atom = ta.atom;
                        if capture_sources {
                            atom.source = Some(SourceItem::Table {
                                headers: headers.clone(),
                                rows: rows[ta.row_start..ta.row_end].to_vec(),
                                is_continuation: ta.is_continuation,
                            });
                        }
                        atom
                    })
                    .collect();
                acc.push_atoms(
                    atoms,
                    true,
                    &current_heading_path,
                    &current_section,
                    budget,
                    encoding,
                );
            }
            Block::CodeBlock { .. } => {
                let Some(rendered) = render_block(block, preserve_tables) else {
                    continue;
                };
                let budget = effective_chunk_budget(
                    max_tokens,
                    &current_heading_path,
                    inject_context,
                    encoding,
                );
                let source = capture_sources.then(|| SourceItem::CodeBlock {
                    rendered: rendered.clone(),
                });
                acc.push_atoms(
                    vec![RenderedAtom {
                        text: rendered,
                        span_text: None,
                        protected: true,
                        kind_label: "代码块",
                        block_type: "code",
                        source,
                    }],
                    false,
                    &current_heading_path,
                    &current_section,
                    budget,
                    encoding,
                );
            }
            Block::List { .. } | Block::Quote(_) => {
                let Some(rendered) = render_block(block, preserve_tables) else {
                    continue;
                };
                let budget = effective_chunk_budget(
                    max_tokens,
                    &current_heading_path,
                    inject_context,
                    encoding,
                );
                let first_budget = acc.first_atom_budget(budget, encoding);
                let is_list = matches!(block, Block::List { .. });
                let atoms = split_oversized_lines_with_first_budget(
                    &rendered,
                    first_budget,
                    budget,
                    encoding,
                )
                .into_iter()
                .map(|piece| {
                    let source = capture_sources.then(|| {
                        if is_list {
                            SourceItem::List {
                                rendered: piece.clone(),
                            }
                        } else {
                            SourceItem::Quote {
                                rendered: piece.clone(),
                            }
                        }
                    });
                    RenderedAtom {
                        text: piece,
                        span_text: None,
                        protected: false,
                        kind_label: "文本段",
                        block_type: if is_list { "list" } else { "quote" },
                        source,
                    }
                })
                .collect();
                acc.push_atoms(
                    atoms,
                    true,
                    &current_heading_path,
                    &current_section,
                    budget,
                    encoding,
                );
            }
            _ => {
                let Some(rendered) = render_block(block, preserve_tables) else {
                    continue;
                };
                let budget = effective_chunk_budget(
                    max_tokens,
                    &current_heading_path,
                    inject_context,
                    encoding,
                );
                let first_budget = acc.first_atom_budget(budget, encoding);
                let atoms = split_oversized_text_with_first_budget(
                    &rendered,
                    first_budget,
                    budget,
                    encoding,
                )
                .into_iter()
                .map(|piece| {
                    let source = capture_sources.then(|| SourceItem::Text {
                        rendered: piece.clone(),
                    });
                    RenderedAtom {
                        text: piece,
                        span_text: None,
                        protected: false,
                        kind_label: "文本段",
                        block_type: "text",
                        source,
                    }
                })
                .collect();
                acc.push_atoms(
                    atoms,
                    false,
                    &current_heading_path,
                    &current_section,
                    budget,
                    encoding,
                );
            }
        }
    }

    acc.finish(&current_heading_path, &current_section)
}

fn pack_source_items(
    sources: &[SourceItem],
    heading_path: &[String],
    section_label: &Option<String>,
    max_tokens: usize,
    encoding: TokenEncoding,
    preserve_tables: bool,
    inject_context: bool,
) -> (Vec<RawChunk>, Vec<String>) {
    let budget = effective_chunk_budget(max_tokens, heading_path, inject_context, encoding);
    let mut acc = ChunkAccumulator::new(heading_path.to_vec(), section_label.clone(), false);

    for item in sources {
        match item {
            SourceItem::Heading { rendered } => {
                acc.pending_heading_blocks.push(rendered.clone());
                acc.pending_has_heading = true;
            }
            SourceItem::Table {
                headers,
                rows,
                is_continuation,
            } => {
                let table_atoms = split_oversized_table(
                    headers,
                    rows,
                    preserve_tables,
                    budget,
                    encoding,
                    *is_continuation,
                );
                if table_atoms.is_empty() {
                    continue;
                }
                let atoms = table_atoms.into_iter().map(|ta| ta.atom).collect();
                acc.push_atoms(atoms, true, heading_path, section_label, budget, encoding);
            }
            SourceItem::CodeBlock { rendered } => {
                acc.push_atoms(
                    vec![RenderedAtom {
                        text: rendered.clone(),
                        span_text: None,
                        protected: true,
                        kind_label: "代码块",
                        block_type: "code",
                        source: None,
                    }],
                    false,
                    heading_path,
                    section_label,
                    budget,
                    encoding,
                );
            }
            SourceItem::List { rendered } | SourceItem::Quote { rendered } => {
                let block_type = if matches!(item, SourceItem::List { .. }) {
                    "list"
                } else {
                    "quote"
                };
                let first_budget = acc.first_atom_budget(budget, encoding);
                let atoms = split_oversized_lines_with_first_budget(
                    rendered,
                    first_budget,
                    budget,
                    encoding,
                )
                .into_iter()
                .map(|piece| RenderedAtom {
                    text: piece,
                    span_text: None,
                    protected: false,
                    kind_label: "文本段",
                    block_type,
                    source: None,
                })
                .collect();
                acc.push_atoms(atoms, true, heading_path, section_label, budget, encoding);
            }
            SourceItem::Text { rendered } => {
                let first_budget = acc.first_atom_budget(budget, encoding);
                let atoms = split_oversized_text_with_first_budget(
                    rendered,
                    first_budget,
                    budget,
                    encoding,
                )
                .into_iter()
                .map(|piece| RenderedAtom {
                    text: piece,
                    span_text: None,
                    protected: false,
                    kind_label: "文本段",
                    block_type: "text",
                    source: None,
                })
                .collect();
                acc.push_atoms(atoms, false, heading_path, section_label, budget, encoding);
            }
        }
    }

    acc.finish(heading_path, section_label)
}

#[allow(clippy::too_many_arguments)]
fn emit_raw_chunks(
    raw_chunks: Vec<RawChunk>,
    full_md: &str,
    byte_cursor: &mut usize,
    char_cursor: &mut usize,
    overlap_tokens: usize,
    encoding: TokenEncoding,
    inject_context: bool,
    next_index: &mut usize,
    chunk_level: Option<ChunkLevel>,
    parent_index: Option<usize>,
) -> Vec<Chunk> {
    let mut result = Vec::with_capacity(raw_chunks.len());
    let mut prev_overlap: Option<String> = None;

    for (pos, raw) in raw_chunks.into_iter().enumerate() {
        let base_body = normalize_markdown(&raw.parts.join("\n\n"));
        let span_body = if raw.has_synthetic_header {
            normalize_markdown(&raw.span_parts.join("\n\n"))
        } else {
            base_body.clone()
        };
        let (char_start, char_end) =
            find_chunk_char_span(full_md, byte_cursor, char_cursor, &span_body);

        let mut content = if pos > 0
            && overlap_tokens > 0
            && let Some(ref prefix) = prev_overlap
            && !prefix.is_empty()
            && !base_body.starts_with(prefix)
        {
            normalize_markdown(&format!("{prefix}\n\n{base_body}"))
        } else {
            base_body
        };

        if inject_context && let Some(ctx_header) = format_context_header(&raw.heading_path) {
            content = if content.is_empty() {
                ctx_header
            } else {
                format!("{ctx_header}\n\n{content}")
            };
        }

        let token_count = count_tokens_for_chunking(&content, encoding);
        prev_overlap = if overlap_tokens > 0 {
            raw.overlap_tail
                .as_deref()
                .map(|tail| extract_overlap_suffix(tail, overlap_tokens, encoding))
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        let (page_start, page_end) = compute_page_range(&raw.section_labels);
        let index = *next_index;
        *next_index += 1;
        result.push(Chunk {
            index,
            heading_path: raw.heading_path,
            section_label: raw.section_label,
            content,
            token_count: Some(token_count),
            char_start,
            char_end,
            chunk_level,
            parent_index,
            section_labels: raw.section_labels,
            page_start,
            page_end,
            block_types: raw.block_types,
        });
    }

    result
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

/// 若表格超过 Token 预算，按数据行边界拆分并重复表头（支持 `preserve_tables = true/false`）；
/// 后续表块通过 `span_text` 仅用原始数据行定位原文字符区间，避免重复表头导致游标失步。
/// 单行加表头自身仍超预算时保留完整并由上层记录告警。
fn split_oversized_table(
    headers: &[String],
    rows: &[Vec<String>],
    preserve_tables: bool,
    max_tokens: usize,
    encoding: TokenEncoding,
    force_continuation: bool,
) -> Vec<TableAtom> {
    let Some((header_prefix, row_lines)) = render_table_parts(headers, rows, preserve_tables)
    else {
        return Vec::new();
    };

    let full_rendered = match header_prefix.as_deref() {
        Some(h) if row_lines.is_empty() => h.to_string(),
        Some(h) => format!("{h}\n{}", row_lines.join("\n")),
        None => row_lines.join("\n"),
    };

    if count_tokens_for_chunking(&full_rendered, encoding) <= max_tokens || row_lines.is_empty() {
        let is_cont = force_continuation && header_prefix.is_some() && !row_lines.is_empty();
        let span_text = is_cont.then(|| row_lines.join("\n"));
        return vec![TableAtom {
            atom: RenderedAtom {
                text: full_rendered,
                span_text,
                protected: true,
                kind_label: "表格",
                block_type: "table",
                source: None,
            },
            row_start: 0,
            row_end: row_lines.len(),
            is_continuation: is_cont,
        }];
    }

    let make_text = |selected: &[&str]| -> String {
        match header_prefix.as_deref() {
            Some(h) => format!("{h}\n{}", selected.join("\n")),
            None => selected.join("\n"),
        }
    };

    let mut atoms = Vec::new();
    let mut current_rows: Vec<&str> = Vec::new();
    let mut current_start = 0usize;

    for (row_idx, row) in row_lines.iter().enumerate() {
        let mut candidate_rows = current_rows.clone();
        candidate_rows.push(row.as_str());
        let candidate = make_text(&candidate_rows);
        if count_tokens_for_chunking(&candidate, encoding) <= max_tokens {
            if current_rows.is_empty() {
                current_start = row_idx;
            }
            current_rows.push(row.as_str());
            continue;
        }

        if !current_rows.is_empty() {
            let is_cont = (force_continuation || !atoms.is_empty()) && header_prefix.is_some();
            let text = make_text(&current_rows);
            let span_text = is_cont.then(|| current_rows.join("\n"));
            atoms.push(TableAtom {
                atom: RenderedAtom {
                    text,
                    span_text,
                    protected: true,
                    kind_label: "表格",
                    block_type: "table",
                    source: None,
                },
                row_start: current_start,
                row_end: row_idx,
                is_continuation: is_cont,
            });
            current_rows.clear();
        }

        let single = make_text(&[row.as_str()]);
        if count_tokens_for_chunking(&single, encoding) <= max_tokens {
            current_start = row_idx;
            current_rows.push(row.as_str());
        } else {
            let is_cont = (force_continuation || !atoms.is_empty()) && header_prefix.is_some();
            let span_text = is_cont.then(|| row.clone());
            atoms.push(TableAtom {
                atom: RenderedAtom {
                    text: single,
                    span_text,
                    protected: true,
                    kind_label: "表格",
                    block_type: "table",
                    source: None,
                },
                row_start: row_idx,
                row_end: row_idx + 1,
                is_continuation: is_cont,
            });
        }
    }

    if !current_rows.is_empty() {
        let is_cont = (force_continuation || !atoms.is_empty()) && header_prefix.is_some();
        let text = make_text(&current_rows);
        let span_text = is_cont.then(|| current_rows.join("\n"));
        atoms.push(TableAtom {
            atom: RenderedAtom {
                text,
                span_text,
                protected: true,
                kind_label: "表格",
                block_type: "table",
                source: None,
            },
            row_start: current_start,
            row_end: row_lines.len(),
            is_continuation: is_cont,
        });
    }

    atoms
}

/// 若超长行结构块（列表／引用）超过 Token 预算，按行边界切分并保留 `\n` 分隔符，避免相邻项粘连；
/// 单行自身仍超预算时，再退化为普通文本句界／字符安全切分。
fn split_oversized_lines_with_first_budget(
    text: &str,
    first_max_tokens: usize,
    max_tokens: usize,
    encoding: TokenEncoding,
) -> Vec<String> {
    if count_tokens_for_chunking(text, encoding) <= first_max_tokens {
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

        let active_limit = if out.is_empty() {
            first_max_tokens
        } else {
            max_tokens
        };

        if count_tokens_for_chunking(trimmed_end, encoding) > active_limit {
            let mut pieces = split_oversized_text_with_first_budget(
                trimmed_end,
                active_limit,
                max_tokens,
                encoding,
            )
            .into_iter();
            if let Some(first) = pieces.next() {
                if current.is_empty() {
                    current = first;
                } else {
                    let sep = if pending_blank { "\n\n" } else { "\n" };
                    let candidate = format!("{current}{sep}{first}");
                    if count_tokens_for_chunking(&candidate, encoding) <= active_limit {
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
        if count_tokens_for_chunking(&candidate, encoding) <= active_limit {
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
fn split_oversized_text_with_first_budget(
    text: &str,
    first_max_tokens: usize,
    max_tokens: usize,
    encoding: TokenEncoding,
) -> Vec<String> {
    if count_tokens_for_chunking(text, encoding) <= first_max_tokens {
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

        let active_limit = if out.is_empty() {
            first_max_tokens
        } else {
            max_tokens
        };

        if count_tokens_for_chunking(trimmed, encoding) > active_limit {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            let char_limit = if out.is_empty() {
                first_max_tokens
            } else {
                max_tokens
            };
            out.extend(split_by_char_budget(trimmed, char_limit, encoding));
            continue;
        }

        if current.is_empty() {
            current.push_str(trimmed);
            continue;
        }

        let candidate = join_sentence_fragments(&current, trimmed);
        if count_tokens_for_chunking(&candidate, encoding) <= active_limit {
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
    // 绝不把含代码围栏或 Markdown 表格行（含非首行表格）的片段带入 overlap
    if text.contains("```")
        || text.contains("~~~")
        || text.lines().any(|line| line.trim_start().starts_with('|'))
    {
        return String::new();
    }
    if count_tokens_for_chunking(text, encoding) <= overlap_tokens {
        return text.trim().to_string();
    }

    // 多行结构（列表／引用等）优先按完整行回选并保留 `\n`，避免被拼成 `- a - b`
    if text.contains('\n') {
        let mut selected_lines: Vec<&str> = Vec::new();
        let mut last_non_empty: Option<&str> = None;

        for line in text.lines().rev() {
            let trimmed_end = line.trim_end();
            if trimmed_end.trim().is_empty() {
                continue;
            }
            if last_non_empty.is_none() {
                last_non_empty = Some(trimmed_end);
            }
            let candidate = if selected_lines.is_empty() {
                trimmed_end.to_string()
            } else {
                let mut next = vec![trimmed_end];
                next.extend(selected_lines.iter().rev().copied());
                next.join("\n")
            };
            if count_tokens_for_chunking(&candidate, encoding) <= overlap_tokens {
                selected_lines.push(trimmed_end);
            } else {
                break;
            }
        }

        if !selected_lines.is_empty() {
            selected_lines.reverse();
            return selected_lines.join("\n");
        }

        if let Some(last_line) = last_non_empty {
            return extract_overlap_suffix(last_line, overlap_tokens, encoding);
        }
        return String::new();
    }

    let sentences = split_into_sentences(text);
    let mut selected = String::new();
    for sentence in sentences.into_iter().rev() {
        let trimmed = sentence.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = if selected.is_empty() {
            trimmed.to_string()
        } else {
            join_sentence_fragments(trimmed, &selected)
        };
        if count_tokens_for_chunking(&candidate, encoding) <= overlap_tokens {
            selected = candidate;
        } else {
            break;
        }
    }

    if !selected.is_empty() {
        return selected;
    }

    // 兜底按尾部字符窗口截取，尽量避免从英文单词中间或孤立 Markdown 标记处起截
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

    let start = chars.len() - best;
    if start > 0
        && chars[start - 1].is_ascii_alphanumeric()
        && chars[start].is_ascii_alphanumeric()
        && let Some(ws_offset) = chars[start..].iter().position(|c| c.is_whitespace())
    {
        let aligned: String = chars[start + ws_offset..].iter().collect();
        let trimmed_aligned = aligned.trim();
        if !trimmed_aligned.is_empty() && !is_bare_markdown_marker(trimmed_aligned) {
            return trimmed_aligned.to_string();
        }
    }

    let raw_tail: String = chars[start..].iter().collect();
    let trimmed = raw_tail.trim();
    if trimmed.is_empty() || is_bare_markdown_marker(trimmed) {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn is_bare_markdown_marker(text: &str) -> bool {
    matches!(text, "-" | ">" | "*" | "+" | "```" | "~~~")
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
                parent_max_tokens: None,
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
    fn protects_oversized_code_block_and_splits_oversized_table_with_repeated_headers() {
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
                max_tokens: 80,
                overlap_tokens: 0,
                parent_max_tokens: None,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect("chunking succeeds");

        assert!(chunks.len() >= 3);
        assert!(chunks[0].content.contains("```rust"));
        assert!(chunks[0].content.contains(&big_code));
        for table_chunk in &chunks[1..] {
            assert!(
                table_chunk
                    .content
                    .starts_with("| 项目 | 耗时 | 内存占用 |\n| --- | --- | --- |\n"),
                "split table chunk must repeat header: {}",
                table_chunk.content
            );
        }
        assert!(chunks.last().unwrap().content.contains("| 样本文档_11 |"));
        assert!(doc.meta.warnings.iter().any(|w| w.contains("代码块")));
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
                parent_max_tokens: None,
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
                parent_max_tokens: None,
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
                parent_max_tokens: None,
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
                parent_max_tokens: None,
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
                parent_max_tokens: None,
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
                    parent_max_tokens: None,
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
                parent_max_tokens: None,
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

    #[test]
    fn splits_oversized_blockquote_preserving_newlines_and_spans() {
        let mut doc = Document::new(String::from("quote.md"), FormatKind::Txt, 512);
        let quote_text = (1..=8)
            .map(|i| format!("第{i}行引用内容说明 Markdown 块结构保真。"))
            .collect::<Vec<_>>()
            .join("\n");
        doc.blocks = vec![Block::Quote(quote_text)];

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
                parent_max_tokens: None,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect("quote chunks");

        assert!(chunks.len() >= 2, "quote must split into >= 2 chunks");
        let full_chars: Vec<char> = full_md.chars().collect();
        let mut prev_end = 0usize;
        for chunk in &chunks {
            for line in chunk.content.lines() {
                assert!(line.starts_with("> "), "invalid quote line: {line}");
                assert!(!line[2..].contains("> "), "glued quote lines: {line}");
            }
            let start = chunk.char_start.expect("char_start");
            let end = chunk.char_end.expect("char_end");
            assert!(start >= prev_end);
            let sliced: String = full_chars[start..end].iter().collect();
            assert_eq!(chunk.content, sliced);
            prev_end = end;
        }
    }

    #[test]
    fn extract_overlap_suffix_preserves_chinese_spacing_and_list_structure() {
        // 中文句间不得误插半角空格
        let zh = "第一句用于测试。第二句用于测试。第三句用于测试。";
        let zh_overlap = extract_overlap_suffix(zh, 14, TokenEncoding::O200kBase);
        assert!(
            !zh_overlap.contains("。 "),
            "Chinese overlap must not insert ASCII space: {zh_overlap:?}"
        );
        assert!(zh_overlap.ends_with("第三句用于测试。"));

        // 英文句间仍应保留空格
        let en = "First sentence here. Second sentence here. Third sentence here.";
        let en_overlap = extract_overlap_suffix(en, 10, TokenEncoding::O200kBase);
        assert!(
            en_overlap.contains(". ") || en_overlap == "Third sentence here.",
            "English overlap spacing broken: {en_overlap:?}"
        );

        // 多行列表 overlap 保留 `\n` 分隔符，不粘连成 `- a - b`
        let list = "- 第一项内容\n- 第二项内容\n- 第三项内容";
        let list_overlap = extract_overlap_suffix(list, 12, TokenEncoding::O200kBase);
        assert!(
            list_overlap.lines().all(|l| l.starts_with("- ")),
            "list overlap must keep valid list lines: {list_overlap:?}"
        );
        assert!(
            !list_overlap.contains(" - "),
            "list overlap must not glue items with space: {list_overlap:?}"
        );
    }

    #[test]
    fn extract_overlap_suffix_blocks_inline_table_and_avoids_broken_tail_prefix() {
        // 非首行包含 Markdown 表格时仍应拦截 overlap
        let with_table = "前导说明文字\n| 列A | 列B |\n| --- | --- |\n| 1 | 2 |";
        assert_eq!(
            extract_overlap_suffix(with_table, 32, TokenEncoding::O200kBase),
            ""
        );

        // 兜底窗口若切在英文单词中间，应退到下一个词边界而不是截出半个词
        let long_en = "prefix supercalifragilisticexpialidocious alpha beta";
        let tail = extract_overlap_suffix(long_en, 4, TokenEncoding::O200kBase);
        assert!(
            !tail.starts_with("alistic") && !tail.starts_with("ious"),
            "must not cut mid-word: {tail:?}"
        );
        assert!(
            tail.is_empty() || long_en.split_whitespace().any(|w| tail.starts_with(w)),
            "tail should start on a word boundary: {tail:?}"
        );

        // 不应返回孤立的 Markdown 符号标记
        assert!(is_bare_markdown_marker("-"));
        assert!(is_bare_markdown_marker(">"));
        assert!(!is_bare_markdown_marker("- 内容"));
    }

    #[test]
    fn splits_oversized_table_both_modes_with_aligned_spans_and_following_paragraph() {
        for preserve_tables in [true, false] {
            let mut doc = Document::new(String::from("report.md"), FormatKind::Txt, 512);
            doc.blocks = vec![
                Block::Heading {
                    level: 1,
                    text: String::from("性能基准"),
                },
                Block::Table {
                    headers: vec![
                        String::from("引擎"),
                        String::from("耗时"),
                        String::from("备注"),
                    ],
                    rows: (0..20)
                        .map(|i| {
                            vec![
                                format!("样本_{i}"),
                                format!("{i}.2ms"),
                                String::from("纯离线解析"),
                            ]
                        })
                        .collect(),
                },
                Block::Paragraph(String::from("表后结论：所有表格分块后的游标必须保持准确。")),
            ];

            let full_md = MarkdownEmitter {
                preserve_tables,
                frontmatter: false,
            }
            .emit(&doc, None, &PipelineReport::default())
            .expect("full md");

            let chunks = chunk_document(
                &mut doc,
                &ChunkOptions {
                    max_tokens: 75,
                    overlap_tokens: 10,
                    parent_max_tokens: None,
                    encoding: TokenEncoding::O200kBase,
                    preserve_tables,
                    inject_context: false,
                },
            )
            .expect("table chunks");

            assert!(
                chunks.len() >= 3,
                "preserve_tables={preserve_tables} should split table into multiple chunks"
            );

            let expected_header = if preserve_tables {
                "| 引擎 | 耗时 | 备注 |\n| --- | --- | --- |"
            } else {
                "引擎 | 耗时 | 备注"
            };

            let full_chars: Vec<char> = full_md.chars().collect();
            let mut prev_end = 0usize;
            for (idx, chunk) in chunks.iter().enumerate() {
                if chunk.content.contains("样本_") {
                    assert!(
                        chunk.content.contains(expected_header),
                        "preserve_tables={preserve_tables} chunk {idx} missing repeated header:\n{}",
                        chunk.content
                    );
                }
                if idx > 0 {
                    // 表格行绝不能渗入 overlap
                    assert!(
                        !chunk.content.starts_with("| 样本_"),
                        "table row leaked into overlap: {}",
                        chunk.content
                    );
                }
                let start = chunk.char_start.expect("char_start");
                let end = chunk.char_end.expect("char_end");
                assert!(
                    start >= prev_end,
                    "preserve_tables={preserve_tables} non-monotonic span: {start} < {prev_end}"
                );
                let sliced: String = full_chars[start..end].iter().collect();
                if idx == 0 {
                    assert_eq!(chunk.content, sliced);
                } else {
                    assert!(
                        chunk.content.ends_with(&sliced)
                            || sliced.lines().all(|line| chunk.content.contains(line)),
                        "preserve_tables={preserve_tables} chunk {idx} span mismatch:\nchunk={}\nsliced={sliced}",
                        chunk.content
                    );
                }
                prev_end = end;
            }

            let last = chunks.last().expect("last chunk");
            assert!(last.content.contains("表后结论："));
        }
    }

    #[test]
    fn warns_when_table_header_plus_single_row_exceeds_budget() {
        let mut doc = Document::new(String::from("wide.md"), FormatKind::Txt, 512);
        let wide_cell = "超长字段内容用于触发单行表格超预算保护告警。".repeat(6);
        doc.blocks = vec![Block::Table {
            headers: vec![String::from("列一"), String::from("列二")],
            rows: vec![vec![wide_cell.clone(), String::from("值")]],
        }];

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 40,
                overlap_tokens: 0,
                parent_max_tokens: None,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect("chunking succeeds");

        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].content.contains(&wide_cell));
        assert!(doc.meta.warnings.iter().any(|w| w.contains("表格")));
    }

    #[test]
    fn handles_empty_and_headerless_tables() {
        let mut doc = Document::new(String::from("edge-tables.md"), FormatKind::Txt, 512);
        doc.blocks = vec![
            Block::Table {
                headers: Vec::new(),
                rows: Vec::new(),
            },
            Block::Table {
                headers: Vec::new(),
                rows: (0..16)
                    .map(|i| vec![format!("行_{i}"), format!("数值_{i}")])
                    .collect(),
            },
        ];

        for preserve_tables in [true, false] {
            let mut copy = doc.clone();
            let chunks = chunk_document(
                &mut copy,
                &ChunkOptions {
                    max_tokens: 45,
                    overlap_tokens: 0,
                    parent_max_tokens: None,
                    encoding: TokenEncoding::O200kBase,
                    preserve_tables,
                    inject_context: false,
                },
            )
            .expect("headerless table chunks");
            assert!(chunks.len() >= 2);
            assert!(chunks.iter().all(|c| c.char_start.is_some()));
            assert!(chunks.iter().all(|c| c.char_end.is_some()));
        }
    }

    #[test]
    fn parent_child_chunking_validates_options_and_nests_children_under_parents() {
        let mut doc = Document::new(String::from("parent-child.md"), FormatKind::Txt, 512);
        let para_a = (1..=12)
            .map(|i| format!("第{i}句说明父子块检索增强中子块负责高精度召回。"))
            .collect::<String>();
        let para_b = (1..=10)
            .map(|i| format!("第{i}句说明父块负责向大模型提供完整上下文。"))
            .collect::<String>();
        doc.blocks = vec![
            Block::Heading {
                level: 1,
                text: String::from("检索架构"),
            },
            Block::Paragraph(para_a),
            Block::Heading {
                level: 2,
                text: String::from("表格明细"),
            },
            Block::Table {
                headers: vec![String::from("阶段"), String::from("说明")],
                rows: (0..18)
                    .map(|i| vec![format!("步骤_{i}"), String::from("离线执行语义切分")])
                    .collect(),
            },
            Block::Paragraph(para_b),
        ];

        // 1. parent_max_tokens <= max_tokens 必须报错
        let err = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 60,
                parent_max_tokens: Some(60),
                overlap_tokens: 0,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: false,
            },
        )
        .expect_err("parent_max_tokens <= max_tokens must fail");
        assert!(matches!(err, CoreError::InvalidOption(_)));

        // 2. 正常父子块切分：严格嵌套、共享父块标题路径、偏移单调准确（含跨父块续表）
        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 65,
                parent_max_tokens: Some(180),
                overlap_tokens: 12,
                encoding: TokenEncoding::O200kBase,
                preserve_tables: true,
                inject_context: true,
            },
        )
        .expect("parent-child chunking succeeds");

        let parents: Vec<&Chunk> = chunks
            .iter()
            .filter(|c| c.chunk_level == Some(ChunkLevel::Parent))
            .collect();
        let children: Vec<&Chunk> = chunks
            .iter()
            .filter(|c| c.chunk_level == Some(ChunkLevel::Child))
            .collect();

        assert!(parents.len() >= 2, "expected >= 2 parents");
        assert!(
            children.len() > parents.len(),
            "expected more children ({}) than parents ({})",
            children.len(),
            parents.len()
        );

        let by_index: std::collections::HashMap<usize, &Chunk> =
            chunks.iter().map(|c| (c.index, c)).collect();

        let mut prev_p_end = 0usize;
        for parent in &parents {
            assert!(parent.parent_index.is_none());
            let ps = parent.char_start.expect("parent char_start");
            let pe = parent.char_end.expect("parent char_end");
            assert!(ps >= prev_p_end, "parent spans non-monotonic");
            prev_p_end = pe;
            assert!(
                children
                    .iter()
                    .any(|c| c.parent_index == Some(parent.index)),
                "every parent must own >= 1 child"
            );
        }

        let mut prev_c_end = 0usize;
        for child in &children {
            let pid = child.parent_index.expect("child parent_index");
            let parent = by_index[&pid];
            assert!(pid < child.index, "parent must precede child in stream");
            assert_eq!(child.heading_path, parent.heading_path);
            let cs = child.char_start.expect("child char_start");
            let ce = child.char_end.expect("child char_end");
            assert!(
                cs >= prev_c_end,
                "child spans non-monotonic: {cs} < {prev_c_end}"
            );
            let ps = parent.char_start.expect("parent char_start");
            let pe = parent.char_end.expect("parent char_end");
            assert!(
                cs >= ps && ce <= pe,
                "child span [{cs},{ce}) must nest inside parent span [{ps},{pe})"
            );
            assert!(child.content.starts_with("[上下文："));
            prev_c_end = ce;
        }
    }

    #[test]
    fn populates_chunk_provenance_page_range_block_types_and_doc_meta_in_jsonl() {
        use crate::emitter::jsonl::{JSONL_SCHEMA_VERSION, JsonlEmitter};
        use crate::ir::PipelineReport;

        assert_eq!(parse_section_page_number("Page 1"), Some(1));
        assert_eq!(parse_section_page_number("Page 12"), Some(12));
        assert_eq!(parse_section_page_number("Slide 3: Roadmap"), Some(3));
        assert_eq!(parse_section_page_number("Slide 4"), Some(4));
        assert_eq!(parse_section_page_number("Page 0"), None);
        assert_eq!(parse_section_page_number("SlideDeck 2"), None);
        assert_eq!(parse_section_page_number("Sales 2026"), None);
        assert_eq!(parse_section_page_number("脚注"), None);

        let mut doc = Document::new(String::from("report.pdf"), FormatKind::Pdf, 2048);
        doc.meta.title = Some(String::from("年度白皮书"));
        doc.meta.author = Some(String::from("架构组"));
        doc.blocks = vec![
            Block::SectionBreak {
                label: Some(String::from("Page 1")),
            },
            Block::Paragraph(String::from("无标题纯段落内容")),
            Block::SectionBreak {
                label: Some(String::from("Page 2")),
            },
            Block::Heading {
                level: 2,
                text: String::from("数据概览"),
            },
            Block::Table {
                headers: vec![String::from("指标"), String::from("值")],
                rows: vec![vec![String::from("QPS"), String::from("1000")]],
            },
            Block::List {
                ordered: false,
                items: vec![String::from("要点一")],
            },
            Block::Quote(String::from("关键引用")),
            Block::CodeBlock {
                lang: Some(String::from("rust")),
                code: String::from("fn main() {}"),
            },
        ];

        let chunks = chunk_document(
            &mut doc,
            &ChunkOptions {
                max_tokens: 512,
                ..ChunkOptions::default()
            },
        )
        .expect("chunking succeeds");
        assert_eq!(chunks.len(), 2);

        assert_eq!(chunks[0].section_labels, vec!["Page 1"]);
        assert_eq!(chunks[0].page_start, Some(1));
        assert_eq!(chunks[0].page_end, Some(1));
        assert_eq!(chunks[0].block_types, vec!["text"]);

        assert_eq!(chunks[1].section_labels, vec!["Page 2"]);
        assert_eq!(chunks[1].page_start, Some(2));
        assert_eq!(chunks[1].page_end, Some(2));
        assert_eq!(
            chunks[1].block_types,
            vec!["heading", "table", "code", "list", "quote"]
        );

        let jsonl = JsonlEmitter::default()
            .emit(&doc, Some(&chunks), &PipelineReport::default())
            .expect("jsonl emit succeeds");
        let parsed: Vec<serde_json::Value> = jsonl
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json"))
            .collect();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["schema_version"], JSONL_SCHEMA_VERSION);
        assert_eq!(parsed[0]["title"], "年度白皮书");
        assert_eq!(parsed[0]["author"], "架构组");
        assert_eq!(parsed[0]["section_labels"], serde_json::json!(["Page 1"]));
        assert_eq!(parsed[0]["page_start"], 1);
        assert_eq!(parsed[0]["page_end"], 1);
        assert_eq!(parsed[0]["block_types"], serde_json::json!(["text"]));
        assert_eq!(
            parsed[1]["block_types"],
            serde_json::json!(["heading", "table", "code", "list", "quote"])
        );
    }

    #[test]
    fn deducts_context_header_budget_in_flat_and_parent_child_chunking() {
        let long_h1 = "Comprehensive Evaluation of Retrieval-Augmented Generation Systems at Scale";
        let long_h2 = "Experimental Methodology, Provenance Tracking, and Token Budget Enforcement";
        let para = "Retrieval systems rely on predictable chunk token limits so that downstream embedding models never silently truncate trailing context. ";
        let mut doc = Document::new(String::from("paper.pdf"), FormatKind::Pdf, 4096);
        doc.blocks = vec![
            Block::Heading {
                level: 1,
                text: String::from(long_h1),
            },
            Block::Heading {
                level: 2,
                text: String::from(long_h2),
            },
        ];
        for i in 0..24 {
            doc.blocks.push(Block::Paragraph(format!(
                "Section paragraph {i}: {para}{para}"
            )));
        }

        // 1. 扁平切块开启 inject_context 时，每个块总 token 不应因上下文头而超额
        let flat_opts = ChunkOptions {
            max_tokens: 120,
            inject_context: true,
            ..ChunkOptions::default()
        };
        let flat_chunks = chunk_document(&mut doc, &flat_opts).expect("flat chunking succeeds");
        assert!(flat_chunks.len() >= 4);
        for chunk in &flat_chunks {
            assert!(chunk.content.starts_with("[上下文："));
            let tc = chunk.token_count.expect("token_count present");
            assert!(
                tc <= flat_opts.max_tokens,
                "flat chunk {} exceeded max_tokens {}: got {tc}",
                chunk.index,
                flat_opts.max_tokens
            );
            assert!(chunk.char_start.is_some() && chunk.char_end.is_some());
        }

        // 2. 父子块切块同时开启 inject_context 时，父块与子块均遵守各自上限
        let pc_opts = ChunkOptions {
            max_tokens: 120,
            parent_max_tokens: Some(300),
            inject_context: true,
            ..ChunkOptions::default()
        };
        let pc_chunks = chunk_document(&mut doc, &pc_opts).expect("parent-child chunking succeeds");
        let parents: Vec<&Chunk> = pc_chunks
            .iter()
            .filter(|c| c.chunk_level == Some(ChunkLevel::Parent))
            .collect();
        let children: Vec<&Chunk> = pc_chunks
            .iter()
            .filter(|c| c.chunk_level == Some(ChunkLevel::Child))
            .collect();
        assert!(parents.len() >= 2);
        assert!(children.len() > parents.len());
        for p in &parents {
            let tc = p.token_count.expect("parent token_count");
            assert!(tc <= 300, "parent chunk {} exceeded 300: got {tc}", p.index);
        }
        for c in &children {
            let tc = c.token_count.expect("child token_count");
            assert!(tc <= 120, "child chunk {} exceeded 120: got {tc}", c.index);
        }

        // 3. 极小 max_tokens 小于上下文头开销时安全保底（不 panic、不产出空块）
        let tiny_opts = ChunkOptions {
            max_tokens: 8,
            inject_context: true,
            ..ChunkOptions::default()
        };
        let tiny_chunks = chunk_document(&mut doc, &tiny_opts).expect("tiny budget succeeds");
        assert!(!tiny_chunks.is_empty());
        assert!(tiny_chunks.iter().all(|c| !c.content.trim().is_empty()));
    }
}

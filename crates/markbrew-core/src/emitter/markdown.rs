use crate::error::CoreError;
use crate::ir::{Block, Chunk, DocMeta, Document, PipelineReport};
use crate::traits::Emitter;

/// 标准紧凑 Markdown 渲染器。
#[derive(Debug, Clone, Copy)]
pub struct MarkdownEmitter {
    pub preserve_tables: bool,
    pub frontmatter: bool,
}

impl Default for MarkdownEmitter {
    fn default() -> Self {
        Self {
            preserve_tables: true,
            frontmatter: false,
        }
    }
}

impl Emitter for MarkdownEmitter {
    fn emit(
        &self,
        doc: &Document,
        _chunks: Option<&[Chunk]>,
        _report: &PipelineReport,
    ) -> Result<String, CoreError> {
        let mut rendered_blocks = Vec::with_capacity(doc.blocks.len());

        for block in &doc.blocks {
            if let Some(chunk) = render_block(block, self.preserve_tables) {
                rendered_blocks.push(chunk);
            }
        }

        let body = normalize_markdown(&rendered_blocks.join("\n\n"));
        if !self.frontmatter {
            return Ok(body);
        }

        let header = render_frontmatter(&doc.meta);
        if body.is_empty() {
            Ok(header)
        } else {
            Ok(format!("{header}\n\n{body}"))
        }
    }
}

fn render_frontmatter(meta: &DocMeta) -> String {
    let mut lines = vec![String::from("---")];
    lines.push(format!("source: {}", yaml_quote(&meta.source_name)));
    lines.push(format!("format: {}", meta.format.as_str()));
    lines.push(format!("input_bytes: {}", meta.input_bytes));
    if let Some(ref title) = meta.title {
        lines.push(format!("title: {}", yaml_quote(title)));
    }
    if let Some(ref author) = meta.author {
        lines.push(format!("author: {}", yaml_quote(author)));
    }
    if let Some(ref created_at) = meta.created_at {
        lines.push(format!("created_at: {}", yaml_quote(created_at)));
    }
    if let Some(page_count) = meta.page_count {
        lines.push(format!("page_count: {page_count}"));
    }
    if let Some(ref sha256) = meta.sha256 {
        lines.push(format!("sha256: {}", yaml_quote(sha256)));
    }
    lines.push(String::from("---"));
    lines.join("\n")
}

fn yaml_quote(value: &str) -> String {
    let cleaned = value.replace(['\r', '\n'], " ");
    let escaped = cleaned.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// 将单个 `Block` 渲染为 Markdown 片段，供 `MarkdownEmitter` 与 `Chunker` 复用。
#[must_use]
pub(crate) fn render_block(block: &Block, preserve_tables: bool) -> Option<String> {
    let rendered = match block {
        Block::Heading { level, text } => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let hashes = "#".repeat(usize::from((*level).clamp(1, 6)));
            format!("{hashes} {trimmed}")
        }
        Block::Paragraph(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.to_string()
        }
        Block::List { ordered, items } => {
            let mut lines = Vec::new();
            for (idx, item) in items.iter().enumerate() {
                let trimmed = item.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let prefix = if *ordered {
                    format!("{}. ", idx + 1)
                } else {
                    String::from("- ")
                };
                let mut item_lines = trimmed.lines();
                if let Some(first) = item_lines.next() {
                    lines.push(format!("{prefix}{first}"));
                    for rest in item_lines {
                        lines.push(rest.to_string());
                    }
                }
            }
            if lines.is_empty() {
                return None;
            }
            lines.join("\n")
        }
        Block::CodeBlock { lang, code } => {
            let fence = select_fence(code);
            match lang.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(l) => format!("{fence}{l}\n{code}\n{fence}"),
                None => format!("{fence}\n{code}\n{fence}"),
            }
        }
        Block::Table { headers, rows } => {
            let table = render_table(headers, rows, preserve_tables);
            if table.is_empty() {
                return None;
            }
            table
        }
        Block::Quote(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed
                .lines()
                .map(|line| {
                    if line.trim().is_empty() {
                        String::from(">")
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        Block::SectionBreak { label } => match label.as_deref().map(str::trim) {
            Some(title) if !title.is_empty() => format!("## {title}"),
            _ => String::from("---"),
        },
        Block::ThematicBreak => String::from("---"),
    };

    Some(rendered)
}

fn select_fence(code: &str) -> &'static str {
    if code.contains("```") { "~~~~" } else { "```" }
}

/// 渲染表格的表头前缀（含分隔行或纯文本表头行）及各数据行，供 `Chunker` 按行拆分并重复表头。
#[must_use]
pub(crate) fn render_table_parts(
    headers: &[String],
    rows: &[Vec<String>],
    preserve_tables: bool,
) -> Option<(Option<String>, Vec<String>)> {
    if headers.is_empty() && rows.is_empty() {
        return None;
    }

    let col_count = rows
        .iter()
        .map(Vec::len)
        .chain(std::iter::once(headers.len()))
        .max()
        .unwrap_or(0)
        .max(1);

    if !preserve_tables {
        let header_prefix = if headers.is_empty() {
            None
        } else {
            Some(join_plain_row(headers))
        };
        let row_lines = rows.iter().map(|row| join_plain_row(row)).collect();
        return Some((header_prefix, row_lines));
    }

    let mut header = String::new();
    push_md_table_row(&mut header, headers, col_count);
    header.push('|');
    for _ in 0..col_count {
        header.push_str(" --- |");
    }

    let row_lines = rows
        .iter()
        .map(|row| {
            let mut line = String::new();
            push_md_table_row(&mut line, row, col_count);
            line.trim_end_matches('\n').to_string()
        })
        .collect();

    Some((Some(header), row_lines))
}

fn render_table(headers: &[String], rows: &[Vec<String>], preserve_tables: bool) -> String {
    let Some((header_prefix, row_lines)) = render_table_parts(headers, rows, preserve_tables)
    else {
        return String::new();
    };

    let mut lines = Vec::with_capacity(row_lines.len() + usize::from(header_prefix.is_some()));
    if let Some(header) = header_prefix {
        lines.push(header);
    }
    lines.extend(row_lines);
    lines.join("\n")
}

fn join_plain_row(row: &[String]) -> String {
    row.iter()
        .map(|c| c.replace(['\r', '\n'], " "))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn push_md_table_row(out: &mut String, row: &[String], col_count: usize) {
    out.push('|');
    for idx in 0..col_count {
        let raw = row.get(idx).map(String::as_str).unwrap_or("");
        let escaped = escape_md_table_cell(raw);
        out.push(' ');
        out.push_str(&escaped);
        out.push_str(" |");
    }
    out.push('\n');
}

fn escape_md_table_cell(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('|', "\\|")
        .replace('\n', "<br>")
        .trim()
        .to_string()
}

/// 统一换行符、移除多余行尾空格并折叠连续空行（保护围栏代码块内部原样）。
#[must_use]
pub fn normalize_markdown(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(unified.len());
    let mut blank_run = 0usize;
    let mut in_fence = false;

    for line in unified.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            in_fence = !in_fence;
            blank_run = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line.trim_end());
            continue;
        }
        if in_fence {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
            continue;
        }

        let trimmed_end = line.trim_end();
        if trimmed_end.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed_end);
        }
    }

    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::FormatKind;

    #[test]
    fn emits_yaml_frontmatter_only_when_enabled() {
        let mut doc = Document::new(String::from("report: \"v1\".pdf"), FormatKind::Pdf, 128);
        doc.meta.title = Some(String::from("年度总结: 2026"));
        doc.meta.author = Some(String::from("Markbrew Team"));
        doc.meta.page_count = Some(12);
        doc.meta.sha256 = Some(String::from("deadbeef"));
        doc.blocks.push(Block::Paragraph(String::from("正文内容")));

        let plain = MarkdownEmitter::default()
            .emit(&doc, None, &PipelineReport::default())
            .expect("plain emit");
        assert_eq!(plain, "正文内容");

        let with_fm = MarkdownEmitter {
            preserve_tables: true,
            frontmatter: true,
        }
        .emit(&doc, None, &PipelineReport::default())
        .expect("frontmatter emit");
        assert!(with_fm.starts_with("---\n"));
        assert!(with_fm.contains("source: \"report: \\\"v1\\\".pdf\""));
        assert!(with_fm.contains("title: \"年度总结: 2026\""));
        assert!(with_fm.contains("author: \"Markbrew Team\""));
        assert!(with_fm.contains("page_count: 12"));
        assert!(with_fm.contains("sha256: \"deadbeef\""));
        assert!(with_fm.ends_with("---\n\n正文内容"));
    }
}

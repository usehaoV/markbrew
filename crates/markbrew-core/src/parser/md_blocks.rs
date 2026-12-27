use crate::ir::Block;

/// 轻量单遍 Markdown／纯文本行扫描器，将文本稳定拆解为 `Document` IR 块，
/// 确保围栏代码块、标题、列表、表格与引用作为一等语义块进入管线。
#[must_use]
pub fn markdown_to_blocks(input: &str) -> Vec<Block> {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let len = lines.len();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < len {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 1. 围栏代码块
        if let Some((fence_char, fence_len, lang)) = parse_fence_open(line) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < len {
                if is_fence_close(lines[i], fence_char, fence_len) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(Block::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // 2. ATX 标题 (# .. ######)
        if let Some((level, text)) = parse_atx_heading(trimmed) {
            blocks.push(Block::Heading { level, text });
            i += 1;
            continue;
        }

        // 3. 主题分隔线
        if is_thematic_break(trimmed) {
            blocks.push(Block::ThematicBreak);
            i += 1;
            continue;
        }

        // 4. 引用块
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < len {
                let qt = lines[i].trim();
                if let Some(rest) = qt.strip_prefix('>') {
                    quote_lines.push(rest.trim_start_matches(' ').trim_end());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(quote_lines.join("\n")));
            continue;
        }

        // 5. GFM 表格（头行 + 分隔行）
        if i + 1 < len && is_table_row(trimmed) && is_table_separator(lines[i + 1].trim()) {
            let headers = split_table_cells(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < len && is_table_row(lines[i].trim()) {
                rows.push(split_table_cells(lines[i].trim()));
                i += 1;
            }
            blocks.push(Block::Table { headers, rows });
            continue;
        }

        // 6. 列表块（聚合连续同类型列表）
        if let Some((ordered, first_item)) = parse_list_item(line) {
            let mut items = vec![first_item];
            i += 1;
            while i < len {
                if lines[i].trim().is_empty() {
                    break;
                }
                if let Some((next_ordered, next_item)) = parse_list_item(lines[i]) {
                    if next_ordered == ordered {
                        items.push(next_item);
                        i += 1;
                        continue;
                    }
                    break;
                }
                // 缩进续行归入当前列表项
                if lines[i].starts_with("  ") || lines[i].starts_with('\t') {
                    if let Some(last) = items.last_mut() {
                        last.push('\n');
                        last.push_str(lines[i].trim_end());
                    }
                    i += 1;
                    continue;
                }
                break;
            }
            blocks.push(Block::List { ordered, items });
            continue;
        }

        // 7. 普通段落（合并连续非空普通行，遇块级边界立即停止）
        let mut para_lines = vec![line.trim_end()];
        i += 1;
        while i < len {
            let next = lines[i];
            let next_trimmed = next.trim();
            if next_trimmed.is_empty()
                || parse_fence_open(next).is_some()
                || parse_atx_heading(next_trimmed).is_some()
                || is_thematic_break(next_trimmed)
                || next_trimmed.starts_with('>')
                || parse_list_item(next).is_some()
                || (i + 1 < len
                    && is_table_row(next_trimmed)
                    && is_table_separator(lines[i + 1].trim()))
            {
                break;
            }
            para_lines.push(next.trim_end());
            i += 1;
        }
        blocks.push(Block::Paragraph(para_lines.join("\n")));
    }

    blocks
}

fn parse_fence_open(line: &str) -> Option<(u8, usize, Option<String>)> {
    let trimmed = line.trim_start_matches(' ');
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return None;
    }
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    if first == b'`' && rest.contains('`') {
        return None;
    }
    let lang = if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    };
    Some((first, count, lang))
}

fn is_fence_close(line: &str, fence_byte: u8, fence_len: usize) -> bool {
    let trimmed = line.trim_start_matches(' ');
    let leading = line.len() - trimmed.len();
    if leading > 3 {
        return false;
    }
    let count = trimmed.bytes().take_while(|&b| b == fence_byte).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, String)> {
    if !trimmed.starts_with('#') {
        return None;
    }
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some((hashes as u8, text))
}

fn is_thematic_break(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    compact.chars().all(|c| c == '-')
        || compact.chars().all(|c| c == '*')
        || compact.chars().all(|c| c == '_')
}

fn is_table_row(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3
}

fn is_table_separator(trimmed: &str) -> bool {
    if !is_table_row(trimmed) {
        return false;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut has_dash = false;
    for cell in inner.split('|') {
        let c = cell.trim();
        if c.is_empty() || !c.chars().all(|ch| ch == '-' || ch == ':') || !c.contains('-') {
            return false;
        }
        has_dash = true;
    }
    has_dash
}

fn split_table_cells(trimmed: &str) -> Vec<String> {
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cur.push('|');
        } else if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn parse_list_item(line: &str) -> Option<(bool, String)> {
    let leading = line.len() - line.trim_start_matches(' ').len();
    if leading > 3 {
        return None;
    }
    let rest = &line[leading..];
    if let Some(item) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return Some((false, item.trim_end().to_string()));
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && digits <= 9 {
        let after_digits = &rest[digits..];
        if let Some(item) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            return Some((true, item.trim_end().to_string()));
        }
    }
    None
}

use crate::error::CoreError;
use crate::ir::{Block, Document, FormatKind};
use crate::limits::Limits;
use crate::parser::html::convert_html_to_blocks;
use crate::parser::md_blocks::markdown_to_blocks;
use crate::text::{decode_text_bytes, sanitize_source_name};
use crate::traits::FormatParser;

const MAX_MIME_DEPTH: usize = 8;
const MAX_MIME_PARTS: usize = 256;

/// 轻量 `.eml`（RFC 5322 / MIME）离线解析器：提取常见邮件头、正文（优先纯文本，回退 HTML）与附件清单。
pub struct EmlParser;

#[derive(Debug)]
struct RawHeader {
    name_lower: String,
    value: String,
}

#[derive(Debug, Default)]
struct ParsedParams {
    essence: String,
    params: Vec<(String, String)>,
}

impl ParsedParams {
    fn get(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug)]
struct AttachmentInfo {
    filename: String,
    mime_type: String,
    size_bytes: usize,
}

struct EmlContext<'a> {
    limits: &'a Limits,
    warnings: &'a mut Vec<String>,
    parts_seen: usize,
    decoded_bytes: usize,
    attachments: Vec<AttachmentInfo>,
}

impl FormatParser for EmlParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError> {
        let mut doc = Document::new(sanitize_source_name(name), FormatKind::Eml, bytes.len());
        if bytes.is_empty() {
            return Ok(doc);
        }
        if bytes.contains(&0) {
            return Err(CoreError::BinaryContentInText);
        }

        let (header_bytes, body_bytes) = split_headers_and_body(bytes);
        let headers = parse_headers(header_bytes);

        let subject = get_header(&headers, "subject")
            .map(decode_rfc2047)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let from = get_header(&headers, "from")
            .map(decode_rfc2047)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let to = get_header(&headers, "to")
            .map(decode_rfc2047)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let cc = get_header(&headers, "cc")
            .map(decode_rfc2047)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let date = get_header(&headers, "date")
            .map(decode_rfc2047)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        doc.meta.title.clone_from(&subject);
        doc.meta.author.clone_from(&from);
        doc.meta.created_at.clone_from(&date);

        let mut header_items = Vec::new();
        if let Some(ref val) = from {
            header_items.push(format!("From: {val}"));
        }
        if let Some(ref val) = to {
            header_items.push(format!("To: {val}"));
        }
        if let Some(ref val) = cc {
            header_items.push(format!("Cc: {val}"));
        }
        if let Some(ref val) = date {
            header_items.push(format!("Date: {val}"));
        }

        let has_header_section = subject.is_some() || !header_items.is_empty();
        if let Some(title) = subject {
            doc.blocks.push(Block::Heading {
                level: 1,
                text: title,
            });
        }
        if !header_items.is_empty() {
            doc.blocks.push(Block::List {
                ordered: false,
                items: header_items,
            });
        }

        let mut ctx = EmlContext {
            limits,
            warnings: &mut doc.meta.warnings,
            parts_seen: 0,
            decoded_bytes: 0,
            attachments: Vec::new(),
        };

        let body_blocks = parse_mime_entity(&headers, body_bytes, 0, &mut ctx)?;
        if has_header_section && (!body_blocks.is_empty() || !ctx.attachments.is_empty()) {
            doc.blocks.push(Block::ThematicBreak);
        }
        doc.blocks.extend(body_blocks);

        if !ctx.attachments.is_empty() {
            doc.blocks.push(Block::Heading {
                level: 2,
                text: String::from("Attachments"),
            });
            let items = ctx
                .attachments
                .into_iter()
                .map(|att| {
                    format!(
                        "{} ({}, {})",
                        att.filename,
                        att.mime_type,
                        format_size_bytes(att.size_bytes)
                    )
                })
                .collect();
            doc.blocks.push(Block::List {
                ordered: false,
                items,
            });
        }

        Ok(doc)
    }
}

fn parse_mime_entity(
    headers: &[RawHeader],
    body_bytes: &[u8],
    depth: usize,
    ctx: &mut EmlContext<'_>,
) -> Result<Vec<Block>, CoreError> {
    if depth > MAX_MIME_DEPTH {
        ctx.warnings.push(format!(
            "MIME 嵌套层级超过上限（{MAX_MIME_DEPTH}），已跳过过深子段。"
        ));
        return Ok(Vec::new());
    }
    ctx.parts_seen += 1;
    if ctx.parts_seen > MAX_MIME_PARTS {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "EML MIME 分段数量超过安全上限（{MAX_MIME_PARTS}）。"
        )));
    }

    let ct = get_header(headers, "content-type")
        .map(parse_header_params)
        .unwrap_or_else(|| ParsedParams {
            essence: String::from("text/plain"),
            params: Vec::new(),
        });
    let mime_type = if ct.essence.is_empty() {
        "text/plain"
    } else {
        ct.essence.as_str()
    };
    let cd = get_header(headers, "content-disposition").map(parse_header_params);
    let transfer_enc = get_header(headers, "content-transfer-encoding")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    // multipart/* 容器递归处理
    if mime_type.starts_with("multipart/") {
        let Some(boundary) = ct.get("boundary").filter(|b| !b.is_empty()) else {
            ctx.warnings.push(String::from(
                "multipart 邮件缺少 boundary，已按纯文本处理。",
            ));
            return decode_text_part(body_bytes, &transfer_enc, ct.get("charset"), false, ctx);
        };

        let parts = split_multipart_body(body_bytes, boundary);
        if parts.is_empty() {
            return Ok(Vec::new());
        }

        if mime_type == "multipart/alternative" {
            let mut plain_blocks: Option<Vec<Block>> = None;
            let mut html_blocks: Option<Vec<Block>> = None;
            let mut fallback_blocks: Vec<Block> = Vec::new();

            for part_bytes in parts {
                let (p_headers_raw, p_body) = split_headers_and_body(part_bytes);
                let p_headers = parse_headers(p_headers_raw);
                let p_ct = get_header(&p_headers, "content-type")
                    .map(parse_header_params)
                    .unwrap_or_else(|| ParsedParams {
                        essence: String::from("text/plain"),
                        params: Vec::new(),
                    });
                let p_mime = p_ct.essence.as_str();
                if p_mime == "text/plain" {
                    let blocks = parse_mime_entity(&p_headers, p_body, depth + 1, ctx)?;
                    if !blocks.is_empty() && plain_blocks.is_none() {
                        plain_blocks = Some(blocks);
                    }
                } else if p_mime == "text/html" {
                    let blocks = parse_mime_entity(&p_headers, p_body, depth + 1, ctx)?;
                    if !blocks.is_empty() && html_blocks.is_none() {
                        html_blocks = Some(blocks);
                    }
                } else {
                    fallback_blocks.extend(parse_mime_entity(&p_headers, p_body, depth + 1, ctx)?);
                }
            }

            if let Some(blocks) = plain_blocks {
                return Ok(blocks);
            }
            if let Some(blocks) = html_blocks {
                return Ok(blocks);
            }
            return Ok(fallback_blocks);
        }

        let mut combined = Vec::new();
        for part_bytes in parts {
            let (p_headers_raw, p_body) = split_headers_and_body(part_bytes);
            let p_headers = parse_headers(p_headers_raw);
            combined.extend(parse_mime_entity(&p_headers, p_body, depth + 1, ctx)?);
        }
        return Ok(combined);
    }

    let filename = cd
        .as_ref()
        .and_then(|p| p.get("filename"))
        .or_else(|| ct.get("name"))
        .map(decode_attachment_filename)
        .filter(|s| !s.is_empty());
    let is_attachment_disp = cd
        .as_ref()
        .is_some_and(|p| p.essence.eq_ignore_ascii_case("attachment"));
    let is_text_body = matches!(mime_type, "text/plain" | "text/html");

    if is_attachment_disp || (!is_text_body && (filename.is_some() || !mime_type.is_empty())) {
        let size_bytes = estimate_decoded_size(body_bytes, &transfer_enc);
        let fallback_name = match mime_type {
            "application/octet-stream" => "unnamed-attachment",
            _ => "unnamed",
        };
        ctx.attachments.push(AttachmentInfo {
            filename: filename.unwrap_or_else(|| String::from(fallback_name)),
            mime_type: mime_type.to_string(),
            size_bytes,
        });
        return Ok(Vec::new());
    }

    if mime_type == "text/html" {
        return decode_text_part(body_bytes, &transfer_enc, ct.get("charset"), true, ctx);
    }

    decode_text_part(body_bytes, &transfer_enc, ct.get("charset"), false, ctx)
}

fn decode_text_part(
    body_bytes: &[u8],
    transfer_enc: &str,
    charset: Option<&str>,
    is_html: bool,
    ctx: &mut EmlContext<'_>,
) -> Result<Vec<Block>, CoreError> {
    let decoded = decode_transfer_encoding(body_bytes, transfer_enc, ctx.limits)?;
    ctx.decoded_bytes = ctx.decoded_bytes.saturating_add(decoded.len());
    if ctx.decoded_bytes > ctx.limits.max_input_bytes {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "EML 解码后正文体积超过安全上限（{} 字节）。",
            ctx.limits.max_input_bytes
        )));
    }

    let text = decode_with_charset(&decoded, charset, ctx.warnings)?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }

    if is_html {
        convert_html_to_blocks(&text)
    } else {
        Ok(markdown_to_blocks(&text))
    }
}

fn split_headers_and_body(bytes: &[u8]) -> (&[u8], &[u8]) {
    if bytes.starts_with(b"\r\n") {
        return (&[], &bytes[2..]);
    }
    if bytes.starts_with(b"\n") {
        return (&[], &bytes[1..]);
    }

    let mut i = 0usize;
    while i < bytes.len() {
        if i + 4 <= bytes.len() && &bytes[i..i + 4] == b"\r\n\r\n" {
            return (&bytes[..i], &bytes[i + 4..]);
        }
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"\n\n" {
            return (&bytes[..i], &bytes[i + 2..]);
        }
        i += 1;
    }

    // 未出现空行：若首行看起来像有效头部则整体视为头部，否则整体视为纯正文。
    if looks_like_header_line(bytes) {
        (bytes, &[])
    } else {
        (&[], bytes)
    }
}

fn looks_like_header_line(bytes: &[u8]) -> bool {
    let line_end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let line = bytes[..line_end]
        .strip_suffix(b"\r")
        .unwrap_or(&bytes[..line_end]);
    let Some(colon) = line.iter().position(|&b| b == b':') else {
        return false;
    };
    colon > 0
        && line[..colon]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_headers(header_bytes: &[u8]) -> Vec<RawHeader> {
    let mut headers: Vec<RawHeader> = Vec::new();
    let raw = String::from_utf8_lossy(header_bytes);

    for raw_line in raw.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some(last) = headers.last_mut()
        {
            let cont = line.trim();
            if !cont.is_empty() {
                if !last.value.is_empty() {
                    last.value.push(' ');
                }
                last.value.push_str(cont);
            }
            continue;
        }

        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let name_trimmed = name.trim();
        if name_trimmed.is_empty()
            || !name_trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            continue;
        }
        headers.push(RawHeader {
            name_lower: name_trimmed.to_ascii_lowercase(),
            value: val.trim().to_string(),
        });
    }

    headers
}

fn get_header<'a>(headers: &'a [RawHeader], target_lower: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|h| h.name_lower == target_lower)
        .map(|h| h.value.as_str())
}

fn parse_header_params(raw: &str) -> ParsedParams {
    let segments = split_semicolon_outside_quotes(raw);
    let essence = segments
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let mut params = Vec::new();

    for seg in segments.iter().skip(1) {
        let Some((k, v)) = seg.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote_header_value(v.trim());
        if !key.is_empty() {
            params.push((key, val));
        }
    }

    // 轻量支持 RFC 2231 filename*=UTF-8''... 作为 filename 的回退。
    if !params.iter().any(|(k, _)| k == "filename")
        && let Some((_, star_val)) = params.iter().find(|(k, _)| k == "filename*")
        && let Some(decoded) = decode_rfc2231_value(star_val)
    {
        params.push((String::from("filename"), decoded));
    }

    ParsedParams { essence, params }
}

fn split_semicolon_outside_quotes(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes && b == b'\\' {
            escaped = true;
            continue;
        }
        if b == b'"' {
            in_quotes = !in_quotes;
        } else if b == b';' && !in_quotes {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

fn unquote_header_value(v: &str) -> String {
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        v.to_string()
    }
}

fn decode_attachment_filename(raw: &str) -> String {
    let decoded = decode_rfc2047(raw);
    sanitize_source_name(&decoded)
}

fn decode_rfc2231_value(raw: &str) -> Option<String> {
    let mut parts = raw.splitn(3, '\'');
    let charset = parts.next()?.trim();
    let _lang = parts.next()?;
    let encoded = parts.next()?;
    let raw_bytes = percent_decode_bytes(encoded);
    if !charset.is_empty()
        && let Some(enc) = encoding_rs::Encoding::for_label(charset.as_bytes())
    {
        let (text, _, _) = enc.decode(&raw_bytes);
        return Some(text.into_owned());
    }
    Some(String::from_utf8_lossy(&raw_bytes).into_owned())
}

fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(val) = decode_hex_pair(bytes[i + 1], bytes[i + 2])
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn split_multipart_body<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delim = format!("--{boundary}");
    let delim_bytes = delim.as_bytes();
    let mut parts = Vec::new();
    let mut line_start = 0usize;
    let mut part_start: Option<usize> = None;

    while line_start <= body.len() {
        let line_end = body[line_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(body.len(), |off| line_start + off);
        let next_start = if line_end < body.len() {
            line_end + 1
        } else {
            body.len() + 1
        };

        let line = body[line_start..line_end]
            .strip_suffix(b"\r")
            .unwrap_or(&body[line_start..line_end]);
        let trimmed = trim_trailing_ascii_ws(line);

        if let Some(rest) = trimmed.strip_prefix(delim_bytes) {
            if let Some(start) = part_start {
                let mut end = line_start;
                if end > start && body[end - 1] == b'\n' {
                    end -= 1;
                    if end > start && body[end - 1] == b'\r' {
                        end -= 1;
                    }
                }
                if end > start {
                    parts.push(&body[start..end]);
                }
            }
            if rest == b"--" {
                break;
            }
            if rest.is_empty() {
                part_start = Some(next_start.min(body.len()));
            }
        }

        if next_start > body.len() {
            break;
        }
        line_start = next_start;
    }

    parts
}

fn trim_trailing_ascii_ws(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    &bytes[..end]
}

fn estimate_decoded_size(body_bytes: &[u8], transfer_enc: &str) -> usize {
    match transfer_enc {
        "base64" => {
            let valid = body_bytes
                .iter()
                .filter(|b| !b.is_ascii_whitespace() && **b != b'=')
                .count();
            (valid * 3) / 4
        }
        "quoted-printable" => decode_quoted_printable(body_bytes, false, usize::MAX).len(),
        _ => body_bytes.len(),
    }
}

fn decode_transfer_encoding(
    body_bytes: &[u8],
    transfer_enc: &str,
    limits: &Limits,
) -> Result<Vec<u8>, CoreError> {
    let max_bytes = limits.max_input_bytes;
    match transfer_enc {
        "base64" => {
            let out = decode_base64(body_bytes, max_bytes)?;
            Ok(out)
        }
        "quoted-printable" => Ok(decode_quoted_printable(body_bytes, false, max_bytes)),
        _ => Ok(body_bytes.to_vec()),
    }
}

fn decode_with_charset(
    bytes: &[u8],
    charset: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<String, CoreError> {
    if let Some(label) = charset.map(str::trim).filter(|s| !s.is_empty())
        && let Some(encoding) = encoding_rs::Encoding::for_label(label.as_bytes())
    {
        if encoding == encoding_rs::UTF_8 {
            let clean = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            let (text, _, had_errors) = encoding.decode(clean);
            if had_errors {
                warnings.push(String::from("邮件正文 UTF-8 解码存在异常字节，已替换。"));
            }
            return Ok(text.into_owned());
        }
        let (text, _, had_errors) = encoding.decode(bytes);
        if had_errors {
            warnings.push(format!(
                "邮件正文编码（{}）解码存在异常字节，已替换。",
                encoding.name()
            ));
        }
        return Ok(text.into_owned());
    }

    decode_text_bytes(bytes, warnings)
}

/// 解码 RFC 2047 编码词（`=?charset?B?...?=` 与 `=?charset?Q?...?=`），并合并相邻编码词间的纯空白。
fn decode_rfc2047(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut pending_ws: Option<&str> = None;
    let mut prev_was_encoded = false;

    while cursor < input.len() {
        let rest = &input[cursor..];
        if let Some((decoded, consumed)) = parse_encoded_word(rest) {
            if !prev_was_encoded && let Some(ws) = pending_ws.take() {
                out.push_str(ws);
            } else {
                pending_ws = None;
            }
            out.push_str(&decoded);
            cursor += consumed;
            prev_was_encoded = true;
            continue;
        }

        let ch = rest.chars().next().expect("non-empty rest");
        let ch_len = ch.len_utf8();
        if prev_was_encoded && ch.is_ascii_whitespace() {
            let ws_end = rest
                .find(|c: char| !c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            pending_ws = Some(&rest[..ws_end]);
            cursor += ws_end;
            continue;
        }

        if let Some(ws) = pending_ws.take() {
            out.push_str(ws);
        }
        out.push(ch);
        cursor += ch_len;
        prev_was_encoded = false;
    }

    if let Some(ws) = pending_ws {
        out.push_str(ws);
    }
    out
}

fn parse_encoded_word(s: &str) -> Option<(String, usize)> {
    let after_open = s.strip_prefix("=?")?;
    let q1 = after_open.find('?')?;
    let charset = &after_open[..q1];
    if charset.is_empty() || charset.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }

    let after_q1 = &after_open[q1 + 1..];
    let q2 = after_q1.find('?')?;
    let enc = &after_q1[..q2];
    if !(enc.eq_ignore_ascii_case("b") || enc.eq_ignore_ascii_case("q")) {
        return None;
    }

    let after_q2 = &after_q1[q2 + 1..];
    let end_idx = after_q2.find("?=")?;
    let payload = &after_q2[..end_idx];
    if payload.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }

    let decoded_bytes = if enc.eq_ignore_ascii_case("b") {
        decode_base64(payload.as_bytes(), 64 * 1024).ok()?
    } else {
        decode_quoted_printable(payload.as_bytes(), true, 64 * 1024)
    };

    let text = if let Some(encoding) = encoding_rs::Encoding::for_label(charset.as_bytes()) {
        let (cow, _, _) = encoding.decode(&decoded_bytes);
        cow.into_owned()
    } else {
        String::from_utf8_lossy(&decoded_bytes).into_owned()
    };

    let consumed = 2 + q1 + 1 + q2 + 1 + end_idx + 2;
    Some((text, consumed))
}

fn decode_base64(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, CoreError> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = [0u8; 4];
    let mut len = 0usize;

    for &b in input {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let Some(val) = base64_val(b) else {
            continue;
        };
        buf[len] = val;
        len += 1;
        if len == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            out.push((buf[1] << 4) | (buf[2] >> 2));
            out.push((buf[2] << 6) | buf[3]);
            if out.len() > max_bytes {
                return Err(CoreError::SecurityLimitExceeded(format!(
                    "EML base64 解码体积超过安全上限（{max_bytes} 字节）。"
                )));
            }
            len = 0;
        }
    }

    if len >= 2 {
        out.push((buf[0] << 2) | (buf[1] >> 4));
    }
    if len == 3 {
        out.push((buf[1] << 4) | (buf[2] >> 2));
    }
    if out.len() > max_bytes {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "EML base64 解码体积超过安全上限（{max_bytes} 字节）。"
        )));
    }
    Ok(out)
}

fn base64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_quoted_printable(input: &[u8], q_encoding: bool, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;

    while i < input.len() && out.len() < max_bytes {
        let b = input[i];
        if q_encoding && b == b'_' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if b == b'=' {
            if i + 2 < input.len() && input[i + 1] == b'\r' && input[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < input.len() && input[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < input.len()
                && let Some(val) = decode_hex_pair(input[i + 1], input[i + 2])
            {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }

    out
}

fn decode_hex_pair(hi: u8, lo: u8) -> Option<u8> {
    let h = hex_val(hi)?;
    let l = hex_val(lo)?;
    Some((h << 4) | l)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn format_size_bytes(size: usize) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MiB", size as f64 / (1024.0 * 1024.0))
    } else if size >= 1024 {
        format!("{:.1} KiB", size as f64 / 1024.0)
    } else {
        format!("{size} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_eml_with_rfc2047_and_attachments() {
        let raw = concat!(
            "From: =?UTF-8?B?5byg5LiJ?= <sender@example.com>\r\n",
            "To: receiver@example.com\r\n",
            "Subject: =?UTF-8?Q?Markbrew_=E6=B5=8B=E8=AF=95?= \r\n",
            " =?UTF-8?B?6YKu5Lu2?=\r\n",
            "Date: Sun, 27 Dec 2026 10:00:00 +0800\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"mix\"\r\n",
            "\r\n",
            "--mix\r\n",
            "Content-Type: multipart/alternative; boundary=\"alt\"\r\n",
            "\r\n",
            "--alt\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "\r\n",
            "=E4=BD=A0=E5=A5=BD=EF=BC=8C=E8=BF=99=E6=98=AF=\r\n",
            "=E7=BA=AF=E6=96=87=E6=9C=AC=E6=AD=A3=E6=96=87=E3=80=82\r\n",
            "--alt\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>HTML fallback should be skipped</p>\r\n",
            "--alt--\r\n",
            "--mix\r\n",
            "Content-Type: application/pdf; name=\"report.pdf\"\r\n",
            "Content-Disposition: attachment; filename=\"report.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "\r\n",
            "JVBERi0xLjcK\r\n",
            "--mix--\r\n"
        );

        let doc = EmlParser
            .parse(raw.as_bytes(), "sample.eml", &Limits::default())
            .expect("eml parses");
        assert_eq!(doc.meta.format, FormatKind::Eml);
        assert_eq!(doc.meta.title.as_deref(), Some("Markbrew 测试邮件"));
        assert_eq!(
            doc.meta.author.as_deref(),
            Some("张三 <sender@example.com>")
        );
        assert_eq!(
            doc.meta.created_at.as_deref(),
            Some("Sun, 27 Dec 2026 10:00:00 +0800")
        );

        let rendered = format!("{:?}", doc.blocks);
        assert!(
            rendered.contains("你好，这是纯文本正文。"),
            "blocks: {rendered}"
        );
        assert!(!rendered.contains("HTML fallback should be skipped"));
        assert!(rendered.contains("Attachments"));
        assert!(rendered.contains("report.pdf (application/pdf, 9 B)"));
    }

    #[test]
    fn falls_back_to_html_when_no_plain_part() {
        let raw = concat!(
            "From: dev@example.com\r\n",
            "Subject: HTML Only\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<h2>Hello</h2><p>From <strong>HTML</strong> body.</p>\r\n"
        );
        let doc = EmlParser
            .parse(raw.as_bytes(), "html.eml", &Limits::default())
            .expect("html eml parses");
        let rendered = format!("{:?}", doc.blocks);
        assert!(rendered.contains("Hello"));
        assert!(rendered.contains("From **HTML** body."));
    }
}

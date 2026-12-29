use std::collections::HashSet;

use crate::ir::{Block, Document, PipelineReport, RedactionFinding, RedactionReport};
use crate::text::extract_template_vars;
use crate::traits::TransformPass;

/// 6 类零正则单遍 O(N) 离线隐私与凭证脱敏 Pass（含代码块，避免代码样例泄漏密钥）。
#[derive(Debug, Default, Clone, Copy)]
pub struct RedactPass;

#[derive(Default)]
struct RedactCounts {
    api_key: usize,
    jwt: usize,
    email: usize,
    phone: usize,
    id_card: usize,
    private_ip: usize,
}

impl RedactCounts {
    fn to_findings(&self) -> (Vec<RedactionFinding>, usize) {
        let specs = [
            ("api_key", "API Key / 令牌", self.api_key),
            ("jwt", "JWT 凭证", self.jwt),
            ("phone", "手机号", self.phone),
            ("email", "电子邮箱", self.email),
            ("id_card", "身份证号", self.id_card),
            ("private_ip", "内网 IP", self.private_ip),
        ];
        let mut findings = Vec::new();
        let mut total = 0usize;
        for (kind, label, count) in specs {
            if count > 0 {
                total += count;
                findings.push(RedactionFinding {
                    kind: kind.to_string(),
                    label: label.to_string(),
                    count,
                });
            }
        }
        (findings, total)
    }
}

impl TransformPass for RedactPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport) {
        let mut counts = RedactCounts::default();
        let mut seen_vars = HashSet::new();
        let mut template_vars = Vec::new();

        let mut scan_str = |text: &mut String| {
            for var in extract_template_vars(text) {
                if seen_vars.insert(var.clone()) {
                    template_vars.push(var);
                }
            }
            let redacted = redact_into_counts(text, &mut counts);
            *text = redacted;
        };

        for block in &mut doc.blocks {
            match block {
                Block::Heading { text, .. }
                | Block::Paragraph(text)
                | Block::Quote(text)
                | Block::CodeBlock { code: text, .. } => {
                    scan_str(text);
                }
                Block::List { items, .. } => {
                    for item in items {
                        scan_str(item);
                    }
                }
                Block::Table { headers, rows } => {
                    for cell in headers {
                        scan_str(cell);
                    }
                    for row in rows {
                        for cell in row {
                            scan_str(cell);
                        }
                    }
                }
                Block::SectionBreak { label: Some(text) } => scan_str(text),
                Block::SectionBreak { label: None } | Block::ThematicBreak => {}
            }
        }

        let (findings, total_redactions) = counts.to_findings();
        report.redaction = Some(RedactionReport {
            findings,
            total_redactions,
            template_vars,
        });
    }
}

/// 纯函数单遍线性脱敏入口（零正则回溯风险）。
#[must_use]
pub fn redact_sensitive_data(input: &str) -> (String, RedactionReport) {
    let mut counts = RedactCounts::default();
    let redacted = redact_into_counts(input, &mut counts);
    let (findings, total_redactions) = counts.to_findings();
    let template_vars = extract_template_vars(input);
    (
        redacted,
        RedactionReport {
            findings,
            total_redactions,
            template_vars,
        },
    )
}

fn redact_into_counts(input: &str, counts: &mut RedactCounts) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        // 1. Bearer Token（保留 Bearer 前缀，仅打码凭证体）
        if let Some(end) = match_bearer_token(input, i) {
            out.push_str("Bearer [REDACTED:TOKEN]");
            counts.api_key += 1;
            i = end;
            continue;
        }

        // 2. JWT (eyJ...eyJ...sig)
        if let Some(end) = match_jwt(input, i) {
            out.push_str("[REDACTED:JWT]");
            counts.jwt += 1;
            i = end;
            continue;
        }

        // 3. 常见云服务与大模型 API Key 前缀
        if let Some(end) = match_known_api_key(input, i) {
            out.push_str("[REDACTED:API_KEY]");
            counts.api_key += 1;
            i = end;
            continue;
        }

        // 4. 电子邮箱
        if let Some(end) = match_email(input, i) {
            out.push_str("[REDACTED:EMAIL]");
            counts.email += 1;
            i = end;
            continue;
        }

        // 5. 中国大陆 18 位身份证号（先于手机号检查避免被截断）
        if let Some(end) = match_cn_id_card(bytes, i) {
            out.push_str("[REDACTED:ID_CARD]");
            counts.id_card += 1;
            i = end;
            continue;
        }

        // 6. 中国大陆 11 位手机号
        if let Some(end) = match_cn_phone(bytes, i) {
            out.push_str("[REDACTED:PHONE]");
            counts.phone += 1;
            i = end;
            continue;
        }

        // 7. 内网 IPv4 (10.x / 172.16-31.x / 192.168.x)
        if let Some(end) = match_private_ipv4(bytes, i) {
            out.push_str("[REDACTED:PRIVATE_IP]");
            counts.private_ip += 1;
            i = end;
            continue;
        }

        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn is_token_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_')
}

fn ends_with_critic_open(bytes: &[u8]) -> bool {
    bytes.ends_with(b"{++") || bytes.ends_with(b"{--")
}

fn starts_with_critic_close(bytes: &[u8]) -> bool {
    bytes.starts_with(b"++}") || bytes.starts_with(b"--}")
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

fn match_bearer_token(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if !is_token_boundary_before(bytes, start) {
        return None;
    }
    if start + 7 >= bytes.len() || !bytes[start..start + 7].eq_ignore_ascii_case(b"bearer ") {
        return None;
    }
    let mut pos = start + 7;
    while pos < bytes.len() && bytes[pos] == b' ' {
        pos += 1;
    }
    let tok_start = pos;
    while pos < bytes.len() && !starts_with_critic_close(&bytes[pos..]) && is_token_char(bytes[pos])
    {
        pos += 1;
    }
    if pos - tok_start >= 16 {
        Some(pos)
    } else {
        None
    }
}

fn match_jwt(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if !is_token_boundary_before(bytes, start) || !bytes[start..].starts_with(b"eyJ") {
        return None;
    }
    let is_b64 = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    let mut pos = start;
    let mut dots = 0usize;
    let mut part_len = 0usize;

    while pos < bytes.len() && !starts_with_critic_close(&bytes[pos..]) {
        let b = bytes[pos];
        if is_b64(b) {
            part_len += 1;
            pos += 1;
        } else if b == b'.' && dots < 2 && part_len >= 8 {
            dots += 1;
            part_len = 0;
            pos += 1;
        } else {
            break;
        }
    }

    if dots == 2 && part_len >= 8 {
        Some(pos)
    } else {
        None
    }
}

fn match_known_api_key(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if !is_token_boundary_before(bytes, start) {
        return None;
    }

    let prefixes: &[(&str, usize)] = &[
        ("sk-proj-", 20),
        ("sk-ant-", 20),
        ("sk-", 18),
        ("github_pat_", 20),
        ("ghp_", 20),
        ("gho_", 20),
        ("ghu_", 20),
        ("ghs_", 20),
        ("ghr_", 20),
        ("AIza", 20),
        ("AKIA", 16),
        ("LTAI", 16),
    ];

    for &(prefix, min_rest) in prefixes {
        if bytes[start..].starts_with(prefix.as_bytes()) {
            let mut pos = start + prefix.len();
            while pos < bytes.len()
                && !starts_with_critic_close(&bytes[pos..])
                && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_' || bytes[pos] == b'-')
            {
                pos += 1;
            }
            if pos - (start + prefix.len()) >= min_rest {
                return Some(pos);
            }
        }
    }
    None
}

fn match_email(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if start > 0
        && !ends_with_critic_open(&bytes[..start])
        && (bytes[start - 1].is_ascii_alphanumeric()
            || matches!(bytes[start - 1], b'.' | b'_' | b'+' | b'-' | b'@'))
    {
        return None;
    }
    if !bytes[start].is_ascii_alphanumeric() {
        return None;
    }

    let mut pos = start;
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'.' | b'_' | b'+' | b'-'))
    {
        pos += 1;
    }
    let local_len = pos - start;
    if local_len == 0 || local_len > 64 || pos >= bytes.len() || bytes[pos] != b'@' {
        return None;
    }
    pos += 1;

    let domain_start = pos;
    while pos < bytes.len()
        && !starts_with_critic_close(&bytes[pos..])
        && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'.' || bytes[pos] == b'-')
    {
        pos += 1;
    }
    while pos > domain_start && bytes[pos - 1] == b'.' {
        pos -= 1;
    }

    let last_dot_rel = bytes[domain_start..pos].iter().rposition(|&b| b == b'.')?;
    let last_dot = domain_start + last_dot_rel;
    let domain_len = pos - domain_start;
    let tld_len = pos.saturating_sub(last_dot + 1);
    if !(4..=253).contains(&domain_len) || !(2..=12).contains(&tld_len) {
        return None;
    }
    if bytes[domain_start] == b'.' || bytes[domain_start] == b'-' {
        return None;
    }
    if !bytes[last_dot + 1..pos].iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    Some(pos)
}

fn match_cn_id_card(bytes: &[u8], start: usize) -> Option<usize> {
    if start + 18 > bytes.len() {
        return None;
    }
    if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
        return None;
    }
    if start + 18 < bytes.len() && bytes[start + 18].is_ascii_alphanumeric() {
        return None;
    }
    let slice = &bytes[start..start + 18];
    if slice[0] == b'0' || !slice[..17].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let last = slice[17];
    if !(last.is_ascii_digit() || last == b'X' || last == b'x') {
        return None;
    }
    let year_prefix = &slice[6..8];
    if year_prefix != b"19" && year_prefix != b"20" {
        return None;
    }
    let month = (slice[10] - b'0') * 10 + (slice[11] - b'0');
    let day = (slice[12] - b'0') * 10 + (slice[13] - b'0');
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(start + 18)
}

fn match_cn_phone(bytes: &[u8], start: usize) -> Option<usize> {
    if start + 11 > bytes.len() {
        return None;
    }
    if start > 0 && bytes[start - 1].is_ascii_digit() {
        return None;
    }
    if start + 11 < bytes.len() && bytes[start + 11].is_ascii_digit() {
        return None;
    }
    let slice = &bytes[start..start + 11];
    if slice[0] != b'1' || !(b'3'..=b'9').contains(&slice[1]) {
        return None;
    }
    if !slice[2..].iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(start + 11)
}

fn match_private_ipv4(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
        return None;
    }
    if !bytes[start].is_ascii_digit() {
        return None;
    }

    let mut pos = start;
    let mut octets = [0u16; 4];
    for (idx, slot) in octets.iter_mut().enumerate() {
        let oct_start = pos;
        let mut val = 0u16;
        let mut digits = 0usize;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() && digits < 3 {
            val = val * 10 + u16::from(bytes[pos] - b'0');
            pos += 1;
            digits += 1;
        }
        if digits == 0 || val > 255 {
            return None;
        }
        if digits > 1 && bytes[oct_start] == b'0' {
            return None;
        }
        *slot = val;
        if idx < 3 {
            if pos >= bytes.len() || bytes[pos] != b'.' {
                return None;
            }
            pos += 1;
        }
    }

    if pos < bytes.len() && (bytes[pos].is_ascii_digit() || bytes[pos] == b'.') {
        return None;
    }

    let is_private = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);

    if is_private { Some(pos) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_all_six_sensitive_categories() {
        let sample = "auth=Bearer abcdefghijklmnopqrst key=sk-1234567890abcdefghij \
            jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.signature123456 \
            mail=dev@example.com phone=13800138000 ip=192.168.1.25 id=11010519900307123X {{env}}";
        let (redacted, report) = redact_sensitive_data(sample);
        assert_eq!(report.total_redactions, 7);
        assert!(redacted.contains("Bearer [REDACTED:TOKEN]"));
        assert!(redacted.contains("[REDACTED:API_KEY]"));
        assert!(redacted.contains("[REDACTED:JWT]"));
        assert!(redacted.contains("[REDACTED:EMAIL]"));
        assert!(redacted.contains("[REDACTED:PHONE]"));
        assert!(redacted.contains("[REDACTED:PRIVATE_IP]"));
        assert!(redacted.contains("[REDACTED:ID_CARD]"));
        assert_eq!(report.template_vars, vec!["env"]);
    }

    #[test]
    fn redacts_email_followed_by_trailing_period() {
        let (redacted, report) = redact_sensitive_data("联系 dev@example.com. 谢谢");
        assert_eq!(report.total_redactions, 1);
        assert_eq!(redacted, "联系 [REDACTED:EMAIL]. 谢谢");
    }

    #[test]
    fn redacts_email_and_api_key_inside_critic_markup_delimiters() {
        let input =
            "修订{++ops@example.com++}与{--old@example.org--}以及{--sk-test1234567890abcdefghij--}";
        let (redacted, report) = redact_sensitive_data(input);
        assert_eq!(
            redacted,
            "修订{++[REDACTED:EMAIL]++}与{--[REDACTED:EMAIL]--}以及{--[REDACTED:API_KEY]--}"
        );
        assert_eq!(report.total_redactions, 3);
    }
}

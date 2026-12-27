use std::collections::HashSet;

use sha2::{Digest, Sha256};

use crate::error::CoreError;

/// 判断字符是否属于常见 CJK 汉字区（统一消除跨模块重复定义）。
#[must_use]
pub fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF
    )
}

/// 判断字符是否属于常见中文右侧闭合标点。
#[must_use]
pub fn is_cjk_closer(c: char) -> bool {
    matches!(c, '」' | '』' | '”' | '’' | '》' | '）' | '】')
}

/// 判断字符是否属于 ASCII 字母或数字。
#[must_use]
pub fn is_ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// 统计文本中 CJK 汉字数量。
#[must_use]
pub fn count_cjk_chars(s: &str) -> usize {
    s.chars().filter(|&c| is_cjk(c)).count()
}

/// 统计英文／数字词数。
#[must_use]
pub fn count_latin_words(s: &str) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || (in_word && matches!(c, '\'' | '-' | '_')) {
            if !in_word {
                count += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    count
}

/// 按每分钟 400 字／词估算阅读分钟数。
#[must_use]
pub fn estimate_read_minutes(cjk_count: usize, latin_word_count: usize) -> usize {
    let total_units = cjk_count + latin_word_count;
    if total_units == 0 {
        0
    } else {
        total_units.div_ceil(400)
    }
}

/// 计算字节切片的 SHA-256 十六进制摘要。
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 清洗来源名称，剥离目录路径前缀并限制最大长度。
#[must_use]
pub fn sanitize_source_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() {
        String::from("untitled")
    } else {
        base.chars().take(120).collect()
    }
}

/// 解码文本字节流：
/// - 优先剥离 UTF-8 BOM 并走零拷贝严格 UTF-8 快速路径；
/// - 拦截包含二进制 NUL 字节的非文本内容；
/// - 非 UTF-8 字节使用 `chardetng` + `encoding_rs` 自动识别并转码（支持 GBK / GB18030 / Big5 等），写入非致命告警。
pub fn decode_text_bytes(bytes: &[u8], warnings: &mut Vec<String>) -> Result<String, CoreError> {
    let clean_bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(clean_bytes) {
        if clean_bytes.contains(&0) {
            return Err(CoreError::BinaryContentInText);
        }
        return Ok(text.to_string());
    }
    if bytes.contains(&0) {
        return Err(CoreError::BinaryContentInText);
    }

    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Deny);
    let (decoded, _, had_errors) = encoding.decode(bytes);
    if had_errors {
        warnings.push(format!(
            "检测到非 UTF-8 编码（{}），已自动转码并替换少量异常字符。",
            encoding.name()
        ));
    } else {
        warnings.push(format!(
            "检测到非 UTF-8 编码（{}），已自动转码为 UTF-8。",
            encoding.name()
        ));
    }
    Ok(decoded.into_owned())
}

/// 单遍线性提取 `{{template_var}}` 模板变量（按首次出现去重）。
#[must_use]
pub fn extract_template_vars(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut seen = HashSet::new();
    let mut vars = Vec::new();
    let mut i = 0usize;

    while i + 3 < len {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i + 2;
            let mut end = start;
            let mut found = false;
            while end + 1 < len && end - start <= 64 {
                if bytes[end] == b'\n' {
                    break;
                }
                if bytes[end] == b'}' && bytes[end + 1] == b'}' {
                    found = true;
                    break;
                }
                end += 1;
            }
            if found {
                let var_name = input[start..end].trim();
                if !var_name.is_empty() && seen.insert(var_name.to_string()) {
                    vars.push(var_name.to_string());
                }
                i = end + 2;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        i += ch.len_utf8();
    }

    vars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cjk_and_extracts_template_vars() {
        assert!(is_cjk('中'));
        assert!(!is_cjk('A'));
        assert_eq!(count_cjk_chars("你好 Rust 2026"), 2);
        assert_eq!(count_latin_words("你好 Rust 2026"), 2);
        assert_eq!(
            extract_template_vars("Hello {{name}}, check {{ item }} and {{name}}"),
            vec!["name", "item"]
        );
    }

    #[test]
    fn rejects_nul_bytes_and_strips_utf8_bom() {
        let mut warnings = Vec::new();
        assert!(matches!(
            decode_text_bytes(b"abc\x00def", &mut warnings),
            Err(CoreError::BinaryContentInText)
        ));
        let decoded = decode_text_bytes(b"\xEF\xBB\xBFhello", &mut warnings).expect("valid utf8");
        assert_eq!(decoded, "hello");
        assert!(warnings.is_empty());
    }

    #[test]
    fn decodes_gbk_and_big5_chinese_text_without_garbling() {
        let gbk_sample = "你好，这是一份中文测试报表。列一,列二,数值\n项目A,华东区,1280";
        let (gbk_bytes, _, had_err) = encoding_rs::GBK.encode(gbk_sample);
        assert!(!had_err);
        let mut warnings = Vec::new();
        let decoded = decode_text_bytes(&gbk_bytes, &mut warnings).expect("decode gbk");
        assert_eq!(decoded, gbk_sample);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("GBK"));

        let big5_sample = "繁體中文測試報表，歡迎使用開源工具。";
        let (big5_bytes, _, had_err) = encoding_rs::BIG5.encode(big5_sample);
        assert!(!had_err);
        let mut warnings_b5 = Vec::new();
        let decoded_b5 = decode_text_bytes(&big5_bytes, &mut warnings_b5).expect("decode big5");
        assert_eq!(decoded_b5, big5_sample);
        assert_eq!(warnings_b5.len(), 1);
        assert!(warnings_b5[0].contains("Big5"));
    }
}

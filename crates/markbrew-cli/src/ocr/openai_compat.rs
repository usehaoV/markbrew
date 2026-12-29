use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use markbrew_core::{CoreError, OcrPageRequest, OcrProvider};
use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// 单次 HTTP 请求默认超时（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
/// 单页 OCR 响应体安全上限（1 MiB）。
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
/// 内置默认强约束 OCR 提示词（可用 `--ocr-prompt` 覆写）。
pub const DEFAULT_OCR_PROMPT: &str = "请将图像中的全部可见文字忠实转录为纯净 Markdown：\n\
1. 严禁编造、补充或总结图像中不存在的内容；\n\
2. 保留原有标题层级、段落与列表结构；\n\
3. 表格使用标准 Markdown 表格语法；\n\
4. 数学公式使用 LaTeX（行内 `$...$`，块级 `$$...$$`）；\n\
5. 仅输出转录后的 Markdown 正文，不要附加解释或外层代码块围栏。";

/// OpenAI-compatible 视觉 / VLM 适配器配置。
#[derive(Debug, Clone)]
pub(crate) struct OpenAiCompatConfig {
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) api_key: Option<String>,
    pub(crate) prompt: Option<String>,
    pub(crate) timeout: Duration,
    pub(crate) max_response_bytes: u64,
}

impl Default for OpenAiCompatConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            api_key: None,
            prompt: None,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

/// OpenAI-compatible `/chat/completions` 图像 OCR 适配器。
pub(crate) struct OpenAiCompatProvider {
    endpoint_url: String,
    model: String,
    api_key: Option<String>,
    prompt: String,
    max_response_bytes: u64,
    agent: Agent,
}

impl OpenAiCompatProvider {
    pub(crate) fn new(config: OpenAiCompatConfig) -> Result<Self, CoreError> {
        let model = config.model.trim().to_string();
        if model.is_empty() {
            return Err(CoreError::InvalidOption(String::from(
                "使用 `--ocr-provider openai-compat` 时必须提供非空的 `--ocr-model`。",
            )));
        }
        let endpoint_url = normalize_and_validate_endpoint(&config.base_url)?;
        let prompt = config
            .prompt
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| String::from(DEFAULT_OCR_PROMPT));

        let agent = build_hardened_agent(config.timeout);

        Ok(Self {
            endpoint_url,
            model,
            api_key: config.api_key,
            prompt,
            max_response_bytes: config.max_response_bytes,
            agent,
        })
    }
}

impl OcrProvider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        "openai-compat"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError> {
        let b64 = STANDARD.encode(&request.image.bytes);
        let data_url = format!("data:{};base64,{b64}", request.image.mime_type);
        let payload = json!({
            "model": self.model,
            "temperature": 0.0,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": self.prompt },
                        { "type": "image_url", "image_url": { "url": data_url } }
                    ]
                }
            ]
        });
        let body_str = serde_json::to_string(&payload).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("序列化 OCR 请求体失败：{err}"),
        })?;

        let mut req = self
            .agent
            .post(&self.endpoint_url)
            .content_type("application/json");
        if let Some(ref key) = self.api_key {
            req = req.header("Authorization", &format!("Bearer {key}"));
        }

        let mut response = req.send(&body_str).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!(
                "第 {} 页 OCR 请求失败（endpoint={}，原因：{}）。",
                request.page_number,
                redact_url_query(&self.endpoint_url),
                err
            ),
        })?;

        let raw_body = response
            .body_mut()
            .with_config()
            .limit(self.max_response_bytes)
            .read_to_string()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页 OCR 响应读取失败或超出 {} 字节上限：{err}",
                    request.page_number, self.max_response_bytes
                ),
            })?;

        extract_openai_content(&raw_body, request.page_number)
    }
}

fn extract_openai_content(raw_json: &str, page_number: usize) -> Result<String, CoreError> {
    let parsed: Value = serde_json::from_str(raw_json).map_err(|err| CoreError::ParseError {
        format: "OCR",
        detail: format!("第 {page_number} 页 OCR 响应不是合法 JSON：{err}"),
    })?;

    let content = parsed
        .pointer("/choices/0/message/content")
        .ok_or_else(|| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 OCR 响应缺少 `choices[0].message.content`。"),
        })?;

    match content {
        Value::String(s) => Ok(strip_outer_markdown_fence(s.trim()).to_string()),
        Value::Array(parts) => {
            let mut combined = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(text);
                }
            }
            Ok(strip_outer_markdown_fence(combined.trim()).to_string())
        }
        _ => Err(CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 OCR 响应 `content` 字段类型不支持。"),
        }),
    }
}

/// 若 VLM 忽略指令把整页结果包在单一 ```` ```markdown ... ``` ```` 围栏内，剥离外层围栏。
fn strip_outer_markdown_fence(raw: &str) -> &str {
    let Some(after_open) = raw.strip_prefix("```") else {
        return raw;
    };
    let Some(nl_pos) = after_open.find('\n') else {
        return raw;
    };
    let lang = after_open[..nl_pos].trim().to_ascii_lowercase();
    if !matches!(lang.as_str(), "" | "md" | "markdown") {
        return raw;
    }
    let body = &after_open[nl_pos + 1..];
    let Some(inner) = body.strip_suffix("```") else {
        return raw;
    };
    inner.trim()
}

/// 构造统一加固的 `ureq::Agent`（`rustls` + 系统证书验证 + 禁用重定向 + 全局超时）。
pub(crate) fn build_hardened_agent(timeout: Duration) -> Agent {
    let tls_config = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    Agent::config_builder()
        .timeout_global(Some(timeout))
        // 禁止重定向，防止 Authorization 头随重定向泄露到第三方源
        .max_redirects(0)
        .max_redirects_will_error(true)
        .tls_config(tls_config)
        .build()
        .new_agent()
}

/// 校验 URL 协议与主机边界：仅允许 `https://`，以及 `localhost` / 私有内网的 `http://`。
pub(crate) fn validate_ocr_url(raw_url: &str, flag_name: &str) -> Result<String, CoreError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(CoreError::InvalidOption(format!(
            "`{flag_name}` 不能为空。"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(CoreError::InvalidOption(format!(
            "`{flag_name}` 不能包含空白字符。"
        )));
    }

    let (is_http, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (false, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (true, r)
    } else {
        return Err(CoreError::InvalidOption(format!(
            "`{flag_name}` 必须以 `https://` 或（本地/内网）`http://` 开头。"
        )));
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(CoreError::InvalidOption(format!(
            "`{flag_name}` 缺少有效主机名。"
        )));
    }
    if authority.contains('@') {
        return Err(CoreError::InvalidOption(format!(
            "`{flag_name}` 禁止内嵌用户名或密码，请改用 `--ocr-api-key-env`。"
        )));
    }

    let host = extract_host(authority)?;
    if is_http && !is_local_or_private_host(host) {
        return Err(CoreError::InvalidOption(format!(
            "安全护栏已拒绝公网明文 HTTP 端点 `{host}`；`http://` 仅允许 `localhost` 或私有内网地址，公网端点请改用 `https://`。"
        )));
    }

    Ok(trimmed.to_string())
}

/// 校验并补全 `/chat/completions` 地址；仅允许 `https://`，以及 `localhost` / 私有内网的 `http://`。
pub(crate) fn normalize_and_validate_endpoint(raw_base: &str) -> Result<String, CoreError> {
    if raw_base.trim().is_empty() {
        return Err(CoreError::InvalidOption(String::from(
            "使用 `--ocr-provider openai-compat` 时必须提供 `--ocr-base-url`（如 `http://localhost:11434/v1`）。",
        )));
    }
    let trimmed = validate_ocr_url(raw_base, "--ocr-base-url")?;
    let endpoint = if trimmed.ends_with("/chat/completions") {
        trimmed
    } else {
        format!("{trimmed}/chat/completions")
    };
    Ok(endpoint)
}

fn extract_host(authority: &str) -> Result<&str, CoreError> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let end = after_bracket.find(']').ok_or_else(|| {
            CoreError::InvalidOption(String::from("`--ocr-base-url` IPv6 主机格式无效。"))
        })?;
        Ok(&after_bracket[..end])
    } else {
        Ok(authority.split(':').next().unwrap_or(""))
    }
}

fn is_local_or_private_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        return true;
    }
    match lower.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
        Err(_) => false,
    }
}

pub(crate) fn redact_url_query(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_endpoint_scheme_and_private_hosts() {
        assert_eq!(
            normalize_and_validate_endpoint("http://localhost:11434/v1").expect("localhost"),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            normalize_and_validate_endpoint("http://127.0.0.1:8080/v1/chat/completions")
                .expect("loopback"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert_eq!(
            normalize_and_validate_endpoint("http://192.168.1.20:8000/v1").expect("lan"),
            "http://192.168.1.20:8000/v1/chat/completions"
        );
        assert_eq!(
            normalize_and_validate_endpoint("https://api.example.com/v1/").expect("https"),
            "https://api.example.com/v1/chat/completions"
        );
        assert!(normalize_and_validate_endpoint("http://api.example.com/v1").is_err());
        assert!(normalize_and_validate_endpoint("https://user:pass@api.example.com/v1").is_err());
        assert!(normalize_and_validate_endpoint("ftp://localhost/v1").is_err());
    }

    #[test]
    fn extracts_string_and_array_content_and_strips_outer_fence() {
        let s = r#"{"choices":[{"message":{"content":"```markdown\n# 标题\n正文\n```"}}]}"#;
        assert_eq!(extract_openai_content(s, 1).expect("ok"), "# 标题\n正文");

        let arr = r#"{"choices":[{"message":{"content":[{"type":"text","text":"第一行"},{"type":"text","text":"第二行"}]}}]}"#;
        assert_eq!(
            extract_openai_content(arr, 2).expect("ok"),
            "第一行\n第二行"
        );
    }
}

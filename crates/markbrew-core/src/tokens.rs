use crate::error::CoreError;
use crate::ir::{ModelEstimate, TokenReport};

#[cfg(feature = "tokens")]
use crate::text::{count_cjk_chars, extract_template_vars};
#[cfg(feature = "tokens")]
use tiktoken_rs::{CoreBPE, cl100k_base_singleton, o200k_base_singleton};

/// 支持的 BPE 分词编码。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TokenEncoding {
    #[default]
    O200kBase,
    Cl100kBase,
}

impl TokenEncoding {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::O200kBase => "o200k_base",
            Self::Cl100kBase => "cl100k_base",
        }
    }

    pub fn parse_label(raw: &str) -> Result<Self, CoreError> {
        match raw.trim() {
            "" | "o200k_base" => Ok(Self::O200kBase),
            "cl100k_base" => Ok(Self::Cl100kBase),
            other => Err(CoreError::InvalidOption(format!(
                "不支持的分词编码「{other}」，可选 o200k_base 或 cl100k_base。"
            ))),
        }
    }
}

#[cfg(feature = "tokens")]
const USD_TO_CNY: f64 = 7.25;

#[cfg(feature = "tokens")]
struct ModelSpec {
    name: &'static str,
    context_label: &'static str,
    context_window: usize,
    input_usd_per_1m: f64,
}

#[cfg(feature = "tokens")]
const MODEL_SPECS: &[ModelSpec] = &[
    ModelSpec {
        name: "GPT-4o",
        context_label: "128K",
        context_window: 128_000,
        input_usd_per_1m: 2.50,
    },
    ModelSpec {
        name: "Claude Sonnet",
        context_label: "200K",
        context_window: 200_000,
        input_usd_per_1m: 3.00,
    },
    ModelSpec {
        name: "Gemini Pro",
        context_label: "1M",
        context_window: 1_000_000,
        input_usd_per_1m: 1.25,
    },
    ModelSpec {
        name: "DeepSeek-V3",
        context_label: "64K",
        context_window: 64_000,
        input_usd_per_1m: 0.28,
    },
];

/// 对最终文本执行 BPE 精确分词计量与主流模型上下文／费用估算。
#[cfg(feature = "tokens")]
pub fn meter_tokens(text: &str, encoding: TokenEncoding) -> Result<TokenReport, CoreError> {
    let bpe: &'static CoreBPE = match encoding {
        TokenEncoding::O200kBase => o200k_base_singleton(),
        TokenEncoding::Cl100kBase => cl100k_base_singleton(),
    };

    let char_count = text.chars().count();
    let cjk_count = count_cjk_chars(text);
    let utf8_bytes = text.len();
    let ranks = bpe.encode_ordinary(text);
    let token_count = ranks.len();
    let chars_per_token = if token_count == 0 {
        0.0
    } else {
        ((char_count as f64 / token_count as f64) * 100.0).round() / 100.0
    };

    let model_estimates = MODEL_SPECS
        .iter()
        .map(|spec| {
            let pct = if spec.context_window == 0 {
                0.0
            } else {
                ((token_count as f64 / spec.context_window as f64) * 100.0 * 1000.0).round()
                    / 1000.0
            };
            let usd = (token_count as f64 / 1_000_000.0) * spec.input_usd_per_1m;
            let cny = usd * USD_TO_CNY;
            ModelEstimate {
                name: spec.name.to_string(),
                context_label: spec.context_label.to_string(),
                context_window: spec.context_window,
                context_pct: pct,
                input_usd_per_1m: spec.input_usd_per_1m,
                est_input_usd: (usd * 1_000_000.0).round() / 1_000_000.0,
                est_input_cny: (cny * 1_000_000.0).round() / 1_000_000.0,
            }
        })
        .collect();

    Ok(TokenReport {
        encoding: encoding.as_str().to_string(),
        token_count,
        char_count,
        cjk_count,
        utf8_bytes,
        chars_per_token,
        model_estimates,
        template_vars: extract_template_vars(text),
    })
}

/// 面向切块器的快速 Token 计量：开启 `tokens` 特性时使用精确 BPE，瘦身版使用确定性中英文估算。
#[cfg(feature = "tokens")]
#[must_use]
pub fn count_tokens_for_chunking(text: &str, encoding: TokenEncoding) -> usize {
    if text.is_empty() {
        return 0;
    }
    let bpe: &'static CoreBPE = match encoding {
        TokenEncoding::O200kBase => o200k_base_singleton(),
        TokenEncoding::Cl100kBase => cl100k_base_singleton(),
    };
    bpe.encode_ordinary(text).len()
}

/// 当构建时禁用 `tokens` 特性时的确定性中英文混合 Token 估算（CJK 1 字约 1 token，其余 4 字符约 1 token）。
#[cfg(not(feature = "tokens"))]
#[must_use]
pub fn count_tokens_for_chunking(text: &str, _encoding: TokenEncoding) -> usize {
    if text.is_empty() {
        return 0;
    }
    let cjk = crate::text::count_cjk_chars(text);
    let total = text.chars().count();
    let non_cjk = total.saturating_sub(cjk);
    cjk + non_cjk.div_ceil(4)
}

/// 当构建时禁用 `tokens` feature 时的明确提示。
#[cfg(not(feature = "tokens"))]
pub fn meter_tokens(_text: &str, _encoding: TokenEncoding) -> Result<TokenReport, CoreError> {
    let _ = std::marker::PhantomData::<ModelEstimate>;
    Err(CoreError::InvalidOption(String::from(
        "当前二进制构建未启用 `tokens` 特性，请使用默认构建或开启 `--features tokens` 后重试。",
    )))
}

#[cfg(all(test, feature = "tokens"))]
mod tests {
    use super::*;

    #[test]
    fn meters_mixed_text_with_o200k_and_cl100k() {
        let text = "你好，请帮我用 Rust 审阅 {{file_name}}。";
        let o200k = meter_tokens(text, TokenEncoding::O200kBase).expect("o200k works");
        let cl100k = meter_tokens(text, TokenEncoding::Cl100kBase).expect("cl100k works");
        assert!(o200k.token_count > 0);
        assert!(cl100k.token_count > 0);
        assert_eq!(o200k.cjk_count, 8);
        assert_eq!(o200k.template_vars, vec!["file_name"]);
        assert_eq!(o200k.model_estimates.len(), 4);
    }

    #[test]
    fn rejects_invalid_encoding_label() {
        assert!(TokenEncoding::parse_label("unknown_bpe").is_err());
    }
}

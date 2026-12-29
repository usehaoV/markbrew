pub mod cache;
pub mod openai_compat;

use std::path::PathBuf;

use markbrew_core::{CoreError, OcrDryRunReport, OcrPageRequest, OcrProvider};

use crate::ocr::cache::OcrCache;
use crate::ocr::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};

/// OCR 适配器类型枚举（当前批次先落地 `openai-compat`，后续批次接 `mineru` 与 `cli`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OcrProviderKind {
    OpenAiCompat,
}

impl OcrProviderKind {
    pub(crate) fn parse_label(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai-compat" | "openai" => Ok(Self::OpenAiCompat),
            other => Err(format!(
                "不支持的 `--ocr-provider` 值「{other}」；当前版本支持 `openai-compat`。"
            )),
        }
    }
}

/// 包装任意 `OcrProvider` 并叠加本地按页结果缓存。
pub(crate) struct CachedOcrProvider<P: OcrProvider> {
    inner: P,
    cache: Option<OcrCache>,
}

impl<P: OcrProvider> CachedOcrProvider<P> {
    pub(crate) fn new(inner: P, cache: Option<OcrCache>) -> Self {
        Self { inner, cache }
    }
}

impl<P: OcrProvider> OcrProvider for CachedOcrProvider<P> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError> {
        if let Some(ref cache) = self.cache
            && let Some(hit) = cache.get(
                &request.doc_sha256,
                request.page_number,
                self.inner.name(),
                self.inner.model(),
            )
        {
            return Ok(hit);
        }

        let markdown = self.inner.recognize_page(request)?;

        if let Some(ref cache) = self.cache {
            let _ = cache.put(
                &request.doc_sha256,
                request.page_number,
                self.inner.name(),
                self.inner.model(),
                &markdown,
            );
        }
        Ok(markdown)
    }
}

/// 构造带可选缓存的 `OcrProvider` 实例。
pub(crate) fn build_provider(
    kind: OcrProviderKind,
    base_url: &str,
    model: &str,
    api_key_env: &str,
    prompt_override: Option<&str>,
    cache_dir: Option<&PathBuf>,
    no_cache: bool,
) -> Result<CachedOcrProvider<OpenAiCompatProvider>, CoreError> {
    let api_key = match std::env::var(api_key_env) {
        Ok(val) => {
            let trimmed = val.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        Err(_) => None,
    };

    let inner = match kind {
        OcrProviderKind::OpenAiCompat => OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: base_url.to_string(),
            model: model.to_string(),
            api_key,
            prompt: prompt_override.map(ToString::to_string),
            ..OpenAiCompatConfig::default()
        })?,
    };

    let cache = if no_cache {
        None
    } else {
        OcrCache::resolve(cache_dir.map(PathBuf::as_path))
    };

    Ok(CachedOcrProvider::new(inner, cache))
}

/// 将 `--ocr-dry-run` 估算报告格式化为简洁可读摘要（输出至 stdout）。
pub(crate) fn format_dry_run_report(source_name: &str, report: &OcrDryRunReport) -> String {
    let mut lines = Vec::new();
    lines.push(format!("OCR dry-run: {source_name}"));
    lines.push(format!(
        "pages: total={} selected={} text={} ocr_ready={} no_image={} est_image_bytes={}",
        report.total_pages,
        report.selected_pages,
        report.text_pages,
        report.scanned_pages,
        report.skipped_no_image_pages,
        report.total_image_bytes
    ));
    for page in &report.pages {
        let mut line = format!(
            "  page {}: status={} text_chars={} has_image={}",
            page.page_number, page.status, page.text_chars, page.has_image
        );
        if page.has_image && page.width > 0 && page.height > 0 {
            line.push_str(&format!(
                " image={}x{} {} {}B",
                page.width, page.height, page.mime_type, page.image_bytes
            ));
        }
        if let Some(ref note) = page.note {
            line.push_str(&format!(" ({note})"));
        }
        lines.push(line);
    }
    lines.join("\n")
}

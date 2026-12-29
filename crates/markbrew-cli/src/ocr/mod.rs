pub mod cache;
pub mod cmd;
pub mod mineru;
pub mod openai_compat;

use std::path::PathBuf;

use markbrew_core::{CoreError, OcrDryRunReport, OcrPageRequest, OcrProvider};

use crate::ocr::cache::OcrCache;
use crate::ocr::cmd::{CmdOcrConfig, CmdOcrProvider};
use crate::ocr::mineru::{DEFAULT_MINERU_API_KEY_ENV, MinerUConfig, MinerUProvider};
use crate::ocr::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider};

/// OCR 适配器类型枚举（覆盖首版 Top 3：`openai-compat` / `mineru` / `cmd`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OcrProviderKind {
    OpenAiCompat,
    MinerU,
    Cmd,
}

impl OcrProviderKind {
    pub(crate) fn parse_label(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai-compat" | "openai" => Ok(Self::OpenAiCompat),
            "mineru" => Ok(Self::MinerU),
            "cmd" => Ok(Self::Cmd),
            other => Err(format!(
                "不支持的 `--ocr-provider` 值「{other}」；可选 `openai-compat` / `mineru` / `cmd`。"
            )),
        }
    }

    pub(crate) const fn default_api_key_env(self) -> &'static str {
        match self {
            Self::OpenAiCompat => "OPENAI_API_KEY",
            Self::MinerU => DEFAULT_MINERU_API_KEY_ENV,
            Self::Cmd => "",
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
pub(crate) struct OcrBuildParams<'a> {
    pub(crate) kind: OcrProviderKind,
    pub(crate) base_url: &'a str,
    pub(crate) model: &'a str,
    pub(crate) api_key_env: &'a str,
    pub(crate) prompt_override: Option<&'a str>,
    pub(crate) cmd_program: &'a str,
    pub(crate) cmd_args: &'a [String],
    pub(crate) cache_dir: Option<&'a PathBuf>,
    pub(crate) no_cache: bool,
}

pub(crate) enum AnyOcrProvider {
    OpenAiCompat(OpenAiCompatProvider),
    MinerU(MinerUProvider),
    Cmd(CmdOcrProvider),
}

impl OcrProvider for AnyOcrProvider {
    fn name(&self) -> &str {
        match self {
            Self::OpenAiCompat(p) => p.name(),
            Self::MinerU(p) => p.name(),
            Self::Cmd(p) => p.name(),
        }
    }

    fn model(&self) -> &str {
        match self {
            Self::OpenAiCompat(p) => p.model(),
            Self::MinerU(p) => p.model(),
            Self::Cmd(p) => p.model(),
        }
    }

    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError> {
        match self {
            Self::OpenAiCompat(p) => p.recognize_page(request),
            Self::MinerU(p) => p.recognize_page(request),
            Self::Cmd(p) => p.recognize_page(request),
        }
    }
}

fn read_optional_env_key(env_name: &str) -> Option<String> {
    if env_name.trim().is_empty() {
        return None;
    }
    std::env::var(env_name)
        .ok()
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

pub(crate) fn build_provider(
    params: OcrBuildParams<'_>,
) -> Result<CachedOcrProvider<AnyOcrProvider>, CoreError> {
    let env_name = if params.api_key_env.trim().is_empty() {
        params.kind.default_api_key_env()
    } else {
        params.api_key_env
    };
    let inner = match params.kind {
        OcrProviderKind::OpenAiCompat => {
            AnyOcrProvider::OpenAiCompat(OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: params.base_url.to_string(),
                model: params.model.to_string(),
                api_key: read_optional_env_key(env_name),
                prompt: params.prompt_override.map(ToString::to_string),
                ..OpenAiCompatConfig::default()
            })?)
        }
        OcrProviderKind::MinerU => AnyOcrProvider::MinerU(MinerUProvider::new(MinerUConfig {
            base_url: params.base_url.to_string(),
            model: params.model.to_string(),
            api_key: read_optional_env_key(env_name),
            ..MinerUConfig::default()
        })?),
        OcrProviderKind::Cmd => AnyOcrProvider::Cmd(CmdOcrProvider::new(CmdOcrConfig {
            program: params.cmd_program.to_string(),
            args: params.cmd_args.to_vec(),
            ..CmdOcrConfig::default()
        })?),
    };

    let cache = if params.no_cache {
        None
    } else {
        OcrCache::resolve(params.cache_dir.map(PathBuf::as_path))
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

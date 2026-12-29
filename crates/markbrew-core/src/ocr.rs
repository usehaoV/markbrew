use crate::error::CoreError;

/// 默认扫描页文本字符阈值（去空白后少于该值且页面含图像对象时触发 OCR）。
pub const DEFAULT_OCR_MIN_CHARS: usize = 30;
/// 默认单次 PDF OCR 页数安全上限（防止误烧费用）。
pub const DEFAULT_OCR_MAX_PAGES: usize = 20;
/// 默认并发请求数（降低 429 与误扣费风险）。
pub const DEFAULT_OCR_CONCURRENCY: usize = 2;

/// 从单个扫描 PDF 页提取出的主图像数据（JPEG 原生直传或 PNG 编码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrPageImage {
    /// 0-indexed 页码。
    pub page_index: usize,
    pub width: u32,
    pub height: u32,
    /// `"image/jpeg"` 或 `"image/png"`。
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
}

/// 传给 `OcrProvider` 的单页识别请求（零网络 IO 数据结构）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrPageRequest {
    /// 1-indexed 物理页码。
    pub page_number: usize,
    /// 输入 PDF 字节流的 SHA-256 十六进制摘要（用于缓存键隔离）。
    pub doc_sha256: String,
    pub image: OcrPageImage,
}

/// `--ocr-dry-run` 单页估算明细。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrDryRunPage {
    pub page_number: usize,
    pub text_chars: usize,
    pub has_image: bool,
    pub width: u32,
    pub height: u32,
    pub mime_type: &'static str,
    pub image_bytes: usize,
    /// `"ready"` / `"no_image"` / `"extract_failed"`。
    pub status: &'static str,
    pub note: Option<String>,
}

/// `--ocr-dry-run` 汇总估算报告。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OcrDryRunReport {
    pub total_pages: usize,
    pub selected_pages: usize,
    pub text_pages: usize,
    pub scanned_pages: usize,
    pub skipped_no_image_pages: usize,
    pub total_image_bytes: usize,
    pub pages: Vec<OcrDryRunPage>,
}

/// 可插拔外部 OCR 适配器抽象（`markbrew-core` 保持零网络 IO）。
pub trait OcrProvider: Send + Sync {
    /// 适配器标识（用于缓存键与诊断输出，如 `"openai-compat"`）。
    fn name(&self) -> &str;

    /// 模型或端点标识（用于缓存键隔离）。
    fn model(&self) -> &str;

    /// 识别单页图像并返回纯净 Markdown 文本。
    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError>;
}

/// 按页智能路由配置。
pub struct PdfOcrOptions<'a> {
    pub min_chars: usize,
    pub max_pages: usize,
    pub concurrency: usize,
    pub provider: &'a dyn OcrProvider,
}

impl<'a> PdfOcrOptions<'a> {
    #[must_use]
    pub fn new(provider: &'a dyn OcrProvider) -> Self {
        Self {
            min_chars: DEFAULT_OCR_MIN_CHARS,
            max_pages: DEFAULT_OCR_MAX_PAGES,
            concurrency: DEFAULT_OCR_CONCURRENCY,
            provider,
        }
    }
}

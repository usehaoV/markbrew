use thiserror::Error;

/// `markbrew-core` 统一结构化错误类型，供 CLI 映射退出码与上层程序精确处理。
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("输入内容为空，请提供有效文档。")]
    EmptyInput,

    #[error("输入体积超过安全上限（最大 {limit} 字节，当前 {actual} 字节）。")]
    InputTooLarge { limit: usize, actual: usize },

    #[error("暂不支持的格式「{format}」：{hint}")]
    UnsupportedFormat { format: String, hint: String },

    #[error("文档已加密或受密码保护，无法离线解析：{0}")]
    EncryptedOrProtected(String),

    #[error("文件头魔数校验失败（期望 {expected}）：{detail}")]
    InvalidMagic {
        expected: &'static str,
        detail: String,
    },

    #[error("触发安全保护上限：{0}")]
    SecurityLimitExceeded(String),

    #[error("检测到二进制内容（含 NUL 字节），无法作为纯文本、CSV 或 HTML 解析。")]
    BinaryContentInText,

    #[error("{format} 解析失败：{detail}")]
    ParseError {
        format: &'static str,
        detail: String,
    },

    #[error("PDF 包含 {pages} 页但未提取到可用文本层（疑似纯图像扫描件）：{hint}")]
    NeedsOcr { pages: usize, hint: String },

    #[error("隐藏内容策略拦截：{summary}")]
    HiddenContentDetected {
        spec_count: usize,
        heuristic_count: usize,
        summary: String,
    },

    #[error("参数或选项无效：{0}")]
    InvalidOption(String),

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
}

impl CoreError {
    /// 对应 CLI 退出码 3（不支持的格式或加密受保护文件）。
    #[must_use]
    pub fn is_unsupported_or_protected(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedFormat { .. } | Self::EncryptedOrProtected(_)
        )
    }
}

use std::fmt;

use serde::{Deserialize, Serialize};

/// 已支持的文档格式标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FormatKind {
    Docx,
    Xlsx,
    Pptx,
    Epub,
    Odt,
    Pdf,
    Csv,
    Html,
    Json,
    Xml,
    Eml,
    Rtf,
    Ipynb,
    Yaml,
    Toml,
    Log,
    Txt,
}

impl FormatKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "DOCX",
            Self::Xlsx => "XLSX",
            Self::Pptx => "PPTX",
            Self::Epub => "EPUB",
            Self::Odt => "ODT",
            Self::Pdf => "PDF",
            Self::Csv => "CSV",
            Self::Html => "HTML",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Eml => "EML",
            Self::Rtf => "RTF",
            Self::Ipynb => "IPYNB",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Log => "LOG",
            Self::Txt => "TXT",
        }
    }

    /// 解析用户显式传入的格式名（大小写不敏感）。
    #[must_use]
    pub fn parse_label(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Docx),
            "xlsx" => Some(Self::Xlsx),
            "pptx" => Some(Self::Pptx),
            "epub" => Some(Self::Epub),
            "odt" => Some(Self::Odt),
            "pdf" => Some(Self::Pdf),
            "csv" | "tsv" => Some(Self::Csv),
            "html" | "htm" => Some(Self::Html),
            "json" => Some(Self::Json),
            "xml" => Some(Self::Xml),
            "eml" => Some(Self::Eml),
            "rtf" => Some(Self::Rtf),
            "ipynb" => Some(Self::Ipynb),
            "yaml" | "yml" => Some(Self::Yaml),
            "toml" => Some(Self::Toml),
            "log" => Some(Self::Log),
            "txt" | "text" | "md" | "markdown" => Some(Self::Txt),
            _ => None,
        }
    }
}

impl fmt::Display for FormatKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 文档级元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMeta {
    pub source_name: String,
    pub format: FormatKind,
    pub input_bytes: usize,
    pub section_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocr_pages: Vec<usize>,
    pub warnings: Vec<String>,
}

/// 面向 LLM 管线的轻量语义块。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    List {
        ordered: bool,
        items: Vec<String>,
    },
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Quote(String),
    /// 承接工作表名、幻灯片页码或 PDF 分页边界。
    SectionBreak {
        label: Option<String>,
    },
    ThematicBreak,
}

/// 隐藏内容处理策略（CLI 参数名 `--hidden-policy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenPolicy {
    /// 输出全部抽取内容（保留隐藏项），但仍记录隐藏统计并在 stderr / MCP warnings 提醒。
    Keep,
    /// 隔离规范确定不可见项（SpecRule）；版式启发式可疑项（Heuristic）保留在正文但报告计数并告警。
    #[default]
    Isolate,
    /// 规范确定不可见项与启发式可疑项一并隔离。
    Strict,
}

impl HiddenPolicy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Isolate => "isolate",
            Self::Strict => "strict",
        }
    }

    #[must_use]
    pub fn parse_label(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "keep" => Some(Self::Keep),
            "isolate" => Some(Self::Isolate),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

/// DOCX 修订痕迹处理模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackChangesMode {
    /// 默认 Human-View：忽略 `w:del` / `w:moveFrom`，保留 `w:ins` / `w:moveTo` 净文本。
    #[default]
    Accept,
    /// 显式审阅模式：以 CriticMarkup 标记输出增删与移动修订及作者／日期元数据。
    Markup,
}

impl TrackChangesMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Markup => "markup",
        }
    }

    #[must_use]
    pub fn parse_label(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "accept" => Some(Self::Accept),
            "markup" => Some(Self::Markup),
            _ => None,
        }
    }
}

/// 隐藏内容判定依据。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenBasis {
    /// 规范明确声明不可见（vanish、hidden sheet/row/col、display:none、render_mode 3/7、show=0 等）。
    SpecRule,
    /// 依赖版式或视觉推断（画板外坐标、极小字号、白字等），存在误报可能。
    Heuristic,
}

/// 隐藏内容最终处置动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenAction {
    /// 保留在正文中。
    Kept,
    /// 保留在正文中但属可疑提示（Isolate 模式下的 Heuristic）。
    KeptSuspect,
    /// 已从正文隔离，仅出现在统计报告中。
    Isolated,
}

/// 隐藏内容通道类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenKind {
    HiddenRun,
    WhiteFontText,
    TinyFontText,
    HiddenSheet,
    HiddenRow,
    HiddenColumn,
    HiddenSlide,
    HiddenShape,
    OffSlideText,
    HiddenHtmlElement,
    PdfInvisibleMode,
    PdfClippedText,
    PdfOffPageText,
}

impl HiddenKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HiddenRun => "hidden_run",
            Self::WhiteFontText => "white_font_text",
            Self::TinyFontText => "tiny_font_text",
            Self::HiddenSheet => "hidden_sheet",
            Self::HiddenRow => "hidden_row",
            Self::HiddenColumn => "hidden_column",
            Self::HiddenSlide => "hidden_slide",
            Self::HiddenShape => "hidden_shape",
            Self::OffSlideText => "off_slide_text",
            Self::HiddenHtmlElement => "hidden_html_element",
            Self::PdfInvisibleMode => "pdf_invisible_mode",
            Self::PdfClippedText => "pdf_clipped_text",
            Self::PdfOffPageText => "pdf_off_page_text",
        }
    }
}

/// 单类位置的聚合记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenFinding {
    pub kind: HiddenKind,
    pub basis: HiddenBasis,
    pub action: HiddenAction,
    pub count: usize,
    pub char_count: usize,
    /// 仅含位置元数据，绝不含隐藏原文；长度截断至 120 字符。
    pub location: String,
    /// 仅显式 `--show-hidden` 时填充；开启 `--redact` 时一律先脱敏。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// 隐藏内容汇总报告（分项记录超上限省略数以保证账目严格闭合）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenSummary {
    pub policy: HiddenPolicy,
    pub spec_detected_items: usize,
    pub spec_detected_chars: usize,
    pub heuristic_detected_items: usize,
    pub isolated_items: usize,
    pub isolated_chars: usize,
    pub kept_suspect_items: usize,
    pub omitted_isolated_items: usize,
    pub omitted_isolated_chars: usize,
    pub omitted_suspect_items: usize,
    pub omitted_suspect_chars: usize,
    pub findings_truncated: bool,
    /// 正文过滤模式标记（当前仅 PDF 在 `isolate`/`strict` 遇到无法安全剥离的隐藏层时填 `"audit_only"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_filtering: Option<String>,
    pub findings: Vec<HiddenFinding>,
}

/// 统一文档中间表示（Document IR）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub meta: DocMeta,
    pub blocks: Vec<Block>,
    /// 解析器到 Pipeline 的内部隐藏发现传递通道（Pipeline 汇总后清空，不污染常规输出）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_hidden: Vec<HiddenFinding>,
}

impl Document {
    #[must_use]
    pub fn new(source_name: String, format: FormatKind, input_bytes: usize) -> Self {
        Self {
            meta: DocMeta {
                source_name,
                format,
                input_bytes,
                section_count: 0,
                title: None,
                author: None,
                created_at: None,
                page_count: None,
                sha256: None,
                ocr_pages: Vec::new(),
                warnings: Vec::new(),
            },
            blocks: Vec::new(),
            pending_hidden: Vec::new(),
        }
    }

    /// 统计文档中的标题块与表格块数量。
    #[must_use]
    pub fn count_structures(&self) -> (usize, usize) {
        let mut headings = 0usize;
        let mut tables = 0usize;
        for block in &self.blocks {
            match block {
                Block::Heading { .. } => headings += 1,
                Block::SectionBreak { label: Some(_) } => headings += 1,
                Block::Table { .. } => tables += 1,
                _ => {}
            }
        }
        (headings, tables)
    }
}

/// 语义切块层级（仅在启用父子块切块 `--chunk-parent-tokens` 时输出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkLevel {
    Parent,
    Child,
}

/// 供后续标题感知切块器与 `Emitter` 复用的语义块视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub index: usize,
    pub heading_path: Vec<String>,
    pub section_label: Option<String>,
    pub content: String,
    pub token_count: Option<usize>,
    /// 非重叠主体在无 frontmatter 渲染正文中的 Unicode 字符起始索引（左闭）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_start: Option<usize>,
    /// 非重叠主体在无 frontmatter 渲染正文中的 Unicode 字符结束索引（右开）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_end: Option<usize>,
    /// 可选：父子块层级（未启用父子块切块时为 `None` 且不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_level: Option<ChunkLevel>,
    /// 可选：子块所属父块的 `index`（未启用父子块切块或父块自身时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_index: Option<usize>,
    /// 可选：当前切块覆盖的全部去重章节标签（按出现顺序；空则不序列化）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub section_labels: Vec<String>,
    /// 可选：从 `Page N` / `Slide N` 章节标签解析的起始页／幻灯片号（1 起始）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_start: Option<usize>,
    /// 可选：从 `Page N` / `Slide N` 章节标签解析的结束页／幻灯片号（1 起始）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_end: Option<usize>,
    /// 可选：当前切块包含的去重块类型（heading/text/table/code/list/quote；空则不序列化）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block_types: Vec<String>,
}

/// 中文排版净化统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CnFormatStats {
    pub spacing_fixes: usize,
    pub dash_fixes: usize,
    pub punctuation_fixes: usize,
    pub whitespace_fixes: usize,
    pub protected_blocks: usize,
    pub changed: bool,
}

/// 单类脱敏命中统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionFinding {
    pub kind: String,
    pub label: String,
    pub count: usize,
}

/// 隐私脱敏汇总报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionReport {
    pub findings: Vec<RedactionFinding>,
    pub total_redactions: usize,
    pub template_vars: Vec<String>,
}

/// 主流模型上下文占用与参考输入费用估算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEstimate {
    pub name: String,
    pub context_label: String,
    pub context_window: usize,
    pub context_pct: f64,
    pub input_usd_per_1m: f64,
    pub est_input_usd: f64,
    pub est_input_cny: f64,
}

/// BPE Token 计量报告。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenReport {
    pub encoding: String,
    pub token_count: usize,
    pub char_count: usize,
    pub cjk_count: usize,
    pub utf8_bytes: usize,
    pub chars_per_token: f64,
    pub model_estimates: Vec<ModelEstimate>,
    pub template_vars: Vec<String>,
}

/// 转换与净化管道汇总报告。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PipelineReport {
    pub elapsed_us: u128,
    pub char_count: usize,
    pub line_count: usize,
    pub heading_count: usize,
    pub table_count: usize,
    pub truncated: bool,
    pub links_stripped: usize,
    pub cn_format: Option<CnFormatStats>,
    pub redaction: Option<RedactionReport>,
    pub tokens: Option<TokenReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<HiddenSummary>,
}

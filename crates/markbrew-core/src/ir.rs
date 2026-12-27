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

/// 统一文档中间表示（Document IR）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub meta: DocMeta,
    pub blocks: Vec<Block>,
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
                warnings: Vec::new(),
            },
            blocks: Vec::new(),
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

/// 供后续标题感知切块器与 `Emitter` 复用的语义块视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub index: usize,
    pub heading_path: Vec<String>,
    pub section_label: Option<String>,
    pub content: String,
    pub token_count: Option<usize>,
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
}

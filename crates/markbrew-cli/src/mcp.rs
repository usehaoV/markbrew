use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use markbrew_core::text::{
    count_cjk_chars, count_latin_words, estimate_read_minutes, extract_template_vars,
};
use markbrew_core::{
    Block, CoreError, FormatKind, HiddenPolicy, Limits, PipelineOptions, PipelineOutput,
    RedactionFinding, TokenEncoding, TrackChangesMode, convert_bytes, convert_file,
    count_tokens_for_chunking, redact_sensitive_data,
};
#[cfg(feature = "tokens")]
use markbrew_core::{TokenReport, meter_tokens};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::transport::stdio;
use rmcp::{ErrorData, ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::OutputFormat;
use crate::batch::{is_supported_batch_extension, normalize_rel_source, render_output};

const DEFAULT_MAX_OUTPUT_CHARS: usize = 200_000;
const SUGGEST_CHUNKING_TOKEN_THRESHOLD: usize = 4_000;
const DEFAULT_LIST_LIMIT: usize = 200;
const MAX_LIST_LIMIT: usize = 1_000;
const MAX_OUTLINE_ENTRIES: usize = 200;

/// 白名单根目录守卫：所有本地文件读取必须经过 `canonicalize` 并落于允许目录内。
#[derive(Debug, Clone)]
pub(crate) struct RootGuard {
    allowed_roots: Vec<PathBuf>,
}

impl RootGuard {
    pub(crate) fn from_cli_and_env(cli_roots: &[PathBuf]) -> Result<Self> {
        let mut raw_roots = Vec::new();
        raw_roots.extend(cli_roots.iter().cloned());

        if let Some(env_val) = env::var_os("MARKBREW_ALLOW_ROOTS") {
            for root in env::split_paths(&env_val) {
                if !root.as_os_str().is_empty() {
                    raw_roots.push(root);
                }
            }
        }

        let mut allowed_roots: Vec<PathBuf> = Vec::with_capacity(raw_roots.len());
        for raw in raw_roots {
            let canonical = fs::canonicalize(&raw)
                .with_context(|| format!("白名单根目录不存在或无法解析：{}", raw.display()))?;
            if !canonical.is_dir() {
                bail!("白名单根目录不是有效目录：{}", raw.display());
            }
            let normalized = normalize_platform_path(&canonical);
            if !allowed_roots
                .iter()
                .any(|existing| path_equals(existing, &normalized))
            {
                allowed_roots.push(normalized);
            }
        }

        Ok(Self { allowed_roots })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.allowed_roots.is_empty()
    }

    pub(crate) fn allowed_roots(&self) -> &[PathBuf] {
        &self.allowed_roots
    }

    /// 校验目标目录位于白名单根目录内，阻断 `..` 穿越与符号链接逃逸。
    pub(crate) fn resolve_allowed_dir(&self, raw_path: &str) -> Result<PathBuf, String> {
        if self.allowed_roots.is_empty() {
            return Err(String::from(
                "未配置任何 `--allow-root` 或 `MARKBREW_ALLOW_ROOTS` 白名单目录，已拒绝目录枚举。",
            ));
        }
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(String::from("目录路径不能为空。"));
        }
        if trimmed.contains('\0') {
            return Err(String::from("目录路径包含非法 NUL 字节。"));
        }

        let input = PathBuf::from(trimmed);
        let candidate = if input.is_absolute() {
            input
        } else {
            let mut matched = None;
            for root in &self.allowed_roots {
                let joined = root.join(&input);
                if joined.exists() {
                    matched = Some(joined);
                    break;
                }
            }
            matched.unwrap_or_else(|| self.allowed_roots[0].join(&input))
        };

        let canonical = fs::canonicalize(&candidate)
            .map_err(|err| format!("无法解析目标目录（可能不存在或无权限）：{err}"))?;
        let normalized = normalize_platform_path(&canonical);
        if !self
            .allowed_roots
            .iter()
            .any(|root| path_is_within(&normalized, root))
        {
            return Err(format!(
                "路径越权：目标目录不在允许的白名单目录内（`{trimmed}`）。"
            ));
        }
        if !canonical.is_dir() {
            return Err(String::from("目标路径不是有效目录。"));
        }
        Ok(normalized)
    }

    /// 校验目标路径位于已配置的白名单根目录内，阻断 `..` 穿越与符号链接逃逸。
    pub(crate) fn resolve_allowed_file(&self, raw_path: &str) -> Result<PathBuf, String> {
        if self.allowed_roots.is_empty() {
            return Err(String::from(
                "未配置任何 `--allow-root` 或 `MARKBREW_ALLOW_ROOTS` 白名单目录，已拒绝本地文件读取。可使用 `convert_text` 处理内联文本，或在启动参数中添加 `--allow-root <DIR>`。",
            ));
        }

        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(String::from("文件路径不能为空。"));
        }
        if trimmed.contains('\0') {
            return Err(String::from("文件路径包含非法 NUL 字节。"));
        }

        let input = PathBuf::from(trimmed);
        let candidate = if input.is_absolute() {
            input
        } else {
            // 仅在白名单根目录内尝试解析相对路径，绝不回退到进程工作目录。
            let mut matched = None;
            for root in &self.allowed_roots {
                let joined = root.join(&input);
                if joined.exists() {
                    matched = Some(joined);
                    break;
                }
            }
            matched.unwrap_or_else(|| self.allowed_roots[0].join(&input))
        };

        let canonical = fs::canonicalize(&candidate)
            .map_err(|err| format!("无法解析目标文件路径（可能不存在或无权限）：{err}"))?;
        let normalized = normalize_platform_path(&canonical);

        if !self
            .allowed_roots
            .iter()
            .any(|root| path_is_within(&normalized, root))
        {
            return Err(format!(
                "路径越权：目标路径不在允许的白名单目录内（`{trimmed}`）。"
            ));
        }

        if !canonical.is_file() {
            return Err(String::from(
                "目标路径不是普通文件（暂不支持直接传入目录）。",
            ));
        }

        Ok(canonical)
    }
}

/// 剥离 Windows `\\?\` 扩展长度前缀（并将 `\\?\UNC\` 还原为 `\\`），避免合法路径比较误杀。
fn normalize_platform_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_equals(left: &Path, right: &Path) -> bool {
    let mut lc = left.components();
    let mut rc = right.components();
    loop {
        match (lc.next(), rc.next()) {
            (Some(a), Some(b)) if component_eq(a, b) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn path_is_within(candidate: &Path, root: &Path) -> bool {
    let mut cand_comps = candidate.components();
    for root_comp in root.components() {
        match cand_comps.next() {
            Some(cand_comp) if component_eq(cand_comp, root_comp) => {}
            _ => return false,
        }
    }
    true
}

/// `list_files` 工具参数（受白名单根目录约束）。
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ListFilesArgs {
    /// 可选：仅列出指定子目录（绝对路径或相对白名单根目录路径）。省略则遍历全部白名单根目录。
    pub subdir: Option<String>,
    /// 可选：glob 匹配规则列表（如 `["*.pdf", "!draft/**"]`）。
    pub glob: Option<Vec<String>>,
    /// 可选：是否忽略 `.gitignore` / `.ignore`（默认 false）。
    pub no_ignore: Option<bool>,
    /// 可选：最大返回文件数（默认 200，上限 1000）。
    pub limit: Option<usize>,
}

#[derive(Serialize)]
struct ListedFileEntry {
    path: String,
    root: String,
    size_bytes: u64,
    extension: String,
}

#[derive(Serialize)]
struct ListFilesResponse {
    roots: Vec<String>,
    total_returned: usize,
    truncated: bool,
    files: Vec<ListedFileEntry>,
}

/// `convert_file` 工具参数（扁平基础类型，确保所有 MCP 客户端 100% 兼容）。
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ConvertFileArgs {
    /// 目标文档路径（绝对路径，或相对于首个 `--allow-root` 白名单目录的路径）。支持 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt / md。
    pub path: String,
    /// 可选：显式指定输入格式（docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt）。
    pub from: Option<String>,
    /// 可选：仅提取指定 PDF 页码范围（1 起始，如 `"1-3,5"`）。
    pub pages: Option<String>,
    /// 是否剥离 Markdown 超链接，仅保留可读文本（默认 false）。
    pub strip_links: Option<bool>,
    /// 是否开启中文排版净化（破折号、标点、中英空格与空白清理，自动保护代码块与链接；默认 false）。
    pub clean_cn: Option<bool>,
    /// 是否开启 6 类零正则离线敏感信息脱敏（API Key / JWT / 邮箱 / 手机号 / 身份证 / 内网 IP；默认 false）。
    pub redact: Option<bool>,
    /// 可选：按标题与章节边界执行语义切块时的单块 Token 软上限（需大于 0；按语义边界切分，单段超长不硬拆）。
    pub chunk_tokens: Option<usize>,
    /// 可选：启用父子块切块并指定父块 Token 上限（需配合 chunk_tokens 使用且严格大于 chunk_tokens）。
    pub chunk_parent_tokens: Option<usize>,
    /// 可选：相邻切块之间保留的安全文本重叠 Token 数（需配合 chunk_tokens 使用且小于 chunk_tokens，默认 0）。
    pub chunk_overlap: Option<usize>,
    /// 可选：是否在每个切块开头注入标题面包屑上下文头（`[上下文：H1 > H2]`，需配合 chunk_tokens 使用，默认 false）。
    pub chunk_context: Option<bool>,
    /// 可选：输出格式，支持 `md`（默认）、`json` 或 `jsonl`。
    pub format: Option<String>,
    /// 可选：最大返回字符数（默认 200000，防止大文档撑爆上下文窗口）。
    pub max_chars: Option<usize>,
    /// 可选：是否将表格保留为 Markdown 表格语法（默认 true；false 时降级为普通竖线行）。
    pub preserve_tables: Option<bool>,
    /// 可选：隐藏内容策略（`isolate` 默认 / `strict` / `keep`，需服务端启用 `--allow-hidden-keep`）。
    pub hidden_policy: Option<String>,
    /// 可选：检测到拦截范围内隐藏内容时返回错误（默认 false）。
    pub fail_on_hidden: Option<bool>,
    /// 可选：是否排除 PPTX 演讲者备注（默认 false）。
    pub exclude_notes: Option<bool>,
    /// 可选：DOCX 修订痕迹处理模式（`accept` 默认 Human-View / `markup` CriticMarkup 审阅标记）。
    pub track_changes: Option<String>,
}

/// `convert_text` 工具参数。
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ConvertTextArgs {
    /// 待转换的原始文本内容（HTML / CSV / TSV / 纯文本 / Markdown），零磁盘 IO。
    pub text: String,
    /// 可选：输入格式，支持 `html`、`csv`、`json`、`xml` 或 `txt`（默认 `txt`）。
    pub from: Option<String>,
    /// 是否剥离 Markdown 超链接，仅保留可读文本（默认 false）。
    pub strip_links: Option<bool>,
    /// 是否开启中文排版净化（默认 false）。
    pub clean_cn: Option<bool>,
    /// 是否开启 6 类零正则离线敏感信息脱敏（默认 false）。
    pub redact: Option<bool>,
    /// 可选：按标题与章节边界执行语义切块时的单块 Token 软上限（需大于 0；按语义边界切分，单段超长不硬拆）。
    pub chunk_tokens: Option<usize>,
    /// 可选：启用父子块切块并指定父块 Token 上限（需配合 chunk_tokens 使用且严格大于 chunk_tokens）。
    pub chunk_parent_tokens: Option<usize>,
    /// 可选：相邻切块之间保留的安全文本重叠 Token 数（默认 0）。
    pub chunk_overlap: Option<usize>,
    /// 可选：是否在每个切块开头注入标题面包屑上下文头（`[上下文：H1 > H2]`，需配合 chunk_tokens 使用，默认 false）。
    pub chunk_context: Option<bool>,
    /// 可选：输出格式，支持 `md`（默认）、`json` 或 `jsonl`（需查看隐藏内容统计详情时传 `json` 并读取 `report.hidden`）。
    pub format: Option<String>,
    /// 可选：最大返回字符数（默认 200000）。
    pub max_chars: Option<usize>,
    /// 可选：是否将表格保留为 Markdown 表格语法（默认 true）。
    pub preserve_tables: Option<bool>,
    /// 可选：隐藏内容策略（`isolate` 默认 / `strict` / `keep`，需服务端启用 `--allow-hidden-keep`）。
    pub hidden_policy: Option<String>,
    /// 可选：检测到拦截范围内隐藏内容时返回错误（默认 false）。
    pub fail_on_hidden: Option<bool>,
    /// 可选：是否排除 PPTX 演讲者备注（默认 false）。
    pub exclude_notes: Option<bool>,
    /// 可选：DOCX 修订痕迹处理模式（`accept` 默认 Human-View / `markup` CriticMarkup 审阅标记）。
    pub track_changes: Option<String>,
}

/// `analyze_markdown` 工具参数（`path` 与 `text` 二选一）。
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct AnalyzeMarkdownArgs {
    /// 可选：待分析的白名单内本地文档路径（会先离线转换为 Markdown 再统计）。与 `text` 二选一。
    pub path: Option<String>,
    /// 可选：待分析的原始 Markdown 或文本内容。与 `path` 二选一。
    pub text: Option<String>,
    /// 可选：指定 `path` 或 `text` 的输入格式（如 html / csv / json / xml / pdf；内联文本默认 txt）。
    pub from: Option<String>,
    /// 可选：仅分析指定 PDF 页码范围（1 起始，如 `"1-3,5"`）。
    pub pages: Option<String>,
    /// 可选：是否附带文档标题大纲 `outline`（最多 200 条，默认 true）。
    pub include_outline: Option<bool>,
    /// 可选：BPE 分词编码，支持 `o200k_base`（默认）或 `cl100k_base`。
    pub encoding: Option<String>,
}

#[derive(Serialize)]
struct OutlineEntry {
    level: u8,
    text: String,
}

#[derive(Serialize)]
struct AnalysisReport {
    source: String,
    format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    char_count: usize,
    line_count: usize,
    cjk_count: usize,
    latin_word_count: usize,
    estimated_read_minutes: usize,
    heading_count: usize,
    table_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    outline: Option<Vec<OutlineEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exact_token_report: Option<ExactTokenSummary>,
    estimated_tokens: usize,
    template_vars: Vec<String>,
    total_redaction_hits: usize,
    redaction_findings: Vec<RedactionFinding>,
    truncated: bool,
    suggested_chunk_tokens: Option<usize>,
    warnings: Vec<String>,
}

#[cfg(feature = "tokens")]
#[derive(Serialize)]
struct ExactTokenSummary {
    encoding: String,
    token_count: usize,
    chars_per_token: f64,
    model_estimates: Vec<markbrew_core::ModelEstimate>,
}

#[cfg(feature = "tokens")]
impl From<TokenReport> for ExactTokenSummary {
    fn from(report: TokenReport) -> Self {
        Self {
            encoding: report.encoding,
            token_count: report.token_count,
            chars_per_token: report.chars_per_token,
            model_estimates: report.model_estimates,
        }
    }
}

#[cfg(not(feature = "tokens"))]
#[derive(Serialize)]
struct ExactTokenSummary {}

/// `markbrew` 官方 `rmcp` `stdio` MCP Server 实现。
#[derive(Clone)]
pub(crate) struct MarkbrewMcpServer {
    guard: RootGuard,
    max_input_bytes: usize,
    allow_hidden_keep: bool,
    tool_router: ToolRouter<Self>,
}

struct ConvertParams<'a> {
    from: Option<&'a str>,
    pages: Option<&'a str>,
    strip_links: Option<bool>,
    clean_cn: Option<bool>,
    redact: Option<bool>,
    chunk_tokens: Option<usize>,
    chunk_parent_tokens: Option<usize>,
    chunk_overlap: Option<usize>,
    chunk_context: Option<bool>,
    max_chars: Option<usize>,
    preserve_tables: Option<bool>,
    hidden_policy: Option<&'a str>,
    fail_on_hidden: Option<bool>,
    exclude_notes: Option<bool>,
    track_changes: Option<&'a str>,
    text_only: bool,
}

impl MarkbrewMcpServer {
    pub(crate) fn new(guard: RootGuard, max_input_bytes: usize, allow_hidden_keep: bool) -> Self {
        Self {
            guard,
            max_input_bytes,
            allow_hidden_keep,
            tool_router: Self::tool_router(),
        }
    }

    fn build_pipeline_options(&self, params: ConvertParams<'_>) -> Result<PipelineOptions, String> {
        let format_override = match params.from.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let parsed = FormatKind::parse_label(raw).ok_or_else(|| {
                    format!(
                        "不支持的 `from` 格式「{raw}」，可选 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt。"
                    )
                })?;
                if params.text_only
                    && !matches!(
                        parsed,
                        FormatKind::Html
                            | FormatKind::Csv
                            | FormatKind::Json
                            | FormatKind::Xml
                            | FormatKind::Eml
                            | FormatKind::Rtf
                            | FormatKind::Ipynb
                            | FormatKind::Yaml
                            | FormatKind::Toml
                            | FormatKind::Log
                            | FormatKind::Txt
                    )
                {
                    return Err(format!(
                        "`convert_text` 仅支持文本类格式（html / csv / json / xml / eml / rtf / ipynb / yaml / toml / log / txt），不支持 `{raw}`；二进制文档请使用 `convert_file`。"
                    ));
                }
                Some(parsed)
            }
            None if params.text_only => Some(FormatKind::Txt),
            None => None,
        };

        let overlap = params.chunk_overlap.unwrap_or(0);
        let chunk_context = params.chunk_context.unwrap_or(false);
        if params.chunk_tokens == Some(0) {
            return Err(String::from("`chunk_tokens` 必须为大于 0 的正整数。"));
        }
        if overlap > 0 && params.chunk_tokens.is_none() {
            return Err(String::from(
                "使用 `chunk_overlap` 时必须同时指定 `chunk_tokens`。",
            ));
        }
        if chunk_context && params.chunk_tokens.is_none() {
            return Err(String::from(
                "使用 `chunk_context` 时必须同时指定 `chunk_tokens`。",
            ));
        }
        if let Some(max_tok) = params.chunk_tokens
            && overlap >= max_tok
        {
            return Err(format!(
                "`chunk_overlap` ({overlap}) 必须小于 `chunk_tokens` ({max_tok})。"
            ));
        }
        if let Some(parent_tok) = params.chunk_parent_tokens {
            if parent_tok == 0 {
                return Err(String::from(
                    "`chunk_parent_tokens` 必须为大于 0 的正整数。",
                ));
            }
            let Some(child_tok) = params.chunk_tokens else {
                return Err(String::from(
                    "使用 `chunk_parent_tokens` 时必须同时指定 `chunk_tokens`。",
                ));
            };
            if parent_tok <= child_tok {
                return Err(format!(
                    "`chunk_parent_tokens` ({parent_tok}) 必须大于 `chunk_tokens` ({child_tok})。"
                ));
            }
        }

        let hidden_policy = match params
            .hidden_policy
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => HiddenPolicy::default(),
            Some(raw) => {
                let parsed = HiddenPolicy::parse_label(raw).ok_or_else(|| {
                    format!(
                        "不支持的 `hidden_policy` 值「{raw}」，可选 `isolate`、`strict` 或 `keep`。"
                    )
                })?;
                if parsed == HiddenPolicy::Keep && !self.allow_hidden_keep {
                    return Err(String::from(
                        "当前 MCP 服务未开启 `--allow-hidden-keep`，禁止将 `hidden_policy` 降级为 `keep`；请使用 `isolate`（默认）或 `strict`。",
                    ));
                }
                parsed
            }
        };

        let track_changes = match params
            .track_changes
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => TrackChangesMode::default(),
            Some(raw) => TrackChangesMode::parse_label(raw).ok_or_else(|| {
                format!("不支持的 `track_changes` 值「{raw}」，可选 `accept` 或 `markup`。")
            })?,
        };

        let effective_max_chars = params.max_chars.or(Some(DEFAULT_MAX_OUTPUT_CHARS));
        if effective_max_chars == Some(0) {
            return Err(String::from("`max_chars` 必须为大于 0 的正整数。"));
        }

        Ok(PipelineOptions {
            format_override,
            pages: params
                .pages
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            strip_links: params.strip_links.unwrap_or(false),
            clean_cn: params.clean_cn.unwrap_or(false),
            redact: params.redact.unwrap_or(false),
            preserve_tables: params.preserve_tables.unwrap_or(true),
            count_tokens: false,
            token_encoding: TokenEncoding::default(),
            chunk_tokens: params.chunk_tokens,
            chunk_parent_tokens: params.chunk_parent_tokens,
            chunk_overlap: overlap,
            chunk_context,
            hidden_policy,
            fail_on_hidden: params.fail_on_hidden.unwrap_or(false),
            show_hidden: false,
            exclude_notes: params.exclude_notes.unwrap_or(false),
            track_changes,
            limits: Limits {
                max_input_bytes: self.max_input_bytes,
                max_output_chars: effective_max_chars,
                ..Limits::default()
            },
            ..PipelineOptions::default()
        })
    }

    fn parse_output_format(raw: Option<&str>) -> Result<OutputFormat, String> {
        match raw
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("md") | Some("markdown") => Ok(OutputFormat::Md),
            Some("json") => Ok(OutputFormat::Json),
            Some("jsonl") => Ok(OutputFormat::Jsonl),
            Some(other) => Err(format!(
                "不支持的 `format` 值「{other}」，可选 `md`、`json` 或 `jsonl`。"
            )),
        }
    }

    fn format_tool_result(
        format: OutputFormat,
        output: &PipelineOutput,
        preserve_tables: bool,
    ) -> Result<CallToolResult, String> {
        let rendered = render_output(format, output, preserve_tables)
            .map_err(|err| format!("输出渲染失败：{err:#}"))?;
        let mut content = vec![ContentBlock::text(rendered)];

        // 非致命告警与可见性摘要以独立文本块附在末尾（md 模式），不污染首个 Markdown 块或 JSON/JSONL 语法。
        if format == OutputFormat::Md {
            let mut notes = Vec::new();
            if let Some(ref hidden) = output.report.hidden {
                let mode_suffix = hidden
                    .body_filtering
                    .as_deref()
                    .map(|m| format!(" mode={m}"))
                    .unwrap_or_default();
                notes.push(format!(
                    "[markbrew visibility] policy={} isolated={} ({} chars) kept_suspects={}{mode_suffix}; pass format=\"json\" to inspect locations.",
                    hidden.policy.as_str(),
                    hidden.isolated_items,
                    hidden.isolated_chars,
                    hidden.kept_suspect_items
                ));
            }
            if !output.document.meta.warnings.is_empty() {
                notes.push(format!(
                    "[markbrew warnings]\n{}",
                    output
                        .document
                        .meta
                        .warnings
                        .iter()
                        .map(|w| format!("- {w}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            if !notes.is_empty() {
                content.push(ContentBlock::text(notes.join("\n")));
            }
        }

        Ok(CallToolResult::success(content))
    }

    fn format_convert_error(err: &CoreError, prefix: &str) -> CallToolResult {
        if let CoreError::HiddenContentDetected {
            spec_count,
            heuristic_count,
            ..
        } = err
        {
            let payload = serde_json::json!({
                "error_code": "hidden_content_blocked",
                "spec_items": spec_count,
                "heuristic_items": heuristic_count,
                "hint": "Use hidden_policy='isolate' to isolate hidden content or 'strict' for stricter filtering."
            });
            return Self::tool_error(payload.to_string());
        }
        Self::tool_error(format!("{prefix}：{err}"))
    }

    fn tool_error(msg: impl Into<String>) -> CallToolResult {
        CallToolResult::error(vec![ContentBlock::text(msg.into())])
    }
}

#[tool_router(router = tool_router)]
impl MarkbrewMcpServer {
    /// 列出白名单根目录内受支持的本地文档（默认递归遵循 `.gitignore`，按路径排序，最多返回 200 条）。
    #[tool(
        name = "list_files",
        annotations(title = "List Allowed Documents", read_only_hint = true)
    )]
    async fn list_files_tool(
        &self,
        Parameters(args): Parameters<ListFilesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        if self.guard.is_empty() {
            return Ok(Self::tool_error(
                "未配置任何 `--allow-root` 或 `MARKBREW_ALLOW_ROOTS` 白名单目录，无法列出本地文件。",
            ));
        }

        let target_roots: Vec<PathBuf> = match args.subdir.as_deref() {
            Some(sub) => match self.guard.resolve_allowed_dir(sub) {
                Ok(dir) => vec![dir],
                Err(msg) => return Ok(Self::tool_error(msg)),
            },
            None => self.guard.allowed_roots().to_vec(),
        };

        let limit = args
            .limit
            .unwrap_or(DEFAULT_LIST_LIMIT)
            .clamp(1, MAX_LIST_LIMIT);
        let no_ignore = args.no_ignore.unwrap_or(false);
        let globs = args.glob.unwrap_or_default();

        let mut collected: Vec<ListedFileEntry> = Vec::new();
        for root in &target_roots {
            let mut builder = WalkBuilder::new(root);
            builder
                .git_ignore(!no_ignore)
                .git_global(!no_ignore)
                .git_exclude(!no_ignore)
                .ignore(!no_ignore)
                .parents(false)
                .require_git(false);

            if !globs.is_empty() {
                let mut overrides = OverrideBuilder::new(root);
                for pattern in &globs {
                    if let Err(err) = overrides.add(pattern) {
                        return Ok(Self::tool_error(format!(
                            "无效的 glob 表达式「{pattern}」：{err}"
                        )));
                    }
                }
                match overrides.build() {
                    Ok(built) => {
                        builder.overrides(built);
                    }
                    Err(err) => {
                        return Ok(Self::tool_error(format!("构建 glob 过滤器失败：{err}")));
                    }
                }
            }

            let root_label = normalize_platform_path(root).to_string_lossy().into_owned();
            for entry in builder.build().flatten() {
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let path = entry.path();
                if !is_supported_batch_extension(path) {
                    continue;
                }
                let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                let rel = path.strip_prefix(root).unwrap_or(path);
                let extension = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                collected.push(ListedFileEntry {
                    path: normalize_rel_source(rel),
                    root: root_label.clone(),
                    size_bytes,
                    extension,
                });
            }
        }

        collected.sort_by(|a, b| a.root.cmp(&b.root).then_with(|| a.path.cmp(&b.path)));
        let truncated = collected.len() > limit;
        if truncated {
            collected.truncate(limit);
        }

        let response = ListFilesResponse {
            roots: target_roots
                .iter()
                .map(|r| normalize_platform_path(r).to_string_lossy().into_owned())
                .collect(),
            total_returned: collected.len(),
            truncated,
            files: collected,
        };
        let json = serde_json::to_string_pretty(&response)
            .map_err(|err| ErrorData::internal_error(format!("文件列表序列化失败：{err}"), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    /// 读取并离线转换白名单目录内的本地文档（支持 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt / md）为纯净 Markdown、JSON 或 JSONL。
    #[tool(
        name = "convert_file",
        annotations(title = "Convert Local Document", read_only_hint = true)
    )]
    async fn convert_file_tool(
        &self,
        Parameters(args): Parameters<ConvertFileArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let output_format = match Self::parse_output_format(args.format.as_deref()) {
            Ok(fmt) => fmt,
            Err(msg) => return Ok(Self::tool_error(msg)),
        };
        let opts = match self.build_pipeline_options(ConvertParams {
            from: args.from.as_deref(),
            pages: args.pages.as_deref(),
            strip_links: args.strip_links,
            clean_cn: args.clean_cn,
            redact: args.redact,
            chunk_tokens: args.chunk_tokens,
            chunk_parent_tokens: args.chunk_parent_tokens,
            chunk_overlap: args.chunk_overlap,
            chunk_context: args.chunk_context,
            max_chars: args.max_chars,
            preserve_tables: args.preserve_tables,
            hidden_policy: args.hidden_policy.as_deref(),
            fail_on_hidden: args.fail_on_hidden,
            exclude_notes: args.exclude_notes,
            track_changes: args.track_changes.as_deref(),
            text_only: false,
        }) {
            Ok(o) => o,
            Err(msg) => return Ok(Self::tool_error(msg)),
        };

        let resolved = match self.guard.resolve_allowed_file(&args.path) {
            Ok(path) => path,
            Err(msg) => return Ok(Self::tool_error(msg)),
        };

        let preserve_tables = opts.preserve_tables;
        let output = match convert_file(&resolved, &opts) {
            Ok(out) => out,
            Err(err) => return Ok(Self::format_convert_error(&err, "文档转换失败")),
        };

        match Self::format_tool_result(output_format, &output, preserve_tables) {
            Ok(res) => Ok(res),
            Err(msg) => Ok(Self::tool_error(msg)),
        }
    }

    /// 离线转换传入的原始 HTML / CSV / TSV / 纯文本片段为纯净 Markdown、JSON 或 JSONL（零磁盘 IO）。
    #[tool(
        name = "convert_text",
        annotations(title = "Convert Inline Text", read_only_hint = true)
    )]
    async fn convert_text_tool(
        &self,
        Parameters(args): Parameters<ConvertTextArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let output_format = match Self::parse_output_format(args.format.as_deref()) {
            Ok(fmt) => fmt,
            Err(msg) => return Ok(Self::tool_error(msg)),
        };
        let opts = match self.build_pipeline_options(ConvertParams {
            from: args.from.as_deref(),
            pages: None,
            strip_links: args.strip_links,
            clean_cn: args.clean_cn,
            redact: args.redact,
            chunk_tokens: args.chunk_tokens,
            chunk_parent_tokens: args.chunk_parent_tokens,
            chunk_overlap: args.chunk_overlap,
            chunk_context: args.chunk_context,
            max_chars: args.max_chars,
            preserve_tables: args.preserve_tables,
            hidden_policy: args.hidden_policy.as_deref(),
            fail_on_hidden: args.fail_on_hidden,
            exclude_notes: args.exclude_notes,
            track_changes: args.track_changes.as_deref(),
            text_only: true,
        }) {
            Ok(o) => o,
            Err(msg) => return Ok(Self::tool_error(msg)),
        };

        let preserve_tables = opts.preserve_tables;
        let output = match convert_bytes("inline", args.text.as_bytes(), &opts) {
            Ok(out) => out,
            Err(err) => return Ok(Self::format_convert_error(&err, "文本转换失败")),
        };

        match Self::format_tool_result(output_format, &output, preserve_tables) {
            Ok(res) => Ok(res),
            Err(msg) => Ok(Self::tool_error(msg)),
        }
    }

    /// 分析本地文档或内联文本的字数、中文占比、结构统计、Token 估算／费用、模板变量及敏感信息命中数量（不回显敏感原文），帮助决定是否切块。
    #[tool(
        name = "analyze_markdown",
        annotations(title = "Analyze Document or Markdown", read_only_hint = true)
    )]
    async fn analyze_markdown_tool(
        &self,
        Parameters(args): Parameters<AnalyzeMarkdownArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let (has_path, has_text) = (args.path.is_some(), args.text.is_some());
        if has_path == has_text {
            return Ok(Self::tool_error(
                "请二选一提供 `path`（白名单内本地文档）或 `text`（内联文本）。",
            ));
        }

        let encoding =
            match TokenEncoding::parse_label(args.encoding.as_deref().unwrap_or("o200k_base")) {
                Ok(enc) => enc,
                Err(err) => return Ok(Self::tool_error(err.to_string())),
            };

        let format_override = match args
            .from
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => match FormatKind::parse_label(raw) {
                Some(fmt) => Some(fmt),
                None => {
                    return Ok(Self::tool_error(format!(
                        "不支持的 `from` 格式「{raw}」，可选 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt。"
                    )));
                }
            },
            None if has_text => Some(FormatKind::Txt),
            None => None,
        };

        let opts = PipelineOptions {
            format_override,
            pages: args
                .pages
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            limits: Limits {
                max_input_bytes: self.max_input_bytes,
                ..Limits::default()
            },
            ..PipelineOptions::default()
        };

        let (source, output) = if let Some(raw_path) = args.path.as_deref() {
            let resolved = match self.guard.resolve_allowed_file(raw_path) {
                Ok(path) => path,
                Err(msg) => return Ok(Self::tool_error(msg)),
            };
            let out = match convert_file(&resolved, &opts) {
                Ok(out) => out,
                Err(err) => return Ok(Self::tool_error(format!("文档解析失败：{err}"))),
            };
            (out.document.meta.source_name.clone(), out)
        } else {
            let text = args.text.as_deref().unwrap_or_default();
            let out = match convert_bytes("inline", text.as_bytes(), &opts) {
                Ok(out) => out,
                Err(err) => return Ok(Self::tool_error(format!("文本解析失败：{err}"))),
            };
            (String::from("inline"), out)
        };

        let md = &output.markdown;
        let cjk_count = count_cjk_chars(md);
        let latin_word_count = count_latin_words(md);
        let estimated_read_minutes = estimate_read_minutes(cjk_count, latin_word_count);
        let (_, redaction_report) = redact_sensitive_data(md);

        #[cfg(feature = "tokens")]
        let (exact_token_report, estimated_tokens, template_vars) = match meter_tokens(md, encoding)
        {
            Ok(report) => {
                let count = report.token_count;
                let vars = report.template_vars.clone();
                (Some(ExactTokenSummary::from(report)), count, vars)
            }
            Err(_) => (
                None,
                count_tokens_for_chunking(md, encoding),
                extract_template_vars(md),
            ),
        };

        #[cfg(not(feature = "tokens"))]
        let (exact_token_report, estimated_tokens, template_vars) = (
            None::<ExactTokenSummary>,
            count_tokens_for_chunking(md, encoding),
            extract_template_vars(md),
        );

        let suggested_chunk_tokens = if estimated_tokens > SUGGEST_CHUNKING_TOKEN_THRESHOLD {
            Some(1024)
        } else {
            None
        };

        let outline = if args.include_outline.unwrap_or(true) {
            let mut entries = Vec::new();
            for block in &output.document.blocks {
                match block {
                    Block::Heading { level, text } => {
                        let clipped: String = text.trim().chars().take(120).collect();
                        if !clipped.is_empty() {
                            entries.push(OutlineEntry {
                                level: *level,
                                text: clipped,
                            });
                        }
                    }
                    Block::SectionBreak { label: Some(label) } => {
                        let clipped: String = label.trim().chars().take(120).collect();
                        if !clipped.is_empty() {
                            entries.push(OutlineEntry {
                                level: 2,
                                text: clipped,
                            });
                        }
                    }
                    _ => {}
                }
                if entries.len() >= MAX_OUTLINE_ENTRIES {
                    break;
                }
            }
            Some(entries)
        } else {
            None
        };

        let payload = AnalysisReport {
            source,
            format: output.document.meta.format.as_str().to_string(),
            title: output.document.meta.title,
            author: output.document.meta.author,
            page_count: output.document.meta.page_count,
            sha256: output.document.meta.sha256,
            char_count: output.report.char_count,
            line_count: output.report.line_count,
            cjk_count,
            latin_word_count,
            estimated_read_minutes,
            heading_count: output.report.heading_count,
            table_count: output.report.table_count,
            outline,
            exact_token_report,
            estimated_tokens,
            template_vars,
            total_redaction_hits: redaction_report.total_redactions,
            redaction_findings: redaction_report.findings,
            truncated: output.report.truncated,
            suggested_chunk_tokens,
            warnings: output.document.meta.warnings,
        };

        let json = serde_json::to_string_pretty(&payload)
            .map_err(|err| ErrorData::internal_error(format!("分析结果序列化失败：{err}"), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MarkbrewMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "markbrew",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "markbrew 离线文档转 Markdown MCP Server：先用 `analyze_markdown` 检查规模与脱敏风险，再按需使用 `convert_file`（限白名单根目录）或 `convert_text` 获取纯净 Markdown / 语义切块 JSON。",
            )
    }
}

/// 启动 `stdio` 模式 MCP Server（铁律：`stdout` 仅输出 JSON-RPC 帧，诊断日志全部写入 `stderr`）。
pub(crate) fn run_stdio_server(
    allow_roots: &[PathBuf],
    max_input_mb: usize,
    allow_hidden_keep: bool,
) -> Result<()> {
    let max_input_bytes = max_input_mb
        .checked_mul(1024 * 1024)
        .filter(|&n| n > 0)
        .context("--max-input-mb 必须为正整数且不能溢出。")?;

    let guard = RootGuard::from_cli_and_env(allow_roots)?;
    if guard.is_empty() {
        eprintln!(
            "warning: markbrew mcp 未配置 `--allow-root` 或 `MARKBREW_ALLOW_ROOTS`；`convert_file` 将拒绝所有本地文件读取（`convert_text` 与 `analyze_markdown` 内联模式仍可用）。"
        );
    }

    let server = MarkbrewMcpServer::new(guard, max_input_bytes, allow_hidden_keep);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("初始化 MCP async runtime 失败")?;

    runtime.block_on(async move {
        let service = server
            .serve(stdio())
            .await
            .map_err(|err| anyhow::anyhow!("MCP stdio 服务启动失败：{err}"))?;
        let _ = service
            .waiting()
            .await
            .map_err(|err| anyhow::anyhow!("MCP stdio 会话异常结束：{err}"))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_checks_root_guard_boundaries() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.tmp/tests")
            .join(format!("markbrew-guard-test-{}", std::process::id()));
        let allowed = base.join("allowed");
        let sibling = base.join("allowed-secret");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&allowed).expect("create allowed");
        fs::create_dir_all(&sibling).expect("create sibling");

        let ok_file = allowed.join("note.txt");
        let secret_file = sibling.join("secret.txt");
        fs::write(&ok_file, "ok").expect("write ok");
        fs::write(&secret_file, "secret").expect("write secret");

        let guard = RootGuard::from_cli_and_env(std::slice::from_ref(&allowed)).expect("guard");
        assert!(
            guard
                .resolve_allowed_file(&ok_file.to_string_lossy())
                .is_ok()
        );
        assert!(guard.resolve_allowed_file("note.txt").is_ok());
        assert!(
            guard
                .resolve_allowed_file(&secret_file.to_string_lossy())
                .is_err()
        );
        assert!(
            guard
                .resolve_allowed_file("../allowed-secret/secret.txt")
                .is_err()
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_symlink_escaping_allowed_root_when_supported() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../.tmp/tests")
            .join(format!("markbrew-symlink-test-{}", std::process::id()));
        let allowed = base.join("allowed");
        let outside = base.join("outside");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&allowed).expect("create allowed");
        fs::create_dir_all(&outside).expect("create outside");

        let outside_file = outside.join("secret.txt");
        fs::write(&outside_file, "secret").expect("write outside secret");
        let link_path = allowed.join("escape.txt");

        let created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside_file, &link_path)
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(&outside_file, &link_path)
            }
        };

        match created {
            Ok(()) => {
                let guard =
                    RootGuard::from_cli_and_env(std::slice::from_ref(&allowed)).expect("guard");
                let err = guard
                    .resolve_allowed_file(&link_path.to_string_lossy())
                    .expect_err("symlink escape must be rejected");
                assert!(err.contains("越权"), "unexpected err: {err}");
            }
            Err(err) => {
                eprintln!(
                    "skipping symlink escape assertion (environment disallowed symlink creation): {err}"
                );
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn empty_guard_rejects_local_file_reads() {
        let guard = RootGuard {
            allowed_roots: Vec::new(),
        };
        let err = guard
            .resolve_allowed_file("README.md")
            .expect_err("empty guard must reject");
        assert!(err.contains("allow-root"));
    }

    #[test]
    fn rejects_hidden_policy_keep_unless_server_allows_it() {
        let guard = RootGuard {
            allowed_roots: Vec::new(),
        };
        let locked = MarkbrewMcpServer::new(guard.clone(), 1024 * 1024, false);
        let err = locked
            .build_pipeline_options(ConvertParams {
                from: Some("html"),
                pages: None,
                strip_links: None,
                clean_cn: None,
                redact: None,
                chunk_tokens: None,
                chunk_parent_tokens: None,
                chunk_overlap: None,
                chunk_context: None,
                max_chars: None,
                preserve_tables: None,
                hidden_policy: Some("keep"),
                fail_on_hidden: None,
                exclude_notes: None,
                track_changes: None,
                text_only: true,
            })
            .expect_err("keep must be denied by default");
        assert!(err.contains("--allow-hidden-keep"));

        let unlocked = MarkbrewMcpServer::new(guard, 1024 * 1024, true);
        let opts = unlocked
            .build_pipeline_options(ConvertParams {
                from: Some("html"),
                pages: None,
                strip_links: None,
                clean_cn: None,
                redact: None,
                chunk_tokens: None,
                chunk_parent_tokens: None,
                chunk_overlap: None,
                chunk_context: None,
                max_chars: None,
                preserve_tables: None,
                hidden_policy: Some("keep"),
                fail_on_hidden: Some(true),
                exclude_notes: Some(true),
                track_changes: Some("markup"),
                text_only: true,
            })
            .expect("keep allowed with server flag");
        assert_eq!(opts.hidden_policy, HiddenPolicy::Keep);
        assert!(opts.fail_on_hidden);
        assert!(opts.exclude_notes);
        assert_eq!(opts.track_changes, TrackChangesMode::Markup);
    }

    #[test]
    fn formats_hidden_content_blocked_error_as_compact_json() {
        let err = CoreError::HiddenContentDetected {
            spec_count: 4,
            heuristic_count: 2,
            summary: String::from("no canary here"),
        };
        let res = MarkbrewMcpServer::format_convert_error(&err, "文档转换失败");
        assert_eq!(res.is_error, Some(true));
        let text = res.content[0]
            .as_text()
            .expect("text content block")
            .text
            .as_str();
        let val: serde_json::Value = serde_json::from_str(text).expect("compact json");
        assert_eq!(val["error_code"], "hidden_content_blocked");
        assert_eq!(val["spec_items"], 4);
        assert_eq!(val["heuristic_items"], 2);
    }
}

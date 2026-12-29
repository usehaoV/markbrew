mod batch;
mod inspect_cmd;
#[cfg(feature = "mcp")]
mod mcp;
#[cfg(feature = "ocr")]
mod ocr;

use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use markbrew_core::{
    CoreError, DEFAULT_OCR_CONCURRENCY, DEFAULT_OCR_MAX_PAGES, DEFAULT_OCR_MIN_CHARS, FormatKind,
    HiddenPolicy, Limits, PipelineOptions, PipelineOutput, TokenEncoding, TrackChangesMode,
    convert_bytes, convert_file,
};
#[cfg(feature = "ocr")]
use markbrew_core::{
    PdfOcrOptions, convert_bytes_with_ocr, convert_file_with_ocr, parse_page_ranges,
    plan_pdf_ocr_dry_run,
};

use crate::batch::{render_output, run_directory_batch, write_all_stdout_safe};
use crate::inspect_cmd::{InspectArgs, run_inspect};

const RAG_PRESET_CHUNK_TOKENS: usize = 512;
const RAG_PRESET_CHUNK_OVERLAP: usize = 64;

const EXIT_OK: u8 = 0;
const EXIT_RUNTIME_ERROR: u8 = 1;
const EXIT_USAGE_OR_PARSE_ERROR: u8 = 2;
const EXIT_UNSUPPORTED_OR_PROTECTED: u8 = 3;
const EXIT_NEEDS_OCR: u8 = 4;
const EXIT_HIDDEN_CONTENT_BLOCKED: u8 = 5;

#[derive(Debug)]
pub(crate) struct CliUsageError(pub(crate) String);

impl std::fmt::Display for CliUsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliUsageError {}

/// 隐藏内容处理策略命令行枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum HiddenPolicyArg {
    /// 保留全部抽取内容，但仍统计并告警
    Keep,
    /// 隔离规范确定不可见项（默认），启发式可疑项保留并告警
    Isolate,
    /// 规范隐藏项与启发式可疑项一并隔离
    Strict,
}

impl From<HiddenPolicyArg> for HiddenPolicy {
    fn from(arg: HiddenPolicyArg) -> Self {
        match arg {
            HiddenPolicyArg::Keep => Self::Keep,
            HiddenPolicyArg::Isolate => Self::Isolate,
            HiddenPolicyArg::Strict => Self::Strict,
        }
    }
}

/// DOCX 修订痕迹处理模式命令行枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum TrackChangesArg {
    /// 默认 Human-View：忽略 w:del / w:moveFrom，保留 w:ins / w:moveTo 净文本
    Accept,
    /// 显式审阅模式：以 CriticMarkup 标记输出增删与移动修订及作者／日期元数据
    Markup,
}

impl From<TrackChangesArg> for TrackChangesMode {
    fn from(arg: TrackChangesArg) -> Self {
        match arg {
            TrackChangesArg::Accept => Self::Accept,
            TrackChangesArg::Markup => Self::Markup,
        }
    }
}

/// 内置场景净化与切块预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Preset {
    /// 通用 LLM 阅读：剥离超链接并开启中文排版净化
    Llm,
    /// RAG 知识库切块：在 llm 基础上启用 YAML Frontmatter 与 512/64 语义切块
    Rag,
    /// 安全分享/外部喂料：在 llm 基础上启用 6 类零正则离线脱敏（隐藏策略保持默认 isolate）
    Safe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResolvedPipelineFlags {
    frontmatter: bool,
    strip_links: bool,
    clean_cn: bool,
    redact: bool,
    chunk_tokens: Option<usize>,
    chunk_overlap: usize,
    hidden_policy: HiddenPolicy,
}

#[allow(clippy::too_many_arguments)]
fn resolve_preset_flags(
    preset: Option<Preset>,
    frontmatter: bool,
    strip_links: bool,
    clean_cn: bool,
    redact: bool,
    chunk_tokens: Option<usize>,
    chunk_overlap: Option<usize>,
    hidden_policy: Option<HiddenPolicyArg>,
) -> ResolvedPipelineFlags {
    let (
        p_frontmatter,
        p_strip_links,
        p_clean_cn,
        p_redact,
        p_chunk_tokens,
        p_chunk_overlap,
        p_hidden_policy,
    ) = match preset {
        None => (
            false,
            false,
            false,
            false,
            None,
            None,
            HiddenPolicy::default(),
        ),
        Some(Preset::Llm) => (
            false,
            true,
            true,
            false,
            None,
            None,
            HiddenPolicy::default(),
        ),
        Some(Preset::Rag) => (
            true,
            true,
            true,
            false,
            Some(RAG_PRESET_CHUNK_TOKENS),
            Some(RAG_PRESET_CHUNK_OVERLAP),
            HiddenPolicy::default(),
        ),
        Some(Preset::Safe) => (false, true, true, true, None, None, HiddenPolicy::Isolate),
    };

    let effective_chunk_tokens = chunk_tokens.or(p_chunk_tokens);
    // 仅在用户未显式覆盖 `--chunk-tokens` 时才自动带出预设的 overlap，避免手动调小上限时冲突报错。
    let effective_chunk_overlap = match (chunk_overlap, chunk_tokens, p_chunk_overlap) {
        (Some(ov), _, _) => ov,
        (None, None, Some(ov)) => ov,
        _ => 0,
    };

    ResolvedPipelineFlags {
        frontmatter: frontmatter || p_frontmatter,
        strip_links: strip_links || p_strip_links,
        clean_cn: clean_cn || p_clean_cn,
        redact: redact || p_redact,
        chunk_tokens: effective_chunk_tokens,
        chunk_overlap: effective_chunk_overlap,
        hidden_policy: hidden_policy
            .map(HiddenPolicy::from)
            .unwrap_or(p_hidden_policy),
    }
}

/// 支持的输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum OutputFormat {
    Md,
    Json,
    Jsonl,
}

impl OutputFormat {
    pub(crate) const fn extension(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Json => "json",
            Self::Jsonl => "jsonl",
        }
    }
}

/// Pour in messy docs. Brew pure Markdown for LLMs.
#[derive(Debug, Parser)]
#[command(
    name = "markbrew",
    version,
    about,
    args_conflicts_with_subcommands = true
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// 输入文件或目录路径；传入 `-` 或在管道模式下省略则从标准输入读取
    #[arg(value_name = "INPUT")]
    input: Option<String>,

    /// 单文件模式下将结果写入指定文件（默认输出至 stdout）
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// 目录批处理模式下的输出根目录（按源目录相对路径镜像落盘）
    #[arg(long, value_name = "DIR")]
    output_dir: Option<PathBuf>,

    /// 输出格式：md（默认）/ json（结构化元数据与切块）/ jsonl（逐块或逐文档流式 JSONL）
    #[arg(long, value_enum, default_value_t = OutputFormat::Md)]
    format: OutputFormat,

    /// 显式指定输入格式（docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt），常用于 stdin
    #[arg(long, value_name = "FORMAT")]
    from: Option<String>,

    /// 仅提取指定 PDF 页码范围（1 起始，如 `--pages 1-3,5`）
    #[arg(long, value_name = "RANGE")]
    pages: Option<String>,

    /// 场景预设：llm（去链 + 中文净化）/ rag（llm + frontmatter + 512/64 切块）/ safe（llm + 脱敏）
    #[arg(long, value_enum)]
    preset: Option<Preset>,

    /// 在 Markdown 输出顶部附加 YAML Frontmatter 元数据块（默认关闭，JSON / JSONL 始终携带元数据）
    #[arg(long)]
    frontmatter: bool,

    /// 按标题与章节边界执行语义切块并指定单块 Token 上限
    #[arg(long, value_name = "TOKENS")]
    chunk_tokens: Option<usize>,

    /// 启用父子块切块并指定父块 Token 上限（需配合 `--chunk-tokens` 使用且严格大于 `--chunk-tokens`）
    #[arg(long, value_name = "TOKENS")]
    chunk_parent_tokens: Option<usize>,

    /// 相邻切块之间保留的安全文本重叠 Token 数（需配合 `--chunk-tokens` 或 `--preset rag` 使用）
    #[arg(long, value_name = "TOKENS")]
    chunk_overlap: Option<usize>,

    /// 在每个语义切块开头注入标题面包屑上下文头（`[上下文：H1 > H2]`，需配合 `--chunk-tokens` 或 `--preset rag` 使用）
    #[arg(long)]
    chunk_context: bool,

    /// 目录批处理文件匹配规则，可重复传入（如 `--glob '*.pdf' --glob '!draft/*'`）
    #[arg(long, value_name = "PATTERN")]
    glob: Vec<String>,

    /// 目录批处理时忽略 `.gitignore` 与 `.ignore` 规则
    #[arg(long)]
    no_ignore: bool,

    /// 目录批处理遇到首个解析或 IO 错误时立即中止
    #[arg(long)]
    fail_fast: bool,

    /// 目录批处理模式下仅预览将要转换的文件与目标路径，不写盘、不创建输出目录
    #[arg(long)]
    dry_run: bool,

    /// 剥离 Markdown 超链接，仅保留可读文本
    #[arg(long)]
    strip_links: bool,

    /// 开启中文排版净化（破折号、标点、中英空格与空白清理，自动保护代码块与链接）
    #[arg(long)]
    clean_cn: bool,

    /// 开启 6 类零正则离线敏感信息脱敏（API Key / JWT / 邮箱 / 手机号 / 身份证 / 内网 IP）
    #[arg(long)]
    redact: bool,

    /// 隐藏内容处理策略：keep / isolate（默认）/ strict
    #[arg(long, value_enum, value_name = "POLICY")]
    hidden_policy: Option<HiddenPolicyArg>,

    /// 检测到拦截范围内隐藏内容时拒绝输出并返回退出码 5
    #[arg(long)]
    fail_on_hidden: bool,

    /// 在 JSON 报告的 hidden findings 中附带预览片段（开启 `--redact` 时强制脱敏）
    #[arg(long)]
    show_hidden: bool,

    /// 排除 PPTX 演讲者备注（默认保留）
    #[arg(long)]
    exclude_notes: bool,

    /// DOCX 修订痕迹处理模式：accept（默认 Human-View）/ markup（CriticMarkup 审阅标记）
    #[arg(
        long,
        value_enum,
        default_value_t = TrackChangesArg::Accept,
        value_name = "MODE"
    )]
    track_changes: TrackChangesArg,

    /// 输出 BPE Token 统计与主流模型上下文／费用估算（写入 stderr，不污染 stdout）
    #[arg(long)]
    tokens: bool,

    /// Token 分词编码（o200k_base 或 cl100k_base）
    #[arg(long, default_value = "o200k_base", value_name = "ENCODING")]
    encoding: String,

    /// 将表格降级为普通竖线分隔行，不输出 Markdown 表格语法
    #[arg(long)]
    no_tables: bool,

    /// 最大单次输入体积上限（单位：MiB，默认 64）
    #[arg(long, default_value_t = 64, value_name = "MIB")]
    max_input_mb: usize,

    /// 显式启用外部 OCR 路由的适配器名称（需启用 `ocr` feature，可选 `openai-compat` / `mineru` / `cmd`）
    #[arg(long, value_name = "PROVIDER")]
    ocr_provider: Option<String>,

    /// 本地外部 OCR 可执行文件路径或命令名（配合 `--ocr-provider cmd` 使用，不经 shell）
    #[arg(long, value_name = "PROGRAM")]
    ocr_cmd: Option<String>,

    /// 传给 `--ocr-cmd` 的参数，可重复传入并支持 `{input}` / `{page}` / `{mime}` 占位符
    #[arg(long, value_name = "ARG", allow_hyphen_values = true)]
    ocr_cmd_arg: Vec<String>,

    /// 外部 OCR 服务端点基础 URL（如 `http://localhost:11434/v1` 或 `https://...`）
    #[arg(long, value_name = "URL")]
    ocr_base_url: Option<String>,

    /// 外部 OCR 使用的模型名称
    #[arg(long, value_name = "MODEL")]
    ocr_model: Option<String>,

    /// 读取 OCR API Key 的环境变量名（未指定时：`openai-compat` 默认 `OPENAI_API_KEY`，`mineru` 默认 `MINERU_API_KEY`）
    #[arg(long, value_name = "ENV")]
    ocr_api_key_env: Option<String>,

    /// 覆写内置 OCR 提示词
    #[arg(long, value_name = "PROMPT")]
    ocr_prompt: Option<String>,

    /// 判定为扫描页的去空白字符数阈值（低于该值且含图像对象时触发 OCR）
    #[arg(long, default_value_t = DEFAULT_OCR_MIN_CHARS, value_name = "CHARS")]
    ocr_min_chars: usize,

    /// 单次 PDF 允许 OCR 的最大扫描页数（默认 20，防止误烧费用）
    #[arg(long, default_value_t = DEFAULT_OCR_MAX_PAGES, value_name = "PAGES")]
    ocr_max_pages: usize,

    /// OCR 结果本地缓存目录（默认使用系统用户缓存目录）
    #[arg(long, value_name = "DIR")]
    ocr_cache_dir: Option<PathBuf>,

    /// 禁用 OCR 本地结果缓存
    #[arg(long)]
    no_ocr_cache: bool,

    /// 仅预估 PDF 待 OCR 扫描页与图像体积，不发出任何网络请求
    #[arg(long)]
    ocr_dry_run: bool,

    /// 静默模式：抑制非致命告警输出到 stderr
    #[arg(short, long)]
    quiet: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// 启动 stdio 模式 MCP Server，供 AI Agent 客户端安全读取与分析文档
    Mcp(McpArgs),
    /// 离线轻量体检单文件或标准输入（格式、体量、ZIP 安全、PDF 文本层抽样与可选 `--deep` 统计）
    Inspect(InspectArgs),
    /// 生成主流 Shell 的命令行自动补全脚本（输出至 stdout）
    Completions(CompletionsArgs),
}

#[derive(Debug, Args)]
#[command(
    after_help = "快速启用示例：\n  PowerShell:  markbrew completions powershell | Out-String | Invoke-Expression\n  Zsh:         markbrew completions zsh > \"${fpath[1]}/_markbrew\"\n  Bash:        markbrew completions bash > ~/.local/share/bash-completion/completions/markbrew\n  Fish:        markbrew completions fish > ~/.config/fish/completions/markbrew.fish"
)]
pub(crate) struct CompletionsArgs {
    /// 目标 Shell 类型（bash / elvish / fish / powershell / zsh）
    #[arg(value_enum, value_name = "SHELL")]
    shell: Shell,
}

#[derive(Debug, Args)]
pub(crate) struct McpArgs {
    /// 允许 `convert_file` / `analyze_markdown` 读取的只读白名单根目录（可重复传入；也支持环境变量 `MARKBREW_ALLOW_ROOTS`）
    #[arg(long = "allow-root", value_name = "DIR")]
    allow_root: Vec<PathBuf>,

    /// 单次输入体积上限（单位：MiB，默认 64）
    #[arg(long, default_value_t = 64, value_name = "MIB")]
    max_input_mb: usize,

    /// 允许 MCP 工具调用方显式将 `hidden_policy` 降级为 `keep`（默认禁止，防提示注入绕过隔离）
    #[arg(long)]
    allow_hidden_keep: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::from(EXIT_OK),
        Err(err) => {
            let code = map_exit_code(&err);
            eprintln!("error: {err:#}");
            ExitCode::from(code)
        }
    }
}

fn map_exit_code(err: &anyhow::Error) -> u8 {
    if err.downcast_ref::<CliUsageError>().is_some() {
        return EXIT_USAGE_OR_PARSE_ERROR;
    }
    if let Some(core_err) = err.downcast_ref::<CoreError>() {
        if core_err.is_unsupported_or_protected() {
            return EXIT_UNSUPPORTED_OR_PROTECTED;
        }
        if matches!(core_err, CoreError::NeedsOcr { .. }) {
            return EXIT_NEEDS_OCR;
        }
        if matches!(core_err, CoreError::HiddenContentDetected { .. }) {
            return EXIT_HIDDEN_CONTENT_BLOCKED;
        }
        if matches!(
            core_err,
            CoreError::InvalidOption(_) | CoreError::ParseError { .. }
        ) {
            return EXIT_USAGE_OR_PARSE_ERROR;
        }
    }
    EXIT_RUNTIME_ERROR
}

fn run(cli: &Cli) -> Result<()> {
    match &cli.command {
        Some(Commands::Mcp(mcp_args)) => return run_mcp(mcp_args),
        Some(Commands::Inspect(inspect_args)) => return run_inspect(inspect_args),
        Some(Commands::Completions(comp_args)) => return run_completions(comp_args),
        None => {}
    }

    let resolved = resolve_preset_flags(
        cli.preset,
        cli.frontmatter,
        cli.strip_links,
        cli.clean_cn,
        cli.redact,
        cli.chunk_tokens,
        cli.chunk_overlap,
        cli.hidden_policy,
    );

    let format_override = match cli.from.as_deref() {
        Some(raw) => {
            let parsed = FormatKind::parse_label(raw).ok_or_else(|| {
                CliUsageError(format!(
                    "不支持的 --from 格式「{raw}」，可选 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt。"
                ))
            })?;
            Some(parsed)
        }
        None => None,
    };

    let token_encoding = TokenEncoding::parse_label(&cli.encoding)?;
    let max_input_bytes = cli
        .max_input_mb
        .checked_mul(1024 * 1024)
        .filter(|&n| n > 0)
        .ok_or_else(|| CliUsageError(String::from("--max-input-mb 必须为正整数且不能溢出。")))?;

    if resolved.chunk_tokens == Some(0) {
        return Err(CliUsageError(String::from("--chunk-tokens 必须为大于 0 的正整数。")).into());
    }
    if resolved.chunk_overlap > 0 && resolved.chunk_tokens.is_none() {
        return Err(CliUsageError(String::from(
            "使用 --chunk-overlap 时必须同时指定 --chunk-tokens。",
        ))
        .into());
    }
    if cli.chunk_context && resolved.chunk_tokens.is_none() {
        return Err(CliUsageError(String::from(
            "使用 --chunk-context 时必须同时指定 --chunk-tokens（或 --preset rag）。",
        ))
        .into());
    }
    if let Some(max_tokens) = resolved.chunk_tokens
        && resolved.chunk_overlap >= max_tokens
    {
        return Err(CliUsageError(format!(
            "--chunk-overlap ({}) 必须小于 --chunk-tokens ({max_tokens})。",
            resolved.chunk_overlap
        ))
        .into());
    }
    if let Some(parent_tokens) = cli.chunk_parent_tokens {
        if parent_tokens == 0 {
            return Err(CliUsageError(String::from(
                "--chunk-parent-tokens 必须为大于 0 的正整数。",
            ))
            .into());
        }
        let Some(child_tokens) = resolved.chunk_tokens else {
            return Err(CliUsageError(String::from(
                "使用 --chunk-parent-tokens 时必须同时指定 --chunk-tokens（或 --preset rag）。",
            ))
            .into());
        };
        if parent_tokens <= child_tokens {
            return Err(CliUsageError(format!(
                "--chunk-parent-tokens ({parent_tokens}) 必须大于 --chunk-tokens ({child_tokens})。"
            ))
            .into());
        }
    }

    let opts = PipelineOptions {
        format_override,
        pages: cli.pages.clone(),
        frontmatter: resolved.frontmatter,
        strip_links: resolved.strip_links,
        clean_cn: resolved.clean_cn,
        redact: resolved.redact,
        preserve_tables: !cli.no_tables,
        count_tokens: cli.tokens,
        token_encoding,
        chunk_tokens: resolved.chunk_tokens,
        chunk_parent_tokens: cli.chunk_parent_tokens,
        chunk_overlap: resolved.chunk_overlap,
        chunk_context: cli.chunk_context,
        hidden_policy: resolved.hidden_policy,
        fail_on_hidden: cli.fail_on_hidden,
        show_hidden: cli.show_hidden,
        exclude_notes: cli.exclude_notes,
        track_changes: TrackChangesMode::from(cli.track_changes),
        limits: Limits {
            max_input_bytes,
            ..Limits::default()
        },
        ..PipelineOptions::default()
    };

    if let Some(path_str) = cli.input.as_deref()
        && path_str != "-"
    {
        let input_path = PathBuf::from(path_str);
        if input_path.is_dir() {
            if cli.ocr_provider.is_some() || cli.ocr_dry_run {
                return Err(CliUsageError(String::from(
                    "当前版本外部 OCR 路由（`--ocr-provider` / `--ocr-dry-run`）仅支持单文件或标准输入模式。",
                ))
                .into());
            }
            return run_directory_batch(cli, &input_path, &opts);
        }
    }

    if cli.dry_run {
        return Err(CliUsageError(String::from("`--dry-run` 仅适用于目录批处理模式。")).into());
    }

    if cli.output_dir.is_some() {
        return Err(CliUsageError(String::from(
            "`--output-dir` 仅适用于目录批处理；单文件或标准输入请使用 `-o / --output`。",
        ))
        .into());
    }

    if cli.ocr_dry_run {
        return run_ocr_dry_run(cli, &opts);
    }

    if cli.ocr_provider.is_none() && (cli.ocr_cmd.is_some() || !cli.ocr_cmd_arg.is_empty()) {
        return Err(CliUsageError(String::from(
            "使用 `--ocr-cmd` / `--ocr-cmd-arg` 时必须显式指定 `--ocr-provider cmd`。",
        ))
        .into());
    }

    if let Some(ref provider_raw) = cli.ocr_provider {
        let output = run_with_ocr(cli, provider_raw, &opts)?;
        let rendered = render_output(cli.format, &output, !cli.no_tables)?;
        write_rendered(cli.output.as_deref(), &rendered)?;
        print_diagnostics(cli, &resolved, &output);
        return Ok(());
    }

    let output = match cli.input.as_deref() {
        Some("-") => {
            let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
            convert_bytes("stdin", &bytes, &opts)?
        }
        Some(path_str) => {
            let path = PathBuf::from(path_str);
            convert_file(&path, &opts)
                .with_context(|| format!("处理输入文件失败：{}", path.display()))?
        }
        None => {
            if io::stdin().is_terminal() {
                return Err(CliUsageError(String::from(
                    "未提供输入路径，且标准输入为交互终端。请传入文件／目录路径、`-` 或通过管道输入内容（运行 `markbrew --help` 查看用法）。",
                ))
                .into());
            }
            let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
            convert_bytes("stdin", &bytes, &opts)?
        }
    };

    let rendered = render_output(cli.format, &output, !cli.no_tables)?;
    write_rendered(cli.output.as_deref(), &rendered)?;
    print_diagnostics(cli, &resolved, &output);
    Ok(())
}

fn run_ocr_dry_run(cli: &Cli, opts: &PipelineOptions) -> Result<()> {
    #[cfg(feature = "ocr")]
    {
        let (source_name, bytes) = match cli.input.as_deref() {
            Some("-") => (
                String::from("stdin"),
                read_stdin_limited(opts.limits.max_input_bytes)?,
            ),
            Some(path_str) => {
                let path = PathBuf::from(path_str);
                let data = fs::read(&path)
                    .with_context(|| format!("读取输入文件失败：{}", path.display()))?;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("untitled")
                    .to_string();
                (name, data)
            }
            None => {
                if io::stdin().is_terminal() {
                    return Err(CliUsageError(String::from(
                        "未提供输入路径，且标准输入为交互终端。请传入 PDF 路径或通过管道输入。",
                    ))
                    .into());
                }
                (
                    String::from("stdin"),
                    read_stdin_limited(opts.limits.max_input_bytes)?,
                )
            }
        };
        let parsed_pages = match opts.pages.as_deref() {
            Some(raw) => Some(parse_page_ranges(raw)?),
            None => None,
        };
        let report = plan_pdf_ocr_dry_run(
            &bytes,
            &opts.limits,
            parsed_pages.as_deref(),
            cli.ocr_min_chars,
        )?;
        let text = ocr::format_dry_run_report(&source_name, &report);
        write_rendered(cli.output.as_deref(), &text)?;
        Ok(())
    }
    #[cfg(not(feature = "ocr"))]
    {
        let _ = (cli, opts);
        Err(CliUsageError(String::from(
            "当前二进制构建未启用 `ocr` 特性，请使用 `--features ocr` 重新编译后重试。",
        ))
        .into())
    }
}

fn run_with_ocr(cli: &Cli, provider_raw: &str, opts: &PipelineOptions) -> Result<PipelineOutput> {
    #[cfg(feature = "ocr")]
    {
        if cli.ocr_max_pages == 0 {
            return Err(
                CliUsageError(String::from("`--ocr-max-pages` 必须为大于 0 的正整数。")).into(),
            );
        }
        let kind = ocr::OcrProviderKind::parse_label(provider_raw).map_err(CliUsageError)?;
        let base_url = cli.ocr_base_url.as_deref().unwrap_or("");
        let model = cli.ocr_model.as_deref().unwrap_or("");
        let provider = ocr::build_provider(ocr::OcrBuildParams {
            kind,
            base_url,
            model,
            api_key_env: cli.ocr_api_key_env.as_deref().unwrap_or(""),
            prompt_override: cli.ocr_prompt.as_deref(),
            cmd_program: cli.ocr_cmd.as_deref().unwrap_or(""),
            cmd_args: &cli.ocr_cmd_arg,
            cache_dir: cli.ocr_cache_dir.as_ref(),
            no_cache: cli.no_ocr_cache,
        })?;
        let ocr_opts = PdfOcrOptions {
            min_chars: cli.ocr_min_chars,
            max_pages: cli.ocr_max_pages,
            concurrency: DEFAULT_OCR_CONCURRENCY,
            provider: &provider,
        };
        match cli.input.as_deref() {
            Some("-") => {
                let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
                convert_bytes_with_ocr("stdin", &bytes, opts, Some(&ocr_opts)).map_err(Into::into)
            }
            Some(path_str) => {
                let path = PathBuf::from(path_str);
                convert_file_with_ocr(&path, opts, Some(&ocr_opts))
                    .with_context(|| format!("处理输入文件失败：{}", path.display()))
            }
            None => {
                if io::stdin().is_terminal() {
                    return Err(CliUsageError(String::from(
                        "未提供输入路径，且标准输入为交互终端。请传入 PDF 路径、`-` 或通过管道输入。",
                    ))
                    .into());
                }
                let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
                convert_bytes_with_ocr("stdin", &bytes, opts, Some(&ocr_opts)).map_err(Into::into)
            }
        }
    }
    #[cfg(not(feature = "ocr"))]
    {
        let _ = (cli, provider_raw, opts, DEFAULT_OCR_CONCURRENCY);
        Err(CliUsageError(String::from(
            "当前二进制构建未启用 `ocr` 特性，请使用 `--features ocr` 重新编译后重试。",
        ))
        .into())
    }
}

fn run_completions(args: &CompletionsArgs) -> Result<()> {
    let mut cmd = Cli::command();
    let mut buf = Vec::new();
    clap_complete::generate(args.shell, &mut cmd, "markbrew", &mut buf);
    let _ = write_all_stdout_safe(&buf)?;
    Ok(())
}

fn run_mcp(args: &McpArgs) -> Result<()> {
    #[cfg(feature = "mcp")]
    {
        mcp::run_stdio_server(&args.allow_root, args.max_input_mb, args.allow_hidden_keep)
    }
    #[cfg(not(feature = "mcp"))]
    {
        let _ = args;
        Err(CliUsageError(String::from(
            "当前二进制构建未启用 `mcp` 特性，请使用默认构建或开启 `--features mcp` 后重试。",
        ))
        .into())
    }
}

fn read_stdin_limited(max_bytes: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    io::stdin()
        .take(limit)
        .read_to_end(&mut buf)
        .context("读取标准输入失败")?;
    if buf.len() > max_bytes {
        return Err(CoreError::InputTooLarge {
            limit: max_bytes,
            actual: buf.len(),
        }
        .into());
    }
    Ok(buf)
}

fn write_rendered(output_path: Option<&std::path::Path>, rendered: &str) -> Result<()> {
    let mut content = String::with_capacity(rendered.len() + 1);
    content.push_str(rendered);
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }

    match output_path {
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .with_context(|| format!("创建输出父目录失败：{}", parent.display()))?;
            }
            fs::write(path, content)
                .with_context(|| format!("写入输出文件失败：{}", path.display()))?;
        }
        None => {
            let _ = write_all_stdout_safe(content.as_bytes())?;
        }
    }
    Ok(())
}

pub(crate) fn write_stdout_line_safe(line: &str) -> Result<bool> {
    let mut content = String::with_capacity(line.len() + 1);
    content.push_str(line);
    if !content.ends_with('\n') {
        content.push('\n');
    }
    write_all_stdout_safe(content.as_bytes())
}

fn print_diagnostics(cli: &Cli, resolved: &ResolvedPipelineFlags, output: &PipelineOutput) {
    if !cli.quiet {
        for warning in &output.document.meta.warnings {
            eprintln!("warning: {warning}");
        }
    }

    if let Some(ref chunks) = output.chunks
        && !cli.quiet
    {
        eprintln!(
            "[markbrew] chunked into {} chunk(s) (max={} overlap={} context={})",
            chunks.len(),
            resolved.chunk_tokens.unwrap_or(0),
            resolved.chunk_overlap,
            if cli.chunk_context { "on" } else { "off" }
        );
    }

    if let Some(ref tokens) = output.report.tokens {
        eprintln!(
            "[markbrew] format={} chars={} cjk={} tokens={} ({}) ratio={:.2} chars/tok elapsed={:.2}ms",
            output.document.meta.format,
            tokens.char_count,
            tokens.cjk_count,
            tokens.token_count,
            tokens.encoding,
            tokens.chars_per_token,
            output.report.elapsed_us as f64 / 1000.0
        );
        for est in &tokens.model_estimates {
            eprintln!(
                "  - {:<14} ctx {:>4}: {:>6.3}% | est input: ${:.6} (¥{:.6})",
                est.name, est.context_label, est.context_pct, est.est_input_usd, est.est_input_cny
            );
        }
    }

    if !cli.quiet
        && let Some(ref redaction) = output.report.redaction
        && redaction.total_redactions > 0
    {
        let summary = redaction
            .findings
            .iter()
            .map(|f| format!("{}={}", f.kind, f.count))
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "[markbrew] redacted {} item(s): {summary}",
            redaction.total_redactions
        );
    }

    if !cli.quiet {
        if let Some(ref hidden) = output.report.hidden {
            let mode_suffix = hidden
                .body_filtering
                .as_deref()
                .map(|m| format!(" mode={m}"))
                .unwrap_or_default();
            eprintln!(
                "[markbrew] hidden: policy={} spec={} isolated={} suspects={}{mode_suffix}",
                hidden.policy.as_str(),
                hidden.spec_detected_items,
                hidden.isolated_items,
                hidden.kept_suspect_items
            );
        }
        if cli.show_hidden && cli.format != OutputFormat::Json {
            eprintln!(
                "hint: --show-hidden 预览片段仅在 --format json 报告中输出，Markdown/JSONL 正文不附隐藏原文。"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_presets_and_explicit_overrides() {
        let llm = resolve_preset_flags(
            Some(Preset::Llm),
            false,
            false,
            false,
            false,
            None,
            None,
            None,
        );
        assert!(llm.strip_links && llm.clean_cn && !llm.frontmatter && !llm.redact);
        assert_eq!(llm.chunk_tokens, None);
        assert_eq!(llm.chunk_overlap, 0);
        assert_eq!(llm.hidden_policy, HiddenPolicy::Isolate);

        let safe = resolve_preset_flags(
            Some(Preset::Safe),
            false,
            false,
            false,
            false,
            None,
            None,
            None,
        );
        assert!(safe.strip_links && safe.clean_cn && safe.redact && !safe.frontmatter);
        assert_eq!(safe.hidden_policy, HiddenPolicy::Isolate);

        let safe_keep = resolve_preset_flags(
            Some(Preset::Safe),
            false,
            false,
            false,
            false,
            None,
            None,
            Some(HiddenPolicyArg::Keep),
        );
        assert_eq!(safe_keep.hidden_policy, HiddenPolicy::Keep);

        let rag = resolve_preset_flags(
            Some(Preset::Rag),
            false,
            false,
            false,
            false,
            None,
            None,
            None,
        );
        assert!(rag.strip_links && rag.clean_cn && rag.frontmatter && !rag.redact);
        assert_eq!(rag.chunk_tokens, Some(512));
        assert_eq!(rag.chunk_overlap, 64);

        // 显式覆盖 `--chunk-tokens` 且未指定 `--chunk-overlap` 时，不带出预设 64 避免小块冲突
        let rag_small = resolve_preset_flags(
            Some(Preset::Rag),
            false,
            false,
            false,
            false,
            Some(32),
            None,
            None,
        );
        assert_eq!(rag_small.chunk_tokens, Some(32));
        assert_eq!(rag_small.chunk_overlap, 0);

        // 显式指定 `--chunk-overlap 0` 可关闭预设重叠
        let rag_no_overlap = resolve_preset_flags(
            Some(Preset::Rag),
            false,
            false,
            false,
            false,
            None,
            Some(0),
            None,
        );
        assert_eq!(rag_no_overlap.chunk_tokens, Some(512));
        assert_eq!(rag_no_overlap.chunk_overlap, 0);

        // 正向叠加 `--redact`
        let rag_safe = resolve_preset_flags(
            Some(Preset::Rag),
            false,
            false,
            false,
            true,
            None,
            None,
            None,
        );
        assert!(rag_safe.redact && rag_safe.frontmatter);
    }

    #[test]
    fn maps_hidden_content_detected_to_exit_code_5_through_context() {
        let base_err: anyhow::Error = CoreError::HiddenContentDetected {
            spec_count: 2,
            heuristic_count: 1,
            summary: String::from("blocked"),
        }
        .into();
        let wrapped = base_err.context("批处理快速失败：a.docx");
        assert_eq!(map_exit_code(&wrapped), EXIT_HIDDEN_CONTENT_BLOCKED);
        assert_eq!(EXIT_HIDDEN_CONTENT_BLOCKED, 5);
    }
}

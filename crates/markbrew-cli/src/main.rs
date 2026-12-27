mod batch;
#[cfg(feature = "mcp")]
mod mcp;

use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use markbrew_core::{
    CoreError, FormatKind, Limits, PipelineOptions, PipelineOutput, TokenEncoding, convert_bytes,
    convert_file,
};

use crate::batch::{render_output, run_directory_batch, write_all_stdout_safe};

const EXIT_OK: u8 = 0;
const EXIT_RUNTIME_ERROR: u8 = 1;
const EXIT_USAGE_OR_PARSE_ERROR: u8 = 2;
const EXIT_UNSUPPORTED_OR_PROTECTED: u8 = 3;
const EXIT_NEEDS_OCR: u8 = 4;

#[derive(Debug)]
pub(crate) struct CliUsageError(pub(crate) String);

impl std::fmt::Display for CliUsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliUsageError {}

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

    /// 显式指定输入格式（docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / txt），常用于 stdin
    #[arg(long, value_name = "FORMAT")]
    from: Option<String>,

    /// 仅提取指定 PDF 页码范围（1 起始，如 `--pages 1-3,5`）
    #[arg(long, value_name = "RANGE")]
    pages: Option<String>,

    /// 在 Markdown 输出顶部附加 YAML Frontmatter 元数据块（默认关闭，JSON / JSONL 始终携带元数据）
    #[arg(long)]
    frontmatter: bool,

    /// 按标题与章节边界执行语义切块并指定单块 Token 上限
    #[arg(long, value_name = "TOKENS")]
    chunk_tokens: Option<usize>,

    /// 相邻切块之间保留的安全文本重叠 Token 数（需配合 `--chunk-tokens` 使用）
    #[arg(long, default_value_t = 0, value_name = "TOKENS")]
    chunk_overlap: usize,

    /// 目录批处理文件匹配规则，可重复传入（如 `--glob '*.pdf' --glob '!draft/*'`）
    #[arg(long, value_name = "PATTERN")]
    glob: Vec<String>,

    /// 目录批处理时忽略 `.gitignore` 与 `.ignore` 规则
    #[arg(long)]
    no_ignore: bool,

    /// 目录批处理遇到首个解析或 IO 错误时立即中止
    #[arg(long)]
    fail_fast: bool,

    /// 剥离 Markdown 超链接，仅保留可读文本
    #[arg(long)]
    strip_links: bool,

    /// 开启中文排版净化（破折号、标点、中英空格与空白清理，自动保护代码块与链接）
    #[arg(long)]
    clean_cn: bool,

    /// 开启 6 类零正则离线敏感信息脱敏（API Key / JWT / 邮箱 / 手机号 / 身份证 / 内网 IP）
    #[arg(long)]
    redact: bool,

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

    /// 静默模式：抑制非致命告警输出到 stderr
    #[arg(short, long)]
    quiet: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// 启动 stdio 模式 MCP Server，供 AI Agent 客户端安全读取与分析文档
    Mcp(McpArgs),
}

#[derive(Debug, Args)]
pub(crate) struct McpArgs {
    /// 允许 `convert_file` / `analyze_markdown` 读取的只读白名单根目录（可重复传入；也支持环境变量 `MARKBREW_ALLOW_ROOTS`）
    #[arg(long = "allow-root", value_name = "DIR")]
    allow_root: Vec<PathBuf>,

    /// 单次输入体积上限（单位：MiB，默认 64）
    #[arg(long, default_value_t = 64, value_name = "MIB")]
    max_input_mb: usize,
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
    if let Some(Commands::Mcp(mcp_args)) = &cli.command {
        return run_mcp(mcp_args);
    }

    let format_override = match cli.from.as_deref() {
        Some(raw) => {
            let parsed = FormatKind::parse_label(raw).ok_or_else(|| {
                CliUsageError(format!(
                    "不支持的 --from 格式「{raw}」，可选 docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / txt。"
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

    if cli.chunk_tokens == Some(0) {
        return Err(CliUsageError(String::from("--chunk-tokens 必须为大于 0 的正整数。")).into());
    }
    if cli.chunk_overlap > 0 && cli.chunk_tokens.is_none() {
        return Err(CliUsageError(String::from(
            "使用 --chunk-overlap 时必须同时指定 --chunk-tokens。",
        ))
        .into());
    }
    if let Some(max_tokens) = cli.chunk_tokens
        && cli.chunk_overlap >= max_tokens
    {
        return Err(CliUsageError(format!(
            "--chunk-overlap ({}) 必须小于 --chunk-tokens ({max_tokens})。",
            cli.chunk_overlap
        ))
        .into());
    }

    let opts = PipelineOptions {
        format_override,
        pages: cli.pages.clone(),
        frontmatter: cli.frontmatter,
        strip_links: cli.strip_links,
        clean_cn: cli.clean_cn,
        redact: cli.redact,
        preserve_tables: !cli.no_tables,
        count_tokens: cli.tokens,
        token_encoding,
        chunk_tokens: cli.chunk_tokens,
        chunk_overlap: cli.chunk_overlap,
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
            return run_directory_batch(cli, &input_path, &opts);
        }
    }

    if cli.output_dir.is_some() {
        return Err(CliUsageError(String::from(
            "`--output-dir` 仅适用于目录批处理；单文件或标准输入请使用 `-o / --output`。",
        ))
        .into());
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
    print_diagnostics(cli, &output);
    Ok(())
}

fn run_mcp(args: &McpArgs) -> Result<()> {
    #[cfg(feature = "mcp")]
    {
        mcp::run_stdio_server(&args.allow_root, args.max_input_mb)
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

fn print_diagnostics(cli: &Cli, output: &PipelineOutput) {
    if !cli.quiet {
        for warning in &output.document.meta.warnings {
            eprintln!("warning: {warning}");
        }
    }

    if let Some(ref chunks) = output.chunks
        && !cli.quiet
    {
        eprintln!(
            "[markbrew] chunked into {} chunk(s) (max={} overlap={})",
            chunks.len(),
            cli.chunk_tokens.unwrap_or(0),
            cli.chunk_overlap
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
}

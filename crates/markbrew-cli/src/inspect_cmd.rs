use std::io::{self, IsTerminal};
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, ValueEnum};
use markbrew_core::{
    FormatKind, InspectOptions, InspectReport, Limits, TokenEncoding, build_hidden_blocked_error,
    inspect_bytes, inspect_file, should_fail_on_hidden,
};

use crate::{CliUsageError, read_stdin_limited, write_rendered};

/// `markbrew inspect` 输出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum InspectOutputFormat {
    Text,
    Json,
}

/// `markbrew inspect` 子命令参数。
#[derive(Debug, Args)]
pub(crate) struct InspectArgs {
    /// 输入文件路径；传入 `-` 或在管道模式下省略则从标准输入读取（不支持目录）
    #[arg(value_name = "INPUT")]
    input: Option<String>,

    /// 输出格式：text（默认紧凑诊断摘要）/ json（结构化 JSON）
    #[arg(long, value_enum, default_value_t = InspectOutputFormat::Text)]
    format: InspectOutputFormat,

    /// 显式指定输入格式（docx / xlsx / pptx / epub / odt / pdf / csv / html / json / xml / eml / rtf / ipynb / yaml / toml / log / txt）
    #[arg(long, value_name = "FORMAT")]
    from: Option<String>,

    /// 触发完整解析以输出字符数、大纲标题与 Token 统计（受 `tokens` 特性控制）
    #[arg(long)]
    deep: bool,

    /// 执行隐藏内容安全审计（全量扫描并报告规范/启发式计数，不回显正文）
    #[arg(long)]
    security: bool,

    /// 仅在 `--security` 模式下附带预览片段（开启 `--redact` 时强制脱敏）
    #[arg(long)]
    show_hidden: bool,

    /// 仅在 `--security` 模式下生效：检测到规范隐藏内容时照常输出报告并以退出码 5 退出
    #[arg(long)]
    fail_on_hidden: bool,

    /// 仅在 `--deep` 或 `--security` 模式下执行离线脱敏（保护正文统计与预览片段）
    #[arg(long)]
    redact: bool,

    /// 仅在 `--deep` 模式下限定 PDF 页码范围（1 起始，如 `--pages 1-3,5`）
    #[arg(long, value_name = "RANGE")]
    pages: Option<String>,

    /// Token 分词编码（o200k_base 或 cl100k_base）
    #[arg(long, default_value = "o200k_base", value_name = "ENCODING")]
    encoding: String,

    /// 最大单次输入体积上限（单位：MiB，默认 64）
    #[arg(long, default_value_t = 64, value_name = "MIB")]
    max_input_mb: usize,
}

pub(crate) fn run_inspect(args: &InspectArgs) -> Result<()> {
    if args.redact && !args.deep && !args.security {
        return Err(CliUsageError(String::from(
            "`inspect --redact` 仅在配合 `--deep` 或 `--security` 时生效。",
        ))
        .into());
    }
    if args.show_hidden && !args.security {
        return Err(CliUsageError(String::from(
            "`inspect --show-hidden` 仅在配合 `--security` 时生效。",
        ))
        .into());
    }
    if args.fail_on_hidden && !args.security {
        return Err(CliUsageError(String::from(
            "`inspect --fail-on-hidden` 仅在配合 `--security` 时生效。",
        ))
        .into());
    }

    let format_override = match args.from.as_deref() {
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

    let token_encoding = TokenEncoding::parse_label(&args.encoding)?;
    let max_input_bytes = args
        .max_input_mb
        .checked_mul(1024 * 1024)
        .filter(|&n| n > 0)
        .ok_or_else(|| CliUsageError(String::from("--max-input-mb 必须为正整数且不能溢出。")))?;

    let opts = InspectOptions {
        format_override,
        deep: args.deep,
        security: args.security,
        show_hidden: args.show_hidden,
        redact: args.redact,
        count_tokens: true,
        token_encoding,
        pages: args.pages.clone(),
        limits: Limits {
            max_input_bytes,
            ..Limits::default()
        },
    };

    let report = match args.input.as_deref() {
        Some("-") => {
            let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
            inspect_bytes("stdin", &bytes, &opts)?
        }
        Some(path_str) => {
            let path = PathBuf::from(path_str);
            if path.is_dir() {
                return Err(CliUsageError(String::from(
                    "`markbrew inspect` 仅支持单文件或标准输入，暂不支持目录。",
                ))
                .into());
            }
            inspect_file(&path, &opts)
                .with_context(|| format!("体检输入文件失败：{}", path.display()))?
        }
        None => {
            if io::stdin().is_terminal() {
                return Err(CliUsageError(String::from(
                    "未提供输入路径，且标准输入为交互终端。请传入文件路径、`-` 或通过管道输入内容。",
                ))
                .into());
            }
            let bytes = read_stdin_limited(opts.limits.max_input_bytes)?;
            inspect_bytes("stdin", &bytes, &opts)?
        }
    };

    let rendered = match args.format {
        InspectOutputFormat::Json => {
            serde_json::to_string_pretty(&report).context("序列化 inspect JSON 输出失败")?
        }
        InspectOutputFormat::Text => render_inspect_text(&report),
    };

    write_rendered(None, &rendered)?;

    if args.fail_on_hidden
        && let Some(ref sec) = report.security
        && let Some(ref hidden) = sec.hidden
        && should_fail_on_hidden(hidden, hidden.policy)
    {
        return Err(build_hidden_blocked_error(hidden).into());
    }

    Ok(())
}

pub(crate) fn render_inspect_text(report: &InspectReport) -> String {
    let mut lines = Vec::new();
    lines.push(format!("source: {}", report.source_name));
    lines.push(format!(
        "format: {}",
        report
            .format
            .map_or_else(|| String::from("UNKNOWN"), |f| f.to_string())
    ));
    lines.push(format!("size: {} bytes", report.input_bytes));
    lines.push(format!("sha256: {}", report.sha256));
    lines.push(format!("supported: {}", report.supported));
    if !report.feature_enabled {
        lines.push(String::from("feature_enabled: false"));
    }
    lines.push(format!("encrypted: {}", report.encrypted));
    lines.push(format!("needs_ocr: {}", report.needs_ocr));

    if let Some(ref title) = report.title {
        lines.push(format!("title: {title}"));
    }
    if let Some(ref author) = report.author {
        lines.push(format!("author: {author}"));
    }
    if let Some(ref created_at) = report.created_at {
        lines.push(format!("created_at: {created_at}"));
    }

    if let Some(ref pdf) = report.pdf {
        let text_layer = match pdf.text_layer_detected {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        };
        lines.push(format!(
            "pdf: pages={} sampled={} text_layer={text_layer}",
            pdf.page_count, pdf.sampled_pages
        ));
    }

    if let Some(ref zip) = report.zip {
        lines.push(format!(
            "zip: entries={} uncompressed={} bytes largest={} bytes encrypted={} exceeds_limits={}",
            zip.entry_count,
            zip.total_uncompressed_bytes,
            zip.largest_entry_bytes,
            zip.encrypted_entries,
            zip.exceeds_limits
        ));
    }

    if let Some(ref deep) = report.deep {
        lines.push(format!(
            "deep: elapsed={:.2}ms chars={} lines={} headings={} tables={} sections={}",
            deep.elapsed_us as f64 / 1000.0,
            deep.char_count,
            deep.line_count,
            deep.heading_count,
            deep.table_count,
            deep.section_count
        ));
        if let Some(ref tokens) = deep.tokens {
            lines.push(format!(
                "tokens: {} ({}) ratio={:.2} chars/tok",
                tokens.token_count, tokens.encoding, tokens.chars_per_token
            ));
        }
        if let Some(ref redaction) = deep.redaction {
            if redaction.total_redactions == 0 {
                lines.push(String::from("redaction: total=0"));
            } else {
                let summary = redaction
                    .findings
                    .iter()
                    .map(|f| format!("{}={}", f.kind, f.count))
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(format!(
                    "redaction: total={} ({summary})",
                    redaction.total_redactions
                ));
            }
        }
        if !deep.outline.is_empty() {
            lines.push(String::from("outline:"));
            for entry in &deep.outline {
                lines.push(format!("  - H{} {}", entry.level, entry.text));
            }
        }
    }

    if let Some(ref security) = report.security {
        match security.hidden {
            Some(ref hidden) => {
                let mode_suffix = hidden
                    .body_filtering
                    .as_deref()
                    .map(|m| format!(" mode={m}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "security: full_scan={} policy={} spec={} heuristic={} isolated={} suspects={}{mode_suffix}",
                    security.full_scan,
                    hidden.policy.as_str(),
                    hidden.spec_detected_items,
                    hidden.heuristic_detected_items,
                    hidden.isolated_items,
                    hidden.kept_suspect_items
                ));
            }
            None => {
                lines.push(format!(
                    "security: full_scan={} hidden=none",
                    security.full_scan
                ));
            }
        }
    }

    for warning in &report.warnings {
        lines.push(format!("warning: {warning}"));
    }
    if let Some(ref error) = report.error {
        lines.push(format!("error: {error}"));
    }

    lines.join("\n")
}

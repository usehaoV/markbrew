use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use markbrew_core::{
    CoreError, Emitter, JsonEmitter, JsonlEmitter, PipelineOptions, PipelineOutput, convert_bytes,
};
use rayon::prelude::*;

use crate::{Cli, CliUsageError, OutputFormat, write_stdout_line_safe};

struct BatchJob {
    abs_path: PathBuf,
    rel_source: String,
    target_rel_path: PathBuf,
}

enum JobOutcome {
    Converted {
        rel_source: String,
        target_rel_path: PathBuf,
        rendered: String,
        warnings: Vec<String>,
    },
    Failed {
        rel_source: String,
        error: anyhow::Error,
    },
    Aborted,
}

/// 面向单文件或批处理统一的格式渲染入口。
pub fn render_output(
    format: OutputFormat,
    output: &PipelineOutput,
    preserve_tables: bool,
) -> Result<String> {
    match format {
        OutputFormat::Md => Ok(output.markdown.clone()),
        OutputFormat::Json => JsonEmitter {
            pretty: true,
            preserve_tables,
        }
        .emit(&output.document, output.chunks.as_deref(), &output.report)
        .map_err(Into::into),
        OutputFormat::Jsonl => JsonlEmitter { preserve_tables }
            .emit(&output.document, output.chunks.as_deref(), &output.report)
            .map_err(Into::into),
    }
}

/// 执行 `ripgrep` 风格目录并发批处理（遵循 `.gitignore`、支持 `--glob`、`rayon` 并行与安全落盘护栏）。
pub fn run_directory_batch(cli: &Cli, input_dir: &Path, opts: &PipelineOptions) -> Result<()> {
    if cli.output.is_some() {
        return Err(CliUsageError(String::from(
            "输入为目录时不能使用 `-o / --output`；请改用 `--output-dir <DIR>` 或 `--format jsonl`。",
        ))
        .into());
    }

    if cli.output_dir.is_none() && cli.format != OutputFormat::Jsonl && !cli.dry_run {
        return Err(CliUsageError(String::from(
            "目录批处理需要显式指定 `--output-dir <DIR>`（镜像目录落盘）或 `--format jsonl`（流式输出至标准输出），以防污染源目录或终端刷屏。",
        ))
        .into());
    }

    let started = Instant::now();
    let canonical_output_dir = if let Some(ref out_dir) = cli.output_dir {
        if cli.dry_run {
            fs::canonicalize(out_dir).ok()
        } else {
            fs::create_dir_all(out_dir)
                .with_context(|| format!("创建输出目录失败：{}", out_dir.display()))?;
            fs::canonicalize(out_dir).ok()
        }
    } else {
        None
    };

    let (jobs, skipped_unsupported) =
        collect_batch_jobs(input_dir, cli, canonical_output_dir.as_deref())?;

    if cli.dry_run {
        let mut broken_pipe = false;
        for job in &jobs {
            if broken_pipe {
                break;
            }
            let line = if let Some(ref out_dir) = cli.output_dir {
                format!(
                    "{} -> {}",
                    job.rel_source,
                    out_dir.join(&job.target_rel_path).display()
                )
            } else if cli.format == OutputFormat::Jsonl {
                format!("{} -> stdout (jsonl)", job.rel_source)
            } else {
                job.rel_source.clone()
            };
            if !write_stdout_line_safe(&line)? {
                broken_pipe = true;
            }
        }
        if !cli.quiet {
            eprintln!(
                "[markbrew] dry-run: planned={} skipped={skipped_unsupported}",
                jobs.len()
            );
        }
        return Ok(());
    }

    if jobs.is_empty() {
        if !cli.quiet {
            eprintln!(
                "[markbrew] batch done: converted=0 skipped={skipped_unsupported} failed=0 elapsed={:.2}ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        return Ok(());
    }

    let aborted = AtomicBool::new(false);
    let format = cli.format;
    let preserve_tables = !cli.no_tables;
    let fail_fast = cli.fail_fast;

    let outcomes: Vec<JobOutcome> = jobs
        .par_iter()
        .map(|job| {
            if fail_fast && aborted.load(Ordering::Relaxed) {
                return JobOutcome::Aborted;
            }
            match process_single_job(job, opts, format, preserve_tables) {
                Ok((rendered, warnings)) => JobOutcome::Converted {
                    rel_source: job.rel_source.clone(),
                    target_rel_path: job.target_rel_path.clone(),
                    rendered,
                    warnings,
                },
                Err(error) => {
                    if fail_fast {
                        aborted.store(true, Ordering::Relaxed);
                    }
                    JobOutcome::Failed {
                        rel_source: job.rel_source.clone(),
                        error,
                    }
                }
            }
        })
        .collect();

    let mut converted_count = 0usize;
    let mut failed_items: Vec<(String, anyhow::Error)> = Vec::new();
    let mut broken_pipe = false;

    for outcome in outcomes {
        match outcome {
            JobOutcome::Converted {
                rel_source,
                target_rel_path,
                rendered,
                warnings,
            } => {
                if !cli.quiet {
                    for warning in warnings {
                        eprintln!("warning [{rel_source}]: {warning}");
                    }
                }
                if let Some(ref out_dir) = cli.output_dir {
                    let target_path = out_dir.join(&target_rel_path);
                    if let Some(parent) = target_path.parent() {
                        fs::create_dir_all(parent)
                            .with_context(|| format!("创建目标子目录失败：{}", parent.display()))?;
                    }
                    let mut content = rendered;
                    if !content.is_empty() && !content.ends_with('\n') {
                        content.push('\n');
                    }
                    fs::write(&target_path, content).with_context(|| {
                        format!("写入批处理输出文件失败：{}", target_path.display())
                    })?;
                } else if !broken_pipe
                    && !rendered.is_empty()
                    && !write_stdout_line_safe(&rendered)?
                {
                    broken_pipe = true;
                }
                converted_count += 1;
            }
            JobOutcome::Failed { rel_source, error } => {
                failed_items.push((rel_source, error));
            }
            JobOutcome::Aborted => {}
        }
    }

    let failed_count = failed_items.len();
    if !cli.quiet {
        for (rel_source, err) in &failed_items {
            eprintln!("error [{rel_source}]: {err:#}");
        }
        eprintln!(
            "[markbrew] batch done: converted={converted_count} skipped={skipped_unsupported} failed={failed_count} elapsed={:.2}ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    if !failed_items.is_empty() {
        let mut hidden_blocked_count = 0usize;
        let mut total_spec = 0usize;
        let mut total_heuristic = 0usize;
        for (_, err) in &failed_items {
            if let Some(CoreError::HiddenContentDetected {
                spec_count,
                heuristic_count,
                ..
            }) = err.downcast_ref::<CoreError>()
            {
                hidden_blocked_count += 1;
                total_spec = total_spec.saturating_add(*spec_count);
                total_heuristic = total_heuristic.saturating_add(*heuristic_count);
            }
        }

        let (first_source, first_err) = failed_items.into_iter().next().expect("non-empty");
        if fail_fast {
            return Err(first_err.context(format!("批处理快速失败：{first_source}")));
        }
        if hidden_blocked_count == failed_count {
            return Err(CoreError::HiddenContentDetected {
                spec_count: total_spec,
                heuristic_count: total_heuristic,
                summary: format!(
                    "批处理中有 {failed_count} 个文件触发隐藏内容策略拦截（首个失败：{first_source}）。"
                ),
            }
            .into());
        }
        return Err(anyhow!(
            "批处理完成，但有 {failed_count} 个文件转换失败（首个失败：{first_source}）。"
        ));
    }

    Ok(())
}

fn process_single_job(
    job: &BatchJob,
    opts: &PipelineOptions,
    format: OutputFormat,
    preserve_tables: bool,
) -> Result<(String, Vec<String>)> {
    let meta = fs::metadata(&job.abs_path)
        .with_context(|| format!("读取文件元数据失败：{}", job.rel_source))?;
    if meta.len() > opts.limits.max_input_bytes as u64 {
        return Err(CoreError::InputTooLarge {
            limit: opts.limits.max_input_bytes,
            actual: usize::try_from(meta.len()).unwrap_or(usize::MAX),
        }
        .into());
    }
    let bytes =
        fs::read(&job.abs_path).with_context(|| format!("读取文件失败：{}", job.rel_source))?;
    let output = convert_bytes(&job.rel_source, &bytes, opts)?;
    let rendered = render_output(format, &output, preserve_tables)?;
    Ok((rendered, output.document.meta.warnings))
}

fn collect_batch_jobs(
    input_dir: &Path,
    cli: &Cli,
    canonical_output_dir: Option<&Path>,
) -> Result<(Vec<BatchJob>, usize)> {
    let mut builder = WalkBuilder::new(input_dir);
    builder
        .git_ignore(!cli.no_ignore)
        .git_global(!cli.no_ignore)
        .git_exclude(!cli.no_ignore)
        .ignore(!cli.no_ignore)
        .parents(false)
        .require_git(false);

    if !cli.glob.is_empty() {
        let mut overrides = OverrideBuilder::new(input_dir);
        for pattern in &cli.glob {
            overrides
                .add(pattern)
                .map_err(|e| CliUsageError(format!("无效的 --glob 表达式「{pattern}」：{e}")))?;
        }
        let built = overrides
            .build()
            .map_err(|e| CliUsageError(format!("构建 --glob 过滤器失败：{e}")))?;
        builder.overrides(built);
    }

    let mut raw_paths: Vec<(PathBuf, PathBuf, String)> = Vec::new();
    let mut skipped_unsupported = 0usize;

    for entry_res in builder.build() {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                if !cli.quiet {
                    eprintln!("warning: 遍历目录项失败：{err}");
                }
                continue;
            }
        };

        let path = entry.path();
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }

        if let Some(out_dir) = canonical_output_dir
            && let Ok(canon) = fs::canonicalize(path)
            && canon.starts_with(out_dir)
        {
            continue;
        }

        if cli.from.is_none() && !is_supported_batch_extension(path) {
            skipped_unsupported += 1;
            continue;
        }

        let rel_path = path.strip_prefix(input_dir).unwrap_or(path).to_path_buf();
        let rel_source = normalize_rel_source(&rel_path);
        raw_paths.push((path.to_path_buf(), rel_path, rel_source));
    }

    // 按相对路径字典序排序，确保并发输出顺序确定可复现。
    raw_paths.sort_by(|a, b| a.2.cmp(&b.2));

    let ext = cli.format.extension();
    let mut stem_counts: HashMap<PathBuf, usize> = HashMap::with_capacity(raw_paths.len());
    for (_, rel_path, _) in &raw_paths {
        let candidate = rel_path.with_extension(ext);
        *stem_counts.entry(candidate).or_insert(0) += 1;
    }

    let jobs = raw_paths
        .into_iter()
        .map(|(abs_path, rel_path, rel_source)| {
            let default_target = rel_path.with_extension(ext);
            let target_rel_path = if stem_counts.get(&default_target).copied().unwrap_or(0) > 1 {
                let mut name = rel_path.file_name().unwrap_or_default().to_os_string();
                name.push(".");
                name.push(ext);
                rel_path.with_file_name(name)
            } else {
                default_target
            };
            BatchJob {
                abs_path,
                rel_source,
                target_rel_path,
            }
        })
        .collect();

    Ok((jobs, skipped_unsupported))
}

pub(crate) fn is_supported_batch_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "docx"
            | "xlsx"
            | "pptx"
            | "epub"
            | "odt"
            | "pdf"
            | "csv"
            | "tsv"
            | "html"
            | "htm"
            | "json"
            | "xml"
            | "eml"
            | "rtf"
            | "ipynb"
            | "yaml"
            | "yml"
            | "toml"
            | "log"
            | "txt"
            | "md"
            | "markdown"
    )
}

pub(crate) fn normalize_rel_source(rel_path: &Path) -> String {
    rel_path
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// 安全写入一行内容至 stdout，遇到 `BrokenPipe` 返回 `Ok(false)` 以便优雅中止而非 panic。
pub fn write_all_stdout_safe(bytes: &[u8]) -> Result<bool> {
    let mut stdout = io::stdout().lock();
    match stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(err) => Err(err).context("写入标准输出失败"),
    }
}

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use markbrew_core::text::sha256_hex;
use markbrew_core::{CoreError, OcrPageRequest, OcrProvider};

/// 单页本地 CLI OCR 默认超时（秒）。
pub const DEFAULT_CMD_TIMEOUT_SECS: u64 = 60;
/// 单页本地 CLI OCR `stdout` 安全上限（1 MiB）。
pub const MAX_CMD_STDOUT_BYTES: usize = 1024 * 1024;
/// 单页本地 CLI OCR `stderr` 诊断截取上限（4 KiB）。
pub const MAX_CMD_STDERR_BYTES: usize = 4096;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 本地外部 CLI OCR 钩子配置（直接 `Command::new`，不经过 shell）。
#[derive(Debug, Clone)]
pub(crate) struct CmdOcrConfig {
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    pub(crate) timeout: Duration,
    pub(crate) max_stdout_bytes: usize,
}

impl Default for CmdOcrConfig {
    fn default() -> Self {
        Self {
            program: String::new(),
            args: Vec::new(),
            timeout: Duration::from_secs(DEFAULT_CMD_TIMEOUT_SECS),
            max_stdout_bytes: MAX_CMD_STDOUT_BYTES,
        }
    }
}

/// 基于本机可执行文件的零联网 OCR 适配器（兼作未内置厂商的逃生舱）。
pub(crate) struct CmdOcrProvider {
    program: String,
    args: Vec<String>,
    timeout: Duration,
    max_stdout_bytes: usize,
    model_key: String,
}

impl CmdOcrProvider {
    pub(crate) fn new(config: CmdOcrConfig) -> Result<Self, CoreError> {
        let program = config.program.trim().to_string();
        if program.is_empty() {
            return Err(CoreError::InvalidOption(String::from(
                "使用 `--ocr-provider cmd` 时必须提供非空的 `--ocr-cmd <PROGRAM>`。",
            )));
        }

        // 用程序名 + 完整路径与参数摘要作为缓存键，避免切换参数（如 -l eng -> -l chi_sim）串缓存
        let basename = Path::new(&program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cmd");
        let mut sig_material = String::from(&program);
        for arg in &config.args {
            sig_material.push('\0');
            sig_material.push_str(arg);
        }
        let digest = sha256_hex(sig_material.as_bytes());
        let model_key = format!("{basename}:{}", &digest[..12]);

        Ok(Self {
            program,
            args: config.args,
            timeout: config.timeout,
            max_stdout_bytes: config.max_stdout_bytes,
            model_key,
        })
    }
}

impl OcrProvider for CmdOcrProvider {
    fn name(&self) -> &str {
        "cmd"
    }

    fn model(&self) -> &str {
        &self.model_key
    }

    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError> {
        let ext = match request.image.mime_type {
            "image/jpeg" => "jpg",
            _ => "png",
        };
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_path = std::env::temp_dir().join(format!(
            "markbrew_ocr_{}_{}_{}.{}",
            std::process::id(),
            request.page_number,
            seq,
            ext
        ));
        fs::write(&temp_path, &request.image.bytes).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("写入第 {} 页临时图像失败：{err}", request.page_number),
        })?;
        let _guard = TempFileGuard(temp_path.clone());

        let input_str = temp_path.to_string_lossy().to_string();
        let page_str = request.page_number.to_string();
        let expanded_args: Vec<String> = self
            .args
            .iter()
            .map(|arg| {
                arg.replace("{input}", &input_str)
                    .replace("{page}", &page_str)
                    .replace("{mime}", request.image.mime_type)
            })
            .collect();

        let mut child = Command::new(&self.program)
            .args(&expanded_args)
            .env("MARKBREW_OCR_INPUT", &input_str)
            .env("MARKBREW_OCR_PAGE", &page_str)
            .env("MARKBREW_OCR_MIME", request.image.mime_type)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "启动第 {} 页外部 OCR 命令 `{}` 失败：{err}",
                    request.page_number, self.program
                ),
            })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let max_stdout = self.max_stdout_bytes;

        let stdout_handle = thread::spawn(move || read_bounded(stdout_pipe, max_stdout));
        let stderr_handle = thread::spawn(move || read_bounded(stderr_pipe, MAX_CMD_STDERR_BYTES));

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(CoreError::ParseError {
                            format: "OCR",
                            detail: format!(
                                "第 {} 页外部 OCR 命令 `{}` 执行超时（>{}s）。",
                                request.page_number,
                                self.program,
                                self.timeout.as_secs()
                            ),
                        });
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(CoreError::ParseError {
                        format: "OCR",
                        detail: format!(
                            "等待第 {} 页外部 OCR 命令 `{}` 失败：{err}",
                            request.page_number, self.program
                        ),
                    });
                }
            }
        };

        let (stdout_bytes, stdout_overflow) =
            stdout_handle.join().unwrap_or_else(|_| (Vec::new(), false));
        let (stderr_bytes, _) = stderr_handle.join().unwrap_or_else(|_| (Vec::new(), false));

        if !status.success() {
            let stderr_snippet = String::from_utf8_lossy(&stderr_bytes);
            let stderr_trimmed = stderr_snippet.trim();
            let detail = if stderr_trimmed.is_empty() {
                format!(
                    "第 {} 页外部 OCR 命令 `{}` 返回非零状态（{status}）。",
                    request.page_number, self.program
                )
            } else {
                format!(
                    "第 {} 页外部 OCR 命令 `{}` 返回非零状态（{status}）：{stderr_trimmed}",
                    request.page_number, self.program
                )
            };
            return Err(CoreError::ParseError {
                format: "OCR",
                detail,
            });
        }

        if stdout_overflow {
            return Err(CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页外部 OCR 命令输出超过 {} 字节安全上限。",
                    request.page_number, self.max_stdout_bytes
                ),
            });
        }

        let text = String::from_utf8(stdout_bytes).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!(
                "第 {} 页外部 OCR 命令输出不是有效 UTF-8：{err}",
                request.page_number
            ),
        })?;
        Ok(text.trim().to_string())
    }
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn read_bounded(pipe: Option<impl Read>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut reader) = pipe else {
        return (Vec::new(), false);
    };
    let mut kept = Vec::new();
    let mut buf = [0u8; 4096];
    let mut overflow = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < limit {
                    let take = n.min(limit - kept.len());
                    kept.extend_from_slice(&buf[..take]);
                    if take < n {
                        overflow = true;
                    }
                } else {
                    overflow = true;
                }
            }
            Err(_) => break,
        }
    }
    (kept, overflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_program_and_hashes_args_in_model_key() {
        assert!(CmdOcrProvider::new(CmdOcrConfig::default()).is_err());

        let p1 = CmdOcrProvider::new(CmdOcrConfig {
            program: String::from("tesseract"),
            args: vec![
                String::from("{input}"),
                String::from("stdout"),
                String::from("-l"),
                String::from("eng"),
            ],
            ..CmdOcrConfig::default()
        })
        .expect("p1");
        let p2 = CmdOcrProvider::new(CmdOcrConfig {
            program: String::from("tesseract"),
            args: vec![
                String::from("{input}"),
                String::from("stdout"),
                String::from("-l"),
                String::from("chi_sim"),
            ],
            ..CmdOcrConfig::default()
        })
        .expect("p2");

        assert_eq!(p1.name(), "cmd");
        assert!(p1.model().starts_with("tesseract:"));
        assert_ne!(p1.model(), p2.model());
    }
}

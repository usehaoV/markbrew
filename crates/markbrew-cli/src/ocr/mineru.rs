use std::io::{Cursor, Read};
use std::thread;
use std::time::Duration;

use markbrew_core::{CoreError, OcrPageRequest, OcrProvider, normalize_ocr_markdown};
use serde_json::{Value, json};
use ureq::Agent;
use zip::ZipArchive;

use crate::ocr::openai_compat::{build_hardened_agent, redact_url_query, validate_ocr_url};

/// MinerU 官方云端 v4 API 默认基础地址。
pub const DEFAULT_MINERU_BASE_URL: &str = "https://mineru.net/api/v4";
/// MinerU v4 默认模型版本。
pub const DEFAULT_MINERU_MODEL: &str = "vlm";
/// MinerU API Key 默认环境变量名。
pub const DEFAULT_MINERU_API_KEY_ENV: &str = "MINERU_API_KEY";
/// 单次 HTTP 请求超时（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
/// 默认轮询间隔（秒）。
pub const DEFAULT_POLL_INTERVAL_SECS: u64 = 2;
/// 单页任务最大轮询次数。
pub const DEFAULT_MAX_POLL_ATTEMPTS: usize = 60;
/// API JSON 响应安全上限（1 MiB）。
pub const MAX_JSON_RESPONSE_BYTES: u64 = 1024 * 1024;
/// 结果 ZIP 压缩包下载上限（16 MiB）。
pub const MAX_ZIP_BYTES: u64 = 16 * 1024 * 1024;
/// 结果 ZIP 最大允许条目数（防 ZIP 炸弹）。
pub const MAX_ZIP_ENTRIES: usize = 128;
/// 提取的 Markdown 正文安全上限（1 MiB）。
pub const MAX_MARKDOWN_BYTES: usize = 1024 * 1024;

/// MinerU API v4 适配器配置。
#[derive(Debug, Clone)]
pub(crate) struct MinerUConfig {
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) api_key: Option<String>,
    pub(crate) timeout: Duration,
    pub(crate) poll_interval: Duration,
    pub(crate) max_poll_attempts: usize,
}

impl Default for MinerUConfig {
    fn default() -> Self {
        Self {
            base_url: String::from(DEFAULT_MINERU_BASE_URL),
            model: String::from(DEFAULT_MINERU_MODEL),
            api_key: None,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            poll_interval: Duration::from_secs(DEFAULT_POLL_INTERVAL_SECS),
            max_poll_attempts: DEFAULT_MAX_POLL_ATTEMPTS,
        }
    }
}

/// MinerU API v4 异步批量上传适配器：
/// `POST /file-urls/batch` -> `PUT <presigned>` -> 轮询 `GET /extract-results/batch/{batch_id}` -> 下载解包 ZIP 取 `.md`。
pub(crate) struct MinerUProvider {
    base_url: String,
    model: String,
    api_key: Option<String>,
    poll_interval: Duration,
    max_poll_attempts: usize,
    agent: Agent,
}

impl MinerUProvider {
    pub(crate) fn new(config: MinerUConfig) -> Result<Self, CoreError> {
        let raw_base = if config.base_url.trim().is_empty() {
            DEFAULT_MINERU_BASE_URL
        } else {
            config.base_url.as_str()
        };
        let base_url = validate_ocr_url(raw_base, "--ocr-base-url")?;
        let model = {
            let trimmed = config.model.trim();
            if trimmed.is_empty() {
                String::from(DEFAULT_MINERU_MODEL)
            } else {
                trimmed.to_string()
            }
        };
        let agent = build_hardened_agent(config.timeout);

        Ok(Self {
            base_url,
            model,
            api_key: config.api_key,
            poll_interval: config.poll_interval,
            max_poll_attempts: config.max_poll_attempts.max(1),
            agent,
        })
    }

    fn request_upload_url(&self, request: &OcrPageRequest) -> Result<(String, String), CoreError> {
        let ext = match request.image.mime_type {
            "image/jpeg" => "jpg",
            _ => "png",
        };
        let sha_prefix = &request.doc_sha256[..request.doc_sha256.len().min(8)];
        let payload = json!({
            "model_version": self.model,
            "enable_formula": true,
            "enable_table": true,
            "files": [
                {
                    "name": format!("page_{}.{}", request.page_number, ext),
                    "data_id": format!("{sha_prefix}_p{}", request.page_number),
                    "is_ocr": true
                }
            ]
        });
        let body_str = serde_json::to_string(&payload).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("序列化 MinerU 请求体失败：{err}"),
        })?;

        let url = format!("{}/file-urls/batch", self.base_url);
        let mut req = self.agent.post(&url).content_type("application/json");
        if let Some(ref key) = self.api_key {
            req = req.header("Authorization", &format!("Bearer {key}"));
        }

        let mut resp = req.send(&body_str).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!(
                "第 {} 页 MinerU 申请上传地址失败（endpoint={}，原因：{}）。",
                request.page_number,
                redact_url_query(&url),
                err
            ),
        })?;
        let raw_json = resp
            .body_mut()
            .with_config()
            .limit(MAX_JSON_RESPONSE_BYTES)
            .read_to_string()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!("第 {} 页 MinerU 响应读取失败：{err}", request.page_number),
            })?;

        let parsed: Value =
            serde_json::from_str(&raw_json).map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页 MinerU 响应不是合法 JSON：{err}",
                    request.page_number
                ),
            })?;
        check_mineru_code(&parsed, request.page_number, "申请上传地址")?;

        let batch_id = parsed
            .pointer("/data/batch_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页 MinerU 响应缺少 `data.batch_id`。",
                    request.page_number
                ),
            })?
            .to_string();

        let upload_url = parsed
            .pointer("/data/file_urls/0")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页 MinerU 响应缺少 `data.file_urls[0]`。",
                    request.page_number
                ),
            })?;
        let validated_upload_url = validate_ocr_url(upload_url, "MinerU file_urls[0]")?;

        Ok((batch_id, validated_upload_url))
    }

    fn upload_image(&self, upload_url: &str, request: &OcrPageRequest) -> Result<(), CoreError> {
        // 按 MinerU v4 官方说明：预签名 OSS PUT 严禁附带 Authorization 或多余 Content-Type 头，避免签名校验 403
        let resp = self
            .agent
            .put(upload_url)
            .send(&request.image.bytes[..])
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {} 页 MinerU 图像上传失败（url={}，原因：{}）。",
                    request.page_number,
                    redact_url_query(upload_url),
                    err
                ),
            })?;
        let _ = resp;
        Ok(())
    }

    fn poll_zip_url(&self, batch_id: &str, page_number: usize) -> Result<String, CoreError> {
        let poll_url = format!("{}/extract-results/batch/{batch_id}", self.base_url);
        for attempt in 0..self.max_poll_attempts {
            let mut req = self.agent.get(&poll_url);
            if let Some(ref key) = self.api_key {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            let mut resp = req.call().map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {page_number} 页 MinerU 轮询失败（batch_id={batch_id}，原因：{err}）。"
                ),
            })?;
            let raw_json = resp
                .body_mut()
                .with_config()
                .limit(MAX_JSON_RESPONSE_BYTES)
                .read_to_string()
                .map_err(|err| CoreError::ParseError {
                    format: "OCR",
                    detail: format!("第 {page_number} 页 MinerU 轮询响应读取失败：{err}"),
                })?;

            let parsed: Value =
                serde_json::from_str(&raw_json).map_err(|err| CoreError::ParseError {
                    format: "OCR",
                    detail: format!("第 {page_number} 页 MinerU 轮询响应不是合法 JSON：{err}"),
                })?;
            check_mineru_code(&parsed, page_number, "轮询结果")?;

            let item =
                parsed
                    .pointer("/data/extract_result/0")
                    .ok_or_else(|| CoreError::ParseError {
                        format: "OCR",
                        detail: format!(
                            "第 {page_number} 页 MinerU 轮询响应缺少 `data.extract_result[0]`。"
                        ),
                    })?;
            let state = item.get("state").and_then(Value::as_str).unwrap_or("");
            match state {
                "done" => {
                    let zip_url = item
                        .get("full_zip_url")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| CoreError::ParseError {
                            format: "OCR",
                            detail: format!(
                                "第 {page_number} 页 MinerU 状态为 `done` 但缺少 `full_zip_url`。"
                            ),
                        })?;
                    return validate_ocr_url(zip_url, "MinerU full_zip_url");
                }
                "failed" => {
                    let err_msg = item
                        .get("err_msg")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误");
                    return Err(CoreError::ParseError {
                        format: "OCR",
                        detail: format!("第 {page_number} 页 MinerU 解析失败：{err_msg}"),
                    });
                }
                "waiting-file" | "pending" | "running" | "converting" => {
                    if attempt + 1 < self.max_poll_attempts && !self.poll_interval.is_zero() {
                        thread::sleep(self.poll_interval);
                    }
                }
                other => {
                    return Err(CoreError::ParseError {
                        format: "OCR",
                        detail: format!("第 {page_number} 页 MinerU 返回未知任务状态 `{other}`。"),
                    });
                }
            }
        }

        Err(CoreError::ParseError {
            format: "OCR",
            detail: format!(
                "第 {page_number} 页 MinerU 轮询超时（batch_id={batch_id}，已达 {} 次上限）。",
                self.max_poll_attempts
            ),
        })
    }

    fn download_and_extract_markdown(
        &self,
        zip_url: &str,
        page_number: usize,
    ) -> Result<String, CoreError> {
        // 下载结果压缩包不带 Authorization 头，避免向对象存储 CDN 泄露 API Key
        let mut resp = self
            .agent
            .get(zip_url)
            .call()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {page_number} 页 MinerU 结果包下载失败（url={}，原因：{err}）。",
                    redact_url_query(zip_url)
                ),
            })?;
        let zip_bytes = resp
            .body_mut()
            .with_config()
            .limit(MAX_ZIP_BYTES)
            .read_to_vec()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!(
                    "第 {page_number} 页 MinerU 结果包读取失败或超出 {} 字节上限：{err}",
                    MAX_ZIP_BYTES
                ),
            })?;

        extract_markdown_from_mineru_zip(&zip_bytes, page_number)
    }
}

impl OcrProvider for MinerUProvider {
    fn name(&self) -> &str {
        "mineru"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn recognize_page(&self, request: &OcrPageRequest) -> Result<String, CoreError> {
        let (batch_id, upload_url) = self.request_upload_url(request)?;
        self.upload_image(&upload_url, request)?;
        let zip_url = self.poll_zip_url(&batch_id, request.page_number)?;
        self.download_and_extract_markdown(&zip_url, request.page_number)
    }
}

fn check_mineru_code(parsed: &Value, page_number: usize, stage: &str) -> Result<(), CoreError> {
    let code = parsed.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 0 {
        return Ok(());
    }
    let msg = parsed
        .get("msg")
        .and_then(Value::as_str)
        .unwrap_or("未知错误");
    Err(CoreError::ParseError {
        format: "OCR",
        detail: format!("第 {page_number} 页 MinerU {stage}返回错误（code={code}）：{msg}"),
    })
}

fn extract_markdown_from_mineru_zip(
    zip_bytes: &[u8],
    page_number: usize,
) -> Result<String, CoreError> {
    if !zip_bytes.starts_with(b"PK\x03\x04") {
        return Err(CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU 结果包不是有效的 ZIP 文件。"),
        });
    }

    let mut archive =
        ZipArchive::new(Cursor::new(zip_bytes)).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU ZIP 打开失败：{err}"),
        })?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "MinerU 结果包条目数超过安全上限（{} 项）。",
            MAX_ZIP_ENTRIES
        )));
    }

    let mut preferred_idx = None;
    let mut fallback_idx = None;
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU ZIP 条目读取失败：{err}"),
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|err| CoreError::ParseError {
                format: "OCR",
                detail: format!("第 {page_number} 页 MinerU ZIP 条目名解码失败：{err}"),
            })?
            .to_ascii_lowercase();
        if name == "full.md" || name.ends_with("/full.md") {
            preferred_idx = Some(idx);
            break;
        }
        if name.ends_with(".md") && fallback_idx.is_none() {
            fallback_idx = Some(idx);
        }
    }

    let target_idx = preferred_idx
        .or(fallback_idx)
        .ok_or_else(|| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU ZIP 中未找到任何 Markdown 文件。"),
        })?;

    let entry = archive
        .by_index(target_idx)
        .map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU Markdown 条目打开失败：{err}"),
        })?;
    let mut buf = Vec::new();
    entry
        .take((MAX_MARKDOWN_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| CoreError::ParseError {
            format: "OCR",
            detail: format!("第 {page_number} 页 MinerU Markdown 读取失败：{err}"),
        })?;
    if buf.len() > MAX_MARKDOWN_BYTES {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "第 {page_number} 页 MinerU Markdown 正文超过 {} 字节上限。",
            MAX_MARKDOWN_BYTES
        )));
    }

    let text = String::from_utf8(buf).map_err(|err| CoreError::ParseError {
        format: "OCR",
        detail: format!("第 {page_number} 页 MinerU Markdown 不是有效 UTF-8：{err}"),
    })?;
    Ok(normalize_ocr_markdown(text.trim()))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_full_md_and_guards_missing_md_in_zip() {
        let mut buf = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buf));
            writer
                .start_file("other.md", SimpleFileOptions::default())
                .expect("start other");
            writer.write_all(b"fallback").expect("write other");
            writer
                .start_file("nested/full.md", SimpleFileOptions::default())
                .expect("start full");
            writer
                .write_all("# 公式 $E=mc^2$\n".as_bytes())
                .expect("write full");
            writer.finish().expect("finish zip");
        }
        assert_eq!(
            extract_markdown_from_mineru_zip(&buf, 1).expect("extract"),
            "# 公式 $E=mc^2$"
        );

        let mut empty_zip = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut empty_zip));
            writer
                .start_file("info.txt", SimpleFileOptions::default())
                .expect("start txt");
            writer.write_all(b"hi").expect("write txt");
            writer.finish().expect("finish empty zip");
        }
        assert!(extract_markdown_from_mineru_zip(&empty_zip, 1).is_err());
        assert!(extract_markdown_from_mineru_zip(b"not a zip", 1).is_err());
    }

    #[test]
    fn normalizes_full_md_html_table_and_escaped_list_in_zip() {
        let mut buf = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buf));
            writer
                .start_file("nested/full.md", SimpleFileOptions::default())
                .expect("start full");
            writer
                .write_all(
                    concat!(
                        "\\- 要点一\n\n",
                        "<table><thead><tr><th>列A</th><th>列B</th></tr></thead>",
                        "<tbody><tr><td>值1</td><td>值2</td></tr></tbody></table>\n\n",
                        "<table><tr><td colspan=\"2\">保持原样</td></tr></table>"
                    )
                    .as_bytes(),
                )
                .expect("write full");
            writer.finish().expect("finish zip");
        }
        let extracted = extract_markdown_from_mineru_zip(&buf, 1).expect("extract");
        assert!(extracted.contains("- 要点一"), "got:\n{extracted}");
        assert!(
            extracted.contains("| 列A | 列B |\n| --- | --- |\n| 值1 | 值2 |"),
            "got:\n{extracted}"
        );
        assert!(
            extracted.contains("<td colspan=\"2\">保持原样</td>"),
            "got:\n{extracted}"
        );
    }
}

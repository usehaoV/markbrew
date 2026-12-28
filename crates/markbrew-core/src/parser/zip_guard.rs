use std::io::{Cursor, Read};

use quick_xml::events::Event;
use quick_xml::{Reader as XmlReader, XmlVersion};
use zip::ZipArchive;

use crate::error::CoreError;
use crate::ir::DocMeta;
use crate::limits::Limits;
use crate::sniffer::is_zip_magic;

/// 校验 ZIP 归档魔数头。
pub fn verify_zip_magic(bytes: &[u8]) -> Result<(), CoreError> {
    if !is_zip_magic(bytes) {
        return Err(CoreError::InvalidMagic {
            expected: "ZIP (PK\\x03\\x04)",
            detail: String::from("该文件不是有效的 Office Open XML 压缩文档格式。"),
        });
    }
    Ok(())
}

/// 逐条实测解压体积与条目数，防 ZIP 炸弹、加密包与伪造压缩头。
pub fn preflight_zip_archive(
    bytes: &[u8],
    required_entry: &str,
    limits: &Limits,
) -> Result<(), CoreError> {
    verify_zip_magic(bytes)?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|err| CoreError::ParseError {
        format: "ZIP",
        detail: format!("压缩文档结构损坏或无法打开：{err}"),
    })?;

    if archive.len() > limits.max_zip_entries {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "文档内部条目过多（超过 {} 项上限），已触发安全拦截。",
            limits.max_zip_entries
        )));
    }

    let mut has_required = false;
    let mut total_uncompressed = 0u64;
    let mut scratch = [0u8; 8192];

    for idx in 0..archive.len() {
        let mut entry = match archive.by_index(idx) {
            Ok(file) => file,
            Err(zip::result::ZipError::UnsupportedArchive(msg))
                if msg.to_ascii_lowercase().contains("password")
                    || msg.to_ascii_lowercase().contains("encrypt") =>
            {
                return Err(CoreError::EncryptedOrProtected(String::from(
                    "压缩条目已加密或受密码保护。",
                )));
            }
            Err(err) => {
                return Err(CoreError::ParseError {
                    format: "ZIP",
                    detail: format!("无法读取文档内部压缩条目：{err}"),
                });
            }
        };

        if entry.encrypted() {
            return Err(CoreError::EncryptedOrProtected(String::from(
                "文档内部包含加密条目，请先解除密码保护。",
            )));
        }

        if entry.name().is_ok_and(|name| name == required_entry) {
            has_required = true;
        }
        if entry.is_dir() {
            continue;
        }
        if entry.size() > limits.max_zip_single_entry_bytes {
            return Err(CoreError::SecurityLimitExceeded(format!(
                "文档单条解压内容超过安全上限（{} 字节），已停止解析。",
                limits.max_zip_single_entry_bytes
            )));
        }

        let mut entry_read = 0u64;
        let mut limited = (&mut entry).take(limits.max_zip_single_entry_bytes.saturating_add(1));
        loop {
            let n = limited
                .read(&mut scratch)
                .map_err(|err| CoreError::ParseError {
                    format: "ZIP",
                    detail: format!("解压文档内容失败，文件可能损坏：{err}"),
                })?;
            if n == 0 {
                break;
            }
            entry_read = entry_read.saturating_add(n as u64);
            if entry_read > limits.max_zip_single_entry_bytes {
                return Err(CoreError::SecurityLimitExceeded(format!(
                    "文档单条解压内容超过安全上限（{} 字节），已触发防炸弹拦截。",
                    limits.max_zip_single_entry_bytes
                )));
            }
            total_uncompressed = total_uncompressed.saturating_add(n as u64);
            if total_uncompressed > limits.max_zip_total_uncompressed_bytes {
                return Err(CoreError::SecurityLimitExceeded(format!(
                    "文档累计解压体积超过安全上限（{} 字节），已触发防 ZIP 炸弹拦截。",
                    limits.max_zip_total_uncompressed_bytes
                )));
            }
        }
    }

    if !has_required {
        return Err(CoreError::ParseError {
            format: "ZIP",
            detail: format!(
                "文件缺少必需的文档结构（{required_entry}），请确认后缀与真实格式一致。"
            ),
        });
    }

    Ok(())
}

/// 按安全上限从 ZIP 归档中读取指定 UTF-8 文本条目。
pub fn read_zip_entry_string(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limits: &Limits,
) -> Result<Option<String>, CoreError> {
    let mut entry = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(err) => {
            return Err(CoreError::ParseError {
                format: "ZIP",
                detail: format!("读取文档内部文件 {name} 失败：{err}"),
            });
        }
    };

    let mut buf = Vec::new();
    let mut limited = (&mut entry).take(limits.max_zip_single_entry_bytes.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|err| CoreError::ParseError {
            format: "ZIP",
            detail: format!("解压文档内部文件 {name} 失败：{err}"),
        })?;
    if buf.len() as u64 > limits.max_zip_single_entry_bytes {
        return Err(CoreError::SecurityLimitExceeded(format!(
            "文档单条内容超过 {} 字节安全上限，已停止解析。",
            limits.max_zip_single_entry_bytes
        )));
    }

    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| CoreError::ParseError {
            format: "ZIP",
            detail: format!("文档内部 {name} 不是有效的 UTF-8 编码。"),
        })
}

/// 纯内存规范化 OOXML 内部相对路径（支持 `../` 与前导 `/`），拒绝越界目录穿越。
pub(crate) fn resolve_ooxml_part_path(base_dir: &str, target: &str) -> Option<String> {
    let cleaned = target.replace('\\', "/");
    if cleaned.is_empty() {
        return None;
    }

    let mut parts: Vec<&str> = if cleaned.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };

    for seg in cleaned.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }

    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// 从 OOXML `docProps/core.xml` 中提取标题、作者与创建日期（缺失或异常时静默跳过）。
pub fn populate_ooxml_core_meta(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    limits: &Limits,
    meta: &mut DocMeta,
) {
    let Ok(Some(xml)) = read_zip_entry_string(archive, "docProps/core.xml", limits) else {
        return;
    };

    let mut reader = XmlReader::from_str(&xml);
    let mut buf = Vec::new();
    let mut active_field: Option<&'static str> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                active_field = match e.local_name().as_ref() {
                    "title" => Some("title"),
                    "creator" => Some("author"),
                    "created" => Some("created_at"),
                    _ => None,
                };
            }
            Ok(Event::Text(t)) => {
                if let Some(field) = active_field {
                    let raw = t.xml_content(XmlVersion::Implicit1_0);
                    let val = raw.trim();
                    if !val.is_empty() {
                        match field {
                            "title" if meta.title.is_none() => meta.title = Some(val.to_string()),
                            "author" if meta.author.is_none() => {
                                meta.author = Some(val.to_string())
                            }
                            "created_at" if meta.created_at.is_none() => {
                                meta.created_at = Some(val.to_string());
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::End(_)) => active_field = None,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
}

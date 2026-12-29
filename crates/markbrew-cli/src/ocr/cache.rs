use std::fs;
use std::path::{Path, PathBuf};

use markbrew_core::text::sha256_hex;

/// 按 `sha256(pdf) + 页码 + provider + model` 存储单页 OCR Markdown 结果的本地缓存。
#[derive(Debug, Clone)]
pub(crate) struct OcrCache {
    root_dir: PathBuf,
}

impl OcrCache {
    /// 解析缓存根目录：优先使用显式 `--ocr-cache-dir`，否则回退到系统用户缓存目录。
    pub(crate) fn resolve(explicit_dir: Option<&Path>) -> Option<Self> {
        let root_dir = match explicit_dir {
            Some(dir) => dir.to_path_buf(),
            None => default_user_cache_dir()?,
        };
        Some(Self { root_dir })
    }

    pub(crate) fn key_path(
        &self,
        doc_sha256: &str,
        page_number: usize,
        provider: &str,
        model: &str,
    ) -> PathBuf {
        let key_material = format!("v1|{doc_sha256}|{page_number}|{provider}|{model}");
        let digest = sha256_hex(key_material.as_bytes());
        self.root_dir
            .join(&digest[..2])
            .join(format!("{digest}.md"))
    }

    pub(crate) fn get(
        &self,
        doc_sha256: &str,
        page_number: usize,
        provider: &str,
        model: &str,
    ) -> Option<String> {
        let path = self.key_path(doc_sha256, page_number, provider, model);
        fs::read_to_string(path).ok()
    }

    pub(crate) fn put(
        &self,
        doc_sha256: &str,
        page_number: usize,
        provider: &str,
        model: &str,
        markdown: &str,
    ) -> std::io::Result<()> {
        let path = self.key_path(doc_sha256, page_number, provider, model);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // 先写同目录临时文件再原子替换，避免并发写入留下半截缓存
        let tmp_name = format!(
            ".{}.{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("ocr-cache"),
            std::process::id()
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, markdown)?;
        if let Err(err) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }
}

fn default_user_cache_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(v).join("markbrew").join("ocr-cache"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|v| {
            PathBuf::from(v)
                .join("Library")
                .join("Caches")
                .join("markbrew")
                .join("ocr-cache")
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("markbrew").join("ocr-cache"));
        }
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|v| {
            PathBuf::from(v)
                .join(".cache")
                .join("markbrew")
                .join("ocr-cache")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_isolates_by_sha_page_provider_and_model() {
        let dir =
            std::env::temp_dir().join(format!("markbrew_ocr_cache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = OcrCache::resolve(Some(&dir)).expect("cache");

        assert!(cache.get("abc", 1, "openai-compat", "m1").is_none());
        cache
            .put("abc", 1, "openai-compat", "m1", "# 第一页")
            .expect("put");
        assert_eq!(
            cache.get("abc", 1, "openai-compat", "m1").as_deref(),
            Some("# 第一页")
        );
        assert!(cache.get("abc", 2, "openai-compat", "m1").is_none());
        assert!(cache.get("abc", 1, "openai-compat", "m2").is_none());
        assert!(cache.get("def", 1, "openai-compat", "m1").is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}

/// 可配置的输入、压缩安全与结构上限，替代原型中的 Web 表单硬编码常量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 单次输入字节数上限（默认 64 MiB）。
    pub max_input_bytes: usize,
    /// ZIP 归档最大条目数（默认 1024）。
    pub max_zip_entries: usize,
    /// ZIP 单条目最大解压字节数（默认 32 MiB）。
    pub max_zip_single_entry_bytes: u64,
    /// ZIP 累计最大解压字节数（默认 128 MiB）。
    pub max_zip_total_uncompressed_bytes: u64,
    /// 单张表格最大保留行数（默认 10,000）。
    pub max_table_rows: usize,
    /// 单张表格最大保留列数（默认 128）。
    pub max_table_cols: usize,
    /// 可选输出最大字符数（默认 `None` 不截断）。
    pub max_output_chars: Option<usize>,
    /// 隐藏内容明细数组最大保留条数（默认 512；超出部分仍计入总数量与 omitted 分项）。
    pub max_hidden_findings: usize,
    /// 单条隐藏预览片段最大字符数（默认 160）。
    pub max_hidden_preview_chars: usize,
    /// 单文档隐藏预览片段累计最大字符数（默认 32,768）。
    pub max_hidden_preview_total_chars: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_zip_entries: 1024,
            max_zip_single_entry_bytes: 32 * 1024 * 1024,
            max_zip_total_uncompressed_bytes: 128 * 1024 * 1024,
            max_table_rows: 10_000,
            max_table_cols: 128,
            max_output_chars: None,
            max_hidden_findings: 512,
            max_hidden_preview_chars: 160,
            max_hidden_preview_total_chars: 32_768,
        }
    }
}

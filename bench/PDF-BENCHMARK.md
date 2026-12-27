# 纯 Rust PDF 解析引擎中英文选型基准报告

> 测试日期：2026-12-26（已选定 `pdf_oxide 0.3.82` 作为默认可裁剪 `pdf` feature 引擎）
> 样本集：`tests/fixtures/pdf/`（10 份零敏感合成中英文 PDF，总计约 526 KB，覆盖纯英文、纯中文、中英混排、中文双栏、英文双栏、表格、外链嵌套列表、12 页长文档、纯扫描无文本图像页与损坏截断 PDF）
> 测试环境：Windows `x86_64`，Rust `1.101.0`，独立隔离 Release 构建（`opt-level = 3`, `lto = "thin"`, `strip = true`）

## 1. 核心指标总览

| 对比维度 | `pdf_oxide 0.3.82`（`default-features = false, features = ["legacy-crypto"]`） | `pdf-extract 0.12.1` |
| --- | --- | --- |
| 独立 Release 二进制体积 | **15.59 MiB**（16,349,184 bytes） | **1.72 MiB**（1,807,872 bytes） |
| 首次 Release 编译耗时 | **10m 26s**（含 `image`/`taffy`/`subsetter`/`write-fonts`/`brotli` 等必选依赖） | **4m 40s**（75 crates） |
| 有效文本样本通过率 | **9 / 9 全绿**（含英文、纯中文、混排、双栏、表格、外链、12 页、扫描页） | **6 / 9 达标**（英文断行失配、无表格结构、无外链 URI） |
| Unicode 替换乱码 `\u{FFFD}` | **0** | **0** |
| Markdown 表格结构还原 | **支持**（`MD_PIPE=true`） | **不支持**（纯文本平铺） |
| 超链接 URI 提取 | **支持**（`URI=true`） | **不支持**（丢失 URI） |
| 12 页长文档耗时 | **23.37 ms**（快约 **13×**） | **302.90 ms** |
| 扫描页（无文本层） | 0 字符（`0.33 ms`，可精准判定 `NeedsOcr`） | 0 字符（`2.12 ms`，可精准判定 `NeedsOcr`） |
| 截断损坏 PDF 行为 | 容错返回 0 字符（未 panic；封装层对 0 页／空流报错） | 直接返回 `Err`（`0.06 ms`，未 panic） |

## 2. 逐样本实测明细

### `pdf_oxide 0.3.82`（精简特性）

- `01_en_basic.pdf`：`15.64 ms` ｜ `423 chars` ｜ `EN_OK`
- `02_cn_plain.pdf`：`7.91 ms` ｜ `196 chars` ｜ `CN_OK`
- `03_cn_en_mixed.pdf`：`5.41 ms` ｜ `315 chars` ｜ `MIX_OK`
- `04_two_column_cn.pdf`：`5.76 ms` ｜ `230 chars` ｜ `COL_ORDER_OK`
- `05_two_column_en.pdf`：`4.84 ms` ｜ `626 chars` ｜ `COL_ORDER_OK`
- `06_table_financial.pdf`：`4.11 ms` ｜ `211 chars` ｜ `TBL_DATA=OK, MD_PIPE=true`
- `07_links_and_lists.pdf`：`4.23 ms` ｜ `188 chars` ｜ `LIST=OK, URI=true`
- `08_multipage_long.pdf`：`23.37 ms` ｜ `4030 chars` ｜ `PAGES=12/12`
- `09_scanned_image_only.pdf`：`0.33 ms` ｜ `0 chars` ｜ `SCAN_EMPTY_OK`
- `10_corrupted_truncated.pdf`：`0.87 ms` ｜ `0 chars` ｜ 容错 0 页（接入时显式判定无效头／0 页报错）

### `pdf-extract 0.12.1`

- `01_en_basic.pdf`：`13.13 ms` ｜ `443 chars` ｜ `EN_MISS`（英文拆行／空格异常）
- `02_cn_plain.pdf`：`19.51 ms` ｜ `185 chars` ｜ `CN_OK`
- `03_cn_en_mixed.pdf`：`15.90 ms` ｜ `256 chars` ｜ `MIX_OK`
- `04_two_column_cn.pdf`：`35.38 ms` ｜ `234 chars` ｜ `COL_ORDER_OK`
- `05_two_column_en.pdf`：`8.77 ms` ｜ `623 chars` ｜ `COL_ORDER_OK`
- `06_table_financial.pdf`：`22.81 ms` ｜ `154 chars` ｜ `TBL_DATA=OK, MD_PIPE=false`
- `07_links_and_lists.pdf`：`17.22 ms` ｜ `122 chars` ｜ `LIST=OK, URI=false`
- `08_multipage_long.pdf`：`302.90 ms` ｜ `3969 chars` ｜ `PAGES=12/12`
- `09_scanned_image_only.pdf`：`2.12 ms` ｜ `0 chars` ｜ `SCAN_EMPTY_OK`
- `10_corrupted_truncated.pdf`：`0.06 ms` ｜ `ERR`（`failed parsing cross reference table`）

## 3. 架构权衡与最终选型

- **`pdf_oxide` 在质量与速度上全面胜出**（快 6--13×、原生还原表格与外链 URI、中英文双栏顺序正确），代价是必选依赖较重；在完整 `markbrew` 开启 `panic = "abort"`、`lto = "thin"`、`strip = true` 后，Windows `x86_64` 默认全功能版实测为 **`21.49 MiB`**。
- **`pdf-extract` 虽极度轻巧**（增量仅约 `1.7 MiB`），但在英文断词、表格 Markdown 结构、外链 URI 与 12 页长文档速度上明显落后，无法满足 LLM 文档提取质量目标。
- **双轨 Feature 决策**：默认开启 `pdf` feature 使用 `pdf_oxide`（精简特性），换取高质量表格、外链、多栏与高吞吐解析；同时保留 `--no-default-features` 瘦身构建（`panic = "abort"` 调优后 Windows `x86_64` 实测 **`3.26 MiB`**，零 PDF / 分词 / MCP 依赖），满足极简容器场景。完整对标 Python `markitdown` 数据见 [BENCHMARK.md](BENCHMARK.md)。

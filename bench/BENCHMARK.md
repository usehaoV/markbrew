# markbrew vs Python `microsoft/markitdown` 可复现基准报告

> 测试日期：2026-12-27
> 测试脚本：`bench/run_bench.py`（仅依赖 Python 标准库合成多格式样本并复用 `tests/fixtures/pdf/` 脱敏 PDF）

## 1. 测试环境与样本

- 平台：`Windows-10-10.0.26300-SP0`（8 核逻辑 CPU）
- `markbrew`：`markbrew 0.1.0`（Release 配置：`opt-level = 3`、`lto = "thin"`、`strip = true`、`panic = "abort"`）
- `markitdown`：`markitdown 0.1.10`（隔离 venv，Python `3.11.15`，仅安装文档同范围依赖 `markitdown[pdf,docx,pptx,xlsx]`）
  - 实测即使未选 `[all]`，该安装仍会连带引入 `magika 1.0.3`、`onnxruntime 1.32.0`、`numpy 2.4.6`、`pandas 3.1.2`、`pypdfium2 5.16.1`、`pdfminer-six 20260107`、`pdfplumber 0.11.11` 等依赖。
- 样本（14 份，零敏感隐私）：`tests/fixtures/pdf/01..08`（跳过 `09` 纯扫描件与 `10` 截断损坏件）+ 合成 `sample.docx`、`sample.xlsx`（100 行）、`sample.pptx`（5 页含母版与版式）、`sample.html`、`sample.csv`（200 行）、`sample.txt`。
- 口径：`--help` 冷启动取 5 次中位数；单文件端到端取 3 次中位数；批处理同时对比 `markbrew` 并发目录落盘与 `markitdown` 单进程热启动（复用 `MarkItDown()` 实例）。

## 2. 分发体积与 Release 瘦身拆解

### 2.1 `markbrew` feature 体积拆解（调优前 `lto = "thin"`）

| 构建组合 | 体积（bytes） | 体积（MiB） | 相对 `slim` 增量 |
| :--- | ---: | ---: | ---: |
| `slim`（`--no-default-features`） | `4,488,192` | `4.28` | 基线 |
| `slim + mcp` | `7,700,992` | `7.34` | `+3.06 MiB` |
| `slim + tokens` | `10,731,520` | `10.23` | `+5.95 MiB` |
| `slim + pdf` | `19,350,528` | `18.45` | `+14.17 MiB` |
| `default`（`tokens + pdf + mcp`） | `28,179,456` | `26.87` | — |

说明：通过 `cargo tree` 确认，`pdf_oxide 0.3.82` 在 `default-features = false` 下仍必选引入 `image`、`jpeg-decoder`、`subsetter`/`skrifa`/`write-fonts`、`taffy`、`brotli`、`jiff` 等传递依赖，是默认版体积的主要来源。

### 2.2 开启 `panic = "abort"` 后对比 `markitdown`

| 对象 | 体积（bytes） | 体积（MiB） | 备注 |
| :--- | ---: | ---: | :--- |
| `markbrew` 瘦身版（`--no-default-features`） | `3,420,672` | `3.26` | 较调优前 `-23.8%` |
| `markbrew` 默认全功能版 | `22,536,704` | `21.49` | 较调优前 `-20.0%` |
| `markitdown[pdf,docx,pptx,xlsx]` `site-packages` | `291,943,186` | `278.42` | 不含 Python 解释器本体 |
| `markitdown` 隔离 venv 总计 | `318,433,746` | `303.68` | 不含基础 CPython 运行时 |

体积倍差：默认版比 `markitdown` `site-packages` 小约 **13×**，瘦身版小约 **85×**。

## 3. 核心性能与内存对比

| 指标 | `markbrew` 默认版 | `markitdown 0.1.10` | 对比 |
| :--- | ---: | ---: | :--- |
| CLI 冷启动（`--help` 中位数） | `15.27 ms` | `3,387.05 ms` | 快 **222×** |
| 14 文件批处理（内部耗时，热启动复用实例） | `116.59 ms` | `3,897.06 ms`（`init 135.37` + `convert 3,761.69`） | 快 **33.4×** |
| 14 文件批处理（含进程启动墙钟） | `116.59 ms` | `7,006.48 ms` | 快 **60.1×** |
| 14 文件批处理峰值内存（RSS） | `27.76 MiB` | `139.88 MiB`（进程内 `GetCurrentProcess` 实测） | 省 **5.0×** |

## 4. 单文件端到端耗时与 `markbrew` 峰值 RSS

| 文件 | 大小（bytes） | `markbrew` 中位耗时 | `markbrew` 峰值 RSS | `markitdown` CLI 中位耗时 | 加速比 |
| :--- | ---: | ---: | ---: | ---: | ---: |
| `01_en_basic.pdf` | 36,401 | `34.51 ms` | `11.81 MiB` | `3,308.03 ms` | `96×` |
| `02_cn_plain.pdf` | 85,946 | `36.72 ms` | `12.18 MiB` | `3,116.23 ms` | `85×` |
| `03_cn_en_mixed.pdf` | 64,572 | `45.04 ms` | `12.53 MiB` | `3,611.41 ms` | `80×` |
| `04_two_column_cn.pdf` | 80,262 | `68.56 ms` | `12.50 MiB` | `3,414.58 ms` | `50×` |
| `05_two_column_en.pdf` | 26,519 | `52.55 ms` | `11.77 MiB` | `3,542.18 ms` | `67×` |
| `06_table_financial.pdf` | 50,105 | `45.80 ms` | `11.75 MiB` | `3,350.67 ms` | `73×` |
| `07_links_and_lists.pdf` | 59,272 | `43.04 ms` | `12.42 MiB` | `3,255.68 ms` | `76×` |
| `08_multipage_long.pdf`（12 页） | 121,361 | `81.05 ms` | `14.04 MiB` | `4,854.02 ms` | `60×` |
| `sample.csv` | 4,986 | `17.47 ms` | `5.28 MiB` | `2,983.65 ms` | `171×` |
| `sample.docx` | 1,219 | `23.40 ms` | `5.54 MiB` | `3,556.55 ms` | `152×` |
| `sample.html` | 2,342 | `19.92 ms` | `5.62 MiB` | `3,114.76 ms` | `156×` |
| `sample.pptx` | 8,112 | `39.01 ms` | `5.64 MiB` | `3,127.88 ms` | `80×` |
| `sample.txt` | 6,650 | `21.92 ms` | `5.24 MiB` | `3,181.88 ms` | `145×` |
| `sample.xlsx` | 3,136 | `24.97 ms` | `5.73 MiB` | `3,280.44 ms` | `131×` |

> **测量说明（诚实口径）**：Windows 下 `venv\Scripts\markitdown.exe` 与 `venv\Scripts\python.exe` 均为转发启动器壳进程，父进程 `GetProcessMemoryInfo` 仅能读到约 `4.7 MiB` 的壳内存，因此上表不展示误导性的 `markitdown` 单文件壳 RSS，统一采用 Python 进程内部实测的批处理峰值 RSS（`139.88 MiB`）。

## 5. 如何复现

```powershell
python -m venv .tmp\bench-venv
.tmp\bench-venv\Scripts\python.exe -m pip install "markitdown[pdf,docx,pptx,xlsx]"
cargo build --release -p markbrew-cli
cargo build --release -p markbrew-cli --no-default-features
python bench\run_bench.py --markbrew target\release\markbrew.exe --markbrew-slim <slim-bin> --markitdown-python .tmp\bench-venv\Scripts\python.exe --markitdown-cli .tmp\bench-venv\Scripts\markitdown.exe --runs 3 --cold-runs 5 --out-json .tmp\bench-results\result.json
```

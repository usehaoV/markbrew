# markbrew

**中文** | [English](README.en.md)

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` 是一个用纯 Rust 编写的轻量级、零 Python／零 ONNX 依赖的文档转 Markdown 命令行工具与 MCP Server。目标是在单一可执行文件中，把日常办公文档、PDF 与网页离线萃取出干净、省 Token、可直接喂给大模型与知识库的 Markdown 或结构化 JSON / JSONL。

> 当前状态：`v0.1.0` 预发布收口完成（支持 `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv` / `.tsv` / `.html` / `.txt` / `.md` 离线解析、GBK / GB18030 / Big5 自动编码检测、PDF `--pages` 按页提取、原生元数据与可选 YAML Frontmatter、JSONL 增量指纹、LLM 净化切块流水线、目录并发批处理与 4 工具 `rmcp` `stdio` MCP Server；含全平台 Release 工作流、安装脚本、包管理模板与 `cargo-deny` 审计）。

## 核心能力

- **7 类常见格式纯离线转换**：覆盖 `.docx` / `.xlsx` / `.pptx` / 纯文本层 `.pdf` / `.csv`（含 `.tsv`）/ `.html` / `.txt`（含 `.md`），自动识别 GBK / GB18030 / Big5 中文编码，支持 PDF `--pages` 按页提取、单文件、目录并发批处理与 `stdin` 管道。
- **元数据与可组合 LLM 净化流水线**：提取 `title` / `author` / `created_at` / `page_count` / `sha256`（可选 `--frontmatter` 输出 YAML 头，JSON / JSONL 默认携带）；按需串联 `--strip-links`、`--clean-cn`、`--redact`（6 类零正则离线脱敏）、`--tokens`（BPE Token 计量）。
- **标题感知语义切块与多路输出**：支持 `--chunk-tokens` / `--chunk-overlap` 沿 H1--H6 面包屑与分页／工作表／幻灯片边界切块，严格保护代码块与表格不被腰斩；支持 `--format md | json | jsonl`（JSONL 含 `schema_version` / `chunk_id` / `sha256` / `doc_sha256` 增量契约）。
- **`ripgrep` 风格目录并发批处理**：基于 `ignore` + `rayon` 并发转换并按相对路径确定性排序；自动遵循目标目录内 `.gitignore` / `.ignore`，支持 `--glob` / `--no-ignore` / `--fail-fast`，并强制要求 `--output-dir <DIR>` 或 `--format jsonl`，避免污染源目录或终端刷屏。
- **安全与可裁剪并重**：魔数校验、防 ZIP 炸弹实测解压预检、纯扫描 PDF 精准识别（退出码 `4` 提示 OCR）、单遍 O(N) 脱敏与排版引擎；`tokens`、`pdf` 与 `mcp` 均支持 Cargo feature 按需裁剪。
- **原生 MCP Server**：通过 `markbrew mcp --allow-root <DIR>` 启动 `stdio` 服务，暴露 `list_files` / `convert_file` / `convert_text` / `analyze_markdown` 4 个只读工具（支持 `pages` 与默认 `outline` 大纲），强制白名单路径防越权，见 [MCP 接入指南](docs/guides/mcp-setup.md)。

## 实测基准摘要（vs Python `markitdown 0.1.10`）

在 Windows 10 x64（8 核）下用 14 份零敏感样本（8 份 PDF + DOCX/XLSX/PPTX/HTML/CSV/TXT）实测，对比 `markbrew 0.1.0`（`panic = "abort"`、`lto = "thin"`、`strip = true`）与 `markitdown[pdf,docx,pptx,xlsx]`（实测连带拉取 `magika`、`onnxruntime 1.32.0`、`numpy`、`pandas` 等），完整报告见 [bench/BENCHMARK.md](bench/BENCHMARK.md)。

| 指标 | `markbrew` 默认版 | `markbrew` 瘦身版 | `markitdown 0.1.10` |
| :--- | ---: | ---: | ---: |
| 二进制 / `site-packages` 体积 | `21.49 MiB` | `3.26 MiB` | `278.42 MiB`（不含 Python 本体） |
| CLI 冷启动（`--help` 中位数） | `15.27 ms` | -- | `3,387.05 ms`（慢约 **222×**） |
| 14 文件批处理（热启动内部耗时） | `116.59 ms` | -- | `3,897.06 ms`（慢约 **33.4×**） |
| 14 文件批处理（含进程启动墙钟） | `116.59 ms` | -- | `7,006.48 ms`（慢约 **60.1×**） |
| 14 文件批处理峰值内存（RSS） | `27.76 MiB` | -- | `139.88 MiB`（高约 **5.0×**） |

> 注：表格记录为基准采集时（`01c18ef`）实测快照；合入 `encoding_rs` / `chardetng` 中文编码检测与 MCP 扩展后，当前默认版 / 瘦身版 Release 体积为 `21.68 MiB` / `3.53 MiB`。

## 快速开始

预构建二进制一键安装（`v0.1.0` 发布后生效）：

```sh
# macOS / Linux（默认安装至 ~/.local/bin，自动校验 SHA-256）
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64（默认安装至 ~\.local\bin，自动校验 SHA-256）
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

源码构建前提：Rust 工具链（`edition = "2024"`，`rustc >= 1.85`）。

```powershell
# 运行全量测试（默认全功能轨）
cargo test --workspace

# 运行精简瘦身轨测试（不含 tiktoken-rs、pdf_oxide 与 rmcp）
cargo test --workspace --no-default-features

# 构建默认版 Release（含 tokens + pdf + mcp，Windows x86_64 实测 21.68 MiB）
cargo build --release

# 构建极简瘦身版 Release（不含 tokens / pdf / mcp，Windows x86_64 实测 3.53 MiB）
cargo build --release --no-default-features -p markbrew-cli
```

## CLI 用法示例

常用单文件与批处理示例：

```powershell
# 单文件转 Markdown 输出至标准输出（支持 docx / xlsx / pptx / pdf / csv / html / txt）
markbrew report.pdf

# 组合 LLM 净化管道 + YAML Frontmatter 元数据头
markbrew spec.docx --frontmatter --strip-links --clean-cn --redact --tokens -o spec.md

# 仅提取 PDF 指定页码范围
markbrew report.pdf --pages 1,3-5 --clean-cn

# 通过 stdin 管道转换 HTML 或纯文本
Get-Content page.html | markbrew - --clean-cn --redact

# 按标题与章节边界语义切块，输出结构化 JSON 或流式 JSONL
markbrew paper.pdf --format json --chunk-tokens 512 --chunk-overlap 64 -o paper.json
markbrew paper.pdf --format jsonl --chunk-tokens 512 --clean-cn --redact

# 目录并发批处理：镜像目录结构输出 Markdown（自动遵循 .gitignore）
markbrew ./docs --output-dir ./out-md --clean-cn --redact

# 目录并发批处理：按 glob 过滤并流式输出切块 JSONL（适合 RAG 管线）
markbrew ./docs --glob "*.pdf" --glob "!draft/**" --format jsonl --chunk-tokens 512
```

`stdio` MCP Server 启动示例：

```powershell
# 作为 stdio MCP Server 启动并限定只读白名单根目录（支持重复传入多个）
markbrew mcp --allow-root ./docs
```

## 退出码契约

- `0`：转换成功（含非致命告警，如非 UTF-8 容错、超长代码块／表格保持完整切块告警等）。
- `1`：运行时或文件级错误（IO 失败、魔数伪造、ZIP 炸弹或体积超限拦截、批处理存在失败文件）。
- `2`：参数用法错误或文档解析损坏（如目录批处理未指定 `--output-dir` / `--format jsonl`、`--chunk-overlap >= --chunk-tokens`、截断损坏 PDF、瘦身版调用 `--tokens`）。
- `3`：不支持的格式（含老旧 `.doc`/`.xls`/`.ppt` 或未启用 `pdf` feature）或加密受保护文档。
- `4`：PDF 有效但无提取文本层（纯扫描图像件），需前置 OCR 处理。

## 相关文档

- [文档总索引](docs/README.md)
- [产品、技术与架构设计](docs/architecture.md)
- [MCP 接入指南](docs/guides/mcp-setup.md)
- [markitdown 对比基准报告](bench/BENCHMARK.md)
- [PDF 引擎选型基准报告](bench/PDF-BENCHMARK.md)
- [项目进度与验证](ROADMAP.md)
- [项目开发规范](AGENTS.md)

## 许可证

本项目采用 **MIT + NO CLAUDE License（`MITNC-1.0` / `LicenseRef-MITNC-1.0`）** 源码可用协议（Source-Available，非 OSI 认证开源协议），完整原文见 [LICENSE](LICENSE)（上游来源：`the-shop/mitnc` `v1.0`）。

- 对所有非排除方（个人开发者、普通企业与开放生态项目）均授予与 MIT 相同的自由使用、修改、分发与商用权限。
- 明确排除 Anthropic, PBC 及其关联方、员工与由其控制运营的爬虫／模型／工具（含 Claude、Claude Code、ClaudeBot 等），保留全部版权与文本数据挖掘（TDM）权利；衍生作品须继续保留第 2 条排除条款。
- `Cargo.toml` 声明须使用 `license-file = "LICENSE"`（避免非标准 SPDX 缩写冲突）。

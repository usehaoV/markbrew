# markbrew

**中文** | [English](README.en.md)

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` 是零 Python、零 ONNX 依赖的纯 Rust 单二进制文档转 Markdown CLI 与 `stdio` MCP Server。把办公文档、PDF、网页、邮件与结构化文本离线萃取出干净、脱敏、省 Token 的 Markdown、JSON 或 JSONL。

> 当前版本：`v0.2.0` -- 支持 **13 种纯离线格式**（`.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` / `.pdf` / `.csv` / `.html` / `.json` / `.xml` / `.eml` / `.rtf` / `.txt`）。

## 一眼看懂工作流

```mermaid
flowchart LR
    In["Input (File / stdin / Dir / MCP)"] --> Guard["Sniffer & Security Guards"]
    Guard --> Parse["FormatParser (13 formats)"]
    Parse --> IR["Document IR (meta + blocks)"]
    IR --> Pass["TransformPass (strip-links / clean-cn / redact)"]
    Pass --> Chunk["Chunker (optional heading-aware)"]
    Chunk --> Emit["Emitter (md / json / jsonl)"]
    Emit --> Out["Output (stdout / file / out-dir / MCP)"]
```

- **Agent 速读入口**：先看本图，再查下方「支持格式」与「最短路径」；架构、模块边界与安全决策流见 [docs/architecture.md](docs/architecture.md)。
- **输入输出铁律**：`stdout` 只输出纯净转换结果（MCP 模式只输出 JSON-RPC 帧），诊断告警与 Token 统计全部写入 `stderr`。

## 支持格式（13 种，全离线）

| 分类 | 格式（含别名） | 关键特性 |
| :--- | :--- | :--- |
| 办公与电子书 | `.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` | ZIP 魔数与防炸弹预检、PPTX 放映顺序与备注、EPUB 按 OPF `spine` 排序、ODT 表格尾空列裁剪 |
| PDF | 纯文本层 `.pdf`（可选 `pdf` feature） | 按页 `--pages` 提取、多栏与表格、扫描件精准返回退出码 `4` 提示前置 OCR |
| 表格与网页 | `.csv`（`.tsv`）/ `.html`（`.htm`） | 自动识别分隔符、HTML 去脚本样式并提取 `title` / `author` |
| 结构化与长尾 | `.json` / `.xml` / `.eml` / `.rtf` / `.txt`（`.md`） | JSON 扁平数组转表、XML 去注释保真代码块、EML 折叠头与附件清单、RTF GBK/`\uN` 解码、GBK/GB18030/Big5 自动转码 |

## 最短路径速查

### 1. 一键安装（推荐）

```sh
# macOS / Linux（默认安装至 ~/.local/bin，自动校验 SHA-256）
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64（默认安装至 ~\.local\bin，自动校验 SHA-256）
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

### 2. 三条高频命令

```powershell
# 1) 单文件净化 + YAML 元数据头 + BPE Token 统计
markbrew spec.docx --frontmatter --strip-links --clean-cn --redact --tokens -o spec.md

# 2) 目录并发批处理并流式输出 RAG 切块 JSONL（遵循 .gitignore）
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-overlap 64

# 3) 启动只读白名单 stdio MCP Server（暴露 4 个工具）
markbrew mcp --allow-root ./docs
```

### 3. 常用扩展参数

- `markbrew report.pdf --pages 1,3-5 --clean-cn`：仅提取指定 PDF 页码范围。
- `Get-Content page.html | markbrew - --clean-cn --redact`：通过 `stdin` 管道转换（无后缀可加 `--from html`）。
- `markbrew ./docs --output-dir ./out-md --clean-cn --redact`：镜像源目录结构落盘，防自扫描与同名覆盖。
- `markbrew paper.pdf --format json --chunk-tokens 512 -o paper.json`：输出 `{ meta, markdown, chunks, report }`。

> MCP 接入（Antigravity / Gemini CLI / Cursor / Codex / OpenCode / Zed）与推荐调用流程图见 [docs/guides/mcp-setup.md](docs/guides/mcp-setup.md)。

## 源码构建与双轨验证

前提：Rust 工具链（`edition = "2024"`，`rustc >= 1.85`）。

```powershell
cargo test --workspace                        # 默认全功能轨（含 tokens + pdf + mcp）
cargo test --workspace --no-default-features  # 精简瘦身轨（零重体积依赖）
cargo build --release                         # 默认版（v0.1.1 Windows x64 实测 21.70 MiB）
cargo build --release --no-default-features -p markbrew-cli  # 瘦身版（3.53 MiB）
```

## 实测基准摘要（vs Python `markitdown 0.1.10`）

Windows 10 x64（8 核）、14 份零敏感样本（8 PDF + DOCX/XLSX/PPTX/HTML/CSV/TXT），完整方法与明细见 [bench/BENCHMARK.md](bench/BENCHMARK.md)。

| 指标 | `markbrew` 默认版 | `markbrew` 瘦身版 | `markitdown 0.1.10` |
| :--- | ---: | ---: | ---: |
| 二进制 / `site-packages` 体积 | `21.49 MiB` | `3.26 MiB` | `278.42 MiB`（不含 Python 本体） |
| CLI 冷启动（`--help` 中位数） | `15.27 ms` | -- | `3,387.05 ms`（慢约 **222×**） |
| 14 文件批处理（热启动内部耗时） | `116.59 ms` | -- | `3,897.06 ms`（慢约 **33.4×**） |
| 14 文件批处理（含启动墙钟） | `116.59 ms` | -- | `7,006.48 ms`（慢约 **60.1×**） |
| 14 文件批处理峰值内存（RSS） | `27.76 MiB` | -- | `139.88 MiB`（高约 **5.0×**） |

> 注：表格为基准采集快照（`01c18ef`）；`v0.1.1` 线上 Windows x64 Release 实测默认版 `21.70 MiB` / 瘦身版 `3.53 MiB`。

## 退出码契约

| 退出码 | 含义 | 典型场景 |
| :--- | :--- | :--- |
| `0` | 成功（含非致命告警） | 正常转换、非 UTF-8 自动转码、超长代码块整块保留切块告警 |
| `1` | 运行时 / 文件级错误 | IO 失败、魔数伪造、ZIP 炸弹或体积超限、批处理存在失败文件 |
| `2` | 用法错误 / 文档损坏 | 批处理缺 `--output-dir` 或 `--format jsonl`、损坏 PDF、瘦身版调 `--tokens` / `mcp` |
| `3` | 不支持 / 受保护 | 老旧 `.doc`/`.xls`/`.ppt`、瘦身版遇 `.pdf`、加密文档 |
| `4` | 需前置 OCR | PDF 有效但 0 可提取字符（纯扫描图像件） |

## 相关文档

- [文档总索引](docs/README.md)
- [产品、技术与架构总设计（含流程图）](docs/architecture.md)
- [MCP 接入指南（含调用时序图）](docs/guides/mcp-setup.md)
- [markitdown 对比基准报告](bench/BENCHMARK.md)
- [PDF 引擎选型基准报告](bench/PDF-BENCHMARK.md)
- [项目进度与验证](ROADMAP.md)
- [工程规范](AGENTS.md)

## 许可证

采用 **MIT + NO CLAUDE License（`MITNC-1.0` / `LicenseRef-MITNC-1.0`）** 源码可用协议（非 OSI 认证开源），完整原文见 [LICENSE](LICENSE)。对非排除方授予与 MIT 同等的自由使用、修改、分发与商用权限；排除 Anthropic, PBC 及其关联方、员工与由其控制运营的爬虫／模型／工具（含 Claude、Claude Code、ClaudeBot 等），衍生作品须保留第 2 条排除条款。

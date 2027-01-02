# markbrew

**中文** | [English](README.en.md)

Pour in messy docs. Brew pure Markdown for LLMs.

零 Python、零 ONNX 依赖的纯 Rust 单二进制文档转 Markdown CLI 与 `stdio` MCP Server。将办公文档、PDF、网页、邮件与结构化文本离线萃取为干净、脱敏、可切块的 Markdown、JSON 或 JSONL。

> **核心优势（`v0.11.1`）**：**17 种纯离线格式**｜批处理较 `markitdown 0.1.10` 快 **60.1×**、峰值内存低 **5.0×**（`v0.1.0` 14 份轻量样本实测）｜单二进制即用（默认版 `22.68 MiB`，瘦身版 `4.47 MiB`）｜默认隔离隐藏内容，支持 DOCX 显式修订痕迹、超大表重复表头与 RAG 溯源切块。

## 安装

```sh
# macOS / Linux（默认安装至 ~/.local/bin，自动校验 SHA-256）
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh
```

```powershell
# Windows x64（默认安装至 ~\.local\bin，自动校验 SHA-256）
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

其他方式：瘦身版传入 `MARKBREW_VARIANT=slim`（Windows 先设 `$env:MARKBREW_VARIANT = 'slim'`）；有 Rust `>= 1.92` 可 `cargo install markbrew`（瘦身版加 `--no-default-features`）；MCP 市场命名空间 `io.github.usehaoV/markbrew`。Windows 遇运行中 MCP 占用旧 exe 时，`install.ps1` 会自动改名热替换并在下次安装静默清理 `.bak`。

## 3 条命令跑起来

```sh
# 1) 单文件净化脱敏（preset: llm / rag / safe，可叠加 --frontmatter / --tokens / -o）
markbrew spec.docx --preset safe --tokens -o spec.md

# 2) 目录并发批处理为流式 RAG 切块 JSONL（含面包屑上下文 + 父子块）
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-parent-tokens 1536 --chunk-overlap 64 --chunk-context

# 3) 启动只读白名单 stdio MCP Server（4 个工具）
markbrew mcp --allow-root ./docs
```

> `stdout` 只输出纯净结果（MCP 仅输出 JSON-RPC 帧），告警与 Token 统计全部写入 `stderr`。

### MCP 客户端配置（Claude Desktop / Cursor / VS Code）

```json
{
  "mcpServers": {
    "markbrew": {
      "command": "markbrew",
      "args": ["mcp", "--allow-root", "/path/to/docs"]
    }
  }
}
```

对外暴露 4 个只读工具：`list_files`、`analyze_markdown`、`convert_file` 与 `convert_text`（自动拦截越出 `--allow-root` 的路径与逃逸符号链接；除非服务端显式传入 `--allow-hidden-keep`，否则拒绝调用方降级为 `hidden_policy="keep"`）。

## 核心能力

### 17 种纯离线格式

| 分类 | 格式（含别名） | 关键特性 |
| :--- | :--- | :--- |
| 办公与电子书 | `.docx` `.xlsx` `.pptx` `.epub` `.odt` | ZIP 防炸弹、DOCX/PPTX OMML 公式转 LaTeX、DOCX 显式修订痕迹（`--track-changes`）、DOCX/ODT 脚注／尾注／批注、PPTX 备注、EPUB `spine` 排序 |
| PDF | 纯文本层 `.pdf`（可选 `pdf` feature） | 按页 `--pages` 提取、多栏与表格、拉丁连字展开、单页文本层快速抽样、扫描件精准返回退出码 `4` |
| 表格与网页 | `.csv`（`.tsv`）`.html`（`.htm`） | 自动识别分隔符、去脚本样式并提取 `title` / `author`、隐藏标签隔离 |
| 结构化与长尾 | `.json` `.xml` `.eml` `.rtf` `.ipynb` `.yaml` `.toml` `.log` `.txt`（`.md`） | JSON 数组转表、IPYNB 跳过 base64 图片、LOG 去 ANSI 与折叠重复行、GBK/Big5 自动转码 |

### 净化、切块与安全

**场景预设**：`--preset llm`（去链 + 中文排版）、`rag`（`llm` + Frontmatter + `512/64` 切块）、`safe`（`llm` + 6 类离线脱敏）；显式传 `--chunk-tokens` 时不会强行带出预设 `64` 重叠。

**RAG 切块（`schema_version = 1` 向后兼容）**：超大表格默认跨块按行拆分并重复表头；`--chunk-context` 在非空 `heading_path` 前置固定中文前缀 `[上下文：H1 > H2]`，并在切块前预扣上下文头、待挂标题与段落分隔符预算；`--chunk-parent-tokens`（严格大于 `--chunk-tokens`）启用严格嵌套父子块；JSONL 自动输出可选 `prev_chunk_id` / `next_chunk_id` / `char_start` / `char_end`、`section_labels` / `page_start` / `page_end` / `block_types`、`title` / `author` 与 `chunk_level` / `parent_chunk_id`（父子块模式切为同层导航链）。

**Human-View 安全隔离**：默认 `--hidden-policy isolate` 隔离确定不可见内容（如 `display:none`、`visibility:hidden`、`hidden` 属性、Word `vanish`、隐藏工作表／行列／幻灯片；DOCX 默认 `--track-changes accept` 保持纯净视图，传 `markup` 输出 CriticMarkup 修订痕迹且脱敏依然穿透生效）；启发式检测 -- 包括 DOCX/PDF 白字／极小字号、内联 `opacity:0` / `font-size:0` 与有界顶层 `<style>` `.class` 隐藏规则 -- 在 `isolate` 下标为可疑告警、在 `--hidden-policy strict` 下全量剥离；加 `--fail-on-hidden` 命中时返回退出码 `5`；MCP 默认锁死 `keep` 降级，仅服务端显式传 `--allow-hidden-keep` 放开。

### 常用子命令与管道

**体检与预览**：`markbrew inspect report.pdf`（可选 `--deep`、`--security`、`--redact`、`--format json`）；目录批处理加 `--dry-run` 仅预览不写盘。

**范围、管道与补全**：`--pages 1,3-5` 指定 PDF 页码；`stdin` 用 `-`（无后缀加 `--from html`）；`--format json` 输出 `{ meta, markdown, chunks, report }`；`markbrew completions powershell|zsh|bash|fish|elvish` 生成补全脚本。

**可选外部 OCR 路由（默认关闭）**：默认版 100% 离线、零内置 OCR 模型；源码加 `--features ocr` 可启用 `openai-compat` / `mineru`（默认轻归一化为 GFM）/ `cmd`（无 shell 直调），支持 `--ocr-dry-run` 与本地缓存，仅限 CLI 单文件／`stdin`，`markbrew mcp` 完全隔离。详见 [docs/guides/ocr-setup.md](docs/guides/ocr-setup.md)。

## 版本选型：默认版 vs 瘦身版

不确定时直接选**默认版**；仅在极小体积、无 PDF / 精确 BPE / MCP 需求时选瘦身版。

| 对比项 | 默认版（`22.68 MiB`） | 瘦身版 `--no-default-features`（`4.47 MiB`） |
| :--- | :--- | :--- |
| 格式与能力 | 17 种格式、`tokens` + `pdf` + `mcp` 全开 | 16 种（无 `.pdf`，返回 `3`）；无精确 BPE 与 MCP（返回 `2`） |
| 净化与切块 | 全部支持（含精确 `o200k_base` / `cl100k_base`） | 全部支持（确定性估算：中文 1 字约 1 tok） |

## 实测基准与工具选型

Windows 10 x64（8 核）、14 份零敏感样本（8 PDF + DOCX/XLSX/PPTX/HTML/CSV/TXT），完整方法见 [bench/BENCHMARK.md](bench/BENCHMARK.md)（快照 `01c18ef`；上文体积为 `v0.11.0` CI 实测）。

| 核心指标 | `markbrew` 默认版 | Python `markitdown 0.1.10` |
| :--- | ---: | ---: |
| 含启动批处理墙钟 | `116.59 ms` | `7,006.48 ms`（慢 **60.1×**） |
| 热启动批处理耗时 | `116.59 ms` | `3,897.06 ms`（慢 **33.4×**） |
| 峰值内存（RSS） | `27.76 MiB` | `139.88 MiB`（高 **5.0×**） |

以下仅按架构边界做客观分工（未做同台跑分）：

| 工具 | 核心强项 | 与 `markbrew` 的分工 |
| :--- | :--- | :--- |
| `markitdown` | Python 生态通用转换与灵活扩展 | `markbrew` 零依赖、更快更省内存，且内置隐藏隔离与 MCP |
| `MinerU` | 专业 PDF 视觉版面与扫描件 OCR | 日常离线走 `markbrew`；复杂／扫描 PDF 可 `--ocr-provider mineru` 升级 |
| `Docling` | 企业级 Python / ML 版面理解 | 轻量本地 CLI、CI 批处理与 `stdio` MCP 优先用 `markbrew` |
| `Pandoc` | Haskell 单二进制标记语言互转 | Pandoc 强在排版互转；`markbrew` 聚焦面向 LLM 的读取、净化、切块与 MCP |

### 什么时候不适合用 `markbrew`

- **开箱直出纯扫描件或图片 PDF**：默认二进制零内置 OCR 模型，遇到无文本层扫描件会显式返回退出码 `4`（`NeedsOcr`），不会静默输出空文本；如需识别，请显式启用 `--features ocr` 外接适配器或交给专业 OCR 流水线。
- **无竖线发票、稀疏表单或重度视觉版面 PDF**：文本层 PDF 解析基于纯离线 `pdf_oxide`（不做 ML 版面识别）；稀疏无竖线发票、密集图表卡片页或缺失 `/ToUnicode` 的老旧公式字体，建议优先 `pdfplumber`、`MinerU` 或 `Docling`。
- **把离线清洗当成浏览器级 HTML 安全边界**：静态 DOM 与有界 CSS 扫描可拦截常见隐藏提示词注入（`isolate` / `strict`），但 `markbrew` 不执行 JavaScript 也不计算完整页面布局，不可信外部网页仍需下游安全隔离。
- **老旧二进制 Office 与多媒体**：`.doc`、`.xls`、`.ppt`、音视频转录、桌面 GUI 以及内置 Python / ONNX 模型推理明确不在项目范围内。

## 退出码

| 码 | 含义 | 典型场景 |
| :--- | :--- | :--- |
| `0` | 成功（含非致命告警） | 正常转换、自动转码、单块超长保护告警 |
| `1` | 运行时 / 安全错误 | IO 失败、魔数伪造、ZIP 炸弹或体积超限 |
| `2` | 用法错误 / 文档损坏 | 参数冲突、损坏 PDF、瘦身版调 `--tokens`/`mcp`、未编入 `ocr` 传 `--ocr-*` |
| `3` | 不支持 / 受保护 | 老旧 `.doc`/`.xls`/`.ppt`、瘦身版遇 `.pdf`、加密文档 |
| `4` | 需前置 OCR | 有效 PDF 但 0 可提取字符且未启用外部 OCR |
| `5` | 隐藏内容拦截 | 开启 `--fail-on-hidden` 且检测到隐藏或高风险不可见内容 |

## 源码构建与文档导航

```powershell
cargo test --workspace                        # 默认全功能轨
cargo test --workspace --no-default-features  # 瘦身轨
cargo build --release --features ocr -p markbrew  # 可选外部 OCR 路由（Rust >= 1.92）
```

<details>
<summary>近期版本价值速览（<code>v0.8.0</code>--<code>v0.11.1</code>）</summary>

| 版本 | 解决什么痛点 | 核心收益 |
| :--- | :--- | :--- |
| `v0.11.1` | 上游 PDF 性能回退与抽样重开销、连字乱码、CSS 隐匿漏检、上下文头超预算 | 升级 `pdf_oxide 0.3.83` 且 `inspect` 切单页 `has_text_layer`；展开 PDF 拉丁连字；补齐 HTML `<style>` `.class` 与内联启发式隐藏检测；预扣 `--chunk-context` 预算 |
| `v0.11.0` | 审阅修订与 ODT 批注丢失、RAG 缺页码／块类型／元数据过滤 | DOCX `--track-changes markup` 修订痕迹（保脱敏）；ODT 脚注／尾注／批注对齐；JSONL 新增可选 `section_labels`、`page_start`/`page_end`、`block_types`、`title`/`author` |
| `v0.10.0` | 超大表撑爆预算、缺父子召回层级、列表／引用／偏移隐患 | 默认按行拆表并重复表头；可选父子块嵌套切块；修复失配伪造偏移、列表／引用粘连与中文 overlap 误插空格 |
| `v0.9.0` | RAG 切块缺上下文、难定位原文 | 可选 `--chunk-context` 面包屑注入与 JSONL 前后链／字符偏移 |
| `v0.8.0` | MinerU 表格为 HTML、DOCX 脚注／批注丢失 | MinerU v4 输出默认轻归一化为 GFM；回收 DOCX 脚注／尾注／批注 |

</details>

[文档索引](docs/README.md) · [架构设计（含流程图）](docs/architecture.md) · [MCP 接入指南](docs/guides/mcp-setup.md) · [OCR 指南](docs/guides/ocr-setup.md) · [markitdown 基准](bench/BENCHMARK.md) · [PDF 引擎基准](bench/PDF-BENCHMARK.md) · [CHANGELOG](CHANGELOG.md) · [ROADMAP](ROADMAP.md)

## 许可证

采用 **`MITNC-1.1`**（非 OSI 源码可用协议，原文见 [LICENSE](LICENSE)）：允许自由使用、修改、分发与商用，明确豁免用户文档与输出（含通过 CLI / IDE / MCP / AI 客户端处理）及独立评估基准；禁止自动化抓取、将本作品用于模型训练／微调／蒸馏或生成合成数据复刻能力，并依据欧盟 DSM 指令（2019/790）第 4(3) 条保留 TDM 选择退出权。

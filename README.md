# markbrew

**中文** | [English](README.en.md)

Pour in messy docs. Brew pure Markdown for LLMs.

`markbrew` 是零 Python、零 ONNX 依赖的纯 Rust 单二进制文档转 Markdown CLI 与 `stdio` MCP Server。把办公文档、PDF、网页、邮件与结构化文本离线萃取出干净、脱敏、省 Token 的 Markdown、JSON 或 JSONL。

> **核心收益（`v0.1.0` 14 份轻量样本实测 vs `markitdown 0.1.10`）**：含启动墙钟快 **60.1×**（热启动 **33.4×**）｜峰值内存低 **5.0×**｜零 Python／零 ONNX 单二进制离线即用。

> 当前版本：`v0.10.0` -- 支持 **17 种纯离线格式**（`.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` / `.pdf` / `.csv` / `.html` / `.json` / `.xml` / `.eml` / `.rtf` / `.ipynb` / `.yaml` / `.toml` / `.log` / `.txt`），默认启用 Human-View 隐藏内容隔离、DOCX / PPTX OMML 公式转 LaTeX、DOCX 脚注／尾注／批注与超大表跨块按行拆分重复表头，支持可选 `--chunk-context` 面包屑注入、`--chunk-parent-tokens` 父子块嵌套切块与 JSONL 导航元数据（`schema_version = 1`），并提供默认关闭的可选 `--features ocr` 外部 OCR 路由（`mineru` 输出默认轻归一化）。

## 一眼看懂工作流

```mermaid
flowchart LR
    In["Input (File / stdin / Dir / MCP)"] --> Guard["Sniffer & Security Guards"]
    Guard --> Parse["FormatParser (17 formats)"]
    Parse --> IR["Document IR (meta + blocks)"]
    IR --> Pass["TransformPass (strip-links / clean-cn / redact)"]
    Pass --> Chunk["Chunker (optional heading-aware)"]
    Chunk --> Emit["Emitter (md / json / jsonl)"]
    Emit --> Out["Output (stdout / file / out-dir / MCP)"]
```

- **Agent 速读入口**：先看本图，再查下方「支持格式」与「最短路径」；架构、模块边界与安全决策流见 [docs/architecture.md](docs/architecture.md)。
- **输入输出铁律**：`stdout` 只输出纯净转换结果（MCP 模式只输出 JSON-RPC 帧），诊断告警与 Token 统计全部写入 `stderr`。
- **可选外部 OCR 路由（默认关闭）**：默认构建保持 100% 离线、零内置 OCR 模型；源码编译时显式加 `--features ocr` 可启用按页路由外部 OCR（`openai-compat` / `mineru` / `cmd`），仅作用于 CLI 单文件与 `stdin`，`markbrew mcp` 默认不暴露也不调用外部 OCR。

## 支持格式（17 种，全离线）

| 分类 | 格式（含别名） | 关键特性 |
| :--- | :--- | :--- |
| 办公与电子书 | `.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` | ZIP 魔数与防炸弹预检、DOCX / PPTX OMML 公式转 LaTeX（`$...$`/`$$...$$`）、DOCX 脚注／尾注／批注、PPTX 放映顺序与备注、EPUB 按 OPF `spine` 排序、ODT 表格尾空列裁剪 |
| PDF | 纯文本层 `.pdf`（可选 `pdf` feature） | 按页 `--pages` 提取、多栏与表格、扫描件精准返回退出码 `4` 提示前置 OCR |
| 表格与网页 | `.csv`（`.tsv`）/ `.html`（`.htm`） | 自动识别分隔符、HTML 去脚本样式并提取 `title` / `author` |
| 结构化与长尾 | `.json` / `.xml` / `.eml` / `.rtf` / `.ipynb` / `.yaml`（`.yml`）/ `.toml` / `.log` / `.txt`（`.md`） | JSON 扁平数组转表、XML 去注释保真代码块、EML 折叠头与附件清单、RTF GBK/`\uN` 解码、IPYNB 平衡输出并跳过 base64 图片、YAML/TOML 保真围栏、LOG 去 ANSI 与折叠重复行、GBK/GB18030/Big5 自动转码 |

## 近期版本价值速览（`v0.6.0`--`v0.10.0`）

| 版本 | 解决什么痛点 | 直接提效／收益 |
| :--- | :--- | :--- |
| `v0.10.0` | 超大表整块撑爆预算、切块缺父子召回层级、列表／引用与偏移边界隐患 | 默认按行拆表并重复表头；新增可选 `--chunk-parent-tokens` / `chunk_parent_tokens` 父子块（`schema_version = 1` 兼容）；修复失配伪造偏移、列表／引用粘连与中文 overlap 误插空格 |
| `v0.9.0` | RAG 切块缺章节上下文、难定位原文偏移 | 可选 `--chunk-context` 注入面包屑并重算 Token；JSONL 增可选前后链与字符区间，保持 `schema_version = 1` |
| `v0.8.0` | MinerU 表格为 HTML、DOCX 脚注／批注丢失 | MinerU v4 输出默认轻归一化为 GFM；完整回收 DOCX 脚注／尾注／批注并沿用隐藏内容隔离 |
| `v0.7.0` | 纯扫描 PDF 无法直转且担心隐式联网成本 | 新增默认关闭的 `--features ocr` 外部路由（3 适配器、缓存与 `--ocr-dry-run`），默认版保持全离线与 MCP 隔离 |
| `v0.6.0` | 开发者常用文本与日志格式需额外脚本清洗 | 零新依赖离线格式 `13 -> 17`（`.ipynb`/`.yaml`/`.toml`/`.log`）；macOS Release 构建提速约 **3.3×**（`35m -> 10m 36s`） |

## 版本选型：默认版 vs 瘦身版

不知道选哪个版本时，**优先选默认版**；仅在需要极小体积、只处理 Office / 网页 / 文本且不需要 PDF / 精确 BPE / MCP 时选瘦身版。

| 对比项 | 默认版（`default`） | 瘦身版（`slim` / `--no-default-features`） |
| :--- | :--- | :--- |
| 包含 Cargo features | `tokens` + `pdf` + `mcp` | 全部关闭 |
| Windows x64 体积（`v0.9.0` 实测） | `22.62 MiB` | `4.44 MiB` |
| 支持格式 | 17 种（含纯文本层 `.pdf`） | 16 种（不含 `.pdf`，遇 PDF 返回退出码 `3`） |
| 净化管道（去链 / 中文排版 / 脱敏 / Frontmatter） | 全支持 | 全支持 |
| `--preset` / `inspect` / `completions` | 全支持 | 全支持（PDF `inspect` 返回 `0` 并标 `feature_enabled: false`） |
| `--chunk-tokens` 语义切块 | 支持（精确 BPE 计数） | 支持（确定性估算：中文 1 字约 1 tok，其余 4 字符约 1 tok） |
| `--tokens` 精确 BPE 计量与模型费用估算 | 支持（`o200k_base` / `cl100k_base`） | 不支持（调用返回退出码 `2`；`inspect --deep` 省略 `tokens`） |
| `markbrew mcp` stdio MCP Server | 支持（4 个只读工具） | 不支持（调用返回退出码 `2`） |
| 推荐场景 | 本地主力机、Agent / MCP 接入、PDF 与 RAG 流水线 | 容器/CI/受限环境、无 PDF 轻量化批处理、纯文本与 Office 转换 |

## 最短路径速查

### 1. 一键安装（推荐）

```sh
# macOS / Linux（默认安装默认版至 ~/.local/bin，自动校验 SHA-256）
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | sh

# 如需安装瘦身版，传入 MARKBREW_VARIANT=slim
curl -fsSL https://raw.githubusercontent.com/usehaoV/markbrew/main/install.sh | MARKBREW_VARIANT=slim sh
```

```powershell
# Windows x64（默认安装默认版至 ~\.local\bin，自动校验 SHA-256）
irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex

# 如需安装瘦身版，先设置环境变量 MARKBREW_VARIANT
$env:MARKBREW_VARIANT = 'slim'; irm https://raw.githubusercontent.com/usehaoV/markbrew/main/install.ps1 | iex
```

> Windows 原地升级提示：若运行中的 MCP 客户端正在占用 `markbrew.exe`，`install.ps1` 会自动把旧文件改名为 `markbrew.old.<时间戳>.bak` 并换入新版（不中断当前会话）；重启客户端后，下次运行 `install.ps1` 会静默清理已解锁的 `.bak`。

除预编译二进制外，从 `v0.5.0` 起也提供两个生态渠道入口：

```sh
# crates.io（需 Rust 工具链 >= 1.92；瘦身版可加 --no-default-features）
cargo install markbrew
```

- **Official MCP Registry**：命名空间为 `io.github.usehaoV/markbrew`（`stdio` 传输，关联各平台 `.mcpb` 发行包与 SHA-256 校验）。

### 2. 三条高频命令

```powershell
# 1) 单文件场景预设净化（llm / rag / safe），可再叠加 --frontmatter / --tokens / -o
markbrew spec.docx --preset safe --frontmatter --tokens -o spec.md

# 2) 目录并发批处理并流式输出 RAG 切块 JSONL（遵循 .gitignore；可选 --chunk-context / --chunk-parent-tokens）
markbrew ./docs --glob "*.pdf" --format jsonl --chunk-tokens 512 --chunk-overlap 64 --chunk-context

# 3) 启动只读白名单 stdio MCP Server（暴露 4 个工具）
markbrew mcp --allow-root ./docs
```

### 3. 常用扩展参数与子命令

- `markbrew spec.docx --preset llm` / `--preset rag` / `--preset safe`：`llm` = 去链 + 中文排版；`rag` = `llm` + Frontmatter + `512/64` 切块；`safe` = `llm` + 脱敏。正向叠加，显式传 `--chunk-tokens` 时不会强行带出预设 `64` 重叠；加 `--chunk-context`（需配合 `--chunk-tokens` 或 `--preset rag`）会在非空 `heading_path` 切块后置注入 `[上下文：H1 > H2]` 并重算 `token_count`（实际 `token_count` 可能超过 `--chunk-tokens`）；加 `--chunk-parent-tokens`（需严格大于 `--chunk-tokens`）启用父子块嵌套切块，超大表格默认跨块按行拆分并重复表头；`--format jsonl`（保持 `schema_version = 1`）同步附带可选 `prev_chunk_id` / `next_chunk_id` / `char_start` / `char_end` 以及父子块模式下的 `chunk_level` / `parent_chunk_id`（同层导航链）。
- `markbrew spec.docx --hidden-policy isolate --fail-on-hidden`：默认即 `isolate`（隔离规范确定不可见内容，可疑启发式项保留并告警）；可选 `strict` 或 `keep`；命中 `--fail-on-hidden` 时返回退出码 `5`；`--show-hidden` 仅在 JSON 报告中附带预览（搭配 `--redact` 强制脱敏）；`--exclude-notes` 仅告警不记 hidden finding。
- `markbrew inspect report.pdf --security`：执行隐藏内容扫描（可叠加 `--show-hidden`、`--redact` 与 `--fail-on-hidden`）；`inspect --fail-on-hidden` 照常输出完整报告并以退出码 `5` 退出。
- `markbrew mcp --allow-root ./docs`：MCP 默认拒绝调用方传入 `hidden_policy="keep"`（防提示注入绕过隔离）；确需放开时显式添加 `--allow-hidden-keep`。
- `markbrew inspect report.pdf`：离线轻量体检（格式、体积、`sha256`、ZIP 安全预检、PDF 页数与文本层抽样）；加 `--deep` 触发完整解析与大纲（加 `--redact` 仅输出脱敏计数、不回显原文）；支持 `--format json`，诊断成功固定返回 `0`。
- `markbrew completions powershell`：生成 Shell 自动补全脚本（支持 `bash` / `elvish` / `fish` / `powershell` / `zsh`），一行启用：`powershell | Out-String | Invoke-Expression`、`zsh > "${fpath[1]}/_markbrew"`、`bash > ~/.local/share/bash-completion/completions/markbrew`、`fish > ~/.config/fish/completions/markbrew.fish`。
- `markbrew ./docs --output-dir ./out-md --dry-run`：仅预览待转换文件与目标路径，不写盘、不创建输出目录。
- `markbrew report.pdf --pages 1,3-5 --clean-cn`：仅提取指定 PDF 页码范围。
- `Get-Content page.html | markbrew - --clean-cn --redact`：通过 `stdin` 管道转换（无后缀可加 `--from html`）。
- `markbrew ./docs --output-dir ./out-md --clean-cn --redact`：镜像源目录结构落盘，防自扫描与同名覆盖。
- `markbrew paper.pdf --format json --chunk-tokens 512 -o paper.json`：输出 `{ meta, markdown, chunks, report }`。

> MCP 接入（Antigravity / Gemini CLI / Cursor / Codex / OpenCode / Zed）与推荐调用流程图见 [docs/guides/mcp-setup.md](docs/guides/mcp-setup.md)。

### 4. 可选外部 OCR 路由（源码 `--features ocr`，默认关闭）

默认发行版保持纯离线、不启用 `ocr` 特性；需要处理扫描 PDF 时可按需源码启用（`cargo build --release --features ocr -p markbrew`）。

- **Top 3 适配器**：`openai-compat`（任意兼容 `/chat/completions` 的 VLM 端点，默认读取 `OPENAI_API_KEY`）、`mineru`（MinerU v4 异步批量接口，默认 `https://mineru.net/api/v4`、`vlm`、`MINERU_API_KEY`，`v0.8.0` 起默认轻归一化 HTML `<table>` 与转义 `\- ` 列表）、`cmd`（直调本机可执行文件，不经 shell，支持 `{input}` / `{page}` / `{mime}` 占位符与 `MARKBREW_OCR_*` 环境变量）。
- **低成本与安全默认值**：仅对「去空白字符数 `< --ocr-min-chars`（默认 `30`）且含图像对象」的页面发起识别；默认 `--ocr-max-pages 20`、并发 `2`、`--ocr-dry-run` 零请求预估页数与图片体积；按 `sha256(pdf) + page + provider + model` 缓存在系统缓存目录（可用 `--ocr-cache-dir` 覆写或 `--no-ocr-cache` 关闭）；禁用重定向、拒绝公网明文 `http://`（仅允许 `https://` 与本机／内网地址）、单页失败立即中止。
- **范围边界**：当前仅支持 CLI 单文件与 `stdin` 模式，不支持目录批处理；正文保持纯净无注释，OCR 页码写入 `meta.ocr_pages` 与 `warnings`；`markbrew mcp` 不暴露且不调用外部 OCR。

```powershell
# 1) 零请求预估扫描页与图片体积
markbrew scan.pdf --ocr-dry-run

# 2) OpenAI-compatible 视觉模型（如本地 Ollama 或兼容云端网关）
markbrew scan.pdf --ocr-provider openai-compat --ocr-base-url http://localhost:11434/v1 --ocr-model qwen2.5vl:7b

# 3) MinerU v4 API（默认读 MINERU_API_KEY 环境变量）
markbrew scan.pdf --ocr-provider mineru -o scan.md

# 4) 本地外部 CLI 钩子（直调，不经 shell，示例为 tesseract）
markbrew scan.pdf --ocr-provider cmd --ocr-cmd tesseract --ocr-cmd-arg "{input}" --ocr-cmd-arg stdout --ocr-cmd-arg -l --ocr-cmd-arg chi_sim+eng
```

> 完整配合指南（智谱 `glm-4v-flash` / MinerU v4 JWT 避坑 / 本地 Tesseract 与 Ollama、实测对比与常见报错排查）见 [docs/guides/ocr-setup.md](docs/guides/ocr-setup.md)。

## 源码构建与双轨验证

前提：Rust 工具链（`edition = "2024"`，`rustc >= 1.92`）。

```powershell
cargo test --workspace                        # 默认全功能轨（含 tokens + pdf + mcp）
cargo test --workspace --no-default-features  # 精简瘦身轨（零重体积依赖）
cargo build --release                         # 默认版（v0.9.0 CI Windows x64 实测 22.62 MiB）
cargo build --release --no-default-features -p markbrew  # 瘦身版（4.44 MiB）
cargo build --release --features ocr -p markbrew         # 默认功能 + 可选外部 OCR 路由
```

## 实测基准摘要（vs Python `markitdown 0.1.10`）

Windows 10 x64（8 核）、14 份零敏感样本（8 PDF + DOCX/XLSX/PPTX/HTML/CSV/TXT），完整方法与明细见 [bench/BENCHMARK.md](bench/BENCHMARK.md)。

| 指标 | `markbrew` 默认版 | `markitdown 0.1.10` |
| :--- | ---: | ---: |
| 二进制 / `site-packages` 体积 | `21.49 MiB`（瘦身版 `3.26 MiB`） | `278.42 MiB`（不含 Python 本体） |
| CLI 冷启动（`--help` 中位数） | `15.27 ms` | `3,387.05 ms`（慢约 **222×**） |
| 14 文件批处理（热启动内部耗时） | `116.59 ms` | `3,897.06 ms`（慢约 **33.4×**） |
| 14 文件批处理（含启动墙钟） | `116.59 ms` | `7,006.48 ms`（慢约 **60.1×**） |
| 14 文件批处理峰值内存（RSS） | `27.76 MiB` | `139.88 MiB`（高约 **5.0×**） |

> 注：表格为基准采集快照（`01c18ef`）；`v0.9.0` CI Windows x64 Release 实测默认版 `22.62 MiB` / 瘦身版 `4.44 MiB`。瘦身版不含 `.pdf`，因此未单独计入上述 14 份含 PDF 样本的耗时与内存对比。

### 同类工具怎么选（按场景分工）

以下仅按架构与能力边界做客观分工，未做本机同台跑分（实测数据仅针对上表 `markitdown 0.1.10`）：

| 工具 | 核心定位与优势 | 与 `markbrew` 边界／建议搭配 |
| :--- | :--- | :--- |
| `markitdown` | 微软 Python 生态通用转换器，依赖与扩展灵活 | 需 Python 环境；`markbrew` 主打零依赖单二进制、批处理更快更省内存，且内置隐藏内容隔离与 MCP 接入 |
| `MinerU` | 专业 PDF 视觉版面与扫描件 OCR 解析（强于复杂表格／公式／多栏） | 依赖重型模型或云端 API；日常高速离线与安全前置优先用 `markbrew`，扫描件／复杂 PDF 可通过 `--ocr-provider mineru` 无缝升级 |
| `Docling` | 面向企业文档 AI 的 Python / ML 版面理解与结构提取框架 | 资源开销与部署链路较重；轻量本地 CLI、CI 批处理与 Agent `stdio` MCP 场景更适合 `markbrew` |
| `Pandoc` | 成熟的 Haskell 单二进制标记语言互转工具（离线快，覆盖大量出版／排版格式） | 原生不支持 PDF/XLSX/PPTX 输入，强项在「格式互转与排版导出」；`markbrew` 聚焦「面向 LLM / RAG 的读取、净化、脱敏、切块、隐藏隔离与 MCP」 |

> **推荐组合流**：日常文本层文档、代码仓库与 Agent 工具调用直接走 `markbrew` 全离线快车道；`markbrew` 默认纯文本层 `pdf_oxide` 不擅长复杂多栏卡片与合并表，遇到纯扫描或复杂排版 PDF，建议通过 `--features ocr` + `--ocr-provider mineru` 按页升级解析并自动轻归一化为 GFM。

## 退出码契约

| 退出码 | 含义 | 典型场景 |
| :--- | :--- | :--- |
| `0` | 成功（含非致命告警） | 正常转换、非 UTF-8 自动转码、超长代码块整块保留切块告警 |
| `1` | 运行时 / 文件级错误 | IO 失败、魔数伪造、ZIP 炸弹或体积超限、批处理存在失败文件 |
| `2` | 用法错误 / 文档损坏 | 批处理缺 `--output-dir` 或 `--format jsonl`、损坏 PDF、瘦身版调 `--tokens` / `mcp`、未编入 `ocr` 特性却传 `--ocr-provider` / `--ocr-dry-run` |
| `3` | 不支持 / 受保护 | 老旧 `.doc`/`.xls`/`.ppt`、瘦身版遇 `.pdf`、加密文档 |
| `4` | 需前置 OCR | PDF 有效但 0 可提取字符（纯扫描图像件，且未启用 `--ocr-provider` 外部路由） |
| `5` | 隐藏内容拦截 | 启用 `--fail-on-hidden` 且检测到隐藏或高风险不可见内容（批处理非 `--fail-fast` 下全为隐藏拦截时亦返回 `5`） |

## 相关文档

- [文档总索引](docs/README.md)
- [产品、技术与架构总设计（含流程图）](docs/architecture.md)
- [MCP 接入指南（含调用时序图）](docs/guides/mcp-setup.md)
- [markitdown 对比基准报告](bench/BENCHMARK.md)
- [PDF 引擎选型基准报告](bench/PDF-BENCHMARK.md)
- [项目进度与验证](ROADMAP.md)
- [工程规范](AGENTS.md)

## 许可证

采用 **MIT + No Training & No Crawling License（`MITNC-1.1` / `LicenseRef-MITNC-1.1`）** 源码可用协议（非 OSI 认证开源），完整原文见 [LICENSE](LICENSE)。对所有人授予与 MIT 同等的自由使用、修改、分发与商用权限，并明确豁免用户文档与转换输出（`User Content`），显式放行通过任意 CLI / IDE / MCP Host / AI 客户端（含 Claude、Claude Code、Codex、Cursor、Gemini CLI 等）调用本工具处理用户内容以及独立模型评估与开源社区基准测试；仅禁止对本作品本身（源码、项目文档、测试夹具与基准脚本）进行自动抓取、训练、微调、蒸馏或借本作品合成数据复制模型能力，且含欧盟 DSM 指令第 4(3) 条 TDM opt-out 保留声明。

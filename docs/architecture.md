# markbrew 架构设计文档（产品 / 架构 / 技术三维蓝图）

> 状态：现行版（`v0.1.0` 基线）-- 与当前 2-crate 实现完整同步（7 类格式解析、LLM 净化流水线、标题感知语义切块、JSON / JSONL 多路渲染、`ripgrep` 风格目录并发批处理、`rmcp` `stdio` MCP Server、Release 瘦身调优与对标 `markitdown` 实测基准）。

## 1. 产品思维：为什么做、给谁用、赢在哪里

### 1.1 核心定位与价值主张

一句话定位：**Pour in messy docs. Brew pure Markdown for LLMs.**

`markbrew` 不是大而全的文档智能平台，而是一把**零 Python、零 ONNX 依赖的纯 Rust 单二进制瑞士军刀**：把散落的办公文档、PDF 与网页离线「萃取」成干净、脱敏、省 Token、可直接喂给大模型与 RAG 管线的 Markdown 或结构化 JSON / JSONL。

### 1.2 核心用户与真实场景（JTBD）

- **AI 应用与 RAG 工程师**：在容器、CI 或 Java / Go / Rust 服务端旁路调用轻量可执行文件预处理知识库文档，直接按标题语义切块并流式输出 JSONL，无需拉起数百 MB 的 Python + `onnxruntime` 运行时。
- **所有支持 MCP 的 AI Agent 用户（Antigravity / Gemini CLI / Cursor / Codex / OpenCode / Cline 等）**：通过 `markbrew mcp` 让任意兼容 MCP 的 Agent 直接、离线、低延迟、受白名单约束地读取本地文档。
- **中文创作者与知识管理用户**：把网页 HTML、Word 稿件、Excel 报表、PPT 课件与 PDF 文档一键转为排版规范、去除隐私密钥、且可观测上下文 Token 成本的 Markdown。

### 1.3 竞品与已有项目横向对比

- **`microsoft/markitdown`（Python）**：生态标杆、格式覆盖极广，但强依赖 Python 运行时且引入 `onnxruntime` 等重量级依赖，冷启动慢、镜像大、跨平台分发繁琐。**`markbrew` 的切入点**：承接最核心的 80% 办公与 PDF 文档场景，用单一二进制与毫秒级离线管道实现降维体验。
- **`xberg-io/xberg`（原 `kreuzberg`，Rust）**：重型文档智能引擎，覆盖近百种格式、OCR 与多语言 FFI 绑定。**`markbrew` 的差异化**：不做重型 OCR 与多语言绑定，专注纯 Rust 极简 CLI + 开箱即用 LLM 净化与切块管道 + 中文细节友好。
- **`pandoc`（Haskell）**：学术出版与富格式互转利器，但并非面向 LLM 上下文预算、离线敏感信息脱敏、RAG 语义切块与 MCP 工作流设计，也不直接支持 `.xlsx` / `.pptx` 面向检索的分节表格化输出。

### 1.4 MVP 边界：必须做 vs 坚决不做

**MVP 必须做**

- 格式（已全部落地）：`.docx` / `.xlsx` / `.pptx` / 纯文本层 `.pdf` / `.csv`（含 `.tsv`）/ `.html` / `.txt`（含 `.md`）。
- 入口：单文件、`stdin` 管道、目录并发批处理与 `markbrew mcp` `stdio` 服务。
- 管道开关：`--strip-links`、`--clean-cn`、`--redact`、`--tokens`、`--chunk-tokens`、`--chunk-overlap`、`--format md|json|jsonl`、`--output-dir`、`--glob`、`--no-ignore`、`--fail-fast`。
- 交付物：Windows / macOS / Linux 单二进制 Release、中英双语 README、MCP 接入指南与对标 Python `markitdown` 的可复现基准表。

**MVP 坚决不做（守住边界防失焦）**

- 不做 OCR（扫描件 PDF 与图片文字识别，改为精准识别并返回退出码 `4` 引导前置 OCR）与音视频语音转录。
- 不做 ML 版面检测模型（如 YOLO / ONNX）。
- 不做桌面 GUI 或 Web 管理后台。
- 不做主动联网爬虫（规避 SSRF 与浏览器依赖）。
- 不做动态脚本插件引擎（保持稳定静态 Trait 与清晰 CLI）。

---

## 2. 从离线原型到 `markbrew` 的三维重构对照

项目最初将一批经过验证的纯 Rust 离线文档处理核心模块（文档转 Markdown、BPE 分词、6 类 O(N) 脱敏与中文排版净化）重构为独立的 CLI 与 MCP 产品。面向跨平台离线分发与 AI Agent 集成目标，完成了产品、架构与技术三维演进：

### 2.1 产品维度重构

- **管道优先 CLI + 安全批处理护栏**：所有诊断告警、切块统计与 Token 报告严格写入 `stderr`，`stdout` 永远只输出纯净 Markdown / JSON / JSONL；目录批处理强制要求 `--output-dir <DIR>` 或 `--format jsonl`，彻底杜绝就地污染源目录或终端刷屏。
- **场景化开关与可配置上限**：移除面向表单上传的 `4 MB` / `100 KB` 硬编码限制，改为可配置 `Limits`（默认支持 `64 MiB` 输入且输出默认不截断），并通过 `--from` 支持 `stdin` 无后缀输入。
- **补齐办公三件套与 PDF 闭环**：在原有 `.docx` / `.xlsx` 基础上补齐 `.pptx`（放映顺序、表格、外链、备注）与纯文本层 `.pdf`（多栏、中文 CMap、表格、超链接与纯扫描件精准识别），以 `SectionBreak` 统一表达工作表、幻灯片与 PDF 分页边界。

### 2.2 架构维度重构

- **2-crate 纯净分层**：核心库 `markbrew-core` 零目录遍历、零线程池、零 CLI 耦合，只聚焦解析、IR、净化、切块与渲染；`markbrew-cli` 独占 `clap`、`ignore`、`rayon` 与可选 `rmcp`，保持核心库极易复用于服务端、MCP 或 SDK。
- **统一 `Document IR` 消除字符串来回修补**：所有解析器统一产出 `Document { meta, blocks }`，`TransformPass` 与 `Chunker` 直接操作结构化语义块，天然保护 `Block::CodeBlock` 与 `Block::Table`。
- **3 组最小 Trait 契约**：`FormatParser`、`TransformPass`、`Emitter` 清晰切分「解析 -- 净化 -- 切块 -- 渲染」边界，新增 `JsonEmitter` 与 `JsonlEmitter` 无需侵入修改既有解析器。

### 2.3 技术维度重构

- **消除跨模块代码重复**：将 `is_cjk`、字符／词数统计、UTF-8 BOM 解码与 `{{template_vars}}` 提取统一沉淀至 `markbrew-core::text`；将单块 Markdown 渲染逻辑抽取为 `render_block` 供 `MarkdownEmitter` 与 `Chunker` 复用。
- **结构化错误与精确退出码**：核心层统一 `thiserror` 枚举 `CoreError`，CLI 顶层 `anyhow` 包装并精准映射 `0 / 1 / 2 / 3 / 4` 五档退出码。
- **可选重体积 Feature 双轨裁剪**：将 `tiktoken-rs`（`tokens`）与 `pdf_oxide`（`pdf`）均设为默认开启且可独立关闭的 Cargo feature，兼顾开箱全功能与极简容器分发（`--no-default-features` 双轨门禁持续验证）。

---

## 3. 架构思维：简洁分层与可扩展管线

### 3.1 Workspace 划分（2-Crate 架构）

```text
markbrew/
├── Cargo.toml                     # Workspace 配置、license-file = "LICENSE"、Release Profile
├── tests/fixtures/pdf/            # 10 份零敏感合成中英文 PDF 夹具（总计约 526 KB）
└── crates/
    ├── markbrew-core/             # 无 CLI / 目录遍历 / 线程池耦合的核心库
    │   └── src/
    │       ├── error.rs           # CoreError（含 NeedsOcr、EncryptedOrProtected、ParseError 等）
    │       ├── limits.rs          # Limits（输入 / ZIP 防炸弹 / 表格 / 输出统一上限）
    │       ├── ir.rs              # FormatKind、DocMeta、Block、Document、Chunk、PipelineReport
    │       ├── traits.rs          # FormatParser / TransformPass / Emitter 三组小 Trait
    │       ├── text.rs            # is_cjk、词数统计、SHA-256、BOM 容错解码、模板变量提取
    │       ├── sniffer.rs         # 魔数优先（PK / %PDF- / NUL）+ 扩展名辅助格式嗅探
    │       ├── parser/
    │       │   ├── zip_guard.rs   # ZIP 魔数校验、防炸弹实测解压预检、加密包识别
    │       │   ├── md_blocks.rs   # 轻量单遍 Markdown/纯文本行扫描至 Block IR
    │       │   ├── docx.rs        # Word XML（标题、行内格式、超链接、列表、表格）
    │       │   ├── xlsx.rs        # Excel（calamine 多工作表 -> SectionBreak + Table）
    │       │   ├── pptx.rs        # PowerPoint XML（sldIdLst 放映顺序、占位符降噪、表格、备注）
    │       │   ├── pdf.rs         # PDF（pdf_oxide，受 pdf feature 控制；扫描件 NeedsOcr 识别）
    │       │   ├── csv.rs         # CSV / TSV（自动识别分隔符 -> Table）
    │       │   ├── html.rs        # HTML（htmd 过滤噪音标签 + 表格紧凑化 -> Block IR）
    │       │   └── txt.rs         # TXT / MD（容错 UTF-8 解码 -> Block IR）
    │       ├── transform/
    │       │   ├── strip_links.rs # 剥离外链与图片语法，跳过围栏代码与行内代码
    │       │   ├── cn_format.rs   # 单遍 O(N) 保护区切分 + 4 项中文排版净化
    │       │   └── redact.rs      # 6 类零正则 O(N) 离线隐私与密钥脱敏（含代码块）
    │       ├── chunker.rs         # 标题感知语义切块（面包屑、代码块/表格保护、句界拆分、overlap）
    │       ├── tokens.rs          # tiktoken-rs 精确 BPE + 瘦身版确定性中英文估算回退
    │       ├── emitter/
    │       │   ├── markdown.rs    # MarkdownEmitter 与共享 render_block / normalize_markdown
    │       │   ├── json.rs        # JsonEmitter（{ meta, markdown, chunks, report }）
    │       │   └── jsonl.rs       # JsonlEmitter（逐切块或逐文档单行紧凑 JSON）
    │       └── pipeline.rs        # PipelineOptions、convert_bytes、convert_file 总编排
    └── markbrew-cli/              # 单二进制交付入口（bin: markbrew）
        ├── src/
        │   ├── main.rs            # clap 参数、单文件/stdin 编排、退出码映射、stderr 诊断
        │   ├── batch.rs           # ignore + rayon 并发目录批处理、防覆盖重命名、BrokenPipe 保护
        │   └── mcp.rs             # rmcp stdio MCP Server 与 RootGuard 白名单路径守卫
        └── tests/
            ├── cli.rs             # 端到端二进制集成测试（单文件 / PDF / JSONL / 批处理）
            └── mcp.rs             # stdio JSON-RPC 集成测试与越权拦截验证
```

### 3.2 核心数据流管线

```mermaid
flowchart TD
    subgraph S1["1. 输入与解析"]
        direction LR
        Src["Source"] --> Sniff["Sniffer"] --> Parse["FormatParser"] --> IR["Document IR"]
    end

    subgraph S2["2. 净化、切块与输出"]
        direction LR
        Passes["TransformPass"] --> Chunk["Chunker"] --> Emit["Emitter"] --> Meter["Token Meter"] --> Out["Output"]
    end

    IR --> Passes
```

- **输入与解析**：支持单文件、`stdin` 与目录批处理；经魔数与后缀嗅探后，统一解析 `.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv` / `.html` / `.txt` 为 `Document IR`（`DocMeta` + `Vec<Block>`）。
- **净化、切块与输出**：依次执行 `strip-links`、`clean-cn`、`redact` 与标题感知切块（保护代码块与表格），渲染为 Markdown / JSON / JSONL 并可选 BPE Token 统计，输出至 `stdout`、文件、输出目录或 MCP `stdio`。

### 3.3 轻量 `Document IR` 契约

面向 LLM 管线保留 8 种高信噪比语义块：

- **`Document`**：`meta: DocMeta`（`source_name`、`format: FormatKind`、`input_bytes`、`section_count`、`warnings`）+ `blocks: Vec<Block>`。
- **`Block`**：`Heading { level, text }`、`Paragraph(String)`、`List { ordered, items }`、`CodeBlock { lang, code }`、`Table { headers, rows }`、`Quote(String)`、`SectionBreak { label }`、`ThematicBreak`。
- **`Chunk`**：`index`、`heading_path: Vec<String>`、`section_label: Option<String>`、`content: String`、`token_count: Option<usize>`。

### 3.4 三组最小可扩展 Trait

```rust
pub trait FormatParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError>;
}

pub trait TransformPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport);
}

pub trait Emitter {
    fn emit(
        &self,
        doc: &Document,
        chunks: Option<&[Chunk]>,
        report: &PipelineReport,
    ) -> Result<String, CoreError>;
}
```

### 3.5 核心子系统工程设计

- **Office 解析与统一 ZIP 护栏（`zip_guard`）**：DOCX / XLSX / PPTX 共享魔数校验、条目数上限、单条与累计实测解压上限及加密包识别；PPTX 显式匹配 `<p:sldIdLst>` 的 `r:id` 命名空间属性以还原真实放映顺序，过滤页码页脚占位符噪音并提取 `notesSlides` 演讲者备注。
- **纯 Rust PDF 解析（`pdf.rs`）**：基于实测胜出的 `pdf_oxide`（裁剪 `default-features = false, features = ["legacy-crypto"]`），设置 `MAX_PDF_PAGES = 2000` 与表格行列上限；区分 0 页损坏文件（`ParseError` -> 退出码 `2`）、加密文档（`EncryptedOrProtected` -> 退出码 `3`）与有效页但 0 可提取字符的纯扫描图像件（`NeedsOcr` -> 退出码 `4`）。
- **标题感知语义切块（`chunker.rs`）**：追踪 H1--H6 面包屑与 `SectionBreak` 标签；连续标题合并进入正文块避免产生空壳标题块；`CodeBlock` 与 `Table` 绝对不腰斩（单块超预算时整块保留并追加告警）；超长普通文本按换行与中英文句界拆分并兜底按字符安全切分；`overlap_tokens` 仅从未被代码块／表格包裹的安全文本尾部提取。
- **并发目录批处理（`batch.rs`）**：使用 `ignore::WalkBuilder`（设置 `.parents(false)` 与 `.require_git(false)`，遵循目标目录内 `.gitignore` / `.ignore` 且不被外层无关祖先忽略规则误吞）、`OverrideBuilder` 支持多 `--glob`；按归一化相对路径字典序排序后由 `rayon` 并行执行转换；`--output-dir` 自动防自扫描并对同目录同名异后缀文件（如 `item.txt` 与 `item.html`）自动防覆盖重命名；`stdout` 写入捕获 `ErrorKind::BrokenPipe` 优雅退出。

### 3.6 安全与边界护栏

- **零 ML 魔数嗅探**：先核对 `PK\x03\x04`、`%PDF-`、NUL 字节与 HTML/CSV 特征，再结合后缀与 `--from` 参数，防止伪造扩展名绕过校验。
- **单遍 O(N) 文本引擎**：脱敏（6 类敏感数据）与中文排版净化全程手写线性扫描，杜绝 ReDoS；脱敏覆盖 `CodeBlock`，中文排版与剥离外链则严格保护 `CodeBlock` 与行内代码。
- **资源限流**：文件读取前先查 `metadata().len()`，`stdin` 通过 `Read::take(max_input_bytes + 1)` 限流，防止异常大输入引发静默 OOM。
- **MCP 沙箱约束**：`markbrew mcp` `stdout` 仅允许输出 JSON-RPC 帧，所有日志写入 `stderr`；工具保持只读并通过 `--allow-root <dir>` 或 `MARKBREW_ALLOW_ROOTS` 规范化路径（防符号链接与 `..` 穿越）限制访问范围。

---

## 4. 技术思维：依赖选型、实测权衡与契约

### 4.1 已验证依赖栈与构建基线

- **工具链与协议**：Rust `edition = "2024"`、`resolver = "3"`（实测 `rustc 1.101.0` / `cargo 1.101.0`）；根目录采用 `MITNC-1.0`（[LICENSE](../LICENSE)），`Cargo.toml` 统一使用 `license-file = "LICENSE"`。
- **Release Profile**：`opt-level = 3`、`lto = "thin"`、`strip = true`、`panic = "abort"`（避免 `codegen-units = 1` 在重型 PDF 依赖下出现 15 分钟以上卡顿；开启 `panic = "abort"` 后 Windows `x86_64` 默认版从 `26.87 MiB` 压至 `21.49 MiB`，瘦身版从 `4.28 MiB` 压至 `3.26 MiB`）。
- **已落地核心依赖**：
  - `markbrew-core`：`zip = "9"`（仅 `deflate`）、`quick-xml = "0.43"`、`calamine = "0.41"`、`csv = "1.4"`、`htmd = "0.8"`、`serde = "1"`、`serde_json = "1"`、`sha2 = "0.10"`、`thiserror = "2"`，以及可选 feature `tiktoken-rs = "0.12"`（`tokens`）与 `pdf_oxide = "0.3"`（`pdf`，`default-features = false, features = ["legacy-crypto"]`）。
  - `markbrew-cli`：`clap = "4"`、`anyhow = "1"`、`ignore = "0.4"`、`rayon = "1"`，以及默认开启且可裁剪的 `mcp` feature（`rmcp = "3.17"`、`schemars = "1"`、`tokio = "1"` 精简特性）。

### 4.2 关键技术权衡（均已实测验证）

**权衡 1：`tiktoken-rs` 词表与瘦身双轨（已实测）**

- 未含 `pdf_oxide` 的精简基准下，Windows `x86_64` Release 实测：仅启用 `tokens` 为 **9.07 MiB**，`--no-default-features` 为 **2.37 MiB**（词表净占约 **6.69 MiB**）；在完整 `v0.1.0` 开启 `panic = "abort"` 后，默认全功能版为 **21.49 MiB**、瘦身版为 **3.26 MiB**。
- `count_tokens_for_chunking` 在启用 `tokens` 时复用单例 BPE 精确计数；瘦身版自动降级为确定性中英文估算，保证 `--chunk-tokens` 在双轨下均可无障碍运行。

**权衡 2：PDF 纯文本解析库锁定 `pdf_oxide`（已实测定案）**

基于 10 份零敏感合成中英文 PDF（涵盖中英混排、双栏、财务表格、超链接、12 页长文、纯扫描图与截断损坏页，详见 [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md)）：

- **`pdf_oxide 0.3.82`（胜出并锁定）**：9/9 有效样本全通过且 `0` 乱码（`\u{FFFD}`），原生输出 Markdown 表格管道与超链接 URI，中英双栏阅读顺序正确，12 页耗时 **23.37 ms**（比 `pdf-extract` 快约 **13 倍**），纯扫描图 `0` 字符耗时 `0.33 ms`，截断损坏页不 panic。代价是必选依赖使独立 Release 体积约 **15.59 MiB**，因此置于默认开启且可裁剪的 `pdf` Cargo feature 下。
- **`pdf-extract 0.12.1`（淘汰）**：独立体积仅 **1.72 MiB**，但英文基础页断词出错、丢失表格结构与全部超链接 URI，12 页耗时 **302.90 ms**。

### 4.3 结构化错误与退出码契约（已落地）

- `0`：转换成功（含非致命告警，如非 UTF-8 容错替换、表格行列上限截断、超长代码块／表格保持完整切块告警）。
- `1`：运行时或转换失败（IO 错误、魔数伪造、ZIP 炸弹或体积超限拦截、目录批处理存在部分失败文件）。
- `2`：参数错误或损坏解析失败（clap 校验失败、非法 `--from` / `--encoding` / `--chunk-overlap`、目录批处理缺少 `--output-dir` 与 `--format jsonl`、损坏截断 PDF、瘦身版调用 `--tokens`）。
- `3`：不支持的格式（如老旧 `.doc`/`.xls`/`.ppt` 或未启用 `pdf` feature）或加密受保护文档。
- `4`：PDF 有效但无文本层（纯扫描图像件），需前置 OCR 处理。

---

## 5. 版本演进方向

- **`v0.1.0` 基线（当前）**：2-crate Workspace、7 类格式纯离线解析、LLM 净化与脱敏流水线、标题感知语义切块、JSON / JSONL 多路输出、并发目录批处理、`stdio` MCP Server、双轨 Release 瘦身调优、跨平台 CI / Release 工作流与对标 Python `markitdown` 实测基准（[bench/BENCHMARK.md](../bench/BENCHMARK.md)）。
- **后续演进（按需规划）**：GBK / GB18030 / Big5 自动编码检测、PDF `--pages` 按页提取、原生元数据与 YAML Frontmatter、JSONL 增量指纹、MCP `list_files` / `outline` 按需读取、多平台安装脚本与零重依赖长尾格式（`.epub` / `.odt` / `.json` / `.xml`）。

# markbrew 架构设计文档

> 状态：现行版（`v0.11.0` 已正式发布上线，`v0.11.1` 本地发版准备收口中）。
> 面向人类开发者与 AI Agent：**先看第 1 节流程图与分层表，30 秒摸清全局**；切块、可见性、OCR 与目录细节见后续章节。

## 1. 一页看懂（Agent 速读）

```mermaid
flowchart TD
    subgraph Entry["入口层 (包 markbrew)"]
        CLI["CLI 单文件 / stdin / inspect"]
        Batch["目录并发批处理 (ignore + rayon)"]
        MCP["stdio MCP Server (rmcp, RootGuard)"]
        OCR["可选外部 OCR 路由 (--features ocr, 默认关闭)"]
    end

    subgraph Core["核心层 (markbrew-core，零 CLI / 线程池耦合)"]
        Sniff["sniffer.rs (魔数优先 + 后缀兜底)"]
        Guard["zip_guard.rs / Limits (防炸弹与体积上限)"]
        Parse["17 种 FormatParser (parse_with_context)"]
        Hid["hidden.rs (HiddenSummary 对账 / fail-on-hidden)"]
        IR["Document IR (DocMeta + blocks + pending_hidden)"]
        Pass["TransformPass (strip-links / clean-cn / redact)"]
        Chunk["chunker.rs (面包屑 / 拆表重复表头 / 可选父子块)"]
        Emit["Emitter (Markdown / JSON / JSONL)"]
        Tok["tokens.rs (tiktoken-rs / 估算回退)"]
    end

    CLI --> Sniff
    CLI -. "显式 --ocr-provider" .-> OCR
    Batch --> Sniff
    MCP --> Sniff
    OCR -. "回填 Document IR" .-> Pass
    Sniff --> Guard --> Parse --> IR
    IR --> Hid
    Hid --> Pass --> Chunk --> Emit --> Tok
```

| 层级 | Crate / 入口 | 职责 | 边界 |
| :--- | :--- | :--- | :--- |
| 核心库 | `crates/markbrew-core` | 格式嗅探、17 种解析器、IR、隐藏内容隔离与审计、O(N) 净化脱敏、语义切块与父子块、渲染、Token 计量 | 零目录遍历、零线程池、零 CLI 参数 |
| 可执行层 | `crates/markbrew-cli`（包 `markbrew`） | `clap` 参数、退出码映射、`inspect`、`ignore + rayon` 批处理、可选 `stdio` MCP | `stdout` 仅输出纯净结果或 JSON-RPC 帧 |
| 可选特性 | `tokens` / `pdf` / `mcp` / `ocr` | 默认开启前 3 项（`v0.11.0` CI Windows x64 Release 为 `22.68 MiB`）；`--no-default-features` 编译出 `4.47 MiB` 瘦身版；`ocr` 默认关闭 | 瘦身版遇 `.pdf` 返回 `3`，`--tokens`/`mcp` 返回 `2`；未编入 `ocr` 传 `--ocr-provider` 返回 `2` |

## 2. 定位与长期边界

一句话定位：**Pour in messy docs. Brew pure Markdown for LLMs.**

- **核心场景**：RAG 管线离线预处理、AI Agent 通过 MCP 安全读取本地文档、中文创作者一键脱敏净化办公文档与网页。
- **差异化分工**：相比 `markitdown`（Python + `onnxruntime`、`278 MiB+`、秒级冷启动），`markbrew` 以单二进制毫秒级离线管线覆盖 17 种常用格式并内置隐藏隔离与 MCP；相比 `MinerU` / `Docling`（重型 ML / 视觉版面），保持零 C/C++/ONNX 运行时依赖并支持按需 `--ocr-provider mineru` 升级；相比 `Pandoc`（标记语言互转），原生面向 LLM Token 预算、脱敏、切块与 RAG 输出契约。
- **长期不做**：不做内置 OCR 模型（ONNX / Python / 本地模型推理；默认构建遇扫描 PDF 仍返回退出码 `4`，可选 `ocr` 特性仅提供显式配置的外部 OCR 路由且零隐式联网）、音视频转录、ML 版面检测、桌面 GUI、远端爬虫与动态脚本插件引擎。

## 3. 核心数据流与决策流程

### 3.1 安全校验与退出码决策流

```mermaid
flowchart TD
    Start["读取输入 (file / stdin)"] --> Size{"体积不超过 max_input_bytes?"}
    Size -- 否 --> E1["退出码 1 (Security / Runtime)"]
    Size -- 是 --> Magic["魔数与后缀嗅探"]
    Magic -- "伪造魔数 / ZIP 炸弹" --> E1
    Magic -- "不支持格式 / 老旧 doc/xls/ppt / 加密" --> E3["退出码 3 (Unsupported / Protected)"]
    Magic -- "PDF 且未启用 pdf feature" --> E3
    Magic -- 通过 --> Parse["调用对应 FormatParser"]
    Parse -- "损坏截断 / 参数无效" --> E2["退出码 2 (Usage / Parse)"]
    Parse -- "PDF 有效页但 0 可提取字符" --> E4["退出码 4 (Needs OCR)"]
    Parse -- 成功 --> Hidden{"启用 --fail-on-hidden 且命中拦截?"}
    Hidden -- 是 --> E5["退出码 5 (Hidden Content Blocked)"]
    Hidden -- 否 --> Pipe["净化 / 切块 / 渲染 / Token 统计"]
    Pipe --> E0["退出码 0 (stdout 结果, stderr 告警与隐藏摘要)"]
```

> 注：目录批处理在非 `--fail-fast` 模式下，若全部失败文件均命中 `HiddenContentDetected`，统一返回退出码 `5`（混合失败仍返回 `1`）；`inspect --security --fail-on-hidden` 照常输出完整报告并以退出码 `5` 退出。

### 3.2 目录并发批处理流程

```mermaid
flowchart LR
    Dir["输入目录"] --> Check{"指定 --output-dir 或 --format jsonl?"}
    Check -- 否 --> Fail["退出码 2 (防污染源目录)"]
    Check -- 是 --> Walk["WalkBuilder (.gitignore + --glob)"]
    Walk --> Sort["按相对路径字典序排序"]
    Sort --> Par["rayon 并行转换"]
    Par --> Out{"输出模式"}
    Out -- "--output-dir" --> Write["镜像落盘 (防自扫描 + 同名异后缀重命名)"]
    Out -- "--format jsonl" --> Stream["stdout 流式逐行输出 (防 BrokenPipe)"]
```

### 3.3 统一 `Document IR` 与三组最小 Trait

- **`Document`**：`meta: DocMeta`（`source_name`、`format`、`input_bytes`、`section_count`、`title`、`author`、`created_at`、`page_count`、`sha256`、`ocr_pages`、`warnings`）+ `blocks: Vec<Block>` + `pending_hidden: Vec<HiddenFinding>`（解析器到 `pipeline` 的内部传递通道，`serde` 跳过空数组，汇总后清空）。
- **`Block`（8 种）**：`Heading`、`Paragraph`、`List`、`CodeBlock`、`Table`、`Quote`、`SectionBreak`、`ThematicBreak`。
- **`Chunk` & `ChunkLevel`**：`index`、`heading_path`、`section_label`、`section_labels`（去重保序）、`content`、`token_count`，以及全部为 `Option`（`skip_serializing_if = "Option::is_none"`）的可选字段：`char_start`、`char_end`、`page_start`、`page_end`、`chunk_level`（`"parent"` / `"child"`）、`parent_index` 与规范序 `block_types`（`Vec<String>`，空数组省略）；`JsonlChunkRecord` 同时透传 `doc.meta` 的可选 `title` 与 `author`。
- **可见性契约类型**：`HiddenPolicy`（`Keep` / 默认 `Isolate` / `Strict`）、`HiddenBasis`（`SpecRule` / `Heuristic`）、`HiddenAction`（`Kept` / `KeptSuspect` / `Isolated`）、`HiddenKind`（13 类通道）与 `HiddenSummary`（含 `omitted_isolated_*` / `omitted_suspect_*` 分项省略账目与可选 `body_filtering`）。

```rust
pub struct ParseContext {
    pub hidden_policy: HiddenPolicy,
    pub capture_hidden_preview: bool,
    pub exclude_notes: bool,
    pub track_changes: TrackChangesMode,
}

pub trait FormatParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError>;

    fn parse_with_context(
        &self,
        bytes: &[u8],
        name: &str,
        limits: &Limits,
        ctx: &ParseContext,
    ) -> Result<Document, CoreError> {
        let _ = ctx;
        self.parse(bytes, name, limits)
    }
}

pub trait TransformPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport);
}

pub trait Emitter {
    fn emit(&self, doc: &Document, chunks: Option<&[Chunk]>, report: &PipelineReport) -> Result<String, CoreError>;
}
```

### 3.4 Human-View 可见性隔离与审计架构

```mermaid
flowchart LR
    Ctx["ParseContext (policy=isolate)"] --> Parser["FormatParser::parse_with_context"]
    Parser --> Body["纯净可见 Document.blocks"]
    Parser --> Pending["Document.pending_hidden"]
    Pending --> Sum["hidden::summarize_hidden (上限 512 条 + 对账闭合)"]
    Sum --> Guard{"fail_on_hidden?"}
    Guard -- 是 --> Err5["CoreError::HiddenContentDetected (仅计数/类别, Exit 5)"]
    Guard -- 否 --> Out["PipelineReport.hidden + stderr / MCP 第二文本块"]
```

| 格式 | 规范确定不可见（`SpecRule`） | 启发式可疑（`Heuristic`） | 关键实现策略 |
| :--- | :--- | :--- | :--- |
| `XLSX` | `hidden` / `veryHidden` 工作表、隐藏行/列 | -- | 隐藏整表在 `isolate`/`strict` 跳过 `worksheet_range`（`char_count=0`）；隐藏行/列仅含非空单元格时记 finding 且不消耗表格配额 |
| `HTML` / `EPUB` | `hidden`（含 `hidden="false"`）、inline `display:none` / `visibility:hidden|collapse` | -- | 无 `hidden`/`style` 属性走原快路径；保留 `aria-hidden`；`EPUB` 透传 `ParseContext` 并在 `location` 前缀章节路径 |
| `DOCX` | `w:vanish`、`w:del` 修订删除 | `w:webHidden`、纯白字（`FFFFFF`）、极小字号（`w:sz <= 2`） | `NsReader` 兼容 Transitional/Strict URI、`pPr/rPr` 继承、排除非白底纹防深色表头误报、段落级聚合 finding、清理空超链接 |
| `PPTX` | `p:sld show="0"`、`p:cNvPr hidden="1"`（含 `p:grpSp` 级联） | 越界 `OffSlideText`、`TinyFontText`（`sz < 150`） | `p:sldSz` 越界仅判直接子级；隐藏幻灯片保留物理页码；不做白字自动隔离；`--exclude-notes` 仅告警不记 finding |
| `PDF` | `clipped` 裁剪文本、`render_mode` 3/7（`PdfInvisibleMode`） | 纯白字（`WhiteFontText`） | 诚实降级分支 **P2（`audit_only`）**：`clipped` 已由 `pdf_oxide` 默认省略记 `Isolated`；`render_mode` 3/7 与白字在 `isolate`/`strict` 记 `KeptSuspect` + `body_filtering="audit_only"`（绝不硬删字符串破坏版面） |

- **防泄密铁律**：`preview` 默认 `None`；仅显式 `--show-hidden` 填充，且开启 `--redact` 时必经 `redact_sensitive_data` 脱敏。`location`（截断 120 字符）、`stderr`、MCP 第二文本块摘要与 `CoreError::HiddenContentDetected` 的 `Display` 严禁回显隐藏原文。

### 3.5 可选外部 OCR 路由与安全隔离架构（`--features ocr`，默认关闭）

```mermaid
flowchart LR
    PDF["CLI 单文件 / stdin PDF"] --> Probe["本地文本层探测与主图提取"]
    Probe --> Keep["去空白 >= 30 字或无图页: 保留本地文本层"]
    Probe --> Scan["去空白 < 30 字且含图像对象 (<= max_pages 20)"]
    Scan --> Dry{"--ocr-dry-run?"}
    Dry -- 是 --> Rep["输出页数与图像字节估算 (零请求)"]
    Dry -- 否 --> Cache{"本地缓存命中? (sha256 + page + provider + model)"}
    Cache -- 命中 --> Merge["回填纯文本/Markdown 到 Document IR"]
    Cache -- 未命中 --> Route{"显式 --ocr-provider"}
    Route --> OpenAI["openai-compat (/chat/completions, https/私网, 禁重定向)"]
    Route --> MinerU["mineru v4 (POST -> 裸 PUT -> 轮询 -> ZIP 解包 + 默认 GFM 轻归一化)"]
    Route --> Cmd["cmd (Command::new 无 shell 直调, stdout <= 1 MiB)"]
    OpenAI --> Merge
    MinerU --> Merge
    Cmd --> Merge
    Merge --> Meta["记录 meta.ocr_pages + warnings (正文零注释)"]
    Meta --> Pass["统一进入净化 / 脱敏 / 切块 / 渲染管道"]
```

- **默认离线与 MCP 物理隔离**：`default = ["tokens", "pdf", "mcp"]` 不含 `ocr`；即便源码显式启用 `--features ocr` 编译，`markbrew mcp` 仍不暴露、不调用任何外部 OCR 工具，避免 Agent 侧误烧付费 API 或越权外传图像。
- **范围与协议边界**：核心层仅定义零网络 IO 的 `OcrProvider` trait、`OcrPageRequest`、`OcrDryRunReport` 与安全阈值常量（`crates/markbrew-core/src/ocr.rs`）；所有 HTTP / 子进程 / 本地缓存实现隔离在 `crates/markbrew-cli/src/ocr/`，采用 `ureq` + `platform-verifier`（零 `webpki-roots`）。
- **使用指引**：智谱 `glm-4v-flash`、MinerU Cloud v4（JWT Token 注意事项）、本地 `cmd`（Tesseract）/ Ollama 的完整配置与实测对比见 [外部 OCR 配合使用指南](guides/ocr-setup.md)。

### 3.6 语义切块、续表对齐与父子块嵌套流程

```mermaid
flowchart TD
    Blocks["Document.blocks"] --> Mode{"启用 parent_max_tokens?"}
    Mode -- 否 --> Single["pack_document_blocks (max_tokens)"]
    Single --> EmitS["emit_raw_chunks (linear prev/next, chunk_level=None)"]

    Mode -- 是 --> PPass["父级打包 (parent_max_tokens, overlap=0, capture_sources=true)"]
    PPass --> EachP["逐个父块: emit Parent + 子级打包 SourceItem (max_tokens)"]
    EachP --> CPass["emit Children (parent_index=P, overlap 限父块内)"]
    CPass --> JSONL["JsonlEmitter (schema_version=1, 同层 prev/next, parent_chunk_id)"]
```

- **结构保真切分**：`Block::List` 与 `Block::Quote` 走 `split_oversized_lines` 按行保留 `\n` / `\n\n` 且对同块后续切分原子强制分块；`Block::Table` 复用 `render_table_parts` 默认按数据行拆表并重复表头（覆盖 `preserve_tables = true/false`），仅在「表头 + 单行」仍超预算时保留完整并记告警。
- **诚实字符偏移与防失步**：`find_chunk_char_span` 在无 frontmatter 渲染正文上按单调游标对齐 `[char_start, char_end)`；续表与跨父块续表（`is_continuation = true`）通过 `span_parts` 仅用原始数据行定位避免重复表头失配；一旦失配立即返回 `(None, None)` 并把游标推至末尾，杜绝伪造偏移、误匹配前文重复片段与 `O(K × N)` 退化。
- **overlap 与上下文头卫生**：`extract_overlap_suffix` 拦截代码围栏与任意非首行 Markdown 表格行，中文句间不插半角空格，多行列表／引用保留 `\n`，兜底窗口避开英文词中截断与孤立 Markdown 标记；`--chunk-context` 在偏移定位后按非空 `heading_path` 前置 `[上下文：H1 > H2]\n\n` 并重算 `token_count`。

## 4. Workspace 目录结构

```text
markbrew/
├── Cargo.toml                  # Workspace 依赖、rust-version = "1.92"、license-file = "LICENSE"
├── deny.toml                   # cargo-deny 审计配置（含 MITNC-1.1 与 webpki-root-certs 精确例外）
├── workflows/release.md        # 一键发版与验收工作流
├── scripts/
│   ├── release.ps1             # 预检、打标、EOF 容错轮询、资产核验与本机升级
│   ├── build_mcpb.py           # 生成跨平台 MCPB v0.4 归档包（.mcpb）
│   └── gen_server_json.py      # 生成官方 MCP Registry 清单（server.json, schema 2025-12-11）
├── packaging/                  # Homebrew Formula 与 Scoop Manifest 模板（MITNC-1.1）
├── .github/workflows/          # ci.yml & release.yml（发布渠道由仓库变量控制）
├── tests/fixtures/
│   ├── pdf/                    # 11 份零敏感合成中英文 PDF 夹具（另含 generate_fixtures.py）
│   └── docs/                   # 16 份多格式合成夹具（docx/xlsx/pptx/epub/odt/html/csv/json/xml/eml/rtf/ipynb/yaml/toml/log/gbk，另含 generate_fixtures.py）
└── crates/
    ├── markbrew-core/src/
    │   ├── error.rs            # CoreError（含 HiddenContentDetected -> 退出码 5）
    │   ├── hidden.rs           # HiddenSummary 汇总、上限截断与账目闭合纯函数
    │   ├── inspect.rs          # 离线体检与 --security 扫描核心逻辑
    │   ├── limits.rs           # 输入 / ZIP 防炸弹 / 表格 / 隐藏报告 / 输出统一上限
    │   ├── ocr.rs              # 零网络 IO OCR 抽象、契约类型与安全阈值常量
    │   ├── ir.rs               # FormatKind（17 种）、DocMeta、Block、Hidden*、Chunk、ChunkLevel
    │   ├── traits.rs           # ParseContext / FormatParser / TransformPass / Emitter
    │   ├── text.rs             # is_cjk、词数、SHA-256、encoding_rs+chardetng 自动解码
    │   ├── sniffer.rs          # 魔数优先（PK/%PDF-/{\rtf/NUL）+ 后缀与文本特征嗅探
    │   ├── parser/
    │   │   ├── zip_guard.rs    # ZIP 魔数、防炸弹实测解压预检、加密与 OOXML 路径解析
    │   │   ├── md_blocks.rs    # 轻量单遍 Markdown/纯文本 -> Block IR
    │   │   ├── docx.rs         # Word XML（NsReader、ParaFrame/txbx、AlternateContent、显式修订痕迹、脚注/尾注/批注、OMML）
    │   │   ├── omml.rs         # 共享 OMML -> LaTeX 转换器（DOCX / PPTX 复用，128 层护栏）
    │   │   ├── xlsx.rs         # Excel（calamine 多工作表 -> SectionBreak + Table）
    │   │   ├── xlsx_visibility.rs # XLSX 隐藏工作表/行/列元数据解析
    │   │   ├── pptx.rs         # PowerPoint（NsReader、ShapeFrame、隐藏隔离、备注、OMML/AlternateContent）
    │   │   ├── epub.rs         # EPUB（OPF spine 顺序、防穿越、复用 HTML）
    │   │   ├── odt.rs          # ODT（meta.xml + content.xml、裁剪尾空列、脚注/尾注/批注、128 层护栏）
    │   │   ├── pdf.rs          # PDF（pdf_oxide，--pages、扫描件识别与 audit_only span 审计）
    │   │   ├── csv.rs          # CSV / TSV
    │   │   ├── html.rs         # HTML（htmd/rcdom 可见性隔离与快路径、title/author 提取、normalize_ocr_markdown 轻归一化辅助）
    │   │   ├── json.rs         # JSON（扁平对象数组转表、嵌套/大字典保真代码块）
    │   │   ├── xml.rs          # XML（良构校验、去声明注释、深度/节点护栏）
    │   │   ├── eml.rs          # EML（RFC 5322/2047/2231、MIME 优先纯文本、附件清单）
    │   │   ├── rtf.rs          # RTF（单遍状态机、ansicpg 多字节、\uN 代理对、info 元数据）
    │   │   ├── ipynb.rs        # IPYNB（平衡输出、跳过 base64 图片并计数）
    │   │   ├── yaml.rs         # YAML / YML（保真围栏、多文档与制表符缩进告警）
    │   │   ├── toml.rs         # TOML（保真围栏、表头计数与多行字符串防误报）
    │   │   ├── log.rs          # LOG（单遍去 ANSI + 连续重复行折叠 + 围栏输出）
    │   │   └── txt.rs          # TXT / MD
    │   ├── transform/
    │   │   ├── strip_links.rs  # 剥离外链（同长度反引号配对跳过代码）
    │   │   ├── cn_format.rs    # 单遍 O(N) 中文排版净化（保护代码、LaTeX 公式、CriticMarkup 与链接）
    │   │   └── redact.rs       # 6 类零正则 O(N) 离线脱敏（含代码块与 CriticMarkup 内边界保护）
    │   ├── chunker.rs          # 语义切块（列表/引用按行 + 拆表重复表头 + 诚实偏移 + 可选父子块）
    │   ├── tokens.rs           # tiktoken-rs 精确 BPE / 瘦身版估算回退
    │   ├── emitter/            # markdown.rs（含 render_table_parts）/ json.rs / jsonl.rs
    │   └── pipeline.rs         # PipelineOptions、convert_bytes、convert_file 总编排
    └── markbrew-cli/           # Cargo 包名：markbrew
        ├── src/main.rs         # clap 参数、preset 叠加、单文件/stdin、退出码 0--5 映射
        ├── src/batch.rs        # ignore + rayon 并发批处理（含 --dry-run 与全隐藏拦截码 5）
        ├── src/inspect_cmd.rs  # inspect 子命令（--deep / --security / --show-hidden / --fail-on-hidden）
        ├── src/mcp.rs          # rmcp stdio MCP Server、RootGuard 与 --allow-hidden-keep 守卫
        ├── src/ocr/            # 可选外部 OCR 路由（mod / cache / cmd / mineru / openai_compat，默认关闭）
        └── tests/              # cli.rs / mcp.rs / ocr.rs 端到端集成测试
```

## 5. 关键权衡与工程约定

- **统一安全护栏**：ZIP 类格式共享 `zip_guard`；`XML`/`ODT`/`RTF`/`OMML` 设 `128` 层嵌套护栏；`EML` 设 `MAX_MIME_DEPTH = 8`、`MAX_MIME_PARTS = 256` 与解码体积上限；`cn_format` 与 `redact` 全程单遍 O(N) 扫描，杜绝 ReDoS。
- **OOXML 状态机与命名空间**：`docx.rs` 与 `pptx.rs` 均采用 `NsReader` 兼容 Transitional 与 Strict OOXML URI；DOCX 以 `ParaFrame` + `txbx_stack`、`read_alternate_content_events` 支撑文本框与多分支，并解析脚注／尾注／批注复用 `HiddenPolicy`；PPTX 以 `ShapeFrame` 栈修复组合形状覆盖并跳过含公式分支的 `Fallback`；两者共享 `omml.rs` 输出 LaTeX（表格内自动降级行内公式，未知算子降级保文本并去重告警）。
- **MCP 沙箱与防降级锁**：`RootGuard` 对根目录与目标路径执行 `canonicalize`、剥离 Windows `\\?\` 前缀并按组件前缀校验，拦截 `..` 穿越与符号链接逃逸；默认拒绝 `hidden_policy="keep"`，仅服务端显式传 `--allow-hidden-keep` 时放开。
- **PDF 引擎与 `audit_only` 权衡**：锁定 `pdf_oxide >= 0.3.83`（`default-features = false, features = ["legacy-crypto"]`），详见 [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md)。`inspect_pdf` 抽样文本层检测采用单页 `has_text_layer`（跳过整文档扫描与 Markdown 渲染）；因 `0.3.83` 仍保留 `drop_offpage_spans` 且 `convert_page_from_spans` 存在多栏／表格限制，PDF 隐藏检测保持诚实的 P2 `audit_only` 模式。
- **依赖与体积治理**：Rust `edition = "2024"`、`rust-version = "1.92"`、`resolver = "3"`、Release `opt-level = 3 / lto = "thin" / strip = true / panic = "abort"`；`deny.toml` 仅为 `webpki-root-certs` 精确放行 `CDLA-Permissive-2.0`；`v0.11.0` CI Windows x64 Release 为默认版 `22.68 MiB` / 瘦身版 `4.47 MiB`。
- **协议**：`MITNC-1.1`（[LICENSE](../LICENSE)），`Cargo.toml` 统一使用 `license-file = "LICENSE"`。

## 6. 版本演进

- **`v0.1.0`--`v0.2.1`**：7 类核心格式 -> 13 种零重依赖格式、净化切块、并发批处理、4 工具 `stdio` MCP、GBK/Big5 自动解码、PDF `--pages`、Frontmatter、JSONL 指纹、`inspect` / `--preset` / `completions` / `--dry-run`。
- **`v0.3.0`--`v0.5.0`**：Human-View 隐藏内容隔离与退出码 `5`、`MITNC-1.1`、DOCX/PPTX `OMML -> LaTeX`、`crates.io` 与 Official MCP Registry 双渠道上线。
- **`v0.6.0`--`v0.7.0`**：零新依赖离线格式 `13 -> 17`（`.ipynb`/`.yaml`/`.toml`/`.log`）、macOS Release CI 提速约 3.3×；可选 `--features ocr` 外部路由（Top 3 适配器、缓存、`--ocr-dry-run`、MCP 隔离）。
- **`v0.8.0`**：MinerU v4 输出默认轻归一化为 GFM（复用 `htmd`，保护代码块与跨格/嵌套/超大表）；DOCX 脚注／尾注／批注完整回收并沿用 `HiddenPolicy`。
- **`v0.9.0`**：新增可选 `--chunk-context` 面包屑注入与 JSONL 导航元数据（`prev_chunk_id` / `next_chunk_id` / `char_start` / `char_end`，保持 `schema_version = 1`）。
- **`v0.10.0`（已发布）**：修复 `find_chunk_char_span` 失配伪造偏移、`Block::List`/`Block::Quote` 切分粘连与 `extract_overlap_suffix` 中文空格／多行结构／非首行表格／词边界隐患；默认启用超大表跨块按行拆分并重复表头；新增可选 `--chunk-parent-tokens` / `chunk_parent_tokens` 两阶段嵌套父子块切块（同层导航链，`schema_version = 1` 兼容）。
- **`v0.11.0`（已发布）**：新增 DOCX 显式修订痕迹模式（`--track-changes accept|markup` 与 MCP `track_changes`，默认 `accept` 保持 Human-View；`markup` 输出 CriticMarkup 且 `cn_format` 保护定界符、`redact` 穿透脱敏）；对齐 ODT 脚注／尾注／批注（复用 `docx::format_comment_paragraph`）；为 `Chunk` IR 与 `JsonlChunkRecord` 新增可选 `section_labels`、`page_start`/`page_end`、`block_types` 与 `title`/`author` 透传（保持 `schema_version = 1`）。
- **`v0.11.1`（本地收口，待发布）**：升级 `pdf_oxide` 至 `0.3.83` 并将 `inspect_pdf` 抽样检测切换为单页 `has_text_layer`；新增 PDF 拉丁连字零分配展开、HTML 有界 `<style>` `.class` 与内联启发式隐藏检测、以及 `--chunk-context` 预算预扣；补充 Release 构建路径重映射与 `.gitignore` 私钥防护。

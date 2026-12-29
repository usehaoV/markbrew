# markbrew 架构设计文档

> 状态：现行版（`v0.7.0` 已发布上线）。
> 面向人类开发者与 AI Agent：**先看第 1 节流程图与分层表，30 秒摸清全局**；细节见后续章节。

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
        Chunk["chunker.rs (标题面包屑 + 拆表重复表头 + 可选父子块)"]
        Emit["Emitter (Markdown / JSON / JSONL)"]
        Tok["tokens.rs (tiktoken-rs / 估算回退)"]
    end

    CLI --> Sniff
    CLI -. "显式 --ocr-provider" .-> OCR
    Batch --> Sniff
    MCP --> Sniff
    OCR -. "纯文本层回填 Document IR" .-> Pass
    Sniff --> Guard --> Parse --> IR
    IR --> Hid
    Hid --> Pass --> Chunk --> Emit --> Tok
```

| 层级 | Crate / 入口 | 职责 | 边界 |
| :--- | :--- | :--- | :--- |
| 核心库 | `crates/markbrew-core` | 格式嗅探、17 种解析器、IR、隐藏内容隔离与审计、O(N) 净化脱敏、语义切块、渲染、Token 计量 | 零目录遍历、零线程池、零 CLI 参数 |
| 可执行层 | `crates/markbrew-cli`（包 `markbrew`） | `clap` 参数、退出码映射、`inspect`、`ignore + rayon` 批处理、可选 `stdio` MCP | `stdout` 仅输出纯净结果或 JSON-RPC 帧 |
| 可选特性 | `tokens` / `pdf` / `mcp` / `ocr` | 默认开启前 3 项（`v0.9.0` CI Windows x64 Release 为 `22.62 MiB`）；`--no-default-features` 编译出 `4.44 MiB` 瘦身版；`ocr` 默认关闭 | 瘦身版遇 `.pdf` 返回 `3`，`--tokens`/`mcp` 返回 `2`；未编入 `ocr` 传 `--ocr-provider` 返回 `2` |

## 2. 定位与长期边界

一句话定位：**Pour in messy docs. Brew pure Markdown for LLMs.**

- **核心场景**：RAG 管线离线预处理、AI Agent 通过 MCP 安全读取本地文档、中文创作者一键脱敏净化办公文档与网页。
- **竞品切入点**：相比 `markitdown`（Python + `onnxruntime`、`278 MiB+`、秒级冷启动），`markbrew` 以单二进制毫秒级离线管线覆盖最核心的 17 种办公/网页/文本/配置/日志格式；相比 `xberg`（重型 OCR/FFI），保持零 C/C++/ONNX 依赖；相比 `pandoc`，原生面向 LLM Token 预算、脱敏、切块与 MCP。
- **长期不做**：不做内置 OCR 模型（ONNX / Python / 本地模型推理；纯文本层默认构建遇扫描 PDF 仍返回退出码 `4` 引导前置 OCR，可选 `ocr` 特性仅提供显式配置的外部 OCR 路由且零隐式联网）、不做音视频转录、不做 ML 版面检测、不做桌面 GUI、不做远端爬虫、不做动态脚本插件引擎。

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

- **`Document`**：`meta: DocMeta`（`source_name`、`format`、`input_bytes`、`section_count`、`title`、`author`、`created_at`、`page_count`、`sha256`、`warnings`）+ `blocks: Vec<Block>` + `pending_hidden: Vec<HiddenFinding>`（解析器到 `pipeline` 的内部传递通道，`serde` 跳过空数组，汇总后清空）。
- **`Block`（8 种）**：`Heading`、`Paragraph`、`List`、`CodeBlock`、`Table`、`Quote`、`SectionBreak`、`ThematicBreak`。
- **`Chunk`**：`index`、`heading_path`、`section_label`、`content`、`token_count`。
- **可见性契约类型**：`HiddenPolicy`（`Keep` / 默认 `Isolate` / `Strict`）、`HiddenBasis`（`SpecRule` / `Heuristic`）、`HiddenAction`（`Kept` / `KeptSuspect` / `Isolated`）、`HiddenKind`（13 类通道）与 `HiddenSummary`（含 `omitted_isolated_*` / `omitted_suspect_*` 分项省略账目与可选 `body_filtering`）。

```rust
pub struct ParseContext {
    pub hidden_policy: HiddenPolicy,
    pub capture_hidden_preview: bool,
    pub exclude_notes: bool,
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
    Route --> MinerU["mineru v4 (POST -> 裸 PUT -> 轮询 -> ZIP 解包上限 16 MiB)"]
    Route --> Cmd["cmd (Command::new 无 shell 直调, stdout <= 1 MiB)"]
    OpenAI --> Merge
    MinerU --> Merge
    Cmd --> Merge
    Merge --> Meta["记录 meta.ocr_pages + warnings (正文零注释)"]
    Meta --> Pass["统一进入净化 / 脱敏 / 切块 / 渲染管道"]
```

- **默认离线与 MCP 物理隔离**：`default = ["tokens", "pdf", "mcp"]` 不含 `ocr`；即便源码显式启用 `--features ocr` 编译，`markbrew mcp` 仍不暴露、不调用任何外部 OCR 工具，避免 Agent 侧误烧付费 API 或越权外传图像。
- **范围与协议边界**：核心层仅定义零网络 IO 的 `OcrProvider` trait、`OcrPageRequest`、`OcrDryRunReport` 与安全阈值常量（`crates/markbrew-core/src/ocr.rs`）；所有 HTTP / 子进程 / 本地缓存实现均隔离在 `crates/markbrew-cli/src/ocr/`，采用 `ureq` + `platform-verifier`（零 `webpki-roots`）。
- **使用指引**：智谱 `glm-4v-flash`、MinerU Cloud v4（JWT Token 注意事项）、本地 `cmd`（Tesseract）/ Ollama 的完整配置与实测对比见 [外部 OCR 配合使用指南](guides/ocr-setup.md)。

## 4. Workspace 目录结构

```text
markbrew/
├── Cargo.toml                  # Workspace 依赖、rust-version = "1.92"、license-file = "LICENSE"
├── deny.toml                   # cargo-deny 审计配置（含 MITNC-1.1 与 webpki-root-certs 精确例外）
├── scripts/
│   ├── build_mcpb.py           # 生成跨平台 MCPB v0.4 归档包（.mcpb）
│   └── gen_server_json.py      # 生成官方 MCP Registry 清单（server.json, schema 2025-12-11）
├── packaging/                  # Homebrew Formula 与 Scoop Manifest 模板（MITNC-1.1）
├── .github/workflows/          # ci.yml & release.yml（发布 job 默认关闭）
├── tests/fixtures/
│   ├── pdf/                    # 11 份零敏感合成中英文 PDF 夹具
│   └── docs/                   # 16 份多格式合成夹具（docx/xlsx/pptx/epub/odt/html/csv/json/xml/eml/rtf/ipynb/yaml/toml/log/gbk）
└── crates/
    ├── markbrew-core/src/
    │   ├── error.rs            # CoreError（含 HiddenContentDetected -> 退出码 5）
    │   ├── hidden.rs           # HiddenSummary 汇总、上限截断与账目闭合纯函数
    │   ├── inspect.rs          # 离线体检与 --security 扫描核心逻辑
    │   ├── limits.rs           # 输入 / ZIP 防炸弹 / 表格 / 隐藏报告 / 输出统一上限
    │   ├── ocr.rs              # 零网络 IO OCR 抽象（OcrProvider / OcrPageRequest / 默认阈值常量）
    │   ├── ir.rs               # FormatKind（17 种）、DocMeta、Block、Hidden*、Document、Chunk
    │   ├── traits.rs           # ParseContext / FormatParser / TransformPass / Emitter
    │   ├── text.rs             # is_cjk、词数、SHA-256、encoding_rs+chardetng 自动解码
    │   ├── sniffer.rs          # 魔数优先（PK/%PDF-/{\rtf/NUL）+ 后缀与文本特征嗅探
    │   ├── parser/
    │   │   ├── zip_guard.rs    # ZIP 魔数、防炸弹实测解压预检、加密与 OOXML 路径解析
    │   │   ├── md_blocks.rs    # 轻量单遍 Markdown/纯文本 -> Block IR
    │   │   ├── docx.rs         # Word XML（NsReader、ParaFrame/txbx 栈、AlternateContent、隐藏隔离、OMML 接入）
    │   │   ├── omml.rs         # 共享 OMML -> LaTeX 转换器（DOCX / PPTX 复用，128 层深度与节点护栏、未知算子降级告警）
    │   │   ├── xlsx.rs         # Excel（calamine 多工作表 -> SectionBreak + Table）
    │   │   ├── xlsx_visibility.rs # XLSX 隐藏工作表/行/列元数据解析
    │   │   ├── pptx.rs         # PowerPoint（NsReader、ShapeFrame 栈、放映顺序、隐藏隔离、备注与 OMML/AlternateContent 接入）
    │   │   ├── epub.rs         # EPUB（OPF spine 顺序、防穿越、透传 ParseContext 复用 HTML）
    │   │   ├── odt.rs          # ODT（meta.xml + content.xml、裁剪尾空列、128 层深度护栏）
    │   │   ├── pdf.rs          # PDF（pdf_oxide，--pages、扫描件识别与 audit_only span 审计）
    │   │   ├── csv.rs          # CSV / TSV
    │   │   ├── html.rs         # HTML（htmd/rcdom 可见性隔离与快路径、title/author 提取）
    │   │   ├── json.rs         # JSON（扁平对象数组转表、嵌套/大字典保真代码块）
    │   │   ├── xml.rs          # XML（良构校验、去声明注释、深度/节点护栏、保真代码块）
    │   │   ├── eml.rs          # EML（RFC 5322/2047/2231、MIME 优先纯文本、附件清单）
    │   │   ├── rtf.rs          # RTF（单遍状态机、ansicpg 多字节、\uN 代理对、info 元数据）
    │   │   ├── ipynb.rs        # IPYNB（复用 serde_json，平衡输出、跳过 base64 图片并计数）
    │   │   ├── yaml.rs         # YAML / YML（零新依赖保真围栏、多文档与制表符缩进告警）
    │   │   ├── toml.rs         # TOML（零新依赖保真围栏、表头计数与多行字符串防误报）
    │   │   ├── log.rs          # LOG（单遍去 ANSI + 连续重复行折叠 + 围栏输出）
    │   │   └── txt.rs          # TXT / MD
    │   ├── transform/
    │   │   ├── strip_links.rs  # 剥离外链（同长度反引号配对跳过代码）
    │   │   ├── cn_format.rs    # 单遍 O(N) 中文排版净化（保护代码、LaTeX 公式与链接）
    │   │   └── redact.rs       # 6 类零正则 O(N) 离线脱敏（含代码块）
    │   ├── chunker.rs          # 标题感知语义切块（代码块保护 + 超大表按行拆并重复表头 + 可选父子块）
    │   ├── tokens.rs           # tiktoken-rs 精确 BPE / 瘦身版估算回退
    │   ├── emitter/            # markdown.rs（含可选 YAML Frontmatter）/ json.rs / jsonl.rs
    │   └── pipeline.rs         # PipelineOptions、convert_bytes、convert_file 总编排
    └── markbrew-cli/           # Cargo 包名：markbrew
        ├── src/main.rs         # clap 参数、preset 叠加、单文件/stdin、退出码 0--5 映射
        ├── src/batch.rs        # ignore + rayon 并发批处理（含 --dry-run 与全隐藏拦截码 5）
        ├── src/inspect_cmd.rs  # inspect 子命令（--deep / --security / --show-hidden / --fail-on-hidden）
        ├── src/mcp.rs          # rmcp stdio MCP Server、RootGuard 与 --allow-hidden-keep 守卫
        ├── src/ocr/            # 可选外部 OCR 路由（mod / cache / cmd / mineru / openai_compat，默认关闭）
        └── tests/              # cli.rs / mcp.rs / ocr.rs 端到端集成测试
```

## 5. 关键子系统与技术权衡

- **统一安全护栏**：ZIP 类格式（`DOCX`/`XLSX`/`PPTX`/`EPUB`/`ODT`）共享 `zip_guard`；`XML`/`ODT`/`RTF` 设 `128` 层嵌套护栏；`EML` 设 `MAX_MIME_DEPTH = 8`、`MAX_MIME_PARTS = 256` 与解码体积上限；`cn_format` 与 `redact` 全程单遍 O(N) 扫描，杜绝 ReDoS。
- **语义切块与增量指纹**：`chunker.rs` 追踪 H1--H6 面包屑与 `SectionBreak`；列表／引用按行保留 `\n` 结构，超大表格默认跨块按行拆分并重复表头（单行加表头超预算时保留完整并告警），续表通过 `span_parts` 仅用原始数据行对齐偏移（失配诚实返回 `None` 并终止后续扫描防误匹配）；可选 `parent_max_tokens` 支持严格嵌套的两阶段父子块切分（子块 overlap 按父块隔离）；`JsonlEmitter` 保持 `schema_version = 1`，输出增量指纹与可选 `chunk_level` / `parent_chunk_id`（父子块模式切为同层前后链）。
- **OOXML 状态机与命名空间重构**：`docx.rs` 与 `pptx.rs` 均采用 `NsReader` 兼容 Transitional 与 Strict OOXML URI 并统一设 `>= 128` 嵌套护栏；DOCX 用 `ParaFrame` + `txbx_stack` 修复文本框覆盖、`read_alternate_content_events` 对 `mc:AlternateContent` 按有效内容确定性选支；PPTX 用 `ShapeFrame` 栈修复 `p:grpSp` 嵌套覆盖，并对含 `oMath` / `oMathPara` 的 `mc:AlternateContent` 分支跳过 `Fallback` 防重；两者共享独立 `omml.rs` 将 `m:oMath` / `m:oMathPara` 渲染为 `$...$` / `$$...$$` LaTeX（表格内自动降级行内公式，未知算子降级保文本并跨文档去重告警）。
- **MCP 沙箱、白名单与防降级锁**：`RootGuard` 对根目录与目标路径执行 `canonicalize`、剥离 Windows `\\?\` 前缀并按组件前缀校验，拦截 `..` 穿越与符号链接逃逸；默认拒绝工具调用方传入 `hidden_policy="keep"`（防提示注入绕过隔离），仅服务端启动加 `--allow-hidden-keep` 时放开。
- **PDF 引擎与 `audit_only` 权衡**：经 10 份样本实测锁定 `pdf_oxide 0.3`（`default-features = false, features = ["legacy-crypto"]`），9/9 有效样本 `0` 乱码且 12 页仅 `23.37 ms`（快 `pdf-extract` 约 `13×`），详见 [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md)。受限于 `pdf_oxide 0.3.82` 的 `convert_page_from_spans` 在双栏顺序、表格、链接与标题上严重回归，且 `drop_offpage_spans` 在返回前自动丢弃画布外文本，PDF 隐藏检测诚实采用 P2 `audit_only` 模式。
- **依赖与体积治理**：Rust `edition = "2024"`、`rust-version = "1.92"`、`resolver = "3"`、Release `opt-level = 3 / lto = "thin" / strip = true / panic = "abort"`；`sha2` 已统一为 `0.11`（与 `pdf_oxide` 对齐，消除 5 个重复 crate）；`deny.toml` 仅为 `rustls-platform-verifier` 的传递依赖 `webpki-root-certs` 添加了精确的 `CDLA-Permissive-2.0` 例外（不放宽全局白名单）；`v0.9.0` CI Windows x64 Release 为默认版 `22.62 MiB` / 瘦身版 `4.44 MiB`。
- **协议**：`MITNC-1.1`（[LICENSE](../LICENSE)），`Cargo.toml` 统一使用 `license-file = "LICENSE"`。

## 6. 版本演进

- **`v0.1.0`--`v0.1.1`（已发布）**：7 类核心格式、LLM 净化切块流水线、并发批处理、4 工具 `stdio` MCP、GBK/GB18030/Big5 自动解码、PDF `--pages`、YAML Frontmatter、JSONL 增量指纹、6 平台 Release 与 `install.sh`/`install.ps1`。
- **`v0.2.0`（已发布）**：完成 HTML `author` 提取、`json` 截断一致性修复、6 种零重依赖长尾格式（`.json`/`.xml`/`.epub`/`.odt`/`.eml`/`.rtf`）、`sha2 0.11`、Actions `node24` 升级与流程图文档重构。
- **`v0.2.1`（已发布）**：完成 PDF 独立/黏连页码围栏清理、RTF `\tab`/表格语义拆分、`markbrew inspect`、`--preset`、`completions`（含启用提示）、目录批处理 `--dry-run` 及 README 双版选型说明。
- **`v0.3.0`（已发布）**：完成 Human-View 隐藏内容隔离与审计全链路（DOCX/PPTX 状态机与命名空间修复、XLSX/HTML/EPUB/DOCX/PPTX 可见性隔离、PDF `audit_only` 与 `--fail-on-hidden` 退出码 `5`、MCP 默认锁死 `keep` 与 `--allow-hidden-keep`、`inspect --security`）、协议升级至 `MITNC-1.1`、CLI 包名重命名为 `markbrew` 及 `.mcpb` / `server.json` 打包脚本。
- **`v0.4.0`（已发布）**：新增零依赖 DOCX `OMML -> LaTeX` V1 转换与 `cn_format` 公式保护区（排除货币误判）；`release.yml` 合并 `x86_64-apple-darwin` 与 `aarch64-apple-darwin` 为单个 `macos-15-intel` job 并补齐固定版本 `mcp-publisher v1.8.47` 的 SHA-256 校验安装。
- **`v0.5.0`（已发布）**：共享 `omml.rs` 接入 `pptx.rs` 实现 PPTX `OMML -> LaTeX` V2 与精简 `mc:AlternateContent` 公式防重；`release.yml` 放宽 `Build (macos-darwin)` 超时至 `60m`（实际仍冷编译 `35m 0s`）；首次启用并打通双渠道自动发布（`crates.io` 的 `markbrew-core`/`markbrew` 与 Official MCP Registry `io.github.usehaoV/markbrew`），`scripts/release.ps1` 增加 PS 5.1 JSON 判空、断线重连与双渠道在线核验。
- **`v0.6.0`（已发布）**：新增 4 个零新依赖离线格式（`.ipynb` 平衡输出并跳过 base64 图片、`.yaml`/`.yml`、`.toml` 保真围栏、`.log` 去 ANSI 与折叠重复行），总格式数升至 17 种；实证定位 `Build (macos-darwin)` `35m 0s` 根因（tag ref 间缓存隔离致 `No cache found.` 且 `macos-15-intel` 串行慢编译），切回 Apple Silicon `macos-15` 并移除无效 `Swatinem/rust-cache@v2` 后耗时降至 `10m 36s`（提速约 3.3 倍）；发布后将 `scripts/release.ps1` 升级为 EOF 容错短请求 JSON 轮询并自动打印默认/瘦身版体积。
- **`v0.7.0`（已发布）**：新增默认关闭的可选 `--features ocr` 外部 OCR 路由，内置 Top 3 适配器（`openai-compat`、`mineru` v4 四步异步协议、`cmd` 无 shell 子进程钩子）、`--ocr-dry-run` 零请求预估、本地 SHA-256 缓存、HTTPS / 禁重定向 / 防炸弹安全护栏，并保持 `markbrew mcp` 完全隔离；在 `deny.toml` 对 `webpki-root-certs` 精确放行 `CDLA-Permissive-2.0`、`tests/ocr.rs` 加入 crates.io `exclude`，完成智谱 `glm-4v-flash` 与 MinerU v4 `vlm` 真 API 冒烟并双渠道同步上线。
- **`v0.10.0`（发版准备中）**：并入原 `v0.9.1` 切块缺陷修复与全面体检（`find_chunk_char_span` 失配返回 `None` 防误匹配、`Block::List`/`Block::Quote` 按行切分、`extract_overlap_suffix` 中文排版／多行结构／非首行表格拦截与词边界保护）；默认启用超大表格跨块按行拆分并重复表头（`preserve_tables = true/false`）；新增可选 `--chunk-parent-tokens` / `chunk_parent_tokens` 两阶段嵌套父子块切块，保持 `JSONL_SCHEMA_VERSION = 1` 向后兼容。

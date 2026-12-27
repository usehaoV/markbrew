# markbrew 架构设计文档

> 状态：现行版（`v0.2.1`）。
> 面向人类开发者与 AI Agent：**先看第 1 节流程图与分层表，30 秒摸清全局**；细节见后续章节。

## 1. 一页看懂（Agent 速读）

```mermaid
flowchart TD
    subgraph Entry["入口层 (markbrew-cli)"]
        CLI["CLI 单文件 / stdin"]
        Batch["目录并发批处理 (ignore + rayon)"]
        MCP["stdio MCP Server (rmcp, RootGuard)"]
    end

    subgraph Core["核心层 (markbrew-core，零 CLI / 线程池耦合)"]
        Sniff["sniffer.rs (魔数优先 + 后缀兜底)"]
        Guard["zip_guard.rs / Limits (防炸弹与体积上限)"]
        Parse["13 种 FormatParser"]
        IR["Document IR (DocMeta + blocks)"]
        Pass["TransformPass (strip-links / clean-cn / redact)"]
        Chunk["chunker.rs (标题面包屑 + 保护代码/表格)"]
        Emit["Emitter (Markdown / JSON / JSONL)"]
        Tok["tokens.rs (tiktoken-rs / 估算回退)"]
    end

    CLI --> Sniff
    Batch --> Sniff
    MCP --> Sniff
    Sniff --> Guard --> Parse --> IR --> Pass --> Chunk --> Emit --> Tok
```

| 层级 | Crate / 入口 | 职责 | 边界 |
| :--- | :--- | :--- | :--- |
| 核心库 | `crates/markbrew-core` | 格式嗅探、13 种解析器、IR、O(N) 净化脱敏、语义切块、渲染、Token 计量 | 零目录遍历、零线程池、零 CLI 参数 |
| 可执行层 | `crates/markbrew-cli` | `clap` 参数、退出码映射、`ignore + rayon` 批处理、可选 `stdio` MCP | `stdout` 仅输出纯净结果或 JSON-RPC 帧 |
| 可选特性 | `tokens` / `pdf` / `mcp` | 默认全开；`--no-default-features` 编译出 `3.53 MiB` 瘦身版 | 瘦身版遇 `.pdf` 返回退出码 `3`，`--tokens`/`mcp` 返回 `2` |

## 2. 定位与长期边界

一句话定位：**Pour in messy docs. Brew pure Markdown for LLMs.**

- **核心场景**：RAG 管线离线预处理、AI Agent 通过 MCP 安全读取本地文档、中文创作者一键脱敏净化办公文档与网页。
- **竞品切入点**：相比 `markitdown`（Python + `onnxruntime`、`278 MiB+`、秒级冷启动），`markbrew` 以单二进制毫秒级离线管线覆盖最核心的 13 种办公/网页/文本格式；相比 `xberg`（重型 OCR/FFI），保持零 C/C++/ONNX 依赖；相比 `pandoc`，原生面向 LLM Token 预算、脱敏、切块与 MCP。
- **长期不做**：不做 OCR（扫描 PDF 精确识别并返回退出码 `4` 引导前置 OCR）、不做音视频转录、不做 ML 版面检测、不做桌面 GUI、不做远端爬虫、不做动态脚本插件引擎。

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
    Parse -- 成功 --> Pipe["净化 / 切块 / 渲染 / Token 统计"]
    Pipe --> E0["退出码 0 (stdout 结果, stderr 告警)"]
```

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

- **`Document`**：`meta: DocMeta`（`source_name`、`format`、`input_bytes`、`section_count`、`title`、`author`、`created_at`、`page_count`、`sha256`、`warnings`）+ `blocks: Vec<Block>`。
- **`Block`（8 种）**：`Heading`、`Paragraph`、`List`、`CodeBlock`、`Table`、`Quote`、`SectionBreak`、`ThematicBreak`。
- **`Chunk`**：`index`、`heading_path`、`section_label`、`content`、`token_count`。

```rust
pub trait FormatParser {
    fn parse(&self, bytes: &[u8], name: &str, limits: &Limits) -> Result<Document, CoreError>;
}

pub trait TransformPass {
    fn apply(&self, doc: &mut Document, report: &mut PipelineReport);
}

pub trait Emitter {
    fn emit(&self, doc: &Document, chunks: Option<&[Chunk]>, report: &PipelineReport) -> Result<String, CoreError>;
}
```

## 4. Workspace 目录结构

```text
markbrew/
├── Cargo.toml                  # Workspace 依赖、license-file = "LICENSE"、Release Profile
├── deny.toml                   # cargo-deny 审计配置（advisories / bans / sources / licenses）
├── .github/workflows/          # ci.yml & release.yml（全线 node24 兼容）
├── tests/fixtures/
│   ├── pdf/                    # 10 份零敏感合成中英文 PDF 夹具
│   └── docs/                   # 12 份多格式合成夹具（docx/xlsx/pptx/epub/odt/html/csv/json/xml/eml/rtf/gbk）
└── crates/
    ├── markbrew-core/src/
    │   ├── error.rs            # CoreError（thiserror 枚举）
    │   ├── limits.rs           # 输入 / ZIP 防炸弹 / 表格 / 输出统一上限
    │   ├── ir.rs               # FormatKind（13 种）、DocMeta、Block、Document、Chunk
    │   ├── traits.rs           # FormatParser / TransformPass / Emitter
    │   ├── text.rs             # is_cjk、词数、SHA-256、encoding_rs+chardetng 自动解码
    │   ├── sniffer.rs          # 魔数优先（PK/%PDF-/{\rtf/NUL）+ 后缀与文本特征嗅探
    │   ├── parser/
    │   │   ├── zip_guard.rs    # ZIP 魔数、防炸弹实测解压预检、加密识别
    │   │   ├── md_blocks.rs    # 轻量单遍 Markdown/纯文本 -> Block IR
    │   │   ├── docx.rs         # Word XML
    │   │   ├── xlsx.rs         # Excel（calamine 多工作表 -> SectionBreak + Table）
    │   │   ├── pptx.rs         # PowerPoint（sldIdLst 放映顺序、占位符降噪、备注）
    │   │   ├── epub.rs         # EPUB（OPF spine 顺序、防目录穿越与百分号逃逸、复用 HTML）
    │   │   ├── odt.rs          # ODT（meta.xml + content.xml、裁剪尾空列、128 层深度护栏）
    │   │   ├── pdf.rs          # PDF（pdf_oxide，受 pdf feature 控制，--pages 与扫描件识别）
    │   │   ├── csv.rs          # CSV / TSV
    │   │   ├── html.rs         # HTML（htmd 去噪、title/author 提取、表格紧凑化）
    │   │   ├── json.rs         # JSON（扁平对象数组转表、嵌套/大字典保真代码块）
    │   │   ├── xml.rs          # XML（良构校验、去声明注释、深度/节点护栏、保真代码块）
    │   │   ├── eml.rs          # EML（RFC 5322/2047/2231、MIME 优先纯文本、附件清单）
    │   │   ├── rtf.rs          # RTF（单遍状态机、ansicpg 多字节、\uN 代理对、info 元数据）
    │   │   └── txt.rs          # TXT / MD
    │   ├── transform/
    │   │   ├── strip_links.rs  # 剥离外链（同长度反引号配对跳过代码）
    │   │   ├── cn_format.rs    # 单遍 O(N) 中文排版净化（保护代码与链接）
    │   │   └── redact.rs       # 6 类零正则 O(N) 离线脱敏（含代码块）
    │   ├── chunker.rs          # 标题感知语义切块（代码块/表格整块保护 + 软上限告警）
    │   ├── tokens.rs           # tiktoken-rs 精确 BPE / 瘦身版估算回退
    │   ├── emitter/            # markdown.rs（含可选 YAML Frontmatter）/ json.rs / jsonl.rs
    │   └── pipeline.rs         # PipelineOptions、convert_bytes、convert_file 总编排
    └── markbrew-cli/
        ├── src/main.rs         # clap 参数、单文件/stdin、退出码映射、stderr 诊断
        ├── src/batch.rs        # ignore + rayon 并发批处理
        ├── src/mcp.rs          # rmcp stdio MCP Server 与 RootGuard 白名单守卫
        └── tests/              # cli.rs 与 mcp.rs 端到端集成测试
```

## 5. 关键子系统与技术权衡

- **统一安全护栏**：ZIP 类格式（`DOCX`/`XLSX`/`PPTX`/`EPUB`/`ODT`）共享 `zip_guard`；`XML`/`ODT`/`RTF` 设 `128` 层嵌套护栏；`EML` 设 `MAX_MIME_DEPTH = 8`、`MAX_MIME_PARTS = 256` 与解码体积上限；`cn_format` 与 `redact` 全程单遍 O(N) 扫描，杜绝 ReDoS。
- **语义切块与增量指纹**：`chunker.rs` 追踪 H1--H6 面包屑与 `SectionBreak`，单段或代码块/表格超长时按软上限整块保留并追加告警；`JsonlEmitter` 输出 `schema_version` / `chunk_id` / `sha256` / `doc_sha256` 增量契约。
- **MCP 沙箱与白名单**：`RootGuard` 对根目录与目标路径执行 `canonicalize`、剥离 Windows `\\?\` 前缀并按组件前缀校验，拦截 `..` 穿越与符号链接逃逸。
- **PDF 引擎权衡**：经 10 份样本实测锁定 `pdf_oxide 0.3`（`default-features = false, features = ["legacy-crypto"]`），9/9 有效样本 `0` 乱码且 12 页仅 `23.37 ms`（快 `pdf-extract` 约 `13×`），详见 [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md)。
- **依赖与体积治理**：Rust `edition = "2024"`、`resolver = "3"`、Release `opt-level = 3 / lto = "thin" / strip = true / panic = "abort"`；`sha2` 已统一为 `0.11`（与 `pdf_oxide` 对齐，消除 5 个重复 crate）；`v0.1.1` Windows x64 Release 为默认版 `21.70 MiB` / 瘦身版 `3.53 MiB`。
- **协议**：`MITNC-1.0`（[LICENSE](../LICENSE)），`Cargo.toml` 统一使用 `license-file = "LICENSE"`。

## 6. 版本演进

- **`v0.1.0`--`v0.1.1`（已发布）**：7 类核心格式、LLM 净化切块流水线、并发批处理、4 工具 `stdio` MCP、GBK/GB18030/Big5 自动解码、PDF `--pages`、YAML Frontmatter、JSONL 增量指纹、6 平台 Release 与 `install.sh`/`install.ps1`。
- **`v0.2.0`（已发布）**：完成 HTML `author` 提取、`json` 截断一致性修复、6 种零重依赖长尾格式（`.json`/`.xml`/`.epub`/`.odt`/`.eml`/`.rtf`）、`sha2 0.11`、Actions `node24` 升级与流程图文档重构。
- **`v0.2.1`（发版准备中）**：完成 PDF 独立/黏连页码围栏清理、RTF `\tab`/表格语义拆分、`markbrew inspect`、`--preset`、`completions`（含启用提示）、目录批处理 `--dry-run` 及 README 双版选型说明。

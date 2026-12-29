# markbrew 项目规范

## 项目定位与核心功能

`markbrew` -- 零 Python、零 ONNX 依赖的纯 Rust 单二进制文档转 Markdown CLI 与 MCP Server。把 Office、PDF、HTML 与文本原料离线「萃取」成面向 LLM 与中文场景的纯净 Markdown。

- 多格式纯离线解析（17 种）：`.docx` / `.xlsx` / `.pptx` / `.epub` / `.odt` / 纯文本层 `.pdf` / `.csv`（含 `.tsv`）/ `.html` / `.json` / `.xml` / `.eml` / `.rtf` / `.ipynb` / `.yaml`（含 `.yml`）/ `.toml` / `.log` / `.txt`（含 `.md`）
- 核心数据流：`Input -> Sniffer & Guards -> FormatParser -> Document IR -> TransformPass -> Chunker -> Emitter -> Output`（完整 Mermaid 流程图见 `docs/architecture.md`）
- 可组合 LLM 净化与可见性管道：默认隔离隐藏内容（Human-View，`--fail-on-hidden` 退出码 `5`）、剥离外链、中文排版净化、隐私与密钥脱敏、BPE Token 统计与按标题切块
- 原生 Agent 集成：内置 `stdio` 模式 MCP Server（`markbrew mcp`），暴露 4 个只读工具，零配置接入编码助手

## 核心目录结构

采用精简 2-crate Cargo workspace：

```text
markbrew/
├── crates/
│   ├── markbrew-core/     # 无 IO 强耦合的核心解析、Document IR、净化管道与 Token 计量库
│   └── markbrew-cli/      # CLI 入口（clap）、目录批处理、基准入口与 stdio MCP Server
├── docs/                  # 现行产品、架构与工程文档
├── tests/                 # 端到端样本夹具与回归测试
└── bench/                 # 对标 markitdown 与 PDF 引擎的基准脚本及报告
```

## 文档入口

- 项目说明与使用手册：`README.md`
- 当前进度与验证快照：`ROADMAP.md`
- 文档总索引：`docs/README.md`
- 产品、技术与架构总设计：`docs/architecture.md`
- 一键发布工作流：`workflows/release.md`（配套脚本 `scripts/release.ps1`）

## 约定与注意事项

- Rust 版本与工程基线：采用 Rust `edition = "2024"`、`rust-version = "1.92"`，库错误用 `thiserror`，CLI 顶层用 `anyhow`，避免为假设需求提前引入重型插件系统或动态脚本运行时。
- 零隐式联网与单二进制原则：默认全离线运行，核心转换链路不引入 Python、Node.js、ONNX 或 C/C++ 重量级运行时；高体积能力（如 `tiktoken-rs` 词表、`mcp`、`pdf`）通过 Cargo feature 可裁剪。
- MCP `stdio` 铁律：`markbrew mcp` 运行期间，`stdout` 仅允许输出 MCP JSON-RPC 协议帧，所有日志与诊断信息必须写入 `stderr`。
- 常见雷区：ZIP 类 Office 文件解析前必须先做魔数与解压上限预检；`Document IR` 与渲染输出分离，禁止在各个 Parser 里直接拼接最终 Markdown 后再回头做正则修补；文本清洗与脱敏逻辑优先单遍 O(N) 扫描，严防 ReDoS；移除 crate 的 `publish = false` 后 `cargo-deny` 的 `[licenses.private] ignore = true` 不再生效，使用自定义 `license-file = "LICENSE"`（`MITNC-1.1`）的 crate 必须在 `deny.toml` 同时维护 `[[licenses.clarify]]`（含相对 crate 目录的路径与内容哈希）与 `[[licenses.exceptions]]`，改根目录 `LICENSE`、移动 crate 目录或新增可发布 crate 时须同步更新并在 `cargo-deny`（或 CI `Security & License Audit`）复验。
- 构建产物与临时目录治理：`target/` 与 `.tmp/` 均为可重建缓存，永不入 Git，正式代码与夹具禁止依赖它们；日常开发优先用 `cargo check` 与定向 `cargo test`，仅在阶段门禁验收或发版前执行 `cargo build --release`，避免长期堆积 `debug` + `release` 双份大体积缓存；测试与基准临时产物统一写入 `.tmp/`（测试通过即自动清理，失败保留现场排障），一次性沙盒实验（含其子目录 `target/`）在结论落盘后必须立即自动删除。

## 项目红线

- 隐私与授权底线：严禁将真实姓名、私有仓库名、未公开项目信息、本地绝对路径、测试用真实敏感文档或任何密钥／token 写入代码、测试样本、文档或 Git 提交。
- 夹具与仓体积红线：入 Git 的脱敏测试夹具（`tests/fixtures/`）单文件不超过 `512 KB`、总大小不超过 `5 MiB`；大体积压测或本地对照样本统一放 `bench/local-samples/` 或 `.tmp/`（不入 Git）。
- 安全底线：必须拦截 ZIP 炸弹、超深递归、异常超大文件与 MCP 路径越权；不得在用户未显式传入允许参数时静默读取或上传任意网络资源。
- 范围底线：长期不做内置 OCR 模型（ONNX / Python / 本地模型推理）、音视频转录、ML 版面识别、桌面 GUI、远端爬虫与动态脚本插件引擎；允许在默认关闭的可选 `ocr` 特性下提供显式配置的外部 OCR 路由（零隐式联网，默认不启用，`markbrew mcp` 默认禁用外部付费调用）。

## 常用命令与验证

文档规范自检：

```powershell
rg -n '\{\{[A-Z0-9_]+\}\}' AGENTS.md README.md README.en.md ROADMAP.md docs/ bench/
git diff --check
```

开发与定向验证：

```powershell
cargo test -p markbrew-core
cargo test -p markbrew
```

跨模块核心改动或发布前（全量校验）：

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

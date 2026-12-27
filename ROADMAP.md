# markbrew ROADMAP

> 本项目进度快照源；同一事项只留一个当前状态，历史「下一步」不构成授权。

## 当前阶段

`main`（`6685ddd`）已通过 CI `52099630377`（5/5 全绿且零 Node.js 20 弃用告警）；本地已完成 `v0.2.0` 发版准备（待确认提交、推送并打 tag 发布，独立 Homebrew Tap / Scoop Bucket 与 CLI 体验项留至后续版本）。

## 进行中

- 无

## 待办

- **`v0.2.1` / `v0.3.0` 体验与分发项**：`markbrew inspect` / `completions` / `--preset`、独立 Homebrew Tap / Scoop Bucket（上游 `quick-xml` / `miniz_oxide` / `base64` / `syn` / `windows-sys` 传递重复依赖随上游跟进）

## 阻塞与待确认

- 无

## 最近完成

- 2026-12-27 19:14：完成 `v0.2.0` 本地发版准备 -- `Cargo.toml` / `Cargo.lock` 升至 `0.2.0`，补齐英文 `CHANGELOG.md` `[0.2.0]` 条目，同步 `README.md`、`README.en.md`、`docs/architecture.md`、`docs/guides/mcp-setup.md` 与 `ROADMAP.md` 版本状态
- 2026-12-27 19:08：完成文档与 Agent 速读流程图升级 -- 更新 `README.md`、`README.en.md`、`docs/architecture.md`、`docs/guides/mcp-setup.md`、`docs/README.md` 与 `AGENTS.md`，顶部补齐 Mermaid 工作流/分层/退出码决策/批处理/MCP 调用时序图与最短路径速查，同步 13 种离线格式与 4 个只读工具，移除 `AGENTS.md` 中过时的「MVP / 2--4 周可交付边界」表述
- 2026-12-27 19:07：完成工程收口（`sha2 0.11` 与 Actions `node24` 升级）-- 根 `Cargo.toml` 升级 `sha2` 至 `0.11` 与 `pdf_oxide` 对齐，一次消除 `sha2` / `digest` / `block-buffer` / `cpufeatures` / `crypto-common` 共 5 个重复依赖；`ci.yml` 与 `release.yml` 升级至 `actions/checkout@v7`、`upload-artifact@v7`、`download-artifact@v8`、`softprops/action-gh-release@v3`（均实证 `using: node24`）
- 2026-12-27 19:02：完成 `v0.2.0` 第三刀（`.eml` / `.rtf`，零新依赖收官）-- 新增 `EmlParser`（RFC 5322 折叠头、RFC 2047 `B`/`Q` 编码词与 RFC 2231 `filename*` 解码、`multipart/alternative` 优先纯文本回退 HTML、附件仅列清单、深度/分段/解码体积护栏）与 `RtfParser`（单遍状态机、魔数与 128 层嵌套护栏、按 `\ansicpgN` 连续解码 `\'XX` 多字节编码、`\uN` 含负数与代理对、`info` 标题/作者提取与噪音组跳过）；同步接通 `FormatKind`、`sniffer.rs`、CLI/批处理/MCP 及合成夹具 `sample.eml` / `sample.rtf`
- 2026-12-27 17:27：完成 `v0.2.0` 第二刀（`.epub` / `.odt`，零新依赖）-- 新增 `EpubParser`（复用 `zip_guard`、`quick-xml` 与 `html::convert_html_to_blocks`，按 OPF `spine` 顺序解析 XHTML、提取 `dc:title` / `dc:creator` / `dc:date` 元数据、章节分节并拒绝目录穿越与百分号编码越界）与 `OdtParser`（提取 `meta.xml` 元数据及 `content.xml` 标题/外链/列表/表格、裁剪尾空重复列与 128 层深度护栏）；同步扩展 `FormatKind`、`sniffer.rs`、CLI/MCP 及合成夹具 `sample.epub` / `sample.odt`
- 2026-12-27 17:20：完成 `v0.2.0` 第一刀（零新依赖）与 `json` 截断一致性修复（本地提交 `b28ed29`）-- 新增 `.json` 解析器（规则扁平对象数组转表格、标量数组转列表、嵌套与大字典回退保真 `json` 代码块）与 `.xml` 解析器（`quick-xml` 良构校验、剥离声明与注释、深度/节点数上限护栏、保真 `xml` 代码块）；补齐 HTML `<head>` 内 `<meta name="author">` 提取（支持属性乱序与实体解码）；修复 `sniffer.rs` 首字符多字节 UTF-8 切片 panic；修复 `JsonEmitter::emit` 忽略 `report.truncated` / `report.char_count` 的不一致缺陷，并补齐 MCP `chunk_tokens` 软上限说明；新增 `tests/fixtures/docs/sample.json` 与 `sample.xml`
- 2026-12-27 17:07：`v0.1.1` 正式发布上线 -- 推送 `main` 与 tag `v0.1.1`（`4b44d70`），`CI`（`52083747648`，7m 2s）与 `Release`（`52083773608`，7/7）全绿，自动提取 `CHANGELOG.md` `[0.1.1]` 发版说明生效；GitHub Releases 上线 13 项上传资产（6 平台默认/瘦身 12 个归档 + `SHA256SUMS.txt`）及 2 份源码包，本机已通过 `install.ps1` 将默认版装入 `~/.local/bin/markbrew.exe`（待重启 `agy` 后切换运行中 MCP 进程）
- 2026-12-27 16:47：完成 `v0.1.1` 本地发版准备 -- 将 `Cargo.toml` / `Cargo.lock` 升至 `0.1.1`，同步 `CHANGELOG.md` `[0.1.1]` 条目与 `ROADMAP.md`
- 2026-12-27 16:46：修复 `install.ps1` 与 3 项解析净化缺陷（本地提交 `273180e`）-- `install.ps1` 改用 `HttpWebRequest` 禁跳转直读 `302 Location` 避开 PowerShell 5.1 严格模式报错与 API 限流；`cn_format.rs` 补全正文中文闭标点前去空格并保护行首缩进；`strip_links.rs` 改同长度反引号配对跳过；`pdf.rs` 增加首尾高置信页码保守去噪与陈述句误判标题降级
- 2026-12-27 13:45：`v0.1.0` 正式发布上线 -- 推送 tag `v0.1.0`（`dca2d91`），`release.yml` 6 平台构建与 `Publish GitHub Release` 7/7 全绿（14m 40s），GitHub Releases 上线 15 项资产（默认/精简 12 个归档 + `SHA256SUMS.txt` + 2 份源码包，瘦身包 1.63--1.9 MB）
- 2026-12-27 12:46：完成 `v0.1.0` 预发布收口（多格式回归夹具、社区文件与文档同步）-- 新增 `tests/fixtures/docs/` 6 份零敏感合成夹具及端到端测试；补齐 `CHANGELOG.md`、`CONTRIBUTING.md`、`SECURITY.md` 与 Issue 模板；同步更新 `README.md`、`README.en.md`、`docs/guides/mcp-setup.md`、`docs/architecture.md` 与 `ROADMAP.md`
- 2026-12-27 12:44：完成全平台发行工作流、安全审计与安装脚本模板（本地提交 `cc91248`）-- `release.yml` 扩展至 6 个目标平台（含 Linux `musl`、`ubuntu-24.04-arm`、`macos-15-intel`），`ci.yml` 接入 `cargo-deny` 与 `deny.toml`，新增 `install.sh`、`install.ps1` 与 `packaging/` Homebrew/Scoop 模板
- 2026-12-27 12:39：完成 JSONL 增量契约与 MCP 能力扩展（本地提交 `c5b85f4`）-- JSONL 补齐 `schema_version` / `chunk_id` / `sha256` / `doc_sha256`；MCP 新增 `list_files`、`pages` 与默认 `outline` 大纲返回
- 2026-12-27 12:30：完成中文编码自动检测、PDF `--pages`、原生元数据与可选 `--frontmatter`（本地提交 `dc761e0`）-- 接入 `encoding_rs` + `chardetng` 自动解码 GBK / GB18030 / Big5，支持 PDF 按页提取与全格式元数据提取

- 2026-12-27 11:45：完成公开文档整理与提交基线收口 -- 将 PDF 双库选型报告迁入 `bench/PDF-BENCHMARK.md` 并同步最新瘦身口径（`3.26 MiB`）；移除内部施工草稿与空目录，统一清理 `README.md`、`README.en.md`、`docs/architecture.md`、`docs/guides/mcp-setup.md`、`docs/README.md`、`ROADMAP.md` 与 `AGENTS.md` 中的内部过程表述及过期状态
- 2026-12-27 11:06：完成 `v0.1.0` 体积瘦身、基准与 CI/CD 基线 -- 完成 feature 体积拆解（`slim 4.28` / `mcp +3.06` / `tokens +5.95` / `pdf +14.17 MiB`）并启用 `panic = "abort"` 将默认版压至 `21.49 MiB`（`-20.0%`）、瘦身版压至 `3.26 MiB`（`-23.8%`）；修复 `cn_format.rs` 中 Markdown 链接后紧跟中文标点的多余空格；新增 `bench/run_bench.py` 与 `bench/BENCHMARK.md` 完成 14 样本对标 Python `markitdown 0.1.10` 实测（冷启动快 `222×`、热启动批处理快 `33.4×`、峰值内存省 `5.0×`、体积小 `13×`--`85×`）；新增 `.github/workflows/ci.yml` 与 `release.yml` 与中英双语 README
- 2026-12-27 10:02：完成 `markbrew mcp` 实机联调 -- 在 Antigravity 会话验证 `/mcp` 已加载 `analyze_markdown`、`convert_file`、`convert_text` 3 个只读工具，真实 PDF 转换净化脱敏及绝对／相对越权路径拦截均通过
- 2026-12-27 09:56：落地 `rmcp` `stdio` MCP Server -- 在 `markbrew-cli` 新增默认开启且可裁剪的 `mcp` feature、`RootGuard` 白名单与跨平台路径归一化、3 个只读工具、`tests/mcp.rs` 集成测试及 `docs/guides/mcp-setup.md`
- 2026-12-26 18:45：落地标题感知语义切块、JSON / JSONL 输出与并发目录批处理 -- 新增 `chunker.rs`、`JsonEmitter`、`JsonlEmitter` 与基于 `ignore` + `rayon` 的 `batch.rs`
- 2026-12-26 18:32：落地纯 Rust `PdfParser` 与脱敏 PDF 样本集 -- 生成 10 份零敏感中英文 PDF 夹具（约 526 KB），完成 `pdf_oxide 0.3.82` vs `pdf-extract 0.12.1` 实测并接入默认可裁剪的 `pdf` feature
- 2026-12-26 15:12：补齐 `.pptx` 离线解析器并刷新架构文档 -- 复用 `zip` + `quick-xml`，支持放映顺序、占位符降噪、多级列表、外链、表格与演讲者备注
- 2026-12-26 15:02：建立 2-crate Cargo workspace 与核心管线 -- 落地 `Document IR`、三组 Trait、`Limits`、`CoreError`、DOCX/XLSX/CSV/HTML/TXT 解析、外链剥离、中文排版净化、6 类 O(N) 脱敏、BPE Token 计量与最小 CLI

## 最近验证

- 2026-12-27 19:13：远端 CI `52099630377`（`6685ddd`）全绿通过 -- `Security & License Audit`（含 `cargo-deny`，25s）、`Format check`（23s）与 3 平台 `Lint & Test`（macOS 1m9s / Ubuntu 50s / Windows 1m56s）5/5 通过，且零 Node.js 20 弃用告警（仅 macOS arm64 runner 队列容量提示）
- 2026-12-27 19:08：工程收口与文档升级验收通过 -- `cargo tree --workspace --all-features -d` 确认 5 个加密系重复 crate 已清零；`sha2 0.11` 下双轨测试通过（默认轨 67/67、瘦身轨 56/56），双轨 Clippy 零警告；`rg` 模板占位符零残留、`git diff --check` 通过；限制：本机未安装 `cargo-deny` CLI，Actions `node24` 消除弃用提示待首次推送 CI 实跑确认，尚未重编 `release` 二进制
- 2026-12-27 19:02：`v0.2.0` 第三刀（`.eml` / `.rtf`）双轨验收通过 -- `cargo fmt --check`、`git diff --check` 与默认轨/瘦身轨 Clippy 均零警告；默认轨测试 67/67（`markbrew-core` 53 + `cli` 9 + `mcp` 2 + `cli unit` 3）全过，瘦身轨测试 56/56（`markbrew-core` 46 + `cli` 9 + `mcp` 1）全过；限制：尚未重新编译 `release` 二进制，暂未推送远端
- 2026-12-27 17:27：`v0.2.0` 第二刀（`.epub` / `.odt`）与 MCP 重启核验通过 -- 重启后两个 `markbrew.exe` 进程均指向 `~/.local/bin/markbrew.exe`（`0.1.1`），`convert_text` 验证闭标点前空格已消除；`cargo fmt --check`、`git diff --check` 与默认轨/瘦身轨 Clippy 均零警告；默认轨测试 63/63（`markbrew-core` 49 + `cli` 9 + `mcp` 2 + `cli unit` 3）全过，瘦身轨测试 52/52（`markbrew-core` 42 + `cli` 9 + `mcp` 1）全过；限制：尚未重新编译 `release` 二进制，暂未提交本批改动
- 2026-12-27 17:20：`v0.2.0` 第一刀与 `json` 截断修复双轨验证通过 -- `cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings` 默认轨与瘦身轨（`--no-default-features`）均零警告；默认轨测试 59/59（`markbrew-core` 45 + `cli` 9 + `mcp` 2 + `cli unit` 3）全过，瘦身轨测试 48/48（`markbrew-core` 38 + `cli` 9 + `mcp` 1）全过；`sample.html` author、`sample.json` 表格/列表、`sample.xml` 去注释与脱敏及 `JsonEmitter` + `max_output_chars` 回归均通过；限制：尚未重新编译 `release` 二进制
- 2026-12-27 17:07：`v0.1.1` 线上 Release Windows 双版校验与冒烟通过 -- 默认版 `markbrew-v0.1.1-x86_64-pc-windows-msvc.zip`（`10,349,017 bytes`，`sha256:481fdc114881b3e5b97608043817c44aff2bb8f55b21bf15340c39e4e7b2c0b1`，解压 `markbrew.exe` `21.70 MiB`）与瘦身版 `markbrew-slim-v0.1.1-x86_64-pc-windows-msvc.zip`（`1,764,747 bytes`，`sha256:34c4792ee7ba803f644368d1fc6fc13d90522f6027aafe45edbaf17b6ca3e447`，解压 `markbrew.exe` `3.53 MiB`）校验与冒烟均通过；限制：GitHub Actions 存在 5 处 Node.js 20 弃用提示（不影响绿灯），运行中两个 `agy` 进程仍持有旧版 `target/release/markbrew.exe`（`0.1.0`）
- 2026-12-27 16:44：`v0.1.1` 修复双轨校验与 15 份真实 PDF 实测通过 -- `install.ps1` 在 Windows PowerShell 5.1 隔离实测默认/瘦身双版与非法参数报错 3/3 通过；`cargo fmt --check`、`git diff --check` 与正常版/瘦身版双轨 Clippy 零警告；正常版测试 51/51（`markbrew-core` 37 + `markbrew-cli` 14）与瘦身版测试 40/40（`markbrew-core` 30 + `cli` 9 + `mcp` 1）全过；15 份真实 PDF（约 `92 MiB`）在正常版新编 Release（`21.70 MiB`）下零报错，正文中文标点前多余空格由 `514` 降至单行内 `5` 处保护区边缘，首尾精确页码残留 `0`，讲义类误判陈述句标题逐行核验归 `0`；瘦身版 15/15 返回退出码 `3`、零脏输出并明确提示未启用 `pdf` 特性，非 PDF 夹具转换正常；限制：未覆盖运行中 `target/release/markbrew.exe`（现已发布上线）
- 2026-12-27 13:49：`v0.1.0` 线上 Release Windows 包无侵入校验通过 -- 在 `.tmp/` 拉取 `SHA256SUMS.txt`（12 条）、`markbrew-v0.1.0-x86_64-pc-windows-msvc.zip`（SHA256 精确匹配 `e5b74f4d...3c9e`，`markbrew.exe` `21.69 MiB`）与 `markbrew-slim-v0.1.0-x86_64-pc-windows-msvc.zip`（SHA256 精确匹配 `c07ccb53...4f6b`，`markbrew.exe` `3.53 MiB`）；均含 `LICENSE` / `README.md` / `README.en.md`；默认版冒烟 `sample.docx --frontmatter --strip-links --clean-cn --redact --tokens` 正常输出 Frontmatter、脱敏 `[REDACTED:EMAIL].` 并计量 `137` tokens，瘦身版冒烟 `sample_gbk.txt` 自动解码无乱码；限制：未实测 `install.ps1` 写入 PATH 与非 Windows 平台下载运行
- 2026-12-27 12:57：`v0.1.0` 预发布双轨验收与 Release 体积复测通过 -- `cargo fmt --check` 与 `git diff --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 默认轨与瘦身轨（`--no-default-features`）均零警告；`cargo test --workspace` 默认轨 48/48 通过、瘦身轨 38/38 通过；默认版 Release 为 `21.68 MiB`（`22,736,896 bytes`，较 `21.49 MiB` `+0.19 MiB`），冒烟 `sample.docx` 正常输出 Frontmatter 并脱敏 `dev@example.com.`；瘦身版 Release 为 `3.53 MiB`（`3,699,200 bytes`，较 `3.26 MiB` `+0.27 MiB`），冒烟 `sample_gbk.txt` 自动解码无乱码；限制：后续 CI run #3（`59f155c`）已 5/5 全绿通过 `cargo-deny` 与 Linux / macOS symlink 断言

- 2026-12-27 11:06：全量双轨验收与 Release 冒烟通过 -- `cargo fmt --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 默认轨与瘦身轨（`--no-default-features`）均零警告；`cargo test --workspace` 默认轨 42/42 通过、瘦身轨 33/33 通过；新版 `markbrew.exe`（`21.49 MiB`）转换 `03_cn_en_mixed.pdf --clean-cn --redact` 验证句号前空格已消除且脱敏命中 3 项；`bench/run_bench.py` 14 样本实测落盘 `bench/BENCHMARK.md`；限制：Windows 非管理员 symlink 逃逸断言待 Linux / macOS CI 首次触发验证
- 2026-12-27 10:02：Antigravity 客户端内 `/mcp` 实机验收通过 -- 3 个工具注册成功；`analyze_markdown` 返回 315 字符 / 148 tokens（`o200k_base`）/ 3 处脱敏命中（零原文回显）；`convert_file` 与 `convert_text` 正常脱敏输出；绝对越权路径与相对穿越路径均被拦截；限制：未做 Cursor 联调，symlink 逃逸断言待 Linux / macOS CI 执行

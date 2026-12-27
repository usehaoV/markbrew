# markbrew ROADMAP

> 本项目进度快照源；同一事项只留一个当前状态，历史「下一步」不构成授权。

## 当前阶段

`v0.1.0` 已正式发布，`v0.1.1` 补丁修复与发版准备已在本地就绪（待推送 `main` 与 tag `v0.1.1` 触发 Release）；后续按需推进 `v0.2.0` 与独立包管理器仓库。

## 进行中

- 无

## 待办

- **`v0.2.0` 生态与格式扩展**：零重依赖长尾格式（`.epub` / `.odt` / `.json` / `.xml`、轻量 `.eml` 与基础 `.rtf`）、HTML `<meta name="author">` 提取、清理 `cargo-deny` 重复依赖警告（`digest`/`sha2`、`miniz_oxide`）、`markbrew inspect` / `completions` / `--preset`、独立 Homebrew Tap / Scoop Bucket 自动同步

## 阻塞与待确认

- 无

## 最近完成

- 2026-12-27 16:47：完成 `v0.1.1` 本地发版准备 -- 将 `Cargo.toml` / `Cargo.lock` 升至 `0.1.1`，同步 `CHANGELOG.md` `[0.1.1]` 条目与 `ROADMAP.md`（待推送与打 tag 发布）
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

- 2026-12-27 16:44：`v0.1.1` 修复双轨校验与 15 份真实 PDF 实测通过 -- `install.ps1` 在 Windows PowerShell 5.1 隔离实测默认/瘦身双版与非法参数报错 3/3 通过；`cargo fmt --check`、`git diff --check` 与正常版/瘦身版双轨 Clippy 零警告；正常版测试 51/51（`markbrew-core` 37 + `markbrew-cli` 14）与瘦身版测试 40/40（`markbrew-core` 30 + `cli` 9 + `mcp` 1）全过；15 份真实 PDF（约 `92 MiB`）在正常版新编 Release（`21.70 MiB`）下零报错，正文中文标点前多余空格由 `514` 降至单行内 `5` 处保护区边缘，首尾精确页码残留 `0`，讲义类误判陈述句标题逐行核验归 `0`；瘦身版 15/15 返回退出码 `3`、零脏输出并明确提示未启用 `pdf` 特性，非 PDF 夹具转换正常；限制：`target/release/markbrew.exe` 因运行中 MCP 进程占锁未覆盖，待重启 MCP 后重编；尚未推送与打 tag
- 2026-12-27 13:49：`v0.1.0` 线上 Release Windows 包无侵入校验通过 -- 在 `.tmp/` 拉取 `SHA256SUMS.txt`（12 条）、`markbrew-v0.1.0-x86_64-pc-windows-msvc.zip`（SHA256 精确匹配 `e5b74f4d...3c9e`，`markbrew.exe` `21.69 MiB`）与 `markbrew-slim-v0.1.0-x86_64-pc-windows-msvc.zip`（SHA256 精确匹配 `c07ccb53...4f6b`，`markbrew.exe` `3.53 MiB`）；均含 `LICENSE` / `README.md` / `README.en.md`；默认版冒烟 `sample.docx --frontmatter --strip-links --clean-cn --redact --tokens` 正常输出 Frontmatter、脱敏 `[REDACTED:EMAIL].` 并计量 `137` tokens，瘦身版冒烟 `sample_gbk.txt` 自动解码无乱码；限制：未实测 `install.ps1` 写入 PATH 与非 Windows 平台下载运行
- 2026-12-27 12:57：`v0.1.0` 预发布双轨验收与 Release 体积复测通过 -- `cargo fmt --check` 与 `git diff --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 默认轨与瘦身轨（`--no-default-features`）均零警告；`cargo test --workspace` 默认轨 48/48 通过、瘦身轨 38/38 通过；默认版 Release 为 `21.68 MiB`（`22,736,896 bytes`，较 `21.49 MiB` `+0.19 MiB`），冒烟 `sample.docx` 正常输出 Frontmatter 并脱敏 `dev@example.com.`；瘦身版 Release 为 `3.53 MiB`（`3,699,200 bytes`，较 `3.26 MiB` `+0.27 MiB`），冒烟 `sample_gbk.txt` 自动解码无乱码；限制：后续 CI run #3（`59f155c`）已 5/5 全绿通过 `cargo-deny` 与 Linux / macOS symlink 断言

- 2026-12-27 11:06：全量双轨验收与 Release 冒烟通过 -- `cargo fmt --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 默认轨与瘦身轨（`--no-default-features`）均零警告；`cargo test --workspace` 默认轨 42/42 通过、瘦身轨 33/33 通过；新版 `markbrew.exe`（`21.49 MiB`）转换 `03_cn_en_mixed.pdf --clean-cn --redact` 验证句号前空格已消除且脱敏命中 3 项；`bench/run_bench.py` 14 样本实测落盘 `bench/BENCHMARK.md`；限制：Windows 非管理员 symlink 逃逸断言待 Linux / macOS CI 首次触发验证
- 2026-12-27 10:02：Antigravity 客户端内 `/mcp` 实机验收通过 -- 3 个工具注册成功；`analyze_markdown` 返回 315 字符 / 148 tokens（`o200k_base`）/ 3 处脱敏命中（零原文回显）；`convert_file` 与 `convert_text` 正常脱敏输出；绝对越权路径与相对穿越路径均被拦截；限制：未做 Cursor 联调，symlink 逃逸断言待 Linux / macOS CI 执行

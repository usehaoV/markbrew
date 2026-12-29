# markbrew MCP 接入指南

> 适用范围：`v0.11.0`（默认构建内置 `mcp` 特性，`stdio` 协议，纯离线运行，支持 17 种离线格式、隐藏内容默认隔离、DOCX `track_changes` 修订痕迹模式、DOCX / ODT 脚注尾注批注、DOCX / PPTX OMML 公式转 LaTeX、超大表跨块重复表头、`chunk_context` 面包屑注入、`chunk_parent_tokens` 父子块嵌套切块与 JSONL 溯源／元数据字段；默认不暴露也不触发外部 OCR 路由）。

## 1. Agent 推荐调用流程

```mermaid
sequenceDiagram
    participant Agent as AI Agent
    participant MCP as markbrew mcp (stdio)
    participant Guard as RootGuard 白名单

    Agent->>MCP: list_files(subdir, glob)
    MCP->>Guard: 校验目录在 allow-root 内
    Guard-->>MCP: 通过 / 越权拒绝
    MCP-->>Agent: 受支持文件清单（遵循 .gitignore）

    Agent->>MCP: analyze_markdown(path, include_outline=true)
    MCP->>Guard: canonicalize + 阻断 .. / 符号链接逃逸
    MCP-->>Agent: outline / estimated_tokens / sha256 / 脱敏命中数（无原文）

    Agent->>MCP: convert_file(path, pages, redact, hidden_policy="isolate")
    MCP->>Guard: 校验白名单并拦截未授权 keep 降级
    MCP-->>Agent: 纯净正文 + 可选第二文本块隐藏摘要（仅计数，无原文）
```

- **铁律**：`stdout` 仅输出 MCP JSON-RPC 协议帧，告警与诊断写入 `stderr`。
- **无白名单模式**：未配置 `--allow-root` 或 `MARKBREW_ALLOW_ROOTS` 时仍可启动，`convert_text` 与 `analyze_markdown(text=...)` 可用，但 `convert_file` / `list_files` 会拒绝全部本地访问。
- **隐藏内容防注入锁**：`hidden_policy` 默认 `isolate`；默认禁止工具调用方降级到 `keep`，仅当宿主启动命令显式传入 `markbrew mcp --allow-hidden-keep` 时才放开。
- **外部 OCR 隔离**：即使二进制使用 `--features ocr` 编译，`markbrew mcp` 仍不暴露、不触发任何外部 OCR 调用（防止 Agent 侧误烧付费 API 或越权外传本地图像）；扫描 PDF 需在 CLI 侧显式使用 `--ocr-provider` 或先外部 OCR 后再传入 MCP。
- **切块与续表行为**：超大表格默认按行跨块拆分并重复表头（单行加表头仍超预算时保留完整并告警）；单个代码块或超长单段超过预算时保持完整不硬拆；传入 `chunk_parent_tokens`（严格大于 `chunk_tokens`）启用嵌套父子块切块，JSONL 输出 `chunk_level`（`"parent"` / `"child"`）、`parent_chunk_id`、同层前后导航链及可选溯源／元数据字段（`section_labels`、`page_start`、`page_end`、`block_types`、`title`、`author`），保持 `schema_version = 1`。
- **DOCX 修订痕迹**：`convert_file` / `convert_text` 对称接受可选 `track_changes`（`"accept"` / `"markup"`，默认 `"accept"` 保持 Human-View）；`"markup"` 输出 CriticMarkup（`{++...++}` / `{--...--}`）且脱敏穿透生效。

## 2. 内置只读工具（4 个）

| 工具名 | 作用 | 核心参数 |
| :--- | :--- | :--- |
| `list_files` | 列出白名单内受支持文档（遵循 `.gitignore`） | `subdir`、`glob`、`no_ignore`、`limit`（默认 200，上限 1000） |
| `convert_file` | 离线转换本地文档（17 种受支持格式） | `path`、`from`、`pages`、`strip_links`、`clean_cn`、`redact`、`hidden_policy`、`fail_on_hidden`、`track_changes`、`exclude_notes`、`chunk_tokens`、`chunk_parent_tokens`、`chunk_overlap`、`chunk_context`、`format`、`max_chars`、`preserve_tables` |
| `convert_text` | 离线转换内联文本片段（`html`/`csv`/`json`/`xml`/`eml`/`rtf`/`ipynb`/`yaml`/`toml`/`log`/`txt`，零磁盘 IO） | `text`、`from`、`strip_links`、`clean_cn`、`redact`、`hidden_policy`、`fail_on_hidden`、`track_changes`、`exclude_notes`、`chunk_tokens`、`chunk_parent_tokens`、`chunk_overlap`、`chunk_context`、`format`、`max_chars`、`preserve_tables` |
| `analyze_markdown` | 返回字数、中文占比、元数据、`sha256`、标题大纲、Token 估算、模板变量与敏感命中数（不回显原文） | `path` 或 `text`（二选一）、`from`、`pages`、`encoding`、`include_outline`（默认 `true`，上限 200） |

- **隐藏摘要与拦截响应**：当存在隐藏发现时，转换结果附带第二个纯文本 `ContentBlock`（仅包含类别、策略、计数与可选 `mode=audit_only`，绝不回显原文）；命中 `fail_on_hidden` 时返回 `isError: true` 的紧凑 JSON 错误块（含 `"error_code": "hidden_content_blocked"`）。

> 注：自 `v0.5.0` 起已上架 Official MCP Registry，命名空间为 `io.github.usehaoV/markbrew`（`stdio` 传输，关联 6 平台 `.mcpb` 包与 SHA-256 校验）；仓库 `scripts/build_mcpb.py` 与 `scripts/gen_server_json.py` 提供归档与清单生成能力。

## 3. 准备可执行文件

使用一键安装脚本（见 [README.md](../../README.md)）或源码默认特性构建：

```powershell
cargo build --release   # 产物：target/release/markbrew(.exe)
markbrew mcp --help     # 验证 mcp 特性已启用
```

> 瘦身版（`--no-default-features`）不含 `mcp` 特性，运行会返回退出码 `2`。

## 4. 客户端配置模板

占位符 `<path-to-markbrew>` 与 `<allowed-docs-dir>` 请替换为实际路径（Windows JSON 用 `/` 或 `\\`；多个目录重复传 `--allow-root`，或改用 `env.MARKBREW_ALLOW_ROOTS`）。

### Antigravity / Gemini CLI / Cursor / Cline / Windsurf

```json
{
  "mcpServers": {
    "markbrew": {
      "command": "<path-to-markbrew>",
      "args": ["mcp", "--allow-root", "<allowed-docs-dir>"]
    }
  }
}
```

### Codex CLI（`~/.codex/config.toml`）

```toml
[mcp_servers.markbrew]
command = "<path-to-markbrew>"
args = ["mcp", "--allow-root", "<allowed-docs-dir>"]
```

### OpenCode（`opencode.json`）

```json
{
  "mcp": {
    "markbrew": {
      "type": "local",
      "command": ["<path-to-markbrew>", "mcp", "--allow-root", "<allowed-docs-dir>"],
      "enabled": true
    }
  }
}
```

### Zed（`settings.json`）

```json
{
  "context_servers": {
    "markbrew": {
      "source": "custom",
      "command": "<path-to-markbrew>",
      "args": ["mcp", "--allow-root", "<allowed-docs-dir>"]
    }
  }
}
```

## 5. 联调自检与常见排查

- **工具检查**：MCP 面板能看到 `list_files`、`convert_file`、`convert_text`、`analyze_markdown` 4 个只读工具。
- **净化与脱敏**：对白名单内 `.docx`/`.pdf` 调用 `analyze_markdown` 与 `convert_file(clean_cn=true, redact=true)`，确认返回无敏感原文泄露。
- **越权与防降级拦截**：传入白名单外绝对路径或 `../` 相对路径，确认返回 `isError: true` 与「路径越权」；未传 `--allow-hidden-keep` 时调用 `convert_file(hidden_policy="keep")` 应被拒绝。
- **常见报错**：缺 `--allow-root` 时检查 `args` / `env`；提示未启用 `mcp` 时用默认特性重编；JSON-RPC 解析错误时勿套壳向 `stdout` 打印日志；PDF 报需 OCR 时，请在 CLI 侧使用 `--features ocr` + `--ocr-provider`（`openai-compat` / `mineru` / `cmd`）或先外部 OCR 再交由 MCP 读取。

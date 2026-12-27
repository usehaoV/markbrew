# markbrew MCP 接入指南

> 适用范围：`markbrew v0.1.0`（默认构建已内置 `mcp` 特性，`stdio` 协议，纯离线运行）。
> 状态：已通过自动化 `stdio` JSON-RPC 集成测试（4 个只读工具注册、`.gitignore` 目录浏览、PDF 按页转换与脱敏、大纲与 `sha256` 元数据返回、绝对／相对路径越权拦截）及 Antigravity `/mcp` 实机联调；以下配置覆盖主流 MCP 客户端。

## 1. 安全前提与白名单机制

`markbrew mcp` 默认遵循最小权限原则：

- 所有本地文件读取必须通过 `--allow-root <DIR>`（可重复传入）或环境变量 `MARKBREW_ALLOW_ROOTS`（Windows 用 `;` 分隔，macOS / Linux 用 `:` 分隔）显式授权。
- 每次调用 `convert_file` 或 `analyze_markdown(path=...)` 前，都会对白名单根目录与目标路径执行 `canonicalize`、剥离 Windows `\\?\` / `\\?\UNC\` 扩展前缀并做组件级前缀校验，阻断 `..` 路径穿越、同前缀兄弟目录误放行与符号链接逃逸。
- 若未配置任何白名单目录，服务仍可正常启动，`convert_text` 与 `analyze_markdown(text=...)` 可继续使用，但 `convert_file` 会拒绝全部本地读取。
- `stdout` 仅输出 MCP JSON-RPC 协议帧，所有告警与诊断均写入 `stderr`。

## 2. 内置只读工具（4 个）

| 工具名 | 作用 | 核心参数 |
| :--- | :--- | :--- |
| `list_files` | 列出白名单目录内受支持文档（默认遵循 `.gitignore`，按相对路径排序） | `subdir`、`glob`、`no_ignore`、`limit`（默认 200，上限 1000） |
| `convert_file` | 读取并离线转换白名单内本地文档（`.docx` / `.xlsx` / `.pptx` / `.pdf` / `.csv` / `.html` / `.txt` / `.md`） | `path`、`from`、`pages`、`strip_links`、`clean_cn`、`redact`、`chunk_tokens`、`chunk_overlap`、`format`、`max_chars`、`preserve_tables` |
| `convert_text` | 离线转换内联 HTML / CSV / TSV / 纯文本片段（零磁盘 IO） | `text`、`from`、`strip_links`、`clean_cn`、`redact`、`chunk_tokens`、`chunk_overlap`、`format`、`max_chars`、`preserve_tables` |
| `analyze_markdown` | 分析文档或内联文本的字数、中文占比、结构统计、元数据、`sha256`、标题大纲、Token 估算、模板变量与敏感信息命中数量（不回显敏感原文） | `path` 或 `text`（二选一）、`from`、`pages`、`encoding`、`include_outline`（默认 `true`，上限 200 条） |

> 建议工作流：面对未知目录先调用 `list_files` 筛出目标文件；面对未知大小或可能含敏感信息的文档，先调用 `analyze_markdown` 查看 `outline`、`estimated_tokens` 与 `total_redaction_hits`，再按需传入 `pages`、`redact`、`chunk_tokens` 或 `max_chars` 调用 `convert_file`。

## 3. 构建可执行文件

在仓库根目录执行默认全功能构建（含 `tokens` + `pdf` + `mcp`）：

```powershell
cargo build --release
```

产物路径示例：

- Windows：`target/release/markbrew.exe`（建议复制到 `PATH` 目录，例如 `~/bin/markbrew.exe`）
- macOS / Linux：`target/release/markbrew`（建议复制到 `~/.local/bin/markbrew`）

验证命令可用：

```powershell
markbrew mcp --help
```

> 若使用 `--no-default-features` 精简构建，则不包含 `mcp` 特性，运行 `markbrew mcp` 会提示并退出码 `2`。

## 4. 常用客户端配置

以下示例均以占位路径 `<path-to-markbrew>` 与 `<allowed-docs-dir>` 表示，请替换为实际路径（Windows JSON 内使用正斜杠 `/` 或双反斜杠 `\\`）。

### 4.1 Antigravity / Gemini CLI

Antigravity 全局配置（`~/.gemini/config/mcp_config.json`）或 Gemini CLI 配置（`~/.gemini/settings.json` / 项目级 `.gemini/settings.json`）：

```json
{
  "mcpServers": {
    "markbrew": {
      "command": "<path-to-markbrew>",
      "args": [
        "mcp",
        "--allow-root",
        "<allowed-docs-dir>"
      ]
    }
  }
}
```

### 4.2 Cursor

项目级配置（`.cursor/mcp.json`）或全局配置（`~/.cursor/mcp.json`）：

```json
{
  "mcpServers": {
    "markbrew": {
      "command": "<path-to-markbrew>",
      "args": [
        "mcp",
        "--allow-root",
        "<allowed-docs-dir>"
      ]
    }
  }
}
```

> 多个允许目录可重复追加 `"--allow-root", "<another-dir>"`，或改为在 `env` 中配置 `"MARKBREW_ALLOW_ROOTS"`。

## 5. 更多客户端配置模板

### 5.1 Codex CLI（`~/.codex/config.toml`）

```toml
[mcp_servers.markbrew]
command = "<path-to-markbrew>"
args = ["mcp", "--allow-root", "<allowed-docs-dir>"]
```

### 5.2 OpenCode（`opencode.json`）

```json
{
  "mcp": {
    "markbrew": {
      "type": "local",
      "command": [
        "<path-to-markbrew>",
        "mcp",
        "--allow-root",
        "<allowed-docs-dir>"
      ],
      "enabled": true
    }
  }
}
```

### 5.3 Cline / Windsurf

两者的 MCP 配置均兼容标准 `mcpServers` JSON 结构，直接复用第 4.1 节片段即可。

### 5.4 Zed（`settings.json`）

```json
{
  "context_servers": {
    "markbrew": {
      "source": "custom",
      "command": "<path-to-markbrew>",
      "args": [
        "mcp",
        "--allow-root",
        "<allowed-docs-dir>"
      ]
    }
  }
}
```

## 6. 联调自检清单

配置完成后建议做 3 项快速验收：

1. **工具注册检查**：在客户端 MCP 面板确认 `markbrew` 就绪，并能看到 `list_files`、`convert_file`、`convert_text`、`analyze_markdown` 4 个只读工具。
2. **正常转换与净化**：指定白名单内的一份 `.docx` 或 `.pdf`，调用 `analyze_markdown` 与 `convert_file`（`clean_cn: true, redact: true`），确认返回结构清晰且敏感字段已脱敏。
3. **越权拦截检查**：尝试传入白名单目录外的文件路径或 `../` 相对路径，确认返回 `isError: true` 与「路径越权」提示。

## 7. 常见排查

- **启动提示 `未配置任何 --allow-root`**：确认 `args` 中传入了 `--allow-root <DIR>`，或 `env` 中设置了 `MARKBREW_ALLOW_ROOTS`。
- **提示「当前二进制构建未启用 `mcp` 特性」**：重新使用默认特性执行 `cargo build --release` 或显式加 `--features mcp`。
- **JSON-RPC 解析报错**：确认未用自定义包装脚本向 `stdout` 打印欢迎语或日志；直接指向 `markbrew` 可执行文件。
- **PDF 返回需要 OCR**：纯扫描图像件无文本层，需先经外部 OCR 工具提取后再转。

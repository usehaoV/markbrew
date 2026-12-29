# 外部 OCR 配合使用指南（可选 `--features ocr`）

> 适用范围：`v0.7.0` 起源码构建（`ocr` 特性**默认关闭**）。预编译发行版与默认 `cargo install markbrew` 均保持 100% 离线、零内置 OCR 模型。

## 1. 定位与选型：markbrew 和专业 OCR 工具怎么配合？

一句话理解：**markbrew 是随身带的「纯 Rust 瑞士军刀 + 净水器」，专业 OCR / MinerU 是专门啃「扫描版 PDF 硬骨头」的重型炼钢厂**。两者不是二选一，最划算的组合是按页分工：

- **日常 90% 文档**（Office / HTML / 文本层 PDF / EPUB / 邮件 / 配置 / 日志）：交给 `markbrew` 默认版离线毫秒级直转，并自动完成隐藏内容隔离、中文排版净化、敏感脱敏、语义切块与 Token 计量。
- **混合 PDF（比如 100 页里只有 3 页扫描图）**：启用 `ocr` 特性后，`markbrew` 仍先在本地抽取那 97 页真文字，**只把符合阈值的 3 页扫描主图**按需路由给外部 OCR，省钱且不瞎上传整份文档。
- **高难度扫描件**（双栏学术论文、密集数学公式、跨页复杂扫描表、手写歪斜页）：路由给 `mineru` 或先用外部专业工具解析，再把 Markdown 喂回 `markbrew` 做净化、脱敏与切块。

> **安全边界**：即使编译时启用了 `--features ocr`，`markbrew mcp` **仍不暴露且不触发任何外部 OCR 调用**，防止 Agent 侧误烧付费 API 或越权外传本地图像。扫描 PDF 必须在 CLI 侧显式指定 `--ocr-provider`（或先离线 OCR 后再交给 MCP）。

## 2. 编译启用与零请求预估

前提：Rust 工具链（`edition = "2024"`，`rustc >= 1.92`）。

```powershell
# 编译默认功能 + 可选外部 OCR 路由（Release）
cargo build --release --features ocr -p markbrew
```

在真正发起任何外部请求前，建议先跑一次零请求预检：

```powershell
markbrew scan.pdf --ocr-dry-run
```

`--ocr-dry-run` 只在本地检查总页数、每页文本层字符数、是否含内嵌主图、图像尺寸与字节数估算，**零网络请求、零费用**。仅满足以下两个条件的页面才会进入 OCR 队列：

1. 去空白文本字符数 `< --ocr-min-chars`（默认 `30`）；
2. 页面存在可提取的内嵌图像对象（JPEG 原生直传，其余图像转为 PNG）。

## 3. 三条实操路径（已验证配置）

### 路径 A：智谱开放平台 `glm-4v-flash`（推荐入门，标准 Markdown 表格）

适合想快速零门槛体验、看重响应速度与标准 Markdown 管道表格输出的场景。智谱开放平台提供 `glm-4v-flash` 视觉模型兼容 OpenAI `/chat/completions` 协议（`markbrew` 会自动拼接 `/chat/completions`，因此 `--ocr-base-url` 填到 `/v4` 即可）。

1. 前往智谱开放平台控制台创建 API Key（平台免费额度与计费规则以官网最新说明为准）。
2. 将密钥存入环境变量，**不要直接写进命令行或代码仓库**：

```powershell
# Windows PowerShell（仅当前会话生效；如需持久保存可用 setx ZHIPU_API_KEY "<你的Key>" 后新开终端）
$env:ZHIPU_API_KEY = "<你的Key>"
```

```sh
# macOS / Linux
export ZHIPU_API_KEY="<你的Key>"
```

3. 调用转换（可选叠加 `--clean-cn` / `--redact` / `--chunk-tokens` / `--format json`）：

```powershell
markbrew scan.pdf `
  --ocr-provider openai-compat `
  --ocr-base-url https://open.bigmodel.cn/api/paas/v4 `
  --ocr-model glm-4v-flash `
  --ocr-api-key-env ZHIPU_API_KEY `
  -o scan.md
```

> 也可接入任何其他兼容 `/chat/completions` 图像输入的云端或自建端点；未传 `--ocr-api-key-env` 时默认读取 `OPENAI_API_KEY`。

### 路径 B：MinerU Cloud v4（复杂版面 / 公式 / 扫描长表）

`mineru` 适配器内置 MinerU API v4 四步异步批量协议：`POST /file-urls/batch` -> 裸 `PUT` 上传预签名 URL（不携带 `Authorization`）-> 轮询 `GET /extract-results/batch/{batch_id}` -> 下载 ZIP 并提取 `full.md`（或首个 `.md`）。

> **最常见 401 避坑**：MinerU Cloud v4（`https://mineru.net/api/v4`）**必须使用 Token 管理页签发的 JWT Token**（`https://mineru.net/apiManage/token`，形如 `eyJ...`，包含两个点号分隔的三段），**不要**误填账号「密钥管理」里的 OpenXLab 40 位 `Access Key ID` / `Secret Access Key`。

1. 将 JWT Token 写入默认环境变量 `MINERU_API_KEY`：

```powershell
$env:MINERU_API_KEY = "<你的MinerU_JWT_Token>"
```

```sh
export MINERU_API_KEY="<你的MinerU_JWT_Token>"
```

2. 调用转换（默认端点 `https://mineru.net/api/v4`，默认模型 `vlm`，默认读取 `MINERU_API_KEY`）：

```powershell
markbrew scan.pdf --ocr-provider mineru -o scan.md
```

> 输出轻归一化：`v0.8.0` 起 `mineru` 默认对 `full.md` 执行零新依赖轻归一化（复用 `htmd` 与 `compact_html_markdown`）：在保护围栏代码块的前提下，将行首转义 `\- ` 恢复为 `- `，将无合并单元格／无嵌套的 HTML `<table>...</table>`（含无 `<th>`/`<thead>` 的纯 `<tr><td>` 表格）转为标准 Markdown 管道表；遇 `colspan` / `rowspan` / 嵌套表格 / 未闭合或超 `256 KiB` 时原样保留 HTML。

### 路径 C：本地离线识别（`cmd` 钩子 或 本地 Ollama VLM）

数据严禁出本机时，可选择以下两种纯本地方式：

1. **轻量 CPU OCR（`--ocr-provider cmd` + Tesseract）**：`markbrew` 直接通过 `Command::new` 启动子进程，**不经过 shell**，杜绝命令注入风险。参数支持 `{input}`（临时图像路径）、`{page}`（1-indexed 页码）和 `{mime}` 占位符，并额外注入 `MARKBREW_OCR_INPUT` / `MARKBREW_OCR_PAGE` / `MARKBREW_OCR_MIME` 环境变量。

```powershell
markbrew scan.pdf `
  --ocr-provider cmd `
  --ocr-cmd tesseract `
  --ocr-cmd-arg "{input}" `
  --ocr-cmd-arg stdout `
  --ocr-cmd-arg -l `
  --ocr-cmd-arg chi_sim+eng `
  -o scan.md
```

2. **本地多模态模型（Ollama + `openai-compat`）**：仅建议在具备足够显存 / 内存的机器上使用；本机若为入门级独显（如 2 GB 显存）不建议强跑 7B 视觉模型，优先选路径 A、B 或 Tesseract。

```powershell
markbrew scan.pdf `
  --ocr-provider openai-compat `
  --ocr-base-url http://localhost:11434/v1 `
  --ocr-model qwen2.5vl:7b `
  -o scan.md
```

## 4. 实测对比快照（`v0.7.0` 真 API 冒烟）

以下数据来自 `v0.7.0` 发版前在 Windows 10 x64 本机对同一份临时合成 1 页 `1240x1000` 中英混合纯图 PDF（含标题、正文、3 条列表与 3x4 表格）的冒烟实测（测完已清理临时样本）：

| 适配器 / 模型 | 首跑耗时 | 二次缓存命中 | 正文还原 | 表格与列表形态 | 适合场景 |
| :--- | ---: | ---: | :--- | :--- | :--- |
| `openai-compat` / `glm-4v-flash` | `7,333 ms` | `118 ms`（注） | 100% 逐字还原 | 标准 Markdown 管道表与 `- ` 列表 | 日常中文扫描件、直接入库 RAG |
| `mineru` v4 / `vlm` | `16,814 ms` | `1,502 ms` | 100% 文本准确 | 内联 HTML `<table>` 与转义 `\- ` 列表 | 复杂多栏版面、公式、长扫描表 |
| `cmd` / `tesseract`（未本机安装） | -- | -- | 由本地二进制决定（离线测试已覆盖假 CLI） | 纯文本 / 依赖外部工具 | 纯内网零联网合规环境 |

> 注：`118 ms` 为 `09_scanned_image_only.pdf` 小图缓存二跑实测值；`1,502 ms` 为上述 `1240x1000` 大图 debug 模式下重新提取 PNG 后的 MinerU 缓存命中耗时。两路均已通过「3 条合成虚线」测试防幻觉检查（`glm-4v-flash` 忠实输出 `---\n\n---\n\n---`）。

## 5. 常用 CLI 参数与安全默认值

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--ocr-provider` | 无 | `openai-compat`（别名 `openai`）/ `mineru` / `cmd` |
| `--ocr-base-url` | 视适配器 | `mineru` 默认 `https://mineru.net/api/v4`；`openai-compat` 必填 |
| `--ocr-model` | 视适配器 | `mineru` 默认 `vlm`；`openai-compat` 必填 |
| `--ocr-api-key-env` | 视适配器 | `openai-compat` 默认 `OPENAI_API_KEY`，`mineru` 默认 `MINERU_API_KEY` |
| `--ocr-prompt` | 内置防幻觉提示词 | 仅 `openai-compat` 使用，可按领域定制 |
| `--ocr-cmd` / `--ocr-cmd-arg` | 无 | 仅 `cmd` 使用，无 shell 直调，可重复传参 |
| `--ocr-min-chars` | `30` | 去空白字符数低于此值且含图像对象时触发 OCR |
| `--ocr-max-pages` | `20` | 单次 PDF 允许 OCR 的最大页数，防误烧费用 |
| `--ocr-cache-dir` | 系统用户缓存目录 | 按 `sha256(pdf) + page + provider + model` 分桶缓存 `.md` |
| `--no-ocr-cache` | 关闭 | 强制跳过本地缓存并重新请求 |
| `--ocr-dry-run` | 关闭 | 仅本地预估扫描页与图像字节数，零请求 |

内置安全护栏：

- **传输层加固**：禁用 HTTP 重定向，拒绝公网明文 `http://`（仅允许 `https://` 及 `localhost` / 回环 / 私网 / 链路本地地址），错误信息自动脱敏 URL 查询参数。
- **体积与防炸弹**：`openai-compat` 响应体上限 `1 MiB`；`mineru` JSON 上限 `1 MiB`、结果 ZIP 上限 `16 MiB`、最多 `128` 个条目、正文上限 `1 MiB`；`cmd` `stdout` 上限 `1 MiB`、`stderr` 诊断截取 `4 KiB`、默认超时 `60s`。
- **低成本与可控性**：默认并发 `2`、单页失败立即中止（fail-fast）；正文不插入 `<!-- ocr -->` 注释，识别页码写入 JSON `meta.ocr_pages` 与 `warnings`。
- **当前范围限制**：仅支持 CLI 单文件与 `stdin` 模式，暂不支持目录批处理。

## 6. 常见报错排查

| 现象 | 常见原因 | 解决方式 |
| :--- | :--- | :--- |
| 退出码 `2` 且提示未编入 `ocr` 特性 | 当前运行的是预编译默认版或瘦身版 | 使用 `cargo build --release --features ocr -p markbrew` 重新编译 |
| 退出码 `4`（Needs OCR） | 扫描件 0 可提取字符，且未传 `--ocr-provider` | 按需启用 `ocr` 特性并传入 `--ocr-provider`，或先外部 OCR |
| MinerU 返回 `HTTP 401` | 误用了 OpenXLab `Access Key ID` / `Secret Access Key` | 改用 `https://mineru.net/apiManage/token` 签发的 JWT Token |
| 提示公网明文 `http://` 被拒绝 | `--ocr-base-url` 使用了非本机/内网的 `http://` | 切换为 `https://`，或仅在 `localhost` / 内网地址使用 `http://` |
| 缓存结果没有更新 | 切换了同一模型背后的服务参数或想重跑 | 加 `--no-ocr-cache`，或删除对应缓存目录 |

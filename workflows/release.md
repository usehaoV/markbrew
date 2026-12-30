# markbrew 一键发布工作流

目标：把发版从多轮碎确认压缩为「**自动预检 -> 1 张放行卡 -> 1 次确认 -> 自动打标、盯发布、验资产、升级本机**」。

## 触发前提

确认待发布代码已合入 `main` 并推送，且版本号已准备就绪。需要升版本时先运行：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -Bump
```

该命令会同步修改根目录 `Cargo.toml` 的 `[workspace.package] version` 与 `crates/markbrew-cli/Cargo.toml` 的 `markbrew-core` 版本锁。之后按需执行 `cargo check --workspace` 刷新 `Cargo.lock`，在 `CHANGELOG.md` 补齐 `## [X.Y.Z]` 正文（**标题下首行必填简洁英文 `**Summary**: ...`，写清解决的痛点与直接提效／收益**），滚动更新 `README.md` 与 `README.en.md` 中的**近 5 版价值表**（保留最新 5 个版本），完成双轨验证并提交推送到 `origin/main`。

## 四步闭环（单次总闸门）

1. **自动预检（只读）**：运行 `powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z`，校验双处版本号、`CHANGELOG.md`、工作区干净、本地/远端 tag 不冲突、`origin/main == HEAD` 以及 `HEAD` 的 `CI` 全绿。
2. **输出放行卡并确认（唯一人工闸门）**：直接把脚本打印的 `RELEASE GATE CARD`（版本、commit SHA、CI run、预计资产、外发开关状态、回滚命令）发给维护者，一次确认是否执行打标与公开 Release。
3. **连续执行发布与验货**：获准后运行：

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -Publish -UpgradeLocal
   ```

   脚本会顺序完成：创建并推送附注标签 `vX.Y.Z` -> 查找并通过短请求 JSON 轮询 `release.yml`（每 30 秒查一次 `gh run view --json status,conclusion,jobs`，遇 `EOF` 自动退避重试最多 12 次）-> 打印各 job 耗时 -> 精确核验 20 项 Release 资产（6 平台默认版 / 瘦身版 / `.mcpb` 共 18 项 + `server.json` + `SHA256SUMS.txt`）并打印 Windows x64 压缩包体积 -> 当 `PUBLISH_CRATES` / `PUBLISH_MCP_REGISTRY` 为 `true` 时顺带核验 `crates.io` 与 Official MCP Registry 线上版本 -> 调用 `install.ps1` 升级本机、打印 `markbrew --version` 与默认/瘦身版解压体积。
   - **断点续跑 / 复验模式**：若 tag 已推送但监听中断，或仅需复验 Release 与升级本机，改跑：

     ```powershell
     powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -VerifyOnly -UpgradeLocal
     ```
4. **收尾回写**：将本次 Release URL、CI run、各平台耗时、资产数、Windows x64 默认/瘦身版实测体积与本机升级验证结果以 `YYYY-MM-DD HH:MM` 写入 `ROADMAP.md`，并同步回写双语 README 实测体积与滚动近 5 版价值表、核对 `CHANGELOG.md` 该版本含英文 `**Summary**:`（若另有待提交的文档或工作流修订，按授权收口为一次提交）。

## 常见坑点与门禁

- **双处版本锁**：改根 `Cargo.toml` 时必须同步改 `crates/markbrew-cli/Cargo.toml` 的 `markbrew-core` 依赖 `version`（`-Bump` 已自动覆盖）。
- **许可证哈希联动**：改动根目录 `LICENSE` 时必须同步更新 `deny.toml` 中两处 `[[licenses.clarify]]` 的哈希并复验 `Security & License Audit`。
- **PowerShell 5.1 两大陷阱**：一是原生命令 stderr（如 `git push`）在 `2>&1` + `Stop` 下误报 `NativeCommandError`，已由 `Invoke-NativeCapture` 解决；二是 `Set-StrictMode -Version Latest` 下 `@($json | ConvertFrom-Json)` 对空数组 `[]` 或缺字段对象容易触发 `PropertyNotFoundStrict`（如 `v0.5.0` 打标后报 `headBranch`），已统一走 `ConvertFrom-JsonArray` 并用 `$null -ne $r.PSObject.Properties["headBranch"]` 安全判空。
- **监听断线与网络抖动**：此前 `gh run watch` 长连接在本机网络下频繁触发 GitHub API `EOF`（`v0.6.0` 连续重连 3 次仍断开，远端实际已成功）；现已彻底替换为短请求 `gh run view --json status,conclusion,jobs` 轮询（30s 间隔、状态变化/每 2 分钟打心跳、最多连续容错 12 次退避重试）。若极端网络故障仍中断，直接跑 `-VerifyOnly` 断点续跑即可。
- **macOS 构建与缓存策略**：`release.yml` 已将 `aarch64-apple-darwin` 与 `x86_64-apple-darwin` 合并为单个 Apple Silicon `macos-15` job（`Build (macos-darwin)`、`aarch64` 原生 + `x86_64` 交叉、`timeout-minutes: 60`）并移除了 tag 触发 job 中无效的 `Swatinem/rust-cache@v2`（GitHub Actions 缓存按 ref 隔离，前一个 tag 的缓存对新 tag 永远不可见，曾导致 `v0.5.0` `No cache found.` 且白传 `544 MB`）。实测 `v0.6.0` 耗时由 `v0.5.0`（`macos-15-intel`）的 **`35m 0s`** 降至 **`10m 36s`**（提速约 3.3 倍，仅请求 1 个 ARM64 runner slot 避免双倍排队）。若 `ci.yml` 的 `macos-latest` 偶发 `runner_id: 0` / `cancelled`，先用 `gh run rerun <run-id> --failed` 单跑失败项。
- **双渠道发布已开闸**：`PUBLISH_CRATES` 与 `PUBLISH_MCP_REGISTRY` 自 `v0.5.0` 起已开启（`RELEASE GATE CARD` 会实时读取仓库变量状态）；`publish-mcp-registry` 使用 `github-oidc` 与固定版本 `mcp-publisher v1.8.47` + SHA-256 校验（实测 `8--11s`）；`publish-crates` 先发 `markbrew-core` 再 `sleep 45` 发 `markbrew`（实测 `4m 10s--4m 22s`），若偶发因索引延迟导致 `markbrew` 找不到 `markbrew-core`，仅执行 `gh run rerun <run-id> --failed` 单跑失败 job（已发版本不可覆盖）。
- **纯文档提交不触发 CI**：`ci.yml` 通过 `paths-ignore` 跳过纯 `.md` / `docs/**` / `workflows/**` 改动，避免浪费三端编译分钟数。

## 回滚速查

若 `release.yml` 失败或资产异常且需撤回标签：

```powershell
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
```

若已生成公开 Release，同时在 GitHub Releases 删除或转为 Draft。

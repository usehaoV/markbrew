# markbrew 一键发布工作流

目标：把发版从多轮碎确认压缩为「**自动预检 -> 1 张放行卡 -> 1 次确认 -> 自动打标、盯发布、验资产、升级本机**」。

## 触发前提

确认待发布代码已合入 `main` 并推送，且版本号已准备就绪。需要升版本时先运行：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -Bump
```

该命令会同步修改根目录 `Cargo.toml` 的 `[workspace.package] version` 与 `crates/markbrew-cli/Cargo.toml` 的 `markbrew-core` 版本锁。之后按需执行 `cargo check --workspace` 刷新 `Cargo.lock`，在 `CHANGELOG.md` 补齐 `## [X.Y.Z]` 正文，完成双轨验证并提交推送到 `origin/main`。

## 四步闭环（单次总闸门）

1. **自动预检（只读）**：运行 `powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z`，校验双处版本号、`CHANGELOG.md`、工作区干净、本地/远端 tag 不冲突、`origin/main == HEAD` 以及 `HEAD` 的 `CI` 全绿。
2. **输出放行卡并确认（唯一人工闸门）**：直接把脚本打印的 `RELEASE GATE CARD`（版本、commit SHA、CI run、预计资产、外发开关状态、回滚命令）发给主人，一次确认是否执行打标与公开 Release。
3. **连续执行发布与验货**：获准后运行：

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -Publish -UpgradeLocal
   ```

   脚本会顺序完成：创建并推送附注标签 `vX.Y.Z` -> 查找并监听 `release.yml`（默认 `--interval 60`，遇 API 临时 `EOF` 自动重连最多 3 次）-> 打印各 job 耗时 -> 精确核验 20 项 Release 资产（6 平台默认版 / 瘦身版 / `.mcpb` 共 18 项 + `server.json` + `SHA256SUMS.txt`）-> 当 `PUBLISH_CRATES` / `PUBLISH_MCP_REGISTRY` 为 `true` 时顺带核验 `crates.io` 与 Official MCP Registry 线上版本 -> 调用 `install.ps1` 升级本机并打印 `markbrew --version`。
   - **断点续跑 / 复验模式**：若 tag 已推送但监听中断，或仅需复验 Release 与升级本机，改跑：

     ```powershell
     powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -VerifyOnly -UpgradeLocal
     ```
4. **收尾回写**：将本次 Release URL、CI run、各平台耗时、资产数与本机升级验证结果以 `YYYY-MM-DD HH:MM` 写入 `ROADMAP.md`（若另有待提交的文档或工作流修订，按授权收口为一次提交）。

## 常见坑点与门禁

- **双处版本锁**：改根 `Cargo.toml` 时必须同步改 `crates/markbrew-cli/Cargo.toml` 的 `markbrew-core` 依赖 `version`（`-Bump` 已自动覆盖）。
- **许可证哈希联动**：改动根目录 `LICENSE` 时必须同步更新 `deny.toml` 中两处 `[[licenses.clarify]]` 的哈希并复验 `Security & License Audit`。
- **PowerShell 5.1 两大陷阱**：一是原生命令 stderr（如 `git push`）在 `2>&1` + `Stop` 下误报 `NativeCommandError`，已由 `Invoke-NativeCapture` 解决；二是 `Set-StrictMode -Version Latest` 下 `@($json | ConvertFrom-Json)` 对空数组 `[]` 或缺字段对象容易触发 `PropertyNotFoundStrict`（如 `v0.5.0` 打标后报 `headBranch`），已统一走 `ConvertFrom-JsonArray` 并用 `$null -ne $r.PSObject.Properties["headBranch"]` 安全判空。
- **监听断线与网络抖动**：`gh run watch` 在长构建期间偶发 GitHub API `EOF` 或 TLS 超时，并非远端失败；脚本已改为 `--interval 60` 且断线后查 `gh run view` 最多重连 3 次。若仍中断，直接跑 `-VerifyOnly` 断点续跑即可。
- **macOS 构建与缓存策略**：`release.yml` 已将 `x86_64-apple-darwin` 与 `aarch64-apple-darwin` 合并为单个 `Build (macos-darwin)` job（`macos-15-intel`、共享 `release-macos-dual` 缓存、`timeout-minutes: 60`），消除了双 runner 排队取消；实测 `v0.4.0` 冷缓存 `41m 53s`、`v0.5.0` 热缓存 `35m 0s`（仍远高于 Linux `4--6m` 与 Windows `8m`，后续版本可继续排查），请勿随意更改 `cache_key`；若 `ci.yml` 的 `macos-latest` 返回 `runner_id: 0` / `cancelled`，先用 `gh run rerun <run-id> --failed` 单跑失败项。
- **双渠道发布已开闸**：`PUBLISH_CRATES` 与 `PUBLISH_MCP_REGISTRY` 自 `v0.5.0` 起已开启（`RELEASE GATE CARD` 会实时读取仓库变量状态）；`publish-mcp-registry` 使用 `github-oidc` 与固定版本 `mcp-publisher v1.8.47` + SHA-256 校验（实测 `11s`）；`publish-crates` 先发 `markbrew-core` 再 `sleep 45` 发 `markbrew`（实测 `4m 10s`），若偶发因索引延迟导致 `markbrew` 找不到 `markbrew-core`，仅执行 `gh run rerun <run-id> --failed` 单跑失败 job（已发版本不可覆盖）。
- **纯文档提交不触发 CI**：`ci.yml` 通过 `paths-ignore` 跳过纯 `.md` / `docs/**` / `workflows/**` 改动，避免浪费三端编译分钟数。

## 回滚速查

若 `release.yml` 失败或资产异常且需撤回标签：

```powershell
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
```

若已生成公开 Release，同时在 GitHub Releases 删除或转为 Draft。

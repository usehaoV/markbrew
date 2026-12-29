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

   脚本会顺序完成：创建并推送附注标签 `vX.Y.Z` -> 查找并监听 `release.yml` 直到结束 -> 打印各 job 耗时 -> 精确核验 20 项 Release 资产（6 平台默认版 / 瘦身版 / `.mcpb` 共 18 项 + `server.json` + `SHA256SUMS.txt`）-> 调用 `install.ps1` 升级本机并打印 `markbrew --version`。
   - **断点续跑 / 复验模式**：若 tag 已推送但监听中断，或仅需复验 Release 与升级本机，改跑：

     ```powershell
     powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version X.Y.Z -VerifyOnly -UpgradeLocal
     ```
4. **收尾回写**：将本次 Release URL、CI run、各平台耗时、资产数与本机升级验证结果以 `YYYY-MM-DD HH:MM` 写入 `ROADMAP.md`（若另有待提交的文档或工作流修订，按授权收口为一次提交）。

## 常见坑点与门禁

- **双处版本锁**：改根 `Cargo.toml` 时必须同步改 `crates/markbrew-cli/Cargo.toml` 的 `markbrew-core` 依赖 `version`（`-Bump` 已自动覆盖）。
- **许可证哈希联动**：改动根目录 `LICENSE` 时必须同步更新 `deny.toml` 中两处 `[[licenses.clarify]]` 的哈希并复验 `Security & License Audit`。
- **PowerShell 5.1 原生命令 stderr 陷阱**：`scripts/release.ps1` 通过 `Invoke-NativeCapture`（临时切 `ErrorActionPreference = "Continue"` 并仅按 `$LASTEXITCODE` 判错）统一调用 `git` / `gh`，避免 `git push` 等正常进度输出在 `2>&1` 下触发 `NativeCommandError` 中断。
- **macOS 构建与缓存策略**：`release.yml` 已将 `x86_64-apple-darwin` 与 `aarch64-apple-darwin` 合并为单个 `Build (macos-darwin)` job（`macos-15-intel`、共享 `release-macos-dual` 缓存、`timeout-minutes: 45`），消除了双 runner 排队取消；`v0.4.0` 冷缓存首次全量编译耗时 `41m 53s`（逼近 `45m` 上限），请勿随意更改 `cache_key`，下次发版观察热缓存耗时；若 `ci.yml` 的 `macos-latest` 返回 `runner_id: 0` / `cancelled`，先用 `gh run rerun <run-id> --failed` 单跑失败项。
- **外部注册表隔离**：`publish-mcp-registry` 已预置固定版本 `mcp-publisher v1.8.47` + SHA-256 校验安装，但 `PUBLISH_CRATES` 与 `PUBLISH_MCP_REGISTRY` 默认关闭；未来开启外部发布须单独确认，不得混入常规 Release 放行。
- **纯文档提交不触发 CI**：`ci.yml` 通过 `paths-ignore` 跳过纯 `.md` / `docs/**` / `workflows/**` 改动，避免浪费三端编译分钟数。

## 回滚速查

若 `release.yml` 失败或资产异常且需撤回标签：

```powershell
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
```

若已生成公开 Release，同时在 GitHub Releases 删除或转为 Draft。

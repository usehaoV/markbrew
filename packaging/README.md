# Packaging Templates

本目录存放 `markbrew` 的包管理清单模板，供 `v0.1.0` 正式发版后同步至独立的 Homebrew Tap / Scoop Bucket 仓库。

- `homebrew/markbrew.rb.template`：Homebrew Formula 模板（使用 `license :cannot_represent` 标注自定义 `MITNC-1.1` 协议）
- `scoop/markbrew.json.template`：Scoop Manifest 模板（Windows `x86_64`）

发布新版本时，从 GitHub Release 的 `SHA256SUMS.txt` 读取各平台哈希并替换模板中的 `__VERSION__` 与 `__SHA256_*__` 占位符即可。

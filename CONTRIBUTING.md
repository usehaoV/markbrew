# Contributing to markbrew

感谢你关注 `markbrew`！提交 PR 或 Issue 前请花两分钟阅读以下约定。

## 开发环境

- Rust 工具链（`edition = "2024"`，`rustc >= 1.92`）
- 保持零 Python / 零 ONNX / 零隐式联网原则；新增重体积依赖请通过 Cargo feature 设为可裁剪

## 本地验证清单

提交改动前请确保双轨验证通过：

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo test --workspace
cargo test --workspace --no-default-features
```

## 夹具与隐私红线

- 提交到 `tests/fixtures/` 的样本必须是零敏感、可公开的合成夹具。
- 单文件不超过 `512 KB`，夹具总大小不超过 `5 MiB`。
- 严禁提交真实姓名、密钥、token、私有文档或本地绝对路径。

## 架构约定

- `markbrew-core` 不得耦合 CLI 参数、目录遍历、线程池或 MCP 协议。
- 各格式 Parser 只产出 `Document IR`，禁止直接拼接最终 Markdown 后再做正则修补。
- `markbrew mcp` 运行期间，`stdout` 仅允许输出 JSON-RPC 协议帧，诊断日志一律写入 `stderr`。

## 许可证说明

本项目采用 **MIT + No Training & No Crawling License（`MITNC-1.1`）** 源码可用协议（非 OSI 开源协议），详见 [LICENSE](LICENSE)。提交贡献即表示你同意以相同协议授权你的改动。

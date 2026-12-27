# Security Policy

## 支持的版本

当前仅对主分支（`main`）及最新 `v0.1.x` 预发布／正式版本提供安全修复。

## 重点关注的安全边界

- ZIP 类办公文档（`.docx` / `.xlsx` / `.pptx`）解压炸弹与路径穿越防护
- 超大输入、超深递归与正则回溯（ReDoS）风险
- `markbrew mcp` 白名单越权（`..` 穿越、兄弟目录前缀绕过、符号链接逃逸）
- 脱敏模块（`--redact`）漏敏或异常绕过

## 漏洞反馈方式

请**不要**在公开 Issue 中直接披露未修复的安全漏洞或敏感复现样本。

请通过 GitHub Security Advisories 私密提交报告（仓库页面 **Security** -> **Report a vulnerability**），并附上：

1. 影响范围与 `markbrew --version`
2. 最小复现步骤（请使用脱敏合成样本）
3. 预期行为与实际行为

我们将在收到报告后尽快复现、评估影响并协调修复发布。

# markbrew 文档索引

本目录存放 `markbrew` 的现行架构与使用指南文档。

## 现行文档

- [架构设计文档](architecture.md) -- 一页看懂 Mermaid 架构、退出码 `0--5`、批处理、Human-View 可见性隔离、可选外部 OCR 路由、语义切块／续表对齐与父子块嵌套流程图、2-crate 分层与工程权衡
- [MCP 接入指南](guides/mcp-setup.md) -- Agent 推荐调用时序图、`RootGuard` 白名单与 `--allow-hidden-keep` 防降级锁、4 个只读工具说明（含 `chunk_parent_tokens`）与主流客户端配置模板
- [外部 OCR 配合使用指南](guides/ocr-setup.md) -- 可选 `--features ocr` 的定位与选型、智谱 `glm-4v-flash` / MinerU v4（JWT 避坑）/ 本地 `cmd` 与 Ollama 实操配置、实测延迟对比与安全护栏

## 实测基准与选型报告

- [markitdown 对比基准报告](../bench/BENCHMARK.md) -- 14 份脱敏多格式样本实测 `markbrew` 与 Python `markitdown 0.1.10` 的体积、冷启动、吞吐与峰值内存报告
- [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md) -- 基于 10 份脱敏中英文 PDF 样本对 `pdf_oxide 0.3.82` 与 `pdf-extract 0.12.1` 的保真度、速度、体积与边界实测结论

## 根目录入口

- [README.md](../README.md) / [README.en.md](../README.en.md) -- 中英双语精炼入口（核心优势、一键安装、3 条高频命令、能力总览、基准选型与退出码契约）
- [ROADMAP.md](../ROADMAP.md) -- 当前状态、待办与验证快照
- [AGENTS.md](../AGENTS.md) -- 面向开发者与 AI 协作的工程规范、产物治理与红线

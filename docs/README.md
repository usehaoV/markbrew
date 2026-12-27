# markbrew 文档索引

本目录存放 `markbrew` 的现行架构与使用指南文档。

## 现行文档

- [产品、技术与架构总设计](architecture.md) -- 从产品、架构、技术三维梳理项目定位、2-crate 分层架构、7 类格式解析、语义切块、并发批处理、`stdio` MCP Server、依赖权衡与退出码契约
- [MCP 接入指南](guides/mcp-setup.md) -- `markbrew mcp` 白名单安全前提、3 个只读工具说明与主流 MCP 客户端配置模板

## 实测基准与选型报告

- [markitdown 对比基准报告](../bench/BENCHMARK.md) -- 14 份脱敏多格式样本实测 `markbrew` 与 Python `markitdown 0.1.10` 的体积、冷启动、吞吐与峰值内存报告
- [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md) -- 基于 10 份脱敏中英文 PDF 样本对 `pdf_oxide 0.3.82` 与 `pdf-extract 0.12.1` 的保真度、速度、体积与边界实测结论

## 根目录入口

- [README.md](../README.md) / [README.en.md](../README.en.md) -- 中英双语项目定位、核心能力、基准摘要、CLI 用法与退出码说明
- [ROADMAP.md](../ROADMAP.md) -- 当前状态、待办与验证快照
- [AGENTS.md](../AGENTS.md) -- 面向开发者与 AI 协作的工程规范、产物治理与红线

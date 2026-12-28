# markbrew 文档索引

本目录存放 `markbrew` 的现行架构与使用指南文档。

## 现行文档

- [架构设计文档](architecture.md) -- 一页看懂 Mermaid 架构/退出码 `0--5`/批处理/Human-View 可见性隔离流程图、2-crate 分层、13 种离线格式、语义切块、`stdio` MCP Server 与依赖权衡
- [MCP 接入指南](guides/mcp-setup.md) -- Agent 推荐调用时序图、`RootGuard` 白名单与 `--allow-hidden-keep` 防降级锁、4 个只读工具说明与主流客户端配置模板

## 实测基准与选型报告

- [markitdown 对比基准报告](../bench/BENCHMARK.md) -- 14 份脱敏多格式样本实测 `markbrew` 与 Python `markitdown 0.1.10` 的体积、冷启动、吞吐与峰值内存报告
- [PDF 引擎选型基准报告](../bench/PDF-BENCHMARK.md) -- 基于 10 份脱敏中英文 PDF 样本对 `pdf_oxide 0.3.82` 与 `pdf-extract 0.12.1` 的保真度、速度、体积与边界实测结论

## 根目录入口

- [README.md](../README.md) / [README.en.md](../README.en.md) -- 中英双语工作流总图、13 种支持格式、最短路径速查、基准摘要与退出码契约
- [ROADMAP.md](../ROADMAP.md) -- 当前状态、待办与验证快照
- [AGENTS.md](../AGENTS.md) -- 面向开发者与 AI 协作的工程规范、产物治理与红线

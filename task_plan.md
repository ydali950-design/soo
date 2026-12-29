# soo 实施计划

## 已批准
- Rust 原生代理核心。
- 软件和新 GitHub 仓库名称均为 soo；默认创建私有仓库。
- 6.3 Astra Ultra 独立审计。

## 阶段
- [x] 参考文档和本地面板契约核验。
- [x] 确认原生 Rust 核心。
- [x] 初始化独立 Git / GitHub 工程、依赖和公共接口。
- [x] 隔离并行实现面板/持久化上报与路由模块。
- [x] 实现 Trojan TLS TCP/UDP、用户撤权、限速、诊断与运行入口。
- [x] 协议互通、故障测试及 6.3 Astra Ultra 审计修复。
- [x] CI、部署说明、发布构建并同步 GitHub。

## Next Step
首版交付完成。GitHub 双平台 CI 成功，安装部署需要提供目标节点的配置与证书；本次未访问生产接口，未部署生产节点。

## 验收边界
首版先实现现有面板明确支持的 Trojan + TLS。gRPC/XTLS、其他入站协议、ACME、geo 数据和外部代理出站不得标记为已实现。
本地测试使用合成用户和临时证书，不读取生产凭据。实际节点端口由显式监听配置指定。

## 并行任务（基准 a06f568cb084c826c367448e3407d0108ab50f17）
- acceptance：分支 codex/20261230-010001/acceptance；独立 worktree；只改 tests/acceptance.rs、tests/server.rs，验证 cargo test --locked --test acceptance --test server。依赖已集成 runtime。
- docs：分支 codex/20261230-010001/docs；独立 worktree；只改 README.md、examples/、deploy/、.github/workflows/、.dockerignore、Dockerfile；核对配置与 CLI，编写构建和运维文档。依赖已集成 runtime。
- 主任务拥有 src/、Cargo.toml、Cargo.lock、计划文件和集成。6.3 Astra Ultra 只读审计。

## 已解决的验证错误
- reqwest no-provider 配置缺少进程 TLS provider：已在 PanelClient 创建客户端前安装库默认 provider，13 项面板测试重跑通过。
- Python 默认 GBK 读取中文计划失败：统一显式 UTF-8，未覆盖原文件。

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
隔离验收及双平台构建完成。生产面板、公网同条件对照和长时间容量测试仍单列为未执行范围，详见 docs/PROTOCOL_ACCEPTANCE.md。

## 新增：协议补齐与实际验收
- [x] 从实际配置/面板源码核对协议、用户字段、中转和限制语义。
- [x] 定义协议与共享转发层接口；建立独立 Worktree。
- [x] 实现 VMess、SSR、PROXY protocol、跨节点限制并集成。
- [x] 6.3 Astra Ultra 交叉审计并修正。
- [x] 隔离环境实际客户端 TCP/UDP、面板 HTTP 计费增量、短样本吞吐与并发、限额与恢复验收。
- [x] 四种配置各 30 秒、8 并发持续负载及计费验收。
- [x] 更新部署文档和验收证据；构建并同步 GitHub。
- 主任务维护共享模型、依赖锁、服务整合和远程环境；VMess、SSR 独立实现。审计只读。
- 不覆盖测试机已有 soga，不修改现有客户端系统代理或 TUN；独立配置、端口、节点身份和账本，避免重复计费。
- 本轮用户已明确要求补齐功能及真实验收，取代上一轮仅观察的任务范围。

## 新增：soga 测试机运行对照
- [x] 连接测试机并确认实例、版本和启动方式。
- [x] 读取经脱敏的有效配置结构、监听和运行日志摘要。
- [x] 对照 soo，记录有证据的兼容性差异和后续验收项。
- 范围：只读检查，不安装、重启、停止服务，不修改防火墙或配置，不主动发起计费上报。
- 主任务独占远程操作与计划文件；并行子任务只读核验本地 soo 能力。
- 凭据、真实入口、节点标识及原始日志不进入仓库。

## 验收边界
首版已扩展到已核验的 Trojan + TLS、VMess AEAD TCP 和 SSR 多用户组合。gRPC/XTLS/WebSocket、其他协议组合、ACME、geo 数据和外部代理出站不得标记为已实现。
本地测试使用合成用户和临时证书，不读取生产凭据。实际节点端口由显式监听配置指定。

## 并行任务（基准 a06f568cb084c826c367448e3407d0108ab50f17）
- acceptance：分支 codex/20261230-010001/acceptance；独立 worktree；只改 tests/acceptance.rs、tests/server.rs，验证 cargo test --locked --test acceptance --test server。依赖已集成 runtime。
- docs：分支 codex/20261230-010001/docs；独立 worktree；只改 README.md、examples/、deploy/、.github/workflows/、.dockerignore、Dockerfile；核对配置与 CLI，编写构建和运维文档。依赖已集成 runtime。
- 主任务拥有 src/、Cargo.toml、Cargo.lock、计划文件和集成。6.3 Astra Ultra 只读审计。

## 已解决的验证错误
- reqwest no-provider 配置缺少进程 TLS provider：已在 PanelClient 创建客户端前安装库默认 provider，13 项面板测试重跑通过。
- Python 默认 GBK 读取中文计划失败：统一显式 UTF-8，未覆盖原文件。

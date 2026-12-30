# soo

- 软件、二进制和仓库统一命名 soo。Rust 原生代理核心；TLS 与加密使用成熟库。
- 当前仅交付 Linux 程序包；CI、打包和部署验收以 Linux 为目标，Windows 暂不构建或交付。
- 用户要求相对 soga 达到 2 倍性能和速度。Linux VMess/SSR 上传、下载分别以同条件有效吞吐至少达到 soga 的 2.0 倍为速度目标；不得用四项平均或单项改善代替全部达标。CPU、内存、延迟分别报告；“性能 2 倍”的具体指标待确认，当前数据及验收定义见 docs/PERFORMANCE_2X_TARGET.md。
- 修改代码先读取接口和测试。不猜现有面板字段、路径、格式或别名。首版只宣称已实现并验收的协议组合。
- 不写入真实域名、IP、密码、面板 key、证书、日志正文或第三方受限文档。
- 不修改或访问生产面板/节点，不操作现有客户端的网络、服务和进程。
- 同一轮并行开发必须独立 worktree 和分支；主任务统一维护公共接口、Cargo.toml、Cargo.lock 与集成。
- 使用 karpathy-guidelines、planning-with-files；架构问题依照 grilling，已批准 Rust 原生核心无需再次确认。
- 验证 cargo fmt --check、cargo clippy --all-targets -- -D warnings、cargo test --locked、cargo build --release --locked。
- 错误日志只输出固定错误类别及操作信息，不输出完整 URL、响应正文、凭据和包含这些内容的错误链。
- 流量上报非幂等；发送结果未知时必须保留待核对，不自动重放。

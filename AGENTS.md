# soo

- 软件、二进制和仓库统一命名 soo。Rust 原生代理核心；TLS 与加密使用成熟库。
- 当前仅交付 Linux 程序包；CI、打包和部署验收以 Linux 为目标，Windows 暂不构建或交付。
- 用户已确认“性能 2 倍”为同等实际吞吐下服务端 CPU 秒/GiB 不高于 soga 的 50%，并要求吞吐实测提升。Linux VMess/SSR 上传、下载分别验收，继续保留吞吐达到 soga 2.0 倍的速度优化目标；不得用四项平均或 CPU 降低代替吞吐达标。内存、延迟分别报告，详见 docs/PERFORMANCE_2X_TARGET.md。
- 用户允许用 Rust 完成所需重构；性能优化继续在 Rust 产品代码中实施，成熟 TLS、加密和数据库依赖沿用，不能以改写语言代替实测收益。
- 本轮用户指定全部运行测试在现有Linux测试机完成；本机/CI只做静态检查、编译和打包，不执行功能测试。单核同机结果注明测量拓扑，不再把增加机器或CPU隔离作为本轮启动前提。
- 修改代码先读取接口和测试。不猜现有面板字段、路径、格式或别名。首版只宣称已实现并验收的协议组合。
- 不写入真实域名、IP、密码、面板 key、证书、日志正文或第三方受限文档。
- 不修改或访问生产面板/节点，不操作现有客户端的网络、服务和进程。
- 同一轮并行开发必须独立 worktree 和分支；主任务统一维护公共接口、Cargo.toml、Cargo.lock 与集成。
- 使用 karpathy-guidelines、planning-with-files；架构问题依照 grilling，已批准 Rust 原生核心无需再次确认。
- 验证 cargo fmt --check、cargo clippy --all-targets -- -D warnings、cargo test --locked、cargo build --release --locked。
- 错误日志只输出固定错误类别及操作信息，不输出完整 URL、响应正文、凭据和包含这些内容的错误链。
- 流量上报非幂等；发送结果未知时必须保留待核对，不自动重放。

# Redis 故障降级验收

用户要求 Redis 失效不能影响代理连接。实现已改为本机限制始终生效，Redis 可用时叠加跨节点限制。

## 行为

- Redis 不可达、无响应、租约失效或元数据异常时，不以 Redis 故障为由关闭代理会话；本机合法新连接可以准入。
- 本机来源 IP 数、用户连接数、用户/节点上下行总限速继续生效；计费仍按实际成功传输字节处理，不依赖 Redis。
- 采用一个共享连接、后台退避探测、有界控制队列和稳定会话身份恢复；恢复登记不重复计数、不补扣故障期间的共享速率。
- 既有会话恢复登记后纳入共享计数；健康状态下 Redis 明确返回超限时仍拒绝新准入。
- 协议握手和 Redis 准入使用独立期限；代理结束立即归还本机名额，由后台释放远端租约。
- 只记录固定 `distributed_degraded`、`distributed_recovered` 事件与错误类别，不输出 Redis 地址、密码、用户身份或来源 IP。

## 实际验证进度

| 项目 | 结果 |
| --- | --- |
| Windows 全部默认测试 | 126 通过，0 失败；外部验收用例另行显式运行 |
| 格式与全部 target Clippy | 通过 |
| 独立 Mihomo + 正式 daemon，Redis 无响应 | VMess AES、VMess ChaCha、SSR 指定多用户组合、Trojan TLS 的 TCP/UDP 全部通过 |
| 上述四组合 HTTP 计费和账本 | 每组合上下行各 8,389,850 字节与模拟面板实际 POST 一致；停机账本无待发送及隔离记录 |
| Redis 已建 TCP 保持打开但不再响应 | 旧代理流超时后继续、新连接可用、恢复租约及精确计量通过 |
| 正式服务跨节点和节点带宽限制 | 真实负载与计量通过 |
| 真实 Redis 协调器 16 项 | 第一轮 13 通过；3 项时序/辅助连接问题正在串行复核 |
| 正式服务故障恢复与三节点连接上限 | 通过；含上述已建连接无响应及真实带宽测试，4 项串行共 211.82 秒 |
| Linux/Windows CI 与交付构建 | 待本轮最终提交验证 |

默认故障回归覆盖：Redis 黑洞期限长于握手期限，现有与新 TCP/UDP、计量、本机速率、连接名额及时回收、总连接预算及可信 PROXY 来源 IP 限制。

实际 Redis 使用独立、可丢弃的 Redis 7.0.15，只监听回环并经临时 SSH 转发。故障转发器只作用测试私有 TCP 路径，不修改原节点 Redis、不暂停共享实例、不清空其他命名空间。原 soga 实例未停止或替换。

## 审计与边界

6.3 Astra Ultra 完成三轮只读审计，前两轮发现的健康续租误放行、旧连接代次发布、恢复饥饿、队列积压、空闲不探测、队列满立即旁路及批次期限传播问题均已修正；第三轮未发现新增高、中风险问题。审计不代替实际测试。

首次准入或速率请求发现黑洞前，仍可能等待至配置的 Redis 请求期限；确认失联后直接使用本机限制。Redis 失联期间无法保证跨节点总额度。远端释放未确认或控制队列满时，关闭会话不再续租，残余名额按租约 TTL 收敛；恢复后明确满额仍可能暂时拒绝新连接。不会擅自清库或跳过本机授权。

## 复验命令

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
# SOO_TEST_REDIS_URL 只能指向独立、可丢弃的 Redis。
cargo test --locked --test distributed_redis -- --ignored --test-threads=1
cargo test --locked --test server -- --ignored --test-threads=1
# SOO_TEST_MIHOMO 指向独立客户端可执行文件。
cargo test --release --locked --test runtime_mihomo independent_runtime_redis_blackhole_preserves_all_protocols_and_billing -- --ignored --exact --nocapture
cargo build --release --locked
```

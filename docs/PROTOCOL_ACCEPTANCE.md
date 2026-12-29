# 原生协议、计费与性能验收

本轮覆盖正式 `daemon::run`、独立 Mihomo 客户端、真实 TCP/UDP 套接字与模拟 SSPanel HTTP 接口。使用合成用户、回环地址和独立 SQLite 账本，没有向生产面板发送流量，没有替换测试机已有的 soga 服务。

## 协议及计费

| 配置 | 实际 TCP | 实际 UDP | 面板累计与有效载荷一致 | 停机账本清空、重启不重复上报 |
| --- | --- | --- | --- | --- |
| VMess AEAD / AES-128-GCM / TCP / alterId=0 | 通过 | 通过 | 通过 | 通过 |
| VMess AEAD / ChaCha20-Poly1305 / TCP / alterId=0 | 通过 | 通过 | 通过 | 通过 |
| SSR chacha20-ietf / auth_aes128_sha1 / tls1.2_ticket_auth 多用户 | 通过 | 通过 | 通过 | 通过 |
| Trojan / TLS | 通过 | 通过 | 通过 | 通过 |

短样本测试中，每组合完成单连接 8 MiB、8 并发各 8 MiB 的双向 echo，加三份 UDP 有效载荷 1242 字节。每组合上行与下行各 **75,498,714 字节**；模拟面板实际收到的 POST 增量逐字节一致。SSR 计费身份为合成普通用户 `7`，没有记到承载账号 `900001`。停机期间上报、获 ACK 后退出，`pending=0`、`quarantined=0`；同一账本重新启动没有重复发送已确认批次。

这验证成功链路中的实际计量、HTTP 上报和落库行为。旧面板接口非幂等，仍不能承诺生产端到端精确一次计费；结果未知的批次隔离、异常退出内存计量窗口等边界见 [README](../README.md#流量账本和停机)。

## 中转和跨节点限制

以下 Redis 故障结论记录此前 fail-closed 版本。用户已要求 Redis 故障不影响代理，当前已改为本机限制降级与后台恢复；新的结果见 [Redis 降级验收](REDIS_FALLBACK_ACCEPTANCE.md)，旧断连测试不能作为新行为通过的证据。

- PROXY TCP v1/v2：真实服务握手与有效载荷通过，内存在线列表使用声明来源 IP；非可信传输对端拒绝由独立单元测试覆盖，未核验面板实际接收的在线 IP HTTP 报文。
- PROXY SSR UDP v2 DGRAM：独立客户端经过临时双套接字中转，三包完整往返，回包送往真实中转对端；上行、下行各计 1242 字节，84 字节 PROXY 头不入账。该正向用例在 `required` 且可信来源包含回环地址条件下通过。
- Redis：12 项实际协调器测试通过，覆盖并发准入、跨实例 IP/连接数限制、共享速率、最严格活跃速率、租约续期、过期与所有权、失联、重连额度、部分元数据缺失和库内请求期限。
- 正式服务配合真实 Redis 的两项测试通过：用户跨节点总限速和单节点限速同时作用于真实负载，计量一致；仅中断测试连接后，空闲和下载会话均关闭，新准入失败，不创建上游连接。
- Redis 测试使用 Debian 上解包的 Redis 7.0.15，只监听回环并经临时 SSH 转发访问。测试 Redis 与转发已关闭；原有两个 soga 实例 PID、启动时间和 active 状态未变。

Redis 应使用专用实例和 `maxmemory-policy noeviction`。部分租约元数据缺失或计数不一致时的当前策略为本机降级；全部键同时丢失无法与新用户区分，不能宣称可抵御整个 Redis 状态丢失。跨节点限制只在相同命名空间的 soo 实例间共享，失联期间只保证本机限制。

## 性能口径

平台为 Windows x86_64，Intel Core i5-12600K（10 核/16 线程），Rust 1.96.0 release。独立客户端、服务端和 echo 目标均在同一机器。短样本在进程及 SOCKS 连接建立后计时，核对完整数据，上下行有效载荷相加计算 Mbps。

短样本只能作为本机回环基线，受调度、缓存和同机客户端开销影响；不等于单向公网下载速度、长期稳定性或部署容量。

随后在 `cb30456b0cefb0cd30aecf6ef66ac82463d21ef6` 上执行每组合 30 秒、8 worker 持续负载。每连接严格校验 8 MiB 双向有效载荷后重建连接；计时包含连接轮换和到达 30 秒时在途传输的收尾。结果如下，吞吐是上下行相加的本机回环 Mbps：

| 配置 | 实际秒数 | 完整连接数 | 双向合计 Mbps | 上行/下行各计费字节（含负载后 UDP） |
| --- | ---: | ---: | ---: | ---: |
| VMess AES-128-GCM | 30.104 | 958 | 4271.15 | 8,036,287,706 |
| VMess ChaCha20-Poly1305 | 30.227 | 772 | 3427.94 | 6,476,006,618 |
| SSR 指定多用户组合 | 30.293 | 434 | 1922.93 | 3,640,657,114 |
| Trojan TLS | 30.111 | 1093 | 4871.98 | 9,168,749,786 |

每组在停机前实际收到 **6 次非零周期上报**，另有 1 次停机尾量上报；两向总量均精确等于完整连接数 × 8 MiB + UDP 1242 字节。测试自动要求停机前至少两次非零上报，因此仅停机时一次上报不能通过。停机账本均为空，同账本重启无重复上报；负载结束后 UDP 再验通过。

5 秒上报间隔只用于模拟面板测试，不是生产配置建议。正式面板统计口径仍应参照 README。四组只是各 30 秒的有限负载验收，没有小时级压力测试、CPU/内存容量测量或公网 A/B 结论。

## 独立客户端版本

客户端为本地已有 Mihomo 修复提交 `ca6e5aaabafba3bd5fe40d9bec90dd244695bbe5` 的干净源码构建，Go 1.27.5、`with_gvisor`、Windows amd64。二进制 SHA-256：

```text
11f9840f88395b187a1a42c44d5c5417402787677843ddc9fa18e430671362a3
```

原 Mihomo v1.19.34 的 SSR ticket-auth 并发握手写入可触发间歇错误。以上提交串行化客户端握手写入；soo 没有通过放宽认证或完整性校验绕过问题。修复客户端连续 10 轮 SSR TCP/UDP 互通通过，客户端四项相关握手回归各重复 10 次通过。该事实不等于所有历史 SSR 客户端均已兼容。

## 审计及修复

6.3 Astra Ultra 复核了运行层、协议与分布式限制，最终只读复核无新增高、中优先级阻断；执行测试由主任务负责。审计发现并修复：

- 缓冲写入尚未成功 flush 时过早计费；取消时未发出的 UDP 响应被 shutdown 带出。
- UDP 清理分支取消部分读取、繁忙关联阻碍空闲目标回收，以及旧用户快照被响应器长期持有。
- Redis 准入尚未成功就报告在线来源；活跃会话未及时响应租约取消。
- Redis 驱动默认 500ms 期限覆盖配置、最后会话释放重置速率额度、部分租约键缺失放宽限制。
- 面板格式错误与明确不支持协议未区分；VMess 文本 IP 绕过 IP 路由语义、帧长度上限未完整约束。

## 复验

默认检查：

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked
```

Windows 独立客户端验收，路径须指向已准备的客户端：

```powershell
$env:SOO_TEST_MIHOMO = '<独立客户端绝对路径>'
$env:SOO_TEST_RUNTIME_REPORT = '<短样本结果 JSON 绝对路径>'
$env:SOO_TEST_RUNTIME_PROXY_REPORT = '<PROXY UDP 结果 JSON 绝对路径>'
$env:SOO_TEST_SUSTAINED_DIR = '<持续负载日志目录绝对路径>'
cargo test --release --locked --test runtime_mihomo -- --ignored --test-threads=1 --nocapture
```

真实 Redis 验收仅对可丢弃、独立的测试实例执行：

```sh
export SOO_TEST_REDIS_URL=redis://127.0.0.1:6389/
cargo test --locked --test distributed_redis -- --ignored --test-threads=1
cargo test --locked --test server -- --ignored --test-threads=1
```

Linux CI 已配置上述 Redis 验收；外部 Mihomo 测试须显式提供程序，默认测试和 CI 不会自动执行。脱敏本地报告与日志保存在被 Git 忽略的 `.local/acceptance-final/`。

本地最终默认测试 117 项通过，格式检查、Clippy（全部 target、警告视为错误）和 release 构建通过，两个新协议示例均输出 `configuration_valid`。三个外部客户端正式运行层用例另行串行执行，全部通过（142.54 秒），包含短样本、可信 PROXY UDP、四组合持续负载。6.3 Astra Ultra 又复算了首轮负载的实际 POST、ACK 时间与吞吐，之后增加停机前非零上报断言并完整复跑通过。

[GitHub CI #52599637463](https://github.com/ydali950-design/soo/actions/runs/52599637463) 在 `9efe32ed7b6fc059aba76941a37dd30612553bc9` 上成功：Linux/Windows 各 117 项默认测试、格式、Clippy 和 release 构建通过；Linux 另有 12 项真实 Redis 协调器和 2 项服务测试通过。两平台二进制已下载，Windows CI 产物的版本及 VMess/SSR 配置检查再次通过。

此后仅加强手动验收用例断言、更新文档及补充产物文档/许可证清单，产品 `src/`、`Cargo.toml`、`Cargo.lock` 与 CI 提交一致；手动用例、Clippy、格式和新增清单检查已在本地完成，不重复构建相同产品代码。交付包保留 CI 二进制并附上本轮文档、协议许可和来源清单。

## 尚未完成的环境验收

- 生产 SSPanel 的真实用户计费、公开网络链路与现有 soga 同条件 A/B。
- 长时间负载、目标 Linux 部署机器的 CPU/内存/容量测量及 Linux 外部客户端互通。
- 未列出的 VMess 传输、SSR 算法组合和其他客户端版本。

以上边界不通过单元测试或本机回环数据替代。

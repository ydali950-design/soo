# soga 实机运行对照

## 检查范围与结论

用户授权的测试机；观察结束时间为 2026-12-29 18:11:53 UTC。只读检查 systemd、进程参数、配置、监听端口、文件描述符和已有日志，未修改远程文件，未重启服务，未主动向面板发起请求，未部署 soo。

本报告用实例 A/B 代替真实节点标识，不记录服务器地址、面板入口、密钥、账号或配置正文。soo 对照基准为 `8b0e8c529c6d3bbb1ee8c7437d7e621fef6e3b5d`。

两个 soga 实例已运行；一个是 VMess，另一个是 SSR。soo 0.1.0 仅支持 Trojan over TLS，当前不能直接替换它们。本次完成部署和日志观察，尚未完成实际代理请求、计费正确性、限速或故障恢复验收。

## 已确认的运行事实

| 项目 | 实例 A | 实例 B |
| --- | --- | --- |
| 程序版本 | soga v3.2.0 | soga v3.2.0 |
| 配置中的 `type` | `sspanel-uim` | `sspanel-uim` |
| 配置中的 `api` | `webapi` | `webapi` |
| 配置中的 `server_type` | `v2ray` | `ssr` |
| 启动日志协议标签 | `vmess` | `ssr` |
| `vless` | `false` | 配置未出现该字段 |
| 服务状态 | `active/running` | `active/running` |
| systemd 自动重启计数 | `0` | `0` |
| 监听 | IPv4/IPv6 TCP | IPv4/IPv6 TCP、UDP |
| 日志中的用户总数 | `2` | `1` |
| 观察到的上报结果 | 多次 `push success` | 多次 `push success` |
| 日志中的 `alive user` | `0` | `0` |
| `check_interval` | `60` | `60` |
| `proxy_protocol` | `true` | `true` |
| `tunnel_proxy_protocol` | `true` | `true` |
| `redis_enable` | `true` | `true` |
| `conn_limit_expiry` | `30` | `30` |
| `forbidden_bit_torrent` | `true` | `true` |
| `log_level` | `info` | `info` |
| 路由、DNS 规则、黑名单、白名单文件 | 均为空 | 均为空 |

- 系统为 Debian 12、Linux 6.1、x86_64。未安装 Docker 或 Podman。
- 两个 systemd 模板实例共用同一可执行文件，分别以 `-c`、`-b`、`-w`、`-r`、`-d` 加载自己的主配置、黑名单、白名单、路由和 DNS 文件。默认非模板服务处于 inactive。
- 两实例对接同一面板 URL、不同节点 ID，使用同一个 Redis 地址；地址和 ID 不记录在本报告中。
- systemd 配置为 root 运行、`Restart=on-failure`、`RestartSec=5`、`LimitNOFILE=999999`。
- 结束检查时 PID 与首次检查一致，自动重启计数仍为 0。该事实只覆盖本次观察窗口。
- 用户同步和上报日志大约间隔一分钟；采样间隔约 50–70 秒。仅凭这些时间点不能确认内部调度算法。
- 两个进程声明相同的按日期命名日志路径，检查时均打开该文件；未检查实际文件写入行为。按实例排查时应使用对应 systemd unit 的 journal。
- 两实例均配置 `submit_alive_ip_min_traffic=30`。尚未验证该配置与 `alive user` 计数的关系，不把日志计数当作实际活跃连接数。

## 已发现的问题

两个实例启动日志均出现：

```text
redis_enable and related keys are deprecated, converted to redis_ip_limit_*
redis ip limit connect failed: redis timeout: deadline has elapsed, pause ip limit
```

这证明当前版本仍兼容旧 Redis 配置，并且发生过 Redis 连接超时、暂停 IP 限制。观察窗口未看到恢复事件；未发起 Redis 主动连接或实际用户限额测试，因此不能把这个环境标记为跨节点 IP 限制验收通过，也不能断言 Redis 具体哪一层故障。

两个主配置文件权限均为 `0644`，且包含已设置的面板和 Redis 凭据。这意味着拥有文件路径读取权限的本地其他用户能够读取配置。检查仅记录此事实，没有改权限或复制凭据。

## 对 soo 的直接影响

| 项目 | soo 当前行为 | 后续工作 |
| --- | --- | --- |
| VMess、SSR 入站 | 未实现，仅 Trojan TLS | 按实际面板和客户端配置核验协议组合后实现；密码学使用成熟库 |
| 多实例运行 | 可用独立进程、配置、端口与账本分别运行；尚无多实例管理命令 | 增加 systemd 模板与实例管理，保证状态隔离 |
| PROXY protocol | 当前未实现 | 先确认中转实际发送的版本和是否强制要求，再实现并做互通验收 |
| Redis 跨节点 IP 限制 | 当前仅进程内来源 IP 限额 | 核实面板和节点契约，明确断 Redis 后行为，补跨实例验收 |
| 同步与流量上报 | 默认 60 秒，流量先入 SQLite；结果未知隔离 | 保持现有账本语义，与真实计费记录核对，不照搬只有成功日志的结论 |
| 日志 | JSON 固定事件；CLI 固定 INFO，逐连接 `session_closed` 为 DEBUG | 增加可配置诊断级别与实例标识，继续脱敏 |
| 热更新和路由 | 本地路由/TLS 文件周期检查；不支持远程路由源、geo 数据、代理型出站 | 本机规则文件为空，不能据此验证这些功能；另建明确测试用例 |

soo 代码依据：`src/config.rs`、`src/main.rs`、`src/daemon.rs`、`src/panel.rs`、`src/users.rs`、`src/server.rs`、`src/routing.rs`、`deploy/soo.service`。本轮只读核对代码，没有重新运行 Rust 测试，也没有修改运行代码。

## 仍需取证和验收

1. VMess 的完整传输层、TLS、认证模式及 SSR 的实际协议/混淆/密码套件；需要来自有效节点配置和测试客户端，不能从 TCP 监听或 `server_type` 推断。
2. 实际客户端 TCP/UDP 请求、IPv4/IPv6、长连接、吞吐、并发、用户撤权和计费增量。当前只有 `alive user: 0` 等日志，没有实际请求验证，不能宣称代理端到端已通过。
3. 面板不可达、Redis 不可达、配置错误、进程正常停止/异常退出后的行为。当前只观察到自然发生的 Redis 告警，未注入故障。
4. 比较 soo 和 soga 时使用独立节点身份、独立端口、独立账本；不要让两个实现同时为同一节点提交流量。

建议顺序：补齐已实际使用的协议与传输组合 → 多实例与中转来源地址处理 → 计费、限制和故障恢复对照。上述为后续开发/验收清单，不表示这些能力已经实现。

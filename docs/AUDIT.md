# soo 0.1.0 实现与审计记录

## PROXY来源名单可选

用户明确要求接收PROXY头不必匹配中转IP。`e23db39`移除来源列表必填要求，并让TCP optional、TCP required和SSR UDP共用空列表允许逻辑；非空列表仍限制。默认关闭、头部校验、用户认证、握手期限与计费身份保留。6.3 Astra Ultra只读复核产品及新增服务测试，未发现高、中风险阻断；文档中无头UDP的描述已明确只适用于optional。

本地fmt、Clippy、150项默认测试、release及独立客户端混用验收通过；测试由主任务执行。完整结果与CI状态见 [可选PROXY验收](PROXY_OPTIONAL_ACCEPTANCE.md#本轮来源白名单可选)。

| 子任务 | 分支 | 原提交 | 主仓集成 |
| --- | --- | --- | --- |
| proxy_source_tests | codex/20261230-160450/proxy_source_tests | f70d74cf799e4e18dc5dd9ef10e1dcbc8e49ac45 | a9cd1fb7d4ae9e24c4cae188c6d95a6f47c10b5f |

该实施Worktree在完整本地验证通过、状态干净且git cherry确认已集成后非强制清理；保留原分支和提交，无遗留实施Worktree。

## 非强制 PROXY 接收

用户要求兼容“允许直连，同时接收 PROXY”。产品及测试提交 `6684f65c1f73b4b204f4b86ff8f470a6e24106f9` 新增显式 `optional`，保留 `disabled` 默认和 `required` 行为。6.3 Astra Ultra 的设计、初审和最终代码复核完成；最终未发现高、中风险阻断。真实测试修正零容量读等待，初审建议的测试任务取消和异常观察已落实。

主任务执行144项默认测试、格式、Clippy和release构建均通过；独立Mihomo四协议直连/v1/v2混用、SSR逐包direct/v2/direct及实际HTTP计费通过。完整边界、配置、命令见 [可选 PROXY 模式验收](PROXY_OPTIONAL_ACCEPTANCE.md)。

| 子任务 | 分支 | 原提交 | 主仓集成 |
| --- | --- | --- | --- |
| proxy_optional | codex/20261230-150923/proxy_optional | ffdeee0c6b5a54332a04efed93299d9b820b78f4 | 9f89c1b |
| proxy_runtime_tests | codex/20261230-150923/proxy_runtime_tests | c03a61510e883c3e92b323b9696d1e5319be7653 | 6684f65 |

两个实施 Worktree 已在完整本地验证通过、状态干净且 `git cherry` 确认补丁全部集成后非强制清理；分支与原提交保留，无遗留实施 Worktree。

## Redis 可用性策略更新

用户要求 Redis 失效不影响代理。本轮修改为持续本机限制、Redis 故障降级、已有会话后台恢复；以下旧故障测试结论仅为历史。6.3 Astra Ultra 已完成三轮代码审计并确认前两轮阻断已修正，第三轮未发现新增高、中风险问题。实际执行结果与剩余边界见 [Redis 降级验收](REDIS_FALLBACK_ACCEPTANCE.md)。

## 本轮协议扩展与真实验收

当前支持与验收以 [协议验收记录](PROTOCOL_ACCEPTANCE.md) 为准。以下较早的 74 项测试和 Trojan 单协议记录保留为历史，不代表本轮的完整范围。

已集成 VMess、SSR、PROXY protocol 和 Redis 跨节点限制。6.3 Astra Ultra 最终复核覆盖 `95d585b` 及随后提交为 `f3d9841` 的运行层修复，没有新增高、中优先级阻断；模型负责只读审计，主任务负责执行测试。默认测试已扩展为 117 项通过；四种协议组合的正式运行层通信、成功链路逐字节计费、重启不重报和真实 Redis 故障验收均已单独执行。

PROXY UDP 和持续负载属于此后补充的测试，未改动上述被审计的产品实现。生产节点部署、公开网络 A/B 和长期容量验收仍有明确边界，不能用本机回环结果替代。

本轮双平台 [CI #52599637463](https://github.com/ydali950-design/soo/actions/runs/52599637463) 已成功，Linux/Windows 各 117 项默认测试通过，Linux 另执行真实 Redis 12+2 项测试。`cb30456` 加强停机前周期计费断言后，三个手动运行层用例串行复跑全部通过；产品源码与 CI 提交一致。

## 初版 Trojan 历史记录

本次独立复核模型：6.3 Astra，Ultra 思考。主任务完成实现和验证。未访问或修改生产面板。

## 已修复的审计问题

| 问题 | 修复 | 验证 |
| --- | --- | --- |
| 停机过早释放账本锁 | 保持同一 Journal 到最终检查点和发送结束 | 账本锁回归及最终 ACK 前跨进程独占验证 |
| 发送结果不明时重复扣费 | sending 持久化；失败/超时/崩溃转 quarantined，禁止自动重放 | 进程异常退出、状态转换与未知响应测试 |
| 错误数据库被修改/误认 | 拒绝 WAL、无关 schema 和缺表账本；不切换模式或自动补表 | WAL 保留、普通表、仅视图、缺表回归 |
| reqwest 未初始化 TLS 提供器 | 在建立 HTTP 客户端前安装 aws-lc-rs 提供器 | 独立面板测试进程 |
| 同步与过期撤权竞态 | 共享同步状态锁；独立过期任务；明确空/null 快照立即撤权 | 用户代际、空快照回归；TTL 进程验收 |
| run 被取消后仍监听 | CancellationToken drop guard；正常停机取消并等待任务 | 丢弃 run 后在同一进程内验证监听端口可重新绑定 |
| 未变化重载重置轮询 | 比较文件内容摘要，仅解析成功后替换；失败保留旧对象 | 实际重载验收 |
| UDP 接收任务退出后继续发送 | 接收失败信号取消整个关联，包括 DNS 和限速等待 | 接收异常路径静态复核；UDP 互通及限额回归 |
| UDP 套接字持续积累及释放竞态 | 每关联/全局上限；60 秒空闲回收，等待接收任务结束再申请许可 | 上限和释放验收 |
| 低速 UDP 大包长时间占用限速锁 | 以相同小块等待配额，最终完整发送数据报；等待时维护活跃状态 | 限速回归 |
| 慢流量上报牵连在线 IP | 在线 IP 独立 30 秒上报；流量默认保留 60 秒统计口径 | 代码核对独立周期；流量空批次行为由模拟面板验证 |
| 初次同步或停机长期等待 | 首轮请求可取消；停机发送有 20 秒网络总期限；未发批次保留 | 生命周期验收 |

## 已执行互通

Windows 本机 Mihomo Meta v1.19.34 与 soo 原生 TLS 入站互通，HTTP TCP 和 SOCKS5 UDP 通过。使用隔离临时目录、回环监听、固定临时证书指纹和 `skip-cert-verify: false`，没有启用 TUN 或修改系统代理。命令：

```powershell
$env:SOO_TEST_MIHOMO = '<本机 mihomo 可执行文件绝对路径>'
cargo test --locked --test mihomo -- --ignored
```

默认测试将该外部程序用例标记为忽略；本次已另外显式执行通过。

## 交付边界

- 支持 Trojan + TLS TCP/UDP，未承诺兼容全部 soga 功能。
- 采用已核验的本地 SSPanel 契约与模拟面板测试；未在真实生产节点上线，未完成生产负载测试。
- 流量增量在检查点前仍在内存。异常退出会丢失未落库部分，慢上报可能延长这一窗口；不能宣称零丢失。
- 面板旧接口逐行更新、无批次去重，也可能跳过已删除用户。ACK 只表示旧接口返回成功；不能宣称端到端精确一次计费。
- quarantined 数据保留供人工核对，不擅自重放或删除；需监控磁盘空间。
- 20 秒停机期限约束网络等待，无法让操作系统磁盘 I/O 在故障时保证即时完成。

## 最后定点复核

6.3 Astra Ultra 对 `ebf2b0a` 定点复核通过，前两轮必修项闭合，无新增交付阻断。此后集成的改动为文档和测试，核心运行代码未变化。

独立 worktree 提交均由主任务审查并 cherry-pick 集成：
- 面板/账本：`25947d2c405bcf9b8b194545294708950621e5e3`
- 路由：`322dadbfb78b6b6a0e00f4ba043b55325d498874`
- 文档/CI：`7dbc4e726ba4fd7315ff04df16bcca5237abd30e`
- 进程/UDP 验收：`285dfce6ea0955877578591309854b7a1269432c`

本地 Windows release 构建及 `soo --version`、`soo --help` 已通过。systemd 实机服务启动和生产面板/负载尚未执行。

本地最终验证：`cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`（74 项通过；外部客户端用例默认忽略但已另行通过）、`cargo build --release --locked` 均成功。

## 并行集成与清理

| 任务 | 分支 | 提交 | 集成与验收 |
| --- | --- | --- | --- |
| panel | codex/20261230-003739/panel | 25947d2c405bcf9b8b194545294708950621e5e3 | 已集成；面板/账本测试通过 |
| routing | codex/20261230-003739/routing | 322dadbfb78b6b6a0e00f4ba043b55325d498874 | 已集成；18 项路由测试通过 |
| acceptance | codex/20261230-010001/acceptance | 285dfce6ea0955877578591309854b7a1269432c | 已集成并补取消回归；8 项进程及 10 项服务测试通过 |
| docs | codex/20261230-010001/docs | 7dbc4e726ba4fd7315ff04df16bcca5237abd30e | 已集成；示例 check、actionlint、TOML/YAML 校验通过 |

四个独立 Worktree 均在检查干净且 `git cherry` 证明补丁已集成后，由主任务使用非强制 `git worktree remove` 清理。保留对应 Git 分支及提交用于追溯，没有删除用户工作区。

## GitHub 双平台结果

[CI #52571973097](https://github.com/ydali950-design/soo/actions/runs/52571973097) 在提交 `332f6a9075c65a7713d7a11c69a63cd1297aabdf` 上成功完成。Linux x86_64 GNU 与 Windows x86_64 MSVC 均通过格式、Clippy、74 项默认测试和 release 构建，并上传二进制及示例。外部 Mihomo 用例默认忽略，其 Windows 独立执行结果已记录在前文。

最后的 Markdown 交付记录提交不改变已通过 CI 的程序代码、依赖、测试和工作流，因此不重复运行 CI。生产节点部署、systemd 服务实机启动、生产负载和 Linux 外部客户端互通仍未执行。

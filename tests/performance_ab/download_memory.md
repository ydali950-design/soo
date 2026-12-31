# Linux 大回显后下载路径的 RSS 对照

本实验默认比较两个 soo 版本，也可选择 soga 作为基线。每条会话实际回传大块数据，用于观察大回显和后续小回显完成后的进程 RSS。单次 P65536 同时产生 65,536 字节上传、5 字节请求头和 65,536 字节回传。不能把结果归因于单向下载，不能由应用层字节数推断底层某次 read 读到 64,800 字节、发生多少次系统调用、拆成几个协议帧，或指定缓冲区实际触碰了多少页。

## 运行方式

在 Linux 测试机上串行执行，与吞吐、同速 CPU 和其他内存实验错开。将 `download_memory.py`、`auxiliary.py`、`handshake_memory.py`、`run_test_bundle.py` 放在同一目录。需要能读取同一网络命名空间的 `/proc/net/tcp`、四进程的 `/proc/PID/{stat,status}` 和子进程的 `/proc/PID/{exe,fd}`。为目标的 256 条连接线程、驱动的 16 个工作线程及代理和采样进程预留足够的线程数和文件描述符。

`DIRECTORY/manifest.json` 沿用 `auxiliary.verified_manifest`。四个键恰为 `before`、`after`、`mihomo`、`runner`，每项含绝对文件路径 `path` 和 `sha256`。`runner` 为经审查的 `tests/performance_ab/run.py`，工具会导入它。每试次前和整组结束时复核输入及四份脚本的 SHA256。

`--before-implementation` 可选 `soo` 或 `soga`，默认 `soo`。`before` 必须指向所选实现，`after` 固定为 soo。两种实现对照时不接受相同的二进制 SHA256。输出 `manifest.json` 记录 `before_implementation` 和 `after_implementation`。每试次由 `run_case` 按真实实现启动，核对回环端点、协议、服务配置以及 `/proc/PID/exe` 与清单路径的对应关系。结果中的 `version` 表示 `before` 或 `after`，`implementation` 表示真实启动分支，`server_sha256` 来自对应输入。

两个 soo 版本对照与 soga 基线对照分别使用匹配的输入目录，每次选用下列一条命令。

```sh
python3 -B tests/performance_ab/download_memory.py DIRECTORY --timeout 900
python3 -B tests/performance_ab/download_memory.py DIRECTORY --before-implementation soga --timeout 900
```

输出到新目录 `DIRECTORY/download-memory`，已存在则拒绝覆盖。使用 `run_case` 的回环配置和合成面板，soo 试次另有独立数据库。每次试验都重新启动所选服务端、Mihomo 和单独的 Python 客户端驱动，并建立新的目标监听。先 VMess 后 SSR，分别三轮 before/after、after/before、before/after。每种协议六个试次，合计 12 个。控制进程同时承担目标、面板和采样，其 RSS、CPU 和跨试次留存均包含这些开销。

## 固定时序

每次按 0、64、256、0 条连接递进。先取零连接初始窗。首批 64 条会话保留至 256 档，第二批新增 192 条。每档有连接时依次执行下表动作。工作线程每批最多 16 条会话，同批完整结束后才处理下一批。

| 名称 | 操作 | 每档回执数量 |
| --- | --- | --- |
| `first` | 新建 SOCKS 会话并立即做首个 P65536 | 64 或 192 |
| `large` | 已建会话全部再做一次 P65536，随后取大回显后 RSS 窗 | 64 或 256 |
| `small-1` 至 `small-3` | 已建会话各做三次 P32，每波全量完成后进入下一波，第三波后取小回显后 RSS 窗 | 192 或 768 |
| `alive` | 小回显窗口后全量 P32 验活，单独统计 | 64 或 256 |

最后关闭 256 条会话，核验关闭后取零连接窗。每试次共 576 个 P65536、1,280 个 P32。首批的序号从 1 连续到 11，新增批从 1 到 6。目标校验每条连接身份、递增序号和请求全部正文，回显完整正文，驱动逐字节比对。控制端再次核对槽位、连接身份、序号、类型、长度和时间顺序。

每窗 5 秒，每 250 ms 采一次，共 20 点。12 个试次合计 72 窗、1,440 个四进程采点，纯取样时间 360 秒。窗口前后复用 `handshake_memory.prove` 的 `burst` 端点检查，核对两份连续一致的监听和已建立连接快照。须确认 Mihomo 与所选服务端各自持有匹配的 TCP 两端 FD 和 inode，收发队列和监听队列为空，保留连接持续存在。同步核目标端的当前连接数及累计身份集合。初始和关闭窗口要求实际连接数为零。双快照摘要的复算见 [握手测量说明](handshake_memory.md)。

## 输出与复算

- `manifest.json` 记录输入、脚本摘要、时钟和测量参数。`results.json` 保存已完成试次。各试次 `result.json` 记录进程、配置摘要、阶段汇总、原始文件的 SHA256 和清理状态。每试次 13 个 `*-events.json` 含最后的空关闭指令，另有 6 个 `*-window.json` 保存双端证据和采点。
- `commands[].connect_first_echo` 从新建 Session 前的 `started_monotonic` 算至 `ack_monotonic`，含 SOCKS、握手、首包转发和完整回执。`socks_ready_monotonic` 只表示 SOCKS 应答完成。`commands[].echo` 从实际发送前的 `sent_monotonic` 算至完整回执，包含发送时尚未结束的握手工作。两者均不含工作线程开始此次操作之前的排队时间。
- `stages[].small_echo` 汇总本档三波已建立会话 P32，不混入末次验活。每波延迟另见 `commands`。按毫秒升序，p50 和 p95 取零基序号 `(n-1)//2` 和 `(n-1)*95//100`。每轮单独算分位数，分协议和档位列出逐对差与两版各自三轮中位数。
- `commands[].start`、`end` 和窗口中每个采点均记录 `server`、`mihomo`、`driver`、`target` 的 `start_ticks`、累计 `cpu_seconds` 和 `rss_kib`。每个指令的 CPU 取发出前至驱动确认全批结束后的累计差，结束快照完成才允许驱动写事件文件。四个进程的快照依次读取，时间点存在细微差别。短指令的差值受 CPU 时钟粒度、调度和控制开销影响，零差值不能表明没有计算。试次总 CPU 还包括窗口、核验及原始数据记录开销，均不参与正式同速 CPU 或吞吐排名。
- `windows[].rss_median_kib` 为每进程独立取窗内中位数。服务端相对初始零连接窗的差为 `server_delta_kib`，非零档再除以实际会话数。`server_rss_drop_after_small_kib` 为同档大回显后窗减小回显后窗。`server_close_residual_kib` 为关闭后窗减初始窗。RSS 反映回显完成后的采样值，不能证明传输瞬时峰值、特定分配来源或内存泄漏。

总时限默认 900 秒，可设 60 至 7200 秒，信号和总期限在检查点生效。驱动就绪和每次指令各限 10 秒，夹具 I/O 超时 5 秒，单会话发包间隔须小于 12 秒。预留启动等待和清理时间。出现操作异常时保存当批已返回的成功与失败记录，后续批次停止。超时或驱动退出可能缺少当前指令文件，不能按零失败处理。保留 `progress.json`、`driver.log`、`target-errors.json` 及 `status.json`，不挑轮重放。仅当状态为 `complete`、12 试次全部有效且 36 个子进程均已回收时使用整组对照。

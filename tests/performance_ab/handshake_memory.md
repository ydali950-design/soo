# Linux 并发握手 RSS 对照

默认比较两个 soo 版本，也可选择 soga 作为基线。与吞吐、同速和已建立连接内存测量串行执行。每种模式、协议和版本都独立启动进程，固定顺序为首读、突发，各自依次跑 VMess 和 SSR，每个协议三轮 before/after、after/before、before/after，共 24 试次。每次只使用回环地址、合成身份和独立配置。每个 soo 试次另有独立的临时数据库。

## 运行

与 `auxiliary.py`、`run_test_bundle.py` 放在同一目录。使用 Linux 的 Python 3，需能读取同一网络命名空间的 `/proc/net/tcp` 及子进程的 `/proc/PID/{fd,exe,stat,status}`。服务端和客户端使用各自独立的进程组。目标端在控制进程中为每条会话开线程，需为 256 条目标连接、64 个驱动工作线程和其余服务线程预留进程及文件描述符额度。

`DIRECTORY/manifest.json` 使用 `auxiliary.verified_manifest` 的四键格式。恰好包含 `before`、`after`、`mihomo`、`runner`，各项提供 `path` 绝对路径和 `sha256`。`runner` 为审查过的 `tests/performance_ab/run.py`。输入必须可信，工具会导入该 Python 文件。

`--before-implementation` 可选 `soo` 或 `soga`，默认 `soo`。`before` 必须指向所选实现，`after` 固定为 soo。两种实现对照时不接受相同的二进制 SHA256。输出 `manifest.json` 记录 `before_implementation` 和 `after_implementation`。每试次由 `run_case` 按真实实现启动，核对回环端点、协议、服务配置以及 `/proc/PID/exe` 与清单路径的对应关系。结果中的 `version` 表示 `before` 或 `after`，`implementation` 表示真实启动分支，`server_sha256` 来自对应输入。

两个 soo 版本对照与 soga 基线对照分别使用匹配的输入目录，每次选用下列一条命令。

```sh
python3 -B tests/performance_ab/handshake_memory.py DIRECTORY --timeout 900
python3 -B tests/performance_ab/handshake_memory.py DIRECTORY --before-implementation soga --timeout 900
```

输出为新目录 `DIRECTORY/handshake-memory`，已存在时拒绝覆盖。默认总时限 900 秒，可设 60–7200 秒。启动检查、取样、线程和进程退出有各自的有界等待，总时限和信号在检查点生效，失败保留已写文件并停止，不替换失配轮次。`status.json` 只有在 24 试次均正常且 72 个子进程全部回收时才记录 `complete`。外部进程管理器应为清理预留时间。

## 测量范围

`run.py:run_case` 启动合成面板、所选服务端和 Mihomo。四个独立 PID 分别记录为 `server`、`mihomo`、`driver`、`target`。驱动是本脚本启动的独立 Python 子进程。目标 PID 同时承载控制、面板、采样和 `auxiliary.Target`，其资源包含这些工作。首读时 Mihomo 和目标空闲。记录所有角色的 PID、`start_ticks`、RSS 和累计 CPU 秒，确认服务二进制身份及每次采样的启动标记。两种实现均关闭 PROXY 协议。输出清单中 `defaults_implementation` 为 `soo`，`handshake_timeout_seconds` 和 `max_connections` 对应 `src/config/flat.rs` 的 soo 默认值 10 秒和 4096。夹具对双方使用相同的 8 秒和 10 秒检查期限，未测定 soga 的内部握手时限和连接上限。未引入延长握手、绕过认证或修改产品的配置。

每次试验按 0、64、256、0 条连接依次取样。首批 64 条保留到 256 档，下一批新增 192 条。每档固定 2 秒，每 250 ms 记录一次，共 8 个时间点。每个窗口前后两次核验连接。每次核验须连续两次获得相同的回环监听 FD、TCP 两端四元组、PID 持有的 FD 与套接字 inode 对应关系，确认双方 ESTABLISHED、收发队列和监听队列均为空。通过 Linux TCP 表的 inode 和 `/proc/PID/fd` 的 `st_ino` 做对应，单凭客户端 connect 成功不能通过。首次检查也排除未释放的启动探测连接。终档要求实际释放所有测试连接。原始观察是离散快照。

### 首读等待 first-read

独立驱动直接连接所选服务端。每个有连接的窗口前后各发一个字节，驱动端口和 inode 逐条匹配。两次确认发送和接收队列均已清空，证明这些字节已被服务进程读取。首批累计发送四字节，第二批两字节。以下源码说明仅适用于 soo。VMess 首次 `read_exact` 等待 16 字节，见 `src/vmess/mod.rs::accept_clock`。SSR 使用 `tests/ssr_codec.rs` 中首部的前四字节，`src/ssr/tls.rs::accept` 首次 `read_exact` 等待五字节。PROXY 关闭时 `src/proxy.rs::read_source` 不读取任何输入，`src/server.rs::connection` 在握手超时范围内分发协议。

从发出首批建连指令算起，两个活跃档最后一次核验必须都在 8 秒以内，终档确认连接关闭必须在 10 秒以内。两种实现均须保持相同的未完成首部并给出套接字证据，任一检查失败即停止，不调整窗口。对 soga 只报告可观察的接收状态和 RSS，不推断内部执行位置。对 soo，此模式只覆盖服务端已接收并等待首部的连接任务，未完成外层握手，不覆盖 SSR 后续 16 KiB 预读和内层认证分配。

### 真实建连突发 burst

驱动使用最多 64 个工作线程，通过 Mihomo 的 SOCKS 入口创建 `auxiliary.Session`，完成经过协议认证和转发的首个 32 字节 P 回显。逐条校验请求、连接身份、序号和回执。每档前后核对目标连接数和已登记身份集合，窗口后全量回显验活。首批在两档的序号依次为 1、2、3，第二批为 1、2。每个驱动指令限 8 秒，单条建连至回执须小于 10 秒。两端 TCP 归属核验针对 Mihomo 与所选服务端之间的实际连接。

建连期间另以 5 ms 为目标间隔读取四个进程。原始样本保留开始、结束时间。客户端在途区间从开始构建 Session 到首个完整回执，覆盖 SOCKS、握手、排队、转发和往返。以起止事件求交叠峰值 `peak_client_in_flight`，同一时刻先结算回执。仅当一条请求覆盖完整采样区间时才计入 `in_flight_by_sample`。每次突发必须至少有一个采点覆盖两条同时在途的请求。记录实际采样间隔和在途样本中的服务端 RSS 最大值。256 档的突发峰值包含已有的 64 条连接。2 秒常规窗口取自首批或新增连接已全部回执之后。

该模式能证明客户端操作重叠、最终代理链路可用和对应时段的服务 RSS。没有记录协议内部的执行位置，不能将客户端在途数等同于服务端同时认证数，也不能宣称捕获某个内层阶段的精确峰值。采样和驱动在单核共机上会竞争 CPU，结果仅用于内存对照。

## 复算与交付

- 每个 `before.sockets`、`after.sockets` 都保留第二份套接字快照和首次快照的摘要。去掉 `first_check_monotonic`、`checked_monotonic` 和 `first_check_sha256` 三个元数据项，用 Python `json.dumps(snapshot, sort_keys=True, separators=(",", ":")).encode()` 对其余字段作稳定编码，计算 SHA256，必须与 `first_check_sha256` 一致。两个检查时间均为单调时钟。
- `manifest.json` 记录输入、脚本摘要和参数。`results.json` 保留所有已完成试次，每个试次的 `result.json` 包含各档前后连接证据、原始文件的 SHA256 和清理结果。中途失败可核对 `progress.json`、`driver.log`、`target-errors.json`、`status.json` 及已有原始文件。
- `window-0.json` 至 `window-3.json` 保存常规采点。先按每个试次计算各档 `server` 的 `rss_kib` 中位数，再减去该试次初始零连接中位数。对非零档除以实际连接数得到 `server_delta_kib_per_connection`。终档差值是关闭后留存，不能单独据此判定泄漏。比较时按模式、协议和档位分开，列三轮逐对差和各版本三轮中位数。
- `driver-0.json` 至 `driver-7.json` 分别是四档的前、后指令证据，顺序见 `commands`。突发首次回执对应 `driver-2.json` 和 `driver-4.json`。`burst-64.json`、`burst-256.json` 的样本顺序与各档 `burst.in_flight_by_sample` 一致。按在途数大于零筛选，取 `processes.server.rss_kib` 最大值。离散 RSS 读数受内核记账和采样间隔影响，不能从采样最大值推断真实瞬时上限。
- `cpu_seconds` 为各 PID 从首个进程快照到最终快照的累计 CPU 差，按 `clock_ticks_per_second` 计量。该值可用于观察驱动与采样成本，不参与同速 CPU 或吞吐排名。

# Linux soo / soga A/B

主吞吐夹具只测合成用户、模拟 SSPanel 和 IPv4 回环 TCP。运行同一份独立 Mihomo，分别测 VMess AES-128-GCM 与 SSR chacha20-ietf / auth_aes128_sha1 / tls1.2_ticket_auth。后文的独立副工具另列固定速率、内存、限速及 VMess 四配置 UDP 检查。不访问真实面板，不切换已有服务。

## 运行

需要 Linux、Python 3、Go 和两个待比较程序，以及已核验的 Mihomo Linux 二进制。Go 只用于构建独立负载发生器；soo 产品仍为 Rust。

```sh
go build -trimpath -o /absolute/test-directory/load tests/performance_ab/load.go
python3 tests/performance_ab/run.py /absolute/test-directory --duration 30 --rounds 3
```

测试目录应为独立、权限受限的新目录，并预先包含 `manifest.json`：

```json
{
  "soo": {"path": "/absolute/soo", "sha256": "实际二进制SHA256"},
  "soga": {"path": "/absolute/soga", "sha256": "实际二进制SHA256"},
  "mihomo": {"path": "/absolute/mihomo", "sha256": "实际二进制SHA256"},
  "load": {"path": "/absolute/test-directory/load", "sha256": "实际二进制SHA256"}
}
```

推荐使用独立 systemd transient unit，配置 `RuntimeMaxSec=1800`、`KillMode=control-group` 和 `UMask=0077`。未请求更改现有服务、网络或防火墙。正式结果前必须核验实际监听仅在回环、进程归属正确；结束后核验测试 unit 退出且原服务/配置不变。程序自身亦对子进程设有期限和 finally 回收。

## 固定条件

- 节点和用户限速均为 0（不限速），相同单一合成用户，无 Redis、PROXY、BT 检测、嗅探重定向、访问日志或额外路由规则。两端同步/上报周期均 60 秒；soo 的正常内部账本保持启用。
- 三轮顺序为 soga→soo、soo→soga、soga→soo，每次重启独立测试进程；已有服务继续运行。
- 客户端、目标与服务同机。先做绕过代理的直接传输对照；该对照用于观察负载工具上限，不等于外部网络性能。
- 每组合预热上传、下载各 3 秒，再做 100 次空载新连接首回显探测。
- 每方向 8 个负载 worker；每块 4 MiB，满 32 MiB 轮换连接，轮换耗时计入。另有约每 250ms 一次的新连接首回显探测。
- 到达目标 30 秒时停止发起新块，在途完整块收尾计入实际耗时。上传由目标校验并 ACK；下载由客户端完整校验。吞吐只统计该方向成功完整负载，不把双向相加。
- 探测从建立 SOCKS 连接开始，直到收到完整 32 字节回显；包含代理协议建连，关闭 socket 不计入。不是已有连接 RTT、ICMP ping 或冷进程启动时间。
- 吞吐时钟和资源窗口在负载 worker 全部完成时结束；最后一个探测的额外回收时间单独记录。保留每个延迟样本；p95 使用排序后的索引 `floor((n-1)*0.95)`。
- 资源按 `/proc` 独立记录 server、Mihomo、load、target：CPU 百分比以单逻辑核 100% 为单位，RSS 每 250ms 采样，峰值仅为采样峰值。宿主 steal 和 idle 同步记录。
- 任一预热、负载校验或延迟探测失败均不得进入有效吞吐汇总，原始结果和日志保留。短试跑不混入正式数据。

## 边界

此测试比较固定共同客户端/目标下的表现，不能推算服务独占 CPU 极限、真实公网下载速度、多核扩展、最大用户数、长时间稳定性或 UDP 性能。单核机器上客户端、目标及系统调度会共同竞争 CPU。

模拟面板字段来自项目现有 `tests/support_runtime/mod.rs` 与已保存的面板源码；soga 额外请求的规则接口按面板集合响应返回空数组。模拟面板只 ACK 流量，不执行真实账户扣费，本轮不能替代计费验收。

## 固定速率副表

`paced_run.py` 复用同目录 `run.py` 的模拟面板、独立进程和资源采样，使用 `load.go` 的目标端与独立的 `paced.go` 发生器。它与上面的最大吞吐试验分表保存，不把两套结果合并。以下命令在仓库根目录、Linux 上执行，目录先创建并限制权限：

```sh
go build -trimpath -o /absolute/paced-test/load tests/performance_ab/load.go
go build -trimpath -o /absolute/paced-test/paced tests/performance_ab/paced.go
python3 tests/performance_ab/paced_run.py /absolute/paced-test --duration 30 --rounds 3
```

`/absolute/paced-test/manifest.json` 必须恰好包含五个键；每项填写绝对文件路径及实际 SHA256：

```json
{
  "soo": {"path": "/absolute/soo", "sha256": "实际二进制SHA256"},
  "soga": {"path": "/absolute/soga", "sha256": "实际二进制SHA256"},
  "mihomo": {"path": "/absolute/mihomo", "sha256": "实际二进制SHA256"},
  "load": {"path": "/absolute/paced-test/load", "sha256": "实际二进制SHA256"},
  "paced": {"path": "/absolute/paced-test/paced", "sha256": "实际二进制SHA256"}
}
```

仅检查发生器与直接目标时，用另一个新目录，manifest **只保留 `load`、`paced` 两项**：

```sh
python3 tests/performance_ab/paced_run.py /absolute/paced-direct --duration 30 --rounds 1 --direct-only
```

`--duration` 是整数秒，范围 1～60，默认 30；`--rounds` 范围 1～3，默认 3。完整模式先执行一次直接对照，再分别对 VMess、SSR 按指定轮数交替执行 soga/soo，每试次上传、下载各一阶段。`--direct-only` 不启动代理，`--rounds` 不会增加直接对照次数。短时试跑不能混入正式三轮副表。

- 每方向 8 个 worker，每个每秒安排 24 个 256 KiB 块，满 128 块轮换连接；计划速率为 402.653184 Mbps。30 秒时每方向固定 5760 块、1440 MiB。按绝对时间安排，迟发不会重置后续计划。
- 新连接首回显与已有连接回显分别每 250ms 一个 P32；30 秒每类必须收齐 120 个样本。新连接与已有连接分别在每个间隔的第 1ms、126ms 安排。上传完整校验并 ACK，下载逐字节校验，探测验证回显。
- 此工具没有原 `load.go` 的 3 秒预热或 100 次空载探测阶段；阶段前的连接准备与首次校验不计入测量。测量包含完整计划窗口、负载及固定数量探测的收尾，资源采样在 `measurement_end` 停止。
- `valid` 表示完整负载及探测校验通过；作为同速比较还要检查 `equal_rate_eligible`、实际 `mbps`、`missed_worker_slots` 与 `measurement_tail_seconds`。`equal_rate_eligible` 要求有效、没有负载块迟发达到一个 worker 周期（1/24 秒），且总收尾不超过该周期。不能把未跟上计划的低 CPU 当作优化收益。
- 每个阶段的工作期限为 `duration + 30` 秒；Python 对每次发生器进程设置 `2 * duration + 150` 秒计时器。固定速率脚本没有覆盖整个矩阵的总期限，仍须用独立 transient unit 限制总运行时间。

保留根目录 `status.json`、`direct/result.json`，每试次的 `paced-result.json`、`U-samples.json`、`D-samples.json` 及日志；完整模式还生成根目录 `results.json`，`--direct-only` 不生成该文件。发生器的所有原始块和探测样本、计划时间、迟发、尾部耗时均在阶段结果中。脚本直接导入同目录 `run.py`，manifest 不含脚本身份；归档时另存 `paced_run.py`、`paced.go`、`load.go`、`run.py` 的源提交及 SHA256。

## 预读内存与低流量限速回归

`auxiliary.py` 比较优化前后两个 **soo release** 二进制，不能将 `before` 或 `after` 填成 soga。两个模式可独立执行；只有 before/after 版本组合完全一致时才能共用一份已核验 manifest，组合不同必须分别建目录。同一模式重复执行也需要新目录。

```json
{
  "before": {"path": "/absolute/soo-before", "sha256": "实际二进制SHA256"},
  "after": {"path": "/absolute/soo-after", "sha256": "实际二进制SHA256"},
  "mihomo": {"path": "/absolute/mihomo", "sha256": "实际二进制SHA256"},
  "runner": {"path": "/absolute/repository/tests/performance_ab/run.py", "sha256": "实际脚本SHA256"}
}
```

上述四键必须完整且不能增加其他键，保存为 `/absolute/aux-test/manifest.json`。`runner` 指向已审查的 `run.py`，脚本先核验路径和哈希，再在自身进程内导入并替换工作负载及模拟面板，不修改该源文件。

```sh
python3 tests/performance_ab/auxiliary.py memory /absolute/aux-test --timeout 1800
python3 tests/performance_ab/auxiliary.py ratelimit /absolute/aux-test --timeout 1800
python3 tests/performance_ab/auxiliary.py self-test
```

真实验收仅支持 Linux。`--timeout` 为单模式工作期限，范围 60～7200 秒，默认 1800；`self-test` 只检验本地合成会话，不启动产品进程，也不代表真实限速或内存验收。输出分别进入新建的 `memory/`、`ratelimit/`，保存输入身份及脚本自身 SHA256 的 `manifest.json`、`status.json`、`results.json`、`target-errors.json` 和各试次目录。

**内存：** VMess、SSR 各三轮交替 before→after、after→before、before→after，共 12 个全新实例。每实例按 0→64→256→0 会话执行，每新连接先完成 U32KiB 校验及 ACK，触达接收缓冲；每阶段稳定采样 5 秒、每 250ms 取一次 RSS，前后对全部会话 P32 验活，并限时检查目标端实际连接数等于该阶段数量。批量建连间也验活，避免旧会话触发目标端 15 秒空闲期限。

结果保存每阶段原始 `memory-stage-N-samples.json`、`memory-progress.json`，分别报告 server、Mihomo、控制器/目标进程 RSS 中位数，计算 `server_delta_kib_per_connection` 与最终 `server_close_residual_kib`。初末零会话必须由目标端计数确认。RSS 包括分配器保留内存，关闭余量不能单独证明泄漏；该负载的 U ACK 只有 17 字节，不能用来验收大帧下行发送缓存的保留容量。对预读的归因需使用只差预读改动的 before/after，不能把多个优化一起更换后归到单项。

**限速：** VMess、SSR 各一轮 before→after，共 4 个全新实例，作为正确性及延迟退步回归，不能并入三轮最大吞吐或固定速率副表。仅普通用户 `id=7` 的 `node_speedlimit=1`，节点、SSR carrier 及独立普通用户 `id=8` 的限速为 0；第二用户使用独立 Mihomo 并行探测。

- 先连续上传 16×64KiB，全部内容与序号 ACK 验证后计时。1 Mbps 按 125000 B/s 换算，纯负载理论为 8.388608 秒；加上每块 5 字节命令头及 17 字节 ACK 的换算值为 8.391424 秒。保存实际 `capacity_seconds`、`measured_business_mbps`、`capacity_elapsed_over_payload_theory`，不能只凭配置判定限速生效。
- 再完成 100 次 P32，随后 100 次单次写入的 P32+U16KiB，按固定绝对 250ms 时间表执行。P32 回显完整到达立即记时，U ACK 单独记录；迟发不重置计划。所有 payload 含连接身份与递增序号。
- 不限速用户全程独立 P32 探测。检查 `parallel_isolation_evidence`、`missing_parallel_evidence_phases`，任一阶段缺样本就不能宣称该阶段用户隔离已验收。保留 `ratelimit-raw.json`、`limits.json`、两客户端日志及结果中的计划/发送/回显/ACK 时间。
- `echo_latency_ms` 从实际发送前计时，`operation_latency_ms` 还包含组包时间，`scheduled_echo_latency_ms` 包含迟发。`valid` 只表示数据完整且校验通过，没有预设限速比例或延迟通过阈值；仍需复核容量实测、空闲额度影响及 before/after 差异。

本工具的私有目标协议虽沿用 P/U 加四字节长度头，但 U ACK 和 payload 与 `load.go` 不同，不能替换正式吞吐工具的目标或拼接其统计。

## VMess 四配置 UDP 功能检查

`udp_check.py` 只检查 soo 与独立 Mihomo 的 UDP 互通，不测性能。为每个待测 soo 二进制准备独立目录及 `/absolute/udp-test/manifest.json`，必需键为：

```json
{
  "soo": {"path": "/absolute/soo", "sha256": "实际二进制SHA256"},
  "mihomo": {"path": "/absolute/mihomo", "sha256": "实际二进制SHA256"},
  "runner": {"path": "/absolute/repository/tests/performance_ab/run.py", "sha256": "实际脚本SHA256"}
}
```

```sh
python3 tests/performance_ab/udp_check.py /absolute/udp-test
```

脚本先核验三项绝对路径及 SHA256；`runner.run_case` 必须具备 `vmess_cipher`、`vmess_padding` 参数。新建的 `udp-functional/` 已存在时拒绝运行，重新测量需换目录。

- 四配置为 `aes-128-gcm`、`chacha20-poly1305` 各自配合 padding 关闭/开启，每配置独立启动服务和客户端。每配置按序发送 1、1200、8192 字节 payload，共 12 包；每包唯一序号，不自动重试掩盖失败。
- 经 Mihomo 的 SOCKS5 UDP ASSOCIATE 到本地 UDP 回显目标，始终保留并检查 TCP 控制连接；检查回复来源、SOCKS UDP 头的 RSV/FRAG/ATYP、完整目标地址及全部 payload，同时核对目标端实际接收的顺序、数量和长度。
- 单次 socket 操作期限 10 秒，四配置整体工作期限 420 秒。结果必须同时满足四配置均有效、`passed_packets == planned_packets == 12`、目标收包完全匹配、`echo_errors` 和 `cleanup_errors` 为空，最终 `state=complete`、`valid=true` 且进程退出码为 0。
- 输出 `script-identity.json`、`verified-manifest.json`、`result.json`、`status.json`，每配置结果含 `client_config_sha256`，配置和日志在对应试次目录保留。IPv4 回环成功不代表 SSR 原生 UDP、公网 IPv6、真实网络分片或 UDP 吞吐通过。

## 副验收的运行与清理边界

上述副工具都只使用模拟面板、合成身份和隔离进程。保留所有二进制的提交、构建类型、SHA256 及完整运行目录；用于 perf 的强制 frame pointers/调试符号诊断构建不能当作正式性能 A/B 产物。说明工具已实现、语法或合成测试通过，不等于 Linux 最终验收完成，真实结论只能来自对应二进制的完整结果。

各次试验应串行运行，避免副工具与正式压测互相争用 CPU、内存或端口。沿用独立 transient unit 的 `KillMode=control-group`、`UMask=0077`，根据所选矩阵设置 `RuntimeMaxSec` 并预留清理时间，不将现有服务加入测试 unit。

发生器、辅助工具与 UDP 工具均在退出路径回收其子进程和 socket；辅助工具还等待目标/面板线程及会话线程退出。复用 `run.py` 的子进程停止顺序为 TERM 后最多等待 15 秒，未退出再 KILL 后最多等待 5 秒。工作期限不含所有子进程顺序回收所需时间，外层进程组期限仍是必要边界。只有命令退出 0、结果完整且清理无错才能纳入验收；结束后还要检查测试 unit 无残留进程、回环监听已释放、原服务和配置未改变。不要删除失败日志后把同目录重跑结果当作首次通过。

## 复算本次归档

本次完整结果见 [性能报告](../../docs/PERFORMANCE_AB_ACCEPTANCE.md)。已下载、校验和提取的受限证据位于本地忽略目录，运行以下命令可复算三轮汇总并生成 CSV：

```sh
python tests/performance_ab/analyze.py .local/performance-ab/evidence/formal/results.json .local/performance-ab/report
```

该命令验证样本数量、成功字节与完整块数、实际耗时吞吐以及延迟 p95；不重新向远端发起负载。

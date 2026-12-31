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

## GitHub 仅编译、Linux 测试机执行

手动触发 `.github/workflows/linux-test-bundle.yml`。工作流签出触发事件的完整 `github.sha`，在 Ubuntu 22.04、Rust 1.96.0 下仅执行构建；**不执行 soo、测试 ELF、`--list` 或性能测试**。本地对此工具的检查也只限 Python AST、YAML 和源码静态核验。该流程不调用已有 `ci.yml`；已有工作流的自动触发行为不由本文件修改。

```sh
gh workflow run linux-test-bundle.yml --ref 要构建的已推送分支或标签
```

`build_test_bundle.py` 只在 Linux x86_64 上运行，拒绝非完整源 SHA、非干净 checkout 和已存在的构建目录。主要编译命令为：

```sh
cargo +1.96.0 test --no-run --release --locked --target x86_64-unknown-linux-gnu --message-format=json
cargo +1.96.0 build --release --locked --target x86_64-unknown-linux-gnu --message-format=json
```

没有共享 target/cache；不覆盖 Cargo profile。测试使用 `target/tests`，最后的正常产品构建使用独立的 `target/product`，避免 dev-dependency 特性合并影响性能产物。测试编译生成的普通 soo 也会保留，专门满足 `CARGO_BIN_EXE_soo`；它不是正式性能二进制。完整命令及每项 `CARGO_TARGET_DIR`、显式构建环境、Cargo/Rust/CC 版本、源提交与树、原始 Cargo JSON/stderr、`readelf` 的 ELF/动态依赖记录均进入归档。编译产物从 Cargo `compiler-artifact` 的 `package_id`、`executable`、`profile.test` 和 `target` 精确提取，并与 `cargo metadata --format-version=1` 的测试目标集合核对；CI 不执行程序来发现测试名称。字段含义见 [Cargo JSON messages](https://doc.rust-lang.org/cargo/reference/external-tools.html#json-messages)。

上传的 artifact 名称含完整源 SHA、run ID 和 attempt，里面有 `soo-linux-tests-<SHA>-<run_id>-<attempt>.tar.gz`、相邻 `.sha256` 文件和同版本 `run_test_bundle.py`。包内 `manifest.json` 记录：

| 字段 | 用途 |
| --- | --- |
| `source_sha`、`source_tree`、`run_id`、`run_attempt` | 绑定源版本与单次构建 |
| `root`、`cwd`、`target` | 固定 Linux 解包目录、测试工作目录和架构 |
| `product`、`test_product`、`tests` | 正常产品路径、测试专用普通 soo，以及实际测试目标 ID、路径和 Cargo artifact 元数据 |
| `files` | 每个已声明文件的相对路径、SHA256、字节数、权限和 ELF 标记 |
| `build_metadata`、`elf_metadata` | 构建命令/工具链和静态动态依赖信息 |
| `doctests`、`runtime_requirements` | 明确未打包项和运行依赖 |

**不是可任意搬动的测试包。** `tests/config_flat.rs` 使用编译期 `env!("CARGO_BIN_EXE_soo")`，且读取相对 `examples/...`。所以 CI 在 `/tmp/soo-linux-tests-<run_id>-<attempt>/source` 编译，target 在同根目录下；测试机必须原样恢复这个绝对根目录，再以 `source` 为 cwd 运行。归档只含 Git 跟踪文件、产品/测试 ELF 和构建证据，不含 `.git`、Cargo 缓存或整套编译工具链。不得用系统软链接或假的 `rustc/git` 填补依赖。

将三个文件上传到已有 Linux 测试机的新受限目录，核对 GitHub 下载产物的 SHA256 后执行；以下 SHA 必须替换为本次实际值，结果目录必须全新且在固定根目录外：

```sh
python3 /absolute/upload/run_test_bundle.py \
  /absolute/upload/soo-linux-tests-<SHA>-<run_id>-<attempt>.tar.gz \
  --sha256 <归档完整SHA256> --source-sha <完整40位源SHA> \
  --results /absolute/new-test-results --timeout 600 --total-timeout 7200
```

测试机需要 Python 3.10+、Linux x86_64，以及满足 `metadata/elf.json` 的 GNU 动态加载器/库；默认非 ignored 测试不需要 Rust/gcc。新建固定根目录权限为 0700；同名目录已经存在时默认拒绝，不能覆盖已有状态。运行器在任何测试开始前验证归档 SHA、源 SHA、全部逐文件 SHA/大小/权限、ELF64 x86_64、测试目标身份及 runner 自身来源，拒绝绝对/越界路径、链接、特殊文件、重复及未声明文件。

默认串行运行清单中全部测试 ELF，每个先在测试机执行 `--list --format terse`，再执行 `--test-threads=1 --nocapture`；默认不执行 ignored。实际测试名字、标准输出、标准错误、参数、退出码、超时和清理状态分别保存在编号目录。`status.json` 列出完整选择范围并核对实际 libtest 汇总数量，前面的失败不会被最后成功覆盖；只有该选择范围全部成功且清理无错才退出 0。精确单项或 ignored 选择必须确实执行全部所选测试，不能以零运行或仅 ignored 的退出 0 代替成功。包编译成功不代表任何测试已通过，默认成功也不代表 ignored 或性能验收已通过。

`--timeout` 是单个测试 ELF 的期限（1～7200 秒，默认 600）；`--total-timeout` 是整个执行矩阵的工作期限（1～86400 秒，默认 7200），不含上传和整包校验。列举测试单独最多 30 秒，并受剩余总期限限制。每次测试进程独占新 session/process group；退出、超时和收到 INT/TERM/HUP 均清理该组，TERM 后等待 2 秒，必要时 KILL，再最多等待 5 秒，并检查组内仍存活的进程。外层仍应使用独立 transient unit 的 `KillMode=control-group`、`UMask=0077`、`RuntimeMaxSec`，覆盖强制终止等无法执行 Python 清理的情况，并给退出清理预留时间。不要将现有节点服务加入该 unit。

单项重跑或补充 ignored 时显式使用 `--reuse-root`：它仍会从同一归档逐文件核验已解包目录，拒绝文件改动或额外文件/目录；结果必须换新目录。`--target` 可重复填写 **manifest 中的完整 ID**，例如 `test:config_flat`；`--exact-test` 必须搭配一个 `--target`，且远端列表必须确认该名字存在。

```sh
# 独立客户端验收的例子；仅当测试资源已准备好时执行。
SOO_TEST_MIHOMO=/absolute/independent/mihomo \
python3 /absolute/upload/run_test_bundle.py /absolute/upload/<本次归档>.tar.gz \
  --sha256 <归档完整SHA256> --source-sha <完整40位源SHA> \
  --results /absolute/new-vmess-results --reuse-root \
  --target test:vmess_mihomo --ignored --timeout 600 --total-timeout 900
```

`--ignored` 必须明确选择 target，且该选择内必须有测试；不会自动运行所有外部依赖验收。仅在此模式下向子进程传递调用者显式设置的 `SOO_TEST_MIHOMO`、`SOO_TEST_REDIS_URL`、`SOO_TEST_REDIS_TIMEOUT_MS`。Redis 必须是独立可清空的验收实例，不能指向现有用户/生产实例。所有 `SOO_*` 子进程 helper 开关和产品凭据均从继承环境移除；测试自行设置的合成值不受影响。临时文件放在该次结果目录的 `tmp/`，持续负载报告放在该次结果目录的 `sustained/`。根目录和失败证据不会自动删除。

当前还必须明确两项边界：

- `tests/support_runtime/mod.rs::metadata()` 会直接调用真实 `rustc -vV` 和 `git rev-parse HEAD`；部分 `runtime_mihomo` ignored 测试会调用它。无 Rust 且没有 Git 元数据的测试机不能直接通过这些项目，不能将其算作已验收。需要独立修改该测试元数据输入方式后重新编译，或明确提供真实依赖；本工具不伪造输出。
- `cargo test --no-run` 不打包 rustdoc 文档测试。本次检查源码没有文档测试代码块，但这不是将来新提交的保证；将来增加 doctest 时必须另行解决，不能把本包声明为已包含。相关行为见 [cargo test](https://doc.rust-lang.org/cargo/commands/cargo-test.html#documentation-tests)。

## 四进程诊断采样

`profile_driver.py` 复用清单指定且核验 SHA256 的 `run.py`，在负载器 `start`/`measurement_end` 握手之间采集 `server`、`mihomo`、`target`、`load` 四个进程。每轮新建服务和客户端，按 AB/BA/AB 顺序运行指定协议的 soga/soo，每个实例含上传、下载。CPU 与 IO 分开执行；所有结果标记 `diagnostic_only`，不并入正式吞吐或同速 CPU 验收表。它不停止或替换已有节点服务。

准备全新输出目录以及以下独立 manifest。`source_sha` 记录该二进制实际构建源提交；若诊断构建仅文档/工作流不同，另外保存源码等价证明，不伪造构建源提交。每个 `path` 必须是绝对常规文件路径，每个 `sha256` 必须是实测完整值。`perf_library_path` 为已准备的私有依赖目录；使用系统依赖时填 `null`。脚本不会安装工具或修改 sysctl。

```json
{
  "schema": 1,
  "source_sha": "完整40位实际构建源提交",
  "binary_kind": "normal",
  "runner": {"path": "/absolute/tools/run.py", "sha256": "实际SHA256"},
  "binaries": {
    "soo": {"path": "/absolute/bin/soo", "sha256": "实际SHA256"},
    "soga": {"path": "/absolute/bin/soga", "sha256": "实际SHA256"},
    "mihomo": {"path": "/absolute/bin/mihomo", "sha256": "实际SHA256"},
    "load": {"path": "/absolute/bin/load", "sha256": "实际SHA256"},
    "perf": {"path": "/absolute/tools/perf", "sha256": "实际SHA256"}
  },
  "perf_library_path": null
}
```

```sh
# 以下命令只在 Linux 测试机运行。CPU 清单使用带符号的独立诊断 ELF，binary_kind=diagnostic。
python3 profile_driver.py /absolute/cpu-manifest.json /absolute/new-cpu-vmess \
  --mode cpu --protocol vmess --duration 20 --rounds 1 --timeout 900
python3 profile_driver.py /absolute/normal-manifest.json /absolute/new-io-ssr \
  --mode io --protocol ssr --duration 3 --rounds 1 --timeout 900 \
  --tracefs /sys/kernel/tracing
python3 profile_collect.py /absolute/new-cpu-vmess /absolute/new-cpu-vmess-collected
python3 profile_collect.py /absolute/new-io-ssr /absolute/new-io-ssr-collected
```

两个协议分别执行。`--duration` 为每方向 1～60 秒，`--rounds` 为 1～3，`--timeout` 为全次 60～7200 秒，包含启动和负载；清理另留时间。外层必须使用独立 transient systemd unit，设置 `RuntimeMaxSec`、`TimeoutStopSec=20`、`KillMode=control-group`、`UMask=0077`；最终核对单元退出、MainPID=0、ControlGroup 为空、无该输出目录关联的存活进程，并核验原服务/文件身份。不能只依赖 `status.json`。目录不覆盖，失败证据不删除。

CPU 使用 `cpu-clock` 99Hz、`dwarf,8192` 调用栈。IO 使用八类调用 `read/write/readv/writev/sendto/recvfrom/sendmsg/recvmsg` 的 enter/exit，按 TGID/TID 配对。运行前从指定 tracefs 读取并验证完整格式；目前支持已实测的 Linux 6.1 输出布局，遇到不一致直接失败。collector 保留原始 script/header/quality 输出、配对调用 JSONL.gz 与摘要，核对 header 实际 PID、事件集合及 `inherit=1`，要求 perf 成功、显式零丢样、零未解析/错误事件、四角色身份和样本完整；IO 每角色至少一对 enter/exit。继承标志不证明所有短命线程都被观测，另存实际 TID 列表。头尾跨采样窗的未配对调用单列，不能冒充丢样或完整短写覆盖；窗口内部缺配对会失败。

| 证据 | 精确范围 |
| --- | --- |
| `resources.processes` | 四角色 CPU 秒、单核百分比、RSS；另列 perf 与控制器 CPU 开销 |
| `positive_sizes`、`positive_bytes`、`negative` | 实际调用返回长度、总字节与 errno；包含选中进程的全部 IO，未按 socket 分类，不能都称网络负载 |
| `requested_sizes`、`short_writes` | 标量调用的请求长度及 `0 < 返回 < 请求`；按 FD 保留每条配对记录 |
| `unknown_vector_request_calls` | 向量/消息调用未读取 iovec 总长，`requested_bytes=null`；绝不把 `vlen` 当字节数 |
| `requested_length_coverage_complete` | 仅无未知请求、无跨窗未配对时成立；它不是“没有短写”的判断 |
| `scheduling` | 每 250ms 读取线程 schedstat 与自愿/非自愿切换；按 TID+start_ticks 汇总观测增量。短命线程及消失后的尾部无法完整观测，明确是下界 |
| `runqueue_wait_available` | 仅 `kernel.sched_schedstats=1` 时可解释等待量；不擅自启用系统开关 |

采样窗会包含控制器握手的额外时间，完整 enable/disable/stop 发送/确认时间与负载 CPU 窗口均保留。schedstat 的 before 在 perf 初始化前、after 在 disable 后，范围更宽；观测增量是此线程观测区间的下界，不能视为业务窗口进程 CPU 的下界。perf script 实测打印六位小数秒；`*_ns` 只是单位换算，实际小数位数另行记录，不能据此宣称纳秒精度或亚微秒排序。采样 CPU 或吞吐变化不能直接当产品收益。现有功能回归中的强制短写、Pending、取消后续写及半关闭是正确性证据，与真实 TCP 调用的短写频率分别报告。

纯解析回归也只在 Linux 测试机执行，先进入三个 profile 脚本所在目录：`python3 -m unittest test_profile_parse.py`。本机/CI仅对这些 Python 文件进行 AST/编译检查，不执行负载或解析测试。

## 容量转换与独立因素复算

VMess的`0/64/256/0`、大请求转小请求及反复切换测量见[capacity_transition.md](capacity_transition.md)。运行测试只在授权Linux机器，原始JSON必须按字节保存，不能重新序列化后再宣称哈希一致。

离线`capacity_analyze.py DIRECTORY --csv FILE.csv --json FILE.json`读取完成的`capacity-transition/`目录，核验12试次、原始文件摘要、逐连接序号、每批16条连接屏障、采样及试次时间顺序、CPU/RSS/p95与工作量相等。输出18行逐试次逐档数据和三轮配对摘要；内存数值门槛来自本轮预先声明的工程筛查容差，不是通用产品标准，也不代替功能、吞吐或尾延迟验收。

离线`factor_analyze.py CAPTURE/results.json NEW_OUTPUT --mode full|paced --protocol vmess|ssr --before-sha256 SHA --after-sha256 SHA`处理本轮六次AB/BA/AB独立因素数据。保留同目录`manifest.json`、`status.json`、`tool-identity.json`及每个标签的`result.json`、`server.conf`、`U-samples.json`、`D-samples.json`。工具只读取证据，不启动产品或负载；输出`trials.csv`、`pairs.csv`、`summary.json`。

`groups`包含全部窗口，定速CPU结论须另核`eligibility`的双方合格配对数量和实际速差。三轮各窗p95中位数与合池p95分别保存。四角色RSS可由周期采点复算；旧归档未保留全窗首末CPU端点，其周期样本只证明已观测区间增量下界，不能独立复算全窗CPU秒或精确elapsed。新版采集器保存`resources.endpoints`，分析器存在端点时验证CPU差、进程身份、周期采点范围、host计数和elapsed，输出`cpu_endpoints_verified`；旧归档标记false，不补造数据。各进程顺序读取且first早于started、last晚于finished，因此不是同时快照或完全对应有效载荷窗口。二进制摘要与操作者提供的已验证摘要相连，离线工具不会打开远端ELF路径。本轮因素试验没有direct控制，是两个soo版本的因素比较，不能用来宣布对soga全面领先。现行标准见[当前性能验收目标](../../docs/PERFORMANCE_TARGET.md)；历史输出中的CPU减半字段保留原义，不再作为当前验收门槛。

资源证据回归只在授权Linux测试机执行：在本目录运行`python3 -B -m unittest -v test_factor_resources.py`，覆盖端点复算、旧归档兼容、CPU/时间篡改、进程替换、PID重复、host差值及采点越界拒绝。

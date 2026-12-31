# Linux VMess 大请求转小请求测量

用独立 release 程序对照接收缓冲策略，观察大请求后的 RSS、连续小请求后的 RSS 和反复切换时的 CPU 时间。仅运行于指定 Linux 测试机。客户端、目标、控制器和服务端在同机竞争资源。持续大流量的吞吐及 CPU 秒/GiB 继续用 [run.py](run.py) 独立测量，不能把本工具的 Python 请求耗时并入满载或定速结果。

## 输入与运行

使用 Python 3.10 及以上标准库。将 `capacity_transition.py`、`auxiliary.py`、`run_test_bundle.py` 放在同一目录。后两者提供会话、目标、采样、清理及文件写入方法。导入不会启动测试包。准备独立工作目录及与 [auxiliary.py](auxiliary.py) 相同的 `manifest.json`，文件必须只有以下四项。把示例路径与摘要替换为本次实测文件的绝对路径和 SHA256。

```json
{
  "before": {"path": "/absolute/soo-before", "sha256": "旧版摘要"},
  "after": {"path": "/absolute/soo-after", "sha256": "新版摘要"},
  "mihomo": {"path": "/absolute/mihomo", "sha256": "独立客户端摘要"},
  "runner": {"path": "/absolute/run.py", "sha256": "已审阅的run.py摘要"}
}
```

```sh
python3 -B tests/performance_ab/capacity_transition.py /absolute/experiment --cycles 8 --small-requests 3 --timeout 1800
```

默认参数如上。`--cycles` 范围 1–32，`--small-requests` 范围 3–8。每次重测使用新目录。已有 `capacity-transition/` 会拒绝执行。两版应只差待测策略，客户端及配置保持一致。脚本校验清单和文件摘要，版本差异须由操作者按提交核对。

`--timeout` 为整组运行的协作式期限，范围 60–7200 秒。固定 RSS 窗口共需 390 秒，另需建连、传输与回收时间。过短期限会导致失败。SIGTERM、SIGINT、SIGHUP 和超时在操作边界处理，已开始的就绪等待、采样或套接字操作会先返回。使用测试专用 systemd 单元，设置 `KillMode=control-group`，为外层运行期限和停止等待留出清理时间。不能依赖进程本身处理 SIGKILL。

## 实验顺序

复用 `run_case` 的回环 mock 面板、合成账号、VMess TCP、AES-128-GCM、关闭 padding、独立 Mihomo 与隔离账本。分两组，每组均按旧→新、新→旧、旧→新执行三轮，共 12 次全新服务进程。

| 试次标签前缀 | 连接数 | 用途 |
|---|---|---|
| `vmess-256-` | 0 → 64 → 256 → 0 | 保留前 64 条连接直至最终关闭 |
| `vmess-64-` | 0 → 64 → 0 | 新实例单独观察 64 条连接全部关闭后的余量 |

两组的 64 连接结果分开报告。每次增加连接时每批最多 16 条，每条新连接先完成一次 32 KiB 上传，之后全部连接再各上传一次。上述操作记录在 `ramp`，不计入下面各阶段的 CPU。每一轮请求覆盖全部连接，完成全部应答后才开始下一轮。U 表示 32 KiB 上传，目标校验完整请求并返回含身份和序号的 17 字节 ACK。P 表示 32 字节请求，目标和客户端逐字节校验，完整回显含身份和序号。设 C 为 cycles，S 为 small-requests。

| 阶段 | 每连接操作 | 静默采样前的动作 |
|---|---|---|
| `large` | 连续 C 次 U | 保持最后一次 U 完成后的状态 |
| `small` | 连续 C × S 次 P | 在第 1、2、3 次 P 全部回显后额外记录瞬时资源、实际连接数及小包延迟 |
| `alternating` | 重复 C 次，每次 1 个 U 后紧跟 S 个 P | 记录反复切换后的小请求状态 |

每个阶段完成后、起始零连接、关闭后零连接各静默 5 秒，250 ms 间隔采集 20 点。共 78 个窗口、1,560 点，采样前后核验目标实际连接数。静默期间不发送额外保活请求。下一阶段首轮请求校验上一窗口后的全部连接，交替阶段之后另发一次全量 P 验活，单列 `post_window_echo`。会话请求间隔达到 12 秒即失败。各档共 18 次大→小转换观测，每次有 3 个瞬时检查点。默认两种顺序每连接各有 8 次 U 和 24 次 P，合计 147,456 次活动阶段操作，建连、预热和额外验活另计。

## 结果与复算

`capacity-transition/manifest.json` 保存输入、三个脚本摘要、参数及 CPU 时钟频率。`status.json` 记录进度和进程组清理，`results.json` 只累积完成的试次。`target-errors.json` 记录目标校验异常。每个标签目录保存本次配置、面板请求、日志、`result.json`、逐请求事件和 RSS 原始采点。结果中的 `file` 相对标签目录，`sha256` 对应原始文件字节，`count` 为 JSON 数组长度。重新序列化时格式变化会影响摘要，归档应保留原始字节。脚本退出 0、`state=complete`、12 个有效试次、24 个已回收子进程且无目标错误才可汇总。失败试次不自动重放。

- `initial`、`closed` 及每阶段 `window` 的 `rss_median_kib` 为当窗 20 个点的中位数，检查所有 `start_ticks` 不变。`server_delta_kib_per_connection` 为服务端当窗中位数减本试次初始值后除以连接数。`server_rss_drop_after_small_kib` 为大请求后减小请求后，负值表示增加。`server_close_residual_kib` 为关后减初始。按组、档位、版本先逐行计算，再报告三轮中位和同轮差值。
- `cpu_seconds` 只在活动阶段的 `start` 至 `end` 读取进程 CPU 差值。`target` 同时包含 Python 控制器、客户端驱动和目标线程，`mihomo` 独立。比较 `grouped_server_cpu_seconds` 与 `alternating_server_cpu_seconds` 前核对请求有效载荷、回显载荷与 ACK 字节数相等，不含 5 字节请求头。两种顺序间有静默窗和额外采样差异，CPU 还受系统计时粒度及后台任务影响，短窗可能为零。只能作为交替开销的同机观察。
- `small_echo` 和 `upload_ack` 均为已建立连接上调用发送前至完整校验应答后的时间。原始事件用 `ack_monotonic - sent_monotonic` 换算成毫秒。p95 取升序下标 `(n - 1) * 95 // 100`。按连接复核 `sequence` 从 1 连续递增，先读 `ramp`，再按三个阶段的 `events` 和 `post_window_echo` 读取。线程池排队、组包和建立连接未计入回显延迟。

本实验关注大容量接收缓冲在连续小帧后的收缩。每条应用请求可能由多个协议帧承载，应用请求次数不能证明恰好出现三次不超过 1 KiB 的认证帧。容量达到 8 KiB 时向 2 KiB 收缩的精确条件依赖协议层单元测试。进程 RSS 包含分配器保留、其他缓冲和运行时开销，不能由 RSS 判断具体分配容量、释放次数或内存泄漏。

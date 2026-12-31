# Linux 正式 soga 与 soo 同场证据复算

`final_analyze.py` 只核验一批固定条件的原始证据。使用 Python 3.10 或更高版本和同目录的 `factor_analyze.py`。脚本不启动业务程序，不导入运行器。退出成功表示原始数据满足本工具的结构和算术检查。是否满足[当前目标](../../docs/PERFORMANCE_TARGET.md)仍需逐项审查可重复性、实测速差及本页末尾列出的单独证据。

## 固定输入

- 用已核验的最终组合版本 Linux 正常 release ELF，在同一台机器、同一次开机内顺序运行[正式夹具](README.md)。满载使用 `run.py`，定速使用 `paced_run.py`，各用独立新目录和 `--duration 30 --rounds 3`。不加采样器。两份 `manifest.json` 中 `soo`、`soga`、`mihomo`、`load` 的绝对路径和 SHA256 均须相同。定速另含 `paced`，固定为每个 worker 每秒 24 块。其他速率另批保留，本文工具不把它们混算。
- 每个模式先做一次直连 U、D，再按 VMess、SSR 各三轮。第 1、3 轮 soga 先，第 2 轮 soo 先。每个实例依次执行 U、D。每个模式 12 个代理实例、24 个代理窗口和 2 个直连窗口。满载每个实例另有 U、D 各 3 秒预热及一次 100 个空载探针。
- 保留两目录根下 `manifest.json`、`status.json`、`results.json`。保留各 `direct` 和 12 个原始实例子目录下的 `result.json`、`U-samples.json`、`D-samples.json`，所有代理实例的 `client.json`、`server.conf`，以及定速所有子目录的 `paced-result.json`。共 66 个满载文件和 79 个定速文件。只处理该夹具的回环合成配置。运行日志、单元退出、进程身份和服务快照应另外留存。
- 对失败、缺失、没有 CPU 端点的历史数据或其他矩阵，脚本会拒绝生成正式比较。原始失败与部分结果仍需单列留存。业务有效但定速不合格的窗口继续纳入原批描述性汇总。

## 在测试机生成受信清单

预先从发布构建和独立核验记录取得两个完整 Git 提交、五个 ELF、四份实际运行或编译工具源码的绝对路径与 SHA256。下列环境变量由操作者显式提供。`SOO_SOURCE_SHA` 对应测试版本，`TOOLS_SOURCE_SHA` 对应四个工具文件所在的同一源码版本。清单生成只读取文件，不推断文件名，不执行二进制。保留原始 LF 字节和原 JSON 格式。

```sh
umask 077
python3 -B tests/performance_ab/final_analyze.py "$FULL_DIR" "$PACED_DIR" "$IDENTITY" \
  --inventory --source-sha "$SOO_SOURCE_SHA" --tools-source-sha "$TOOLS_SOURCE_SHA" \
  --elf soo "$SOO_ELF" "$SOO_SHA256" --elf soga "$SOGA_ELF" "$SOGA_SHA256" \
  --elf mihomo "$MIHOMO_ELF" "$MIHOMO_SHA256" --elf load "$LOAD_ELF" "$LOAD_SHA256" \
  --elf paced "$PACED_ELF" "$PACED_SHA256" \
  --tool run.py "$RUN_PY" "$RUN_PY_SHA256" --tool paced_run.py "$PACED_RUN_PY" "$PACED_RUN_PY_SHA256" \
  --tool load.go "$LOAD_GO" "$LOAD_GO_SHA256" --tool paced.go "$PACED_GO" "$PACED_GO_SHA256"
```

命令将新建 `$IDENTITY`，核对五个 ELF 文件头、九个文件原始字节的 SHA256 和两份运行清单，逐项计算以上 145 份原始证据的 SHA256。通过独立可信通道记录输出的 `identity_sha256`。保留清单原始字节并私下传回。不要用刚收到的待验文件自行生成预期摘要。该步骤无法单独证明构建来源、运行中 PID 对应的实际 ELF、采集前的文件可信性或服务清理结果。

## 离线复算

指向解包后的两个证据目录和独立取回的清单。输出目录必须尚不存在。离线端不读取清单内的远程路径。

```sh
python3 -B tests/performance_ab/final_analyze.py "$FULL_DIR" "$PACED_DIR" "$NEW_OUTPUT" \
  --identity "$IDENTITY" --identity-sha256 "$IDENTITY_SHA256"
```

| 输出 | 口径 |
|---|---|
| `summary.json` | 源码提交、原始清单与程序和工具摘要、行数、四向等速合格轮次、限制。仅三对双方均合格时填 `three_pair_cpu_seconds_per_gib` |
| `trials.csv` | 48 个代理窗。每窗吞吐、校验字节、计时、探针、角色 CPU 和 RSS 及采样最大间隔 |
| `direct.csv` | 4 个独立直连窗，仅有目标与负载进程 |
| `idle.csv`、`idle_pairs.csv` | 满载的 13 组空载样本摘要及 6 组代理配对，空载每个实例只计一次 |
| `pairs.csv` | 24 组代理配对。每轮分别列两侧原值、soo 减 soga 的差、比值、百分比变化、先后顺序和定速资格 |
| `comparisons.csv` | 完整三轮描述性汇总。聚合分别为各侧中位数、RSS 采样峰值最大值、延迟合池 p95。定速不足三对仍列原始三轮汇总和 `eligible_pairs`，不能用于认定同速达标 |

`ratio` 为两侧分别按 `aggregation` 聚合后做 soo / soga。`median_of_pair_ratios` 是三次逐对比值的中位数。零分母时相应比值留空。每个延迟窗口及完整合池的 p95 都按有序样本下标 `floor((n-1)*0.95)` 计算。三轮点值和逐对方向均需审查，不以舍入、单次小差值或未发现显著差异认定通过。

## 复算边界

- 满载每块 4 MiB，按成功字节及实测时长计算有效吞吐，完整块收尾计入，探针额外回收单列。原工具只保存块汇总与新连接首回显样本，无法重建逐块时间、已有连接或 scheduled 延迟。
- 定速每窗重算 5,760 块、各 120 次新建和已建探针，核对每项计划、执行和完成时间、service 与 scheduled 分布、迟发及尾部。漏过一个 worker 周期按迟发至少 41,666,666 ns 计算。有效业务、漏过周期数为零、收尾不超过该周期才有等速资格。仍须检查每轮实际 Mbps 差和资源窗口偏差。
- 角色 CPU 由端点 CPU 秒按 `clock_ticks_per_second` 还原整数 tick 后取差，核对原始 CPU 秒及单核百分比。CPU 秒/GiB 分母为 `verified_bytes / 2**30`，单核百分比分母为资源采集时长。采集端点按进程顺序读取，无法视为同时快照。RSS 均值和采样峰值由原周期采点复算。满载 CPU 不能替代同速 CPU。
- 只认定所保存的发生器校验与计数。原始流量、上传 ACK 字节、控制管道握手和全部连接失败类型未逐项保存。并发连接内存、大帧转小、调度、故障恢复、计量、限速、Redis、互通、长期稳定性及既有服务状态另验。单核同机结果仅适用于该测试条件。

合成证据回归只在已授权 Linux 测试机执行。

```sh
cd tests/performance_ab
python3 -B -m unittest -v test_final_analyze
```

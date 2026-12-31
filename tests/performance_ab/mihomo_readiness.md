# Linux 性能夹具的 Mihomo 启动检查

适用于 `run.py` 的主客户端和 `auxiliary.py ratelimit` 的独立不限速客户端。两者分别在试次目录及其 `unlimited-client/` 子目录启动。每个目录只用于一次启动。更新夹具后按新文件计算清单中的 `runner` SHA256，并保存本次使用的工具摘要。旧结果和旧清单原样保留。

## 启动条件

已核对独立客户端 Mihomo 提交 `ca6e5aaabafba3bd5fe40d9bec90dd244695bbe5`。该版本的 `main.go:72,216,231–233` 注册 `-post-up`，在 `hub.Parse` 返回后调用 `cmd.ExecShell`。`hub/hub.go:104` 进入配置应用流程，`hub/executor/executor.go:107,119` 先更新监听，再调用 `tunnel.OnRunning`。只探测端口无法确认这一步已经完成。

Linux 的 `common/cmd/cmd.go:39–51` 使用 `sh -c` 并继承工作目录。`main.go:131` 调用的 `constant/path.go:62–64` 只设定配置根目录。夹具用原四参数 `spawn` 指定各自工作目录，保留 Mihomo 为直接子进程。固定 shell 命令在该子进程的 shell 内设置 `SOO_TEST_MIHOMO_READY_FILE=./post-up.ready`，以 `umask 077` 创建标志，禁止覆盖已有文件。目录名不拼入命令，父进程环境不变。

启动等待沿用 25 秒总预算，从创建子进程返回后计时。每轮检查子进程存活、完整标志、回环 mixed TCP 连接和探测后存活。TCP 单次最多 200 毫秒，轮间最多等待 100 毫秒，二者均受同一个截止时刻约束。标志必须逐字节等于 `soo-test-mihomo-post-up-v1` 加一个 LF。启动前已有标志会拒绝启动。写完检查记录后再次核对进程存活，才将客户端交给原业务流程。没有额外的业务预热、重试或测量窗口。

## 原始记录

每个客户端目录的 `mihomo-readiness.json` 单独保存启动信息。时间均为 `time.monotonic_ns()` 的纳秒值。

- `started_ns` 记录启动前检查，成功创建进程后有 `pid`、`wait_started_ns` 和 `deadline_ns`。`mixed_port` 为本次回环 TCP 端口。
- `polls` 按轮列出 `post_up`（`missing`、`empty`、`partial`、`invalid`、`complete`）和 `post_up_checked_ns`。完成 TCP 探测后记录 `tcp_errno`（0 表示连接成功）及 `tcp_checked_ns`，进程仍存活时记录 `alive_checked_ns`。失败或超时的最后一轮可以不完整。
- 成功要求 `stage=ready` 且没有 `failed_ns`。同轮必须为 `complete`、`tcp_errno=0`，`ready_ns` 等于本轮 `alive_checked_ns` 并早于 `deadline_ns`。启动记录须与对应试次的业务结果和清理记录一起核验。
- 失败时保留 `stage`、`failed_ns`、`error_type`、`errno` 和当时已知的 `returncode`。预定义的失败类别另见 `reason`。退出或外层中断继续抛给原调用方。没有可写证据或缺失记录不能认定通过。

比较第一次 `tcp_errno=0` 和第一次 `post_up=complete` 的时间时，只能解释为轮询观察差。日志不能据此确定历史 EOF、连接重置或丢包的原因。检查不核对监听 socket 的进程归属，也不验证 UDP 监听或上游转发。真实 SOCKS 请求、载荷和 UDP 回包仍由各自业务测试核验。

## 夹具回归

仅在授权 Linux 测试机执行，使用临时目录、回环监听、`sh` 及受控时钟，无需安装代理服务。

```sh
cd tests/performance_ab
python3 -B test_mihomo_readiness.py -v
```

六项回归验证标志内容与特殊目录名、跨轮条件不可拼接、残留文件、探测前后及业务开始前的进程退出、截止时刻和外层超时。真实客户端冷启动另以固定的 Mihomo 二进制与相同负载逐次核验。夹具回归不计入性能比较。

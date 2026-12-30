# Linux soo / soga A/B

本夹具只测合成用户、模拟 SSPanel 和 IPv4 回环 TCP。运行同一份独立 Mihomo，分别测 VMess AES-128-GCM 与 SSR chacha20-ietf / auth_aes128_sha1 / tls1.2_ticket_auth。不访问真实面板，不切换已有服务。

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

## 复算本次归档

本次完整结果见 [性能报告](../../docs/PERFORMANCE_AB_ACCEPTANCE.md)。已下载、校验和提取的受限证据位于本地忽略目录，运行以下命令可复算三轮汇总并生成 CSV：

```sh
python tests/performance_ab/analyze.py .local/performance-ab/evidence/formal/results.json .local/performance-ab/report
```

该命令验证样本数量、成功字节与完整块数、实际耗时吞吐以及延迟 p95；不重新向远端发起负载。

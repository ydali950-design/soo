# Linux SSR 原生 UDP 运行验收

此工具只检验一次独立的 IPv4 回环运行。正常发布的 soo 进程使用合成面板、独立端口和新账本。独立 Mihomo 将 SOCKS5 UDP 请求发给 SSR 节点。测试不接触现场服务、客户端网络设置或真实账户，无需 git 或 rustc。

## 输入与执行

使用 Linux Python 3、标准库 `sqlite3`、iproute2 的 `ss`，允许读取测试子进程的 `/proc/PID/{exe,stat,status}` 和进程组成员。将 `ssr_udp_check.py` 与 `udp_check.py`、`auxiliary.py`、`run_test_bundle.py` 放在同一目录。与性能测量串行执行。

`DIRECTORY/manifest.json` 恰含 `soo`、`mihomo`、`runner` 三项。每项恰含 `path` 绝对路径和 `sha256`。提供已独立核验的正常 release ELF、独立 Linux Mihomo ELF 和本项目 `tests/performance_ab/run.py`。工具实际导入运行器，输入必须可信。构建类型和提交到 ELF 的来源关系由外部构建记录证明。

```sh
python3 -B tests/performance_ab/ssr_udp_check.py DIRECTORY --timeout 120
```

新建 `DIRECTORY/ssr-udp-functional`，已有目录拒绝覆盖。总工作时限默认 120 秒，可选 30 至 600 秒。信号与总时限在检查点处理，等待中的启动、网络操作、清理各有单独时限。外部单元需预留清理时间。

## 数据路径

- 复用 `run.py:run_case` 的 `ssr`、`soo` 分支。程序通过 `run -c` 启动，代理为 `chacha20-ietf`、`auth_aes128_sha1`、`tls1.2_ticket_auth`。客户端 `udp=true`，服务端 `udp_proxy_protocol=false` 关闭额外的 PROXY 头解析。面板普通用户为 7，承载账户为 900001。数据身份和上报约定见 `tests/support_runtime/mod.rs`。
- 为服务端和客户端混合端口分别同时预留回环 TCP 与 UDP，在对应进程启动前释放。运行前后检查两进程 PID、启动标记和实际 `exe` 文件及摘要。两次用 `ss` 核实 SSR 同端口的 TCP 与 UDP 监听只归该服务端 PID，停机后确认监听已释放。
- 复用 `udp_check.py` 的 SOCKS5 UDP ASSOCIATE、端点编码和控制连接存活检查。单次关联依次发送 1、1200、8192 字节，每包最多 10 秒，不自动重发。序号依次为 1、2、3，首字节为序号，剩余各字节按零基下标 `i` 计算 `(i * 17 + sequence) % 256`。目标核验回环来源和完整载荷后逐字节回传。客户端核对 SOCKS 中继来源及完整数据报，包括 RSV、FRAG、ATYP、目标地址、端口和全部载荷。三包后额外观察 50 ms 内是否收到多余数据报。
- 流量按两个方向各 9,393 字节应用载荷核验，不计 SOCKS 和外层协议开销。保持 `submit_interval=60` 和正常 SIGTERM 最终上报。由 soo 向合成面板发送 `/mod_mu/users/traffic`。工具只检查请求、查询合成账本并由原面板处理响应，不手工补发或重放。

## 上报与证据

按 `src/daemon.rs::report_once` 和 `src/journal.rs`，每个非空批次在发请求前已提交为 `sending`。面板在返回确认前以 `mode=ro` 读取同一 SQLite 文件，逐项核对该批次的 `user_id`、`u`、`d`。仅接受用户 7。保存解析后的 `data`、原始正文的UTF-8字符串 `body_json`、字节长度和SHA256，不另外写正文文件；非空批次号须依次对应唯一的 `traffic_acknowledged` 日志。允许周期和停机期间分批，按所有批次精确求和。空心跳 `data=[]` 单列，不要求其有批次号。确认正常停机且同一账本的 `batches` 和 `traffic` 两表均空。

- `verified-manifest.json` 保存已验证的三项输入和四份脚本的身份。运行结束复查输入。根目录 `result.json` 和 `status.json` 记录逐包状态、摘要、套接字来源、进程和监听快照、面板请求、发送中批次、确认批次号、关闭后账本统计及清理结果。
- `ssr-native-udp/` 保存独立配置、客户端和服务日志、面板请求摘要、原始运行器结果和账本。根结果的 `artifacts` 给出对应文件摘要。含合成配置的证据仅用于内部验收。
- 按 Mihomo、soo 顺序关闭独立进程组。TERM 后分别等待 5 秒和 25 秒，为 soo 的 20 秒最终上报时限预留时间。超时升级清理、异常退出、进程或线程残留均使验收失败。只有退出码为 0、`state=complete`、`valid=true`、三包均完整通过且上报与账本核对一致时才采信。失败时保留已有证据，不替换初次结果。

本项只证明合成用户的本地转发、计量和上报。它不覆盖真实面板最终扣费、重启、PROXY、吞吐或公网分片。历史 8192 字节在不同客户端路径的表现见 [UDP、计量与 IPv6 验收](../../docs/UDP_BILLING_IPV6_ACCEPTANCE.md)。回环成功不能证明既有网络路径的丢包问题已修复。

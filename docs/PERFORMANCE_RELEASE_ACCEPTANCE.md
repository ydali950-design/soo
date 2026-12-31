# 性能优化期间的功能验收

每项结果仅适用于下列源码、运行二进制及拓扑；不能把基线测试转用为未测优化版本的验收，也不替代与soga的正式性能对照。

## 正常release SSR UDP基线

`11dbab5a5ea75d06ad6d9c1969f0ec389a641b26`的正常Linux release，在授权测试机的独立网络命名空间IPv4回环中，与独立Mihomo完成原生SSR UDP测试。服务端组合为`chacha20-ietf`、`auth_aes128_sha1`、`tls1.2_ticket_auth`，本次不使用PROXY头。

| 有效载荷字节 | SOCKS5 UDP回包字节 | 目标收到的数据 | 客户端收到的数据 |
|---:|---:|---|---|
| 1 | 11 | 长度和SHA256一致 | 长度和SHA256一致 |
| 1200 | 1210 | 长度和SHA256一致 | 长度和SHA256一致 |
| 8192 | 8202 | 长度和SHA256一致 | 长度和SHA256一致 |

单关联、每个长度发送一次，无重发。模拟面板实际收到一条`/mod_mu/users/traffic`上报，合成用户7的上传/下载均为9,393字节；42字节正文与响应前SQLite的`sending`批次1一致，日志只有该批次的一次ACK。停止后同一SQLite文件的`batches`、`traffic`表为空，完整性检查通过。这里只证明本轮没有重复POST，**没有执行停止后重启**，不能据此宣称重启重放已验收。

soo和Mihomo收到TERM后均正常退出0，测试监听释放，无残余活进程；阶段和控制器unit退出。原四服务、六文件的前后及采集快照一致。主任务与独立审查者核验了29个归档成员、全部索引和业务文件摘要；独立复算还从载荷生成规则验证了实际发送与返回哈希。

身份与证据：

- CI `52838356240-1`正常产品ELF，11,630,456字节，SHA256 `9c959082407644e333e02591ab25a11670a2b9f822bcb89db7d0b19972a8e55f`；运行前后`/proc`可执行文件身份与发行包逐字节一致。未用测试专用ELF代替正常产品。
- 测量脚本提交`19f9cf8`，实传`ssr_udp_check.py` SHA256 `0064c7db974d311570b477c8faf9ce8f1c7ac50503a41ccc1b5c69a06f8d2cc8`。归档部分脚本为工作区CRLF，与Git blob仅换行不同，保留实传原始字节及摘要。
- 证据归档50,618字节，SHA256 `bda7f89eabd03b67fd05ab4c964553253aeb64e5560bed68c0feca3ae21dba28`；索引SHA256 `17bc34e75b154e81526461191d76cad43e51b04020e1531e94f31a170b79456f`。

边界：该测试不验证公网分片、IPv6、长期稳定性、生产账户扣费或Redis恢复，也不意味着此前公网8192字节路径差异已经消失。历史公网专项另见[UDP、账户与IPv6记录](UDP_BILLING_IPV6_ACCEPTANCE.md)。

## 真实Mihomo TCP跨Redis恢复

测试代码`50f244c`已集成主仓；纯编译及静态审查完成。首次Linux运行在首项VMess AES配置触及120秒总期限，退出101，0项通过；日志未记录内部等待阶段，尚不能归为产品故障。原测试的目标收齐16,201字节才回显；补修`88f85d8`已改为单次发送、目标逐段精确回显、客户端收满并行，增加阶段和超时字节诊断。每配置120秒总期限及原租约、计量、重启断言不变。补修已集成`bac9c6f`，纯编译CI `52957284379`通过，等待独立Linux运行，不将原失败归因于尚未证实的等待原因。

测试使用`runtime_mihomo`派生的`runtime_daemon_process_helper`进入真实daemon流程，**不是正常release产品ELF**。计划验证VMess两种算法、SSR和Trojan的TCP已有/新增连接、租约恢复与续期、实际HTTP上报及同账本重启不重报；本次未通过，不扩大为UDP恢复验收。失败运行的测试进程组已退出、未发送KILL，Redis正常TERM退出0、监听撤销；两个unit保留failed状态但MainPID=0且cgroup为空，原四服务和六文件未变。

失败证据26个成员、39,780字节，SHA256 `a6fb0b08dff8bd8bbc57027e60997243a170dad9c1a9f0268b01ef1dfaf6387e8`，索引SHA256 `7178e857182f8a2e9a9e82dd03a5aeb2ea3f97b576cb58dd80339b5d1bfd84c79`，本地逐成员核验通过。CI `52950432283`，测试ELF SHA256 `f5bed9a9453603139c303e17f18b803c7a92eb554fdc7b25dc1fe1a191f2ea7f`；测试包与正常产品ELF身份分别保存，不把打包成功当作验收成功。

## SSR拥有缓冲版本的VMess UDP首包失败

源码`5795942939be97554b43d7492ed5a15938b3121b`、纯编译CI `52948584239`的正常release ELF SHA256为`90c75a4206d46be988b930eed12c5fabdf9eeefb0daaaa886dfa6f07c4726258`。首次九阶段验收中，229项默认测试及两项库级Mihomo互通通过，34项可选测试未执行；正常release VMess UDP在首个AES/no-padding/1字节包超时10,013.257ms，目标未收到该包。相同关联后续1,200和8,192字节包、其余组合全部通过，结果11/12。控制器停止，未进入限速或性能窗口。

随后独立进行无strace观测和带strace追踪，各16个冷启动case、48包，按基线/改动版ABBA安排，每case独立目标。两轮均逐字节回显成功，PID/start_ticks与UDP socket inode归属稳定，UDP `NoPorts/InErrors/RcvbufErrors/SndbufErrors`无增加。追踪的16个首包完整往返链已独立复核。按strace调用时间戳，成功的UDP bind到首包sendto间隔21.237–45.463ms，sendto到对应recvfrom间隔5.930–8.170ms；未采集系统调用耗时，不能把这些差值直接当成完成时间间隔。观测器按send_started_ns到received_ns记录的完整往返为6.000–8.290ms，包含采样开销。两轮额外的`/proc`快照、独立命名空间和strace改变了启动时序；未复现不能反证首次失败，也不能宣称启动竞态成立或故障已修复。追踪未包含线程创建或Tgid证据，仅按已核socket inode和端点链路确认网络角色。

两位审查者分别逐成员核验以下归档和业务结果；观测脚本的`state.valid`只代表采集完成，本次零丢包另行核算，不仅依据该字段作结论。

| 证据 | 文件数 | 字节 | 归档SHA256 |
|---|---:|---:|---|
| 首次失败 | 187 | 132500 | `a1713a05ac5db6bb7ecd3143e5a91be9b3d2b1b690c566dcb5ffdf92a7ddcc9c` |
| 无strace完整观测 | 187 | 164795 | `2c00cf6f578edaf91f790219ba75ebd1267c1713e0ed4b29f64570a3798d5f89` |
| strace完整追踪 | 188 | 430331 | `bb6d7a7ce36f4105b562273689520bfeb589a9ded25f81a43f2c55323bf84e6b` |

原四服务、六文件前后一致；9个唯一临时unit均MainPID=0、cgroup为空，其中首次失败的stage/controller保留failed状态。相同源码和产物另以`owned2`重测完整九阶段，首轮证据不覆盖；重复通过或吞吐收益均不等于原稳定性问题已关闭。

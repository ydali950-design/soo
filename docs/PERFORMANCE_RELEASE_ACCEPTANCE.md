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

测试代码`50f244c`已集成主仓；纯编译及静态审查完成，Linux运行尚未开始。测试使用`runtime_mihomo`派生的`runtime_daemon_process_helper`进入真实daemon流程，**不是正常release产品ELF**。计划验证VMess两种算法、SSR和Trojan的TCP已有/新增连接、租约恢复与续期、实际HTTP上报及同账本重启不重报；不扩大为UDP恢复验收。

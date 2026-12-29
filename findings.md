# 核验事实

- 本地面板节点接口 `/mod_mu`，query `key` 认证；HTTP 200 不代表 `ret=1`。
- Trojan `sort=14`，`sha224uuid` 从原始 UUID 派生。原始 UUID 空值时订阅与节点接口不一致，必须拒绝，不猜密码。
- 用户 IP 个数限制字段 `node_connector`；`node_speedlimit` 单位 Mbps。限速合并为本项目明确规范：每用户、每节点上下行共享总限速。
- `forbidden_ip` 为逗号分隔 IP/CIDR；`forbidden_port` 端口段语法未由现有源码确认，首版只接受明确的单个端口列表，其余报不支持。
- `disconnect_ip` 是来源 IP 的逗号分隔列表，空值或 null 表示空列表。
- 流量为原始字节增量，倍率由面板处理。旧接口无去重且可能部分提交，不自动重试未知结果。
- 文档路由启用后首条命中；无匹配拒绝，明确关闭时直连。
- 参考协议 https://trojan-gfw.github.io/trojan/protocol 。使用标准 TLS 库，不自行实现密码原语。

## soga 测试机只读观察（已完成）
- 已连接用户授权的测试机。Debian 12 / Linux 6.1 / x86_64；两个 soga systemd 模板实例均 active/running，默认服务 inactive。没有 Docker/Podman。
- 两实例共用同一可执行文件，分别通过实际进程参数 -c/-b/-w/-r/-d 指定独立配置、黑名单、白名单、路由和 DNS 文件。进程环境未带应用配置变量。
- systemd 为 root 运行、Restart=on-failure、RestartSec=5、LimitNOFILE=999999；检查时 NRestarts 均为 0。这些仅为当前运行快照。
- 实际节点名称、地址与路径详情只保存在已忽略的 .local/soga-inspect/，未保存口令；未读取证书私钥正文。
- 实际版本 v3.2.0；两实例分别为 VMess 和 SSR，均对接 sspanel-uim/webapi。soo 当前 Trojan TLS 不能直接替代。
- 两实例均有用户同步及上报成功日志，日志 alive user 均为 0，不等同实际活跃连接数。未做实际代理请求或性能对比。
- 两实例 proxy_protocol/tunnel_proxy_protocol/redis_enable 均为 true；日志报告旧 Redis 字段转换、Redis 超时并暂停 IP 限制，未看到恢复事件。
- 两实例规则文件均为空，声明相同的按日期命名日志路径且均打开该文件；未核验实际写入行为。结束检查时 PID 不变且 NRestarts=0。
- 脱敏结果、差异和未验证项记录在 docs/SOGA_RUNTIME_REVIEW.md。

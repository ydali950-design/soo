# TCP 配额、路由和 DNS

[文档首页](README.md) · [配置参数](guide/CONFIGURATION.md) · [运行维护](guide/OPERATIONS.md)

本文说明当前实现，不代表完整 soga 功能替代。配置键区分大小写；示例是现有有效 `.conf` 的追加内容，面板地址、密钥和节点配置沿用原配置。实际测试范围和结果见 [Linux 验收记录](NETWORK_ACCEPTANCE.md)。

## 仅 TCP 跨节点连接数

```ini
user_tcp_limit=100
redis_tcp_limit_enable=true
redis_tcp_limit_addr=127.0.0.1:6379
redis_tcp_limit_db=0
redis_tcp_limit_tls=false
```

将 Redis 地址替换成各节点共同可达的 Redis；需要认证时配置 `redis_tcp_limit_password`，不要把真实密码提交仓库。

- `user_tcp_limit` 默认 `0`，表示不限制。正值总是执行本机每用户限额；启用 Redis 后同时执行共享限额。
- 每条物理入站 TCP 连接占一个名额；TCP 中承载 UDP 仍占一个。SSR 原生 UDP 不占 TCP 名额。
- TCP Redis 配置独立于 IP/速度 Redis。同一 Redis 数据库内，soo 节点按用户 ID 共同计数；不同面板应规划不同数据库。同组节点应填写相同上限。
- 零上限不创建 TCP 协调器，也不产生 TCP 配额键；显式启用 Redis 时，连接配置仍须有效。
- Redis 故障时已有连接保持，新连接执行本机上限；恢复后重新登记，不因恢复时超额踢掉旧连接。故障期间不能保证全节点合计不超过上限。
- soo 与 soga 的内部共享键不同，混跑不能构成统一 TCP 配额。
- 目前上限来自 `user_tcp_limit`，不是面板另行下发的每用户 TCP 字段。

## 路由文件

```ini
soo_routes=routes.toml
```

相对路径以主配置目录为准。`.conf` 未指定时读取同目录已存在的 `routes.toml`；初始空模板不启用路由。指定 `routes_url` 时优先使用远程，不回退被覆盖的本地文件。

```toml
enable = true

[[routes]]
rules = ["domain:example.test"]
protocol = "tcp"
health_check = false

[[routes.Outs]]
type = "redirect"
server = "192.0.2.10"
port = 0

[[routes]]
rules = ["*"]
health_check = false

[[routes.Outs]]
type = "direct"
```

`192.0.2.10` 为文档占位地址，使用前替换。重定向 `port=0` 保留原目标端口。

| 项目 | 行为 |
| --- | --- |
| 顺序 | 首条匹配生效；条内规则为 OR，`protocol` 与规则为 AND |
| 未匹配 | 路由启用时关闭请求；需要默认直连时显式添加最后一条 `*` |
| 规则 | `*`、子串、`full:`、`domain:`、`regexp:`、`ip:`、`geosite:`、`geoip:`、`port:`、`node_id:` |
| 节点规则 | 使用主配置的节点 ID，仍受所属条目的协议和前面条目顺序约束 |
| IP/GeoIP | 只匹配请求中已经是 IP 的目标，不先解析域名再做 IP 分流 |
| 出口 | `direct`、`redirect` |
| 选择 | `random`、`round_robin`、`ip_hash`、`user_id_hash`；不保证与其他实现哈希到相同出口编号 |
| 出站绑定 | `listen`、`listen_ipv4`、`listen_ipv6`、`listen_strategy`；单地址族绑定不向另一地址族兜底 |

尚未实现 vmess/trojan/ss/ssr/socks/http 代理出口、主动健康检查及向出口发送 PROXY protocol。配置这些功能会报错；现有接收 PROXY protocol 的能力不等于发送能力。域名规则使用请求目标，不是新增 TLS/HTTP 嗅探。

原生 soo 路由省略 `health_check` 表示关闭。迁移自动写入 `soo_soga_route_compatibility=true`，要求启用路由的每条规则明确 `health_check=false`，启动和后续刷新均检查，防止改变原配置默认健康检查语义。

## DNS 文件与地址族

```ini
soo_dns_rules=dns.yml
dns_strategy=ipv4_first
dns_cache_time=10
```

支持 `ipv4_first`、`ipv6_first`、`ipv4_only`、`ipv6_only`。`default_dns` 是逗号分隔的默认上游；空值使用系统 DNS。`.conf` 未指定本地文件时读取同目录已存在的 `dns.yml`；`dns_config_url` 优先远程。

新版 YAML：

```yaml
'https://dns.google/dns-query,tcp-tls://dns.google':
  strategy: ipv4_first
  rules:
    - 'domain:example.test'
```

旧版值为规则数组也支持，例如：

```yaml
'tcp-tls://dns.google':
  - 'domain:example.test'
```

规则支持 `*`、子串、`full:`、`domain:`、`regexp:`、`geosite:`。按文件顺序首组命中，组内上游按填写顺序尝试；命中组全部失败时结束解析，不回退默认组。没有规则命中时才使用默认上游，默认上游全部失败再回系统解析。旧版数组沿用全局策略，新版未填策略默认为 `ipv4_first`。

上游支持无前缀 UDP、`tcp://`、`tcp-tls://`、`https://`，以及域名、IPv4、带方括号的 IPv6 和非标准端口。DoT/DoH 检查服务器证书；连接 IP 与 TLS/HTTP 主机名分别处理。连接总期限覆盖 DNS，给后续连接预留时间；A/AAAA 分开等待，保留已成功的地址族。

成功解析缓存按配置分钟数保持，不由上游 TTL 延长；不缓存失败。`dns_cache_time=0` 与省略配置均使用默认 10 分钟，不表示关闭缓存。缓存、上游和规则在完整网络规则更新时一起替换。特殊域名按所用解析库处理，不能把 `.invalid`、`.localhost` 等当作普通公网 DNS 测试域名。

Linux 系统解析使用 `/etc/hosts`、`/etc/resolv.conf` 和异步 DNS，保留 search/ndots；不调用任意 libc NSS 模块，因此不包含 mDNS/LDAP 等自定义 NSS 服务。系统文件在每代首次使用时读取；只修改系统文件不会自动重建该快照，需要重启或实际更新网络规则。没有可用系统 nameserver 时不会改用内置公共 DNS。

## Geo 与更新

本地使用 `soo_geosite`、`soo_geoip`；相对路径以主配置目录为准。`.conf` 未指定路径且未启用远程更新时，启动会读取同目录已有的 `geosite.dat`、`geoip.dat`，运行后新建默认文件不会自动成为资源来源。这是 soo 的默认发现行为，不代表已经核实原 soga 的默认 Geo 路径。支持 V2Fly protobuf 数据中的整类 Geosite、IPv4/IPv6 GeoIP 和反向 GeoIP，不支持 Geosite 属性选择器。

自动更新通过 `geo_update_enable=true` 开启，默认关闭；`geo_update_interval` 单位小时，范围 1..8760，默认 24。`geo_site_url`、`geo_ip_url` 可覆盖下载地址。开启后远程来源优先本地，冷启动必须取得并验证有效数据。

路由和 DNS 远程每 60 秒检查，本地资源在面板同步后重读。路由/DNS/Geo 全部验证通过才替换同一代策略，任一失败均保留旧代；既有 TCP 连接不因此断开。远程请求有超时和大小上限，刷新独立于面板同步。旧代只保存在内存中，不是重启后可用的离线磁盘备份。

## 检查和迁移

```sh
soo check --config /etc/soo/soo.conf
soo check --migration-compat --config /etc/soo/soo.conf
```

预检会读取并验证已配置的远程网络资源，不请求面板或创建流量账本。本地配置和资源必须为普通文件，FIFO、目录、设备文件拒绝加载。

迁移会冻结明确提供的本地路由、DNS 和 Geo 文件，保存摘要并改写为目标配置目录内路径。原 soga 的默认 Geo 路径尚未核实，不自动猜测导入。远程正文不冻结，预检、启动及后续刷新均重新验证；配置含未实现行为会停止迁移，保留原服务。

旧迁移包曾移除 DNS 配置字段，单独替换二进制不会自动恢复旧字段或资源；需要按原配置重新整理。详细流程见 [迁移说明](../deploy/MIGRATE.md)。

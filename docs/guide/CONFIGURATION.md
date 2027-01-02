[文档首页](../README.md)

# 配置手册

本文按当前 `main` 源码说明 Linux 节点配置。公开包 `migration-20270102.2` 仍为预发布包，已有基础本地路由；本轮新增的独立 TCP 跨节点配额、路由扩展、DNS 分流、Geo 及对应迁移支持目前在 `main`，不要把本文全部参数直接用于该旧包。安装版本与升级方式见[安装手册](INSTALL.md)。

首次部署先选[协议与最小配置](PROTOCOLS.md)，面板侧设置见[面板接入](PANEL.md)。从 soga 转换现有服务请使用[迁移手册](MIGRATION.md)，不要直接用原配置覆盖 soo 配置。

## 配置格式与检查

推荐使用 `soo.conf`，每行一个 `key=value`。扩展名精确为 `.conf` 时按平铺格式解析，其他扩展名按 TOML 解析；字段名区分大小写，重复字段、未知字段和不支持的字段均拒绝加载。

- 支持空行、整行 `#` 注释、CRLF 和 UTF-8 BOM。行内 `#` 是值的一部分，不是注释。
- 在第一个 `=` 处分隔；键和值两端的空白会去掉。值不需要引号，也不执行 shell 或环境变量替换。`webapi_key=${KEY}` 不会读取环境变量。
- 布尔值只接受 `true` 或 `false`；数字字段只接受规定范围内的十进制非负整数，不能带单位后缀。
- 主配置上限 256 KiB。本地配置与网络资源须为普通文件；FIFO、目录和设备文件拒绝加载。
- 相对文件路径以主配置所在目录为基准。修改主配置后需重启对应实例；网络资源另有刷新机制。

替换示例中的面板地址、节点 ID，并配置密钥来源后执行：

```sh
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf
```

成功输出 `configuration_valid`。检查会解析配置、验证 Trojan 证书及已配置的本地/远程网络资源；可能访问资源下载地址，但不请求面板、不创建流量账本，也不验证密钥对应的面板权限。运行时才读取面板密钥环境变量。启动、日志和故障处理见[运维手册](OPERATIONS.md)。

下列表格的默认值全部指 **`.conf` 中省略字段时的 soo 默认值**，不是 soga 默认值或安装模板主动填写的值。

## 面板与节点

| 参数 | 默认值 | 值、范围与用途 |
| --- | --- | --- |
| `type` | `sspanel-uim` | 只接受此值 |
| `api` | `webapi` | 只接受此值；不支持数据库直连 |
| `server_type` | `v2ray` | `v2ray`、`ssr`、`trojan`；须与面板节点协议一致 |
| `node_id` | 必填 | `1..9223372036854775807`，每个进程一个节点 |
| `webapi_url` | 必填 | 面板 HTTPS 根地址，例如 `https://panel.example.invalid/`；不能带账号、密码、查询串、片段或 API 子路径 |
| `webapi_key` | 不内置 | 直接填写面板密钥；与 `soo_webapi_key_env` 二选一 |
| `soo_webapi_key_env` | `SOO_PANEL_KEY` | 密钥的环境变量名；只接受 ASCII 字母、数字、下划线。填写 `webapi_key` 时不使用此默认来源 |
| `check_interval` | `60` | 面板同步间隔，秒，`1..120` |
| `submit_interval` | `60` | 流量上报间隔，秒，`1..120`；正在线 IP 门槛也使用此周期 |
| `soo_request_timeout_secs` | `10` | 面板单次请求超时，秒，`1..60` |
| `soo_stale_secs` | `180` | 授权快照有效期限，秒，上限 `3600`；不得小于 `check_interval + 2 × soo_request_timeout_secs + 1` |
| `submit_alive_ip_min_traffic` | `0` | 在线 IP 上报门槛，KB，`0..18014398509481983`；`1 KB = 1024` 字节，详见下节 |
| `soo_allow_http_loopback` | `false` | 隔离测试用：允许面板地址为 HTTP 回环 IP；不允许任意公网 HTTP，也不能用 `localhost` 代替回环 IP |

推荐将密钥放入权限受限的服务环境文件，并在配置中只保留变量名：

```ini
soo_webapi_key_env=SOO_PANEL_KEY
```

环境文件的加载方式由服务配置决定，详见[安装手册](INSTALL.md)。soo 不会把任意同名环境变量当作配置覆盖项；不要把 soga 的环境变量覆盖行为直接套用到 soo。安装和运行 soo 不需要 `soga_key`，该授权字段也不是面板密钥。

### 在线 IP 门槛

以下内容加到已有配置中；若字段已经存在，修改原行，不要重复追加：

```ini
submit_interval=60
submit_alive_ip_min_traffic=30
```

每次采样统计该用户本窗口成功交付的上传加下载，合计达到 **30,720 字节**才上报采样时仍准入在线的 IP。同一用户的不同连接、不同来源 IP、TCP 和 UDP 合并计算；不同用户独立计算。等于门槛也达标。这不是每个 IP 单独达到 30 KB 的要求。

窗口在每次采样时清零，包括空窗口和 HTTP 上报失败；上一窗口达标不让下一空窗口继续达标。慢请求期间只保留最新待发快照，空快照同样覆盖旧快照，不补发已经失效的窗口。进程重启后在线窗口从零开始，已经关闭的 IP 不保留为历史在线记录。

设为 `0` 时保留每 30 秒不按流量门槛过滤的在线上报，不是停止上报。门槛只过滤在线 IP 报告，不改变连接准入、Redis 配额或流量计费；低于门槛的已交付流量仍计费。计费取走、恢复批次也不会重复增加在线资格。更多失败窗口细节见[平铺配置说明](../FLAT_CONFIG.md#在线ip窗口与失败处理)。

## 监听、超时与资源

| 参数 | 默认值 | 值、范围与用途 |
| --- | --- | --- |
| `listen` | `::` | 一个 IPv4 或 IPv6 地址，不带端口；默认监听 IPv4/IPv6 双栈。不接受 `all` 或地址列表 |
| `soo_listen_port` | 由面板下发 | 可选显式覆盖，`1..65535`；空值和 `0` 无效 |
| `soo_state_database` | `/var/lib/soo/traffic-<scope>.db` | 内部流量账本文件，不需要另装数据库服务 |
| `cert_file` | 未设置 | Trojan 必填，PEM 证书链文件；VMess/SSR 不加载它 |
| `key_file` | 未设置 | Trojan 必填，证书私钥文件；VMess/SSR 不加载它 |
| `tcp_timeout` | `120` | TCP 空闲超时，**分钟**，`0..10080`；`0` 不因空闲关闭 |
| `udp_timeout` | `2` | UDP 空闲超时，**分钟**，`1..10080` |
| `ban_private_ip` | `true` | 阻止回环、私网等目的地址，检查实际 DNS 结果及重定向后的目标 |
| `ssr_cid_limit` | 非 SSR 可省略 | 仅接受 `false`；SSR 必须显式填写 `false`，当前按来源 IP 限制，不提供设备数配额 |
| `soo_max_connections` | `4096` | 监听实例的并发会话预算，`1..65536`；TCP 与 SSR 原生 UDP 关联共用此预算 |
| `user_tcp_limit` | `0` | 每用户物理入站 TCP 数，`0..4294967295`；`0` 不限制，正值总是执行本机限制 |
| `soo_handshake_timeout_secs` | `10` | 入站握手超时，秒，`1..60` |
| `soo_connect_timeout_secs` | `10` | 目标连接总期限，秒，`1..60`，包含 DNS 解析预算 |
| `soo_max_udp_targets` | `32` | 单 UDP 关联的目标套接字上限，`1..256`，也适用于 SSR 原生 UDP |
| `soo_max_udp_sockets` | `256` | 监听实例共用的 UDP 目标套接字预算，`1..4096` |

端口的面板来源、SSR 的 TCP/UDP 双监听和端口更新行为见[协议手册](PROTOCOLS.md#监听端口由谁决定)。监听低于 1024 的端口时，服务须具备对应绑定权限，安装步骤见[安装手册](INSTALL.md)。

默认账本名中的 `scope` 由去掉末尾 `/` 的面板地址文本与节点 ID 计算。移动配置文件、修改端口或轮换面板密钥不改变该身份；修改面板地址文本或节点 ID 会影响它。不要删除旧账本或让两个实例共用同一节点账本来绕过启动错误。停止后检查待上报/待核对批次的方法见[运维手册](OPERATIONS.md)。

## 接收入站 PROXY protocol

| 参数 | 默认值 | 用途 |
| --- | --- | --- |
| `proxy_protocol` | `false` | TCP 接收 PROXY v1/v2 |
| `udp_proxy_protocol` | `false` | SSR 原生 UDP 每包接收 PROXY v2 DGRAM |
| `force_proxy_protocol` | `false` | 使已经开启的方向必须带头部；不会自动开启关闭的方向 |
| `soo_proxy_trusted_cidrs` | 空 | 逗号分隔的中转来源 CIDR；省略或空值不限制发送头部的传输对端 |

同端口直连与中转混用、强制要求头部的完整例子，以及声明 IP 的用途见[PROXY 模式](PROTOCOLS.md#直连与-proxy-头混用)。这些字段只控制接收，不会让 soo 向目标服务器发送 PROXY 头。

## Redis 共享限制

Redis 默认关闭。不使用 Redis 时仍保留本机用户来源 IP、连接数和限速检查。共享来源 IP 上限及用户/节点速率来自面板；不要把未支持的 `user_speed_limit`、`node_speed_limit` 当作 soo 本地覆盖项。

### IP、速度与总会话组

| 参数 | 默认值 | 值、范围与用途 |
| --- | --- | --- |
| `redis_ip_limit_enable` | `false` | 共享来源 IP 配额 |
| `redis_ip_limit_addr` | 未设置 | `host:port` 或 `[IPv6]:port`，必须显式端口；不用 URL 形式 |
| `redis_ip_limit_password` | 空 | Redis 密码，原样取值，不先做 URL 解码 |
| `redis_ip_limit_db` | `0` | 数据库编号，`0..9223372036854775807`；服务端还须支持该编号 |
| `redis_ip_limit_tls` | `false` | 使用验证证书的 Redis TLS 连接 |
| `redis_ip_limit_expiry` | `60` | 租约期限，秒，`10..120` |
| `redis_speed_limit_enable` | `false` | 共享用户上传加下载总速率 |
| `redis_speed_limit_addr` | 未设置 | 与 IP 组相同的地址格式 |
| `redis_speed_limit_password` | 空 | Redis 密码 |
| `redis_speed_limit_db` | `0` | 数据库编号，范围同 IP 组 |
| `redis_speed_limit_tls` | `false` | Redis TLS |
| `soo_redis_url_env` | 未设置 | 保存完整 Redis URL 的环境变量名，替代 IP/速度组的地址、密码、数据库、TLS 字段；不能混写这些连接字段 |
| `soo_redis_namespace` | 启用本组时必填 | `1..64` 个 ASCII 字母、数字、`_`、`-`；同面板的 soo 节点使用同一组，不同面板隔离 |
| `soo_redis_timeout_secs` | `3` | Redis 操作超时，秒，`1..10`；三倍超时必须小于本组租约期限 |
| `soo_redis_max_connections_per_user` | `0` | 每用户连接/关联总限额，`0..4294967295`；含 TCP 与原生 UDP 关联，`0` 不限制 |

IP 和速度同时开启时使用同一个协调器，地址、密码、数据库与 TLS 设置必须相同。只有总会话限额开启时，使用 `soo_redis_url_env` 并填写 `soo_redis_namespace`。只写连接信息、所有限制均关闭，不会建立协调器，但已填写字段仍做格式检查。

保留的旧 IP 字段如下。任一新 IP 字段出现，就整组选择新配置，不从旧字段补缺值；旧字段仍须合法。建议一份新配置只选择一套 IP 字段。

| 旧字段 | 对应新字段 | 默认值 |
| --- | --- | --- |
| `redis_enable` | `redis_ip_limit_enable` | `false` |
| `redis_addr` | `redis_ip_limit_addr` | 未设置 |
| `redis_password` | `redis_ip_limit_password` | 空 |
| `redis_db` | `redis_ip_limit_db` | `0` |
| `redis_tls` | `redis_ip_limit_tls` | `false` |
| `conn_limit_expiry` | `redis_ip_limit_expiry` | `60` 秒 |

例如，同一面板的 soo 节点共享 IP 和用户速度限制，密钥通过服务环境提供：

```ini
redis_ip_limit_enable=true
redis_speed_limit_enable=true
soo_redis_url_env=SOO_REDIS_URL
soo_redis_namespace=panel-one
```

这里的 `SOO_REDIS_URL` 是变量名。它的内容须为实际 Redis URL；不要把实际密码写入公开配置、日志或仓库。Redis 应采用专用容量预算和 `maxmemory-policy noeviction`，跨主机连接按部署条件启用认证与 TLS。

### 独立 TCP 组（当前 `main`）

| 参数 | 默认值 | 用途 |
| --- | --- | --- |
| `redis_tcp_limit_enable` | `false` | 将正值 `user_tcp_limit` 扩展为跨 soo 节点共享限制 |
| `redis_tcp_limit_addr` | 未设置 | 启用时必填；`host:port` 或 `[IPv6]:port` |
| `redis_tcp_limit_password` | 空 | Redis 密码 |
| `redis_tcp_limit_db` | `0` | 数据库编号，`0..9223372036854775807` |
| `redis_tcp_limit_tls` | `false` | Redis TLS |

TCP 组独立于前面的 IP/速度组。平铺配置下按同一个 Redis 数据库、用户 ID 共享计数，不使用 `soo_redis_namespace`；不同面板应分配不同数据库。同组节点填写相同的 `user_tcp_limit`。本组内部租约为 30 秒、超时为 3 秒，平铺格式没有对应覆盖字段，`soo_redis_timeout_secs` 不调整本组。

```ini
user_tcp_limit=100
redis_tcp_limit_enable=true
redis_tcp_limit_addr=127.0.0.1:6379
redis_tcp_limit_db=0
redis_tcp_limit_tls=false
```

该例的回环 Redis 仅适用于 Redis 在本机的部署；跨机器共享需改成各节点都能访问的同一服务。`user_tcp_limit=0` 不创建 TCP 协调器或 TCP 配额键，但显式启用时仍要求连接配置合法。

每条物理入站 TCP 连接占一个名额，包括 Trojan/VMess 的 UDP-over-TCP；SSR 原生 UDP 不占 TCP 名额。Redis 断连时已有连接保留、新连接按本机配额准入；恢复后重新登记，不因为恢复时超额踢掉旧连接。故障期间不能保证全节点总数不超过上限。

soo 与 soga 的 Redis 内部键不同，混跑不能组成统一配额。旧 soo 与新 soo 的共享元数据兼容性也需按组升级。详细操作和验收边界见[网络配置](../NETWORK_CONFIG.md#仅-tcp-跨节点连接数)。

## 路由、DNS 与 Geo（当前 `main`）

下表用于查找主配置入口。路由结构、DNS YAML、规则匹配、出口限制和刷新失败处理统一见[网络配置手册](../NETWORK_CONFIG.md)。

| 参数 | 默认值 | 用途与范围 |
| --- | --- | --- |
| `soo_routes` | 发现同目录已有 `routes.toml` | 本地路由；隐式空白/注释模板不启用路由 |
| `routes_url` | 未设置 | HTTP/HTTPS 远程路由，优先于本地来源 |
| `soo_soga_route_compatibility` | `false` | 迁移严格模式；开启的路由各条须显式 `health_check=false`，启动和刷新都检查 |
| `soo_dns_rules` | 发现同目录已有 `dns.yml` | 本地 DNS 分流文件 |
| `dns_config_url` | 未设置 | HTTP/HTTPS 远程 DNS 规则，优先于本地来源 |
| `default_dns` | 空，使用系统 DNS | 逗号分隔的上游列表；支持 UDP、TCP、DoT、DoH，准确写法见网络手册 |
| `dns_strategy` | `ipv4_first` | 也接受 `ipv6_first`、`ipv4_only`、`ipv6_only` |
| `dns_cache_time` | `10` | 成功解析缓存时间，分钟，`0..525600`；`0` 同样使用默认 10 分钟，不是关闭缓存 |
| `soo_geosite` | 发现同目录已有 `geosite.dat` | 本地 Geosite 数据；远程更新关闭时发现默认文件 |
| `soo_geoip` | 发现同目录已有 `geoip.dat` | 本地 GeoIP 数据；远程更新关闭时发现默认文件 |
| `geo_update_enable` | `false` | 开启远程 Geo 更新，远程来源优先本地 |
| `geo_update_interval` | `24` | Geo 更新周期，小时，`1..8760` |
| `geo_site_url` | 下方 Geosite 地址 | 可覆盖 Geosite 下载 URL |
| `geo_ip_url` | 下方 GeoIP 地址 | 可覆盖 GeoIP 下载 URL |

源码内置下载地址为：

```text
https://github.com/v2fly/domain-list-community/releases/latest/download/dlc.dat
https://github.com/v2fly/geoip/releases/latest/download/geoip.dat
```

默认本地文件在启动时发现；启动后新建原先不存在的默认文件，不会自动成为资源来源。显式本地路径缺失会失败，配置远程来源时不回退被覆盖的本地文件。路由与 DNS 远程每 60 秒检查，本地资源在面板同步后重读；路由/DNS/Geo 完整验证后才一起替换。更新失败保留内存旧代，不代表重启时具有离线资源备份。

## TOML 使用边界

仍支持 [VMess TOML](../../examples/config-vmess.toml)、[SSR TOML](../../examples/config-ssr.toml)、[Trojan TOML](../../examples/config.toml)。不要只改文件扩展名，须同时转换结构与单位。

| 平铺格式 | TOML 对应项 | 差异 |
| --- | --- | --- |
| `server_type=v2ray` | `[server] protocol="vmess"` | TOML 协议默认 `trojan`，平铺默认 `v2ray` |
| `listen`、`soo_listen_port` | `[server] listen` | TOML 是必填的 `IP:port`；`port_from_panel=true` 时端口必须为 `0` |
| `webapi_url`、`soo_webapi_key_env`、`node_id` | `[panel] base_url`、`key_env`、`node_id` | TOML 三项均须提供，密钥使用环境变量 |
| `check_interval`、`submit_interval` | `[panel] sync_secs`、`report_secs` | 都是秒，默认 `60` |
| `submit_alive_ip_min_traffic` | `[panel] submit_alive_ip_min_traffic` | 同名、同单位；正值使用 `report_secs` 窗口 |
| `tcp_timeout` | `[server] idle_timeout_secs` | 平铺默认 120 **分钟**，TOML 默认 120 **秒** |
| `udp_timeout` | `[server] udp_idle_timeout_secs` | TOML 省略时保留旧共享空闲时限行为；TCP 空闲设为 `0` 时须单独指定正值 UDP 时限 |
| `soo_state_database` | `[state] database` | TOML 必填；平铺可自动生成路径 |
| IP/速度 Redis 配置 | `[distributed]` | TOML 租约默认 30 秒，平铺默认 60 秒；TOML 的 `ip_limit`、`speed_limit` 默认均为 `true` |
| TCP Redis 配置 | `[tcp_distributed]` | 独立组；`url_env` 需提供有效来源，`namespace` 默认 `shared` |

配置对象均拒绝未知字段。完整兼容解释见[平铺配置说明](../FLAT_CONFIG.md)；网络 TOML 顶层入口与规则文件请按[网络配置手册](../NETWORK_CONFIG.md)使用。

## 尚不能直接填写的功能

soo 不接受 `forbidden_bit_torrent`、`submit_traffic_min_traffic`、`redis_speed_limit_sync_interval`、`user_conn_limit`、`user_speed_limit`、`node_speed_limit`、`nodes`、`tunnel_proxy_protocol`、`soga_key` 等字段。BT 检测、SSR 设备数配额、数据库直连和自动证书申请尚未实现。

迁移工具对已明确支持的旧字段转换、延期功能披露和拒绝条件，与产品直接读取 `.conf` 是两条不同入口。以[迁移手册](MIGRATION.md)的结果为准；不能把“迁移工具可处理某字段”理解为原字段可原样交给 soo。

# soo 的平铺配置

新配置采用 `.conf` 文件，每行一个 `key=value`；原 `.toml` 继续支持。字段区分大小写，不猜别名。整行 `#` 注释、空行、CRLF和UTF-8 BOM可以使用；值是等号后的原始文本，仅去除两端空白，不执行变量替换，不把值中的 `#` 或 `=` 当成分隔符，不需要引号。

示例：[VMess](../examples/soo.conf)、[SSR](../examples/soo-ssr.conf)、[Trojan](../examples/soo-trojan.conf)。[测试与审计记录](FLAT_CONFIG_ACCEPTANCE.md)。

这是soo配置格式与已实现功能的字段兼容，不代表完整soga功能复刻。未知项、重复项、未实现的功能和不支持的组合明确报错，日志只含行号、已知字段名和固定原因，不回显配置值。

## 字段契约

- `type=sspanel-uim`、`api=webapi`；仅支持此面板与接口组合。
- `server_type=v2ray|trojan|ssr`，分别使用现有VMess AEAD TCP、Trojan TLS、SSR多用户实现。`node_id`为单个正整数；多节点使用独立配置和独立进程。
- `webapi_url`、`webapi_key`；密钥也可改用soo扩展项`soo_webapi_key_env`指定环境变量名，两者不能同时配置。未写两者时使用`SOO_PANEL_KEY`，`check`不读取环境密钥或请求面板。
- `listen`只接收一个IP地址，省略为`::`，TCP/SSR UDP主动启用IPv4/IPv6双栈。端口默认从面板取得；`soo_listen_port`仅为旧部署兼容覆盖项，显式填写时范围1..65535，空值和0无效。不支持`all`或多地址列表。
- `soo_state_database`无需填写：Linux默认`/var/lib/soo/traffic-<scope>.db`，Windows默认`%LOCALAPPDATA%\soo\traffic-<scope>.db`。这是内嵌流量账本，不需要外部数据库服务。scope沿用面板根地址（去除末尾斜线）与节点ID的SHA-256；改端口、密钥或配置文件位置不会新建不同账本。已有显式路径继续使用，升级时不要删除；相对路径仍以配置文件目录解析。Windows自动路径要求LOCALAPPDATA为绝对路径。
- `soo_routes`指定本地路由，`routes_url`非空时优先远程；`soo_dns_rules`指定DNS规则，`dns_config_url`非空时优先远程。相对路径按主配置目录解析。未指定路径的`.conf`读取同目录`routes.toml`和`dns.yml`；空路由模板不启用。远程来源不会读取被覆盖的隐式本地文件。
- DNS支持`default_dns`、`dns_strategy`、`dns_cache_time`；Geo支持`soo_geosite`、`soo_geoip`、`geo_update_enable`、`geo_update_interval`、`geo_site_url`、`geo_ip_url`。格式和兼容边界见[网络规则](NETWORK_CONFIG.md)。
- `soo_soga_route_compatibility=true`由迁移工具写入，要求启用路由中的`health_check`显式为false；启动与后续远程/本地刷新持续执行，避免将soga默认开启健康检查悄悄改成关闭。
- `cert_file`、`key_file`映射TLS文件；Trojan必须填写。
- `check_interval`、`submit_interval`单位秒，范围1..120；分别默认60。`soo_request_timeout_secs`默认10，`soo_stale_secs`默认180，沿用现有约束。
- `submit_alive_ip_min_traffic`为在线IP上报门槛，非负整数，单位KB（1024字节），最大18014398509481983，缺省0。正值按`submit_interval`取窗，每个用户已成功交付的上传+下载合计达到门槛，才上报采样时仍准入在线的IP；同用户各连接/IP合计，TCP和UDP计入同一窗口。0保留原30秒全量在线上报。仅影响在线IP，不影响转发、用户准入/Redis限制或流量计费。
- `proxy_protocol`、`udp_proxy_protocol`、`force_proxy_protocol`均默认false；前两者分别开TCP/SSR原生UDP接收，force仅使已开启方向强制要求头部。来源名单不必填；可选soo扩展项`soo_proxy_trusted_cidrs`为逗号分隔CIDR，空值不限制来源。
- `tcp_timeout`、`udp_timeout`使用分钟，分别默认120、2；TCP为0时不因空闲关闭，UDP必须大于0，上限均10080分钟。旧TOML的`idle_timeout_secs`仍为秒，未指定独立UDP时限时保留旧共享行为。
- `ban_private_ip`映射目标内网阻止，soo缺省true；需要改变时明确填写。`ssr_cid_limit=true`尚未实现；SSR配置必须明确填写`ssr_cid_limit=false`，沿用当前按IP计数。
- `soo_max_connections`、`soo_handshake_timeout_secs`、`soo_connect_timeout_secs`、`soo_max_udp_targets`、`soo_max_udp_sockets`分别映射原server同名无前缀字段，默认值与范围不变。`soo_allow_http_loopback`仅用于隔离测试。

## 面板端口与更新

- VMess：节点`server`的端口段，存在`inside_port`时覆盖；`outside_port`仅为客户端外部端口，不作为监听端口。
- SSR：节点`soga_port`优先，否则从唯一`is_multi_user=2`承载用户的`port`取得；普通用户端口不参与监听。节点带参数时按已核验的`port=承载端口#外部端口|soga_port=监听端口`格式解析。
- Trojan：使用节点`server`里的单值`port`。现有资料对`port=a#b`方向不一致，自动模式明确拒绝推断，旧部署保留显式`soo_listen_port`。
- 自动模式冷启动缺少有效端口时返回`panel_listen_port_missing`，不会随机绑定端口。`check`验证配置、TLS和网络规则；配置了远程规则时会下载并验证，不查询面板或创建账本。
- 面板改端口后按同步周期更新：先绑定新TCP及所需UDP，成功后结束旧会话并释放旧监听，再启用新监听。计量器、账本和上报任务保持同一份，不重复上报。端口占用/权限不足时记录`listener_reload_failed`，保留旧监听，下次成功同步再次尝试；授权撤销和快照过期独立执行。
- SSR在运行中收到禁用或空用户快照时，即使承载端口不再下发，仍立即撤权。主配置中的显式监听端口不随面板变化。

## Redis

- 支持`redis_ip_limit_enable/addr/password/db/tls/expiry`和`redis_speed_limit_enable/addr/password/db/tls`。未开任何限制时不建立Redis连接；关闭某项不会顺带开启它。共享IP或速度关闭后，本机用户限制依然执行。
- 支持已核实的旧IP限制字段`redis_enable/addr/password/db/tls`及`conn_limit_expiry`。新IP字段任一出现时按文档优先新配置，不读取旧字段作回退；旧字段仍须格式正确。
- IP和速度共用一个协调器，两项同时开启时必须使用相同Redis地址、密码、数据库与TLS设置；不同服务配置明确拒绝。`soo_redis_max_connections_per_user`仍是连接/关联总限额。
- 仅TCP使用独立协调器：`user_tcp_limit`为每用户上限，范围0..4294967295，缺省0不限制；正值总是执行本机限额。`redis_tcp_limit_enable=true`再开启跨节点协调，并要求`redis_tcp_limit_addr`，可填`redis_tcp_limit_password/db/tls`。TCP组可以使用与IP/速度不同的Redis，默认按同数据库共享，不需要`soo_redis_namespace`。物理入站TCP连接计一个，TCP内承载UDP仍占一个；SSR原生UDP不占TCP限额。
- TCP共享键与soga不同。混跑soga与soo时不能合并TCP额度；同组soo应使用相同上限。Redis不可用时新连接按本机额度准入，已有连接保持；恢复后重新登记，不因恢复时超额主动踢掉已有连接，后续新连接执行共享上限。故障期间不能保证全节点总数不超过上限。
- 还可用`soo_redis_url_env`替代地址/密码等连接项，不能混写；该项只有启用限制时使用。`soo_redis_namespace`在启用时必须填写，同面板的soo节点共用，不同面板隔离；不与soga共享内部Redis数据格式。
- 单独启用`soo_redis_max_connections_per_user`时必须使用`soo_redis_url_env`；已有启用的IP或速度组时可沿用该组连接信息。只填写连接信息、各限制均未开启时不建立协调器。
- `redis_ip_limit_expiry`/`conn_limit_expiry`映射现有租约期限，默认60秒，范围10..120。`soo_redis_timeout_secs`默认3秒，范围1..10，三倍超时必须小于租约期限。
- 不支持`redis_speed_limit_sync_interval`配置，soo使用现有连续限速协调器；Redis故障仍按现有本机降级与后台恢复处理。
- 同一namespace的soo节点先统一升级，再启用独立IP/速度开关。旧版本无法识别不占IP名额的会话元数据，混跑会触发协调故障降级；更新后允许各节点独立选择开关。

## 不支持的配置

`tunnel_proxy_protocol`、`nodes`、数据库直连、自动申请证书、BT识别、SSR设备数等未实现配置不接受。原soga配置不能直接覆盖后启动；先对照上述字段整理，再运行`soo check --config soo.conf`。

## 在线IP窗口与失败处理

旧TOML在`[panel]`下使用相同字段`submit_alive_ip_min_traffic`；正门槛窗口使用`report_secs`。计数与流量账本独立，计费取走或恢复不会重置、重复增加在线资格；改门槛不改变账本scope。

每次计时器采样都清空在线计数，包括无人在线、未达标或上报失败的窗口。HTTP独立执行，最多保留最新待发快照，空快照也替换旧快照；慢请求不让流量跨多个正常采样周期累加，不补发失效窗口。单请求仍有20秒总期限和配置的请求超时，关闭daemon时一起取消。进程长时间停止调度不是硬实时窗口；计数在实际采样时清零。

IP集合沿用soo当前连接注册表：只报告采样时仍有准入连接的IP，不存储已关闭IP历史；报告发出后连接仍可自然关闭。启动、重启后的在线计数从0开始，计费账本保持独立持久化。已有旧迁移包移除了该字段的节点，在升级新程序后需重新配置所需门槛，升级二进制本身不会从旧备份自动恢复此值。

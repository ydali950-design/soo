[文档首页](../README.md)

# 协议与最小配置

soo 当前面向 Linux，支持下列三个已实现的入站组合；不是任意 soga 协议与传输的完整替代。本文按 `main` 说明。公开 `migration-20270102.2` 仍为预发布包，已有基础本地路由；新的 TCP 跨节点配额、路由扩展、DNS 分流和 Geo 目前仅在 `main`。选择程序版本时同时查看[安装手册](INSTALL.md)。

## 选择协议

| 协议 | `.conf` 的 `server_type` | 客户端与面板要求 | UDP 方式 | 边界 |
| --- | --- | --- | --- | --- |
| VMess | `v2ray` | AEAD、`alterId=0`、原生 TCP；AES-128-GCM 或 ChaCha20-Poly1305；用户 UUID | 固定目标 UDP，经 TCP 承载 | 不支持旧 MD5/alterId、MUX/XUDP、加密长度选项、无加密模式或 TLS/WebSocket 外层 |
| SSR | `ssr` | 多用户 `chacha20-ietf` + `auth_aes128_sha1` + `tls1.2_ticket_auth` | 原生 UDP，与 TCP 使用同一监听地址和端口 | 只支持此组合；按来源 IP 限制，未实现设备数配额 |
| Trojan | `trojan` | 标准 Trojan TLS；服务端证书与客户端校验名称匹配；客户端密码为用户原始 UUID | UDP-over-TCP，经 TLS 承载 | 需要自备有效证书；未实现 ACME 自动申请、XTLS、gRPC 或 WebSocket |

面板节点须使用已接入的 SSPanel `/mod_mu` 契约，节点 `type` 为 `ss-panel-v3-mod_Uim`。节点协议对应 `sort=11`（VMess）、`sort=14`（Trojan）、`sort=0` 或 `10` 且 `mu_only=1`（SSR）。精确 API 和字段见[面板接入](PANEL.md)。

每个 soo 进程承载一个节点 ID、一个入站协议；多节点使用不同配置和独立服务实例。用户、来源 IP 上限、速率及目的限制由面板同步，程序不会从客户端订阅链接猜测这些设置。

## 最小 VMess 配置

保存为 `soo.conf`，替换面板地址与节点 ID，并通过服务环境提供 `SOO_PANEL_KEY`。示例 `.invalid` 域名仅是占位符。

```ini
type=sspanel-uim
api=webapi
server_type=v2ray
node_id=1
webapi_url=https://panel.example.invalid/
soo_webapi_key_env=SOO_PANEL_KEY
```

端口由面板下发，默认 `listen=::` 同时监听 IPv4/IPv6 TCP。客户端选择 VMess AEAD、原生 TCP 和受支持的加密方式，使用面板下发的用户 UUID；不要开启 WebSocket、外层 TLS、MUX 或 XUDP。

VMess 标准 UDP 使用握手指定的固定目标，不提供 XUDP 多目标封装。单帧长度字段表示的帧体上限为 16,384 字节，不含两字节长度字段；数据、认证标签和可选填充共同占用帧体空间，不能把它理解为允许任意 16,384 字节 UDP 负载。超限数据报拒绝，不做大包分片。

可直接参考带常用选项的[平铺示例](../../examples/soo.conf)或[TOML 示例](../../examples/config-vmess.toml)。

## 最小 SSR 配置

```ini
type=sspanel-uim
api=webapi
server_type=ssr
node_id=1
webapi_url=https://panel.example.invalid/
soo_webapi_key_env=SOO_PANEL_KEY
ssr_cid_limit=false
```

面板须同时下发唯一 `is_multi_user=2` 承载记录与普通用户记录。承载记录的组合必须为：

| 字段 | 值 |
| --- | --- |
| `method` | `chacha20-ietf` |
| `protocol` | `auth_aes128_sha1` |
| `obfs` | `tls1.2_ticket_auth` |
| `protocol_param` | 空 |
| `obfs_param` | 空 |

承载记录提供监听所需设置，普通用户以各自的 `id`、`passwd` 认证并计费；承载账号不作为普通用户计费身份。`ssr_cid_limit=false` 是必填的能力声明，不等于关闭来源 IP 限额。不要通过写 `true` 启用未实现的设备配额。

同一地址、同一端口必须能同时绑定 TCP 与 UDP；防火墙也须按实际使用放行对应方向。`tls1.2_ticket_auth` 是本组合的 SSR 混淆层，不使用 Trojan 的 `cert_file`/`key_file`。更多选项见[平铺示例](../../examples/soo-ssr.conf)和[TOML 示例](../../examples/config-ssr.toml)。

## 最小 Trojan 配置

```ini
type=sspanel-uim
api=webapi
server_type=trojan
node_id=1
webapi_url=https://panel.example.invalid/
soo_webapi_key_env=SOO_PANEL_KEY
cert_file=tls/fullchain.pem
key_file=tls/privkey.pem
```

证书路径相对于 `soo.conf` 所在目录；例如配置在 `/etc/soo/soo.conf`，则此处读取 `/etc/soo/tls/fullchain.pem` 和 `/etc/soo/tls/privkey.pem`。私钥必须可由 soo 服务账号读取，客户端应验证有效证书与服务器名称。

客户端密码使用面板用户原始 UUID，服务端核对面板的 `sha224uuid`。UDP 由 Trojan 的 TLS/TCP 会话承载，因此目标 UDP 可用不要求另开一个 Trojan 原生 UDP 入站端口。

证书文件更新后，程序在面板同步后的资源检查中重新验证并加载；加载失败保留旧证书。自动申请和续签由部署侧负责。更多选项见[平铺示例](../../examples/soo-trojan.conf)和[TOML 示例](../../examples/config.toml)。

## 检查与启动

三个示例都需要实际面板与用户数据，不能仅靠示例占位域名运行。先完成[安装](INSTALL.md)，再以服务账号执行检查：

```sh
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf
```

检查通过后由相应服务启动 `soo run --config /etc/soo/soo.conf`。不要在已经运行的同节点服务旁再启动第二个进程；账本身份、端口或共享配额可能冲突。检查成功只表明配置和所引用资源可解析，不代表已经完成面板认证、客户端通信或 Redis 验收。

默认 `ban_private_ip=true` 会阻止回环、私网等目标。连接内网服务属于实际需求时再明确调整该项，不能把测试回环连接失败直接判定为协议故障。参数与单位见[配置手册](CONFIGURATION.md)。

## 监听端口由谁决定

下表适用于省略 `soo_listen_port` 的平铺配置：

| 协议 | 监听端口来源 |
| --- | --- |
| VMess | 面板节点 `server` 的端口段；存在 `inside_port` 时覆盖。`outside_port` 只用于客户端外部端口 |
| SSR | 面板节点 `soga_port` 优先，否则使用唯一 `is_multi_user=2` 承载记录的 `port`；普通用户端口不参与选择 |
| Trojan | 面板节点 `server` 中单值 `port`；不推断 `a#b` 的方向，旧部署须显式配置 `soo_listen_port` |

缺少有效监听端口时拒绝启动，不随机分配端口。确需固定端口时添加 `soo_listen_port=实际端口`，范围 `1..65535`；该值之后不会随面板改端口。

面板端口变化按同步周期处理：先绑定新 TCP 和所需 UDP，成功后结束旧会话、释放旧监听，账本与上报任务保留。新端口占用或无权限时记录 `listener_reload_failed`，保留旧监听，下次成功同步重试。它与仅替换路由/DNS 策略时保留既有 TCP 的行为不同。

## 直连与 PROXY 头混用

三种协议都可以在其 TCP 入口前接收 PROXY v1/v2。SSR 还可在每个原生 UDP 包前接收 PROXY v2 DGRAM。头部用于传递原始来源信息，不替代协议认证。

### 默认只按直接连接解析

```ini
proxy_protocol=false
udp_proxy_protocol=false
force_proxy_protocol=false
```

PROXY 接收关闭时，协议解析器不消费 PROXY 头。

### 同端口允许直连与中转

```ini
proxy_protocol=true
udp_proxy_protocol=false
force_proxy_protocol=false
```

TCP 有合法头部时解析来源；无头部时保留首段数据，按真实连接来源继续认证。对 SSR 若也需要 UDP 混用，将 `udp_proxy_protocol` 改为 `true`。完整但格式不合法的头部会拒绝，不按无头直连放行。

### 已开启的方向要求合法 PROXY 头

```ini
proxy_protocol=true
udp_proxy_protocol=true
force_proxy_protocol=true
```

此例对 TCP 和 SSR 原生 UDP 都要求头部，不证明发送方是真实中转；只接收指定中转的头部时，还须配置下面的非空来源名单。VMess/Trojan 的 UDP-over-TCP 由 TCP 开关控制，`udp_proxy_protocol` 不为它们新增原生 UDP 入口。仅写 `force_proxy_protocol=true` 不会开启原本关闭的方向。

### 可选来源限制

不填写 `soo_proxy_trusted_cidrs` 即允许任意传输对端提交合法头部；也可限定实际中转地址，例如：

```ini
soo_proxy_trusted_cidrs=192.0.2.10/32,2001:db8::10/128
```

上述地址均为文档占位，启用时替换。名单限制头部发送方的真实传输 IP，不是头部声明的用户 IP。未设置名单时，声明来源不保证真实；用户凭据认证仍然执行。

有效声明来源用于来源策略、IP 限额、在线列表和源 IP 选路；SSR UDP 回包仍发往真实传输对端。接收入站头部不等于向目标发送头部，当前未提供出站 PROXY。实现验收见[可选 PROXY 模式](../PROXY_OPTIONAL_ACCEPTANCE.md)。

## 限额与计量如何作用于协议

| 限制 | 计数对象 | 与协议的关系 |
| --- | --- | --- |
| 面板来源 IP 配额 | 用户仍准入在线的来源 IP | 直连使用真实 IP，合法 PROXY 使用声明 IP；SSR 不等同设备数 |
| `user_tcp_limit` | 每用户物理入站 TCP 连接 | Trojan/VMess UDP-over-TCP 也占名额；SSR 原生 UDP 不占 |
| `soo_redis_max_connections_per_user` | 用户连接/关联总额 | TCP 和原生 UDP 关联共同受限，不能用它代替仅 TCP 配额 |
| `submit_alive_ip_min_traffic` | 用户一个窗口内已交付的上传加下载 | TCP/UDP、不同连接与 IP 合计，只决定是否报告在线 IP |

仅 TCP 跨节点组与 IP/速度 Redis 组独立，组配置、断线降级和恢复说明见[配置手册](CONFIGURATION.md#redis-共享限制)。soo/soga 混跑不共享内部 Redis 额度；当前按用户 ID 共享的 TCP 组也不能让不同面板误用同一个 Redis 数据库。

计费统计成功交付的业务字节，不含 TLS 或代理协议封装。转发失败、在线 IP 未达门槛、Redis 暂不可用都不能据此认定免计费。流量上报结果未知时保留待核对批次，不自动重放；处理方式见[运维手册](OPERATIONS.md)。

## 网络规则与尚未支持的组合

当前 `main` 的路由可直连或重定向到普通目标，支持 DNS 分流、Geo 规则及完整策略更新；不提供 VMess/Trojan/SS/SSR/SOCKS/HTTP 代理型出口。规则使用请求提供的目标，不新增 TLS/HTTP 嗅探。具体格式、DNS fallback 和资源更新边界见[网络配置手册](../NETWORK_CONFIG.md)。

其他 SSR 算法/混淆组合、VMess 旧认证与上述外层传输、VLESS、XTLS、gRPC、SSR 设备数配额、BT 禁止、自动证书申请尚未实现。迁移工具能够读取或转换旧字段，不代表这些协议能力已经存在；支持范围和延期说明以[迁移手册](MIGRATION.md)为准。

# SSPanel 对接

[文档首页](../README.md) · [安装](INSTALL.md) · [配置参数](CONFIGURATION.md) · [运行排障](OPERATIONS.md)

soo 使用已核验的 SSPanel `/mod_mu` WebAPI 契约。客户端登录所用的 `/api/client/v1/` 不是节点同步接口。面板需要能够按下述契约返回节点、用户和上报确认。

## 填写节点配置

以 VMess 为例：

```ini
type=sspanel-uim
api=webapi
server_type=v2ray
node_id=1
webapi_url=https://panel.example.invalid/
soo_webapi_key_env=SOO_PANEL_KEY
```

将 `node_id` 改为面板里该节点的实际 ID，将 `webapi_url` 改为实际 HTTPS 根地址。地址不能包含 `/mod_mu`、账号密码、查询参数或 fragment；程序自动拼接接口路径。

`soo_webapi_key_env` 填的是环境变量名。按[安装页](INSTALL.md)把实际 `SOO_PANEL_KEY` 写入受限的 systemd 环境文件。也可以使用内联 `webapi_key`，但两种方式不能同时配置。

| 本地配置 | 面板响应要求 |
| --- | --- |
| `type=sspanel-uim` | 节点响应的 `type` 为 `ss-panel-v3-mod_Uim`；两者处于不同位置，不要互换 |
| `server_type=v2ray` | `sort=11`，VMess AEAD，原生 TCP，`alterId=0` |
| `server_type=trojan` | `sort=14`，Trojan TLS，配置有效证书和匹配私钥 |
| `server_type=ssr` | `sort=0` 或 `sort=10`，`mu_only=1`；用户响应包含唯一 `is_multi_user=2` 承载记录和普通用户 |

一份配置、一个进程对应一个节点 ID。不要让 soga 与 soo 同时对同一节点上报；多节点需独立服务和配置。面板后台界面的字段名称可能随面板版本不同，上表描述的是实际 API 响应。

## 监听端口从哪里来

新 `.conf` 不需要填写端口。面板的 `server` 内容及 SSR 承载记录决定监听：

| 协议 | 端口来源 |
| --- | --- |
| VMess | `server` 的端口段；存在 `inside_port` 时以它为准。`outside_port` 只代表客户端外部端口 |
| SSR | `server` 参数中的 `soga_port` 优先；未提供时读取唯一承载记录的 `port` |
| Trojan | `server` 参数中的单值 `port`；带 `#` 的双端口格式当前不自动判断方向 |

SSR 的 `server` 一旦带分号选项段，该段必须包含 `port=承载端口#外部端口`，不能只写 `soga_port`。这两个 `port` 值会检查合法性；自动监听实际仍按 `soga_port` 或承载用户记录选择。承载用户响应中的 `port` 如果提供，应为 JSON 数字。

下面是已核验的 **VMess `server` 响应格式示例**，不应写入 soo 主配置：

```text
node.example.invalid;20111;0;tcp;;
node.example.invalid;443;0;tcp;;inside_port=20112|outside_port=8443
```

第一行监听 `20111`；第二行监听 `20112`，客户端外部端口是 `8443`。真实地址与端口按你的中转和防火墙配置填写。

已有部署的 `soo_listen_port` 是显式覆盖项，填写后不随面板端口改变。新部署优先让面板下发；缺少有效端口会报 `panel_listen_port_missing`，不会随机监听。自动模式成功取得新端口后先尝试绑定；失败保留旧监听，成功切换会断开旧连接。

## API 与 CDN/WAF

节点需要访问以下接口；`{node_id}` 代表配置中的实际正整数：

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| GET | `/mod_mu/nodes/{node_id}/info` | 获取节点协议、端口与限速配置 |
| GET | `/mod_mu/users` | 获取授权用户与用户策略 |
| POST | `/mod_mu/nodes/{node_id}/info` | 上报节点状态 |
| POST | `/mod_mu/users/traffic` | 上报流量 |
| POST | `/mod_mu/users/aliveip` | 上报在线 IP |

请求自动携带查询参数 `key` 和 `node_id`；POST 使用 JSON。当前面板请求 User-Agent 为 `soo/0.1.0`，随后随软件包版本变化。UA 只用于识别软件，不能作为访问凭据。

为节点接口设置 CDN/WAF 时：

1. 放行上述路径和方法，保留查询参数与 POST 正文；只放行 `/api/client/v1/` 会阻断节点同步。
2. 不对这些接口缓存响应，不返回浏览器挑战页、验证码页或登录 HTML；HTTP 200 页面不等于有效 JSON。
3. API 应在配置域名直接返回结果。soo 不跟随 HTTP 跳转，也不读取系统代理来访问面板。
4. 保留面板自身的密钥鉴权。面板和反向代理日志应隐藏查询参数中的 `key`；soo 无法替上游日志脱敏。

成功响应必须包含数字 `ret=1` 和 `data`；上报成功要求 `data` 为字符串 `ok`。`ret=0` 表示面板拒绝。接口不兼容时需要对齐实际面板响应，不能把 HTML 或任意 JSON 当作成功。

## 同步失败会发生什么

默认每 60 秒同步。网络超时、传输失败等临时同步错误会暂用最后一次成功授权快照；默认从最后成功同步起最多保留 180 秒，过期撤销授权并断开连接。协议不匹配、`panel_unsupported`，以及自动端口模式下存在授权用户却没有有效端口，会立即撤权，不等待过期。新进程没有可离线启动的磁盘授权缓存，首次启动必须成功取得节点和用户。

成功响应中的空用户列表会立即撤权，不会等待上述期限。Redis 失效降级与面板授权过期是两种机制：Redis 故障不取消用户认证，也不延长面板授权有效期。

## 检查对接结果

按安装页创建的单实例服务，可执行：

```sh
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf
sudo systemctl status soo.service --no-pager
sudo journalctl -u soo.service --since '10 minutes ago' --no-pager
```

`configuration_valid` 只表示配置、TLS 和所配置网络资源检查通过；它不请求面板、不读取面板环境密钥、不验证节点上报。启动后再核对日志和真实客户端连接。首次就绪会记录 `listening`，后续成功同步记录 `panel_sync_ok`。后者先于异步端口绑定，不能证明新端口已生效；端口切换需继续核对 `listener_reloaded` 或 `listener_reload_failed`。

| 日志原因或事件 | 优先核对 |
| --- | --- |
| `panel_transport` / `panel_timeout` | 节点到面板的 DNS、HTTPS、网络与超时 |
| `panel_http` | HTTP 非成功状态、跳转、WAF 或源站拒绝 |
| `panel_response` | 响应是否为所需 JSON；是否返回了 HTML 或错误结构 |
| `panel_rejected` | 面板是否明确返回 `ret=0`；结合面板脱敏日志检查密钥和节点授权 |
| `panel_unsupported` | 节点 `type`、`sort`、协议组合及传输方式 |
| `panel_credential` | 用户凭据格式是否符合该协议要求 |
| `authorization_snapshot_expired` | 最后成功同步已超过授权快照期限 |

流量上报结果不确定时会隔离批次，不能反复手工重放 POST。处理方法见[账本与运行维护](OPERATIONS.md)。

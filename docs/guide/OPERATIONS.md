[文档首页](../README.md)

# 日常运维与故障排查

本页适用于按[安装手册](INSTALL.md)部署的单实例 `soo.service`，主配置为 `/etc/soo/soo.conf`。迁移工具创建的 `soo@实例名.service` 使用不同 unit 和配置路径，按[迁移手册](MIGRATION.md)操作；不要直接套用本页的单实例路径。

## 查看状态和日志

```sh
sudo systemctl status soo --no-pager
sudo systemctl show soo --property=ActiveState,SubState,MainPID,NRestarts
sudo journalctl -u soo --since '10 minutes ago' --no-pager -o cat
```

持续观察日志可用：

```sh
sudo journalctl -u soo -f -o cat
```

按 Ctrl+C 只结束日志查看，不停止服务。程序日志为 JSON；通常先读 `event`，再读该事件携带的 `reason`。`listening` 表示开始监听，`panel_sync_ok` 表示本轮面板同步成功，`traffic_acknowledged` 表示该批次流量上报得到成功确认。这些事件分别反映不同阶段，不等于所有客户端都已连通或生产扣费已核对。

向他人提供日志前移除本机路径、节点身份等私有信息。不要附带 `soo.env`、完整配置、证书私钥或含面板密钥的请求 URL。

## 启动、停止和重启

| 操作 | 命令 |
| --- | --- |
| 启动 | `sudo systemctl start soo` |
| 正常停止 | `sudo systemctl stop soo` |
| 重启并重新读取主配置、环境文件 | `sudo systemctl restart soo` |
| 设置开机启动 | `sudo systemctl enable soo` |
| 停止并取消开机启动 | `sudo systemctl disable --now soo` |

停止会发送 SIGTERM，结束连接并尝试最后一次落盘和上报。最终流量上报的网络等待最多 20 秒，unit 的整个停止等待上限为 120 秒。磁盘或系统调用故障仍可能使停机超时，systemd 随后可能强制结束进程；不能据此承诺任何故障下都不丢失计量。不要用 `kill -9` 代替正常停机。

模板设置 `Restart=on-failure`，启动失败可能反复重试。持续失败时先停止服务，修复后再启动；不要同时手动运行第二个 `soo run` 来排查，否则可能遇到账本锁或端口占用。

## 修改配置、路由和证书

主配置或 `soo.env` 修改后需要重启。可以先检查配置：

```sh
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf && sudo systemctl restart soo
sudo journalctl -u soo -n 100 --no-pager -o cat
```

只有检查成功后才执行重启。`check` 会读取配置的远程资源；远程内容可能在检查后变化。它不认证面板，也不检查环境文件中的密钥。修改 unit 后还需先执行 `sudo systemctl daemon-reload`。

已配置的本地路由、DNS、Geo 资源在面板同步循环后通知独立任务检查；远程路由/DNS按 60 秒周期检查，远程 Geo 按 `geo_update_interval` 的小时周期检查。TLS 文件按面板同步周期检查。修改主配置中的资源路径或 URL 仍需重启，不支持通过 `systemctl reload soo` 重新读取主配置。

网络资源完整解析成功后才替换当前策略，失败记录 `route_reload_rejected`，保留运行中的完整旧策略。旧策略只存在于内存，不能保证重启后远程源不可达时仍能启动。TLS 更新失败记录 `tls_reload_rejected`，保留旧 TLS 配置。更新证书时先准备匹配的新证书和私钥，再替换指定文件；文件继续保持 root:soo `0640`。

面板修改端口时，自动端口模式先尝试绑定新监听；成功后切换并结束旧连接。绑定失败记录 `listener_reload_failed`，保留旧监听并在后续成功同步时重试。不要只修改防火墙而忽略面板端口、客户端端口及实际监听是否一致。

## 账本与流量核对

平铺配置默认在 `/var/lib/soo` 生成 `traffic-<scope>.db`，按面板根地址和节点 ID 隔离。已有 `soo_state_database` 或 TOML 的 `state.database` 应继续沿用解析后的实际路径。账本是本地 SQLite 文件，不需要额外数据库服务。

查看批次数量前先正常停止服务：

```sh
sudo systemctl stop soo
sudo systemctl show soo --property=ActiveState,SubState,MainPID
sudo -u soo /usr/local/bin/soo batches --config /etc/soo/soo.conf
```

确认服务为 `inactive`、`MainPID=0` 后再执行 `batches`。输出格式为 `pending=<数量> quarantined=<数量>`，数量是批次数，不是字节数或账户余额。

| 状态 | 含义与处理 |
| --- | --- |
| `pending` | 已落盘、尚未进入发送阶段；后续运行可继续发送 |
| `quarantined` | 已进入发送阶段但不能确认成功，必须结合面板记录人工核对；不会自动重放 |

`batches` 会获取账本独占锁，并把遗留的 `sending` 批次转为 `quarantined`，不是完全只读命令。服务运行时调用会被 `journal_locked` 拒绝。首次运行尚未创建账本时会返回 `state_database_missing`，不要为了消除该错误手工创建空数据库。

面板流量接口不是幂等接口。当前没有自动补账、重新发送隔离批次或强制解锁命令；不要把隔离状态改回 `pending`，也不要自行重放 HTTP 上报。不要删除账本、借用别的节点账本，或通过更换账本路径绕过错误。

完成检查且无需继续停机时：

```sh
sudo systemctl start soo
```

## 备份与更新程序

先构建并核对新程序的来源；按[安装手册](INSTALL.md)记录提交和程序摘要。以下备份适用于本手册的默认目录。若使用外部证书、资源文件或显式账本路径，先将那些实际文件纳入自己的备份清单。

1. 正常停止服务，确认 `MainPID=0`，并记录 `batches` 结果。
2. 备份配置、整个状态目录、当前程序和 unit，保留所有者与权限。
3. 更换程序，运行配置检查，通过后启动并用真实客户端验证。

服务已停止后，在同一 shell 中执行备份：

```sh
soo_backup="/var/backups/soo/$(date -u +%Y%m%dT%H%M%SZ)"
sudo install -d -o root -g root -m 0700 "$soo_backup" && \
sudo tar --acls --xattrs -C / -czf "$soo_backup/files.tar.gz" \
  etc/soo var/lib/soo etc/systemd/system/soo.service usr/local/bin/soo && \
sudo chmod 0600 "$soo_backup/files.tar.gz"
```

确认备份命令全部成功后再更新程序。备份含密钥和账本，仅保存在受限位置。不要在服务运行时复制或编辑账本；若同一状态目录还被其他 soo 实例使用，应先按各实例的停机计划处理，不能把上述单实例备份当成一致性快照。

在新源码的仓库根目录执行以下命令。先安装临时程序并检查，检查成功后才替换和启动：

```sh
sudo install -o root -g root -m 0755 target/release/soo /usr/local/bin/soo.new && \
sudo -u soo /usr/local/bin/soo.new check --config /etc/soo/soo.conf
```

```sh
sudo mv /usr/local/bin/soo.new /usr/local/bin/soo && sudo systemctl start soo
sudo systemctl status soo --no-pager
sudo journalctl -u soo -n 100 --no-pager -o cat
```

更新程序不要求删除状态目录或改账本路径。失败时保持服务停止，核对错误和版本兼容性，再决定恢复旧程序或配置。不要把旧账本备份直接覆盖新版本已经发送过流量的当前账本，否则可能重复上报。仅转换 TOML/平铺格式时，也必须沿用原账本的实际路径。

## 故障排查

下面区分 `reason` 与 `event`，名称来自程序的实际输出。先定位失败阶段，不要尝试未经支持的字段别名。配置和面板细节分别见[配置手册](CONFIGURATION.md)、[面板接入](PANEL.md)。

| 日志或命令输出 | 优先检查 |
| --- | --- |
| `reason=configuration_read_failed` | 配置及资源是否存在、服务用户是否可读；路径必须指向普通文件，不能是目录、FIFO 或设备 |
| `reason=configuration_invalid` | 配置语法、取值范围、资源内容；若带 `line`、`field`、`reason`，按精确行和字段修正。平铺格式使用 `.conf` 扩展名，键名大小写严格 |
| 配置原因 `unknown_field`、`unsupported`、`duplicate_field` | 对照支持列表处理该字段；不要用改大小写或保留重复项绕过检查 |
| `reason=panel_key_environment_missing` / `panel_key_environment_empty` | `soo_webapi_key_env` 指定的变量是否在 `soo.env` 中存在且非空；修改后重启。systemd 无法读取环境文件时，先处理其自身日志中的文件错误 |
| `reason=panel_config` | 面板根地址、HTTPS、节点 ID；地址不能包含额外路径、账号、query 或 fragment |
| `reason=panel_transport` / `panel_timeout` | 服务器到面板的 DNS、TLS、网络及响应时间；不要关闭证书校验来绕过失败 |
| `reason=panel_http` | 面板或反向代理返回了非成功 HTTP 状态，包括未跟随的重定向；核对 `/mod_mu` 放行规则和面板服务日志 |
| `reason=panel_response` / `panel_response_limit` | 面板返回格式或大小是否符合契约，是否被登录页、网关错误页替代；不要公开完整响应正文 |
| `reason=panel_rejected` | 面板明确拒绝了请求；核对该面板的 API 密钥、节点设置及服务端记录 |
| `reason=panel_unsupported` / `panel_protocol_mismatch` | 面板节点类型及协议是否为支持组合，`server_type` 是否对应实际节点 |
| `reason=panel_listen_port_missing` | 自动端口模式未取得有效端口；按协议核对面板节点和 SSR 承载用户配置 |
| `reason=listener_bind_failed`，或 `event=listener_reload_failed` | 端口是否被另一进程占用、绑定地址是否存在、服务用户是否有权限；运行时更新失败会保留旧监听 |
| `reason=tls_configuration_invalid`，或 `event=tls_reload_rejected` | Trojan 证书链和 PEM 私钥是否可读、有效且匹配，路径是否受到 `ProtectHome` 限制 |
| `event=route_reload_rejected`，`component=routing_dns_geo` | 本地文件、远程下载、路由/DNS语法、引用的 Geo 分类及迁移健康检查约束；先用相同配置执行 `check`。运行中的旧策略会保留 |
| `reason=journal_locked` | 同一实际账本是否已被运行进程持有；先正常停止对应实例，不删除锁文件绕过 |
| `reason=journal_scope` | 面板根地址或节点 ID 是否变更、是否误用了其他节点的账本；保留原文件人工核对 |
| `reason=journal_storage` / `state_directory_failed` / `state_permissions_failed` | 磁盘空间、文件所有者、目录写权限、systemd可写范围及数据库完整性；不要删库重试 |
| `event=authorization_snapshot_expired` | 面板同步长期失败导致授权快照过期，连接会被撤销；先恢复正常面板同步 |
| `event=distributed_degraded` | 按其 `reason` 检查 Redis 可达性或租约元数据；故障期间使用本机限制，不能保证跨节点总额。恢复事件为 `distributed_recovered` |
| `event=traffic_requires_reconciliation` | 有无法确认发送结果的隔离批次；停止后核对 `batches`，再与面板人工对账 |
| `reason=shutdown_traffic_deadline_exceeded` | 停机的最终上报等待超时；检查面板可达性和账本，未发送的 `pending` 保留，发送结果不确定的批次需人工核对 |

若同一问题反复出现，保留程序 SHA-256、配置检查结果、相关固定事件与时间范围，再提交问题。不要以删除数据、放宽证书验证或关闭整机防火墙作为排障步骤。

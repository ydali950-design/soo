# Linux systemd 部署

适用于有 systemd 的 Linux 主机。先在目标架构构建 release 二进制，或下载已通过 CI 的对应架构产物；不要在 Linux 上使用 Windows 二进制。这里提供安装步骤，不会自动执行生产部署。

将正在运行的soga整批迁移为soo，请使用[迁移脚本与回滚说明](MIGRATE.md)。该流程保留旧程序和配置，要求先审阅功能差异，不覆盖已有soo实例。

服务以独立非 root 用户 `soo` 运行，端口从面板取得，默认监听全部IPv4/IPv6。以下Trojan部署示例在面板填写`port=8443`。绑定低端口是否需要额外权限以目标系统为准；权限不足会报错，不自动放权或换端口。

## 首次安装

下列命令在仓库根目录执行，二进制路径对应本机源码构建。如果使用 CI 的 Linux 产物，解压后将命令中的 `target/release/soo` 改为 `target/x86_64-unknown-linux-gnu/release/soo`；`examples/` 和 `deploy/` 也包含在产物内。如果系统已存在 `soo` 用户，先确认其用途，不重复创建或修改现有用户。

```sh
sudo useradd --system --user-group --home-dir /var/lib/soo --shell /usr/sbin/nologin soo
sudo install -o root -g root -m 0755 target/release/soo /usr/local/bin/soo
sudo install -d -o root -g soo -m 0750 /etc/soo /etc/soo/tls
sudo install -o root -g soo -m 0640 examples/soo-trojan.conf /etc/soo/soo.conf
sudo install -o root -g soo -m 0640 examples/routes.toml /etc/soo/routes.toml
sudo install -o root -g root -m 0600 deploy/soo.env.example /etc/soo/soo.env
sudo install -o root -g root -m 0644 deploy/soo.service /etc/systemd/system/soo.service
```

使用管理员编辑器填写配置和密钥，不要把密钥放入 shell 命令参数或提交仓库：

```sh
sudoedit /etc/soo/soo.conf
sudoedit /etc/soo/soo.env
```

在 `soo.env` 中填写 `SOO_PANEL_KEY=...`。这是 systemd 环境文件，不执行 shell，不要写 `export` 或命令替换。root 管理的 systemd 读取 `0600` 文件后，将变量传给服务进程；`soo` 用户不需要直接读取该环境文件。

`webapi_url` 使用自己的 HTTPS 面板根地址，`node_id` 对应已配置的 Trojan TLS 节点。节点订阅里的客户端地址与端口应指向本机和 `8443`。面板 API 需要允许节点访问 `/mod_mu` 接口，不能套用仅放行 `/api/client/v1/` 的客户端入口规则。

自行提供有效证书及匹配私钥；以下 `/path/to/...` 是要替换的输入文件路径：

```sh
sudo install -o root -g soo -m 0640 /path/to/fullchain.pem /etc/soo/tls/fullchain.pem
sudo install -o root -g soo -m 0640 /path/to/privkey.pem /etc/soo/tls/privkey.pem
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf
sudo systemd-analyze verify /etc/systemd/system/soo.service
sudo systemctl daemon-reload
sudo systemctl enable --now soo
sudo systemctl status soo --no-pager
```

`check` 验证本地配置、TLS 文件及已配置的本地或远程路由、DNS、Geo 资源；远程资源会联网下载。它不请求面板或创建账本，不能确认生产面板授权及协议互通。没有密钥、证书或有效面板响应时，服务不会成功启动。

按自己的防火墙和安全组放行**入站 TCP 8443**。Trojan UDP 也经 TLS/TCP 入站，不要求额外开放入站 UDP 8443；服务器仍需能向目标发送出站 TCP/UDP，进行 DNS 解析并访问面板 HTTPS。不要照搬关闭整机防火墙的操作。

## 文件权限与运行目录

| 路径 | 所有者与权限 | 用途 |
| --- | --- | --- |
| `/usr/local/bin/soo` | root:root `0755` | 程序 |
| `/etc/soo`、`/etc/soo/tls` | root:soo `0750` | 服务只读配置目录 |
| 配置、路由、证书、私钥 | root:soo `0640` | 仅管理员可修改，服务可读取 |
| `/etc/soo/soo.env` | root:root `0600` | 仅服务器上的面板密钥 |
| `/var/lib/soo` | soo:soo `0700` | systemd 的 `StateDirectory=soo` 自动创建 |

`ProtectSystem=strict` 将常规文件系统设为只读，systemd 自动允许服务写入自己的 StateDirectory。`ProtectHome=true` 会阻止读取用户 home 下的证书；因此使用 `/etc/soo/tls`。`UMask=0077` 限制运行时新建文件的权限。

新配置不需要填写`soo_state_database`，程序在`/var/lib/soo`自动为每个面板和节点生成独立流量账本，不需要安装数据库服务。使用同一实际账本路径重复启动会被锁拒绝；显式使用不同路径或不同机器不能依赖该锁防止重复运行。已有部署继续保留原显式路径；若确需指定其他目录，应同步调整服务写入权限。

## 更新、停机和诊断

```sh
sudo journalctl -u soo --since '10 minutes ago' --no-pager
sudo systemctl stop soo
sudo -u soo /usr/local/bin/soo batches --config /etc/soo/soo.conf
```

停止操作发送 SIGTERM，程序结束连接、隔离结果不确定的发送批次，并尝试最终落盘/上报。最终流量上报的网络等待最多 20 秒；超时后未发送批次仍保留为 `pending`。示例服务最多等待 120 秒；系统调用或磁盘故障导致停机超时后，systemd 仍可能强制结束进程，未落盘计量可能丢失，不能把有限停机时间当作绝对无损保证。

升级时先停止服务并备份账本和配置，再替换二进制、运行 `check` 并启动服务。不要删除账本、复制其他节点账本或改写 `quarantined` 来让错误消失。隔离批次只能人工核对面板计费记录，当前没有自动补账/重发命令。

修改主配置或 `soo.env` 后使用 `sudo systemctl restart soo`。指定路径的路由与 TLS 文件会按面板同步周期检查内容变更；更新证书时保持证书和私钥匹配，建议先在临时文件中核对，再成对替换。

新版本部署完成后至少验收：面板授权同步、真实客户端 TLS 校验、TCP 请求、UDP 请求、撤权断开、SIGTERM 停机及账本状态。示例和 CI 不代表生产环境已经通过这些验收。

VMess/SSR 使用对应的 `server_type` 和独立面板节点ID。SSR需开放配置端口的TCP和UDP，且不需要Trojan证书。共享限制启用时，将 `SOO_REDIS_URL` 放入权限受限的 `soo.env`；Redis使用专用实例、设置 `maxmemory-policy noeviction` 并监控内存，跨主机使用证书验证的TLS连接。不同面板不能共用 `soo_redis_namespace`。Redis不可达、超时或元数据不一致时自动降级为本机限制，已有连接继续，新连接按本机限额准入；故障期间跨节点总额度不能保证。后台恢复后自动登记存续会话，不要求客户端重连；查看固定类别的降级/恢复事件，并对实际代理流量及远端租约计数进行验收。

## 已有TOML部署升级

同一面板和节点只转换配置格式时，`soo_state_database`必须沿用原`state.database`解析后的实际路径。不要直接套用新示例的账本文件名；旧文件中的pending/quarantined不能遗留或用空库替代。

已有服务可继续指向原config.toml，无需强制转换。新systemd模板指向soo.conf；升级前先准备该文件并运行check，或保留原ExecStartPre/ExecStart路径。不要仅替换服务模板后重启。平铺字段和暂未支持项见[配置说明](../docs/FLAT_CONFIG.md)。VMess/SSR分别选择examples/soo.conf或examples/soo-ssr.conf，并使用独立账本。Redis开关必须显式启用，仅填写SOO_REDIS_URL不会启用共享限制。

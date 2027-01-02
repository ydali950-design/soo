[文档首页](../README.md)

# 安装与首次启动

本页在使用 systemd 的 Linux 主机上安装一个 `soo.service`，以独立用户运行一个面板节点。以下源码构建步骤面向 Debian/Ubuntu、Linux x86_64 GNU；其他架构不在当前交付范围内。已有 soga 节点请先阅读[迁移手册](MIGRATION.md)，不要用首次安装步骤覆盖原服务。

soo 免费使用，安装和运行不需要 soga 授权码。连接面板仍需该面板的 API 密钥。

## 1. 获取当前功能版本

截至本手册所对应的源码版本，公开包 `migration-20270102.2` 是预发布版本，不能当作包含本轮 TCP 跨节点限制、路由与 DNS 更新的程序包，也不包含下文使用的 `deploy/soo.service`。当前新功能按下列固定提交构建；后续下载包时，以 [GitHub Releases](https://github.com/ydali950-design/soo/releases) 中该包实际列出的版本和功能为准。

先准备编译依赖和 Git：

```sh
sudo apt-get update
sudo apt-get install --yes build-essential ca-certificates git
```

构建使用普通用户，不需要 `sudo cargo`。要求已安装 `rustup`；尚未安装时，按 [Rust 官方安装器](https://rustup.rs/) 的 Linux 说明完成安装，再打开新终端。项目已使用 Rust **1.96.0** 构建；`Cargo.toml` 中的最低版本声明不代表该旧编译器已通过本项目验收。

```sh
git clone https://github.com/ydali950-design/soo.git
cd soo
git switch --detach 0780658e24a3edeb8ceaf3627f437aefdad95ad6
git rev-parse HEAD
rustup toolchain install 1.96.0 --profile minimal --component rustfmt --component clippy
cargo +1.96.0 build --release --locked
sha256sum target/release/soo
```

`git rev-parse HEAD` 应为上面的完整提交。构建产物是 `target/release/soo`，后续命令均从这个仓库根目录执行。记录提交和程序摘要，便于以后确认实际部署版本。自行构建的摘要应以自己的产物为准，不要求等于其他构建环境的摘要。

## 2. 选择协议并安装文件

先在面板创建对应节点，确认协议、节点 ID、监听端口及客户端参数。具体面板填写方式见[面板接入](PANEL.md)，支持的协议组合见[协议说明](PROTOCOLS.md)。

| 协议 | 起始配置 | 额外准备 |
| --- | --- | --- |
| VMess AEAD TCP | [`examples/soo.conf`](../../examples/soo.conf) | 使用对应 VMess 面板节点 |
| SSR 多用户 | [`examples/soo-ssr.conf`](../../examples/soo-ssr.conf) | 使用已支持的 SSR 参数组合，保留 `ssr_cid_limit=false` |
| Trojan TLS | [`examples/soo-trojan.conf`](../../examples/soo-trojan.conf) | 有效证书、匹配私钥、客户端验证域名 |

以下命令适用于**全新单实例**，选择 VMess 示例。若使用 SSR 或 Trojan，把安装配置那一行的源文件换成表中对应文件；其余安装路径相同。若已经存在 `soo` 用户、`/etc/soo/soo.conf` 或 `soo.service`，先核实用途，已有部署按[运维手册](OPERATIONS.md)升级，不重复覆盖。

```sh
sudo useradd --system --user-group --home-dir /var/lib/soo --shell /usr/sbin/nologin soo
sudo install -o root -g root -m 0755 target/release/soo /usr/local/bin/soo
sudo install -d -o root -g soo -m 0750 /etc/soo /etc/soo/tls
sudo install -o root -g soo -m 0640 examples/soo.conf /etc/soo/soo.conf
sudo install -o root -g root -m 0600 deploy/soo.env.example /etc/soo/soo.env
sudo install -o root -g root -m 0644 deploy/soo.service /etc/systemd/system/soo.service
```

使用管理员编辑器填写自己的配置：

```sh
sudoedit /etc/soo/soo.conf
sudoedit /etc/soo/soo.env
```

必须确认以下内容：

- `server_type` 与面板节点协议对应，`node_id` 是该节点的 ID。
- `webapi_url` 是自己的 HTTPS 面板根地址，不带 `/mod_mu`、查询参数或账号信息。示例中的 `.invalid` 域名必须替换。
- 保留 `soo_webapi_key_env=SOO_PANEL_KEY`，在 `soo.env` 中填写 `SOO_PANEL_KEY` 的值。不要同时填写 `webapi_key`。
- `soo.env` 是 systemd 环境文件，不是 shell 脚本；不写 `export` 或命令替换，不把密钥放进命令行和 Git 仓库。

端口默认从面板节点取得，监听地址默认覆盖全部 IPv4/IPv6。无需为新部署填写数据库路径，也无需安装数据库服务。其他配置见[配置手册](CONFIGURATION.md)。

VMess/SSR 示例启用了相应方向的入站 PROXY protocol，且 `force_proxy_protocol=false`，同一监听可接收直连或带头部的请求。未配置 `soo_proxy_trusted_cidrs` 时不限制头部来源，任意连接方都可声明来源地址。纯直连部署可将 `proxy_protocol`、`udp_proxy_protocol` 均改为 `false`；需要中转时按实际拓扑保留可选头部，并按需设置来源名单。这些开关不控制出站代理。

使用 Trojan 示例时，另行安装其引用的直连路由，并把证书输入路径换成自己已有的文件：

```sh
sudo install -o root -g soo -m 0640 examples/routes.toml /etc/soo/routes.toml
sudo install -o root -g soo -m 0640 /path/to/fullchain.pem /etc/soo/tls/fullchain.pem
sudo install -o root -g soo -m 0640 /path/to/privkey.pem /etc/soo/tls/privkey.pem
```

程序不会自动申请证书。证书与私钥必须匹配；客户端必须验证证书域名及信任链。不要把证书放在用户 home 目录，服务模板的 `ProtectHome=true` 会限制访问。

## 3. 检查并启动服务

先检查配置和服务模板：

```sh
sudo -u soo /usr/local/bin/soo check --config /etc/soo/soo.conf
sudo systemd-analyze verify /etc/systemd/system/soo.service
```

第一条成功时输出 `configuration_valid`。`check` 检查配置、Trojan TLS 文件及已配置的路由、DNS、Geo 资源；远程资源会联网下载。它不读取环境中的面板密钥、不请求面板，也不创建账本。检查成功不代表面板认证、监听端口或客户端通信已经成功。

两项检查通过后启动：

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now soo
sudo systemctl status soo --no-pager
sudo journalctl -u soo -n 100 --no-pager -o cat
```

服务由 systemd 读取受限的 `soo.env`，以 `soo:soo` 身份运行。日志中的 `listening` 表示开始监听；后续同步成功记录 `panel_sync_ok`。如果不断重启，先查看日志中的 `command_failed` 和 `reason`，按[故障排查](OPERATIONS.md#故障排查)处理。

按面板下发的**实际端口**放行防火墙和安全组：

| 入站协议 | 应放行的入站传输 |
| --- | --- |
| VMess AEAD TCP | TCP；其 UDP 转发通过 VMess TCP 会话承载 |
| Trojan TLS | TCP；其 UDP 转发通过 TLS/TCP 会话承载 |
| SSR | TCP 和 UDP |

服务器还需能进行 DNS 解析、访问面板 HTTPS，以及连接业务所需的出站 TCP/UDP 目标。不要用关闭整机防火墙代替按端口放行。模板不授予绑定低端口的额外 capabilities；若日志显示监听失败，应核对占用与权限，或在面板选择可由该服务用户绑定的端口。

## 4. 确认首次部署完成

用真实客户端完成一次 TCP 请求；需要 UDP 的业务再单独验证 UDP。Trojan 客户端保持证书校验开启。同时确认面板授权同步、实际监听端口和流量上报符合预期。`systemctl` 显示运行中并不能替代这些检查。

默认安装布局如下：

| 路径 | 用途及权限 |
| --- | --- |
| `/usr/local/bin/soo` | 程序，root:root `0755` |
| `/etc/soo` | 配置目录，root:soo `0750` |
| `/etc/soo/soo.conf` | 主配置，root:soo `0640` |
| `/etc/soo/soo.env` | 密钥环境文件，root:root `0600` |
| `/etc/soo/tls` | Trojan 证书目录，root:soo `0750`；文件 `0640` |
| `/etc/systemd/system/soo.service` | 单实例 unit，root:root `0644` |
| `/var/lib/soo` | systemd 自动创建的运行状态目录，soo:soo `0700` |

服务模板将常规文件系统设为只读，允许写入自己的状态目录。后续修改、备份、升级及账本处理见[日常运维](OPERATIONS.md)。

# soo

Rust 原生 SSPanel 节点服务端。代理数据由本进程处理，TLS 使用 rustls / AWS-LC，不调用外置代理核心。当前版本为 `0.1.0`，处于首版验收阶段，尚未发布生产版本。

当前仅交付 Linux 程序包，CI 构建目标为 Linux x86_64 GNU。Windows 暂不构建或交付。

## 中文使用文档

**[打开 soo 使用文档](docs/README.md)**：按安装、面板对接、配置参数、协议、路由/DNS、迁移和排障分章阅读。

| 快速入口 | 内容 |
| --- | --- |
| [安装与启动](docs/guide/INSTALL.md) | 源码构建、首次安装、systemd 启动 |
| [配置参数](docs/guide/CONFIGURATION.md) | 参数表、默认值、单位、Redis 和在线 IP 门槛 |
| [SSPanel 对接](docs/guide/PANEL.md) | 节点类型、自动端口和 API 放行 |
| [从 soga 迁移](docs/guide/MIGRATION.md) | 已发布版本的单命令入口、预检和回滚 |
| [运行维护与排障](docs/guide/OPERATIONS.md) | 日志、升级、备份与计费异常 |

最新公开迁移包目前为 `migration-20270102.2` 预发布；主线新增 TCP 跨节点限制、路由/DNS 增强尚未打入新的公开迁移包。使用前查看[版本说明](docs/README.md)，不要将主线功能与旧包混用。

## 支持范围

| 项目 | 首版行为 |
| --- | --- |
| 入站 | Trojan TLS、VMess AEAD TCP、SSR 多用户；三种均支持 TCP/UDP 转发，具体组合见下文 |
| 面板 | 核验的 SSPanel `/mod_mu` 契约，`type="ss-panel-v3-mod_Uim"`；Trojan `sort=14`，VMess `sort=11`，SSR `sort=0/10, mu_only=1` |
| 用户授权 | 同步用户、撤销连接、来源 IP 数限制、指定来源 IP 断开、目的 IP/端口限制 |
| 限速 | 每用户及节点总限速；上下行共享额度，单位 Mbps，`0` 表示不限速 |
| 跨节点 | 可选 Redis 共享来源 IP 数、连接数、独立 TCP 配额和用户上下行总速率；故障自动降级为本机限制，已有连接继续、新连接按本机限制准入 |
| PROXY protocol | TCP 入站 v1/v2、SSR UDP 入站 v2 DGRAM；可混合直连，来源白名单可选 |
| 出站 | `direct`、`redirect`，IPv4/IPv6 绑定和地址族优先顺序 |
| 路由/DNS | Geo、节点和目标规则；UDP/TCP/DoT/DoH DNS 分流、固定缓存及完整策略更新，见[网络配置](docs/NETWORK_CONFIG.md) |
| 流量 | 计量转发成功的有效载荷字节，SQLite 账本记录待发送批次；不包含 TLS/协议封装开销 |
| 运维 | 本地配置检查、JSON 日志、SIGTERM/Ctrl+C 停机、路由和证书定时重载 |

**soo 不是完整的 soga 替代品。** 未实现 gRPC、XTLS、WebSocket、ACME 自动证书、代理型出站、出站健康检查及出站 PROXY protocol。不要把其他软件的整份配置直接复制进来；字段大小写严格，未知字段会被拒绝。

## 获取与构建

仓库已公开，无需GitHub登录即可克隆：

```sh
git clone https://github.com/ydali950-design/soo.git
cd soo
```

迁移工具和程序包见[GitHub Releases](https://github.com/ydali950-design/soo/releases)。迁移前阅读[迁移说明](deploy/MIGRATE.md)，确认原配置在支持范围内。

已使用的本地编译器为 **Rust 1.96.0**；CI 固定同一版本。`Cargo.toml` 声明 `rust-version = "1.89"`，但 Rust 1.89 尚未实测，不作为当前可用构建版本的承诺。

Linux（Debian/Ubuntu）安装 C/C++ 工具链。当前 AWS-LC 非 FIPS 构建不要求 CMake、Go 或额外 bindgen；这些要求会随依赖和功能选择变化，参见 [AWS-LC Linux 构建说明](https://aws.github.io/aws-lc-rs/requirements/linux.html)。

```sh
sudo apt-get update
sudo apt-get install --yes build-essential ca-certificates
rustup toolchain install 1.96.0 --profile minimal --component rustfmt --component clippy
cargo +1.96.0 fmt --all -- --check
cargo +1.96.0 clippy --locked --all-targets -- -D warnings
cargo +1.96.0 test --locked
cargo +1.96.0 build --release --locked
```

本地构建输出为 `target/release/soo`，是服务端命令行程序。CI 显式指定目标，输出为 `target/x86_64-unknown-linux-gnu/release/soo`。

## 配置

主配置使用与soga相同的逐行 `key=value` 格式。选择 [VMess示例](examples/soo.conf)、[SSR示例](examples/soo-ssr.conf) 或 [Trojan示例](examples/soo-trojan.conf)，保存为 `soo.conf`。完整字段、Redis开关和兼容边界见 [平铺配置说明](docs/FLAT_CONFIG.md)，安装步骤见 [deploy/README.md](deploy/README.md)。示例域名使用 `.invalid`，必须替换为自己的面板和节点配置。

替换正在运行的soga，可使用[soo迁移脚本](deploy/MIGRATE.md)，支持整批预检、配置备份、逐实例切换和逆序回滚。新服务和配置统一使用soo名称，保留原soga用于回滚；先按功能差异整理配置。

```ini
type=sspanel-uim
api=webapi
server_type=v2ray
node_id=1
webapi_url=https://panel.example.invalid/
soo_webapi_key_env=SOO_PANEL_KEY
proxy_protocol=true
udp_proxy_protocol=false
force_proxy_protocol=false
```

可以删除 `soo_webapi_key_env` 改填 `webapi_key`，二者不能混写。填写密钥后的配置仅保存在受限的服务器文件中，不提交仓库。`check` 不读取环境中的面板密钥、不请求面板或创建账本；配置了远程路由、DNS 或 Geo 来源时会下载并验证这些资源。启动才实际认证面板。

无需配置监听端口或数据库：端口从面板节点取得，监听地址默认全部IPv4/IPv6，内部流量账本自动按面板和节点隔离保存，不需要安装数据库服务。已有部署明确填写的账本路径继续沿用，不要在升级时删除该配置。自动模式下，面板改端口会在同步后切换并断开旧连接；新端口占用则保留旧监听、继续同步授权并重试。

```sh
soo check --config /etc/soo/soo.conf
soo run --config /etc/soo/soo.conf
```

原 [TOML配置](examples/config.toml) 继续兼容，按原路径启动即可。以下字段名说明针对旧TOML；新格式的对应字段见上方说明。

- `panel.base_url` 为面板 HTTPS 根地址，例如 `https://panel.example.invalid/`；不能包含 `/mod_mu`、账号、query 或 fragment。程序按固定契约拼接接口，不跟随重定向，也不使用系统代理。
- `panel.key_env` 只填环境变量名。密钥通过该变量传入，配置文件中没有明文 `key` 字段。生产保持 `allow_http_loopback = false`；该开关只允许测试环境的 HTTP 回环 IP。
- `server.protocol` 为 `trojan`（默认）、`vmess` 或 `ssr`，必须与 `panel.node_id` 对应的节点协议一致。程序监听端口以 `server.listen` 为准。Trojan 密码为用户原始 UUID，服务端核对 `sha224uuid`；VMess 使用 UUID；SSR 普通用户使用 `id` 和 `passwd`，承载账号不作为计费身份。
- `server.certificate` 使用 PEM 完整证书链，`server.private_key` 使用匹配的 PEM 私钥。客户端应验证证书域名和信任链。不要关闭客户端证书验证。
- `server.block_private_addresses = true` 默认限制回环、私网等目的地址。检查发生在实际 DNS 解析结果以及重定向目标上；单一地址族绑定不会回退到未绑定的另一地址族。
- `state.database` 是当前节点专用账本；不要与其他实例共享，不要删库来处理上报错误。数据库绑定面板根地址和节点 ID，更改这两项需先核对原账本。
- 所有相对文件路径以**配置文件所在目录**为基准。顶层 `routes` 必须放在 TOML 表之前，不能误放到 `[state]` 里面。

检查本地配置、TLS 文件和已配置的本地或远程网络资源，不联系面板、不需要设置面板密钥：

```sh
soo check --config /etc/soo/config.toml
```

成功输出 `configuration_valid`。该命令不验证面板密钥是否正确、域名是否可达或真实节点互通。启动使用 `soo run --config /etc/soo/config.toml`，生产建议通过 systemd 方式传入密钥。

### 新增协议与共享限制

- VMess 仅支持 AEAD、`alterId=0`、原生 TCP、AES-128-GCM / ChaCha20-Poly1305，支持标准固定目标 UDP。未实现 TLS/WebSocket 等外层传输、XUDP、加密长度选项和无加密模式。单帧总长度上限 16384 字节，超过上限的 UDP 数据报会拒绝，不提供大包分片。
- SSR 仅支持已核验的 `chacha20-ietf` + `auth_aes128_sha1` + `tls1.2_ticket_auth` 多用户组合；`is_multi_user=2` 承载记录与普通用户记录同时由面板下发。SSR 同一监听地址绑定 TCP 和 UDP；两种端口均需可用。
- VMess/SSR 不读取 Trojan 证书文件。可参考 [VMess 配置](examples/config-vmess.toml) 和 [SSR 配置](examples/config-ssr.toml)。
- `[server.proxy_protocol]` 默认 `mode="disabled"`。`optional` 允许同端口直连与 PROXY 混用，`required` 要求每次连接携带头部。`trusted_cidrs` 可省略或设为 `[]`，此时允许任意来源发送合法头部；填写非空列表才限制传输对端 IP。TCP 支持 v1/v2，SSR UDP 按每个数据包识别 v2 DGRAM。无头部使用真实来源 IP；完整头部仍须校验格式，违规拒绝且不回退成直连。用户凭据认证始终执行；PROXY 声明 IP 用于来源策略、限额、在线列表和源 IP 选路，未配置白名单时不保证其真实性，UDP 回包仍送真实对端。配置与验收见 [可选 PROXY 模式](docs/PROXY_OPTIONAL_ACCEPTANCE.md)。
- `[distributed]` 的 `url_env` 是 Redis URL 环境变量名；`namespace` 只在同一个面板的 soo 节点间共享，不能与其他程序共用状态。IP 上限来自 `node_connector`，连接上限来自 `max_connections_per_user`，`0` 不限；同用户活跃会话采用最严格的非零速率。节点自身速率限制同时生效。
- Redis 使用专用实例/容量预算与 `maxmemory-policy noeviction`；启用访问认证，跨主机使用验证证书的 `rediss://`。Redis 不可用、超时或租约失效时自动使用本机限制，保留已有连接并允许本机额度内的新连接；本机 IP 数、连接数、用户/节点上下行总限速与实际流量计费继续生效。故障期间无法保证跨节点总额度，后台恢复协调，不补扣失联期间的速率额度。
- 恢复时按原会话身份登记仍存续的连接，避免重复计数；既有连接不会因恢复时总数超限而被关闭，健康协调状态下超限的新连接仍拒绝。元数据不一致时使用本机限制并告警，不擅自清空 Redis 状态。全部键丢失无法与新用户区分；短连接关闭不重置仍有效的速率额度。

### 授权快照和重载

默认每 `60` 秒同步面板。`ret=0`、网络错误、无效 JSON 或无效用户快照不会替换已有授权；从**最后一次成功同步**起最多保留 `stale_secs = 180` 秒，期限到达后撤销授权并终止现有连接。新进程没有磁盘授权缓存，启动时必须成功获取节点和用户信息。

面板成功响应 `ret=1` 且用户 `data=[]` 或 `data=null`，收到后立即撤权，不等待 TTL；明确撤权也不受节点限速参数校验失败影响。用户删除或策略变化在成功同步时应用；独立 TTL 任务按约一秒间隔检查，不能作为毫秒级计时保证。

面板明确切换节点协议或下发不支持的协议组合时立即撤销旧授权；不会继续沿用旧协议到 TTL。

每次同步周期还会读取指定本地网络资源及证书文件。路由、DNS、Geo 全部内容未变时不替换策略对象，因此不会重置路由轮询；其中任一内容有效变更都会重建完整策略，任一加载或解析失败均保留旧策略。证书与私钥应配套替换。**主配置文件不会自动重载**，修改本地面板地址、显式监听设置、超时、密钥等需重启服务。默认自动端口模式的面板端口变更会随同步生效。

### 路由规则

[默认示例](examples/routes.toml) 显式放行 TCP/UDP 直连；[重定向示例](examples/routes-redirect.toml) 展示指定域名的双出口轮询。重定向只改变目标地址，不提供 SOCKS、HTTP CONNECT 或其他上游代理协议。

- `enable=true` 后按配置顺序使用第一条命中路由；同一条 `rules` 是 OR，`protocol` 与规则是 AND。未匹配请求被拒绝，不隐式直连。需要兜底时显式配置 `rules=["*"]`。
- 支持 `*`、域名子串、`full:`、`domain:`、`regexp:`、`ip:`（IP/CIDR）、`geosite:`、`geoip:`、`node_id:`、`port:`（例如 `port:1-1024,12345`）。域名按 DNS 语义忽略大小写并规范末尾点；`ip:` 和 `geoip:` 不会主动对域名做 DNS 查询。
- `protocol` 支持 `tcp`、`udp`、`tcp,udp`。`balance` 支持 `random`、`round_robin`、`ip_hash`、`user_id_hash`；后两者采用本项目 FNV-1a 规则，不承诺与其他软件出口编号一致。
- 出站表名必须是 `[[routes.Outs]]`。`direct` 保留目标；`redirect` 需要 `server` 和 `port`，其中 `port=0` 保留原端口。
- `listen`、`listen_ipv4`、`listen_ipv6` 是**出站源地址**，不是入站监听端口。独立地址族字段覆盖同族 `listen`；值必须是服务器实际拥有的 IP。`listen_strategy` 为 `ipv4_first` 或 `ipv6_first`。
- 原生soo的`health_check`缺省为关闭；迁移模式要求启用路由的每条显式为false，显式启用会报错。`send_tcp_proxy_protocol`、`send_udp_proxy_protocol`只接受关闭。禁用整个路由表（`enable=false`）或未配置任何路由来源时使用直连；`.conf`也会读取同目录已有路由文件。

配置文件上限为 256 KiB；路由最多 256 条，规则总数最多 4096，单路由最多 512 条规则、64 个出口。复杂正则有额外编译限制，超限会拒绝加载。

## 流量账本和停机

流量先在内存计量，默认每 `report_secs = 60` 秒收集并落盘，再向面板报告。**异常断电或强制杀进程可能丢失最近一次成功落盘后的内存字节**，通常涉及一个采集周期；上报阻塞等情况下窗口可能更长。当前实现不承诺零丢失计费。

建议保持流量上报间隔 `60` 秒。当前面板按每日 `NodeOnlineLog` 条数除以 `1440` 计算可用率，将上报周期改成 `30` 秒可能让统计达到约 `200%`。`submit_alive_ip_min_traffic`缺省0时在线IP保留独立30秒周期；设为正数后按流量上报周期累计用户上传+下载，达到配置的KB门槛（每KB=1024字节）才上报在线IP。此过滤不影响连接与计费；独立HTTP请求期限为20秒。详见[配置及失败处理](docs/FLAT_CONFIG.md)。

面板流量接口不是幂等接口，且请求可能部分提交。批次进入发送状态后，只要结果不能确认成功，就进入 `quarantined`；进程重启也不会自动重放这类批次。`pending` 表示还没进入发送阶段的已落盘批次，可在后续运行中发送。

`quarantined` 必须由管理员结合面板记录人工核对。当前 CLI 仅提供数量检查，没有一键重发、解锁或自动补账命令。不要把隔离状态直接改回 `pending`，也不要自行重放 HTTP 请求，否则可能重复计费。

Linux 使用 `systemctl stop soo` 发送 SIGTERM；前台运行可使用 Ctrl+C。程序停止接收连接、撤权并尝试最后一次落盘和上报，最终流量上报的网络等待最多 `20` 秒；超时只隔离已经进入发送阶段的批次，未发送的 `pending` 保留。不要用 `kill -9` 代替正常停机。停止后可查看账本：

```sh
sudo -u soo /usr/local/bin/soo batches --config /etc/soo/soo.conf
```

输出 `pending=<数量> quarantined=<数量>`。该命令持有独占锁，运行服务期间调用会失败；它会将遗留的发送中批次标记为待核对。备份或人工检查数据库前停止服务，并保留账本文件及备份，不在运行中复制或编辑数据库。

## CI 与验收

[CI 工作流](.github/workflows/ci.yml) 仅在 Linux x86_64 GNU 上执行格式检查、Clippy、测试、release 构建，上传 Linux 二进制和示例配置。Action 固定到经 GitHub API 核验的完整提交 SHA；仅授予 `contents: read`，不部署节点、不发布 Release、不向面板发送请求。推送工作流后，以实际 Actions 结果确认验证状态。

现有测试使用本地模拟面板、合成用户和临时 TLS 证书，不依赖生产凭据。自动化测试通过不等同于真实客户端、真实面板、不同发行版或生产负载已验收；部署前还需完成目标环境的端到端验收。

当前功能运行验收在授权 Linux 测试机完成，最近的独立客户端互通与 Redis/DNS 结果见[网络验收记录](docs/NETWORK_ACCEPTANCE.md)。外部客户端互通用例标记为 `#[ignore]`，需要显式选择；自行准备 Linux Mihomo 二进制后，在隔离测试环境的仓库根目录运行：

```sh
SOO_TEST_MIHOMO=/absolute/path/to/mihomo cargo +1.96.0 test --locked --test mihomo -- --ignored
```

将示例路径换成实际二进制绝对路径。测试使用临时配置与回环端口，不修改系统代理或启用 TUN。较早的 Windows 客户端测试保留在对应历史记录中，不作为 Windows 程序包交付承诺。本轮本机及 CI 仅做静态检查和编译，运行测试以指定 Linux 测试机记录为准。

日志以固定错误类别、操作事件和必要的节点/批次标识为主，不输出完整面板 URL、密钥和响应正文。面板自身仍需对访问日志中的 `key` 查询参数脱敏；上游反向代理的日志不受 soo 控制。

新增协议的正式运行层、逐字节计费及性能证据见 [协议验收记录](docs/PROTOCOL_ACCEPTANCE.md)。运行 `cargo test --release --locked --test runtime_mihomo -- --ignored --test-threads=1 --nocapture` 验证三协议四种组合；独立客户端由 `SOO_TEST_MIHOMO` 指定。Linux CI 另执行真实隔离 Redis 的协调器和运行会话故障测试。

[当前验收目标](docs/PERFORMANCE_TARGET.md)要求VMess/SSR上传和下载吞吐分别高于soga，同速CPU成本允许持平、不高于soga；不要求两倍吞吐或CPU减半，必要时全部自有代码可使用Rust重构。内存、尾延迟与稳定性继续验收，不能以某项收益抵消其他回退。

[运行时与限速心跳独立实验](docs/PERFORMANCE_EVENT_TIMER_EXPERIMENT.md)完成两因素各48窗Linux对照和两路独立复算。两项均有性能代价，未集成产品代码；主线保留CPU端点与复算工具增强。该轮只比较soo相邻版本，没有新测soga，完整逐对与尾延迟双口径见报告。

[shadowsocks-rust参考评估](docs/SHADOWSOCKS_RUST_REFERENCE.md)已固定上游源码并完成交叉审查，列出缓冲、部分写入、半关闭及构建配置的适用范围；保留soo现有协议与成功flush后计费。独立TCP选项首批在旧基线SSR限速检查中断，失败记录保留；新批已完整执行，结果见下方TCP报告。

[shoes参考评估](docs/SHOES_REFERENCE.md)核对了其VMess、复制缓冲、背压测试、依赖及许可，已独立补充下载flush计费屏障、TLS半关闭后持续反向响应两项回归；Linux默认223项通过，正常产品二进制未变。其延迟flush、流计数和裸TCP零拷贝不能直接替换soo的成功flush后计费及加密转发路径。

[SSR接收帧复用实验](docs/PERFORMANCE_SSR_RECEIVE_FRAME.md)完成48性能窗、12次容量转换及三路复核：上传吞吐中位−0.26%、下载+1.87%，64连接小请求p95和连接增长RSS有代价，产品改动不合入。测量夹具就绪修复已合入并实测，全部逐窗/配对/内存记录保留；本轮没有重测soga。

[TCP选项](docs/PERFORMANCE_TCP_NODELAY.md)与[Thin→Fat LTO](docs/PERFORMANCE_FAT_LTO.md)已依次完成各48窗独立对照和交叉审计。TCP关闭入站NODELAY使VMess上传吞吐下降9.93%、SSR新连接明显变慢；Fat使VMess下载同速CPU增加2.94%、SSR下载定速新连接合池p95增加37.37%。两项均不合入，保留原TCP设置和Thin LTO。完整正负结果、失格配对及编译资源见报告；没有新的soga胜负结论。

[SSR发送端重复初始化核查](docs/SSR_SEND_INITIALIZATION_REVIEW.md)确认同帧同key两次初始化，成熟库支持克隆未更新初态；现有采样不足以证明主要瓶颈。本轮只核查，没有叠加SSR改动或宣称收益。

最近同机VMess/SSR对soga三轮实测见[缓冲优化验收报告](docs/PERFORMANCE_BUFFER_REUSE_ACCEPTANCE.md)。SSR上传满载吞吐比soga高25.24%，其余三个方向仍落后；402Mbps合格等速配对中，VMess上传CPU成本降低6.45%，VMess下载和SSR下载增加4.41%、4.12%，SSR上传此速率没有合格配对。VMess 256连接的RSS增量相对上版增加30.32%，代价与收益一起记录。**此为实验优化包，尚未实现全面领先，不替换测试机既有运行节点。** 最新[11dbab5诊断及独立因素报告](docs/PERFORMANCE_11DB_DIAGNOSIS.md)补充新采样、撤回容量策略及SSR取舍，未代替对soga的正式胜负对照。本轮性能验收的运行测试在指定Linux测试机完成，构建使用纯编译流程；常规CI的测试配置未由本次目标调整修改。此前数据见[上一轮验收](docs/PERFORMANCE_OPTIMIZATION_ACCEPTANCE.md)和[原始A/B报告](docs/PERFORMANCE_AB_ACCEPTANCE.md)，复测方法见[压测夹具](tests/performance_ab/README.md)。

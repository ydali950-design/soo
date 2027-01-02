# soo 使用文档

面向 Linux 节点管理员的中文手册。soo 是 Rust 编写的 SSPanel 节点服务端，支持已核验的 VMess、SSR 和 Trojan 组合。主配置使用 `key=value`，端口从面板获取，流量账本自动管理，不需要安装外部数据库服务，也不需要 soga 授权码。

[项目首页](../README.md) · [下载安装包](https://github.com/ydali950-design/soo/releases) · [配置示例](../examples) · [问题反馈](https://github.com/ydali950-design/soo/issues)

## 从这里开始

| 你的情况 | 阅读入口 |
| --- | --- |
| 新服务器，准备安装 soo | [安装与启动](guide/INSTALL.md) |
| 服务器正在运行 soga，准备迁移 | [从 soga 迁移](guide/MIGRATION.md) |
| 已安装 soo，需要修改配置 | [配置参数](guide/CONFIGURATION.md) |
| 面板节点未上线、授权同步失败 | [SSPanel 对接](guide/PANEL.md) |
| 选择协议、配置客户端与 PROXY protocol | [协议与连接](guide/PROTOCOLS.md) |
| 配置 TCP 跨节点配额、分流和 DNS | [TCP、路由与 DNS](NETWORK_CONFIG.md) |
| 查看日志、升级、备份或处理异常 | [运行维护与排障](guide/OPERATIONS.md) |

首次使用建议按“安装 → 面板 → 协议 → 运维”阅读；已有 soga 服务先阅读迁移页。各页命令都注明适用场景，示例中的面板域名、节点 ID 和密钥需填写自己的值。

## 版本与安装渠道

本手册的主线功能以源码提交 [`0780658`](https://github.com/ydali950-design/soo/commit/0780658e24a3edeb8ceaf3627f437aefdad95ad6) 为基准。以下为本次文档发布时核验的状态：

| 渠道 | 内容 | 使用方式 |
| --- | --- | --- |
| 公开迁移预发布 [`migration-20270102.2`](https://github.com/ydali950-design/soo/releases/tag/migration-20270102.2) | 包含在线 IP 上报门槛和迁移回滚修复；不包含本轮新增的独立 TCP 配额、DNS 规则及网络资源迁移增强 | 按该 Release 的固定命令迁移正在运行的 soga；不用于升级已有 soo |
| 当前主线源码 | 包含新增 TCP 跨节点限制、Geo/节点路由、DNS 分流及相应迁移支持 | 按[源码安装步骤](guide/INSTALL.md)构建；新的自动迁移包尚未发布 |

公开包是 **Linux x86_64 glibc 预发布包**，没有 Windows 或 ARM 安装包。程序内版本仍为 `0.1.0`；判断功能范围时同时核对源码提交或 Release 标签，不只看 `soo --version`。

## 功能目录

| 主题 | 说明 |
| --- | --- |
| [基本配置](guide/CONFIGURATION.md) | 面板、节点、监听、超时、文件路径、同步和上报周期 |
| [协议配置](guide/PROTOCOLS.md) | VMess AEAD TCP、SSR 多用户、Trojan TLS，以及实际支持的 UDP 方式 |
| [面板接口](guide/PANEL.md) | `/mod_mu` 路径、节点类型、自动端口、WAF/CDN 放行要求 |
| [共享限制](guide/CONFIGURATION.md) | Redis IP/速度共享与 TCP 独立限额；故障降级和恢复 |
| [路由与 Geo](NETWORK_CONFIG.md) | 首条命中、`direct`/`redirect`、节点规则、域名/IP/Geo 规则 |
| [DNS](NETWORK_CONFIG.md) | UDP/TCP/DoT/DoH、规则组、缓存、IPv4/IPv6 策略 |
| [在线 IP 上报](guide/CONFIGURATION.md) | `submit_alive_ip_min_traffic` 门槛、采样窗口及与计费的区别 |
| [更新与故障处理](guide/OPERATIONS.md) | systemd、日志、证书、账本、升级和常见原因 |
| [迁移与回滚](guide/MIGRATION.md) | 单命令入口、预检、结果识别、冻结回滚命令 |

路由出口目前仅支持 `direct`、`redirect`。BT 识别、SSR 设备数限制、主动出站健康检查、代理型出口、出站 PROXY protocol、gRPC/XTLS/WebSocket 和自动申请证书尚未实现。开启未支持的配置会被拒绝；已支持的入站 PROXY protocol 见协议页。

Redis 故障时，已有连接继续，新连接按本机限制准入；此时不保证全节点总额度。soo 与 soga 的 Redis 数据格式不同，混跑不构成统一共享限额。

## 深入参考

日常使用优先阅读上面的主题页。需要排查具体兼容行为或审查实现时，再查看：

- [完整平铺配置契约](FLAT_CONFIG.md)与[旧 TOML 示例](../examples/config.toml)。
- [迁移操作细节](../deploy/MIGRATE.md)、[自动入口合同](../deploy/soo-migrate-auto.schema.md)和[核心迁移合同](../deploy/soo-migrate.schema.md)。
- [TCP、路由与 DNS 验收](NETWORK_ACCEPTANCE.md)、[在线 IP 门槛验收](ONLINE_IP_THRESHOLD_ACCEPTANCE.md)、[可选 PROXY 验收](PROXY_OPTIONAL_ACCEPTANCE.md)。
- [协议验收](PROTOCOL_ACCEPTANCE.md)、[性能目标](PERFORMANCE_TARGET.md)和[性能实测](PERFORMANCE_BUFFER_REUSE_ACCEPTANCE.md)。性能目标不等于已实现结果。

报障时提供 Release 标签或提交、Linux 发行版、协议、操作时间和脱敏日志。不要公开面板密钥、完整配置、Redis 密码、私钥或账本内容。

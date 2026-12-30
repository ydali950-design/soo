# 测试机替换进度

用户已授权将测试机两个 soga 实例替换为 soo。本记录不包含真实地址、节点标识、凭据或原始配置。

## 已完成

- 自动配置版本产品提交`f10c20682044971679753f9f00e4c5f4746f4ec8`双平台CI全部成功。最新Linux程序已追加暂存、校验SHA-256并实际执行version/check；两份原配置对应的审阅草稿为0600，省略监听地址/端口/账本路径，均通过本地配置检查。草稿明确标注`review-only`和`migration_ready=false`，差异清单仍阻止激活；暂存前后原服务、配置、二进制和备份保持一致。详见[自动配置验收](AUTOMATIC_CONFIG_ACCEPTANCE.md)。

- 重新读取实际配置、面板协议、systemd 状态和监听，没有沿用旧截图直接停服。
- 在测试机 root 专属目录备份原程序、两个实例配置和 systemd 模板，记录哈希及原服务状态，保留回滚步骤。
- 已核对 VMess TCP/AEAD 与 SSR 多用户的具体组合；本地独立客户端互通和实际 HTTP 计量验证见 [协议验收](PROTOCOL_ACCEPTANCE.md)。
- 按用户要求实现 Redis 故障本机降级与后台恢复，实际进度见 [Redis 验收](REDIS_FALLBACK_ACCEPTANCE.md)。
- 新 Linux 产物来自成功 CI 提交 `c573e9370d7d7b56cbf04d113ccb64d51d8e81d8`，已暂存到原迁移备份目录的独立子目录，实际执行版本和两个协议示例检查均通过。二进制 SHA-256 为 `c84e3ff180ac45ab99ff651409dc21174745f3d95788f4e6a5a272d95ec722a6`；暂存前后再次核对原配置、原程序、备份哈希和服务状态均未变。
- 原两个 soga 未停止或替换，未让两个实现同时为同一节点上报流量。

## 切换前仍需明确

| 原配置或现场事实 | soo 对照及待确认内容 |
| --- | --- |
| `proxy_protocol=true`，未配置 `force_proxy_protocol` | 文档默认 force=false，接收不等于强制中转。soo 使用 `optional` 兼容同端口直连/中转；按用户要求可省略来源白名单接受任意来源合法头部，非空列表才限制来源。新 `.conf` 的 `proxy_protocol`、`udp_proxy_protocol` 分别控制 TCP 和 SSR 原生 UDP；旧 TOML 只有省略 `server.udp_proxy_protocol` 时才沿用 TCP 配置。验收状态见 [可选 PROXY 模式](PROXY_OPTIONAL_ACCEPTANCE.md)。旧 `tunnel_proxy_protocol` 不能作为隧道在用或 UDP 已启用的证据。 |
| `forbidden_bit_torrent=true` | soo 当前未实现等价 BT 流量识别/禁止，不能静默取消。需要保留该能力后切换，或用户明确允许仅测试机暂不限制 BT。 |
| `submit_alive_ip_min_traffic=30` | 已确认每上报周期用户流量不足 30 KB 时不上报其在线 IP；soo 目前没有该过滤，属于明确差异。 |
| `ssr_cid_limit=true` | 已确认 SSR 协议单端口按设备数限制，关闭才改为 IP 数；soo 的来源 IP、连接数和撤权控制不能替代该设备计数。 |
| 原服务为 IPv4/IPv6 监听 | 最终监听配置须通过测试机实际双栈请求验证，不能只依据 `bindv6only=0` 宣称通过。 |

## 后续切换顺序

完整默认值、现场配置与证据边界见 [配置语义核验](SOGA_CONFIG_SEMANTICS.md)。

1. 核对新 Linux 交付产物哈希、版本和实际配置；为每个实例准备独立账本与受限凭据文件。
2. 一次只切换一个实例：先停止该原实例、确认端口释放，再启动对应 soo；原配置与二进制保持可回滚。
3. 使用实际客户端验证 IPv4/IPv6、TCP/UDP、面板同步和流量增量；核验 Redis 故障降级事件。遇到失败先停止对应 soo、保留账本待核对，再恢复原服务。

当前准备和隔离验收不等同已经完成测试机替换，也不等同生产面板计费已验收。

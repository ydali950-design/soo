# 测试机替换进度

用户先授权一个 VMess 实例切换，随后追加授权 SSR 也切到 soo 测试，两个原 soga 均保留回滚。本记录不包含真实地址、节点标识、凭据或原始配置。

## 当前状态

2026-12-30 已完成 VMess、SSR 分别切换及真实 soga 回滚演练，最终两个实例均运行 soo，原 soga 停止禁用并保留。后续账户两窗口最终净扣量对齐，IPv6 TCP 与常规 UDP 入站、公网 HTTPS/DNS 出站通过。8192 字节原生 UDP 在独立公网 Linux 成功，Windows 与 Mac 路径存在传输丢失；Mac 回程已取得双端抓包边界，不宣称所有链路大包通过。详见 [专项验收](UDP_BILLING_IPV6_ACCEPTANCE.md)、[VMess 实机验收](VMESS_LIVE_ACCEPTANCE.md) 和 [SSR 实机验收](SSR_LIVE_ACCEPTANCE.md)。

用户已明确接受以下测试期功能差异，授权 VMess 和 SSR 的受控测试切换。此授权不代表缺失能力已实现或生产等价替换已通过。

## 切换前准备记录

- 自动配置版本产品提交`f10c20682044971679753f9f00e4c5f4746f4ec8`双平台CI全部成功。最新Linux程序已追加暂存、校验SHA-256并实际执行version/check；两份原配置对应的审阅草稿为0600，省略监听地址/端口/账本路径，均通过本地配置检查。草稿明确标注`review-only`和`migration_ready=false`，差异清单仍阻止激活；暂存前后原服务、配置、二进制和备份保持一致。详见[自动配置验收](AUTOMATIC_CONFIG_ACCEPTANCE.md)。

- 重新读取实际配置、面板协议、systemd 状态和监听，没有沿用旧截图直接停服。
- 在测试机 root 专属目录备份原程序、两个实例配置和 systemd 模板，记录哈希及原服务状态，保留回滚步骤。
- 已核对 VMess TCP/AEAD 与 SSR 多用户的具体组合；本地独立客户端互通和实际 HTTP 计量验证见 [协议验收](PROTOCOL_ACCEPTANCE.md)。
- 按用户要求实现 Redis 故障本机降级与后台恢复，实际进度见 [Redis 验收](REDIS_FALLBACK_ACCEPTANCE.md)。
- 新 Linux 产物来自成功 CI 提交 `c573e9370d7d7b56cbf04d113ccb64d51d8e81d8`，已暂存到原迁移备份目录的独立子目录，实际执行版本和两个协议示例检查均通过。二进制 SHA-256 为 `c84e3ff180ac45ab99ff651409dc21174745f3d95788f4e6a5a272d95ec722a6`；暂存前后再次核对原配置、原程序、备份哈希和服务状态均未变。
- 准备阶段未停止或替换原两个 soga；之后逐实例实际切换见上方当前状态。同一节点未让两个实现同时运行上报。

## 尚未等价实现的行为与验证边界

| 原配置或现场事实 | soo 对照及待确认内容 |
| --- | --- |
| `proxy_protocol=true`，未配置 `force_proxy_protocol` | 文档默认 force=false，接收不等于强制中转。soo 使用 `optional` 兼容同端口直连/中转；按用户要求可省略来源白名单接受任意来源合法头部，非空列表才限制来源。新 `.conf` 的 `proxy_protocol`、`udp_proxy_protocol` 分别控制 TCP 和 SSR 原生 UDP；旧 TOML 只有省略 `server.udp_proxy_protocol` 时才沿用 TCP 配置。验收状态见 [可选 PROXY 模式](PROXY_OPTIONAL_ACCEPTANCE.md)。旧 `tunnel_proxy_protocol` 不能作为隧道在用或 UDP 已启用的证据。 |
| `forbidden_bit_torrent=true` | soo 当前未实现等价 BT 流量识别/禁止。用户已接受本次测试机的该项差异。 |
| `submit_alive_ip_min_traffic=30` | 已确认每上报周期用户流量不足 30 KB 时不上报其在线 IP；soo 目前没有该过滤，属于明确差异。 |
| `ssr_cid_limit=true` | 已确认 SSR 协议单端口按设备数限制，关闭才改为 IP 数；soo 的来源 IP、连接数和撤权控制不能替代该设备计数。 |
| 原服务为 IPv4/IPv6 监听 | 公网 IPv4 已通过；后续临时获取真实 IPv6 地址并完成专项验收，测试后恢复禁用。原生大 UDP 保留链路差异。 |

## 后续切换顺序

完整默认值、现场配置与证据边界见 [配置语义核验](SOGA_CONFIG_SEMANTICS.md)。

1. 核对新 Linux 交付产物哈希、版本和实际配置；为每个实例准备独立账本与受限凭据文件。
2. 一次只切换一个实例：先停止该原实例、确认端口释放，再启动对应 soo；原配置与二进制保持可回滚。
3. 使用实际客户端验证 IPv4/IPv6、TCP/UDP、面板同步和流量增量；核验 Redis 故障降级事件。遇到失败先停止对应 soo、保留账本待核对，再恢复原服务。

当前 VMess 和 SSR 均已在测试机切换到 soo，原服务可回滚。账户专项验收已完成两窗口净扣量核对；旧面板并发读后写与非幂等上报的风险，不因本次对账通过而消失。

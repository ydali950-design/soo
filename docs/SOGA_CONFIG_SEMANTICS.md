# soga 配置与默认行为核验

当前源码新增独立TCP跨节点配额、Geo/节点规则、直连与重定向路由、DNS分流及资源迁移；支持范围与差异见[网络配置](NETWORK_CONFIG.md)。本轮soga隔离探针确认缓存0在595秒仍命中、605.216秒重新查询，soo按默认10分钟处理。下文历史记录不代替本轮最终Linux验收。

2027-01-02后续更新：用户要求继续实现在线IP上报门槛。最新版代码支持`submit_alive_ip_min_traffic`，转换保留合法值；BT禁止仍延期。此前公开的migration-20270102.1确实移除并披露两项，不因源码更新改变旧包行为。当前配置说明见[在线IP窗口与失败处理](FLAT_CONFIG.md)，自动转换见[迁移说明](../deploy/MIGRATE.md)。下面保留2026-12-30的原始语义核验，不将历史未确认状态当作最新版验收结果。

核验日期：2026-12-30。只读复查测试机的两个 soga 实例；配置哈希与先前备份一致，进程参数指向所核对的配置，环境中未出现应用配置变量，服务 PID、启动时间及 active 状态未变化。

## 结论

不能概括为所有功能都要手工添加配置才生效。需区分程序缺省值、发行包模板主动填写的值、现场配置和功能适用条件。尤其是接收入站 PROXY 头，不等同于强制中转。

| 字段 | 官方文档缺省值 | 测试机配置 | 已确认语义 |
| --- | --- | --- | --- |
| `proxy_protocol` | `false` | 两实例 `true` | 接收 PROXY 头；仅此字段不能认定直连被禁止。 |
| `udp_proxy_protocol` | `false` | 两实例均未配置 | SS/SSR UDP 的接收开关；不能用旧 `tunnel_proxy_protocol` 替代其语义。 |
| `force_proxy_protocol` | `false` | 两实例均未配置 | 强制接收 PROXY 才禁止直连；现场应按文档非强制缺省理解，未执行真实直连/中转混用验收。 |
| `tunnel_proxy_protocol` | 当前文档未列出 | 两实例 `true`，均无 `tunnel_enable` | 已保存的官方配置手册和 3.2.0 发行包模板均未列此旧字段，不能仅凭它判断正在使用隧道或已开启 UDP PROXY。其兼容处理未确认。 |
| `forbidden_bit_torrent` | `false` | 两实例 `true` | BT 禁止已配置开启；文档明确不能完整覆盖所有 BT 流量，本次未执行实际 BT 拦截验收。 |
| `ssr_cid_limit` | `true` | SSR 实例 `true` | SSR 协议单端口按设备数限制；关闭后按 IP 数限制，不等同关闭全部用户限额。 |
| `submit_alive_ip_min_traffic` | `0` | 两实例 `30` | 单位 KB；用户在一个上报周期内流量低于门槛，不上报其在线 IP。不是代理连接开关，也不是免计费门槛。 |
| `redis_enable` | `false`，旧字段 | 两实例 `true` | 文档说明旧字段转换为 Redis IP/设备数限制；当前文件没有新字段覆盖。全局 TCP 连接数和速度另有独立开关，不能由旧 IP 限制开关推导已开启。 |

3.2.0 官方发行包的 `soga/soga.conf` 主动写入 `forbidden_bit_torrent=true`，而 PROXY TCP/UDP 及 Redis IP/速度限制写为 `false`。这解释了文档默认值与安装模板不同，不应把模板值当程序缺省值。

## 对 soo 迁移判断的修正

- soo已提供[整份key=value配置](FLAT_CONFIG.md)，TCP、SSR原生UDP接收分别使用`proxy_protocol`、`udp_proxy_protocol`，`force_proxy_protocol`只约束已开启的方向。旧TOML仍兼容；格式兼容不代表原soga的全部能力已实现。
- soo 的 `optional` 入站 PROXY 模式对应“接收已开、强制未开”的直连与中转混用行为，不能映射成 `required`。按用户新要求，`trusted_cidrs` 省略或空列表允许任意来源发送合法头部，非空列表才限制中转IP。头部声明来源用于IP策略但不替代用户凭据认证。实现和验证状态见 [可选 PROXY 模式](PROXY_OPTIONAL_ACCEPTANCE.md)。
- BT 禁止是实际配置差异，soo 目前尚未实现等价检测。不能因原自定义规则文件为空就认定该能力未开启。
- SSR 设备数限制与 soo 当前按来源 IP 的限额不同；SSR 重放保护中的 client ID 不等同设备配额实现。
- 在线 IP 的 30 KB/周期过滤属于已确认的迁移差异，应单独处理，不能再标记为单位未知。
- 本语义核验阶段未修改产品代码、测试机配置或服务；后续用户已授权实现 `optional`，隔离验收单独记录，未替换原 soga 服务。

## 证据来源与时效

- 用户此前授权保存的 [soga 配置文档](https://aagit.yougotme.cc/soga/soga-config)：本地 `work/aispeed-rust-backend/reference/soga-config.txt` 第 160–162、166–186、294、308、340 行。
- 同一授权资料的 [SSR 单端口文档](https://aagit.yougotme.cc/ssr/sspanel-ssr-single-port) 与 [路由配置](https://aagit.yougotme.cc/other/routes-config)。路由中向上游发送 PROXY 的字段为 `send_tcp_proxy_protocol`、`send_udp_proxy_protocol`，与入站接收不同。
- [官方 3.2.0 发布页](https://github.com/vaxilu/soga/releases/tag/3.2.0) 和对应 Linux amd64 发布包；只读取模板，未运行下载程序。压缩包 SHA-256：`a33ca50ec3c3d4105d7347fcc50e369af132a5b7bb4911b96986a44968fecbd6`。
- 当前重新访问受限手册返回 HTTP 403，包括使用用户已授权凭据的请求；没有声称本次成功刷新该手册，也没有采用第三方同名实现推断商业 soga 行为。

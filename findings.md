# 核验事实

- 本地面板节点接口 `/mod_mu`，query `key` 认证；HTTP 200 不代表 `ret=1`。
- Trojan `sort=14`，`sha224uuid` 从原始 UUID 派生。原始 UUID 空值时订阅与节点接口不一致，必须拒绝，不猜密码。
- 用户 IP 个数限制字段 `node_connector`；`node_speedlimit` 单位 Mbps。限速合并为本项目明确规范：每用户、每节点上下行共享总限速。
- `forbidden_ip` 为逗号分隔 IP/CIDR；`forbidden_port` 端口段语法未由现有源码确认，首版只接受明确的单个端口列表，其余报不支持。
- `disconnect_ip` 是来源 IP 的逗号分隔列表，空值或 null 表示空列表。
- 流量为原始字节增量，倍率由面板处理。旧接口无去重且可能部分提交，不自动重试未知结果。
- 文档路由启用后首条命中；无匹配拒绝，明确关闭时直连。
- 参考协议 https://trojan-gfw.github.io/trojan/protocol 。使用标准 TLS 库，不自行实现密码原语。

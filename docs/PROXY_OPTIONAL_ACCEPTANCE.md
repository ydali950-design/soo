# 可选 PROXY 模式

## 配置与行为

```toml
[server.proxy_protocol]
mode = "optional"
trusted_cidrs = ["192.0.2.10/32"]
```

`192.0.2.10/32` 仅为文档示例，部署时必须替换为实际中转服务器 IP 或网段。不要使用全网信任代替来源核验。

| 模式 | 无 PROXY 头 | 完整 PROXY 头 |
| --- | --- | --- |
| `disabled`（默认） | 原样交业务协议 | 原样交业务协议，不解析 |
| `optional` | 原样交业务协议，使用真实连接来源 | 真实对端可信且头部合法才接收，使用声明来源 |
| `required` | 拒绝 | 真实对端可信且头部合法才接收 |

- TCP 同时支持 v1 与 v2；探测只保留最长 12 字节签名前缀。部分签名失配或 EOF 时原样回放；完整签名之后的截断、非法长度、错误传输或不可信对端一律拒绝，不能通过解析失败回退直连。
- PROXY 识别、TLS/协议认证共用 `handshake_timeout_secs`，没有新增固定等待或独立续期；没有完整签名的连接仍须通过自身协议认证。
- SSR UDP 逐包识别 v2 DGRAM；每个带头数据包独立校验，不沿用前一包来源。无头包直接进入 SSR 解码，回包始终发给真实传输对端。TCP 与 SSR UDP 当前共用同一 `mode` 和 `trusted_cidrs`，并非 soga 两个独立开关的逐项复制。
- 可信来源仍是权限边界。v1 UNKNOWN/v2 LOCAL 沿用真实对端；声明来源用于授权、IP 限额和在线列表，PROXY 头部本身不计入业务流量。
- 完整签名是该监听端口的保留前缀；业务数据恰好完整命中时也按 PROXY 处理。部分相同字节不会造成业务数据丢失。

## 验证状态

实现与集成测试进行中；最终结果待记录。6.3 Astra Ultra 已完成设计复核，最终代码审计待执行。

独立客户端验收命令：

```powershell
$env:SOO_TEST_MIHOMO = '<Mihomo 可执行文件绝对路径>'
$env:SOO_TEST_RUNTIME_OPTIONAL_PROXY_REPORT = '<验收 JSON 绝对路径>'
cargo test --release --locked --test runtime_mihomo independent_runtime_optional_proxy_mixed_connections_and_datagrams -- --ignored --exact --nocapture
```

验收只使用合成面板、测试用户和回环套接字，不修改操作系统代理/TUN，不替换测试机原 soga，不向生产面板上报流量。

# soo

Rust 原生 SSPanel 节点服务端。首版开发范围：Trojan + TLS，TCP/UDP，授权用户同步与撤销，路由分流和增量流量上报。

当前处于实现和验收阶段，尚未发布生产版本。代理进程不调用外置代理核心。

构建和测试：

```sh
cargo test --locked
cargo build --release --locked
```

密钥、证书与真实面板配置不得提交。线上计费接口不幂等，发送结果未知的批次不得自动重放。

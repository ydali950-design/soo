# 平铺配置验收

用户选择整份 `key=value` 配置；实现范围和迁移差异见 [配置说明](FLAT_CONFIG.md)。测试使用合成面板、用户和回环端口，不向生产面板上报流量。

## 审计与集成

6.3 Astra Ultra独立只读复核解析器、运行层和主任务接入。发现并修正：Redis独立开关影响其他节点名额、TCP关闭空闲超时连带取消UDP期限、内联Redis密码中的百分号被重复解码，以及全部共享限制关闭仍要求Redis连接环境变量。最终未发现高、中风险阻断；审计者未执行测试，运行验证由主任务完成。

| 任务 | 独立分支 | 原提交 | 主仓集成 |
| --- | --- | --- | --- |
| flat_parser | codex/20261230-164941/flat_parser | 94343e2、b4ecb25 | a4553f3、ad03b35 |
| flat_runtime | codex/20261230-164941/flat_runtime | b4d2255 | 66c6161 |

## 本地验证

- `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`通过。
- `cargo test --locked`：177项通过。其中17项解析器用例，5项配置加载/命令行/脱敏回归；11项正式daemon验收包含两种密钥来源的实传与实际HTTP计费、旧TOML共享限制全关时无需Redis环境变量。
- TCP无限空闲与UDP有限期限、UDP over TCP独立时限通过真实服务测试。旧TOML示例继续通过。
- Redis实际实例测试由Linux CI执行；本机默认测试中的忽略项不能计入已执行数量。

## 重现命令

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
$env:SOO_TEST_MIHOMO = '<独立Mihomo程序绝对路径>'
cargo test --release --locked --test runtime_mihomo independent_runtime_optional_proxy_mixed_connections_and_datagrams -- --ignored --exact --nocapture
cargo test --release --locked --test runtime_mihomo independent_runtime_flat_config_separates_tcp_and_udp_proxy_switches -- --ignored --exact --nocapture
```

## 边界

- PROXY分向互通用例验证启用方向带头和关闭方向直连成功；强制模式拒绝无头连接由已有解析器和服务端回归验证，不把正向互通当作负向验收。
- 原soga的BT检测、SSR设备数、在线流量门槛、仅TCP的Redis限额等尚未实现，配置检查明确拒绝。不得直接覆盖原soga配置后启动。
- 同namespace的soo节点先统一升级再启用独立开关。迁移旧soo配置须保留原计费账本路径。
- 未在测试机替换原soga或执行生产部署；隔离验证不等同公开网络和长期容量验收。

# 可选 PROXY 模式

## 配置与行为

新`.conf`格式使用与soga同名的独立开关：

```ini
proxy_protocol=true
udp_proxy_protocol=false
force_proxy_protocol=false
```

这表示TCP允许直连与PROXY混用，SSR原生UDP不解析PROXY头。需要SSR UDP也接收头部时设`udp_proxy_protocol=true`；`force_proxy_protocol=true`仅强制已开启的方向。完整配置见[平铺配置说明](FLAT_CONFIG.md)。下面是仍兼容的旧TOML写法：

```toml
[server.proxy_protocol]
mode = "optional"
```

不需要填写中转IP。`trusted_cidrs` 省略或设置为 `[]` 时，允许任意来源发送合法PROXY头；已有配置填了非空列表时仍会限制来源，若不需要限制应删除该项或改为空列表。需要限制时可填写实际来源网段，例如文档地址 `trusted_cidrs = ["192.0.2.10/32"]`。

| 模式 | 无 PROXY 头 | 完整 PROXY 头 |
| --- | --- | --- |
| `disabled`（默认） | 原样交业务协议 | 原样交业务协议，不解析 |
| `optional` | 原样交业务协议，使用真实连接来源 | 头部合法即接收，使用声明来源；非空名单额外限制对端 |
| `required` | 拒绝 | 头部合法即接收；非空名单额外限制对端 |

- TCP 同时支持 v1 与 v2；探测只保留最长 12 字节签名前缀。部分签名失配或 EOF 时原样回放；完整签名之后的截断、非法长度、错误传输一律拒绝，配置非空名单后不匹配的对端也会拒绝，不能通过解析失败回退直连。
- PROXY 识别、TLS/协议认证共用 `handshake_timeout_secs`，没有新增固定等待或独立续期；没有完整签名的连接仍须通过自身协议认证。
- SSR UDP 逐包识别 v2 DGRAM；每个带头数据包独立校验，不沿用前一包来源。`optional` 模式下无头包直接进入 SSR 解码，`required` 拒绝无头包，回包始终发给真实传输对端。旧TOML未指定独立UDP表时继续共用原`mode`和`trusted_cidrs`；新`.conf`按TCP、UDP两个开关分别处理。
- 不限制中转IP不会取消用户凭据认证，也不会改变计费用户。PROXY声明IP未经真实性核验，会影响来源封禁、IP数量限制（含Redis共享限制）、在线列表和按来源IP的哈希选路。v1 UNKNOWN/v2 LOCAL 沿用真实对端；PROXY头部本身不计入业务流量。
- 完整签名是该监听端口的保留前缀；业务数据恰好完整命中时也按 PROXY 处理。部分相同字节不会造成业务数据丢失。

## 验证状态

### 本轮：整份key=value配置

TCP/UDP独立开关、Redis独立开关、旧TOML兼容及实际代理计费的最新结果见[平铺配置验收](FLAT_CONFIG_ACCEPTANCE.md)。下方来源白名单和初版optional结果保留为历史记录。

### 来源白名单可选

用户明确要求不必来自可信中转IP；省略或空名单允许任意来源，显式非空名单仍限制。产品及完整测试提交为 `a9cd1fb7d4ae9e24c4cae188c6d95a6f47c10b5f`。

- Windows 本地 `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`、`cargo build --release --locked` 全部通过；默认 **150 项**测试，其中 PROXY 解析器14项、正式服务13项。
- 新增服务测试覆盖空名单的直连/v1/v2、来源记录和双向精确计费；`required` 继续拒绝无头连接，完整非法头拒绝，合法PROXY头不能绕过业务用户认证。原非空白名单限制回归保留并通过。
- 实际release二进制分别检查省略 `trusted_cidrs` 和显式 `trusted_cidrs=[]` 的配置，均输出 `configuration_valid`。
- 独立 Mihomo release 混用验收 **9.82 秒通过**。本轮四组配置均省略来源名单，报告明确记录 `trusted_cidrs=[]`；直连/v1/v2、SSR同一套接字direct/v2/direct及实际HTTP计费通过。VMess两组和Trojan每向25,169,550字节，SSR每向25,168,308字节，均与业务载荷一致；账本为空，SSR的28字节头未计费。该次记录提交为 `e23db3964f37410f3f6ef5b7fc37f584daad5f6a`，后续提交仅修改文档和服务测试，产品源码及该互通测试无差异。
- 6.3 Astra Ultra只读交叉审计未发现高、中风险阻断；已落实文档建议，将无头UDP进入SSR解码明确限定为 `optional`。执行测试的是主任务。
- [GitHub CI #52709528178](https://github.com/ydali950-design/soo/actions/runs/52709528178) 已全部成功：Linux/Windows各150项默认测试、fmt、Clippy、release构建通过；Linux额外16项真实Redis协调器和4项正式服务回归通过。两平台产物已下载，文档记录提交不改变已验证的产品和测试代码。

以下上一轮测试保留为历史证据。来源声明真实性及尚未单独覆盖的UDP权限负向验收边界仍适用。

### 上一轮：optional混用与显式来源名单

产品和测试基准为 `6684f65c1f73b4b204f4b86ff8f470a6e24106f9`。6.3 Astra Ultra 完成设计、初审和最终代码复核，最终未发现高/中风险阻断；模型只读审计，测试由主任务执行。真实回归发现的零容量读取等待已修复并补用例；初审指出的测试任务清理与异常观察已修复。

- Windows 本机 `cargo fmt --all -- --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked` 均通过，默认测试 **144 项**。其中解析器 12 项，PROXY 正式服务 9 项。
- `cargo build --release --locked` 通过；实际二进制 `soo --version`、VMess/SSR示例及临时 `optional` 配置检查通过。旧 `required` SSR UDP独立客户端回归2.25秒通过：三包回显、每向1242字节，84字节头不入账。
- TCP 真实服务验证同端口直连/v1/v2、真实/声明来源在线列表、来源封禁、IP 额度共用、未受信来源只能直连、非法完整头拒绝、分片和统一握手期限。拒绝链路不创建上游、不产生业务计费。
- 独立 Mihomo `soo-interop-ca6e5aa` 的 release 混用验收 **11.01 秒通过**，通过真实 `daemon::run`、套接字和模拟 SSPanel HTTP 上报；同协议三个 TCP 客户端并发，每条双向各校验 8 MiB。结果如下。

| 协议 | 同端口直连/v1/v2 TCP | UDP | 每向实际上报字节 |
| --- | --- | --- | ---: |
| VMess AES-128-GCM | 通过 | 三种TCP接入路径均通过 | 25,169,550 |
| VMess ChaCha20-Poly1305 | 通过 | 三种TCP接入路径均通过 | 25,169,550 |
| SSR 多用户 | 通过 | 直连与同一中转套接字direct/v2/direct交替通过 | 25,168,308 |
| Trojan TLS | 通过 | 三种TCP接入路径均通过 | 25,169,550 |

四组合实际 POST 上下行累计均与业务载荷逐字节一致，停机账本 `pending=0`、`quarantined=0`。SSR 三个交替数据包均回到真实对端，28 字节 PROXY 头未入账。UDP声明来源交替触发服务权限拒绝尚未单独做运行层负向验收；UDP解析来源已由模块测试覆盖，不将TCP授权测试扩大宣称为UDP实测。

[GitHub CI #52702037741](https://github.com/ydali950-design/soo/actions/runs/52702037741) 成功完成：Linux x86_64 GNU、Windows x86_64 MSVC 各144项默认测试、fmt、Clippy、release构建全部通过；Linux另执行16项真实Redis协调器和4项正式服务回归，均通过。两平台二进制、示例和许可证已上传CI。后续Markdown记录不改变这一产品/测试提交。

两个独立实施 Worktree 的提交已集成并完成本地验证，检查工作区干净和 `git cherry` 无未集成补丁后非强制清理，保留原分支与提交。详细任务映射见 [审计记录](AUDIT.md#非强制-proxy-接收)。

独立客户端验收命令：

```powershell
$env:SOO_TEST_MIHOMO = '<Mihomo 可执行文件绝对路径>'
$env:SOO_TEST_RUNTIME_OPTIONAL_PROXY_REPORT = '<验收 JSON 绝对路径>'
cargo test --release --locked --test runtime_mihomo independent_runtime_optional_proxy_mixed_connections_and_datagrams -- --ignored --exact --nocapture
```

验收只使用合成面板、测试用户和回环套接字，不修改操作系统代理/TUN，不替换测试机原 soga，不向生产面板上报流量。

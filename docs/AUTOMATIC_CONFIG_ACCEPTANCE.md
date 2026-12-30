# 自动端口与内部账本验收

本轮按用户要求取消新`.conf`中的必填监听端口、地址和数据库路径。保留既有显式值和旧TOML，不搬移或丢弃旧账本。

## 已验证

- 面板读取VMess内部端口、SSR覆盖/唯一承载用户端口和Trojan明确单值端口；未知字段、非法数值、协议不支持各自报错，不猜偏移方向。
- 新配置默认`[::]`，已验证双栈TCP建连和SSR UDP双向收发；UDP被占用时释放部分TCP绑定。
- 正式daemon验证端口占用重试、改回旧端口、用户撤权、切换前后精确累计计费及重启不重报。
- 切换时原HTTP流量上报仍在等待响应，切换成功后两个批次均确认，没有隔离或重复发送。
- Windows省略账本路径后，真实子进程自动创建账本、计费并在重启后打开同一账本；测试使用临时LOCALAPPDATA。Linux路径推导由配置测试覆盖，正式systemd目录权限仍需部署验收。
- 6.3 Astra Ultra只读交叉审计已修正端口格式错误分类和测试代理监听范围；未发现其余高、中风险阻断。

## 独立客户端

`independent_runtime_panel_port_reload_preserves_tcp_udp_billing` 使用独立Mihomo构建，真实TCP/UDP与回环模拟面板，13.04秒通过。

| 协议 | 上行有效载荷 | 下行有效载荷 | 实际面板上报 |
| --- | ---: | ---: | --- |
| VMess AES-128-GCM | 16,779,700 | 16,779,700 | 一致 |
| SSR已支持组合 | 25,168,308 | 25,168,308 | 一致 |
| Trojan TLS | 16,779,700 | 16,779,700 | 一致 |

SSR额外在新端口UDP被占用时验证旧端口仍可新建TCP连接并实传、新TCP未残留；释放占用后自动切换成功。旧TCP/UDP端口可重新绑定。三组重启后均无重复上报。

独立客户端SHA-256：`11f9840f88395b187a1a42c44d5c5417402787677843ddc9fa18e430671362a3`。

## 验证命令和边界

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --test runtime_mihomo independent_runtime_panel_port_reload_preserves_tcp_udp_billing -- --ignored --nocapture
```

独立客户端命令需要`SOO_TEST_MIHOMO`。测试代理均仅监听回环，默认全接口双栈另用无代理转发能力的socket测试覆盖。上述不是公开网络性能或生产面板计费验收。测试机原soga仍在运行，未切换。

产品提交`f10c20682044971679753f9f00e4c5f4746f4ec8`的[CI #52725476979](https://github.com/ydali950-design/soo/actions/runs/52725476979)全部成功：Windows 192项、Linux 190项默认测试，Linux额外24项真实Redis测试，双平台fmt、Clippy与release构建通过。CI之后仅补强验收断言与文档；主任务16项acceptance、fmt与Clippy再次通过，产品源码及Cargo依赖没有变化。

Linux正式产物已在授权测试机的独立暂存目录执行版本和VMess/SSR配置检查；两份由原配置生成的审阅草稿也通过check，均省略三个内部设置。草稿权限0600，不替换原配置、不启动服务，BT等既存差异单独列出，仍标记不可激活。原配置、程序、备份哈希及服务状态前后相同。

## 并行任务交付

| 任务与分支 | 子任务提交 | 主仓集成 | 验证与清理 |
| --- | --- | --- | --- |
| panel_listen / codex/20261230-173953/panel_listen | 1ddacb95df0152ec8be1471f895fcd0c205627c2、280329d62d63ca4bfa2e190044f2a9bb2377e0ec | 2529f9f、e88eaa3 | 19项panel、fmt、Clippy通过；提交全部集成，干净Worktree已非强制移除 |
| auto_state / codex/20261230-173953/auto_state | 05cef4dab0c10f9e98677bea6840adbc489b79d5 | 8ef0c69 | 8项config_flat、18项config单测通过；提交全部集成，干净Worktree已非强制移除 |

主任务负责监听管理、集成、正式daemon和独立客户端验证及暂存；6.3 Astra Ultra只读交叉审计。两个实施分支保留，无未集成的实施Worktree。

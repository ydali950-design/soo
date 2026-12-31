# shadowsocks-rust 对 soo 的参考价值

已读取上游固定提交 `5ba1f03a5fc2b5a3d9923322896c0fba3278ff74`，并与 soo `4d41408` 对照。后者产品源码及依赖仍与 `11dbab5` 一致。此次只读源码、配置和许可证，没有执行第三方程序，也未把外部源码或新依赖引入 soo。

结论：值得参考其 Rust 异步转发实现和边界测试。它实现 Shadowsocks；soo 当前的 VMess、SSR、Trojan、SSPanel 用户授权、计量和上报仍需要各自实现。SSR 不能因名称相近就用 Shadowsocks 替换。上游的实现方式也不能直接证明 soo 在本测试机上会快于 soga。

## 可用方向与实施边界

| 方向 | 上游已核实行为 | soo 的适用范围及验收 |
|---|---|---|
| 有界缓冲复用 | TCP 帧缓冲保留游标、清空后复用容量；UDP 每个关联按需分配 IPv4/IPv6 接收缓冲 | soo 已有部分复用。可单独核查 SSR `AuthStream::poll_read` 每帧 `header.to_vec()` 的分配；保留完整认证与长度验证顺序，测大帧转小流量后的容量、CPU 和 p95 |
| 部分写入与取消 | TCP 保存写入位置，`Pending` 后继续交付已组装的帧，只返回该帧对应的明文字节数 | 借鉴回归场景：旧帧阻塞、取消后使用不同长度重试、零写、错误及重复交付。不能改变 soo 已接受字节和成功 flush 后计费的契约 |
| 双向关闭 | 双向复制分别维护运行、关闭、完成状态，测试一侧关闭后反向仍有数据及无数据的情况 | 保留 soo 现有配置的空闲期限、限速等待触活和撤权；验证半关闭时尾部数据不丢、不重复计费，不直接复制固定等待时间 |
| TCP 发送选项 | 配置默认 `no_delay=false`，入站和出站都应用配置；入站在协议握手前设置 | 独立试验中的 `cc9347b` 只改变 soo 入站 socket，出站保持原值。这不等于完整采用上游默认配置。握手、持续小包、限速、半关闭均需实测 |
| 编译优化 | 上游 release 使用 Fat LTO，单 codegen unit | soo 已启用 Thin LTO 和单 codegen unit。只改变 Thin→Fat 可作为单独构建因素；记录编译耗时、内存、产物体积及正常 release 的三轮性能，不同时改变 panic、分配器、指令集或依赖 |
| UDP 队列诊断 | 关联发送队列满时返回错误并记录日志 | soo 当前存在忽略 `try_send` 结果的路径，可增加脱敏的固定错误类别及计数。这是可观测性改进，尚无证据证明是 TCP 下载瓶颈 |

## 必须保持的 soo 语义

上游普通 TCP 复制循环在读取 EOF、缓冲全部写完后才显式 flush。其 AEAD 写入器在整个密文帧写入底层后才报告对应明文字节数。soo VMess/SSR 写入器允许先将明文接收入内部缓冲，并由 `write_counted` 在成功 flush 后记账；直接采用上游复制循环会改变小流量交付和计量边界。因此不能单独移除 soo 的 flush，或把 `write` 返回成功当成已完成计费条件。

上游 `MonProxyStream` 在协议包装之下统计底层读写，并按监听服务汇总；soo 需要保留按用户的明文流量、账本、失败上报待核对和重启恢复。Redis 故障不阻断代理的既有行为不变。

上游 UDP 关联按地址族共享出站 socket 的组织方式与 soo 当前按目标/本地地址使用 connected socket 的方式不同。借鉴缓冲策略时须保留路由、源地址过滤、用户授权、PROXY、撤权、限速及计费。不能把两者直接互换，也不能直接把队列容量从 soo 的 4 改成上游的 1024。

## 当前执行顺序

1. 入站 TCP 独立因素前四阶段通过，第5阶段在旧基线 SSR 的无限制伴随连接发生 EOF，尚未进入48个性能窗口。先保留并定位该失败，再完成限速与后续对照，见[原始验收记录](PERFORMANCE_RELEASE_ACCEPTANCE.md)。库级互通绕过正常 daemon 的 `connection`，不能单靠它证明新 socket 选项正确；这九阶段也不包含正常 release 原生 SSR UDP。
2. 拟对 SSR 接收帧容量复用和 Thin→Fat 分别建立独立源码/构建身份及对照；不叠加尚未通过验收的因素。两项目前均完成静态适用性核验，尚未实施和实测，不能记为收益。
3. 只有重复实测支持保留的改动才进入最终与 soga 的同场比较。四方向吞吐分别高于 soga，同速 CPU 不高于 soga，RSS、p95、失败率及稳定性不退步；继续使用现有 Linux 测试机。

此前下载读取扩大至 64,800 字节后再分段（`fa3b2ec6`）、静态协议组合、拥有缓冲转移等因素已有性能或尾延迟回退，仍按原结论保留证据、不合入；不能以类似方式存在于上游为由推翻实测。

## 源码与许可证

- [TCP 复制与半关闭](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/crates/shadowsocks/src/relay/tcprelay/utils.rs)：缓冲游标、EOF flush、双向状态及测试。
- [AEAD 帧读写与部分写入测试](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/crates/shadowsocks/src/relay/tcprelay/aead.rs)：仅借鉴 I/O 状态和缓冲管理，密码算法及认证语义不变。
- [默认网络配置](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/crates/shadowsocks-service/src/config.rs)、[UDP 关联与缓冲](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/crates/shadowsocks-service/src/server/udprelay.rs)、[底层流量统计](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/crates/shadowsocks-service/src/net/mon_stream.rs)。
- [Cargo 构建配置](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/Cargo.toml)：固定源码要求 Rust 1.91，soo 当前声明 1.89；直接引入 crate 前还需核验依赖与工具链兼容性。
- [MIT 许可证](https://github.com/shadowsocks/shadowsocks-rust/blob/5ba1f03a5fc2b5a3d9923322896c0fba3278ff74/LICENSE)：如后续复制实质代码，随分发保留相应版权和许可声明。TCP 工具文件还明确标注参考 Tokio 的 MIT 实现，需一并核对该来源。此次未复制外部实现。

soo 对应实现：[转发与计量](../src/server.rs)、[SSR 流](../src/ssr/stream.rs)、[VMess 流](../src/vmess/stream.rs)、[性能目标](PERFORMANCE_TARGET.md)。

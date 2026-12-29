# 进度

- 用户已确认方案 A，并命名新仓库和软件为 soo。
- 已准备新工程和公共模型。原研究目录保留，不搬动现有文件。
- GitHub 私有仓库 https://github.com/ydali950-design/soo 已创建，基线已推送。
- 不修改现有 AiSpeed 客户端或生产面板。
- 已集成面板/账本模块与路由模块；27 项和 18 项独立测试通过。
- 运行层第一轮通过 7 项 TLS/TCP/UDP 集成测试和 7 项单元测试。
- 6.3 Astra Ultra 发现停机释放账本锁、UDP 接收任务退出处理、未变化文件重载重置轮询等问题；正在修复并补回归。
- 本地 rustls 0.23.49 已弃用 ring 默认提供器；改用库支持的 aws-lc-rs 默认提供器，并重新验证依赖与互通。

- 已修复两轮 6.3 Astra Ultra 审计中的启动、取消、撤权、UDP 生命周期与限速问题；账本拒绝 WAL/无关库/缺表库且不擅自改写。
- 独立客户端互通：本机 Mihomo Meta v1.19.34，临时配置、本机回环、证书指纹校验，TCP HTTP 与 SOCKS5 UDP 均通过；未修改系统代理/TUN。
- 最新账本回归 15 项通过，单元测试 10 项通过；最终全集待验收分支集成后运行。

- 完整集成后本地验证通过：cargo fmt、Clippy（-D warnings）、74 项自动化测试；1 项外部 Mihomo 互通另外显式执行通过。Windows release 二进制构建成功。
- README、示例、systemd 部署及固定 Action SHA 的 Linux/Windows CI 已集成；下一步推送并收集远程 CI。

- GitHub CI #52571973097 完成且成功：Linux x86_64 与 Windows x86_64 的 fmt、Clippy、74 项自动化测试、release 构建及产物上传均通过。验证提交 332f6a9075c65a7713d7a11c69a63cd1297aabdf。
- 已下载两平台 CI 产物；Linux ELF 及本地 Windows ZIP 已核对压缩包/哈希。输出在相邻 soo-artifacts 目录，不提交二进制或测试证书。
- 四个实施 Worktree 已在检查干净且补丁全部集成后非强制清理，对应分支保留。
- 本次最后提交仅更新 Markdown 交付记录，使用 [skip ci] 避免重复构建同一代码。未修改运行代码、依赖、测试或工作流。

- 新任务：用户提供测试机用于观察两个 soga 实例；开始只读部署检查。本地 soo 基准为 8b0e8c529c6d3bbb1ee8c7437d7e621fef6e3b5d，检查前工作区干净。另安排只读子任务核对 soo 支持范围。
- 测试机检查完成：soga v3.2.0，VMess/SSR 两独立 systemd 实例，均运行；发现 Redis 超时暂停 IP 限制告警。读取配置和 journal 后再次核验服务未重启。
- 已完成 soo 能力只读交叉核对，新增 docs/SOGA_RUNTIME_REVIEW.md。未修改远程服务、soo 运行代码或测试；未执行实际代理、计费或性能测试。
- 独立只读复核后收紧报告：同一日志文件打开状态不等同同时写入；alive user 日志不等同实际活跃连接数。git diff --check 通过，跟踪文档敏感信息扫描无匹配，运行代码差异为空。
- 新一轮：用户要求补齐 VMess/SSR/PROXY protocol/跨节点限制，并纳入实际通信、计费和性能验收。已启动协议只读研究及 6.3 Astra Ultra 设计审计；先核对精确契约再建立实现 Worktree。
- 本地历史面板路径下直接读取 app/Controllers 失败，继续列举实际目录结构定位源码，不据此猜测路径或字段。
- 已确认有效协议组合；两个测试节点的配置和用户字段只输出脱敏结构，没有发送流量上报。共享协议边界 src/wire.rs 与依赖已建立，准备隔离实现。
- 一次 Cargo.toml 补丁含不存在的上下文而被工具原子拒绝，未写入文件；已用精确上下文修正。
- VMess、SSR、Redis 三个实现子任务已在各自 Worktree 开始编码。主任务接入显式 PROXY v1/v2 与可信网段，解析置于统一握手期限内。
- 读取本地面板 Tools::v2Array、URL::parse_args、Metron::node_Config，确认 VMess server 结构及 SSR 承载/普通用户的密码来源。协议授权使用快照指纹，避免旧握手复用已轮换身份。
- 一次编译与主任务公共模型变更交叠，报告 Node 新字段缺失；随后精确补齐 panel 构造，下一次验证等待该批改动完成。

- 已集成VMess/SSR/Redis协议模块；正在接入正式运行层UDP、统一计费与限速。独立SSR旧客户端重复互通暴露握手并发写入问题；子任务正使用本机已有修复提交构建独立客户端再验收。真实Redis环境由独立子任务临时隔离建立。

- 正式daemon+独立Mihomo+本机模拟面板第一轮release验收通过：四组合TCP/UDP，逐字节上报与停机账本/重启不重放一致。6.3 Astra Ultra三轮审计修复缓冲未发送字节入账、UDP清理/EOF竞态、待准入来源误报在线、协议错误分类和文本IP路由。
- Redis实测定位驱动默认500ms响应超时覆盖外层配置；已显式对齐库内期限。同时修复最后连接释放重置速率桶、租约元数据部分缺失放宽限制。12项真实Redis协调器测试全部通过；正式server两项Redis失联/限速/计费测试通过（26.85秒）。
- 一轮多进程验收在同时高负载编译时触发8秒启动等待超时；停止并发重构后串行9项全部通过。后续最终全集与CI继续验证。

- 最终本地117项默认测试全部通过；fmt、全部target Clippy和release构建通过，VMess/SSR示例配置检查均为configuration_valid。
- 补充PROXY v2 DGRAM真实SSR中转通过；四组合持续负载各30秒、8worker通过，逐字节核对全部面板POST，同DB重启不重报。6.3 Astra Ultra复核后新增“停机前至少两次非零上报”断言，三个外部运行层用例在cb30456上串行完整复跑通过（142.54秒），每组实际6次周期上报和1次尾量上报。
- GitHub CI #52599637463在9efe32e成功：Linux/Windows各117项默认测试、fmt、Clippy、release构建通过，Linux另执行真实Redis的12+2项测试。两平台产物已下载，Windows产物版本及两个新协议示例检查通过。
- 临时Redis和SSH转发均已停止，测试机两个原soga服务PID/启动时间/active状态不变。四个实现worktree的证据已迁移到主仓忽略目录，核对无未提交内容且git cherry全部已集成后非强制清理；分支保留。
- 最后仅修改手动验收断言、文档及产物文档/许可证清单；src和Cargo依赖与已通过CI的提交一致。断言已全量复验，新增清单YAML及文件存在性检查通过，使用[skip ci]避免重复构建相同产品代码。公开网络、生产面板计费和长时间容量测试未执行。

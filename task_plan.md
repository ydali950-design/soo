# soo 实施计划

## 已批准
- 当前仅交付 Linux 程序包，Windows 暂不构建或交付。
- Rust 原生代理核心。
- 软件和新 GitHub 仓库名称均为 soo；默认创建私有仓库。
- 6.3 Astra Ultra 独立审计。

## 阶段
- [x] 参考文档和本地面板契约核验。
- [x] 确认原生 Rust 核心。
- [x] 初始化独立 Git / GitHub 工程、依赖和公共接口。
- [x] 隔离并行实现面板/持久化上报与路由模块。
- [x] 实现 Trojan TLS TCP/UDP、用户撤权、限速、诊断与运行入口。
- [x] 协议互通、故障测试及 6.3 Astra Ultra 审计修复。
- [x] CI、部署说明、发布构建并同步 GitHub。

## Next Step
Linux同机A/B已完成并独立复算：12组、24阶段全部有效，报告见docs/PERFORMANCE_AB_ACCEPTANCE.md。soo内存更低、吞吐更低、每GiB CPU更高；具体热点尚未profiling，本轮不修改产品代码。

## 新增：Linux同机性能A/B
- [x] 核验现场与已有脚本，固定协议/加密/限速/客户端/目标，独立审查计时与公平性。
- [x] 准备隔离负载、双向分测、进程CPU/RSS与延迟/失败率采样；四组合短试运行通过，数据完整、零负载/探测失败。
- [x] VMess、SSR各三轮AB/BA/AB交替压测，共12组24阶段；原始结果、资源与延迟样本、环境及二进制身份已归档。
- [x] 正式unit成功退出、无临时进程；原4服务身份及6文件哈希不变。归档下载校验后清理远端237个临时文件并复核。6.3 Astra Ultra独立复算通过，报告及两份CSV完整记录口径和边界。
- 主任务独占远程与文件写入；只读子任务审查测试方法。不开启Mac测试、不改变客户端系统网络。优先使用本机隔离端口及模拟面板，避免真实用户流量扣费。

## 新增：UDP大包、账户扣费及公网IPv6
- [x] 检查两端UDP缓冲、实际出入包长度/分片及echo收发；独立公网Linux大包成功，Windows与Mac路径失败边界有证据，不笼统归因。
- [x] 完整账户两窗口与逐条倍率净扣量一致；第二窗soo账本、ACK、明细匹配，合成临时表验证BIGINT取整；不重放计费POST。
- [x] 真实公网IPv6：两协议出站TLS/DNS、Mac入站TCP及常规UDP成功；Linux原生大UDP成功、Mac大UDP回程失败明确记录。
- [x] 6.3 Astra Ultra最终复审，完成本地28个临时文件清理及16份证据清单核验；远端服务与网络恢复已验证，报告和迁移记录纳入仓库同步。

## 新增：SSR 单实例切换验收
- [x] 刷新 SSR 面板承载用户、普通用户、真实监听端口与配置，核验 VMess 连续运行；复用现有程序和账号，建立独立 SSR scope。
- [x] 6.3 Astra Ultra 只读审计双 socket 生命周期及回滚；精确实例准备、原 soga 公网 TCP/原生 UDP 基线。两个实现均通过标准 UDP，8192 字节原生 UDP 均超时，不推断丢包位置。
- [x] 只切 SSR，验证 TCP/标准原生 UDP、TCP PROXY、同步上报、Redis 降级；实际回滚、再激活同账本并复测。最终每向 199008 字节与 sending/ACK 一致；额外 0/0 在线维持批次单独确认，无积压、4轮同步、0自动重启。
- [x] 清理本轮测试进程和凭据，保存证据与回滚命令，更新文档；主任务完成最终文档核验后提交并同步 GitHub。

## 新增：VMess 单实例切换验收
- [x] 刷新现场并核对端口、服务、面板协议和授权用户；受限配置与精确单实例systemd准备完成。
- [x] 6.3 Astra Ultra审计修正切换/回滚问题；先停原 VMess 确认端口释放，再启动 soo。
- [x] 独立公网 TCP/UDP、周期同步、原始计量/面板ACK、Redis降级、实际恢复soga并复测、同账本再次激活均通过；SSR未改变。最终账户扣费及公网IPv6未单独验收。
- [x] 最终保留 soo，临时测试进程与凭据已清理，运维方法和验收证据已记录。

## 新增：测试机替换就绪核验
- [x] 对照当前源码及迁移记录，独立只读复核未实现能力和未验收项目。
- [x] 2026-12-30 10:53 UTC 只读刷新：原两服务 active/running，状态及原配置、程序、备份哈希一致；暂存 Linux 程序和归档哈希一致，两个审阅配置 check 通过。基础代理具备受控试运行条件，但原 BT、在线 IP 门槛、SSR 设备限制及旧 tunnel 字段差异未解决，不可等价直接替换。

## 新增：仅交付 Linux
- [x] 移除 CI 的 Windows 构建目标及专用依赖步骤，保留 Linux 验证和产物上传。
- [x] 项目要求和 README 明确当前仅交付 Linux x86_64 GNU 程序包。
- [x] YAML 解析及旧新工作流结构对比通过，Linux 步骤保持一致；git diff --check 通过，现有 Linux 归档 SHA-256 与记录一致。

## 新增：取消手填端口和内部账本路径
- [x] 公共模型：Node.listen_port和PanelSnapshot.listen_port为Option<u16>，ServerConfig.port_from_panel默认为false供旧配置兼容。2205bc4全target编译通过。
- [x] 独立任务panel_listen：仅src/panel.rs与tests/panel.rs，按已读授权文档解析VMess内部端口、SSR覆盖及承载用户端口；不猜Trojan偏移歧义。
- [x] 独立任务auto_state：仅src/config.rs、src/config/flat.rs、tests/config_flat.rs；省略端口启用面板模式，省略listen默认::，账本按原scope自动管理，显式旧路径不改变。
- [x] 主任务：daemon/server监听初始化与端口更新、计费/撤权验证、示例及部署文档；6.3 Astra Ultra只读审计。
- [x] 完整回归、双平台CI、配置迁移准备与交付；配置标注review-only/migration_ready=false，未激活。
- 授权文档明确：VMess inside_port优先内部监听，outside_port不是监听覆盖；SSR soga_port覆盖，否则唯一承载用户port。Trojan文档偏移表述冲突，须补取准确源码证据或明确拒绝自动推断。
- 并行基准2205bc422455e3675c243b54ac1c5c95021d50f9；两个任务均无实现前置，均禁止写入未分配路径、依赖锁、远程、计划与共享生成物；只提交，由主任务审查集成。
- panel_listen：分支codex/20261230-173953/panel_listen；Worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261230-173953/panel_listen；验证cargo test --locked --test panel及fmt。
- auto_state：分支codex/20261230-173953/auto_state；Worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261230-173953/auto_state；验证cargo test --locked --test config_flat及cargo test --locked --lib config::和fmt。
- 主任务拥有Cargo依赖、daemon/server监听管理、运行层测试、文档；6.3 Astra Ultra只读设计与代码审计。两个Worktree均已附加当前聊天。

## 新增：迁移前配置整理
- [x] 刷新实际配置、服务状态、旧备份及监听证据；只返回脱敏摘要。
- [x] 从实际字段生成独立、受限权限的审阅配置和逐项迁移清单，完整保留原配置。
- [x] 新Linux产物哈希/版本/check验证，复核原服务和配置未改变。
- [x] 6.3 Astra Ultra只读交叉核验，交付配置位置及剩余行为选择；未解决差异不视为切换授权。
- 主任务负责远程操作和文档；审计只读、不接触密钥。沿用karpathy-guidelines、planning-with-files、grilling，既有授权覆盖测试机读取和整理；不会因未知字段猜值。

## 新增：soga配置格式对齐
- [x] 读取配置加载器、现有示例、本地授权soga配置文档及现场语义记录。
- [x] 6.3 Astra Ultra只读核验：三个开关分别控制TCP/UDP和已开启方向的强制头，当前实现需拆分方向；不是单纯别名替换。
- [x] 用户选择A：整份配置；保留现有TOML兼容，明确拒绝新旧冲突配置。不要求原soga.conf无修改直接启动，也不静默放弃现有迁移差异。
- [x] 按确认范围实现、补回归、交叉审计并验证。
  - 产品和端到端测试已集成到`2fa0d91`并同步GitHub。主任务177项默认测试、fmt及Clippy全部通过；独立Mihomo的四协议`.conf`混用9.49秒、SSR分向3.95秒通过，实际HTTP计费一致。
  - 6.3 Astra Ultra完成只读终审，前述问题均闭合；GitHub CI #52717811002双平台全部通过，各177项默认测试和release构建成功，Linux额外18+6项真实Redis验收通过。已下载精确提交产物。
  - 公共接口基准`c659dc4061ec64dc622b286397fe8d418907088f`；`cargo check --locked --all-targets`通过。
  - flat_parser：分支`codex/20261230-164941/flat_parser`，Worktree `C:\Users\barne\.codex\worktrees\parallel\soo\20261230-164941\flat_parser`；仅`src/config/flat.rs`及内部测试，无实现依赖。解析合同见docs/FLAT_CONFIG.md，主任务接入后执行配置回归。
  - flat_runtime：分支`codex/20261230-164941/flat_runtime`，Worktree同运行目录下`flat_runtime`；仅`src/server.rs`、`src/server_tests.rs`、`tests/server.rs`、`tests/support_server/redis.rs`和可选新增`tests/support_server/config_switches.rs`。负责UDP开关/时限与Redis IP/速度开关，主任务负责daemon初始化。运行server回归与fmt，最终全量由主任务执行。
  - 两任务均不修改依赖、锁文件、计划、远程或其他文件；仅提交，主任务统一审查cherry-pick、验证和清理。
  - 审计发现同namespace混合开关必须隔离计数与执行，已扩展flat_runtime允许范围到`src/users.rs`、`src/distributed/`和`tests/distributed_redis.rs`：速度关闭跳过共享RATE但保留本机限速，IP关闭不登记共享IP名额，补混配及恢复回归。主任务不写此范围。

## 新增：PROXY来源白名单可选
- [x] 读取现有配置、三个入站入口、测试及文档，确认修改范围。
- [x] 主任务修改src/config.rs和src/proxy.rs：空trusted_cidrs允许任意来源，保留格式/认证/期限及非空白名单校验。产品提交e23db39，库内50项通过，6.3 Astra Ultra复核无高中阻断。
- [x] 独立测试任务仅修改tests/support_server/proxy.rs，验证无白名单直连/v1/v2、required、无效协议及认证失败拒绝。
  - Task `proxy_source_tests`；分支`codex/20261230-160450/proxy_source_tests`；Worktree `C:\Users\barne\.codex\worktrees\parallel\soo\20261230-160450\proxy_source_tests`，已附加当前聊天。
  - 基线`cc0c08eab6344347707b103b50646633ccc0c9bf`；禁止其他文件/依赖/共享生成物；先`cargo test --locked --test server --no-run`编译，主任务集成后运行`cargo test --locked --test server proxy_acceptance`；与主任务源码无共享写入。
  - 原提交`f70d74cf799e4e18dc5dd9ef10e1dcbc8e49ac45`已集成为`a9cd1fb7d4ae9e24c4cae188c6d95a6f47c10b5f`；完整默认测试150项通过，含13项PROXY服务测试。Worktree干净且git cherry确认为已集成，路径核验后非强制清理；保留分支。
- [x] 主任务修改tests/support_runtime/mod.rs、tests/runtime_mihomo.rs使optional真实互通不配置白名单；同步文档，完整检查、6.3 Astra Ultra复核、CI交付。
  - 独立Mihomo验收9.82秒通过；CI #52709528178双平台各150项测试及release通过，Linux另20项真实Redis回归通过。已下载对应a9cd1fb二进制，保留源码/CI/文档提交映射。


## 新增：非强制 PROXY 接收
- [x] 核对 src/proxy.rs、src/config.rs、src/server.rs、协议抽象和已有测试，确定精确接口。
- [x] 新增 optional 模式及有界签名探测；非 PROXY 数据完整回放，可信中转解析，非法/不可信完整头部拒绝；required/disabled 行为保持兼容。
- [x] 同端口直连与 PROXY v1/v2 TCP、SSR UDP 混用，TCP源 IP 授权、计费、分片、期限与非法头部验收；UDP来源解析与回包验证，不冒充逐包服务授权已验收。
- [x] 6.3 Astra Ultra 审计，完整 fmt/clippy/test/release、CI、文档及 GitHub 同步。
- 主任务负责 src/config.rs、src/server.rs、tests/runtime_mihomo.rs、tests/support_runtime/、文档与最终集成。
- proxy_optional：仅 src/proxy.rs，实现 accept_stream(TcpStream, SocketAddr, &ProxyProtocolConfig) -> Result<(SocketAddr, BoxIo), Error> 与 datagram_source optional 行为及模块单测；不改依赖和公共配置。
  - 分支 `codex/20261230-150923/proxy_optional`，Worktree `C:\Users\barne\.codex\worktrees\parallel\soo\20261230-150923\proxy_optional`。
  - 基线 `d4c2eaea3c954753d485a8284f939fd73b1ddb25`；验证 `cargo test --locked --lib proxy::`；仅合同依赖，无实现前置。
  - 测试任务分支 `codex/20261230-150923/proxy_runtime_tests`，Worktree `C:\Users\barne\.codex\worktrees\parallel\soo\20261230-150923\proxy_runtime_tests`，同基线；仅 `tests/support_server/proxy.rs`，先 `cargo test --locked --test server --no-run`，集成解析器后完整运行。
  - 两个 Worktree 已附加当前聊天；解析器 `ffdeee0c6b5a54332a04efed93299d9b820b78f4` 集成为 `9f89c1b`，服务测试 `c03a61510e883c3e92b323b9696d1e5319be7653` 集成为 `6684f65`。
  - 6.3 Astra Ultra 设计与最终代码审计未发现高/中阻断；按初审补齐测试任务清理。主任务模块12项、PROXY服务9项、全量默认144项、fmt/Clippy/release均通过；独立四协议混用及required UDP回归通过。CI #52702037741双平台全部成功，Linux额外20项真实Redis回归通过；两个Worktree干净且补丁全部集成后已非强制清理，保留分支。
- proxy_runtime_tests：仅 tests/support_server/proxy.rs，按新 Optional 枚举编写独立真实服务回归；产品行为验证等待主任务集成。
- 两子任务基于本轮配置契约提交创建独立 worktree；只提交，不合并、推送或操作远程机器。

## 新增：soga 配置语义核验
- [x] 核对官方文档的默认值、接收/发送方向及直连兼容行为；旧 tunnel 字段未由当前文档确认，明确保留边界。
- [x] 只读复核实际配置、相关注释和运行参数，排除模板默认项被误当成必选能力。
- [x] 对照 soo 源码更新迁移判断，向用户反馈准确差异；不修改原节点配置和服务。

## 新增：Redis 故障不影响代理
- [x] 读取准入、续租、转发、限制与已有故障测试；6.3 Astra Ultra 只读设计审计。
- [x] 实现协调故障降级、后台恢复、本机限制持续生效与独立握手预算。
- [x] 真实 TCP/UDP 已有和新会话、黑洞超时、恢复、撤权、限速与计费验收。
- [x] 交叉审计、完整测试、双平台构建及代码同步 GitHub。
- [x] 整理交付产物及证据，测试机暂存并校验新 Linux 程序；归档日志并清理本轮测试环境和已集成 Worktree。
- [ ] 继续测试机替换；关键现场差异见 docs/TEST_NODE_MIGRATION.md。
- 基准 bc784f64d7ccef26aa222f64fef21020080c5e43。主任务负责 src/server.rs、src/users.rs、文档及远程环境。
- redis_fallback：codex/20261230-042213/redis_fallback；worktree 位于 C:/Users/barne/.codex/worktrees/parallel/soo/20261230-042213/redis_fallback；仅 src/distributed/、tests/distributed.rs、tests/distributed_redis.rs；验证 fmt、distributed 测试、Clippy。独立实现，无前置依赖。
- redis_runtime_tests：codex/20261230-042213/redis_runtime_tests；同运行目录下 redis_runtime_tests；仅 tests/server.rs、tests/support_server/；验证 fmt 和 server 测试编译，验收依赖主任务集成协调器。禁止共享写入、远程变更；子任务仅提交，主任务审查集成。

## 新增：测试机替换部署
- 用户明确授权用 soo 替换此前观察的测试机 soga；取代此前“仅观察/不覆盖 soga”的任务限制，仅限这台已授权测试机。
- [x] 核对现场配置、监听、活跃连接、面板协议与限制行为；识别阻断差异。
- [ ] 备份原服务、配置及状态；准备匹配配置、权限、独立账本与回滚脚本。
- [ ] 验证 Linux 产物和配置，逐个停止原实例并启动对应 soo，避免同节点重复计费。
- [ ] 验证真实链路、面板同步/上报、重启与回滚可用性，记录最终状态。
- 不猜中转可信网段，不静默取消原有限制；无法从现场确认的关键配置再询问用户。

## 新增：协议补齐与实际验收
- [x] 从实际配置/面板源码核对协议、用户字段、中转和限制语义。
- [x] 定义协议与共享转发层接口；建立独立 Worktree。
- [x] 实现 VMess、SSR、PROXY protocol、跨节点限制并集成。
- [x] 6.3 Astra Ultra 交叉审计并修正。
- [x] 隔离环境实际客户端 TCP/UDP、面板 HTTP 计费增量、短样本吞吐与并发、限额与恢复验收。
- [x] 四种配置各 30 秒、8 并发持续负载及计费验收。
- [x] 更新部署文档和验收证据；构建并同步 GitHub。
- 主任务维护共享模型、依赖锁、服务整合和远程环境；VMess、SSR 独立实现。审计只读。
- 不覆盖测试机已有 soga，不修改现有客户端系统代理或 TUN；独立配置、端口、节点身份和账本，避免重复计费。
- 本轮用户已明确要求补齐功能及真实验收，取代上一轮仅观察的任务范围。

## 新增：soga 测试机运行对照
- [x] 连接测试机并确认实例、版本和启动方式。
- [x] 读取经脱敏的有效配置结构、监听和运行日志摘要。
- [x] 对照 soo，记录有证据的兼容性差异和后续验收项。
- 范围：只读检查，不安装、重启、停止服务，不修改防火墙或配置，不主动发起计费上报。
- 主任务独占远程操作与计划文件；并行子任务只读核验本地 soo 能力。
- 凭据、真实入口、节点标识及原始日志不进入仓库。

## 验收边界
首版已扩展到已核验的 Trojan + TLS、VMess AEAD TCP 和 SSR 多用户组合。gRPC/XTLS/WebSocket、其他协议组合、ACME、geo 数据和外部代理出站不得标记为已实现。
本地测试使用合成用户和临时证书，不读取生产凭据。新.conf默认面板下发监听端口，旧显式监听配置继续兼容。

## 并行任务（基准 a06f568cb084c826c367448e3407d0108ab50f17）
- acceptance：分支 codex/20261230-010001/acceptance；独立 worktree；只改 tests/acceptance.rs、tests/server.rs，验证 cargo test --locked --test acceptance --test server。依赖已集成 runtime。
- docs：分支 codex/20261230-010001/docs；独立 worktree；只改 README.md、examples/、deploy/、.github/workflows/、.dockerignore、Dockerfile；核对配置与 CLI，编写构建和运维文档。依赖已集成 runtime。
- 主任务拥有 src/、Cargo.toml、Cargo.lock、计划文件和集成。6.3 Astra Ultra 只读审计。

## 已解决的验证错误
- reqwest no-provider 配置缺少进程 TLS provider：已在 PanelClient 创建客户端前安装库默认 provider，13 项面板测试重跑通过。
- Python 默认 GBK 读取中文计划失败：统一显式 UTF-8，未覆盖原文件。

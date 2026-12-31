# 进度

- 新轮独立因素提交83cafc58（runtime事件检查间隔8）和fa037e0b（wait_rate惰性心跳）已由主任务审查并推送实验分支；纯编译workflow52925449700、52925528928运行中，未集成主仓。独立只读审查核对Tokio锁定源码及合作预算/取消语义，无静态阻断。现有授权机原4服务/6文件与旧快照一致，新私有测试目录已准备。
- 测量工具补存四进程CPU/host端点、PID与时钟起止，并增加对应复算/篡改拒绝验证；本机仅AST。两端共用同一新版工具，保留逐进程读取和业务窗口不完全重合边界。

- 新目标首轮优化开始：主仓4828d27干净，产品src/Cargo沿用11dbab5。已读最近诊断，频繁短写主因不成立，下载切换偏高只作线索。6.3 Astra Ultra只读复核代码因素，另一任务核验现有编译/远端编排；未访问测试机或修改产品。首次计划补丁因progress标题不匹配整体未应用，读取精确标题后更正。

- 本轮16期CPU/IO完成，SSR一项IO丢样已扩大perf环形缓冲重采，4阶段零丢样；独立复算确认VMess下行8KiB写出、SSR下行198B小尾、头体分读及端到端调度放大。首次丢样及perf开销不对称已如实排除性能比较。细节见docs/PERFORMANCE_PROFILING.md。
- 第一实验已集成e920aa7/700a3dc，53b4368同步协议说明：pump和VMess TCP载荷上限16200，原flush后计量/限速不动。4项server库回归、19项VMess库回归通过；独立分支另2项codec通过。Linux CI #52799664739正在验证和构建，未声称吞吐已提升。
- 用户重申不要Windows版本；仅Linux交付、release和性能验收。独立worktree继续源码级测试，不生成Windows发布包。

- 用户随后授权实际定位并优化，目标全面优于soga；已重新连接测试机、确认原4服务/6文件身份与上轮一致，在独立目录准备perf/strace（APT仅下载解包，未安装或改sysctl）。诊断构建workflow子任务已集成2ba805a/35a8f5d，GitHub实际修正job.env不支持runner上下文后run52794405401成功，带符号及frame-pointer的Linux产物SHA3ffa91e120ed68d62a47b8b8dd49c401e73977e03080d436bbffd308e081ff46。
- perf现场探针确认ACK为61636b0a00（5字节），主动SIGINT退出−2；改为完整读取ACK及stop控制后退出0。cpu-pilot2两实现VMess双向完整采样成功；初次report因缺addr2line触发−13，补齐隔离binutils后重解码，不把该失败当性能结论。正在记录四进程调用栈和IO/线程计数；正式A/B保持无探针产物。

- 本轮按用户请求核对Rust实现和输出优化方案：读取Cargo/入口/协议来源/实际热路径及既有回归，安排独立只读复核。方案写入docs/PERFORMANCE_OPTIMIZATION_PLAN.md；不修改产品源码，不连接远程，不运行新压测。首次文件搜索错误已按真实文件清单纠正，未猜测不存在文件内容。

- Linux A/B正式完成：VMess、SSR各三轮AB/BA/AB，共12组24阶段，32,388个4MiB块与3,299次新连接首回显均0失败。三轮中位吞吐soo相对soga依次为VMess上传−16.71%、下载−35.86%，SSR上传−12.72%、下载−23.48%；平均RSS约8–10MiB对65–69MiB，但每GiB CPU时间更高。
- 6.3 Astra Ultra独立复算24阶段、8汇总行、2,887条资源行及96组进程RSS一致，无阻断。正式及pilot2成功退出；首个mock缺少规则接口的pilot失败不混入结果。原4服务身份和6个文件哈希不变，归档SHA256校验后清理远端临时程序、配置及账本，保留归档和核验记录。报告docs/PERFORMANCE_AB_ACCEPTANCE.md及docs/performance-ab两份CSV，夹具tests/performance_ab；无产品源码改动。

- A/B pilot2四组合通过：VMess/SSR×soga/soo，各独立上传下载和空闲/负载新连接首包探测均零失败。未把2秒试跑值计入性能结论；开始正式30秒×两方向×四组合×三轮，共24个负载阶段，使用AB/BA/AB顺序。

- A/B夹具静态审阅修正：32MiB连接轮转防止VMess单连接帧数边界影响；预热/负载失败立即判无效；负载结束冻结计时与CPU窗口，单独回收延迟探测尾；逐样本延迟保存、进程超时和finally清理补齐。Linux独立Mihomo已从已有ca6e5aa源码归档以Go1.27.5交叉构建。
- 首次短试跑soga拉取/mod_mu/func/detect_rules得到404而未监听，未形成性能样本；已读取既有面板FuncController和精确路由补空规则响应。正式实例未变，试跑systemd子进程已退出。

- A/B准备：SSH已连接并只读核验二进制哈希、配置摘要和服务身份。新忽略目录ACL初次使用环境USERNAME得到错误身份而拒绝写入，已读取Windows实际身份并恢复正确ACL；无远端变更。文档路径首次不存在，已通过文件清单定位到相邻aispeed-rust-backend/reference/soga-config.txt。

- 新任务：用户明确要求同Linux测试机VMess/SSR至少三轮交替A/B，分方向吞吐、CPU、内存、延迟和失败率。已读取现有脚本，旧elapsed包含启动和清理，不能作为性能对比；开始现场只读核验和测试方法审查。

- UDP大包、最终账户扣量及公网IPv6专项已完成实测：双端包元数据、独立公网Linux协议探测、Windows独立Mihomo与中继、Mac物理接口tcpdump及现有Mihomo交叉取证。账户两完整窗口精确复算通过，第二窗追加只读账本逐批核对。IPv6两协议TCP和常规UDP通过，原生8192跨路径差异明确保留，不改核心缓冲区或全局MTU掩盖。
- 最终测试机7个观察/采样/抓包helper与恢复guard均退出，IPv6四项开关、地址路由和nft恢复，IPv4路由及两个soo实例状态不变、队列空。Mac两个临时目录和测试进程、限时抓包已清理，原程序不变。本地28个本轮输入/配置/日志/缓存已按明确文件路径删除；现场证据保留于忽略目录。产品源码、二进制及生产站点计费代码未改，验收报告与既有迁移文档同步更新。

- SSR追加授权已完成：精确实例安装、服务身份check、systemd verify、原服务基线、首轮soo切换、实际soga回滚及再激活均通过。最终原生UDP两个1200字节、直连/TCP PROXY v1 UNKNOWN/v2 LOCAL通过；每向TCP196608+UDP2400=199008与账本sending、面板ACK一致，额外0/0在线维持批次无重复计量，读取错误0、积压0、4轮同步、0自动重启。复用首次SSR账本inode，VMess持续同一进程/配置。6.3 Astra Ultra只读审计完成，独立复核客户端合同。两个实现8192字节原生UDP均超时，不认定具体丢包位置。远端helper/临时凭据和本地22个自建临时配置、日志、缓存已清理，结果和回滚方法保留。详见docs/SSR_LIVE_ACCEPTANCE.md；产品源码与Linux程序未变。

- VMess现场验收完成，最终soo活跃并启用，原VMess soga停止禁用但原程序/配置/备份保留，SSR进程及启用状态/hash不变。实际回滚后公网TCP与标准UDP通过，再切回soo复用同账本。最终3组直连/v1 UNKNOWN/v2 LOCAL均通过，每向TCP196608+UDP28176=224784字节；只读账本采到同批sending224784/224784且匹配面板ACK，无漏读，最终无pending/sending/quarantined。4轮panel_sync_ok、0自动重启；Redis现网不可用自动降级，代理仍可用。账户聚合用量有额外增量，最终扣费未独立验证；无公网IPv6。临时echo/采样进程经pidfd身份校验清理，临时客户端凭据/日志/缓存已定向清除。详见docs/VMESS_LIVE_ACCEPTANCE.md。

- VMess切换准备已现场完成：非root服务身份check、systemd verify通过；精确单实例服务避免模板误作用SSR。原soga两实例保持原状态，受限凭据仅保存在忽略目录/服务器。6.3 Astra Ultra审计修正umask目录权限、恢复链被附属检查中断、切换互斥和执行进程寿命问题。
- 公网独立Mihomo原soga基线：TCP每向65536字节与1200字节UDP通过；8192字节UDP两次均只收到4096字节有效载荷，SOCKS头和返回前缀一致，远端echo实际收发完整8192字节。面板账号总增量远超过本次测试量，不能用账户聚合u/d归因单节点精确扣费。测试机无公网IPv6，本轮公网验收限定IPv4。

- 用户明确接受测试机暂时存在已列功能差异，并授权先切换一个VMess实例验收、保留soga回滚。沿用karpathy-guidelines、planning-with-files和既有grilling决策结果，不重复申请同一切换授权。主任务执行远程写入；6.3 Astra Ultra只读审计切换及回滚，另一路只读核对独立客户端验收工具。SSR不切换。

- 测试机替换就绪复核：2026-12-30 10:53 UTC 通过既有 SSH 只读通道检查，两个原服务均 active/running，状态及配置、程序、原备份哈希匹配；最新 Linux 暂存二进制/归档哈希匹配，两份审阅配置再次 check 成功。未启停或替换服务。独立只读审计确认 BT 禁止、30 KB 在线 IP 上报门槛、SSR 设备计数未实现，旧 tunnel 字段语义未核实；systemd 权限、外网实际客户端和实际面板计费仍待切换验收。不能把基础代理隔离验收称为等价迁移完成。脱敏现场记录在忽略目录 .local/automatic-config-results/readiness-result.json。

- 用户收窄交付范围：仅 Linux 程序包，Windows 暂不需要。CI 移除 Windows matrix 和专用依赖步骤，AGENTS.md、README.md、task_plan.md 同步。独立只读核对确认没有其他 Git 跟踪的 Windows 自动打包入口。
- 本轮仅调整交付配置和文档：YAML 解析及结构对比确认 Linux 全部步骤保持一致，git diff --check 通过；既有 Linux 归档 SHA-256 为 b8c5cbf08f906536bd24508b46b5aeb76770a340e8a71f8c16289ca045cc68f9，与交付记录相符。未重新构建程序或运行设备测试，产品源码和已验收 Linux 二进制未变。

- 两平台交付归档已生成在相邻soo-artifacts目录；Linux binary SHA dc720902edfef963da68f7e1400e1e0bf92996f1a13a019ff0b073cf77634d84，Windows binary SHA 3efcdd01455278cd0dbd4043b08ab11d49e85ea6b7b8c58d495234e52bac121d。Windows归档程序版本及VMess/SSR示例check通过。
- 新Linux归档已暂存既有root专属备份目录的独立子目录；两份实际配置生成在review-only目录，权限0600，默认面板端口/自动账本，均configuration_valid。MIGRATION-BLOCKERS列明BT/在线门槛/SSR设备数/旧tunnel/DNS缓存差异，migration_ready=false。只运行version/check，没有启动/停止服务；前后配置、程序、备份hash与服务状态一致。脱敏结果保存在忽略目录.local/automatic-config-results/staging-result.json。
- 两实施Worktree核对干净、git cherry确认全部集成后非强制清理，保留原分支。主仓当前仅本任务文档补充，产品src与Cargo依赖仍与成功CI提交f10c206一致。

- CI #52725476979在f10c206全部成功：Windows192项、Linux190项默认回归，Linux额外24项真实Redis测试，双平台fmt/Clippy/release成功。已下载精确提交产物，准备校验归档与测试机独立暂存。最后补强的16项acceptance本地再次通过，产品源码未变。

- 产品提交f10c206已推送GitHub，CI #52725476979。Windows本地191项默认回归通过，随后新增缺失面板端口冷启动失败用例单独通过；最终16项acceptance含在途上报精确批次、自动账本双次进程锁再次通过，fmt、Clippy、release构建均通过。独立Mihomo三协议动态端口实传13.04秒通过。CI产品源码及依赖与当前一致；最后仅补强测试断言和文档。
- 6.3 Astra Ultra终审闭合验收证据与日志分类问题；迁移暂存脚本只写root备份下新目录，配置为review-only且migration_ready=false，静态审计未发现凭据输出/原服务写操作，按建议补齐前后hash检查并拒绝Python优化模式。

- 自动配置公共合同2205bc4和监听管理92f0899已提交；panel_listen原1ddacb9、280329d集成为2529f9f、e88eaa3，auto_state原05cef4d集成为8ef0c69。6.3 Astra Ultra复核后修正端口格式错误类型与测试全接口代理暴露，统一Config::scope。
- 双栈TCP/UDP及SSR半绑定释放测试通过；配置8项与面板19项通过。正式daemon新测试覆盖端口占用重试、撤权、往返切换累计计费、自动Windows账本实际创建与重启。并发上报测试首次在第二批发送途中触发停机，按原规则隔离；改为等待两次明确ACK后停机，该用例通过。未更改未知计费结果的隔离策略。

- 用户纠正手填端口和数据库要求，任务扩展为默认面板取端口、listen可省略、内部账本自动管理。已读soga监听与VMess/SSR/Trojan协议文档及现有代码；不使用外部端口替代内部端口。现场两原服务仍active、PID及配置hash与旧备份一致，默认DNS为空、系统解析、ipv4_first及10分钟缓存，原Redis仍连接超时。本轮未写远程配置或启动/停止服务。

- 新任务：用户要求迁移前按说明整理。已读取配置迁移表、实际检查脚本、备份暂存逻辑与项目要求；6.3 Astra Ultra只读核验字段映射。当前工作区基于d9651a0，开始刷新现场，原BT/SSR设备数/在线IP门槛不视为已获取消授权。

- 双平台CI #52717811002在2fa0d918c1a83335ab42631df12e5a99d1e5cacf全部成功：Linux/Windows各177项默认测试和release构建通过，Linux额外18项Redis协调器及6项正式服务验收通过，29.93秒和29.13秒。已下载对应产物，最终仅更新Markdown验收记录，不改已测试源码。

- 平铺配置已集成并推送2fa0d91；177项默认测试、fmt、Clippy通过。独立Mihomo四协议新配置混用9.49秒、SSR的TCP/UDP独立开关3.95秒通过，实际HTTP上报与载荷逐字节一致。6.3 Astra Ultra只读终审无新增高、中阻断。双平台CI及Linux真实Redis运行中。

- 设计审计已定位并纳入修复：同Redis namespace的IP/速度混合开关不能只传0，需跳过共享速度执行且关闭IP会话不占名额；TCP无限空闲必须搭配正数UDP时限，显式UDP时限还须覆盖目标套接字回收。已分配运行子任务，主任务加配置约束。

- 用户选择A，已开始整份.conf格式实现。主任务维护公共模型、加载入口、daemon及验收文档；独立Worktree负责平铺解析器和运行层PROXY/Redis开关。监听端口与账本保留soo扩展项，不推测面板中不存在于当前模型的端口字段；未支持配置明确拒绝。

- 新需求soga配置格式对齐：完成配置结构、示例、授权文档与迁移记录核验，6.3 Astra Ultra完成只读设计检查。已确认三个布尔开关需按TCP/UDP分别处理；整份配置与仅PROXY的改动范围需要确认，未修改产品代码或远程环境。
- 本轮初次检索输出过多，已改为限定授权reference和soga-inspect路径；读取src/error.rs及tests/support_server/mod.rs时发现不存在，未创建或据此推断结构。后续使用文件枚举和实际接口定位。

- PROXY来源名单可选已完成并推送`a9cd1fb`。本地fmt、Clippy、150项默认测试、release构建通过；省略名单/显式空列表的实际CLI配置检查通过。独立Mihomo无名单的四组混用及精确HTTP计费9.82秒通过；6.3 Astra Ultra审计无高中阻断，UDP文档范围建议已修正。
- 独立服务测试`f70d74c`集成为`a9cd1fb`，Worktree状态干净且补丁确认已集成后非强制清理，分支保留。CI #52709528178双平台均成功：各150项默认测试、fmt/Clippy/release通过，Linux额外16+4项真实Redis回归通过；已下载相同提交的两平台程序。原soga服务和配置未改动。

- 用户明确要求PROXY连接不必来自可信中转IP。按最新要求将trusted_cidrs改为可选：省略/空列表不限制来源，非空列表保留旧限制；协议头校验和用户认证继续执行。主任务负责产品/文档/独立客户端，隔离任务补真实服务回归，6.3 Astra Ultra只读审计。

- Optional 已实现并集成为 `6684f65`；12项解析器、9项PROXY真实服务、144项默认测试及fmt/Clippy通过。6.3 Astra Ultra最终代码审计未发现高/中阻断。真实测试发现的零容量读取阻塞已修复，审计要求的测试任务取消/异常观察已补齐。
- 独立Mihomo release混用测试11.01秒通过；四组合同时通过直连/v1/v2接入同一监听端口，VMess两组合和Trojan每向25,169,550字节，SSR每向25,168,308字节，与模拟面板实际HTTP上报完全一致，停机账本为空。SSR同套接字direct/v2/direct三包回显及28字节头不入账通过。
- 产品代码已推送GitHub，CI #52702037741双平台成功，各144项默认测试、fmt、Clippy与release通过；Linux额外16项协调器和4项正式服务Redis回归通过。未修改测试机配置/服务，未替换soga。两次文档补丁因标题不匹配而未应用，读取精确标题后重做；无产品文件受影响。
- 本地release实际版本/VMess/SSR/optional配置检查通过；required SSR UDP独立回归2.25秒通过。两个实施Worktree路径已再次核验，状态干净且git cherry全部为已集成后非强制清理，原分支保留。

- 用户批准实现“允许直连，同时接收 PROXY”。新增配置 optional，明确完整签名识别、前缀字节回放、保留可信中转约束与握手总期限；两独立 worktree 分担解析器和真实服务回归，主任务负责配置、服务入口、外部互通及集成。

- 新任务：用户要求核验 soga 配置和文档。按 karpathy-guidelines、planning-with-files、grilling 先取证；主任务只读复查测试机，独立只读子任务核对官方语义。无服务切换或配置变更。
- 已完成：两配置哈希与备份一致、进程确实引用这些文件、环境无应用配置项、服务状态不变。proxy_protocol=true但force_proxy_protocol缺省false；BT配置true，SSR设备计数true，在线门槛每上报周期30KB。当前官方模板与授权文档交叉复核，迁移表已纠正。
- 当前手册在线请求返回403，使用此前授权快照并明确时效。远程复查第一次因systemctl未返回空EnvironmentFiles属性而KeyError，改为记录实际返回属性；本地临时调试命令引号错误已改为独立脚本。未改产品代码或节点设置。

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

- 新任务：用户授权开始替换测试机 soga。沿用 karpathy-guidelines、planning-with-files、grilling 核验迁移差异；主任务独占远程操作，6.3 Astra Ultra 只读复核本地能力及回滚风险。先读取现场，不沿用旧观察快照直接停服。

- 测试机现场核验与原服务备份完成；Linux现有产物已上传并通过版本/示例配置检查，未启动soo，两个soga未停止。现有Redis实际连接超时，原配置另有BT禁止及PROXY可信源尚未完整映射。
- 用户明确Redis失效不能影响代理，取代旧fail-closed行为。按本机限制始终生效+Redis可用时叠加共享限制实现。首次设计审计定位统一握手期限会提前杀掉Redis黑洞准入、恢复需要幂等身份及已有超额会话登记、旧故障测试必须翻转并检查实传与远端计数。
- 已建立两个隔离worktree并行协调器与运行层测试，主任务修改本机预约限额、握手预算与持续本机限速。无远程切换。
- 主任务运行层改动069428d已提交：35项lib单元测试、全部target Clippy通过。6.3复核发现会话结束等待Redis RELEASE会拖住本地连接名额，已改为Drop立即回收，后台释放远端所有权。
- 已启动独立回环Redis7.0.15及临时SSH转发用于本轮故障验收；新实例与旧Redis配置完全隔离，原soga PID/启动时间不变。新协调器与实际server测试仍在各自worktree实现。
- 运行层测试提交f87e67c已审查并cherry-pick为4e240c0，集成后server测试编译通过。新增5项默认故障回归、真实Redis恢复与3节点上限验收；不以编译冒充运行通过。
- 主任务补充独立Mihomo四协议Redis黑洞正式daemon/HTTP计费测试，提交9dce15c；编译和Clippy通过，等待协调器集成后运行。
- 6.3对协调器新实现发现健康续租窗口误放行、过时代次发布、恢复门禁饥饿/控制队列无界及测试watch消费问题，已退回实现worktree修复，尚未集成。
- 协调器审计补充：失联后活跃租约清空也要继续单探测，防止Redis已恢复但下一新连接仍一直本地放行。实现者正在按单次恢复快照、有界控制批次、存活会话Weak清单修复，再进入真实Redis与运行层测试。
- 二轮6.3审计确认原五项结构已调整，继续修正健康队列满立即旁路额度，以及最早请求期限把同批其他健康准入一起降级的问题。真实Redis“旧TCP仍开但不再响应”的补充用例已交独立测试分支实现。
- 协调器4d13205已审查集成为89a4504，已建Redis连接无响应测试972cae0集成为d3a8ec8；6.3 Astra Ultra第三轮未发现新增高、中风险问题。测试诊断与环境期限修正f6124c2集成为b80f419。
- 新版本126项默认测试、fmt和全部target Clippy通过；独立Mihomo配合正式daemon的四协议Redis黑洞TCP/UDP及实际HTTP计费通过，每组合上下行各8,389,850字节。正式server真实Redis4项全部通过，211.82秒，覆盖故障恢复、已有连接不重连、共享带宽及三节点连接上限。
- 协调器真实Redis第一轮13/16通过，另外3项正在串行核验；第一项已确认测试未沿用SSH环境期限并修正。实际产品行为与验收状态见docs/REDIS_FALLBACK_ACCEPTANCE.md，未替换原soga。
- 协调器16项串行完整复验通过，215.08秒；未改产品默认期限或放松限额断言。此前空闲/元数据两项分别独立通过34.33秒和48.22秒。
- GitHub CI #52610960813在c573e9370d7d7b56cbf04d113ccb64d51d8e81d8成功：Linux/Windows各126项默认测试、fmt、Clippy与release构建通过，Linux额外16项协调器和4项正式服务Redis验收通过。两平台产物已下载，正在整理清单和测试机暂存核验。
- 隔离Redis清理首次被可执行文件身份检查拦下，未发送停止信号；读取metadata和/proc确认Debian的redis-server实际解析到redis-check-rdb，已按现场精确路径修正清理检查。
- 隔离Redis已通过pidfd定向停止，回环监听关闭；两个原soga的PID、启动时间和active状态与测试前一致。两实施worktree均干净且git cherry确认全部提交已集成，日志已复制到主仓忽略目录。
- 两平台交付归档已生成在相邻soo-artifacts目录，包含README、示例、部署说明、许可证和MANIFEST；Windows版本/协议示例实际检查通过。Linux新产物已暂存到测试机独立子目录，二进制/压缩包哈希、版本及VMess/SSR配置检查通过；原服务/配置/程序和备份均未变。
- 两实施worktree核对干净和提交全部集成后已非强制清理，分支保留。最终交付产品源码和Cargo依赖与成功CI提交c573e93一致，仅补充Markdown验收与迁移记录；测试机正式切换等待可信中转配置、原BT禁止能力处理及迁移表中的差异确认。

## 2026-12-31 性能优化分阶段验证
- 用户再次明确只要Linux，正常CI仅Linux；本机只执行源码回归，未构建Windows发布包。
- 采样已完成，CPU与系统调用证据和丢样排除见docs/PERFORMANCE_PROFILING.md。三项聚焦改动已按独立提交集成：16200字节尺寸对齐、最多4次立即就绪上传合并、认证后16KiB TCP预读。
- 第一项Linux release源53b4368，CI52799664739全通过；隔离六组15秒短测零失败，VMess下载1452→1888Mbps、SSR下载1081→1208Mbps，仍低于同轮soga2303/1421。单轮不作为正式验收，完整数据保留于.local/performance-ab/trial_status.result.json与远端独立目录。
- 第二项源7960c55，CI52801318391进行中。第三项8f045c9+SOURCES说明1c049c2已本地集成，83项库测试、13项SSR、2项VMess codec与fmt通过；等待第二项产物后推送，避免取消在途构建。
- 额外副验收并行实现：relay_granularity worktree仅新增paced.go；vmess_granularity worktree仅新增auxiliary.py。根任务独占run.py、远端、集成、计划与文档；6.3 Astra Ultra只读审查。副表固定吞吐、限速小请求及预读内存分别记录，不与原满载主表混算。

- 阶段2相邻before→after→before复核完成，新增存活其他进程CPU边界记录。SSR上传715.58Mbps对两侧627.62/611.96，CPU秒/GiB4.338对5.215/5.329，支持保留进入正式测试；VMess下载首回显p95仍需同速复核。固定400Mbps工具Linux direct1s逐向192块/48MiB、六ACK自然退出、零错、等速合格；阶段2 VMess同速锚定正在执行。
- CI52803582284，截至17:46UTC排队12分39秒，无runner/steps/error/deployment approval；同仓库没有其他in_progress，不推断外部原因。已启动本地只读watch_prefetch.py，成功后自动下载精确1c049c2 Linux产物；不取消重跑、不安装编译环境。
- 额外VMess发送缓冲实验：profiling_build沿用vmess_granularity worktree，仅src/vmess/stream.rs。源码证据为encode中payload.to_vec+append_tag后复制到out，queue覆盖已clear的pending。使用已核对aws-lc-rs1.20.0 seal_in_place_separate_tag同算法API原位加密到复用pending，单独提交、独立向量/背压/失败闭锁回归与6.3审计，Linux复测后决定保留；不宣称这是已确认主瓶颈。
- 已通过模型枚举确认gpt-6.3-astra支持ultra，显式spawn astra63_performance_audit（fork none、model gpt-6.3-astra、reasoning_effort ultra）；其只读复核了代码、40行短测CSV/JSON及固定速率工具，未发现阶段4新增代码阻断，要求准确标注SSR外层握手/普通用户认证边界和共有pump覆盖Trojan。
- 阶段4子提交1e7fa4c已单独集成为cd93bf210fb56f3289a9cba2d42acbcf1153bc70，root相关25项源码测试与fmt通过。为保留排队的stage3，创建仅构建分支codex/perf-frame-buffer-linux并workflow_dispatch正常Linux CI #52807970592；原stage3 CI #52803582284未取消。
- 第4阶段共用VMess UDP编码器，relay_granularity worktree仅新增udp_check.py（固定四种cipher/padding组合、1/1200/8192B），无既有文件共享写入；主任务负责远端与最后实际互通。

- 限速四组完成且原服务/文件身份不变、临时进程0。VMess组合P32+U16KiB首回显p95 22.100→32.101ms，完整上传ACK未相应变慢，交独立双审计定位。UDP四配置功能工具ad78629/4ae2899已集成为4d2fecb/1362162，AST语法通过，待真实Linux运行。

- VMess限速反序复测完成：合并版32.00968ms、原版22.32244ms，unit success，target_errors空。fe06c8d修复仅限无限速合并；2项新期望先实测失败，随后14项server通过；首次fmt有两处排版差异已按cargo fmt修正。全量212默认测试通过、34项原定忽略，追加97f4ea5共享租约测试通过；fmt、all-target Clippy通过。两提交均6.3 Ultra只读终审无阻断。
- 新修复已推送codex/perf-rate-boundary-linux，Linux CI52810773271与旧两阶段任务均未分配执行器。没有构建Windows发布版本；未替换远端原服务。

- GitHub三项LinuxCI已分配执行器并进入测试/Redis验收，排队阻塞解除。阶段2的独立VMess UDP夹具实跑四配置12包全部通过，结束unit成功且cleanup_errors为空；不替代最终帧缓冲版互通。创建构建监视脚本与启动被错误并发，导致首次watch_rate_fix.py未生成即启动失败；已改为生成完成后顺序启动，未影响CI或源码。

- 三次Linux CI均success且精确artifact下载完成，隔离上传解压核对ELF/大小/SHA/--version通过：预读c7c78653、缓冲058ceea4、最终cbfd37ee。开始预读相邻两轮筛查；其后独立阶段总时长约41分钟，不合并使用1800秒上限，阶段间必须前unit成功退出且根目录无测试残留进程。工具README提交2b7c6eb已集成为cb62c4e。

- 最新Linux CI日志核验默认211项通过、真实Redis另18+6项通过。Linux默认数与本机213不同（平台条件用例），不混写。首次gh日志按本机GBK解码失败，改以原始UTF-8字节保存并核对；阶段结果collector首次模板替换NAME误撞FILENAME，被AST拒绝未生成，现用明确Template占位符验证八份成功。均未影响产品或远端测试。

- 预读两轮真实Linux测试完成：8组16方向、7067块、800空载/481负载探测零失败。6.3 Astra Ultra独立复算确认SSR上传CPU/GiB两轮下降15.43%/15.65%；VMess没有稳定吞吐/CPU收益，上传p95两轮41ms升至58–63ms。决定撤掉VMess预读，保留逐帧/取消/半关闭/计量行为；25项相关源码测试通过。SSR预读额外定速因子验证待执行；并发内存测试进行中。

- 预读三轮内存完成：3072连接/33792有序操作，960原始采点下载SHA与144个RSS中位数复算一致。256会话下每连接配对增量VMess+15.98KiB、SSR+16.64KiB，关闭5秒窗余量不直接认定泄漏。发送缓冲两轮CPU/GiB下载下降9.08%/6.13%，p95升高需最终同速复核，保留进入验收。
- 2c3c064撤掉VMess预读，25本机相关测试、fmt、Clippy和6.3 Ultra审查通过；LinuxCI52814715881通过211默认+24真实Redis，产物40287725...45a6c已隔离安装运行核对，正式服务不变。新增SSR预读相邻定速B/A/B15s，后续限速/四配置互通/三轮两表改用最终产物。监视脚本一次gh读取失败退出，重试成功后加有界重试，CI未受影响。

- SSR预读同速B/A/B六期全部valid/equal_rate_eligible，17280块720探针零失败且6.3 Ultra复算全部事件/CSV通过。上传CPU/GiB3.4418对4.2098/4.1956，新首echo3.5397ms对6.8187/5.7133ms；保留SSR预读，下载existingp95小幅增加如实记录。末beforeD尾35.62ms/401.699Mbps，仍在41.67ms规则内。开始最终版本限速回归。
- 核对发布配置时读取了不存在的release.yml，已用rg --files确认当前仅ci.yml/profile.yml，不由不存在路径推断配置；没有新增Windows发布任务。

- 最终版限速四组完成，归档SHA及逐探针p50/p95、容量复算通过：VMess组合31.878→22.038ms、SSR32.1571→32.1586，容量8.29287–8.29343秒，errors空；两个版本含限速修正与撤回VMess预读，不单因素归因。正式四配置TCP互通已开始。

- 最终四配置VMess TCP459块/400空载/31负载、UDP12包1/1200/8192B全通过，unit退出正常，6.3 Ultra最终限速复算2200操作通过。最终正式满载AB/BA/AB于02:56开始，原4服务/6文件不变、临时进程0已核验。UDP collector状态含全结果，工具显示截断导致一次JSON解析失败，改本地仅输出archive/summary字段后成功，未影响文件与验证。

- 最终满载三轮完成：34759块、1200空载、2070负载及预热均零失败，6.3 Astra Ultra与独立审查逐字段复算通过。SSR上传相对同轮soga吞吐+23.68%、CPU/GiB−27.42%；VMess U/D、SSR D吞吐仍分别−6.71/−21.56/−17.96%。历史SSR上传p95上升和客户端内存边界已如实纳入报告。固定速率三轮已启动；源码不再变化。
- 证据包审查补齐两项输入摘要及最终二进制清单绑定，新增最终逐点资源采集/复算脚本，待定速退出后执行。曾将远端run.py/paced_run.py当作.local同名路径读取，文件不存在后用rg确认实际位置为tests/performance_ab；一次工具JS语法错误在执行前被拒绝，修正后才执行。均未修改远端服务或测试数据。

- 最终定速24阶段业务有效/零失败，22阶段等速合格、10/12配对可比，138240块5760探针经两名独立审查逐事件复算通过。SSR上传soga R2/R3失配分别missed1571/56，不取其三轮汇总作同速结论。VMess下载同速CPU/GiB+7.77%、新建p95+27.22%，SSR下载CPU+12.97%，未达到全面领先。
- 直连控制及52窗6249资源采点归档SHA验证，200组进程RSS均值/峰值复算一致；周期CPU不替代边界计数。原四服务与六文件完全不变，九单元全部成功退出，0临时进程。三个worktree均确认干净且全部提交集成后非强制删除；辅助Linux负载二进制已与主仓受限gzip逐字节核对，分支保留。
- README旧CI双平台说明与实际不符，已改仅Linux x86_64 GNU，并更新最新性能报告链接；扫描时一个不存在的需求文档路径已纠正为实际AGENTS/README/CI依据，未由文件缺失推断配置。后续仅文档及CSV提交，不重复构建不变源码。

## 新要求：2倍性能和速度
- 读取项目规则、三个默认Skill、计划、上一轮报告及原始汇总CSV。6.3 Astra Ultra只读复算四方向差距，并审查单核共机边界及CPU效率建议。
- 新增docs/PERFORMANCE_2X_TARGET.md，更新AGENTS.md、task_plan.md、findings.md和既有优化方案。四方向吞吐≥2倍为速度目标；同速CPU成本减半为待确认建议，资源隔离测量环境尚未落实。本次未修改产品源码、未重新压测或替换远端服务。
- 首次多文件补丁因findings.md上下文不匹配整体被拒绝；git status确认没有部分写入，读取真实文件尾部后重新应用。
- 完成四行门槛/差距的脚本复算、两处文档链接检查及git diff --check；6.3 Astra Ultra最终只读审查未发现必须纠正的问题，确认CPU口径明确标记待确认。仅文档变更，不重复构建或运行未改变源码的全套测试。

## 用户确认CPU目标并允许Rust重构
- 用户确认同速CPU消耗减半，同时吞吐必须提升；保留此前吞吐两倍的优化目标，分开验收CPU效率与满载吞吐。更新AGENTS、目标文档、优化方案、计划和发现记录，移除当前口径中的待确认状态。
- 核验Cargo.toml、Rust代理入口、systemd服务及Go/Python/Lua文件范围，记录允许Rust重构和现有依赖边界。本次仅落实要求，没有新性能数据或产品源码改动；下一项为落实隔离测量资源。
- 6.3 Astra Ultra只读复核六文件通过；git diff --check、五份当前要求的确认状态检查、三处本地文档链接验证通过。文档变更不重复运行未改变源码的性能和构建测试。

## 启动实际Rust优化
- 读取工程、测试工具、已有采样脚本和默认Skill。用户要求6.3 Astra Ultra直接参与实现，已将VMess接收缓冲复用分派给其独立worktree；SSR发送缓冲另起无共享写入任务。两项先基线验证再实施，主任务统一集成和测量。
- 已启动精确main提交的Linux诊断构建52830943233；测试机建立独立0700试验目录，四原服务和六文件身份均不变。仍仅单核，WSL未安装，资源隔离完整验收条件未满足；先推进可执行的同机因子验证。
- 首次批量输出过长及WSL UTF-16显示乱码，已按文件/输出类型拆读，WSL退出码1和未安装状态明确；未据乱码推断发行版或路径。
- 用户指定全部测试在现有测试机完成，已更新要求并通知实现任务停止本机运行测试；两任务确认只编译依赖未执行用例。第三独立worktree准备可在测试机运行的Linux测试包，本机/CI仅编译与静态检查。
- 诊断构建52830943233成功，源码3eab906、Cargo/lock及SHA清单核对通过，Linux诊断ELF63,747,608字节上传完成。新试验目录复用受限perf工具及已核验基线、Mihomo/负载程序。
- 查找旧因子脚本时两个未存在的本地路径读取失败，已改为rg --files读取实际pair_trial.py及现有启动脚本；不从不存在文件推断功能。
- VMess44aefe1和SSR9dc6d7a经主任务及相互只读审查通过，已串行集成为c6a7851、459aaf3；每次fmt及最终all-target Clippy均通过。两实现任务本机功能执行0；Linux功能和性能尚未执行，不提前记为完成。
- 当前源码四组CPU/系统调用采样均完成，启动归档与丢样核对。Linux测试包预审要求分离正常产品与测试依赖构建目录、精确过滤ignored实际执行数、信号清理进程组，正在修正。
- 两次辅助读取使用了未存在的src/limiter.rs、auxiliary_verify.py路径，已改rg确认Limiter位于src/users.rs及真实验证脚本清单；未修改未知文件或据缺失推断实现。

### Linux 测试包与首轮采样完成
- 集成编译包提交 1a73dce（子任务 8e4fa01361ca14cd6f1f9e74036e86fdb671bf79）。6.3 与独立审查均已核验：测试构建与正常 release 使用独立 target，精确 ignored 用例须真实执行，异常/信号回收独立进程组。
- 本轮测试机 CPU 8 份和 IO 8 份采样全部完成，16 份报告 Total Lost Samples 均为 0；原始资料保存在受限测试目录，尚未用于性能达标声明。
- 默认功能测试将在测试机执行，CI 仅编译和打包。当前合并代码 fmt/clippy 全目标检查已通过；Python AST 与 diff 检查通过。

- 7cbca64 已同步GitHub，手动启动仅编译工作流52833800809，不触发原CI测试。首批产品先执行完整默认功能、Redis故障/端口重载、VMess TCP/UDP及三轮15秒旧新筛查。该短样本不用于2倍正式验收。
- 新诊断16阶段7617完整块/516负载探针零失败，6.3逐计数复核通过。perf自身耗CPU差异最高14.5%，仅用作定位，不比较诊断吞吐作性能结论。
- 6.3与独立审查共同确认SSR读侧临时复制的精确安全API；新分支codex/20261231-041323/ssr_direct_receive（基准7cbca64）仅实现CipherStream::poll_read及专属单元测试。第一批基线不变，主任务收到实测后再决定集成，全部运行测试在测试机。
- 测试编排审计发现阶段子进程清理和身份绑定不足，已改独立systemd阶段cgroup、20秒停止宽限、退出后核验，before/after与产品身份绑定、限速隔离证据及等速资格独立记录，异常路径仍核查原服务。

### 单核测试环境定位与修正
- 首次Linux默认测试204通过、14失败；新增缓冲回归通过。13个服务夹具因单核libtest输出无换行名称前缀，首条listening JSON无法整行解析；另一项为主机禁用IPv6后的::1连接失败。
- 同机诊断：原acceptance单例仅调整helper线程格式环境后通过；IPv6用例在独立net namespace启用回环后通过。主机IPv6四项flags保持1，原服务/文件未改。
- 11dbab5独立测试修复仅为两个helper追加terse格式和单线程参数；保留严格JSON解析。fmt/diff通过，CI52838356240只编译最终Linux测试包。
- 首批7cbca64在隔离回环环境重跑218默认用例全部通过；其后两个显式ignored、正常产品互通及旧新三轮15秒筛查继续。诊断环境变量不替代最终helper修复的无绕行验收。
- 6.3 Astra Ultra的SSR直接接收e48edc3完成独立审查，Linux编译52835854606成功；尚待单因素测量，不提前标记性能收益。
- 本地链接编译曾因磁盘不足中断；经确认worktree干净和提交已集成后，用Cargo clean清理三个任务的编译缓存，恢复约6GiB。未删除源码或用户文件，未在本机执行功能测试。

- 首批旧新12行24阶段全部通过，16017完整块、1077负载及1200空载探针零失败，原服务保留；6.3独立复算一致。VMU/SSRD CPU每GiB三轮均下降，但VMU吞吐同轮仅1/3提升，报告不称稳定提速。已归档146份JSON及逐样本RSS，压缩与payload双SHA通过。

- 6.3复核原始146记录、32窗1495资源采点通过；纠正文案：本轮runtime Redis用例实际保持黑洞，验证降级继续代理与计量，不包含恢复Redis连通。独立正常产品TCP互通476块/400空载/30负载、UDP12包均通过。

- 最终compile-only CI52838356240成功；源码11dbab5，正常产品SHA256 9c959082407644e333e02591ab25a11670a2b9f822bcb89db7d0b19972a8e55f，与e48edc3正常产品逐字节相同。归档SHA cc066f9885acedcd4b9e46169ec9da269cc3fefe7fc1e74f9ea0fc13e3d4f723；准备独立最终试验目录，仍不操作原节点。

- 最终包已上传，独立最终编排启动。完整默认、2个运行时ignored、3个独立客户端ignored在隔离网络中执行，无诊断线程环境变量；正常产品互通及性能在原回环拓扑串行。默认220执行数显式校验，29个未选择ignored须在最终报告保留边界。

- 最终11dbab5在测试机220默认+2运行时+3独立客户端共225项通过，无线程环境绕行；正常产品四配置VMess TCP/UDP均通过，正在SSR读取单因素三轮。29个ignored未选择，本轮不写为全项目所有可选验收完成。

- 11dbab5功能、互通、12行内存与4行限速阶段均已通过；正式满载进入最后一组，随后同速402.653184Mbps三轮。6.3再次复核读取filled/前缀/Pending/EOF/错误边界，未发现正确性阻塞，是否保留等候同速单因素证据。
- 采集器静态交叉审计补齐主包54份、因子包6份合成server.conf正文及SHA，二次unit/二进制核验；改为逐文件流式压缩和无覆盖发布，避免1GiB测试机压缩峰值。采集在正式负载退出后执行。收尾另核14个unit及/proc命令行/exe/cwd，无权读取不跳过。
- 状态查询改为仅摘要，不在同速测量期间反复传输逐事件数据；准备离线哈希复核、CSV和Linux证据包脚本，未在本机运行产品或功能测试。

- 正式满载12行24阶段完成，31238块/2014负载/1200空闲探针零失败，6.3复算通过。SSR上传吞吐+25.24%，VMess上传/下载、SSR下载分别−8.40%/−19.30%/−12.82%，两倍目标尚未达到。
- 转入定速时发现既有发生器文件paced与结果目录重名，FileExistsError发生在满载成功后的manifest创建。原10步骤全valid，原服务preserved。保留原状态，新增恢复编排，仅执行paced-final；新状态acceptance-resume-status含原10项SHA和第11项，原失败哈希与恢复脚本SHA绑定。独立审查后已启动，未重跑或覆盖满载。
- 采集、因子、解包与收尾脚本已同步恢复状态，额外核原/恢复/因子三个父单元，总15单元；原控制中paced二进制路径不改。

- 主11阶段全部完成，400份JSON/54配置及双SHA离线复核通过。402Mbps 21/24阶段等速合格，VMess上传CPU成本−6.45%、下载+4.41%、SSR下载+4.12%；SSR上传soga三轮共1455次整周期迟发，不能宣布CPU减半。原失败和仅补定速的恢复记录完整保留。
- SSR直接读取402Mbps单因素12/12阶段合格，69120块+2880探针共72000事件、1440采样点、四CSV经6.3逐项复核；上传CPU中位−3.16%，三对下降，下载−1.65%但首对增加。上传满载吞吐及延迟代价保留，6.3同意作为实验优化集成；主仓快进11dbab5，fmt及all-target Clippy通过，功能执行仍仅测试机。
- VMess256连接RSS增量+30.32%三轮一致，关闭后RSS留存不判定泄漏。限速4组符合100ms空闲额度，936并行不限速探测通过，单轮不宣称稳定延迟改进。
- 新18块/工人/秒Linux负载程序只改变速率常量和fixture标签，原发生器不覆盖。本地仅交叉编译，Go1.27.5与原1.26.11差异记录，301.989888Mbps独立A/B，不跨速率合并。控制脚本独立审查后启动SSR三轮AB/BA/AB，含直连两阶段；采用独立状态与哈希链，原节点保留。

- 低速SSR三轮完成，12阶段valid/10eligible；soga第二轮U迟发1块、D迟发40块，两方向各2/3合格配对。上传两对成本中位−52.04%，单对−49.67/−54.34%，不足三对不能宣布CPUhalf达标；下载两对+7.94%。精确计数：51840块、13589544960字节、两类1440探针，54720事件零失败，原轮次全部保留。
- 低速43份JSON/6配置双SHA核验通过，独立CSV已生成。最终环境检查17个测试单元inactive/PID0/空cgroup，/proc无残留且无不可读字段；原4服务/6文件快照一致。本轮没有替换实际运行节点。

- 6.3 Astra Ultra独立复核低速54720代理+9120直连事件、全部身份和四表通过，确认不足3合格配对不能宣布CPU减半。SSR两提交已集成；五个子worktree均干净且补丁全部已集成，最终提交后清理。证据验证器已补齐禁止-O、精确键集合、17单元集合、lower构建/源码链与首包解压SHA核验。

### 本轮交付闭环
- Linux实验包 soo-0.1.0-linux-x86_64-experimental-11dbab5.tar.gz：5132434字节，SHA256 `12e21db9275cec30ba1a4c3741ad29a0765d6626daac4021d96acb5493708ece`，产品SHA保持9c959082…8e55f。证据包 soo-linux-performance-evidence-11dbab5.zip：28045760字节，SHA256 `a0dbe716de40495bb73a05096cb7c52884d1ef08b6c31303c07e1b8e82db9447`。两个包的产品源提交11dbab5，打包文档提交ea3dc93；后续仅计划/进度状态更新，不改包内文件身份。
- 解压后的独立验证入口实跑通过：91份清单文件、66份合成配置、17测试单元、原4服务/6文件均核验；仅离线计算，没有启动产品。
- 五个任务worktree逐个核对绝对路径、干净状态和补丁已集成后，用git worktree remove非强制清理，分支保留。SSH控制连接正常关闭。运行测试全部在指定Linux机；现用节点未升级。整体两倍目标未达，不宣称全面性能验收通过。

## 新一轮11dbab5证据与独立因素
- 用户明确三项优先任务，已读取适用技能/工程约束；两个独立worktree已创建并附加聊天。6.3负责VMess容量回收，另一任务负责完整IO测量工具。
- 发现旧profile workflow执行产品--version，已移除并在构建身份记录product_executed=false。旧IO仅退出事件，无法证明短写，等待现场tracepoint格式补齐。
- 一次辅助读取引用不存在opt3_prepare.py；已列出实际文件，精确路径为opt3_remote_prepare.py，未据缺失推断行为。

- 新现场快照确认原4服务/6文件未变；正式11db二进制9c959082…8e55f一致。当前纯编译诊断工作流52914004797成功，1bd5c82的src/Cargo与11db相同；符号ELF92797473…a430已上传隔离目录。
- 16种syscall进入/退出tracepoint及3种调度格式已保存。合成pipe/socket探针134事件成功，提供新解析器精确样本；尚未把它记为产品采样。
- 容量回收dd033eac已审查集成为3679867，只有VMess读侧和3项测试；fmt/all-target Clippy通过，运行测试0。连续3个小帧后缩容策略仍待测试机验收。
- capacity_measurement：branch codex/20261231-141046/capacity_measurement，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-141046/capacity_measurement，base9f2257d。仅新增tests/performance_ab/capacity_transition.py及专属说明/测试，不改其他共享文件；静态AST检查，真实运行交主任务。三轮主序列0/64/256/0与独立64关闭试次，逐段记录小请求转换和大小交替。

- 新测量工具b3a36a4/736f791经6.3复核后集成为56aab7a/5033bf8；Linux6项解析测试通过，normal VMess CPU四窗口质量通过，继续SSR、诊断符号及IO。全部是诊断样本，不计正式性能。
- 容量测量工具1341f78集成为124671a，静态复核通过；最终代码3679867的独立只读交叉审查无阻断，测试包ec41e14编译中。
- 新查找中引用不存在本地namespace_runner.py和src/meter.rs，已用文件列表及远端已核验脚本取证，分别确认远端namespace_runner.py、src/users.rs::Meter；未对未知内容实施改动。

- 本轮24诊断窗全部通过，CPU26217样本、IO1841809完整配对；服务器sendto短写10/116008。6.3 Astra复核同意暂不改下载写路径。排队等待字段不可解释，未改系统开关。
- 容量Linux包CI52914711912完成，SHA及全部产品源码核验通过；功能→互通→容量转换→30秒满载→402.653184Mbps定速依次执行中，已在读取结果前固定保留容差。
- 已集成测量工具提交124671a、56aab7a、5033bf8；执行仍仅在授权Linux，原节点身份及文件每阶段核验。

- Linux容量转换12试次完成且清理有效，223默认功能及1独立VMess互通通过（34项默认ignored未执行）；开始三轮满载/定速守卫。离线容量复算工具c833ef4/f4a2183、因素复算9a101be已集成，两名审查者确认计算边界；全窗CPU端点未保存，只能核周期样本下界，报告如实记录。

- 容量582文件原始字节核验及全部离线复算通过：256小流量51.5625→50.53125KiB/连接，仅降低1.03125，逐对非全部下降；定速下载新连接service p95+27.05%、scheduled+23.74%。按d5f0a66预声明判据撤回，提交8951bac；src/Cargo与11dbab5无差异，fmt和all-target Clippy通过。
- SSR7cbca64→11dbab5独立30秒full/paced三轮已开始，二进制身份由另一审查者从旧构建记录复核。未改SSR代码、写入或计量。

- 最终归档首轮被容量索引摘要抄写错误阻止，尚未创建归档/索引；从已核验的opt4_collect_capacity.result.json直接取值修正。原始容量文件未改动，继续全量逐文件一致性验证。

- SSR全部24方向窗及新证据1255文件核验完成。上传同速R2旧版错过6周期，U仅2/3合格；满载U吞吐−1.15%、CPU/GiB−4.62%，窗p95中位−9.65%但合池+7.28%，合格定速RSS+15.00%。6.3独立逐事件复算通过，保持原11db代码，不把时延代价称为修复。
- 最终归档容量581项逐字节不变、分析工具/12CSV/5JSON绑定通过；22单元退出且空cgroup，随后/proc全查无关联测试进程、无不可读字段，原4服务/6文件仍一致。收尾为提交、已集成worktree清理、证据打包及GitHub同步。

- 三个worktree均确认干净、git cherry全部已集成后清理，Git登记只剩主仓。vmess_capacity最终空目录删除先遇Windows占用，随后被自动审批策略拦截，保留该空目录；没有强制删除或终止未知进程。实验分支保留，SSH控制连接正常关闭。
- 最终证据包`soo-11db-diagnosis-evidence-2859806.zip`生成并验证全部47项，149011637字节，SHA256 `bcc1440b2f205c6aedfaac4d366c358a233c04e6d6d1d9fd3ad6205cffe50f80`。包内报告/工具源提交2859806；本次后续仅更新计划与交付进度，产品src/Cargo仍完全等同11dbab5，未重新打产品包。
- 全部运行测试仅在授权Linux测试机；本地为静态检查、编译、离线复算及打包。6.3 Astra Ultra与独立测量审查者完成数据交叉核验；本轮三项测量工作完成，下载主因和全面两倍性能目标仍未完成，不标记为性能修复验收通过。

## 当前目标调整：全面优于soga
- 用户明确取消两倍吞吐与同速CPU减半要求，允许全部自有代码使用Rust重构。新增docs/PERFORMANCE_TARGET.md作为现行入口，AGENTS、README、优化方案、测试说明及计划同步；旧两倍目标和历史发现标明不再适用，原始CSV/报告/证据包未改。
- 四向满载吞吐及完整同速配对CPU成本分别比较，RSS/p95/失败率/稳定性作为工程不退步条件；不另加固定百分比门槛。旧版相对soga四向吞吐变化由原CSV离线复算为−8.40%、−19.30%、+25.24%、−12.82%，调整目标不代表已有代码通过。
- 文档静态验证：git diff --check通过，37个相对Markdown链接存在，当前产品与测量工具无改动；本次不需要运行产品测试。6.3 Astra Ultra只读复审进行中，完成后提交并同步GitHub。
- 6.3 Astra Ultra只读复审通过。按审查补充RSS关闭残留与回落量的不同含义、历史容量表并非soga对照，以及本轮纯编译与常规CI测试的区别。目标调整只改9份Markdown文件，保留所有产品/工具/历史CSV与实测报告，使用[skip ci]同步。

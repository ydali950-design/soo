# soo 实施计划

## 已批准
- 当前仅交付 Linux 程序包，Windows 暂不构建或交付。
- Rust 原生代理核心。
- 软件和新 GitHub 仓库名称均为 soo；用户随后明确授权公开，仓库现已设置为公开。
- 6.3 Astra Ultra 独立审计。
- 当前验收要求VMess/SSR上传和下载四向满载有效吞吐必须高于soga，同速CPU秒/GiB允许持平、不高于soga，并报告单核CPU百分比；RSS、p95、失败率和稳定性不得退步。不要求两倍吞吐或CPU减半，必要时全部自有代码可Rust重构；详见docs/PERFORMANCE_TARGET.md。
- 用户允许全部自有代码按需要使用Rust重构，包括产品模块及测试、部署工具；继续仅交付Linux产品，重构须保留协议、面板、计量和故障语义，不以语言变化代替实测收益。

## 阶段
- [x] 参考文档和本地面板契约核验。
- [x] 确认原生 Rust 核心。
- [x] 初始化独立 Git / GitHub 工程、依赖和公共接口。
- [x] 隔离并行实现面板/持久化上报与路由模块。
- [x] 实现 Trojan TLS TCP/UDP、用户撤权、限速、诊断与运行入口。
- [x] 协议互通、故障测试及 6.3 Astra Ultra 审计修复。
- [x] CI、部署说明、发布构建并同步 GitHub。

## Next Step

中文使用文档已发布并复读确认，入口docs/README.md；后续产品或Release变化时同步更新版本范围。

## 当前：GitHub 中文使用文档

基准0780658e24a3edeb8ceaf3627f437aefdad95ad6，工作区干净。用户要求类似soga的使用文档；使用GitHub原生Markdown目录及主题页，不新增网站部署或产品功能。

- [x] 读取四Skill、现有代码/配置/部署文档，查询公开Release；最新仍为migration-20270102.2预发布，TCP/路由/DNS新增能力在main源码，未发新迁移包。
- [x] 编写文档首页、安装运维、参数/协议、面板对接和迁移排障导航；沿用准确字段与真实发布入口。
- [x] 交叉审计命令、参数、版本范围和示例；9页140个本地链接、28段shell语法、16段配置及30张表静态检查通过，72/72平铺字段覆盖；GitHub渲染首页与参数页通过。未执行部署或功能测试。
- [x] 提交6e4e8b4并推送GitHub；API核对9页blob与本地一致，首页/参数页正文逐字节一致。本轮两worktree均干净且补丁已集成，非强制清理完成，分支保留；其他工作树不动。

run=20270102-194944，两个独立子任务无共享写入：docs_deployment仅docs/guide/INSTALL.md与OPERATIONS.md，docs_configuration仅docs/guide/CONFIGURATION.md与PROTOCOLS.md。两者同基准、分支codex/20270102-194944/<task>、worktree C:/Users/barne/.codex/worktrees/parallel/soo/20270102-194944/<task>；只能静态验证并提交，不push。root负责README、docs/README.md、PANEL.md、MIGRATION.md、导航/计划/集成与发布；6.3只读核对代码和最终文档。

## 当前：TCP跨节点限制、路由与DNS兼容

基准f420abef5d666b9c67ccdfa1ec6243d486c5332a，主仓干净。用户已选择这三项继续实现，BT及SSR设备数不扩入本轮。

- [x] 读取已授权文档、代码和配置，取得DNS/TCP原始正文；缺省与未明确行为继续Linux对照。
- [x] 设计共享接口，6.3 Astra Ultra审计；按无共享写入边界建立独立工作树。
- [x] 实现仅TCP限制、路由/DNS配置与运行链路，兼容现有配置和Redis故障降级。
- [x] 集成迁移转换、样例及回归；静态检查和Linux纯编译。
- [x] Linux隔离实测正常/失败/恢复/计费链路，交叉审计固定代码及原始证据。
- [x] 更新验收说明与交付，明确支持范围和剩余差异，不自动替换客户节点。

主任务独占公共配置、Cargo、计划、集成、CI与远端。初期三个子任务仅只读探索：TCP计数、路由/DNS资料、6.3设计审计。未分配实现范围前禁止并行写入。

- run=20270102-175514：tcp_limits仅users/distributed及Redis测试，已集成45df633；route_geo仅Geo与routing模块及测试，已集成f1576ebe/4f662a0d；dns仅DNS模块和测试，已集成36e7427/1c24459；各独立分支/工作树。后续tcp_runtime仅新运行时测试、network_migration仅两迁移脚本/schema/迁移说明及测试，6.3主仓只读审计，root统一接线和Linux执行。
- 基础接线e380810通过全目标Clippy；独立TCP Redis域按DB默认shared，关闭无远端TCP登记；路由/DNS/Geo同代替换，DNS之后重验用户和私网策略。审计指出远程更新饿死/阻塞panel，已移到独立网络更新future；HTTP仅200、禁降级、禁Referer，编译移到blocking线程。
- Linux固定soga对照确认node_id首匹配与protocolAND、命中DNS组失败不回退default、缓存1分钟到65秒重新查询。0至少2秒仍缓存，正在605秒对照；首版测试客户端复用目录触发stale_post_up_marker，已改新目录并保留失败证据。组内上游当前soga并发与文档顺序存在差异，未以此声称精确一致。
- 已集成TCP、Geo/DNS资源同代重载、迁移资源冻结及严格路由检查。首个固定bbe0ec7 Linux包265默认、26 Redis/TCP和1个真实Redis恢复用例通过；原4服务6文件保持。该包不含后续DNS及迁移补修，不代替最终验收。
- 审计补修：连接总期限传入DNS；A/AAAA独立等待保留已完成答案；DoT/DoH名称与地址分离；非普通文件读取有界。6.3继续处理DNS答案归属和系统解析阻塞，独立测试任务已提交FIFO/真实daemon回归。DNS缓存0的595/605秒边界探针运行中。
- 上述DNS补修均已集成；0值实测595秒命中、605.216秒重查。最终cbe13ff编译run53287431781通过，主仓fmt/Clippy通过；默认291过1失败47忽略，失败在加密DNS测试关闭连接，定位中。26项Redis/TCP及3项独立协议互通已通过。380ac62迁移包仅内部验收，未发布。
- 收尾：16d97d2修正测试provider生命周期，Linux编译53289790837通过；正式ELF与cbe13ff的SHA完全一致，精确DNS用例1/1通过、五分支保留、无超时或终止。分批292项默认和35项附加用例有通过证据，另外12项忽略未运行。真实迁移两场景30TCP会话60回显、32份资源原字节及回滚已核，原4服务6文件不变；记录首批失败，不称新版整套重跑。最终文档注明功能、混跑及发布边界。

## 当前：在线IP上报门槛

- [x] 读取配置、计量和上报链路；官方字段为submit_alive_ip_min_traffic，缺省0，单位KB、每周期按用户流量过滤。
- [x] 固定soga3.2.0七组隔离实测确认1024、合计含等值和submit_interval周期；soo独立在线窗口，每tick清零，失败不重用资格，0保留30秒行为。
- [x] 实现配置、运行时过滤和自动迁移保留；独立worktree实现互不共享的任务，root集成并通过全目标clippy。
- [x] Linux测试：边界、周期、用户隔离、TCP/UDP、失败和计费保持；6.3与独立测试审查者完成代码及两批原始证据复核，无发布阻断。
- [x] 更新文档和验收记录、构建Linux交付；公开预发布migration-20270102.2，Linux匿名下载入口及实包19声明文件核验通过，按实际测试范围报告。

基准ae191e88633b3e78972b4a4e153245a19843b76d。主任务负责配置公共接口、daemon整合、远程及发布；初期子任务只读核语义/测试。

- run=20270102-162356，alive_migration分支codex/20270102-162356/alive_migration、工作树C:/Users/barne/.codex/worktrees/parallel/soo/20270102-162356/alive_migration：仅auto迁移脚本/schema、deploy/MIGRATE.md和对应迁移测试；alive_acceptance同run下工作树与分支，仅tests/acceptance.rs及support_acceptance_alive.rs。二者无共享写入，root独占远端，6.3只读交叉审计。

- Linux运行门槛验收通过：同包233项默认分环境通过、独立30秒用例通过，VMess/SSR正式ELF每向1535字节计费、各两次在线报告、空账本。首次宿主IPv6禁用导致一项失败，独立双栈命名空间103项库测试通过；保留失败证据。
- 迁移包2823fee前三场景通过，cold_failure触发target_restarted_during_readiness后回滚第二实例报target_executable_mismatch；第一实例已恢复，测试清理完成，原4服务6文件未变。未发布此包，先修复有界身份取样与回滚竞态，再验收。
- 补修run=20270102-170648，基线2823feee43e84f8b40aa43968d7f43632ddf96dd。alive_rollback工作树C:/Users/barne/.codex/worktrees/parallel/soo/20270102-170648/alive_rollback，分支codex/20270102-170648/alive_rollback，仅deploy/soo-migrate.py；alive_rollback_tests同run下独立工作树与分支，仅新tests/deploy/test_migration_rollback.py。主任务维护接口与集成，测试实现可独立编写但运行须等待核心集成。子任务仅静态验证，root独占Linux功能验收和发布；6.3只读审计。
- 最终cf60468包四组真实systemd场景218.43秒全部通过，21CLI、22TCP会话/44回显、4事务8账本身份保持，cold_failure两源恢复；原4/6不变。25组回滚helper、364项配置转换与环境helper均在Linux通过。最终373文件私有证据已归档并通过两路只读复核。四个本轮工作树均已集成且干净，非强制清理完成；保留分支及其他未集成实验工作树。

## 当前：完成现场一键迁移

- [x] 读取实际36键脱敏值：两个VMess、BT=true、在线IP门槛30、默认DNS为空、ipv4_first、缓存10分钟、PROXY可选与Redis IP开启；许可证非空但不复制到soo。实际程序已私有复制并核完整SHA，未上传Git。
- [x] 同构建帮助与版本、9组合成AEAD回显、非root无网隔离根目录帮助探测通过；不将其当作完整默认迁移验收。
- [x] 迁移兼容代码已集成7d559b0：依赖排序、默认辅助文件快照、旧字段语义、集中字段诊断。Linux端到端待验。
- [x] 范围调整：用户明确允许延期BT禁止和在线IP上报门槛；取消独立BT模块任务，迁移报告固定字段披露两项差异，原配置保持。
- [x] 默认运行差异通过runtime_changes单独披露；客户两份实际配置只读转换通过，PROXY及5个Redis/连接字段逐值保留，原进程不变。没有执行客户切换。
- [x] 新鲜Linux两批验证：12场景、47CLI、60TCP会话/120回显、8事务/16保留账本；原4服务6文件未变。6.3与测试作者完成原始归档复核；未新增最终账户扣费或性能结论。
- [x] 发布migration-20270102.1固定新包与一键命令，保留旧版本和回滚入口；标签02d94f4、三个附件摘要和Linux匿名下载核验通过。

并行基准bcc42f3af454243620a6960dfdc6f995ae3c505e；run=20270102-002247。主任务独占公共接口、配置接入、远程、集成、发布。bt_classifier已取消且没有文件或提交；migration_compat仅deploy两迁移py与对应schema；migration_tests仅tests/deploy。实现子任务不得互改、不push、不清理工作树；新增依赖/接口先交主任务。

## 当前：现场文件可信检查拒绝

- [x] 用户输出确认下载校验通过，控制器已结束，transaction与plan_sha256均null；未有切换证据。
- [x] 代码核对：core.file_record对普通文件、uid=0、禁止组/其他写和nlink=1合并报file_untrusted；auto.read_file还将大小上限归入同一错误。
- [x] 用户提供报错机器SSH后，经本机代理实读：两份源unit为root:root、0777、普通单链接且无扩展ACL；父目录、共享程序和两配置的权限正常。
- [x] 私有备份后仅移除两份unit的0022写位，变为0755。逐项核对内容SHA、inode、属主、mtime；进程身份、systemd属性和监听均保持，未重启或daemon-reload。6.3只读交叉复核通过。
- [x] 独立再次读取确认全部源文件信任检查通过；source_snapshot实际报source_dependencies_unsupported；逐实例独立调用原strip_legacy_fields实报forbidden_bit_torrent_unsupported；启动参数只有-c，自动转换另有隐式辅助文件缺口。旧失败收据保持原样，无交易或切换。
- [x] 客户同构建2.14.0默认路径的两组迁移验收通过，独立绑定源二进制摘要；原soga继续运行。3.2.0默认路径缺口保留，不扩大兼容性声明。

## 当前：现场环境变量兼容拒绝

- [x] 核对公开版本、错误触发条件与切换时序；下载校验成功不代表迁移成功。
- [x] 准备只读诊断命令：枚举实际可执行名soga，仅读取进程环境并输出变量名，不输出值/命令行/配置。
- [x] 获取现场变量名；官方systemd文档确认两项属于内存压力监测元数据。
- [x] 复核实际应用配置与启动语义；按用户最新要求取消脆弱的机器变量白名单，不以只追加两个名字交付。22 项固定 soga 配置探测、systemd 强类型接口与 not-found 单元属性已核验。
- [x] 实现兼容修复和独立回归；Linux隔离验证、三路证据复核、新版本公开发布，匿名下载安装入口及19个声明文件核验通过。
- [x] 核心6b1e46a与测试897bdf0固定审查，集成6b1edfe/382183a。实际包源b9f42c1，旧产品9c959逐字节保持；Linux十组首次174.807626218秒通过，32CLI、46会话/92回显、4事务/8账本、11控制器/28临时业务单元，原4/6未变，无残留。原始归档4d364d64保留私有。
- [x] 6.3与迁移作者完成只读交叉审查，形成docs/MIGRATION_COMPATIBILITY_PLAN.md，区分机器差异与实际功能缺口。
- [x] 通过本机实际系统代理HTTP CONNECT恢复SSH，沿用known_hosts严格校验；测试机原4服务/6文件身份一致。两协议各8项环境配置探测完成；另6项空值/空白探测完成。未修改原节点。
- environment_compat：base4f0cb27727b2f0d9e41f5256844cf73db0a1e5de；branch codex/20270101-230711/environment_compat；worktree C:/Users/barne/.codex/worktrees/parallel/soo/20270101-230711/environment_compat；仅deploy/soo-migrate.py、soo-migrate-auto.py及两schema。作者本机AST/diff，root Linux验收。
- environment_tests：同base；branch codex/20270101-230711/environment_tests；同run目录的environment_tests工作树；仅tests/deploy迁移测试和说明。独立实现环境覆盖、元数据、有效功能拒绝和恢复测试；运行依赖主任务集成。两工作树均附加当前聊天，root独占远端和集成；6.3只读交叉审计。

## 当前：一键迁移发布

- [x] 读取既有CLI、配置语义、GitHub权限及四Skill。基准b227cd7；仓库私有且无Release。
- [x] 用户明确要求公开；gh repo edit成功，随后读取visibility=PUBLIC。公开下载不需要GitHub登录。
- [x] 自动迁移入口：b1e9bd5集成34a71f3，可信包校验、源配置转换、备份、受systemd托管执行、终态及冻结回滚命令；独立6.3固定审查通过。
- [x] 独立测试：8f9192c集成a4857b2。Linux六组首次全部通过98.702秒；22CLI、28TCP/56回显、三交易六账本、18临时单元和7控制单元清理，原4/6未变。八项解包检查通过。
- [x] 6.3、root及独立验收作者逐条核验原始证据；发布公开migration-20270101.1，Linux匿名下载安装入口和包，19个声明文件逐项SHA一致，原4/6未变。交付命令在Release正文，预发布标记保留。

- {"task": "migration_auto", "path": "C:\\Users\\barne\\.codex\\worktrees\\parallel\\soo\\20270101-180742\\migration_auto", "branch": "codex/20270101-180742/migration_auto", "base": "b227cd7534c5431b16757268b3ccf37a65604cf2"}
- {"task": "migration_auto_tests", "path": "C:\\Users\\barne\\.codex\\worktrees\\parallel\\soo\\20270101-180742\\migration_auto_tests", "branch": "codex/20270101-180742/migration_auto_tests", "base": "b227cd7534c5431b16757268b3ccf37a65604cf2"}

## 当前：soo迁移脚本

- [x] 读取部署模板、CLI、平铺配置契约、现有迁移证据及四项Skill；main起点3d39082，工作区干净。
- [x] 明确单/多实例发现和输入合同；审查stop/start、环境/相对路径、账本及回滚边界。inspect/prepare/apply/rollback固定CLI，显式审阅配置映射，统一soo命名；不扩大源监听范围或改变vless协议，状态写前落盘，异常逆序恢复。
- soo_migration：base3d39082f777e65f06993017cd681e30dadc69042，branch codex/20270101-021951/soo_migration，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20270101-021951/soo_migration。profiling_build仅写deploy/soo-migrate.py及soo-migrate.schema.md，本机仅AST/静态；root负责文档、测试、远端和集成。无产品改动，实施后6.3只读审计。
- soo_migration_tests：同base，branch codex/20270101-021951/soo_migration_tests，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20270101-021951/soo_migration_tests。vmess_cutover_audit仅写tests/deploy/migrate_acceptance.py及专属说明；真实soga/soo、双面板、Mihomo本地TCP回显，成功/拒绝/漂移/故障/中断/回滚黑箱验收。主任务独占Linux并核对原4服务6文件；本机只静态。
- [x] 实现迁移脚本、示例和说明，6.3固定版本独立审计；不以字符串替换伪造功能兼容。ae92d52修复systemd启动记录误判，Linux13项解析/身份边界检查已通过，等待五组全流程。
- [x] Linux隔离环境五组全流程及13项解析/身份检查通过；原4服务6文件不变。24连接（新soo5、旧soga19）、48次回显；八份账本身份保持、部分回滚重试不重复启动。原始归档两路独立核验通过，详见docs/SOO_MIGRATION_ACCEPTANCE.md。
- [x] 完成交付文档、版本清单和D盘打包流程；固定实测脚本与Linux产品字节，最终文档经6.3复审。交付产物与校验回执位于D:/Codex-builds/soo/20270101-021951/delivery，源码提交同步origin/main；未覆盖环境在验收记录列明。

## 已完成：TCP与LTO交付结论

本轮已按顺序完成TCP和Thin→Fat LTO各10阶段、48性能窗及交叉审计，两项均有退步，不合入。SSR发送端同帧重复初始化只读核查完成，没有混入产品改动。主仓保留入站TCP_NODELAY=true、Thin LTO及原成功flush后计费/认证语义；正常产品仍为9c959。完整结果见docs/PERFORMANCE_TCP_NODELAY.md、docs/PERFORMANCE_FAT_LTO.md和docs/SSR_SEND_INITIALIZATION_REVIEW.md。本轮未重新测soga，未达到全面领先目标；后续初始化优化须另作独立实现和Linux对照，不能根据静态核查宣称收益。

## 当前：TCP与Fat LTO独立验收

- [x] nagle2复用cc9347b完成独立10阶段、48窗AB/BA/AB，无业务重试。归档703成员、三路复核与13 unit/4服务6文件/进程现场通过。吞吐及SSR新建尾延迟回退，不合入；见docs/PERFORMANCE_TCP_NODELAY.md。
- [x] build_resources：base19fddb3ce2781225be90b91111bd21efe4741dfe，branch codex/20270101-003908/build_resources，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20270101-003908/build_resources。仅tests/performance_ab/build_test_bundle.py及新增build_resources.md，记录分阶段编译资源，保留纯编译及完整失败语义。vmess_cutover_audit实现，root/6.3/独立审查后集成a575f45。
- [x] 根任务独立Fat worktree，Thin a0d31f9、Fat908531e仅Cargo.toml thin→fat。纯编译53002415034/53002504263两包各243成员/216源码/18ELF逐项核验；同工具链、命令和并发元信息，正常release与test_product隔离。新Thin仍为9c959，Fat983b288f。两个CI runner单次资源仅作描述。
- [x] SSR初始化只读核查：同帧同key两次初始化属实，成熟库支持未update初态Clone；现采样初始化9/582 inclusive、1 exclusive，不宣称主要瓶颈。本轮不叠加SSR产品改动。
- [x] 两因素分别Linux完整功能、互通、UDP、限速及48窗；Fat223默认/35忽略、两互通各1、UDP12/3、限速4完成。48窗/24对/416比较三路复算，23/24定速窗、11/12对合格；VMess下载CPU+2.94%、SSR下载定速新建service合池p95+37.37%，不合入。未扩展容量/正式soga验收。
- [x] 原始归档和报告/CSV完成，Fat707成员19661836B、SHA2c23f0724cf840fb7d31223dc7f92bc9f3049a091578f0d0b400122cdc7f02fd。13临时unit退出，最终6根无匹配残留进程，原4服务6文件不变。保留两实验分支和工作树；文档及测量工具同步GitHub，产品因素不集成。

## 当前：参考实现后的优化验证

- [x] 核对1812e7ea3fb1ee09eed61cf52d1b3ef1a17f0411干净基线、原失败证据及精确接口，读取四项Skill和项目要求。
- [x] ssr_receive_frame：仅src/ssr/stream.rs及内部测试，复用通过头部MAC和长度校验后的frame容量。base1812e7e，branch codex/20261231-222844/ssr_receive_frame，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-222844/ssr_receive_frame；作者profiling_build。独立target D:/Codex-builds/soo/20261231-222844/ssr_receive_frame，fmt、all-target Clippy、测试--no-run，本机不运行。af2bf704完成Linux11阶段和三路复算，不合入，独立分支保留。
- [x] performance_peer_readiness：仅tests/performance_ab/run.py、auxiliary.py、新增test_mihomo_readiness.py及专属说明。修复两处仅等待TCP监听的前置条件，保留等待预算、业务负载和错误，不重试业务。base1812e7e，branch codex/20261231-222844/performance_peer_readiness，作者vmess_cutover_audit；8d4d5e5经审查集成5f3fb7a，6项helper在Linux通过。新工具保存在独立ssrrecv-tools目录，原失败及工具不覆盖。
- [x] 6.3 Astra Ultra独立设计/固定提交审查；主任务独占Cargo、计划、集成、CI及测试机。两实现任务无共享写入，不得推送、合并、清理或操作远端。
- [x] 新增shoes参考：固定25ad9812d48e6dc100a887c9813ae7b6e839f90e，三路只读核对VMess、copy/splice、测试、计量、依赖及许可，形成docs/SHOES_REFERENCE.md；未执行或复制外部代码。
- [x] relay_backpressure_tests：base5f3fb7a，branch codex/20261231-230500/relay_backpressure_tests，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-230500/relay_backpressure_tests。仅src/server_tests.rs、tests/server.rs，沿soo现有helper独立实现下载Pending flush成功/失败计量屏障、TLS半关闭后活跃反向慢响应跨idle窗；不复制外部源码、不改产品。vmess_cutover_audit实现，6.3静态复审，d2c9440集成555c466；纯编译CI52987475071后在Linux运行16目标223通过/35忽略，两新测试实际ok，两路归档核验通过。
- [x] 在Linux验证工具变更和旧基线连接；原数据不覆盖。SSR因素225默认、2互通、正常VMess12包/SSR3包UDP、4组限速、48窗及12次0/64/256/0容量转换完成。
- [x] 三路复算：48窗24配对、8/12同速配对合格，SSR上传吞吐−0.26%、下载+1.87%，64连接p95及连接增长RSS有代价，拒绝合入；原4服务6文件和全部进程清理核验通过。未运行新的soga对照。
- 计划首次补丁因现文件标题后没有空行匹配失败，无内容写入；读取原文后按标题精确更新。

## 上轮状态
SSR就绪修复5c3f15a已完成静态审查、Linux纯编译及1+16独立实测，175成员证据两路核验通过；保留旧EOF/RST/UDP失败边界。入站TCP单因素cc9347b的Linux前四阶段通过，第5限速阶段在ssr-1-before（旧基线）无限制伴随连接首探针EOF、target_live_count:1:expected:2，控制器停止；SSR改动版和48窗尚未执行。236成员失败归档及原4/6、完整进程清理已核，下一步定位普通测量器启动/连接链路，不能直接归因为就绪竞态。用户新提供shadowsocks-rust，已固定5ba1f03a源码完成只读交叉审查，见docs/SHADOWSOCKS_RUST_REFERENCE.md；SSR接收帧复用、Thin→Fat已核静态适用性，尚未实施，不叠加于当前因素。当前五项结构因素均否决，主仓产品src及依赖继续保持11dbab5，最终高于soga目标尚未达成。

SSR静态组合、VMess单流、下载读取、SSR拥有缓冲及VMess直接输出均不合入。SSR拥有缓冲首跑的VMess UDP首包超时、VMess直接输出首跑的SSR early EOF均未定位原因，后续通过不覆盖旧失败。相同5865e46构建的append2九阶段完成，VMess下载吞吐中位−1.25%、上传同速CPU+5.00%，两路复算结论一致。Redis完整周期0d2c197已通过Linux四协议120阶段验收；SSR诊断f956454第16次失败并保留现场。就绪修复17阶段独立Linux验证通过，不将测试前置条件缺口直接认定为旧故障根因。保留三帧积压、取消及成功flush后计量，不把复制采样占比当作预期收益。

## 当前：吞吐领先、CPU允许持平的代码优化
- [x] 从现有文件核验并更新现行目标；主仓起点182e46b，原实验分支和历史证据保留。
- [x] 依据精确代码定义两项独立重构范围，独立worktree实现，6.3 Astra Ultra交叉审查；4724bd27与dbfce0f2均通过静态检查和测试编译。
- [ ] 静态检查/纯编译后在Linux执行完整正确性、互通、计量及各因素三轮对照；有保留价值的版本再与soga同场验收。
- [ ] 完整复算并记录吞吐/同速CPU/尾延迟/RSS，保留基线，核验原服务和隔离进程，交付并同步GitHub。
- 读取时发现src/vmess/codec.rs不存在；已列出目录确认实现位于src/vmess/stream.rs，未依据不存在路径推断或改动。
- vmess_single_stream：6.3 Astra Ultra；base4d94f93f233bb25b32b155895ee0cb00050744a5，branch codex/20261231-171817/vmess_single_stream，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-171817/vmess_single_stream。仅src/vmess/stream.rs、mod.rs、tests.rs、tests/vmess_codec.rs；TCP单raw借用读写状态，UDP保留split，禁止改crypto及公共Channel/server。fmt、all-target Clippy、lib和vmess_codec --no-run，无前置依赖。
- ssr_static_stack：同base，branch codex/20261231-171817/ssr_static_stack，worktree同运行目录下ssr_static_stack。仅src/ssr/stream.rs、tls.rs、mod.rs、tests/ssr_codec.rs；内部泛型静态组合，保留原三Pending、预读、分块、协议及计量。fmt、all-target Clippy、lib和ssr_codec --no-run，无前置依赖。
- 两任务均仅提交[skip ci]，不合并/推送/清理，编译输出各用D:/Codex-builds/soo/20261231-171817/<task>。主任务独占共享文件、Linux、计划、CI和集成，第三任务只读审查。两个因素先分别对照11db基线，再决定是否合并及与soga最终验收。
- handshake_memory：base7d3e5f7，branch codex/20261231-171817/handshake_memory，worktree同运行目录下同名；仅新增tests/performance_ab/handshake_memory.py及.md。实现首读在途与真实SOCKS突发两类RSS测量，准确区分内层未观测边界；收益支持保留后才由主任务在Linux运行。子任务仅静态检查及提交，不操作远程。

- download_read_batch：base4d94f93，branch codex/20261231-171817/download_read_batch，worktree同运行目录下同名。仅src/server.rs和src/server_tests.rs；仅完全不限速TCP下载扩大单次读上限至4×16200，再按16200逐块沿原write_counted确认。依据11db负载端碎读/空读证据独立测量，不叠加结构因素，保留额外48600字节/下载连接代价；主任务维护其独立48窗计划、Linux和集成。
- 下载实际工作集工具沿handshake_memory工作树新增download_memory.py及.md，提交1cc43a8；0/64/256/0实际大回显后小回显，独立只读审查中。内存工具运行仍由主任务串行安排。
- final_comparison：6.3 Astra Ultra，base9d97228，branch codex/20261231-171817/final_comparison，worktree同运行目录下同名。仅新增tests/performance_ab/final_analyze.py及专属说明/测试；为真实soga/soo正式全量对照补离线复算，不伪装为两个soo，不改共享测量器。本地仅静态及既有证据离线复算，测试运行交主任务Linux。与内存工具无共享写入。
- ssr_owned_frames：baseffd0ad1，branch codex/20261231-171817/ssr_owned_frames，worktree同运行目录下同名；仅SSR内部mod/stream/tls及ssr_codec。三逻辑发送阶段之间转移拥有缓冲，保留16KiB预读、IV/序号、ACK/control_flush、部分写及WriteZero恢复。设计核验后使用SSR私有FrameIo对象安全接口，保留动态边界，不叠加已回退的静态组合；缓冲池和虚调用变化仍需完整实测。profiling_build实现，6.3 Astra Ultra设计及代码审查，主任务独占公共计量集成测试与Linux。
- ssr_runtime_udp：同base，branch codex/20261231-171817/ssr_runtime_udp，worktree同运行目录下同名；仅新增tests/performance_ab/ssr_udp_check.py及.md，正常release与独立Mihomo原生UDP、真实上报及进程清理验证，精确参数从现有代码提取；主任务串行执行。不得依赖测试机不存在的rustc/git，不改变现有runner。
- SSR拥有缓冲版本09b48d5与补强回归5795942均完成静态终审。后者经主任务明确扩展范围，仅改server_tests及SSR的cfg(test)辅助构造，验证真实writer→write_counted的两个flush失败点；产品实现不变。分别纯编译并保留各自构建身份，Linux只运行最终5795942测试包，不将两次release字节一致性预先当作事实。
- 主仓已集成正式对照复算器、两个内存测量工具及正常release SSR UDP工具；前者6项合成证据测试已在Linux通过，其余等待正式测量空窗。Redis恢复用例已核实：共享server恢复测试使用Trojan TLS，不能扩大称为VMess/SSR真实Redis恢复。
- runtime_redis_recovery：basebce91a6，branch codex/20261231-183453/runtime_redis_recovery，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-183453/runtime_redis_recovery；仅tests/runtime_mihomo.rs、tests/support_runtime/mod.rs及新增tests/support_runtime/redis_recovery.rs，补独立Mihomo四协议已有/新连接跨Redis故障与真实恢复、精确上报、不重连验收。复用只读support_server/redis_transport.rs，不改产品、依赖和其他测量器；fmt、针对runtime_mihomo的Clippy和--no-run，运行全部交主任务Linux。无其他实现依赖。
- vmess_output_append：base1ef4875de67faff030f278f7f616f239174126ef，branch codex/20261231-190048/vmess_output_append，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-190048/vmess_output_append；仅src/vmess/stream.rs、src/vmess/tests.rs、tests/vmess_codec.rs。使用锁定aws-lc-rs 1.20.0既有seal_out_of_place_append接口减少加密前整帧复制，不改算法、nonce、AAD、序号、长度、随机padding或flush计量。基于已读取源码和11db复制包含样本10/469的线索，不将其当主因或预期收益。无实现依赖，主任务测量现有下载/SSR因素期间仅本地静态和编译；D:/Codex-builds/soo/20261231-190048/vmess_output_append独立输出。运行必须排在现有因素之后，沿用相同48窗和完整保留口径，禁止叠加未验收因素。
- ssr_interop_diagnostics：base5865e469，branch codex/20261231-203628/ssr_interop_diagnostics，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-203628/ssr_interop_diagnostics；仅tests/ssr_mihomo.rs，补首轮early EOF的阶段/字节/原始错误/Mihomo日志与后台监督，不改协议、随机性、负载或超时，不加重试。f956454通过root和6.3审查，主仓集成1a7c89f，纯编译CI52967074949；独立16次新进程诊断遇首错即停，运行仅Linux且排在append2性能后，结果不作性能值。
- Redis完整周期补强0d2c197已主仓集成1fb6fed，纯编译CI52965773754成功，正常ELF仍与11db基线一致；新独立运行baseline-redis-recovery-3，原两轮证据保留。主仓两次集成后的fmt、全目标Clippy、相应测试--no-run通过，未执行本机运行测试。
- ssr_peer_readiness：base534473b76d5da92214ac176b47d1e34d76956e39，branch codex/20261231-213351/ssr_peer_readiness，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-213351/ssr_peer_readiness；仅tests/ssr_mihomo.rs。固定Mihomo源已确认监听先于Running，使用post-up进程专属标志修复测试前置条件，不修改产品、客户端或业务重试。原10秒/40ms及负载不变，Linux才运行；作者profiling_build，6.3审查，主任务独占CI/远程/集成。不得据源码分支直接认定第16RST及首次EOF根因。

- inbound_nagle：base4e5532192cf1d85a6fae39c3a1b2a4b3c8038861，branch codex/20261231-214700/inbound_nagle，worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-214700/inbound_nagle。仅src/server.rs接入connection的TCP_NODELAY从true改false；目标socket不改，不改帧、flush、计量、限速或配置。11db普通IO下载的Mihomo读空及细粒度交付为线索，不认定根因、不知道soga选项；必须独立正确性、互通、正常release UDP、限速及相同48窗验收，握手/小包p95/半关闭不退步。profiling_build仅实现编译提交，6.3静态审查，主任务远程测量。D:/Codex-builds/soo/20261231-214700/inbound_nagle独立target；不直接合入main。

## 当前：新目标首轮代码优化
- [x] 读取项目要求、现行目标及最近采样/独立因素结论；起点4828d278deb34c9fd4803cd1a0c37adb906e4fed，工作区干净。
- [x] 依据源码和证据选择可独立验证因素，固定验收口径并实现；实现任务使用独立worktree，主任务独占公共接口、依赖和远程。
- [x] 静态检查与纯编译，在授权Linux机器运行正确性/互通/计量回归及相邻版本AB/BA/AB对照；每因素48窗完成。runtime默认220项、timer222项，各另2互通、12包release UDP、4组限速守卫通过。
- [x] 6.3 Astra Ultra及另一独立审查者完成代码/原始数据交叉审计，两因素均不集成；完整逐对及两种p95口径已记录，本轮未新测soga。
- [x] 本轮20测试unit及关联进程退出，原4服务/6文件未变；代码实验分支与报告已同步GitHub。两个worktree均干净但补丁未集成，按要求保留。40项证据包逐项校验通过，报告源提交b581b25；未发布产品升级包。
- runtime_events：6.3 Astra Ultra，独立worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-153927/runtime_events，branch codex/20261231-153927/runtime_events，base4828d27；仅src/main.rs，Tokio显式builder保持默认配置仅event_interval=8。fmt、bin Clippy与--no-run，本机不运行；无前置依赖。
- rate_fast_path：独立worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-153927/rate_fast_path，branch codex/20261231-153927/rate_fast_path，同base；仅src/server.rs、src/server_tests.rs。实际选择惰性心跳interval，保留wait_rate的select合作预算和所有本机/共享等待；不实施绕过等待的直接返回。fmt、all-target Clippy与lib --no-run；无前置依赖。
- C盘余量约1GiB，两任务编译分别使用D:/Codex-builds/soo/20261231-153927下各自同名目录，禁止共享生成物。主任务维护测量端点及计划/远程，子任务只提交[skip ci]，不推送/合并/清理。

## 当前：全面优于soga与Rust重构授权
- [x] 用户明确取消吞吐两倍及同速CPU减半要求，允许全部自有代码使用Rust重构。
- [x] 更新当前目标文档、AGENTS、优化方案和README，旧目标标明历史用途，历史实测报告保持原始数据。
- [x] 核验四向判据、现有差距、37个相对链接和历史数据保留；6.3 Astra Ultra独立审查通过，以[skip ci]提交同步GitHub。本次不启动重构或重新压测。
- [x] 首轮依据11dbab5证据实施两项独立优化因素、Linux正确性回归与6.3 Astra Ultra交叉审计；性能权衡不满足保留口径，两因素均未集成。
- [ ] 后续对最终Linux版本与soga完成同场至少三轮交替验收，吞吐、同速CPU、RSS、p95和稳定性逐向判定。

## 进行中：最终源码下载定位、容量回收及SSR尾延迟
- [x] 纯编译诊断构建、现场快照与11dbab5新采样：16 CPU与8 IO窗均有效零丢样，6.3 Astra独立复核；调度排队等待因内核未启用统计而不可用。
- [x] VMess容量回收独立因素，0/64/256/0连接、大帧转小流量、持续大帧CPU与小包p95三轮对照；内存及定速下载新连接尾延迟未通过预设门槛，8951bac撤回本轮实验，两路独立复算一致。
- [x] 下载证据不足以确认可改主因，保留写入/flush/计量；完成SSR直接读取7cbca64→11dbab5的满载和定速CPU/尾延迟单因素及6.3 Astra Ultra独立复算。上传同速2/3、下载3/3；合池满载上传p95+7.28%，未声称完整验收通过。
- [x] 最终证据、原节点保护核验、进程及Git工作树清理、证据包交付；不提前宣称两倍性能。三个分支保留；最后一个实验目录已空，删除被自动审批策略拦截，保留空目录。
- 基准9f2257da2ec5974a02298b534e7a443c93d26910，src/Cargo等同11dbab5，主仓开始干净。
- vmess_capacity：6.3 Astra Ultra；branch codex/20261231-141046/vmess_capacity；worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-141046/vmess_capacity。仅src/vmess/stream.rs、src/vmess/tests.rs、tests/vmess_codec.rs；无前置依赖。静态fmt/Clippy/--no-run，远端执行由主任务负责。
- profile_measurement：branch codex/20261231-141046/profile_measurement；worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-141046/profile_measurement。仅新增tests/performance_ab/profile_driver.py、profile_collect.py、profile_parse.py及专属解析fixture/test，README.md；不改产品/run.py/auxiliary.py。等待现场tracepoint格式，Python AST检查，远端解析与采样验证由主任务负责。
- 主任务独占workflow、计划、共享接口、远端与集成；两个实现子任务只提交，不合并/推送/清理。

## 进行中：Rust缓冲复用单因素试验
- 主仓基线3eab906d06c006b5f1a5bb1fcc47d76032b8e901，开始时干净；主任务独占计划、共享接口、依赖和远程操作。
- vmess_receive_buffer：6.3 Astra Ultra实现；worktree `C:/Users/barne/.codex/worktrees/parallel/soo/20261231-041323/vmess_receive_buffer`，分支`codex/20261231-041323/vmess_receive_buffer`；仅src/vmess/stream.rs、src/vmess/tests.rs、tests/vmess_codec.rs。验证fmt、库内vmess测试、vmess_codec及相关Clippy。无其他实现前置依赖。
- ssr_send_buffers：worktree `C:/Users/barne/.codex/worktrees/parallel/soo/20261231-041323/ssr_send_buffers`，分支`codex/20261231-041323/ssr_send_buffers`；仅src/ssr/stream.rs、src/ssr/tls.rs、tests/ssr_codec.rs。验证fmt、库内ssr测试、ssr_codec及相关Clippy。无其他实现前置依赖。
- 两个worktree已附加当前聊天；子任务仅实现、测试、提交，禁止远程/推送/合并/清理。是否保留由主任务依据功能验证和相邻性能实测决定。
- linux_test_bundle：worktree `C:/Users/barne/.codex/worktrees/parallel/soo/20261231-041323/linux_test_bundle`，分支`codex/20261231-041323/linux_test_bundle`；仅新增.github/workflows/linux-test-bundle.yml、tests/performance_ab/build_test_bundle.py、tests/performance_ab/run_test_bundle.py及既有tests/performance_ab/README.md。编译Linux测试ELF和release并打包，运行测试全部交主任务在测试机执行。无产品改动，不共享前两任务写入。
- 用户新约束生效后，两个实现任务均在本机依赖编译阶段停止基线命令，尚未执行功能用例；后续本机仅fmt/Clippy/--no-run。

## 历史：相对soga的2倍目标（已由当前目标替代）
以下记录当时的要求与进度；两倍吞吐及CPU减半门槛已取消，未完成的优化和验收转入上方当前目标。
- [x] 从最终满载CSV逐方向计算2倍门槛和当前差距；6.3 Astra Ultra独立复算通过。
- [x] 写入项目要求、测量边界、性能口径建议及分阶段实施顺序；保留此前验收结果。
- [x] 用户确认同速CPU消耗减半、吞吐必须提升，并允许Rust重构；原吞吐2倍目标继续保留。
- [x] 用户确定使用现有测试机完成全部运行测试，资源隔离不再作为本轮前置；记录单核测量边界。
- 历史待办：重测soga与soo基线，分别采集最终源码的CPU、分配/复制、系统调用和调度证据；后续按当前目标继续。
- 历史待办：按热点实施独立因素修改，完成正确性回归和6.3 Astra Ultra交叉审计；后续按当前目标继续。
- 历史待办：VMess/SSR上传、下载分别完成至少三轮交替测试，交付Linux包及完整证据；两倍判定不再执行。

## 新增：Rust实现核验与性能优化方案
- [x] 核对Cargo、产品入口、协议来源、Redis脚本和测试工具，独立只读复核语言及外置核心边界。
- [x] 输出按已测差距排序的方案、计量与授权约束、分阶段验收标准；独立只读复核通过。用户已推进至实际排查及优化阶段。
- 首次搜索包含不存在的build.rs及PowerShell未展开的NOTICE通配符，已改为rg --files获取真实路径；没有据此推断文件内容。

## 新增：实际瓶颈定位与优化验收
- profiling_build：独立worktree `C:/Users/barne/.codex/worktrees/parallel/soo/20261231-003753/profiling_build`，分支`codex/20261231-003753/profiling_build`，基线203d83a；仅新增手动诊断构建workflow，不改Cargo/产品源码/计划，检查YAML及action固定版本后提交。主任务负责现场、测试工具、集成与调度，所有实施依赖热点证据。
- [x] 核验采样工具和现场，独立隔离进程获取调用栈、调度/锁/复制证据，确认瓶颈。
- 诊断构建35a8f5d的CI #52794405401完成，src/Cargo与203d83a基线一致；仅附带符号和帧指针，不用作正式性能结果。perf及依赖仅下载解包到隔离目录；控制协议ACK与stop已实测。
- 3秒VMess预采样四份报告成功且无丢样；下载Mihomo读调用/GiB约2倍、切换/GiB约3.7倍，上传目标读调用/GiB约2.7倍。不能将/proc读尝试均值等同成功socket读取长度；正在完成20秒CPU与3秒sys_exit采样。
- 两名独立只读审查确认：VMess/SSR上传每次交付单帧；16KiB下行满读分别拆成8192×2及8100×2+184；每次write后flush计量不能删除。后续按独立因素对比合法帧粒度、有限预读和立即就绪读取合并；不改变密码、认证及计量边界。
- 20秒CPU/3秒IO采样完成。VMess下行99.7%的soo sendto为8210字节；SSR下行66.5%为8114、33.3%为198。SSR soga上传IO丢124206样本，已排除并准备扩大采样环形缓冲重采。CPU采样器在部分soga阶段占CPU显著，不使用采样吞吐宣称速度差距。
- relay_granularity：基线35a8f5d，分支codex/20261231-010334/relay_granularity；worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-010334/relay_granularity；仅src/server.rs、src/server_tests.rs；首提交pump缓冲16200；cargo fmt及cargo test --locked --lib server::tests。后续上传合并需主任务另行放行。
- vmess_granularity：同基线，分支codex/20261231-010334/vmess_granularity；worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-010334/vmess_granularity；仅src/vmess/stream.rs、src/vmess/tests.rs；TCP_CHUNK16200和合法大帧/背压/半关闭回归；cargo fmt、cargo test --locked --lib vmess::及--test vmess_codec。两分支不共享写入，均已附加聊天，主任务串行集成并验证。
- 两首提交c4cc6b2/543be70已集成为e920aa7/700a3dc，主仓4项server及19项VMess回归通过；文档同步53b4368已推送Linux CI #52799664739。后续实验暂存独立提交：relay_granularity仅src/server.rs/src/server_tests.rs实现最多4次立即就绪上传合并；vmess_granularity新的范围仅src/vmess/mod.rs/src/ssr/tls.rs及src/vmess/tests.rs/tests/ssr_codec.rs实现16KiB有限预读。与阶段1收益分开测，不并行写共享文件。
- [x] 依据证据实施聚焦改动，计量、授权、限速及协议回归；独立审计。
- [x] 完成相邻旧/新版因素对照及最终版/soga三轮满载、三轮定速；逐指标核验，明确未达到全面领先。
- [x] 核验原四服务及六文件不变、全部测试进程退出；清理三个已集成worktree，保留分支和受限原始采样证据。归档脚本完成校验，随最终文档提交交付Linux包。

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

- 实际热点确认：下行帧粒度与SSR小尾帧、上传分离短读及交付粒度；没有证据支持先动计费锁。完成独立代码审计及本地回归；继续等待Linux release分因素短试及最终三轮正式验收。
- 源码集成：e920aa7+700a3dc尺寸对齐；19dd8e6立即就绪合并；8f045c9认证后预读；1c049c2更新预读与帧验证措辞。仅Linux发布。
- 后续额外分配/复制实验由profiling_build负责，仅src/vmess/stream.rs；先读精确AWS-LC API和方案，已授权聚焦实现，主任务保留最终审计/集成/Linux测量。公共计量、限速、密码算法和协议边界均不改。属于同一优化目标，不构建Windows发布包。

- 限速混合请求正反顺序均确认VMess首回显+约10ms。主任务fe06c8d限定不限速路径合并，97f4ea5增加真实降级共享租约回归；显式6.3 Ultra复审通过。本机212默认测试及新增共享测试、fmt、Clippy通过；Linux CI52810773271排队，未认为实测回归已闭合。

## 本轮后续单因素任务
- ssr_direct_receive：6.3 Astra Ultra，独立worktree C:/Users/barne/.codex/worktrees/parallel/soo/20261231-041323/ssr_direct_receive，base7cbca64；仅src/ssr/stream.rs的CipherStream读侧与专属单元测试。主任务待当前首批实测后审查集成。
- 本轮测试阶段全部使用现有Linux测试机，CI仅编译；三轮15秒用于旧新筛查，最终三轮30秒及同速CPU验收分表记录。

## 本轮单核测试夹具修复
- single_core_test_output：branch codex/20261231-041323/single_core_test_output，独立worktree同名，base e48edc3；仅tests/acceptance.rs、tests/support_runtime/mod.rs，提交11dbab5。主任务审查完成，待Linux全部功能验收。
- [x] 诊断区分主机IPv6禁用与单核测试输出污染；两项独立证明通过，主机不变。
- [x] 原缓冲版本218项默认测试在测试机隔离网络环境通过。
- [x] Redis无响应降级与计量、端口重载、互通及旧新筛查；本轮不把黑洞用例记为恢复Redis连通。
- [x] SSR直接接收单因素、最终正常产品三轮满载与同速、内存/限速；目标未达，报告保留代价。
- [x] SSR低速三轮补测及证据核验；上传/下载各2/3合格配对，不宣布三对验收通过。
- [x] 精确身份与证据复算、Linux实验包及证据交付、已集成worktree清理；以[skip ci]文档提交同步GitHub，避免触发CI运行测试。

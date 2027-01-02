# 核验事实

## 中文使用手册核验

- 新参数手册覆盖flat::KEYS精确72键；默认值、范围与单位经源码及6.3只读审查核对。PROXY force要求合法头部，不证明真实中转；正常transport失败保留仍有效授权，协议不匹配等明确撤权条件不等待stale期限。旧公开迁移成功回执为active/exited，cgroup路径非空不等于仍有存活进程。
- GitHub API实读最新公开迁移预发布为migration-20270102.2，标签cf60468d745e872b3ddeff37da871036be7c737c；入口SHA0586cade49b80ae161637ec0a6f07efcf1a852057e4199ed4fa241ac941c5591。其程序来自b5daa4a，不含当前独立TCP/DNS/Geo新能力；已有基础soo_routes，不能写成旧包无任何路由。
- 面板源码核对GET节点/用户、POST节点状态/traffic/aliveip，查询key/node_id；POST成功需ret数字1、data字符串ok。配置type=sspanel-uim与响应type=ss-panel-v3-mod_Uim不同。webapi_url只填HTTPS根地址，不跟随跳转或系统代理。
- 手装服务强制EnvironmentFile、权限能力集为空；旧迁移包不含手装soo.service。batches需要停服且可能将遗留sending转quarantined，不是无副作用的纯读取。公开旧包与主线源码安装流程分别说明，不执行安装命令来验证文档。

- 在线IP门槛隔离实测：固定soga3.2.0构建，submit_interval=2、submit_alive_ip_min_traffic=1，单用户单IP VMess AEAD真实TCP回显。上传/下载各499、500、501、511字节均未上报；各512、513字节上报，下一空闲周期不再上报。对应计费JSON精确等于真实载荷，证实1024字节含等值、按2秒窗；不外推所有版本或已关闭IP语义。7组进程仍存活，原4服务6文件保持，原始私有结果alive_threshold_probe2.result.json。

- 在线IP门槛新任务：原文reference/soga-config.txt第308行确认字段submit_alive_ip_min_traffic、缺省0、单位KB、一个上报周期内按用户流量过滤；没有说明1000/1024。soo当前alive_loop固定30秒，从Registry.alive读取仍有连接的已准入IP，Meter.take供独立流量报告使用，不能将IP过滤应用到计费流量。

- 客户soga同构建SHA256 54979ea748c71d8d7d80223a2bd921bfd8bb0031f77d1172c65686ec70fa2fea，在Linux测试机隔离网络运行-version输出2.14.0；-h确认默认辅助文件为/etc/soga/blockList、/etc/soga/whiteList、/etc/soga/routes.toml、/etc/soga/dns.yml。客户四文件root0644普通单链接且仅#注释/空行；routes.toml解析为空对象。此证据不外推所有soga版本的默认行为。

- 用户要求使用代理后，读取本机实际系统代理并用HTTP CONNECT建立SSH，保持原主机密钥验证。固定soga 4fd75e0d1d6771952adbc4ae6328de7362540a5f776648f323b6321c7b8e4945的16项合成面板探测证实：node_id/webapi_key精确同名环境变量覆盖文件，文件缺失仍读取环境；两项压力元数据不影响该业务请求。原4服务/6文件不变；此结果只证明这两项的配置行为，不外推全部版本。
- 公开旧文档中-h为帮助的用法不适用于当前固定soga，实际返回flag needs an argument；该探测退出2，未启动实例。后续不继续猜命令，采用已知配置与隔离面板的实测；只读二进制元数据检查未找到完整环境映射，不把没有匹配当成忽略环境的证据。

- 用户现场两个soga进程环境名一致，超出原STANDARD_ENV的仅MEMORY_PRESSURE_WATCH、MEMORY_PRESSURE_WRITE。官方systemd.exec(254)与systemd.resource-control(255)说明它们为系统内存压力监测路径和写入参数，服务可以忽略；来源 https://www.freedesktop.org/software/systemd/man/254/systemd.exec.html 和 https://www.freedesktop.org/software/systemd/man/255/systemd.resource-control.html 。用户进一步明确要求跨机器兼容，不能仅追加两个变量继续维持封闭系统环境名单。

- 公开迁移入口现场拒绝source_application_environment_unsupported：deploy/soo-migrate.py:505–507读取原进程/proc/PID/environ，对变量名集合执行names <= STANDARD_ENV。unit中的Environment等非空先触发另一类source_launch_semantics_unsupported，不应将本错误直接归因为unit配置。auto在discover_sources中失败，尚未进入转换/prepare/apply；用户输出plan_sha256=null与该阶段一致。现场实际变量名未提供，不能猜为某项系统或应用变量。

- 迁移现场systemd252：ExecStart含启动声明与执行元数据。enable/disable隐含daemon-reload可清空其他运行服务的start_time/pid记录，而/proc与InvocationID不变；单加--no-reload会导致UnitFileState缓存错误，不能直接用该选项修复。已采受控正常/no-reload对照；ae92d52完整解析八字段，保持实际/proc与InvocationID等身份检查，第六轮五组与13项边界验收通过。

- 迁移脚本前置核验：现有deploy仅手工systemd安装，无可交付安装/迁移脚本；soo check --config只检查本地配置/路由/TLS，不联系面板或创建账本。原soga配置未知/未实现字段会拒绝，不能直接改名后启动；BT、SSR设备数、在线IP流量门槛为已记录差异。
- 新需求提供脚本供用户执行，不等于授权本轮切换现有测试节点。产品已有两个soo实例，原soga保留回滚；本轮运行验证使用隔离临时实例。首次搜索范围包含旧依赖归档输出过多，后续限定deploy、docs、精确私有迁移目录。

- 2027-01-01独立Fat LTO结果不支持合入：四向满载窗口中位吞吐+0.09/+3.42/+4.78/+1.16%，但各方向均有下降配对。同速VMess下载CPU/GiB三对+1.45/+2.94/+7.04%，SSR下载新建service合池p95 4.393548→6.035346ms（+37.37%），三对均退步。23/24定速窗合格，VMess上传第三轮Fat错过22时隙且字节完整，只有2/3同速配对；其余方向3/3。
- Fat平均RSS窗口中位八组均降，但VMess满载上传最大采点增加16KiB；两种p95口径存在反向结果，已在docs/PERFORMANCE_FAT_LTO.md完整披露。707成员/48窗/5766资源点、41控制输入、37就绪记录以及功能/UDP/限速与最终现场三路核验一致。本轮只比两个soo构建，不跨批用旧soga数值判胜负，不将构建变小等同运行全面改善。

- 11db普通版诊断调用栈补核：同时含tcp_sendmsg_locked/tcp_write_xmit并排除APIC时钟中断后，soga→soo的发送路径包含样本按VMess上传/下载、SSR下载/上传为72/559→116/674、31/440→66/453、22/569→51/603、71/545→58/601；其中net_rx_action嵌套样本37→74、13→36、7→23、42→27，不能相加。tcp_write_xmit叶样本仅0→1、3→2、2→2、3→4，runqueue_wait_available均false。该结果只支持单核回环发送/收包/调度关联，不证明锁等待或具体函数自耗为主因。两端TCP_NODELAY与逐段flush后计量已按server.rs读取确认，无证据支持直接改变；若后续需要定位，可独立观测每连接TCP_INFO发送段数及线程调度，并保留无探针窗口。当前不启动新增诊断或改动这些参数。

- VMess单流实测不支持合入：满载上传吞吐−0.82%，首回显p95窗口中位+17.80%且三对均增加；下载吞吐中位+1.33%但逐对两降一升。同速下载CPU−4.25%同时伴随其他三角色成本下降，不能全部归因于移除split。601文件、48窗、24配对、416比较经两路复算一致，定速12/12对合格、业务零失败；详细结果见docs/PERFORMANCE_STATIC_STREAM_RESULTS.md。

- 当前要求已更新：四向吞吐必须高于soga，同实际吞吐CPU成本允许持平、不高于soga，必要时全部自有代码可Rust重构。现行工程口径见docs/PERFORMANCE_TARGET.md。旧测量数据、因素保留判据及交付包不改写，不因新目标而自动通过；下面的两倍及严格降低CPU要求为历史记录。

- 新重构范围：VMess TCP在mod.rs和server.rs两次通用split，锁定Tokio使用Arc<Mutex>；11db诊断U704样本140栈、D469样本179栈出现双层，属于inclusive而不是锁耗时。SSR内部RecordStream/BufReader/CipherStream/AuthStream可静态组合减少三次内部装箱；不改变复制/三层Pending/预读/协议。两项都是精确源码成本，采样尚不能证明主要瓶颈，独立实验验证后才保留。

- 11dbab5本轮新证据：24个诊断窗全部有效，CPU26,217样本、IO1,841,809完整配对；soo服务端sendto短写10/116,008。未支持频繁短写作为下载主因；排队等待统计不可用，上下文切换仅作后续定位线索。当前产品src/Cargo与11dbab5相同，未改flush成功后计量。
- VMess容量单因素三轮失败并撤回8951bac：主256连接小流量RSS仅降1.03125 KiB/连接，一轮反升；主64升高，定速下载新连接service p95+27.05%。不以RSS留存认定泄漏。实验223项默认功能和1项独立互通通过，但性能保留门槛未过，34项可选测试未执行。
- SSR7cbca64→11dbab5本轮复验：满载上传吞吐−1.15%、CPU/GiB−4.62%；各窗p95中位−9.65%，合池p95反升7.28%，两种口径不能混用。定速上传仅R1/R3合格，CPU中位−4.53%但一对持平；已建service p95一对改善一对升9.19%，合格配对平均RSS中位+15.00%。R2旧版6块错过周期而非请求失败，保留整轮并排除同速结论。下载同速3/3合格，CPU−2.48%；两倍目标未达。详见docs/PERFORMANCE_11DB_DIAGNOSIS.md。

- Rust实现边界：src/main.rs→daemon/server均为本进程Rust运行，server直接调用vmess/ssr模块，deploy/soo.service只启动soo。VMess来源为V2Fly/shoes、SSR来源为ssrlive并做Rust异步适配，不能称soga源码全量重写。Cargo含AWS-LC和bundled SQLite，Redis协调含Lua，Go/Python仅压测工具，因此不声称所有依赖100%纯Rust。
- 优化方案核验：release已经thin LTO/codegen-units=1；VMess发送有两段Vec复制，SSR有逐层缓冲复制；共享write_counted每成功flush后记账并touch，Meter是Mutex<BTreeMap>，wait_rate零本地限速仍创建等待结构。仅为源码事实，尚未profile。建议先VMess下载，再共享路径及SSR；flush计量边界、授权/限速/撤权/Redis故障语义必须保留。

- 三轮Linux A/B完成：12个同轮同方向配对全部为soo RSS更低、吞吐更低、CPU秒/GiB更高。VMess上传/下载吞吐中位数soo1801.50/1573.83、soga2162.98/2453.84Mbps；SSR为soo693.89/1090.11、soga795.04/1424.58Mbps。单核同机回环8worker加独立延迟探测，四测试进程CPU合计94.24%–98.41%，不能当作服务独占CPU或公网极限。
- 负载新连接首回显p95：VMess上传soo55.71/soga149.04ms，下载157.85/158.82；SSR上传73.42/265.86，下载250.89/217.33。空载约1ms；不能笼统称soo所有方向延迟更低。32,388块、1,200空载及2,099负载探测均0失败，只支持本短期样本。
- 服务端RSS名义250ms采样，最长实际间隔417ms，峰值仅为采样峰值；CPU百分比必须与CPU秒/GiB一起看。U先于D、60秒上报周期固定，mock每组soga1次/soo2次流量POST（含停止前处理），未记录触发时间，不能将方向差全部归于协议。独立审计核验原4服务/6文件身份不变、正式unit退出、四组合回环监听点检及归档236文件一致。

- A/B模拟面板初次soga同步实际请求/mod_mu/func/detect_rules；已从保存的FuncController::get_detect_logs和routes读取准确返回结构，空规则用ret=1/data=[]，无正式站点修改。pilot2四组合全部通过，后续正式12组已完成。四组合测试监听均点检为回环，原服务监听仍在原端口。

- Linux A/B现场：1个vCPU（AMD EPYC7642虚拟CPU），内存约1GB；两个soo正式实例active且NRestarts=0。采用独立回环端口和模拟面板，不切正式实例、不扣真实账号流量；同机客户端/目标开销与宿主steal须计入边界。

- 2026-12-30 UDP/账户/IPv6专项：独立公网Linux的SSR原生UDP 1200/8192字节IPv4与IPv6两轮均成功。Windows默认路径2000字节已在服务端完成收发而回包未到本地；4096/8192未见对应首片/echo；物理口两次8192在服务端完整处理。Mac原生IPv6大包回程在服务端出站观察点可见完整六片，Mac en0无响应分片，1200阳性对照正常、tcpdump内核丢包0，不能推断具体中间设备。
- 两次完整账户窗口上传/下载净增分别123109228/6258256、56227318/10566677字节，与逐条倍率整数入库一致。生产BIGINT字段的半字节取整由新会话合成临时表验证；第二窗SSR账本18784/18784，VMess24467/42460均对应ACK及面板明细。VMess测试仅每向16384，其余为背景流量。未手工重放上报、未改生产账户。
- 公网IPv6两协议出站TLS证书和DNS、Mac TCP入站每向65536均通过；VMess UDP-over-TCP 1200/8192通过；SSR小包通过、大包存在路径差异。测试机原先IPv6禁用，临时RA/SLAAC验收后已恢复；Mac未重启、未断网、未改系统代理，原二进制哈希不变。具体边界见docs/UDP_BILLING_IPV6_ACCEPTANCE.md。

- 2026-12-30 SSR实机追加验收：采用面板唯一is_multi_user=2承载密码，普通用户id:passwd认证并计费；不依赖VMess的uuid字段。独立scope，与VMess共享只读程序和服务账号，双socket分别验证归属；原SSR真实回滚后再切回soo。最终每向199008原始字节及独立0/0在线维持批次均匹配面板ACK，未重复计量。标准原生UDP通过；8192字节原生UDP在两实现均超时，不足以定位丢失环节。VMess本轮持续同PID/配置，当前两协议均运行soo。最终账户扣费、公网IPv6、长期容量未独立验收，功能差异保留。

- 2026-12-30 VMess实机：用户已接受已列差异并完成单实例切换，SSR未动。soo在相同公网链路完整返回8192字节UDP，旧soga两次基线只返4096字节而远端echo收发完整。最终三组实传每向224784字节与节点账本sending批次及面板ACK精确匹配；账号聚合u/d含其他增量，不能归因最终净扣费。服务器无公网IPv6；Redis仍不可用，跨节点配额处于本机降级边界。新服务长期行为和SSR迁移不在本次通过结论内。

- 2026-12-30 10:53 UTC 实时只读核验与当前源码一致：两个旧实例均启用 forbidden_bit_torrent=true、submit_alive_ip_min_traffic=30、tunnel_proxy_protocol=true；SSR 实例另启用 ssr_cid_limit=true。soo 平铺解析器拒绝未支持字段和 ssr_cid_limit=true；审阅配置 check 成功不代表上述行为已经兼容。原服务仍运行，未切换。现场路径和配置正文只留忽略目录，不写入仓库。

- 新需求“跟soga配置一个格式”：已读取授权reference/soga-config.txt，整份配置是逐行key=value；入站精确字段proxy_protocol、udp_proxy_protocol、force_proxy_protocol均默认false，TCP与SS/SSR原生UDP独立开启，force仅作用于已开启方向。soo目前TCP与SSR UDP共用ProxyProtocolConfig，仅替换mode名称会改变原有语义。6.3 Astra Ultra只读复核确认这一点。完整配置格式与仅PROXY三键的范围尚待确认；旧tunnel_proxy_protocol语义仍未确认，不能映射为udp_proxy_protocol。
- 完整平铺配置的审计边界：soga listen是IP/多个IP/all，soo监听要求主机与端口；原节点端口须依面板VMess inside_port或SSR soga_port/承载用户端口读取，不能代填固定端口。soga多节点、明文密钥、分方向分钟超时及Redis各独立开关，与soo单节点/环境凭据/单一秒级时限/协调器结构不同。BT、在线门槛、SSR设备数限制仍不能静默忽略。以上来自只读审计的授权文档与源码引用，不代表已实现完整soga.conf兼容。

- 用户要求PROXY中转来源不受必填白名单限制。省略/空trusted_cidrs在现有serde结构均为空Vec；配置必填条件已移除，TCP optional、TCP required和UDP三个入口共用source_allowed，空列表直接允许、非空保留原IPv4/IPv6规范化匹配。独立用户认证/计费未改动。

- 本地面板节点接口 `/mod_mu`，query `key` 认证；HTTP 200 不代表 `ret=1`。
- Trojan `sort=14`，`sha224uuid` 从原始 UUID 派生。原始 UUID 空值时订阅与节点接口不一致，必须拒绝，不猜密码。
- 用户 IP 个数限制字段 `node_connector`；`node_speedlimit` 单位 Mbps。限速合并为本项目明确规范：每用户、每节点上下行共享总限速。
- `forbidden_ip` 为逗号分隔 IP/CIDR；`forbidden_port` 端口段语法未由现有源码确认，首版只接受明确的单个端口列表，其余报不支持。
- `disconnect_ip` 是来源 IP 的逗号分隔列表，空值或 null 表示空列表。
- 流量为原始字节增量，倍率由面板处理。旧接口无去重且可能部分提交，不自动重试未知结果。
- 文档路由启用后首条命中；无匹配拒绝，明确关闭时直连。
- 参考协议 https://trojan-gfw.github.io/trojan/protocol 。使用标准 TLS 库，不自行实现密码原语。

## soga 测试机只读观察（已完成）
- 已连接用户授权的测试机。Debian 12 / Linux 6.1 / x86_64；两个 soga systemd 模板实例均 active/running，默认服务 inactive。没有 Docker/Podman。
- 两实例共用同一可执行文件，分别通过实际进程参数 -c/-b/-w/-r/-d 指定独立配置、黑名单、白名单、路由和 DNS 文件。进程环境未带应用配置变量。
- systemd 为 root 运行、Restart=on-failure、RestartSec=5、LimitNOFILE=999999；检查时 NRestarts 均为 0。这些仅为当前运行快照。
- 实际节点名称、地址与路径详情只保存在已忽略的 .local/soga-inspect/，未保存口令；未读取证书私钥正文。
- 实际版本 v3.2.0；两实例分别为 VMess 和 SSR，均对接 sspanel-uim/webapi。soo 当前 Trojan TLS 不能直接替代。
- 两实例均有用户同步及上报成功日志，日志 alive user 均为 0，不等同实际活跃连接数。未做实际代理请求或性能对比。
- 两实例 proxy_protocol/tunnel_proxy_protocol/redis_enable 均为 true；日志报告旧 Redis 字段转换、Redis 超时并暂停 IP 限制，未看到恢复事件。
- 两实例规则文件均为空，声明相同的按日期命名日志路径且均打开该文件；未核验实际写入行为。结束检查时 PID 不变且 NRestarts=0。
- 脱敏结果、差异和未验证项记录在 docs/SOGA_RUNTIME_REVIEW.md。

## 扩展契约核验
- 测试节点有效 API：VMess 为 sort=11、TCP、alterId=0、无 TLS；SSR 为 sort=0/mu_only=1，承载账号 is_multi_user=2，chacha20-ietf + auth_aes128_sha1 + tls1.2_ticket_auth。普通用户 passwd 是真实用户凭据，承载账号不计费。
- 本地实际面板源码目录为 src/Controllers/Mod_Mu（不是 app/Controllers），get_info 返回节点配置，users 请求更新测试节点心跳。只对这两个已授权测试节点读取契约，未发送流量。
- 6.3 Astra Ultra 设计审查通过隔离方案：Redis 独立 soo 命名空间，只在 soo 实例间共享；用户上传+下载合并限速，IP 限额来自 node_connector，连接数显式配置且 0 不限。失联拒绝新受限会话、续租失败终止对应会话，不默默降级。
- HAProxy 规范 https://www.haproxy.org/download/3.0/doc/proxy-protocol.txt 。首版 PROXY 模式为关闭或显式要求，验证真实对端可信 CIDR；不自动探测直连/中转共享入口。
- VMess 参考 MIT cfal/shoes 固定 c6516b0f6c9edda66fc969c5b1b6d1a70e16c4e8 与 V2Fly 官方协议实现；SSR 参考 Apache-2.0 ssrlive/shadowsocksr 固定 046078c9568bee891f0ac74085ee82fc08e99e3e。只移植协议封装，密码原语使用成熟库，并保留来源许可。
- Redis 驱动核验稳定版 1.8.6（Rust 1.88），使用 tokio/rustls 与脚本支持；没有采用 2.0 预发布版。
- 面板 Tools::v2Array 的 VMess 分段为地址、端口、alterId、传输、传输选项、管道分隔键值；本轮仅接受已核验的 TCP/alterId=0/空TLS选项。server、relayserver、inside_port、outside_port 的字段来源均已读取。
- 承载记录 node_Config 清空 protocol_param/obfs_param；真实 SSR 用户由用户 id 与 passwd 鉴权，承载密码只用于外层封装。新会话计费身份必须来自真实用户。

## 实际验收结论
- 正式 daemon 与独立客户端的四种配置 TCP/UDP 互通通过；每种配置的合成用户上行、下行各 75,498,714 字节与面板实际 POST 一致，停机账本空且重启不重报。该结果不改变生产旧接口非幂等和异常退出丢失内存计量的边界。
- 旧 Mihomo v1.19.34 SSR 间歇握手故障定位到客户端并发写入；本机已有 ca6e5aaabafba3bd5fe40d9bec90dd244695bbe5 修复提交构建的独立客户端 10 轮互通通过，服务端未放宽认证。
- Redis 驱动内部默认 500ms 响应期限确实覆盖外层期限；修复为同时设置驱动与协调器期限，650ms 人工延迟回归通过。
- Redis 最后会话退出不得删除尚未到期的速率状态；部分元数据缺失不得将活跃用户视为新用户。整组键全部丢失无法识别，部署需独立 Redis、noeviction 与内存监控。
- PROXY v2 DGRAM 正式 SSR 中转回包通过，3 包有效载荷各向 1242 字节，84 字节头部不计费。
- Redis 测试实例和 SSH 转发已关闭；原 soga 两实例 PID、启动时间、active 状态完全不变。

## Redis 最新可用性要求
- 旧fail-closed记录仅描述此前版本，已被用户新要求覆盖。Redis不可用不拒绝本机合法新会话、不关闭已有会话；本机IP/连接数/用户和节点速率继续，计费不依赖Redis。
- 租约恢复必须稳定session/owner、幂等登记；既有本机准入连接恢复时保留并完整计入跨节点数量，正常健康状态明确超限仍拒绝新连。故障期间未执行的跨节点速率不追扣。
- server原握手包含两次Redis请求且受握手总期限控制，需移出独立预算；Registry原本只限制IP、不限制同IP总连接数，需原子预约。
- 已实现共享连接和有界控制队列、稳定会话身份、后台指数退避及恢复登记；恢复快照有限，不等待所有新请求停止。健康队列满先等容量，期限届满才本机降级，单个旧请求期限不污染同批健康请求。
- 第一次发现Redis无响应可能等待到配置期限；确认故障后走本机限制。远端释放未确认的已关闭会话不再续租，残余计数通过TTL收敛，不以删除其他状态或放宽本机授权解决。

## soga 配置语义复核
- 用户授权保存的官方配置快照明确区分 `proxy_protocol` 和 `force_proxy_protocol`，二者默认均为 false；前者接收头部，不等于强制中转，后者开启才禁止直连。此前迁移判断不能将 proxy_protocol=true 直接映射为 soo required。
- `forbidden_bit_torrent` 文档默认 false，但官方 3.2.0 发行包模板显式为 true；必须区分缺省值、模板配置和现场配置。
- `ssr_cid_limit` 文档默认 true，仅 SSR 协议单端口适用；启用按设备数限制、关闭按 IP 数限制。`submit_alive_ip_min_traffic` 单位 KB、按一个上报周期统计，默认 0。
- 当前受限文档重新访问返回403（含已授权凭据请求），暂使用此前授权快照与官方3.2.0发行包进行交叉核验，不声称已在线刷新该手册。

- 1Mbps桶保留100ms信用，容量1MiB四组8.2924–8.2939秒满足含头/ACK理论8.391424秒减100ms。VMess组合首回显前后100样本完全分离，p50约+10ms；纯P32及其他账号低频并行探测不出现同等退步。Mihomo精确依赖sing-vmess写块15000B，合并至16200B使12500B首块后的等待由2500B增长到3700B，且上下行共用等待期间持有的锁；将限制批量合并适用范围，不更改限速语义。

## 最终Linux满载验收（2c3c064）
- 三轮AB/BA/AB、每方向30秒、8负载连接，34759个4MiB块及3270次空载/负载探测全部通过；两名独立审查逐字段复算一致。
- 同轮soo相对soga：VMess上传吞吐−6.71%、服务端CPU/GiB+8.69%；VMess下载−21.56%/+30.01%；SSR上传+23.68%/−27.42%；SSR下载−17.96%/+21.74%。仅SSR上传在这两项同时领先，不能宣布全面达标。
- 服务端平均RSS低83.80%–84.68%，但SSR上传Mihomo RSS从186.43增至231.75MiB，不扩展为链路总内存优势。全部满载窗口主机idle=0，四进程共享单核；单位流量客户端成本也是已测差距的一部分。
- 历史旧soo到最终版SSR上传p95从73.42升至178.64ms，与吞吐提高38.14%同时出现；非相同速率/相同时间段，不作单因素归因。最终固定速率表另验收。

## 历史要求：相对soga达到2倍（已由当前目标替代）
- 从formal-optimized-comparison.csv精确字段复算四向2倍吞吐门槛，VMess U/D、SSR U/D分别4257.754066983536/5006.738903687103/1550.0504455984938/2822.6748399583926 Mbps；当前soo还需提高114.39%/154.99%/61.71%/143.78%。6.3 Astra Ultra独立结果一致。
- 当前单核共机四进程CPU占94.80%–97.93%，客户端与负载成本随分块和调度变化，不能当固定硬上限，也不能单凭本表认定服务端独占能力。下一阶段需要资源隔离后重测双方基线。
- 用户已确认“性能2倍”为同速服务端CPU秒/GiB减半，并要求吞吐实测提升；原吞吐2倍目标继续保留。不自行将内存和延迟也定义为必须减半。当前SSR上传同速仅1对双方合格，不使用三轮合并值宣布CPU目标已达成。
- 用户允许Rust重构。再次核验Cargo.toml、src/server.rs、deploy/soo.service及测试工具路径：产品代理直接调用本项目Rust模块；Go/Python为测试工具，Redis Lua及成熟底层依赖的实现边界保持准确，不以语言重写推断性能收益。
- 最新现场：原四服务身份与六文件哈希与上一轮相同；测试机os.cpu_count=1，sched_getaffinity=[0]，有效cpuset=0。没有可分离的第二个CPU。本机WSL --list退出1并明确未安装。未安装软件或改变系统资源。
- 6.3只读确认VMess Reader每帧body被mem::take后下一帧重新分配；SSR审查确认Auth/Cipher/Record发送层重复分配。两项作为独立、可撤销试验，不将静态源码成本直接称为已验证主要热点。

## 11dbab5新轮测量边界
- 产品write_counted在flush成功后才累计流量；此次所有因素必须保留。旧IO无请求长度与FD，返回长度不能直接证明短写。vectored若无法读取总长度必须明确未知，不得把iovcnt当字节。
- 旧2c3/3eab采样只作线索；11dbab5正常ELF及单独符号诊断ELF必须分别绑定身份，诊断采样吞吐不充当正式性能验收。

- 两项结构重构经固定提交复审无静态阻断；新TCP读写路径已有取消、背压及半关闭测试，SSR增加连续三帧未flush后第四写取消/替换的完整线流核对。收益等待Linux独立实测。
- 工具目录为tests/performance_ab，归档副本位于opt5-runtime-evidence；没有tools/performance或私有auxiliary.py根文件。复用工具已按原归档字节校验，其中auxiliary.py和run_test_bundle.py本地工作副本与远端仅换行不同，未以归一化字节替代原始摘要。
- 11db对应的SSR下载诊断栈中，582个server样本有189个包含sha1::compress::x86::digest_blocks、196个包含crypto::mac，三个_mm_sha1叶指令共161个；HMAC初始化包含9个。重叠栈不能相加，硬件SHA路径已实际出现，不是soft路径缺硬件加速。该诊断不替代正式吞吐与CPU验收。
- Cargo锁定sha1 0.10.7、hmac 0.12.1、aws-lc-rs 1.20.0。RustCrypto HMAC状态内嵌，初始化/Clone本身不分配；现SSR queue_frame确有两次同key初始化。已有AWS-LC Key::new和Context克隆会分配，sign内部在栈上复制context；改后端不能宣传为消除当前HMAC堆分配。本轮尚未实施该因素，认证算法、输入、截断及比较均未改。
- 正式对照工具需要真实soga/soo实现标识。原factor_analyze只适用两个soo因素，新增final_analyze负责正式12实例/模式及直连复算；内存工具通过显式before-implementation选择真实启动分支，不将soga二进制作为soo别名。
- 新SSR真实writer计量回归使用8101字节载荷，AuthStream分成8100和1。首次数据flush失败即中止，不再发送尾段；因此wire应为26字节ACK加8114字节首段，只有第二次失败分支才另有15字节尾段。必须等底层探针真正进入目标Pending后核账，Tokio合作调度的Pending不能代替此边界证据。
- 已核实四个可在无rustc/git测试机运行的Redis可选入口：runtime_mihomo黑洞覆盖四协议TCP/UDP与最终计费，两个server恢复用例覆盖Trojan TLS业务和协调器，distributed_redis覆盖协调器计数。黑洞成功不能当成真正Redis恢复，Trojan TLS恢复不能当成VMess/SSR同链路恢复。

## SSR接收帧复用与测量前置条件

- 独立因素af2bf704仅将AuthStream读取合法帧时的header.to_vec改为clear/reserve_exact/extend，长度9..8192及头部MAC通过后才操作，后续resize、frame_used、完整认证、plaintext复制、序号及flush计量未改。保留frame历史最大分配；合法帧最大8191字节不等于实际容量或整个连接内存。
- 性能工具run.spawn被opt4_factor_trial、handshake_memory、download_memory及ssr_udp_check包装；后者要求argv[0]仍是实际Mihomo。新就绪工具因此保留四参数spawn、原cwd和真实二进制入口，以固定post-up脚本写当前试次目录内的标志，不增加env参数或命令包装。
- 普通性能工具原等待仅TCP监听，25秒预算、单次TCP最多0.2秒、间隔0.1秒。新设计要求同轮完整post-up标志、端口及前后进程存活，保存精确单调时间，不改变业务负载、采样或增加业务重试；此缺口仍不能直接认定为既有SSR EOF根因。
- SSR容量验收使用现有download_memory的大回显后0/64/256/0实际连接工具；它同时经过上/下行，不能套用仅针对VMess的capacity_transition及原回收阈值。

## shoes固定版本的参考边界

- 25ad9812下VMess的plain_tcp仍为空，不能使用要求两端裸TCP的splice；16KiB复制环与协议明文/输出缓存分层，非零padding才随机填充。其poll_write成功允许仅进入缓存，延迟flush及每流原子计数不能替换soo按用户、成功flush后的计费。
- 该版本声明Rust1.99.1，release Fat LTO；rustls0.23.49使用固定cfal/rustls fork，与soo相同版本号的crates.io依赖不同。所查服务端枚举/工厂有VMess和Shadowsocks，无SSR入口；不认为支持soo面板契约。此前c6516b0的VMess适配和许可另有既有记录，本次没有新增外部源码。
- 对照测试识别两项实际覆盖缺口：下载pending flush时的读取屏障及分段计费；真实TLS上传半关闭后，反向下载保持活动并跨过idle窗口。独立实现d2c9440仅两个测试文件，root/6.3审查通过，本机fmt、Clippy和--no-run通过。Linux纯编译52987475071进行中，尚未实际运行，不据覆盖缺口声称已发生故障。

- 上项后续Linux验证已完成：16目标223默认通过/35忽略，两项新增用例原始完整ok；正常产品SHA仍9c959。仅增加回归覆盖，没有新增外部源码或性能改动；SSR实验225默认属于另一独立构建。
- SSR帧复用完整三轮结果不支持合入。SSR上传吞吐中位−0.257%，下载+1.866%但首回显窗口/合池p95+2.13%/+2.64%；定速上传0/3、下载2/3合格，不能宣称完整同速CPU获益。未改VMess也有波动，四进程同核不能作独占容量归因。
- SSR容量64/256的每连接RSS增量三轮均升，初始RSS下降1216KiB使256绝对RSS中位仅+60KiB；不依赖初始点的64→256斜率中位83.875→89.375KiB/连接，三对增4.125/5.5/6.875。64小请求p95中位1.954971→2.734652ms，三对均升；256方向混合。大转小RSS回落均0不能认定泄漏。
- 49份普通性能夹具post-up+TCP+存活记录完整通过，不证明旧EOF/RST根因已定位。正常SSR UDP有POST正文和ACK前后账本，可核每向9393真实计量；四组TCP限速及VMess UDP只保留上报元数据/ACK/末空账本，不将其扩大为逐用户上报字节验证。

- SSR发送queue_frame先生成一次24字节chunk_key，随后两次crypto::mac各自new_from_slice；hmac0.12.1、digest0.10.7已核未update初态Clone为内嵌复制，无堆分配。可独立减少同帧重复初始化，但每帧序号/密钥和两次完整MAC计算及2B/4B截断保持，不能跨帧复用或延续头部MAC状态。11db诊断初始化9/582 inclusive（其中2有APIC重叠）、exclusive1，不能用mac196或SHA压缩189重叠样本推算收益。
- 原build_test_bundle仅保存argv/cwd/target、原始编译输出及ELF字节摘要，无结构化阶段elapsed/RSS。Fat试验先补单阶段采集并重编Thin；wait4的ru_maxrss是单一进程最高水位而非并发进程总和，短期CI资源只描述本次构建。保持不执行产品/测试及两个独立target目录。
- Thin/Fat纯编译实际包已由root和独立审查逐成员复核，normal Thin字节与旧基线全等。普通release大小11630456→11077880（−4.7511%），墙钟170.866547→173.847075秒，总CPU319.204233→293.785042秒，单进程峰值747996→746968KiB。两组CI各一次，不推导运行时性能；测试构建峰值841516→934816KiB亦保留，不能只挑普通产品构建的内存数值。
- TCP关闭入站NODELAY：VMess上传满载−9.93%，下载+13.03%，SSR上传+2.57%、下载+30.56%；SSR空闲合池p95 1.458894→44.062742ms，定速新建service窗口p95 U6.763477→48.173158、D5.886854→46.107595ms，三轮全升。21/24定速窗、10/12对合格，VMess上传和SSR下载缺第三对；SSR上传合格CPU+1.87%。有局部下载收益但已触发多项拒绝，不合入，不归因内核机制或套用soga历史结果。

- 本轮22项真实soga探测确认node_id与webapi_key环境值优先；空值不回退，webapi_key边缘空白实际影响认证。源Environment按systemd强类型D-Bus核验，业务声明与proc双向一致，未知机器元数据不复制。NeedDaemonReload字段在活动和not-found单元均已实际读取。

- 环境兼容真实迁移中，文件节点43/错误合成密钥由源Environment的42/正确值覆盖，两协议新soo回显与恢复旧soga均成功。声明修改或仅删除节点声明再daemon-reload，活动进程不变时均在停旧前拒绝。WATCH单项及WATCH+WRITE、自定义元数据不再被机器名单拒绝；未覆盖254+自动注入现场。

- 新现场.2错误file_untrusted只有固定reason，state失败覆盖上阶段，无路径或子检查。两处触发已核：core四项，auto还含大小；gid非0和仅组可读不单独触发。transaction/plan均null，未进入apply。准备固定核心SHA校验后的只读discover_sources诊断，仅输出失败时原fstat字段及路径；不能将当前扫描等同历史错误，也不能用测试机替代未知客户机器。

- 现场证据补全：两份root单链接普通unit为0777、无xattr；core读取FragmentPath时由mode&0022触发file_untrusted，非执行用户权限不足。共享ELF0755、源配置0644、父目录0755正常。最小修正仅移除0022并私有备份，真实末次核验源文件均通过信任检查；不放宽迁移文件保护。
- 权限之外：实际After=network.target nss-lookup.target，Wants=network.target；core不接收前者中的解析顺序目标。两实例都仅-c，没有显式-b/-w/-r/-d；auto首先拒绝隐式辅助文件来源。独立运行原strip_legacy_fields均实报forbidden_bit_torrent_unsupported，原设置true不能直接删除。random_interval_range/log_file_dir/domain_sniff/vmess_auth_mode未显式声明，旧字段及默认值仍需适配，不声称只剩一个依赖问题。
- 客户运行构建与既有Linux合成测试的soga摘要不同，不能将此前环境/默认语义测试直接推广。权限修正后无核心交易或迁移，旧失败收据仍是file_untrusted属历史结果；当前扫描阻断已变为source_dependencies_unsupported。原始机址、凭据、配置、运行证据和备份路径仅留私有目录。

## TCP、路由与DNS兼容：起始事实

- 授权网页正文已私有保存并核摘要。DNS新版mapping值为strategy/rules，旧版为数组；默认DNS失败回系统，规则命中失败不回退经Linux确认。网络规则依赖下载无凭据输出。
- Redis TCP计数独立物理键域；按同Redis数据库共享，不能复用按面板URL派生namespace。计数绑定物理入站TCP，SSR原生UDP不占TCP但保留总额限制。
- 路由目前仅direct/redirect，Geo与node_id补齐不代表代理出口、主动healthcheck或发出PROXY已实现。显式未实现功能继续拒绝，不得将默认health差异隐藏为完整兼容。

- 保存的配置文档给出redis_tcp_limit_enable/addr/password/db/tls，user_tcp_limit统计用户入站TCP连接。DNS字段为default_dns、dns_cache_time（分钟）、dns_strategy、dns_config_url（每分钟更新）；路由远程字段routes_url（每分钟更新）。高级DNS规则格式尚需读取原文。
- 当前soo仅支持同Redis协调器的IP/速度及总连接/关联限额；TCP独立开关拒绝。routing模块为src/routing.rs，现有默认解析使用tokio lookup_host。现有路由文件与DNS辅助迁移拒绝非空内容。

## TCP、路由与DNS兼容：本轮结论

- 起始缺口已实现：TCP独立共享协调器及本机降级；Geo/node路由、DNS四种上游、完整网络策略更新；迁移保留参数并冻结本地资源。准确字段与范围见docs/NETWORK_CONFIG.md。
- 加密DNS唯一测试失败来自测试自身provider提前释放，正式Resolver持有provider。测试修正后五分支在Linux通过，正式release SHA前后相同；不把该失败误记为生产TLS问题。
- 最终分批327项用例取得通过证据，另有Linux迁移helper及两组真实systemd验收。327不代表所有忽略测试已执行，迁移回显也不代表最终账户扣费或性能达标。原始失败、版本和证据摘要在docs/NETWORK_ACCEPTANCE.md列明。
- 兼容不等于完整soga替代：混跑不共享TCP配额键，Redis故障期间只保证本机上限，路由仅direct/redirect；主动健康检查、代理出口及出站PROXY未实现。DNS组内顺序与固定soga构建观察到的并发不同，系统解析不包含任意NSS模块。

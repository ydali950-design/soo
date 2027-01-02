# Linux 自动迁移验收

`migrate_auto_acceptance.py` 直接启动已解压的受信任发布包，以真实 systemd 服务、两个回环合成面板和两个协议的独立 Mihomo 客户端验收自动入口。它会在系统路径安装测试实例、创建交易和账本。仅可在由外层有界 systemd 单元独占的 Linux 测试机运行，必须没有其他运行中的 soga 或正在工作的部署控制器。脚本会在每次提交前核对运行中 soga 列表和进程。外层负责另行核对现场既有服务及文件。

## 启动

使用 root、Python 3.9+、systemd 和 cgroup v2。准备真实 Linux soga、Mihomo、解压后的 soo 包，以及同版仓库中的 `migrate_auto_acceptance.py`、`migrate_acceptance.py`、`support_network_migration.py`、`run.py` 和 `auxiliary.py` 五个测试脚本。路径必须绝对、无空格、无符号链接，由 root 所有且组和其他人不可写。输出目录必须尚不存在。不要使用 `python -O`。以下变量分别指向准备好的路径。

`support_network_migration.py` 必须与 `migrate_auto_acceptance.py` 位于同一目录，文件名不变。入口按该精确路径加载，并将实际文件摘要记入 `input_sha256.network_fixture`，结束时再次核验。即使 `--cases` 只选择原有场景，也必须提供此文件；它是验收脚本依赖，不是产品发布包的运行依赖。

```sh
python3 -B "$REPO/tests/deploy/migrate_auto_acceptance.py" \
  --package "$PACKAGE" \
  --harness "$REPO/tests/deploy/migrate_acceptance.py" \
  --soga "$SOGA" --mihomo "$MIHOMO" \
  --runner "$REPO/tests/performance_ab/run.py" \
  --auxiliary "$REPO/tests/performance_ab/auxiliary.py" \
  --directory "$NEW_DIRECTORY"
```

默认按下表顺序执行全部 14 组。可在命令末尾追加 `--cases` 和一个或多个表中精确名称，只运行所选组，并保持给定顺序。例如 `--cases normal_defaults_success normal_defaults_failure` 仅运行默认辅助文件两组；`--cases network_files_success network_files_cold_failure` 仅运行非空路由/DNS两组。未知名称、空列表、重复名称（包括重复 `--cases` 中的重复项）都会在创建输出目录或启动服务前拒绝。不会隐式补跑前置组。

`status.json.selected_cases` 和最终 stdout 的 `selected_cases` 记录完整选项；`cases` 保留实际已执行记录，失败后不会把剩余选项算作完成。若紧邻的已选前组记录了 `release_after`，仍要求本组 `release_before` 与其一致；第一组不假定存在前组。各组内部的 release 身份、切换、回滚和清理断言不变。可以用不同的真实 soga 二进制和不同的输出目录分别运行原显式辅助文件十组、默认辅助文件两组及新增非空路由/DNS两组，每次均由 `input_sha256.soga` 绑定实际输入；一个子集成功不代表另外的子集或其他构建已通过。新增场景不改写历史版本的十二组验收记录。

以下参数只供开发验收时启动合成旧soga服务，**不是一键迁移或soo运行的要求**，不在发布安装器中提供，也不要求用户填写。

仅在已获授权的测试机，可追加 `--source-license-config "$SOURCE_LICENSE_CONFIG"`，从该机指定现有配置中提取 `soga_key`，供本次所选场景的两个合成旧服务使用。路径必须满足包内核心 `file_record` 的信任要求：绝对路径、可信祖先、无符号链接、root 所有、组和其他用户不可写、普通单链接文件且不超过核心配置大小上限。读取同份受保护字节后使用包内 `flat_config` 解析，要求该字段非空；不读取第二个节点的授权码，也不假定两节点授权相同。不提供参数时不注入授权码，原行为不变。

来源文件仅以 `input_sha256.source_license_config` 的 SHA256 记入状态，结束时再次核验。只复制该字段至私有合成 `soga.conf`，不复制来源面板 URL、密钥或其他配置，目标 soo 配置及模板均不得含 `soga_key`，转换记录须为 `remove_source_license`。原始值和 JSON 转义值在 CLI stdout/stderr 落盘前、转换回执及状态读取时检查，发现泄漏以固定类别失败，不把值输出。该参数只用于已经许可的测试，不提供授权或绕过许可证验证。合成源配置及核心原配置备份会包含授权码，必须留在测试机私有目录；外层采集归档必须排除这些内容，并另行检查其他成员不含授权码。夹具不修改来源配置或许可证。

包中必须包含 `soo`、`soo-migrate.py`、`soo-migrate-auto.py`、`manifest.json`、`SHA256SUMS`。入口校验与发布渠道的归档身份核验分开，后者由外层执行。夹具不下载软件。合成旧配置显式关闭 `auto_update` 和 `geo_update_enable`，允许 HTTP 回环面板。除 `normal_defaults_success`、`normal_defaults_failure` 外，每组各有一个 VMess 和 SSR 实例，VMess 指定 `vmess_auth_mode=aead`；这两个默认配置组都使用 VMess，省略该字段以验证默认值转换。每组两个独立面板都使用节点 42，A 源单元启用，B 源单元禁用但运行。核心夹具写出的 `unused-template.conf` 仅是本地对照，自动入口不会接收人工 mapping 或目标配置。

`normal_defaults_success`、`normal_defaults_failure` 使用 `check_interval=60`、`submit_interval=60`，要求测试机已存在 `/etc/soga/blockList`、`/etc/soga/whiteList`、`/etc/soga/routes.toml`、`/etc/soga/dns.yml`，文件为 root:root 0644 的普通单链接文件，只有 UTF-8 注释和空行。测试只读这些既有文件，绝不创建、改写或删除它们。开始前、快照/备份检查及结束清理都核对 SHA256、字节数、权限、属主、设备及 inode。父目录必须 root 所有且不可由组或其他用户写入。若现场条件不符，整组拒绝执行，不替换现场文件。冻结计划须保留每项真实默认路径与文件指纹，以及同一个 soga 二进制对应的帮助输出摘要和一次有记录的帮助核验。

## 顺序和判据

| 组 | 必须观察到的结果 |
| --- | --- |
| `bad_package` | 仅把私有副本中 `SHA256SUMS` 的 soo 摘要改成全零。入口返回 `package_checksums_mismatch`，未提交控制单元，原 ELF 不变。 |
| `deferred_file_features` | 两源文件均设置 `forbidden_bit_torrent=true`、`submit_alive_ip_min_traffic=30`，源 unit 有 `After=network.target nss-lookup.target`。先 `--prepare-only`，确认旧服务、配置和账本未改；转换记录只披露 BT 延期，公开 `deferred_features` 排序去重，目标配置原样保留门槛 `30`。随后显式 apply、rollback，验证普通 TCP 回显及目标 `After=network-online.target nss-lookup.target`。此组替代旧 `incompatible_bt`，旧验收记录不改写。 |
| `incompatible_ssr` | SSR 源省略 `ssr_cid_limit`，返回 `ssr_cid_limit_explicit_false_required`，两源均保留原 PID、调用标识、监听和启用状态。 |
| `cold_failure` | VMess 新服务已就绪，SSR 旧服务已停且新进程开始获取节点信息时返回一次 HTTP 503。自动入口退出 1，状态为 `rolled_back`，按 SSR、VMess 顺序恢复。原节点重试返回 `ledger_already_exists`，原交易摘要和服务身份不变。 |
| `success` | 无预制 mapping 完成整批迁移，两新实例启用。重复提交返回 `no_running_soga`，新实例身份不变。执行冻结核心的回滚命令并查询真实交易状态。 |
| `prepare_only` | 省略 VMess 的 `ban_private_ip` 并核实保留原默认 false。仅预检产生 `prepared`，尚未切换，重复自动提交返回 `unfinished_run_requires_attention`。按已核验的冻结命令执行 apply、rollback，再分别核对状态。 |
| `environment_override` | 两个旧配置文件都设为节点 43 和错误合成密钥，源单元通过多行 `Environment=` 提供节点 42 及正确合成密钥。满足下文的环境对照，完成整批切换和显式回滚。 |
| `environment_bt` | 两个旧文件均关闭 BT 禁止且在线 IP 门槛为 0，仅 SSR 环境分别设为 true 和 30。完整切换成功后显式回滚；生成配置不含 BT 字段，转换和状态输出只披露 BT 延期；SSR 目标门槛为 `30`，VMess 目标门槛为 `0`，原文件和恢复环境保持。 |
| `environment_declaration_drift` | SSR 已按节点 42 启动，仅将该测试单元的环境声明改为 43 并执行 daemon-reload。确认 `NeedDaemonReload=no`、声明为 43、原进程中仍为 42，要求 `source_environment_declaration_mismatch`，两个源均未被重启。 |
| `environment_declaration_removed` | SSR 文件中为节点 43 和错误合成密钥，原进程使用环境中的节点 42 和正确值。仅删除节点环境声明，保留密钥与测试机器元数据，再执行 daemon-reload。确认新声明与原进程不一致，要求 `source_environment_declaration_mismatch`，拒绝前后均能正常回显。 |
| `normal_defaults_success` | 双 VMess 的源 argv 只含 `-c`，读取上述真实默认辅助文件，保留 NSS 排序。源 BT=true、门槛30、可选 PROXY=true、Redis=false；省略 VMess 认证模式、域名嗅探和随机间隔，日志显式 false，使用已确认的空数据库/非TLS模板及默认DNS缓存字段。自动迁移成功，核完整目标配置保留门槛、BT 延期和四项运行差异、真实回显，再显式回滚。 |
| `normal_defaults_failure` | 与上一组相同的独立双 VMess 配置；仅在 A 已就绪、B 旧服务已停且新进程发起节点请求时返回一次 503。通过 B 实例身份触发，不按协议名判断。核自动回滚顺序 B→A、原配置与默认辅助文件不变、账本保留及原业务恢复；重复提交须拒绝已存在的账本。 |
| `network_files_success` | 两源通过显式 `-r`、`-d` 读取私有非空路由/DNS文件。完成自动切换及显式回滚，在 `before`、`migrated`、`restored` 三阶段分别核两协议的原IP直连、域名重定向及规则DNS解析。核原资源、冻结输入、安装资源字节一致，目标配置保留DNS字段及严格路由标记，原服务恢复且账本身份不变。 |
| `network_files_cold_failure` | 使用同样的非空路由/DNS资源。先由本次运行回执绑定交易、计划摘要和冻结目标配置，再确认 VMess 已就绪、SSR 旧服务已停，在SSR新进程首次节点请求返回一次503。要求退出1、`rolled_back`、SSR→VMess恢复，无回滚错误；切换前与恢复后均通过三类TCP探测，冻结和安装资源保持，重试以 `ledger_already_exists` 拒绝。 |

各组使用新实例、端口和目录。预检拒绝组在拒绝前后验证原业务，冷失败组在切换前和恢复后验证原业务，成功切换组在切换前、切换后和恢复后分别验证两实例。每实例每阶段启动独立 Mihomo，普通组建立一个 SOCKS TCP 会话；非空路由/DNS组在同一 Mihomo PID 下顺序建立原IP、路由域名、DNS域名三个会话。每会话校验 32 和 65,536 字节两次完整回显及序号。会话分别写入 `probes`，载荷写入 `probes[].echoes[]`，应按实际记录汇总会话、回显及字节数，不能将三条probe算成三个独立客户端。SSR 同时验证 TCP、UDP 监听属于预期进程，代理业务验证仅覆盖 TCP。默认配置两组的 PROXY 检查是保留可选配置并验证不带头的直连，不宣称已验证 PROXY 头载荷。无公网、UDP代理载荷、跨机 Redis、生产扣量或无缝保留原连接的结论。

非空路由/DNS组的路由先以 `domain:route.example.test` 重定向到独立回显端，再以最后一条 `*` 规则直连；两条规则均显式 `health_check=false`。路由探测请求原目标端口，但连接身份必须只出现在重定向端；DNS域名探测必须仍到原目标端。DNS文件的 `domain:dns.example.test` 指向独立回环UDP解析器，另设不同的 `default_dns` 解析器，配置保留 `dns_strategy=ipv4_only`、`dns_cache_time=10`。每阶段、协议和本组随机标识组成不同的 `.example.test` 域名，经 SOCKS ATYP=3 交给代理。DNS判据是group解析器收到该域名A查询、default解析器未收到同域请求；这不证明默认DNS成功回退，也不验证缓存到期、TCP/DoT/DoH上游或UDP代理转发。

资源判据覆盖 `soo_routes`、`soo_dns_rules` 的源绝对路径、`copied_files` 摘要/字节数、冻结副本及安装副本。冻结文件须为root:root 0600，安装文件须为root及交易账号组的0640普通单链接文件。目标配置以计划中的 `target_config_sha256` 绑定，只允许增加 `soo_soga_route_compatibility=true` 并将已复制资源路径改为同目录文件名，其余输入字段必须相同；同时核 `source-network.conf` 的 `source_network_sha256`。Geo原加载路径未由此夹具证明，这两组不加载或验证Geo；下述helper中的合成Geo字节仅覆盖复制、冻结与安装身份。场景表是待执行判据，是否通过以对应发布包的实际回执为准。

`runtime_changes` 与 BT 延期分开核验：`random_interval_range/use_fixed_intervals`、`log_file_dir/use_systemd_journal`、`vmess_auth_mode/require_aead_clients`、`domain_sniff/omit_inactive_sniffing`。逐实例转换记录、私有运行状态和公开结果必须一致，公开数组按字段排序去重，`--status` 不得丢项。SSR 实例没有 VMess 认证项，整批含 VMess 时聚合为四项。它们披露运行差异，不证明旧随机调度、自定义日志、MD5认证或实际嗅探功能被实现。新默认服务组显式 `log_file_dir=false`，避免 soga 在测试时写默认日志目录；缺省日志转换仅由下述模块测试覆盖。

## 环境对照

环境组只在各自原单元中设置合成值，未修改主机全局环境。以测试机 systemd 252 为基准，VMess 仅设置 `MEMORY_PRESSURE_WATCH`，SSR 同时设置 `MEMORY_PRESSURE_WATCH` 和 `MEMORY_PRESSURE_WRITE`，两者都附加测试自定义元数据。若主机另外给 VMess 自动注入 WRITE，该组会因测试条件不同而拒绝。文件中的 `soo_allow_http_loopback=true` 必须保持，源环境中同名 false 不能改动目标专属设置。目标配置和单元均不得复制这些机器元数据。

读取测试 PID 的真实环境并比对合成值，额外证据仅记录指定字段名和摘要。检查交易中的进程、声明和有效配置摘要；`environment_override` 只从环境更新 `node_id` 和 `webapi_key`，`environment_bt` 只从 SSR 环境读取 `forbidden_bit_torrent` 和 `submit_alive_ip_min_traffic`。回滚时独立检查恢复进程的环境值和有效配置摘要，完整环境中的进程标识允许改变。拒绝组同一进程的原始环境摘要应保持不变。合成密钥不得出现在计划、运行或交易状态及转换记录正文中。原始配置和备份仍按私有资料保护。

另在 Linux 测试机以 root 单独运行以下边界检查，使用受信任的绝对路径。

```sh
python3 -I -B "$REPO/tests/deploy/test_migration_environment.py" --core "$PACKAGE/soo-migrate.py"
```

该命令直接调用迁移核心检查环境空值、含等号值、边缘空白、控制符、无效 UTF-8、重复键、格式错误、未知机器元数据和目标专属字段。在 `/run` 创建临时合成配置，用独立 Python 子进程同步执行两次 `execve`。核实 PID 和启动时刻不变，仅元数据变化时原始摘要改变而有效摘要不变，业务值变化时两者都改变，旧快照均不得继续使用。命令不启停系统服务，正常退出时清除临时目录。

同一 Linux 机器再运行转换边界测试，导入该次发布包内原模块：

```sh
python3 -I -B "$REPO/tests/deploy/test_migration_deferred.py" \
  --core "$PACKAGE/soo-migrate.py" --auto "$PACKAGE/soo-migrate-auto.py"
```

BT 只接受 `true/false`；在线 IP 门槛只接受非空 ASCII 十进制，最大为 `18014398509481983`（`u64::MAX / 1024`）。单位为 KB，`1 KB = 1024` 字节，缺省或全零串关闭门槛。测试要求合法值原样保留，包括前导零、最大值、6,000 个零及其后追加 `1`；最大值加一、`u64::MAX`、超出 `u64`、6,000 个 `9`、空值、符号、小数和非 ASCII 数字均拒绝。直接字段检查另拒绝边缘空白与换行。两协议分别覆盖原文件、有效环境覆盖和仅环境字段的保留，以及两层非法值拒绝，合法环境值不能隐藏原文件错误。BT 的原文件开启/有效环境关闭及反向仍须披露延期；Redis TCP 字段现在保留，合法的原启用/有效关闭按有效值写入目标，原值非法仍拒绝。实际调用 `convert_config` 时读取私有合成文件和短生命周期 Python 子进程的真实 `/proc` 环境，再核原文件字节和记录不变。该子进程仅用于环境取值，不运行 soga/soo，不访问面板、Redis 或网络。

模块检查还验证跨实例 `deferred_features` 与 `runtime_changes` 各自排序去重且只含固定 `field/action`。针对两协议直接转换缺省值与允许值，再核完整目标字段、Redis IP 限制及可选 PROXY 不变。显式 MD5、自定义日志/嗅探、非法 DNS 策略或超限缓存值、嗅探重定向、流量检测、访问日志、启用隧道仍须拒绝，原文件不支持的能力不能被有效环境值关闭后放行，反向启用也必须拒绝。完整空非TLS模板可转换，缺失 `cert_mode` 不当作空值；合成 soga 许可证只移除，不能替换面板密钥。多字段错误必须保留去重后的全部固定诊断，不包含秘密值。

NSS 检查通过原 `unit_file_compatible` 和 `unit_bytes` 确认源 `After=network.target nss-lookup.target` 对应目标 `After=network-online.target nss-lookup.target`，不放宽 `Wants` 或无关依赖。输出单行 JSON 包含 `valid/checks/count/core_sha256/auto_sha256`，只有全部检查成功才写 `valid=true`；输入摘要结束时再次核验。此命令也只在 Linux 上执行，本机和 CI 仅做静态检查。

网络迁移边界另使用当前版本专用脚本；这是新增测试要求，不替换历史发布包的验收记录：

```sh
python3 -I -B "$REPO/tests/deploy/test_migration_network.py" \
  --core "$PACKAGE/soo-migrate.py" --auto "$PACKAGE/soo-migrate-auto.py" \
  --helpers "$REPO/tests/deploy/test_migration_deferred.py"
```

覆盖 TCP 限额、独立 Redis TCP DB、DNS 缓存与 Geo 更新间隔的原/有效层边界，含 6,000 位数字、前导零、四种 DNS 策略及错误布尔值。TCP-only 不生成面板 namespace，DNS/URL/Geo 字段不得被移除；原层网络验证保留有效节点身份。文件测试在 `/run` 私有目录实际执行 prepare、冻结验证和安装文件逻辑，仅替换系统接口及产品 check，不启动服务；核对四类资源复制、原路径冲突、源注释文件跳过、目标固定严格路由字段、原层产品拒绝阻断，以及冻结/安装资源任一改动即拒绝。合成 Geo 字节只用于文件身份测试，不证明产品能解析该内容。

输出含 `valid/checks/count/core_sha256/auto_sha256/helpers_sha256`。需要另用真实 soo 二进制验证本地和远程规则、启用路由缺省/true/false 健康检查、direct/redirect 与拒绝出口；纯 helper 不替代真实 systemd 切换、上游 DNS 或跨节点 TCP Redis 验收。

默认辅助文件检查先确认模块中的四个精确默认路径，再仅在已导入模块进程内将 `DEFAULT_AUXILIARY` 映射到 `/run` 私有目录，并在 `finally` 恢复。不访问或修改实际 `/etc/soga` 文件。检查仅 `-c` 不会伪造成原 argv 已含四旗标，缺失默认文件能冻结且后续出现会被拒绝，显式缺失仍拒绝；注释和空行可以接受，黑白名单中的活动规则、无效编码和控制符拒绝，路由/DNS内容则记录并交后续产品检查。四类文件的可写权限、硬链接、符号链接和 FIFO 都拒绝。已有文件的内容变化即使仍为注释也不能通过冻结核验。真实 soga 的默认加载及完整交易由独立 Linux 服务场景验收，此模块不代替实际迁移。

同一模块另向 `verify_help_defaults` 传合成帮助字节，验证唯一声明及紧邻默认路径，缺项、重复、错路径、非字符串标志、不相邻描述、NUL和重复默认值均不能确认默认路径。显式辅助参数不要求帮助声明。这是解析检查，不在本机执行 soga `-h`，实际二进制帮助取证由迁移核心及 Linux 黑盒运行完成。

延期动作只包含 BT 的 `disable_bt_filter`，BT 未启用值仍记录 `remove_explicit_inactive_field`。门槛字段不得出现删除或延期动作；环境覆盖时仅记录 `read_effective_environment_value`。迁移检查验证配置保留、功能差异披露、普通转发与回滚；门槛按窗口判断及不影响流量计费由产品运行测试单独验收。历史版本的两项延期与 BT 拒绝记录保留其版本结论。

## 证据与清理

查看 `status.json`、每组的 `result.json`、`attempt.json`、`cli-*.stdout` 和 `cli-*.stderr`。已提交的控制单元需同时具备匹配的请求、完成回执、退出码、空控制组及 `--status` 结果。查询自身退出 0 与迁移成功分开核对。保留核心交易初始状态与手动切换后的状态快照。所选全部组完成、输入摘要不变、清理无误才会返回 0 和 `valid=true`。第一处未符合预期的结果即停止，失败目录不得重用。

单次命令等待上限 900 秒，超时后终止前台观察器或向独立核心发送 SIGTERM，并额外等待最多 360 秒收集输出。清理前每个新控制单元另有 360 秒等待完成回执和空控制组。仍不能确认时记录 `defer_units` 并交由外层复核，不抢停处于切换中的服务。正常清理只释放已核实本组身份的控制单元，停止本组测试实例、客户端和面板，关闭本组回显端及DNS解析器，删除夹具创建的旧服务单元文件。网络夹具另记录 `network_cleanup`，关闭异常计入清理失败；控制器未静止时也只关闭夹具资源，不争抢服务切换。保留新实例禁用状态及其文件、release、账本、账号、运行目录和交易备份。所有结果目录应保持 root 私有。

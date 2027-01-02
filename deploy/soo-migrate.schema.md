# soo-migrate 版本 1 契约

工具为 Linux Python 3.9+ 标准库单文件，须 root、systemd、统一 cgroup v2、可读 `/proc` 和 journal；拒绝 Python `-O`。不自动翻译 soga 配置，不执行面板修改，不打印配置正文、凭据、完整 argv 或子进程输出。运行验收必须在授权 Linux 上完成；静态检查不能替代运行验收。

兼容 systemd 252 的空数组输出：`EnvironmentFiles`（D-Bus `a(sb)`）和 `ExecCondition/ExecReload/ExecStart/ExecStartPre/ExecStartPost/ExecStop/ExecStopPost`（`a(sasbttttuii)`）可能在 `systemctl show --all` 中省略，仅这八项按空值处理，已有非空值原样保留。全部标量属性仍须返回。实际源服务的 `ExecStart`、已加载新服务的 `ExecStart` 和 `ExecStartPre` 必须非空，并继续验证原始 unit、有效启动钩子及运行 argv；不存在的目标 unit 不会被误判为运行服务。

保留 enable/disable 的默认 daemon-reload，以便 `UnitFileState` 及时刷新。systemd 252 的 reload 会将仍在运行的其他服务的 `ExecStart` 执行记录清为 `start_time=[n/a]`、`pid=0`。源快照比较完整解析唯一命令的八字段 `path,argv[],ignore_errors,start_time,stop_time,pid,code,status`，未知结构拒绝；比较启动声明 `path/argv[]/ignore_errors`，并与真实 `/proc` 路径及 argv 交叉核对。运行记录必须满足 `ignore_errors=no`、`stop_time=[n/a]`、`code=(null)`、`status=0/0`，pid 只允许 0 或当前 MainPID，start_time 必须为完整方括号字段。只容许这类执行记录重置；原始 `ExecStart` 仍完整保存在 plan。MainPID、start_ticks、InvocationID、NRestarts、实际 ELF/文件指纹及其他全部快照字段继续严格比较，不因 reload 放宽。

## CLI 与映射

```sh
sudo python3 deploy/soo-migrate.py inspect --output /root/soo-mapping.json
sudo python3 deploy/soo-migrate.py prepare --binary /root/soo --sha256 SHA256 --mapping /root/soo-mapping.json
sudo python3 deploy/soo-migrate.py apply --transaction /var/lib/soo-migrate/TRANSACTION_ID --plan-sha256 PLAN_SHA256
sudo python3 deploy/soo-migrate.py rollback --transaction /var/lib/soo-migrate/TRANSACTION_ID --plan-sha256 PLAN_SHA256
```

`inspect --output` 使用排他创建，文件权限 `0600`，不覆盖已有文件。文件直接包含下述映射；`instance`、`config` 初始为 `null`，须人工填写已审阅的 soo `.conf` 绝对路径。四个实例字段都必须存在，不接受额外字段。

```json
{
  "schema_version": 1,
  "instances": [
    {
      "source_unit": "soga@node-a.service",
      "instance": "node-a",
      "config": "/root/reviewed/node-a.conf",
      "environment_file": null
    }
  ]
}
```

`instance` 为 1–48 字符的小写 ASCII 字母/数字，以单个连字符分段。绝对文件路径仅接受 ASCII 字母、数字和 `_ . / @ : + -`，拒绝软链接、非规范路径、非 root 所有或组/其他用户可写的祖先目录。输入文件必须为 root 所有、非组/其他用户可写、单硬链接的普通文件。共享状态目录是唯一例外：精确 `/var/lib/soo` 必须为 `soo:soo 0700`，账本必须是其直接子文件。

映射必须完整覆盖本次发现的所有运行中 soga。`inspect` 同时扫描 systemd running services 和 `/proc/*/exe`，basename 必须精确为 `soga`。任何未归属支持的 systemd 服务的 soga 都会阻塞。源配置须显式通过 `-c` 指定。未知参数、子进程、自定义环境文件、`PassEnvironment/UnsetEnvironment`、drop-in、复杂启动钩子、别名和非 enabled/disabled 状态均明确拒绝。源服务支持直接 ExecStart 和 `%i/%n`，不解释 shell。

`-b/-w/-r/-d` 分别支持单个显式绝对路径，显式文件必须存在。省略时按下表记录默认路径和存在状态。现存文件必须通过与源配置相同的文件信任检查。`-b/-w` 内容仍仅限 UTF-8 空文件、空白行或以 `#` 开头的注释行；允许 LF、CRLF 及行首空格或制表符，拒绝有效规则、控制字符（制表符除外）、Unicode 分行符和无效编码。非空 `-r/-d` 分别保留为 `soo_routes/soo_dns_rules`，目标缺少字段时自动加入；若目标已指向不同文件，以 `source_target_auxiliary_conflict` 拒绝。纯空白或注释文件不转为显式规则路径。其余内容须复制后通过完整产品检查，不能因文件存在就视为兼容。

| 参数 | 默认路径 |
| --- | --- |
| `-b` | `/etc/soga/blockList` |
| `-w` | `/etc/soga/whiteList` |
| `-r` | `/etc/soga/routes.toml` |
| `-d` | `/etc/soga/dns.yml` |

`source.auxiliary_files` 冻结四项。显式项记录 `{flag,file}`，默认项另含 `default_path`。默认文件缺失时 `file=null`，不创建占位文件。切换和恢复前复核现存文件指纹以及缺失状态，缺失文件后来出现也会拦截操作。无法证明四项路径和冻结状态的历史事务必须使用创建它的原版脚本。

`inspect` 仅建立静态快照。存在省略项时，`prepare` 在停旧前核对备份与源二进制的 SHA256，按每个不同摘要隔离运行一次 `/soga -h`。每个省略项必须有唯一的 Go 风格 `  -b string` 同型声明，紧邻下一行必须给出与冻结路径完全一致的默认值。格式、路径不符或重复声明以 `source_default_path_unconfirmed` 拒绝。不会按机器摘要放行。四项都显式提供时跳过探测。含省略项的实例在 plan 记录 `source_help_sha256`，取 stdout 和 stderr 顺序合并的字节摘要，非空 stdout 无末尾 LF 时先补 LF。只复用本次 prepare 的结果，apply 与 rollback 不再次执行帮助命令。

探测使用 `systemd-run --wait` 临时服务，`RootDirectory` 为 `/opt/soo-help-probe-<32位小写hex>`，只提供源程序副本、root 私有的两个输出文件和只读时区库。采用动态用户、私有网络、私有设备、私有临时目录、只读系统、禁用提权与网络系统调用、清空能力集并隔离 `/proc /sys /run`。运行上限 12 秒，停止上限 2 秒，内存 128 MiB，最多 32 个任务，stdout 和 stderr 每份最多 65536 字节。无法在该环境启动的构建（包括需要缺失动态库的程序）拒绝迁移，`sandbox_execution_failed` 后不会切换为宿主机直接执行。

`check_source_defaults` 阶段结束时，先停止临时服务、清除失败状态并验证 `inactive/dead`、`MainPID=0` 及空 `ControlGroup`。只删除已确认的副本、私有输出文件和已知空挂载目录。停止未确认时报告 `sandbox_stop_unconfirmed` 并保留现场，发现意外路径或链接时报告 `sandbox_cleanup_unsafe`。探测失败时不能进入 apply。

源进程环境不使用机器变量名白名单。`effective_source_config(config_data, environment)` 将文件与实际 `/proc/<pid>/environ` 合成有效配置，识别范围是原文件的精确键、已核配置文档的 152 个明确接口名、21 个具体 DNS 接口名以及 `vless/vless_flow/tunnel_enable/tunnel_proxy_protocol`。不推断大小写、前缀、`DNS_xxx` 占位或带 `~` 的弃用标记。环境存在即覆盖，空值也不回退。已实测 soga 两协议的 `node_id/webapi_key` 覆盖、缺失文件值、空值及 `webapi_key` 首尾空白行为。其他字段的识别用于防止功能被遗漏，不表示每项迁移语义已通过运行验收。未知环境项不解码其值、不复制给 soo，无法保证未知运行库开关或外部代理策略等价。精确列举的 soo 目标扩展环境项（含新增网络资源路径和路由兼容开关）也不覆盖文件、不激活目标行为，原文件明确提供的迁移设置保留。

已识别业务环境值必须是 UTF-8，且可原样序列化为单行 flat 配置；拒绝控制字符、Unicode 分行和首尾空白，保留内部 `=`，绝不 trim 凭据。解析固定错误为 `source_environment_format_unsupported/source_environment_duplicate_key/source_environment_encoding_invalid/source_environment_value_unrepresentable`。源 unit 支持多次 `Environment=` 声明和空重置，实际取值由 systemd 完成；脚本不解析声明的引号、转义或执行其中内容。要求 `NeedDaemonReload=no`；非空声明时，使用 `busctl --json=short` 的 Manager `GetUnit` 返回对象路径，再读取 Service `Environment` 的强类型字符串数组。已识别业务项必须与实际进程双向一致，删除或修改声明但未重启也会在停旧前以 `source_environment_declaration_mismatch` 拒绝。无业务声明却存在业务环境也拒绝；manager 全局业务环境来源尚未适配。未知机器元数据不参与该一致性比较；无显式 Environment 时不要求 busctl。

源有效配置、目标必须显式 `type=sspanel-uim`、`api=webapi`、`server_type` 和 `node_id`。支持的协议字段为 `v2ray`、`ssr`、`trojan`；`server_type=v2ray`出现 `vless` 时只能为 `false`。配置必须通过真实 `soo check --migration-compat --config`，不以 Python 解析代替产品校验；check 以专用 soo 用户执行，不访问面板，但配置有远程规则或 Geo 更新时会请求这些资源。源/目标 Config::scope、协议、node_id 必须相同。

输入配置保留原文件摘要；冻结目标按已解析 key=value 序列化，固定写入 `soo_soga_route_compatibility=true`。启用路由要求各 route 显式 `health_check=false`，缺省或 true 均拒绝；禁用空表可迁移，其他内容仍须完整有效。该要求继续约束运行时远程重载。迁移未增加代理出口支持，只有已实现的 direct/redirect 可用。

`cert_file/key_file` 与 `soo_routes/soo_dns_rules/soo_geosite/soo_geoip` 输入必须为可信绝对路径。证书仍仅冻结外部身份；四种网络资源分别复制为目标目录内 `routes.toml/dns.yml/geosite.dat/geoip.dat`，重写为相对文件名，原始资源同时保持摘要及身份核验。规则文件上限 256KiB，Geo 文件各 32MiB。预检以 root:soo 0640 临时副本读取，正式目录 root:soo 0750，资源 root:soo 0640；停止、回滚目标身份核验也覆盖已安装资源。没有已核实的源 Geo 隐式默认路径，不推测或自动导入。

远程 URL 保留，正文不冻结。产品检查要求当次请求 HTTP 200、限制重定向、不发送 Referer、不允许 HTTPS 降级；之后远程内容仍能更新网络策略，只有完整有效的新版本才生效，节点身份和本地冻结配置不随远程内容改变。自动入口另以原文件网络选项构造私有 `source-network.conf` 并完整检查，防止有效环境覆盖掩盖原值错误；其内容只用于验证，不安装为目标配置。

保持产品 scope 原算法：`SHA256(webapi_url.rstrip('/') + '\n' + 十进制 node_id)`。另按 URL scheme、规范 IP 或小写 DNS 主机、有效端口和 node_id 生成 endpoint 身份，检测主机大小写或默认端口不同写法造成的重复。只支持 ASCII HTTP/HTTPS 根路径，无用户信息、查询、片段、尾点 DNS、非规范 IPv4 或歧义编码。**不同域名指向同一面板无法靠该规则识别，须人工确认别名没有重复节点。** 不修改配置 URL 或账本 scope。

新 `listen`（缺省 `::`）必须与旧实际监听地址、地址族完全匹配；显式 `soo_listen_port` 必须与旧端口相同。不自动把回环/特定地址扩大到通配地址。运行时还要求面板下发的端口及进程所属 TCP 监听精确一致，SSR 同端口 UDP 也一致。

可选环境文件只接受配置所引用的 `soo_webapi_key_env`（无内联 key 时缺省 `SOO_PANEL_KEY`）及 `soo_redis_url_env`，名称须匹配 `SOO_[A-Z0-9_]+`。每行为无引号 `KEY=VALUE`，不支持空值、空白、引号、反斜线、额外变量；不经 shell source。存在内联 key 时不得另添加无关 key 环境变量。配置是否兼容仍以产品 check 为准。

## 输出与磁盘契约

每次成功 stdout 为单行 JSON，`schema_version=1`。失败退出码 1，保留原 `schema_version, action, state:"failed", reason`，新增 `diagnostic` 对象。CLI 参数语法错误由 argparse 返回退出码 2。

`diagnostic.stage` 标识失败操作，默认使用命令名。检查源服务时为 `inspect_source`，附带已核验的 `source_unit`。可定位时另给 `file_role`、固定接口名 `field` 和失败条件 `check`。例如源单元组或其他用户可写时，仍报 `file_untrusted`，并给出 `file_role=source_unit`、`check=group_or_other_writable`。检查目标配置失败的阶段为 `check_configuration`。不会回显配置值、整行原文、进程环境或子进程输出。已开始的 prepare 或 apply 失败时，同步在事务 `state.json` 中保存诊断。

| action | state | 其余成功字段 |
| --- | --- | --- |
| inspect | inspected | `sources:[{source_unit,source_config}]`, `mapping` |
| prepare | prepared | `transaction`, `plan_sha256`, `instances` 数量, `retained_resources` |
| apply | applied | `transaction`, `plan_sha256`, `retained_resources`, `acceptance:"listener_and_panel_sync_only"` |
| rollback | rolled_back | 同 apply；acceptance 不是客户端/Redis 验收声明 |

事务为 `/var/lib/soo-migrate/<32位小写hex>/`、root `0700`。含 `inputs/soo`、`inputs/<instance>/{soo.conf,soo.service,可选soo.env/source-network.conf/routes.toml/dns.yml/geosite.dat/geoip.dat}`，`backups/<instance>/{unit,soga,soga.conf,现存附加文件的aux-b/aux-w/aux-r/aux-d}`，以及 `plan.json`、`state.json`。备份和输入为 root 私有文件，含原配置秘密，**不得公开分发事务目录**。

`plan.json` 固定字段：`schema_version, transaction_id, prepared_unix, account, binary, mapping, existing_release, release_directory, target_binary, instances`。`account={uid,gid}`；文件指纹为 `path,sha256,bytes,mode,uid,gid,device,inode`，mode 是整数。`existing_release` 为 null 或 `{directory_device,directory_inode,binary}`。各实例含 `instance,source,node,input_config,input_environment,external_files,copied_files,target_config_sha256,ledger,ledger_guards,target_directory,target_config,target_environment,target_unit,target_unit_path,readiness_seconds,unit_sha256`。`copied_files` 每项为 `{field,filename,file}`，file 是原资源指纹；filename 只能为字段对应的固定目标文件名。自动入口另有 `source_network_sha256`，对应只验证不安装的原层网络配置。

`source` 含 `unit,process,properties,binary,config,unit_file,auxiliary_files,arguments_sha256,environment_sha256,effective_config_sha256,node,listeners,after_nss_lookup`。`process={pid,start_ticks,exe}`；`node={scope,protocol,node_id,endpoint_node}`；`listeners` 项为 `transport,family,address_hex,port`，地址是 `/proc/net` 的实际格式。`auxiliary_files` 项为 `{flag,file}`。`properties` 为脚本 `PROPERTIES` 的 systemd show 值，但源 `Environment` 单项只保存其原字符串 UTF-8 字节的 SHA-256，避免声明中的秘密进入 plan；目标校验仍使用原始属性。`NeedDaemonReload` 必须为 `no`。调用方不得自行构造这些字段。

源单元 `After` 可含 `network.target`、`network-online.target`、`nss-lookup.target`。仅当最后一项存在时才记录 `after_nss_lookup=true`，并生成 `After=network-online.target nss-lookup.target`。否则保持 `After=network-online.target`。源 `Wants` 仍只接收前两个网络目标，目标单元仍为 `Wants=network-online.target`。不会主动拉起名称解析目标。

`environment_sha256` 为完整原始 environ 字节摘要，在同一 PID 的发现、转换和 apply 比较时保持严格；`effective_config_sha256=SHA256(encoded(effective_fields))`，其中 encoded 为键排序、indent=2、ensure_ascii=True 的 JSON 加末尾 LF。恢复后比较有效配置摘要，不将 PID/Invocation 等运行元数据的改变当成配置漂移。`read_effective_source_config(source)` 重新核对文件记录、进程身份、完整环境摘要及有效配置摘要，再返回有效字段；秘密只进入私有转换文件和原 unit/config 备份，不进入错误类别。缺少新摘要或源属性格式仍为旧版的交易以 `transaction_environment_schema_unsupported` 在任何启停前拒绝，必须使用该交易原版冻结脚本恢复，不用新脚本混读。

`state.json` 含 `schema_version,state,events,instances,retained_resources,failure,updated_unix`；准备完成后增加 `plan_sha256`；回滚增加 `rollback_errors`。阶段值为 `preparing/prepare_failed/prepared/applying/applied/rolling_back/rolled_back/rollback_failed`。`events` 每项为 `{action,instance,unix}`，代表操作前已持久化的 intent，**不代表操作已经成功**。实例状态为 `source_touched,target_touched,ready,restored`，就绪后增加 `readiness={process,invocation_id,events,listeners}`。冻结 plan、输入、备份、源文件和已有 release 的指纹在使用前复核。

逐项停旧前源快照按上述规则比较失败时，额外保存 `source_difference={instance,paths}`；`paths` 只含变化的字典键/列表索引路径，不含旧值、新值、配置或环境正文。记录差异后仍失败并回滚；命令声明及独立进程身份的变化均不豁免。

## 切换、就绪、回滚边界

全机锁为 `/run/soo-migrate.lock`。prepare 缺少专用用户和同名组时创建 `soo` 系统用户/组以及 `/var/lib/soo 0700`；已有账号/目录只验证，不改 UID/GID/权限。两者不完整或非专用账号直接拒绝。prepare 不安装新实例，不停旧服务。临时 check 目录为 `/opt/soo/checks/<事务ID>`、root:soo `0750`，只清理自己创建的程序、配置、网络资源副本及该 UUID 目录。共享 `/opt/soo/checks` 在 durable intent 后按需创建并保留；它及 `/opt`、`/opt/soo` 须为可信 root:root `0755`，已有目录不改权限。若所在挂载为 `noexec`，明确返回 `check_directory_noexec`，不修改系统挂载或自动换路径。此位置避免依赖 `/run` 可执行。

该锁只约束本脚本的其他进程，不能原子阻止管理员或其他工具修改服务。每项停旧前、启新前重新检查现有 soo 的节点/账本身份，启新前再检查账本不存在；回滚启旧前检查活动 soo 冲突，但保留并允许已经生成的账本。最终检查与 systemd 操作之间仍有极短外部并发窗口，迁移期间应暂停其他部署控制器。

目标二进制为 `/opt/soo/releases/<sha256>/soo`，root:root `0755`；已有同 SHA release 仅在目录 `0755`、唯一普通文件 soo `0755`、root 所有、可信祖先、精确 SHA/ELF/已冻结 inode 均通过时只读复用。目标配置为 `/etc/soo/<instance>/soo.conf`、root:soo `0640`，目录 `0750`；环境文件 `soo.env` 为 root `0600`；unit 为 `/etc/systemd/system/soo@<instance>.service`、root `0644`。已有目标目录/unit 一律不覆盖。

账本去重同时覆盖映射和已运行 soo 的 scope、endpoint、显式及默认账本，连同 `.lock/-journal/-wal/-shm` 旁文件。任何本次目标显式账本或默认 `traffic-<scope>.db` 已存在都拒绝；不自动删除、搬移、重放或清空账本。已有 soo 仅支持精确 `run --config PATH` 或 `run -c PATH`、可信 `.conf`；其他格式明确阻塞，需人工整理。

apply 按映射顺序逐个切换。每个服务操作和每组安装操作前先 fsync intent，并非每个物理文件写入都有独立事件；每项停旧前重新核对源 PID/start_ticks/InvocationID/文件、目标单元与外部文件。确认旧服务 PID/cgroup/监听释放及停止结果后才启新。新 unit 使用 `Type=exec`，要求 systemd 确认主程序 exec 成功后再完成 start，避免 `Type=simple` 在同 PID 尚为 systemd 执行准备进程时已经报告 active 的窗口；实际 ELF/PID/InvocationID 校验不放宽。源服务仍支持 simple/exec。新 unit 使用 `Conflicts` 和 `Before` 指向旧 unit；`Restart=on-failure`、`RestartSec=5s`，接入低端口只授予 `CAP_NET_BIND_SERVICE`。

就绪预算为 `check_interval + 4 * soo_request_timeout_secs + 30` 秒，缺省分别 60/10。要求同一 MainPID/start_ticks/InvocationID、`NRestarts=0`、ELF 路径/哈希/运行 inode/用户/argv/cgroup、同 Invocation 且同 PID 的 JSON `fields.event` 先 `listening` 再 `panel_sync_ok`，两事件 `fields.node_id` 正确。启动错误事件或监听不符即失败；journal 窗口达到 2000 行即拒绝不完整观察。每项就绪后先 disable 旧，再 enable 新；无论原旧服务是否 enabled，新服务均启用自启动。整个批次提交前再次核对全部目标和停止的源。

异常、SIGINT/SIGHUP/SIGTERM 会回滚已触碰实例；信号只设置取消标志，子命令有界等待并回收后进入逆序回滚。回滚期间忽略重复终止信号。SIGKILL/断电无法执行 handler，恢复后对同一 transaction/plan hash 显式运行 rollback；不能再次 apply 非 prepared 事务。

回滚先验证文件和有效 unit 未漂移，停新并确认 PID/cgroup/监听释放后，disable 新、恢复旧原来的 enabled/disabled 状态，再 start 旧并等待实际监听。尚未就绪且已 exit-code 失败/处于 auto-restart 等待的目标可以停止并回滚，但已就绪目标停止不干净不算成功。发现未知进程、外部修改、停止超时或状态不明时保留 `rollback_failed`，绝不以启动旧服务制造双开。原服务已合法运行且新服务完全停止时直接验证并恢复启用状态，不重复启动。

新配置/unit/release/账号/共享目录以及运行产生的账本全部保留，不自动删除；回滚后新 unit disabled。回滚成功仅表示原文件身份、运行和监听恢复，不代表会话无损或账单自动对账。安装中断留下的部分目标文件也不会被覆盖，须人工核对事务后处理。

建议用独立 systemd transient controller 执行 apply，避免 SSH 断线：

```sh
sudo systemd-run --unit=soo-migration-TRANSACTION_ID --property=Type=exec \
  /usr/bin/python3 /ABS/PATH/soo-migrate.py apply \
  --transaction /var/lib/soo-migrate/TRANSACTION_ID --plan-sha256 PLAN_SHA256
sudo journalctl -u soo-migration-TRANSACTION_ID --no-pager
```

不要为 controller 设置不足以完成整批切换及逆序回滚的短 RuntimeMaxSec。工具就绪成功只覆盖监听和面板同步；真实客户端 TCP/UDP、Redis 降级恢复、最终账单和业务吞吐仍需独立验收。

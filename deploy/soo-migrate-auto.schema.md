# soo 自动迁移入口契约

Linux、Python 3.9+、root、systemd 和 cgroup v2；Python `-O` 不支持。此入口复用同包已验收的 `soo-migrate.py`，不修改产品二进制或核心事务逻辑。只能自动迁移本文明确支持的配置；拒绝意味着需要先审阅原配置，不会自动删除未知字段、修改面板节点或清空账本。

## CLI

```sh
sudo python3 -I -B /ABS/PACKAGE/soo-migrate-auto.py --package /ABS/PACKAGE
sudo python3 -I -B /ABS/PACKAGE/soo-migrate-auto.py --package /ABS/PACKAGE --prepare-only
sudo python3 -I -B /ABS/PACKAGE/soo-migrate-auto.py --status /var/lib/soo-migrate-auto/RUN_ID
```

`--package` 必须是已解压、root 所有且祖先目录可信的绝对目录。默认完成全部自动迁移并等待终态；`--prepare-only` 完成转换和真实产品 `check`、冻结核心 prepared 事务，不切换服务，但核心可能创建缺少的 soo 专用账号和目录。`--status` 单独使用，无需 `--package`，查询保留目录和核心事务的当前状态。

内部 `--_controller/--_request-sha256` 只供本工具生成的 systemd unit 使用，不是恢复命令。默认入口成功退出 0 仅表示 `applied`；prepare-only 成功退出 0 仅表示 `prepared`；切换失败后 `rolled_back` 仍退出 1。status 查询成功本身退出 0，须读取 `state/terminal/reason`，不能把查询退出码当迁移成功。参数语法错误退出 2，其他错误退出 1、只输出固定类别。

## 包身份

必需 `soo`、`soo-migrate.py`、`soo-migrate-auto.py`、`manifest.json`、`SHA256SUMS`。manifest 至少包含：

```json
{
  "schema_version": 1,
  "name": "soo",
  "target": "x86_64-unknown-linux-gnu",
  "binary_sha256": "64位小写SHA256",
  "files": {
    "soo": "64位小写SHA256",
    "soo-migrate.py": "64位小写SHA256",
    "soo-migrate-auto.py": "64位小写SHA256"
  }
}
```

`files` 可以增加说明文件，但不含 manifest 与 SHA256SUMS 本身。`SHA256SUMS` 每行为 `64位小写SHA256`、两个空格、相对路径，集合必须精确等于 `files` 加 `manifest.json`。逐项核 SHA；目录内不接受未声明文件、软链接、越界路径或重复 JSON/checksum 键。每个文件 root 所有、普通文件、单硬链接、不可被组/其他用户写，最大 256MiB；清单最多 512 项。实际执行的自动入口字节必须与包内自动入口一致。包完整性检查不代替下载渠道真实性，发布入口还应固定归档 SHA。

## 自动转换边界

- 复用核心发现所有 running systemd soga，并用 `/proc` 互核；支持核心已核验的直接启动 unit、可信 `.conf`、单节点及 `Environment=` 生效业务覆盖。机器环境不按固定名称白名单拒绝；业务来源、无损表示及停旧前核验见 [核心契约](soo-migrate.schema.md)。`EnvironmentFiles/PassEnvironment/UnsetEnvironment/drop-in` 仍未适配，manager 全局业务覆盖不混作机器元数据。
- 源 argv 必须显式提供 `-c`。核心按[默认路径表](soo-migrate.schema.md)核对 `-b/-w/-r/-d` 省略项，逐项冻结四个文件的路径和存在状态。`-b/-w` 仍只允许空白、纯 `#` 注释或缺失的默认文件。非空 `-r/-d` 分别映射为 `soo_routes/soo_dns_rules`，复制冻结后交完整产品检查；目标已有不同文件路径时以 `source_target_auxiliary_conflict` 拒绝。存在省略项时，prepare 必须通过冻结源程序的隔离 `-h` 探测，无法确认默认路径就不切换。
- 实例名固定 `node-<十进制node_id>-<原scope前16位hex>`。源/目标面板、节点、scope、协议保持一致；`listen` 从实际 TCP 监听精确恢复，已写的非空 listen 先与实际核对。只支持一个监听地址，不将特定地址扩大成通配地址。端口仍按核心的原监听及就绪验证，不任意改节点或端口。
- `ban_private_ip` 缺失时补 `false`，保留已核 soga 缺省值；显式值保留。不会自动打开 `soo_allow_http_loopback`。隔离 HTTP 测试配置须原先显式指定 `soo_allow_http_loopback=true`。
- SSR 必须显式 `ssr_cid_limit=false`。缺失代表原缺省设备限制开启，不转成按 IP 限制。
- VMess 的 `vmess_auth_mode` 接受缺省、`auto` 或 `aead`。`md5` 和其他值拒绝。迁移后**仅支持 AEAD 客户端、alterId=0、裸 TCP**，记录 `require_aead_clients`。原有 MD5 客户端无法继续使用，面板与监听就绪不能证明所有客户端兼容。
- `random_interval_range` 可缺省或为 `0/10`。记录 `use_fixed_intervals`，保留显式 `check_interval/submit_interval`，不继续添加随机抖动。`log_file_dir` 可缺省、为空、`false` 或 `/etc/soga/`，记录 `use_systemd_journal`。日志位置和保留策略改由 systemd journal 管理，自定义日志目录拒绝。
- 保留 `default_dns/dns_strategy/dns_cache_time`。策略精确接受 `ipv4_first/ipv6_first/ipv4_only/ipv6_only`，缓存分钟值接受 `0..525600`，不再将 `10` 移除或记录系统缓存替代。`0` 原样保留，其运行语义由对应产品版本定义，不声明为关闭缓存。上游格式及规则通过产品检查。
- 保留 `routes_url/dns_config_url/geo_update_enable/geo_update_interval/geo_site_url/geo_ip_url`，Geo 更新间隔接受 `1..8760` 小时。`soo_routes/soo_dns_rules/soo_geosite/soo_geoip` 的显式本地文件复制到事务及目标私有目录并冻结字节；不推测源 Geo 默认位置。
- 目标固定写入 `soo_soga_route_compatibility=true`，记录 `require_explicit_route_health_off`。预检使用 `soo check --migration-compat`，启用路由的每个 route 必须显式 `health_check=false`；缺省或 true 都拒绝。`enable=false` 空表允许；代理出口仍仅支持已实现的 direct/redirect，其他出口不能静默忽略。该限制在后续远程重载时持续生效。
- 非空 URL 记录 `retain_remote_url_response_not_frozen`，开启 Geo 更新记录 `retain_remote_geo_updates`，均只含字段名和动作。预检会访问实际远程资源，要求 HTTP 200、限制重定向、不发送 Referer、不允许 HTTPS 降级；检查的是当次响应，远程正文未冻结。后续响应仍可改变网络策略，不改变已冻结节点身份；新配置必须完整有效才替换当前策略。
- `domain_sniff` 可缺省、为空或为 `tls,http,quic`，记录 `omit_inactive_sniffing`。这要求 `sniff_redirect/detect_packet/access_log_enable` 均为 `false` 或缺省，黑白名单没有生效规则。未迁移域名嗅探能力。面板下发策略仍须通过 soo 检查，切换期间未能就绪将按核心流程回滚。
- **迁移后暂不提供 BT 过滤。** `forbidden_bit_torrent` 仅接受 `true/false`；原文件或有效配置任一处开启，就在该实例的 `changes` 和全批 `deferred_features` 中记录 `disable_bt_filter`。仅在两层都未开启时按 `remove_explicit_inactive_field` 移除显式禁用值。该字段不写入 soo 配置，回滚仍使用原 soga 配置。
- `submit_alive_ip_min_traffic` 按原文件与有效配置两层独立校验，只接受非空 ASCII 十进制数字，范围为 `0..=18014398509481983`（`u64::MAX / 1024`），允许前导零。合法有效值原样写入 soo 配置；缺省为 `0`，`0` 关闭门槛，不列入 `deferred_features`。环境中的合法值不能隐藏原文件的非法值或超限值。单位为 KB，`1 KB = 1024` 字节；按当前上报窗口内用户的上传与下载之和判断，达到门槛才上报在线 IP，下一空窗口不沿用上个窗口流量。门槛不改变流量计费。
- 可以剔除的明确禁用项：`submit_traffic_min_traffic=0`，`user_conn_limit/user_speed_limit/node_speed_limit=0`，`sniff_redirect/detect_packet/auto_update/access_log_enable=false`，`log_level=info`。仅 VMess 可剔除 `vless=false`。任何其他值拒绝，逐字段记录操作，不输出值。`user_tcp_limit` 与 `geo_update_enable` 保留。
- `soga_key` 是原软件授权码，记录 `remove_source_license` 后移除，不传给 soo。面板密钥 `webapi_key` 保留。原配置及其备份仍按敏感文件保护。
- 可剔除的已确认空模板项：`nodes/db_host/db_name/db_user/db_password/v2ray_fallback_addr/v2ray_fallback_port/trojan_remote_addr/trojan_remote_port/cert_domain/dns_provider`。仅空值可剔除。非 Trojan 的空 `cert_file/key_file` 可剔除，非空则拒绝，不能将原 TLS 配置静默忽略。Trojan 文件继续按核心验证。
- `api=webapi` 时可移除空 `db_port`。仅 `server_type=v2ray` 且 `vless=false` 时可移除空 `vless_flow`。在此基础上，`cert_file/key_file/cert_domain/cert_mode` 全部显式为空时，可移除空 `cert_mode`、`cert_key_length=ec-256`、`force_close_ssl=false` 和 `v2ray_reduce_memory=false`。记录 `remove_explicit_inactive_field`。
- `tunnel_enable` 只能缺省或为 `false`，此时 `tunnel_proxy_protocol` 只能缺省或为 `true/false`。显式值记录 `remove_explicit_inactive_field`，不会改写 `udp_proxy_protocol`。
- 其余只接受 `src/config/flat.rs` 已支持的精确字段。产品 `check` 仍决定值、范围和组合有效性。未知字段即便为空也拒绝。
- 此入口将源有效配置中的 `webapi_key` 写入私有转换文件，不复制整份原进程环境、不自动生成目标环境文件；原文件的 `soo_webapi_key_env/soo_redis_url_env` 仍拒绝。源环境中的精确 soo 扩展键被忽略，不能借此打开 `soo_allow_http_loopback`、更改 `soo_state_database/soo_routes` 或其他目标设置。转换文件和备份仅存本机 root 私有目录，正式安装的 `/etc/soo/<instance>/soo.conf` 沿用核心的 root:soo `0640`，stdout 不打印正文。

两层执行同一组兼容检查。先检查原文件，再检查合成的有效配置；网络选项还会用原层值覆盖到同一目标身份，单独执行完整产品检查并保存 `source-network.conf` 摘要。原层不合法的上游、URL、规则或启用参数不能被合法环境覆盖掩盖。该原层检查也可能请求远程资源。已实测的 `node_id/webapi_key` 可以由环境覆盖或补齐。SSR 缺失设备限制设置而环境写 false、VMess 明确指定 md5 而环境写 aead 仍拒绝。环境中的 DNS、路由和 TCP 字段保留并检查，不作元数据丢弃。

转换输出按已解析 key=value 保存。源配置完全不改。原文件能力检查从受保护的读取取得指纹和同份字节，必须与发现快照相等；合成过程通过核心 `read_effective_source_config` 再核同一 PID、原环境摘要、文件记录和有效配置摘要。之后复查全部源快照；核心 prepare 后还将其 plan 中源快照与转换前快照逐项比较，禁止转换和 prepare 之间配置漂移造成错配。conversion 的新增动作 `read_effective_environment_value` 只记录字段名，不含原值或生效值。

## Redis

`user_tcp_limit` 与 `redis_tcp_limit_enable/addr/password/db/tls` 六个字段保留。TCP 连接数为 `0..4294967295`，数据库为 `0..9223372036854775807`；数值要求非空 ASCII 十进制、允许前导零且不受 Python 超长整数转换限制。启用 TCP Redis 必须有非空地址，布尔值只接受 `true/false`。原文件与有效配置均检查。TCP 使用独立 Redis 地址和 DB 分组，不按面板生成 TCP namespace；仅启用 TCP 不触发下述 IP/速度/旧连接组的 namespace 派生或冲突检查。TCP 使用 soo 独立键格式，soga 与 soo 混跑不会共享 TCP 配额；任一旧组或 TCP 启用时，转换报告 `redis_isolated_from_soga=true`。

新 IP 字段任一存在时优先新组，否则使用旧 `redis_enable`，与产品精确规则一致；速度和连接限额单独判断。启用 Redis 且缺少 namespace 时生成 `soo-` 加 `SHA256(webapi_url.rstrip('/'))` 的前 60 个十六进制字符，合计 64 字符；只按面板 URL，不按节点。显式 namespace 保留。本批同一规范面板只允许一个 namespace，同名 namespace 不允许对应不同面板。

派生值要求同面板的所有 soo 节点使用相同 URL 字节。主机大小写、默认端口等不同写法可能得到不同派生值，本批规范面板相同时会明确拒绝冲突；不同域名别名指向同站无法自动识别，跨机器已有 namespace 也不能靠本次发现确认。**soo 的 Redis 内部格式与 soga 不互通，切换期间/跨机器混跑不构成统一限额，自动迁移成功不代表跨节点 Redis 兼容已验收。** 不修改现有 Redis 数据或声明故障、恢复、最终账单已通过。

## 运行目录与输出

全局入口锁 `/run/soo-migrate-auto.lock`；核心机器锁仍为 `/run/soo-migrate.lock`。运行目录 `/var/lib/soo-migrate-auto/<32位小写hex>`，root `0700`。保留：

- `package/`：整个已核包的冻结副本；恢复必须使用该副本的核心脚本。
- `request.json`：`schema_version,run_directory,controller,manifest_sha256,mode`，mode 为 `apply/prepare_only`，摘要绑定 controller 命令。
- `state.json`：`schema_version,run_directory,controller,transaction,plan_sha256,state,reason,python,controller_completed,updated_unix`；读到核心失败后可增加固定 `core_failure`。
- `configs/<自动实例名>.conf`、`mapping.json` 和 `conversion.json`。conversion 每项为 `source_unit,instance,changes,redis_isolated_from_soga`，changes 只记录 `field/action`。

文件 root 私有、排他创建并 fsync；状态用同目录临时文件原子替换并同步目录。原始 core 事务继续保存在 `/var/lib/soo-migrate/<事务ID>`。没有自动删除运行目录、旧备份、目标 unit、已生成账本或账号的步骤。

stdout 为单行 JSON，公共字段 `schema_version,run_directory,transaction,plan_sha256,controller,state,reason,rollback_command`；尚未建立的值为 null。已冻结 plan 且核心状态允许回滚（applied/applying/rolling_back/rollback_failed）时给 `rollback_command`；无失败原因的 prepared 给 `apply_command`，prepared 不给 rollback，rolled_back 两者均为 null。完整结果另含 `terminal`、`acceptance:"listener_and_panel_sync_only"`。`terminal=true` 要求 controller 已写完成回执且查询时 MainPID=0、控制组及子控制组无进程；`rollback_failed` 或未确认 controller 停止仍为 false，不能当回收完成。状态查询包含 `controller_active_state/controller_sub_state/controller_result/controller_exit_status`。

自动入口完成整批转换后，将 `deferred_features` 和 `runtime_changes` 分别写入控制器 `state.json`，stdout 与 `--status` 同步返回。前者提示暂缓的功能，后者说明实际采用的运行方式，即使旧设置已相同也会列出。每项为 `{field,action}`，按字段名排序并去重，不附原值。未完成转换时空数组不能证明所有旧功能都能保留。回滚后仍可查询原转换差异。

失败时保留固定 `reason`。控制器的失败回执和状态查询增补 `diagnostic`，其中 `stage` 标明失败操作，`source_unit/file_role/field/check` 按可用信息给出。转换旧字段时，`diagnostic.blockers` 汇总本批各实例的静态兼容性冲突。同一服务、字段与原因只保留首次发现的阶段，顶层 `reason` 沿用首项。源文件和有效配置检查分别为 `convert_original` 与 `convert_effective`，未确认的接口名用 `unknown` 表示，避免回显输入正文。文件不可信、身份不符等仍立即停止。提交前失败可直接读取命令输出，此时未必已有控制器目录。

常见固定 reason：

| 情况 | reason |
| --- | --- |
| 无运行中旧 soga（含已迁移后重复调用） | `no_running_soga` |
| 自动入口已有未完成 run | `unfinished_run_requires_attention` |
| 核心已有正在准备/切换/回滚或回滚不完整事务 | `unfinished_transaction_requires_attention` |
| BT 开关不合法 | `forbidden_bit_torrent_unsupported` |
| 在线 IP 门槛不是非空 ASCII 十进制或超过 `u64::MAX / 1024` | `submit_alive_ip_min_traffic_unsupported` |
| SSR 未明确禁用设备限制 | `ssr_cid_limit_explicit_false_required` |
| VMess 显式设置不支持的认证模式 | `vmess_auth_mode_explicit_aead_required` |
| 包内文件与 manifest 摘要不同 | `package_file_sha256_mismatch` |
| SHA256SUMS 与完整清单不符 | `package_checksums_mismatch` |
| 非确认的字段 | `source_config_field_unsupported` |

其他核心拒绝保留其固定类别，例如 `ledger_already_exists/target_path_already_exists`。失败不通过改实例名、另建账本或清理目标来掩盖。

## controller 与恢复

默认和 prepare-only 都由唯一 `soo-migrate-auto-<run_id>.service` 执行完整链；controller 持两把锁，使用 frozen core 函数，不再套一层 core CLI 争锁。unit 为 `Type=exec`、`RemainAfterExit=yes`、`Restart=no`、`KillMode=control-group`、`TimeoutStopSec=900`。原 SSH 会话或等待进程断开不停止 controller。未设置短 RuntimeMaxSec 强杀整批；核心每项命令和就绪等待本身有界。

前端提交后等待最终回执，最多 24 小时；达到观察期限不会停止迁移，退出 1 并提示 `controller_wait_deadline`，随后用 status 查询。提交命令超时/失败但不能确定是否启动时保留 submitted，返回 `controller_submission_unconfirmed`，不得认为未切换。主进程结束但没有完整回执返回 `controller_ended_without_receipt`。成功还须 systemd `active/exited`、MainPID=0、Result=success、ExecMainStatus=0；submitted/运行中不算成功。

auto 自己的 `submitted/preflighting/preparing/prepared/applying/rolling_back/rollback_failed` 会阻止再启动一批。独立 core 的历史 `prepared` 没有发生源停启或目标安装，因此不一概阻塞，但不会自动应用、改写或删除它们；其实际使用时仍由核心冻结快照防漂移。auto 的 prepare-only 需使用返回的冻结 `apply_command` 完成；core 本身不支持对 prepared 执行 rollback。完成 apply 或已有合法事务 rollback 后，status 和下一次入口读取真实 core 终态。

若 prepared 后源配置已经变化，或转换后源漂移使该 prepared 不能继续，入口不会自动另建交易。需要人工放弃未切换的自动计划时，仅允许以下证据齐全后隔离保全，不能跳过检查：

1. 暂停其他部署控制器，取得 `/run/soo-migrate-auto.lock` 与 `/run/soo-migrate.lock` 两把锁。核对指定 run 的 controller 已退出、MainPID=0、控制组及所有子控制组均无进程；不把前端 SSH 断开当 controller 退出。
2. 核对 run 和核心交易路径、摘要及同版脚本。交易必须仍为 `prepared`，每个实例 `source_touched=false`、`target_touched=false`、`ready=false`、`restored=false`，并没有安装/切换事件。原服务和当前监听仍须由人工独立核验。只要出现 applying、回滚未完成、未知进程或目标安装，就不适用此流程。
3. 将**整个**指定旧 run 目录原样移动到 RUN_ROOT 以外新建的 root `0700` 保全目录，记录移动前后绝对路径和全部文件摘要；保留核心交易目录、原 state、plan、所有配置和备份。不删文件、不改状态、不碰任何账本。
4. 隔离后禁止继续使用旧 apply/rollback 命令。旧命令中的脚本路径已失效，但独立核心交易及其 inputs/backups 仍在，隔离不等于技术撤销；严禁再用同版脚本手动应用该旧计划，也不能补软链接恢复后混用。解除锁后才允许重新发现与准备。此操作是人工审阅后的放弃，不由脚本代做。

如果中断发生在 run 的包复制期间，可能尚无 request/state。此时同样先持两锁并核对 UUID 对应 controller 不存在或已退出且空 cgroup；必须证明还没有该 run 的核心交易和任何服务切换，再原样隔离保全。无法证明就保持阻塞并调查，不能仅因 JSON 不存在就删目录重试。

切换失败沿用核心逆序回滚；`rolled_back` 仍是本次迁移失败。回滚不完整、controller 被 SIGKILL/断电或状态不明均不得重建事务覆盖；检查保留目录并使用同版冻结核心恢复。成功只保证监听、面板同步与进程身份，不代表会话不中断、客户端/Redis/最终计费或性能已独立验收。

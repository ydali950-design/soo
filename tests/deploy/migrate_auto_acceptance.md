# Linux 自动迁移验收

`migrate_auto_acceptance.py` 直接启动已解压的受信任发布包，以真实 systemd 服务、两个回环合成面板和两个协议的独立 Mihomo 客户端验收自动入口。它会在系统路径安装测试实例、创建交易和账本。仅可在由外层有界 systemd 单元独占的 Linux 测试机运行，必须没有其他运行中的 soga 或正在工作的部署控制器。脚本会在每次提交前核对运行中 soga 列表和进程。外层负责另行核对现场既有服务及文件。

## 启动

使用 root、Python 3.9+、systemd 和 cgroup v2。准备真实 Linux soga、Mihomo、解压后的 soo 包和同版仓库中的四个测试脚本。路径必须绝对、无空格、无符号链接，由 root 所有且组和其他人不可写。输出目录必须尚不存在。不要使用 `python -O`。以下变量分别指向准备好的路径。

```sh
python3 -B "$REPO/tests/deploy/migrate_auto_acceptance.py" \
  --package "$PACKAGE" \
  --harness "$REPO/tests/deploy/migrate_acceptance.py" \
  --soga "$SOGA" --mihomo "$MIHOMO" \
  --runner "$REPO/tests/performance_ab/run.py" \
  --auxiliary "$REPO/tests/performance_ab/auxiliary.py" \
  --directory "$NEW_DIRECTORY"
```

包中必须包含 `soo`、`soo-migrate.py`、`soo-migrate-auto.py`、`manifest.json`、`SHA256SUMS`。入口校验与发布渠道的归档身份核验分开，后者由外层执行。夹具不下载软件。合成旧配置显式关闭 `auto_update` 和 `geo_update_enable`，允许 HTTP 回环面板，VMess 指定 `vmess_auth_mode=aead`。两个独立面板都使用节点 42，启用 VMess 源单元，SSR 源单元保持禁用但运行。核心夹具写出的 `unused-template.conf` 仅是本地对照，自动入口不会接收人工 mapping 或目标配置。

## 顺序和判据

| 组 | 必须观察到的结果 |
| --- | --- |
| `bad_package` | 仅把私有副本中 `SHA256SUMS` 的 soo 摘要改成全零。入口返回 `package_checksums_mismatch`，未提交控制单元，原 ELF 不变。 |
| `deferred_file_features` | 两源文件均设置 `forbidden_bit_torrent=true`、`submit_alive_ip_min_traffic=30`，源 unit 有 `After=nss-lookup.target`。先 `--prepare-only`，确认旧服务、配置和账本未改；转换记录明确两项延期，公开 `deferred_features` 排序去重。随后显式 apply、rollback，验证普通 TCP 回显及 NSS 排序保留。此组替代旧 `incompatible_bt`，旧验收记录不改写。 |
| `incompatible_ssr` | SSR 源省略 `ssr_cid_limit`，返回 `ssr_cid_limit_explicit_false_required`，两源均保留原 PID、调用标识、监听和启用状态。 |
| `cold_failure` | VMess 新服务已就绪，SSR 旧服务已停且新进程开始获取节点信息时返回一次 HTTP 503。自动入口退出 1，状态为 `rolled_back`，按 SSR、VMess 顺序恢复。原节点重试返回 `ledger_already_exists`，原交易摘要和服务身份不变。 |
| `success` | 无预制 mapping 完成整批迁移，两新实例启用。重复提交返回 `no_running_soga`，新实例身份不变。执行冻结核心的回滚命令并查询真实交易状态。 |
| `prepare_only` | 省略 VMess 的 `ban_private_ip` 并核实保留原默认 false。仅预检产生 `prepared`，尚未切换，重复自动提交返回 `unfinished_run_requires_attention`。按已核验的冻结命令执行 apply、rollback，再分别核对状态。 |
| `environment_override` | 两个旧配置文件都设为节点 43 和错误合成密钥，源单元通过多行 `Environment=` 提供节点 42 及正确合成密钥。满足下文的环境对照，完成整批切换和显式回滚。 |
| `environment_bt` | 两个旧文件均关闭 BT 禁止且在线 IP 门槛为 0，仅 SSR 环境分别设为 true 和 30。完整切换成功后显式回滚；生成配置不含两字段，转换和状态输出明确延期，原文件和恢复环境保持。 |
| `environment_declaration_drift` | SSR 已按节点 42 启动，仅将该测试单元的环境声明改为 43 并执行 daemon-reload。确认 `NeedDaemonReload=no`、声明为 43、原进程中仍为 42，要求 `source_environment_declaration_mismatch`，两个源均未被重启。 |
| `environment_declaration_removed` | SSR 文件中为节点 43 和错误合成密钥，原进程使用环境中的节点 42 和正确值。仅删除节点环境声明，保留密钥与测试机器元数据，再执行 daemon-reload。确认新声明与原进程不一致，要求 `source_environment_declaration_mismatch`，拒绝前后均能正常回显。 |

各组使用新实例、端口和目录。预检拒绝组在拒绝前后验证原业务，冷失败组在切换前和恢复后验证原业务，成功切换组在切换前、切换后和恢复后分别验证两协议。每次探测用独立 Mihomo 通过同一 SOCKS TCP 会话校验 32 和 65,536 字节两次完整回显及序号。根据实际记录统计次数。SSR 同时验证 TCP、UDP 监听属于预期进程，业务验证仅覆盖 TCP。无公网、UDP 载荷、跨机 Redis、生产扣量或无缝保留原连接的结论。

## 环境对照

环境组只在各自原单元中设置合成值，未修改主机全局环境。以测试机 systemd 252 为基准，VMess 仅设置 `MEMORY_PRESSURE_WATCH`，SSR 同时设置 `MEMORY_PRESSURE_WATCH` 和 `MEMORY_PRESSURE_WRITE`，两者都附加测试自定义元数据。若主机另外给 VMess 自动注入 WRITE，该组会因测试条件不同而拒绝。文件中的 `soo_allow_http_loopback=true` 必须保持，源环境中同名 false 不能改动目标专属设置。目标配置和单元均不得复制这些机器元数据。

读取测试 PID 的真实环境并比对合成值，额外证据仅记录指定字段名和摘要。检查交易中的进程、声明和有效配置摘要；`environment_override` 只从环境更新 `node_id` 和 `webapi_key`，`environment_bt` 只从 SSR 环境读取上述两项延期字段。回滚时独立检查恢复进程的环境值和有效配置摘要，完整环境中的进程标识允许改变。拒绝组同一进程的原始环境摘要应保持不变。合成密钥不得出现在计划、运行或交易状态及转换记录正文中。原始配置和备份仍按私有资料保护。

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

BT 只接受 `true/false`；门槛只接受非空 ASCII 十进制，全部为 0 视为未启用，不通过整数转换附加范围。测试包括 6,000 位十进制和全零串、两协议的原文件开启/有效环境关闭及反向、环境独有字段、双层非法值拒绝、Redis TCP 限制不能由环境关闭而放行。实际调用 `convert_config` 时读取私有合成文件和短生命周期 Python 子进程的真实 `/proc` 环境，再核原文件字节和记录不变。该子进程仅用于环境取值，不运行 soga/soo，不访问面板、Redis 或网络。

模块检查还验证跨实例 `deferred_features` 排序去重且只含固定 `field/action`；NSS 检查通过原 `unit_file_compatible` 和 `unit_bytes` 确认只保留 `After=nss-lookup.target`，不放宽 `Wants` 或无关依赖。输出单行 JSON 包含 `valid/checks/count/core_sha256/auto_sha256`，只有全部检查成功才写 `valid=true`；输入摘要结束时再次核验。此命令也只在 Linux 上执行，本机和 CI 仅做静态检查。

默认辅助文件检查先确认模块中的四个精确默认路径，再仅在已导入模块进程内将 `DEFAULT_AUXILIARY` 映射到 `/run` 私有目录，并在 `finally` 恢复。不访问或修改实际 `/etc/soga` 文件。检查仅 `-c` 不会伪造成原 argv 已含四旗标，缺失默认文件能冻结且后续出现会被拒绝，显式缺失仍拒绝；注释和空行可以接受，活动规则、无效编码、控制符、可写权限、硬链接、符号链接和 FIFO 拒绝。已有文件的内容变化即使仍为注释也不能通过冻结核验。真实 soga 的默认加载及完整交易由独立 Linux 服务场景验收，此模块不代替实际迁移。

两延期动作固定为 `disable_bt_filter` 和 `disable_online_ip_threshold`，未启用值仍记录 `remove_explicit_inactive_field`。这些检查证明迁移明确披露功能缺项、普通转发与回滚保持；不证明产品已实现 BT 拦截或在线 IP 上报门槛。历史版本对 BT 开启的拒绝记录保留原结论。

## 证据与清理

查看 `status.json`、每组的 `result.json`、`attempt.json`、`cli-*.stdout` 和 `cli-*.stderr`。已提交的控制单元需同时具备匹配的请求、完成回执、退出码、空控制组及 `--status` 结果。查询自身退出 0 与迁移成功分开核对。保留核心交易初始状态与手动切换后的状态快照。全组完成、输入摘要不变、清理无误才会返回 0 和 `valid=true`。第一处未符合预期的结果即停止，失败目录不得重用。

单次命令等待上限 900 秒，超时后终止前台观察器或向独立核心发送 SIGTERM，并额外等待最多 360 秒收集输出。清理前每个新控制单元另有 360 秒等待完成回执和空控制组。仍不能确认时记录 `defer_units` 并交由外层复核，不抢停处于切换中的服务。正常清理只释放已核实本组身份的控制单元，停止本组测试实例、客户端和面板，删除夹具创建的旧服务单元文件。保留新实例禁用状态及其文件、release、账本、账号、运行目录和交易备份。所有结果目录应保持 root 私有。

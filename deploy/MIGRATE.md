# 将运行中的soga实例迁移为soo

`soo-migrate.py`用于Linux systemd主机。新的程序文件、配置目录和服务统一使用soo；原soga程序和配置保留用于回滚。一次处理本机全部被识别的运行中soga实例，先全量检查，再逐实例切换，失败逆序恢复本批已触碰的实例。

自动入口按已核验的规则生成[soo配置](../docs/FLAT_CONFIG.md)，原配置不改写。转换报告分别记录用户已允许延期的功能和目标运行方式差异；其他未知或未支持的设置拒绝转换。节点身份、账本及非幂等计费语义保留。切换会中断该实例已有连接。

## 单命令自动迁移入口

公开[Release](https://github.com/ydali950-design/soo/releases)提供固定版本的`soo-install.sh`和Linux x86_64 GNU迁移包，不需要GitHub登录。使用对应Release正文中的一条完整命令：先完整下载安装脚本并验证其SHA256，再执行；脚本内固定包URL和包SHA256，下载完成后才在root专用目录解包。源码中的`deploy/soo-install.sh`是发布模板，不能直接执行。

默认执行会读取本机全部运行中soga的systemd服务和实际配置，生成soo映射、整批预检与备份，再切换。无需逐个手填面板、密钥和节点ID。只支持Linux x86_64 glibc、Python 3.9+、systemd、cgroup v2；不安装依赖，也不提供ARM或Windows包。仅下载时运行`bash soo-install.sh --download-only`，仅预检运行`bash soo-install.sh --prepare-only`。

**迁移和soo运行均不需要soga授权码。** 安装器不会要求填写或验证该授权码；源配置的`soga_key`可以不存在或为空，存在时会从生成配置中移除。原面板密钥`webapi_key`自动保留，用于节点和用户同步，它不是soga授权码。旧soga配置只作为回滚备份保留；旧程序的运行条件不属于soo授权要求。

自动转换只处理已核验的配置语义，以下是主要边界；完整规则见[自动入口合同](soo-migrate-auto.schema.md)：

- 原服务必须直接传入`-c`，满足下文的systemd服务要求。四个辅助参数`-b`、`-w`、`-r`、`-d`可以显式传入，也支持标准默认文件`/etc/soga/blockList`、`/etc/soga/whiteList`、`/etc/soga/routes.toml`、`/etc/soga/dns.yml`。黑白名单仅接受空文件或整行`#`注释；路由和DNS有效内容复制后交产品完整检查。默认文件缺失会冻结缺失状态，随后出现文件即拒绝切换。省略参数时，停旧前必须在独立、非root、无网络的临时根目录中运行冻结源二进制的`-h`，验证实际默认路径一致。隔离设施不足、帮助不兼容或路径不一致时拒绝，不用二进制哈希白名单猜默认值。普通机器环境变量不按固定名单拒绝，运行元数据不复制到soo。
- 源服务的`Environment=`可提供已识别业务配置，按原进程实际值读取；节点和密钥的环境覆盖已在固定soga上分别实测。有效声明与进程业务环境必须一致，声明已更改或删除但进程仍用旧值时拒绝。非空声明使用支持JSON输出的`busctl`读取systemd实际数组，不猜显示文本转义。`EnvironmentFile`、`PassEnvironment`、`UnsetEnvironment`、drop-in及未核验的全局业务环境来源仍不自动迁移。
- 环境值为空不回退到文件；无法无损写入目标配置的边缘空白或控制字符明确拒绝。源环境不能激活soo专属扩展。不能只凭尚未独立验证的环境覆盖关闭原文件启用或缺省启用的不支持功能，然后声称已经兼容。
- `random_interval_range`缺省或`0/10`转为soo固定同步周期；日志缺省、空、`false`或`/etc/soga/`转入systemd journal。原同步/上报周期数值保留，原日志目录、轮转和外部采集不自动搬迁。自定义日志目录及其他随机区间仍拒绝。
- DNS保留`default_dns/dns_strategy/dns_cache_time`，支持产品已实现的四种地址族策略、上游及规则格式。缓存分钟值合法范围`0..525600`，迁移不移除`10`或改写`0`；`0`的运行语义由产品版本定义，不声明为关闭缓存。域名嗅探仅在黑白名单无活动规则且未启用重定向/包审计的组合下省略，并记录差异；不能据此宣称已实现域名嗅探。
- VMess接受原`vmess_auth_mode=aead/auto`或缺省，目标只支持AEAD，面板必须下发裸TCP和`alterId=0`；旧式MD5客户端不兼容，显式`md5`拒绝。SSR仍要求明确`ssr_cid_limit=false`及受支持的加密/协议/混淆组合。Trojan按核心支持的TLS证书组合检查，本轮自动迁移黑箱验收不覆盖Trojan。
- BT禁止继续延期。合法`forbidden_bit_torrent=true`从生成配置中移除，公开结果的`deferred_features`明确列出；原文件中的启用状态不能被环境覆盖隐藏，无效值仍拒绝。
- 在线IP上报门槛`submit_alive_ip_min_traffic`保留有效配置中的合法原值；原文件和环境覆盖两层都必须是非空ASCII十进制，允许前导零，最大为`18014398509481983`（`u64::MAX / 1024`）。单位为KB，`1 KB = 1024`字节，缺省或`0`关闭门槛并保留soo原30秒周期；非零时按`submit_interval`内用户上传与下载之和判断，达到门槛才上报周期采样时仍有准入连接的IP，下一空窗口不沿用上个窗口流量。采样前已经全部断开的短连接仍计费，不保留历史IP。超限和非法值在停旧服务前拒绝，合法环境值不能隐藏原文件错误。其他未知或未支持行为仍拒绝。原配置不含`ban_private_ip`时补`false`，监听地址保留源进程实际范围。
- 继续沿用原面板、密钥、节点和受支持的限制。IP、速度或旧连接组Redis启用且缺少`soo_redis_namespace`时，按面板地址确定命名空间；同一站点必须使用一致地址。soo与soga的Redis数据不兼容，其他主机仍运行soga时不能声称跨两种软件共享限额；脚本无法核验其他主机或不同域名是否为同一面板。

原始文件不改写。生成配置和完整冻结包存放于`/var/lib/soo-migrate-auto/<run-id>/`，权限仅root可读。控制器由systemd托管，SSH断开不会终止它；终端观察器等待实际终态。默认执行只有`state=applied`且控制单元成功退出才返回成功；仅预检的成功状态为`prepared`，状态查询退出0只代表查询完成。失败时返回具体固定错误原因；发生切换后的失败由原迁移核心逆序回滚，无法确认恢复的状态阻止后续新批次。

结果包含实际`run_directory`、`controller`、`transaction`、`plan_sha256`以及适用状态的`apply_command`或`rollback_command`。`deferred_features`记录BT功能延期，`runtime_changes`记录固定周期、journal日志、AEAD客户端要求及无效嗅探省略；DNS设置原样保留；仅输出字段与固定动作，不输出配置值。失败的`diagnostic`定位阶段、源服务、文件角色及检查项，可确定的配置冲突会集中列出。回滚必须执行结果内的冻结脚本，不能换新版。如果SSH在结果输出前断开，在`/var/lib/soo-migrate-auto/`读取对应目录的`request.json`、`state.json`，确认控制器和模式后，使用该目录冻结包的入口查询：

```sh
python3 -I -B /var/lib/soo-migrate-auto/<run-id>/package/soo-migrate-auto.py \
  --status /var/lib/soo-migrate-auto/<run-id>
```

`<run-id>`替换为现场实际目录名，不要重新下载运行来代替查询。`--prepare-only`会留下可审阅事务，重复自动执行会拒绝，使用结果中的`apply_command`继续；原人工核心独立生成且尚未触碰源服务的`prepared`事务不会因此被删除或自动执行。迁移后的重复运行不会重启已有soo；原soga已无运行实例时返回`no_running_soga`。

下文保留显式映射的人工工作流，适用于需要先审阅整理配置的场景。自动预检的拒绝不表示可以跳过兼容审查。

## 运行前

需要root、Python 3.9或更新版本、支持`Type=exec`的systemd、cgroup v2，以及对应CPU架构的Linux soo二进制。使用随交付包提供的SHA256校验值，不根据程序显示的版本号判断是否同一构建。现有服务、配置或账本冲突会阻止迁移；此脚本不是已运行soo实例的升级器。

从可信位置获取脚本和程序，以root在受控目录（例如`/root`）解压，进入实际的`soo-linux-x86_64-migration-…`包目录。以下命令在同一个Bash会话执行；路径和文件名不得含空格，不要把包放在其他用户可写的目录。先核对文件：

```sh
sha256sum -c SHA256SUMS
SOO_PACKAGE=$(pwd -P)
SOO_SHA=$(python3 -c 'import json; print(json.load(open("manifest.json"))["binary_sha256"])')
sudo python3 "$SOO_PACKAGE/soo-migrate.py" inspect --output /root/soo-mapping.json
```

在源码仓库使用`deploy/soo-migrate.py`。`inspect`读取实际systemd服务和进程，不停服务；只将实际可执行文件末级名称为`soga`的进程纳入来源范围。生成映射中的`instance`和`config`为空，必须填写新的soo实例名和已经审阅的soo配置绝对路径；不能把空模板直接用于切换。

## 为每个实例准备配置

从[VMess示例](../examples/soo.conf)、[SSR示例](../examples/soo-ssr.conf)或[Trojan示例](../examples/soo-trojan.conf)整理。按原实例填入相同面板、节点ID和协议；端口仍由面板下发，账本使用程序默认路径。监听范围必须沿用原实例：原来只监听特定地址或IPv4时，不能因省略`listen`扩大为默认IPv4/IPv6通配监听。原配置中的PROXY、Redis、超时和限额必须逐项确认。

密钥使用配置内`webapi_key`或受限环境文件，不放在命令行。脚本不执行环境文件中的shell代码。配置、环境文件与备份都含敏感信息，保留在root控制的目录，不上传GitHub。

证书、私钥、显式网络资源及账本输入路径必须使用绝对路径。目标服务启用`ProtectHome=true`，证书和私钥不复制，必须放在soo可读且不在用户家目录的受控位置。`soo_routes/soo_dns_rules/soo_geosite/soo_geoip` 会复制为事务及目标私有文件；不要求源文件对soo用户开放，也不要预先创建目标`/etc/soo/<instance>/`目录。

原soga黑白名单`-b/-w`仍只允许空白与完整注释行。非空`-r/-d`保留并复制；人工目标已指向不同辅助文件时拒绝，不能静默丢弃原规则。所有配置与资源必须通过`soo check --migration-compat`；启用路由每项必须明确`health_check=false`，缺省或true拒绝，禁用空表允许。出口只支持已实现的direct/redirect。目标固定开启`soo_soga_route_compatibility=true`，运行中重载继续执行该限制。源Geo默认位置未核实，不自动猜路径。

TCP连接数和独立Redis TCP组、DNS三字段、路由/DNS远程URL及Geo更新设置保留。TCP按独立Redis地址和DB分组，不生成面板TCP namespace；不同DB不共享该限额。TCP使用soo独立键格式，与soga混跑不共享TCP配额。原文件和有效环境网络值分别检查。远程资源在预检时实际读取，要求HTTP 200且限制重定向、不发送Referer、不允许HTTPS降级；只冻结URL，不冻结响应，后续有效响应仍能更新策略。原配置文件与进程环境不被改写。

原配置涉及BT识别、SSR设备数限制、在线IP上报门槛或旧PROXY字段时，先阅读[已核验的配置语义与差异](../docs/SOGA_CONFIG_SEMANTICS.md)。相同字段格式不代表功能等价，删除不支持项也不代表原功能已迁移。

映射文件结构如下；`source_unit`必须取自`inspect`的实际结果，示例不表示你的主机一定使用该单元名：

```json
{
  "schema_version": 1,
  "instances": [
    {
      "source_unit": "soga.service",
      "instance": "node-a",
      "config": "/root/soo-reviewed/node-a.conf",
      "environment_file": "/root/soo-reviewed/node-a.env"
    }
  ]
}
```

`instance`使用小写字母、数字和单连字符，1–48字符。一个实例对应一个soo配置；映射必须覆盖全部运行中soga实例。三份协议示例默认使用`soo_webapi_key_env=SOO_PANEL_KEY`；对应环境文件填写无引号的`SOO_PANEL_KEY=实际密钥`，root拥有且权限0600。启用Redis环境变量时也需填入对应实际值。只有配置不引用任何环境变量、且已使用内联密钥时，才将`environment_file`设为`null`。不要把示例值原样上线。

同一面板的地址拼写必须保持一致。不同域名是否指向同一站点、其他主机是否同时运行相同节点，需要管理员核实；本机脚本不能保证识别这些重复部署。

迁移期间不要由其他脚本或管理员修改相关服务、配置或账本。迁移锁只约束本工具，无法对任意外部操作提供原子互斥。

## 整批预检

审阅并保存映射后执行。结果文件含事务位置，不含密钥；只在退出码为0且`state=prepared`时继续：

```sh
sudo python3 "$SOO_PACKAGE/soo-migrate.py" prepare \
  --binary "$SOO_PACKAGE/soo" \
  --sha256 "$SOO_SHA" \
  --mapping /root/soo-mapping.json > /root/soo-prepare-result.json
cat /root/soo-prepare-result.json
```

预检冻结二进制、原服务与文件身份、目标配置和映射，建立root专用事务目录，返回`transaction`和`plan_sha256`。没有返回成功，不执行下一步。保留当前完整包（尤其是这份脚本的原始字节）、结果文件和整个事务目录；后续apply和rollback使用同一版本，不能换用新版脚本。事务格式版本相同也不保证不同脚本版本的单元模板相容。

首次安装会创建缺失的专用soo用户、组和状态目录；已有项只校验，不擅改权限。新建共享目录及账号会保留，不在回滚时删除。新二进制放在`/opt/soo/releases/<sha256>/soo`，避免覆盖其他正在运行的soo程序。

脚本只支持已能明确核实的服务启动方式。未知参数、未支持的环境来源、声明与活动进程业务环境不一致、未完成daemon-reload、非systemd soga进程、复杂服务钩子、配置漂移、重复节点和既有账本均会阻止操作。已有soo进程使用TOML配置时，此工具也会拒绝继续，避免无法核实其节点与账本冲突；这不影响产品本身支持TOML。`soo check`通过代表本次配置及已加载的网络资源有效，不等于面板和真实代理已经验收。

## 执行切换

使用预检返回的两个值。建议通过systemd运行，避免SSH断开中断操作；`soo-migrate-apply-001`是本次操作单元名，再次操作时换成新的名称。

```sh
SOO_TX=$(python3 -c 'import json; p=json.load(open("/root/soo-prepare-result.json")); assert p["state"]=="prepared"; print(p["transaction"])')
SOO_PLAN_SHA=$(python3 -c 'import json; p=json.load(open("/root/soo-prepare-result.json")); assert p["state"]=="prepared"; print(p["plan_sha256"])')

sudo systemd-run --unit=soo-migrate-apply-001 --remain-after-exit \
  --property=Type=exec --property=TimeoutStopSec=180 \
  /usr/bin/python3 "$SOO_PACKAGE/soo-migrate.py" apply \
  --transaction "$SOO_TX" \
  --plan-sha256 "$SOO_PLAN_SHA"

sudo journalctl -u soo-migrate-apply-001 --follow

sudo systemctl show soo-migrate-apply-001 \
  --property=ActiveState,SubState,Result,ExecMainCode,ExecMainStatus
```

`systemd-run`返回只表示任务已提交。等待日志中的最终JSON结果，并核对控制单元的`ActiveState=active`、`SubState=exited`、`Result=success`和`ExecMainStatus=0`，才能确认脚本完成；`journalctl --follow`可用Ctrl-C退出查看，退出查看不会停止迁移。180秒是systemd停止任务时的等待上限，不是多实例回滚完成的保证；若超时或被强制终止，用原事务执行下方回滚，不重新提交新一批迁移。

确认控制单元已经完成后，可执行`sudo systemctl stop soo-migrate-apply-001`移除其保留状态；这只停止本次迁移控制单元，不是业务实例。

新服务名为`soo@<instance>.service`，配置位于`/etc/soo/<instance>/soo.conf`。脚本先确认原进程、控制组和监听停止，再启动新服务；只在本次soo进程监听及面板同步通过后切换开机启用状态。原本disabled但正在运行的soga同样迁移；迁移成功后所有新soo单元均enabled，回滚才恢复各原服务之前的启用状态。

成功后仍需用客户端实际验证TCP、SSR原生UDP、线路可用性和面板流量增量。脚本的监听与同步检查不替代端到端代理测试，也不证明Redis共享限额已联网生效。

## 回滚

若SSH已重连，进入原包目录重新执行`SOO_PACKAGE=$(pwd -P)`，再使用上节仅读取原`/root/soo-prepare-result.json`的两行命令恢复`SOO_TX`和`SOO_PLAN_SHA`。不要重复inspect或prepare覆盖原结果；映射文件也不会被inspect覆盖。

```sh
sudo python3 "$SOO_PACKAGE/soo-migrate.py" rollback \
  --transaction "$SOO_TX" \
  --plan-sha256 "$SOO_PLAN_SHA"
```

脚本按逆序先停止soo、确认释放后再恢复原soga运行与开机启用状态。若新进程未确认停止，不启动旧实例，避免同节点双跑。`applied`、`applying`、`rolling_back`或`rollback_failed`状态可用同一回滚命令恢复；不要另建一批事务掩盖未完成操作。先读取原事务的`state.json`确认状态。`apply_failed_rolled_back`表示本次切换失败但自动回滚已经完成，此时不应重复回滚；`prepared`尚未切换，`rolled_back`已恢复，两者均拒绝rollback。

尚未通过就绪检查的目标在自动重启或进程退出期间，回滚会在15秒观察预算内重新读取身份；只有完整进程身份校验通过，或已确认无进程且处于允许的停止/重启等待状态，才提交停止。参数、UID、文件和进程树异常仍拒绝；持续身份不符返回`target_stop_identity_deadline`。停前复核发生变化时重新观察，停止后及恢复旧源前均核对已知控制组与监听释放。15秒仅是身份观察预算，系统服务命令仍有自己的超时，不能作为整个回滚的完成时限。

新产生的soo账本保留。不要删除账本、覆盖旧快照或自动处理`quarantined`来消除告警；上报结果未知时必须先与面板核对。原soga文件未被脚本改写，备份也不会自动覆盖管理员之后修改的文件。

## 验证范围

已在Debian 12 x86_64、systemd 252主机上，使用独立临时systemd实例与合成回环面板，通过五组实际迁移验收及13项解析/身份检查；24次Mihomo会话完成48次TCP回显。原有节点未切换。详细范围、失败修复过程和未覆盖项目见[验收记录](../docs/SOO_MIGRATION_ACCEPTANCE.md)。

历史公开包`migration-20270101.1`的自动入口另通过六组完整Linux验收、28次TCP会话及八项解包检查，源码和包身份、业务数量与未覆盖范围见[自动迁移验收](https://github.com/ydali950-design/soo/blob/main/docs/SOO_AUTO_MIGRATION_ACCEPTANCE.md)。两轮测试分别统计，不能视为独立功能数相加。环境兼容能力不适用于该旧包；后续环境验收见[环境迁移验收记录](https://github.com/ydali950-design/soo/blob/main/docs/SOO_ENVIRONMENT_MIGRATION_ACCEPTANCE.md)。本轮新增默认配置兼容的身份与验证结果以对应Release为准，不套用历史验收。

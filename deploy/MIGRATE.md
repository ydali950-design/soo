# 将运行中的soga实例迁移为soo

`soo-migrate.py`用于Linux systemd主机。新的程序文件、配置目录和服务统一使用soo；原soga程序和配置保留用于回滚。一次处理本机全部被识别的运行中soga实例，先全量检查，再逐实例切换，失败逆序恢复本批已触碰的实例。

这不是把soga名称全局替换成soo。两者存在尚未等价的功能，原soga配置必须先整理为[soo配置](../docs/FLAT_CONFIG.md)。脚本不删除不支持的字段，不调整节点身份，不清空账本，也不自动重发计费。切换会中断该实例已有连接。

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

证书、私钥、路由及显式账本路径必须使用绝对路径，防止配置复制后改变相对路径含义。目标服务启用`ProtectHome=true`，证书及路由不能放在`/root`或用户家目录；应放在soo可读的独立受控位置。脚本不会复制这些外部文件，也不能预先创建目标`/etc/soo/<instance>/`目录。原soga的黑白名单、路由和DNS附加文件非空时，脚本会停止并要求先处理差异，不把它们当作soo格式直接复制。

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

脚本只支持已能明确核实的服务启动方式。未知参数、环境覆盖、非systemd soga进程、复杂服务钩子、配置漂移、重复节点和既有账本均会阻止操作。已有soo进程使用TOML配置时，此工具也会拒绝继续，避免无法核实其节点与账本冲突；这不影响产品本身支持TOML。`soo check`通过只代表本地配置可解析，不等于面板和真实代理已经验收。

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

新产生的soo账本保留。不要删除账本、覆盖旧快照或自动处理`quarantined`来消除告警；上报结果未知时必须先与面板核对。原soga文件未被脚本改写，备份也不会自动覆盖管理员之后修改的文件。

## 验证范围

已在Debian 12 x86_64、systemd 252主机上，使用独立临时systemd实例与合成回环面板，通过五组实际迁移验收及13项解析/身份检查；24次Mihomo会话完成48次TCP回显。原有节点未切换。详细范围、失败修复过程和未覆盖项目见[验收记录](../docs/SOO_MIGRATION_ACCEPTANCE.md)。

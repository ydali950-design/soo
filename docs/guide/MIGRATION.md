# 从 soga 迁移

[文档首页](../README.md) · [安装](INSTALL.md) · [参数](CONFIGURATION.md) · [运维](OPERATIONS.md)

迁移工具用于将本机正在运行的 soga systemd 实例切换为 soo：自动发现实际配置，整批检查和备份，然后逐实例切换；失败时逆序恢复本批已触碰的实例。原程序与配置保留用于回滚。切换会中断该实例已有连接。

**此入口不升级已经运行的 soo，也不适用于没有 soga 的全新服务器。** 全新安装及现有 soo 升级分别看安装页和运维页。

## 先确认版本范围

本页公开安装命令固定为 [`migration-20270102.2`](https://github.com/ydali950-design/soo/releases/tag/migration-20270102.2)，属于预发布：

- 已包含在线 IP 上报门槛，以及尚未就绪目标处于重启时的回滚修复。
- **不包含主线新增的独立 TCP 配额、DNS 规则及网络资源迁移增强。** 依赖这些能力的部署不要运行下面的旧包命令；主线新包尚未发布，源码安装见[安装页](INSTALL.md)，当前迁移细节见[源码迁移说明](../../deploy/MIGRATE.md)。
- 不声称能自动迁移所有 soga 版本、启动方式或配置。以该 Release 的支持范围和实际预检结果为准。

## 环境要求

需要 Linux x86_64 glibc、root、Python 3.9+、systemd、cgroup v2 和 curl。安装器不负责安装这些依赖，没有 ARM/Windows 包。源服务必须符合迁移检查的启动与配置要求。

soo 不需要 soga 授权码。源配置中的 `soga_key` 不复制到目标配置；面板密钥 `webapi_key` 会保留，继续用于节点同步。

BT 禁止目前未实现：该版本迁移允许延期这项能力，并在 `deferred_features` 披露。其他不支持的配置会停止迁移，不能通过删除错误字段来假装兼容。

## 单命令迁移

确认上述旧包范围适用后，在目标服务器以 root 执行。命令中的 URL 与摘要来自该 Release，可在执行前核对发布页面：

```bash
SOO_SCRIPT=$(mktemp /root/soo-install.XXXXXX) && curl --disable -fL --proto '=https' --proto-redir '=https' https://github.com/ydali950-design/soo/releases/download/migration-20270102.2/soo-install.sh -o "$SOO_SCRIPT" && printf '%s  %s\n' '0586cade49b80ae161637ec0a6f07efcf1a852057e4199ed4fa241ac941c5591' "$SOO_SCRIPT" | sha256sum -c - && bash "$SOO_SCRIPT"
```

它先下载并校验脚本，再校验迁移包，随后自动发现、预检、备份、切换。`Verified package` 仅表示下载包校验通过；迁移完成要看最终 JSON。不要直接执行仓库里的 `deploy/soo-install.sh`，那是尚未填入固定包地址与摘要的发布模板。

想先检查而不切换，将上面命令最后的 `bash "$SOO_SCRIPT"` 改成 `bash "$SOO_SCRIPT" --prepare-only`；只下载则改成 `bash "$SOO_SCRIPT" --download-only`。**应在首次执行前改好**，不要先运行默认迁移再追加模式。

## 如何判断结果

先确认控制器进程已结束、控制组内没有进程，不能仅凭输出里出现某条命令就执行它。该固定版本成功的准备或应用要求结果中 `terminal=true`、`controller_active_state=active`、`controller_sub_state=exited`、`controller_result=success`、`controller_exit_status="0"`。`active/exited` 表示 systemd 保留成功状态，不表示进程仍在运行；`terminal` 检查包含主进程和控制组进程已经结束。控制器正在切换或回滚时，不并发执行新的 apply 或 rollback。

| 输出 | 含义与下一步 |
| --- | --- |
| `state=applied`，满足上述完成条件 | 迁移已应用；继续用真实客户端验证通信与面板上报 |
| `state=prepared`，满足上述完成条件 | 仅预检和准备完成；审阅结果后使用输出的 `apply_command`，不要重新运行整套自动入口 |
| `state=rolled_back` | 已回滚恢复，可能来自失败恢复或主动回滚；核对原服务及通信，不重复执行回滚，也不算当前正在使用 soo |
| `state=rollback_failed` | 恢复尚未完成，`terminal=false`；先查控制器与故障，确认退出后使用该交易的冻结回滚命令排障恢复 |
| `reason` 非空或失败状态 | 保存完整脱敏结果，按原因定位；不要把观察器退出 0 当作迁移成功 |
| `rollback_command` | 该次交易对应的冻结回滚命令；运行中也可能出现此字段，须先确认控制器已退出，再按需执行，不自行拼接事务标识 |
| `acceptance=listener_and_panel_sync_only` | 自动验收只确认监听和面板同步，不代替真实代理流量、性能或最终账户扣费验收 |

`runtime_changes` 列出与原 soga 不同的运行方式，`deferred_features` 列出延期功能。自动成功后仍应检查所用协议的 TCP/UDP、授权与计费，并保存该次结果。

## SSH 断开或终端没有最终结果

控制器由 systemd 托管；SSH 断开不代表它已经停止。先按实际 `run_directory` 查询，不要重复迁移。

以下在 Bash 中输入该次结果给出的完整 `run_directory`，然后调用该目录内的冻结入口：

```bash
read -r -p '输入本次迁移的 run_directory: ' SOO_RUN_DIR
python3 -I -B "$SOO_RUN_DIR/package/soo-migrate-auto.py" --status "$SOO_RUN_DIR"
```

从状态结果取得实际 `controller` 后查看其运行身份：

```bash
read -r -p '输入状态结果中的 controller: ' SOO_CONTROLLER
systemctl show "$SOO_CONTROLLER" --property=ActiveState,SubState,MainPID,ControlGroup,Result,ExecMainStatus
```

`MainPID` 和 `ControlGroup` 来自 `systemctl`，不是状态 JSON 的同名字段。进程结束时 `MainPID` 应为 0；`ControlGroup` 路径仍可能显示，关键是组内无进程，不要求路径字符串为空。若 `terminal=false` 且原因需要人工恢复，先核清实际进程状态再处理，不绕过仍在进行的交易。

如果尚未拿到输出，按[详细迁移说明](../../deploy/MIGRATE.md)核对 `/var/lib/soo-migrate-auto/` 中对应目录的 `request.json`、`state.json` 和控制器，不能随意选一个历史目录。发生故障后保留配置、账本、交易与备份，不重建空账本。

## 常见拒绝原因

| 原因或情况 | 处理方向 |
| --- | --- |
| `file_untrusted` | 检查具体文件角色、所有者、写权限、普通文件属性及链接数；不代表一律是 root 权限不足，勿执行全目录 `chmod 777` |
| `no_running_soga` | 没有识别到运行中的源 soga；已迁移的 soo 使用升级流程 |
| `ledger_already_exists` | 目标已有账本身份，防止误覆盖；先核对已有交易和节点，不删库重试 |
| 源配置或服务布局不支持 | 读取该版本的具体原因；环境变量、辅助文件、协议和服务启动方式均需实际核验 |
| 旧包移除了某些字段 | 新二进制不会自动从旧备份恢复配置；核对原配置后再填写，保持原账本路径 |

回滚使用该交易输出的 `rollback_command`，不能换成后来下载的新脚本。所有字段、状态和人工映射流程见[详细迁移说明](../../deploy/MIGRATE.md)；固定旧包的行为以[该版本文档](https://github.com/ydali950-design/soo/blob/migration-20270102.2/deploy/MIGRATE.md)为准。

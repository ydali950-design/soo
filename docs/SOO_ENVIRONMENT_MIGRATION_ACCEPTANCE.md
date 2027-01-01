# 环境配置迁移验收

当前状态：22 项配置行为探测、环境边界检查、十组 Linux 自动迁移全流程和发布后匿名下载验证均通过。公开下载与隔离迁移分别验收，未切换测试机原节点。

## 配置行为证据

在既有 Linux 测试机的新隔离目录运行合成面板和独立 soga 子进程。原四个服务的 PID、启动身份、状态和六份文件摘要核对一致。未访问生产面板，未改变全局 systemd 环境。

环境：Linux x86_64、Python 3.11.2、systemd 252.39。固定 soga 文件 SHA256：`4fd75e0d1d6771952adbc4ae6328de7362540a5f776648f323b6321c7b8e4945`。

每种协议分别执行下面 11 项，共 22 项。所有节点和密钥均为合成测试数据。请求接收端记录路径和密钥是否一致，不记录密钥值。

| 配置情形 | VMess 与 SSR 的实际观察 |
| --- | --- |
| 只用配置文件 | 请求节点 42，密钥匹配 |
| 文件节点 42，环境 `node_id=43` | 请求节点 43 |
| 文件节点 43，环境 `node_id=42` | 请求节点 42 |
| 文件不含节点，环境 `node_id=42` | 请求节点 42 |
| 文件密钥正确，环境密钥不同 | 请求密钥不匹配 |
| 文件密钥不同，环境密钥正确 | 请求密钥匹配 |
| 文件不含密钥，环境密钥正确 | 请求密钥匹配 |
| 增加两项压力监测元数据 | 请求节点和密钥与基线一致 |
| 环境 `node_id` 为空 | 进程退出 1，无请求 |
| 环境 `webapi_key` 为空 | 观察四秒未收到请求，停止前进程仍存活 |
| 环境密钥前后增加空格 | 收到请求，密钥不匹配 |

由此确认这两个精确业务键的环境值覆盖文件值，空值不能回退；已观察到的 `webapi_key` 边缘空白不能自动裁剪。本记录不证明其他所有配置键或所有 soga 版本的覆盖规则，也不是代理吞吐验收。

## systemd 接口核对

已读取官方 D-Bus 与 busctl 接口说明，并在测试机只读验证：

- `Manager.GetUnit` 返回 `type=o`、一个 object path；路径使用实际返回值，不自行编码单元名。
- `Service.Environment` 返回 `type=as` 的字符串数组；不根据 `systemctl show` 的显示文本猜测引号或转义。
- `systemctl show` 的 `NeedDaemonReload` 字段在该主机可用。

参考：[systemd D-Bus](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html)、[busctl](https://www.freedesktop.org/software/systemd/man/latest/busctl.html)。

## 新版迁移回归

首次完整运行 174.807626218 秒，十组全部通过。使用独立临时 systemd 实例、真实 soga/soo/Mihomo 和合成回环面板，原节点未参与切换。32 次 CLI 中 22 次退出 0、10 次预期退出 1；32 份 stdout 都是单行 JSON，与记录摘要及状态一致，stderr 全为空。状态查询退出 0 不等同于迁移成功。

| 场景 | 实际结果 |
| --- | --- |
| 损坏包 | `package_checksums_mismatch`；未提交控制单元，源业务保留。 |
| 文件启用 BT | `forbidden_bit_torrent_unsupported`；停旧前拒绝。 |
| SSR 缺失设备限制开关 | `ssr_cid_limit_explicit_false_required`；未忽略原默认功能。 |
| 第二实例冷启动失败 | 通过合成面板 HTTP503 触发，整批恢复为 `rolled_back`；重复迁移以 `ledger_already_exists` 拒绝。 |
| 正常自动迁移 | 两实例完成切换和 TCP 回显；重复运行以 `no_running_soga` 拒绝，再使用冻结核心成功回滚。 |
| 仅预检 | 源服务保持，重复提交以 `unfinished_run_requires_attention` 拒绝；冻结 apply/rollback 成功。 |
| 环境覆盖 | 两源文件节点和合成密钥都与实际不同，使用 `Environment=` 中生效的节点 42 与密钥完成新 soo 通信并恢复旧 soga。目标未复制机器元数据、未受 soo 专属环境值覆盖。 |
| 环境启用 BT | 文件关闭、SSR 环境开启时以 `forbidden_bit_torrent_unsupported` 拒绝，旧进程和业务保持。 |
| 修改已加载声明 | 原进程节点 42，声明改为 43 并 daemon-reload 后以 `source_environment_declaration_mismatch` 拒绝；源 PID 未变。 |
| 删除已加载声明 | 仅删除 SSR 的节点声明并 daemon-reload，仍在运行的环境值与声明不一致，以上述原因拒绝；前后回显正常。 |

46 次独立 Mihomo TCP 会话，VMess/SSR 各 23 次，每次完成 32 与 65,536 字节两次回显，共 92 次、每方向 3,016,128 字节。其中 **6 次会话使用新 soo，40 次使用旧 soga**。SSR UDP 仅核对监听，没有发送本轮原生 UDP 业务载荷。

四份核心事务最终均为 `rolled_back`，无回滚错误，按 SSR→VMess 恢复；八份账本设备号和 inode 保持。11 个自动控制单元完成，28 个临时业务单元停止，新 soo 单元禁用，完整进程检查无本轮残留。原四服务的 PID、启动身份、运行状态及六份原文件摘要与测试前一致。

## 固定交付身份

- 核心提交 `6b1e46a9d03e96c4d8bc4b3d47c4709a72532181`，集成 `6b1edfe`；测试提交 `897bdf0ab46c155c31048132278f83edaa8864ea`，集成 `382183a`。固定提交经 root 与 6.3 Astra 独立审查。
- 实测迁移包源提交 `b9f42c19b8a0fc4b0f77adc757d57d5fe18042d7`；Rust 产品源码和依赖没有修改。
- Linux 产品仍为 `a0d31f9252355fe2eeb186c5944e9f123ae789fb` 的 Thin LTO 构建，11,630,456 字节，SHA256 `9c959082407644e333e02591ab25a11670a2b9f822bcb89db7d0b19972a8e55f`。
- 归档 `soo-linux-x86_64-migration-b9f42c19b8a0.tar.gz`：5,075,449 字节，SHA256 `b48bbf6dccabd8093889a3fd8566a31ec300a0967ba120a8954d9ed7e80522ae`。
- 安装入口 `soo-install.sh`：4,901 字节，SHA256 `06424fb62f7176bc59261b16c89be0498a22cdb6cf5a8423080ee2158eb7b9a8`。固定版本 URL 为 `migration-20270101.2`，包摘要在脚本内固定。
- 包内核心 `soo-migrate.py` 的 SHA256 为 `63208cfd1664ca3597d80e2875847315718dd80e1f568ba006c33866f77b51c5`，自动入口为 `b58817e94a37a77e487d07c362362560eee77eb4cb6756ce1a066c8daaea5fa4`；按实际 CRLF 文件字节核对，不以换行归一化替代身份。

Linux 已使用实际安装入口的解包代码校验归档、清单及 19 个声明文件，`bash -n` 通过。6.3 Astra 另离线核对 21 个普通文件、20 条校验记录与模板替换，程序与既有已验收文件逐字节相同。

原始业务归档 344,445 字节，SHA256 `4d364d64468d493d7e0a0b0cababc4722ec9118a231f43171daa008c21f9b435`，774 成员、658 文件。含完整 CLI、原始客户端与面板记录、事务/账本/控制单元证据、配置探测与环境 helper。大程序和嵌套包以摘要清单另记，不重复收录；现场路径、配置和原始日志不公开上传。

root、6.3 Astra 与独立验收作者分别从原始文件复算配置、进程、包身份、CLI、回显、逆序恢复及清理，未仅依赖 `valid=true`；结论一致，无发布阻断。公共 CLI、plan、运行/事务状态及 conversion 中未出现合成密钥；原配置和备份仍按私有资料保留。

## 公开下载

[migration-20270101.2](https://github.com/ydali950-design/soo/releases/tag/migration-20270101.2) 保留预发布标记，三个发布附件与本地交付逐字节摘要一致。发布后在 Linux 测试机使用未登录 curl 下载公开安装入口，核对 SHA256，再实际执行 `--download-only`。

公开归档 5,075,449 字节，安装入口和归档摘要均与上面的固定身份一致；解包后的 19 个声明文件逐项验证通过。该步骤只下载，不重复触发迁移。原四服务与六文件再次核对不变。

## 环境边界检查

Linux 单独运行 `test_migration_environment.py`，退出 0。覆盖空值、内部等号、边缘空白、控制符、无效 UTF-8、重复业务键、格式错误、未知机器元数据和 soo 专属字段隔离。输出核心摘要与上述实测字节一致。

独立 Python 子进程通过同步 `execve` 产生三份真实 `/proc` 快照，PID 与启动时间不变。第一次仅机器元数据变化：原始环境摘要改变、有效配置摘要不变；第二次节点业务值变化：两者均改变。旧快照被真实 `read_effective_source_config` 拒绝；临时子进程退出并清理 `/run` 目录。这不是原 soga 在 `prepare` 后改变环境的全流程测试。

## 验收边界

压力监测变量测试采用 systemd 252 中的合成 `Environment=`：VMess 仅 WATCH，SSR 为 WATCH 与 WRITE。不声称覆盖 WRITE 单独存在或 systemd 254+ 自动注入的实机行为。22 项优先级探测限定于记录的固定 soga 文件；其他业务键的完整覆盖优先级和所有 soga 版本仍未全部验证。

`EnvironmentFiles`、`PassEnvironment`、`UnsetEnvironment`、drop-in、manager 全局业务覆盖及既有未实现的协议/功能继续明确拒绝。原文件 Redis TCP 限制不允许被环境关闭的规则已代码审查，本轮没有单独运行该反向覆盖用例。保留账本 inode 不代表最终账户扣费通过；本轮不新增公网 UDP、跨主机 Redis、Trojan 自动迁移或性能结论。

# Linux 迁移 CLI 验收

仅在专用 Linux 测试机用 root 串行运行。需要 systemd、cgroup v2、journalctl、ss、Python 3.9+、真实的 soga、soo 和支持 `-post-up` 的 Mihomo。测试会向本机安装临时源服务、运行真实迁移、调用 systemctl 和写入迁移事务。启动前若已有运行中的 soga 进程或服务，程序拒绝继续。另由外层在前后核对既有服务和文件，避免将本程序检查的范围扩大到整机。

由有时间上限的独立 systemd 单元启动下列命令，避免 SSH 中断。保持主机的网络、配置和文件视图，给退出清理预留时间。输入均为经审核的绝对路径，文件及上级目录归 root 所有，不能经符号链接或允许组及其他用户写入。输出目录须全新，其父目录须已存在。不要把私有证据提交到仓库。

```sh
python3 -B tests/deploy/migrate_acceptance.py \
  --script "$SCRIPT" --soo "$SOO" --soga "$SOGA" --mihomo "$MIHOMO" \
  --runner "$RUNNER" --auxiliary "$AUXILIARY" --directory "$NEW_DIRECTORY"
```

`SCRIPT` 使用 `deploy/soo-migrate.py`，`RUNNER` 和 `AUXILIARY` 分别使用本项目 `tests/performance_ab/run.py` 和 `tests/performance_ab/auxiliary.py`。三个可执行文件使用原始 Linux ELF，源程序文件名为 `soga`。程序记录输入 SHA-256，在全部成功前复查。

每组使用独立实例名 `soo-migrate-test-<随机值>-a`、`soo-migrate-test-<随机值>-b`，精确创建对应的 `soga@…service`。A 为启用的 VMess，B 为禁用但运行中的 SSR。两套合成面板分别使用独立回环端口，节点号都为 42。迁移命令只接收生成的这两个实例的映射。程序按以下顺序运行，首个未满足预期的组立即停止后续组。

1. `preflight` 核对发现结果，依次检查遗漏实例、相对配置路径、错误 SHA、非空附加文件和目标单元占用。正常准备后改动源配置，要求应用拒绝且旧进程、监听及启用状态不变。
2. `cold_failure` 在 A 已切换并完成首次同步、B 旧进程已停、B 新进程启动后，对 B 的初始节点请求返回 HTTP 503。
3. `interrupt` 在同一阶段只向迁移 CLI 进程发送 SIGTERM。两项故障均要求 CLI 以错误退出，持久状态记录整批逆序回滚，原启用状态和业务恢复。
4. `success` 两个目标均须启用和运行，重复应用须拒绝且不换进程，再显式回滚。各组保留旧备份和事务，验证同一发布文件可跨组复用。回滚组核实两份新账本在回滚前后的设备号与 inode 一致。
5. `retry_rollback` 在完成切换后，只向停用的 A 原配置追加测试注释。首次回滚须恢复 B 并因 A 的源文件变化报错。记录 `partial-state.json`，用真实回显确认 A 新服务和 B 原服务均可用。原 inode 上恢复 A 的配置后重试，B 的 PID 和 InvocationID 必须保持不变。累计恢复顺序须为 B、A，各一次。完成后再次回滚须拒绝，事务状态和服务身份均不得变化。该场景覆盖部分回滚后的重试，未注入记录停机意图后、实际停机前的中断。

各组在源端、成功切换的目标端及各次回滚后用真实 Mihomo，逐连接校验 P32 和 P65536 的完整 TCP 回显、连接身份及顺序。对 SSR 同时检查 UDP 监听归属。这里不验证 UDP 载荷、最终扣款、跨主机网络或断电恢复。

`status.json` 汇总每组结果，每组另存 `attempt.json`、`result.json`、合成面板请求元数据、Mihomo 就绪记录及日志。仅整体退出 0、`state=complete`、`valid=true` 且五组完成才通过。失败也保留现场和清理错误，不在原目录重跑。清理只停止并禁用本组拥有的测试服务，删除本程序创建且内容仍相符的临时源单元和占位单元，关闭面板、回显目标和客户端。迁移创建的目标单元、配置、发布文件、账号、账本和事务均保留。测试结束后不要再次应用这些测试事务。

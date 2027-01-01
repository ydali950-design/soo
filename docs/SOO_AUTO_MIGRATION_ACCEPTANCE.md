# 自动迁移与公开下载验收

2027-01-01，Debian 12 x86_64、Python 3.11.2、systemd 252、cgroup v2。只使用授权Linux测试机的独立临时服务、回环合成面板及真实soga/soo/Mihomo；原有四个服务的运行身份和六个文件摘要保持不变。Windows本机只做语法静态核验、打包和原始证据复算。

## 固定版本

- 自动入口提交`b1e9bd519236fe288edec783556c4d7d9c3abdeb`，集成`34a71f3`；测试提交`8f9192ca2b9d7c34499a4e95e094b924d8c35a10`。
- 实测包源提交`a4857b26275959f2157d7a1c85143f59516f0cbf`。原迁移核心保持已验收字节，Rust产品源码及依赖没有修改。
- Linux程序沿用`a0d31f9252355fe2eeb186c5944e9f123ae789fb`的普通Thin LTO构建，SHA256 `9c959082407644e333e02591ab25a11670a2b9f822bcb89db7d0b19972a8e55f`。
- 发布包`soo-linux-x86_64-migration-a4857b262759.tar.gz`：5,069,748字节，SHA256 `83ae46cdabb8269808d67e4520022910de41ef81681262461fbeb4bf0ad5a4eb`。
- 发布安装入口`soo-install.sh`：4,901字节，SHA256 `96e7c36d946ce3b0481d9430cc96a82af3463eb2cc47a6c47ce3a33c9ace0a36`。入口固定公开版本URL和上述包摘要，不从可变main下载代码。

## 六组完整流程

首次完整运行98.702秒通过，六组各用全新临时实例和目录。22次CLI中15次退出0、7次预期退出1；所有stdout恰为单行JSON、stderr为空，均与落盘摘要一致。

| 场景 | 实际结果 |
| --- | --- |
| 损坏包 | 仅改SHA256SUMS中的soo摘要；返回`package_checksums_mismatch`，未创建控制单元，原业务不变。 |
| BT功能开启 | 返回`forbidden_bit_torrent_unsupported`，未创建核心事务，源PID、启用状态及监听不变。 |
| SSR省略设备限制开关 | 返回`ssr_cid_limit_explicit_false_required`，不把原默认开启当成关闭，源身份不变。 |
| 第二实例冷启动失败 | 首个VMess实例就绪后，合成面板对SSR节点信息请求返回HTTP503；实际核心失败为`target_restarted_during_readiness`，自动入口退出1、`rolled_back/apply_failed_rolled_back`。按SSR→VMess恢复。再次提交返回`ledger_already_exists`，原事务及恢复后服务身份不变。 |
| 正常自动迁移 | 不传人工映射，两个soo实例就绪且启用；再次提交返回`no_running_soga`，不重启新服务。使用冻结核心回滚并核对真实状态。 |
| 仅预检 | VMess源省略`ban_private_ip`，生成配置保留原默认false。`prepared`时源未触碰，重复自动提交拒绝；随后使用冻结apply和rollback命令成功，查询返回实际核心状态。 |

28次独立Mihomo TCP会话，VMess和SSR各14次；每次32及65,536字节回显，共56次、每方向1,835,904有效载荷字节。**其中4次会话使用新soo，24次使用旧soga**，不能将28次全部记为新程序测试。SSR同时核实TCP/UDP监听所属进程，未发送原生UDP业务载荷。

三份核心事务最终均为`rolled_back`、无回滚错误，恢复事件严格B→A且每实例一次。六份新账本的设备号/inode在回滚前后保持，程序release身份保持。七个自动控制单元有匹配request、完成回执、真实退出状态和空控制组，查询成功与迁移成功分别判断。十八个临时业务单元最终停止，新soo单元禁用，控制单元已释放，完整进程扫描无本轮残留。新配置、程序、交易、备份及账本保留。

## 下载器检查

Linux上对实际安装模板内的解包程序执行八项独立检查：正常包、错误摘要、路径越界、软链接、硬链接、重复成员、文件充当父目录、错误顶层目录。正常包通过，其余均在创建目标包目录前拒绝；`bash -n`通过。运行六组前，上传的完整发布归档经实际解包程序和清单逐文件核验，19个声明文件与本地交付一致。

[公开Release](https://github.com/ydali950-design/soo/releases/tag/migration-20270101.1)发布后，另从Linux测试机使用未登录curl下载安装入口，核SHA后实际执行`--download-only`。公开5,069,748字节归档下载、SHA校验、解包及19个声明文件逐项校验全部通过；程序包与六组实测字节一致，原4/6不变。该步骤只验证公开下载链，不重复执行现场迁移；完整迁移已在前述独立夹具验收。

## 证据和边界

原始业务验收归档263,840字节，SHA256 `be535840645ed273a61e8ba16cfaca01971bdb46b2cf7460e8bf6a69c42fe191`，432成员、360文件。含总状态、各组完整CLI、控制器与交易快照、面板/客户端日志、清理记录、输入摘要及下载器检查。大程序与嵌套归档不重复存储，以`omitted-package-binaries.json`记录精确大小与摘要；它们由固定发布包另行提供。现场原始配置和日志不上传公开仓库。

自动入口、测试、下载与打包代码经6.3 Astra独立静态审查。root、6.3 Astra及独立验收作者分别从原始记录复算，结论一致，无发布阻断；没有只依赖`valid=true`。HTTP503证据来自合成面板响应记录，不是网络抓包。配置拒绝时可保留本轮私有转换文件，未创建核心事务不代表零写入。

不覆盖Trojan自动迁移、ARM/musl、非systemd主机、真实SSH链路断开/SIGKILL/断电、跨主机Redis混跑、不同面板别名、公网UDP载荷、最终账户扣费及代理性能新收益。未实现的旧功能会明确拒绝，自动入口不是任意soga配置的无条件替换器；具体恢复与配置边界见[迁移说明](../deploy/MIGRATE.md)和[入口合同](../deploy/soo-migrate-auto.schema.md)。

# 进度

- 用户已确认方案 A，并命名新仓库和软件为 soo。
- 已准备新工程和公共模型。原研究目录保留，不搬动现有文件。
- GitHub 私有仓库 https://github.com/ydali950-design/soo 已创建，基线已推送。
- 不修改现有 AiSpeed 客户端或生产面板。
- 已集成面板/账本模块与路由模块；27 项和 18 项独立测试通过。
- 运行层第一轮通过 7 项 TLS/TCP/UDP 集成测试和 7 项单元测试。
- 6.3 Astra Ultra 发现停机释放账本锁、UDP 接收任务退出处理、未变化文件重载重置轮询等问题；正在修复并补回归。
- 本地 rustls 0.23.49 已弃用 ring 默认提供器；改用库支持的 aws-lc-rs 默认提供器，并重新验证依赖与互通。

- 已修复两轮 6.3 Astra Ultra 审计中的启动、取消、撤权、UDP 生命周期与限速问题；账本拒绝 WAL/无关库/缺表库且不擅自改写。
- 独立客户端互通：本机 Mihomo Meta v1.19.34，临时配置、本机回环、证书指纹校验，TCP HTTP 与 SOCKS5 UDP 均通过；未修改系统代理/TUN。
- 最新账本回归 15 项通过，单元测试 10 项通过；最终全集待验收分支集成后运行。

- 完整集成后本地验证通过：cargo fmt、Clippy（-D warnings）、74 项自动化测试；1 项外部 Mihomo 互通另外显式执行通过。Windows release 二进制构建成功。
- README、示例、systemd 部署及固定 Action SHA 的 Linux/Windows CI 已集成；下一步推送并收集远程 CI。

- GitHub CI #52571973097 完成且成功：Linux x86_64 与 Windows x86_64 的 fmt、Clippy、74 项自动化测试、release 构建及产物上传均通过。验证提交 332f6a9075c65a7713d7a11c69a63cd1297aabdf。
- 已下载两平台 CI 产物；Linux ELF 及本地 Windows ZIP 已核对压缩包/哈希。输出在相邻 soo-artifacts 目录，不提交二进制或测试证书。
- 四个实施 Worktree 已在检查干净且补丁全部集成后非强制清理，对应分支保留。
- 本次最后提交仅更新 Markdown 交付记录，使用 [skip ci] 避免重复构建同一代码。未修改运行代码、依赖、测试或工作流。

# Linux 纯编译资源记录

`build_test_bundle.py` 将资源记录写入归档的 `metadata/build.json`。从 `manifest.json` 的 `build_metadata` 定位该文件，按 `files` 中对应条目的 `bytes` 和 `sha256` 核对原始内容。构建机不启动产品、测试或测试枚举。

## 阶段与单位

`resources.stages` 按下表分开记录三次 Cargo 调用。各项的 `command_index` 是 `commands` 数组的零起始下标，可核对原始参数、工作目录和 `CARGO_TARGET_DIR`。

| 阶段 | 范围 |
| --- | --- |
| `cargo-metadata` | 读取包和目标元数据 |
| `test-build` | 在 `target/tests` 下以 release 配置执行 `cargo test --no-run`，包括测试使用的产品文件 |
| `release-build` | 在独立的 `target/product` 下执行常规 `cargo build --release`，用于比较交付产品的构建成本 |

- `elapsed_ns` 使用单调时钟，覆盖启动该命令至回收子进程，包含该次调用的等待、依赖准备、编译和链接时间。归档、ELF 检查和 CI 排队时间均不计入。
- `user_cpu_seconds` 和 `system_cpu_seconds` 取自 Linux `wait4` 对该子进程的资源统计，包括它已等待回收的后代进程。多核并行时 CPU 秒合计可超过墙钟秒。
- `max_rss_kib` 是该次 `wait4` 返回的 `ru_maxrss`，单位为 KiB。它反映统计范围内单个进程的最高常驻内存，不能代表并发进程同一时刻的内存总量、整台构建机的峰值或运行产品时的内存。

每次调用独立回收和计量。非零退出或等待异常会中止构建，不产生成功归档。

## 对照条件

`resources.parallelism` 在首条命令前记录一次。环境变量 `CARGO_BUILD_JOBS` 未设置时记为 `null`，仅保留最多十位十进制数字及可选负号，其他内容记为 `redacted`。`cpu_count` 和 `affinity_cpu_count` 分别记录系统可见的逻辑 CPU 数和构建脚本当时允许使用的 CPU 数。脚本不据此设置并行度。这些值不能确认 Cargo 的实际并发任务数或容器 CPU 配额。

对照不同 LTO 配置时，两组均用同版记录脚本重新编译，核对源码差异、`Cargo.lock`、工具链、目标、命令和并行度条件。两个独立目标目录隔离编译输出，仍可共享依赖下载缓存。单次测量不能排除构建机负载和缓存差异。交付文件大小取 `manifest.json` 中 `product` 对应的 `files` 条目 `bytes`，排除 `test_product` 和压缩包大小。

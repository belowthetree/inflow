# InfoWorld 外部文件与文件夹实时监控及自动重分析设计方案（性能与节能优先）

> **状态**：已实施并验证（2026-12-08）  
> **日期**：2026-12-08  
> **适用范围**：`crates/iw-domain/`、`crates/iw-storage/`、`crates/iw-jobs/`、`crates/iw-parsing/`、`crates/iw-core/`、`desktop/src-tauri/`、`desktop/src/`、`docs/`  
> **目标平台**：Windows 10/11 优先（深度利用 Win32 `ReadDirectoryChangesW`、`powrprof.dll` 异步电源回调、EcoQoS、云端占位符属性与 `GetDriveTypeW`），保持非 Windows 平台可编译与优雅回退。

---

## 1. 设计目标与核心原则

当用户将本机文件或文件夹收入 InfoWorld 后，外部文件可能被编辑器、Office、Blender/CAD、Git 或同步盘持续修改。本方案让信息库**自动感知外部变动并增量重分析**（含文本/PDF/Office/3D 快照/目录树/FTS/向量与可选语义流水线），同时把对前台流畅度、磁盘寿命、电池续航与 LLM 配额的消耗压到最低：

1. **事件驱动、零空转轮询**：全链路使用 OS 内核文件变更通知（Windows `ReadDirectoryChangesW`），并同步消除 `WorkerPool` 历史上每 500ms 唤醒一次 SQLite 的空闲轮询，使系统空闲时允许 CPU 进入深层 C-state。
2. **五级漏斗、越早短路越省电**：按「内核事件路径过滤 → 窗口防抖/风暴合并 → 元数据 `stat` + 云端占位符守卫 → 内容 SHA-256 / 文件夹前置指纹 → 规范文本 `content_hash`」逐级拦截，把无效事件消灭在**零读盘、零解析、零 LLM 调用**阶段。
3. **电源与前台交互感知**：通过动态加载 `powrprof.dll` 注册 Windows 原生电源与挂起/恢复异步回调（零 `USER32`/`GDI32` 静态依赖、零隐藏消息窗口、零轮询），按「插电 / 电池 / 省电低电量 / 休眠唤醒」四档动态调优；后台监控与低优先级自动重分析线程启用 **Windows EcoQoS**，由系统调度到能效核（E-Core）运行，并在用户搜索/对话时主动让路。
4. **严格零破坏不变量**：外部文件或文件夹被**删除或移动**时，绝不删除 InfoWorld 内已有条目、正文、快照、关系或叙事，仅标记健康态为 `missing` 并等待用户重新定位或停用监控；自动重分析保留用户手动编辑的标题、分类/标签、安全级别与云端策略。
5. **单一权威核心与锁绑定**：监控引擎内嵌于 `iw-core`，生命周期与 `WorkerPool` 的 `jobs.worker` 进程锁严格绑定——只有持有 worker 锁的桌面实例运行监控，CLI 短命命令不常驻监控，天然杜绝多进程重复监控与写冲突。

---

## 2. 已确认的产品策略与前置审计收口

### 2.1 产品默认值（已确认并落地）

1. **监控范围（方案 A）**：外部文件夹与引用模式（`reference`）文件默认开启自动监控；托管副本（`managed`）文件默认保持「归档快照」语义不自动改写，支持通过全局开关 `watch_managed_files` 或单条详情抽屉 `watchMode = "enabled"` 按需跟踪原路径变动。
2. **电池与省电策略**：插电（AC）实时同步；电池正常（电量 > 阈值，默认 20%）拉长防抖并将重型任务（OCR / ASR / >20 MiB 3D 模型等）默认延迟至插电；Windows 省电模式开启或电池电量 ≤ 阈值进入 `eco_saver`，仅记脏位暂停磁盘校验与入队，插电后合并补齐。
3. **范围边界**：仅监控「已收入 InfoWorld 的外部文件与文件夹」并触发增量重分析，不自动把文件夹内新建子文件拆成独立条目（保留文件夹两级分析 + 按需 `promote_folder_file` 模型）。

### 2.2 既有瓶颈同步收口

| 现状点 | 代码位置 | 改进实现 |
| --- | --- | --- |
| **`WorkerPool` 固定 500ms 空闲轮询** | `crates/iw-jobs/src/{worker,queue,repository}.rs` | 新增代数计数 `WorkerWakeup`（`Condvar`）与 `JobExecutionHook`；空闲休眠改为 `min(next_due_retry_at, DEFAULT_IDLE_POLL_CAP = 30s)`，新任务入队经 `notify_worker()` 毫秒级唤醒，空闲 SQLite 唤醒频率下降 **> 98%** |
| **文件夹 `sample_key_files` 在指纹比对之前** | `crates/iw-parsing/src/folder.rs` | 新增 `scan_folder_incremental`：先纯元数据 BFS 计算 `fingerprint`，与上一快照一致时直接短路零采样；不一致时对 `(size_bytes, mtime)` 未变的采样文件直接复用旧快照 `excerpt` |
| **`assets` 多版本读取顺序** | `crates/iw-parsing/src/handler.rs`、`crates/iw-core/src/{core,asset_preview}.rs` | 外部文件更新采用 **append-only 追加新 `Asset` + `Revision + 1`**，统一将 `ParseHandler`、`best_asset_preview`、`resolve_item_location` 与 `capture_file` 去重改为 `.rev().find(...)` 选取最新非 inline 资产 |

---

## 3. 总体架构与五级节能漏斗

```mermaid
flowchart TD
    OS["OS 内核通知<br/>notify 8 / ReadDirectoryChangesW<br/>(父目录合并 + 嵌套去重)"] --> L1
    PWR["Windows 电源回调<br/>GetSystemPowerStatus +<br/>powrprof.dll DEVICE_NOTIFY_CALLBACK"] --> SCHED

    subgraph WatchService["iw-core::watch::WatchService (绑定 WorkerPool 生命周期)"]
        L1["L1 微秒级路径过滤 (0 磁盘 I/O)<br/>自写免疫 / 临时交换文件 / 敏感红线 / 相对路径忽略目录"]
        L2["L2 自适应防抖 + 风暴合并 + 热点退避<br/>Quiet Window / Burst 升窗 / 写完成双探针"]
        L3["L3 零读盘前置守卫<br/>OneDrive 占位符检测 + SMB/USB 识别 +<br/>stat(size, mtime) 短路 + 流式 SHA-256"]
        SCHED["L4 电源与前台感知调度器<br/>AC / Battery / EcoSaver / Wake 10s 限速对账<br/>+ 前台搜索交互让路"]
    end

    L1 -->|命中已监控目标| L2
    L2 -->|窗口到期| SCHED
    SCHED -->|省电模式延迟| DEFER[("watch_targets<br/>deferred_reason = power_saver")]
    SCHED -->|允许核验| L3
    L3 -->|元数据/哈希未变| NOOP["0 写入短路 (必要时仅刷新 last_mtime)"]
    L3 -->|内容/指纹确认变更| ENQ["单事务提交 + 低优先级入队 (priority = -5)<br/>文件: 追加 Asset + Rev+1 + ParseDocument<br/>文件夹: AnalyzeFolder (去重合并)"]
    ENQ -->|WorkerWakeup Condvar 立即唤醒| WORKER["WorkerPool (WatchJobHook + Win32 EcoQoS)<br/>Parse/3D快照/Folder扫描 → 文本 content_hash 门控 → Embed → 可选 LLM Pipeline"]
```

### L0：OS 监控后端与句柄合并（`watch/router.rs`）

- 根 `Cargo.toml` 引入纯 Rust `notify = { version = "8", default-features = false }`（Windows 原生 `ReadDirectoryChangesW` 异步 `OVERLAPPED` I/O，零 C/C++ 编译依赖）。
- **文件夹嵌套去重**：若同时监控父目录与子目录，仅对最外层根注册 **1 个 `Recursive` 句柄**，内存路由表按规范化前缀分发给所有命中目标。
- **文件父目录合并**：永不为单个文件单独注册监听；同一父目录下的 N 个文件合并为 **1 个 `NonRecursive` 句柄**；若该文件已位于某个活跃 `Recursive` 文件夹监控根之下，则直接复用该文件夹句柄（**0 额外句柄**）。
- **硬上限**（集中于 `iw-domain::limits`）：`MAX_WATCH_OS_HANDLES = 64`、`MAX_WATCHED_ITEMS = 500`；内核队列溢出（`Rescan`）时触发受控限速对账，不静默丢事件。

### L1：微秒级内存噪声过滤（`watch/filter.rs` + `watch/router.rs`）

- **自写免疫**：任何位于 InfoWorld 当前 `<data_dir>`（含 DB/WAL、`objects/`、`cache/thumbs/`、`tmp/`）的路径事件直接丢弃。
- **临时/交换/未完成下载文件**：忽略 `~$*`、`*.tmp`、`*.temp`、`*.swp`、`*.swx`、`*~`、`*.crdownload`、`*.part`、`*.download`、`*.lock`、`*-wal`、`*-shm`、`*-journal`、`.DS_Store`、`Thumbs.db`、`desktop.ini` 与 8 位十六进制 Office 原子保存临时文件。
- **敏感文件红线**：复用 `iw_parsing::is_secret_file_name` 拦截 `.env*`/`*.pem`/`*.key` 等敏感文件名。
- **作用域隔离的忽略目录过滤**：`is_ignored_folder_relative_path` **仅对已监控文件夹内部的相对子路径**生效（复用 `iw_parsing::is_ignored_dir_name` 并特例放行 `.git/HEAD`），绝不误伤恰好存放在名为 `target`/`tmp`/`build` 祖先目录下的独立受监控文件。

### L2：自适应防抖、风暴升窗与热点熔断（`watch/debounce.rs`）

- 普通文件（≤ 10 MiB）：插电 3s / 电池 15s（上限 30s / 120s）；重型文件（3D/PDF/音视频/>10 MiB）：插电 8s / 电池 30s（上限 60s / 180s）+ 写完成双探针 + 共享读锁检查；文件夹：插电 5s / 电池 30s（上限 60s / 240s）。
- **风暴升窗**：2 秒内超过 50 条事件自动升窗至 15s（插电）/ 60s（电池）。
- **热点熔断**：5 分钟内触发超 3 次自动指数退避 `30s → 2m → 10m → 30m`，退避期只吸收事件记脏位，连续安静 15 分钟恢复常态。

### L3：云端占位符、磁盘类型守卫与三级内容短路（`watch/platform.rs` + `watch/service.rs` + `iw-parsing`）

1. **OneDrive / 云盘按需文件防误水合**：读文件前先用 `symlink_metadata().file_attributes()` 校验 `FILE_ATTRIBUTE_OFFLINE (0x1000)`、`FILE_ATTRIBUTE_RECALL_ON_OPEN (0x4_0000)`、`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS (0x40_0000)`，命中即置 `status = 'cloud_placeholder'`，**绝不触发打开与隐式下载**。
2. **驱动器识别（`GetDriveTypeW`）**：`DRIVE_REMOTE` 默认归为 `unsupported_drive`（可通过 `watch_network_drives` 显式放开或手动「立即检查全部变动」对账）；`DRIVE_REMOVABLE` 拔出后平滑置 `missing` 并卸载冗余句柄。
3. **三级内容短路**：
   - 短路 1：`stat(size_bytes, mtime_us)` 未变 → 0 读盘、0 写库；
   - 短路 2：文件流式 SHA-256 与最新资产相同，或文件夹前置元数据指纹与上一快照相同 → 仅刷新时间戳，0 解析、0 嵌入、0 LLM；
   - 短路 3：`ParseHandler` 规范文本 `content_hash` 与上一版本文档完全一致 → 跳过 `embed_document` 与远端 `process_pipeline`；不同时再按 `watch_settings.auto_pipeline_mode`（`local_only` / `on_meaningful_change` 120s 冷却 / `always`）决定是否触发远端 LLM 流水线（始终遵守条目 `cloud_policy` 与 `private => local_only`）。

### L4：电源感知、Win32 EcoQoS 与前台让路（`watch/platform.rs` + `watch/service.rs`）

- **零 `USER32.dll` 依赖的 Windows 原生电源事件监听**：在 `SystemPowerMonitor` 中先以 `GetSystemPowerStatus` 读取初始电源状态，再通过 `LoadLibraryW("powrprof.dll")` 动态解析 `PowerRegisterSuspendResumeNotification` / `PowerSettingRegisterNotification`（订阅 `GUID_ACDC_POWER_SOURCE`、`GUID_BATTERY_PERCENTAGE_REMAINING`、`GUID_POWER_SAVING_STATUS`）注册 `DEVICE_NOTIFY_CALLBACK` 异步回调，**不链接 `USER32.dll`/`GDI32.dll`、不建隐藏窗口、不启额外消息线程**，无头服务与受限测试环境稳定运行。
- **系统休眠唤醒对账**：收到挂起事件暂停调度；收到唤醒恢复通知后延迟 10 秒等待磁盘与挂载点稳定，以 `≤ 50 stat/s` 的低速预算执行一次性增量对账。
- **Win32 EcoQoS（`EcoQosGuard`）**：监控调度线程与 `WatchJobHook` 执行低优先级自动重分析任务（`priority <= WATCH_JOB_PRIORITY = -5`）期间自动启用 `ThreadPowerThrottling (PROCESS_POWER_THROTTLING_EXECUTION_SPEED)` + `THREAD_PRIORITY_BELOW_NORMAL`，任务结束自动 RAII 恢复；手动收入（`priority = 0`）仍以全速常规 QoS 执行。
- **前台交互让路**：搜索与 Agent 入口调用 `IwCore::note_interactive_activity()`，`WatchJobHook::defer_before_claim` 在交互后 3 秒窗口内对低优先级监控任务主动让路；`dirty_while_running` 标志确保运行期间再次发生的外部变动在当前任务结束后合并补跑一次，不堆叠也不丢失。

---

## 4. 存储模型（Schema v10）与配置契约

- `crates/iw-storage/src/schema.rs` 升至 `SCHEMA_VERSION = 10`（**42 张普通表 + 2 张 FTS5 虚表**），新增 `watch_targets` 表（主键 `item_id REFERENCES items(id) ON DELETE CASCADE`，以及 `idx_watch_targets_status`、`idx_watch_targets_path` 两索引）。
- `v9 → v10` 单事务幂等迁移通过 `backfill_watch_targets` 仅从库内已有 `items`/`sources`/`assets`/`folder_snapshots` 轻量化回填初始监控记录（**0 磁盘 I/O**）。
- 全局配置存储在 `app_metadata["watch_settings"]`（v1）：含 `enabled`、`watch_folders`、`watch_reference_files`、`watch_managed_files`、`power_mode`（`auto | eco | ac_only | performance`）、`battery_pause_threshold_percent`（5–80，默认 20）、`defer_heavy_on_battery`、`debounce_seconds`（1–60，默认 5）、`auto_pipeline_mode`（`on_meaningful_change | local_only | always`）、`watch_network_drives`、`extra_ignore_patterns`。

---

## 5. 桌面契约与 UI 落地

- **5 条新增数据 Tauri command**（`desktop/src-tauri/src/commands/watch.rs`，总契约 **89 = 81 数据 + 8 纯窗口**）：
  1. `get_watch_settings` → `WatchSettings`
  2. `update_watch_settings(settings: WatchSettings)` → `WatchSettings`（保存并即时热更新运行中的 `WatchService`）
  3. `get_watch_status` → `WatchRuntimeStatus`
  4. `set_item_watch_mode(input: SetItemWatchModeInput)` → `LibraryItem`（写后读回并携带最新 `watchStatus`，热刷新 OS 句柄）
  5. `reconcile_watched_now` → `WatchReconcileResult`（显式对账，绕过省电延后）
- **生成类型**：`desktop/src/bridge/generated/` 升至 **144 个文件**（143 类型 + `index.ts`），新增 `PowerProfile`、`WatchPowerMode`、`WatchAutoPipelineMode`、`WatchSettings`、`ItemWatchStatus`、`WatchRuntimeStatus`、`SetItemWatchModeInput`、`WatchReconcileResult`，并在 `LibraryItem` 增加批量水合的可选 `watchStatus`。
- **桌面 UI**：
  - 设置对话框新增第 9 分区 **「监控与节能」**（`WatchSettingsSection` + `useWatchSettings`），展示实时电源档位与监听句柄/目标胶囊、总开关、监控范围、节能模式、低电量阈值、防抖窗口、重型任务电池延迟、AI 流水线自动门控、网络盘开关、附加忽略规则与「立即检查全部变动」按钮。
  - 条目详情（`ItemDetail` / `ItemDetailPanel`）针对有外部路径的文件与文件夹条目展示紧凑监控状态胶囊（监控中/已暂停/已节流/云端占位/路径失效/网络盘未监听等）与单条策略切换下拉（跟随全局/始终监控/停用监控）。

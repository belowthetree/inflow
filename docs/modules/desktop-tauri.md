# 模块：桌面桥接（desktop-tauri）

> 代码位置：`desktop/src-tauri/src/`
> 当前契约：[`../desktop-contract.md`](../desktop-contract.md)
> 状态：**桌面 91 个数据 command + 18 个纯窗口/桌面壳 command（共 109 command）与 `inflow-asset://` 受控资产/快照协议已接入（2026-12-15，Windows + macOS Apple Silicon Phase 1–3 已构建验证）**；`commands/updater.rs` 新增 8 个应用内自动更新命令，委托工作区 crate `inflow-updater` 处理 GitHub 双渠道清单检查、Ed25519 验签、断点续传下载与退出重启安装。

## 职责与边界

- 桥接只做三件事：Tauri command → `Arc<IwCore>` → 进程内 Rust 用例核心；`spawn_blocking` 隔离阻塞 I/O；窗口能力（文件选择、唤起主窗口）保持原生交互。
- `lib.rs` 负责启动装配、默认 Worker 生命周期与窗口事件；`commands/**` 按域存放 109 个 command，只做参数限幅、调用与错误透传，不实现检索、分类、索引、Agent 或记忆业务规则。
- 不启动/连接 Python sidecar，不读取命名管道或 `runtime/core.json`；不存在第二数据库写入者。旧 `core/{api,client,connection,dto,error,manager,mod}.rs` 已删除。
- DTO 唯一来源是 `crates/inflow-core/src/dto.rs`，经 ts-rs 生成到 `desktop/src/bridge/generated/`；桥接不新增手写 camelCase 映射。

## 关键文件

| 文件 | 当前作用 |
| --- | --- |
| `desktop/src-tauri/src/lib.rs` | `IwCore::open(None)` + `start_worker()` + `QuickSearchManager::start` + `FloatingWindowManager::start` 装配、`inflow-asset` 异步协议注册、macOS 原生菜单栏（`信息流`/`编辑`/`窗口`，`Cmd+Q` 显式退出）与 Dock `RunEvent::Reopen`、109 command 注册、窗口事件与退出清理 |
| `desktop/src-tauri/src/floating.rs` | 桌面浮窗位置记忆控制器：`<app_config_dir>/floating-window.json` 原子读写、macOS 全屏 Spaces（`CanJoinAllSpaces \| FullScreenAuxiliary`）与 `hidesOnDeactivate(false)` 配置、启动显窗前多屏/DPI 工作区钳制恢复、250ms 防抖写盘与退出同步刷盘 |
| `desktop/src-tauri/src/hotkey.rs` | 全局快捷键解析/校验（含 macOS 系统保留键 `Cmd+Q/W/H/M/Tab/Space`、`Cmd+Option+Escape` 与 Carbon 虚拟键码/修饰符映射）、`<app_config_dir>/quick-search.json` 持久化、Win32 `RegisterHotKey` 与 macOS Carbon `InstallEventHandler`/`RegisterEventHotKey` 双槽位原子重绑 |
| `desktop/src-tauri/src/autostart.rs` | 开机自启控制器：Windows `HKCU\...\Run` 与 macOS LaunchAgent（`~/Library/LaunchAgents/com.inflow.desktop.plist`，校验 POSIX `/` 前缀并拒绝 `/Volumes/` 与 `/AppTranslocation/`、XML 转义与原子写入） |
| `desktop/src-tauri/src/quick_search.rs` | `quick-search` 透明浮窗控制器：Windows 光标屏 `rcWork` 与 macOS `NSEvent::mouseLocation`/`NSScreen::visibleFrame` Cocoa 原点转换与跨 DPI 逻辑坐标定位、macOS Spaces/非激活主窗置顶、`BlurHideGuard` 与主窗口上下文移交 |
| `desktop/src-tauri/src/tray.rs` | 系统托盘图标、关闭隐藏到托盘（保护 `main` 与 `quick-search`）、macOS 左键展开菜单与激活主窗、托盘菜单（含「快速搜索（快捷键）」动态文案）与显式退出 |
| `desktop/src-tauri/src/asset_protocol.rs` | `inflow-asset://localhost/<itemId>/<assetId>[?thumb=1]`、`/folder/<itemId>/<entryId>[?thumb=1]` 与 `/snapshot/<itemId>/<snapshotId>[?thumb=1]` 受控资产/快照协议：UUID 校验、MIME 白名单（拒绝 SVG/HTML/JS）、缩略图读取与 HTTP Range `206 Partial Content` |
| `desktop/src-tauri/src/commands/**` | 109 个 command 按域拆分（14 个模块：agent/embedding/folder/history/jobs/library/memory/models/pipeline/settings/updater/watch/whisper/window），`lib.rs` 用模块路径注册 |
| `desktop/src-tauri/src/updater.rs` | `UpdateManager`：读写 `<app_config_dir>/updater.json`、识别 `nsis`/`msi`/`portable`/开发安装形态、启动清理旧缓存、协调 `inflow-updater` 检查/断点续传下载与退出安装交接 |
| `crates/inflow-updater/` | 工作区纯 Rust 更新引擎与签名 CLI `inflow-updater-sign`：SemVer 2.0、双渠道清单与 HTTPS/镜像白名单、`ring` Ed25519 签名校验、防 Zip-Slip 便携解压及脱离式安装/回滚引导脚本（保留 `Command::new` 在核心壳层之外以满足 `no_legacy_core.rs`） |
| `desktop/src-tauri/src/support.rs` | 参数限幅、`search_page`、`capture_file_input`、`run_core_blocking` 与共享单测 |
| `desktop/src-tauri/src/main.rs` | 桌面二进制入口 |
| `desktop/src-tauri/Cargo.toml`、`Cargo.lock` | 唯一核心路径依赖 `inflow-core`；macOS 目标启用 `tauri` `tray-icon` + `image-png`（模板图标解码） |
| `desktop/src-tauri/tauri.conf.json`、`tauri.windows.conf.json`、`tauri.macos.conf.json`、`Info.plist` | 主窗口/悬浮球（初始隐藏待定位后显窗）、CSP（支持 `inflow-asset:`/`blob:` PDF 预览）、Windows NSIS/MSI 与 macOS `.app`/`.dmg` 分平台打包配置、`Info.plist` TCC 目录权限说明、macOS `minimumSystemVersion: "14.0"` |
| `desktop/src-tauri/icons/{icon.icns,tray-macos-template.png}` | macOS 应用图标（16–1024 px `.icns`）与 44×44 RGBA 单色 Alpha 托盘模板图标 |
| `desktop/src-tauri/build.rs` | Tauri 构建脚本；dev/test 在打包输入未暂存时隐去安装包资源，release 按平台严格校验二进制与 `libpdfium` |
| `scripts/prepare-tauri-bundle.mjs`、`scripts/prepare-tauri-bundle.ps1` | 跨平台打包资源暂存入口（Windows 转调 `.ps1` 暂存 `inflow.exe`/`pdfium.dll`/`DirectML.dll`；macOS 构建 arm64 CLI 并校验 `libpdfium.dylib` 与静态 Metal `whisper-cli` 的 `lipo`/`otool` 约束） |
| `crates/inflow-core/src/dto.rs`、`desktop` feature | 全部 wire DTO 与 ts-rs 导出 |
| `desktop/src/bridge/TauriDesktopBridge.ts` | `invoke` 转发与 `IwError` 保留（稳定码不折回） |
| `desktop/src/bridge/types.ts`、`generated/` | 前端只 re-export 生成类型 |

## 当前实现

### 启动与生命周期

- `setup` 首先 `IwCore::open(None)?`：数据目录按 `resolve_data_dir → prepare_data_dir → Db::open → ensure_current` 打开；失败直接让 setup 失败，**没有 Python 回退**。
- 随后 `start_worker()?` 启动默认 parse/embed/memory/process_pipeline WorkerPool；`jobs.worker` 锁获取失败会让 setup 失败，不出现“捕获了却没人处理”的假成功。
- 退出 `RunEvent::Exit`：先 `shutdown` Agent 运行（取消、等待、保留部分文本），再停止 Worker 并释放进程锁。
- 前端 `TauriDesktopBridge.info` 明确 `runtime: "tauri"`、`storage: "local-core"`、`persistence: true`；浏览器预览才是 Mock。

### Command 清单

109 个 command = 91 个数据 + 18 个纯窗口/桌面壳能力，完整参数/返回见 [`../desktop-contract.md`](../desktop-contract.md) §3：

| 类别 | 命令 |
| --- | --- |
| 收入 | `capture_text`、`capture_file`、`capture_path`、`capture_folder`、`capture_secret` |
| 列表/搜索/分类/详情 | `search_items`、`list_categories`、`get_item`、`delete_item`、`reanalyze_item`、`update_item`、`update_secret`、`reveal_secret`、`relations_for_item` |
| 语义层检索 | `search_hybrid`、`semantic_entity_search` |
| 任务中心与叙事 | `list_jobs`、`job_counts`、`cancel_job`、`retry_job`、`delete_job`、`clear_jobs`、`get_job_details`、`narratives_for_item`、`list_narratives` |
| 流水线设置 | `get_pipeline_settings`、`update_pipeline_settings`、`get_pipeline_model`、`update_pipeline_model` |
| Agent | `agent_ask`、`agent_start`、`agent_events`、`agent_cancel`、`list_agent_sessions`、`get_agent_session` |
| 记忆 | `get_memory_settings`、`update_memory_settings`、`memory_request_confirmation`、`memory_clear_behavior_history`、`memory_find`、`memory_read`、`memory_feedback` |
| 模型设置 | `get_model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model` |
| 存储/解析设置 | `get_storage_settings`、`update_storage_settings`、`get_parsing_settings`、`update_parsing_settings`、`parsing_status` |
| whisper 模型 | `get_whisper_model_status`、`download_whisper_model`、`cancel_whisper_model_download`、`whisper_model_download_progress`、`import_whisper_model`、`set_whisper_model_path` |
| 向量检索 | `get_embedding_page`、`save_embedding_settings`、`download_embedding_model`、`cancel_embedding_model_download`、`embedding_model_download_progress`、`delete_embedding_model`、`verify_embedding_model`、`get_vector_status`、`rebuild_vector_index` |
| 外部监控与节能 | `get_watch_settings`、`update_watch_settings`、`get_watch_status`、`set_item_watch_mode`、`reconcile_watched_now` |
| 纯窗口 | `pick_files`、`pick_folder`、`open_main_window`、`hide_quick_search`、`resize_quick_search`、`handoff_quick_search_to_main`、`get_quick_search_settings`、`update_quick_search_settings`、`get_autostart_settings`、`update_autostart_settings` |
| 自动更新 | `get_update_settings`、`update_update_settings`、`get_update_status`、`check_for_updates`、`download_update`、`cancel_update_download`、`install_update_and_restart`、`open_update_release_page` |

### 参数、返回与错误

- `search_items(query, limit, category?, tags?)`：空查询走 `list`（默认 50、上限 200），非空走 `search`（默认 50、上限 100）；`total` 为本页条数。显式 category 分别路由 `list_in_category`/`search_in_category`，空白类别透传 `validation_error(field=category)`，省略保持旧行为。`tags` 缺省或空数组时上述四条路径逐字不变；非空时是**桌面侧附加条件**：有 category 的页与空查询页在存储调用之后按「全部包含、大小写不敏感」过滤（`total` 为过滤后条数），无 category 的关键词页改走 `core.search_hybrid`（`SearchFilters::builder().tags(...)` 携带 AND 过滤，非法/超长/超量标签 → `validation_error(field=tags)`），命中按 `item_id` 去重后逐个 `get_item` 读回 `LibraryItem`。
- `list_categories()` 返回 `CategorySummary {name,count}[]`，核心 snapshot 一次聚合并按 count desc/name asc；`list_narratives(limit?,offset?)` 默认 50/0，核心校验 limit 1–200，复用 `NarrativeSummary`，均不执行模型或重建。
- `get_item(id)`：非法 UUID → `validation_error(field=item_id)`；不存在/软删除 → `null`。
- `search_hybrid(input)`：请求 DTO 直接由 Tauri 反序列化，命令体只把 `input` 交给 `core.desktop_search_hybrid(&input)`；`limit` 缺省 20、1–100 越界 `validation_error(field=limit)`（不 clamp），`mode` 缺省 `hybrid` 且由 `SearchMode::parse` 校验，时间戳走 `DateTime::parse_from_rfc3339`，窗口颠倒由 `SearchFilters::builder().build()` 拒绝。命令层不做二次排序或字段改写。
- `semantic_entity_search(input)`：`kind` 与 `embedding_unavailable`/`invalid_query` 全由核心决定，`limit` 缺省 10、1–100；命令层只投影 DTO。
- `reanalyze_item(itemId)`：经单次 `run_core_blocking` 委托 `core.reanalyze_item(&item_id)`，返回 `ReanalyzeItemResult { item, jobId, jobType, alreadyActive }`；按条目类型分别触发 `analyze_folder` / `parse_document` / `embed_document` + `process_pipeline`，已有活跃任务时复用并返回 `alreadyActive=true`；非法 id → `validation_error`，缺失/软删 → `item_not_found`，legacy `secret` 级别 → `secret_not_supported`，错误原样透传。
- `update_item(input)`：只把 `Some` 字段转成 patch；`expectedRevision` 过期在写前返回 `revision_conflict`，空 patch 是 `validation_error`；返回读回后的 `LibraryItem`（新 revision）。显式改过 `category`/`tags` 后，核心流水线的 `semantic_classification` 会以 `skipped` + `classification_locked` 跳过，不再覆盖人工值。
- `relations_for_item(itemId)`：`core.desktop_relations_for_item` 一次快照读关系与对端标题，返回 `ItemRelationSummary[]`（`score DESC, otherItemId ASC`；`otherTitle` 对缺失/软删除对端为 null）；非法 id → `validation_error(field=item_id)`，未知条目空数组，只读不触发流水线。
- `capture_secret(input)`：`input: CaptureSecretInput`（描述 + 密钥 + 可选标题/安全级别/云策略）原样交给 `core.desktop_capture_secret`；描述走与 `capture_text` 相同的文档/分块/FTS/向量/流水线路径，密钥只进 `secrets` 行；缺省 `normal + cloud_allowed`（仅作用于描述，密钥本体绝不上传；显式 `securityLevel=private` 缺省 `local_only`），`private + cloud_allowed` 与 `securityLevel=secret` 在写入前分别透传 `validation_error(reason=private_requires_local_only)` 与 `secret_not_supported`。返回 `CaptureSecretResult { item, jobId }`，**不含明文**。
- `update_secret(input)`：`input: UpdateSecretInput`（`itemId`、`expectedRevision`、`description?`、`secret?`）交给 `core.desktop_update_secret`（转发 `IwCore::update_secret` 后 `get_item` 读回）；改描述 bump revision 并重新入队，只换密钥不 bump；空 patch → `validation_error(field=patch)`，过期 revision → `revision_conflict`，缺失/已软删 → `item_not_found`。
- `reveal_secret(itemId)`：`core.desktop_reveal_secret` 本地解密并返回 `RevealSecretResult { secret }`；这是**唯一返回明文的 command**（不写库、不记行为事件、不调模型），命令层不缓存、不记录、不写日志。非法 id → `validation_error`，缺失/已软删 → `item_not_found`，无密钥 → `secret_store_error(reason=no_secret)`，解密/密钥失败 → `secret_store_error(reason=decrypt_failed/key_unavailable)`。
- `capture_file(path)` 固定 `enqueue_parse=true`，返回真实 parse job id，由桌面默认 Worker 处理。
- `list_jobs` 默认 50、上限 200；`list_agent_sessions` 默认 30、上限 100。
- `delete_job(jobId)` 与 `clear_jobs()`：各经单次 `run_core_blocking` 分别委托 `core.desktop_delete_job(&job_id)` 与 `core.desktop_clear_jobs()`，返回 `DeleteJobResult { jobId }` 与 `ClearJobsResult { clearedCount }`；支持全部六种状态并由 SQLite 外键级联清理流水线表、不触碰条目库与记忆，非法 UUID → `validation_error(field=job_id)`，未知 id → `job_not_found`，错误原样透传。
- 记忆七命令都只做一次 `run_core_blocking`：`get_memory_settings` 返回五个可编辑字段；`update_memory_settings(input)` 转发部分补丁（全缺省 → `validation_error(field=settings)`）；`memory_request_confirmation(input)` 返回一次性 `{token, operation}`（audience 固定 `local`，未知操作 → `validation_error(field=operation)`）；`memory_clear_behavior_history(input)` 消费令牌并返回 `{clearedEvents, clearedDerivedDemands, keptEntries, occurredAt}`（令牌已用/过期 → `memory_confirmation_required`）；`memory_find(limit?, cursor?)` 缺省 20、1–100，只投影 12 个展示字段；`memory_read(reference, offset?)` 从 `offset`（缺省 0）读一页正文并返回 `{entry, content, current, nextOffset}`（`nextOffset` 为 null 表示读完）；`memory_feedback(input)` 返回更新后的摘要（过期版本 → `memory_revision_conflict`）。命令层不缓存、不记录令牌；`agent_ask` / `agent_start` 的 `confirmedTools` 都由核心校验（错误 `validation_error(field=confirmed_tools)`），确认写工具后流式运行同样可写、缺省/空数组仍只读。
- 所有错误返回核心 `IwError {code,message,details}`；`run_core_blocking` 的 join 失败映射为不含路径的 `internal_error`，不把稳定码吞成通用错误。
- 前端保留非空稳定码；只有空 code 回退 `core_error`、非结构化异常回退 `core_unavailable`。

### 窗口能力

- `pick_files` / `pick_folder` 在 Windows 使用 Win32 `GetOpenFileNameW`/`IFileOpenDialog`，在 macOS 通过 `app.run_on_main_thread` + `sync_channel` + `spawn_blocking` 调起主线程 `NSOpenPanel`（先激活 `NSApplication`，只返回用户显式选择的路径，不调用废弃扩展名白名单过滤以免拦截图像/音视频/3D 文件）；两个纯窗口命令均持有 `BlurHideGuard`，在对话框激活期间挂起 `hide_on_blur` 并在退出时刷新防抖。
- `commands/folder.rs` 在 Windows 走 `ShellExecuteW`/`SHOpenFolderAndSelectItems`，在 macOS 通过 `NSWorkspace::sharedWorkspace()` 实现 `openURL` 与 `activateFileViewerSelectingURLs`（`http://`/`https://` 校验不变）。
- `open_main_window` 把悬浮球唤起的主窗口带到前台（macOS 同步激活 `NSApplication`）。
- 全局快速搜索浮窗五条纯窗口命令：`hide_quick_search`、`resize_quick_search`、`handoff_quick_search_to_main`、`get_quick_search_settings`、`update_quick_search_settings`（均不触碰核心 `Arc<IwCore>`）；快捷键通过 `hotkey.rs`（Windows `RegisterHotKey` / macOS Carbon `RegisterEventHotKey` + `run_main` 主线程同步器）监听并按光标所在屏居中偏上 18% 定位预热隐藏窗口（macOS 通过 `cocoa_visible_frame_to_work_area` 与混合 DPI 逻辑坐标 `set_window_anchor_position` 适配），不唤起 `main`。
- 桌面浮窗位置记忆（`floating.rs`）：初始 `visible: false`，`setup` 中 `FloatingWindowManager::start` 在 macOS 配置全屏 Spaces 与 `setHidesOnDeactivate(false)` 并按工作区钳制恢复外框坐标后再 `show()`（若 `main` 可见则保住主窗口焦点）；运行期防抖落盘并在 `RunEvent::Exit` 同步刷盘。

### 打包与运行时资源（M8 T2）

- `npm run tauri build` 的 `beforeBuildCommand` 先构建前端，再执行 `scripts/prepare-tauri-bundle.ps1`；脚本从当前源码构建 release `inflow`（`inflow-cli`）并复制真实 `pdfium.dll` 与 ONNX Runtime 构建缓存里的 `DirectML.dll`（要求版本 1.15+，排除 `tmp.*` 缓存目录），`whisper-cli` 只能来自真实文件（参数/`INFOWORLD_WHISPER_CLI`/已暂存/PATH），缺失时明确失败、不建占位。
- `tauri.conf.json`：`externalBin` 收录 `inflow`/`whisper-cli`（源文件名带 `x86_64-pc-windows-msvc` 后缀），`resources` 把 `pdfium.dll` 与 `DirectML.dll` 映射到 exe 同目录；NSIS `currentUser` + WebView2 `downloadBootstrapper(silent)`；NSIS/MSI 双 target。
- `lib.rs::configure_bundled_resources` 在 `IwCore::open` 前解析 `resource_dir()`/exe 目录中真实存在的 `pdfium.dll`、`whisper-cli.exe`，仅在调用方未设置环境变量时导出 `IW_PDFIUM_DLL` / `INFOWORLD_WHISPER_CLI`。缺少可选 sidecar 不阻止启动。
- `DirectML.dll` 例外：它是 ONNX Runtime 静态库的**加载期导入**，在 `main` 之前就要解析，不能像 pdfium 那样在 setup 里改环境变量；因此安装包必须把它放在 exe 同目录（Windows 资源目录在 Windows 上就是 exe 目录），开发/测试机未放新 DLL 时由核心回退 CPU 并在设置页显示原因。
- 主程序安装名为 `inflow-desktop.exe`：Windows 大小写不敏感，若改成 `inflow.exe` 会与 CLI `inflow.exe` 冲突（实测 WiX ICE30），故不设置 `mainBinaryName`；详见 [`../desktop-contract.md`](../desktop-contract.md) §7。
- 真实结果与未验证项（whisper-cli 缺失、未签名、WebView2 启动异常）同样登记在 `desktop-contract.md` §7，不在本文件重复。

## 不变量与安全约束

1. 任何数据 command 不得启动或连接 Python sidecar；不得形成双核心写同一个数据库。
2. 只有 `inflow-core` facade 拥有业务写入；桌面不直接读写 SQLite、不导入存储仓储、不拼 Shell。
3. 核心启动失败或 Worker 启动失败必须显式失败；不得用 Mock/旧核心掩盖。
4. DTO/错误直接来自 `inflow-core`；禁止新增手写映射或吞掉稳定码。
5. Agent 流式通过 `agent_start` + 游标 `agent_events` 拉取，取消经 `agent_cancel` 传播；事件不落成持久 UI 状态之外的副作用。
6. 密钥与秘密不进入日志、错误、DTO 或读取状态；模型下载只接受固定档案 id，不接受任意 URL。密码保险箱只有 `reveal_secret` 返回明文，命令层不缓存、不记录、不落盘；`UpdateSecretInput` / `RevealSecretResult` 的 `Debug` 把密钥打成 `[redacted]`。

## 已知限制

- **发布未完成**：已用真实二进制生成 NSIS/MSI 诊断安装包（不含 `whisper-cli`，未签名）；默认 `npm run tauri build` 在缺少真实 `whisper-cli.exe` 时按预期失败。干净 Win11 安装/GUI 启动仍阻塞：本机安装路径启动时 WebView2 环境创建失败（`0x800700AA`），同字节 exe 在构建目录可启动。详见 [`../desktop-contract.md`](../desktop-contract.md) §7。
- 安装后 CLI 已实测：包内 `pdfium.dll` 解析 25 页中文 PDF 成功；桌面 GUI 在安装路径的启动证据仍缺。
- M7 真实 GUI 已验收文本/文件收入、默认 Worker、Agent 流式/历史、设置与稳定错误码（开发目录启动）；真实大模型下载/推理未在 GUI 中验收。
- 非 Windows 平台中，macOS Apple Silicon（`aarch64-apple-darwin`）现已完成 **Phase 1–3**：原生 `NSWorkspace` 打开/选中、主线程 `NSOpenPanel`、Carbon `RegisterEventHotKey`、LaunchAgent 自启、`quick-search`/`floating` 全屏 Spaces 与 Cocoa 坐标映射、原生 `NSMenu`、`RunEvent::Reopen` 与菜单栏左键展开均已在真机完成编译与单测；`icons/` 与平台拆分的 `tauri.{macos,windows}.conf.json`、`scripts/prepare-tauri-bundle.mjs`、Metal `whisper-cli`、前端 UI 适配、`.app`/`.dmg` 打包及 `inflow-updater` macOS 更新链路属于后续 **Phase 3–4**。
- 模型与 `pdfium.dll`/`DirectML.dll` 不随源码仓库分发；开发期 PDF 测试依赖 `IW_PDFIUM_DLL` 或本机开发环境提供的 DLL；安装包由 `prepare-tauri-bundle.ps1` 暂存真实 DLL。DirectML 资源进入 `bundle.resources` 后尚未实际构建安装包验证；未放置 1.15+ DLL 的运行只能使用 CPU 向量推理。
- `agent_events` 用游标轮询而非 Tauri Channel；事件顺序与完成的跨进程语义由 core 保证，真实高并发 UI 压力未测。

## 测试

| 范围 | 覆盖 |
| --- | --- |
| `support::support_tests`（8） | 阻塞池成功/错误透传、panic → 无路径 internal_error、查询限幅与分类路由、标签与四条路径的组合（`None`/空数组逐字不变、两标签 AND、大小写不敏感、校验错误）、关键词 + 标签走混合检索并按 itemId 去重、文件收入、Worker/Agent 关闭 |
| `commands::library::library_tests`（8） | 分类计数与软删除、手动重新分析（入队、活跃去重与稳定错误码透传）、混合检索命中与 limit/mode/时间戳错误、实体检索页与 `kind`/`limit` 错误、纠错的字段写回与 `revision_conflict`、关联读（真实流水线派生关系、对端标题、反向读、错误/空结果）、密码命令（收入 → 只换密钥不 bump revision → 解密明文只在返回值 → `revision_conflict` / `secret_store_error(reason=no_secret)`）（全部经 `run_core_blocking`） |
| `commands::{jobs,pipeline}::*_tests`（5） | 叙事分页与流水线模型、任务详情投影、任务单条删除与全部清空往返及错误透传、流水线设置读写；错误码透传 |
| `commands::window::selection_tests`（3） | 原生多选缓冲区解析（单选、多选、空选择） |
| `floating::tests`（6） | 浮窗位置配置原子读写/损坏与哨兵拒绝、单屏与贴边坐标保留、副屏与负坐标高 DPI、断屏/缩屏工作区钳制与同距主屏优先、任务栏避让、突发拖动防抖/忽略启动重复与哨兵/退出同步刷盘 |
| `autostart::tests`（8 / macOS 9） | 开机自启配置默认/往返/恢复、首启自动注册、`--autostart` 启动窗口策略、macOS EXE 路径校验（`/Volumes/` 与 `/AppTranslocation/` 拒绝及 POSIX `/` 判定）、LaunchAgent `.plist` 渲染与 XML 转义、（macOS）临时 plist 写入/幂等删除 |
| `hotkey::tests`（5 / macOS 6） | 快捷键解析/别名/非法组合拒绝、配置文件往返与损坏回退、macOS 虚拟键码与 Carbon 修饰符标志位映射、（macOS）系统保留快捷键（`Cmd+Q/W/H/M/Tab/Space`、`Cmd+Option+Escape`）拦截与 `Option+Space` 放行 |
| `quick_search::tests`（6） | 光标所在屏居中偏上 18% 锚点与紧屏钳制、负坐标高 DPI 副屏兼容、`clamp_height` 非有限/越界边界、`blur_hide_guard_suspends_focus_loss_hide_until_all_guards_drop`、macOS Cocoa `visibleFrame` 主屏/负顶距扩展屏物理坐标换算 |
| `tray::tests`（Windows 6 / macOS 7） | 托盘快捷搜索菜单文案与平台快捷键格式化（`Option`/`Cmd` vs `Alt`/`Ctrl`）、关闭窗口保护与状态切换、macOS 模板图标 PNG 解码校验 |
| `resource_tests`（1） | 打包资源解析：resource 目录优先、exe 目录兜底、缺失跳过、无目录返回空 |
| `tests/no_legacy_core.rs`（10） | 命令清单 101 个（91 数据 + 10 窗口，13 个模块）；分类/叙事/语义层/关联/重分析/任务删除与清空/密码保险箱/记忆/外部监控/网页工具等命令的参数形状与单次 blocking core 调用；旧 core 模块与 sidecar 路径不存在 |
| generated 一致性 | `inflow-core` 导出测试比对 checked-in TS |
| 前端 | Vitest 覆盖桥接/Mock、页面与错误展示；typecheck/build |

2026-12-02 主代理复跑 desktop `cargo test --locked`（`CARGO_TARGET_DIR=target/desktop-tauri`）→ **20 passed / 0 failed / 0 ignored**（lib 16 + `no_legacy_core` 4）。覆盖真实分类/叙事 command、类别路由/错误、41 command 冻结与参数形状；`resource_tests` 改为尊重 `CARGO_TARGET_DIR` 后通过。真实 Tauri WebView 的新 command 调用未做端到端验收。

M8 T2 复跑（2026-11-29）：desktop `cargo test` → **11 passed / 0 failed / 0 ignored**（8 个 bridge + 2 个 `no_legacy_core` + 1 个 `resource_tests`）；M8 T1 时基线为 10 passed。全仓 `cmd /c scripts\check.cmd` → rustfmt/clippy 0 警告、92 条 `test result: ok` 朴素求和 **1491 passed / 0 failed / 0 ignored**（含多进程子进程重复打印的 3 条，与 M7/T1 同口径）。M7 真实 WebView 在隔离目录完成收入→列表/详情→搜索→重启→Agent 流式/历史→设置验收（开发目录启动）。

本轮 T4a（2026-11-30）主代理复跑 desktop `cargo test` → **14 passed / 0 failed / 0 ignored**；真实 WebView 的三条新 command 往返未在本批执行。

## 变更记录

- 2026-12-15（macOS Phase 3 收口：图标与托盘、打包配置拆分、UI/WKWebView 适配）：新增 `icon.icns` 与 44×44 RGBA 托盘模板图标 `tray-macos-template.png`，`tray.rs` 在 macOS 使用 `icon_as_template(true)` 并格式化 `Option`/`Cmd` 文案；拆分 `tauri.windows.conf.json` / `tauri.macos.conf.json` 与 `Info.plist`，新增跨平台 `scripts/prepare-tauri-bundle.mjs` 并放宽 CSP 对 `inflow-asset:`/`blob:` 的 `object-src`/`connect-src`/`frame-src` 策略；在 `crates/inflow-rag/build.rs` 显式链接 `libclang_rt.osx.a` 修复 macOS release/LTO 下 `___isPlatformVersionAtLeast` 链接符号缺失；实机完成 macOS `CI=true npm run tauri:build`（生成 `inflow.app` 与 `inflow_0.1.7_aarch64.dmg`）与双平台（Windows 69 + macOS 69 `src-tauri` 测试）全量回归验证。
- 2026-12-15（macOS Phase 2：桌面壳原生能力完整接入）：为 `desktop/src-tauri/Cargo.toml` 启用 macOS `tauri` 的 `macos-private-api` feature 与 `objc2`/`objc2-foundation`/`objc2-app-kit` 依赖，全部实现零 `std::process::Command`/`Command::new` 通过 `no_legacy_core.rs` 静态守卫：`commands/folder.rs` 接入 `NSWorkspace` 打开外部 HTTP(S) 链接、默认应用打开与 Finder 高亮选中（`activateFileViewerSelectingURLs`）；`commands/window.rs` 的 `pick_files`/`pick_folder` 注入 `AppHandle` 并经主线程 `NSOpenPanel` 异步回传选择路径；`hotkey.rs` 接入 macOS 系统保留快捷键拦截、Carbon `kVK_*` 映射与 `RegisterEventHotKey`/`InstallEventHandler`（统一 `HotkeyService::spawn(initial, run_main, on_trigger)` 并增加 `MainThreadMarker` 防死锁同步调度）；`autostart.rs` 新增 Per-User LaunchAgent `.plist` 后端（校验 POSIX `/` 前缀并拒绝 `/Volumes/` 与 `/AppTranslocation/`、XML 转义与原子写入）；`quick_search.rs`/`floating.rs` 新增 Cocoa 坐标系转换（`cocoa_visible_frame_to_work_area`）、光标所在 `NSScreen` 匹配、跨 DPI 逻辑坐标定位（`set_window_anchor_position`）、`CanJoinAllSpaces | FullScreenAuxiliary` 与 `setHidesOnDeactivate(false)` 及前台激活；`tray.rs` 在 macOS 开启 `.show_menu_on_left_click(true)` 与应用激活；`lib.rs` 新增标准 macOS 菜单栏 `setup_macos_app_menu`（含「信息流」`Cmd+Q` → `request_app_exit`、「编辑」剪贴板菜单、「窗口」）及 `RunEvent::Reopen` Dock 点击恢复主窗口。涉及 `desktop/src-tauri/{Cargo.toml,Cargo.lock,src/{autostart,floating,hotkey,lib,quick_search,tray,commands/{folder,window}}.rs}`；验证：`desktop/src-tauri` Windows（`clippy -D warnings` 0 警告，**4 suites / 69 passed / 0 failed**）与 macOS（`clippy -D warnings` 0 警告，**4 suites / 68 passed / 0 failed**，含 `no_legacy_core` **10/10**）。

- 2026-12-15（macOS Phase 1：桌面壳构建与重复定义清理）：移除 `src/commands/folder.rs` 在 `#[cfg(not(windows))]` 下的重复 `open_external_url` 定义；更新 `build.rs::bundle_inputs_are_staged()` 与 `src/lib.rs` 打包资源名按 `target_os` 分流（`pdfium.dll`/`libpdfium.dylib`/`libpdfium.so` 与 `whisper-cli.exe`/`whisper-cli`）；为 `src/autostart.rs::AUTOSTART_VALUE_NAME` 补充 `#[cfg(windows)]` 消除非 Windows 死代码告警；在 macOS 测试机（`zgg@192.168.1.3`）暂存 PyPI `pypdfium2 5.15.2` `macosx_13_0_arm64` 的 `libpdfium.dylib` 至 gitignored `binaries/`。涉及 `desktop/src-tauri/{Cargo.lock,build.rs,src/{lib,autostart,commands/folder}.rs}`；验证：`desktop\src-tauri cargo test` 在 Windows（**54 lib + 10 `no_legacy_core` = 64 passed / 0 failed**）与 macOS（**51 lib + 10 `no_legacy_core` = 61 passed / 0 failed**，经 `./scripts/check.sh` 临时隔离钥匙串）全部通过。

- 2026-12-14（基于 GitHub 仓库的应用内自动更新后端接入）：新增工作区 crate `crates/inflow-updater`（SemVer 2.0、`CHANGELOG.md` 提取、GitHub 双渠道与 API ETag 降级、`ring` Ed25519 验签/离线签名工具 `inflow-updater-sign`、`Range` 断点续传下载 + SHA-256 校验、防 Zip-Slip 便携 ZIP 解压与脱离式更新脚本启动器）与桌面壳模块 `src/updater.rs` + `src/commands/updater.rs`（8 个纯壳层 command：契约 101 → **109 = 91 数据 + 18 纯窗口/壳**，14 个命令模块）；同步 `scripts/package-portable.ps1` 写入 `.portable` 标记与 `.github/workflows/release.yml`（预发布仅打 NSIS + 便携包、`CHANGELOG` 提取与清单签名、`update-channels` 分支更新）。涉及 `crates/inflow-updater/**`、`desktop/src-tauri/{Cargo.toml,Cargo.lock,src/{lib.rs,updater.rs,commands/{mod.rs,updater.rs,folder.rs}},tests/no_legacy_core.rs}`、`scripts/package-portable.ps1`、`.github/workflows/release.yml`、`docs/{updater-design,desktop-contract,modules/desktop-tauri}.md`；验证：`cargo test --package inflow-updater --offline` **14 passed / 0 failed**、`cargo test --manifest-path desktop/src-tauri/Cargo.toml --offline`（含 `no_legacy_core` **10 passed** + lib **54 passed**）全部通过。

- 2026-12-14（快捷搜索浮窗文件选择失焦保护）：为配合全局快速搜索浮窗直接发起文件/文件夹选择收入，`quick_search.rs` 新增 `blur_hide_suspend_count: AtomicUsize`、RAII `BlurHideGuard`、`suspend_blur_hide()`、`is_blur_hide_suspended()` 与 `should_hide_on_blur()`（释放守卫时重刷 `last_shown_at` 吸收焦点回切抖动），`commands/window.rs` 的 `pick_files` / `pick_folder` 在选择器阻塞期间持有该守卫，且不引入核心状态或修改 101 个（91 数据 + 10 窗口）命令契约；`quick_search::tests` 新增 `blur_hide_guard_suspends_focus_loss_hide_until_all_guards_drop`。涉及 `desktop/src-tauri/src/{quick_search.rs,commands/window.rs}`、`docs/modules/desktop-tauri.md`；验证：`cargo fmt --check` 通过、`cargo clippy --all-targets --locked -- -D warnings` 0 警告、`cargo test --locked` → **62 passed / 0 failed / 0 ignored**（lib 52 + `no_legacy_core` 10）；真实 Windows WebView2 中快捷浮窗唤起系统文件对话框的焦点切换待实机验收。

- 2026-12-12（项目更名「信息流 / inflow」）：`tauri.conf.json` 的 `productName` 改为 ASCII `inflow`、`identifier` 改为 `com.inflow.desktop`、主窗口标题「信息流」；npm 包 `infoworld-desktop` → `inflow-desktop`、lib `infoworld_desktop_lib` → `inflow_desktop_lib`；自定义协议 `iw-asset` → `inflow-asset`（CSP、注册与文档同步）；产物名 `InfoWorld_0.1.0_*` / `InfoWorld-<version>-win64` → `inflow*`；开机自启注册表值 `InfoWorld` 与 `INFOWORLD_DISABLE_AUTOSTART`、数据目录与 `INFOWORLD_WHISPER_CLI` 保留。涉及 `desktop/src-tauri/`、`scripts/{prepare-tauri-bundle,package-portable,start-desktop-app}.ps1`、`run.bat`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored；`desktop` 下 `npm test` → 43 文件 / 497 passed / 0 failed、`npm run typecheck` → exit 0；`desktop\src-tauri` 下 `cargo fmt --all --check` → 通过、`cargo test` → 60 passed / 0 failed（lib 51 + `no_legacy_core` 9）

- 2026-12-10（后台任务单条删除与全部清空命令）：`commands/jobs.rs` 新增数据 command `delete_job(jobId: String) -> Result<DeleteJobResult, IwError>` 与 `clear_jobs() -> Result<ClearJobsResult, IwError>`（经单次 `run_core_blocking` 委托 `Arc<IwCore>::desktop_delete_job` / `desktop_clear_jobs` 并原样透传 `validation_error`/`job_not_found`），同步注册至 `lib.rs`（**92 = 84 数据 + 8 纯窗口**）；`tests/no_legacy_core.rs` 冻结清单 90 → 92（`DATA_COMMANDS` 82 → 84）并新增 `delete_and_clear_job_commands_forward_to_the_core`；`jobs_tests` 新增 `delete_and_clear_jobs_commands_run_through_blocking_pool_and_preserve_codes`。涉及 `desktop/src-tauri/{src/{lib,commands/jobs}.rs,tests/no_legacy_core.rs}`、`docs/desktop-contract.md`；验证：`cargo fmt --check` 通过、`cargo clippy --all-targets --locked -- -D warnings` 0 警告、`cargo test --locked` **53 passed / 0 failed / 0 ignored**（lib 44 + `no_legacy_core` 9）。

- 2026-12-10（桌面浮窗位置记忆）：新增 `src/floating.rs`（`FloatingWindowManager` 与多屏/DPI 工作区钳制、`<app_config_dir>/floating-window.json` 原子持久化、250ms 后台线程防抖写入与退出同步刷盘），`tauri.conf.json` 将 `floating` 窗口改为初始 `visible: false` 由 `setup()` 恢复定位后再显示并保持主窗口焦点，`lib.rs` 接入 `FloatingWindowManager::start`、`WindowEvent::Moved` 与 `RunEvent::Exit` 清理；90 个冻结 command 与 `capabilities/floating.json` 不变、零新增 crate。涉及 `desktop/src-tauri/{tauri.conf.json,src/{floating.rs,lib.rs}}`、`docs/modules/{desktop-tauri,desktop-ui}.md`；验证：`cargo fmt --check` 通过、`cargo clippy --all-targets --locked -- -D warnings` 0 警告、`cargo test --locked` **51 passed / 0 failed / 0 ignored**（lib 43 含 6 项 `floating::tests` + `no_legacy_core` 8）、前端 `npm test` **41 文件 / 464 passed / 0 failed**、`npm run typecheck` exit 0；真实 Windows GUI 拖动浮窗并重启/多屏切换位置恢复待实机验收。

- 2026-12-08（普通文本/文件/URL 默认允许云端处理）：桌面壳命令签名与数量保持 90（82 数据 + 8 纯窗口）不变，透传核心新默认策略（普通条目缺省 `cloud_allowed`，`private` 仍强制 `local_only` 且拒绝 `cloud_allowed`）；同步 `commands/library.rs` 两项 `library_tests` 断言（`search_hybrid` 命中与 `update_item` 读回 `cloud_policy = "cloud_allowed"`）。涉及 `desktop/src-tauri/src/commands/library.rs`、`docs/desktop-contract.md`；验证：`cargo fmt --check` 通过、`cargo clippy --all-targets -- -D warnings` 0 警告、`cargo test` **45 passed / 0 failed / 0 ignored**（lib 37 + `no_legacy_core` 8）。

- 2026-12-08（条目手动重新分析命令 `reanalyze_item`）：`commands/library.rs` 新增数据 command `reanalyze_item(itemId: String) -> Result<ReanalyzeItemResult, IwError>`（经单次 `run_core_blocking` 委托 `Arc<IwCore>::reanalyze_item` 并原样透传错误码），同步注册至 `lib.rs` 的 `generate_handler!`（**90 = 82 数据 + 8 纯窗口**）；`tests/no_legacy_core.rs` 冻结清单 89 → 90（`DATA_COMMANDS` 81 → 82），`library_tests` 新增 `reanalyze_item_runs_through_the_blocking_pool_and_preserves_codes`。涉及 `desktop/src-tauri/{src/{lib,commands/library}.rs,tests/no_legacy_core.rs}`、`docs/desktop-contract.md`；验证：`cargo fmt --check` 通过、`cargo clippy --all-targets -- -D warnings` 0 警告、`cargo test` **45 passed / 0 failed / 0 ignored**（lib 37 + `no_legacy_core` 8）；真实 Windows WebView2 中触发重新分析交互待实机验收。

- 2026-12-08（外部文件/文件夹监控与节能命令）：新增第 13 个命令模块 `src/commands/watch.rs`，落地 5 条数据 command（**89 = 81 数据 + 8 纯窗口**）：`get_watch_settings`、`update_watch_settings(settings: WatchSettings)`、`get_watch_status`、`set_item_watch_mode(input: SetItemWatchModeInput)`、`reconcile_watched_now`，全部经单次 `run_core_blocking` 委托 `Arc<IwCore>` 并原样透传 `IwError`；`lib.rs`、`commands/mod.rs` 同步注册与计数注释；`tests/no_legacy_core.rs` 冻结清单 84 → 89（81 数据 + 8 窗口，13 模块）并新增 `watch_commands_take_typed_inputs_and_forward_to_the_core` 契约测试。涉及 `desktop/src-tauri/{src/{lib,commands/{watch,mod}}.rs,tests/no_legacy_core.rs,Cargo.lock}`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy --all-targets -- -D warnings` 0 警告、`cargo test` **44 passed / 0 failed**（lib 36 + `no_legacy_core` 8）；真实 Windows WebView2 中设置页热更新与电池/休眠唤醒切换待实机验收。

- 2026-12-08（3D 模型视觉快照受控协议）：`asset_protocol.rs` 新增 `AssetUriTarget::ItemSnapshot { item_id, snapshot_id, thumb }` 路由，匹配 `inflow-asset://localhost/snapshot/<itemId>/<snapshotId>[?thumb=1]` 并委托 `IwCore::resolve_item_snapshot` 校验 UUID、条目存在且未软删除、快照归属与静态栅格图片 MIME 白名单，`?thumb=1` 复用 `IwCore::read_asset_thumbnail` 返回 480px JPEG 缩略图缓存；命令清单保持 84 条（76 数据 + 8 纯窗口）不变，不新增 command；`asset_protocol::tests` 新增快照 URI 解析与非法路由拒绝断言。涉及 `desktop/src-tauri/src/asset_protocol.rs`、`desktop/src-tauri/Cargo.lock`；验证：改动文件 `rustfmt --edition 2021 --check` 通过、`cargo clippy --all-targets -- -D warnings` 0 警告、`cargo test` **43 passed / 0 failed**（lib 36 + `no_legacy_core` 7）；真实 Windows WebView2 中 `http://inflow-asset.localhost/snapshot/...` 渲染待实机验收。

- 2026-12-07（全局快捷键快速搜索浮窗）：新增预热透明窗口 `quick-search`（`quick-search.html`，`visible: false`）与最小权限 `capabilities/quick-search.json`；新增 `src/hotkey.rs`（快捷键白名单校验、`quick-search.json` 读写、Win32 `RegisterHotKey` 消息线程与双槽位原子重绑，零新增外部 crate，仅向既有 `windows = "0.62"` 增加 `Win32_UI_Input_KeyboardAndMouse`/`Win32_Graphics_Gdi`/`Win32_System_Threading` feature）与 `src/quick_search.rs`（光标所在屏工作区中间偏上 18% 锚点定位、锁定顶边动态高度钳制、180ms 失焦宽限自动隐藏、显式主窗口上下文移交）；`tray.rs` 保护 `quick-search` 关闭改隐藏并在托盘菜单增加「快速搜索」动态入口；`commands/window.rs` 新增 5 条纯窗口命令（契约 79 → 84 = 76 数据 + 8 纯窗口），同步 `lib.rs`、`tests/no_legacy_core.rs` 与 `docs/desktop-contract.md`。涉及 `desktop/src-tauri/{Cargo.toml,tauri.conf.json,capabilities/quick-search.json,src/{hotkey,quick_search,tray,lib,commands/window}.rs,tests/no_legacy_core.rs}`、`docs/{global-quick-search-design,desktop-contract,README,modules/desktop-tauri}.md`；验证：改动文件 `rustfmt --check` 通过、`cargo clippy --all-targets --locked -- -D warnings` 0 警告、`cargo test --locked` **43 passed / 0 failed**（lib 36 + `no_legacy_core` 7）；真实 Windows 桌面全局热键唤起、多屏 DPI 定位与透明浮窗焦点切换待实机验收。
- 2026-12-07：应用图标改为扁平化双面片（用户确认的预览方案：前片蓝色方片 + 后片白色竖版长片，墨色圆角方块底）。新增矢量母版 `desktop/src-tauri/icons/icon.svg`（几何的唯一来源），由母版渲染 1024×1024 `icon-source.png` 后用 `npm run tauri -- icon` 重新生成 `icon.ico`（16/24/32/48/64/256）、`32x32.png`、`128x128.png`、`128x128@2x.png`、`icon.png`；命令额外产出的 `icon.icns`、Store 图、64×64、Android / iOS 图未入库（与此前一致）。`tauri.conf.json`（浮窗仍为 96×96）、`capabilities/floating.json` 与 `build.rs` 未改。涉及 `desktop/src-tauri/icons/**`、`docs/ui-design-spec.md`、`docs/modules/{desktop-tauri,desktop-ui}.md`；验证：`cargo test --locked` **36 passed / 0 failed**（lib 29 + `no_legacy_core` 7）；`icon.ico` 含六档尺寸、32 px 缩放下两片面片可辨；exe 与安装包里的图标要等下一次 `run.bat build` 才会更新（未验证）。
- 2026-12-06：应用图标改为三原色漩涡（白底款）：母版 `desktop/src-tauri/icons/icon-source.png` 重绘为 1024×1024 白色 squircle（22.5% 圆角、墨色 10% 内描边）+ 三原色药丸漩涡（参数 density 200 / outer 1 / inner 0.6 / speed 3，颗粒云约占画布 76%），由 `VortexIcon` 的「白底」款式渲染（当时的调参预览页已按用户要求删除）；`npm run tauri -- icon` 重新生成 `icon.ico`（16/24/32/48/64/256）、`32x32.png`、`128x128.png`、`128x128@2x.png`、`icon.png`，命令额外产出的 `icon.icns`、Store 图、Android / iOS 图未入库（与此前一致）。`tauri.conf.json` 与 `build.rs` 未改。涉及 `desktop/src-tauri/icons/**`、`docs/ui-design-spec.md`、`docs/modules/desktop-tauri.md`；验证：图标生成 exit 0、`icon.ico` 含六档尺寸、32 px 缩放下三色漩涡可辨；exe 与安装包里的图标要等下一次 `run.bat build` 才会更新（未验证）。
- 2026-12-06：按 `ui-design-spec.md` §2.7 重做应用图标：新增 1024 母版 `desktop/src-tauri/icons/icon-source.png`（白色三臂涡流 + 135° 规范蓝渐变，无文字），用 `npm run tauri -- icon` 重新生成 `icon.ico`（16/24/32/48/64/256）、`icon.icns`、32/64/128/128@2x/512 PNG 与 Windows Store 方形图；`tauri.conf.json` 的 `bundle.icon` 清单未变，另把 `bundle.windows.nsis.installerIcon`/`uninstallerIcon` 指向 `icons/icon.ico`，安装包与卸载程序不再显示 NSIS 默认图标。在 `build.rs` 增加 `cargo:rerun-if-changed=icons`：此前替换 `icon.ico` 不会让 Tauri 重新编译 Windows 资源，`resource.lib` 命中缓存，exe 仍嵌旧图标。涉及 `desktop/src-tauri/{icons/**,build.rs,tauri.conf.json}`、`docs/ui-design-spec.md`、`docs/desktop-contract.md`；验证：图标生成 exit 0、`icon.ico` 含六档尺寸、32 px 缩放下涡流可辨、`run.bat build` 重建 NSIS/MSI 通过，从 exe 与 setup.exe 提取的图标均为新涡流。

- 2026-12-05（Search-First 改版）：新增 5 个搜索历史数据 command（**70 = 68 数据 + 2 窗口**，11 个命令模块）落在新文件 `commands/history.rs`（`list_search_history`、`record_search_history`、`pin_search_history`、`delete_search_history`、`clear_search_history`，全部经一次 `run_core_blocking` 委托 `Arc<IwCore>`）；新增 `asset_protocol.rs` 注册异步自定义协议 `inflow-asset://localhost/<itemId>/<assetId>[?thumb=1]`（严格 UUID 校验、委托 `IwCore::resolve_local_asset` 做未软删与 MIME 安全白名单校验、图片 `?thumb=1` 缩略图缓存、音视频/PDF HTTP `Range` 206 分段、`X-Content-Type-Options: nosniff`）；更新 `tauri.conf.json` CSP 放行 `inflow-asset: http://inflow-asset.localhost` 媒体/图片与 `frame-src 'self' data:`；`tests/no_legacy_core.rs` 冻结清单同步至 70（68 数据 + 2 窗口，11 模块）。涉及 `desktop/src-tauri/src/{lib.rs,asset_protocol.rs,commands/{history,mod}.rs}`、`desktop/src-tauri/{tauri.conf.json,tests/no_legacy_core.rs}`；验证（Linux 离线）：`cargo check --all-targets --offline` 通过、`no_legacy_core` **7 passed**、`asset_protocol` URI 解析单测通过；Windows 实机 WebView2 `http://inflow-asset.localhost/` 往返与需 `IwCore::open` ACL 环境的其余测试待 Windows 实机验证。

- 2026-12-04（M5 T5.5a 审查修订）：`memory_read` 增加可选 `offset` 形参（`reference: String`、`offset: Option<u32>`，Tauri 省略时按 0 处理），`MemoryEntryDetail` 增加 `nextOffset`，长正文按记忆层默认 2000 字/页翻页；`no_legacy_core.rs` 的参数形状断言同步为 `reference` + `offset` 与 `core.desktop_memory_read(&reference, offset)`。流式写授权：`agent_start` 的 `confirmedTools` 从「只校验」变为真正生效（核心 `agent_start_wire` / `AgentRuntime::start` 增加授权形参），命令签名与参数名不变。涉及 `desktop/src-tauri/src/commands/memory.rs`、`desktop/src-tauri/tests/no_legacy_core.rs`；验证：desktop `cargo test` **30 passed / 0 failed / 0 ignored**、`cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 干净。

- 2026-12-04（M5 T5.5a）：新增 7 个数据 command（**65 = 63 数据 + 2 窗口**）——`get_memory_settings`、`update_memory_settings`（`input: MemorySettingsInput`）、`memory_request_confirmation`（`input: MemoryConfirmationInput` → `MemoryConfirmationResult`）、`memory_clear_behavior_history`（`input: MemoryClearBehaviorHistoryInput` → `MemoryClearBehaviorHistoryResult`）、`memory_find`（`limit?`、`cursor?` → `MemoryEntryPage`）、`memory_read`（`reference: String` → `MemoryEntryDetail`）与 `memory_feedback`（`input: MemoryFeedbackInput` → `MemoryEntrySummary`），全部落在新文件 `commands/memory.rs`，与既有命令同构（每个一次 `run_core_blocking` + 一个 `core: State<'_, Arc<IwCore>>`，参数 camelCase `input` / `reference` / `limit` / `cursor`）。`lib.rs` 的 `generate_handler!` 注册七项并同步计数注释为 63，`commands/mod.rs` 增加 `pub mod memory`；`tests/no_legacy_core.rs` 冻结清单 58 → 65、`DATA_COMMANDS` 56 → 63、`COMMAND_MODULES` 9 → 10（按字母序插入七个名字），新增 `memory_commands_take_typed_inputs_and_forward_to_the_core` 断言输入 DTO 名、返回类型、委托调用与单次阻塞调用。命令层不缓存/不记录令牌（令牌只在 `memory_request_confirmation` 的返回值里出现一次），错误对象原样透传。涉及 `desktop/src-tauri/src/{lib.rs,commands/{memory,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`；验证：desktop `cargo test` **30 passed / 0 failed / 0 ignored**（lib 23 + `no_legacy_core` 7）、`cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 干净；UI 与真实 WebView 往返属 T5.5b。

- 2026-12-04（M3 T3.5）：新增 3 个数据 command（**58 = 56 数据 + 2 窗口**）——`capture_secret`（`input: CaptureSecretInput` → `CaptureSecretResult`）、`update_secret`（`input: UpdateSecretInput` → `LibraryItem`）、`reveal_secret`（`itemId: String` → `RevealSecretResult`），全部落在 `commands/library.rs`，与既有命令同构（每个一次 `run_core_blocking`、一个 `core: State<'_, Arc<IwCore>>`，错误对象原样透传；`reveal_secret` 是唯一返回明文的 command，不缓存/不记录）。`lib.rs` 的 `generate_handler!` 注册三项，`src/{lib.rs,commands/mod}.rs` 计数注释同步为 56；`tests/no_legacy_core.rs` 冻结清单 55 → 58、`DATA_COMMANDS` 53 → 56（按字母序插入三个名字），并新增 `secret_commands_take_typed_inputs_and_return_typed_dtos` 断言输入 DTO 名、返回类型、委托调用与单次阻塞调用；`library_tests` 新增密码命令往返（收入 → 只换密钥不 bump revision → 解密 → `revision_conflict` / `secret_store_error(reason=no_secret)`）。涉及 `desktop/src-tauri/src/{lib.rs,commands/{library,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`；验证：desktop `cargo test` **29 passed / 0 failed / 0 ignored**（lib 23 + `no_legacy_core` 6）、`cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 干净；真实 WebView 往返与 UI 接线属 T3.6 / T3.7。

- 2026-12-04（M3 T3.4）：桌面侧无生产逻辑改动（`cloud_policy` 由 core 决定，桌面只透传）；随新默认 `local_only` 核对测试夹具——`search_hybrid` 命中的 `cloudPolicy` 与 `update_item` 读回的 `cloudPolicy` 断言改为 `local_only`，`update_item` 显式改成 `cloud_allowed` 的路径保留（normal 条目）。command 数量（55 = 53 数据 + 2 窗口）与生成类型不变。涉及 `desktop/src-tauri/src/commands/library.rs`（仅测试）；验证：core 侧见 [`rust-core.md`](rust-core.md) 变更记录；桌面 Rust 测试由主代理在全量门禁复跑。

- 2026-12-04（M6 T6.2a）：新增 1 个数据 command（55 = 53 数据 + 2 窗口）`relations_for_item`（`itemId: string` → `Vec<ItemRelationSummary>`，一次 `run_core_blocking`，投影/排序/对端标题都在核心 facade）；`search_items` 新增可选 `tags`（缺省/空数组四条旧路径逐字不变；非空时分类页与空查询页桌面侧过滤，关键词页走混合检索并按 `itemId` 去重）。`no_legacy_core` 冻结清单 54 → 55、`DATA_COMMANDS` 52 → 53（按字母序插入 `relations_for_item`），`search_items` 参数形状断言加入 `tags`，新增关联读的输入/返回/委托断言。涉及 `desktop/src-tauri/src/{support.rs,commands/library.rs,lib.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`；验证：desktop `cargo test` **27 passed / 0 failed**（lib 22 + no_legacy_core 5）、`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings` 与 `npm run typecheck` 见任务回报；UI 接线属 T6.2b/T6.2c。
- 2026-12-04（M6 T6.1）：新增 3 个数据 command（54 = 52 数据 + 2 窗口）——`search_hybrid`、`semantic_entity_search`、`update_item`，全部在 `commands/library.rs`，与既有命令同构（每个一次 `run_core_blocking`、一个 `core: State<'_, Arc<IwCore>>`，错误对象原样透传）。`no_legacy_core` 冻结清单 51 → 54、`DATA_COMMANDS` 49 → 52，并新增一条结构断言（输入 DTO 名、返回类型、委托调用与单次阻塞调用）；`commands/mod.rs` 与 `lib.rs` 的计数注释同步为 52。涉及 `desktop/src-tauri/src/{lib.rs,commands/{library,mod}.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`crates/inflow-core/src/{dto,desktop,export}.rs`、`desktop/src/bridge/generated/**`；验证：desktop `cargo test` **24 passed / 0 failed**（lib 19 + no_legacy_core 5）、`cargo fmt --check` 通过、`cargo clippy --all-targets -- -D warnings` 干净、`npm run typecheck` 通过；真实 WebView 往返与 UI 接线属 T6.2/T6.3。
- 2026-12-03（审查修正）：对 `desktop/src-tauri` 运行 `cargo fmt`：`commands/pipeline.rs` 新增断言的缩进修正，`tests/no_legacy_core.rs` 的 `COMMAND_MODULES` 数组改为一行一个（上一轮 b6cc37d 遗留的格式问题）。涉及 `desktop/src-tauri/src/commands/pipeline.rs`、`desktop/src-tauri/tests/no_legacy_core.rs`；验证：`cargo fmt --check` 通过、`cargo test` **20 passed**（lib 16 + no_legacy_core 4）。`scripts\check.cmd` 仍只覆盖 Cargo workspace，不含本 crate 的 rustfmt。

- 2026-12-03：流水线设置/详情适配第 4 道 `semantic_index` 工序（command 名/数量不变，仍 51）；桌面测试的工序断言从 3 改 4。涉及 `desktop/src-tauri/src/commands/{jobs,pipeline}.rs`；验证：desktop `cargo test`（独立 target）**20 passed**、`scripts\check.cmd` **1710 passed**。

- 2026-12-03：安装包资源新增 `DirectML.dll`（1.15+）staging：`prepare-tauri-bundle.ps1` 从 ort 构建缓存/参数解析并校验版本，`tauri.conf.json` 映射到 exe 同目录，`build.rs` 的 release 输入清单同步；`EmbeddingSettingsInput`/`EmbeddingPage` 经核心 DTO 透传 device/runtime（command 名与数量不变，51 = 49 数据 + 2 窗口）。涉及 `desktop/src-tauri/{build.rs,tauri.conf.json}`、`scripts/prepare-tauri-bundle.ps1`；验证：desktop `cargo test` **20 passed**（lib 16 + no_legacy_core 4）、`scripts\check.cmd` **1695 passed**；`npm run tauri build` 与安装器未验证。

- 2026-12-03：新增 `get_vector_rebuild_progress`（51 command = 49 数据 + 2 窗口），重建命令仍阻塞，进度由独立命令读取；`no_legacy_core` 冻结清单/模块数同步。涉及 `commands/embedding.rs`、`lib.rs`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **20 passed**（lib 16 + no_legacy_core 4）。

- 2026-12-02：数据 command 增至 48（总 50），新增 `commands/embedding.rs` 的 9 个向量检索 command（页读取/保存、下载/取消/进度/删除/校验、typed 向量状态与全量重建）；`no_legacy_core` 冻结清单与模块数同步更新。涉及 `desktop/src-tauri/src/{lib.rs,commands/{mod,embedding}.rs}`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **20 passed**（lib 16 + no_legacy_core 4）。

- 2026-12-02：数据 command 增至 39（总 41），新增 `list_categories`、`list_narratives`；`search_items` 增加可选 category 并路由核心分类过滤；`no_legacy_core` 冻结 41 命令与参数形状。资源测试 scratch 改为优先使用 `CARGO_TARGET_DIR`，兼容独立构建目录。涉及 `desktop/src-tauri/src/{lib.rs,support.rs,commands/**}`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **20 passed**，`scripts\check.cmd` workspace **1674 passed**；真实 WebView 未验收。
- 2026-12-02：悬浮球改为固定 96×96 的纸质圆圈（前端落地），`capabilities/floating.json` 去掉不再使用的 `core:window:allow-set-size`，只保留 `allow-start-dragging` 与拖放事件监听；Rust command 与其余权限不变。涉及 `desktop/src-tauri/capabilities/floating.json`；验证：desktop `cargo test` 见本轮结果，前端 `npm test` **216 passed**、typecheck/build 通过。

- 2026-12-01：架构优化 Phase 1：`bridge.rs` 1075 行拆为 `support.rs` + `commands/{library,jobs,pipeline,agent,models,settings,whisper,window}.rs`，`lib.rs` 改为模块路径注册；39 个 command 名与签名不变；`no_legacy_core.rs` 改为遍历 `src/commands/**` 并逐命令断言一次 core 调用（做过增删命令的变异验证）。涉及 `desktop/src-tauri/src/{lib.rs,support.rs,commands/**}`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **16 passed**、fmt/clippy 通过；仓库根 `cargo fmt --all --check` 通过。
- 2026-12-01：数据 command 增至 37（总 39），新增 `delete_item`；桥接测试覆盖返回 `{itemId}`、二次删除/非法 id 错误透传。涉及 `desktop/src-tauri/src/{bridge,lib}.rs`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **16 passed**。
- 2026-12-01：数据 command 增至 36（总 38），新增 `narratives_for_item`、`get_pipeline_model`、`update_pipeline_model`；桥接测试覆盖叙事空结果、模型选项/保存/非法输入透传。涉及 `desktop/src-tauri/src/{bridge,lib}.rs`、`tests/no_legacy_core.rs`；验证：desktop `cargo test` **15 passed**。
- 2026-12-01：`LibraryItem` 增加 `cloudPolicy`、`CaptureTextInput` 增加可选 `cloudPolicy`；桌面桥接测试的 `CaptureTextInput` 夹具补字段，前端 mock/测试夹具补 `cloudPolicy: "local_only"`；桌面 UI 尚未暴露该设置。涉及 `desktop/src-tauri/src/bridge.rs`、`desktop/src/bridge/generated/**`、`desktop/src/**`；验证：`desktop/src-tauri cargo test` **14 passed**，前端 **115 passed** + typecheck。
- 2026-11-30：新增流水线设置与任务详情三个 command，默认 WorkerPool 包含 process_pipeline；清单/参数/返回/错误结构测试同步。涉及 `desktop/src-tauri/src/{lib,bridge}.rs`、`tests/no_legacy_core.rs`；验证：desktop Rust **14 passed**，前端 **98 passed** + typecheck。
- 2026-11-29（M8 T3）：最终审计复跑全绿（desktop Rust **11 passed**、workspace 1491 passed 同口径、前端 94 passed）；安装路径 CLI/GUI 冒烟与中文+空格路径安装通过，C 盘非管理员卸载/重装/数据保留闭环通过；工作区目录内卸载失败定位为本机沙箱/ACL 环境坑（非包缺陷）；MSI 实装需管理员未验证。仅文档更新；证据日志 `target/m8-t3-*.log`，细节见 `desktop-contract.md` §7 与 round17 §3 T3。
- 2026-11-29（M8 T2）：补 Tauri 安装包配置（`externalBin`/`resources`/WebView2/NSIS currentUser）、`build.rs` dev/test 资源跳过、`lib.rs` 打包资源解析与 `resource_tests`、`scripts/prepare-tauri-bundle.ps1`；真实 NSIS+MSI 诊断版构建，安装后 CLI 中文 PDF 解析通过；whisper-cli/签名/安装路径 GUI 启动仍缺失。涉及 `desktop/src-tauri/{tauri.conf.json,build.rs,src/lib.rs}`、`scripts/prepare-tauri-bundle.ps1`、`.gitignore`；细节见 `desktop-contract.md` §7。
- 2026-11-29：M7 删除旧 `core/**` sidecar 参考，30 个数据 command 全部直连 `Arc<IwCore>`，默认 Worker 启动/退出清理与 whisper 模型 command 接入；本文件按当前实现重写并指向 `docs/desktop-contract.md`。涉及 `desktop/src-tauri/src/{lib,bridge}.rs`、`desktop/src/bridge/**`；验证：desktop Rust **10 passed**、前端 **94 passed**、真实 GUI 通过（详见 round16），M8 T1 复跑见 round17。
- 2026-11-28：M1.5 将 `capture_text`/`search_items`/`get_item` 切入进程内 `IwCore`，其余 21 个数据 command 统一 `unsupported_operation`，旧 sidecar 数据闭包不可达；新增 `inflow-core` 路径依赖与 guard 测试，旧模块做机械 lint 修正。涉及 `desktop/src-tauri/Cargo.{toml,lock}`、`src/lib.rs`、`src/bridge.rs`、`src/core/{dto,error,client,manager}.rs`；验证：fmt/clippy 通过，**59 passed / 1 ignored**，真实 WebView 重启竖切通过。
- 2026-11-28：`LibraryItem` DTO 增加 `format: Option<String>` 并映射核心 `format`；修正模块头注释与 README 数据映射表的过期说明；涉及 `desktop/src-tauri/src/core/dto.rs`；验证：`cargo test --offline`（外部 target）→ 58 passed / 1 ignored。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

# 模块：桌面桥接（desktop-tauri）

> 代码位置：`desktop/src-tauri/src/`
> 当前契约：[`../desktop-contract.md`](../desktop-contract.md)；界面与提供商设计见 [`../ui-provider-storage-redesign.md`](../ui-provider-storage-redesign.md)
> 状态：**桌面 49 个数据 command + 2 个窗口 command 已接入进程内 `IwCore`（2026-12-03）**；新增向量检索设置、内置 ONNX 模型下载/校验/删除、向量重建与重建进度。

## 职责与边界

- 桥接只做三件事：Tauri command → `Arc<IwCore>` → 进程内 Rust 用例核心；`spawn_blocking` 隔离阻塞 I/O；窗口能力（文件选择、唤起主窗口）保持原生交互。
- `lib.rs` 负责启动装配、默认 Worker 生命周期与窗口事件；`commands/**` 按域存放 51 个 command，只做参数限幅、调用与错误透传，不实现检索、分类、索引、Agent 或记忆业务规则。
- 不启动/连接 Python sidecar，不读取命名管道或 `runtime/core.json`；不存在第二数据库写入者。旧 `core/{api,client,connection,dto,error,manager,mod}.rs` 已删除。
- DTO 唯一来源是 `crates/iw-core/src/dto.rs`，经 ts-rs 生成到 `desktop/src/bridge/generated/`；桥接不新增手写 camelCase 映射。

## 关键文件

| 文件 | 当前作用 |
| --- | --- |
| `desktop/src-tauri/src/lib.rs` | `IwCore::open(None)` + `start_worker()` 装配、51 个 command 注册、退出时 Agent/Worker 清理；资源测试 scratch 尊重 `CARGO_TARGET_DIR` |
| `desktop/src-tauri/src/commands/**` | 51 个 command 按域拆分（library/jobs/pipeline/agent/models/settings/whisper/embedding/window），`lib.rs` 用模块路径注册 |
| `desktop/src-tauri/src/support.rs` | 参数限幅、`search_page`、`capture_file_input`、`run_core_blocking` 与共享单测 |
| `desktop/src-tauri/src/main.rs` | 桌面二进制入口 |
| `desktop/src-tauri/Cargo.toml`、`Cargo.lock` | 唯一核心路径依赖 `iw-core` |
| `desktop/src-tauri/tauri.conf.json` | 主窗口/悬浮球、CSP、NSIS/MSI、externalBin/resources、WebView2 安装模式 |
| `desktop/src-tauri/build.rs` | Tauri 构建脚本；dev/test 在打包输入未暂存时隐去安装包资源，release 严格校验 |
| `scripts/prepare-tauri-bundle.ps1` | 打包前暂存真实 `infoworld`/`pdfium.dll`/`DirectML.dll`（1.15+，可选真实 `whisper-cli`），缺必需资源即失败 |
| `crates/iw-core/src/dto.rs`、`desktop` feature | 全部 wire DTO 与 ts-rs 导出 |
| `desktop/src/bridge/TauriDesktopBridge.ts` | `invoke` 转发与 `IwError` 保留（稳定码不折回） |
| `desktop/src/bridge/types.ts`、`generated/` | 前端只 re-export 生成类型 |

## 当前实现

### 启动与生命周期

- `setup` 首先 `IwCore::open(None)?`：数据目录按 `resolve_data_dir → prepare_data_dir → Db::open → ensure_current` 打开；失败直接让 setup 失败，**没有 Python 回退**。
- 随后 `start_worker()?` 启动默认 parse/embed/memory/process_pipeline WorkerPool；`jobs.worker` 锁获取失败会让 setup 失败，不出现“捕获了却没人处理”的假成功。
- 退出 `RunEvent::Exit`：先 `shutdown` Agent 运行（取消、等待、保留部分文本），再停止 Worker 并释放进程锁。
- 前端 `TauriDesktopBridge.info` 明确 `runtime: "tauri"`、`storage: "local-core"`、`persistence: true`；浏览器预览才是 Mock。

### Command 清单

51 个 command = 49 个数据 + 2 个窗口能力，完整参数/返回见 [`../desktop-contract.md`](../desktop-contract.md) §3：

| 类别 | 命令 |
| --- | --- |
| 收入 | `capture_text`、`capture_file` |
| 列表/搜索/分类/详情 | `search_items`、`list_categories`、`get_item`、`delete_item` |
| 任务中心与叙事 | `list_jobs`、`job_counts`、`cancel_job`、`retry_job`、`get_job_details`、`narratives_for_item`、`list_narratives` |
| 流水线设置 | `get_pipeline_settings`、`update_pipeline_settings`、`get_pipeline_model`、`update_pipeline_model` |
| Agent | `agent_ask`、`agent_start`、`agent_events`、`agent_cancel`、`list_agent_sessions`、`get_agent_session` |
| 模型设置 | `get_model_settings`、`save_model_providers`、`update_model_provider_key`、`list_models`、`test_model` |
| 存储/解析设置 | `get_storage_settings`、`update_storage_settings`、`get_parsing_settings`、`update_parsing_settings`、`parsing_status` |
| whisper 模型 | `get_whisper_model_status`、`download_whisper_model`、`cancel_whisper_model_download`、`whisper_model_download_progress`、`import_whisper_model`、`set_whisper_model_path` |
| 向量检索 | `get_embedding_page`、`save_embedding_settings`、`download_embedding_model`、`cancel_embedding_model_download`、`embedding_model_download_progress`、`delete_embedding_model`、`verify_embedding_model`、`get_vector_status`、`rebuild_vector_index` |
| 纯窗口 | `pick_files`、`open_main_window` |

### 参数、返回与错误

- `search_items(query, limit, category?)`：空查询走 `list`（默认 50、上限 200），非空走 `search`（默认 50、上限 100）；`total` 为本页条数。显式 category 分别路由 `list_in_category`/`search_in_category`，空白类别透传 `validation_error(field=category)`，省略保持旧行为。
- `list_categories()` 返回 `CategorySummary {name,count}[]`，核心 snapshot 一次聚合并按 count desc/name asc；`list_narratives(limit?,offset?)` 默认 50/0，核心校验 limit 1–200，复用 `NarrativeSummary`，均不执行模型或重建。
- `get_item(id)`：非法 UUID → `validation_error(field=item_id)`；不存在/软删除 → `null`。
- `capture_file(path)` 固定 `enqueue_parse=true`，返回真实 parse job id，由桌面默认 Worker 处理。
- `list_jobs` 默认 50、上限 200；`list_agent_sessions` 默认 30、上限 100。
- 所有错误返回核心 `IwError {code,message,details}`；`run_core_blocking` 的 join 失败映射为不含路径的 `internal_error`，不把稳定码吞成通用错误。
- 前端保留非空稳定码；只有空 code 回退 `core_error`、非结构化异常回退 `core_unavailable`。

### 窗口能力

- `pick_files` 使用 Windows 原生多选文件对话框，只返回用户显式选择的路径，不读取内容。
- `open_main_window` 把悬浮球唤起的主窗口带到前台；两者不触碰核心。

### 打包与运行时资源（M8 T2）

- `npm run tauri build` 的 `beforeBuildCommand` 先构建前端，再执行 `scripts/prepare-tauri-bundle.ps1`；脚本从当前源码构建 release `infoworld`（`iw-cli`）并复制真实 `pdfium.dll` 与 ONNX Runtime 构建缓存里的 `DirectML.dll`（要求版本 1.15+，排除 `tmp.*` 缓存目录），`whisper-cli` 只能来自真实文件（参数/`INFOWORLD_WHISPER_CLI`/已暂存/PATH），缺失时明确失败、不建占位。
- `tauri.conf.json`：`externalBin` 收录 `infoworld`/`whisper-cli`（源文件名带 `x86_64-pc-windows-msvc` 后缀），`resources` 把 `pdfium.dll` 与 `DirectML.dll` 映射到 exe 同目录；NSIS `currentUser` + WebView2 `downloadBootstrapper(silent)`；NSIS/MSI 双 target。
- `lib.rs::configure_bundled_resources` 在 `IwCore::open` 前解析 `resource_dir()`/exe 目录中真实存在的 `pdfium.dll`、`whisper-cli.exe`，仅在调用方未设置环境变量时导出 `IW_PDFIUM_DLL` / `INFOWORLD_WHISPER_CLI`。缺少可选 sidecar 不阻止启动。
- `DirectML.dll` 例外：它是 ONNX Runtime 静态库的**加载期导入**，在 `main` 之前就要解析，不能像 pdfium 那样在 setup 里改环境变量；因此安装包必须把它放在 exe 同目录（Windows 资源目录在 Windows 上就是 exe 目录），开发/测试机未放新 DLL 时由核心回退 CPU 并在设置页显示原因。
- 主程序安装名为 `infoworld-desktop.exe`：Windows 大小写不敏感，若改成 `InfoWorld.exe` 会与 CLI `infoworld.exe` 冲突（实测 WiX ICE30），故不设置 `mainBinaryName`；详见 [`../desktop-contract.md`](../desktop-contract.md) §7。
- 真实结果与未验证项（whisper-cli 缺失、未签名、WebView2 启动异常）同样登记在 `desktop-contract.md` §7，不在本文件重复。

## 不变量与安全约束

1. 任何数据 command 不得启动或连接 Python sidecar；不得形成双核心写同一个数据库。
2. 只有 `iw-core` facade 拥有业务写入；桌面不直接读写 SQLite、不导入存储仓储、不拼 Shell。
3. 核心启动失败或 Worker 启动失败必须显式失败；不得用 Mock/旧核心掩盖。
4. DTO/错误直接来自 `iw-core`；禁止新增手写映射或吞掉稳定码。
5. Agent 流式通过 `agent_start` + 游标 `agent_events` 拉取，取消经 `agent_cancel` 传播；事件不落成持久 UI 状态之外的副作用。
6. 密钥与秘密不进入日志、错误、DTO 或读取状态；模型下载只接受固定档案 id，不接受任意 URL。

## 已知限制

- **发布未完成**：已用真实二进制生成 NSIS/MSI 诊断安装包（不含 `whisper-cli`，未签名）；默认 `npm run tauri build` 在缺少真实 `whisper-cli.exe` 时按预期失败。干净 Win11 安装/GUI 启动仍阻塞：本机安装路径启动时 WebView2 环境创建失败（`0x800700AA`），同字节 exe 在构建目录可启动。详见 [`../desktop-contract.md`](../desktop-contract.md) §7。
- 安装后 CLI 已实测：包内 `pdfium.dll` 解析 25 页中文 PDF 成功；桌面 GUI 在安装路径的启动证据仍缺。
- M7 真实 GUI 已验收文本/文件收入、默认 Worker、Agent 流式/历史、设置与稳定错误码（开发目录启动）；真实大模型下载/推理未在 GUI 中验收。
- 非 Windows 平台只保证核心可编译；桌面窗口能力（文件选择器、悬浮球）仅有 Windows 实现验证。
- 模型与 `pdfium.dll`/`DirectML.dll` 不随源码仓库分发；开发期 PDF 测试依赖 `IW_PDFIUM_DLL` 或本机开发环境提供的 DLL；安装包由 `prepare-tauri-bundle.ps1` 暂存真实 DLL。DirectML 资源进入 `bundle.resources` 后尚未实际构建安装包验证；未放置 1.15+ DLL 的运行只能使用 CPU 向量推理。
- `agent_events` 用游标轮询而非 Tauri Channel；事件顺序与完成的跨进程语义由 core 保证，真实高并发 UI 压力未测。

## 测试

| 范围 | 覆盖 |
| --- | --- |
| `bridge::command_tests`（7） | 阻塞池成功/错误透传、panic → 无路径 internal_error、查询限幅、文件收入、Worker/Agent 关闭、流水线设置与任务详情真实 facade |
| `bridge::selection_tests`（3） | 原生多选缓冲区解析（单选、多选、空选择） |
| `resource_tests`（1） | 打包资源解析：resource 目录优先、exe 目录兜底、缺失跳过、无目录返回空 |
| `tests/no_legacy_core.rs`（4） | 命令清单冻结为 51 个；分类/叙事参数形状与单次 blocking core 调用；旧 core 模块与 sidecar 路径不存在 |
| generated 一致性 | `iw-core` 导出测试比对 checked-in TS |
| 前端 | Vitest 覆盖桥接/Mock、页面与错误展示；typecheck/build |

2026-12-02 主代理复跑 desktop `cargo test --locked`（`CARGO_TARGET_DIR=target/desktop-tauri`）→ **20 passed / 0 failed / 0 ignored**（lib 16 + `no_legacy_core` 4）。覆盖真实分类/叙事 command、类别路由/错误、41 command 冻结与参数形状；`resource_tests` 改为尊重 `CARGO_TARGET_DIR` 后通过。真实 Tauri WebView 的新 command 调用未做端到端验收。

M8 T2 复跑（2026-11-29）：desktop `cargo test` → **11 passed / 0 failed / 0 ignored**（8 个 bridge + 2 个 `no_legacy_core` + 1 个 `resource_tests`）；M8 T1 时基线为 10 passed。全仓 `cmd /c scripts\check.cmd` → rustfmt/clippy 0 警告、92 条 `test result: ok` 朴素求和 **1491 passed / 0 failed / 0 ignored**（含多进程子进程重复打印的 3 条，与 M7/T1 同口径）。M7 真实 WebView 在隔离目录完成收入→列表/详情→搜索→重启→Agent 流式/历史→设置验收（开发目录启动）。

本轮 T4a（2026-11-30）主代理复跑 desktop `cargo test` → **14 passed / 0 failed / 0 ignored**；真实 WebView 的三条新 command 往返未在本批执行。

## 变更记录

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
- 2026-11-28：M1.5 将 `capture_text`/`search_items`/`get_item` 切入进程内 `IwCore`，其余 21 个数据 command 统一 `unsupported_operation`，旧 sidecar 数据闭包不可达；新增 `iw-core` 路径依赖与 guard 测试，旧模块做机械 lint 修正。涉及 `desktop/src-tauri/Cargo.{toml,lock}`、`src/lib.rs`、`src/bridge.rs`、`src/core/{dto,error,client,manager}.rs`；验证：fmt/clippy 通过，**59 passed / 1 ignored**，真实 WebView 重启竖切通过。
- 2026-11-28：`LibraryItem` DTO 增加 `format: Option<String>` 并映射核心 `format`；修正模块头注释与 README 数据映射表的过期说明；涉及 `desktop/src-tauri/src/core/dto.rs`；验证：`cargo test --offline`（外部 target）→ 58 passed / 1 ignored。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

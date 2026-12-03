# InfoWorld 桌面契约（Tauri command / 生成类型 / 错误映射）

> 状态：**当前契约（2026-12-03）**。51 个 command = 49 个数据 + 2 个纯窗口；向量检索设置新增推理设备（`auto`/`cpu`）与运行时设备状态，内置 ONNX 模型可在 Windows 上使用 DirectML GPU。
> 代码位置：`desktop/src-tauri/src/{lib.rs,commands/**}`、`crates/iw-core/src/{dto,core,pipeline}.rs`、`desktop/src/bridge/`
> 覆盖测试：`desktop/src-tauri` 的 `cargo test`、`crates/iw-core` 的 `cargo test`（含 generated 一致性）、`desktop` 的 Vitest/typecheck。

## 1. 形态与边界

- 桌面**没有**独立核心进程、没有 Python sidecar、没有命名管道与 `runtime/core.json`。`lib.rs::setup` 打开唯一 `IwCore`，以 `Arc<IwCore>` 交给全部数据 command；不存在第二写作入口。
- 每个数据 command 都是一次 `iw_core::IwCore` 用例：`spawn_blocking` 上执行阻塞 I/O，返回 `Result<DTO, IwError>`。
- `pick_files`、`open_main_window` 是纯窗口能力，不读写核心数据。
- 前端只通过 `desktop/src/bridge/TauriDesktopBridge.ts` 的 `invoke` 访问；DTO 形状唯一来源是 `crates/iw-core/src/dto.rs` 经 ts-rs 生成的 `desktop/src/bridge/generated/`，禁止手写同名映射。浏览器开发预览使用 `MockDesktopBridge`，明确不持久化。
- 不开放任意 SQL、Shell、文件删除或秘密读取；API Key 只写不读，错误/日志/状态不回显密钥或绝对路径。

## 2. 启动与生命周期

1. `IwCore::open(None)`：数据目录解析顺序为 显式参数 → `INFOWORLD_DATA_DIR` → 默认根目录 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`；随后 `prepare_data_dir`（创建布局并把 ACL 限制到当前用户 + SYSTEM，失败即失败）→ SQLite schema 校验/迁移。
2. `start_worker()`：启动默认 parse/embed/memory/process_pipeline WorkerPool；拿不到 `jobs.worker` 锁会让 setup 失败，不出现“无 worker 的假成功”。
3. 退出事件：先 `shutdown` Agent 运行（取消、等待、保留部分文本），再停止 Worker 并释放进程锁。
4. 核心打开失败或 worker 启动失败时 setup 直接失败，UI 不会回退 Mock 或旧 sidecar。

## 3. Tauri command 清单（51 = 49 数据 + 2 纯窗口）

命令参数为 camelCase（Tauri 自动转换）；DTO 字段名以 generated TS 为准。

| 类别 | command | 参数 | 返回 |
| --- | --- | --- | --- |
| 收入 | `capture_text` | `input: CaptureTextInput` | `CaptureTextResult` |
| 收入 | `capture_file` | `path: string` | `CaptureFileResult`（`enqueue_parse=true`，返回真实 parse job id） |
| 检索 | `search_items` | `query: string`、`limit?: number`、`category?: string` | `SearchItemsResult`；空查询走 list（上限 200），非空走 search（上限 100）；category 在存储查询/检索阶段精确过滤，空白 category → validation_error；`total` 为本页条数 |
| 检索 | `list_categories` | — | `CategorySummary[] { name, count }`；未删除且非空类别，按 count desc/name asc，不读正文 |
| 检索 | `list_narratives` | `limit?: number`、`offset?: number` | `NarrativeSummary[]`；默认 50/0，limit 1–200，最近更新在前，不重建叙事 |
| 检索 | `get_item` | `id: string` | `LibraryItem \| null`（非法 UUID → `validation_error`，不存在 → null） |
| 任务 | `list_jobs` | `status?: string`、`limit?: number` | `BackgroundJob[]`（默认 50，上限 200） |
| 任务 | `job_counts` | — | `JobCounts` |
| 任务 | `cancel_job` / `retry_job` | `jobId: string` | `BackgroundJob` |
| 任务 | `get_job_details` | `jobId: string` | `JobDetails`；非流水线 `pipeline=null`，含阶段结果/错误/最新日志；非法 id/未知 id 透传 validation_error/job_not_found |
| 任务 | `narratives_for_item` | `itemId: string` | `NarrativeSummary[]`（最近更新在前；非法 id → validation_error，未知条目空数组） |
| 条目 | `delete_item` | `itemId: string` | `DeleteItemResult { itemId }`；软删除并清理关系/agent 叙事成员；未知/已删 → item_not_found，非法 id → validation_error |
| 流水线 | `get_pipeline_settings` | — | `PipelineSettingsView`（settings + 按 ordinal 排列的工序 definitions） |
| 流水线 | `update_pipeline_settings` | `settings: PipelineSettings` | `PipelineSettingsView`；严格校验，失败不写旧设置 |
| 流水线 | `get_pipeline_model` | — | `PipelineModelSettings`（options + selected；selected 失效时为 null） |
| 流水线 | `update_pipeline_model` | `input: PipelineModelInput` | `PipelineModelSettings`；两个空值清除，半空/未知 provider/model 透传 validation_error |
| Agent | `agent_ask` | `input: AgentAskInput` | `AgentAskResult`（同步一次性回答） |
| Agent | `agent_start` | `input: AgentStartInput` | `AgentRunStarted`（流式运行） |
| Agent | `agent_events` | `runId: string`、`cursor: number` | `AgentRunPage`（游标拉取 `AgentStreamEvent`） |
| Agent | `agent_cancel` | `runId: string` | `AgentCancelResult` |
| Agent | `list_agent_sessions` | `limit?: number`、`offset?: number` | `AgentSessionList`（默认 30，上限 100） |
| Agent | `get_agent_session` | `sessionId: string` | `AgentSessionDetail` |
| 模型 | `get_model_settings` | — | `ModelSettings` |
| 模型 | `save_model_providers` | `settings: ModelProvidersPatch` | `ModelSettings` |
| 模型 | `update_model_provider_key` | `settings: ModelProviderKeyInput` | `ModelSettings`（密钥只写） |
| 模型 | `list_models` | `input: ModelListInput` | `ModelList`（草稿密钥只进入请求） |
| 模型 | `test_model` | `input: ModelProbeInput` | `ModelProbe` |
| 存储 | `get_storage_settings` | — | `StorageSettings` |
| 存储 | `update_storage_settings` | `dataDir: string` | `StorageSettings`（写 `bootstrap.json`，不迁移旧库，重启生效） |
| 解析 | `get_parsing_settings` / `update_parsing_settings` | `settings: ParsingSettings` | `ParsingSettings` |
| 解析 | `parsing_status` | — | `ParsingStatus` |
| whisper | `get_whisper_model_status` | — | `WhisperModelStatus`（不含模型路径/密钥） |
| whisper | `download_whisper_model` | `profileId: string` | `WhisperModelStatus`（固定 URL + SHA1 + 临时文件 + 原子改名，可取消/续传） |
| whisper | `cancel_whisper_model_download` | — | `WhisperDownloadCancelResult` |
| whisper | `whisper_model_download_progress` | — | `WhisperDownloadProgress` |
| whisper | `import_whisper_model` / `set_whisper_model_path` | `path: string` | `WhisperModelStatus` |
| 向量 | `get_embedding_page` | — | `EmbeddingPage`（embedding 设置含 `device` + 3 个内置模型目录/安装状态 + typed 向量状态 + `runtime` 运行设备/回退原因）；不触发下载、重建或模型加载 |
| 向量 | `save_embedding_settings` | `input: EmbeddingSettingsInput`（`device?` 可选） | `EmbeddingPage`；只保存 `embedding`，不重建；内置模型必须已安装，维度由目录固定 |
| 向量 | `download_embedding_model` | `modelId: string` | `EmbeddingModelsStatus`；固定目录 id、三源回退、Range 续传、SHA-256 校验、`.part` 原子改名；阻塞到完成 |
| 向量 | `cancel_embedding_model_download` | — | `EmbeddingDownloadCancelResult`；下一次仍可续传 |
| 向量 | `embedding_model_download_progress` | — | `EmbeddingDownloadProgress`（active/modelId/字节/当前文件/文件计数） |
| 向量 | `delete_embedding_model` | `modelId: string` | `EmbeddingModelsStatus`；使用中的模型拒绝删除 |
| 向量 | `verify_embedding_model` | `modelId: string` | `boolean`；逐个文件重算 SHA-256，不一致返回 false |
| 向量 | `get_vector_status` | — | `EmbeddingVectorStatus`（generation/indexGeneration/provider/model/dimensions/status/chunkCount/expectedChunkCount/pendingChunks/usable/providerAvailable/lastError） |
| 向量 | `rebuild_vector_index` | — | `EmbeddingVectorStatus`；全量重建，阻塞，失败透传核心错误 |
| 向量 | `get_vector_rebuild_progress` | — | `EmbeddingRebuildProgress`（active/completedChunks/totalChunks）；重建期间轮询，不持久化 |
| 窗口 | `pick_files` | — | `string[]`（用户显式选择） |
| 窗口 | `open_main_window` | — | `void` |

## 4. 生成类型

- 生成命令（仓库根）：`cargo run -p iw-core --bin export`，默认写入 `desktop/src/bridge/generated/`；也可传目标目录，导出验收用例会比对 checked-in 产物与重新生成结果一致。
- `desktop/src/bridge/types.ts` 只做 `export * from "./generated"` 并保留纯界面常量；数据字段必须先改 `iw-core::dto`/`iw-domain` 再重新生成，不得手改 generated。
- 当前 **79 个生成文件**（78 个类型 + `index.ts`）覆盖收入、分类/检索、任务与叙事、流水线设置/阶段结果/日志/JobDetails、Agent、模型设置/密钥补丁、存储/解析设置、whisper 模型状态和向量检索（`EmbeddingPage`/`EmbeddingSettingsView`/`EmbeddingRuntimeStatus`/`EmbeddingModelInfo`/`EmbeddingModelsStatus`/`EmbeddingVectorStatus`/`EmbeddingSettingsInput`/`EmbeddingDownloadProgress`/`EmbeddingDownloadCancelResult`/`EmbeddingRebuildProgress`）。

## 5. 错误映射

- Rust 侧错误统一为 `IwError { code, message, details }`（`crates/iw-domain/src/error.rs`），Tauri 原样序列化给前端。
- 前端 `TauriDesktopBridge.mapInvokeError`：有非空 `code` 时**原样保留**稳定码（如 `validation_error`、`unsupported_operation`、`secret_not_supported`、`job_not_found`），只 trim 消息；空 `code` 回退 `core_error`，非结构化异常回退 `core_unavailable`。
- 领域失败不伪造成功、不返回空列表/默认设置兜底；界面按稳定码展示可诊断错误。
- 稳定码全集与保留/排除理由见 [`../crates/iw-domain/ERROR_CODES.md`](../crates/iw-domain/ERROR_CODES.md)；权威运行时集合是 `ErrorCode::ALL`。

## 6. 安全与版本约束

- 秘密只写不读：model provider key 只在 `update_model_provider_key` 输入中出现，读取设置只返回配置状态。
- 文件能力只处理用户显式选择的路径；不开放任意路径扫描。
- 模型不打包、不内置大文件；下载失败/取消不留下半个文件。
- `ipc-contract.md` 的命名管道、令牌、连接文件字段在 M7/M8 后全部失效；不要按旧字段新增桌面实现。

## 7. Windows 打包与运行时资源（M8 T2）

- **构建入口**：仓库根 `run.bat build`，或 `desktop/` 下 `npm run tauri build`（等价 `npm run tauri:build`）。`bundle.beforeBuildCommand` 先做前端构建，再运行 `scripts/prepare-tauri-bundle.ps1` 暂存真实原生输入；脚本从不创建空文件/占位二进制。
- **bundle 配置**（`desktop/src-tauri/tauri.conf.json`）：
  - `externalBin = ["binaries/infoworld", "binaries/whisper-cli"]`；Tauri 要求源文件名带 `-<target-triple>` 后缀（本机 `x86_64-pc-windows-msvc`），安装后成为安装根 `infoworld.exe`（CLI/MCP）与 `whisper-cli.exe`（ASR sidecar）。
  - `resources = { "binaries/pdfium.dll": "pdfium.dll", "binaries/DirectML.dll": "DirectML.dll" }`；安装后位于资源目录（Windows 安装根）。`DirectML.dll` 必须是 1.15+（ONNX Runtime DirectML 构建的运行时），由 `prepare-tauri-bundle.ps1` 从 ort 构建缓存/参数暂存并校验版本；Windows 自带的 1.8 不满足。
  - `targets = ["nsis", "msi"]`；`windows.webviewInstallMode = downloadBootstrapper(silent)`；`windows.nsis.installMode = currentUser`（安装无需管理员权限；干净机首次安装 WebView2 需联网）。
  - 安装包文件名：`InfoWorld_0.1.0_x64-setup.exe`、`InfoWorld_0.1.0_x64_en-US.msi`。
- **主程序文件名**：实际为 Cargo bin `infoworld-desktop.exe`，不是方案 §16.2 的 `InfoWorld.exe`。Windows 文件名大小写不敏感，`InfoWorld.exe` 会与 CLI sidecar `infoworld.exe` 在同一安装目录冲突（实测 WiX `light.exe` ICE30：同一目标文件由两个 component 安装）；因此没有设置 `mainBinaryName`。产品名/快捷方式/卸载项仍为 `InfoWorld`。
- **运行时路径**（`desktop/src-tauri/src/lib.rs`）：`setup` 在打开核心前，用 `resource_dir()` 优先、exe 目录兜底，仅在文件真实存在且环境变量未设置时导出 `IW_PDFIUM_DLL` / `INFOWORLD_WHISPER_CLI`。缺少可选 `whisper-cli` 时不设置变量，ASR 按 `transcription_unavailable` 报告，不影响应用启动；生产 release 构建不读取 Python/开发目录（`iw-parsing` 的 dev 回退只在 `debug_assertions` 下存在）。
- **DirectML 例外**：`DirectML.dll` 是静态链接的 ONNX Runtime 的加载期导入，进程启动时就要解析，不能像 pdfium 那样在 `setup` 里改环境变量。安装包必须把它放在 exe 同目录（Windows 的 `resource_dir()` 就是 exe 目录）；开发/测试机没有 1.15+ DLL 时核心自动回退 CPU，并在设置页 `runtime.fallbackReason` 显示原因。
- **开发/测试**：`build.rs` 在非 release 且打包输入未暂存时，对 Tauri 构建脚本隐去 `bundle.externalBin/resources`（仅 dev/test 语义），使干净 checkout 的 `cargo test`/`cargo build` 不依赖安装包资源；release 构建始终严格校验真实输入。
- **真实构建证据（2026-11-29，本机）**：
  - `npm run tauri build` 真实结果：**失败**——缺真实 `whisper-cli.exe`，`prepare-tauri-bundle.ps1` 明确报缺口并拒绝生成占位（日志 `target/m8-t2-plain-build-2.log`）。
  - 用 `IW_ALLOW_MISSING_WHISPER=1` + `--config src-tauri/target/tauri-bundle-without-whisper.json` 生成**诊断用**安装包（不含 ASR，不能作发布版）：NSIS 10,366,709 B / sha256 `dbfc393d…f01175`；MSI 13,815,808 B / sha256 `5501c49f…1a679ae5`。
  - 包内文件（MSI File 表与静默安装目录一致）：`infoworld-desktop.exe` 9,858,048 B、`infoworld.exe` 12,415,488 B、`pdfium.dll` 7,835,648 B、`uninstall.exe`。
  - `pdfium.dll` 来源：仓库本机 `.venv` 的 `pypdfium2_raw/pdfium.dll`（pypdfium2 5.15.2；PDFium 159.0.8149.0；PE 0x8664 x64；sha256 `42d87f68…3142b29`）。许可证：Chromium PDFium **BSD-3-Clause**，pypdfium2 wrapper **BSD-3-Clause + Apache-2.0**；许可证文本见 `.venv/Lib/site-packages/pypdfium2-5.15.2.dist-info/licenses/BUILD_LICENSES/pdfium.txt`（安装包当前未附许可证文本）。
  - 安装后 `infoworld.exe` 实测：`--version` 0.1.0；对 25 页中文 PDF 执行 `add → process → list`，parse/embed 任务 `succeeded`，抽取全文正确（验证包内 `pdfium.dll` 落点与 x64 架构有效）。
  - `pdfium.dll` 的 `IW_PDFIUM_DLL`/resource 解析与 bundle 输入顺序由 `resource_tests`（桌面 Rust）覆盖。
- **M8 T3 验收补充（2026-11-29）**：
  - 安装路径验证通过：NSIS 静默安装到中文+空格路径 exit 0，CLI 冒烟（add-text→process→list→search）通过；安装路径 GUI 在隔离 `INFOWORLD_DATA_DIR`/`WEBVIEW2_USER_DATA_FOLDER` + `--disable-gpu` 下启动/建库/退出正常。
  - 卸载/数据保留闭环通过（C 盘 `%LOCALAPPDATA%`、非管理员）：静默卸载 exit 0、文件与注册表全清、数据目录保留、重装后旧数据可读。
  - 本机 `E:\Project\InfoWorld\` 工作区内安装后卸载器报 "Error writing temporary file"（exit 2）系本机工作区目录的沙箱中介/特有 ACL 所致（同包在 C 盘、`E:\`、`E:\Project\` 均正常），不是安装包缺陷；不要把工作区目录当验收安装位置。
- **未验证/阻塞**：
  - 本机默认 WebView2 profile 创建失败（`0x800700AA`/`0x8000FFFF`）仍需隔离环境绕过；干净 Win11 首启（含 WebView2 bootstrapper 下载安装）未验证。
  - 无真实 whisper-cli + ggml 模型：ASR 未随包交付、未做真实转写。
  - 无代码签名证书：安装包未签名，SmartScreen/企业分发未验收。
  - `DirectML.dll` 资源 staging 已实现（版本校验、`tmp.*` 缓存排除），但未实际重跑 `npm run tauri build`/安装器验证；GPU 推理只在开发测试机（DirectML 1.15.4）实测，安装后的 GPU 链路未验收。
  - MSI 为 per-machine，非管理员会话 `msiexec /qn` 返回 1925；管理员实装未验证（NSIS currentUser 是无需管理员的主推形态）。
  - WebView2 离线分发（`offlineInstaller`）、自动更新不在 M8 范围。

- 流水线日志/结果不包含正文、完整 prompt、API Key、绝对路径或原始 provider 异常；`PipelineStageRunDetails.durationMs` 为 `number | null`，任务详情读取不产生副作用。

## 变更记录

- 2026-12-03：`EmbeddingSettingsView` 新增 `device`（`auto`/`cpu`），`EmbeddingSettingsInput` 新增可选 `device`，`EmbeddingPage` 新增 `runtime`（`requestedDevice`/`activeDevice`/`fallbackReason`），新增生成类型 `EmbeddingRuntimeStatus`（generated **79 文件**）；内置 ONNX 在 Windows 上可用 DirectML GPU，失败时回退 CPU。command 数量不变（51 = 49 数据 + 2 窗口）。涉及 `crates/iw-core/src/{dto,rag}.rs`、`desktop/src/bridge/**`、`desktop/src-tauri/{tauri.conf.json,build.rs}`；验证：workspace **1695 passed / 0 failed**、桌面 Rust **20 passed**、前端 **22 文件 / 246 passed** + typecheck/build（仅既有 Tauri dynamic-import 警告）；`npm run tauri build`/安装器未验证。

- 2026-12-03：新增 `get_vector_rebuild_progress`（总 51 = 49 数据 + 2 窗口），返回 `EmbeddingRebuildProgress { active, completedChunks, totalChunks }`；generated 78 文件（77 类型 + index）。涉及 `crates/iw-core/src/{dto,rag,core,export}.rs`、`desktop/src-tauri/src/commands/embedding.rs`、`desktop/src/bridge/**`；验证：desktop Rust **20 passed**、前端 **22 文件 / 240 passed**、workspace **1691 passed**。

- 2026-12-02：数据 command 增至 39（总 41）；新增 `list_categories`、`list_narratives` 与 `CategorySummary`，`search_items` 增加可选 category 并在存储查询/检索阶段过滤。generated 实际为 **69 个文件**（68 类型 + index）。涉及 `crates/iw-{storage,core}`、`desktop/src-tauri/**`、`desktop/src/bridge/**`；验证：workspace **1674 passed**、桌面 Rust **20 passed**、前端 **218 passed** + typecheck/build，69 个绑定与临时导出逐字节一致。
- 2026-12-01：数据 command 增至 37（总 39）；新增 `delete_item` 与 `DeleteItemResult`，软删除 item 并清理 pipeline 关系/agent 叙事成员；流水线孤立 target 生成单条叙事，core 新增一次性回填。generated 增至 **68 个文件**（67 导出 + index）。涉及 `crates/iw-core/src/{dto,core,export,narrative_backfill}.rs`、`crates/iw-storage/src/repositories.rs`、`crates/iw-pipeline/src/narrative.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`、`desktop/src/bridge/**`；验证：workspace **1657 passed**、桌面 Rust **16 passed**、前端 **13 files / 147 passed** + typecheck/build。
- 2026-12-01：数据 command 增至 36（总 38）；新增 `narratives_for_item`、`get_pipeline_model`、`update_pipeline_model` 与 `NarrativeSummary`/`PipelineModel*` DTO；item 云端策略默认 `cloud_allowed` 并由 core 一次性迁移旧数据。generated 增至 **67 个文件**（66 导出 + index）。涉及 `crates/iw-core/src/{dto,pipeline,pipeline_model,rag,core,cloud_migration}.rs`、`desktop/src-tauri/src/{bridge,lib}.rs`、`desktop/src/bridge/**`；验证：workspace **1647 passed**、桌面 Rust **15 passed**、前端 **13 files / 141 passed** + typecheck/build。
- 2026-12-01：`LibraryItem` 新增必填 `cloudPolicy`（来自 item `cloud_policy`），`CaptureTextInput` 新增可选 `cloudPolicy`；CLI/MCP 已可设置，桌面 UI 尚无入口。生成类型 `desktop/src/bridge/generated/{CaptureTextInput,LibraryItem}.ts` 已用 `cargo run -p iw-core --bin export` 更新，前端 mock/测试夹具同步；验证：`npm run typecheck`、`npm test` 115 passed、`desktop/src-tauri cargo test` 14 passed。
- 2026-11-30：桌面契约扩至 35 command（33 数据 + 2 窗口），新增流水线设置读取/保存与任务详情；generated 增至 62 个文件，明确设置严格校验、pipeline=null 和日志脱敏。验证：workspace **1605 passed**、desktop Rust **14 passed**、前端 **13 files / 115 passed** 且 typecheck/build 通过；真实 WebView 限制见 round18。
- 2026-11-29：M7 交付 30 个数据 command + 2 个窗口 command、ts-rs 生成类型与 `IwError` 透传；M8 T1 删除 Python 后把本文件补齐为当前桌面契约，`ipc-contract.md` 标记 superseded。涉及 `desktop/src-tauri/src/{lib,bridge}.rs`、`crates/iw-core/src/dto.rs`、`desktop/src/bridge/**`；验证：`desktop/src-tauri` `cargo test` 10 passed、`desktop` Vitest 94 passed + typecheck/build 通过（M7 主代理实测，M8 T1 复跑见 round17）。
- 2026-11-29（M8 T2）：新增 §7 Windows 打包与运行时资源；`tauri.conf.json` 补 `externalBin`/`resources`/WebView2/NSIS currentUser，`build.rs` 增加 dev/test 资源跳过，`lib.rs` 增加 bundled resource 解析与测试，新增 `scripts/prepare-tauri-bundle.ps1`；验证：真实 NSIS+MSI（无 whisper-cli 诊断版）、MSI File 表/静默安装目录检查、安装后 CLI 中文 PDF 解析；未验证项见 §7。涉及 `tauri.conf.json`、`build.rs`、`src/lib.rs`、`scripts/prepare-tauri-bundle.ps1`、`.gitignore`。
- 2026-11-29（M8 T3）：§7 更新验收结果——安装路径 CLI/GUI 冒烟通过、C 盘非管理员卸载/重装/数据保留闭环通过、工作区目录卸载失败定位为本机沙箱/ACL 环境坑、MSI 实装因需管理员权限未验证。仅文档更新；验证：全仓门禁 1491 passed / desktop 11 passed / 前端 94 passed（`target/m8-t3-*.log`），详见 round17 §3 T3。

- 2026-12-02：数据 command 增至 48（总 50），新增 `get_embedding_page`、`save_embedding_settings`、`download_embedding_model`、`cancel_embedding_model_download`、`embedding_model_download_progress`、`delete_embedding_model`、`verify_embedding_model`、`get_vector_status`、`rebuild_vector_index`；新增 8 个 embedding 生成类型（generated 77 文件）。涉及 `crates/iw-core/src/{dto,rag}.rs`、`desktop/src-tauri/src/commands/embedding.rs`、`desktop/src-tauri/src/lib.rs`、`desktop/src/bridge/**`；验证：workspace **1690 passed / 0 failed**、桌面 Rust **20 passed**、前端 **21 文件 / 232 passed** + typecheck/build。

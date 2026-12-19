# Rust 工作区（M0 基础设施）

> 覆盖代码：`Cargo.toml`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`run.bat`、`scripts/check.ps1`、`scripts/check.cmd`、`.gitignore`、`crates/inflow-domain/`、`crates/inflow-testkit/`
> 状态：**M0–M7 已交付；M8 T1 Python 清理已交付；macOS Apple Silicon（`aarch64-apple-darwin`）Phase 1–4 已全部交付并通过双端门禁、`.app`/`.dmg` 实机打包及多平台更新清单签发验证（2026-12-15）**：Python `src/`/`tests/`/`pyproject.toml` 与 `spikes/` 已删除，`run.bat` 改为 Rust/Node 开发入口。存储见 [`rust-storage.md`](rust-storage.md)，facade 见 [`rust-core.md`](rust-core.md)，任务系统见 [`rust-jobs.md`](rust-jobs.md)，CLI/MCP 见 [`rust-cli.md`](rust-cli.md)。

## 职责与边界

Rust 重写后的核心以 Cargo workspace 组织，`crates/inflow-*` 是库，`inflow-cli` 与 `desktop/src-tauri` 是两个链接同一核心的二进制。本文件覆盖第一批落地的基础设施；`inflow-storage` 见 [`rust-storage.md`](rust-storage.md)，`inflow-core` 见 [`rust-core.md`](rust-core.md)，`inflow-jobs` 见 [`rust-jobs.md`](rust-jobs.md)，进行中的 `inflow-parsing` 见 [`rust-parsing.md`](rust-parsing.md)。不覆盖尚未开工的 `inflow-rag`/`inflow-agent`/`inflow-memory`/`inflow-cli`（每个里程碑开工时新建或扩展对应文档）。

边界：

- `inflow-domain` 是**零 I/O** 的纯领域层：枚举、ID、错误码、数值上限、校验函数。它不依赖 `rusqlite`/`reqwest`/`windows`/`tempfile`，因此可以在任意平台编译与测试。
- `inflow-testkit` 是测试专用 crate：临时数据目录、环境变量守卫。它**不得依赖 `inflow-domain`**——M1 起 `inflow-storage` 会 dev-depend 它，反向依赖会形成依赖环。
- 业务代码不得绕过 `inflow-core` facade；本文件覆盖的两个 crate 都不读写数据库与用户数据目录。
- 不在本文件范围：`desktop/src-tauri` 有自己的 workspace，由 [`desktop-tauri.md`](desktop-tauri.md) 覆盖；M0.5 的 `spikes/` 已在 M8 删除，历史结论保留在方案附录 A。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `Cargo.toml` | 虚拟 workspace：`members = ["crates/*"]`（glob 发现，新增 crate 不必改这里）、`exclude = ["desktop/src-tauri"]`、`[workspace.dependencies]` 统一版本、release profile |
| `rust-toolchain.toml` | `channel = "stable"`；必需组件 rustfmt、clippy |
| `rustfmt.toml` | `edition = "2021"`、`max_width = 100`、字段初始化简写、`try` 简写 |
| `clippy.toml` | 参数/函数长度阈值 |
| `run.bat` | Windows Rust/Node 开发入口：`app` 快速复用新鲜 debug 核心或回退完整编译，`dev` 始终启动带 Rust 监听的 Tauri 开发链路；`browser` 启动 Vite Mock、`check` 跑全仓/桌面 Rust + i18n/扩展门禁 + 前端测试/typecheck、`build` 打包；不再创建 Python venv |
| `run.sh`、`run.command` | macOS / Unix 开发入口（LF，Executable）：与 `run.bat` 同款 `app`/`dev`/`browser`/`check`/`build`/`help` 子命令；自动补齐 Homebrew/Cargo/Node 版本管理器及 `/usr/sbin` 路径，`run.command` 支持在 Finder 中直接双击启动并在失败时保留窗口 |
| `build.bat` | 打包快捷入口（仓库根）：**纯 ASCII 启动器**，只负责选 PowerShell 并转发到 `scripts/package.ps1`，避免 cmd 解析长 UTF-8 批处理时的代码页错位 |
| `scripts/prepare-tauri-bundle.mjs`、`scripts/prepare-tauri-bundle.ps1` | 跨平台 Tauri 前置打包脚本：`prepare-tauri-bundle.mjs` 在 Windows 转发 `.ps1`，在 macOS 编译 release `inflow` CLI（`MACOSX_DEPLOYMENT_TARGET=14.0`）、校验并暂存 `libpdfium.dylib` 与静态 Metal `whisper-cli`，并用 `file`/`lipo -archs`/`otool -D`/`otool -L` 拦截非系统路径 dylib 泄漏 |
| `scripts/package.ps1` | 打包编排：`full`（默认）调用 `run.bat build` 产出 NSIS/MSI 后再调 `package-portable.ps1`，`installer` 只构建安装包，`portable` 只重打便携包，`help` 出用法；完成后列出产物，`NO_OPEN=1` 时不打开目录 |
| `scripts/package-portable.ps1` | 便携包组装：从 `desktop/src-tauri/target/release` 复制主程序/`inflow.exe`/`whisper-cli.exe`/`pdfium.dll`/`DirectML.dll`，写 `README.txt` 并压成 `bundle/portable/inflow_<version>_x64_portable.zip`；文件被占用时明确失败 |
| `scripts/start-desktop-app.ps1` | Windows `app` 快速启动器：校验 debug exe 新鲜度与构建环境，检查/管理 Vite 后直接运行 exe；缺 exe、输入更新或配置无法证明等价时返回码 10，由 `run.bat` 回退完整开发启动 |
| `scripts/start-desktop-app.sh` | macOS / Unix `app` 快速启动器：校验 `inflow-desktop` debug 二进制新鲜度与构建环境覆盖，基于 `netstat`/`lsof` + HTTP 页面指纹（兼容 `<title>inflow</title>` 与 `<title>信息流</title>`）检查或自管 Vite 并在退出时清理自有进程树，过期/缺失返回码 10 回退完整开发启动 |
| `scripts/check.ps1` | Windows 统一门禁核心脚本（UTF-8 BOM）：解析工具链后依次跑 workspace `fmt`/`clippy`、`desktop/src-tauri` `fmt`/`clippy`、workspace 与桌面测试、`check-i18n.mjs`、`sync-extension-locales.mjs --check` 及 `protocol.test.mjs`（`-Package` 时走指定 crate 快速路径） |
| `scripts/check.cmd` | Windows 入口（绕过默认执行策略，不改系统设置） |
| `scripts/check.sh` | macOS / Unix 统一门禁脚本（LF）：workspace + `desktop/src-tauri` `rustfmt`/`clippy -D warnings`/`cargo test`、i18n 静态守卫与浏览器扩展测试（`-p`/`--package` 走快速路径），Darwin 测试前自动创建并在退出清理 `INFOWORLD_KEYCHAIN_PATH` 临时隔离钥匙串 |
| `.github/workflows/ci.yml` | 双平台持续集成门禁（`windows-latest` + `macos-15`）：固定校验 PyPI `pypdfium2 5.15.2` 二进制 SHA-256、前端 typecheck/test/build、i18n 与浏览器扩展门禁、工作区门禁与 `desktop/src-tauri` `fmt`/`clippy`/`cargo test` |
| `crates/inflow-domain/src/error.rs` | `ErrorCode`（稳定码集合）+ `IwError`（结构体错误）+ `Result` |
| `crates/inflow-domain/src/enums.rs` | 领域枚举与 `parse` 语义 |
| `crates/inflow-domain/src/ids.rs` | ID 新类型（裸 UUID 与 `ses_`/`run-` 前缀两种形态） |
| `crates/inflow-domain/src/limits.rs` | 全部数值上限的唯一出处 |
| `crates/inflow-domain/src/locale.rs` | 纯逻辑语言标识与协商：`Locale`（`zh-CN`/`en`）、`LocalePreference`（`system`/`zh-CN`/`en`）、`AiOutputLanguage`（`follow_content`/`follow_ui`/`zh-CN`/`en`）、`match_locale_tag` 与 `resolve_locale`（条件派生 `ts-rs::TS`） |
| `crates/inflow-domain/src/validate.rs` | 纯校验/归一化函数 |
| `crates/inflow-domain/src/redact.rs` | 外部诊断的统一路径/凭据脱敏与 Unicode 截断 |
| `crates/inflow-domain/ERROR_CODES.md` | 稳定错误码冻结对照表（M8 前 Python 基线溯源；旧 Python 实现已删除，当前权威集合是 `ErrorCode::ALL`） |
| `crates/inflow-testkit/src/lib.rs` | `TempDataDir`、`with_temp_dir`、`EnvVarGuard` |

## 当前实现

### 工作区与工具链

- 虚拟 workspace（无根 package），`resolver = "2"`，成员由 `crates/*` glob 发现，当前包含 domain/storage/core/jobs/parsing/rag/agent/memory/pipeline/cli/testkit。`desktop/src-tauri` 保留自己的 `Cargo.lock` 与 `target/`，不并入 workspace。**M8 起仓库不再有 Python 代码，`spikes/` 已删除**；M0.5 的七项验证结论与移植要求保留在方案附录 A，S7 的 `ts-rs`、M3 的 `pdfium-render`/Windows OCR 均已由正式 crate 声明。
- 依赖版本集中：`base64` 0.22、`blake2` 0.10、`block2` 0.6（macOS）、`chrono` 0.4（serde）、`core-foundation` 0.10 & `core-foundation-sys` 0.8（macOS）、`fbx-rs` 0.1（纯 Safe Rust、`#![forbid(unsafe_code)]`）、`glam` 0.34、`gltf` 1.4（`default-features = false`，`utils/names/extras`）、`libc` 0.2（Unix）、`notify` 8（`default-features = false`，Windows `ReadDirectoryChangesW` + `macos_fsevent`）、`objc2` 0.6 / `objc2-foundation` 0.3 / `objc2-vision` 0.3（macOS）、`rusqlite` 0.43（`bundled`）、`reqwest` 0.13（blocking/json/rustls-no-provider）、`rustls` 0.23（ring/std/tls12）、`security-framework-sys` 2.17（macOS）、`serde` 1、`serde_json` 1、`sha2` 0.10、`stl_io` 0.11、`tempfile` 3、`thiserror` 2、`tobj` 4.0（`default-features = false`）、`ts-rs` 12.0.1（`chrono-impl` + `serde-json-impl`）、`uuid` 1（`v7` + `serde`）、`windows` 0.62（仅 Windows 目标，feature 在 use site 指定）。crate 必须用 `serde.workspace = true` 继承，不得各自写版本串。
- 构建注意：`[profile.dev.package.libsqlite3-sys] debug = false`。MSVC 14.44 在 `target/debug/build/libsqlite3-sys/...` 下编译 SQLite amalgamation 时，`cl -Z7` 会报 `D8050: failed to get command line into debug records`；关掉这一个 C 包的调试信息即可，Rust 侧不受影响（M1 落地时实测）。M4 的 ring C 文件有同样限制，`[profile.dev.package.ring] debug = false`；Rustls 使用 `rustls-no-provider` + ring，避免 AWS-LC 的同类问题，provider 由 HTTP 模块安装。
- release profile：`codegen-units = 1`、`lto = "thin"`、`opt-level = "s"`、`strip = true`，**不设** `panic = "abort"`（解析链路要用 `catch_unwind` 隔离畸形文档）。
- `rust-toolchain.toml` 只锁 `stable` 通道，不锁具体版本：仓库外的私有工具链（`..\InfoWorld-toolchain`）只装了 stable，锁版本号会让 rustup 尝试再下载一套。
- `scripts/check.ps1` 按 `run.bat` 同款顺序解析工具链：PATH 里的 `cargo` → `INFOWORLD_TOOLCHAIN` → 仓库旁的 `..\InfoWorld-toolchain`，只在本进程内设置 `CARGO_HOME`/`RUSTUP_HOME`/`PATH`，不改系统环境。全量执行时依次跑 workspace `rustfmt` / `clippy`、`desktop/src-tauri` `rustfmt` / `clippy`、workspace 与桌面 `cargo test`、`node scripts/check-i18n.mjs`、`node scripts/sync-extension-locales.mjs --check` 及 `node --test extensions/browser-clipper/protocol.test.mjs`；支持 `-Fix`（改写格式）、`-SkipTests`、`-Package <name>`（只查指定 crate）。`scripts/check.cmd` 是同功能的 `.cmd` 包装：本机默认执行策略会拒绝运行未签名 `.ps1`，包装用 `-ExecutionPolicy Bypass` 只对本次进程放行。

### 桌面启动入口

- `run.bat` / `run.bat app` 先检查 Node、Rust 与桌面依赖，再调用 `scripts/start-desktop-app.ps1`。只有 `inflow-desktop.exe` 已存在，且根 Cargo 清单/锁、`rust-toolchain.toml`、`crates/**`、`desktop/src-tauri/**`（排除解析出的 target）与已存在的根/桌面 `.cargo` 配置均不新于 exe 时，才跳过 Cargo 直接启动；`CARGO_TARGET_DIR` 相对路径以 `desktop/src-tauri` 为基准。exe 缺失、输入更新、`TAURI_CONFIG`/Rust 构建覆盖非空时返回码 10，`run.bat` 回退 `npm run tauri:dev`，不会把快速启动错误伪装成编译回退。
- 新鲜度是保守的 **mtime best-effort** 判据，不是内容指纹；不确定时回退完整开发链路。快速模式不提供 Rust watch，显式 `run.bat dev` 始终执行 `npm run tauri:dev` 并监听 Rust 变化。
- debug exe 仍从 `http://127.0.0.1:1420` 加载前端。端口归属以 TCP 监听表（`IPGlobalProperties.GetActiveTcpListeners()`）判定，不再用「连接被拒还是超时」推断——PowerShell 7 的 .NET Core 访问本机空闲端口会超时而不是被拒，旧实现把超时当占用，没开服务时也会报「端口已被非信息流页面占用」。监听表为空即自启 Vite；只有确实存在监听者时才发 HTTP 请求，返回 200 且 HTML 同时含 `<title>inflow</title>`（兼容旧版 `<title>信息流</title>`）与 `/src/main.tsx` 才算本项目页面可复用，否则明确失败并报出监听地址与 `netstat` 解析到的 PID/进程名（外部进程从不自动结束）。`run.bat dev`/`browser` 在 `npm` 之前用同一脚本的 `-PortPreflight` 复检（0 = 空闲、2 = 本项目 Vite 已在运行、3 = 其它服务占用），占用时不进入 Vite 而直接给出处置提示。没有服务时自行启动 `npm run dev`，有界等待 60 秒，退出时只清理本次创建的 app/Vite 进程树，复用的 Vite 保持运行。核心仍按既有同步 `IwCore::open → start_worker → manage` 生命周期运行，不改 command、DTO 或数据语义。

### 打包入口（`build.bat`）

- 根目录 `build.bat` 是**纯 ASCII 启动器**：`cd /d %~dp0` → 优先 `pwsh`、否则 `powershell` → 把参数转发给 `scripts/package.ps1`；失败时 `pause` 便于双击查看错误。它不重复任何构建逻辑，避免 cmd 解析长 UTF-8 批处理时的代码页错位（同 `run.bat` 已知问题）。
- `scripts/package.ps1` 是编排层：`full`（默认）= `run.bat build`（唯一构建实现：前端构建 + `prepare-tauri-bundle.mjs` / Windows `.ps1` + cargo release + tauri bundle）+ `scripts/package-portable.ps1`；`installer` 跳过便携包；`portable` 不重新编译，只用现有 `target/release` 产物重打 zip；`help` 只打印用法。完成后按 `nsis/*.exe`、`msi/*.msi`、`portable/*.zip` 列出路径与大小，并在未设置 `NO_OPEN=1` 时打开 `bundle/` 目录。
- `crates/inflow-rag/build.rs`：在 macOS 目标自动通过 `clang --print-resource-dir` 链接 `lib/darwin/libclang_rt.osx.a`，解决 `ort-sys 2.0.0-rc.15` 静态 CoreML 检测 `@available` 在 release/LTO 构建下缺少 `___isPlatformVersionAtLeast` 的问题，确保 `inflow-cli` 与 `inflow-desktop` 无须手工设置 `RUSTFLAGS` 即可完整链接。
- `scripts/package-portable.ps1` 从 `desktop/src-tauri/target/release` 复制 `inflow-desktop.exe`、`inflow.exe`、`whisper-cli.exe`、`pdfium.dll`、`DirectML.dll` 到 `bundle/portable/inflow-win64/`（固定目录名，不含版本号），写 `README.txt`，再压成 `inflow_<version>_x64_portable.zip`；版本号读 `tauri.conf.json`，只用于 zip 名与 README。缺产物或文件被运行中的实例占用时明确失败，不删除源码目录内容。

### `inflow-domain`

- **错误**：`IwError` 是结构体 `{ code: ErrorCode, message: String, details: serde_json::Map<String, Value> }`（`Debug + Clone`），不是 `thiserror` 枚举。理由：稳定码集合要能被测试整体枚举，序列化形状要固定，且错误需要 `Clone` 与跨线程传递。
  - `Display` 输出 `"{code}: {message}"`，与 Python `InfoWorldError.__str__` 一致；`Serialize` 输出 `{"code","message","details"}`，与 Python `to_dict()` 一致。
  - **不携带 source 错误链**：底层原因在调用点映射成稳定码，必要时写入 `details["reason"]` 文本；日志与错误信息不得含绝对路径。
  - 构造器覆盖常用场景：`validation(field, message)`（details 带 `field`）、`invalid_url`、`invalid_query`、`invalid_params`、`unsupported_operation`、`security_violation`、`service_closed`、`item_not_found`、`job_not_found`、`agent_session_not_found`、`agent_run_not_found`、`secret_not_supported`、`storage`、`schema`、`object_store`、`internal`。
  - `ErrorCode` 的 `ALL` 是可枚举的稳定码全集，`as_str()` 与 serde 输出必须一致（有测试保证）；对照表在 `ERROR_CODES.md`。
- **枚举**：`StorageMode`、`ItemType`、`ItemFormat`、`SecurityLevel`、`CloudPolicy`、`SourceKind`、`ActorKind`、`JobStatus`、`JobType`、`JobSubjectType`，取值与 Python 逐字一致。每个枚举提供 `as_str()`/`Display`/serde（snake_case）/`parse(value, field)`/`FromStr`；`parse` 先 trim 再按不区分大小写匹配，失败返回 `validation_error` 且 `details["allowed"]` 列出全部取值（与 Python `InfoEnum.parse` 对齐）。辅助集合：`JobStatus::TERMINAL`/`ACTIVE`、`JobType::is_item_job()`/`is_memory_job()`。
- **可选 TS 导出**：`ts-rs` feature 默认关闭，只有 `inflow-core` 启用；宏生成的字符串枚举在 feature 下派生 `TS`，不改变 serde 值，也不引入 I/O 或平台依赖。
- **ID**：宏生成的新类型，内部 `uuid::Uuid`（v7，时间有序）。裸 UUID（小写带连字符、无前缀）：`ItemId`、`SourceId`、`AssetId`、`SnapshotId`、`DocumentId`、`RevisionId`、`JobId`、`ChunkId`、`MemoryEntryId`；带前缀：`SessionId` = `ses_` + 32 位 hex，`AgentRunId` = `run-` + 带连字符 uuid。每个类型有 `new_v7()`、`from_uuid()`、`as_uuid()`、`parse(&str, field)`、`Display`、`FromStr`、serde；前缀形态的 `parse` 严格拒绝缺前缀、大写、长度不符。
- **上限**：`limits.rs` 是全项目数值上限的唯一出处（标题/URL/标签/分类、检索过滤、解析输入 5 MiB、媒体与 3D 模型各 200 MiB、快速采集图片 `MAX_IMAGE_INPUT_BYTES = 20 MiB` / 宽高 `16,384` / 总像素 `64,000,000` / 入口帧 `24 MiB` / 右键批聚合 `64`、canonical 1,000,000 字符、PDF 500 页/OCR 20 页/渲染长边 5000 像素、3D 模型解码内存 256 MiB / 5,000,000 顶点 / 500,000 渲染面 / 快照默认 640px·上限 2048px·4 MiB·单文档 4 张·30 秒渲染超时、外部监控 64 个 OS 句柄 / 500 个监控条目 / `WATCH_JOB_PRIORITY = -5` / 防抖与热点冷却/唤醒对账速率上限、whisper 1800 秒/ffmpeg 600 秒/诊断 1024 字、设置路径 1024/语言 100/模型 260 字、embedding 默认 384 与 16–8192 维/单文本 32000 字/单次 1024 条、Office 行列表数、归档展开 128 MiB、分块 10,000、任务重试与优先级、`iwmem1.` 前缀等），每条都带来源注释。
- **校验**：`normalize_title`、`normalize_tags`、`normalize_category`、`normalize_format`、`derive_title`、`normalize_http_url`、`normalize_mime_type`、`parse_uuid`、`is_uuid`、`normalize_sha256`、`normalize_object_key`、`utc_now`、`ensure_utc`。长度统计一律按 Unicode 标量（`chars().count()`）与 Python `len(str)` 对齐，不用字节数。
- **脱敏**：`redact_sensitive(value, max_chars)` 统一处理外部程序/平台诊断；检测到绝对路径时整体返回 `<path>`，检测到凭据或 token 形态时整体返回 `<secret>`，其余折叠空白后按 Unicode scalar 截断。刻意采用保守整体替换，避免带空格路径在逐 token 处理后泄露后半段。

### `inflow-testkit`

- `TempDataDir`：临时数据目录，`path()`/`into_path()`，`Drop` 时清理。
- `with_temp_dir(|dir| ...)`：闭包式辅助，避免手写生命周期。
- `EnvVarGuard`：进程内设置并恢复环境变量，带互斥锁保证并发测试串行。

## 不变量与安全约束

1. 稳定错误码集合只增不改：`ErrorCode` 的 `as_str()` 一旦发布就不得变更；序列化形状固定 `{"code","message","details"}`。
2. `inflow-domain` 零 I/O、零平台依赖：不得引入数据库、HTTP、Windows API 或文件系统访问，保证任意平台可 `cargo test`。
3. `inflow-testkit` 不依赖 `inflow-domain`，避免 M1 起形成依赖环。
4. 错误与日志不含密钥、令牌与绝对路径，`details` 里也不放绝对路径（方案 §9 第 10 条）；外部诊断必须经 `redact_sensitive`，不得在各适配器自行做逐 token 截断。
5. 校验函数的长度上限与 Python 现状一致；上限数值只在 `limits.rs` 定义，其他模块不得写魔法数字。
6. 时间一律 UTC：`ensure_utc` 只接受带时区的 `DateTime`，`utc_now()` 返回 `DateTime<Utc>`，落库用 UTC 微秒整数（M1 实现）。

## 已知限制

- M0–M7 的 crate 均已落地并由全仓测试覆盖；M8 起不再有 Python 回归基线（旧实现与测试已删除，不能声称 `pytest` 仍可运行）。
- `ErrorCode` 覆盖 M8 前 Python 现状全部稳定码（除被删除的 IPC/运行时层）；`ERROR_CODES.md` 是从旧基线生成的冻结对照表，生成脚本保留在 `crates/inflow-domain/tools/` 作历史资料，不再可重新扫描。
- `normalize_http_url` 是**刻意**复刻 CPython `urlsplit` 的怪癖（例如接受 `http://[::1]x/`、把越界端口判成 `url is malformed` 而不是 `invalid port`）：目标是「拒绝理由与现状一致」，不是「更严格」。
- `inflow-testkit` 的临时目录会按候选链回退：`INFOWORLD_TEST_TEMP` → `CARGO_TARGET_TMPDIR` → 系统 temp → `<repo>/target/testkit-tmp`。原因是受限沙箱里测试进程连 `%TEMP%` 都写不进去（实测 EACCES）；正常环境仍落在系统 temp，但回退路径意味着极端情况下会在仓库 `target/` 里留临时目录。
- `scripts/check.ps1`/`check.cmd` 与 `scripts/check.sh` 现均已统一串跑 workspace、`desktop/src-tauri`（`fmt`/`clippy`/`test`）、`check-i18n.mjs` 与浏览器扩展校验（指定 `-Package` / `-p` 时仍保持单 crate 快速路径）；前端门禁在 `desktop/` 跑 `npm test` / `npm run typecheck` / `npm run check:i18n`。
- `.github/workflows/ci.yml` 已接入 `windows-latest` + `macos-15` 双平台 PR/push 门禁；Windows 本地通过 `cmd /c scripts\check.cmd` 与前端检查复核，macOS `./scripts/check.sh` 与远端 CI 运行待目标主机验证。
- 未做 `cargo doc` 与文档测试；公共 API 的 rustdoc 覆盖度中等。
- `.ps1` 直接双击/`&` 调用会被执行策略拦，必须走 `check.cmd`（或显式 `-ExecutionPolicy Bypass`）。含中文的 `.ps1` 必须存成 **UTF-8 with BOM**：Windows PowerShell 5.1 对无 BOM 文件按 ANSI（936）解码，中文会破坏引号配对并直接解析失败；`scripts/check.ps1`、`scripts/prepare-tauri-bundle.ps1`、`scripts/start-desktop-app.ps1` 已统一带 BOM。
- `app` 的新鲜度检查依赖文件 mtime，不能抵抗保留时间戳的外部改写；需要绝对可复现构建证据时仍用 `dev`/`build`。快速模式只省去看得见的 Cargo 暖检查，首次/更新后的编译、依赖安装以及大库启动时同步全文/向量代际重建仍可能耗时；本轮未做核心后台化。自建 Vite 的正常退出清理由 `finally` + 进程树终止实现；强制杀掉启动器进程时的进程树回收不作保证。
- `run.bat` 是 UTF-8 无 BOM 的 cmd 脚本，靠 `chcp 65001` 显示中文；cmd 在代码页切换附近偶发把一行中文 `echo` 拆错（实测曾把 `:app_fallback` 的一行当未知命令执行）。批次提示因此保持单行短句，详细说明交给 PowerShell 输出；不会为了压缩体积改写 `chcp`。

## 测试

| 范围 | 位置 | 覆盖点 |
| --- | --- | --- |
| 错误 | `crates/inflow-domain/src/error.rs` 内联 `#[test]` | 稳定码全集无重复、`as_str()` 与 serde 一致、被排除的 IPC 码不存在、序列化形状、`Display` 前缀、`details.field` |
| 枚举 | `crates/inflow-domain/src/enums.rs` | 取值与 Python 一致、`parse` 的大小写/空白容错、`allowed` 列表、终端/活跃状态集合 |
| ID | `crates/inflow-domain/src/ids.rs` | 前缀形态生成与解析、非法形态拒绝、serde 往返 |
| 上限 | `crates/inflow-domain/src/limits.rs` | 关键常量与 Python 现状数值一致 |
| 校验 | `crates/inflow-domain/src/validate.rs` | 标题/标签/分类/格式归一化、URL 各类拒绝、MIME、SHA-256、对象键 |
| 脱敏 | `crates/inflow-domain/src/redact.rs` | Windows/POSIX/UNC/file URI 整体路径脱敏、凭据/token 形态、Unicode 截断与零上限 |
| 测试基建 | `crates/inflow-testkit/src/lib.rs` | 临时目录生命周期与清理、环境变量设置与恢复 |
| 桌面启动入口 | `run.bat`、`scripts/start-desktop-app.ps1` 的语法/回退与真实 WebView2 冒烟 | pwsh 7.7 与 Windows PowerShell 5.1 解析（含 UTF-8 BOM 与中文提示）、构建覆盖及源码过期回退码 10、无参数 `run.bat` 在隔离数据目录约 1.96 秒加载真实 React `.search-app-shell` 与 `TauriDesktopBridge`（Windows PowerShell 5.1 直启亦通过）、复用 Vite 不被测试清理；端口状态四态实测：监听表为空 → 0、外部监听但不响应 → 3（带监听地址与 PID/进程名）、真实 Vite 页面指纹 → 2、杀掉后回到 0；`run.bat app` 自启 Vite → `[就绪]` → 直启 exe 的真实链路 |

门禁命令：

```powershell
.\scripts\check.ps1                 # fmt + clippy(-D warnings) + test
.\scripts\check.ps1 -Package inflow-domain
```

## 变更记录

- 2026-12-19（Windows 快速启动 Vite 页面指纹同步）：多语言入口已将 `desktop/index.html` 改为 `<html lang="en">` 与 `<title>inflow</title>`，但 `scripts/start-desktop-app.ps1` 仍只接受旧 `<title>信息流</title>`，导致 Vite 已正常监听 1420 后仍被判为外部服务并等待 60 秒超时。`Get-ViteState` 现与 Unix 启动器一致，同时接受 `inflow` 与旧中文标题，并继续要求 `/src/main.tsx` 指纹；未改端口归属、进程清理或 Cargo 回退逻辑。验证：PowerShell 5.1 AST 0 错误且脚本保留 UTF-8 BOM，真实 Vite 页面 `-PortPreflight` 返回项目运行中码 2；从空闲端口实际执行 `run.bat`，自启 Vite 后输出 `[就绪]` 并直启 debug 应用，真实 React `.search-app-shell` 与 `TauriDesktopBridge` 挂载成功，测试后自有应用/Vite 进程均清理。

- 2026-12-18（多语言支持 Phase 6 — 全仓门禁收口与 CI 对齐）：将 `desktop/src-tauri`（`fmt` / `clippy --all-targets -- -D warnings` / `test`）、`scripts/check-i18n.mjs`、`scripts/sync-extension-locales.mjs --check` 与 `extensions/browser-clipper/protocol.test.mjs` 统一接入 `scripts/check.ps1`、`scripts/check.sh`（保持 LF）及 `.github/workflows/ci.yml`（Windows + macOS 作业），保留 `-Package` / `-p` 单 crate 快速路径，并同步更新 `run.bat` / `run.sh` check 提示与 `scripts/prepare-tauri-bundle.ps1` 暂存验证。涉及 `scripts/{check.ps1,check.sh}`、`run.{bat,sh}`、`.github/workflows/ci.yml`、`docs/modules/rust-workspace.md`；验证：`check.ps1` 保留 UTF-8 BOM（`EF BB BF`）且在 PowerShell 5.1 与 pwsh 7 解析 0 错误、`check.sh` / `run.sh` 无 CR、`ci.yml` PyYAML 校验通过、`cmd /c scripts\check.cmd` 全绿（workspace **132 suites / 2249 passed / 0 failed / 5 ignored**、`desktop/src-tauri` **4 suites / 117 passed / 0 failed**、`check-i18n` **139 文件 / 0 违规**、`sync-extension-locales --check` 通过、`protocol.test.mjs` **11 passed / 0 failed**）、`scripts/prepare-tauri-bundle.ps1` 暂存通过、`package-portable.ps1` 双宿主 AST 0 错误（macOS `./scripts/check.sh`、便携包重打 zip 与 GitHub Actions 云端流水线未在本机执行）。

- 2026-12-16（审查修复 — `inflow-updater` 日志并发写竞争）：将 `crates/inflow-updater/src/launcher.rs` 中 PowerShell `Write-UpdateLog` 从 `Add-Content`（Windows PowerShell 5.1 默认 `FileShare.None`，与并发读句柄冲突抛出 `GetContentWriterIOError` 并被空 `catch {}` 吞掉，15×8 并发复现 `launcher.rs:658` 超时 **19/120**）改为 `FileStream(Append, Write, FileShare.ReadWrite | Delete)` + UTF-8 无 BOM `StreamWriter` + 20×25ms 重试；抽出 `spawn_windows_apply_update_child`，让启动回归测试等待 `child.try_wait()` 并校验退出码与完整日志，新增 `write_update_log_succeeds_while_log_file_is_open_for_shared_read` 确定性回归测试。涉及 `crates/inflow-updater/src/launcher.rs`、`docs/{updater-design.md,modules/{desktop-tauri,rust-workspace}.md}`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-updater --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-updater --locked` **3 suites / 20 passed / 0 failed**、`cargo check --manifest-path desktop/src-tauri/Cargo.toml --locked` exit 0、两项 `launcher` 测试各 15×8 并发 **120/120**、`DETACHED_PROCESS` 父进程 **30/30**、全量 `cargo test` **5/5**、20 用例二进制 **10/10** 通过，`target/test-tmp` 残留 **0**（真实打包 GUI `inflow-desktop.exe` 重启更新与长时外部独占锁风险仍待实机验收）。

- 2026-12-16（Windows 应用内更新重启无反应修复）：`crates/inflow-updater/src/launcher.rs` 的 `spawn_windows_apply_update` 去掉 `DETACHED_PROCESS`，仅保留 `CREATE_NO_WINDOW`（配合 `Stdio::null()`），避免 powershell.exe 在控制台宿主启动后、脚本引擎初始化前静默退出，导致下载校验完成后不替换也不重启；新增 `spawned_portable_apply_helper_executes_the_powershell_script` 测试，真实经 `spawn_apply_update` 启动临时便携更新并等待脚本写出成功日志。涉及 `crates/inflow-updater/src/launcher.rs`、`docs/updater-design.md`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-updater --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-updater --locked` **19 passed / 0 failed**、`cmd /c scripts\check.cmd` → fmt/clippy 通过、workspace **132 suites / 2248 passed / 0 failed / 5 ignored**。

- 2026-12-16（多语言审查修复 — AI 生成语言共享策略辅助）：在 `inflow-domain::locale` 新增 `Locale::english_name`、`AiOutputLanguage::fixed_locale`、`language_checkpoint_key`、`detect_text_locale`、`effective_ai_locale`、`AiPromptTarget`（6 类提示词目标）与 `ai_language_instruction`，并在 `lib.rs` 导出，供 `inflow-agent` / `inflow-rag` / `inflow-pipeline` / `inflow-core` 统一使用；涉及 `crates/inflow-domain/src/{locale,lib}.rs`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-domain --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-domain --locked` **3 suites / 152 passed / 0 failed**。

- 2026-12-16（多语言支持 Phase 1）：在 `inflow-domain` 新增纯逻辑模块 `locale.rs`（`Locale`、`LocalePreference`、`AiOutputLanguage`、`match_locale_tag`、`resolve_locale` 并在 `lib.rs` 导出，条件派生 `ts-rs::TS`，零新增第三方 crate）；涉及 `crates/inflow-domain/src/{locale,lib}.rs`；验证：`cargo fmt --all --check` 通过、`cargo test -p inflow-domain --locked` **151 passed / 0 failed**、`cargo clippy --workspace --all-targets --locked -- -D warnings` 0 警告。

- 2026-12-16（`quick_capture_review.md` 审查修复）：`inflow-updater::launcher` 在 Windows 便携版替换与回滚脚本纳管 `browser-clipper` 目录；`scripts/package-portable.ps1` 改为 `Get-ChildItem -LiteralPath -Force` + `Compress-Archive -LiteralPath`；`scripts/prepare-tauri-bundle.mjs` 支持 `--target` 传参及 `--skip-cli-build` 目录回退；`.github/workflows/release.yml` 拆出独立 `inflow-browser-clipper-<version>-chromium.zip` 与 `-firefox.zip` 并全部附带发布。涉及 `crates/inflow-updater/src/launcher.rs`、`scripts/{package-portable.ps1,prepare-tauri-bundle.mjs}`、`.github/workflows/release.yml`；验证：`cmd /c scripts\check.cmd` → fmt/clippy 0 警告、workspace **132 suites / 2216 passed / 0 failed / 5 ignored**（`inflow-updater` **2 suites / 16 passed**）、`node --check scripts/prepare-tauri-bundle.mjs` exit 0、`package-portable.ps1` AST 校验 exit 0（macOS `./scripts/check.sh` 与发布流水线未在本机执行）。

- 2026-12-16：为全局快速采集在 `inflow-domain::limits` 新增 5 个集中上限常量（`MAX_IMAGE_INPUT_BYTES` 20 MiB、`MAX_CAPTURED_IMAGE_DIMENSION` 16,384、`MAX_CAPTURED_IMAGE_PIXELS` 64,000,000、`MAX_INGRESS_FRAME_BYTES` 24 MiB、`MAX_CONTEXT_MENU_BATCH` 64），同步 `scripts/package-portable.ps1` 与 `.github/workflows/release.yml` 打包 `browser-clipper` 扩展资源，零新增第三方 workspace crate；涉及 `crates/inflow-domain/src/limits.rs`、`scripts/{prepare-tauri-bundle.{mjs,ps1},package-portable.ps1}`、`.github/workflows/release.yml`；验证：`cmd /c scripts\check.cmd` → fmt/clippy 通过、workspace **137 suites / 2316 passed / 0 failed / 5 ignored**（`inflow-domain` **147 passed**），`node --check scripts/prepare-tauri-bundle.mjs` exit 0（macOS `./scripts/check.sh` 与发布流水线未在本机执行）。

- 2026-12-15（macOS Phase 4：多平台自动更新引擎与四作业扇出/扇入发布 CI）：扩展 `crates/inflow-updater` 支持 `macos-aarch64`（`appTarGz`/`dmg`）、`InstallKind::MacosApp`（`"macos_app"`）、`macos_bundle.rs` 安全 tar.gz 解包及符号链接逃逸校验、`launcher.rs` POSIX `/bin/sh` 原子 `.app` 替换与失败回滚，并升级 `inflow-updater-sign` 统一合并 Windows + macOS 产物签发单份清单；重构 `.github/workflows/release.yml` 为 `check` / `build-windows-x64` / `build-macos-arm64` / `publish` 四作业流水线（详情见 [`updater-design.md`](../updater-design.md) 与 [`desktop-tauri.md`](desktop-tauri.md)）。验证：Windows `cmd /c scripts\check.cmd`（`rustfmt` + `clippy` + **131 suites / 2197 passed / 0 failed / 5 ignored**）、`desktop/src-tauri`（`clippy -D warnings` + **4 suites / 70 passed / 0 failed**）、`desktop/` 前端（`typecheck` + `npm test` **59 文件 / 619 passed / 0 failed** + `build`）；macOS `bash ./scripts/check.sh`（`rustfmt` + `clippy` + workspace **131 suites / 2161 passed / 0 failed / 5 ignored**，含 `inflow-updater` **17 passed** + `desktop/src-tauri` **4 suites / 70 passed / 0 failed**）、`desktop/src-tauri` `clippy -D warnings`、Ruby YAML 语法校验及真实 `inflow.app` + `.dmg` 的 `inflow-updater-sign` 多平台 `build-manifest` / `verify` 冒烟全部通过。
- 2026-12-15（macOS Phase 3：跨平台前置打包脚本、`inflow-rag` `clang_rt.osx` 链接修复与双端 `.app`/`.dmg` 验证）：新增跨平台 `scripts/prepare-tauri-bundle.mjs`（Windows 转发 `prepare-tauri-bundle.ps1`；macOS 构建 release `inflow` CLI、暂存 `libpdfium.dylib` 与静态 Metal `whisper-cli`，并用 `file`/`lipo -archs`/`otool -D`/`otool -L` 校验）及 `crates/inflow-rag/build.rs`（macOS 链接 `clang_rt.osx` 修复 release/LTO 构建 `ort-sys` 缺少 `___isPlatformVersionAtLeast`）；同步更新 `.gitignore`、`desktop/src-tauri` 与前端适配（详见 [`desktop-tauri.md`](desktop-tauri.md)、[`desktop-ui.md`](desktop-ui.md)）。验证：Windows `cmd /c scripts\check.cmd`（**131 suites / 2195 passed / 0 failed / 5 ignored**）、`desktop/src-tauri`（`clippy -D warnings` + **4 suites / 69 passed / 0 failed**）与 `desktop/` 前端（`npm test` **59 文件 / 619 passed / 0 failed** + `typecheck` + `build`）；macOS `bash ./scripts/check.sh`（workspace **131 suites / 2156 passed / 0 failed / 5 ignored** + `desktop/src-tauri` **4 suites / 69 passed / 0 failed**）、`desktop/src-tauri` `clippy -D warnings`、`desktop/` 前端（`npm test` **59 文件 / 619 passed / 0 failed** + `typecheck` + `build`）及 `CI=true npm run tauri:build`（`inflow.app` 85.13 MiB + `inflow_0.1.7_aarch64.dmg` 34.80 MiB、`codesign --verify --deep --strict`、`otool -L` 与 `hdiutil verify`）全部通过。

- 2026-12-15（macOS Phase 2：Apple Framework 依赖收敛与双平台实机验收）：根 `Cargo.toml` 新增 macOS 集中依赖 `block2 = "0.6"`、`core-foundation-sys = "0.8"`、`objc2 = "0.6"`、`objc2-foundation = { version = "0.3", default-features = false }`、`objc2-vision = { version = "0.3", default-features = false }` 供 `inflow-parsing`（Apple Vision OCR）、`inflow-core`（macOS 监控/电源/`EcoQosGuard`）及 `desktop/src-tauri` 原生能力实现使用；同步在 `inflow-parsing` 加入进程级 `PDFIUM_LOCK` 修复多核并发 `FPDF_GetLastError()` 竞态、在 `inflow-core` 为 `WatchService::start` 增加就绪握手消除 E-core 时序竞态。涉及 `Cargo.toml`、`Cargo.lock`、`crates/inflow-{parsing,core}/**`、`desktop/src-tauri/**`、`docs/**`；验证：Windows `cmd /c scripts\check.cmd`（`rustfmt` + `clippy -D warnings` + **131 suites / 2195 passed / 0 failed / 5 ignored**）与 `desktop/src-tauri`（`clippy -D warnings` + **4 suites / 69 passed / 0 failed**），macOS `bash ./scripts/check.sh`（`rustfmt` + `clippy -D warnings` + workspace **131 suites / 2156 passed / 0 failed / 5 ignored** + `desktop/src-tauri` **4 suites / 68 passed / 0 failed**）与 `desktop/src-tauri` `clippy -D warnings` 全部通过。

- 2026-12-15（macOS Phase 1：工作区依赖、`check.sh` 与双平台 CI）：根 `Cargo.toml` 为 `notify` 启用 `features = ["macos_fsevent"]` 并新增 `libc = "0.2"`、`core-foundation = "0.10"`、`security-framework-sys = "2.17"`；`crates/inflow-updater/src/launcher.rs` 为 PowerShell 解析与替换测试收窄为 `#[cfg(all(test, windows))]`（并统一 `cargo fmt --all` 对齐 `inflow-updater` 既有格式）；新增 LF 编码 `scripts/check.sh`（以 `100755` 跟踪、`.gitattributes` 锁定 `*.sh text eol=lf`，macOS 测试期间通过 `INFOWORLD_KEYCHAIN_PATH` 自动建拆临时文件钥匙串）与 `.github/workflows/ci.yml`（`windows-latest` + `macos-15`，macOS 侧通过 `bash ./scripts/check.sh` 执行门禁，分别校验 PyPI `pypdfium2 5.15.2` `win_amd64` / `macosx_13_0_arm64` wheel 与二进制哈希），同时修正 `crates/inflow-rag/tests/settings.rs` 凭据测试使之在 `windows` 与 `macos` 同时运行并更新 `docs/macos-adaptation-plan.md` 中 `macosx_13_0_arm64` 文件名。涉及 `Cargo.toml`、`Cargo.lock`、`.gitattributes`、`scripts/check.sh`、`.github/workflows/ci.yml`、`crates/inflow-updater/**`、`crates/inflow-rag/tests/settings.rs`、`docs/macos-adaptation-plan.md`；验证：Windows `cmd /c scripts\check.cmd`（`rustfmt` + `clippy` + **131 suites / 2190 passed / 0 failed / 5 ignored**）与 `desktop\src-tauri cargo test`（**4 suites / 64 passed / 0 failed**），macOS `./scripts/check.sh`（`rustfmt` + `clippy` + workspace **131 suites / 2144 passed / 0 failed / 5 ignored** + `desktop/src-tauri` **4 suites / 61 passed / 0 failed**）。

- 2026-12-13（便携包目录名固定）：`scripts/package-portable.ps1` 的解压目录由 `inflow-<version>-win64` 改为固定 `inflow-win64`（不再带版本号）；zip 名 `inflow_<version>_x64_portable.zip` 与 README 里的版本号不变。涉及 `scripts/package-portable.ps1`、`docs/modules/rust-workspace.md`；验证：脚本在 pwsh 7.7 下解析通过并实跑，产出 `bundle/portable/inflow-win64/` 与 `inflow_0.1.2_x64_portable.zip`。

- 2026-12-12（项目更名「信息流 / inflow」）：11 个 crate 的包名、lib 名与目录名由 `iw-*` 全部改为 `inflow-*`（`iw-core`→`inflow-core` … `iw-testkit`→`inflow-testkit`），根 `Cargo.toml` 注释与 `Cargo.lock` 同步，`scripts/check.ps1` 说明文字同步为 inflow；工具链目录 `..\InfoWorld-toolchain` 与 `INFOWORLD_TOOLCHAIN` 保留不改。涉及 `crates/`、`Cargo.toml`、`Cargo.lock`、`scripts/check.ps1`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-08（外部文件/文件夹监控基础）：根 `Cargo.toml` 集中加入 `notify = { version = "8", default-features = false }`；`inflow-domain::limits` 新增 `WATCH_JOB_PRIORITY = -5` 与 14 个外部监控/节能上限常量（OS 句柄 64、监控条目 500、防抖范围、风暴阈值、重型文件阈值、电池低电阈值、热点熔断/冷却、休眠唤醒对账延时与速率、前台让路窗口、额外忽略规则数量与长度等）及一致性单测 `watch_limits_are_consistent`。涉及 `Cargo.toml`、`Cargo.lock`、`crates/inflow-domain/src/limits.rs`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-domain --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-domain` **146 passed / 0 failed**（lib 113 + models 24 + retrieval 9）。

- 2026-12-08（3D 模型解析与快照基础）：根 `Cargo.toml` 集中加入纯 Safe Rust 3D 解析与数学依赖（`fbx-rs 0.1`、`tobj 4.0`、`gltf 1.4`、`stl_io 0.11`、`glam 0.34`，零 C/FFI 与原生构建脚本）；`inflow-domain` 新增 `ItemType::Model3d`（`"model_3d"`）、`ItemFormat::Model3d`（`"model_3d"`）、`SnapshotId`（裸 UUIDv7 新类型）、5 个稳定错误码（`invalid_model_3d` / `model_3d_empty` / `model_3d_too_complex` / `model_render_failed` / `model_renderer_unavailable`，全集增至 100 项）与 16 个 3D 解析/快照上限常量及单测。涉及 `Cargo.toml`、`Cargo.lock`、`crates/inflow-domain/src/{enums,error,ids,limits}.rs`；验证：改动文件 `rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-domain --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-domain` **145 passed / 0 failed**（lib 112 + models 24 + retrieval 9）。

- 2026-12-06：新增根目录打包入口 `build.bat`。批处理只做 ASCII 启动器（避免 cmd 解析长 UTF-8 批处理的代码页错位），逻辑放在 `scripts/package.ps1`：`full`（默认）调用 `run.bat build` 产出 NSIS/MSI 后再调 `scripts/package-portable.ps1` 组装便携 zip，`installer` 只构建安装包，`portable` 只用现有 release 产物重打 zip，`help` 出用法；完成后列出产物并在未设置 `NO_OPEN=1` 时打开 `bundle/`。便携包版本号读 `tauri.conf.json`，缺产物或文件被运行中实例占用时明确失败。涉及 `build.bat`、`scripts/package.ps1`、`scripts/package-portable.ps1`、`README.md`、`docs/modules/rust-workspace.md`、`docs/desktop-contract.md`；验证：`build.bat help`、`build.bat portable`、`build.bat full` 均 exit 0（`full` 产出 NSIS/MSI/便携 zip），两个脚本在 Windows PowerShell 5.1 与 pwsh 7.7 下解析通过。

- 2026-12-06：修通 Windows 打包链路并出完整安装包。`scripts/prepare-tauri-bundle.ps1` 与 `scripts/check.ps1` 补 UTF-8 BOM（Windows PowerShell 5.1 按 ANSI 解码无 BOM 的中文脚本会直接解析失败，而 `tauri build` 的 `beforeBuildCommand` 正是用 `powershell` 调用前者）；prepare 脚本复制 whisper 时补「源=目标」守卫，已暂存过 sidecar 的机器重复打包不再报 `Cannot overwrite the item ... with itself`。whisper 按用户选择从 whisper.cpp v1.9.2 源码静态编译单文件 `whisper-cli.exe`（1.91 MB，x64，无外部 DLL；官方 `whisper-bin-x64.zip` 是动态链接包，`externalBin` 只接受单文件），README 补静态编译命令。产物：NSIS `inflow_0.1.0_x64-setup.exe`（30.94 MiB）、MSI `inflow_0.1.0_x64_en-US.msi`（40.21 MiB）、便携包 `inflow_0.1.0_x64_portable.zip`（42.9 MB，五个文件 + README）。涉及 `scripts/prepare-tauri-bundle.ps1`、`scripts/check.ps1`、`README.md`、`docs/modules/rust-workspace.md`；验证：两台宿主解析通过；`run.bat build` 全流程 exit 0；NSIS 静默安装到默认目录（`%LOCALAPPDATA%\信息流`）后应用启动并建库（隔离 `INFOWORLD_DATA_DIR`），静默卸载 exit 0 且文件/注册表/快捷方式清理，仅保留用户 `data` 目录；便携包解压后应用启动建库；安装目录内 `whisper-cli.exe --help` exit 0。已知：把 NSIS 安装到 E:（`%TEMP%` 在 C:）时静默卸载返回 2（NSIS 自解压到 `%TEMP%` 失败，测试机残留过 `~nsu*.tmp`，清理后 C: 默认安装卸载正常），建议保持默认安装位置。

- 2026-12-06：修复 `run.bat app` 在 1420 空闲时误报「端口已被非信息流页面占用」。根因是 `Get-ViteState` 用「连接被拒还是超时」判断端口：PowerShell 7（.NET Core）访问本机空闲端口会超时而不是被拒，于是被判成占用。改为先读 `IPGlobalProperties.GetActiveTcpListeners()` 的监听表，只有确实存在监听者才发 HTTP 页面指纹（3 次、每次 1.5 秒，吸收 Vite 冷启动/重编译时的短暂不响应）；占用时输出监听地址与 `netstat` 解析到的 PID/进程名，外部进程仍不自动结束。新增 `-PortPreflight`（0 空闲 / 2 本项目 Vite / 3 其它占用），`run.bat dev` 与 `browser` 在 `npm` 之前复检；启动器改用 `-NoNewWindow` 启动 exe，让 debug 构建的 panic/日志回到 `run.bat` 窗口，非零退出码另打一行提示；`run.bat` 的回退提示合并为单行短句（规避 cmd 在代码页切换附近拆错中文 `echo` 的既有问题）。涉及 `scripts/start-desktop-app.ps1`、`run.bat`、`README.md`、`desktop/README.md`、`docs/modules/rust-workspace.md`；验证：pwsh 7.7 与 Windows PowerShell 5.1 解析通过（脚本必须保留 UTF-8 BOM，否则 5.1 按 ANSI 解码直接解析失败）；端口四态实测为空闲 0 / 外部无响应监听 3（报出 PID）/ 真实 Vite 页面 2（报出 node PID）/ 清理后回到 0；真机 `run.bat app` 快路径自启 Vite → `[就绪]` → 运行 `inflow-desktop.exe`（窗口「信息流悬浮球」），Vite 占用时 `run.bat dev` 提前失败并报出 PID；未改 Rust/TS 源码。注意：强杀应用会留下 `jobs.worker` 进程锁租约（默认 300 秒），租约内重开会以 `job_state_error` panic 退出，这是既有设计不是本次引入。

- 2026-12-06：默认 `run.bat`/`app` 新增新鲜 debug 核心直启、Vite 页面归属检查与自有进程树清理，源码/构建配置变化时以码 10 回退完整编译，`dev` 保留 Rust 监听；涉及 `run.bat`、`scripts/start-desktop-app.ps1`、`README.md`、`desktop/README.md`；验证：pwsh 7.7 / Windows PowerShell 5.1 语法与真实直启通过，无参数 `run.bat` 隔离 WebView2 React 首屏 **1.961s**、真实 `TauriDesktopBridge`，构建覆盖/源码过期均回退 10，桌面 Rust **31 passed**，前端 **30 文件 / 376 passed** + typecheck；workspace `cargo test --workspace --no-fail-fast` → **2000 passed / 1 failed / 4 ignored**，唯一失败为既有 `desktop.rs:1160` 的 `HybridSearchHit` 旧字段断言；`run.bat check` 另被既有 rustfmt 差异与 `inflow-core/src/agent.rs` `large_enum_variant` 阻塞，本轮未改 Rust 源码。
- 2026-12-02：架构优化 Phase 2：`inflow-domain` 新增 `JobTypeSpec`/`JOB_TYPE_SPECS` 单点表（job_type、subject、priority、worker），`is_item_job`/`is_memory_job`、`inflow-jobs` 的 subject 与 `inflow-core` worker 集合均由表派生；新增 domain/core/storage 三道防漏登记测试（每型恰好一行、worker 集合、schema CHECK 覆盖）。涉及 `crates/inflow-domain/src/enums.rs`、`crates/inflow-jobs/src/{models,queue}.rs`、`crates/inflow-core/src/core.rs`、`crates/inflow-storage/tests/schema.rs`；验证：`cargo test -p inflow-domain -p inflow-jobs -p inflow-storage` **369 passed**、workspace **1668 passed / 0 failed**。
- 2026-11-30：新增 `inflow-pipeline` workspace 成员与 `PIPELINE_JOB_PRIORITY=-2`，JobType 新增 process_pipeline；不新增第三方依赖版本。验证：`cmd /c scripts\check.cmd` → fmt/clippy 通过，**1605 passed / 0 failed / 0 ignored**（含 3 条多进程子进程重复输出的既有统计口径）。新模块索引与开发流程已同步。
- 2026-11-29：M8 T3 最终门禁复跑：`cmd /c scripts\check.cmd` → rustfmt 通过 / clippy `-D warnings` 0 警告 / cargo test 92 条 `test result: ok` 朴素求和 **1491 passed / 0 failed / 0 ignored**（同口径含 3 条子进程重复打印），日志 `target/m8-t3-check.log`；仅文档更新，无代码改动。
- 2026-11-29：M8 T1 删除 `src/`、`tests/`、`pyproject.toml`、`spikes/`，`run.bat` 重写为 Rust/Node 开发入口（app/dev、browser、check、build），`scripts/check.*` 保持纯 Rust 门禁，根 `Cargo.toml` 去掉 `spikes/*` 排除，`.gitignore` 去掉 Python/spike 条目；涉及 `Cargo.toml`、`run.bat`、`scripts/`、`.gitignore`、`docs/`；验证：`cmd /c scripts\check.cmd` 与桌面/前端门禁见 round17。
- 2026-11-29：M7 完成 CLI/MCP 与桌面 32 command，workspace 成员新增 `inflow-cli`；全仓 **1491 passed**，桌面 **10 passed**，前端 **94 passed**。
- 2026-11-29：M4 T1 审查将 embedding 默认 384、16–8192 维、单文本 32000 字与单次 1024 条上限集中到 `inflow_domain::limits`；验证：全仓 **748 passed / 0 failed**。
- 2026-11-29：M4 T0 新增 `inflow-rag`、BLAKE2b 与 reqwest/Rustls ring 依赖，ring 仅关闭 C debug info 以规避 MSVC D8050；涉及 `Cargo.toml`、`Cargo.lock`、`crates/inflow-rag/`；验证：全仓 `scripts\check.cmd` → **713 passed / 0 failed**，rustfmt/clippy 通过。
- 2026-11-29：M3 T6 审查将设置路径 1024、语言 100、模型 260 字上限集中到 `inflow_domain::limits`；涉及 `crates/inflow-domain/src/limits.rs`；验证：全仓 `scripts\check.cmd` → **686 passed / 0 failed**，rustfmt/clippy 通过。
- 2026-11-29：M3 T5 审查将 whisper 1800 秒、ffmpeg 600 秒、ASR 诊断 1024 字与流摘录 16 KiB 纳入 `inflow_domain::limits`；涉及 `crates/inflow-domain/src/limits.rs`；验证：全仓 `scripts\check.cmd` → **666 passed / 0 failed**，rustfmt/clippy 通过。
- 2026-11-29：M3 T4 审查将 Pdfium 渲染长边 5000 像素上限集中到 `inflow_domain::limits::MAX_PDF_RENDER_DIMENSION`，避免 parser 私有资源上限漂移；涉及 `crates/inflow-domain/src/limits.rs`；验证：全仓 `scripts\check.cmd` → **620 passed / 0 failed**，rustfmt/clippy 通过。
- 2026-11-28：M3 T3 审查补齐方案指定的统一诊断脱敏 helper `inflow_domain::redact_sensitive`，供 OCR 与后续 ASR 外部进程错误复用；涉及 `crates/inflow-domain/src/{lib,redact}.rs`；验证：全仓 `scripts\check.cmd`（`INFOWORLD_TEST_TEMP=<repo>/target/testkit-tmp`）→ **584 passed / 0 failed**，rustfmt/clippy 通过。
- 2026-11-28：M2 工作区新增 `inflow-jobs` 与 `rusqlite` 事务类型依赖，成员现为 domain/storage/core/jobs/testkit；domain additive 补 `lease_expired`。涉及 `crates/inflow-jobs/Cargo.toml`、`Cargo.lock`、`crates/inflow-domain/src/error.rs`、`ERROR_CODES.md`；验证：`scripts\check.cmd` → workspace **356 passed / 0 failed**。
- 2026-11-28：M1.5 工作区新增 `inflow-core` 与 `ts-rs 12.0.1`，`inflow-domain` 增加默认关闭的 `ts-rs` feature 以导出字符串枚举；成员现为 domain/storage/core/testkit。涉及 `Cargo.toml`、`Cargo.lock`、`crates/inflow-domain/Cargo.toml`、`crates/inflow-domain/src/enums.rs`；验证：`scripts\check.cmd` → workspace **316 passed / 0 failed**。
- 2026-11-28：同步方案审查修订：状态行与职责边界改为「M0 + M1 已交付」，`inflow-storage` 的覆盖指向 [`rust-storage.md`](rust-storage.md)。
- 2026-11-28：M1 开工时给 workspace 补了 `rusqlite`（bundled）、`base64`、`sha2`、`windows`（仅 Windows 目标）四个依赖，并加入 `[profile.dev.package.libsqlite3-sys] debug = false` 规避 MSVC 14.44 的 `cl -Z7` 编译问题；成员新增 `crates/inflow-storage`（见 [`rust-storage.md`](rust-storage.md)）。`inflow-domain` 追加 `models`/`retrieval` 两个模块（`normalize_sha256_field`、泛型 `ensure_utc`、微秒对齐的 `utc_now`），测试从 113 增至 **138**。涉及 `Cargo.toml`、`crates/inflow-domain/`；验证：`scripts\check.cmd` → rustfmt 通过 / clippy 0 警告 / `cargo test --workspace` 286 passed。
- 2026-11-28：M0 落地 Rust workspace 骨架（根 `Cargo.toml`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`scripts/check.ps1` + `check.cmd`、`.gitignore`）与 `crates/inflow-domain`（94 个稳定错误码、10 个枚举、10 个 ID 类型、33 个上限常量、13 个校验函数）、`crates/inflow-testkit`；错误改为结构体 + `ErrorCode` 枚举并排除 IPC 传输层码；ID 采用 uuid v7 与 `ses_`/`run-` 前缀；全部数值上限集中到 `limits.rs`。涉及 `Cargo.toml`、`scripts/`、`crates/inflow-domain/`、`crates/inflow-testkit/`；验证：`scripts\check.cmd` → rustfmt 通过 / clippy（`-D warnings`）通过 / `cargo test --workspace` **113 passed（105 inflow-domain + 8 inflow-testkit）、0 failed**；`pytest -q` → 1162 passed（Python 侧未改动，作为回归基线）。

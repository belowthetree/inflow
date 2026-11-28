# Rust 工作区（M0 基础设施）

> 对应方案：[`../rust-core-rewrite-plan.md`](../rust-core-rewrite-plan.md)
> 覆盖代码：`Cargo.toml`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`scripts/check.ps1`、`crates/iw-domain/`、`crates/iw-testkit/`
> 状态：**M0 + M0.5 + M1 + M1.5 + M2 已交付（2026-11-28）**；存储见 [`rust-storage.md`](rust-storage.md)，facade 见 [`rust-core.md`](rust-core.md)，任务系统见 [`rust-jobs.md`](rust-jobs.md)。

## 职责与边界

Rust 重写后的核心以 Cargo workspace 组织，`crates/iw-*` 是库，`iw-cli` 与 `desktop/src-tauri` 是两个链接同一核心的二进制。本文件覆盖第一批落地的基础设施；`iw-storage` 见 [`rust-storage.md`](rust-storage.md)，`iw-core` 见 [`rust.md`](rust-core.md)。不覆盖尚未开工的 `iw-jobs`/`iw-parsing`/`iw-rag`/`iw-agent`/`iw-memory`/`iw-cli`（每个里程碑开工时新建或扩展对应文档）。

边界：

- `iw-domain` 是**零 I/O** 的纯领域层：枚举、ID、错误码、数值上限、校验函数。它不依赖 `rusqlite`/`reqwest`/`windows`/`tempfile`，因此可以在任意平台编译与测试。
- `iw-testkit` 是测试专用 crate：临时数据目录、环境变量守卫。它**不得依赖 `iw-domain`**——M1 起 `iw-storage` 会 dev-depend 它，反向依赖会形成依赖环。
- 业务代码不得绕过 `iw-core` facade；本文件覆盖的两个 crate 都不读写数据库与用户数据目录。
- 不在本文件范围：`spikes/sN-*/` 是 M0.5 的一次性技术验证项目（独立 cargo 项目、不在 workspace 内），结论与移植要求见方案附录 A；`desktop/src-tauri` 仍在自己的 workspace 里，M7 才并入。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `Cargo.toml` | 虚拟 workspace：`members = ["crates/*"]`（glob 发现，新增 crate 不必改这里）、`exclude = ["desktop/src-tauri", "spikes/*"]`、`[workspace.dependencies]` 统一版本、release profile |
| `rust-toolchain.toml` | `channel = "stable"`；必需组件 rustfmt、clippy |
| `rustfmt.toml` | `edition = "2021"`、`max_width = 100`、字段初始化简写、`try` 简写 |
| `clippy.toml` | 参数/函数长度阈值 |
| `scripts/check.ps1` | 里程碑门禁：解析工具链后依次跑 fmt/clippy/test |
| `scripts/check.cmd` | Windows 入口（绕过默认执行策略，不改系统设置） |
| `crates/iw-domain/src/error.rs` | `ErrorCode`（稳定码集合）+ `IwError`（结构体错误）+ `Result` |
| `crates/iw-domain/src/enums.rs` | 领域枚举与 `parse` 语义 |
| `crates/iw-domain/src/ids.rs` | ID 新类型（裸 UUID 与 `ses_`/`run-` 前缀两种形态） |
| `crates/iw-domain/src/limits.rs` | 全部数值上限的唯一出处 |
| `crates/iw-domain/src/validate.rs` | 纯校验/归一化函数 |
| `crates/iw-domain/ERROR_CODES.md` | 稳定错误码对照表（Rust 变体 ↔ 来源 Python 位置 ↔ 保留/排除理由） |
| `crates/iw-testkit/src/lib.rs` | `TempDataDir`、`with_temp_dir`、`EnvVarGuard` |

## 当前实现

### 工作区与工具链

- 虚拟 workspace（无根 package），`resolver = "2"`，成员由 `crates/*` glob 发现，当前包含 domain/storage/core/jobs/testkit。`desktop/src-tauri` 保留自己的 `Cargo.lock` 与 `target/`，按方案在 M7 才并入；`spikes/*` 是 M0.5 的一次性验证项目，故意排除在 workspace 外，避免 `pdfium-render`/重型 Windows OCR/`rmcp` 验证依赖进入核心构建图。S7 的 `ts-rs` 已在 M1.5 正式加入核心。
- 依赖版本集中：`base64` 0.22、`chrono` 0.4（serde）、`rusqlite` 0.43（`bundled`）、`serde` 1、`serde_json` 1、`sha2` 0.10、`tempfile` 3、`thiserror` 2、`ts-rs` 12.0.1（`chrono-impl` + `serde-json-impl`）、`uuid` 1（`v7` + `serde`）、`windows` 0.62（仅 Windows 目标，feature 在 use site 指定）。crate 必须用 `serde.workspace = true` 继承，不得各自写版本串。
- 构建注意：`[profile.dev.package.libsqlite3-sys] debug = false`。MSVC 14.44 在 `target/debug/build/libsqlite3-sys/...` 下编译 SQLite amalgamation 时，`cl -Z7` 会报 `D8050: failed to get command line into debug records`；关掉这一个 C 包的调试信息即可，Rust 侧不受影响（M1 落地时实测）。
- release profile：`codegen-units = 1`、`lto = "thin"`、`opt-level = "s"`、`strip = true`，**不设** `panic = "abort"`（解析链路要用 `catch_unwind` 隔离畸形文档）。
- `rust-toolchain.toml` 只锁 `stable` 通道，不锁具体版本：仓库外的私有工具链（`..\InfoWorld-toolchain`）只装了 stable，锁版本号会让 rustup 尝试再下载一套。
- `scripts/check.ps1` 按 `run.bat` 同款顺序解析工具链：PATH 里的 `cargo` → `INFOWORLD_TOOLCHAIN` → 仓库旁的 `..\InfoWorld-toolchain`，只在本进程内设置 `CARGO_HOME`/`RUSTUP_HOME`/`PATH`，不改系统环境。随后依次执行 `cargo fmt --all --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；支持 `-Fix`（改写格式）、`-SkipTests`、`-Package <name>`（只查指定 crate）。`scripts/check.cmd` 是同功能的 `.cmd` 包装：本机默认执行策略会拒绝运行未签名 `.ps1`，包装用 `-ExecutionPolicy Bypass` 只对本次进程放行。

### `iw-domain`

- **错误**：`IwError` 是结构体 `{ code: ErrorCode, message: String, details: serde_json::Map<String, Value> }`（`Debug + Clone`），不是 `thiserror` 枚举。理由：稳定码集合要能被测试整体枚举，序列化形状要固定，且错误需要 `Clone` 与跨线程传递。
  - `Display` 输出 `"{code}: {message}"`，与 Python `InfoWorldError.__str__` 一致；`Serialize` 输出 `{"code","message","details"}`，与 Python `to_dict()` 一致。
  - **不携带 source 错误链**：底层原因在调用点映射成稳定码，必要时写入 `details["reason"]` 文本；日志与错误信息不得含绝对路径。
  - 构造器覆盖常用场景：`validation(field, message)`（details 带 `field`）、`invalid_url`、`invalid_query`、`invalid_params`、`unsupported_operation`、`security_violation`、`service_closed`、`item_not_found`、`job_not_found`、`agent_session_not_found`、`agent_run_not_found`、`secret_not_supported`、`storage`、`schema`、`object_store`、`internal`。
  - `ErrorCode` 的 `ALL` 是可枚举的稳定码全集，`as_str()` 与 serde 输出必须一致（有测试保证）；对照表在 `ERROR_CODES.md`。
- **枚举**：`StorageMode`、`ItemType`、`ItemFormat`、`SecurityLevel`、`CloudPolicy`、`SourceKind`、`ActorKind`、`JobStatus`、`JobType`、`JobSubjectType`，取值与 Python 逐字一致。每个枚举提供 `as_str()`/`Display`/serde（snake_case）/`parse(value, field)`/`FromStr`；`parse` 先 trim 再按不区分大小写匹配，失败返回 `validation_error` 且 `details["allowed"]` 列出全部取值（与 Python `InfoEnum.parse` 对齐）。辅助集合：`JobStatus::TERMINAL`/`ACTIVE`、`JobType::is_item_job()`/`is_memory_job()`。
- **可选 TS 导出**：`ts-rs` feature 默认关闭，只有 `iw-core` 启用；宏生成的字符串枚举在 feature 下派生 `TS`，不改变 serde 值，也不引入 I/O 或平台依赖。
- **ID**：宏生成的新类型，内部 `uuid::Uuid`（v7，时间有序）。裸 UUID（小写带连字符、无前缀）：`ItemId`、`SourceId`、`AssetId`、`DocumentId`、`RevisionId`、`JobId`、`ChunkId`、`MemoryEntryId`；带前缀：`SessionId` = `ses_` + 32 位 hex，`AgentRunId` = `run-` + 带连字符 uuid。每个类型有 `new_v7()`、`from_uuid()`、`as_uuid()`、`parse(&str, field)`、`Display`、`FromStr`、serde；前缀形态的 `parse` 严格拒绝缺前缀、大写、长度不符。
- **上限**：`limits.rs` 是全项目数值上限的唯一出处（标题/URL/标签/分类、检索过滤、解析输入 5 MiB 与 1,000,000 字符、PDF 500 页与 OCR 20 页/次、Office 行列表数、归档展开 128 MiB、分块 10,000、任务重试与优先级、`iwmem1.` 前缀等），每条都带来源注释。
- **校验**：`normalize_title`、`normalize_tags`、`normalize_category`、`normalize_format`、`derive_title`、`normalize_http_url`、`normalize_mime_type`、`parse_uuid`、`is_uuid`、`normalize_sha256`、`normalize_object_key`、`utc_now`、`ensure_utc`。长度统计一律按 Unicode 标量（`chars().count()`）与 Python `len(str)` 对齐，不用字节数。

### `iw-testkit`

- `TempDataDir`：临时数据目录，`path()`/`into_path()`，`Drop` 时清理。
- `with_temp_dir(|dir| ...)`：闭包式辅助，避免手写生命周期。
- `EnvVarGuard`：进程内设置并恢复环境变量，带互斥锁保证并发测试串行。

## 不变量与安全约束

1. 稳定错误码集合只增不改：`ErrorCode` 的 `as_str()` 一旦发布就不得变更；序列化形状固定 `{"code","message","details"}`。
2. `iw-domain` 零 I/O、零平台依赖：不得引入数据库、HTTP、Windows API 或文件系统访问，保证任意平台可 `cargo test`。
3. `iw-testkit` 不依赖 `iw-domain`，避免 M1 起形成依赖环。
4. 错误与日志不含密钥、令牌与绝对路径，`details` 里也不放绝对路径（方案 §9 第 10 条）。
5. 校验函数的长度上限与 Python 现状一致；上限数值只在 `limits.rs` 定义，其他模块不得写魔法数字。
6. 时间一律 UTC：`ensure_utc` 只接受带时区的 `DateTime`，`utc_now()` 返回 `DateTime<Utc>`，落库用 UTC 微秒整数（M1 实现）。

## 已知限制

- `iw-domain` 已被 storage/core/jobs 使用，M1 的领域值对象、M1.5 facade 和 M2 队列/worker 已落地；尚未开工的是 parsing/rag/agent/memory/cli。多数稳定错误码仍待后续 crate 使用。
- `ErrorCode` 已覆盖 Python 现状全部稳定码（除被删除的 IPC/运行时层），其中多数变体在 M1–M7 前不会被使用。
- `normalize_http_url` 是**刻意**复刻 CPython `urlsplit` 的怪癖（例如接受 `http://[::1]x/`、把越界端口判成 `url is malformed` 而不是 `invalid port`）：目标是「拒绝理由与现状一致」，不是「更严格」。
- `iw-testkit` 的临时目录会按候选链回退：`INFOWORLD_TEST_TEMP` → `CARGO_TARGET_TMPDIR` → 系统 temp → `<repo>/target/testkit-tmp`。原因是受限沙箱里测试进程连 `%TEMP%` 都写不进去（实测 EACCES）；正常环境仍落在系统 temp，但回退路径意味着极端情况下会在仓库 `target/` 里留临时目录。
- `scripts/check.ps1`/`check.cmd` 只覆盖 workspace 成员；`spikes/*` 与 `desktop/src-tauri` 需单独跑各自的 `cargo test`。
- 尚无 CI 配置；门禁目前靠本地脚本，M8 再决定是否接 GitHub Actions。
- 未做 `cargo doc` 与文档测试；公共 API 的 rustdoc 覆盖度中等。
- `.ps1` 直接双击/`&` 调用会被执行策略拦，必须走 `check.cmd`（或显式 `-ExecutionPolicy Bypass`）。

## 测试

| 范围 | 位置 | 覆盖点 |
| --- | --- | --- |
| 错误 | `crates/iw-domain/src/error.rs` 内联 `#[test]` | 稳定码全集无重复、`as_str()` 与 serde 一致、被排除的 IPC 码不存在、序列化形状、`Display` 前缀、`details.field` |
| 枚举 | `crates/iw-domain/src/enums.rs` | 取值与 Python 一致、`parse` 的大小写/空白容错、`allowed` 列表、终端/活跃状态集合 |
| ID | `crates/iw-domain/src/ids.rs` | 前缀形态生成与解析、非法形态拒绝、serde 往返 |
| 上限 | `crates/iw-domain/src/limits.rs` | 关键常量与 Python 现状数值一致 |
| 校验 | `crates/iw-domain/src/validate.rs` | 标题/标签/分类/格式归一化、URL 各类拒绝、MIME、SHA-256、对象键 |
| 测试基建 | `crates/iw-testkit/src/lib.rs` | 临时目录生命周期与清理、环境变量设置与恢复 |

门禁命令：

```powershell
.\scripts\check.ps1                 # fmt + clippy(-D warnings) + test
.\scripts\check.ps1 -Package iw-domain
```

## 变更记录

- 2026-11-28：M2 工作区新增 `iw-jobs` 与 `rusqlite` 事务类型依赖，成员现为 domain/storage/core/jobs/testkit；domain additive 补 `lease_expired`。涉及 `crates/iw-jobs/Cargo.toml`、`Cargo.lock`、`crates/iw-domain/src/error.rs`、`ERROR_CODES.md`；验证：`scripts\check.cmd` → workspace **356 passed / 0 failed**。
- 2026-11-28：M1.5 工作区新增 `iw-core` 与 `ts-rs 12.0.1`，`iw-domain` 增加默认关闭的 `ts-rs` feature 以导出字符串枚举；成员现为 domain/storage/core/testkit。涉及 `Cargo.toml`、`Cargo.lock`、`crates/iw-domain/Cargo.toml`、`crates/iw-domain/src/enums.rs`；验证：`scripts\check.cmd` → workspace **316 passed / 0 failed**。
- 2026-11-28：同步方案审查修订：状态行与职责边界改为「M0 + M1 已交付」，`iw-storage` 的覆盖指向 [`rust-storage.md`](rust-storage.md)。
- 2026-11-28：M1 开工时给 workspace 补了 `rusqlite`（bundled）、`base64`、`sha2`、`windows`（仅 Windows 目标）四个依赖，并加入 `[profile.dev.package.libsqlite3-sys] debug = false` 规避 MSVC 14.44 的 `cl -Z7` 编译问题；成员新增 `crates/iw-storage`（见 [`rust-storage.md`](rust-storage.md)）。`iw-domain` 追加 `models`/`retrieval` 两个模块（`normalize_sha256_field`、泛型 `ensure_utc`、微秒对齐的 `utc_now`），测试从 113 增至 **138**。涉及 `Cargo.toml`、`crates/iw-domain/`；验证：`scripts\check.cmd` → rustfmt 通过 / clippy 0 警告 / `cargo test --workspace` 286 passed。
- 2026-11-28：M0 落地 Rust workspace 骨架（根 `Cargo.toml`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`scripts/check.ps1` + `check.cmd`、`.gitignore`）与 `crates/iw-domain`（94 个稳定错误码、10 个枚举、10 个 ID 类型、33 个上限常量、13 个校验函数）、`crates/iw-testkit`；错误改为结构体 + `ErrorCode` 枚举并排除 IPC 传输层码；ID 采用 uuid v7 与 `ses_`/`run-` 前缀；全部数值上限集中到 `limits.rs`。涉及 `Cargo.toml`、`scripts/`、`crates/iw-domain/`、`crates/iw-testkit/`；验证：`scripts\check.cmd` → rustfmt 通过 / clippy（`-D warnings`）通过 / `cargo test --workspace` **113 passed（105 iw-domain + 8 iw-testkit）、0 failed**；`pytest -q` → 1162 passed（Python 侧未改动，作为回归基线）。

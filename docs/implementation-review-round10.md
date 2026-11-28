# 第十轮审查记录：Rust 重写 M1.5（行走骨架）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §8 M1.5、§9 不变量、附录 A-S7
> 当前状态文档：[`modules/rust-core.md`](modules/rust-core.md)、[`modules/rust-storage.md`](modules/rust-storage.md)、[`modules/desktop-tauri.md`](modules/desktop-tauri.md)、[`modules/desktop-ui.md`](modules/desktop-ui.md)
> 日期：2026-11-28　｜　状态：**已交付（含真实 WebView 重启验收）**

## 1. 本轮目标与边界

交付一条真实持久化竖切：`iw-core.capture_text` → Tauri command → React 收入/列表/搜索/详情；关闭桌面进程并重开后数据仍可列表与搜索。`ts-rs` 生成这条竖切使用的 TypeScript DTO，前端不再为它们手写第二份定义。

本轮不是 M2–M7 的提前交付：文件收入、任务、Agent、模型、存储与解析设置尚未移植。26 个既有 Tauri command 中，`capture_text`/`search_items`/`get_item` 走嵌入式 Rust 核心，`pick_files`/`open_main_window` 保留纯窗口能力，其余 21 个数据 command 明确返回 `unsupported_operation`。

### 单核心切换决策（对方案执行口径的补充）

Python 与 Rust 的默认数据库都为 `<data>/infoworld.db`。若只切换三条 command、其余 command 继续启动 Python sidecar，两套核心会争用同一数据目录，且 schema 不兼容。为避免双写、误迁移和伪造成功，桌面在本里程碑只装配 `IwCore`，不再从数据 command 启动 Python sidecar；未移植能力显式失败。旧 `desktop/src-tauri/src/core/**` 暂留作 M7 删除前的参考，但不可达。

## 2. 基线

- 工作树已有用户/前序未提交改动：`.dsh/skills/dev/SKILL.md`、`.dsh/skills/subagent-dispatch/`、`docs/modules/rust-workspace.md`、`docs/rust-core-rewrite-plan.md`；本轮保留并在其上追加，不回滚。
- 主代理开工前亲跑 `cmd /c scripts\check.cmd`：rustfmt 通过、clippy 0 警告、Rust **286 passed / 0 failed**。
- 主代理开工前亲跑 `npm test -- --configLoader runner --pool=threads`：**12 文件 / 85 passed**；`npm run typecheck`：通过。

## 3. 冻结契约（T0，主代理所有）

### 3.1 `iw-core` facade

签名不得由子代理改名或改变返回形状：

```rust
pub struct IwCore { /* DataPaths + Db + text chunker，私有 */ }

// 让桌面只依赖 iw-core 也能命名 facade 的错误，不直接依赖 iw-domain。
pub use iw_domain::{ErrorCode, IwError, Result};

impl IwCore {
    pub fn open(explicit_data_dir: Option<&std::path::Path>) -> iw_domain::Result<Self>;
    pub fn data_dir(&self) -> &std::path::Path;
    pub fn capture_text(&self, input: dto::CaptureTextInput)
        -> iw_domain::Result<dto::CaptureTextResult>;
    pub fn list(&self, limit: u32, offset: u32)
        -> iw_domain::Result<Vec<dto::LibraryItem>>;
    pub fn search(&self, query: &str, limit: u32)
        -> iw_domain::Result<Vec<dto::LibraryItem>>;
    pub fn get_item(&self, item_id: &str)
        -> iw_domain::Result<Option<dto::LibraryItem>>;
}
```

- 启动顺序固定：`resolve_data_dir(explicit)` → `prepare_data_dir` → `Db::open` → `index::ensure_current`。ACL 无法强化时不得打开数据库写入。
- `list`：limit 必须 1–200，offset 可为 0；返回创建时间倒序的聚合详情，不使用 N+1 查询。
- `search`：limit 必须 1–100；query 交给存储层安全分词，空/纯标点查询为 `invalid_query`；按命中排名对 item 去重并保序，聚合详情使用批量查询。
- `get_item`：非法 UUID 为 `validation_error(field=item_id)`；不存在/软删除返回 `Ok(None)`，有效详情返回最新修订正文。
- 所有命令直接暴露 `IwError {code,message,details}`，不得映射成旧的六类传输错误，不得吞错或返回 Mock 成功。

### 3.2 文本收入事务与语义

- 输入仅 `text`、可选 `title`、可选 `security_level`；`item_type=note`、`cloud_policy=local_only`，文本原文精确保留。标题缺省用 `derive_title(text, "Untitled note")`。
- 空文本 `validation_error(field=text)`；正文超过 `MAX_TEXT_CHARS` 为同类稳定错误；显式空标题由域校验拒绝；`secret` 为 `secret_not_supported(field=security_level)`，`private`/`normal` 可用。
- 文本分类保持本地确定性：category=`笔记`、format=`text`，并移植现有关键词标签表；不得发网络请求。
- source 为 `kind=text`、`uri=inline:<item_id>`；document 为 `parser_id=core.text`、`parser_version=1`、revision=1、正文 SHA-256；首条 revision patch 为 `{"operation":"capture_text","details":{"document_id","content_hash","title"}}`，actor=`user`。
- 在同一 `Db::write` 中写 item + source + document/`documents_fts` + 活动代际 chunks/`chunks_fts` + revision。任一步失败全部回滚。`job_id=null`。
- M1.5 暂时把结构化 chunker 放在 `iw-core`，算法与版本 `1` 对齐 `parsing/chunking.py`；M3 移到 `iw-parsing` 时不得只换位置却无理由改变版本。

### 3.3 存储窄接口

新增且仅新增下列跨 crate 接口；现有 `index_document` 必须委托同一内部实现，不能出现两份索引逻辑：

```rust
pub fn index_document_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    chunker: &dyn Chunker,
    document: &iw_domain::models::Document,
    generation: i64,
) -> iw_domain::Result<usize>;
```

它要求目标代际已 ready，替换该文档在该代际的 chunks + FTS 行并刷新计数；不自行开事务。收入调用方负责在同一事务写 item/document，因此外键与代际检查都在这个事务内成立。

### 3.4 DTO 与 ts-rs

`iw-core::dto` 是以下桌面类型的唯一 Rust 出处，全部 `Serialize + TS`、camelCase；输入额外 `Deserialize`：

- `CaptureTextInput { text: String, title: Option<String>, security_level: Option<SecurityLevel> }`；可选字段 serde 缺省、`#[ts(optional)]`。未知字段由 serde 默认忽略（旧 TS Mock 的 `tags` 不得突然使 Tauri 失败），核心不接收/应用显式 tags。
- `ItemSource { kind: SourceKind, label: String, location: Option<String> }`；location 缺省时 skip + `#[ts(optional)]`。
- `LibraryItem { id, title, primary_type: ItemType, content, tags, category, format: Option<ItemFormat>, source, security_level, save_mode: StorageMode, created_at: DateTime<Utc>, updated_at: DateTime<Utc>, revision: u32 }`。为保持旧 TS 的缺省兼容，category/format/location 都在 None 时 skip + `#[ts(optional)]`；不得把现有可缺省字段突然改成必填。
- `CaptureTextResult { item: LibraryItem, job_id: Option<String> }`。
- `SearchItemsResult { items: Vec<LibraryItem>, total: u32, query: String }`；`total` 是本页条数，与旧桌面行为一致。
- `DateTime<Utc>` 输出 RFC3339 string；整数字段使用 `u32`，不得让 ts-rs 生成 JSON 无法传输的 `bigint`。
- `iw-domain` 通过可选 feature `ts-rs` 给字符串枚举派生 `TS`，只有 `iw-core` 启用；domain 仍零 I/O，不依赖数据库/平台/HTTP。
- 导出命令：`cargo run -p iw-core --bin export`。输出固定到 `desktop/src/bridge/generated/`，不得以 cwd 或 `TS_RS_EXPORT_DIR` 漂移；先清旧产物，再生成类型与 barrel。测试必须断言关键 camelCase 字段、枚举字面量、Optional 形状及无 `any`。
- 前端 `types.ts` 只对本轮 DTO re-export generated；`CaptureTextInput`（含 Mock 专用 tags）、`SearchItemsInput` 与尚未迁移的 Agent/设置/任务类型暂留原文件，M7 再全量删除手写类型。

### 3.5 Tauri command 适配

- `capture_text(input, State<Arc<IwCore>>)`、`search_items(query, limit, State<Arc<IwCore>>)`、`get_item(id, State<Arc<IwCore>>)` 全部 `spawn_blocking`，不得阻塞 UI/ tokio 线程。
- 空 query 调 `list(limit.unwrap_or(50).clamp(1,200), 0)`；非空 query trim 后调 `search(query, limit.unwrap_or(50).clamp(1,100))`；返回 `SearchItemsResult`。
- 旧 `CoreManager` 数据闭包在本里程碑不得执行，统一返回 `unsupported_operation`。文件选择器与主窗口唤起不属于核心数据路径，可保留。
- 前端保留结构化错误 `code` 原文（例如 `validation_error`、`unsupported_operation`），普通非结构化异常才归为 `core_unavailable`；info 描述改为嵌入式 Rust 核心及本轮能力边界。

## 4. 任务卡与门控顺序

### T0 — 主代理：契约、骨架与任务卡

- **文件边界**：本文件；根 `Cargo.toml`；`crates/iw-domain/Cargo.toml`、`src/enums.rs`；`crates/iw-core/Cargo.toml`、`src/lib.rs`、`src/dto.rs`、`src/export.rs`、`src/bin/export.rs`。
- **验收**：`cmd /c scripts\check.cmd -Package iw-core`；导出产物关键形状断言。
- **依赖**：M1 已审查交付。

### T1 — 子代理：核心用例与事务内索引

- **目标**：实现 §3.1–§3.3，包含结构分块、分类、回滚、重启、CJK/英文检索、聚合映射与 DTO 测试。
- **验收**：`cmd /c scripts\check.cmd -Package iw-storage`；`cmd /c scripts\check.cmd -Package iw-core`。
- **文件边界**：`crates/iw-core/src/core.rs`、`src/text.rs`、`src/lib.rs`（仅接入既有模块）、`crates/iw-core/tests/**`；`crates/iw-storage/src/index.rs`、`crates/iw-storage/tests/index.rs`。不得改 T0 DTO/导出契约、根配置、desktop、Python。
- **依赖**：T0 审查通过；完成后主代理看真实 diff 并亲跑命令，通过才派 T2。
- **先读**：`docs/modules/rust-storage.md` 的连接/索引/检索不变量；`docs/modules/services-api.md` 收入与聚合；本文件 §3；`src/infoworld/services/info_service.py` capture/list/search；`src/infoworld/parsing/chunking.py`；`src/infoworld/classification.py`。

### T2 — 子代理：Tauri 嵌入式切换

- **目标**：实现 §3.5；确保任何旧数据 command 都不会启动 Python sidecar。
- **验收**：desktop `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`。
- **文件边界**：`desktop/src-tauri/Cargo.toml`、`Cargo.lock`、`src/lib.rs`、`src/bridge.rs`；不得改前端、Python、iw-core 契约。**门控中补充授权**：为消除全量 clippy 在旧代码暴露的既有 lint，允许对 `src/core/dto.rs`（字符数组匹配）、`src/core/error.rs` + 调用点（`core_error` 改名）、`src/core/client.rs`（上述调用点）、`src/core/manager.rs`（上述调用点 + 将 `sidecar_candidates` 移到 tests 前）做无行为变化的机械修正；禁止 lint allow 和其他旧模块改动。
- **依赖**：T1 审查通过；主代理门控后才派 T3。
- **先读**：`docs/modules/desktop-tauri.md`；本文件 §3.5；`desktop/src-tauri/src/lib.rs`、`bridge.rs`。

### T3 — 子代理：生成类型与前端桥接

- **目标**：实现 §3.4 前端部分和 §3.5 错误/运行说明；保持现有 React 组件与 Mock 行为，不为未移植能力伪造成功。
- **验收**：`npm test -- --configLoader runner --pool=threads`；`npm run typecheck`；`npm run build`。
- **文件边界**：`desktop/src/bridge/types.ts`、`DesktopBridge.ts`、`TauriDesktopBridge.ts`、`TauriDesktopBridge.test.ts`；generated 只读，不得手改；不得改 Rust 或其他组件。
- **依赖**：T2 审查通过。
- **先读**：`docs/modules/desktop-ui.md` 桥接与不变量；方案附录 A-S7；本文件 §3.4–§3.5。

## 5. 审查与验证记录

### T0（主代理，已通过）

- 契约与骨架已落地；`iw-domain` 的 ts-rs feature 默认关闭，`iw-core` 显式启用。DTO/枚举生成的 optional 形状经真实导出核对，与现有桌面输入/来源形状一致。
- Windows 受限测试进程不能 `remove_dir_all` 或直写源码 generated。导出器改为保留目录、清理 `.ts` 文件，并支持显式输出目录；测试在 `target/` 临时目录真实生成两次并逐字比对 checked-in 产物，未使用 ignore 或放宽断言。权限诊断与恢复记录保存在 `target/acl-recovery/`，授予与验证均由诊断脚本完成；后续已定位到实现层兼容问题，不依赖继续改权限。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-core`：rustfmt 通过、clippy 0 警告、导出测试 **1 passed / 0 failed**。当前仅有 `iw-storage` 等待 T1 接入前的 unused-dependency manifest 提示，T1 后必须消失。

### T1（返工后通过）

- 文件边界合规：实现仅落在 `crates/iw-core/**` 与授权的 `iw-storage/src/index.rs`、`tests/index.rs`；无 Git 操作、无新依赖、无 Python/desktop 改动。
- **主代理抓到搜索候选窗缺陷**：初版在 item 去重前用用户 limit 截断 chunk 命中，同一 item 的多个 chunk 会挤掉其他 item。原 T1 子代理先新增 limit=2 回归并复现只返回 1 条，再改为读取 `min(limit*4,400)` 候选、按 item 保序去重后截断；limit=1/2/全页断言均通过。
- 事务审查通过：`index_document_in_transaction` 与原 `index_document` 共用实现；收入五类写入在同一 `Db::write`，SQLite 触发器、故障 chunker 和调用方 Err 都验证整体回滚。`data_dir()` 只读访问器保留，未暴露 Db/Repository。
- 主代理补齐 T0 兼容性：category/format 在 None 时 skip + `#[ts(optional)]`，避免旧 TS 可缺省字段变必填；`iw-core` re-export `ErrorCode/IwError/Result`，Tauri 不必直接依赖 domain。生成产物已重新导出并逐字比对。
- 保留 `iw-storage/src/index.rs` 原有 CRLF 行尾，避免无关的全文件改写；最终 whitespace 检查按仓库行尾口径执行。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-storage`：rustfmt 通过、clippy 0 警告、**144 passed / 0 failed**；`cmd /c scripts\check.cmd -Package iw-core`：rustfmt 通过、clippy 0 警告、**26 passed / 0 failed**（export 1 + core 12 + text 13）。

### T2（通过）

- 三条命令已直连 `Arc<IwCore>` + `spawn_blocking`，返回 generated DTO 与原始 `IwError`；其余 21 条数据命令在单一 `run_blocking` 收口立即返回 `unsupported_operation`，测试证明闭包未执行、未调度 worker。窗口选择/唤起保持原行为。
- 全量 clippy 初次暴露旧 `core/**` 的 4 处既有 lint。主代理明确扩大机械修正边界：两处字符数组匹配、`CoreError::core_error`→`failure`（稳定字符串不变）、`sidecar_candidates` 移到 tests 前；未使用 allow，未改业务行为。真实 diff 已逐项核对。
- `pub mod core` 暂保留：切换后旧 API 的三个入口成为 dead_code，公开过渡模块使其继续参与 M7 前的编译/测试。它不是 UI 数据入口，21 条 command 仍不可达；该过渡可见性登记为已知限制，M7 删除。
- 主代理亲跑 desktop `cargo fmt --all --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`：fmt 通过、clippy 0 警告、**59 passed / 0 failed / 1 ignored**（旧 Python sidecar e2e，未运行）。
- 主代理另行完成全量回归：Rust workspace **316 passed / 0 failed**，Python **1162 passed**。该批时尚未执行真实 WebView；最终集成验证结果见 §7，setup 失败与 worker join 失败仍未实机触发。

### T3（通过）

- 本轮 `ItemType`/`SecurityLevel`/`ItemSource`/`LibraryItem`/`CaptureTextResult`/`SearchItemsResult` 与 `SaveMode` 均从 generated re-export，无第二份手写定义；Mock 输入和未迁移类型保持原行为，未改 generated/React/Mock。
- 结构化核心错误的非空 code 原样透传，覆盖 `unsupported_operation`、`validation_error`、`secret_not_supported` 与未来码；空 code 回退 `core_error`，非结构化异常仍为 `core_unavailable`。运行说明已改为嵌入式单核心及 21 条未移植命令边界。
- 主代理亲跑 `npm test -- --configLoader runner --pool=threads`：**12 文件 / 86 passed / 0 failed**；`npm run typecheck`：0 错误；`npm run build`：51 modules，生产构建通过。仅有既有 configLoader 与 dynamic-import 提示。

每一批都记录真实越界/缺陷、处理方式、主代理重跑数字；子代理自述不作为通过依据。

## 6. 已知限制

- 21 个未移植 command 暂时 `unsupported_operation`；M2–M7 逐项恢复，不得重新接回 Python sidecar。
- `iw-core` 的结构分块与文本分类在 M3 移入 `iw-parsing`；`iw-storage` 的只读连接池与重建锁在 M2 继续处理。
- `pub mod core` 是 M7 删除旧模块前的过渡可见性，不是长期公共 API。
- 真实 GUI 只覆盖文本竖切；setup 打开失败、worker join 失败、窗口退出生命周期、文件拖放、Agent 和设置路径未验证。
- ACL 无法强化的 `runtime_acl_error` 分支本机未复现；已有数据目录准备失败不建库测试。

## 7. 最终集成与真实 WebView 验收

### 全量回归（主代理亲跑）

| 范围 | 结果 |
| --- | --- |
| `cmd /c scripts\check.cmd` | rustfmt 通过、clippy 0 警告、workspace **316 passed / 0 failed**（domain 138、storage 144、core 26、testkit 8） |
| desktop `cargo fmt --all --check` + clippy + test | fmt/clippy 通过；**59 passed / 0 failed / 1 ignored**（旧 Python sidecar e2e） |
| `npm test -- --configLoader runner --pool=threads` | **12 文件 / 86 passed / 0 failed** |
| `npm run typecheck`、`npm run build` | 0 类型错误；51 modules，生产构建通过 |
| `cargo build`（desktop） | 通过，生成真实验收用 exe |
| `.venv\Scripts\python.exe -m pytest -q` | **1162 passed / 0 failed** |
| `git -c core.whitespace=cr-at-eol diff --check` | 通过；按仓库 CRLF 口径无 whitespace error（不写 Git 配置） |

### 隔离库真实 GUI 流程

主代理先构建 desktop exe，设置独立 `target/m15-gui-data-*` 与 `INFOWORLD_HOME`，仅启动本次测试进程；debug 模式配套启动 Vite `http://127.0.0.1:1420`。通过 Windows UI Automation 操作真实 React：

1. 进入“文件检索”，输入“GUI 隔离验证”标题与含“重启持久化验证”的唯一正文，点击收入；
2. 断言保存反馈、列表按钮和详情正文均出现；
3. 搜索“重启持久化”，断言命中并保存 `target/m15-after-capture.png`；
4. 只关闭该测试进程，使用同一隔离目录重启；
5. 再次断言列表/详情存在，搜索仍命中并保存 `target/m15-after-restart.png`；
6. 断言隔离 `infoworld.db` 存在、`runtime/core.json` 不存在；停止测试进程和 Vite 服务。

结果：`CAPTURE_LIST_DETAIL=PASS`、`SEARCH_AFTER_CAPTURE=PASS`、`LIST_DETAIL_AFTER_RESTART=PASS`、`SEARCH_AFTER_RESTART=PASS`、`EMBEDDED_SINGLE_CORE=PASS`。UI Automation 脚本为 `target/m15-gui-flow.ps1`，仅属测试产物；主代理已查看两张截图核对视觉结果。

## 8. M2 入口

1. 按方案 §8 M2 新建 `iw-jobs`，先冻结 schema v2（`locks` 与任务所需 JSON 字段）和跨进程锁/租约契约，不直接沿用 v1 无 payload 的假设。
2. 保持 M1.5 的单事务收入边界；文件收入入队时必须与 item 同事务提交，worker 不得绕过 `IwCore` 暴露给 UI。
3. 先读 `docs/modules/jobs.md` 与 `docs/modules/rust-storage.md`，补两进程原子领取、kill 后租约恢复、取消/重试/幂等和单 worker 锁测试，再逐批分派实现。
4. M2 每批仍执行「方案 → flash 子代理 → 主代理真实 diff/验收 → 下一批」，不得把 21 个 `unsupported_operation` 一次性改成伪实现。

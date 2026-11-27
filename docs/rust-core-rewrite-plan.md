# Rust 重写：用 Rust 替换 Python 核心

> 状态：**草案，未开工**（2026-11-28 起草）
> 范围：`src/infoworld/`（107 个模块文件、41,191 行）→ Cargo workspace
> 前提：项目处于开发态，**不要求与现有实现兼容**。兼容边界见 §2。
> 关联：[`README.md`](README.md) 文档索引、[`modules/`](modules/) 模块文档、[`ipc-contract.md`](ipc-contract.md)（将被废止）

---

## 1. 结论摘要

1. 用 Rust **全量替换** Python 核心，替换完成后仓库内不再有 Python 运行时依赖。
2. 形态从「Python 常驻守护进程 + 命名管道 JSON-RPC」改为 **单进程嵌入式核心**：核心编成 lib，桌面（Tauri）与 CLI/MCP 二进制各自链接它。删除守护进程、命名管道、令牌鉴权、`core.json`、单实例文件。
3. 旧代码**一次性删除**，不做双实现对照、不做数据迁移、不做 schema 迁移链；只保留**语义不变量**（§9），这是重写不是重设计，业务行为必须等价。
4. 仓库变成 9 个 crate（8 个库 + `iw-cli` 二进制），桌面 `src-tauri` 作为第二个二进制直接链接 `iw-core`；实施拆成 M0–M8 九个里程碑，净工期 **约 19.5 人周**（单人日历 4.5–5 个月）。
5. 最大收益：删掉 IPC 与手写 DTO 映射（Python 3,689 行 + Rust 约 3,400 行）、消除双进程生命周期与「core unavailable」整类错误、用 Tauri 打成单一 Windows 安装包（§16）。
6. 最大风险：解析链路（PDF 文本/OCR/Office/ASR）的脏数据兼容与原生依赖分发，集中在 M0.5 的 7 个技术验证里解决，验证不过就当场换方案，不带病开工。

---

## 2. 范围：「不考虑兼容」的确切含义

### 2.1 明确丢弃（兼容性负担）

| 丢弃项 | 说明 |
| --- | --- |
| 旧数据库文件 | 不写迁移器。开发期直接删除 `~/.infoworld/*.db` 重建；`schema_migrations` 表与 v1→v6 迁移链整体废弃，改用 `PRAGMA user_version` |
| 旧 IPC 契约 | 57 条 JSON-RPC 方法白名单、帧格式、令牌、`runtime/core.json`、`protocol_version` 全部废止；改为 Tauri command + 生成的 TS 类型 |
| 旧 DTO 形状 | 不再手写 snake→camel 映射（`desktop/src-tauri/src/core/dto.rs` 2,243 行）；Rust 类型即契约，`ts-rs` 生成前端类型 |
| 旧 CLI 文本输出 | 人类可读输出可以重排；`--json` 输出结构可简化，但字段语义要完整 |
| Python 依赖与虚拟环境 | `pyproject.toml`、`.venv`、`run.bat` 的 Python 分支、`infoworld.exe` 全部删除 |
| 双跑对照 | 不做 Python/Rust golden diff（开发态没有存量正确性包袱，靠不变量清单与测试矩阵保证） |

### 2.2 必须保留（语义，不是兼容）

安全策略、稳定错误码、资源上限、索引代际、任务幂等与租约、引用校验、`cloud_policy` 外发控制、写工具确认、`iwmem1.` 记忆引用格式、数据目录 ACL、密钥只写不读。完整清单见 §9。

**判断标准**：换掉之后，用户拿到的行为、拒绝理由、错误码、数据可见性必须一致；内部实现、存储布局、传输方式可以完全不同。

---

## 3. 现状基线

### 3.1 代码规模（2026-11-28）

| 区域 | 文件 | 行数 | 备注 |
| --- | --- | --- | --- |
| `src/infoworld/memory/` | 21 | 11,896 | 最大模块，几乎全是 SQL 聚合 + 策略 |
| `src/infoworld/agent/` | 9 | 4,396 | 工具注册/策略/审计/循环/流式 |
| `src/infoworld/storage/` | 9 | 4,014 | SQLite、FTS5、向量、对象库、DPAPI |
| `src/infoworld/rag/` | 7 | 3,699 | Embedding、HTTP、hybrid、answer |
| `src/infoworld/parsing/` | 24 | 3,078 | 各格式解析、分块、OCR/ASR 适配 |
| 根（`cli.py`/`mcp_server.py`/`classification.py`） | 4 | 2,969 | |
| `src/infoworld/jobs/` | 6 | 2,532 | 队列、租约、worker |
| `src/infoworld/ipc/` | 7 | 2,372 | **重写后删除** |
| `src/infoworld/services/` | 2 | 1,883 | |
| `src/infoworld/domain/` | 7 | 1,791 | |
| `src/infoworld/runtime/` | 8 | 1,317 | **重写后删除大部分** |
| `src/infoworld/api/` | 3 | 1,244 | 57 个公开方法 |
| **合计** | **107** | **41,191** | 另 `tests/` 64 文件 / 866 个测试函数 / 25,232 行 |
| Rust 现状 | 10 | 4,441 | 其中 `dto.rs` 2,243 行是纯映射 |

### 3.2 必须复刻的对外表面（重写清单的校验基准）

| 表面 | 数量 | 现状位置 |
| --- | --- | --- |
| 应用服务公开方法 | **57** | `src/infoworld/api/application.py` |
| CLI 子命令 | 17 个顶级 / 34 个叶子 | `src/infoworld/cli.py`：`add`/`add-text`/`add-url`/`search`/`ask`/`show`/`list`/`jobs`/`retry`/`cancel`/`process`/`index {status,rebuild,vectors,pending}`/`rag {status,settings,configure}`/`agent {ask,audit}`/`memory {status,overview,composition,completeness,demands,find,read,settings,update-settings,audit}`/`mcp serve`/`core {serve,status,stop}` |
| MCP 工具 | 10 | `info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`、`memory_status`、`memory_overview`、`memory_find`、`memory_read` |
| SQLite 表 | 31（含 2 张 FTS 虚表） | `storage/database.py` 29 + `jobs/repository.py` 2 |
| Tauri 命令 | 26 | `desktop/src-tauri/src/lib.rs` |

### 3.3 测试分布（重写时的规格来源）

| 组 | 文件 | 测试函数 | 行数 | 对应新 crate |
| --- | --- | --- | --- | --- |
| memory | 16 | 226 | 9,465 | `iw-memory` |
| agent | 7 | 173 | 4,245 | `iw-agent` |
| rag | 7 | 133 | 3,486 | `iw-rag` |
| parsing | 6 | 70 | 1,162 | `iw-parsing` |
| jobs | 3 | 59 | 1,755 | `iw-jobs` |
| storage | 7 | 58 | 1,450 | `iw-storage` |
| services/api | 6 | 57 | 1,147 | `iw-core` |
| ipc/runtime | 6 | 41 | 1,485 | **废弃**（41 个断言里只有初始化/停机的少数仍适用） |
| cli/mcp | 3 | 29 | 654 | `iw-cli` |
| 其他 | 3 | 20 | 383 | `iw-domain` |

---

## 4. 目标架构

### 4.1 进程与调用形态

```
┌──────────────────────────────┐   ┌──────────────────────────┐
│ InfoWorld.exe (Tauri 2)      │   │ infoworld.exe (CLI/MCP)   │
│  React ── Tauri command      │   │  clap ── iw-core           │
│         └─ iw-core (lib)     │   │  rmcp ── iw-core           │
└──────────────┬───────────────┘   └───────────┬──────────────┘
               │                               │
               └──────────────┬────────────────┘
                              ▼
                    SQLite(WAL) + objects/ + secrets.json
                    同一数据目录，多进程并发读写（写串行）
```

- **没有守护进程**：桌面内嵌核心；CLI/MCP 各是一个短命或长命进程，直接打开同一个数据库。
- **并发模型**：WAL 允许多进程读写；所有写事务用 `BEGIN IMMEDIATE` + `busy_timeout=5s`；任务领取用原子 `UPDATE … RETURNING` + 租约；索引重建与 schema 升级需独占锁（`lock` 表 + `BEGIN EXCLUSIVE`）。
- **单写者不变量**是"同一条目修订号单调 + 同一任务只被一个 worker 领走"，不再是"全局只有一个进程"。
- 桌面进程启动时默认启动 worker 线程池；CLI 单命令默认不跑 worker（`process` / `--worker` 除外）；MCP 可选 `--worker`。

### 4.2 已定决策

| 编号 | 决策 | 理由 |
| --- | --- | --- |
| D1 | 单进程嵌入式核心，不保留 sidecar | Rust 启动毫秒级，不需要用常驻进程摊薄成本；删掉令牌、管道、连接发现、孤儿进程清理一整类问题 |
| D2 | 删除 `core serve/status/stop` | 没有守护进程就没有这些命令；CLI 直接开库 |
| D3 | 数据一次性重建，无迁移器 | 开发态无存量数据；`PRAGMA user_version=1` 起步，之后每次 schema 变更自己写升级分支 |
| D4 | Rust 类型即契约，`ts-rs` 生成 TS | 删掉 `dto.rs` 与前端手写类型两个漂移源 |
| D5 | 重运行时能力放进程外或动态库 | pdfium 用 `pdfium.dll`；Tesseract、whisper 用外部可执行文件（与现状一致），不把 C++ 静态链接进核心 |
| D6 | Windows 优先，平台能力用 feature gate | `platform-win` 控制 WinRT OCR / DPAPI / ACL；非 Windows 只保证 `iw-core` 可编译测试 |
| D7 | 中文检索改用 FTS5 `trigram` | 无兼容包袱，直接换比 `unicode61` 更合适的中文切分；向量 embedding 继续用 CJK 单字 + 二元组特征 |
| D8 | 平台能力抽 trait，Windows 是唯一真实实现 | 见 §4.3：换来"任意平台可编译测试"，代价只有 3 个实现文件 |
| D9 | ASR 用 `whisper-cli` 子进程（Tauri sidecar），不引入 Python | 见 §15 Q4：faster-whisper 需要 Python 运行时，与目标冲突 |
| D10 | 发布走 Tauri 打包的 Windows 安装包（NSIS 为主） | 见 §16 |

### 4.3 跨平台策略（对应 Q3）

| 方案 | 含义 | 代价 | 后果 |
| --- | --- | --- | --- |
| A：Windows-only | 无条件 `use windows::…`，不写 trait、不写 `cfg` | 0 | macOS/Linux 连 `cargo check` 都过不了；将来要移植得在调用点处处补 `cfg` |
| B：可编译跨平台核心（**已确认**） | 平台能力抽成 3 个 trait，Windows 是唯一真实实现，其他平台用空实现 | 1–2 天 | 任意平台能跑纯逻辑测试；Windows 集成测试只在 Windows CI；将来加 macOS 只需补 3 个实现 |
| C：完全跨平台可运行 | Keychain / Secret Service、POSIX 权限、Tesseract 兜底、三平台打包与人工验收 | +3–4 周 | 本次需求（Windows exe 发布）用不上 |

差别的关键不在"能不能编译"，而在**平台相关代码有没有被隔在 trait 后面**：A 方案里 `#[cfg(windows)]` 会散落到每个调用点；B 方案只有 3 个实现文件带 `cfg`，调用方永远面对 trait。

```toml
# 只有 Windows 目标才拉 windows crate
[target.'cfg(windows)'.dependencies]
windows = { version = "0.6", features = ["Win32_Security_Cryptography", "Win32_Security_Authorization"] }
```

```rust
// iw-storage/src/platform/mod.rs
#[cfg(windows)] mod win;      // DPAPI / SetNamedSecurityInfo
#[cfg(not(windows))] mod null; // 返回 secret_not_supported；ACL 为 no-op
pub use imp::{DirAcl, SecretStore};
```

三个 trait：`SecretStore`（密钥加解密）、`DirAcl`（数据目录权限强化）、`OcrEngine`（WinRT / Tesseract / Null）。非 Windows 上 `SecretStore::save` 必须返回 `secret_not_supported` 而不是明文落盘——**空实现不能变成不安全的实现**。

---

## 5. Crate 布局

```
Cargo.toml                # [workspace] members = crates/*, exclude = desktop/src-tauri（M7 才并入）
crates/
  iw-domain/              # 枚举、值对象、错误码、校验、ID/时间；零 I/O
  iw-storage/             # rusqlite、迁移、FTS、向量、对象库、DPAPI、仓储
  iw-parsing/             # 注册表 + 各格式解析 + 分块 + OCR/ASR 适配
  iw-jobs/                # 队列、租约、worker、崩溃恢复
  iw-rag/                 # embedding、HTTP 适配、hybrid、answer
  iw-agent/               # 工具注册/策略/审计/循环/流式事件
  iw-memory/              # 记忆：事件、需求、组成、完成度、条目、快照
  iw-core/                # 用例编排（services）+ facade（api）+ TS 导出
  iw-cli/                 # bin `infoworld`：clap + rmcp
  iw-testkit/             # 仅测试用：临时数据目录、建库、夹具、进程级辅助
desktop/src-tauri/        # bin `infoworld-desktop`：Tauri command → iw-core
```

依赖方向（单向，禁止反向；A → B 表示 A 依赖 B）：

```text
iw-domain       → 无（仅 serde/chrono/uuid/thiserror）
iw-storage      → iw-domain
iw-parsing      → iw-domain, iw-storage
iw-memory       → iw-domain, iw-storage
iw-rag          → iw-domain, iw-storage
iw-jobs         → iw-domain, iw-storage, iw-parsing, iw-rag, iw-memory
iw-agent        → iw-domain, iw-storage（仅会话/审计；检索与问答走 trait）
iw-core         → 以上全部（实现 SearchPort/AskPort）
iw-cli          → iw-core
desktop/src-tauri → iw-core
```

`iw-agent` 通过 trait 反转依赖，避免 `agent → core` 成环：

```rust
// iw-agent/src/ports.rs
pub trait SearchPort { fn search(&self, q: &SearchQuery) -> Result<SearchHits>; }
pub trait AskPort    { fn ask(&self, q: &AskQuery) -> Result<Answer>; }
```

`iw-core` 实现这两个 trait 并在构造时注入。**禁止**：任何 crate 直接读环境变量拼路径（统一走 `iw-storage::paths`）、任何 crate 绕过 `iw-core` facade 被 UI 调用、`iw-domain` 引入 `rusqlite`/`reqwest`/`windows`。

---

## 6. 依赖选型映射

| 能力 | 现状（Python） | 目标（Rust） | 风险 |
| --- | --- | --- | --- |
| 数据库 | `sqlite3` + FTS5 | `rusqlite`（`bundled`，FTS5 默认开启） | 低 |
| 中文全文检索 | FTS5 `unicode61` | FTS5 `trigram`（SQLite ≥3.34，bundled 满足） | 中：召回行为变化，需 M0.5 验证 + 评测 |
| 向量 | 暴力余弦扫描（SQL） | 同上，SQL 照搬；规模上万块后再说 ANN | 低 |
| Windows 命名管道/令牌 | ctypes | **删除** | — |
| DPAPI | ctypes `CryptProtectData` | `windows` crate `Win32_Security_Cryptography` | 低 |
| 目录 ACL | ctypes `SetNamedSecurityInfo` | `windows` crate `Win32_Security_Authorization` | 中：SDDL 构造需实测 |
| PDF 文本 + 渲染 | `pypdf` + `pypdfium2` | `pdfium-render`（动态 `pdfium.dll`，双用途） | 中：CID/中文抽取顺序差异 |
| DOCX | `python-docx` | `docx-rs` 读取 | 中：表格/页眉脚覆盖度需实测 |
| XLSX | `openpyxl` | `calamine` | 低 |
| PPTX | `python-pptx` | `pptx` crate（0.1.x，较新） | **高**：退回 `zip` + `quick-xml` 手写 |
| HTML | `html.parser` | `scraper` 或 `html5ever` | 低 |
| 图片解码 | `Pillow` | `image` | 低 |
| Windows OCR | `winsdk` `Windows.Media.Ocr` | `windows` crate WinRT OCR | 中：语言包与异步/线程模型 |
| Tesseract | subprocess | **保持 subprocess**（`std::process`） | 低 |
| ASR | `faster-whisper` / `whisper-cli` | **只保留 `whisper-cli` 子进程**，按 Tauri sidecar 分发（§16）；`faster-whisper` 随 Python 一起废弃；不链接 `whisper-rs` | 中：分发体积，模型外置 |
| HTTP/SSE | `urllib` | `reqwest` + `eventsource-stream`；Ollama NDJSON 逐行解析 | 低 |
| 时区 | `tzdata` | `chrono` + `chrono-tz`（内置 tzdb） | 低 |
| ID | `uuid4` 字符串 + 前缀形态（`ses_`、`agent-`、`run-`） | `uuid` v7（时间有序）+ 保留前缀；记忆引用保留 `iwmem1.` | 低 |
| CLI | `argparse` | `clap` derive | 低 |
| MCP | Python MCP SDK | `rmcp`（官方 Rust SDK，stdio transport） | 中：工具 schema 与权限守卫需重写 |
| TS 类型 | 手写 camelCase | `ts-rs` 从 `iw-core` 生成 | 低 |
| 错误 | 自定义异常 + 稳定码 | `thiserror` 枚举 + `serde` 序列化错误码 | 低 |

---

## 7. 数据契约（schema v1）

### 7.1 表处置

| 分组 | 表 | 处置 |
| --- | --- | --- |
| 核心 | `items`、`sources`、`assets`、`documents`、`revisions`、`app_metadata` | 保留结构，去掉 `schema_migrations` |
| 索引 | `index_generations`、`chunks`、`chunks_fts`、`documents_fts`、`embedding_generations`、`chunk_embeddings` | 保留；FTS 改 `trigram`；投影列与触发器可简化 |
| 任务 | `jobs`、`job_metadata` | 保留 id/status/priority/attempts/lease/`subject_*`/`*_generation` 等标量列（索引与原子领取依赖它们），输入/结果/错误详情收进 JSON 列；`job_metadata` 并入 `app_metadata` |
| Agent | `agent_sessions`、`agent_messages`、`agent_audit` | 保留 |
| 记忆 | `memory_events`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_checkpoints`、`memory_suppressions`、`memory_cursors`、`memory_confirmations`、`memory_integrity_checks`、`memory_audit` | 保留语义；`memory_settings` 继续放 `app_metadata` JSON |
| 废弃 | `schema_migrations` | 用 `PRAGMA user_version` 取代 |

### 7.2 存储约定

- 连接：每进程一个写连接（`Mutex<Connection>`）+ N 个只读连接（`thread::spawn` 场景各开一个）；`journal_mode=WAL`、`synchronous=FULL`、`foreign_keys=ON`、`busy_timeout=5000`。
- 时间：一律 UTC 微秒整数落库，展示层转时区；不再存本地时间字符串。
- JSON 列：`serde_json` 编码，schema 变更走 `user_version` 分支，不做字段级兼容。
- 对象库：SHA-256 内容寻址，写入用「临时文件 + `fsync` + `rename`」，与数据库事务的先后顺序保持"先落盘后提交"。
- 数据目录：`%USERPROFILE%\.infoworld`（`INFOWORLD_DATA_DIR` 仍可覆盖）；启动时强化 ACL 到当前用户 + SYSTEM。

---

## 8. 替换步骤（里程碑）

> 每个里程碑结束时必须：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test -p <该阶段 crate>` 全绿，并更新对应模块文档。

### M0 基础设施（1 周）

**产出**：`Cargo.toml` workspace、`rust-toolchain.toml`、`crates/iw-domain`、测试基建 `iw-testkit`（临时目录 + 建库 + 夹具）、CI 脚本 `scripts/check.ps1`。

**内容**
- `iw-domain`：`PrimaryType`/`SecurityLevel`/`JobState` 等枚举、`ItemId`/`JobId`/`SessionId` 新类型、`IwError` + 稳定错误码（沿用现有域码：`validation_error`、`invalid_query`、`invalid_url`、`invalid_params`、`security_violation`、`item_not_found`、`job_not_found`、`agent_session_not_found`、`agent_run_not_found`、`secret_not_supported`、`service_closed`）。
- 校验函数：长度、体积、页码、行数上限常量集中一处（`limits.rs`）。
- `rustfmt.toml`、`clippy.toml`。

**验收**：`cargo test -p iw-domain` 通过；错误码表与 §9 第 19 条逐项对齐（文档附对照表）。

### M0.5 技术验证冲刺（1 周，与 M1 并行）

七个独立 `examples/` 或 `#[test]`，**每个都必须给出"通过 / 换方案"的明确结论**，写进本文附录。

| # | 验证 | 通过标准 | 失败则 |
| --- | --- | --- | --- |
| S1 | `pdfium-render` 抽中文 PDF 文本 + 渲染 20 页 300dpi 位图 | 文本顺序正确、无乱码；渲染耗时可接受 | 文本退回 `lopdf`，渲染退回外部 `pdftoppm` |
| S2 | `windows` crate 调 `Windows.Media.Ocr` 中文识别 | 中文图片识别成功；线程模型不冲突 | 维持 Tesseract 单引擎 |
| S3 | `docx-rs` / `calamine` / `pptx` 读取真实样张 | 段落、表格、单元格、幻灯片文本齐全 | DOCX 退回 `zip`+`quick-xml`；PPTX 直接手写 |
| S4 | `whisper-cli` 子进程转写 10 秒音频 | 返回文本、错误码稳定 | `whisper-rs` feature |
| S5 | `rmcp` stdio 起最小 server，现有 MCP 客户端可 `tools/list` 并调用 | 握手、`list_tools`、`call_tool` 通过 | 手写 JSON-RPC stdio |
| S6 | `rusqlite` FTS5 `trigram` 中文召回 vs `unicode61` | 召回率不劣于现状，给出对比数据 | 保留 `unicode61` + LIKE 兜底 |
| S7 | `ts-rs` 生成 TS，`desktop` 通过 `tsc` 且 Vite 构建成功 | 类型可用、无 `any` | 退回 `specta` 或手写（最后手段） |

**退出标准**：七项全部有结论；S3/S5/S7 任一失败必须先在文档中改写方案，不得进入 M1。

### M1 存储与领域（2 周）

**产出**：`crates/iw-storage` 全量。

**内容**：schema v1 + `user_version` 迁移框架、连接池、仓储（items/sources/assets/documents/revisions）、FTS5、索引代际、向量表、对象库、DPAPI 密钥文件、数据目录 ACL、路径解析（`--data-dir` → `INFOWORLD_DATA_DIR` → `bootstrap.json` → 默认）。

**验收**：覆盖 `test_storage_*.py`（58 个断言组）；新增崩溃安全测试（写入中途 `std::process::exit`，重启后库完整）；`cargo test -p iw-storage`。

### M1.5 行走骨架（1 周）

**目标**：打通一条完整竖切，验证 D1/D4 可行，之后不再回头改架构。

**内容**：`iw-core` 最小 facade（`capture_text`、`list`、`search`）+ Tauri 命令替换 Mock bridge + `ts-rs` 生成 `desktop/src/bridge/generated/` + React 列表/搜索接真数据。

**验收**：桌面应用真实收入一条文本 → 列表可见 → 搜索命中；重启后仍在；`npm test` 与 `cargo test` 全绿。

### M2 任务系统（1.5 周）

**产出**：`crates/iw-jobs`。

**内容**：队列表、原子领取、租约与超时回收、重试/取消、幂等键、进度上报、崩溃去重、worker 线程池与「单 worker 进程」锁。

**验收**：覆盖 `test_jobs_*.py`（59 组）；两进程并发领取同一批任务无重复执行；kill -9 后任务可恢复。

### M3 解析（3 周）

**产出**：`crates/iw-parsing`。

**内容**：注册表与契约（`ParseInput` → `ParsedDocument`）、文本/Markdown/JSON/HTML、PDF（文本层 + 扫描版 OCR，20 页/次）、DOCX/XLSX/PPTX、图片 OCR、音频/视频 ASR、分块（算法版本号与代际绑定）、分类规则（`classification`）、全部上限。

**验收**：覆盖 `test_parsing_*.py` 与 `test_classification.py`（70 组）；夹具目录 `tests/fixtures/` 放真实样张（每个格式 ≥3 个，含一个畸形文件）；不支持的格式保留原文 + 稳定错误。

### M4 RAG（2 周）

**产出**：`crates/iw-rag`。

**内容**：本地哈希 embedding（CJK 单字 + 二元组）、OpenAI 兼容/Ollama HTTP、批量与增量、hybrid RRF 与预过滤、抽取式回答、生成式回答 + 引用校验 + `no_answer`、`cloud_policy` 逐条拦截、`rag_settings` v2 与多提供商（卡片、独立密钥、模型行、`list_models`、`test_model`）。

**验收**：覆盖 `test_rag_*.py`（133 组）；引用越界必被剥离；`local_only` 内容不出网（用本地 mock server 断言未收到请求）。

### M5 Agent（2 周）

**产出**：`crates/iw-agent`。

**内容**：工具注册表 + 风险分级、`scope`/写权限/确认策略、审计、确定性计划、有界工具调用循环、流式事件（`start`/`delta`/`tool`/`done`/`cancel`）、会话与消息持久化、`memory_*` 只读工具。

**验收**：覆盖 `test_agent_*.py`（173 组）；无 LLM 时确定性计划路径可用；取消后事件流干净终止；审计缺一条即失败。

### M6 记忆（3 周）

**产出**：`crates/iw-memory`。

**内容**：事件、7 种计量与维度桶、完成度（item × 5 能力）、7/30/90 天需求、条目/修订/证据、确认与遗忘（一次性令牌）、pin、快照、outbox、完整性检查、设置（默认 `collection=off`、`store_query_text=off`）、维护任务委托给 `iw-jobs`。

**验收**：覆盖 `test_memory_*.py`（226 组）；13 张 `memory_*` 表全部有对应测试；遗忘令牌重放必须失败；记忆不复制正文（断言正文列不在 `memory_*` 中）。

### M7 对外接口（2 周）

**产出**：`crates/iw-cli`（`infoworld` 二进制）、Tauri 26 个命令、`docs/desktop-contract.md`。

**内容**
- CLI：`clap` 重建 16 个顶级 / 31 个叶子命令（去掉 `core *` 的 3 个），保留 `--json`；`process` 显式跑一次 worker pass。
- MCP：`rmcp` 重建 10 个工具与权限开关（`--allow-write`/`--allow-ask`/`--allow-llm`/`--allow-memory-read`），环境变量等价开关保留。
- 桌面：26 个 Tauri 命令直连 `iw-core`，删除 `client.rs`/`connection.rs`/`manager.rs`/`core/*`，全部走 `spawn_blocking`。

**验收**：覆盖 `test_cli_*.py`、`test_mcp_*.py`（29 组）；MCP 越权调用返回结构化拒绝；桌面端做一次人工验收（收入、搜索、Agent 对话、任务中心、设置）。

### M8 收尾（1 周）

**产出**：Python 全删、`run.bat` 重写、文档全量更新、打包验证。

**内容**：删除 `src/`、`tests/`、`pyproject.toml`、`.venv`；`run.bat` 只保留开发用（`cargo run -p infoworld-desktop`），用户侧改为安装包；`docs/modules/*` 路径改 Rust 并新增 `crates` 索引；`ipc-contract.md` 标记 superseded；根 `README.md` 能力段重写；在干净 Windows 机器上按 §16.7 清单验收安装包（WebView2 + `pdfium.dll` + `whisper-cli`）。

**验收**：全仓 `cargo test` 全绿；`npm run tauri build` 产出 NSIS 安装包并按 §16.7 清单通过验收；文档中不再出现 `src/infoworld`。

---

## 9. 必须保持的语义不变量

| # | 不变量 | 级别 |
| --- | --- | --- |
| 1 | 解析失败保留原文 + 稳定错误码，不把空文本当成功 | P0 |
| 2 | 条目与解析任务在同一事务提交 | P0 |
| 3 | 对象内容寻址 + 物理去重；事务失败允许孤儿，但不得留下损坏对象 | P0 |
| 4 | 索引代际：`chunks`/FTS/`embeddings` 绑定 generation，只读 active，保留一代回滚 | P0 |
| 5 | 分块算法版本变化触发重建 | P1 |
| 6 | hybrid 同一文档只保留最佳命中；向量不可用返回 `degraded` + 原因，不返回"没有信息" | P0 |
| 7 | 引用必须能在上下文校验，无效引用剥离；证据不足返回 `no_answer` | P0 |
| 8 | `cloud_policy=local_only` 内容不得外发，逐条检查后才发请求 | P0 |
| 9 | 写工具默认关闭；`update` 用 `expected_revision` 乐观并发，冲突不写库 | P0 |
| 10 | 密钥只写不读：读取只返回配置状态；错误与日志不含密钥、令牌、绝对路径 | P0 |
| 11 | 解析上限：5 MiB 输入、1,000,000 字符、PDF 500 页（OCR 20 页/次）、Excel 5000 行/表、Office 解压 128 MiB、归档展开总量 | P0 |
| 12 | 任务幂等、可重试、可取消、租约可恢复、崩溃后文档去重 | P0 |
| 13 | 记忆只派生不复制正文；不删除原始信息与 Agent 历史；默认不采集行为、不存 query 文本 | P0 |
| 14 | 遗忘需一次性确认令牌（短 TTL、单次使用、重放失败） | P0 |
| 15 | 同一条目修订号单调递增；索引重建与 schema 升级独占 | P0 |
| 16 | CLI/MCP 不绕过 `iw-core` facade；不开放任意 SQL、Shell、删除、秘密读取 | P0 |
| 17 | 数据目录 ACL 仅当前用户与 SYSTEM；无法强化时拒绝启动写入 | P1 |
| 18 | 时间 UTC 落库 + IANA 时区展示 | P1 |
| 19 | 错误码稳定集合不变（见 M0 列表） | P1 |
| 20 | 记忆引用格式 `iwmem1.<...>` 不变（CLI/Agent/MCP 都依赖） | P1 |

---

## 10. 测试移植矩阵

不追求 1:1 翻译，追求**断言覆盖**。每个 Python 测试文件在 `docs/modules/<模块>.md` 的「测试」节登记对应 Rust 测试位置；删除 Python 测试前必须确认它的每类断言都有 Rust 对应。

| Python 测试组 | Rust 测试类型 | 重点断言 |
| --- | --- | --- |
| `test_storage_*`、`test_index_generations`、`test_secret_store` | 集成（临时库） | 事务回滚、去重、代际、DPAPI 往返、WAL 并发 |
| `test_jobs_*`、`test_integration_jobs` | 集成 + 进程级 | 幂等、重试、取消、租约回收、崩溃恢复 |
| `test_parsing_*`、`test_classification` | 快照（`insta`） | 每格式文本/结构、上限触发、畸形文件降级 |
| `test_rag_*`、`test_model_settings` | 单元 + mock HTTP | RRF 排序、过滤、引用校验、`no_answer`、cloud_policy |
| `test_agent_*`、`test_memory_agent_tools` | 单元 + 集成 | 策略拒绝、审计、循环上限、取消、流式事件序列 |
| `test_memory_*` | 集成 + 快照 | 计量、完成度、需求窗口、条目状态机、令牌重放 |
| `test_services_*`、`test_api_application` | 集成 | facade 参数校验、错误码、DTO 字段完整性 |
| `test_cli_*`、`test_mcp_stdio`、`test_mcp_tools` | 端到端（进程） | 退出码、`--json` 形状、权限开关、stdio 握手 |
| `test_ipc_*`、`test_runtime_*` | **删除** | 仅保留"数据目录解析"与"ACL"两类断言，迁到 `iw-storage` |

最低门槛：新测试函数数 ≥ 对应 Python 组测试函数数的 80%，且 §9 每条 P0 不变量至少有一个显式断言。

---

## 11. 风险登记

| 风险 | 概率 | 影响 | 缓解 |
| --- | --- | --- | --- |
| PDF/Office 中文抽取质量下降 | 中 | 高 | M0.5 用真实样张对比；保留 pypdf 输出作参考基线；必要时 pdfium 文本 + lopdf 双路 |
| PPTX crate 太年轻 | 高 | 中 | 直接准备 `zip`+`quick-xml` 兜底，只做"抽文本"，不做版式 |
| 单进程崩溃拖垮 UI | 中 | 中 | 解析在独立线程 + `catch_unwind`；SQLite WAL 保证一致性；OCR/ASR 本就进程外 |
| 多进程并发写冲突 | 中 | 中 | `BEGIN IMMEDIATE` + 重试；租约保证任务不重复；重建/升级独占 |
| Rust 开发速度下降，尤其 memory 11.9k 行 | 高 | 中 | memory 最后做；SQL 原样搬运；先把 226 个断言改写成 Rust 断言再写实现（测试先行） |
| 原生依赖分发（pdfium.dll、WebView2、whisper 模型） | 中 | 高 | M8 干净机器验证；`pdfium.dll` 与 exe 同目录；模型按需下载或用户指定路径 |
| `ts-rs` 生成的类型与 React 用法冲突 | 低 | 低 | M0.5 S7 提前验证；不行换 `specta` |
| 重写过程中需求继续变化 | 中 | 中 | 里程碑内冻结需求，只允许 bug 级改动；新需求进 M8 之后 |

---

## 12. 删除清单

| 路径 | 处理 |
| --- | --- |
| `src/infoworld/**` | M8 删除 |
| `tests/**` | M8 删除（断言先迁移） |
| `pyproject.toml`、`.venv/`、`.pytest_cache/` | M8 删除 |
| `run.bat` | M8 重写为 Cargo 版本 |
| `desktop/src-tauri/src/core/{client,connection,manager,api,dto,error,mod}.rs` | M7 删除，`lib.rs` 直接调 `iw-core` |
| `desktop/src/bridge/TauriDesktopBridge.ts` 中的桩代码 | M7 改为生成类型驱动 |
| `docs/ipc-contract.md` | M7 标 superseded，新增 `docs/desktop-contract.md` |
| `docs/modules/*.md` 中的 Python 路径与 `ipc/`、`runtime/` 模块 | M8 全量改写；`ipc-runtime.md` 删除，内容并入新 `desktop-contract.md` 与 `storage.md` |

---

## 13. 工作量

| 里程碑 | 人周 | 主要成本 |
| --- | --- | --- |
| M0 基础设施 | 1.0 | 错误码与测试基建 |
| M0.5 技术验证 | 1.0 | 7 个 spike，可能推翻选型 |
| M1 存储 | 2.0 | schema + 对象库 + DPAPI + ACL |
| M1.5 行走骨架 | 1.0 | Tauri/ts-rs 集成 |
| M2 任务 | 1.5 | 租约与崩溃恢复 |
| M3 解析 | 3.0 | 格式覆盖与脏数据 |
| M4 RAG | 2.0 | 引用校验与 cloud_policy |
| M5 Agent | 2.0 | 策略与流式 |
| M6 记忆 | 3.0 | 226 组断言 |
| M7 接口 | 2.0 | CLI/MCP/Tauri 三面 |
| M8 收尾 | 1.0 | 清理 + 打包 + 文档 |
| **合计** | **19.5** | 单人日历约 **4.5–5 个月**；两人并行可压到 **2.5–3 个月**（存储/接口与解析/记忆分线） |

估算口径：不含需求变更、不含长期 bug 修复；AI 辅助可压缩编码时间，但验收与人工桌面验收不可压缩。

---

## 14. 文档与契约维护（每个里程碑收工必做）

1. 更新 `docs/modules/<模块>.md`：代码路径改到 `crates/iw-*`，「当前实现 / 不变量 / 已知限制 / 测试」按实际改写，变更记录追加一行（最新在最上）。
2. M7 完成后 `docs/ipc-contract.md` 标 superseded，新建 `docs/desktop-contract.md` 记录 Tauri 命令、生成类型、错误映射。
3. 根 `README.md` 的「当前可用能力」「Windows 一键启动」「代码结构」「当前边界」在 M7/M8 各改一次。
4. `docs/README.md` 模块索引表把 13 行替换为 crate 维度（新增本文件为设计文档）。
5. `docs/implementation-plan.md` 的「当前执行状态」在 M0 开工时改为引用本文件。

---

## 15. 决策记录

| # | 问题 | 结论 | 影响 |
| --- | --- | --- | --- |
| Q1 | 保留 `infoworld core serve` 守护进程？ | **不保留**（已确认） | 无 `iw-runtime` crate；CLI 直接开库；`core {serve,status,stop}` 三个命令删除 |
| Q2 | CLI/MCP 与桌面并发写同一库？ | **接受**（已确认） | WAL + `BEGIN IMMEDIATE` + 租约；独占仅用于重建与升级（§4.1） |
| Q3 | 非 Windows 是否要求可运行？ | **B 方案：可编译跨平台核心**（已确认，见 §4.3） | 3 个 trait + Windows 唯一真实实现；非 Windows 测试可跑 |
| Q4 | ASR 用哪个？ | **`whisper-cli` sidecar**（已确认） | 见 §15.1；`faster-whisper` 随 Python 一起废弃 |
| Q5 | 发布形态？ | **Tauri 打包 Windows 安装包**（已确认） | 见 §16 |

### 15.1 Q4：为什么是 `whisper-cli` 而不是 `faster-whisper`

| 维度 | `faster-whisper`（Python + CTranslate2） | `whisper-cli`（whisper.cpp） |
| --- | --- | --- |
| 运行时依赖 | 需要 Python 3.11 解释器 | 单个 exe，无运行时 |
| 与 Tauri 集成 | 只能再用 PyInstaller 包一层，变成"sidecar 的 sidecar" | 官方 sidecar 机制（`bundle.externalBin`）直接可用 |
| 体积 | 200–400 MB（含解释器与依赖） | 3–6 MB + 模型 |
| 启动开销 | 解释器冷启动 1–3 s | 进程启动数十 ms |
| 与本项目目标 | 与"删掉 Python"直接冲突 | 一致 |
| 崩溃隔离 | 需要额外包一层进程 | 天然隔离 |
| CPU 识别速度 | int8 吞吐通常略优 | 相近，可用量化与 Vulkan/CUDA 后端 |
| 生态 | 词级时间戳、VAD 更成熟 | `--output-json` 同样给时间戳 |

决定性因素不是识别速度，而是**是否引入 Python 运行时**。`whisper-cli` 在每一项上都不落后，且只在最后一项略逊，因此选它。

模型不进安装包（`tiny` 约 75 MB、`large-v3` 约 3 GB），放 `<data>/models/whisper/`，首次使用时下载或由用户指定路径。

---

## 16. 发布与打包（Tauri）

### 16.1 产物

- `npm run tauri build` 产出：
  - `desktop/src-tauri/target/release/bundle/nsis/InfoWorld_<ver>_x64-setup.exe`（主推）
  - `desktop/src-tauri/target/release/bundle/msi/InfoWorld_<ver>_x64_en-US.msi`（企业分发，可选）
- 裸程序 `target/release/InfoWorld.exe` 留作调试与免安装版。

### 16.2 安装包内容

| 文件 | 落点 | 机制 | 大小（估） |
| --- | --- | --- | --- |
| `InfoWorld.exe` | 安装根 | Tauri 主程序（内嵌 `iw-core`） | 10–15 MB |
| `infoworld.exe` | 安装根 | `externalBin`（CLI / MCP） | 6–10 MB |
| `whisper-cli.exe` | 安装根 | `externalBin`（sidecar） | 3–6 MB |
| `pdfium.dll` | `$RESOURCE/pdfium.dll` | `bundle.resources`（map 形式） | 10–15 MB |
| WebView2 | 系统 | `webviewInstallMode` | 依模式 |
| 模型 | `<data>/models/` | 运行时下载或用户指定 | 不打包 |

### 16.3 配置片段

```json
{
  "bundle": {
    "active": true,
    "targets": ["nsis", "msi"],
    "externalBin": ["binaries/infoworld", "binaries/whisper-cli"],
    "resources": { "binaries/pdfium.dll": "pdfium.dll" },
    "windows": {
      "webviewInstallMode": { "type": "downloadBootstrapper", "silent": true },
      "nsis": { "installMode": "currentUser" }
    }
  }
}
```

- `externalBin` 要求源文件带 `-$TARGET_TRIPLE` 后缀（`rustc --print host-tuple` 查看），打包时自动去掉后缀。
- `resources` 用 map 形式控制落点，避免默认保留 `binaries/` 目录层级。
- 内网/离线分发把 `webviewInstallMode.type` 换成 `offlineInstaller`（安装包约 +130 MB）。

### 16.4 运行时路径解析

- sidecar：`app.shell().sidecar("whisper-cli")`，需初始化 `tauri-plugin-shell`；参数与超时由 `iw-parsing` 提供。
- `pdfium.dll`：`app.path().resource_dir()?.join("pdfium.dll")` → `Pdfium::new(Pdfium::bind_to_library(path))`。
- 数据目录：`%USERPROFILE%\.infoworld`，**不随安装目录移动**，升级与卸载都不丢数据。
- 模型目录：`<data>/models/whisper/`。

### 16.5 签名与更新

- 未签名安装包会触发 SmartScreen 警告；正式发布用 OV/EV 证书，配置 `bundle.windows.certificateThumbprint` 或 `signCommand`。
- 自动更新第二阶段再接 `tauri-plugin-updater` + `latest.json`，不在 M8 范围内。

### 16.6 体积预期

NSIS 安装包 **25–35 MB**（不含模型、不含 WebView2 离线包）；离线 WebView2 版本 **+130 MB**；模型由用户按需下载。

### 16.7 干净机器验收清单

1. 全新 Win11，未安装 Node / Rust / Python。
2. 双击 `-setup.exe`，**无需管理员权限**，装到用户目录。
3. 首启：WebView2 自动安装成功，主窗口与悬浮球都出现。
4. 拖入中文名 PDF 与一张中文截图 → PDF 文本层与 OCR 都成功。
5. 搜索、Agent 离线对话、任务中心、设置页各跑一遍。
6. 配置 `whisper-cli` 与模型路径 → 一段音频转写成功。
7. 卸载后 `~/.infoworld` 保留；重装后数据仍在。
8. 中文路径、含空格路径、只读目录各试一次。

---

## 附录 A：M0.5 验证结论（待填）

| # | 结论 | 日期 | 备注 |
| --- | --- | --- | --- |
| S1 | 未验证 | — | |
| S2 | 未验证 | — | |
| S3 | 未验证 | — | |
| S4 | 未验证 | — | |
| S5 | 未验证 | — | |
| S6 | 未验证 | — | |
| S7 | 未验证 | — | |

## 附录 B：变更记录

- 2026-11-28：确认 Q1（删守护进程）、Q2（接受多进程并发写）、Q4（`whisper-cli` sidecar）、Q5（Tauri 安装包）；新增 §4.3 跨平台三方案对比（暂定 B）、§15 决策记录与 §16 发布打包；Q3 待确认。
- 2026-11-28：初稿。基于 2026-11-28 的代码基线（Python 41,191 行 / Rust 4,441 行 / 866 个测试函数）制定全量 Rust 替换方案；未开工。

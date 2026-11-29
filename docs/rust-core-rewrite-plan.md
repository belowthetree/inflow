# Rust 重写：用 Rust 替换 Python 核心

> 状态：**M0–M7 已交付；M8 清理/打包/审计完成但不标记交付**（草案 2026-11-28；最近更新 2026-11-29）。M8 T1 已完成 Python `src/`、`tests/`、`pyproject.toml` 与 `spikes/` 的删除及脚本/文档切换；T2 已产出真实 NSIS/MSI 诊断安装包（无 whisper-cli、未签名）；T3 最终审计已完成——全仓门禁全绿、安装路径 CLI/GUI 冒烟与卸载/重装/数据保留闭环通过，§16.7 清单逐项定级见 [`implementation-review-round17.md`](implementation-review-round17.md) §3。**仍缺真实 whisper-cli/模型、代码签名与干净 Win11 验收，不能宣称已发布。**
> 范围（历史）：`src/infoworld/`（107 个模块文件、41,191 行）→ Cargo workspace；该 Python 实现已在 M8 删除，本文路径均为历史基线。
> 前提：项目处于开发态，**不要求与现有实现兼容**。兼容边界见 §2。
> 关联：[`README.md`](README.md) 文档索引、[`modules/rust-workspace.md`](modules/rust-workspace.md)、[`modules/rust-storage.md`](modules/rust-storage.md)、[`modules/rust-core.md`](modules/rust-core.md)（Rust 侧当前状态）、[`desktop-contract.md`](desktop-contract.md)（当前桌面契约；[`ipc-contract.md`](ipc-contract.md) 已 superseded）

---

## 1. 结论摘要

1. 用 Rust **全量替换** Python 核心，替换完成后仓库内不再有 Python 运行时依赖。
2. 形态从「Python 常驻守护进程 + 命名管道 JSON-RPC」改为 **单进程嵌入式核心**：核心编成 lib，桌面（Tauri）与 CLI/MCP 二进制各自链接它。删除守护进程、命名管道、令牌鉴权、`core.json`、单实例文件。
3. 旧代码**一次性删除**，不做双实现对照、不做数据迁移、不做 schema 迁移链；只保留**语义不变量**（§9），这是重写不是重设计，业务行为必须等价。
4. 仓库变成 9 个 crate（8 个库 + `iw-cli` 二进制），桌面 `src-tauri` 作为第二个二进制直接链接 `iw-core`；实施拆成 M0–M8 九个里程碑，净工期 **约 20 人周**（单人日历约 5 个月）。
5. 最大收益：删掉 IPC 与手写 DTO 映射（Python 3,689 行 + Rust 约 3,400 行）、消除双进程生命周期与「core unavailable」整类错误、用 Tauri 打成单一 Windows 安装包（§16）。
6. 最大风险：解析链路（PDF 文本/OCR/Office/ASR）的脏数据兼容与原生依赖分发，集中在 M0.5 的 7 个技术验证里解决，验证不过就当场换方案，不带病开工。

---

## 2. 范围：「不考虑兼容」的确切含义

### 2.1 明确丢弃（兼容性负担）

| 丢弃项 | 说明 |
| --- | --- |
| 旧数据库文件 | 不写迁移器。开发期直接删除 `~/.infoworld/*.db` 重建；`schema_migrations` 表与 v1→v6 迁移链整体废弃，改用 `PRAGMA user_version` |
| 旧 IPC 契约 | 59 条 JSON-RPC 方法白名单（`_PUBLIC_OPERATIONS`）、帧格式、令牌、`runtime/core.json`、`protocol_version` 全部废止；改为 Tauri command + 生成的 TS 类型 |
| 旧 DTO 形状 | 不再手写 snake→camel 映射（`desktop/src-tauri/src/core/dto.rs` 2,243 行）；Rust 类型即契约，`ts-rs` 生成前端类型 |
| 旧 CLI 文本输出 | 人类可读输出可以重排；`--json` 输出结构可简化，但字段语义要完整 |
| Python 依赖与虚拟环境 | `pyproject.toml`、`.venv`、`run.bat` 的 Python 分支、`infoworld.exe` 全部删除 |
| 双跑对照 | 不做 Python/Rust golden diff（开发态没有存量正确性包袱，靠不变量清单与测试矩阵保证） |

### 2.2 必须保留（语义，不是兼容）

安全策略、稳定错误码、资源上限、索引代际、任务幂等与租约、引用校验、`cloud_policy` 外发控制、写工具确认、`iwmem1.` 记忆引用格式、数据目录 ACL、密钥只写不读。完整清单见 §9。

**判断标准**：换掉之后，用户拿到的行为、拒绝理由、错误码、数据可见性必须一致；内部实现、存储布局、传输方式可以完全不同。

### 2.3 已知行为差异（相对旧实现，有意为之）

下表是与「业务行为必须等价」原则的**受控偏差**，每条都经过确认；之后再出现行为差异必须登记在这里，否则视为缺陷。

| 差异 | 说明 | 出处 |
| --- | --- | --- |
| CLI 提交的任务不再自动消化 | 没有常驻守护进程后，`add`/`add-url` 等命令提交的任务保持 pending，直到桌面启动（默认跑 worker 线程池）或显式 `infoworld process`；add 类命令在输出中提示这一点 | §4.1 |
| ASR 一处错误码改判 | 「whisper-cli 退出 0 但无输出文件」由 `asr_failed` 改为 `asr_no_text`（与「清洗后为空」同语义：没有可入库的文本产出） | 附录 A-S4 |
| 媒体输入上限放宽 | 音频/视频不再套用 5 MiB 文档类输入上限，单列 200 MiB（约 100 分钟 16 kHz WAV）；其余解析上限不变 | §9 第 11 条 |
| JSON 数字词法保真 | 任意精度整数逐字保留；浮点保留有效数字与负零，指数仅规范为 `e±`，不再完全模仿 Python `float.__repr__`（如 `1.50` 保持、`1E3`→`1e+3`）；`1e400` 仍按 `allow_nan=False` 返回 `invalid_json`。理由是消除大整数精度丢失并提高检索保真 | M3 T1 审查，round12 |
| JSON 嵌套边界确定化 | 固定 995 层接受、996 层 `json_too_deep`，对齐本机 CPython 实测边界，避免解释器递归上限随运行环境漂移；canonical text 的 1,000,000 字上限仍在其后独立执行 | M3 T1 审查，round12 |
| MIME 猜测表内置 | Rust 文件收入用确定性的常见扩展名→MIME 表，不复制 Python `mimetypes` 随操作系统/注册表变化的全集；未知扩展仍回退 `application/octet-stream`，parser 的扩展名匹配与收入保留不变。常见文本/Office/PDF/图片/音视频（含 AAC/WMV）已覆盖 | M3 T7 审查，round12 |
| OpenAI 工具调用缺 id 明确拒绝 | Rust 对 OpenAI 缺失/空白 id 返回 `llm_provider_error`，避免不可追踪的调用进入工具注册；Ollama 无 id 时仍合成 `call_<index>`。这是相对 Python 通用回退的校验收紧 | M4 T5 审查，round13 |
| 模型发现结果排序 | Rust 发现结果 trim、排序、去重、最多 500；不再保留服务端原始顺序。启用列表持久化顺序不受影响 | M4 T5 审查，round13 |
| 文本收入的 embedding 入队 | M4 起 `capture_text` 在 item/source/document/revision/chunks 的同一事务中追加 `embed_document` 任务，返回其 job id；embed 不即时执行，仍需显式 worker pass。旧 M1.5 “文本永不入队”是实现阶段限制，现已解除 | M4 T7，round13 |

---

## 3. 现状基线

### 3.1 代码规模（2026-11-28，重写前基线）

> 下表是 M0 开工前的 Python/Rust 基线，用于估算工作量。M0 之后新增的 `crates/` 与 `spikes/` 不在此表内，见 §8「M0 / M0.5 执行口径与偏差记录」。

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
| `src/infoworld/api/` | 3 | 1,244 | 61 个公开方法 |
| **合计** | **107** | **41,191** | 另 `tests/` 64 文件 / 866 个测试函数 / 25,232 行 |
| Rust 现状 | 10 | 4,441 | 其中 `dto.rs` 2,243 行是纯映射 |

### 3.2 必须复刻的对外表面（重写清单的校验基准）

| 表面 | 数量 | 现状位置 |
| --- | --- | --- |
| 应用服务公开方法 | **61** | `src/infoworld/api/application.py` |
| CLI 子命令 | 17 个顶级 / 34 个叶子 | `src/infoworld/cli.py`：`add`/`add-text`/`add-url`/`search`/`ask`/`show`/`list`/`jobs`/`retry`/`cancel`/`process`/`index {status,rebuild,vectors,pending}`/`rag {status,settings,configure}`/`agent {ask,audit}`/`memory {status,overview,composition,completeness,demands,find,read,settings,update-settings,audit}`/`mcp serve`/`core {serve,status,stop}` |
| MCP 工具 | 10 | `info_search`、`info_ask`、`info_job_status`、`info_get`、`info_update`、`info_capture`、`memory_status`、`memory_overview`、`memory_find`、`memory_read` |
| SQLite 表 | 31（含 2 张 FTS 虚表） | `storage/database.py` 29 + `jobs/repository.py` 2 |
| Tauri 命令 | 26 | `desktop/src-tauri/src/bridge.rs`（`lib.rs` 仅 `generate_handler` 挂载） |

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
- **并发模型**：WAL 允许多进程读写；所有写事务用 `BEGIN IMMEDIATE` + `busy_timeout=5s`（写冲突按指数退避重试，细则随 M2 定）；任务领取用原子 `UPDATE … RETURNING` + 租约；索引重建与 schema 升级需独占锁（`locks` 表 + `BEGIN EXCLUSIVE`，见 §7.1）。
- **单写者不变量**是"同一条目修订号单调 + 同一任务只被一个 worker 领走"，不再是"全局只有一个进程"。
- 桌面进程启动时默认启动 worker 线程池；CLI 单命令默认不跑 worker（`process` / `--worker` 除外）；MCP 可选 `--worker`。由此产生的行为变化（CLI 提交的任务不再被常驻进程自动消化）已登记为已知差异，见 §2.3。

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
iw-parsing      → iw-domain, iw-storage, iw-jobs（M3 起实现 JobHandler）
iw-memory       → iw-domain, iw-storage, iw-jobs（M6 起实现 JobHandler）
iw-rag          → iw-domain, iw-storage, iw-jobs（M4 起实现 JobHandler）
iw-jobs         → iw-domain, iw-storage（handler trait 与队列底座，不反向依赖业务 crate）
iw-agent        → iw-domain, iw-storage（仅会话/审计；对外能力全部走端口，见下表）
iw-core         → 以上全部（实现 SearchPort/AskPort）
iw-cli          → iw-core
desktop/src-tauri → iw-core
```

`iw-agent` 通过 trait 反转依赖，避免 `agent → core` 成环。端口集合按现状工具实际调用的服务方法**一次定全**（不止检索与问答），避免 M5 开工时回头改架构：

| 端口 | 覆盖的工具/能力 | 对应现状服务方法 |
| --- | --- | --- |
| `SearchPort` | `info_search` | `search_hybrid` |
| `AskPort` | `info_ask` | `ask` |
| `ItemPort` | `info_get`、命中展开 | `get_item`、`items_by_ids` |
| `JobsPort` | `info_job_status` 类 | `list_jobs`、`get_job` |
| `MemoryReadPort` | `memory_find`/`memory_read`（`memory:read` scope 门控不变） | `memory.find`、`memory.read` |

```rust
// iw-agent/src/ports.rs
pub trait SearchPort { fn search(&self, q: &SearchQuery) -> Result<SearchHits>; }
pub trait AskPort    { fn ask(&self, q: &AskQuery) -> Result<Answer>; }
// ItemPort / JobsPort / MemoryReadPort 同上表，签名以 M5 开工时的服务方法为准
```

`iw-core` 实现全部端口并在构造时注入。

任务 handler 的接线方向（澄清「`iw-jobs → iw-memory`」与 M6「维护任务委托给 `iw-jobs`」的关系，避免成环）：`JobHandler` trait 定义在 `iw-jobs`，`iw-memory`/`iw-parsing` 等各自实现 handler，由 `iw-core` 在装配时注册进 worker——业务 crate **依赖 `iw-jobs` 的 trait 与队列类型**，`iw-jobs` 不反向依赖任何业务 crate，上面的依赖图保持单向无环。

**禁止**：任何 crate 直接读环境变量拼路径（统一走 `iw-storage::paths`）、任何 crate 绕过 `iw-core` facade 被 UI 调用、`iw-domain` 引入 `rusqlite`/`reqwest`/`windows`。

---

## 6. 依赖选型映射

| 能力 | 现状（Python） | 目标（Rust） | 风险 |
| --- | --- | --- | --- |
| 数据库 | `sqlite3` + FTS5 | `rusqlite`（`bundled`，FTS5 默认开启） | 低 |
| 中文全文检索 | FTS5 `unicode61` | FTS5 `trigram` + **查询词 < 3 字退回原表 LIKE**（S6 结论） | 低（已用 M0.5 数据定案）：trigram 对 ≥3 字覆盖 100%，但 2 字查询恒返回 0 行；索引体积约原文 3.9× |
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
| 任务 | `jobs`、`job_metadata` | 保留 id/status/priority/attempts/lease/`subject_*`/`*_generation` 等标量列（索引与原子领取依赖它们）；**M1 原样转录，没有新增输入/结果 JSON 列**（现状本就没有 payload 列，M2 需要时走 `user_version = 2`）；`job_metadata` 并入 `app_metadata` |
| Agent | `agent_sessions`、`agent_messages`、`agent_audit` | 保留 |
| 记忆 | `memory_events`、`memory_entries`、`memory_entry_revisions`、`memory_evidence`、`memory_demands`、`memory_snapshots`、`memory_outbox`、`memory_checkpoints`、`memory_suppressions`、`memory_cursors`、`memory_confirmations`、`memory_integrity_checks`、`memory_audit` | 保留语义；`memory_settings` 继续放 `app_metadata` JSON |
| 运维 | `locks` | **新增**（随 M2 以 `user_version = 2` 落地）：跨进程互斥——索引重建、schema 升级、「单 worker 进程」锁（§4.1） |
| 废弃 | `schema_migrations` | 用 `PRAGMA user_version` 取代 |

### 7.2 存储约定

- 连接：每进程一个写连接（`Mutex<Connection>`）+ N 个只读连接（`thread::spawn` 场景各开一个）；`journal_mode=WAL`、`synchronous=FULL`、`foreign_keys=ON`、`busy_timeout=5000`。
- 时间：一律 UTC 微秒整数落库，展示层转时区；不再存本地时间字符串。微秒整数 ↔ RFC3339 字符串的转换只发生在 `iw-core` facade 出口（TS 侧收到 RFC3339，见附录 A-S7），crate 内部一律 `DateTime<Utc>`。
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

**验收**：`cargo test -p iw-domain` 通过；稳定错误码的权威出处是 `crates/iw-domain/ERROR_CODES.md`，§9 第 19 条与其逐项对齐。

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

**内容**：schema v1 + `user_version` 迁移框架、连接池、仓储（items/sources/assets/documents/revisions）、FTS5（`trigram`；查询按附录 A-S6 的「< 3 字走原表 LIKE」规则分流）、索引代际、向量表、对象库、DPAPI 密钥文件、数据目录 ACL、路径解析（`--data-dir` → `INFOWORLD_DATA_DIR` → `bootstrap.json` → 默认）。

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

**内容**：注册表与契约（`ParseInput` → `ParsedDocument`）、文本/Markdown/JSON/HTML、PDF（文本层 + 扫描版 OCR，20 页/次）、DOCX/XLSX/PPTX、图片 OCR、音频/视频 ASR（含前置转码：`whisper-cli` 只直接消费 16 kHz WAV，mp3/mp4/mkv 等输入必须先转码，见附录 A-S4）、分块（算法版本号与代际绑定）、分类规则（`classification`）、全部上限（输入上限按媒体类型分流：文档类 5 MiB、音频/视频 200 MiB，见 §9 第 11 条）。

**验收**：覆盖 `test_parsing_*.py` 与 `test_classification.py`（70 组）；夹具目录 `tests/fixtures/` 放真实样张（每个格式 ≥3 个，含一个畸形文件）；不支持的格式保留原文 + 稳定错误。

### M4 RAG（2 周）

**产出**：`crates/iw-rag`。

**内容**：本地哈希 embedding（CJK 单字 + 二元组）、OpenAI 兼容/Ollama HTTP、批量与增量、hybrid RRF 与预过滤、抽取式回答、生成式回答 + 引用校验 + `no_answer`、`cloud_policy` 逐条拦截、`rag_settings` v2 与多提供商（卡片、独立密钥、模型行、`list_models`、`test_model`）。

**验收**：覆盖 `test_rag_*.py`（133 组）；引用越界必被剥离；`local_only` 内容不出网（用本地 mock server 断言未收到请求）。

### M5 Agent（2 周）

**产出**：`crates/iw-agent`。

**内容**：工具注册表 + 风险分级、`scope`/写权限/确认策略、审计、确定性计划、有界工具调用循环、流式事件（`start`/`delta`/`tool`/`done`/`cancel`）、会话与消息持久化、`memory_*` 只读工具（经 `MemoryReadPort`，§5 端口表）。**流式竖切**：`agent ask` 事件经 `iw-core` → Tauri Channel → React 对话页端到端打通，取消随 Channel 关闭传播——流式是旧 IPC 里最复杂的链路，不能等到 M7 才第一次端到端验证。

**验收**：覆盖 `test_agent_*.py`（173 组）；无 LLM 时确定性计划路径可用；取消后事件流干净终止；审计缺一条即失败；流式竖切在桌面真机可见增量渲染与即时取消。

### M6 记忆（3 周）

**产出**：`crates/iw-memory`。

**内容**：事件、7 种计量与维度桶、完成度（item × 5 能力）、7/30/90 天需求、条目/修订/证据、确认与遗忘（一次性令牌）、pin、快照、outbox、完整性检查、设置（默认 `collection=off`、`store_query_text=off`）、维护任务委托给 `iw-jobs`。

**验收**：覆盖 `test_memory_*.py`（226 组）；13 张 `memory_*` 表全部有对应测试；遗忘令牌重放必须失败；记忆不复制正文（断言正文列不在 `memory_*` 中）。

### M7 对外接口（2.5 周）

**产出**：`crates/iw-cli`（`infoworld` 二进制）、Tauri 26 个命令、whisper 模型获取、`docs/desktop-contract.md`。

**内容**
- CLI：`clap` 重建 16 个顶级 / 31 个叶子命令（去掉 `core *` 的 3 个），保留 `--json`；`process` 显式跑一次 worker pass；add 类命令在任务保持 pending 时按 §2.3 输出提示。
- MCP：`rmcp` 重建 10 个工具与权限开关（`--allow-write`/`--allow-ask`/`--allow-llm`/`--allow-memory-read`），环境变量等价开关保留；MCP 分支禁止 stdout 打印（附录 A-S5）。
- 桌面：26 个 Tauri 命令直连 `iw-core`，删除 `client.rs`/`connection.rs`/`manager.rs`/`core/*`，全部走 `spawn_blocking`。
- 模型获取（§15.2 在此落地）：用户指定路径 / 应用内下载（固定 URL + SHA1 校验 + 临时文件 + 原子改名，可取消、可续传）/ 离线导入，三条都要；设置页入口随本里程碑交付。
- 前端：React 全部页面改接 `ts-rs` 生成类型（列表/搜索、设置页模型卡片、任务中心、Agent 对话），手写桥接类型删除；悬浮球、托盘等既有外壳功能随命令迁移一并在 §16.7 人工验收。

**验收**：覆盖 `test_cli_*.py`、`test_mcp_*.py`（29 组）；MCP 越权调用返回结构化拒绝；桌面端做一次人工验收（收入、搜索、Agent 对话、任务中心、设置、模型下载与取消）。

### M8 收尾（1 周）

**产出**：Python 全删、`run.bat` 重写、文档全量更新、打包验证。

**内容**：删除 `src/`、`tests/`、`pyproject.toml`、`.venv`；`run.bat` 只保留开发用（`cargo run -p infoworld-desktop`），用户侧改为安装包；`docs/modules/*` 路径改 Rust 并新增 `crates` 索引；`ipc-contract.md` 标记 superseded；根 `README.md` 能力段重写；在干净 Windows 机器上按 §16.7 清单验收安装包（WebView2 + `pdfium.dll` + `whisper-cli`）。

**验收**：全仓 `cargo test` 全绿；`npm run tauri build` 产出 NSIS 安装包并按 §16.7 清单通过验收；文档中不再出现 `src/infoworld`。

### M0 / M0.5 执行口径与偏差记录（2026-11-28）

本轮交付 M0（工作区 + `iw-domain` + `iw-testkit` + 检查脚本）与 M0.5（七个技术验证）。以下是落地时对本文口径的补充与偏差，后续里程碑按此执行。

**工作区布局**

| 文件 | 作用 |
| --- | --- |
| `Cargo.toml` | 虚拟 workspace：`members = ["crates/*"]`（glob 发现，新增 crate 不必改这里）、`exclude = ["desktop/src-tauri", "spikes/*"]`、`[workspace.dependencies]` 统一版本、release profile（`lto = "thin"`、`opt-level = "s"`，**不设** `panic = "abort"`，解析链路要能用 `catch_unwind`） |
| `rust-toolchain.toml` | `channel = "stable"`。不锁具体版本号：仓库外的私有工具链只装了 `stable`，锁版本会让 rustup 尝试再下一套 |
| `rustfmt.toml` | `max_width = 100` 等，`cargo fmt --all` 为权威格式 |
| `clippy.toml` | 参数/函数长度阈值；检查以 `-D warnings` 跑 |
| `scripts/check.ps1` | 按 `run.bat` 同款顺序解析工具链（PATH → `INFOWORLD_TOOLCHAIN` → `..\InfoWorld-toolchain`），依次跑 `cargo fmt --all --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；支持 `-Fix`、`-SkipTests`、`-Package` |
| `scripts/check.cmd` | Windows 入口。默认执行策略（Restricted / RemoteSigned）会拒绝运行未签名 `.ps1`，这里用 `-ExecutionPolicy Bypass` 只对本次进程放行，不改系统设置 |

**偏差**：M0.5 的七个验证放在 `spikes/sN-*/` 的**独立 cargo 项目**里，不放进 workspace。理由：`pdfium-render`、`windows`、`rmcp`、`ts-rs` 这几组重/平台相关依赖不应进入核心构建图，M1 的 `cargo test` 不能被原生库缺失拖死。每个 spike 目录自带空 `[workspace]` 表，`spikes/**/lib/`（原生 dll）已在 `.gitignore` 里。**保留策略**：验证结论虽已进附录 A，但 `spikes/` 里的适配器与 DDL 会被 M1/M3/M7 直接移植，因此暂留到对应里程碑落地；M8 收尾时整目录删除。

**`iw-domain` 契约要点**（后续 crate 照此编码，不得各自发明）

- 错误是**结构体** `IwError { code: ErrorCode, message, details: Map<String, Value> }`，不是 `thiserror` 枚举：稳定码集合收敛在 `ErrorCode`，序列化形状固定 `{"code","message","details"}`（对齐 Python `to_dict()`），`Display` 为 `"{code}: {message}"`。**不带 source 错误链**（要 `Clone` + 可序列化），底层原因在调用点映射成稳定码，必要时放 `details["reason"]`。
- `ErrorCode` 覆盖 Python 现状全部 `default_code` 与 `code="..."` 字面量，**排除** IPC/运行时传输层专属码（`pipe_*`、`invalid_frame`、`core_already_running` 等，整层在重写后删除）；对照表见 `crates/iw-domain/ERROR_CODES.md`。
- ID：裸 UUID（v7，小写带连字符）用于 `ItemId`/`SourceId`/`AssetId`/`DocumentId`/`RevisionId`/`JobId`/`ChunkId`/`MemoryEntryId`；`SessionId` 为 `ses_` + 32 位 hex；`AgentRunId` 为 `run-` + 带连字符 uuid。这三条与现状一致，属于 §9 第 20 条之外的引用格式约束。
- `limits.rs` 是全部数值上限的唯一出处（含解析、任务、检索过滤、`iwmem1.` 前缀）。
- `iw-testkit` **不得依赖 `iw-domain`**：M1 起 `iw-storage` 会 dev-depend testkit，反向依赖会成环。

**已实测的环境事实**

- 工具链：`cargo 1.100.0`（stable-msvc），`rustfmt 1.11.0`，`clippy 0.1.100`（本轮补装 `rustup component add clippy`）。
- `rusqlite 0.43` + `bundled` 可在本机编译（MSVC 工具链可用），是 M1 可行的前提。
- 本机**没有** `whisper-cli.exe`、没有 Tesseract、没有 whisper 模型；`pdfium.dll` 可从 `.venv` 的 `pypdfium2_raw` 取得。

### M1 执行口径与偏差记录（2026-11-28）

M1 交付 `crates/iw-storage` 全量 + `iw-domain` 的领域值对象。细节见 [`modules/rust-storage.md`](modules/rust-storage.md)，这里只记对本文口径的补充与偏差。

| 项 | 口径变化 | 理由 |
| --- | --- | --- |
| 时间戳 | 全部 `*_at` 列为 `INTEGER` UTC 微秒；`iw_domain::validate::utc_now()` 返回微秒对齐时间 | §7.2 已规定整数微秒；把 `utc_now()` 也对齐，域对象落库再读回才精确相等 |
| `synchronous` | `FULL`（Python 现状是 `NORMAL`） | 按 §7.2；本地知识库优先保证掉电不丢最近提交 |
| 读连接 | `Db::read` 每次新开一条 `query_only` 连接，不共享写连接 | Python 在 `RLock` 下复用同一连接，`read` 套在 `write` 里会死锁；WAL 下只读连接更贴近设计 |
| 事务嵌套 | 不提供；仓储收 `&Transaction`，组合写操作放进同一个 `Db::write` 闭包 | Rust 借用检查天然禁止嵌套，显式传 `&Transaction` 比 savepoint 更清晰 |
| `job_metadata` | 并入 `app_metadata`；**没有**新增 jobs payload JSON 列 | 现状没有 payload 列；M2 真要存 payload 时走 `user_version = 2` |
| FTS 分词器元数据 | `app_metadata.fts_tokenizer` 固定写 `trigram`，打开既有库时校验，不符即 `schema_error` | 不允许"猜"分词器导致检索行为漂移 |
| `chunks_fts.body` | `heading + "\n" + content` | 与现状 `ChunkRepository.add` 一致；只出现在小节标题里的词必须可检索 |
| LIKE 转义 | 按词决定：不含 `%`/`_`/`\` 用裸 `LIKE ?`，含则 `LIKE ? ESCAPE '\'` | 既保住现状"通配符是字面量"的语义，又保住 S6 测到的 trigram LIKE 加速 |
| 平台 trait | `SecretStore`/`DirAcl` 两个 trait 落地（`OcrEngine` 属 M3）；Windows 真实实现、其他平台 fail-closed | §4.3 B 方案 |
| 构建 | 根 `Cargo.toml` 对 `libsqlite3-sys` 关 debug info | MSVC 14.44 编译 SQLite amalgamation 时 `cl -Z7` 报 `D8050`；关掉该 C 包的调试信息即可，不影响 Rust 侧调试 |

**M1 未做的**（留给后续里程碑）：删除 API、只读连接池、ANN 索引、`OcrEngine` trait（M3）、jobs 的租约与领取（M2）。`prepare_data_dir` 的启动接线已在 M1.5 完成。

### M1.5 执行口径与偏差记录（2026-11-28）

M1.5 交付 `crates/iw-core` 最小 facade、事务内索引、Tauri 三命令、ts-rs DTO 和 React 真数据竖切。当前状态见 [`modules/rust-core.md`](modules/rust-core.md)，逐批审查见 [`implementation-review-round10.md`](implementation-review-round10.md)。

| 项 | 落地口径 | 理由 |
| --- | --- | --- |
| facade | `open`、`data_dir`、`capture_text`、`list`、`search`、`get_item`；错误 re-export `IwError` | React 选中详情需要 `get_item`；桌面只依赖 `iw-core`，不直接依赖 domain |
| 文本事务 | item/source/document + `documents_fts`/活动代际 chunks + `chunks_fts`/revision 在同一 `Db::write` | §9 原子性；`index_document_in_transaction` 不开第二事务 |
| 分块/分类 | 暂驻 `iw-core::text`，算法版本 `1` | M1.5 先复刻语义，M3 移到 `iw-parsing` 时不无故改版本 |
| 搜索候选窗 | 先取 `min(limit*4,400)` chunk，再按 item 去重并截到 limit | 主代理审查发现初版先截 limit 会让同一 item 多 chunk 挤掉其他 item |
| 单核心切换 | 桌面只装配 `IwCore`；21 个未移植 command 返回 `unsupported_operation`，不回退 Python | 两套核心默认同为 `<data>/infoworld.db`，混合接管会双写/schema 冲突 |
| DTO | category/format/location 为 optional；`total` 是本页条数；稳定码原样透传 | 保持现有 React/Mock 兼容，不把旧传输六类错误覆盖领域码 |
| ts-rs 导出 | `iw-domain` 可选 feature；导出保留目录、清理 `.ts`，支持显式输出目录 | 受限 Windows 测试进程可写 `target/` 但不能直写源码/删目录树 |
| 旧桌面模块 | `pub mod core` 暂留到 M7，21 个旧闭包统一拒绝且测试未执行 | 保留编译/回归参考，但不形成任何生产数据入口 |

**验证**：workspace **316 passed / 0 failed**；desktop **59 passed / 0 failed / 1 ignored**（旧 Python sidecar e2e）；前端 **12 文件 / 86 passed**、typecheck/build 通过；Python **1162 passed**。真实 WebView 在隔离库完成收入→列表/详情→搜索→关闭重开→列表与搜索仍命中，未生成 `runtime/core.json`。

**M1.5 未做的**：M3 解析与 chunker 迁移、其余 21 个桌面 command、CLI/MCP、旧 IPC 文件删除和打包。真实 GUI 仅覆盖文本竖切；setup 失败与 worker join 失败未实机触发。M2 的任务系统与 `locks`/schema v2 已按下节交付。

### M2 执行口径与偏差记录（2026-11-28）

M2 交付 `crates/iw-jobs` 全量任务底座。当前状态见 [`modules/rust-jobs.md`](modules/rust-jobs.md)，逐批审查见 [`implementation-review-round11.md`](implementation-review-round11.md)。

| 项 | 落地口径 | 理由 |
| --- | --- | --- |
| schema v2 | 只新增 `locks(name,owner_id,fencing_token,acquired_at,expires_at)`；jobs 20 列不变，不加 payload | subject/revision/idempotency 已足够派生任务输入，避免提前发明 JSON 契约 |
| 迁移 | v1→v2 在 `BEGIN IMMEDIATE` 内以同一 DDL 建锁表、推进版本并 verify；并发幂等、失败回滚 | 锁表尚不存在时不能反向依赖锁完成迁移；immediate 提供升级写互斥 |
| 队列 | `Arc<Db>`、`enqueue_in`/`enqueue_memory_in` 组合事务、条件状态 SQL、原子 claim、指数退避、六状态聚合 | capture 可 item+job 同事务回滚；取消/竞争不覆盖真实状态 |
| 锁 | owner+fencing token；过期条件 UPDATE 接管且 token+1；同 owner 续期 token 不变；旧 owner 失效 | kill 后锁可恢复，旧 worker 不得释放/续期继任锁 |
| handler | `JobHandler`/`HandlerRegistry` 定义在 `iw-jobs`；缺 handler 为 `unsupported_operation` 非重试；panic→`internal_error` retryable | M3/M4/M6 再注入真实处理器，避免依赖环与伪实现 |
| WorkerPool | `jobs.worker` 锁 + N loop + lease/3 heartbeat；每轮校验 owner/token；stop join/release | 同库单 worker pool；进程 kill 后新 pool 可接管 |
| 错误码 | additive 补 `lease_expired` | M0 对照清单漏列，补齐 Python 租约回收稳定码 |

**验证**：`iw-jobs` **70 passed / 0 failed / 0 ignored**（models 7、queue 30、locks 14、worker 16、concurrent 3）；workspace **356 passed / 0 failed**。两个真实子进程处理 20 job 各恰好一次；handler 内 kill 后另一子进程 reclaim 并完成且无重复成功；持锁 pool kill 后新 pool 以 token=2 接管。desktop **59 passed / 1 ignored**，Python **1162 passed**。

**M2 未做的**：真实 parse/embed/memory handler、长任务 job 心跳、DAG/暂停/多 lane、非 Windows kill 语义、任务中心/CLI/默认 worker 启动接线。`process_next` 与 `process_job` 都会 reclaim，保留少量重复写；`retry(reset_attempts=false)` 在 attempts 已达 max 后再 claim 沿用旧 schema 限制。M3 留给下一个新会话，本轮到 M2 收尾提交。

### M3 执行口径与偏差记录（2026-11-29）

M3 已交付 `crates/iw-parsing` 全量、真实 parse handler 与 core 文件收入。逐批任务卡和审查见 [`implementation-review-round12.md`](implementation-review-round12.md)，当前状态见 [`modules/rust-parsing.md`](modules/rust-parsing.md)。

| 项 | 落地口径 |
| --- | --- |
| 插件与上限 | 固定 10 插件及注册顺序；文本/Markdown/JSON/HTML、DOCX/XLSX/PPTX、PDF、图片 OCR、媒体 ASR；文档 5 MiB、媒体 200 MiB、canonical 100 万字及 PDF/Office/ZIP/渲染上限集中校验 |
| 原生 OCR/PDF | Windows OCR 由长驻 MTA runtime 串行执行，引擎句柄可 Send+Sync，Drop 等释放回执；Pdfium 进程级单 bind、文本/渲染共享库，扫描最多 20 页，BGR→灰度 PNG；真实 Pdfium→WinRT 有重复回归 |
| 媒体 | 仅 whisper-cli；只有 16 kHz mono PCM16 WAV 可直通，其余由 ffmpeg 显式转码并复核；子进程双管道排空、超时 kill/reap、scratch 必清理 |
| 设置 | `app_metadata.parsing_settings` v1 保留九字段；旧 faster-whisper/whisper 明确拒绝；状态 detail 不回显路径/秘密；每次 worker pass 重载并重建默认 registry |
| handler/core | managed/reference capture 的 item/source/asset/revision/job 同事务；managed 字节校验 SHA/大小，reference 只读记录路径；解析在事务外，提交复核 running+revision，document/FTS/chunks/分类原子提交 |
| 安全 | `iw-domain::redact_sensitive` 统一外部诊断路径/凭据脱敏；所有路径错误不含绝对路径；数据目录 ACL fail-closed，ASR scratch 用 `<data>/tmp` |

**验证**：`iw-parsing` **308 passed**、`iw-core` **37 passed**，workspace **711 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过；Python **1162 passed**（解析/分类 70 个测试函数，展开 104 项）；desktop Rust **59 passed / 1 ignored**；前端 **12 文件 / 86 passed** 与 typecheck 通过。真实 Windows OCR、Pdfium 文本/渲染/同进程扫描 OCR、ffmpeg 多格式转码均通过。

**审查修复**：JSON 995/996 与任意精度整数、PPTX 真标题占位符、WinRT 短命公寓崩溃、Pdfium 灰度全白、Pdfium+WinRT 退出竞态、ASR timeout shim 竞态、统一脱敏/数值上限、handler 取消/revision 安全和 scratch 工厂去重。详情均保留在 round12。

**仍未验证/留后续**：真实 whisper-cli+ggml 推理、真实 Tesseract、非 Windows 实跑、PDF 多栏视觉顺序、非普通设备文件；桌面文件 GUI、默认 WorkerPool、其余 command 留 M7；handler 只有终态 100，无 20/70 阶段进度；RAG/Agent/记忆按 M4–M6 推进。

### M4 执行口径与偏差记录（2026-11-29）

M4 已交付 `crates/iw-rag` 全量与 core 集成。逐批任务卡和审查见 [`implementation-review-round13.md`](implementation-review-round13.md)，当前状态见 [`modules/rust-rag.md`](modules/rust-rag.md)。

| 项 | 落地口径 |
| --- | --- |
| 向量与代际 | 本地 hashing 与 Python 参考一致；真实 EmbedHandler、guarded 增量写、影子重建/回滚、活动代际查询；expected/pending 为真实可见性计数 |
| 混合与回答 | FTS+向量 RRF、文档去重、稳定降级与上下文预算；抽取/LLM、真实引用/剥离、no_answer；抽取 900 字、LLM 4000 字沿用旧语义 |
| 云策略 | 远端只接收逐条 cloud_allowed；local_only 全排除时不调用 provider；secret 不可检索 |
| 模型接入 | 可替换 reqwest blocking transport、Rustls ring、OpenAI/Ollama embedding/chat、SSE/NDJSON、取消、OpenCode 会话头、模型发现/连接探测 |
| core 集成 | parse+embed 同 worker；parse 成功/幂等路径确保 embed；capture_text 同事务入队并返回 job id；派生 embed 优先级 -1 低于 source parse |
| 设置与秘密 | rag_settings v2、多提供商、v1 迁移与合并；SecretFile 独立槽、store/environment 状态、删除清理、草稿不持久化；DTO/错误/Debug 不含秘密或路径回显 |

**验证**：`iw-rag` **217 passed**、`iw-parsing` **309 passed**、`iw-core` **51 passed**，workspace **950 passed / 0 failed / 0 ignored**；Python **1162 passed**，RAG+模型设置规格 **216 passed**；desktop Rust **59 passed / 1 ignored**，前端 **86 passed** 与 typecheck 通过。真实 Windows OCR/Pdfium/ffmpeg 已有 M3 验证；真实远端端点/TLS、真实 whisper/Tesseract、非 Windows 与桌面文件 GUI 未验证。

**审查修复**：guard 的写前 running/revision、hybrid expected/pending DTO、设置与 Debug 的路径回显、LLM 4000 字口径、answer provider 脱敏、parse/embed 同优先级顺序风险。所有受控行为差异已登记 §2.3。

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
| 10 | 密钥只写不读：读取只返回配置状态；错误与日志不含密钥、令牌、绝对路径（路径脱敏统一走 `iw-domain` 的 redact helper，不允许各处自行截断） | P0 |
| 11 | 解析上限：文档类输入 5 MiB、1,000,000 字符、PDF 500 页（OCR 20 页/次）、Excel 5000 行/表、Office 解压/归档展开总量 128 MiB（同一预算 `MAX_ARCHIVE_UNCOMPRESSED_BYTES`）；音频/视频输入单列 200 MiB（已知差异，§2.3） | P0 |
| 12 | 任务幂等、可重试、可取消、租约可恢复、崩溃后文档去重 | P0 |
| 13 | 记忆只派生不复制正文；不删除原始信息与 Agent 历史；默认不采集行为、不存 query 文本 | P0 |
| 14 | 遗忘需一次性确认令牌（短 TTL、单次使用、重放失败） | P0 |
| 15 | 同一条目修订号单调递增；索引重建与 schema 升级独占 | P0 |
| 16 | CLI/MCP 不绕过 `iw-core` facade；不开放任意 SQL、Shell、删除、秘密读取 | P0 |
| 17 | 数据目录 ACL 仅当前用户与 SYSTEM；无法强化时拒绝启动写入 | P1 |
| 18 | 时间 UTC 落库 + IANA 时区展示 | P1 |
| 19 | 错误码稳定集合不变（权威清单：`crates/iw-domain/ERROR_CODES.md`） | P1 |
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
| PDF/Office 中文抽取质量下降 | ~~中~~ **已排除（M0.5 S1/S3）** | 高 | pdfium 的 CJK 抽取与 pypdf 逐项一致；DOCX/XLSX 覆盖度达标。PDF 的 `thread_safe` 全局锁会串行化 FFI（并发靠文档级并行），多栏/浮层文本顺序仍未验证 |
| PPTX crate 太年轻 | **已发生（M0.5 S3）** | 中 | `pptx 0.1.0` 读不到表格文字 → 改手写 `zip`+`quick-xml`（约 150 行，已实现并有双路回归测试），M3 按此排期 |
| 中文 FTS 召回退化 | ~~中~~ **已排除（M0.5 S6）** | 中 | `trigram` 对 ≥3 字覆盖 100%，但 **2 字查询恒 0 行**：查询 < 3 字必须退回原表 LIKE；LIKE 不能加 `ESCAPE`，否则索引失效（2.85 ms → 23.8 ms）；索引体积约原文 3.9× |
| WinRT OCR 依赖系统语言包 | 中 | 中 | 本机已有 `zh-Hans-CN`；`OcrEngine` 不可用时返回 `ocr_unavailable` 并在设置页提示装语言包，Tesseract 作兜底。`StorageFile` 在本进程内被系统拒绝（`E_ACCESSDENIED`），必须走内存流 |
| MCP 协议演进 | 中 | 中 | `rmcp` 的 `LATEST`（2026-07-28）已移除 `initialize` 并自动回退到 `2025-11-25`；不要把协议版本写死。rmcp 不保护 stdout，业务打印必须走 stderr |
| 单进程崩溃拖垮 UI | 中 | 中 | 解析在独立线程 + `catch_unwind`；SQLite WAL 保证一致性；OCR/ASR 本就进程外。注意 `docx-rs` 内部有 `.expect()`，`catch_unwind` 不能省 |
| 多进程并发写冲突 | 中 | 中 | `BEGIN IMMEDIATE` + 重试；租约保证任务不重复；重建/升级独占 |
| Rust 开发速度下降，尤其 memory 11.9k 行 | 高 | 中 | memory 最后做；SQL 原样搬运；先把 226 个断言改写成 Rust 断言再写实现（测试先行） |
| 原生依赖分发（pdfium.dll、WebView2、whisper 模型） | 中 | 高 | M8 干净机器验证；`pdfium.dll` 与 exe 同目录；模型按需下载或用户指定路径 |
| `ts-rs` 生成的类型与 React 用法冲突 | ~~低~~ **已排除（M0.5 S7）** | 低 | 生成类型在 `tsc --strict` 下 0 错误且能约束调用方；注意 `u64`/`i64` 默认映射成 `bigint`、`skip_serializing_if` 必须配 `#[ts(optional)]` |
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
| M7 接口 | 2.5 | CLI/MCP/Tauri 三面 + 模型获取 + 前端接生成类型 |
| M8 收尾 | 1.0 | 清理 + 打包 + 文档 |
| **合计** | **20.0** | 单人日历约 **5 个月**；两人并行可压到 **2.5–3 个月**（存储/接口与解析/记忆分线） |

估算口径：不含需求变更、不含长期 bug 修复；AI 辅助可压缩编码时间，但验收与人工桌面验收不可压缩。两人并行的前提：`iw-domain` 与 `iw-storage` 的接口在 M1 末冻结；A 线（M2 任务 → M7 接口）与 B 线（M3 解析 → M4 RAG → M6 记忆）自 M2 起并行，M1.5 的行走骨架先行打通双方共用的 facade 约定。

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

### 15.2 模型从哪来

`whisper-cli` 只是推理程序，**不含权重**，必须用 `-m <ggml 模型>` 指定；它自己不会联网下载。这是当前 Python 实现要求设置 `INFOWORLD_WHISPER_MODEL` 的原因。

权重来源是固定的：

- 原始权重是 OpenAI Whisper，**MIT 许可**，可再分发。
- whisper.cpp 把 `.pt` 转成 ggml `.bin`，官方托管在 HuggingFace [`ggerganov/whisper.cpp`](https://huggingface.co/ggerganov/whisper.cpp)（whisper.cpp 仓库的 `models/download-ggml-model.sh` 也是从同一处拉）。
- 下载地址形如 `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin`；HuggingFace 模型卡同时给出每个文件的 **SHA1**，可直接做校验。

常用档位（体积与 SHA1 取自该模型卡）：

| 文件 | 体积 | 定位 |
| --- | --- | --- |
| `ggml-tiny.bin` | 75 MiB | 兜底，中文质量差 |
| `ggml-base.bin` | 142 MiB | 勉强可用 |
| `ggml-small.bin` | 466 MiB | 中文可用起点 |
| `ggml-medium.bin` | 1.5 GiB | 质量优先 |
| `ggml-large-v3.bin` | 2.9 GiB | 最高质量，慢 |
| `ggml-large-v3-turbo.bin` | 1.5 GiB | 质量接近 large、速度快 |
| `ggml-large-v3-turbo-q5_0.bin` | 547 MiB | **推荐折中**：量化后接近 large 质量 |

获取策略（三条都要支持，按优先级）：

1. **用户指定**：设置里填已有文件路径，等价于现状的 `INFOWORLD_WHISPER_MODEL`。
2. **应用内下载**（默认引导）：固定 URL + SHA1 校验 + 临时文件 + 原子改名，落到 `<data>/models/whisper/`；下载可取消、可续传，失败不留下半个文件。
3. **离线/内网**：从本地文件导入，或指向私有镜像；内网环境不访问 HuggingFace。

为什么不捆绑模型：`tiny` 也要 75 MiB、`large-v3` 约 2.9 GiB，放进去会让 25–35 MB 的安装包变成 100 MB+ 甚至 3 GB，而且用户 90% 用不到。安装包只带 `whisper-cli.exe`（3–6 MB），模型按需获取。

以上三条获取策略的实施归属 **M7**（设置页入口 + CLI 等价能力），估工已计入 M7 的 2.5 周。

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

## 附录 A：M0.5 验证结论

验证代码在 `spikes/sN-*/`（独立 cargo 项目，**不在** workspace 内：`exclude = ["spikes/*"]`，每个目录自带空 `[workspace]`）。结论落定后整目录可删，数据留在本节。

| # | 结论 | 日期 | 关键数据 |
| --- | --- | --- | --- |
| S1 | **通过**（不换 `lopdf` / `pdftoppm`） | 2026-11-28 | 3 个中文 PDF 的 CJK 字符数与 pypdf 基线逐项一致（4,840 / 13,661 / 670），0 个 U+FFFD；20 页 300 dpi 渲染位图 2479×3508、纯 render 9.7–12.6 ms/页 |
| S2 | **通过** | 2026-11-28 | 本机已装 `zh-Hans-CN`；识别文本与 Python `winsdk` 适配器逐字节一致；后台 worker 线程可用（每线程 `RoInitialize(MTA)`） |
| S3 | DOCX/XLSX **通过**；PPTX **换方案**（`zip` + `quick-xml` 手写） | 2026-11-28 | `docx-rs 0.4.22` 读到段落/样式/粗斜体/列表/表格 9 格/页眉脚/超链接；`calamine 0.38.0` 读到 3 个中文 sheet 名/47 格/日期/长文本；`pptx 0.1.0` 读不到表格文字（`has_table: bool` 无 API），兜底路线 239 字 vs crate 207 字 |
| S4 | **契约层通过；真实转写未验证** | 2026-11-28 | 20 个测试覆盖 argv、输出清洗、超时杀进程、11 类错误码；本机无 `whisper-cli.exe` 与 ggml 模型，真实转写按运行时条件跳过 |
| S5 | **通过**（不手写 JSON-RPC） | 2026-11-28 | `rmcp 3.12.0`，按行 JSON 帧；`initialize` / `tools/list` / `tools/call` / 未知方法 / 字符串 id 共 8 个测试全通 |
| S6 | **通过（严格优于现状）**：采用 `trigram` + 「查询 < 3 字退回 LIKE」混合策略 | 2026-11-28 | 472 段中文语料、12 条查询：unicode61 覆盖 19.9%（整段中文=1 个 token）；trigram ≥3 字覆盖 100%、2 字恒为 0 行；混合路径召回与现状 LIKE 持平（覆盖 1.000）且多出 BM25 排序 |
| S7 | **通过**（不换 `specta`） | 2026-11-28 | `ts-rs 12.0.1` + `tsc` 7 严格模式 0 错误；12 个生成文件两次导出 SHA-256 一致；生成的联合类型能真正约束调用方 |

### S1 pdfium-render：移植要求

- DLL 定位顺序：`IW_PDFIUM_DLL` → `<exe 同目录>/pdfium.dll` → `.venv` 里的 `pypdfium2_raw/pdfium.dll`（开发期）。生产按 §16.4 走 `resource_dir()`。
- **`Pdfium::bind_to_library` 每进程只能成功一次**（`pdfium-render 0.9.6` 内部用全局 `OnceLock`），`iw-parsing` 必须单点初始化并把句柄向下传，重复调用会返回 `PdfiumLibraryBindingsAlreadyInitialized`。
- `thread_safe` 特性把所有 FFI 串行化在一个全局锁后面：多线程解析 PDF **不会**扩容，解析 worker 池的并发度要靠「文档级并行 + 每文档串行」而不是线程数。
- 文本顺序在简单单栏排版上正确；多栏/浮层文本顺序**未验证**，M3 需要保留 pypdf 输出作为回归基线（本机 pypdf 可用）。
- pdfium 不做 OCR，扫描版 PDF 仍走 S2 的 OCR 引擎；C++ 侧访问违例 `catch_unwind` 接不住（与现状 pypdfium2 同级风险）。
- 分发：`pdfium.dll` ≈ 7.5 MiB，随安装包同目录（`bundle.resources` map 形式）。

### S2 WinRT OCR：移植要求

- 用 `windows 0.62`；阻塞等待用 `IAsyncOperation::join()`（**不是** `get()`），`initialize_mta()` 在 0.62 已不存在，用 `RoInitialize(RO_INIT_MULTITHREADED)`。
- 每个 worker 线程各自建 `OcrEngine` 并做一次公寓初始化；`RPC_E_CHANGED_MODE` 视为已初始化继续用（STA 线程也能识别）。
- OCR 必须跑在 `iw-jobs` 的普通 worker 线程，**不要**放 Tauri 主线程或 tokio 线程：`join()` 用 `WaitForSingleObject` 阻塞且不泵消息，放主线程会卡 UI。
- 用 `OcrResult::Lines()` 还原行结构，别用 `Text()`（会把多行并成一行）；行结构是分块证据。
- **不要用 `StorageFile::GetFileFromPathAsync`**：在本进程内对任意路径都返回 `E_ACCESSDENIED`（MTA/STA 都一样，同一文件用 Python `winsdk` 却成功，根因未查明）。改用 `std::fs::read` + `InMemoryRandomAccessStream`，生产链路本来就手握字节。
- 错误码映射：无引擎/无语言包/非法语言标签 → `ocr_unavailable`；HRESULT 失败 → `ocr_failed`；清洗后为空 → `ocr_no_text`。`OcrEngine::MaxImageDimension` 实测 10000 px，A4@300dpi 安全。

### S3 Office 读取：移植要求

- **DOCX 用 `docx-rs 0.4.22`**：段落、样式 id、粗斜体、列表文本、表格逐格、页眉、页脚、超链接文本与目标都读到；页眉页脚比 Python 基线更多，M3 的回归基线要按新实现重生成，否则会出现「内容变多」的假失败。关掉默认 `image` feature（`image` 不进依赖图）。
- 读不到：内嵌图片内容（只计数）、文档标题/作者（需自行读 `docProps/core.xml`，十几行 `quick-xml`）、修订/域/内容控件、列表 `numPr`（只能凭样式 id 判定成员）。合并单元格未验证。
- **XLSX 用 `calamine 0.38.0`**：中文 sheet 名、数值（`299` 不是 `299.0`）、日期（`2026-01-15`）、长文本、空行都正确。公式**值**依赖缓存值（样张无缓存即读不到，与现状 `data_only=True` 语义等价）；公式**文本**要额外走 `worksheet_formula`。合并区域要用 `merge_cells_by_sheet_name`，`worksheet_range` 不会铺满。日期识别依赖数字格式，纯文本日期仍是字符串——要与 `xlsx_parser.py` 对齐。
- **PPTX 不用 `pptx` crate**：它能编译、能给正文/备注/标题，但 `GraphicFrame` 只暴露 `has_table: bool`，表格文字完全读不到，而现有 Python 解析器是读表格的——直接采用就是能力回退。改用 `zip` + `quick-xml` 手写（约 150 行）：按 `p:sldIdLst` 定序、抽 `<a:t>`、跳过备注里的 `a:fld` 页码域。M3 排期直接按兜底方案做，不要再评估该 crate。
- `docx-rs` 读取路径内部有 `.expect(...)`：统一解析入口必须保留 `catch_unwind`（截断样张未触发不代表永不 panic）。三种格式的截断样张都返回 `Err(invalid_office_package)` 而不是 panic。
- 冷编译 13.2 s / 70 个 crate，release rlib 合计约 34 MB（含元数据；安装包体积 M7 复测）。

### S4 whisper-cli：契约与待办

- 参数：`-m <model> -f <audio> -l zh -otxt -of <prefix>`，读回 `<prefix>.txt`（UTF-8）；stderr 只做 lossy 诊断并截断（≤ 1 KiB），不入库。
- 错误码映射（与 `asr.py` 一致）：binary/model 缺失 → `transcription_unavailable`；spawn 失败 → `transcription_unavailable`；超时/非零退出/输出不可读/非 UTF-8 → `asr_failed`（带 `details["reason"]`）；退出 0 但无输出文件、或清洗后为空 → `asr_no_text`。
- **与 Python 现状的差异**：「退出 0 但没有输出文件」在 Python 记为 `asr_failed`，这里定为 `asr_no_text`。M3 移植时以本表为准并同步更新模块文档；该差异已登记为已知行为差异（§2.3）。
- **转码待办（M3 必含）**：`whisper-cli` 只直接消费 16 kHz 单声道 WAV（S4 的 10 秒样张恰为 WAV，未覆盖其他格式）；现状 Python 链路里 mp3/mp4/mkv 等格式由 whisper 内部（ffmpeg）兜底。M3 必须实测非 WAV 输入的行为，并在需要时前置转码（ffmpeg 侧车或内置重采样），否则相对现状是媒体解析能力回退。
- 超时用 `try_wait` 轮询 + `kill` + `wait` 回收；必须边跑边排空 stdout/stderr，否则 100 KiB 输出就会把管道堵死（已测）。
- 批处理 shim 的孙进程会继承管道句柄，把读线程拖住数秒；生产只接受 `.exe` 或加 Job Object 杀进程树。
- **真实转写未验证**：本机没有 `whisper-cli.exe` 与模型。复跑条件：设 `IW_WHISPER_CLI`、`IW_WHISPER_MODEL` 后 `cargo test real_transcription -- --nocapture`。

### S5 rmcp：移植要求

- `rmcp 3.12.0`，features：`server` + `transport-io` + `macros`，`default-features = false`，**不需要 `tower`**；工具 schema 由 `#[derive(JsonSchema)]` 生成（含 `outputSchema`）。
- 帧格式是**按行 UTF-8 JSON**（无 `Content-Length`），与 Python SDK 2.3.0 一致。
- `LATEST` 协议版本（2026-07-28）已按 SEP-2567 移除 `initialize`；客户端请求它时服务端会回退到 `2025-11-25`。M7 对接时以实测版本为准，不要把协议版本写死在测试里。
- 请求**并发处理、响应乱序**（实测 id 顺序 1,5,4,2,3）：写客户端时按 id 关联，别假设 FIFO。
- rmcp **不保护 stdout**：业务代码的 `println!` 会污染协议流（Python SDK 会重定向）。`iw-cli` 的 MCP 分支必须禁用 stdout 打印或统一走 stderr。
- 权限拦截点：在单一 `call_tool` 入口按 tool→scope 表拒绝，并过滤 `list_tools`；返回 `{ok:false,error:{code,...}}` 保持现状契约（Python 侧领域失败是 `is_error=false` + 结构化失败体，只有执行失败才 `isError:true`）。
- 工作量：10 个工具约 520–780 行注册与映射，加策略/错误/输出预算/入口/测试，MCP 层合计约 900–1400 行、3–5 人日。

### S6 FTS5 trigram：M1 的硬规则

语料是 `docs/` 现场抽取的 472 段中文（指纹 `4d760ab1638b55dc`；文档再有改动需按新指纹重跑）。数据（SQLite 3.54.1，`rusqlite 0.43` bundled）：

| 路径 | recall@5 | recall@10 | 覆盖@400 | ≥3 字 recall@10 | <3 字 recall@10 | 体积 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| unicode61 MATCH | 0.168 | 0.190 | 0.199 | 0.245 | 0.094 | 528 KiB |
| trigram MATCH | 0.319 | 0.446 | 0.636 | **0.701** | **0.000** | 1,244 KiB |
| trigram LIKE（走索引） | 0.364 | 0.536 | **1.000** | 0.701 | 0.249 | 1,244 KiB |
| 现状：原表 LIKE（无索引） | 0.364 | 0.536 | 1.000 | 0.701 | 0.249 | 320 KiB |

- **trigram 对 < 3 字的查询静默返回 0 行**（不报错）：`记忆`/`索引`/`向量` 这类两字查询是中文最常见形态，必须分流到 LIKE，不能指望「先 MATCH 查不到再 LIKE」。
- 分流规则：查询词全部 ≥ 3 字 → FTS `MATCH` + `ORDER BY bm25(...)`；否则 → 原表 `LIKE` + `updated_at DESC`。`<3 字` 走 LIKE **不算降级**，不要置 `degraded`（§9 第 6 条）。
- **`LIKE` 不要加 `ESCAPE`**：`EXPLAIN QUERY PLAN` 实测带 `ESCAPE '\'` 会让 trigram 的 LIKE 优化失效（`0:` 全扫），2 万行上 `2.85 ms` → `23.8 ms`。需要转义 `%`/`_` 时用单独的模式构造函数，两条路径分开测。
- DDL 建议：`CREATE VIRTUAL TABLE chunks_fts USING fts5(chunk_id UNINDEXED, item_id UNINDEXED, generation UNINDEXED, title, body, tokenize='trigram')`；LIKE 兜底查 `chunks` 原表并**必须带 `generation = ?`**（§9 第 4 条）。体积按原文 4× 预留。
- 现状 Python 的 `search.py::should_use_fts` 里「CJK 永不走 FTS」的分支应删掉，规则换成 `chars().count() >= 3`。
- 未验证：BM25 over trigram 的相关性排序质量（ground truth 是子串命中，MRR 恒 1，测不出排序差异）、短语/NEAR、`detail=none` 体积权衡、WAL 并发构建耗时、2 字查询在 5 万 chunk 规模下的延迟（2 万行实测 22 ms，是 O(n)）。

### S7 ts-rs：移植要求

- `ts-rs 12.0.1` + `chrono-impl` + `serde-json-impl`；`DateTime<Utc>` → `string`（RFC3339，与 serde 一致）。
- **`u64`/`i64` 默认映射成 `bigint`**，JSON 里根本传不了：必须逐字段 `#[ts(type = "number")]`（推荐，意图明确）或 `#[ts(as = "f64")]`。不要用全局 `TS_RS_LARGE_INT`，否则产物依赖环境变量。
- `Option<T>` → `T | null`（不是可选属性）；配合 `skip_serializing_if` 时必须补 `#[ts(optional)]`，否则类型说「一定存在、可为 null」而实际会缺 key——`dto.rs` 的 `ItemSource.location` 就属于这一类。
- `serde_json::Value` → 递归 `JsonValue` 联合（**不是 `any`**）；前端需要显式收窄。
- 内部 tag 枚举 + `rename_all_fields` 能生成 `{ "type": "start", runId: string } | …` 的判别联合，`CommandResult<T>` 这类泛型信封也能直接生成，不需要手写 `Result<T, ApiError>`。
- 导出：`TS_RS_EXPORT_DIR` 是运行时变量、默认 `./bindings` 会随 cwd 漂移；用 `CARGO_MANIFEST_DIR` 绝对路径。ts-rs 不生成 barrel，需要导出 bin 自己扫目录写 `index.ts`。建议把「重新导出 + 比对 git 差异」做成 CI 门禁（产物是确定性的）。
- M7 删 `dto.rs` 的实际体量：2,243 非空行 / 2,445 物理行（口径差异，与 §2.1 的非空行口径一致）、32 个 struct、23 个 `map_*` 映射函数（另有 3 个 `*_to_core` 反向转换），估算 1.5–2.5 人日。

## 附录 B：变更记录

- 2026-11-29：M4 交付 `iw-rag` 全量、真实 EmbedHandler、hybrid RRF/降级、抽取/LLM 回答与云策略、可替换 HTTP/聊天/模型操作、rag_settings v2 与 core 双 handler/密钥生命周期；逐批主代理审查并修复 guarded 写入、状态计数、脱敏与 parse/embed 优先级。验证：workspace **950 passed**、Python **1162 passed**、desktop **59 passed / 1 ignored**、前端 **86 passed**。新增 §8「M4 执行口径与偏差记录」与 [`modules/rust-rag.md`](modules/rust-rag.md)；真实远端与桌面 GUI 未验证，下一步 M5。
- 2026-11-29：M3 交付 `iw-parsing` 全量（10 插件、Office/PDF/OCR/ASR、设置、统一安全上限）与真实 parse handler/core managed-reference 文件收入；逐批审查修复 JSON/PPTX/WinRT/Pdfium/ASR 生命周期与竞争问题。验证：workspace **711 passed**、Python **1162 passed**、desktop **59 passed / 1 ignored**、前端 **86 passed**。新增 §8「M3 执行口径与偏差记录」与 [`modules/rust-parsing.md`](modules/rust-parsing.md)；真实 whisper/Tesseract 与桌面文件 GUI 未验证，下一步 M4。
- 2026-11-28：M2 交付 `iw-jobs` 队列、组合事务入队、条件状态机、原子领取、租约恢复、`ProcessLock` fencing、`JobHandler` 与 `WorkerPool`；schema v2 新增 `locks` 与原子迁移，additive 补 `lease_expired`。真实多进程 20 job 各一次、handler 内 kill 恢复、持锁 pool kill 后接管均通过；workspace **356 passed**，`iw-jobs` **70 passed**。新增 §8「M2 执行口径与偏差记录」与 [`modules/rust-jobs.md`](modules/rust-jobs.md)。M3 留给下一个新会话。
- 2026-11-28：M1.5 交付 `iw-core` 文本收入/列表/搜索/详情、调用方事务内索引、结构分块与分类、ts-rs DTO 及 Tauri/React 真数据竖切；桌面单核心切换，21 个未移植 command 明确 `unsupported_operation`。主代理审查修复搜索候选窗截断缺陷，完成 workspace 316、desktop 59（1 ignored）、前端 86、Python 1162 项回归及真实 WebView 重启验收。新增 §8「M1.5 执行口径与偏差记录」与 [`modules/rust-core.md`](modules/rust-core.md)。
- 2026-11-28：方案审查修订（依据 2026-11-28 的方案评审）。① §5 补全 agent 端口表（`SearchPort`/`AskPort`/`ItemPort`/`JobsPort`/`MemoryReadPort`，对照现状工具实际调用的服务方法），并写明任务 handler 接线方向：`JobHandler` 定义在 `iw-jobs`、各 crate 实现、`iw-core` 装配注入，`iw-memory` 不依赖 `iw-jobs`。② 新增 §2.3「已知行为差异」：CLI 任务消化时机、ASR `asr_no_text` 改判、媒体输入上限放宽（音频/视频单列 200 MiB，§9 第 11 条与 M3 同步）。③ §7.1 登记新增 `locks` 表（随 M2 以 `user_version = 2` 落地）。④ M5 增加「流式竖切」（`agent ask` 经 Tauri Channel 到 React，取消随 Channel 传播，不等 M7）。⑤ M7 认领 whisper 模型获取（§15.2 三条策略）与 React 全页面改接生成类型，估工 2.0→2.5 周，合计 19.5→20.0 人周；§13 补两人并行的接口冻结前提。⑥ 事实回改：应用服务公开方法 57→61（§3.1/§3.2）、IPC 白名单 57→59（`_PUBLIC_OPERATIONS`，§2.1）、Tauri 命令归属 `lib.rs`→`bridge.rs`、dto.rs 行数口径统一为 2,243 非空行（附录 A-S7）、§9 第 19 条权威出处指向 `ERROR_CODES.md`、M0 验收同步。⑦ 附录 A-S4 补「whisper-cli 只直接消费 16 kHz WAV」的转码待办（M3 必含）。⑧ §7.2 明确微秒整数 ↔ RFC3339 的转换点在 `iw-core` facade 出口；§9 第 10 条指定路径脱敏 helper 归 `iw-domain`；§4.1 `lock` 表正名 `locks` 并补写冲突重试口径。
- 2026-11-29：M8 T3 最终审计完成。全仓门禁复跑全绿（workspace 1491 passed 同口径 / desktop 11 / 前端 94）；安装路径 CLI+GUI 冒烟、中文+空格路径安装、C 盘非管理员卸载/重装/数据保留闭环通过；工作区目录卸载失败定位为本机沙箱/ACL 环境坑；MSI 实装需管理员未验证。§16.7 逐项定级与遗留缺口（whisper-cli/签名/干净 Win11）见 round17 §3 T3；M8 不标记交付。
- 2026-11-28：M1 交付 `crates/iw-storage` 全量（schema v1 = 28 表 + 2 FTS、`Db` 写事务与读快照、items/sources/assets/documents/chunks/revisions 仓储与乐观并发、trigram MATCH + 按词转义的 LIKE 分流、索引代际与 `Chunker` trait、f32 点积向量索引与 `Embedder` trait、内容寻址对象库、数据目录解析与 ACL 门禁、DPAPI/SDDL/`secrets.json`）与 `iw-domain` 的 `models`/`retrieval` 值对象；`cargo test --workspace` **286 passed**。新增 §8「M1 执行口径与偏差记录」，并修正 §7.1（jobs 无 payload JSON 列）。
- 2026-11-28：M0.5 七项验证全部给出结论（S1/S2/S5/S7 通过；S3 DOCX/XLSX 通过、PPTX 换 `zip`+`quick-xml`；S4 契约层通过、真实转写因缺 `whisper-cli.exe` 与模型未验证；S6 采用 `trigram`+`<3 字 LIKE` 混合并连带修正 §6 与 M1 口径）。每项附「移植要求」小节，把对 M1/M3/M4/M7 的硬约束写清楚。M0 落地 `crates/iw-domain`、`crates/iw-testkit`、`scripts/check.ps1|.cmd`，`cargo test --workspace` 113 项通过。`spikes/` 暂留作 M1–M7 的参考实现，M8 收尾时整目录删除。

- 2026-11-28：补充 §15.2：whisper.cpp 模型来源（HuggingFace `ggerganov/whisper.cpp`，MIT）、档位体积与 SHA1 校验、三条获取策略（用户指定 / 应用内下载 / 离线导入）；仍为文档，未实施。
- 2026-11-28：确认 Q3=B（可编译跨平台核心），§4.3 与 §15 同步；确认 Q1（删守护进程）、Q2（接受多进程并发写）、Q4（`whisper-cli` sidecar）、Q5（Tauri 安装包）；新增 §4.3 跨平台三方案对比、§15 决策记录与 §16 发布打包。
- 2026-11-28：初稿。基于 2026-11-28 的代码基线（Python 41,191 行 / Rust 4,441 行 / 866 个测试函数）制定全量 Rust 替换方案；未开工。

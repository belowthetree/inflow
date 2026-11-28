# Rust 用例核心（M1.5 行走骨架）

> 对应方案：[`../rust-core-rewrite-plan.md`](../rust-core-rewrite-plan.md) §8 M1.5、§9 不变量、附录 A-S7
> 覆盖代码：`crates/iw-core/`、`desktop/src/bridge/generated/`
> 状态：**M1.5 已交付（2026-11-28）**。文本收入、聚合列表/搜索与条目详情已通过真实 WebView 重启验收；其他里程碑能力尚未移植。

## 职责与边界

`iw-core` 是 Rust 业务用例的唯一 facade：组合数据目录、数据库、仓储与索引，向 Tauri/CLI/MCP 提供应用能力并定义 wire DTO。UI 不获得 `Db`、Repository 或连接，不得绕过 facade 写库。

- 当前公开用例：`open`、`data_dir`、`capture_text`、`list`、`search`、`get_item`。
- `iw-core` re-export `ErrorCode`/`IwError`/`Result`，调用方无需直接依赖 `iw-domain`；错误保持 `{"code","message","details"}` 与稳定领域码。
- 暂驻本 crate 的结构分块与文本分类在 M3 移入 `iw-parsing`，算法版本仍为 `1`。
- 本文件不覆盖 `iw-storage` 的持久化原语（见 [`rust-storage.md`](rust-storage.md)），也不提前声明 M2–M7 的任务、解析、RAG、Agent、记忆和接口能力。

## 关键文件

| 路径 | 作用 |
| --- | --- |
| `crates/iw-core/src/core.rs` | `IwCore`：启动、文本收入、聚合读取、DTO 映射 |
| `crates/iw-core/src/text.rs` | 结构化 chunker v1 与本地文本分类 |
| `crates/iw-core/src/dto.rs` | 本轮桌面 DTO 的唯一 Rust 定义 |
| `crates/iw-core/src/export.rs`、`src/bin/export.rs` | 确定性 ts-rs 导出、barrel 与 checked-in 产物比对 |
| `crates/iw-core/tests/core.rs` | 收入、回滚、重启、检索、映射与线程共享集成测试 |
| `crates/iw-core/tests/text.rs` | 分块与分类回归测试 |
| `desktop/src/bridge/generated/` | ts-rs 生成的 TypeScript 类型，禁止手改 |

## 当前实现

### 启动与文本收入

- 启动固定执行 `resolve_data_dir` → `prepare_data_dir`（含 ACL fail-closed 门禁）→ `Db::open` → `index::ensure_current`。`data_dir()` 只返回已解析根目录，不暴露写能力。
- `capture_text` 接收 `CaptureTextInput { text, title?, security_level? }`，固定 `note + local_only`。正文精确保留，缺省标题来自 `derive_title(text, "Untitled note")`；空文本/超 1,000,000 字符为 `validation_error`，`secret` 为 `secret_not_supported`，`normal/private` 可用。
- 分类为本地确定性 `category=笔记`、`format=text` 与现有关键词标签；source 为 `inline:<item_id>`，document 为 `core.text/1`、revision 1 与正文 SHA-256，首 revision 记录 `capture_text` patch，actor=user，`job_id=null`。
- item、source、document/`documents_fts`、活动代际 chunks/`chunks_fts`、revision 在**同一个 `Db::write`** 内提交。存储层 `index_document_in_transaction` 负责事务内索引，不开第二事务；任一步失败整体回滚。

### 聚合读取与搜索

- `list(limit, offset)` 接受 1–200，按 `created_at DESC, id DESC` 返回批量聚合详情；`get_item` 对非法 UUID 返回 `validation_error(field=item_id)`，不存在或软删除返回 `Ok(None)`。
- `search(query, limit)` 接受 1–100，先安全分词，读取 `min(limit*4,400)` 个活动代际 chunk 候选，按排名对 item 去重后截到 limit。这样同一 item 的多个命中不会挤占整页；<3 字查询继续走 LIKE，secret/deleted/旧 revision 不可见。
- list/search 都通过 `item_details` 的批量关联查询读取来源、资产、文档和修订，无逐条 N+1；正文取最新 revision，无文档时为空串。
- `LibraryItem` 映射保持桌面语义：文本来源“手动输入”与 `inline:<id>`，文件/URL 来源标签，缺省 `save_mode=inline`，时间为 RFC3339 UTC。

### DTO 与 ts-rs

- `CaptureTextInput`、`ItemSource`、`LibraryItem`、`CaptureTextResult`、`SearchItemsResult` 及领域字符串枚举由 ts-rs 生成 TypeScript。`DateTime<Utc>` 输出 string，计数使用 number，不生成 JSON 无法传输的 bigint。
- category/format/location 在 None 时省略并生成 optional 属性，兼容既有 React/Mock；`SearchItemsResult.total` 是本页条数。
- `iw-domain` 的 `ts-rs` feature 默认关闭，只有 `iw-core` 启用；domain 仍零 I/O。
- 默认导出命令：`cargo run -p iw-core --bin export`，输出 `desktop/src/bridge/generated/`。也可附加一个显式输出目录，供受限 Windows 环境先写 `target/` 再由外层 shell 发布。
- 导出保留目标目录、只清理 `.ts` 文件；测试在两个临时目录真实生成，检查确定性、关键形状、无 `any`、无陈旧/多余产物，并逐字比对 checked-in 文件。

## 不变量与安全约束

1. 所有业务写入经 `IwCore`，UI 不可接触 Db/Repository；不得为未移植能力返回 Mock 成功。
2. 数据目录 ACL 未强化成功前不得打开数据库写入。
3. 文本收入五类记录与活动代际索引同事务；失败不得留下部分 item、FTS、chunk 或 revision。
4. 搜索只读 active generation，secret、软删除与旧 revision 不可见；item 去重必须发生在候选读取之后、页面截断之前。
5. 错误直接保留稳定领域码与结构化 details，不映射成旧 IPC 六类错误，不吞错或泄露绝对路径/秘密。
6. Rust DTO 是生成 TS 的唯一来源；Optional/整数/时间形状必须经导出测试，不允许手写映射漂移。

## 已知限制

- M2–M7 尚未交付：文件收入、任务、其他解析、RAG、Agent、记忆、模型/存储/解析设置、CLI/MCP 均未移植；桌面对应 21 个 command 暂时返回 `unsupported_operation`。
- chunker 与文本分类暂驻 `iw-core`，M3 需移到 `iw-parsing`；纯标题文本与旧算法一样没有 body chunk。
- 候选窗上限 400 与旧实现一致，极端情况下单页仍可能填不满；不会牺牲排名或有界读取来强行补满。
- ACL 无法强化的 `runtime_acl_error` 分支本机未复现；已验证数据目录准备失败时不创建数据库。
- `list` 复用 `item_details` 会多一次按 id 的 item 查询，但关联读取仍为固定条数 SQL；搜索当前重复一次分词，仅影响少量计算。
- 真实 WebView 只覆盖文本竖切；setup 打开失败和 blocking worker join 失败未在 GUI 中触发。

## 测试

| 范围 | 位置 | 数量与覆盖 |
| --- | --- | --- |
| facade 集成 | `crates/iw-core/tests/core.rs` | 12：字段/来源/文档/revision/chunk、回滚、重启、CJK/英文、候选窗去重、limit、软删除、映射、线程共享 |
| 分块与分类 | `crates/iw-core/tests/text.rs` | 13：标题、长段落、Unicode span、chunk cap、不丢正文、关键词与扫描上限 |
| 导出 | `crates/iw-core/src/export.rs` | 1：确定性、当前产物、关键形状、无 `any`/陈旧文件 |
| 存储事务 | `crates/iw-storage/tests/index.rs` | 17：含事务内提交、调用方失败、故障 chunker、ready/幂等/委托一致性 |
| 全仓门禁 | `scripts/check.cmd` | rustfmt 与 clippy 通过，workspace **316 passed / 0 failed**（domain 138、storage 144、core 26、testkit 8） |

真实 WebView 验证使用独立 `target/` 数据目录：文本收入→列表可见→详情正文→搜索命中→关闭重开→列表与搜索仍命中，全部通过；未生成 Python `runtime/core.json`。截图与 UI Automation 脚本保存在 `target/m15-*` 测试产物中。

## 变更记录

- 2026-11-28：M1.5 交付 `IwCore` 文本收入/列表/搜索/详情、单事务活动代际索引、结构分块与分类、ts-rs DTO/export；桌面完成真实重启竖切。涉及 `crates/iw-core/`、`crates/iw-storage/src/index.rs`、`desktop/src/bridge/generated/`；验证：`scripts\check.cmd` → workspace **316 passed / 0 failed**，隔离 WebView GUI 流程通过。

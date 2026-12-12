---
name: feature-dev
description: >-
  Guides end-to-end feature implementation and bug fixes across inflow's Rust
  workspace (`crates/inflow-*`), SQLite schema migrations, pipeline stages, Tauri
  commands, CLI/MCP tools, and desktop bridge/tests. Use when adding features,
  fixing bugs, adding pipeline options, evolving database schema, or wiring
  cross-layer DTOs and commands.
---

# 信息流功能开发指引（feature-dev）

适用于在本仓库新增业务能力、修复缺陷、扩展数据库字段/迁移、新增流水线选项、或打通核心到桌面/CLI/MCP 端到端链路的任务。界面视觉规范见 `ui-dev`，架构边界决策见 `arch-dev`。

## 1. 标准开发闭环

**读模块文档 → 定稿跨层契约 → 分层实现 → 重生成绑定/夹具 → 跑局部与全量验证 → 更新模块文档**。

开工前按改动范围阅读 [`docs/README.md`](../../../docs/README.md) 及对应模块文档（模块文档与代码冲突时，以代码和测试为准并当场修文档）：

| 模块 | 文档 | 覆盖范围 |
| --- | --- | --- |
| 工作区与门禁 | [`docs/modules/rust-workspace.md`](../../../docs/modules/rust-workspace.md) | `Cargo.toml`、`run.bat`、`scripts/check.*`、`crates/inflow-domain/`、`crates/inflow-testkit/` |
| 存储与领域 | [`docs/modules/rust-storage.md`](../../../docs/modules/rust-storage.md) | `crates/inflow-storage/`、`crates/inflow-domain/src/{models,retrieval}.rs` |
| 用例核心 | [`docs/modules/rust-core.md`](../../../docs/modules/rust-core.md) | `crates/inflow-core/`、`desktop/src/bridge/generated/` |
| 后台任务 | [`docs/modules/rust-jobs.md`](../../../docs/modules/rust-jobs.md) | `crates/inflow-jobs/` |
| 流水线、关联与叙事 | [`docs/modules/rust-pipeline.md`](../../../docs/modules/rust-pipeline.md) | `crates/inflow-pipeline/` |
| 解析与分类 | [`docs/modules/rust-parsing.md`](../../../docs/modules/rust-parsing.md) | `crates/inflow-parsing/` |
| RAG 与模型接入 | [`docs/modules/rust-rag.md`](../../../docs/modules/rust-rag.md) | `crates/inflow-rag/` |
| Agent 编排 | [`docs/modules/rust-agent.md`](../../../docs/modules/rust-agent.md) | `crates/inflow-agent/` |
| 持久记忆 | [`docs/modules/rust-memory.md`](../../../docs/modules/rust-memory.md) | `crates/inflow-memory/` |
| CLI 与 MCP | [`docs/modules/rust-cli.md`](../../../docs/modules/rust-cli.md) | `crates/inflow-cli/` |
| 桌面桥接（Rust） | [`docs/modules/desktop-tauri.md`](../../../docs/modules/desktop-tauri.md) | `desktop/src-tauri/src/` |
| 桌面界面 | [`docs/modules/desktop-ui.md`](../../../docs/modules/desktop-ui.md) | `desktop/src/` |

## 2. 跨层功能标准接线清单

1. **领域规则（`crates/inflow-domain/`）**：
   - 新增数值上限集中放到 `limits.rs`；稳定错误码只增不改放到 `error.rs`（同步 `ErrorCode::ALL`）；新增任务类型登记到 `enums.rs` 的 `JOB_TYPE_SPECS` 单点路由表。
   - 字符长度一律按 Unicode 标量 `chars().count()` 校验，禁止按字节数代替字数。
2. **存储与迁移（`crates/inflow-storage/`）**：
   - 唯一 DDL 在 `schema.rs`，`SCHEMA_VERSION` 升级并在 `db.rs` 提供幂等迁移分支。
   - **SQLite 重建带外键表的关键规则**（如 `narratives` 被 `narrative_items` 引用）：
     - `PRAGMA foreign_keys` 在事务内是 no-op：必须在 `BEGIN IMMEDIATE` **之前** 执行 `PRAGMA foreign_keys = OFF;`，并在迁移函数返回后无论成败都恢复 `PRAGMA foreign_keys = ON;`；
     - 用 `CREATE TABLE foo_vN → INSERT SELECT → DROP TABLE foo → ALTER TABLE foo_vN RENAME TO foo` 并在事务内做 `PRAGMA foreign_key_check(...)`；绝不把被引用的旧表 `RENAME` 成 `_old`（否则 SQLite 会改写子表外键指向 `_old`）。
   - 在 `crates/inflow-storage/tests/schema.rs` 补全版本升级、数据保留、约束边界与级联删除测试。
3. **子系统与用例核心（`crates/inflow-core/` 与对应 `crates/inflow-*`）**：
   - 所有写入经 `Db::write`，业务用例经 `IwCore` facade 暴露；修改操作使用 `expected_revision` / 快照哈希 / attempt 守卫防止并发覆盖。
   - 流水线新增选项在 `crates/inflow-pipeline/src/registry.rs` 声明，同时保证旧版持久化 `pipeline_settings` 缺省新选项时自动回填默认值、越界选项值 fail-closed。
   - 跨端 DTO 唯一定义在 `crates/inflow-core/src/dto.rs`（派生 `TS`），不输出 JS 无法 JSON 传输的 `bigint`。
4. **桌面桥接与契约同步**：
   - `desktop/src-tauri/src/commands/<域>.rs`（阻塞 I/O 走 `run_core_blocking`）→ `lib.rs` 注册 → `tests/no_legacy_core.rs` 契约清单；
   - `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge}.ts` + `desktop/src/test/bridgeStub.ts`；
   - 同步更新 [`docs/desktop-contract.md`](../../../docs/desktop-contract.md) §3（`commandContract.test.ts` 强制校验三集合完全相等）。
5. **CLI 与 MCP（`crates/inflow-cli/`）**：
   - 新能力按需暴露到 `cli/` 与 `mcp/`，保留 `--json` 稳定信封、退出码与显式权限开关（读/写/Ask/LLM/Memory），MCP `stdout` 仅输出协议消息。
6. **重生成产物（严禁手改生成文件）**：
   - TS DTO 绑定：`cargo run -p inflow-core --bin export`
   - 流水线与 Whisper 夹具：`cargo run -p inflow-core --bin export -- --fixtures desktop/src/test/fixtures`
   - 若受限环境直接写入 `desktop/src/test/fixtures` 报 `PermissionDenied`，可先导出到 `target/` 临时目录，再同步写入并执行 `cargo test -p inflow-core --lib export --locked` 校验逐字节一致（用完清理临时目录）。

## 3. 功能安全与测试红线

- **原子性与零数据丢失**：收入/修订/文档/索引/入队必须在同一 `Db::write` 中提交；解析/重分析失败时不得破坏已有原文。
- **隐私与云策略**：`security_level = private` 恒为 `local_only`（任何写入口拒绝 `private + cloud_allowed`）；`secrets` 表密钥永不出本机、不进入索引/向量/提示词/日志；外部诊断统一用 `inflow_domain::redact_sensitive` 脱敏。
- **测试规范**：
  - 测试一律使用 `inflow_testkit::TempDataDir`，严禁读写真实 `%USERPROFILE%\.infoworld`。
  - 覆盖正常路径、数据库重开持久化、非法输入/越权拒绝、以及降级路径（无模型/云拒绝/并发冲突）。
  - 严禁使用 `#[ignore]`、删除/放宽原有断言或恒真断言掩盖失败；环境缺失导致无法跑通的用例必须如实列为「未验证」。

## 4. 验证门禁与收尾

```powershell
# 1. Rust workspace（fmt + clippy -D warnings + test）
cmd /c scripts\check.cmd                  # 全仓；或 -Package <crate> 局部先跑

# 2. 桌面 Rust（独立 Cargo.lock，从根用 --manifest-path 或进入目录执行）
cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked

# 3. 桌面前端
npm --prefix desktop test
npm --prefix desktop run typecheck
```

收工检查清单：
1. 更新受影响模块的 `docs/modules/<模块>.md`（「当前实现 / 不变量与安全约束 / 已知限制 / 测试」，并在「变更记录」顶部追加 `- YYYY-MM-DD：<做了什么>；涉及 ...；验证：...`）。
2. 若改动跨端 command/DTO/迁移/能力，同步 [`docs/desktop-contract.md`](../../../docs/desktop-contract.md)、[`README.md`](../../../README.md) 与 [`docs/README.md`](../../../docs/README.md)。
3. 未经用户明确要求，不执行 `git commit`、`git push` 或其他 Git 变更。

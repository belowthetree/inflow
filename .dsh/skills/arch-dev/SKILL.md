---
name: arch-dev
description: >-
  Guides architecture design, crate and module boundary refactoring, dependency
  management, SQLite transaction and generation models, security/privacy
  boundaries, and build/cross-platform constraints in inflow. Use when
  designing new subsystems, adding crates, changing module boundaries, altering
  concurrency/storage/security architecture, or reviewing structural changes.
---

# 信息流架构开发指引（arch-dev）

适用于架构方案设计、跨 crate 重构、新增子系统或 workspace 成员、修改事务/并发/存储/安全模型与构建流水线决策。

## 1. 总体形态与 Crate 依赖 DAG

信息流采用**全 Rust 进程内核心 + 多入口复用**架构：桌面（Tauri 2 + React）、CLI 与 MCP 共用同一进程内 `IwCore` 单例（`Arc<IwCore>`）。**严禁**恢复 Python 运行时、独立核心 sidecar、命名管道、或任何绕过 `IwCore` 的第二数据库写入者。

固定单向依赖拓扑（严禁成环或反向依赖）：

```text
inflow-testkit  (测试夹具；禁止依赖 inflow-domain)
inflow-domain   (零 I/O、零平台依赖；ts-rs feature 默认关闭仅 inflow-core 启用)
   │
   ▼
inflow-storage  (SQLite WAL/连接/迁移/表仓储/FTS/向量/对象库/平台 ACL·DPAPI)
   │
   ▼
领域子系统层（互不通过 inflow-core 耦合，严禁反依赖 inflow-core）：
  inflow-jobs / inflow-parsing / inflow-rag / inflow-memory / inflow-pipeline / inflow-agent
  (inflow-agent 通过 InfoPort / MemoryReadPort / MemoryWritePort / PresentationPort 依赖反转)
   │
   ▼
inflow-core     (唯一用例装配、facade、wire DTO 定义与 ts-rs 导出边界)
   │
   ├──▶ inflow-cli              (CLI + MCP stdio 二进制)
   └──▶ desktop/src-tauri   (独立 Cargo.lock，薄命令层 + spawn_blocking + 原生壳)
           │
           ▼
        desktop/src         (纯 React + TS，仅经 DesktopBridge 与受控 inflow-asset:// 通信)
```

## 2. 六大单一事实来源（Single Source of Truth）

重构或新增设计时，禁止在多个 crate/前端手写重复常量、路由表或类型定义：

| 事实域 | 唯一来源 | 派生/消费方 |
| --- | --- | --- |
| 数值上限 | `crates/inflow-domain/src/limits.rs` | 全 Rust crate |
| 稳定错误码 | `inflow_domain::ErrorCode::ALL`（只增不改） | 存储/核心/CLI/MCP/桌面错误映射 |
| 任务类型与优先级路由 | `inflow_domain::enums::JOB_TYPE_SPECS` | `inflow-jobs` / `inflow-core` worker / `jobs.type CHECK` |
| 跨端 Wire DTO | `crates/inflow-core/src/dto.rs`（`ts-rs`） | `desktop/src/bridge/generated/` + `types.ts` |
| 桌面 Command 契约 | `desktop/src-tauri/src/lib.rs` ↔ `TauriDesktopBridge.ts` ↔ `docs/desktop-contract.md` §3 | `commandContract.test.ts` 强制校验三方一致 |
| 流水线工序定义 | `inflow_pipeline::registry::PipelineRegistry::builtin()` | `desktop/src/test/fixtures/pipeline-definitions.json` + Mock/设置 UI |

## 3. 事务、并发与可恢复性模型

1. **单写连接 + 短命只读连接**：
   - `Db::write` 持 writer mutex 并开启 `BEGIN IMMEDIATE`；`Db::read` / `Db::snapshot` 每次打开只读连接（`PRAGMA query_only = ON`），避免写事务内嵌套读死锁。
2. **模型与外部进程严禁在事务内执行**：
   - 所有 LLM 请求、Embedding 调用、OCR/ASR/ffmpeg/文件扫描都必须落在 `Db::write` 之外；
   - 写回前在短事务内做 **CAS 守卫**（如 `expected_revision`、`classification` 基线对比、叙事 `snapshot_hash`、或任务 `running + attempts` 复核），失配返回 `revision_conflict` / `superseded` / 终止提交。
3. **代际切换与不可变读取**：
   - FTS 分块（`index_generations`）与向量（`embedding_generations`）遵循 `building → ready` 原子切换，检索只读最新 `ready` 代际，重建失败不破坏旧代际可用性。
4. **事件驱动队列与监控**：
   - 后台队列使用幂等键、租约/心跳、进程 fencing 锁与 `WorkerWakeup` 事件唤醒；禁止引入高频空闲轮询定时器。
   - 外部文件/文件夹监控对磁盘删除/移动只转换状态为 `missing`，绝不自动删除库内条目与历史快照。

## 4. 安全与隐私架构边界

- **Fail-Closed 存储启动**：数据目录 ACL 强化（仅当前用户 + SYSTEM）未成功前不得打开数据库。
- **双轨密钥隔离**：
  - 模型提供商 API Key 存放在独立 `secrets.json`（Windows DPAPI + ACL，对应用层只写不读状态投影）；
  - 密码保险箱条目密钥存放在 `secrets` 表（AES-256-GCM，AAD 绑定 `item_id`，`reveal_secret` 为唯一本地解密出口，绝不进入文档/分块/向量/搜索/日志/模型上下文）。
- **云端数据边界**：
  - `security_level = private` 恒为 `local_only`，任何写路径与迁移不得放宽；
  - 远端模型（分类、叙事、文件夹解读、远端向量）必须同时满足**工序开关 `allow_cloud` + 目标及所有参与成员的 `cloud_policy == cloud_allowed`**；密码条目仅透传结构化 `has_secret: true`，绝不读出密文或明文。
- **LLM 不可信隔离**：
  - 提示词正文与外部元数据装入 `untrusted_data` 信封；流水线结构化输出仅接受受控提交工具（`submit_classification` / `submit_narratives` / `submit_folder_analysis`），模型无写库、任务或设置权限；
  - 错误与日志严禁回显正文、API Key、绝对路径或原始模型/provider 异常，统一经 `redact_sensitive` 脱敏。
- **桌面沙箱边界**：`inflow-asset://` 严格校验 UUID、未软删、归属与 MIME 白名单（拒绝 SVG/HTML/JS）；Agent Track B 沙箱 `iframe` 禁止 `allow-same-origin` 与联网。

## 5. 工作区依赖、构建与跨平台约束

- **依赖集中管理**：第三方 crate 版本统一声明在根 [`Cargo.toml`](../../../Cargo.toml) 的 `[workspace.dependencies]`，子 crate 一律 `.workspace = true`；优先选择纯 Safe Rust 依赖。引入含 C/FFI 的包时必须核查 MSVC `cl -Z7` 调试记录兼容性（参考 `libsqlite3-sys`/`ring` 的 `[profile.dev.package.*] debug = false`）。
- **Release 隔离**：禁止启用 `panic = "abort"`（文档解析链路依赖 `catch_unwind` 隔离畸形输入）。
- **平台特性隔离**：`windows` crate 特性只在具体使用点的 `#[cfg(windows)]` 作用域启用，保持非 Windows 平台可编译与优雅回退；含中文的 `.ps1` 脚本必须以 **UTF-8 with BOM** 保存。
- **新增 Crate 或模块**：新增 `crates/<name>` 依赖根 `crates/*` glob 自动发现；同步按七节模板（职责与边界、关键文件、当前实现、不变量与安全约束、已知限制、测试、变更记录）新建 [`docs/modules/<slug>.md`](../../../docs/README.md)，并更新 `docs/README.md` 与 `feature-dev` 的模块索引。

## 6. 架构评审与验收

1. **契约先于实现**：涉及跨 crate 接口、schema 迁移、DTO 或 Tauri command 的改动，必须先定稿公共契约与文件边界再开始编码。
2. **全量验证**：架构改动收工必须运行并报告真实结果：
   - `cmd /c scripts\check.cmd`（全 workspace `rustfmt --check` + `clippy -D warnings` + `cargo test`）
   - `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked`
   - `npm --prefix desktop test`、`npm --prefix desktop run typecheck`
   - 若修改了 DTO 或内建流水线定义，额外验证 `cargo test -p inflow-core --lib export --locked` 与 `commandContract.test.ts`。
3. **文档同步**：更新受影响模块的 `docs/modules/*.md`（尤其是「职责与边界」「不变量与安全约束」「变更记录」），跨端契约变更同步 [`docs/desktop-contract.md`](../../../docs/desktop-contract.md)。

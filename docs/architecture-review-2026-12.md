# InfoWorld 架构审查（2026-12）：模块耦合与单文件职责

> 审查日期：2026-12-01　代码基线：HEAD `26d5b88`（审查期间未改业务代码；工作区是否干净未验证，`git status` 在沙箱内被管道限制拦下）
> 范围：`crates/iw-*`、`desktop/src-tauri`、`desktop/src`
> 相关文档：[`README.md`](README.md)（文档索引）、[`desktop-contract.md`](desktop-contract.md)、[`modules/rust-workspace.md`](modules/rust-workspace.md)
> 性质：**只读静态审查**，未修改任何业务代码；本文是问题清单与优化方案，不是已完成的重构。

## 0. 结论摘要

五条判断：

1. **依赖方向是对的，边界的执行机制缺位。** 11 个 crate 构成无环 DAG，`iw-domain` 零 I/O、`iw-storage` 不向上依赖，这些都是明确设计且被遵守。但"UI/CLI/MCP 只经 `iw-core` facade""DTO 唯一来源""schema 集中"这类边界只写在文档里，没有编译期或测试期约束：`iw-cli` 仍直连 `iw-jobs`（`cli.rs:29`），`iw-core` 自开第二套 wire 形状，30+ 张表的 SQL 散落在 4 个 crate。
2. **最该先解决的不是行数，而是双轨契约。** `iw-core` 有 29 个公开函数/方法直接返回 `serde_json::Value`（全 crate 共 68 处 `Result<Value>` 签名），同时 `dto.rs` 又为同一批数据定义强类型 DTO；桌面用 `decode_wire`（12 处）把 JSON 反序列化回类型。字段改名不会编译失败，只会在第一次桌面调用时变成 `internal_error`。已经出现真实漂移：`dto.rs` 注释写 `local_only` 默认，`core.rs` 实际默认 `cloud_allowed`。
3. **巨型文件集中在两类位置，可零行为变化拆分。** 5 个文件的生产部分超过 2000 行（`demands.rs` 3093、`cli.rs` 2590、`rag/settings.rs` 2374、`entries.rs` 2149、`narrative.rs` 2063），共同模式是"DTO + SQL/状态机 + 服务 + 序列化"叠在一起。`mcp.rs`（1239 行）与 `agent.rs`（723 行）另有大量内联测试。按"契约 / 存储 / 状态机 / 服务 / 呈现"分层拆文件，对外 API 可以完全不变。
4. **扩展成本被低估。** 新增一种 JobType 要改 5 个 crate、6 个文件、约 10 处；新增一个 MCP 工具要改 8 类位置、10 处硬编码计数；新增一个桌面 command 要同步 7 个位置。真正危险的是漏改的几类：漏登记 `WORKER_JOB_TYPES` → 任务永久 `unsupported_operation`；漏 MCP policy 门禁 → 新工具默认放行；漏 DTO 导出 → 不编译失败，只在运行时 `internal_error`。
5. **前端的主要问题不是缺状态库，而是组件承担了数据控制器。** 6 个 hook + 4 个组件共 10 份异步状态机、59 处 `requestRef`、42 处 `describeError`；`ModelProvidersPanel` 一个组件 17 个 `useState`，`SettingsDialog` 25 个 prop 纯转发。拆 hook/子组件即可，不需要 Redux/Zustand。

| 级别 | 条目 | 主题 |
| --- | --- | --- |
| P0 | A1–A5 | 双轨契约、MCP 描述漂移、Mock 与核心相反、权限门禁缺口、设置持久化分叉 |
| P1 | A6–A12 | 闭集注册、巨型文件、core 职责漂移、桥接拆分、导出面、未用依赖、扩展门禁 |
| P2 | A13–A15 | 前端组件、CLI 呈现层、文档漂移 |

## 1. 审查口径

- 方法：逐 crate 读取 `Cargo.toml` 得到依赖图；`Select-String` 统计引用与行号；逐文件用 `(Get-Content $f).Count` 取精确行数（`Measure-Object -Line` 会少算空行，审查早期的基线数字因此偏小，本文全部用精确值）。
- "内联测试行"指文件内首个 `#[cfg(test)]` 之后的全部行。
- 未运行 `cargo build/test`、`npm test`、`typecheck`：本轮只读，测试数字引用文档记录，不作为已验证结论。
- 五份模块审查（iw-cli、iw-core、memory/pipeline、storage/rag/agent/parsing、desktop）由子代理并行完成，主代理对每条 P0/P1 结论至少抽查一处 `file:line`；抽查中发现并纠正了两处误判：**`iw-core` 生产代码没有裸 SQL**（`Connection` 计数来自 `db.read(|connection| …)` 回调），**返回 `Result<Value>` 的公开方法是 29 个而非 46 个**。

### 1.1 依赖图

```text
iw-domain (零 I/O)
  └─ iw-storage
       ├─ iw-jobs ───────────┐
       ├─ iw-rag ────────────┤
       ├─ iw-memory ─────────┤
       ├─ iw-parsing ────────┤
       ├─ iw-pipeline ───────┤  (→ iw-rag: 仅 ChatProvider，12 处引用)
       └─ iw-agent ──────────┘  (→ iw-storage: 仅时间戳 + Db，2 个模块)
                 ↓
             iw-core（依赖全部 8 个 crate）
                 ↓
   iw-cli（另直连 iw-domain / iw-jobs）   desktop/src-tauri（只依赖 iw-core）
```

评价：DAG 无环、方向正确；`iw-pipeline` 对 `iw-rag` 的依赖面只有 `ChatProvider`（`classification.rs:41`、`contracts.rs:10`、`handler.rs:20`、`narrative.rs:104`、`runner.rs:51`），比 crate 级箭头看起来窄。

### 1.2 规模盘点

| 文件 | 总行 | 内联测试 | 实际承担的职责 |
| --- | ---: | ---: | --- |
| `crates/iw-memory/src/demands.rs` | 3093 | 76 | 常量/DTO、3 条 SQL、`DemandProjector` impl 1145 行、状态机、条目修订、审计、事件扫描、行解码 |
| `crates/iw-cli/src/mcp.rs` | 3143 | 1239 | policy、14 个输入 DTO、16 个工具方法 + `try_*`、JSON 形状、输出预算 |
| `crates/iw-cli/src/cli.rs` | 2590 | 0 | clap 命令树、dispatch、35 个 handler、人读/JSON 双呈现 |
| `crates/iw-rag/src/settings.rs` | 2374 | 0 | 四层设置类型、provider 目录、密钥来源、merge/validate、持久化、v1→v2 迁移 |
| `crates/iw-memory/src/entries.rs` | 2149 | 0 | `EntryService` impl 1216 行、权限 epoch、游标、审计、跨表遗忘 |
| `crates/iw-pipeline/src/narrative.rs` | 2063 | 0 | 22 个常量、`execute` 345 行、plan、快照哈希、prompt、解析、reconcile |
| `crates/iw-core/src/agent.rs` | 1921 | 723 | `CoreInfoPort`、`AgentRuntime`、facade、wire 转换、metadata patch、`update_item` 用例 |
| `crates/iw-rag/src/chat.rs` | 1933 | <200 | 两个 provider、SSE/NDJSON、模型发现、probe、消息编码、tool_calls |
| `crates/iw-core/src/core.rs` | 1850 | 0 | `IwCore` 单 impl 837 行：收入、检索、软删、worker 装配 |
| `crates/iw-core/src/models.rs` | 1812 | 204 | Whisper 模型下载/导入管理器：HTTP、续传、SHA1、目录、设置写回 |
| `crates/iw-memory/src/completeness.rs` | 1706 | <200 | DTO、9 条跨 crate SQL、代际判定 |
| `crates/iw-storage/src/vectors.rs` | 1623 | 0 | 向量代际、余弦检索、索引状态 |
| `crates/iw-agent/src/registry.rs` | 1593 | 0 | 工具注册、`invoke` 258 行、参数校验、输出限流、outcome 契约 |
| `crates/iw-core/src/desktop.rs` | 500 | 0 | 12 处 `decode_wire`、手写 job 解析、settings patch 转换 |
| `desktop/src-tauri/src/bridge.rs` | 1075 | 484 | 39 个 command、限幅、页合成、Win32 文件选择、`run_core_blocking` |
| `desktop/src/bridge/MockDesktopBridge.ts` | 1255 | — | 39 方法 Mock、内置工序定义、Agent 假流、提供商校验、种子数据 |
| `desktop/src/components/ModelProvidersPanel.tsx` | 1222 | — | 17 个 state、草稿/校验/发现/测试/保存 |
| `desktop/src/components/TaskCenter.tsx` | 1024 | — | 约 300 行纯聚合函数、筛选、详情缓存、叙事加载、焦点管理 |
| `desktop/src/components/SettingsDialog.tsx` | 905 | — | 25 个 prop、四分区（storage/parsing 内联约 440 行） |

## 2. 应当保留的设计（避免过度设计）

这些不是问题，重构时不要顺手改掉：

1. **`iw-domain` 零 I/O**：`Cargo.toml` 只有 serde/serde_json/thiserror/chrono/uuid，没有 fs/env/reqwest/rusqlite。这是任意平台可测的基础。
2. **`schema.rs` 单点 DDL**（1008 行、34 张表 + 2 张 FTS 虚拟表）：拆到各 crate 会破坏 `PRAGMA user_version` 的单一真相。
3. **写路径全部经 `Db::write`**：`iw-core` 生产代码零裸 SQL，事务边界正确，这是对的，别为了"减少依赖"把仓储下沉。
4. **`iw-pipeline` 自持 `pipeline_*` / `narratives` / `item_relations` SQL**：领域内聚，上移反而增加参数搬运。
5. **`runner.rs` 的三处 attempt 守卫**（`runner.rs:820`、`narrative.rs:450`、`relation.rs:675`）：对应三个不同写事务，重复是必要的正确性冗余。
6. **`export.rs` 的 checked-in 逐字比对测试**：目前唯一能挡住手改 generated 的机制。
7. **`mcp_server.rs` 保持薄**：167 行注册 + 16 行逻辑，业务全在 `McpTools`，transport 层不应长出门禁或格式化。
8. **`tool_visible` + `call_tool` 双重拦截**：列表隐藏与按名调用拒绝都做，是纵深防御。
9. **不引入 Redux/Zustand、不引入新 crate 解决文件大小**：问题在文件内分层，不在缺少框架。
10. **三套 settings 的降级策略**（memory 静默降级、parsing 默认回退、pipeline fail-closed、rag 报错）各自被文档和测试锚定，统一会改变安全语义。

## 3. 问题清单

### P0（契约正确性，优先处理）

#### A1｜双轨契约：`Value` wire + typed DTO + `decode_wire`

**现象。** 同一批数据有三套形状：`iw-core` 公开方法的 `serde_json::Value`、`dto.rs` 的强类型 DTO、CLI/MCP 里对 JSON 键的字符串读取。桌面侧用 `decode_wire` 把前者反序列化成后者。

**证据（已抽查）。**
- `crates/iw-core/src/core.rs:952` `get_item_detail -> Result<Value>`；`admin.rs:142`、`rag.rs:179`、`memory.rs:172`、`agent.rs:596` 同类返回。
- `crates/iw-core/src/desktop.rs:331-337` `decode_wire`；调用点 12 处：`desktop.rs:111,128,137,146,155,167,176,196,209,219,229,323`。
- `crates/iw-core/src/dto.rs:33,52,83,168,178` 注释写默认 `local_only`，而 `core.rs:402,525,1171` 实际 `CloudPolicy::CloudAllowed`；`dto.rs:168` 称 URL 收入"不入队"，而 `core.rs:453` 同事务入队 pipeline。
- `crates/iw-core/src/pipeline.rs:75` 已是 typed 返回的正面样板；`crates/iw-core/src/pipeline.rs:203-390` 却有 15 个函数在做 DTO↔领域类型的镜像转换（约 190 行）。

**影响。** 字段改名可编译通过，首次桌面调用才以 `internal_error` 失败，且 `decode_wire` 丢弃 serde 原因，排障只能靠猜；CLI/MCP 通过 `text_field`/`Value::get` 读 snake_case 键（`cli.rs` 中 `text_field` 出现 136 次）没有类型保护；"`dto.rs` 是唯一来源"只对 ts-rs 类型成立，对返回形状不成立。注释与实现的相反描述已经在误导调用方。

**方案（分两步，先低风险）。**
1. **短期（S）：锁字段集的 golden 测试。** 对 `get_item_detail`、`agent_events`、`memory_find`、`list_jobs` 等 Value 方法断言键集合；`dto.rs` 注释按 `core.rs` 实现修正。
2. **中期（L）：内部 typed、边界序列化。** 在 `iw-core` 新增内部 `wire` 结构体（snake_case，`Serialize`），Value 方法改为 `serde_json::to_value(&wire)` 薄包装；桌面直接返回 typed 或 `From<wire> for DTO`，删除 `decode_wire`。`iw-agent::InfoPort` 的 Value 契约保持不动（它冻结在 iw-agent，typed 化会让 core DTO 反向依赖）。
3. 可选（M）：`export.rs` 的手工 59 个 `export_all` 改为宏/清单生成，并加"DTO 全覆盖"测试，避免新 DTO 漏导出。

**验收。** 新增 4 条 golden 测试；`decode_wire` 调用归零；`cargo test -p iw-core` 与 `cd desktop; npm test` 全绿；CLI/MCP 的 JSON 键形状不变（对比 golden 输出）。

**工作量。** S（第 1 步）+ L（第 2 步）。

#### A2｜MCP 工具描述已与实现相反，且无测试保护

**现象。** 16 个工具的 `description=` 是手写散文，与 DTO/schema 分离，已出现两处事实错误。

**证据（已抽查）。**
- `crates/iw-cli/src/mcp_server.rs:75` 声称搜索返回 `type`，实现只产出 `primary_type`（`crates/iw-cli/src/mcp.rs:1440`）。
- `crates/iw-cli/src/mcp_server.rs:111,120` 声称 `cloud_policy` 默认 `local_only`，核心实际 `cloud_allowed`（`crates/iw-core/src/core.rs:402,525,1171`）；`docs/modules/rust-cli.md:39` 已按 `cloud_allowed` 改过，工具描述没跟上。
- 审查未发现任何断言工具描述文本的测试。

**影响。** MCP 客户端看到的文档在骗人；同一事实有 4 处副本（函数 doc、`description=`、DTO doc、模块文档），改一处不够。

**方案。** 以 DTO 的 doc 为单一来源（`schemars` 会生成到 property description），`#[tool]` 只保留 name；加一条对 `visible_tools()` 输出的断言，锁定关键字段名与默认值。

**验收。** `visible_tools()` 断言覆盖 16 个工具名；描述中不再出现 `type`/`local_only` 错误值；`cargo test -p iw-cli` 全绿。

**工作量。** S。

#### A3｜Mock 桥接与核心规则相反，且已漂移

**现象。** 浏览器 Mock 手写维护一份"核心规则"，与真实核心出现相反默认值和过期文案。

**证据（已抽查）。**
- `desktop/src/bridge/MockDesktopBridge.ts:110-118`、`:171-178` 把 `allow_cloud` 默认写成 `false`；核心为 `true`（`crates/iw-pipeline/src/registry.rs:74-81`）。
- `desktop/src/bridge/types.ts:190-233` 的 whisper 模型说明与 `crates/iw-core/src/models.rs:164-204` 不一致。
- provider 校验规则有三份副本：`ModelProvidersPanel.tsx:138-159`、`MockDesktopBridge.ts:522-562`，以及核心侧"构建 provider 即校验"的 `crates/iw-core/src/rag.rs:396`。

**影响。** Mock 是文档声明的预览与测试基准，"测试全绿"不代表真实行为；设置页在 Mock 下默认值与核心相反。

**方案。** 把工序定义、whisper 目录、默认设置改为核心 `export` 流水线产出的 JSON fixture（与 generated 同一条门禁），Mock 只读 fixture；删除面板与 Mock 的规则副本，校验失败一律来自核心。

**验收。** Mock 与核心的默认值由同一份 fixture 断言；`npm test` 中 Mock 测试改为读 fixture；fixture 与核心常量一致性测试 1 条。

**工作量。** M。

#### A4｜`memory:write` 有授权无消费者，记忆工具门禁只认 `memory:read`

**现象。** `is_memory_tool` 把"名字以 `memory_` 开头"等价于"需要 `memory:read`"；`allows_memory_write` 在生产路径零调用。

**证据（已抽查）。**
- `crates/iw-cli/src/mcp.rs:140` `is_memory_tool`；`:230` `allows_memory_write`，调用点仅测试（`:1959,1999,2003,2007,2034,2063`）。
- `crates/iw-cli/src/mcp_server.rs:52-58` `tool_visible` 与 `:253` `call_tool` 拦截都只判 read scope。

**影响。** 将来加第一个记忆写工具时，只持有 `memory:read` 的客户端会被自动放行——这正是 `docs/modules/rust-cli.md:40` 承诺"`memory:write` 可授予但当前无写工具"要防的事。

**方案。** `is_memory_tool` 改为返回 `Option<MemoryScope>`（read/write），门禁按 scope 判；新增写工具时默认落到 `memory:write`。

**验收。** 新增 1 条拒绝测试（只有 read scope 调用一个假写工具 → denied）；现有 16 工具行为不变。

**工作量。** S。

#### A5｜设置持久化 7 份实现，降级策略与错误构造不一致

**现象。** 同一张 `app_metadata` 表，各 crate 各写一份读/写/解析，缺省策略与错误构造不同，`iw-storage::db` 已有 helper 却只有 `iw-core` 在用。

**证据（已抽查）。**
- 现有 helper：`crates/iw-storage/src/db.rs:69` `read_metadata`、`:89` `write_metadata`、`:109` `delete_metadata`。
- 私有实现：`iw-memory/src/settings.rs:585/604`、`entries.rs:1859/1882`、`events.rs:498/514`、`completeness.rs:1628`、`service.rs:915`；`iw-parsing/src/settings.rs:315-334`（同一次读用 COUNT+SELECT 两条 SQL）；`iw-pipeline/src/settings.rs:196/228`；`iw-rag/src/settings.rs:1500/1751`。
- 降级策略：memory 损坏 JSON 静默回默认（`iw-memory/src/settings.rs:597-600`）、parsing 不可用值回默认（`iw-parsing/src/settings.rs:307-315`）、pipeline fail-closed（`iw-pipeline/src/settings.rs:265-270`）、rag 报 `validation_error`。
- 错误构造：`iw-memory/src/entries.rs:1868`、`iw-memory/src/service.rs:923` 用 `IwError::storage(format!(...))` 拼接错误原文；同 crate 其他处用结构化 `storage_error(context, &err)`。
- 事务归属：`iw-pipeline/src/settings.rs:205` 自开 `db.write`，导致 `iw-core/cloud_migration.rs` 只能把一次性迁移退化成两步、靠幂等兜底。

**影响。** 改键名/加版本校验要动 4 个 crate；错误信息可能带 SQLite 原文，与 `db.rs` "错误里不出现路径"的约定不一致；pipeline 的自开事务限制了组合。

**方案（只收敛 SQL 与错误映射，不合并降级语义）。** 把各 crate 的 `SELECT/INSERT app_metadata` 换成 `iw_storage::db::{read_metadata,write_metadata}`；`iw-domain::error` 增加统一的 `storage_error(context, &rusqlite::Error)`；`events.rs:514` 的 `DO NOTHING` 保留（`write_metadata` 是 `DO UPDATE`，语义不同）；pipeline 的 `save_settings` 接受调用方事务的重载。

**验收。** `app_metadata` 私有 SQL 归零（`Select-String 'app_metadata'` 只剩 `db.rs` 与 `schema.rs`）；四种降级策略各有一条测试；`cargo test` 全绿。

**工作量。** M。

### P1（结构性耦合与扩展成本）

#### A6｜JobType 闭集：新增一种任务要改 5 个 crate、6 个文件、约 10 处

**证据。** `crates/iw-domain/src/enums.rs` 的 `JobType`；`crates/iw-core/src/core.rs:1049-1106` 的 `WorkerHandlers::build` 对每种类型手写匹配；`crates/iw-core/src/core.rs:159-160` 注释自认漏登记会 `unsupported_operation`；`crates/iw-storage/src/schema.rs:931-947` 的 `jobs.type` CHECK；`crates/iw-jobs/src/queue.rs:303-316` 的优先级/主题映射；产出方（parsing/rag/memory/pipeline）各自的 handler。

**影响。** 扩展一个任务类型需要跨 crate 协同，且漏登记没有编译期保护。

**方案。** `iw-domain` 建 `JobTypeSpec` 静态表（wire 名、subject 类别、优先级、handler 键）；各 crate 提供 `fn handler_factories() -> &[(&str, Factory)]`；`iw-core` 只把工厂表拼起来。schema CHECK 由表生成或保留代码校验。

**验收。** 新增一个空转 job 类型只需改 domain 表 + 产出 crate 两个文件；`cargo test -p iw-jobs -p iw-core` 全绿。

**工作量。** M。

#### A7｜巨型文件：按"契约 / 存储 / 状态机 / 服务 / 呈现"拆分

拆分清单（均为**对外 API 不变**的文件内拆分）：

| 现状 | 目标 | 关键切面 |
| --- | --- | --- |
| `iw-memory/src/demands.rs` 3093 | `demands/{mod,dto,store,state_machine,event_scan,audit,service}.rs` | impl 485–1629；状态机 1635–1810；条目存储 1811–2239；审计/outbox 2244–2343 |
| `iw-memory/src/entries.rs` 2149 | `entries/{mod,command,query,confirmation,forget,cursor,audit}.rs` | `EntryService` 400–1615；游标 1705–1848；遗忘跨表事务 919–1150 |
| `iw-pipeline/src/narrative.rs` 2063 | `narrative/{mod,stage,plan,prompt,parse,snapshot,reconcile}.rs` | `execute` 195–539；`build_plan` 769–1022；`parse_reply` 1333–1463 |
| `iw-rag/src/settings.rs` 2374 | `settings/{mod,types,validation,store,catalog,secrets}.rs` | 类型/校验约 52%；persistence 约 200 行；密钥状态 1672–1746 |
| `iw-rag/src/chat.rs` 1933 | `chat/{mod,openai,ollama,stream,discover}.rs` | 两 provider 重复约 45%（`with_api_key` 362/632、`credential` 414/669、`chat_impl` 463/707、`stream_impl` 475/719） |
| `iw-cli/src/mcp.rs` 3143 | `mcp/{mod,policy,inputs,tools,wire,budget}.rs` | policy 44–353；DTO 355–552；工具 553–1481；wire 1484–1686；预算 1687–1904；测试 1905–3143 迁 `tests/` |
| `iw-cli/src/cli.rs` 2590 | `cli/{mod,args,dispatch,present}.rs` + 按域命令模块 | clap 39–660；handler 868–2486；呈现 helper 分散在 8 处 |
| `iw-core/src/models.rs` 1812 | `whisper/{mod,catalog,transport,download,import,status}.rs` 并改名 | 先改名消除与"数据模型"的混淆，再拆 |

**验收（每个拆分独立提交）。** 对外 `pub use` 路径不变；`cargo test -p <crate>` 通过数不下降；`git diff` 只包含移动与 `pub(crate)` 调整，无逻辑改动。

**工作量。** 每项 M；建议按 A7 顺序分批。

#### A8｜`iw-core` 从 facade 漂移成第二业务层

**证据。**
- `crates/iw-core/src/models.rs:1-36` 自述是 whisper 模型获取；1812 行中约 1400 行是下载器/文件系统/SHA1/并发 guard，真正 facade 约 100 行；`core.rs:187,238,310` 持有 `WhisperModels`。
- `crates/iw-core/src/agent.rs`：`CoreInfoPort` 88–165、`AgentRuntime` 167–524、facade 530–658、wire 664–906、metadata patch 907–1099、`update_item` 用例 1100–1197、测试 1199–1921。`update_item` 被 `memory.rs:43,601` 复用，放在 agent 模块语义错位。
- `crates/iw-core/src/core.rs` 单个 `impl IwCore` 195–1031（837 行）覆盖收入、检索、软删、worker。
- `crates/iw-core/src/pipeline.rs` 生产仅 385 行，其中 203–390 是 15 个 DTO↔领域类型镜像转换。
- 三层同名方法：`desktop/src-tauri/src/bridge.rs:139` → `crates/iw-core/src/desktop.rs:50` → `crates/iw-core/src/admin.rs:46`。
- `crates/iw-core/src/export.rs:42-100` 手工列 59 个 `export_all`。

**方案。**
1. `core.rs` → `capture.rs` / `library.rs` / `worker_registry.rs`，`IwCore` 结构留在 `core.rs`。
2. `agent.rs` → `agent/{port,runtime,wire,payload}.rs`；`update_item` 用例上移 `item/update.rs`（与 memory 的复用关系不变）。
3. `models.rs` → `whisper/` 子模块；可选：整体移入 `iw-parsing`（它已拥有 ASR/whisper 适配），`iw-core` 同时可去掉 `reqwest`/`rustls` 依赖——这是本报告唯一建议的"跨 crate 移动"，需单独评估。
4. `pipeline.rs`/`rag.rs`/`memory.rs` 的 DTO 镜像转换集中到各自 `payload.rs`，facade 方法只做组合。
5. `desktop_*` 与 `admin` 的重复：保留 typed 方法，把 `desktop_*` 收敛进 bridge 或反之，目标两层。

**验收。** `iw-core` 无 >800 行文件；`iw-core` 生产代码仍零裸 SQL；`cargo test -p iw-core` 全绿；桌面 bridge 调用层数减一。

**工作量。** M（拆分）/ M（whisper 迁移，可选）。

#### A9｜`bridge.rs` 32% 是非适配逻辑，且结构测试锁死单文件

**证据。**
- 生产 1–591 行中：窗口能力 461–576（含 Win32 多选与缓冲区解析，101 行）、`open_main_window` 461–474、限幅与页合成约 74 行（`25-40`、`65-71`、`89-114`、`145`、`298-301`、`311`），合计约 190 行（32%）。
- `desktop/src-tauri/tests/no_legacy_core.rs:151,156,160` 按文本计数要求 39 个 `#[tauri::command]`、37 次 `run_core_blocking(`、37 次 `State<'_, Arc<IwCore>>` 全在同一文件；`:178` 按单文件切片。
- `desktop/src-tauri/src/lib.rs:52-91` 手工注册 39 个 command。

**方案。** `support.rs`（限幅 + `search_page` + `capture_file_input` + `run_core_blocking`）+ `commands/{library,jobs,pipeline,agent,models,settings,whisper}.rs` + `commands/window.rs`；`lib.rs` 改为模块路径注册（invoke 名取自函数名，前端零改动）；`no_legacy_core.rs` 改为遍历 `src/commands/**` 并保留"一 command 一次 core 调用"断言；限幅/页合成下沉到核心 facade（同时消掉 A12 的重复）。

**验收。** 39 个 command 名不变；`no_legacy_core.rs` 改完仍能抓住"绕过 facade"的回归；`cargo test`（src-tauri）全绿。

**工作量。** M。

#### A10｜导出面过大：内部实现被 `pub mod` 暴露成事实公共 API

**证据。**
- `crates/iw-memory/src/lib.rs` 168 行、20 个 `pub mod` + 20 条 `pub use`；`iw-core` 实际只用 `MemoryService` 与 5 个 DTO（`crates/iw-core/src/memory.rs:37-40`、`agent.rs:64`），其余 11 个服务类型无外部引用。
- `crates/iw-parsing/src/lib.rs` 23 个 `pub mod`，导出 `archive::ensure_zip_budget`、`windows_ocr::clean_ocr_text`、`asr::FFMPEG_ENV` 等实现细节；`iw-core` 只用 5 个符号。
- `crates/iw-pipeline/src/lib.rs:20` `pub use contracts::*`（glob 重导出）。

**方案。** 先收窄 `iw-memory`（对外只保留实际使用的 6 项 + 稳定契约，其余 `pub(crate)` 或 `#[doc(hidden)]`），再收窄 `iw-parsing`（`iw-core` 只用 5 个符号，风险最低）；`iw-pipeline` 的 glob 改为显式列表。收窄前先用 `cargo public-api` 或 grep 列出真实外部引用。

**验收。** `iw-memory` 的 `pub use` 条目从 20 条降到 ≤8 条；`cargo test --workspace` 全绿；无新增 `#[allow(dead_code)]`。

**工作量。** M。

#### A11｜未使用依赖与 facade 缺口

**证据（已抽查）。**
- `crates/iw-cli/Cargo.toml:15-17` 声明 `iw-memory`/`iw-parsing`/`iw-rag`，在 `src/`+`tests/` 中标识符命中 0/0/0；`:30` 的 `tempfile` 也是 0 命中。
- `crates/iw-cli/src/cli.rs:29` `use iw_jobs::models::Job`；`crates/iw-core/src/lib.rs:33-38` 只 re-export `ErrorCode/IwError/SearchFilters/AgentMode/AnswerMode/SearchMode`，没有 `Job`/`ItemType`/`SecurityLevel`/`CloudPolicy`/`StorageMode`。

**方案。** 删除 3 个未用依赖与 `tempfile` dev-dep；`iw-core` 补 re-export（`Job`、`ItemType`、`SecurityLevel`、`CloudPolicy`、`StorageMode`），再让 `iw-cli` 去掉 `iw-jobs` 依赖。这是低风险、当天可完成的清理。

**验收。** `cargo check -p iw-cli` 通过且 `cargo tree -p iw-cli` 不再出现三个 crate；`cargo test -p iw-cli` 全绿。

**工作量。** S。

#### A12｜扩展点没有门禁：DTO / command / 工具 / 文档四处手工清单

**证据。**
- `crates/iw-core/src/export.rs:42-100` 手工 59 个 `export_all`（generated 目录实际 67 个 `.ts`）。
- `desktop/src-tauri/src/lib.rs:52-91` 手工 39 个注册。
- `crates/iw-cli/src/mcp.rs:115-131` 工具名数组把长度写进类型（`[&str; 12]`、`[&str; 4]`）；`mcp_server.rs:70-236` 16 个 `#[tool]` 块。
- 10 处硬编码工具计数：`mcp.rs:2769`、`mcp_server.rs:349,361,384,392`、`tests/mcp_stdio.rs:441,481,536,589,940`。
- 文档漂移见 A15。

**影响。** 漏改的几类里，只有"漏 `#[tool]` 注册"和"漏数组长度"会立即失败；**漏 policy 门禁、漏 DTO 导出、漏文档**都不会被测试抓住。

**方案。** 加一条契约一致性测试（Vitest 或 Rust 集成测试均可）：同时解析 `lib.rs` 的 `generate_handler!`、`TauriDesktopBridge.ts` 的 `call("<name>"`、`desktop-contract.md` 的命令表，断言三集合相等；MCP 侧用 `visible_tools()` 与 `INFO_TOOL_NAMES`/`MEMORY_TOOL_NAMES` 对齐；DTO 侧增加"`dto.rs` 每个 `pub struct` 都在 `export.rs` 列表里"的测试（可用 `include_str!` + 正则，或宏生成）。

**验收。** 新增测试能在人为删掉一个 command/DTO/工具时失败；三处清单的数量断言改为单点常量。

**工作量。** S。

### P2（可维护性）

#### A13｜前端巨型组件与重复的异步状态机

**证据。**
- `ModelProvidersPanel.tsx` 1222 行、17 个 `useState`（`:173-199`）、草稿/校验（`:35-159`）、发现（`:397-444,900-1012`）、连接测试（`:445-475`）、三块 JSX（`:560-1222`）。
- `TaskCenter.tsx` 1024 行，其中约 300 行是纯聚合函数（`:91-393`）；详情缓存/叙事/焦点混在 `:435-649`。
- `SettingsDialog.tsx` 905 行、25 个 props（`:32-76`）、storage/parsing 内联约 440 行（`:434-875`）；`App.tsx:421-460` 逐条转发 24 个 prop。
- 6 个 hook 各自实现 loading/error/requestRef/save；全目录 59 处 `*RequestRef`、42 处 `describeError`。

**方案（按收益排序）。**
1. `lib/jobGroups.ts`：抽出 TaskCenter 的纯函数（零风险，新增纯单测）。
2. `hooks/useProviderDrafts.ts` + `lib/providerRules.ts`：草稿、转换、校验移出组件。
3. `hooks/useModelDiscovery.ts`、`hooks/useConnectionProbe.ts`。
4. `hooks/useAsyncResource.ts` + `useSaveAction.ts`：统一 10 份异步状态机（从最简单的 `useParsingSettings` 试水）。
5. 拆子组件：`model-providers/{ProviderCard,ProviderEditor,AddProviderForm}.tsx`、`task-center/{TaskGroupCard,TaskDetailsModal,NarrativeSection}.tsx`、`settings/{StorageSettingsSection,ParsingSettingsSection,WhisperModelSection}.tsx`。
6. `App.tsx:107-110` 的 2500ms 定时补偿改为任务完成回调。

**验收。** 每个组件文件 ≤400 行；现有 `ModelProvidersPanel.test.tsx`、`TaskCenter.test.tsx`、`SettingsDialog.test.tsx` 断言不变（先拆逻辑后拆 JSX，保持 DOM）；`npm test` + `npm run typecheck` 全绿。

**工作量。** L（可切成 4–5 个 M 分批）。

#### A14｜CLI 呈现层重复，且已分叉

**证据。** `crates/iw-cli/src/cli.rs` 有 35 个 `handle_*`、32 处 `if json {` 内联分流；只有 13 个 handler 复用 8 个 print helper。`print_answer`（`:1094`）输出 `source_locator`/`grounded`/`degraded`/`excluded_cloud_items`，而 `handle_agent_ask`（`:1690`）同一段答案+引文渲染丢掉了这些字段、改显示 `steps`。

**方案。** 抽 `cli/present.rs`：唯一的 `EnvelopeOrHuman` 分流 + 所有 `text_field`/`count_field`/`print_json`；`print_answer` 与 `handle_agent_ask` 合并为一个 `render_answer(payload, include_steps)`。

**验收。** `cli.rs` 无 >3 处 `if json {`；两个路径的输出字段一致；`cargo test -p iw-cli` 全绿。

**工作量。** M。

#### A15｜文档漂移清单（审查发现，非本次修改）

| 位置 | 文档写的 | 实际 | 证据 |
| --- | --- | --- | --- |
| `docs/README.md:35` | Tauri 32 个 command | 39 | `desktop/src-tauri/src/lib.rs:52-91` |
| `docs/modules/rust-cli.md:22` | 10 个工具注册 | 16 | `crates/iw-cli/src/mcp_server.rs:70-236` |
| `docs/modules/rust-cli.md:29` | 16 顶级 / 31 叶子 | 17 / 36 | `crates/iw-cli/src/cli.rs:59-144` |
| `docs/modules/rust-core.md:89` | 62 个 TS binding | 67 个 `.ts`（66 类型 + index） | `desktop/src/bridge/generated/` |
| `docs/modules/desktop-ui.md:44` | 51 个文件 | 67 | 同上 |
| `desktop/src/bridge/TauriDesktopBridge.ts:48` | 33 个数据命令 | 37 + 2 窗口 | `crates/iw-core/src/desktop.rs`、`bridge.rs` |

建议随 A12 的契约一致性测试一起修：命令数与 DTO 数由测试从代码解析后写回，或至少在 CI 里比对。

## 4. 分阶段优化路线

> **落地状态（2026-12-01）**：Phase 0 与 Phase 1 已完成并通过全量门禁（workspace 1658 passed、桌面 Rust 16、前端 149），执行细节与逐批审查见 [`implementation-review-round19.md`](implementation-review-round19.md)。Phase 2/3 未开始。
>
> **Phase 2 Batch A（2026-12-02）**：A6（JobTypeSpec 单点表）、A5（设置持久化/错误映射收敛）、A1a（Value 接口 golden 测试）已落地，workspace 1668 passed；见 [`implementation-review-round20.md`](implementation-review-round20.md)。A1b（typed wire 实现）、A3（Mock fixture）与 Phase 3 未开始。
>
> **Phase 2 Batch B（2026-12-02）**：A1b 试点完成 model 组（删除 5 条 `decode_wire`），A3 完成 Mock fixture 驱动；workspace 1669 passed；见 [`implementation-review-round21.md`](implementation-review-round21.md)。剩余 7 条 `decode_wire`（agent 6 + parsing 1）与 Phase 3 未开始。
>
> **Phase 2 完成 + Phase 3 主体（2026-12-02）**：agent 6 条与 parsing status 完成 typed wire，桌面 `decode_wire` **归零**；ModelProvidersPanel/TaskCenter/SettingsDialog 拆分（1222→329、1024→364、905→322），`iw-memory` 导出名 286→138；workspace 1669 passed、前端 164 passed；见 [`implementation-review-round22.md`](implementation-review-round22.md)。Phase 3 剩余：`useAsyncResource` 统一、AgentPanel 拆分、provider 校验合并、whisper 迁移评估。
>
> **Phase 3 收尾（2026-12-02）**：异步 hook 统一（`useAsyncResource`/`useSaveAction`，净 −78 行）、AgentPanel 699→185、provider 客户端校验合并；前端 16 files / 173 passed；whisper 迁移评估结论为暂缓，建议独立立项；见 [`implementation-review-round23.md`](implementation-review-round23.md)。**Phase 0–3 的审查建议已全部落地**（whisper 迁移为后续独立项）。

### Phase 0：清理与门禁（0.5 天，低风险）

1. `crates/iw-cli/Cargo.toml` 删除 `iw-memory`/`iw-parsing`/`iw-rag` 与 `tempfile`（A11）。
2. `iw-core` 补 `Job`/`ItemType`/`SecurityLevel`/`CloudPolicy`/`StorageMode` re-export，`iw-cli` 去掉 `iw-jobs`（A11）。
3. 新增契约一致性测试：command 三集合相等、DTO 导出一致、`visible_tools()` 与工具名数组一致（A12）。
4. 修正 `dto.rs` 与核心默认值相反的注释；修正 README 的 32→39（A1/A15）。
5. 加 4 条 Value 方法的 golden 键集合测试（A1 第 1 步）。

**验收：** `cmd /c scripts\check.cmd`；`cd desktop; npm test; npm run typecheck`；`git diff` 只含上述文件。

### Phase 1：文件拆分（2–3 天，零行为变化）

按 A7 清单逐文件拆分，每个拆分单独提交，顺序建议：`mcp.rs` → `cli.rs` → `demands.rs` → `entries.rs` → `narrative.rs` → `rag/settings.rs` → `rag/chat.rs` → `bridge.rs`（含 `no_legacy_core.rs` 同步）。

**验收（每步）：** `cargo test -p <crate>` 通过数不下降；`cargo clippy -p <crate> --all-targets -- -D warnings`；公开 `pub use` 路径不变（`cargo public-api` diff 或 grep 调用点）。

### Phase 2：契约统一与扩展点（约 1 周）

1. A1 第 2 步：`iw-core` 内部 typed wire + `to_value` 薄包装；桌面删 `decode_wire`；`InfoPort` 不动。
2. A6：`JobTypeSpec` 表 + handler 工厂注册。
3. A5：`app_metadata` 收敛到 `iw_storage::db` helper；统一 `storage_error`。
4. A9：bridge 拆 `commands/*` + `support.rs`；限幅/页合成下沉。
5. A3：Mock 改 fixture 驱动。

**验收：** `decode_wire` 归零；新增 JobType 改动 ≤2 文件；`app_metadata` 私有 SQL 归零；`no_legacy_core.rs` 改后仍能抓回归；全量门禁。

### Phase 3：前端与出口收窄（1–2 周）

1. A13：TaskCenter 纯函数 → hooks → 子组件；ModelProvidersPanel 同样顺序；`useAsyncResource` 统一异步状态机。
2. A10：先收窄 `iw-memory` 导出，再 `iw-parsing`；`iw-pipeline` glob 改显式。
3. A8 的可选项：评估 whisper 模型管理迁入 `iw-parsing`（同时从 `iw-core` 去掉 `reqwest`/`rustls`）。

**验收：** 组件文件 ≤400 行；`iw-memory` 导出 ≤8 条；`cargo test --workspace` + `npm test` + `npm run typecheck`；真实 GUI 抽查设置页/任务中心。

### 目标度量

| 指标 | 当前 | 目标 |
| --- | --- | --- |
| 生产行 >1500 的文件 | 11 | 0（`schema.rs`、`dto.rs` 作为单点清单可豁免） |
| `Result<Value>` 公开方法 | 29 | 0（边界序列化后只保留内部 `to_value`） |
| 新增 JobType 改动文件 | 6 | ≤2 |
| 新增 MCP 工具改动点 | 8 类 | ≤2 |
| 新增 command/DTO 有门禁 | 无 | 各 1 条一致性测试 |
| `decode_wire` 调用 | 12 | 0 |

## 5. 目标结构（文件级）

```text
crates/iw-core/src/
  core.rs capture.rs library.rs worker_registry.rs
  agent/{mod,port,runtime,wire,payload}.rs
  item/{update,detail}.rs
  rag/{facade,payload}.rs   memory/{facade,payload}.rs   pipelines/{facade,mapping}.rs
  whisper/{mod,catalog,transport,download,import,status}.rs
  dto.rs export.rs admin.rs desktop.rs

crates/iw-cli/src/
  cli/{mod,args,dispatch,present}.rs + cli/{capture,retrieval,jobs,index_rag,agent,memory,models}.rs
  mcp/{mod,policy,inputs,tools,wire,budget}.rs
  mcp_server.rs contracts.rs

crates/iw-memory/src/demands/{mod,dto,store,state_machine,event_scan,audit,service}.rs
crates/iw-memory/src/entries/{mod,command,query,confirmation,forget,cursor,audit}.rs
crates/iw-pipeline/src/narrative/{mod,stage,plan,prompt,parse,snapshot,reconcile}.rs
crates/iw-rag/src/settings/{mod,types,validation,store,catalog,secrets}.rs
crates/iw-rag/src/chat/{mod,openai,ollama,stream,discover}.rs

desktop/src-tauri/src/{support.rs,commands/{library,jobs,pipeline,agent,models,settings,whisper,window}.rs}
desktop/src/components/model-providers/{ModelProvidersPanel,ProviderCard,ProviderEditor,AddProviderForm}.tsx
desktop/src/components/task-center/{TaskCenter,TaskGroupCard,TaskDetailsModal,NarrativeSection}.tsx
desktop/src/lib/{jobGroups,providerRules}.ts
desktop/src/hooks/{useProviderDrafts,useModelDiscovery,useJobDetailsCache,useAsyncResource,useSaveAction}.ts
```

## 6. 不建议做的事

1. **不拆 crate**（whisper 迁移是唯一例外，需单独评估）：现有 crate 边界是对的，拆 crate 只会增加 manifest 与版本成本。
2. **不引入依赖注入框架、异步运行时或状态库**：问题在文件内分层与 prop 转发，不在缺少框架。
3. **不一次性删除 Value API**：CLI/MCP 与 `InfoPort` 依赖既有 JSON 形状，必须先有 typed wire + golden 测试，再逐步替换。
4. **不合并三种 settings 降级策略**：fail-open 与 fail-closed 是有意的安全取舍，只收敛 SQL 与错误映射。
5. **不重写 Mock 为"只 mock 数据层"**：它的价值在接口完整性与 `createDesktopBridge` 一处选择；只把定义/默认值外置为 fixture。
6. **不把 `schema.rs` 按 crate 拆分**：会破坏 `PRAGMA user_version` 的单一真相。
7. **不为了减少文件数合并 `parsing/engines.rs`**：110 行薄 trait 换来了 OCR/渲染/转写的可注入性。
8. **不在拆分 PR 里顺手改业务逻辑**：Phase 1 的每个提交只允许移动、改名、可见性调整。

## 7. 附录

### 7.1 关键证据索引

| 结论 | 证据 |
| --- | --- |
| 29 个公开函数/方法返回 Value | `crates/iw-core/src/{core,admin,rag,memory,agent,pipeline,desktop}.rs`；全 crate 68 处 `Result<Value>` 签名 |
| 双轨契约 + 12 处 decode | `crates/iw-core/src/desktop.rs:331-337` 与 `:111,128,137,146,155,167,176,196,209,219,229,323` |
| DTO 注释与实际默认相反 | `crates/iw-core/src/dto.rs:33,52,83,168,178` vs `crates/iw-core/src/core.rs:402,525,1171` |
| 生产代码零裸 SQL | `crates/iw-core/src/*.rs` 中 `SELECT/INSERT/UPDATE` 仅出现在测试夹具（`pipeline.rs:621`） |
| JobType 闭集 | `crates/iw-core/src/core.rs:1049-1106`、`:159-160`；`crates/iw-storage/src/schema.rs:931-947` |
| 巨型文件行数 | 逐文件 `(Get-Content).Count`，见 §1.2 |
| memory 生产 impl 规模 | `iw-memory/src/demands.rs:485-1629`（1145 行）、`entries.rs:400-1615`（1216 行） |
| app_metadata 私有实现 | `iw-memory/src/{settings,entries,events,completeness,service}.rs`、`iw-parsing/src/settings.rs`、`iw-pipeline/src/settings.rs`、`iw-rag/src/settings.rs`；已有 helper 在 `iw-storage/src/db.rs:69,89,109` |
| Mock 默认值相反 | `MockDesktopBridge.ts:110-118,171-178` vs `iw-pipeline/src/registry.rs:74-81` |
| MCP 描述错误 | `mcp_server.rs:75` vs `mcp.rs:1440`；`mcp_server.rs:111,120` vs `core.rs:402,525,1171` |
| memory 门禁只认 read | `mcp.rs:140,230`；`mcp_server.rs:52-58,253` |
| bridge 非适配逻辑 | `desktop/src-tauri/src/bridge.rs:25-40,65-71,89-114,145,298-301,461-576,582-590` |
| 结构测试锁死单文件 | `desktop/src-tauri/tests/no_legacy_core.rs:151,156,160,178` |
| CLI 呈现分叉 | `crates/iw-cli/src/cli.rs:1094` vs `:1690` |
| 未用依赖 | `crates/iw-cli/Cargo.toml:15-17,30` |

### 7.2 方法与局限

- 全部结论来自静态阅读与只读命令；**没有运行构建、测试、typecheck**，因此"拆分后能否编译"（尤其 `entries.rs` 的 `forget` 事务传递、`rag` trait 上移）未验证。
- `iw-memory` 的 `completeness/snapshots/composition` 未逐行阅读，其职责判断基于常量、SQL 分布与文档，混合程度可能被低估。
- 表归属（`memory_*`/`pipeline_*`/`agent_*`）按表名与 `schema.rs` 布局推断，`schema.rs` 没有显式所有权注释。
- 文件行数会随近期改动变化；本文数字对应 `26d5b88`。
- 子代理报告中与主代理基线冲突的数字（如 `admin.rs` 271、`history.rs` 919、`mcp_server.rs` 477、`contracts.rs` 204）已按实测值记录。

### 7.3 变更记录

- 2026-12-01：新增架构审查报告：量化 11 个 crate 依赖图与 30+ 个千行文件，列出 15 条问题（P0 5 条、P1 7 条、P2 3 条）与四阶段优化路线；只读审查，未改业务代码；验证：文档内 `file:line` 逐条抽查（见 §7.1），未运行构建/测试。

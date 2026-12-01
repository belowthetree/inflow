# 实施记录：架构优化 Phase 0–1（2026-12）

> 背景、证据与完整问题清单见 [`architecture-review-2026-12.md`](architecture-review-2026-12.md)。
> 本轮落地 **Phase 0（清理与门禁）** 与 **Phase 1（五个巨型文件拆分）**；Phase 2（契约统一/扩展点）与 Phase 3（前端拆分/导出面收窄）未开始。

## 1. 交付范围

### Phase 0：清理、注释与契约门禁

| 项 | 内容 | 涉及文件 |
| --- | --- | --- |
| 依赖清理 | `iw-cli` 删除未使用的 `iw-memory`/`iw-parsing`/`iw-rag`/`tempfile`；`iw-core` 补 `Job`/`ItemType`/`SecurityLevel`/`CloudPolicy`/`StorageMode` re-export 后，`iw-cli` 再删 `iw-domain`/`iw-jobs`，现在只依赖 `iw-core` | `crates/iw-cli/Cargo.toml`、`crates/iw-core/src/lib.rs`、`crates/iw-cli/src/{cli,mcp}.rs` |
| 契约注释纠错 | `dto.rs` 中 4 处 `cloud_policy` 默认值写成 `local_only`（实际 `cloud_allowed`）；`CaptureUrlInput` 写"不入队"（实际入队 `process_pipeline`）。修正后重新生成绑定 | `crates/iw-core/src/dto.rs`、`desktop/src/bridge/generated/{CaptureTextInput,CaptureFileInput}.ts` |
| MCP 描述纠错 | `info_search` 描述写返回 `type`（实际 `primary_type`）；`info_capture`/`info_update` 写默认 `local_only`（实际 `cloud_allowed`） | `crates/iw-cli/src/mcp_server.rs` |
| DTO 导出门禁 | 新增 `export_contract` 测试：`dto.rs` 中每个 `TS` 派生类型必须出现在 `generated/index.ts`；已用临时探针 DTO 验证会失败 | `crates/iw-core/tests/export_contract.rs` |
| 命令契约门禁 | 新增 Vitest：`lib.rs` 的 `generate_handler!` ↔ `TauriDesktopBridge.ts` 的 `invoke` ↔ `desktop-contract.md` §3 三集合相等（39） | `desktop/src/bridge/commandContract.test.ts` |
| 文档漂移 | `docs/README.md` 的 Tauri command 数 32→39；`rust-cli.md` 工具数 10→16、顶层/叶子 16/31→17/36；`rust-core.md` binding 62→67；`desktop-ui.md` 51→67；`TauriDesktopBridge.ts` 注释 33→37 | 各文档 |

### Phase 1：文件拆分（只移动，不改行为）

| 批次 | 原文件 | 拆分结果 | 最大文件 |
| --- | --- | --- | --- |
| iw-cli（mcp） | `src/mcp.rs` 3143 行 | `mcp/{mod,policy,inputs,tools,wire,budget,tests}.rs` | `tools.rs` 951（测试 1251） |
| iw-cli（cli） | `src/cli.rs` 2590 行 | `cli/{mod,args,dispatch,present,capture,retrieval,jobs,index_rag,agent,memory,models}.rs` | `args.rs` 627 |
| iw-memory（demands） | `src/demands.rs` 3093 行 | `demands/{mod,dto,store,state_machine,event_scan,audit,service,tests}.rs` | `service.rs` 952 |
| iw-memory（entries） | `src/entries.rs` 2149 行 | `entries/{mod,command,query,confirmation,forget,cursor,audit}.rs` | `command.rs` 552 |
| iw-pipeline | `src/narrative.rs` 2063 行 | `narrative/{mod,stage,plan,prompt,parse,snapshot,reconcile}.rs` | `stage.rs` 794 |
| iw-rag（settings） | `src/settings.rs` 2374 行 | `settings/{mod,types,validation,store,catalog,secrets}.rs` | `types.rs` 1263 |
| iw-rag（chat） | `src/chat.rs` 1933 行 | `chat/{mod,openai,ollama,stream,discover}.rs` | `mod.rs` 753 |
| desktop | `src-tauri/src/bridge.rs` 1075 行 | `support.rs` + `commands/{library,jobs,pipeline,agent,models,settings,whisper,window}.rs` | `jobs.rs` 257 |

约束与结果：公开路径与行为不变（`lib.rs`/`pub use` 未改或在原处 re-export）；SQL、事务边界、状态机、prompt 原文、39 个 command 名与签名保持不变；未新增依赖、未改 Cargo 版本、未使用 `#[allow]`。

## 2. 门控审查结论

逐批按 `subagent-dispatch` 流程审查（看真实 diff、核对公开 API、亲自复跑验收）：

- **pipeline**：`lib.rs` 零 diff；`stage.rs` 中提交前二次 `build_plan` + `snapshot_hash` 的 CAS 保留；`SYSTEM_PROMPT` 逐字未改；复跑 114 passed。
- **rag**：`lib.rs` 零 diff；`settings/store.rs` 中 v1→v2 迁移与 `settings/secrets.rs` 的密钥来源判定未改；复跑 217 passed。
- **memory**：`lib.rs` 零 diff；`forget` 仍接收 `tx: &Transaction` 并在调用方同一事务内完成多步删除；复跑 217 passed。
- **cli**：`lib.rs`、`tests/` 零 diff；`mcp_server.rs` 仅描述纠错；复跑 64 passed。
- **desktop**：`lib.rs` 改为模块路径注册，39 个 command 名不变；`no_legacy_core.rs` 从"单文件计数"改为"遍历 `commands/**` + 逐命令一次 core 调用"，并做了三种变异验证（多一次调用、改 `spawn_blocking`、新增未注册命令）确认会变红；复跑 16 passed。

审查中抓到并处理的问题：

1. **desktop 注册改模块路径后，新写的命令契约测试失效**：测试原解析 `bridge::name`，改为解析 `generate_handler!` 块内的 `commands::<module>::<name>`，改后 2 passed。
2. **dto 注释会进入 ts-rs 生成的 TS**：改注释后 `export` 的逐字比对测试失败，重新导出并更新 2 个绑定文件后通过。
3. **回滚探针时用 `Set-Content` 重写 `dto.rs` 破坏了行尾**：改为 `git show HEAD:path > path` 恢复原始字节，再重新应用 5 处注释修改，最终 `dto.rs` diff 仅 8+/7−。
4. **沙箱 ACL 限制**：workspace-write 下所有 `IwCore::open` 测试因无法设置目录 DACL 失败（与改动无关）；切到 danger-full-access 后全部通过。该限制已记录，不代表代码问题。

## 3. 真实测试数字（2026-12-01，本机完整权限）

| 门禁 | 结果 |
| --- | --- |
| `scripts\check.cmd`（rustfmt + clippy `-D warnings` + workspace tests） | **通过**；workspace **1658 passed / 0 failed / 0 ignored**（105 条 `test result` 行） |
| `cargo test -p iw-cli` | **64 passed / 0 failed**（lib 28 + CLI 23 + MCP stdio 13） |
| `cargo test -p iw-memory` | **217 passed / 0 failed** |
| `cargo test -p iw-rag` | **217 passed / 0 failed** |
| `cargo test -p iw-pipeline` | **114 passed / 0 failed** |
| `cargo test -p iw-core` | **155 passed / 0 failed**（含新增 export_contract 1） |
| desktop `cargo test`（src-tauri） | **16 passed / 0 failed**（lib 13 + no_legacy_core 3） |
| 前端 `npm test` | **14 files / 149 passed / 0 failed** |
| 前端 `npm run typecheck` | **通过** |

对比：审查报告基线为 workspace 1657 passed（round18 记录口径）；本轮新增 1 条 export 契约测试，净增 1。

## 4. 未完成与下一步

Phase 2 未开始，优先级建议：

1. **A1 typed wire**：`iw-core` 内部 snake_case 结构体 + `to_value` 薄包装，桌面删除 `decode_wire`（12 处）；先补 golden 字段集测试。
2. **A6 JobTypeSpec 注册表**：把 `JobType` 的 wire 名/优先级/handler 键收敛到 `iw-domain` 静态表，`iw-core` 改为工厂表。
3. **A5 设置持久化收敛**：统一 `app_metadata` SQL 与 `storage_error`，保留各域降级语义。
4. **A3 Mock fixture**：工序定义/whisper 目录/默认设置改由核心导出的 fixture 驱动。

Phase 3 未开始：`ModelProvidersPanel`/`TaskCenter`/`SettingsDialog` 拆分与 `useAsyncResource`、`iw-memory`/`iw-parsing` 导出面收窄、whisper 模型管理迁移评估。

## 5. 涉及文件（本轮全部）

- Rust：`crates/iw-cli/{Cargo.toml,src/cli/**,src/mcp/**,src/mcp_server.rs}`、`crates/iw-core/{src/lib.rs,src/dto.rs,tests/export_contract.rs}`、`crates/iw-memory/src/{demands/**,entries/**}`、`crates/iw-pipeline/src/narrative/**`、`crates/iw-rag/src/{settings/**,chat/**}`、`desktop/src-tauri/{src/lib.rs,src/support.rs,src/commands/**,tests/no_legacy_core.rs}`。
- 前端：`desktop/src/bridge/{commandContract.test.ts,TauriDesktopBridge.ts}`、`desktop/src/bridge/generated/{CaptureTextInput,CaptureFileInput}.ts`。
- 文档：`docs/README.md`、`docs/implementation-plan.md`、`docs/architecture-review-2026-12.md`、`docs/modules/{rust-cli,rust-core,rust-memory,rust-pipeline,rust-rag,desktop-tauri,desktop-ui}.md`、本文件。

## 6. 已知限制与未验证

- 拆分只验证了"测试全绿 + 公开 API 不变 + 关键路径抽查"，**未做逐行机械等价证明**（CLI/memory 子代理做过字符串/行多重集比对，但不是形式化证明）。
- 未做真实 WebView/桌面包人工验收；本轮只改了 Rust 模块布局与一处前端测试，未动 UI 逻辑。
- `crates/iw-rag/src/settings/types.rs` 仍 1263 行、`iw-cli/src/mcp/tests.rs` 1251 行，属于下一轮可继续拆分的对象。
- 沙箱 ACL 限制导致 workspace-write 下无法运行打开核心的测试；所有数字均在 danger-full-access 下取得。

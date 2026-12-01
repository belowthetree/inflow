# 实施记录：架构优化 Phase 2 Batch B（2026-12）

> 背景见 [`architecture-review-2026-12.md`](architecture-review-2026-12.md) §4 Phase 2；Batch A 见 [`implementation-review-round20.md`](implementation-review-round20.md)。
> 本轮完成 **A1b 试点（model 组 typed wire）** 与 **A3（Mock 改为核心 fixture 驱动）**。

## 1. 交付

### A1b：model 组 typed wire（12 条 `decode_wire` 中的 5 条）

- 新增 `crates/iw-core/src/wire.rs`：`ModelProviderWire`/`ModelSettingsWire`/`ModelListWire`/`ModelProbeWire`（snake_case `Serialize`，字段名与旧 JSON 完全一致），以及 `From<Wire> for Dto` 与域枚举映射。
- `rag.rs`：新增 `model_settings_wire`/`save_model_providers_wire`/`update_model_provider_key_wire`/`list_models_wire`/`test_model_wire`；5 个公开 `-> Value` 方法改为 `to_value(wire)` 一行委托，业务逻辑零改动。
- `desktop.rs`：model 组 5 条路径直接 `Dto::from(wire)`，**删除 5 处 `decode_wire`**（原 176/196/209/219/229 行）。剩余 7 条（agent 6 + parsing 1）留待后续。
- `wire_contract` 的 model 用例保持全绿，证明 snake_case JSON 形状未变；DTO 的 camelCase/ts-rs 未动。

### A3：Mock 改为核心 fixture 驱动

- `iw-core` 的 export 新增 `--fixtures <dir>`（无参数/单目录行为不变），导出：
  - `pipeline-definitions.json`：`PipelineRegistry::builtin()` 的 3 个工序与 7 个选项（含真实 `allow_cloud=true`）；
  - `whisper-catalog.json`：7 个内置 profile 的 id/label/fileName/sizeBytes/sha1（不含 URL/路径）。
- 产物检入 `desktop/src/test/fixtures/`；新增 Rust 门禁测试：实时导出与检入文件逐字节比较，并断言形状（3 工序、两处 allow_cloud 默认 true、7 profile、40 位 hex）。
- `MockDesktopBridge.ts` 删除约 90 行手写工序定义，改为 JSON import；`types.ts` 删除 7 条手写 whisper 目录，改为 fixture 派生。
- 两处因默认值漂移而必须调整的前端断言改为**从 fixture 派生期望值**（`MockDesktopBridge.test.ts` 两处 `allow_cloud`、`SettingsDialog.test.tsx` 一处复选框期望），其余测试逻辑未动。

## 2. 门控审查结论

- **A1b**：`git diff` 确认 model 路径已无 `decode_wire`；`wire_contract` 的 model key 集（`active_provider/available/providers` 等）未改；`to_value` 失败映射为固定 `internal` 消息、不泄漏内容。首次全量跑因 A3 的 fixture 测试尚未生成文件而失败，属并行在途，A3 落地后复跑 163 全过。
- **A3**：fixture 内容与核心逐字节一致（测试 + 反向篡改验证）；Mock 默认值由 `false` 修正为核实的 `true`，这正是审查报告的 A3 问题；两处测试断言改为 fixture 派生而非硬编码，避免再次漂移。
- **环境说明**：cargo 子进程在本会话被限制为只能写 `target/`，因此 fixture 生成先写 `target/fixtures` 再由外层 shell 复制进源码树；Rust 比对测试证明检入字节与实时导出一致。

## 3. 真实测试数字（2026-12-02）

| 门禁 | 结果 |
| --- | --- |
| `scripts\check.cmd` | **通过**；workspace **1669 passed / 0 failed** |
| `cargo test -p iw-core` | **163 passed**（lib 33、desktop 10、wire_contract 6、export fixture 1 等） |
| 前端 `npm test` | **14 files / 149 passed** |
| 前端 `npm run typecheck` | 通过 |
| desktop `cargo test`（src-tauri） | 16 passed（本轮未改桌面 Rust） |

对比 Batch A：workspace 1668 → **1669**（新增 fixture 一致性测试 1）；前端 149 不变。

## 4. 未完成与下一步

- **A1b 剩余 7 条**：agent 组 6 条（answer/run receipt/event page/cancel/session list/detail）与 parsing status 1 条，按本轮 pattern 继续迁移；parsing 需要先让 `iw-parsing::build_parsing_status` 提供 typed 状态，或让 DTO 直接由设置+引擎状态构造。
- **Phase 3**：`ModelProvidersPanel`/`TaskCenter`/`SettingsDialog` 拆分与 `useAsyncResource`、`iw-memory`/`iw-parsing` 导出面收窄、whisper 模型管理迁移评估。

## 5. 涉及文件

`crates/iw-core/src/{wire.rs,rag.rs,desktop.rs,lib.rs,export.rs,bin/export.rs}`、`crates/iw-core/tests/`（无改动；fixture 测试在 export.rs 内）、`desktop/src/test/fixtures/{pipeline-definitions,whisper-catalog}.json`、`desktop/src/bridge/{MockDesktopBridge.ts,MockDesktopBridge.test.ts,types.ts}`、`desktop/src/components/SettingsDialog.test.tsx`。

## 6. 已知限制

- `wire_contract` 只冻结顶层 key 集；typed wire 的字段类型一致性由编译期 `From` 保证，但嵌套结构未逐个断言。
- `MockDesktopBridge.ts` 用 `as unknown as PipelineStageDefinition[]` 收窄 JSON import（TS 无法从 JSON 推断枚举字面量）；运行时由 `npm test` 与 fixture 内容保证。
- 剩余 7 条 `decode_wire` 仍在，typed wire 尚未全量完成。

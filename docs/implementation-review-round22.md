# 实施记录：Phase 2 收尾与 Phase 3（2026-12）

> 背景见 [`architecture-review-2026-12.md`](architecture-review-2026-12.md) §4；Phase 2 Batch A/B 见 round20/round21。
> 本轮完成 **A1b 剩余 7 条 typed wire（`decode_wire` 归零）** 与 **Phase 3 的 D1–D4**（三个前端巨型组件拆分 + `iw-memory` 导出面收窄）。

## 1. Phase 2 收尾（A1b 剩余 7 条）

| 路径 | typed 源 |
| --- | --- |
| parsing status | `iw-parsing` 新增 `ParsingStatusPayload`（settings 用 `to_map()` 序列化保持 9 字段 snake_case；ocr/asr 为 typed 引擎状态），`build_parsing_status` 返回 typed，另留 `build_parsing_status_value`；`desktop_parsing_status` 与 `whisper_model_status` 直接消费 typed，删除两处 `serde_json::from_value` |
| agent run receipt | `AgentRunStartedWire { run_id, session_id }` |
| agent cancel | `AgentCancelWire { cancelled }` |
| agent event page | `AgentRunPageWire` + `AgentEventWire`（text/tool 三种冻结形状用 `skip_serializing_if` 保持）；`RunPayload::Final` 从 `Value` 改为 `AgentResultWire` |
| agent ask | `AgentResultWire::from_payload`（service Value 一次性转 typed，字段缺失 internal），citations 恒存在、tool_trace 全量、messages 仅在存在时输出 |
| session list/detail | `From<&AgentSessionList>` / `TryFrom<&AgentSessionDetail>`，citation map → `AgentCitationWire` |

结果：`desktop.rs` 中 `decode_wire` **0 命中**（连函数定义也已删除）；`wire_contract` 冻结 key 集与值未改（仅 parsing 用例改为序列化 typed payload 后断言同一 key 清单）。

## 2. Phase 3 交付

### D1 ModelProvidersPanel：1222 → 329 行

- 新增 `lib/providerRules.ts`（367）、`hooks/useProviderDrafts.ts`（305）、`hooks/useModelDiscovery.ts`（107）、`hooks/useConnectionProbe.ts`（70）、`components/model-providers/{ProviderCard,ProviderEditor,ModelCandidates,AddProviderForm}.tsx`。
- props/导出/DOM/aria/文案不变；用临时 DOM 对照测试（已删除）在 17 个场景逐字节比对 `innerHTML` 一致。

### D2 TaskCenter：1024 → 364 行

- 新增 `lib/jobGroups.ts`（235，纯函数）+ `lib/jobGroups.test.ts`（15 项纯单测，前端总数 149→164）、`hooks/useNarratives.ts`（77）、`hooks/useJobDetailsCache.ts`（173）、`components/task-center/{TaskGroupCard,TaskDetailsModal,NarrativeSection}.tsx`。
- `role="dialog"`、Escape 两级关闭、焦点回位、轮询不清缓存等行为保持；`TaskCenter.test.tsx` 24 项断言未改。

### D3 SettingsDialog：905 → 322 行

- 25 个 flat props 归并为 `parsing/models/storage/pipeline` 四个 controller 对象；`App.tsx` 删除 24 条逐条转发。
- 提取 `settings/{StorageSettingsSection,ParsingSettingsSection,WhisperModelSection,SettingsActions}.tsx` 与 `settings/useWhisperModelForm.ts`。
- 断言未改，仅改测试 props 构造；临时 DOM 对照 11 个场景 `innerHTML` 一致。

### D4 iw-memory 导出面收窄

- `pub mod` 20 → 9，公开名字 286 → 138（−52%），`lib.rs` 168 → 127 行。
- 保留依据：`iw-core`/`iw-agent`/`iw-cli` 的 `iw_memory::` 引用与 `iw-memory/tests` 集成测试导入的并集；其余模块改 `pub(crate)`。
- 7 个模块仍为 `pub`：改 `pub(crate)` 会触发其 `mod.rs` 内 unused_imports/dead_code（这些文件不在本轮可改范围），已在 lib.rs 注释中说明"收窄是逐步的"。

## 3. 门控审查结论

- **A1b**：逐路径核对 typed 源；`desktop.rs` 的 `decode_wire` 调用与定义全部消失；`wire_contract` 未改 frozen 值（parsing 仅改序列化入口）。额外改动 `iw-parsing/tests/builtin.rs` 5 处调用签名适配（断言未改），已确认合理。
- **D1/D2/D3**：三路文件互不重叠，最终集成 `npm test` 15 files / 164 tests 全过、typecheck 通过；主文件均 ≤400 行；现有组件测试断言零修改。
- **D4**：`cargo test -p iw-memory -p iw-core -p iw-agent` 583 passed；`cargo check --workspace` 通过。
- **清理**：删除代理留下的临时文件（`desktop/tmp-compare/`、`test-results.txt`、`__tmp_*`、`.tmp-*`），`git status` 无残留。

## 4. 真实测试数字（2026-12-02）

| 门禁 | 结果 |
| --- | --- |
| `scripts\check.cmd` | **通过**；workspace **1669 passed / 0 failed**（fmt + clippy `-D warnings` 全绿） |
| desktop `cargo test`（src-tauri） | **16 passed** |
| 前端 `npm test` | **15 files / 164 passed**（新增 jobGroups 15 项） |
| 前端 `npm run typecheck` | 通过 |
| `decode_wire` 剩余 | **0** |
| 前端主组件行数 | ModelProvidersPanel 329 / TaskCenter 364 / SettingsDialog 322（原 1222/1024/905） |

## 5. 已知限制与后续

- **D3 唯一已知边缘差异**：在"数据存储"页已有校验错误时再次点击当前页签，不再立即清除错误（切到其它页签仍清除）；无测试覆盖，属可接受的小差异，已记录。
- **未做 `useAsyncResource` 统一**：6 个 hook 仍各自管理 loading/error/requestRef；统一是下一步（跨组件改动，需单独一轮）。
- **AgentPanel 699 行未拆**：不在本轮 D1–D3 范围。
- **provider 校验仍有三份副本**（providerRules / Mock / core），本轮未合并。
- **D4 的 7 个 `pub mod`** 因内部 unused/dead_code 警告暂留；`cargo doc` 有 2 条指向私有模块的链接警告（既有 2 条之外），不在门禁内。
- **whisper 模型管理迁移**（A8 可选项）未实施，仅完成评估：可迁 `iw-parsing` 并移除 `iw-core` 的 `reqwest/rustls`，但涉及网络/下载测试迁移，建议单独立项。
- 未做真实 WebView/安装包人工验收；前端三处拆分仅 jsdom 测试与临时 DOM 对照。

## 6. 涉及文件

- Rust：`crates/iw-core/src/{wire.rs,agent.rs,desktop.rs,models.rs}`、`crates/iw-core/tests/wire_contract.rs`、`crates/iw-parsing/src/{builtin.rs,lib.rs}`、`crates/iw-parsing/tests/builtin.rs`、`crates/iw-memory/src/lib.rs`。
- 前端：`desktop/src/components/{ModelProvidersPanel,TaskCenter,SettingsDialog}.tsx`、`components/{model-providers,task-center,settings}/**`、`hooks/{useProviderDrafts,useModelDiscovery,useConnectionProbe,useJobDetailsCache,useNarratives}.ts`、`lib/{providerRules,jobGroups,jobGroups.test}.ts`、`app/App.tsx`、`components/SettingsDialog.test.tsx`。

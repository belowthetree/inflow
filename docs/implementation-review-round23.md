# 实施记录：Phase 3 收尾（2026-12）

> 背景见 [`architecture-review-2026-12.md`](architecture-review-2026-12.md) §4 Phase 3；D1–D4 见 [`implementation-review-round22.md`](implementation-review-round22.md)。
> 本轮完成 **E1 异步 hook 统一**、**E2 AgentPanel 拆分**、**E3 provider 前端校验去重**，并给出 **whisper 模型管理迁移评估**。

## 1. 交付

### E1：异步 hook 统一（`useAsyncResource.ts` 219 行）

- 新增 `useRequestGuard`（`next`/`isCurrent`/`invalidate`）、`useAsyncResource<T>`（data/state/error/load/refresh，支持 enabled、pollMs、keepStateWhileLoading、关闭作废）、`useSaveAction`（saving + `describeError` + 失败重抛）。
- 6 个数据 hook 全部改用 guard；`useParsingSettings`、`usePipelineSettings`（view+model）、`useProviderStorageSettings`（modelSettings+storage）的 load 与 save 迁移到共享 hook；`useWhisperModel` 的 load 迁移、下载轮询/busy/notice 原样；`useLibrary`/`useJobs` 只替换 guard（选择/轮询/mock 分支复杂）。
- 逐字比对 6 个 `*Controller`/`*State` 声明与 HEAD 一致；净 **−78 行**（+219 / −297），删除约 100 行序号/错误/saving 样板；新增 9 项共享 hook 测试。
- 已知差异：loader 用 ref 取最新值，`bridge` 引用变化不再自动重读（bridge 是模块级单例，无测试依赖该行为）。

### E2：AgentPanel 拆分（699 → 185 行）

- 新增 `components/agent-panel/{AgentMessageList,AgentComposer,AgentHistoryPanel}.tsx`、`hooks/useAgentStream.ts`（291）、`hooks/useAgentHistory.ts`（131）、`lib/agentText.ts`（121）。
- 120ms 轮询、迟到事件/结果丢弃并对迟到 run 发 `agentCancel`、停止保留部分文本、历史切换先停止、`sessionId` 复用与新对话重置等语义保持；`AgentPanel.test.tsx` 10 项断言未改。

### E3：provider 前端校验去重

- `providerRules.ts` 新增 `validateProviderInputs(providers, activeProvider)`：id 形状/唯一、model 非空、model 属于 enabled 列表、非 ollama 需 Base URL、活动提供商与列表一致；`validateDrafts` 改为 `toProviderInputs` → `validateProviderInputs`。
- `MockDesktopBridge.saveModelProviders` 删除 40 行内联校验，改为 5 行调用；错误文案沿用 Mock 原文（面板原「至少需要一个模型。」统一为「还没有模型。」，该文案无测试断言）。
- 已知边缘变化：面板草稿「model 非空但启用列表全空」现在按保存载荷语义通过（`enabledModels=[model]`），旧实现会报错；面板空显示名时错误文案由 id 改为种类文案。

## 2. whisper 模型管理迁移评估（仅评估，未实施）

- 现状：`iw-core/src/models.rs`（1812 行）承担 whisper 模型目录、下载/续传/SHA1、导入、状态与设置写回；`iw-core` 因此保留 `reqwest`/`rustls`。
- 候选方案：整体迁入 `iw-parsing`（它已拥有 ASR/whisper 适配），以 `ModelAcquirer` 端口注入，`iw-core` 只做组合与 DTO 映射；或独立 `iw-model-store` crate。
- 收益：`iw-core` 去掉网络依赖、facade 更薄；`models.rs` 与「数据模型」的命名混淆消失。
- 成本/风险：20 项下载/导入测试与本地 HTTP 夹具需迁移；`WhisperModelStatus` DTO 与解析设置写回跨层；`iw-parsing` 会新增 reqwest/rustls 依赖与网络代码，与其"纯解析"定位冲突，需要先定义端口边界。
- 结论：**暂不实施**。建议单独立项（端口 + 依赖迁移 + 20 项测试搬迁），避免与当前优化批次耦合。

## 3. 门控审查结论

- E1：6 个 controller 声明逐字一致；现有 hook 测试（useJobs/usePipelineSettings）断言未改；新增共享 hook 测试 9 项。已知差异（bridge 引用重读）为可接受。
- E2：AgentPanel props/导出/DOM 未变；测试文件未改；流式与历史状态机迁移到 hook 后由原 10 项测试覆盖。
- E3：规则合并为一份，Mock 文案逐字对照；两处已知边缘变化记录在案（草稿 enabled 列表、空显示名文案），核心仍是最终权威。
- 临时对照脚本/文件已清理，`git status` 无 `tmp` 残留。

## 4. 真实测试数字（2026-12-02）

| 门禁 | 结果 |
| --- | --- |
| `scripts\check.cmd` | **通过**；workspace **1669 passed / 0 failed**（本轮无 Rust 改动） |
| 前端 `npm test` | **16 files / 173 passed**（+9 useAsyncResource 测试） |
| 前端 `npm run typecheck` | 通过 |
| 桌面 Rust | 16 passed（未改） |

对比 round22：前端 15/164 → **16/173**；三个巨型组件行数：AgentPanel 699→185，ModelProvidersPanel 329，TaskCenter 364，SettingsDialog 322。

## 5. 剩余与建议

- `AgentPanel` 已拆分，但 `useAgentStream` 291 行仍可在后续按「发送/轮询/取消」再分。
- `useAsyncResource` 的 `pollMs`/`keepStateWhileLoading` 目前仅测试覆盖，生产未使用；后续可让 `useJobs`/`useWhisperModel` 也迁移，减少两处手写轮询。
- provider 校验只剩前端一份 + 核心权威；`MockDesktopBridge` 与面板共享 `validateProviderInputs`。
- whisper 迁移按 §2 结论暂缓。
- 未做真实 WebView/安装包人工验收；组件拆分以 jsdom 测试与静态 DOM 比对为准。

## 6. 涉及文件

- 前端：`desktop/src/hooks/{useAsyncResource.ts,useAsyncResource.test.tsx,useJobs,useLibrary,useParsingSettings,usePipelineSettings,useProviderStorageSettings,useWhisperModel,useAgentStream,useAgentHistory}.ts(x)`、`desktop/src/components/AgentPanel.tsx`、`components/agent-panel/**`、`lib/{agentText,providerRules}.ts`、`bridge/MockDesktopBridge.ts`。
- 文档：`docs/modules/desktop-ui.md`、`docs/README.md`、`docs/implementation-plan.md`、`docs/architecture-review-2026-12.md`、本文件。

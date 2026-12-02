# 模块：桌面界面（desktop-ui）

> 代码位置：`desktop/src/`
> 相关设计：[界面/提供商/存储重设计](../ui-provider-storage-redesign.md)、[Rust 核心重写](../rust-core-rewrite-plan.md) §8 M7、[第十六轮审查](../implementation-review-round16.md)、当前契约 [`../desktop-contract.md`](../desktop-contract.md)
> 状态：**2026-12-01 任务卡片按条目聚合、详情模态窗含叙事；任务流水线设置新增流水线模型选择；信息卡片支持删除**。设置包含模型/存储/解析/流水线四组；任务卡片聚合解析/嵌入/流水线任务，模态窗展示阶段结果、错误、日志与该条目的叙事。全部读写仍经 `DesktopBridge`，Mock 不持久化。

## 职责与边界

- 负责主窗口界面：左侧导航两个页签（`Agent 对话` / `文件检索`）、侧栏底部的任务中心与设置、底部运行模式自述。
- 负责悬浮球窗口（`floating.html`）：点击唤起主窗口、原生拖动、展开快速收入面板、接收文件投放。
- 负责界面状态机（空/加载/错误/重试/选中）、错误如实呈现、轮询与取消；所有数据读写只经 `DesktopBridge`。
- 明确不负责：不访问 SQLite、不调用 Python、不直接读写本机文件（只使用拖放/文件选择器给出的绝对路径）、不发网络请求；检索、解析、分类、Agent 编排、模型调用与密钥存储都在核心。
- Mock 与真实桥接的边界：浏览器与 Vitest 使用纯内存 `MockDesktopBridge`（`info.persistence=false`，界面必须显示开发模式横幅并禁止暗示已落盘）；Tauri WebView 使用 `TauriDesktopBridge`，连接失败即抛错，不得显示伪造的“已保存”。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `desktop/src/main.tsx` | 主窗口入口：`createDesktopBridge({ seedMockData: true, mockLatencyMs: 140 })`，StrictMode 挂载 `App` |
| `desktop/src/floating.tsx` | 悬浮球入口：`seedMockData: false`，Mock 下用 `window.open` 实现“打开主窗口” |
| `desktop/src/app/App.tsx` | 主布局：页签、任务中心/设置开关、文件选择、引用跳转、拖放回调 |
| `desktop/src/components/AgentPanel.tsx` | Agent 面板组合（185 行）；消息列表/输入区/历史面板在 `components/agent-panel/`，流式与历史状态在 `hooks/useAgentStream.ts`、`useAgentHistory.ts`，文案纯函数在 `lib/agentText.ts` |
| `desktop/src/components/CaptureComposer.tsx` | 文本快速收入表单（标题可空、Ctrl+Enter 提交、保存反馈） |
| `desktop/src/components/ItemList.tsx` | 条目列表：骨架屏、空态、无结果、选中态、标签与摘要、卡片删除按钮/内联确认/真实错误 |
| `desktop/src/components/ItemDetail.tsx` | 详情：正文、修订、类别/格式/标签、来源（本机路径默认折叠） |
| `desktop/src/components/SearchField.tsx` | 搜索框与清除按钮 |
| `desktop/src/components/TaskCenter.tsx` | 任务中心对话框（364 行）：按条目聚合任务卡、类型徽标与聚合状态、筛选、批量取消/重试、详情模态窗（含该条目的叙事列表）；纯分组逻辑在 `lib/jobGroups.ts`，缓存/叙事在 `hooks/useJobDetailsCache.ts`、`useNarratives.ts`，子组件在 `components/task-center/` |
| `desktop/src/components/JobDetailsPanel.tsx` | 任务状态/错误、流水线 attempt/工序结果、阶段与全局日志、读取失败重试 |
| `desktop/src/components/SettingsDialog.tsx` | 设置对话框（322 行）：模型提供商 / 数据存储 / 解析引擎 / 任务流水线四分组；props 为 `parsing/models/storage/pipeline` 四个 controller 对象，分区组件在 `components/settings/` |
| `desktop/src/components/PipelineSettingsPanel.tsx` | 流水线模型下拉（已配置 provider+model）、按核心 definitions 渲染工序卡片与动态选项，草稿校验、保存与真实错误 |
| `desktop/src/components/ModelProvidersPanel.tsx` | 提供商卡片、编辑器、模型行、获取模型、测试连接、保存与撤销（329 行）；规则在 `lib/providerRules.ts`，草稿/发现/探测在 `hooks/useProviderDrafts.ts`、`useModelDiscovery.ts`、`useConnectionProbe.ts`，子组件在 `components/model-providers/` |
| `desktop/src/components/DevModeBanner.tsx` | `persistence=false` 时显示开发模式横幅 |
| `desktop/src/components/ErrorNotice.tsx` | 通用错误块，可选重试 |
| `desktop/src/components/EmptyState.tsx` | 通用空状态，可选操作按钮 |
| `desktop/src/floating/FloatingBall.tsx` | 悬浮球：唤起主窗口、拖动、快速收入面板、文件投放 |
| `desktop/src/hooks/useLibrary.ts` | 列表/搜索（180ms 防抖、上限 50）/选中详情/收入的轻量状态机 |
| `desktop/src/hooks/useJobs.ts` | 任务轮询（面板 1.5s、后台 4s）、状态计数、完成回调 |
| `desktop/src/hooks/usePipelineSettings.ts` | 设置打开时读取流水线视图与流水线模型（独立错误）、完整草稿保存、模型保存/清除、迟到读取失效与真实错误 |
| `desktop/src/hooks/useFileDrop.ts` | 监听 Tauri 拖放事件，逐个收入并提示结果 |
| `desktop/src/hooks/useAsyncResource.ts` | 共享异步原语：`useRequestGuard`（迟到响应作废）、`useAsyncResource`（data/state/error/load/refresh，可选轮询）、`useSaveAction`（saving + 错误文案 + 失败重抛） |
| `desktop/src/hooks/useAgentStream.ts`、`useAgentHistory.ts` | Agent 流式轮询/停止/迟到失效与历史会话加载/切换 |
| `desktop/src/hooks/useParsingSettings.ts` | OCR/ASR 设置读取、保存与引擎状态 |
| `desktop/src/hooks/useProviderStorageSettings.ts` | 多提供商设置、独立密钥、模型发现/连接测试、数据目录读写 |
| `desktop/src/bridge/DesktopBridge.ts` | 桌面唯一数据接口、`DesktopBridgeError`、稳定错误码、`describeError` |
| `desktop/src/bridge/types.ts` | `export * from "./generated"` 加纯界面常量（标签/预设）；数据字段禁止手写镜像 |
| `desktop/src/bridge/generated/` | `iw-core::dto` 经 ts-rs 生成的 TypeScript 类型（67 个文件：66 类型 + `index.ts`），禁止手改 |
| `desktop/src/bridge/MockDesktopBridge.ts` | 纯内存实现：演示条目、切片式流式运行、内存会话/提供商/目录 |
| `desktop/src/bridge/TauriDesktopBridge.ts` | `invoke` 调用同名命令，原样保留 `IwError` 稳定码并声明嵌入式能力边界 |
| `desktop/src/bridge/commandContract.test.ts` | 命令契约门禁：`lib.rs` 注册 ↔ `TauriDesktopBridge` 调用 ↔ `desktop-contract.md` §3 三集合相等（当前 39） |
| `desktop/src/bridge/createDesktopBridge.ts` | 按 `isTauriRuntime()` 选择 Tauri 或 Mock |
| `desktop/src/lib/fileDrop.ts` | `MAX_DROP_FILES = 20`、去重、逐个收入与错误汇总 |
| `desktop/src/lib/theme.ts` | 界面主题：`light`（焦糖暖纸）/ `dark`（暖夜），`data-theme` 属性 + localStorage `infoworld.theme`，纯界面偏好不经核心 |
| `desktop/src/lib/format.ts` | 时间格式化与 96 字摘要 |
| `desktop/src/platform/tauriWindow.ts` | 运行时判定、悬浮窗尺寸（96×96 / 372×324）、原生拖动 |
| `desktop/src/styles.css` | 全局样式（浅色主题、导航、卡片、悬浮球） |
| `desktop/src/test/setup.ts` | Vitest 初始化：jest-dom 匹配器与每例 `cleanup` |
| `desktop/src/test/bridgeStub.ts` | 完整 `DesktopBridge` 测试桩与默认设置 |

## 当前实现

### 界面结构与页签

- 2026-11-30 起界面采用新视觉：扁平化卡片式，浅色为「焦糖暖纸」（`#f5f1e9` 暖纸底 + `#c07f2e` 焦糖强调），深色为「暖夜」（`#161210` 暖棕黑 + `#d69a5b` 焦糖暖光），全部颜色经 CSS 变量与 `[data-theme="dark"]` 覆盖块驱动；侧栏由墨绿渐变改为浅色扁平面板。
- 主题切换：`lib/theme.ts` 读写 localStorage `infoworld.theme`（仅 `light`/`dark`，默认 light），`main.tsx` 与 `floating.tsx` 挂载前 `applyInitialTheme()` 防闪烁；`App` 侧栏底部有「深色模式/浅色模式」切换按钮（`aria-label` 随当前主题变化）。
- `App` 默认页签为 `agent`；两个 `role="tab"` 按钮（`workspace-tab-agent|library`）带 `aria-selected`、`aria-controls`，仅当前页签 `tabIndex=0`，方向键/Home/End 在 `handleTabKeyDown` 中切换并移动焦点。
- 两个面板用 `hidden` 隐藏而非卸载，因此切页签不会丢 Agent 会话状态。侧栏底部任务中心按钮用 `aria-haspopup="dialog"`，徽标优先显示进行中数量，其次失败数量；运行模式显示 `开发模式` / `本地核心` / `核心未连接`。
- 文件检索页顶部显示 `读取中` / `N 条匹配` / `N 条`；主区为“列表 + 详情”双栏，收入控件位于列表栏顶部。

### 文件收入与拖放

- 文本：`CaptureComposer` → `useLibrary.captureText` → 清空查询、新条目置顶、选中该条目并再读一次 `searchItems("")`；空文本在本地报错，Ctrl+Enter 提交。
- 文件选择：仅非 Mock 模式渲染“选择文件…”，点击后 `bridge.pickFiles()` → `fileDrop.capturePaths(paths)`，`picking` 期间按钮禁用。
- 拖放：`useFileDrop` 只在 `runtime === "tauri"` 时注册 `getCurrentWebview().onDragDropEvent`；`enter/over` 显示投放覆盖层，`drop` 后交给 `captureDroppedPaths` 逐个 `captureFile`。
- 收入成功后的联动（`App` 的 `useFileDrop` 回调）：刷新列表与任务、打开任务中心、切到文件检索页、选中首个条目，并在 2500ms 后再刷新列表与详情以显示解析正文；失败只显示首个错误，不会标记成功。
- `captureDroppedPaths` 去重空白路径、最多 20 个，逐文件计数 `captured/failed/skipped` 并返回 `firstError`；部分失败仍保留成功收入的结果。
- 删除：卡片右上角“删除条目”先进入内联确认（取消/确认删除），确认后 `useLibrary.deleteItem` → `deleteItem`；成功后重读当前搜索与列表，删除选中项时按既有规则回退到首条或空详情，失败在卡内显示真实错误并保留条目；整卡主体与删除按钮是兄弟按钮，避免嵌套交互。

### 条目详情

- `ItemDetail` 在类别之后、保存方式之前显示格式徽标：`formatLabel(item.format)` 命中固定中文标签（PDF/Word/Excel/PPT/HTML/Markdown/JSON/文本/图片/音频/视频），未知非空 token 转大写，缺省/`null`/空串不渲染；`.detail-format` 目前没有专属样式，视觉上仍是普通文本。
- 格式只在详情展示；列表卡片显示类型、时间、标题、摘要与标签，并新增删除入口。

### Agent 对话与流式

- `ask()` 先 `agentStart({ question, sessionId })`，再每 120ms 调 `agentEvents(runId, cursor)`；`text` 事件累加正文，`tool/start` 显示“正在检索本地信息…”等活动文案，`tool/end` 清除活动，`done` 时优先进累计文本、其次 `result.answer`，并按 `status` 兜底文案（`llm_unavailable` / `empty_reply` / `no_answer` / `cancelled`）。
- 停止：`stopActiveRun(true)` 递增 `requestRef`、调用 `agentCancel(runId)`、停止轮询，保留已收到文本并把消息标为 `cancelled`；组件卸载同样只取消运行、不再更新 React 状态。
- 输入：Enter 发送、Shift+Enter 换行、输入法合成期间不发送；`pending` 时发送按钮禁用且 `pendingRef` 阻止重复提交。
- 失败：保留已收文本、展示错误卡与“重试上一条问题”，重试不重复追加用户消息。
- 引用：点击引用调用 `App.openLibraryItem`，切到文件检索并打开详情；`useLibrary` 用 `pinnedIdRef` 允许引用目标超出当前 50 条列表。

### 历史会话

- 头部“历史会话”按钮带 `aria-expanded`，打开时 `listAgentSessions({ limit: 30, offset: 0 })`；点击面板外部或按 Escape 关闭。
- 选择会话：先 `stopActiveRun(false)`，再 `getAgentSession`，把消息映射为 `AgentMessage`（缺 `status` 时按是否有正文推断 `answered`），复用该 `sessionId` 继续提问；加载失败会重新展开面板并给出错误与重试。
- `新对话` 生成新的 `session-<uuid>`、清空消息与失败态；运行完成且历史面板打开时自动刷新列表。

### 任务中心

- `useJobs` 在面板关闭时每 4s、打开时每 1.5s 拉取 `listJobs({ limit: 100 })` 与 `jobCounts()`；`runtime !== "tauri"` 时不轮询，直接置 `ready` 且无任务。
- 仅在任务“首次观察之后由非 succeeded 变为 succeeded”时触发 `onSettled`（`App` 用它刷新列表与详情），首次看到的历史任务不触发。
- `TaskCenter` 按 `itemId` 聚合任务卡：同一条目的解析/嵌入/流水线/记忆任务合并为一张卡，类型徽标按最差状态着色、同类任务折叠 `×N`；`itemId` 为空的维护任务每个 job 单独成卡。组状态优先级 `running > queued > retry_wait > failed > cancelled > succeeded`，进度取组内平均，组内按 `updatedAt`/id 倒序、组间按最新更新时间倒序。
- 三个筛选（进行中/失败/全部，失败含 `cancelled`）按聚合组过滤；顶部五状态计数仍从 `jobCounts` 按任务计，footer 明示“同一条目的任务已合并为一张卡片”；进行中卡片可批量取消 active job，失败/已取消卡片可批量重试 retryable job。
- 点“详情”打开模态窗（`role="dialog"`）：左侧列出该条目全部任务（类型/状态/尝试/更新时间），右侧复用 `JobDetailsPanel` 展示选中任务详情；默认加载最新任务，按 jobId 缓存，加载/错误/重试沿用详情组件的 state；轮询刷新不清空模态窗，组从列表消失时自动关闭。
- Escape 两级关闭（先模态窗、再任务中心），遮罩点击分别关闭；打开聚焦关闭按钮、关闭回焦“详情”按钮。模态窗没有焦点陷阱（已知限制）。`itemId` 为空时卡片不显示“查看条目”。
- 详情只调用 `getJobDetails`，不重试任务、不执行模型；切换/关闭使迟到响应失效。
- 模态窗顶部新增“叙事”区：打开时按 `itemId` 调 `narrativesForItem`，展示该条目的叙事标题、用途、状态与成员数；空态提示需要允许云端、配置流水线模型并重跑流水线；读取失败可单独重试叙事，不重试任务。轮询刷新不清空；无 itemId 的维护任务提示“不属于信息条目”。

### 设置与模型提供商

- 四个分组（`model` / `storage` / `parsing` / `pipeline`，默认 `model`），键盘左右/上下/Home/End 切换；Mock 模式顶部固定提示“仅修改当前实例，不会写入磁盘”。
- 任务流水线页：顶部“流水线模型”下拉（已配置 provider+model，首项“跟随活动模型”），独立保存、只影响分类/叙事，不改变 Agent/问答活动模型；无模型时禁用并提示。其下是全局 enabled、按 definitions ordinal 排序的 Agent 分类/动态关联/叙事更新三张工序卡片、每工序启停和 options。boolean/integer/number/text 控件由核心 definition 驱动；草稿保存后使用核心返回视图，失败保留草稿和真实错误。空白/非法/非整数数字有字段级错误并阻止保存，不回退默认值；范围与业务规则仍由核心校验。
- 全局停用语义是之后任务记录 no_work、不执行工序；不删除历史运行、关系或叙事。设置内容在固定窗口内部滚动。
- 数据存储：展示活动目录、默认目录、配置目录与来源标签（显式 CLI 参数/环境变量覆盖/已保存设置/默认目录）；`canUpdate=false` 时禁用输入并解释是被 `--data-dir` 还是 `INFOWORLD_DATA_DIR` 锁定；保存提示重启生效、不迁移不删除。
- 模型提供商：卡片显示名称、kind、密钥状态圆点、当前标记与“编辑/设为当前/删除”；删除需内联确认。添加支持预设（OpenCode Go / OpenAI 兼容 / Ollama）或自定义，添加后进入编辑。
- 编辑器：显示名称、Base URL、Key 环境变量、Key（password 输入 + 显示/隐藏，注明留空保留、显式清除才删除）、模型行（单选当前模型、删除后回退到剩余首个）、“获取模型”（候选搜索 + 复选 + 全选/清空/添加所选）、“测试连接”、“撤销修改”；OpenCode Go 端点不匹配时提示并可“改用 Go 端点”。
- 保存顺序：`saveModelProviders(providers, activeProvider)` → 对有草稿密钥或清除标记的提供商逐个 `updateModelProviderKey` → 用最后一次响应刷新草稿；成功提示“密钥不包含在任何读取响应中”。
- 解析引擎：OCR（`auto`/`windows`/`tesseract`/`off`）与 ASR（`auto`/`off`/`whisper_cpp`），保存后重新读取 `parsing_status` 展示引擎可用性。2026-11-30 起已删除 faster-whisper 安装文案和纯 UI 模型输入；核心九字段 DTO 仍原样保存，不再展示废弃引擎作为可用能力。
- whisper 模型区提供状态、档案下载/取消/进度、导入本地文件与指定路径；只显示文件名/大小/可用性，不显示本机绝对路径。

### 桥接接口与实现选择

- `createDesktopBridge` 以 `"__TAURI_INTERNALS__" in window` 判定：Tauri 用 `TauriDesktopBridge`，否则 `MockDesktopBridge`（默认 `seed: true`、`latencyMs: 120`）。
- `DesktopBridge` 共有 39 个方法（37 数据 + 2 窗口），全部异步，失败抛 `DesktopBridgeError`。新增 `getPipelineSettings`/`updatePipelineSettings`/`getJobDetails`/`narrativesForItem`/`getPipelineModel`/`updatePipelineModel`/`deleteItem`；错误码原样透传，不在 UI 层伪造默认设置或任务日志。
- Mock：内存条目与会话；`agentStart` 把演示回答切成最多 8 段 `text` 事件并前置两个 `tool` 事件，每次 `agentEvents` 最多返回 5 条；未知运行抛 `not_found`；`captureFile`、任务与文件选择器明确拒绝或返回空；数据目录固定为 `mock://memory/infoworld`，更新只改 `configuredDataDir` 并置 `restartRequired`。
- Tauri：`invoke(command, args)` 同名转发到进程内 `IwCore`，不再启动 Python sidecar 或使用命名管道。全部 37 个数据方法使用 generated DTO 直连核心，`pickFiles`/`openMainWindow` 保留为纯窗口能力。结构化非空 code 原样保留，空 code 回退 `core_error`，非结构化异常归 `core_unavailable`；`info` 声明 `storage: "local-core"`、`persistence: true`。

## 不变量与安全约束

- Mock 必须可识别且不持久化：`info.persistence=false` 时主窗口显示 `DevModeBanner`、悬浮球提示“数据仅保存在当前窗口内存”、设置页显示 Mock 提示；Mock 不写磁盘、不发 IPC。
- 密钥只写不读：`ModelProviderSettings` 没有任何密钥字段，界面只读取 `apiKeyConfigured` / `apiKeySource`；草稿 Key 仅存在于组件内的 `apiKeyDraft`，只作为 `listModels` / `testModel` / `updateModelProviderKey` 的入参发送，任何读取响应都不回传密钥。
- 不伪造成功：核心/连接错误一律抛出并展示；收入成功文案区分“已保存”与“开发模式，仅当前会话”。
- 本机路径：只接受拖放或文件选择器给出的绝对路径，界面不提供目录、通配符或任意路径输入；`ItemDetail` 只对 `file` 来源默认折叠本机路径，`text` 的 `inline:` 地址不渲染。
- 收入失败不丢条目：解析任务失败时条目与来源仍可列出与查看，任务中心显示稳定错误码。
- 旧请求必须失效：卸载、新对话、切换历史会话都先递增 `requestRef` 并取消运行，避免旧回答或旧列表写入新状态。

## 已知限制

- 任务中心聚合卡片与详情模态窗已通过 Vitest/typecheck/build，但**真实 Tauri WebView 的视觉布局、左右栏滚动、深色主题与 820px/84vh 尺寸未验收**；Mock 没有后台任务，真实核心数据下的批量操作也未在 GUI 验收。模态窗没有焦点陷阱。真实模型的分类/叙事质量未验证。
- M7 已在隔离目录真实 GUI 验收文本/文件收入、默认 Worker、Agent 流式/历史、设置与稳定错误码；真实大模型下载/推理未在 GUI 中验收，安装包（NSIS/MSI）与干净机器验收由 M8 继续。
- 非 Windows 平台只保证核心可编译；桌面窗口能力（文件选择器、悬浮球、拖放）只有 Windows 实现验证。
- 高 DPI/多显示器下的透明悬浮窗、强制退出兜底未验证（`desktop/README.md`）。
- 与设计差异：Agent 输入区文案曾写“本轮对话不保存聊天历史”，而历史会话已由核心持久化并可列出/续聊；M7 界面已接历史会话，文案以实际组件为准。
- Mock 无文件收入、无后台任务、无真实模型调用：相关按钮在 Mock 下隐藏或明确拒绝，不能据此判断真实链路。
- 解析正文的自动出现依赖收入后固定的 2500ms 延时与 1.5s/4s 轮询，大文件或慢引擎下的实际时序未验证。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `desktop/src/app/App.test.tsx` | 开发模式横幅与空状态、收入后进列表/详情、关键词过滤与清除、列表错误重试、首次加载骨架、选择文件收入 + 任务中心 + 三组设置、页签键盘切换与 `aria` 关联、引用跳转与超出 50 条的引用目标、卡片删除确认/取消/选中项回退/失败保留 |
| `desktop/src/components/AgentPanel.test.tsx` | Enter/Shift+Enter 与流式期防重复、工具活动与逐段文本、引用补齐与打开、停止保留文本、启动失败与重试不重复用户消息、`answer=null` 的诚实文案、历史展开/切换/续聊、历史空/失败/重试、切换会话先停止、会话 ID 复用与新对话重置 |
| `desktop/src/components/ModelProvidersPanel.test.tsx` | 卡片/密钥状态/当前标记、模型行与 Base URL 后整表保存、切换活动提供商、删除确认、添加预设、获取模型后勾选加入、测试连接成功与真实错误、新 Key 在保存提供商之后写入、Go 端点提示与一键切换、撤销修改、读取失败重试 |
| `desktop/src/components/SettingsDialog.test.tsx` | 四分组与键盘、模型/存储/解析错误、流水线模型下拉独立保存/清除/无选项/错误、流水线工序显示/启停/选项保存、后端错误、空白/非法数字阻止保存 |
| `desktop/src/components/TaskCenter.test.tsx` | 聚合单卡/类型徽标/聚合进度、不同 item 与空 itemId 分卡、三筛选、批量取消/重试、模态窗默认最新任务/切换缓存/Escape 两级/遮罩、轮询保留模态窗、读取失败重试、组消失关闭、叙事加载/列表/空态/失败重试/切任务不重复/关闭后迟到丢弃 |
| `desktop/src/hooks/usePipelineSettings.test.tsx` | 打开读取、模型读取失败隔离、保存后使用核心视图、模型保存成功/失败/保存中抑制、失败与重试、迟到读取失效 |
| `desktop/src/components/ItemDetail.test.tsx` | 文本来源不显示 `inline:` 地址、文件路径默认折叠点击后展开、URL 显示完整地址、类别与标签、格式徽标（`format: "pdf"` → “PDF”） |
| `desktop/src/floating/FloatingBall.test.tsx` | 点击唤起主窗口、展开保存并提示仅内存、空内容报错与收起、核心未连接提示、面板内主窗口入口、球体拖放收入计数 |
| `desktop/src/hooks/useFileDrop.test.tsx` | 悬停显示投放层、拖入后逐个收入并回调、失败显示错误且不标记成功 |
| `desktop/src/hooks/useJobs.test.tsx` | 轮询到 succeeded 只触发一次 `onSettled`、读取失败保留错误且重试恢复 |
| `desktop/src/lib/fileDrop.test.ts` | 去重后按顺序逐个收入、单文件失败不影响其余并返回首个错误、数量上限与忽略数 |
| `desktop/src/bridge/MockDesktopBridge.test.ts` | 内存收入与标题推导、搜索与条数限制、返回副本与未知 id、空内容与实例隔离、`persistence=false`、宿主回调、拒绝文件收入、Agent 演示引用、流式游标/取消、会话落库与列表/详情、多提供商与独立密钥、校验、草稿获取/测试、目录只改待重启目标、非 Tauri 选择 Mock |
| `desktop/src/bridge/TauriDesktopBridge.test.ts` | generated `LibraryItem` 夹具校验、嵌入式运行说明与能力边界、收入/查询/详情及旧命令参数形状、`unsupported_operation`/`validation_error`/`secret_not_supported`/未来码原样透传、空 code 回退、普通异常 `core_unavailable` |

2026-12-01 主代理执行 `npm test`：**13 个测试文件 / 147 项全部通过**；`npm run typecheck` 与 `npm run build` 均通过（build 仅有既有 Tauri dynamic-import 警告）。第 18 轮的 115 项与 M7/M8 的 94 项及真实 GUI 历史结果见 [`../implementation-review-round17.md`](../implementation-review-round17.md)；任务中心聚合/模态窗/叙事、流水线模型下拉与卡片删除的真实 WebView 验收仍未执行。

## 变更记录

- 2026-12-02：架构优化 Phase 3 收尾：AgentPanel 699→185（拆 `components/agent-panel/` + `useAgentStream`/`useAgentHistory`/`agentText`）；6 个数据 hook 统一到 `useAsyncResource`/`useSaveAction`（净 −78 行，+9 共享 hook 测试）；provider 客户端校验合并为 `validateProviderInputs`，Mock 删除 40 行内联校验。涉及 `desktop/src/{components,hooks,lib,bridge}/**`；验证：`npm test` **16 files / 173 passed**、typecheck 通过；现有组件/hook 测试断言未改（E3 两处边缘文案/语义变化见 round23）。
- 2026-12-02：架构优化 Phase 3：ModelProvidersPanel 1222→329、TaskCenter 1024→364、SettingsDialog 905→322；新增 `components/{model-providers,task-center,settings}/**`、`lib/{providerRules,jobGroups}.ts` 与 5 个 hooks，TaskCenter 新增 15 项纯单测；SettingsDialog 的 25 个 flat props 归并为 `parsing/models/storage/pipeline` 四个 controller 对象，App 删除 24 条逐条转发。涉及 `desktop/src/{components,app,hooks,lib}/**`；验证：`npm test` **15 files / 164 passed**、typecheck 通过；现有组件测试断言未改（仅测试 props 构造适配）。
- 2026-12-02：架构优化 Phase 2 Batch B：Mock 的流水线工序定义与 whisper 目录改为读取核心导出的 fixture（`desktop/src/test/fixtures/{pipeline-definitions,whisper-catalog}.json`），删除 `MockDesktopBridge.ts` 约 90 行与 `types.ts` 约 45 行内联副本；`allow_cloud` 默认值随之修正为核实的 `true`，两处前端断言改为从 fixture 派生期望值。涉及 `desktop/src/bridge/{MockDesktopBridge.ts,MockDesktopBridge.test.ts,types.ts}`、`desktop/src/test/fixtures/**`、`desktop/src/components/SettingsDialog.test.tsx`；验证：`npm test` **14 files / 149 passed**、typecheck 通过；fixture 与核心逐字节一致性由 `cargo test -p iw-core` 的 `checked_in_core_fixtures_match_the_live_export` 保证。
- 2026-12-01：架构优化 Phase 0：新增 `desktop/src/bridge/commandContract.test.ts`，断言 `lib.rs` 的 `generate_handler!`、`TauriDesktopBridge.ts` 的 `invoke` 与 `docs/desktop-contract.md` §3 三份命令清单逐项相等（当前 39）。涉及 `desktop/src/bridge/commandContract.test.ts`；验证：`npm test` **14 files / 149 passed**、typecheck 通过。
- 2026-12-01：信息卡片新增删除按钮与内联确认；`useLibrary.deleteItem` 成功后重读列表并回退选中项，失败卡内显示真实错误；卡片主体与删除按钮改为兄弟按钮避免嵌套。桥接增至 39 方法与 68 个 generated 文件。涉及 `desktop/src/{app,components,hooks,bridge,test}/**`、`styles.css`；验证：`npm test` **13 文件 / 147 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-12-01：任务详情模态窗新增“叙事”区（按 item 读取 NarrativeSummary，空态/加载/错误重试，轮询不清空）；任务流水线设置新增“流水线模型”下拉（从已配置 provider+model 选择，跟随活动模型为默认，独立保存）；桥接增至 38 方法与 67 个 generated 文件；文案统一“进行中/条目”。涉及 `desktop/src/{app,components,hooks,bridge,test}/**`、`styles.css`；验证：`npm test` **13 文件 / 141 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-12-01：任务中心改为按条目聚合任务卡（解析/嵌入/流水线/记忆维护，类型徽标折叠 `×N`，聚合状态/进度、批量取消/重试），详情从卡内内联改为模态窗（全部任务列表 + 复用 JobDetailsPanel，按 jobId 缓存，Escape 两级关闭，轮询不清空）；顶部任务计数与 footer 明示聚合口径。涉及 `desktop/src/components/{TaskCenter,TaskCenter.test}.tsx`、`desktop/src/styles.css`；验证：`npm test` **13 文件 / 120 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-11-30：新增“任务流水线”设置页签、按 definitions 渲染的工序启停/动态选项、字段级数字校验，以及任务卡片的结果/错误/日志详情；新增 usePipelineSettings 与 JobDetailsPanel，清理 faster-whisper 过期文案。涉及 `desktop/src/{app,components,hooks}/`、`styles.css`；验证：**13 文件 / 115 passed**，typecheck/build 通过；真实 WebView 未验证。
- 2026-11-30：设置对话框改为固定尺寸 860×620（`width: 860px; height: 620px`，`max-width/max-height` 兜底小窗口；≤620px 窄屏仍全屏），避免内容高度变化导致弹窗跳动。涉及 `desktop/src/styles.css`；验证：`npm test` → **12 文件 / 94 项全过**，typecheck/build 通过。
- 2026-11-30：设置对话框页签由顶部横排改为左侧竖排（`settings-body` 横向 flex 容器：左列 `settings-tabs` 竖排页签，`aria-orientation="vertical"`，键盘导航不变；右列 `settings-main` 承载 mock 提示与 `settings-content`），≤620px 窄屏自动回退为顶部横排。涉及 `desktop/src/components/SettingsDialog.tsx`、`desktop/src/styles.css`；验证：`npm test` → **12 文件 / 94 项全过**，`npm run typecheck`、`npm run build` 通过；因用户正运行 `tauri:dev` 占用 dev 服务器与文件锁，可视化截图未重跑，请在应用内打开设置确认。
- 2026-11-30：新 UI 落地——styles.css 全面改为「焦糖暖纸」浅色 + 新增「暖夜」深色主题（`[data-theme="dark"]` 覆盖块），侧栏由墨绿渐变改浅色扁平面板，悬浮球/任务中心/设置/标签组同步换色并去除大渐变；新增 `lib/theme.ts`（localStorage `infoworld.theme`，两个入口挂载前应用）与 `App` 侧栏主题切换按钮。涉及 `desktop/src/styles.css`、`desktop/src/lib/theme.ts`、`desktop/src/app/App.tsx`、`desktop/src/main.tsx`、`desktop/src/floating.tsx`；验证：`npm test` → **12 文件 / 94 项全过**、`npm run typecheck` 与 `npm run build` 通过，Vite 预览双主题 Edge 截图人工核对（`docs/ui-app-shot-{light,dark}.png`）。注：styles 重写曾派发子代理（t1-styles）两次均无声失败且无改动，最终由主代理直接完成。
- 2026-11-29：新增新 UI 视觉方向的可交互网页演示（扁平化卡片式设计：浅色=柔和温暖的笔记本暖纸色调，奶茶/焦糖/陶土三种强调色可切换；深色=暖调「深夜咖啡」。功能与现版一致：Agent 对话/文件检索/任务中心/设置/悬浮球），仅供设计评审，未改动 `desktop/src/`。验证：Edge 无头截图人工核对四个主题视图（奶茶/焦糖/陶土/暖夜）。注：演示文件 `docs/ui-redesign-demo.html` 与对比截图在新 UI 落地后已删除（2026-11-30）。
- 2026-11-29：M7 完成全页面生成类型接线（任务、Agent 流式/历史、模型提供商、whisper 模型、存储/解析设置）并保留 Mock 边界；M8 T1 按当前实现修正桥接方法数、命令清单与 Python/unsupported 过期表述。涉及 `desktop/src/bridge/**`、`desktop/src/components/**`、`desktop/src/hooks/**`；验证：前端 **94 passed / 12 files**，typecheck/build 通过，真实 GUI 见 round16。
- 2026-11-28：本轮桌面 DTO 改为 re-export `ts-rs` 产物，Tauri 桥接声明嵌入式单核心并原样透传稳定领域码，未移植 21 个数据方法明确 `unsupported_operation`。涉及 `desktop/src/bridge/{types.ts,DesktopBridge.ts,TauriDesktopBridge.ts,TauriDesktopBridge.test.ts}` 与 `desktop/src/bridge/generated/`；验证：**12 文件 / 86 passed**，typecheck/build 通过，隔离 WebView 重启竖切通过。
- 2026-11-28：条目详情增加格式徽标与 `formatLabel` 映射，`LibraryItem` 增加可选 `format`；Mock 种子与文本收入补格式；涉及 `desktop/src/bridge/types.ts`、`desktop/src/components/ItemDetail.tsx`、`desktop/src/bridge/MockDesktopBridge.ts`；验证：`npm test -- --configLoader runner --pool=threads` → 12 个文件 / 85 项通过，`npm run typecheck` 通过。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

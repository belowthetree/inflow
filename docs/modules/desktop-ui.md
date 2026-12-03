# 模块：桌面界面（desktop-ui）

> 代码位置：`desktop/src/`
> 相关设计：[界面/提供商/存储重设计](../ui-provider-storage-redesign.md)、当前契约 [`../desktop-contract.md`](../desktop-contract.md)
> 状态：**2026-12-02 文件检索已按确认原型落地全部/分类/叙事三视图**；分类使用核心真实计数与存储阶段过滤，叙事读取最近 200 条本地索引并可打开成员原文。悬浮球改为实心纸质圆圈（`PaperRing`），移除「+」与快速收入面板，浮窗固定 96×96。任务中心、设置、删除与引用跳转保留；全部读写仍经 `DesktopBridge`，Mock 不持久化。

## 职责与边界

- 负责主窗口界面：左侧导航两个页签（`Agent 对话` / `文件检索`）、侧栏底部的任务中心与设置、底部运行模式自述。
- 负责悬浮球窗口（`floating.html`）：一枚实心纸质圆圈，点击唤起主窗口、原生拖动、接收文件投放；不再提供「+」快速收入面板。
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
| `desktop/src/components/SettingsDialog.tsx` | 设置对话框：模型提供商 / 数据存储 / 解析引擎 / 向量检索 / 任务流水线五分组；props 为 `parsing/models/storage/embedding/pipeline` 五个 controller 对象，分区组件在 `components/settings/` |
| `desktop/src/components/settings/EmbeddingSettingsSection.tsx` | 向量检索分区：外部提供商表单、内置模型卡片（下载/取消/进度/校验/删除/使用）、推理设备（自动/仅 CPU）与运行设备/回退原因、向量状态与重建 |
| `desktop/src/hooks/useEmbeddingSettings.ts` | 向量页读取、保存、下载进度轮询/取消、删除/校验、重建与迟到响应失效 |
| `desktop/src/components/PipelineSettingsPanel.tsx` | 流水线模型下拉（已配置 provider+model）、按核心 definitions 渲染工序卡片与动态选项，草稿校验、保存与真实错误 |
| `desktop/src/components/ModelProvidersPanel.tsx` | 提供商卡片、编辑器、模型行、获取模型、测试连接、保存与撤销（329 行）；规则在 `lib/providerRules.ts`，草稿/发现/探测在 `hooks/useProviderDrafts.ts`、`useModelDiscovery.ts`、`useConnectionProbe.ts`，子组件在 `components/model-providers/` |
| `desktop/src/components/DevModeBanner.tsx` | `persistence=false` 时显示开发模式横幅 |
| `desktop/src/components/ErrorNotice.tsx` | 通用错误块，可选重试 |
| `desktop/src/components/EmptyState.tsx` | 通用空状态，可选操作按钮 |
| `desktop/src/floating/FloatingBall.tsx` | 悬浮球：纸质圆圈外观、唤起主窗口、拖动、文件投放（拖入时显示纸签「松开收入」） |
| `desktop/src/floating/PaperRing.tsx` | 悬浮球外观：11 条纸带绕心互压、全封闭无孔，固定种子生成 SVG，纸纹/手撕边/压叠投影均为 SVG 滤镜；每条纸带带拉扯参数（幅度/延迟/转向），深浅主题各一套纸色 |
| `desktop/src/hooks/useLibrary.ts` | 全部/分类/叙事视图、类别过滤、列表/搜索（180ms 防抖、上限 50）/选中详情/收入状态机；引用与收入回全部视图 |
| `desktop/src/hooks/useLibraryCollections.ts` | 分类计数与最近 200 条叙事资源；按文件页/叙事视图启停，独立错误、刷新与迟到响应失效 |
| `desktop/src/components/library-workspace/` | `LibraryPage` 三视图组合与收入抽屉、`CategorySidebar` 分类栏、`NarrativeBrowser` 叙事卡片/详情/成员读取、`libraryLabels.ts` 文案过滤 |
| `desktop/src/library-workspace.css` | 文件检索独立样式：分类三栏、全部/叙事两栏、深色主题、1100–560px 响应式与 reduced-motion |
| `desktop/src/hooks/useJobs.ts` | 任务轮询（面板 1.5s、后台 4s）、状态计数、完成回调 |
| `desktop/src/hooks/usePipelineSettings.ts` | 设置打开时读取流水线视图与流水线模型（独立错误）、完整草稿保存、模型保存/清除、迟到读取失效与真实错误 |
| `desktop/src/hooks/useFileDrop.ts` | 监听 Tauri 拖放事件，逐个收入并提示结果 |
| `desktop/src/hooks/useAsyncResource.ts` | 共享异步原语：`useRequestGuard`（迟到响应作废）、`useAsyncResource`（data/state/error/load/refresh，可选轮询）、`useSaveAction`（saving + 错误文案 + 失败重抛） |
| `desktop/src/hooks/useAgentStream.ts`、`useAgentHistory.ts` | Agent 流式轮询/停止/迟到失效与历史会话加载/切换 |
| `desktop/src/hooks/useParsingSettings.ts` | OCR/ASR 设置读取、保存与引擎状态 |
| `desktop/src/hooks/useProviderStorageSettings.ts` | 多提供商设置、独立密钥、模型发现/连接测试、数据目录读写 |
| `desktop/src/bridge/DesktopBridge.ts` | 桌面唯一数据接口、`DesktopBridgeError`、稳定错误码、`describeError` |
| `desktop/src/bridge/types.ts` | `export * from "./generated"` 加纯界面常量（标签/预设）；数据字段禁止手写镜像 |
| `desktop/src/bridge/generated/` | `iw-core::dto` 经 ts-rs 生成的 TypeScript 类型（69 个文件：68 类型 + `index.ts`），禁止手改；含 `CategorySummary` |
| `desktop/src/bridge/MockDesktopBridge.ts` | 纯内存实现：演示条目、切片式流式运行、内存会话/提供商/目录 |
| `desktop/src/bridge/TauriDesktopBridge.ts` | `invoke` 调用同名命令，原样保留 `IwError` 稳定码并声明嵌入式能力边界 |
| `desktop/src/bridge/commandContract.test.ts` | 命令契约门禁：`lib.rs` 注册 ↔ `TauriDesktopBridge` 调用 ↔ `desktop-contract.md` §3 三集合相等（当前 41） |
| `desktop/src/bridge/createDesktopBridge.ts` | 按 `isTauriRuntime()` 选择 Tauri 或 Mock |
| `desktop/src/lib/fileDrop.ts` | `MAX_DROP_FILES = 20`、去重、逐个收入与错误汇总 |
| `desktop/src/lib/theme.ts` | 界面主题：`light`（焦糖暖纸）/ `dark`（暖夜），`data-theme` 属性 + localStorage `infoworld.theme`，纯界面偏好不经核心 |
| `desktop/src/lib/format.ts` | 时间格式化与 96 字摘要 |
| `desktop/src/platform/tauriWindow.ts` | 运行时判定与原生拖动（浮窗固定 96×96，不再改尺寸） |
| `desktop/src/styles.css` | 全局样式（浅色主题、导航、卡片、悬浮球） |
| `desktop/src/test/setup.ts` | Vitest 初始化：jest-dom 匹配器与每例 `cleanup` |
| `desktop/src/test/bridgeStub.ts` | 完整 `DesktopBridge` 测试桩与默认设置 |

## 当前实现

### 界面结构与页签

- 2026-11-30 起界面采用新视觉：扁平化卡片式，浅色为「焦糖暖纸」（`#f5f1e9` 暖纸底 + `#c07f2e` 焦糖强调），深色为「暖夜」（`#161210` 暖棕黑 + `#d69a5b` 焦糖暖光），全部颜色经 CSS 变量与 `[data-theme="dark"]` 覆盖块驱动；侧栏由墨绿渐变改为浅色扁平面板。
- 主题切换：`lib/theme.ts` 读写 localStorage `infoworld.theme`（仅 `light`/`dark`，默认 light），`main.tsx` 与 `floating.tsx` 挂载前 `applyInitialTheme()` 防闪烁；`App` 侧栏底部有「深色模式/浅色模式」切换按钮（`aria-label` 随当前主题变化）。
- `App` 默认页签为 `agent`；两个 `role="tab"` 按钮（`workspace-tab-agent|library`）带 `aria-selected`、`aria-controls`，仅当前页签 `tabIndex=0`，方向键/Home/End 在 `handleTabKeyDown` 中切换并移动焦点。
- 两个面板用 `hidden` 隐藏而非卸载，因此切页签不会丢 Agent 会话状态。侧栏底部任务中心按钮用 `aria-haspopup="dialog"`，徽标只显示 `counts.running`（真正正在运行的任务数），为 0 时不显示、不再回退失败数；任务中心“进行中”页签同样显示 running 任务数，排队/待重试只进上方统计。运行模式显示 `开发模式` / `本地核心` / `核心未连接`。
- 文件检索页已按用户确认的原型落地：默认“分类浏览”，另可切换“全部条目”“叙事浏览”；顶部保留 `读取中` / `N 条匹配` / `N 条`（叙事情为 `N 条叙事`），收入控件默认收起到“收入条目”抽屉。分类为三栏（类别/条目/详情），全部为两栏，叙事为“叙事卡片 + 详情”两栏；页签支持左右/Home/End。
- 分类栏读取 `listCategories` 的真实计数，选择类别后 `searchItems({category})` 在核心查询阶段过滤，关键词仍可在类别内搜索；选中类别后不显示不可信的全局总数。叙事读取 `listNarratives({limit:200,offset:0})`，本地按标题/用途/摘要过滤；成员逐个 `getItem`，有加载/错误重试/缺失条目状态，点击成员回到全部视图与原文。任务 settled、文件/文本收入刷新对应集合，删除成功后刷新分类计数（失败不刷新），切走视图的迟到集合/成员响应作废。
- 真实实现位于 `components/library-workspace/` 与 `library-workspace.css`；原型 HTML 与验收截图已按用户要求在交付后移除，仅保留实现、测试与审查记录。

### 文件收入与拖放

- 文本：`CaptureComposer` → `useLibrary.captureText` → 清空查询、新条目置顶、选中该条目并再读一次 `searchItems("")`；空文本在本地报错，Ctrl+Enter 提交。
- 文件选择：仅非 Mock 模式渲染“选择文件…”，点击后 `bridge.pickFiles()` → `fileDrop.capturePaths(paths)`，`picking` 期间按钮禁用。
- 拖放：`useFileDrop` 只在 `runtime === "tauri"` 时注册 `getCurrentWebview().onDragDropEvent`；`enter/over` 显示投放覆盖层，`drop` 后交给 `captureDroppedPaths` 逐个 `captureFile`。
- 收入成功后的联动（`App` 的 `useFileDrop` 回调）：刷新列表与任务、打开任务中心、切到文件检索页、选中首个条目，并在 2500ms 后再刷新列表与详情以显示解析正文；失败只显示首个错误，不会标记成功。
- `captureDroppedPaths` 去重空白路径、最多 20 个，逐文件计数 `captured/failed/skipped` 并返回 `firstError`；部分失败仍保留成功收入的结果。
- 删除：卡片右上角“删除条目”先进入内联确认（取消/确认删除），确认后 `useLibrary.deleteItem` → `deleteItem`；成功后重读当前搜索与列表，删除选中项时按既有规则回退到首条或空详情，失败在卡内显示真实错误并保留条目；整卡主体与删除按钮是兄弟按钮，避免嵌套交互。

### 条目详情

- `ItemDetail` 在类别之后、保存方式之前显示格式徽标：`formatLabel(item.format)` 命中固定中文标签（PDF/Word/Excel/PPT/HTML/Markdown/JSON/文本/图片/音频/视频），未知非空 token 转大写，缺省/`null`/空串不渲染；`.detail-format` 目前没有专属样式，视觉上仍是普通文本。
- 列表卡片显示类型、时间、标题、摘要、类别、格式与标签，并保留删除入口；`ItemList` 支持按当前类别显示无条目空态，不混淆关键词无结果与整个信息库为空。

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

- 五个分组（`model` / `storage` / `parsing` / `embedding` / `pipeline`，默认 `model`），键盘左右/上下/Home/End 切换；Mock 模式顶部固定提示“仅修改当前实例，不会写入磁盘”。
- 任务流水线页：顶部“流水线模型”下拉（已配置 provider+model，首项“跟随活动模型”），独立保存、只影响分类/叙事，不改变 Agent/问答活动模型；无模型时禁用并提示。其下是全局 enabled、按 definitions ordinal 排序的四张工序卡片（Agent 分类 / 动态关联 / 叙事更新 / 语义实体索引）、每工序启停和 options。boolean/integer/number/text 控件由核心 definition 驱动；草稿保存后使用核心返回视图，失败保留草稿和真实错误。空白/非法/非整数数字有字段级错误并阻止保存，不回退默认值；范围与业务规则仍由核心校验。
- 全局停用语义是之后任务记录 no_work、不执行工序；不删除历史运行、关系或叙事。设置内容在固定窗口内部滚动。
- 数据存储：展示活动目录、默认目录、配置目录与来源标签（显式 CLI 参数/环境变量覆盖/已保存设置/默认目录）；`canUpdate=false` 时禁用输入并解释是被 `--data-dir` 还是 `INFOWORLD_DATA_DIR` 锁定；保存提示重启生效、不迁移不删除。
- 模型提供商：卡片显示名称、kind、密钥状态圆点、当前标记与“编辑/设为当前/删除”；删除需内联确认。添加支持预设（OpenCode Go / OpenAI 兼容 / Ollama）或自定义，添加后进入编辑。
- 编辑器：显示名称、Base URL、Key 环境变量、Key（password 输入 + 显示/隐藏，注明留空保留、显式清除才删除）、模型行（单选当前模型、删除后回退到剩余首个）、“获取模型”（候选搜索 + 复选 + 全选/清空/添加所选）、“测试连接”、“撤销修改”；OpenCode Go 端点不匹配时提示并可“改用 Go 端点”。
- 保存顺序：`saveModelProviders(providers, activeProvider)` → 对有草稿密钥或清除标记的提供商逐个 `updateModelProviderKey` → 用最后一次响应刷新草稿；成功提示“密钥不包含在任何读取响应中”。
- 解析引擎：OCR（`auto`/`windows`/`tesseract`/`off`）与 ASR（`auto`/`off`/`whisper_cpp`），保存后重新读取 `parsing_status` 展示引擎可用性。2026-11-30 起已删除 faster-whisper 安装文案和纯 UI 模型输入；核心九字段 DTO 仍原样保存，不再展示废弃引擎作为可用能力。
- 向量检索：模式单选（应用内本地推理 / 外部提供商）；本地模型 3 张卡片显示维度、上下文、大小、语言、许可与安装状态，支持下载（500ms 轮询进度/文件计数/取消）、校验、删除（使用中禁用）与启用；外部表单支持 Ollama/OpenAI 兼容的模型、维度、Base URL 与密钥环境变量。底部显示向量代际、覆盖块数、pending、`usable` 与「重建向量索引」，重建中显示 chunk 进度。**应用窗口右上角**固定进度胶囊，下载/重建共用，点击跳到设置的向量检索；保存设置不会自动重建。
- 推理设备（2026-12-03）：内置模型区块新增「自动（优先 GPU）/ 仅 CPU」单选，只有 `provider === "builtin_onnx"` 时可操作（哈希/外部提供商禁用并提示）；选中值来自 `settings.device`，切换立即保存 `{provider:"builtin_onnx", model, dimensions, device}` 并提示重建。设备控件下方以 `role="status"` 显示 `runtime.activeDevice`（`gpu`→“GPU（DirectML）”、`cpu`→“CPU”、`null`→“尚未加载（首次嵌入时确定）”）并在有 `runtime.fallbackReason` 时追加原因；向量状态 meta 只在内置 provider 下显示「推理设备」行，非内置 provider 不再展示误导性的设备状态。
- whisper 模型区提供状态、档案下载/取消/进度、导入本地文件与指定路径；只显示文件名/大小/可用性，不显示本机绝对路径。

### 桥接接口与实现选择

- `createDesktopBridge` 以 `"__TAURI_INTERNALS__" in window` 判定：Tauri 用 `TauriDesktopBridge`，否则 `MockDesktopBridge`（默认 `seed: true`、`latencyMs: 120`）。
- `DesktopBridge` 共有 51 个方法（49 数据 + 2 窗口），全部异步，失败抛 `DesktopBridgeError`。本轮新增 `getVectorRebuildProgress` 与右上角进度胶囊；错误码原样透传，不在 UI 层伪造默认设置或任务日志。
- Mock：内存条目、会话、分类与显式演示叙事；分类从当前条目派生，文本收入默认“笔记”，叙事分页/按条目反查并随删除清理成员，不暗示真实 Worker 或模型结果。`agentStart` 把演示回答切成最多 8 段 `text` 事件并前置两个 `tool` 事件；`captureFile`、任务与文件选择器明确拒绝或返回空；数据目录固定为 `mock://memory/infoworld`。
- Tauri：`invoke(command, args)` 同名转发到进程内 `IwCore`，不再启动 Python sidecar 或使用命名管道。全部 49 个数据方法使用 generated DTO 直连核心，`pickFiles`/`openMainWindow` 保留为纯窗口能力。结构化非空 code 原样保留，空 code 回退 `core_error`，非结构化异常归 `core_unavailable`；`info` 声明 `storage: "local-core"`、`persistence: true`。

## 不变量与安全约束

- Mock 必须可识别且不持久化：`info.persistence=false` 时主窗口显示 `DevModeBanner`、悬浮球标题标注“开发模式……仅内存数据”、设置页显示 Mock 提示；Mock 不写磁盘、不发 IPC。
- 密钥只写不读：`ModelProviderSettings` 没有任何密钥字段，界面只读取 `apiKeyConfigured` / `apiKeySource`；草稿 Key 仅存在于组件内的 `apiKeyDraft`，只作为 `listModels` / `testModel` / `updateModelProviderKey` 的入参发送，任何读取响应都不回传密钥。
- 不伪造成功：核心/连接错误一律抛出并展示；收入成功文案区分“已保存”与“开发模式，仅当前会话”。
- 本机路径：只接受拖放或文件选择器给出的绝对路径，界面不提供目录、通配符或任意路径输入；`ItemDetail` 只对 `file` 来源默认折叠本机路径，`text` 的 `inline:` 地址不渲染。
- 收入失败不丢条目：解析任务失败时条目与来源仍可列出与查看，任务中心显示稳定错误码。
- 旧请求必须失效：卸载、新对话、切换历史会话都先递增 `requestRef` 并取消运行，避免旧回答或旧列表写入新状态。

## 已知限制

- 文件检索三视图已通过 Vitest、typecheck/build 与最终 Vite 构建的 Chromium 验收，但**真实 Tauri WebView 的分类/叙事布局、真实核心数据时序与滚动仍未验收**。叙事首版只显示最近 200 条，成员逐个 `getItem`（成员很多时有多次桥接调用），暂无分页加载更多或叙事编辑；条目总数仍是本页条数，选中类别后隐藏不可信的全局总数。
- 任务中心聚合卡片与详情模态窗已通过 Vitest/typecheck/build，但**真实 Tauri WebView 的视觉布局、左右栏滚动、深色主题与 820px/84vh 尺寸未验收**；Mock 没有后台任务，真实核心数据下的批量操作也未在 GUI 验收。模态窗没有焦点陷阱。真实模型的分类/叙事质量未验证。
- M7 已在隔离目录真实 GUI 验收文本/文件收入、默认 Worker、Agent 流式/历史、设置与稳定错误码；真实大模型下载/推理未在 GUI 中验收，安装包（NSIS/MSI）与干净机器验收由 M8 继续。
- 向量检索设置页已通过 Vitest（组件 17 项 + 全量 246 项）与 typecheck，但**真实 Tauri WebView 未验收**：下载进度轮询、取消、完成后自动刷新、重建期间的长等待、推理设备单选与 `runtime` 状态（尤其真实 DirectML 回退原因）、以及 ONNX Runtime 静态链接后的安装包体积/首次推理内存都未在 GUI 实机验证。Mock 明确不支持下载模型，且 `activeDevice` 固定为 `null`。
- 非 Windows 平台只保证核心可编译；桌面窗口能力（文件选择器、悬浮球、拖放）只有 Windows 实现验证。
- 高 DPI/多显示器下的透明悬浮窗、强制退出兜底未验证（`desktop/README.md`）。纸质圆圈的 SVG 滤镜（纸纹、手撕边、压叠投影）只在 Vite 预览的 Chromium 中核对过；真实 Tauri 透明浮窗下的渲染开销、拖动手感与拖入纸签的浮层遮挡未在 GUI 验收。
- 与设计差异：Agent 输入区文案曾写“本轮对话不保存聊天历史”，而历史会话已由核心持久化并可列出/续聊；M7 界面已接历史会话，文案以实际组件为准。
- Mock 无文件收入、无后台任务、无真实模型调用：相关按钮在 Mock 下隐藏或明确拒绝，不能据此判断真实链路。
- 解析正文的自动出现依赖收入后固定的 2500ms 延时与 1.5s/4s 轮询，大文件或慢引擎下的实际时序未验证。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `desktop/src/app/App.test.tsx` | 开发模式横幅与空状态、收入抽屉与文本/文件收入、关键词过滤与清除、列表错误重试、任务中心/设置、页签键盘切换、引用跳转与超出 50 条目标、删除回退/失败保留、分类/叙事集合刷新 |
| `desktop/src/components/library-workspace/LibraryPage.test.tsx` | 19：分类计数/选择/错误、类别总数防误显、三视图页签与键盘、收入抽屉、叙事默认/切换/成员读取/跳转/空态与错误、叙事搜索提示与数量 |
| `desktop/src/components/ItemList.test.tsx` | 5：类别/格式展示、类别空态、删除确认与错误、原有无结果语义 |
| `desktop/src/hooks/useLibrary.test.tsx` | 7：初始分类视图、类别立即过滤、视图/openItem/captureText 语义、删除/刷新保留类别、引用 pinned 与迟到响应 |
| `desktop/src/hooks/useLibraryCollections.test.tsx` | 8：集合启停、最近 200 条叙事、独立错误、refresh 规则、禁用 no-op 与分类/叙事迟到响应失效 |
| `desktop/src/components/AgentPanel.test.tsx` | Enter/Shift+Enter 与流式期防重复、工具活动与逐段文本、引用补齐与打开、停止保留文本、启动失败与重试不重复用户消息、`answer=null` 的诚实文案、历史展开/切换/续聊、历史空/失败/重试、切换会话先停止、会话 ID 复用与新对话重置 |
| `desktop/src/components/ModelProvidersPanel.test.tsx` | 卡片/密钥状态/当前标记、模型行与 Base URL 后整表保存、切换活动提供商、删除确认、添加预设、获取模型后勾选加入、测试连接成功与真实错误、新 Key 在保存提供商之后写入、Go 端点提示与一键切换、撤销修改、读取失败重试 |
| `desktop/src/components/SettingsDialog.test.tsx` | 22：五分组与键盘、模型/存储/解析错误、流水线模型下拉独立保存/清除/无选项/错误、流水线工序显示/启停/选项保存、后端错误、空白/非法数字阻止保存、向量分区设备偏好与运行状态 |
| `desktop/src/components/settings/EmbeddingSettingsSection.test.tsx` | 17：三模型与使用中状态、外部/本地模式切换、两列模式容器、切换时按需滚动、完整参数保存、维度本地校验、下载/进度/取消、安装后校验/删除/启用、使用中禁删、重建 chunk 进度、错误与 Mock 禁用、推理设备单选/保存/GPU 状态/CPU 回退原因/哈希禁用 |
| `desktop/src/components/settings/EmbeddingProgressBadge.test.tsx` | 3：无操作不渲染、下载百分比与跳转、重建 chunk 进度 |
| `desktop/src/components/TaskCenter.test.tsx` | 25：聚合单卡/类型徽标/聚合进度、不同 item 与空 itemId 分卡、三筛选、进行中页签按 running 计、批量取消/重试、模态窗默认最新任务/切换缓存/Escape 两级/遮罩、轮询保留模态窗、读取失败重试、组消失关闭、叙事加载/列表/空态/失败重试/切任务不重复/关闭后迟到丢弃 |
| `desktop/src/hooks/useJobs.test.tsx` | 3：轮询 settled、读取失败重试、runningCount 与 activeCount 区分 |
| `desktop/src/hooks/usePipelineSettings.test.tsx` | 打开读取、模型读取失败隔离、保存后使用核心视图、模型保存成功/失败/保存中抑制、失败与重试、迟到读取失效 |
| `desktop/src/components/ItemDetail.test.tsx` | 文本来源不显示 `inline:` 地址、文件路径默认折叠点击后展开、URL 显示完整地址、类别与标签、格式徽标（`format: "pdf"` → “PDF”） |
| `desktop/src/floating/FloatingBall.test.tsx` | 3：点击唤起主窗口、纸质圆圈渲染且无旧快速收入入口、文件拖放收入计数 |
| `desktop/src/hooks/useFileDrop.test.tsx` | 悬停显示投放层、拖入后逐个收入并回调、失败显示错误且不标记成功 |
| `desktop/src/hooks/useJobs.test.tsx` | 轮询到 succeeded 只触发一次 `onSettled`、读取失败保留错误且重试恢复 |
| `desktop/src/lib/fileDrop.test.ts` | 去重后按顺序逐个收入、单文件失败不影响其余并返回首个错误、数量上限与忽略数 |
| `desktop/src/bridge/MockDesktopBridge.test.ts` | 29：内存收入/搜索、分类派生与类别过滤、叙事分页/反查/删除清理、返回副本与实例隔离、`persistence=false`、Agent 流式/会话、多提供商与目录等既有边界 |
| `desktop/src/bridge/TauriDesktopBridge.test.ts` | 20：generated 夹具与嵌入式能力、收入/查询/详情、类别参数旧/新形状、分类/叙事 invoke 与错误透传、未来码/空 code/普通异常 |

2026-12-02 文件检索真实页面落地验证：`npm test` **20 文件 / 218 passed / 0 failed**，`npm run typecheck` 与 `npm run build` 通过（仅既有 Tauri dynamic-import 警告）；`scripts\check.cmd` workspace **1674 passed / 0 failed / 0 ignored**，桌面 Rust **20 passed**。最终 Vite 构建 + Chromium 的临时 `target/validate-library-ui.mjs` **14 项断言通过**，覆盖分类计数/过滤/类别内搜索、叙事成员、成员跳回、收入抽屉、深色主题与 760px 无横向溢出；应用脚本/console 错误为 0（另有既有 `/favicon.ico` 404，与本轮无关）。截图已在人工核对后按用户要求删除；这不是 Tauri WebView 验收。

2026-12-02 文件检索 HTML 原型验证：临时 `target/validate-library-prototype.mjs`（jsdom）**17 项断言全部通过**，覆盖默认计数、分类过滤、分类内搜索、空态/重置、全部视图、叙事切换、成员跳回、Ctrl+K、主题切换与控制台零错误；Playwright/Chromium 实际渲染全部/分类/叙事三个 1440×1000 视图及 760px 窄屏，页面错误与 console error 均为 0，分类预览曾用于人工核对，后按用户要求删除。本轮未改 `desktop/src/`，因此未把上述原型断言计为应用 Vitest，也未重跑应用全量测试。

2026-12-01 主代理执行 `npm test`：**13 个测试文件 / 147 项全部通过**；`npm run typecheck` 与 `npm run build` 均通过（build 仅有既有 Tauri dynamic-import 警告）。第 18 轮的 115 项与 M7/M8 的 94 项及真实 GUI 历史结果已随审查记录删除；任务中心聚合/模态窗/叙事、流水线模型下拉与卡片删除的真实 WebView 验收仍未执行。

## 变更记录

- 2026-12-03（审查修正）：`test/bridgeStub.ts` 的注释"三个内置工序"改为四个（代码与 fixture 本就是四工序）。涉及 `desktop/src/test/bridgeStub.ts`；验证：`npm test` **22 文件 / 246 passed**、typecheck 通过。

- 2026-12-03：流水线设置页随核心 definitions 自动显示第 4 道工序「语义实体索引」（分类/标签/叙事向量化选项）并保存完整草稿；Mock/fixture 同步到四工序。涉及 `desktop/src/components/SettingsDialog.test.tsx`、`desktop/src/bridge/MockDesktopBridge.test.ts`、`desktop/src/test/fixtures/pipeline-definitions.json`；验证：`npm test` **22 文件 / 246 passed**、typecheck 通过；真实 WebView 未验收。

- 2026-12-03：向量检索分区新增推理设备（自动优先 GPU / 仅 CPU）单选、实际运行设备与 CPU 回退原因显示；保存设备会带上 `provider/model/dimensions/device` 并提示重建；向量状态 meta 的「推理设备」行仅在内置 provider 下显示。Mock/测试 fixture 同步 `device` 与 `runtime`，新增设备/回退/哈希禁用用例。涉及 `desktop/src/components/settings/EmbeddingSettingsSection.tsx`、`desktop/src/bridge/MockDesktopBridge.ts`、`desktop/src/test/bridgeStub.ts` 与测试；验证：`npm test` → **22 文件 / 246 passed**、typecheck 通过；真实 Tauri WebView 与安装包未验收。

- 2026-12-03：**应用窗口右上角**新增下载/重建进度胶囊（App 根节点的 fixed 层，z-index 高于设置/任务中心遮罩；点击打开设置的向量检索分区），设置弹窗内不再放进度；向量区显示重建 chunk 进度。修复阻塞命令首拍 `active=false` 时轮询提前停止的问题（下载/重建都持续轮询到命令结束）。任务中心侧栏徽标与“进行中”页签改为 `counts.running`，running=0 时不显示徽标（不再回退失败数）。涉及 `components/settings/EmbeddingProgressBadge.tsx`、`App.tsx`、`SettingsDialog.tsx`、`EmbeddingSettingsSection.tsx`、`hooks/useEmbeddingSettings.ts`、`hooks/useJobs.ts`、`TaskCenter.tsx`、样式与测试；验证：`npm test` → **22 文件 / 240 passed**，typecheck/build 通过。

- 2026-12-02：设置弹窗新增「向量检索」分区：模式单选（宽屏两列、窄屏单列）、外部提供商表单、3 个内置 ONNX 模型卡片（下载/进度/取消/校验/删除/启用）、typed 向量状态与重建；本分区保存条改为普通文档流（不再 sticky 遮挡表单），切到外部提供商时按需滚动到表单标题。新增 `useEmbeddingSettings`/`EmbeddingSettingsSection`/`embedding-*` 样式，DesktopBridge/Mock/Stub 增加 9 个方法，generated 增至 77 文件。涉及 `desktop/src/{components/settings,components/SettingsDialog.tsx,hooks,app,bridge,styles.css,test}/**`；验证：`npm test` → **21 文件 / 232 passed**、`npm run typecheck`、`npm run build` 通过，workspace **1690 passed / 0 failed**、桌面 Rust **20 passed**；1280/700/640 无横向溢出，真实 Tauri WebView 未验收。

- 2026-12-02：按用户要求移除新增的检索/悬浮球 HTML 原型与预览 PNG（含 target 临时截图），不删除既有历史图片；真实 React/Rust 实现与测试保留，文档中的当前失效引用同步清理。验证：`git diff --check` 与前端全量测试复核。
- 2026-12-02：悬浮球纸圈增加拉扯反馈：按下纸圈或文件悬停时，约四成纸带按各自幅度（`--p` / `--d` / `--r`）向外张开并轻微转向，松开或指针离开时按相反顺序弹性收回；纸带下垫一层纸底，拉扯缝隙里露出的仍是纸而不是桌面。涉及 `desktop/src/floating/{PaperRing.tsx,FloatingBall.tsx,FloatingBall.test.tsx}`、`desktop/src/styles.css`；验证：`npm test` → **20 文件 / 218 项全过**（悬浮球 4 项，新增「按下拉扯、松开收回」），`npm run typecheck`、`npm run build` 通过，Vite 预览 + Edge 无头核对 idle / pressed / drop / 浅色四态；真实浮窗下的动画帧率与拖动时的收回时机未验收。

- 2026-12-02：按确认原型落地文件检索全部/分类/叙事三视图：新增 `components/library-workspace/`、`library-workspace.css`、`useLibraryCollections`；`useLibrary` 增加视图/类别状态，DesktopBridge/Mock 增加分类与叙事读取；收入改为抽屉，条目卡补类别/格式，叙事成员可跳回原文。修复审查发现的全部分类计数误显示、叙事搜索提示与删除后分类计数未刷新。涉及 `desktop/src/{app,components,hooks,bridge,test}/**`、`desktop/src/main.tsx`；验证：**20 文件 / 218 passed**、typecheck/build、Chromium 14 项通过；真实 Tauri WebView 未验收。
- 2026-12-02：悬浮球改为「纸质圆圈」并落地：新增 `floating/PaperRing.tsx`（11 条纸带绕心互压、全封闭无孔，固定种子生成 SVG；纸纹 `feTurbulence`、手撕边 `feDisplacementMap`、压叠 `feDropShadow`、深浅主题两套纸色），`FloatingBall.tsx` 换成 96×96 浮窗内的纸圈按钮，**移除「+」快速收入面板与 372×324 展开**（文字收入统一走主窗口）；`tauriWindow.ts` 删除 `FLOATING_WINDOW_SIZE`/`resizeFloatingWindow`，`capabilities/floating.json` 去掉 `core:window:allow-set-size`；清理 `.floating-quick-button`、`.quick-capture` 等样式（保留设置页共用的 `.quick-buttons`）。涉及 `desktop/src/floating/{FloatingBall.tsx,PaperRing.tsx,FloatingBall.test.tsx}`、`desktop/src/platform/tauriWindow.ts`、`desktop/src/styles.css`、`desktop/src-tauri/capabilities/floating.json`、`docs/ui-floating-paper-prototype.html`；验证：`npm test` → **20 文件 / 216 项全过**（悬浮球用例由 8 项收敛为「点击开主窗 / 纸圈渲染且无快速收入入口 / 拖文件收入」3 项），`npm run typecheck`、`npm run build` 通过，Vite 预览 + Edge 无头在 96×96 iframe 中核对纸圈渲染；真实 Tauri 透明浮窗下的拖动手感与高 DPI 未验收。

- 2026-12-02：悬浮球「纸质圆圈」评审稿定稿为 A 案：11 条纸带绕心放射、互相压住且全封闭（无中心孔、无「+」），手撕外缘 + SVG 纸纹，页面收敛为终稿形态（1:1 桌面实景、悬停/拖入状态、快速收入面板「入口待定」、规格与落地步骤）；未改动 `desktop/src/`。涉及 `docs/ui-floating-paper-prototype.html`；验证：Edge 无头渲染 1460px / 1040px、浅色与深色界面、深色与浅色桌面逐屏人工核对，中心与纸带间无缝隙；因未改应用代码，未重跑 Vitest，真实 Tauri 浮窗未验证。

- 2026-12-02：新增文件检索页独立 HTML 交互原型（全部/分类/叙事、当前视图搜索、详情联动、成员跳回、深色主题与响应式），仅含虚构演示数据，未改 React/Rust 或真实契约。涉及 `docs/ui-library-retrieval-prototype.html`、`docs/ui-library-retrieval-prototype.png`（原型产物与审查记录已删除）；验证：jsdom **17 项通过**，Playwright/Chromium 三个桌面视图与 760px 窄屏渲染无脚本/console 错误；真实 Tauri WebView 与数据接入未验证。
- 2026-12-02：架构优化 Phase 3 收尾：AgentPanel 699→185（拆 `components/agent-panel/` + `useAgentStream`/`useAgentHistory`/`agentText`）；6 个数据 hook 统一到 `useAsyncResource`/`useSaveAction`（净 −78 行，+9 共享 hook 测试）；provider 客户端校验合并为 `validateProviderInputs`，Mock 删除 40 行内联校验。涉及 `desktop/src/{components,hooks,lib,bridge}/**`；验证：`npm test` **16 files / 173 passed**、typecheck 通过；现有组件/hook 测试断言未改。E3 合并后的两处边缘变化：草稿「model 非空但启用列表全空」按保存语义通过、空显示名文案改为种类文案。
- 2026-12-02：架构优化 Phase 3：ModelProvidersPanel 1222→329、TaskCenter 1024→364、SettingsDialog 905→322；新增 `components/{model-providers,task-center,settings}/**`、`lib/{providerRules,jobGroups}.ts` 与 5 个 hooks，TaskCenter 新增 15 项纯单测；SettingsDialog 的 25 个 flat props 归并为 `parsing/models/storage/pipeline` 四个 controller 对象，App 删除 24 条逐条转发。涉及 `desktop/src/{components,app,hooks,lib}/**`；验证：`npm test` **15 files / 164 passed**、typecheck 通过；现有组件测试断言未改（仅测试 props 构造适配）。
- 2026-12-02：架构优化 Phase 2 Batch B：Mock 的流水线工序定义与 whisper 目录改为读取核心导出的 fixture（`desktop/src/test/fixtures/{pipeline-definitions,whisper-catalog}.json`），删除 `MockDesktopBridge.ts` 约 90 行与 `types.ts` 约 45 行内联副本；`allow_cloud` 默认值随之修正为核实的 `true`，两处前端断言改为从 fixture 派生期望值。涉及 `desktop/src/bridge/{MockDesktopBridge.ts,MockDesktopBridge.test.ts,types.ts}`、`desktop/src/test/fixtures/**`、`desktop/src/components/SettingsDialog.test.tsx`；验证：`npm test` **14 files / 149 passed**、typecheck 通过；fixture 与核心逐字节一致性由 `cargo test -p iw-core` 的 `checked_in_core_fixtures_match_the_live_export` 保证。
- 2026-12-01：架构优化 Phase 0：新增 `desktop/src/bridge/commandContract.test.ts`，断言 `lib.rs` 的 `generate_handler!`、`TauriDesktopBridge.ts` 的 `invoke` 与 `docs/desktop-contract.md` §3 三份命令清单逐项相等（当前 39）。涉及 `desktop/src/bridge/commandContract.test.ts`；验证：`npm test` **14 files / 149 passed**、typecheck 通过。
- 2026-12-01：信息卡片新增删除按钮与内联确认；`useLibrary.deleteItem` 成功后重读列表并回退选中项，失败卡内显示真实错误；卡片主体与删除按钮改为兄弟按钮避免嵌套。桥接增至 39 方法与 68 个 generated 文件。涉及 `desktop/src/{app,components,hooks,bridge,test}/**`、`styles.css`；验证：`npm test` **13 文件 / 147 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-12-01：任务详情模态窗新增“叙事”区（按 item 读取 NarrativeSummary，空态/加载/错误重试，轮询不清空）；任务流水线设置新增“流水线模型”下拉（从已配置 provider+model 选择，跟随活动模型为默认，独立保存）；桥接增至 38 方法与 67 个 generated 文件；文案统一“进行中/条目”。涉及 `desktop/src/{app,components,hooks,bridge,test}/**`、`styles.css`；验证：`npm test` **13 文件 / 141 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-12-01：任务中心改为按条目聚合任务卡（解析/嵌入/流水线/记忆维护，类型徽标折叠 `×N`，聚合状态/进度、批量取消/重试），详情从卡内内联改为模态窗（全部任务列表 + 复用 JobDetailsPanel，按 jobId 缓存，Escape 两级关闭，轮询不清空）；顶部任务计数与 footer 明示聚合口径。涉及 `desktop/src/components/{TaskCenter,TaskCenter.test}.tsx`、`desktop/src/styles.css`；验证：`npm test` **13 文件 / 120 passed**、typecheck/build 通过；真实 WebView 未验收。
- 2026-11-30：新增“任务流水线”设置页签、按 definitions 渲染的工序启停/动态选项、字段级数字校验，以及任务卡片的结果/错误/日志详情；新增 usePipelineSettings 与 JobDetailsPanel，清理 faster-whisper 过期文案。涉及 `desktop/src/{app,components,hooks}/`、`styles.css`；验证：**13 文件 / 115 passed**，typecheck/build 通过；真实 WebView 未验证。
- 2026-11-30：设置对话框改为固定尺寸 860×620（`width: 860px; height: 620px`，`max-width/max-height` 兜底小窗口；≤620px 窄屏仍全屏），避免内容高度变化导致弹窗跳动。涉及 `desktop/src/styles.css`；验证：`npm test` → **12 文件 / 94 项全过**，typecheck/build 通过。
- 2026-11-30：设置对话框页签由顶部横排改为左侧竖排（`settings-body` 横向 flex 容器：左列 `settings-tabs` 竖排页签，`aria-orientation="vertical"`，键盘导航不变；右列 `settings-main` 承载 mock 提示与 `settings-content`），≤620px 窄屏自动回退为顶部横排。涉及 `desktop/src/components/SettingsDialog.tsx`、`desktop/src/styles.css`；验证：`npm test` → **12 文件 / 94 项全过**，`npm run typecheck`、`npm run build` 通过；因用户正运行 `tauri:dev` 占用 dev 服务器与文件锁，可视化截图未重跑，请在应用内打开设置确认。
- 2026-11-30：新 UI 落地——styles.css 全面改为「焦糖暖纸」浅色 + 新增「暖夜」深色主题（`[data-theme="dark"]` 覆盖块），侧栏由墨绿渐变改浅色扁平面板，悬浮球/任务中心/设置/标签组同步换色并去除大渐变；新增 `lib/theme.ts`（localStorage `infoworld.theme`，两个入口挂载前应用）与 `App` 侧栏主题切换按钮。涉及 `desktop/src/styles.css`、`desktop/src/lib/theme.ts`、`desktop/src/app/App.tsx`、`desktop/src/main.tsx`、`desktop/src/floating.tsx`；验证：`npm test` → **12 文件 / 94 项全过**、`npm run typecheck` 与 `npm run build` 通过，Vite 预览双主题 Edge 截图人工核对（截图已删除）。注：styles 重写曾派发子代理（t1-styles）两次均无声失败且无改动，最终由主代理直接完成。
- 2026-11-29：新增新 UI 视觉方向的可交互网页演示（扁平化卡片式设计：浅色=柔和温暖的笔记本暖纸色调，奶茶/焦糖/陶土三种强调色可切换；深色=暖调「深夜咖啡」。功能与现版一致：Agent 对话/文件检索/任务中心/设置/悬浮球），仅供设计评审，未改动 `desktop/src/`。验证：Edge 无头截图人工核对四个主题视图（奶茶/焦糖/陶土/暖夜）。注：演示文件 `docs/ui-redesign-demo.html` 与对比截图在新 UI 落地后已删除（2026-11-30）。
- 2026-11-29：M7 完成全页面生成类型接线（任务、Agent 流式/历史、模型提供商、whisper 模型、存储/解析设置）并保留 Mock 边界；M8 T1 按当前实现修正桥接方法数、命令清单与 Python/unsupported 过期表述。涉及 `desktop/src/bridge/**`、`desktop/src/components/**`、`desktop/src/hooks/**`；验证：前端 **94 passed / 12 files**，typecheck/build 通过，真实 GUI 见 round16。
- 2026-11-28：本轮桌面 DTO 改为 re-export `ts-rs` 产物，Tauri 桥接声明嵌入式单核心并原样透传稳定领域码，未移植 21 个数据方法明确 `unsupported_operation`。涉及 `desktop/src/bridge/{types.ts,DesktopBridge.ts,TauriDesktopBridge.ts,TauriDesktopBridge.test.ts}` 与 `desktop/src/bridge/generated/`；验证：**12 文件 / 86 passed**，typecheck/build 通过，隔离 WebView 重启竖切通过。
- 2026-11-28：条目详情增加格式徽标与 `formatLabel` 映射，`LibraryItem` 增加可选 `format`；Mock 种子与文本收入补格式；涉及 `desktop/src/bridge/types.ts`、`desktop/src/components/ItemDetail.tsx`、`desktop/src/bridge/MockDesktopBridge.ts`；验证：`npm test -- --configLoader runner --pool=threads` → 12 个文件 / 85 项通过，`npm run typecheck` 通过。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。

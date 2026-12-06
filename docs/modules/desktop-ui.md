# 模块：桌面界面（desktop-ui）

> 代码位置：`desktop/src/`
> 相关设计：[Search-First 交互重设计](../search-first-redesign.md)、[界面/提供商/存储重设计](../ui-provider-storage-redesign.md)、[界面设计规范（晨雾 / 石墨，2026-12-06 已实施）](../ui-design-spec.md)、当前契约 [`../desktop-contract.md`](../desktop-contract.md)
> 状态：**2026-12-05 已落地 Search-First 主页架构**：主窗口以居中 Google 风格搜索框为唯一主入口，左侧为可折叠/常驻搜索历史抽屉（按置顶与时间分组，支持筛选、置顶、单条删除、清空与一键恢复会话/结果），抽屉底部固定「任务中心」「设置」「深浅色模式」与运行模式状态；输入关键词实时触发本地文本 + 向量混合检索及实体语义直达（支持智能混排 / 列表 / 卡片 / 画廊四种展示视图与按格式差异化呈现），按 Enter 提交给 Agent 在结果上方展开 Perplexity / AI Overview 风格深度推荐与双轨富图文视图（Track A 10 类声明式结构块 + Track B 无 `allow-same-origin` 零联网离线沙箱即时视图），点击任意结果或引用打开右侧滑出详情抽屉（含图片 Lightbox、音视频播放、PDF 双视图、JSON 树、Excel 表格、安全 Markdown 与密码保险箱 30 秒按需解密）。空态首页保留「全部条目 / 分类浏览 / 叙事浏览」快捷入口完整复用既有 `LibraryPage`；全部读写仍经 `DesktopBridge`（70 command = 68 数据 + 2 窗口），Mock 明确标识不持久化。2026-12-06 界面视觉按「晨雾 / 石墨」规范重构：主题变量与字体全量替换、玻璃拟态搜索框与渐变描边环、快捷浏览三卡、格式图标实心色块 + 白色图形（配色按 §2.5）、状态点脉冲、动效克制且 reduced-motion 全关；交互与行为不变；`styles.css` / `search-workspace.css` 拆为 18 / 11 个模块文件，原文件改 `@import` 入口保持级联顺序。

## 职责与边界

- 负责主窗口界面：Search-First 统一搜索工作台（居中搜索框 → 吸顶双路实时检索 → Perplexity 风格 Agent 深度推荐与双轨视图）、左侧可折叠搜索历史抽屉与底部任务中心/设置/主题入口、右侧多格式条目详情滑出抽屉，以及空态快速展开的完整本地信息库三视图（全部/分类/叙事）。
- 负责悬浮球窗口（`floating.html`）：一枚实心纸质圆圈，点击唤起主窗口、原生拖动、接收文件投放；不再提供「+」快速收入面板。
- 负责界面状态机（空/加载/错误/重试/选中）、错误如实呈现、轮询与取消；所有数据读写只经 `DesktopBridge`。
- 明确不负责：不访问 SQLite、不调用 Python、不直接读写本机文件（只使用拖放/文件选择器给出的绝对路径）、不发网络请求；检索、解析、分类、Agent 编排、模型调用与密钥存储都在核心。
- Mock 与真实桥接的边界：浏览器与 Vitest 使用纯内存 `MockDesktopBridge`（`info.persistence=false`，界面必须显示开发模式横幅并禁止暗示已落盘）；Tauri WebView 使用 `TauriDesktopBridge`，连接失败即抛错，不得显示伪造的“已保存”。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `desktop/src/main.tsx` | 主窗口入口：`createDesktopBridge({ seedMockData: true, mockLatencyMs: 140 })`，StrictMode 挂载 `App` |
| `desktop/src/floating.tsx` | 悬浮球入口：`seedMockData: false`，Mock 下用 `window.open` 实现“打开主窗口” |
| `desktop/src/app/App.tsx` | Search-First 主布局：左侧历史抽屉（`Ctrl+B` 折叠）、`SearchHomePage`、右侧 `ItemDetailDrawer`、任务中心/设置/文件拖放与右上角进度胶囊 |
| `desktop/src/components/history-drawer/SearchHistoryDrawer.tsx` | 左侧搜索历史抽屉：新搜索、历史过滤、置顶/时间分组、`AI 推荐`/`本地检索` 徽标、置顶/删除/清空确认框，底部常驻任务中心、设置、主题切换与模式状态 |
| `desktop/src/components/search-home/{SearchHomePage,SearchHeroBar,EntityQuickStrip,AgentRecommendSection}.tsx` | Search-First 主页三态（空态居中 / 实时检索 / Agent 混合画布）、`+` 快速收入与多维筛选浮层、实体直达条、Perplexity 风格深度推荐与追问输入 |
| `desktop/src/components/presenters/{SafeMarkdown,FormatContentViewer,formatRegistry,SearchResultFeed}.tsx` | 纯 React 安全 Markdown、多格式受控详情预览（图片 Lightbox/音视频/PDF/JSON 树/表格/密码隔离）、格式分发卡片与 `auto/list/grid/gallery` 四视图结果流 |
| `desktop/src/components/agent-presentation/{PresentationHost,WidgetSandboxFrame}.tsx` | Track A 10 类声明式视图宿主 + Track B 零信任离线沙箱 `iframe`（仅 `allow-scripts`、零联网 CSP、每实例 `nonce` `postMessage` 桥与 `allowedItemIds` 资产域隔离） |
| `desktop/src/components/ItemDetailDrawer.tsx` | 右侧滑出条目详情抽屉：组合 `FormatContentViewer` 与 `ItemDetailPanel`，支持删除确认与 Escape 关闭 |
| `desktop/src/hooks/{useSearchHistory,useSearchWorkspace}.ts`、`desktop/src/lib/{assetUrl,presentationTypes}.ts` | 搜索历史与三态搜索/Agent 编排 Hook、`iw-asset://` 受控资产 URL 构造与双轨 presentation 安全解析 |
| `desktop/src/search-workspace.css` | Search-First 主工作区样式入口：`@import` 拆为 `styles/search/` 11 个模块（shell/drawer/home/searchbox/results/agent/presentation/feed/viewer/markdown/misc），级联顺序与原单文件一致 |
| `desktop/src/components/AgentPanel.tsx` | Agent 面板组合（189 行）；消息列表/输入区/历史面板在 `components/agent-panel/`，流式与历史状态在 `hooks/useAgentStream.ts`、`useAgentHistory.ts`，文案纯函数在 `lib/agentText.ts`；「允许本次写入」的勾选状态在 `useAgentStream`，发送后复位 |
| `desktop/src/components/CaptureComposer.tsx` | 收入抽屉的普通/密码两种模式：普通模式为文本收入（标题可空、Ctrl+Enter 提交、云端开关默认关闭、保存反馈）；密码模式为「描述 + 密码」，密钥不落 localStorage、成功后立即清空且不渲染云端开关 |
| `desktop/src/components/ItemList.tsx` | 条目列表：骨架屏、空态、无结果、选中态、标签与摘要、卡片删除按钮/内联确认/真实错误、`hasSecret` 的锁形标记（`aria-label="含密码"`，永不显示明文） |
| `desktop/src/components/ItemDetail.tsx` | 详情：正文、修订、类别/格式/标签、来源（本机路径默认折叠）、密码区（显示密码/复制/30 秒自动隐藏、`secret_store_error` 文案）与云策略显示/切换 |
| `desktop/src/components/SearchField.tsx` | 搜索框与清除按钮 |
| `desktop/src/components/TaskCenter.tsx` | 任务中心对话框（364 行）：按条目聚合任务卡、类型徽标与聚合状态、筛选、批量取消/重试、详情模态窗（含该条目的叙事列表）；纯分组逻辑在 `lib/jobGroups.ts`，缓存/叙事在 `hooks/useJobDetailsCache.ts`、`useNarratives.ts`，子组件在 `components/task-center/` |
| `desktop/src/components/JobDetailsPanel.tsx` | 任务状态/错误、流水线 attempt/工序结果、阶段与全局日志、读取失败重试 |
| `desktop/src/components/SettingsDialog.tsx` | 设置对话框：模型提供商 / 数据存储 / 解析引擎 / 向量检索 / 任务流水线 / 记忆六分组；props 为 `parsing/models/storage/pipeline/embedding` 控制器、记忆分区用的 `bridge` 与 `whisper` 控制器，分区组件在 `components/settings/` |
| `desktop/src/components/settings/MemorySettingsSection.tsx` | 记忆分区：三个采集开关（只提交改动字段）、默认设置徽标与设置版本、两步清除行为历史（一次性令牌只在组件 ref）、条目列表 / 详情正文翻页 / 反馈（confirm / reject / pin→unpin） |
| `desktop/src/lib/memoryText.ts` | 记忆界面纯函数：kind/status/evidence/intent 文案、条目标题（不含正文）与稳定错误码文案映射（含 `validation_error` 字段级提示） |
| `desktop/src/components/settings/EmbeddingSettingsSection.tsx` | 向量检索分区：外部提供商表单、内置模型卡片（下载/取消/进度/校验/删除/使用）、推理设备（自动/仅 CPU）与运行设备/回退原因、向量状态与重建 |
| `desktop/src/hooks/useEmbeddingSettings.ts` | 向量页读取、保存、下载进度轮询/取消、删除/校验、重建与迟到响应失效 |
| `desktop/src/components/PipelineSettingsPanel.tsx` | 流水线模型下拉（已配置 provider+model）、按核心 definitions 渲染工序卡片与动态选项，草稿校验、保存与真实错误 |
| `desktop/src/components/ModelProvidersPanel.tsx` | 提供商卡片、编辑器、模型行、获取模型、测试连接、保存与撤销（329 行）；规则在 `lib/providerRules.ts`，草稿/发现/探测在 `hooks/useProviderDrafts.ts`、`useModelDiscovery.ts`、`useConnectionProbe.ts`，子组件在 `components/model-providers/` |
| `desktop/src/components/DevModeBanner.tsx` | `persistence=false` 时显示开发模式横幅 |
| `desktop/src/components/ErrorNotice.tsx` | 通用错误块，可选重试 |
| `desktop/src/components/EmptyState.tsx` | 通用空状态，可选操作按钮 |
| `desktop/src/floating/FloatingBall.tsx` | 悬浮球：纸质圆圈外观、唤起主窗口、拖动、文件投放（拖入时显示纸签「松开收入」） |
| `desktop/src/floating/PaperRing.tsx` | 悬浮球外观：11 条纸带绕心互压、全封闭无孔，固定种子生成 SVG，纸纹/手撕边/压叠投影均为 SVG 滤镜；每条纸带带拉扯参数（幅度/延迟/转向），深浅主题各一套纸色 |
| `desktop/src/hooks/useLibrary.ts` | 全部/分类/叙事视图、类别过滤、列表/搜索（180ms 防抖、上限 50）/选中详情/收入状态机（文本与密码共用写后刷新路径）；引用与收入回全部视图 |
| `desktop/src/hooks/useLibraryCollections.ts` | 分类计数与最近 200 条叙事资源；按文件页/叙事视图启停，独立错误、刷新与迟到响应失效 |
| `desktop/src/components/library-workspace/` | `LibraryPage` 三视图组合、检索方式与标签过滤、收入抽屉；`CategorySidebar` 分类栏；`NarrativeBrowser` 叙事卡片/详情/成员读取；`SemanticHitList` 语义命中列表（相关度 + 命中片段）；`ItemDetailPanel` 详情 + 关联 + 叙事用途 + 纠错；`libraryLabels.ts` 文案过滤 |
| `desktop/src/library-workspace.css` | 文件检索独立样式：分类三栏、全部/叙事两栏、深色主题、1100–560px 响应式与 reduced-motion；装饰性紫/绿点缀已按规范移除，仅叙事状态保留语义绿（`--library-ok`） |
| `desktop/src/hooks/useJobs.ts` | 任务轮询（面板 1.5s、后台 4s）、状态计数、完成回调 |
| `desktop/src/hooks/usePipelineSettings.ts` | 设置打开时读取流水线视图与流水线模型（独立错误）、完整草稿保存、模型保存/清除、迟到读取失效与真实错误 |
| `desktop/src/hooks/useFileDrop.ts` | 监听 Tauri 拖放事件，逐个收入并提示结果 |
| `desktop/src/hooks/useAsyncResource.ts` | 共享异步原语：`useRequestGuard`（迟到响应作废）、`useAsyncResource`（data/state/error/load/refresh，可选轮询）、`useSaveAction`（saving + 错误文案 + 失败重抛） |
| `desktop/src/hooks/useAgentStream.ts`、`useAgentHistory.ts` | Agent 流式轮询/停止/迟到失效与历史会话加载/切换 |
| `desktop/src/hooks/useParsingSettings.ts` | OCR/ASR 设置读取、保存与引擎状态 |
| `desktop/src/hooks/useProviderStorageSettings.ts` | 多提供商设置、独立密钥、模型发现/连接测试、数据目录读写 |
| `desktop/src/bridge/DesktopBridge.ts` | 桌面唯一数据接口、`DesktopBridgeError`、稳定错误码、`describeError` |
| `desktop/src/bridge/types.ts` | `export * from "./generated"` 加纯界面常量（标签/预设）；数据字段禁止手写镜像 |
| `desktop/src/bridge/generated/` | `iw-core::dto` 经 ts-rs 生成的 TypeScript 类型（111 个文件：110 类型 + `index.ts`），禁止手改；含搜索历史、受控资产预览、扩展检索命中与双轨 Agent 上下文 |
| `desktop/src/bridge/MockDesktopBridge.ts` | 纯内存实现：演示条目、搜索历史、切片式流式运行与双轨演示 presentation、内存会话/提供商/目录 |
| `desktop/src/bridge/TauriDesktopBridge.ts` | `invoke` 调用同名命令，原样保留 `IwError` 稳定码并声明嵌入式能力边界 |
| `desktop/src/bridge/commandContract.test.ts` | 命令契约门禁：`lib.rs` 注册 ↔ `TauriDesktopBridge` 调用 ↔ `desktop-contract.md` §3 三集合相等（当前 70） |
| `desktop/src/bridge/createDesktopBridge.ts` | 按 `isTauriRuntime()` 选择 Tauri 或 Mock |
| `desktop/src/lib/fileDrop.ts` | `MAX_DROP_FILES = 20`、去重、逐个收入与错误汇总 |
| `desktop/src/lib/theme.ts` | 界面主题：`light`（晨雾）/ `dark`（石墨），`data-theme` 属性 + localStorage `infoworld.theme`，纯界面偏好不经核心 |
| `desktop/src/lib/format.ts` | 时间格式化与 96 字摘要 |
| `desktop/src/platform/tauriWindow.ts` | 运行时判定与原生拖动（浮窗固定 96×96，不再改尺寸） |
| `desktop/src/styles.css` | 全局样式入口：`@import` 拆为 `styles/` 18 个模块（tokens/theme-dark/base/capture/items/detail/floating/task-center/settings-base/sidebar/agent-panel/settings-dialog/providers/theme-dark-components/pipeline/embedding/library-extras/motion），顺序即级联顺序 |
| `desktop/src/test/setup.ts` | Vitest 初始化：jest-dom 匹配器与每例 `cleanup` |
| `desktop/src/test/bridgeStub.ts` | 完整 `DesktopBridge` 测试桩与默认设置 |

## 当前实现

### 界面结构与页签

- 2026-12-06 起界面视觉遵循「晨雾 / 石墨」规范（[`../ui-design-spec.md`](../ui-design-spec.md)）：浅色为冷灰白底（`#F3F5F9`）+ 墨色强调（`#0F172A`），深色为石墨底（`#0B0C0E`）+ 近白强调（`#F3F4F6`）；彩色只出现在品牌标（蓝渐变 `--logo-bg`）、格式图标（实心色块 + 白色图形）、缩略图与状态点四处，语义色为错误=红 / 警告降级=蓝 / 成功在线=绿；字体为 Segoe UI Variable Text 与 Cascadia Mono 栈；全部颜色经 CSS 变量（`styles/tokens.css` / `styles/theme-dark.css`）与 `[data-theme="dark"]` 覆盖块驱动，主题切换逻辑不变。
- 主题切换：`lib/theme.ts` 读写 localStorage `infoworld.theme`（仅 `light`/`dark`，默认 light），`main.tsx` 与 `floating.tsx` 挂载前 `applyInitialTheme()` 防闪烁；`App` 侧栏底部有「深色模式/浅色模式」切换按钮（`aria-label` 随当前主题变化）。
- `App` 默认页签为 `agent`；两个 `role="tab"` 按钮（`workspace-tab-agent|library`）带 `aria-selected`、`aria-controls`，仅当前页签 `tabIndex=0`，方向键/Home/End 在 `handleTabKeyDown` 中切换并移动焦点。
- 两个面板用 `hidden` 隐藏而非卸载，因此切页签不会丢 Agent 会话状态。侧栏底部任务中心按钮用 `aria-haspopup="dialog"`，徽标只显示 `counts.running`（真正正在运行的任务数），为 0 时不显示、不再回退失败数；任务中心“进行中”页签同样显示 running 任务数，排队/待重试只进上方统计。运行模式显示 `开发模式` / `本地核心` / `核心未连接`。
- 文件检索页已按用户确认的原型落地：默认“分类浏览”，另可切换“全部条目”“叙事浏览”；顶部保留 `读取中` / `N 条匹配` / `N 条`（叙事情为 `N 条叙事`），收入控件默认收起到“收入条目”抽屉。分类为三栏（类别/条目/详情），全部为两栏，叙事为“叙事卡片 + 详情”两栏；页签支持左右/Home/End。
- 分类栏读取 `listCategories` 的真实计数，选择类别后 `searchItems({category})` 在核心查询阶段过滤，关键词仍可在类别内搜索；选中类别后不显示不可信的全局总数。叙事读取 `listNarratives({limit:200,offset:0})`，本地按标题/用途/摘要过滤；成员逐个 `getItem`，有加载/错误重试/缺失条目状态，点击成员回到全部视图与原文。任务 settled、文件/文本收入刷新对应集合，删除成功后刷新分类计数（失败不刷新），切走视图的迟到集合/成员响应作废。
- 检索方式与标签过滤（2026-12-04，M6 T6.2b）：工具栏有「关键词 / 混合 / 语义」三按钮（`aria-pressed`，默认关键词 = 旧行为）与标签输入（回车 / 失焦按空白拆分提交，全部包含的 AND 过滤）；叙事视图隐藏两者。`useLibrary` 规则：空关键词始终走 `searchItems`；非空关键词 + 混合/语义走 `searchHybrid({limit:20, mode: hybrid|vector})`，命中是 chunk 级，由 `SemanticHitList` 渲染（类型、时间、标题、命中片段、分类、标签、`相关度 x.xxx`，无删除按钮），按 `itemId` 去重计数；`degraded` 时显示 `role=status` 的降级说明。`searchHybrid` 失败进入错误态并保持命中列表形态，**不回退**到关键词结果。标签 / 模式变化立即重读（不经 180ms 防抖）并清掉引用定位；进入叙事视图清空标签；引用跳转（`openItem`）与收入（`captureText`）清掉类别、关键词与标签，保证目标可见。
- 详情面板（2026-12-04，M6 T6.2c）：`ItemDetailPanel` = `ItemDetail` + 关联条目（`relationsForItem`，显示对端标题、分数、共享分类/标签、语义相似度，可点击跳到对端）+ 所属叙事与用途（`narrativesForItem`，标题 / 用途 / 摘要）+ 分类与标签内联纠错。纠错只提交 `category` 与 `tags`（`expectedRevision` 取当前 revision），成功以核心写后读回的 `LibraryItem` 为准（`useLibrary.applyUpdatedItem` 放回详情、列表条目与命中，不重读），并提示「流水线不会再覆盖此分类」（核心的人工分类锁）；`revision_conflict` 提示后由上层重读详情，其他错误保留草稿。关联 / 叙事两路独立状态机（`useItemContext`），同一条目被重新读取时两路各重读一次。
- 真实实现位于 `components/library-workspace/` 与 `library-workspace.css`；原型 HTML 与验收截图已按用户要求在交付后移除，仅保留实现、测试与审查记录。

### 文件收入与拖放

- 文本：`CaptureComposer` → `useLibrary.captureText` → 清空查询、新条目置顶、选中该条目并再读一次 `searchItems("")`；空文本在本地报错，Ctrl+Enter 提交。
- **云策略显式开关（2026-12-04，M3 T3.4 审查）**：`CaptureComposer` 在标题之后、提交按钮之前渲染复选框 `#capture-cloud`（「允许云端模型处理这条内容」）。核心自 T3.4 起把新收入缺省为 `local_only`，因此该框**默认不勾选**、不勾选时**不传** `cloudPolicy`（由核心缺省生效）；勾选时传 `cloudPolicy: "cloud_allowed"`。收入成功后连同草稿一起复位，下一条不会继承上一次的选择；收入失败或本地校验失败时保留勾选，便于改正后重试。
- **密码收入模式（2026-12-04，M3 T3.6）**：抽屉顶部有「普通 / 密码」两个 `aria-pressed` 按钮（`role="group"`，键盘可达）。密码模式下：描述复用 `#capture-text`（label「描述」）、标题 `#capture-title`、密钥 `#capture-secret`（`type="password"`、`autoComplete="new-password"`）；提交调 `useLibrary.captureSecret` → `bridge.captureSecret({ description, secret, title })`，**不传** `cloudPolicy` / `securityLevel`（核心缺省 `private + local_only`），错误走 `describeError`。密码模式**不渲染** `#capture-cloud`；普通模式复选框行为不变。密码只存在于组件 state，不写 `localStorage`，提交成功后立即清空；失败保留草稿便于重试。切换模式清空错误与反馈，切回普通模式立即清空密钥输入。
- 文件选择：仅非 Mock 模式渲染“选择文件…”，点击后 `bridge.pickFiles()` → `fileDrop.capturePaths(paths)`，`picking` 期间按钮禁用。
- 拖放：`useFileDrop` 只在 `runtime === "tauri"` 时注册 `getCurrentWebview().onDragDropEvent`；`enter/over` 显示投放覆盖层，`drop` 后交给 `captureDroppedPaths` 逐个 `captureFile`。
- 收入成功后的联动（`App` 的 `useFileDrop` 回调）：刷新列表与任务、打开任务中心、切到文件检索页、选中首个条目，并在 2500ms 后再刷新列表与详情以显示解析正文；失败只显示首个错误，不会标记成功。
- `captureDroppedPaths` 去重空白路径、最多 20 个，逐文件计数 `captured/failed/skipped` 并返回 `firstError`；部分失败仍保留成功收入的结果。
- 删除：卡片右上角“删除条目”先进入内联确认（取消/确认删除），确认后 `useLibrary.deleteItem` → `deleteItem`；成功后重读当前搜索与列表，删除选中项时按既有规则回退到首条或空详情，失败在卡内显示真实错误并保留条目；整卡主体与删除按钮是兄弟按钮，避免嵌套交互。

### 条目详情

- `ItemDetail` 在类别之后、保存方式之前显示格式徽标：`formatLabel(item.format)` 命中固定中文标签（PDF/Word/Excel/PPT/HTML/Markdown/JSON/文本/图片/音频/视频），未知非空 token 转大写，缺省/`null`/空串不渲染；`.detail-format` 目前没有专属样式，视觉上仍是普通文本。
- **密码显示（2026-12-04，M3 T3.6）**：`hasSecret` 且提供了 `onRevealSecret`（`ItemDetailPanel` 缺省接 `bridge.revealSecret`）时显示「密码」区与「显示密码」。点击后本地解密，明文只进入 `SecretSection` 的组件 state 并渲染在一个文本节点，同时出现「复制」（`navigator.clipboard.writeText`，不可用或失败时给出 `role="alert"` 的可见提示，不把明文拼进错误）与「隐藏」。**30 秒**后、切换条目或关闭详情自动隐藏；切换/卸载同时清理自动隐藏定时器并作废在途解密（`useRequestGuard`），上一条的明文不会写进新条目。`secret_store_error` 按 `error.details.reason` 给可读文案：`no_secret` →「这条记录没有保存密码」、`decrypt_failed` →「密码解密失败，数据可能被改动」、`key_unavailable` →「本机保险箱密钥不可用」，其它原因走 `describeError` 兜底。明文不进 URL / `localStorage` / console / DOM 属性。
- **云策略（2026-12-04，M3 T3.6）**：详情显示「当前策略：本地处理 / 允许云端模型处理」；`editable && onUpdateItem` 时提供复选框，提交 `updateItem({ itemId, expectedRevision, cloudPolicy })`。成功以核心写后读回的 `LibraryItem` 走既有 `onItemUpdated` 回填（`LibraryPage` → `useLibrary.applyUpdatedItem` + 刷新分类/叙事集合）。`securityLevel === "private"` 时控件禁用并说明「私密条目只能在本地处理」（界面不提供放宽入口）。`revision_conflict` 沿用 T6.2c 文案「条目已被更新，已重新读取，请重试」、保留用户选择并触发上层重读详情；其它失败回退原策略并显示真实错误。
- 列表卡片对 `hasSecret` 条目显示锁形标记（`role="img"` + `aria-label="含密码"`），卡片与列表永不显示密钥明文。
- 列表卡片显示类型、时间、标题、摘要、类别、格式与标签，并保留删除入口；`ItemList` 支持按当前类别显示无条目空态，不混淆关键词无结果与整个信息库为空。

### 搜索历史（同轮合并）

- 输入时的实时检索不写历史；点击本地结果记录 `instant_click`，按 Enter 提交 Agent 记录 `agent`。2026-12-06 起，相同 trim query、规范化检索模式与完整筛选条件在最近更新时间的十分钟滑动窗口内跨两种 kind 合并，同一轮只在左侧抽屉显示一条。
- 本地点击后提交 Agent：原记录改为「AI 推荐」并绑定 session，保留点击条目、置顶与创建时间；先提交 Agent 再点击本地结果：只更新原 Agent 记录，不新增「本地检索」。因此恢复历史时仍可回放 Agent 会话。不同 Agent session、不同 query/mode/filters 或窗口外搜索仍分别成行；schema v7 不变，既有重复行不做启发式迁移。
- 合并发生在核心存储层，不是抽屉的显示分组；`MockDesktopBridge` 使用同一匹配键、窗口与 Agent 保留规则，但数据仍只在内存且 `persistence=false`。

### Agent 对话与流式

- `ask()` 先 `agentStart({ question, sessionId })`，再每 120ms 调 `agentEvents(runId, cursor)`；`text` 事件累加正文，`tool/start` 显示“正在检索本地信息…”等活动文案，`tool/end` 清除活动，`done` 时优先进累计文本、其次 `result.answer`，并按 `status` 兜底文案（`llm_unavailable` / `empty_reply` / `no_answer` / `cancelled`）。
- 停止：`stopActiveRun(true)` 递增 `requestRef`、调用 `agentCancel(runId)`、停止轮询，保留已收到文本并把消息标为 `cancelled`；组件卸载同样只取消运行、不再更新 React 状态。
- 输入：Enter 发送、Shift+Enter 换行、输入法合成期间不发送；`pending` 时发送按钮禁用且 `pendingRef` 阻止重复提交。
- **允许本次写入（2026-12-05，M5 T5.5b）**：输入区上方有复选框 `agent-allow-writes`（`id` + `data-testid`）与说明「允许后 Agent 可在本次对话中新增 / 修改条目与记忆条目，高风险操作仍需逐次确认」。默认不勾选、流式期间禁用；勾选时 `agentStart` 附带 `confirmedTools: ["info_capture","info_update","memory_upsert","memory_feedback"]`，不勾选时**不出现该字段**（保持旧的只读参数形状）。授权逐次有效：每次真正发出提问时 `useAgentStream` 先把 `allowWritesRef` 复位并 `setAllowWrites(false)`，失败重试与后续提问都回到只读。工具活动文案复用 `lib/agentText.ts` 的 `toolActivity`：`memory_upsert` →「正在写入记忆条目…」、`memory_feedback` →「正在确认记忆条目…」；文案只按**工具名**生成，不读取或渲染工具参数里的 title / content。
- 失败：保留已收文本、展示错误卡与“重试上一条问题”，重试不重复追加用户消息。
- 引用：点击引用调用 `App.openLibraryItem`，切到文件检索并打开详情；`useLibrary` 用 `pinnedIdRef` 允许引用目标超出当前 50 条列表。

### 历史会话

- 头部“历史会话”按钮带 `aria-expanded`，打开时 `listAgentSessions({ limit: 30, offset: 0 })`；点击面板外部或按 Escape 关闭。
- 选择会话：先 `stopActiveRun(false)`，再 `getAgentSession`，把消息映射为 `AgentMessage`（缺 `status` 时按是否有正文推断 `answered`），复用该 `sessionId` 继续提问；加载失败会重新展开面板并给出错误与重试。
- `新对话` 生成新的 `session-<uuid>`、清空消息与失败态；运行完成且历史面板打开时自动刷新列表。

### 任务中心

- `useJobs` 在面板关闭时每 4s、打开时每 1.5s 拉取 `listJobs({ limit: 100 })` 与 `jobCounts()`；`runtime !== "tauri"` 时不轮询，直接置 `ready` 且无任务。
- 仅在任务“首次观察之后由非 succeeded 变为 succeeded”时触发 `onSettled`（`App` 用它刷新列表与详情），首次看到的历史任务不触发。2026-12-04 起「新观察到的任务已经是 succeeded」也会触发（每轮轮询至多一次、取列表首个），否则流水线在轮询间隔内完成时列表与分类计数不会刷新。
- `TaskCenter` 按 `itemId` 聚合任务卡：同一条目的解析/嵌入/流水线/记忆任务合并为一张卡，类型徽标按最差状态着色、同类任务折叠 `×N`；`itemId` 为空的维护任务每个 job 单独成卡。组状态优先级 `running > queued > retry_wait > failed > cancelled > succeeded`，进度取组内平均，组内按 `updatedAt`/id 倒序、组间按最新更新时间倒序。
- 三个筛选（进行中/失败/全部，失败含 `cancelled`）按聚合组过滤；顶部五状态计数仍从 `jobCounts` 按任务计，footer 明示“同一条目的任务已合并为一张卡片”；进行中卡片可批量取消 active job，失败/已取消卡片可批量重试 retryable job。
- 点“详情”打开模态窗（`role="dialog"`）：左侧列出该条目全部任务（类型/状态/尝试/更新时间），右侧复用 `JobDetailsPanel` 展示选中任务详情；默认加载最新任务，按 jobId 缓存，加载/错误/重试沿用详情组件的 state；轮询刷新不清空模态窗，组从列表消失时自动关闭。
- 进行中的任务详情自动重读（2026-12-04，M6 T6.4）：选中的任务详情已到达且状态为 `queued` / `running` / `retry_wait` 时，`useJobDetailsCache` 每 `JOB_DETAILS_POLL_MS = 1500` 静默重读一次（不切到 loading、不闪烁；瞬时失败保留上一份详情，下一轮重试；同一任务同一时刻只有一个在途请求），进入终态、关闭模态窗、切换任务或卸载即停止。`pipeline == null` 时 `JobDetailsPanel` 按任务类型与状态区分文案：流水线任务排队/待重试显示「尚未开始，工序记录会在开始后出现」、运行中显示「正在运行，工序记录会在完成后出现」，其余才是「该任务不是流水线任务」。
- Escape 两级关闭（先模态窗、再任务中心），遮罩点击分别关闭；打开聚焦关闭按钮、关闭回焦“详情”按钮。模态窗没有焦点陷阱（已知限制）。`itemId` 为空时卡片不显示“查看条目”。
- 详情只调用 `getJobDetails`，不重试任务、不执行模型；切换/关闭使迟到响应失效。
- 模态窗顶部新增“叙事”区：打开时按 `itemId` 调 `narrativesForItem`，展示该条目的叙事标题、用途、状态与成员数；空态提示需要允许云端、配置流水线模型并重跑流水线；读取失败可单独重试叙事，不重试任务。轮询刷新不清空；无 itemId 的维护任务提示“不属于信息条目”。

### 设置与模型提供商

- 六个分组（`model` / `storage` / `parsing` / `embedding` / `pipeline` / `memory`，默认 `model`），键盘左右/上下/Home/End 切换；Mock 模式顶部固定提示“仅修改当前实例，不会写入磁盘”。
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

### 记忆设置、条目与反馈（2026-12-05，M5 T5.5b）

- 设置页新增「记忆」分区（`MemorySettingsSection`，挂进 `SettingsDialog` 并由 `App` 传入同一个 `DesktopBridge`）。分区只在被选中时读取：`getMemorySettings` + `memoryFind({ limit: 20 })`，切走分区保留草稿但不再发请求。
- 三个开关：`memory-demand-collection`（行为采集，默认开）、`memory-store-query-text`（保存查询文本，默认关，说明「关闭时只保存规范化哈希」）、`memory-session-preferences`（会话后候选偏好，默认关）。草稿与已保存视图逐字段比较，`memory-settings-save` **只提交改动过的字段**，三个都没改时禁用；保存成功用核心返回的视图覆盖草稿并显示新的 `settingsRevision`，失败保留草稿与真实错误。分区标题右侧在 `view.defaults === true` 时显示 `memory-settings-defaults-badge`（「默认设置」），保存成功后该徽标消失（核心已持久化）。
- 清除行为历史是两步：点 `memory-clear-history` → `memoryRequestConfirmation({ operation: "memory_clear_behavior_history" })` 拿一次性令牌 → 出现确认区 `memory-clear-history-confirm` → 点确认才 `memoryClearBehaviorHistory({ confirmationToken })`。成功显示 `clearedEvents` / `clearedDerivedDemands` / `keptEntries`（`memory-clear-result`）并重新读取第一页条目；`memory_confirmation_required` 显示「确认已过期，请重新发起」并关闭确认区（令牌一次性，不复用）。取消或切走分区即丢弃令牌。
- 条目列表 `memory-entry-list` 的每条 `memory-entry` 只渲染标题（`intent` 中文 + kind，或在没有 intent 时用 kind）与 kind / status / pinned / userConfirmed / evidenceState 徽标，**不含正文**；`memory-load-more` 只在核心返回的 `cursor !== null` 时出现，按 `{ limit, cursor }` 追加下一页。
- 点条目 → `memoryRead(entry.ref)` → 详情 `memory-entry-content`；`nextOffset !== null` 时出现 `memory-entry-content-more`（「加载更多正文」），点击带 `offset` 再读一页并**拼接**（覆盖会丢已读内容）。反馈按钮 `memory-feedback-confirm` / `memory-feedback-reject` / `memory-feedback-pin` 都带 `expectedRevision = entry.revision`；已 pinned 时第三个按钮文案与动作改为「取消固定」/`unpin`。成功用返回的 `MemoryEntrySummary` 原地替换列表里的那一条（不重读整页），版本冲突显示「条目已被修改，请重新读取」并按当前引用自动重读该条。
- 错误文案映射在 `lib/memoryText.ts`：`memory_not_found` →「条目不存在或已被遗忘」、`memory_suppressed` →「该主题已被遗忘」、`memory_invalid_ref` →「引用已失效」、`memory_cursor_expired` →「列表已过期，请重新加载」、`memory_confirmation_required` →「确认已过期，请重新发起」、`memory_revision_conflict` →「条目已被修改，请重新读取」；`validation_error` 按 `details.field`（`settings` / `limit` / `operation` / `action` / `confirmed_tools`）给字段级提示，未知字段与其它错误走 `describeError`。
- 样式：`.memory-*`（开关卡片、清除确认、条目列表与徽标、详情正文 `pre`、反馈按钮）追加在 `styles/library-extras.css`（拆分前为 `styles.css` 末尾），沿用主题变量，深色主题自动生效。

### 桥接接口与实现选择

- `createDesktopBridge` 以 `"__TAURI_INTERNALS__" in window` 判定：Tauri 用 `TauriDesktopBridge`，否则 `MockDesktopBridge`（默认 `seed: true`、`latencyMs: 120`）。
- `DesktopBridge` 共有 65 个方法（63 数据 + 2 窗口），全部异步，失败抛 `DesktopBridgeError`。2026-12-04 新增 `searchHybrid` / `semanticEntitySearch` / `updateItem` / `relationsForItem` 四个方法（Tauri 侧原样转发 `{ input }` / `{ itemId }`，校验与降级语义归核心），`searchItems` 的入参类型新增可选 `tags`；同日（T3.5）新增 `captureSecret` / `updateSecret` / `revealSecret` 三个密码方法，`revealSecret` 是唯一返回明文的方法，`DesktopBridgeError` 增加可选 `details`（承载核心 `IwError.details`，如 `secret_store_error` 的 `{ reason }`）。T5.5a 新增记忆七方法 `getMemorySettings` / `updateMemorySettings` / `memoryRequestConfirmation` / `memoryClearBehaviorHistory` / `memoryFind` / `memoryRead` / `memoryFeedback`（Tauri 侧分别转发 `{}` / `{ input }` / `{ limit, cursor }` / `{ reference }` 或 `{ reference, offset }`），`agentAsk` / `agentStart` 的入参新增可选 `confirmedTools`，缺省时不新增字段。错误码原样透传，不在 UI 层伪造默认设置或任务日志。T3.6 已把 `hasSecret` 接到列表锁形标记与详情「显示密码」，并在详情新增云策略显示/切换（`updateItem`）。记忆界面属 T5.5b，本轮未接任何组件。
- Mock：内存条目、会话、分类与显式演示叙事；分类从当前条目派生，文本收入默认“笔记”，叙事分页/按条目反查并随删除清理成员，关联由共享分类/标签从当前条目派生（`score` 固定 0.4、`semanticSimilarity` 恒 null、仅内存），`searchItems` 的标签为全部包含且忽略大小写；均不暗示真实 Worker 或模型结果。`agentStart` 把演示回答切成最多 8 段 `text` 事件并前置两个 `tool` 事件；`captureFile`、任务与文件选择器明确拒绝或返回空；数据目录固定为 `mock://memory/infoworld`。密码：`captureSecret` 把描述当普通条目（可列表/检索，缺省 `private + local_only`），明文只存在实例内的 `secrets` Map（`revealSecret` 是唯一出口，不落 `localStorage`），`updateSecret` 只在前移描述时 bump revision；没有密钥时抛 `secret_store_error` 且 `details.reason = "no_secret"`。记忆：设置、演示条目、正文与一次性令牌都只在实例内存（刷新即丢失、不落 `localStorage`），`memoryFind` 用 Mock 私有偏移游标分页、列表不含正文，`memoryRead` 只读当前版本（Mock 不保留历史 revision）并按码点偏移分页（默认 2000 字/页，读完 `nextOffset=null`），`memoryFeedback` 校验 revision 并 bump，两步清除与核心一样一次性消费令牌；Mock 的 `agentAsk`/`agentStart` 按核心白名单校验 `confirmedTools`（未知名字 / 原始数组超过 4 个 → `validation_error(field=confirmed_tools)`），但始终只读、不产生写入。
- Tauri：`invoke(command, args)` 同名转发到进程内 `IwCore`，不再启动 Python sidecar 或使用命名管道。全部 63 个数据方法使用 generated DTO 直连核心，`pickFiles`/`openMainWindow` 保留为纯窗口能力。结构化非空 code 原样保留并附 `details`，空 code 回退 `core_error`，非结构化异常归 `core_unavailable`；`info` 声明 `storage: "local-core"`、`persistence: true`。

## 不变量与安全约束

- Mock 必须可识别且不持久化：`info.persistence=false` 时主窗口显示 `DevModeBanner`、悬浮球标题标注“开发模式……仅内存数据”、设置页显示 Mock 提示；Mock 不写磁盘、不发 IPC。
- 密钥只写不读：`ModelProviderSettings` 没有任何密钥字段，界面只读取 `apiKeyConfigured` / `apiKeySource`；草稿 Key 仅存在于组件内的 `apiKeyDraft`，只作为 `listModels` / `testModel` / `updateModelProviderKey` 的入参发送，任何读取响应都不回传密钥。
- 不伪造成功：核心/连接错误一律抛出并展示；收入成功文案区分“已保存”与“开发模式，仅当前会话”。
- 本机路径：只接受拖放或文件选择器给出的绝对路径，界面不提供目录、通配符或任意路径输入；`ItemDetail` 只对 `file` 来源默认折叠本机路径，`text` 的 `inline:` 地址不渲染。
- 收入失败不丢条目：解析任务失败时条目与来源仍可列出与查看，任务中心显示稳定错误码。
- 密码保险箱界面：`revealSecret` 是唯一能拿到明文的桥接方法，界面只在 `ItemDetail` 的 `SecretSection` 里持有明文；明文只出现在点击「显示密码」后的一个文本节点，**不写 URL / `localStorage` / console / `data-*` / `aria-*` / 日志**。明文 30 秒后、切换条目或关闭详情即丢弃并清理定时器；「复制」失败只提示无法访问剪贴板，不把明文拼进错误文案。
- 密码收入缺省安全：密码模式不渲染云端开关、不传 `cloudPolicy`（核心缺省 `private + local_only`）；密码只存在于收入表单 state，成功后立即清空。`private` 条目的云策略控件禁用并说明只能在本地处理，界面不提供放宽 `private + cloud_allowed` 的入口（核心仍会拒绝）。
- 云策略写入使用 `expectedRevision`：`revision_conflict` 保留用户选择并提示重试，不伪造成功；成功后只以核心写后读回的 `LibraryItem` 回填详情与列表。
- 记忆界面默认只读：Agent 不勾选「允许本次写入」时 `agentStart` **不带** `confirmedTools`，核心按缺省只读运行；勾选只对这一次发送有效，发出后立即复位，失败重试也不继承（`useAgentStream` 的 `allowWritesRef` 在 `ask` 内先复位再发请求）。
- 记忆令牌只在内存：一次性令牌只存放在 `MemorySettingsSection` 的 `confirmationTokenRef`，不写 URL / `localStorage` / console，也不拼进任何错误文案或 DOM 属性；切走分区与卸载都会清空它，清除失败后不复用。清除必须在第二步确认之后才消费令牌，`memory_confirmation_required` 只显示「确认已过期，请重新发起」。
- 记忆正文与工具参数不外泄：条目列表只渲染核心给出的展示字段，正文只在点击条目后经 `memoryRead` 进入组件 state（`memory-entry-content` 的一个文本节点）；`toolActivity` 只按工具名给固定文案，不读取工具参数里的 title / content。
- 记忆写入都带版本：反馈固定发送 `expectedRevision = entry.revision`，`memory_revision_conflict` 显示「条目已被修改，请重新读取」并按当前引用自动重读该条，不静默重放写入。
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
- 密码显示与云策略开关已由真实 Tauri WebView E2E 场景 07 验收：密码模式收入（不渲染 `#capture-cloud`）、列表锁标与卡片无明文、描述关键词可检索、点击「显示密码」后 DOM 才出现明文、复制给出可见状态（「已复制到剪贴板」或剪贴板不可用时的「无法访问剪贴板」）、切换条目后明文消失、云策略「本地处理」+ 开关禁用。仍未在 GUI 实机验证：30 秒自动隐藏的到时行为（E2E 只验切换条目/卸载）、`key_unavailable`（DPAPI 不可用）与真实解密失败（只在单测桩中出现）。
- 记忆 UI（设置分区、两步骤清除、条目查看 / 反馈、Agent 写授权）已通过 Vitest `27 文件 / 367 passed` 与 typecheck，但**真实 Tauri WebView 未验收**：分区在固定 860×620 窗口里的滚动与深色主题、清除后列表刷新时序、长正文分页、以及「允许本次写入」真正让 Agent 落库都没有实机走过。Mock 与核心的已知差异使以下分支测不到：Mock 的 `agentStart` 只校验 `confirmedTools` 白名单、**仍不执行写工具**（所以授权在预览里是空操作）；`memoryRead` 不保留历史版本（`current` 恒 `true`、「保留的历史版本」徽标只在真实核心出现）；`memoryFind` 的游标是 Mock 私有偏移字符串而不是核心 keyset 游标；Mock 的 `memoryClearBehaviorHistory` 恒返回 0 事件 / 0 派生需求，真实删除数量未验证。Mock 的 `memory_find` `limit` 越界与核心同为 `validation_error(field=limit)`，但真实核心的错误 `message` 不同（UI 用固定字段文案，不依赖原文）。
- 2026-12-06 视觉重构只经 Vite dev + Chrome 无头 CDP 截图（Chromium）与 Vitest/typecheck/build 核对：**真实 Tauri WebView 的视觉与动画未验收**。规范两个可选项未实施：进度胶囊移到语义直达条右侧（§6.5，现仍在窗口右上角悬浮）、结果摘要关键词 `--mark` 中性高亮（§6.7，需要改摘要 DOM 渲染）。悬浮球纸圈本体艺术（`PaperRing.tsx` 程序化纸色）按原样保留（规范未涉及悬浮球），仅其外围镀铬件（投放浮层 / 状态与错误底 / 投影）中性化。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `desktop/src/app/App.test.tsx` | 开发模式横幅与空状态、收入抽屉与文本/文件收入、关键词过滤与清除、列表错误重试、任务中心/设置、页签键盘切换、引用跳转与超出 50 条目标、删除回退/失败保留、分类/叙事集合刷新；同轮本地点击→Agent 仅一条历史、保留 clickedItemId 并可恢复会话 |
| `desktop/src/components/CaptureComposer.test.tsx` | 8：普通模式 4 项（默认不勾选不传 `cloudPolicy`、勾选传 `cloud_allowed` 且成功后复位（含第二条不继承）、空文本不调桥接且保留勾选、桥接报错显示真实错误并保留草稿）+ 密码模式 4 项（提交 `captureSecret` 不传 `cloudPolicy`、密钥框 `type=password`/`autoComplete=new-password`、成功后清空描述与密钥、不渲染 `#capture-cloud`、切换模式清空密钥与错误、缺字段不调桥接、失败保留输入） |
| `desktop/src/components/library-workspace/LibraryPage.test.tsx` | 28：分类计数/选择/错误、类别总数防误显、三视图页签与键盘、收入抽屉、密码模式提交走 `library.captureSecret` 并 `collections.refresh()`、叙事默认/切换/成员读取/跳转/空态与错误、叙事搜索提示与数量；检索方式切换与 `aria-pressed`、标签提交、命中列表渲染与选中、降级提示、叙事视图隐藏控件、详情面板关联与纠错回填、真实 `useLibrary` 接线 |
| `desktop/src/components/ItemList.test.tsx` | 7：类别/格式展示、类别空态、删除确认与错误、原有无结果语义、`hasSecret` 锁形标记（`aria-label="含密码"`）与普通条目无标记、卡片文本不含明文 |
| `desktop/src/hooks/useLibrary.test.tsx` | 19：初始分类视图、类别立即过滤、视图/openItem/captureText 语义、`captureSecret` 走同一刷新路径（回到 all、置顶并选中密码条目）、删除/刷新保留类别、引用 pinned 与迟到响应 |
| `desktop/src/components/library-workspace/ItemDetailPanel.test.tsx` | 6：关联与叙事接线、纠错缺省走 `bridge.updateItem`、自定义回调与 `editable` 覆盖、同条目重读刷新上下文、密码缺省走 `bridge.revealSecret`、云策略缺省走 `bridge.updateItem` 并回传写后条目 |
| `desktop/src/hooks/useLibraryCollections.test.tsx` | 8：集合启停、最近 200 条叙事、独立错误、refresh 规则、禁用 no-op 与分类/叙事迟到响应失效 |
| `desktop/src/components/AgentPanel.test.tsx` | Enter/Shift+Enter 与流式期防重复、工具活动与逐段文本、引用补齐与打开、停止保留文本、启动失败与重试不重复用户消息、`answer=null` 的诚实文案、历史展开/切换/续聊、历史空/失败/重试、切换会话先停止、会话 ID 复用与新对话重置；「允许本次写入」（不勾选不带 `confirmedTools`、勾选带四个写工具、发送后复位）与记忆写工具的活动文案不显示工具参数里的 title / content |
| `desktop/src/components/ModelProvidersPanel.test.tsx` | 卡片/密钥状态/当前标记、模型行与 Base URL 后整表保存、切换活动提供商、删除确认、添加预设、获取模型后勾选加入、测试连接成功与真实错误、新 Key 在保存提供商之后写入、Go 端点提示与一键切换、撤销修改、读取失败重试 |
| `desktop/src/components/SettingsDialog.test.tsx` | 23：六分组与键盘、模型/存储/解析错误、流水线模型下拉独立保存/清除/无选项/错误、流水线工序显示/启停/选项保存、后端错误、空白/非法数字阻止保存、向量分区设备偏好与运行状态、记忆分区读取（默认设置徽标、三开关初始值、保存禁用、设置版本） |
| `desktop/src/components/settings/EmbeddingSettingsSection.test.tsx` | 17：三模型与使用中状态、外部/本地模式切换、两列模式容器、切换时按需滚动、完整参数保存、维度本地校验、下载/进度/取消、安装后校验/删除/启用、使用中禁删、重建 chunk 进度、错误与 Mock 禁用、推理设备单选/保存/GPU 状态/CPU 回退原因/哈希禁用 |
| `desktop/src/components/settings/MemorySettingsSection.test.tsx` | 15：三开关初始值来自 `getMemorySettings` 且未改时保存禁用、只提交改动字段与保存后覆盖视图/版本/徽标消失、`defaults` 徽标、两步清除（先 request 后 confirm、成功计数并刷新列表、令牌不落 localStorage / console / URL / DOM）、切走分区丢弃令牌、`memory_confirmation_required` 文案、条目徽标且列表不含正文、`cursor=null` 隐藏加载更多并按游标追加、正文 `nextOffset` 翻页拼接、反馈 `expectedRevision` 与列表原地替换、已 pinned 发 `unpin`、版本冲突文案与自动重读、`memory_not_found` / `memory_suppressed` / `memory_invalid_ref` / `memory_cursor_expired` / `validation_error(field=limit)` 文案映射与 `describeError` 兜底 |
| `desktop/src/components/settings/EmbeddingProgressBadge.test.tsx` | 3：无操作不渲染、下载百分比与跳转、重建 chunk 进度 |
| `desktop/src/components/TaskCenter.test.tsx` | 25：聚合单卡/类型徽标/聚合进度、不同 item 与空 itemId 分卡、三筛选、进行中页签按 running 计、批量取消/重试、模态窗默认最新任务/切换缓存/Escape 两级/遮罩、轮询保留模态窗、读取失败重试、组消失关闭、叙事加载/列表/空态/失败重试/切任务不重复/关闭后迟到丢弃 |
| `desktop/src/hooks/useJobs.test.tsx` | 3：轮询 settled、读取失败重试、runningCount 与 activeCount 区分 |
| `desktop/src/hooks/usePipelineSettings.test.tsx` | 打开读取、模型读取失败隔离、保存后使用核心视图、模型保存成功/失败/保存中抑制、失败与重试、迟到读取失效 |
| `desktop/src/components/ItemDetail.test.tsx` | 31：文本来源不显示 `inline:` 地址、文件路径默认折叠点击后展开、URL 显示完整地址、类别与标签、格式徽标（`format: "pdf"` → “PDF”）、分类/标签纠错；密码显示（`hasSecret` 门控、明文与复制、剪贴板不可用提示、`vi.useFakeTimers()` 驱动 30 秒自动隐藏、切换条目/卸载清理定时器、`secret_store_error` 三种 `reason` 文案与兜底、明文不写 `localStorage`/console/DOM 属性）；云策略（normal 切换并回填、private 禁用、`revision_conflict` 保留选择、其它失败回退） |
| `desktop/src/floating/FloatingBall.test.tsx` | 3：点击唤起主窗口、纸质圆圈渲染且无旧快速收入入口、文件拖放收入计数 |
| `desktop/src/hooks/useFileDrop.test.tsx` | 悬停显示投放层、拖入后逐个收入并回调、失败显示错误且不标记成功 |
| `desktop/src/hooks/useJobs.test.tsx` | 轮询到 succeeded 只触发一次 `onSettled`、读取失败保留错误且重试恢复 |
| `desktop/src/lib/fileDrop.test.ts` | 去重后按顺序逐个收入、单文件失败不影响其余并返回首个错误、数量上限与忽略数 |
| `desktop/src/bridge/MockDesktopBridge.test.ts` | 46：内存收入/搜索、分类派生与类别过滤、叙事分页/反查/删除清理、返回副本与实例隔离、`persistence=false`、Agent 流式/会话、多提供商与目录等既有边界；`searchHybrid` 匹配与类别/标签过滤、`semanticEntitySearch` 的 category/tag 命中与 `itemCount`/`total`、`updateItem` 成功/`revision_conflict`/`item_not_found`、`searchItems` 标签 AND 过滤（大小写不敏感）、`relationsForItem` 由共享分类/标签派生且不持久化；`captureSecret`（描述可检索、DTO 无明文、`secret_not_supported`、无密钥 `secret_store_error` + `details.reason`）与 `updateSecret`（只换密钥不动 revision/`updatedAt`、改描述前移 revision、`revision_conflict`/`validation_error`/`item_not_found`）；记忆七方法（设置返回副本与空补丁 `validation_error(field=settings)`、合并后版本号前移、条目列表分页与 12 字段投影、正文只由 `memoryRead` 返回、`memoryFeedback` 的版本冲突/未知条目/未知动作、两步一次性令牌不能重放且令牌只在内存）；同轮历史两种写入顺序均只一条、保留点击/置顶/session 且不同 Agent session 不互并 |
| `desktop/src/bridge/TauriDesktopBridge.test.ts` | 27：generated 夹具与嵌入式能力、收入/查询/详情、类别参数旧/新形状、分类/叙事 invoke 与错误透传、未来码/空 code/普通异常；三个语义层方法的 command 名与 `{ input }` 参数、`searchItems` 的 `tags` 与省略时的旧参数形状、`relationsForItem` 的 `{ itemId }` 与错误透传；密码三方法（`capture_secret`/`update_secret` 的 `{ input }`、`reveal_secret` 的 `{ itemId }`、`revision_conflict`/`item_not_found`/`secret_store_error` + `details.reason` 原样透传）；记忆七命令的 command 名与参数（`update_memory_settings`/`memory_request_confirmation`/`memory_clear_behavior_history`/`memory_feedback` 的 `{ input }`、`memory_find` 缺省 `{ limit: null, cursor: null }`、`memory_read` 的 `{ reference }`（省略 offset）与 `{ reference, offset }` 翻页）、`memory_confirmation_required` 透传，以及 `agentAsk`/`agentStart` 透传 `confirmedTools`、缺省时不新增字段 |

2026-12-06 UI 视觉重构验证：`npm test` **30 文件 / 376 passed / 0 failed**、`npm run typecheck` 与 `npm run build` exit 0（仅既有 Tauri dynamic-import 警告）；Vite dev server + Chrome 无头 CDP 截图核对浅色主页、深色主页、检索态三视图（截图在 `tmp/uicheck/`，临时产物）：玻璃搜索框与渐变环、快捷浏览三卡、三列底部栏、绿状态点脉冲、格式图标 §2.5 配色与全中性按钮均与规范一致。未运行 `scripts\check.cmd` 与 Rust 测试（本轮只改前端与文档）。

2026-12-05 记忆 UI 落地验证：`npm test` **27 文件 / 367 passed / 0 failed**（新增 `MemorySettingsSection.test.tsx` 15 项；`AgentPanel.test.tsx` +2、`SettingsDialog.test.tsx` +1），`npm run typecheck` exit 0。未运行 `scripts\check.cmd`、`desktop/e2e` 与任何 Rust 测试（本任务只改前端）。

2026-12-02 文件检索真实页面落地验证：`npm test` **20 文件 / 218 passed / 0 failed**，`npm run typecheck` 与 `npm run build` 通过（仅既有 Tauri dynamic-import 警告）；`scripts\check.cmd` workspace **1674 passed / 0 failed / 0 ignored**，桌面 Rust **20 passed**。最终 Vite 构建 + Chromium 的临时 `target/validate-library-ui.mjs` **14 项断言通过**，覆盖分类计数/过滤/类别内搜索、叙事成员、成员跳回、收入抽屉、深色主题与 760px 无横向溢出；应用脚本/console 错误为 0（另有既有 `/favicon.ico` 404，与本轮无关）。截图已在人工核对后按用户要求删除；这不是 Tauri WebView 验收。

2026-12-02 文件检索 HTML 原型验证：临时 `target/validate-library-prototype.mjs`（jsdom）**17 项断言全部通过**，覆盖默认计数、分类过滤、分类内搜索、空态/重置、全部视图、叙事切换、成员跳回、Ctrl+K、主题切换与控制台零错误；Playwright/Chromium 实际渲染全部/分类/叙事三个 1440×1000 视图及 760px 窄屏，页面错误与 console error 均为 0，分类预览曾用于人工核对，后按用户要求删除。本轮未改 `desktop/src/`，因此未把上述原型断言计为应用 Vitest，也未重跑应用全量测试。

2026-12-01 主代理执行 `npm test`：**13 个测试文件 / 147 项全部通过**；`npm run typecheck` 与 `npm run build` 均通过（build 仅有既有 Tauri dynamic-import 警告）。第 18 轮的 115 项与 M7/M8 的 94 项及真实 GUI 历史结果已随审查记录删除；任务中心聚合/模态窗/叙事、流水线模型下拉与卡片删除的真实 WebView 验收仍未执行。

## 变更记录

- 2026-12-06：同一轮本地点击与 Agent 提交只占一条搜索历史；Mock 同步核心的十分钟跨 kind 合并、query/mode/filters 匹配、Agent session 隔离及字段保留规则，新增两种写入顺序单测与 App 集成恢复回归。既有重复行不迁移，真实合并由核心存储完成。涉及 `desktop/src/bridge/{MockDesktopBridge.ts,MockDesktopBridge.test.ts}`、`desktop/src/app/App.test.tsx`、`crates/iw-storage/{src,tests}/search_history.rs`、`crates/iw-core/tests/desktop.rs`；验证：`npm test` → **30 文件 / 379 passed / 0 failed**，`npm run typecheck` → 通过，真实核心同轮用例 **1 passed**。

- 2026-12-06（悬浮球图标改版预览，未改 `desktop/src/`）：新增自包含预览页 [`../ui-floating-origami-preview.html`](../ui-floating-origami-preview.html)，给出五版折纸风格悬浮球（A 风车 / B 折纸花 / C 千纸鹤 / D 折纸涡流 / E 纸飞机）与现版纸圈对照，待机 / 悬停 / 按下 / 拖入四态由弹簧驱动、可打断，每帧按折面法线重算明暗；纸色（米白 / 雾蓝 / 石墨）、桌面（浅色 / 深色 / 壁纸）、慢放与动效开关可切换，另有 1:1（88px）静帧与分镜等检查视图。现版 `PaperRing.tsx` 与 `floating.css` 保持原样，选定方案后再落地。涉及 `docs/ui-floating-origami-preview.html`、`docs/modules/desktop-ui.md`；验证：无头 Chrome 静帧与按下 / 松开分镜人工核对，CDP 交互自检 13 项全过、无脚本错误（无头软件渲染约 36 fps，仅参考）；真实 Tauri 透明浮窗下的渲染开销、帧率与拖动手感未验证。
- 2026-12-06（品牌标换成涡流）：应用内品牌标从 `IW` 文字改为与桌面图标同一形状的涡流图形。新增 `desktop/src/assets/brand-glyph.png`（白色涡流、透明底），新增全局 `.brand-glyph`（`mask: url(...) center/contain` + `background: currentColor`，尺寸 72%），侧栏 `brand-mark`、Hero `search-idle-logo`、Agent 欢迎标 `agent-welcome-mark`、详情占位标 `detail-placeholder-mark`、Agent 消息头像统一渲染该图形；浅色主题取 `--logo-ink` 白、深色主题取近黑，底板仍用 `--logo-bg`。同时删除这些标记的字号/字重/字距，头像仍保留「你」文字的用户侧样式。涉及 `desktop/src/components/{history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx,ItemDetail.tsx}`、`desktop/src/styles/{base,search/home,agent-panel,detail}.css`、`desktop/src/assets/brand-glyph.png`；验证：`npm run typecheck` exit 0、`npm test` **30 文件 / 376 passed**、浅色与深色 mock 截图（1440×900，`tmp/ui-brand-light.png` / `tmp/ui-brand-dark.png`）确认品牌标为涡流。

- 2026-12-06（UI 视觉重构，只改前端）：按 [`../ui-design-spec.md`](../ui-design-spec.md) 落地「晨雾 / 石墨」视觉，交互与行为不变。主题：`:root` / `[data-theme="dark"]` 按规范 §2 全量替换并新增 `--bg-2/--panel-2/--panel-3/--glass/--line-2/--accent-soft-2/--accent-line/--ai-*/--on-accent/--grad/--glow/--ok/--live/--c-red/--c-red-ink/--c-green/--c-blue/--shadow-1/--shadow-2/--ring/--mark/--scroll/--grid/--orb-*/--logo-bg/--logo-ink/--font-sans/--rail-w/--ease`，旧琥珀变量重映射为蓝色语义；字体改 Segoe UI Variable Text / Cascadia Mono 栈。组件：玻璃搜索框 + 渐变描边环 + `--grad` 主按钮（§6.4）、玻璃吸顶头与 960px 内容宽（§6.5/§6.6）、结果画布与分段控件、Agent 推荐卡 20px 圆角 + 四角渐变描边 + 顶部柔光（§6.8）、结果卡 16px 圆角 + 悬停上移（§6.9）、历史抽屉与侧栏底部三列图标按钮（§6.2）、快捷浏览三卡（40×40 图标块 + 标题 + 副标题 + 等宽大数字；规范未给副标题文案，实现取事实性描述「文本与文件 / 按类别 / 按主题」）、分类速览 30px 胶囊无色点（§6.3）、状态点 `--live` 绿 + 2.6s 脉冲（§5）。格式图标：`formatRegistry` 的 `icon` emoji 改为 `iconPath` SVG 描边图形 + `tone` 色调（严格按 §2.5：PDF/密码红、音频/表格绿、图片/Markdown 蓝，视频/JSON/网页/文档/笔记中性），列表 42×42 / 网格 34×34 实心色块 + 白色图形，密码徽标文案「本地加密」红底（`#D93025`）白字，`PresentationHost` 芯片与 `FormatContentViewer` 横幅锁标改同一 SVG，移除 🔒 emoji；`formatRegistry.test.tsx` 断言同步「本地加密」。清理：`library-workspace.css` 装饰紫/绿点缀移除（叙事状态用语义绿 `--library-ok`）、悬浮球外围镀铬件中性化（纸圈本体艺术保留）、全库暖色残留清零（含 Mock 演示 widget 的 CSS 回退值）。结构：`styles.css` 按原行区间机械拆为 `styles/` 18 个模块、`search-workspace.css` 拆为 `styles/search/` 11 个模块，两个原文件改 `@import` 入口（级联顺序不变；深色变量块置于 tokens 之后保证同优先级覆盖）。涉及 `desktop/src/{styles.css,search-workspace.css,styles/**,library-workspace.css,components/presenters/{formatRegistry.tsx,formatRegistry.test.tsx,FormatContentViewer.tsx},components/agent-presentation/PresentationHost.tsx,components/search-home/SearchHomePage.tsx,bridge/MockDesktopBridge.ts,lib/theme.ts}`；验证：`npm test` **30 文件 / 376 passed / 0 failed**、`npm run typecheck`、`npm run build` exit 0，CDP 截图三视图核对（见上方验证记录）。
- 2026-12-05：确认下一版界面样式为「晨雾」（浅色）/「石墨」（深色），并写入设计规范 [`../ui-design-spec.md`](../ui-design-spec.md)（配色变量、字体、圆角、阴影、动效、主页组件规范、落地步骤、验收清单）。本轮只写文档，未改 `desktop/src/`：现有「焦糖暖纸 / 暖夜」主题与全部组件行为不变。涉及 `docs/ui-design-spec.md`、`docs/README.md`、`docs/modules/desktop-ui.md`；验证：规范里的变量值与 HTML 参考稿逐项比对（仅第三级文字色为达到 4.5:1 对比度有意调整）、文字对比度计算、`git diff --check` → 通过；参考稿与截图已按要求删除。
- 2026-12-05（Search-First 改版）：主窗口从「Agent 对话 / 文件检索」双页签重构为 Search-First 统一搜索工作台。新增左侧可折叠搜索历史抽屉 `SearchHistoryDrawer`（时间与置顶分组、过滤、置顶、单条二次确认删除、清空确认框、底部常驻任务中心/设置/深浅色切换/运行模式，`Ctrl+B` 快捷键），单一稳定树 `SearchHomePage` + `SearchHeroBar`（居中 Hero ⇄ 吸顶平滑过渡不断焦、中文输入法 `isComposing` 保护、`+` 快速收入普通/密码/文件、检索通道与分类/格式/标签筛选、空态「全部条目 / 分类浏览 / 叙事浏览」快捷入口完整复用 `LibraryPage`）、`EntityQuickStrip`、`SearchResultFeed`（`auto` 智能图片聚类 / `list` / `grid` / `gallery` 四视图 + `formatRegistry` 按格式差异化卡片 + 密码遮罩最高优先级）、`AgentRecommendSection`（Perplexity 风格思考轨迹、安全 Markdown + 点击引用、追问与逐次复位写授权）、`PresentationHost`（Track A 10 类结构块）与 `WidgetSandboxFrame`（Track B `sandbox="allow-scripts"` 无 `allow-same-origin`、零联网 CSP、`nonce` `postMessage` 桥与 `allowedItemIds` 隔离）、`ItemDetailDrawer` + `FormatContentViewer`（图片 Lightbox / 音视频 / PDF 双视图 / JSON 树 / 表格 / 安全 Markdown）。同步升级 `DesktopBridge` / `TauriDesktopBridge` / `MockDesktopBridge` / `bridgeStub` 与 `commandContract.test.ts`（65 → 70）、`useAgentStream`（支持 `searchContext`、`toolSteps` 与 `presentation` 流式事件）。涉及 `desktop/src/{app,bridge,components/{history-drawer,search-home,presenters,agent-presentation,ItemDetailDrawer.tsx},hooks/{useAgentStream,useSearchHistory,useSearchWorkspace}.ts,lib/{agentText,assetUrl,presentationTypes}.ts,search-workspace.css,main.tsx,test/bridgeStub.ts}`；验证：`npm test` **30 文件 / 376 passed / 0 failed**（新增 `SearchHistoryDrawer.test.tsx`、`PresentationHost.test.tsx`、`formatRegistry.test.tsx` 与桥接/App Search-First 测试）、`npm run typecheck` 与 `npm run build` exit 0；真实 Windows Tauri WebView2 视觉/动画、既有 `desktop/e2e` 场景适配与 `iw-asset://` 真实媒体流式播放待实机验收。

- 2026-12-05（M5 T5.5c）：真实 Tauri WebView 验收记忆设置分区与「允许本次写入」。新 `desktop/e2e/scenarios/08-memory-settings.mjs`（8 步）在 `run.mjs` 的 `APPLY_SCENARIOS` 里排在 07 之后：打开设置 → `settings-tab-memory` → 等 `settings-panel-memory`，断言三个开关存在、全新数据目录下 `memory-demand-collection` 勾选（T5.1b）而 `memory-store-query-text` / `memory-session-preferences` 不勾、`memory-settings-defaults-badge` 在、未改动时 `memory-settings-save` 禁用；关掉采集后保存按钮可用 → 保存 → `memory-settings-saved`（含新版本）且 `memory-settings-revision` 1→2、徽标消失；关掉设置再打开后三个开关仍是保存后的值；点开条目读取正文（`memory-entry-content`，列表投影里没有正文）后 `memory-clear-history` → `memory-clear-history-confirm` → `memory-clear-result` 的三个计数（三次运行分别为 42/0/1、43/0/1、44/0/1，事件数随前面场景的操作数变化），且列表被重新读取（已点开的正文被重置、条数等于保留数）；Agent `agent-allow-writes` 默认不勾选、勾选后发送即复位（以 `.agent-stop-button` 消失判定本轮结束，`llm · 1 步` 的回答来自 fake provider）、无错误块、无 console error；收尾重新开启采集并保存（版本 2→3）；全程断言页面文本 / DOM 属性值 / URL / `localStorage` 键数（基线 0）与 console error 里没有一次性令牌。`e2e_seed.rs` 经 `memory_upsert` 写一条候选偏好（`intent=retrieve`，列表显示「检索偏好」）并排空它触发的重建任务，摘要增加 `memoryEntries`（`run.mjs` 断言为 1），因为记忆分区只有查看 / 反馈入口、没有创建入口。涉及 `desktop/e2e/{run.mjs,README.md,scenarios/08-memory-settings.mjs}`、`crates/iw-core/examples/e2e_seed.rs`；验证：`cmd /c scripts\e2e-webview.cmd` 连续三次 exit 0、**8/8 场景通过**（最后一次在最终代码上），`target/e2e/report.json` 的 `ok=true`、`consoleErrors=[]`、`warnings=[]`、`http404=[]`，既有 7 个场景的断言一行未改。
  - 未验证：Agent 的真实工具调用（模型发起 `memory_upsert` / `info_capture`）与真实远端 provider；`clearedEvents` 随前面场景的有效操作数变化，场景只断言它是非负整数并打到 stdout；`clearedDerivedDemands` 恒为 0（本次运行没有需求投影）；设置页其余分区、布局与主题仍不在 E2E 覆盖内。

- 2026-12-05（M5 T5.5b，只改前端）：设置页新增「记忆」分区并给 Agent 输入区加逐次写授权。新 `components/settings/MemorySettingsSection.tsx`（769 行）挂进 `SettingsDialog`（新增第六分区 `memory` 与 `bridge` prop，`App` 传入同一个桥接）：设置读取 `getMemorySettings`、三个开关只提交改动字段（`memory-settings-save`，未改时禁用）、`settingsRevision` 与 `memory-settings-defaults-badge`、两步清除行为历史（`memory-clear-history` → `memoryRequestConfirmation` 的一次性令牌只进组件 ref → `memory-clear-history-confirm` → `memoryClearBehaviorHistory`，成功显示三个计数并重读列表，`memory_confirmation_required` →「确认已过期，请重新发起」）、条目列表（徽标、无正文、`cursor !== null` 才显示 `memory-load-more`）、详情正文分页（`memory-entry-content-more` 用 offset 拼接）与反馈（`expectedRevision`、列表原地替换、冲突文案与自动重读、pinned → `unpin`）。新 `lib/memoryText.ts` 提供标签与错误码映射（`validation_error` 按 `details.field` 给字段级提示，其它走 `describeError`）。`useAgentStream` 增加 `allowWrites` / `setAllowWrites`（`ask` 内先复位再带可选 `confirmedTools`，不勾选时不出现该字段）；`AgentComposer` 增加 `agent-allow-writes` 复选框与说明；`lib/agentText.ts` 增加 `AGENT_CONFIRMED_TOOLS` 与 `memory_upsert` / `memory_feedback` 的 `toolActivity` 文案（不读工具参数）。样式追加 `.memory-*` 与 `.agent-write-grant`。涉及 `desktop/src/components/settings/{MemorySettingsSection.tsx,MemorySettingsSection.test.tsx}`、`desktop/src/lib/memoryText.ts`、`desktop/src/components/{SettingsDialog.tsx,SettingsDialog.test.tsx,AgentPanel.tsx,AgentPanel.test.tsx,agent-panel/AgentComposer.tsx}`、`desktop/src/hooks/useAgentStream.ts`、`desktop/src/lib/agentText.ts`、`desktop/src/app/App.tsx`、`desktop/src/styles.css`；验证：`npm test` **27 文件 / 367 passed**、`npm run typecheck` exit 0。既有断言只改了一处：`SettingsDialog.test.tsx` 的分区清单断言从五项扩到六项（新增「记忆」，用例名同步改为「六个分组」），并给 `renderDialog` 补了必需的 `bridge` 夹具；其余既有测试未改。
  - 未验证：真实 Tauri WebView 的记忆分区布局、清除/反馈的真实核心时序、深层分页与错误分支；Mock 与核心的差异见下条。

- 2026-12-04（M5 T5.5a 审查修订，仍未接组件）：`memoryRead(reference, offset?)` 增加可选 `offset`（Tauri 侧省略时不传该字段，显式给出时传 `{ reference, offset }`），`MemoryEntryDetail` 增加 `nextOffset`；Mock 的 `memoryRead` 按码点偏移分页（默认 2000 字/页，读完 `nextOffset=null`）。Mock 的 `agentAsk` / `agentStart` 现在按核心白名单校验 `confirmedTools`（缺省/空数组只读；未知名字或原始数组超过 4 个 → `validation_error(field=confirmed_tools)`），仍不执行写入。测试：`MockDesktopBridge.test.ts` 42 → 43（新增“Agent 写授权按核心白名单校验但 Mock 仍然只读”）；`TauriDesktopBridge.test.ts` 仍为 27（记忆命令用例内补 offset 翻页与省略字段断言）。涉及 `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,MockDesktopBridge.test,TauriDesktopBridge.test}.ts`、`desktop/src/bridge/generated/MemoryEntryDetail.ts`、`desktop/src/test/bridgeStub.ts`；验证：`npm test` **26 文件 / 349 passed**、`npm run typecheck` exit 0。

- 2026-12-04（M5 T5.5a）：桥接新增记忆七方法（UI 属 T5.5b，本轮不动任何组件）。`DesktopBridge` 增加 `getMemorySettings` / `updateMemorySettings` / `memoryRequestConfirmation` / `memoryClearBehaviorHistory` / `memoryFind` / `memoryRead` / `memoryFeedback`；`TauriDesktopBridge` 用 `this.call` 同名转发（`{}` / `{ input }` / `{ limit: null 或值, cursor: null 或值 }` / `{ reference }`），`MockDesktopBridge` 为纯内存实现（设置、演示条目、正文与一次性令牌都只在实例内；`memoryFind` 用 Mock 私有偏移游标 `mock-memory-cursor:<offset>`，非法游标 → `memory_cursor_expired`；`memoryRead` 只读当前版本、未知引用 → `memory_invalid_ref`；`memoryFeedback` 校验 revision、`reject` 清确认、`pin`/`unpin` 保留确认；两步清除一次性消费令牌且 `memory_forget` 的令牌不能清除历史）。`agentAsk` / `agentStart` 的入参新增可选 `confirmedTools`（缺省时序列化不出该字段，保持旧只读参数形状；Mock 始终只读）。`desktop/src/test/bridgeStub.ts` 补七个默认桩与 `TEST_MEMORY_SETTINGS`，`commandContract.test.ts` 58 → 65，generated 增至 **100 文件 = 99 类型 + index**。测试：`TauriDesktopBridge.test.ts` 25 → 27（记忆七命令的 command 名/参数、缺省分页 `null`、`memory_confirmation_required` 透传、`confirmedTools` 透传与缺省不新增字段）、`MockDesktopBridge.test.ts` 39 → 42（设置副本与空补丁、条目分页/详情/反馈与四类错误、两步令牌不能重放）。涉及 `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,commandContract.test}.ts`、`desktop/src/bridge/MockDesktopBridge.test.ts`、`desktop/src/bridge/TauriDesktopBridge.test.ts`、`desktop/src/bridge/generated/**`、`desktop/src/test/bridgeStub.ts`；验证：`npm test` **26 文件 / 348 passed**、`npm run typecheck` exit 0。

- 2026-12-04（M3 T3.7）：真实 Tauri WebView 验收密码闭环与「新收入默认 `local_only`」。`desktop/e2e/scenarios/07-secret-vault.mjs`（12 步）用固定唯一密钥 `Zq7-e2e-secret-needle-9f3a`：密码模式收入（断言密码模式不渲染 `#capture-cloud`、`#capture-secret` 为 `type=password` / `autoComplete=new-password`、`#capture-text` 的 label 为「描述」、成功后清空输入）→ 列表锁标 `aria-label="含密码"` 且卡片文本与摘要不含密钥（摘要来自描述）→ 用描述里的独特词检索命中 → 打开详情断言 `secret-plaintext` 不存在、`page.content()` 无密钥，点「显示密码」后明文等于密钥，点「复制」出现「已复制到剪贴板」（WebView 剪贴板不可用时接受「无法访问剪贴板」，本次实走已复制）→ 云策略「本地处理」且开关禁用 → 切到其他条目再回来明文消失 → 任务详情四道工序中 `semantic_classification` 为 `skipped` 且结果 JSON 含 `cloud_policy_denied`、fake provider 分类调用数 8→8；再验默认本地（普通收入不勾云端）分类 skipped 且 8→8，勾选云端后 succeeded 且 8→9。全程断言页面文本 / DOM 源 / `localStorage`（0 个键保持不变）/ console error 无密钥。`run.mjs` 的场景 state 增加 `providerBaseUrl`，`ctx` 增加只读 `providerStats()`（`fetch` `/healthz`）与 `consoleErrorTexts()`。涉及 `desktop/e2e/{run.mjs,README.md,scenarios/07-secret-vault.mjs}`；验证：真实 WebView `cmd /c scripts\e2e-webview.cmd` 连续两次 exit 0、**7/7 场景通过**，`target/e2e/report.json` 的 `ok=true`、`consoleErrors=[]`、`warnings=[]`、`http404=[]`。
  - 已知限制：30 秒自动隐藏的「到时」行为未在 E2E 等待（只验切换条目 / 卸载）；剪贴板失败分支只按文案接受，本次实走「已复制到剪贴板」；`key_unavailable`（DPAPI 不可用）与真实解密失败仍只在单测覆盖。

- 2026-12-04（M3 T3.6）：桌面 UI 接通密码保险箱与云策略。`CaptureComposer` 增加「普通 / 密码」模式（`role="group"` + 两个 `aria-pressed` 按钮，键盘可达）：密码模式描述复用 `#capture-text`（label「描述」）、标题 `#capture-title`、密钥 `#capture-secret`（`type="password"`、`autoComplete="new-password"`），提交经 `useLibrary.captureSecret` → `bridge.captureSecret({ description, secret, title })`，不传 `cloudPolicy`/`securityLevel`（核心缺省 `private + local_only`），不渲染 `#capture-cloud`；明文不写 `localStorage`、成功后立即清空，失败保留草稿，切换模式清空错误/反馈并在切回普通模式时清空密钥。`ItemDetail` 新增密码区（`hasSecret` + `onRevealSecret`）：经 `ItemDetailPanel` 缺省的 `bridge.revealSecret` 本地解密，显示明文与「复制」（剪贴板不可用给出可见提示），30 秒 / 切换条目 / 卸载自动隐藏并清理定时器、作废在途解密，`secret_store_error` 按 `details.reason` 给三种可读文案；明文只在组件 state，不进 URL / `localStorage` / console / DOM 属性。同文件新增云策略显示与复选框（`updateItem({ itemId, expectedRevision, cloudPolicy })`，成功经 `onItemUpdated` 回填，`securityLevel === "private"` 禁用并提示，`revision_conflict` 保留选择并触发详情重读）。`ItemList` 对 `hasSecret` 显示 `role="img"` + `aria-label="含密码"` 的锁形标记。`useLibrary` 新增 `captureSecret`，并抽出 `commitCapturedItem` 让文本与密码收入共用同一刷新路径；`LibraryPage` 接线并 `collections.refresh()`。新增 `.capture-mode-*`、`.capture-secret-*`、`.item-card-secret`、`.detail-secret-*`、`.detail-cloud-*` 样式。涉及 `desktop/src/components/{CaptureComposer,ItemDetail,ItemList}.tsx`、`desktop/src/components/library-workspace/{LibraryPage,ItemDetailPanel}.tsx`、`desktop/src/hooks/useLibrary.ts`、`desktop/src/styles.css` 与上述测试文件。验证：`npm test` **26 文件 / 343 passed**（较 T3.5 的 319 增加 24 项）、`npm run typecheck` exit 0；真实 Tauri WebView 的密码闭环与 E2E 场景 07 属 T3.7，未在本轮验收。
  - 已知限制：真实 WebView 的剪贴板权限、30 秒自动隐藏时序与 DPAPI 失败（`key_unavailable`）未实机验证；`updateSecret`（改描述/换密钥）尚无界面入口，密码条目的描述与密钥纠错属后续任务。

- 2026-12-04（M3 T3.5）：桥接层补齐三个密码方法（UI 属 T3.6，本轮不改任何界面行为）。`DesktopBridge` 新增 `captureSecret`（`CaptureSecretInput` → `CaptureSecretResult`）、`updateSecret`（`UpdateSecretInput` → 读回 `LibraryItem`）、`revealSecret`（`itemId` → `RevealSecretResult`，唯一返回明文的方法）；`TauriDesktopBridge` 用 `this.call` 同名转发 `{ input }` / `{ itemId }`；`MockDesktopBridge` 为**仅内存**实现——描述当普通条目（可列表/检索，缺省 `private + local_only`），明文只存实例内的 `secrets` Map（不落 `localStorage`、不进入条目正文），`revealSecret` 是唯一出口，`updateSecret` 只在改描述时前移 revision 与 `updatedAt`，没有密钥时抛 `secret_store_error` + `details.reason = "no_secret"`；`bridgeStub` 同步三个默认桩。`DesktopBridgeError` 增加可选 `details` 并承载核心 `IwError.details`（`TauriDesktopBridge.mapInvokeError` 原样透传，`core_error`/`core_unavailable` 仍无 details）。同轮修复 T3.2 遗留的 typecheck 失败：所有构造 `LibraryItem` 的 mock/fixture/stub 与 `useLibrary` 的检索命中占位补 `hasSecret`（普通条目 `false`，命中占位不代表真实锁状态，界面不得据此判断密码），`npm run typecheck` 由红转绿。涉及 `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,commandContract.test}.ts`、`desktop/src/bridge/{MockDesktopBridge,TauriDesktopBridge}.test.ts`、`desktop/src/test/bridgeStub.ts`、`desktop/src/{app,components,floating,hooks,lib}/**`（仅补 `hasSecret` 字段）；验证：`npm test` **26 文件 / 319 passed**（新增 3 条桥接用例）、`npm run typecheck` 通过。

- 2026-12-04（M3 T3.4 审查，主代理修）：补上桌面缺失的「显式允许云端处理」入口。核心把新收入缺省改为 `local_only` 后，桌面 `capture_text` 传的 `cloud_policy` 一直是 `None`，等于分类 / 叙事工序全部 `cloud_policy_denied` 跳过；主代理复跑真实 WebView E2E 证实场景 02 因此失败（详情永远等不到模型分类与标签）。修法：`CaptureComposer` 新增复选框 `#capture-cloud`（默认不勾选、不勾选不传字段、成功后复位、失败保留），`styles.css` 加 `.capture-cloud-toggle`；E2E 场景 02 / 06 收入前勾选该框。新增 `CaptureComposer.test.tsx` 4 项。涉及 `desktop/src/components/{CaptureComposer.tsx,CaptureComposer.test.tsx}`、`desktop/src/styles.css`、`desktop/e2e/scenarios/{02-capture,06-auto-refresh-after-settle}.mjs`；验证：`npm test` **26 文件 / 316 passed**、真实 WebView `node desktop/e2e/run.mjs` **6/6 场景通过**（`consoleErrors` 为空）。`npm run typecheck` 仍因 T3.2 遗留的 `LibraryItem.hasSecret` 缺失而红，属 T3.5 范围。
  - 已知限制：详情页还没有云策略显示与切换入口（属 T3.6）；没有全局默认设置，用户只能在每次收入时勾选。

- 2026-12-04（M6 T6.3 / T6.4）：真实 WebView E2E 扩到 6 个场景并修掉它发现的任务详情缺陷。T6.3：`desktop/e2e/scenarios/` 新增 `04-search-modes-and-tags`（检索方式三按钮、命中列表的相关度与片段、标签 AND 过滤、叙事视图隐藏控件）、`05-detail-context-and-correction`（关联跳转、叙事用途、分类/标签纠错、人工锁在流水线任务完成后仍保留用户写入的分类）、`06-auto-refresh-after-settle`（收入后不切视图等列表自动重读模型分类/标签）；`run.mjs` 的 `ctx` 增加 `itemCards()` / `taskCounts()`。T6.4：详情模态窗对进行中的任务每 1.5 s 静默重读（终态 / 关闭 / 切换即停），`JobDetailsPanel` 区分「流水线任务尚未开始 / 正在运行」与「不是流水线任务」；场景 02 改为收入后立即打开详情、不关窗等四道工序出现。主代理把 `TaskCenter.test.tsx` 的 `jobDetails()` 缺省来源改为终态任务，使「读取次数」类断言不受轮询影响（轮询本身由 `useJobDetailsCache.test.tsx` 的 7 个用例覆盖）。涉及 `desktop/e2e/**`、`desktop/src/hooks/{useJobDetailsCache.ts,useJobDetailsCache.test.tsx}`、`desktop/src/components/{JobDetailsPanel.tsx,TaskCenter.test.tsx}`；验证：`npm test` **25 文件 / 312 passed**、`npm run typecheck` 通过；真实 WebView `node desktop/e2e/run.mjs` **6/6 场景通过**、`consoleErrors` 为空。
  - 已知限制：收入后 `useLibrary` 强制切到「全部条目」，分类侧栏只在其他视图渲染，所以「不切换视图」与「侧栏计数 +1」无法同时观察（E2E 先验列表自动重读，再切一次分类视图读计数）；原生文件对话框、安装包 / 签名、Agent 流式、设置页、布局与主题仍不在 E2E 覆盖内。

- 2026-12-04（M6 T6.2b / T6.2c + 主代理接线）：文件检索页接入语义层入口。T6.2b：`useLibrary` 新增 `searchMode`（`keyword`/`hybrid`/`semantic`，默认关键词）、`tags`、`hits`、`degraded`；`LibraryPage` 工具栏加检索方式三按钮与标签输入；新 `SemanticHitList` 渲染 chunk 级命中（相关度 + 命中片段）。T6.2c：`ItemDetail` 新增可选的关联区、叙事用途区与分类/标签内联纠错；新 `useItemContext`（两路独立状态机 + 请求守卫）与 `ItemDetailPanel`（接线）。主代理接线：`LibraryPage` 用 `ItemDetailPanel` 替换 `ItemDetail`（`onOpenItem` 跳对端、`onItemUpdated` → `useLibrary.applyUpdatedItem` + 刷新分类 / 叙事集合）；`useLibrary` 新增 `applyUpdatedItem`（写后条目放回详情 / 列表 / 命中，不重读），`openItem` / `captureText` 清掉标签过滤；`useItemContext` 增加 `reloadToken`，同一条目被重新读取时重读关联与叙事。涉及 `desktop/src/hooks/{useLibrary,useItemContext}.ts`、`desktop/src/components/{ItemDetail.tsx,library-workspace/*}`、`desktop/src/styles.css`、`desktop/src/bridge/DesktopBridge.ts`（`searchItems` 注释澄清）；验证：`npm test` **24 文件 / 302 passed**、`npm run typecheck` 通过；真实 Tauri WebView 未验收（T6.3）。
  - Mock 差异：`MockDesktopBridge` 的 `limit` 越界夹取、空白 query 不过滤（核心分别是 `validation_error` 与 `invalid_query`），UI 错误分支不能依赖 Mock 行为。
  - `UpdateItemInput.summary` 核心会写入存储元数据，但桌面 `LibraryItem` 没有该字段，写后无法回显。

- 2026-12-04（M6 T6.2a 桥接层）：只做后端与桥接，未改 UI 组件（接线属 T6.2b / T6.2c）。`DesktopBridge` 新增 `relationsForItem(itemId)`，`searchItems` 入参类型新增可选 `tags: string[]`（`TauriDesktopBridge` 只在显式给出时传 `tags`，省略保持旧 `{query,limit,category?}` 形状）；`MockDesktopBridge` 从内存条目派生关联（共享分类/标签、`score` 固定 0.4、`semanticSimilarity` 恒 null、仅内存不持久化、未知条目空数组），`searchItems` 支持全部包含且大小写不敏感的标签过滤；`bridgeStub` 补 `relationsForItem` 空桩；契约门禁命令数 54 → 55。涉及 `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,commandContract.test}.ts`、`desktop/src/bridge/{MockDesktopBridge,TauriDesktopBridge}.test.ts`、`desktop/src/test/bridgeStub.ts`；验证：`npm test` **22 文件 / 259 passed**、`npm run typecheck` 通过；真实 Tauri WebView 未验收。

- 2026-12-04（M6 T6.1b）：桥接层补齐 T6.1 注册的三个 command——`DesktopBridge` 新增 `searchHybrid` / `semanticEntitySearch` / `updateItem`（类型从 `./types` 导入），`TauriDesktopBridge` 按 `this.call<T>("cmd", { input })` 原样转发，`MockDesktopBridge` 提供**仅内存、不持久化**的实现（混合检索是标题/正文/标签/分类的子串匹配、`degraded` 恒 false、分数固定 1；实体检索从内存条目派生分类/标签 label 与 `itemCount`、`narrative` 恒空、身份标为 `mock`/`mock-lexical`；纠错按核心顺序报 `item_not_found` → `revision_conflict` → 未知 `cloudPolicy` 的 `validation_error`，只写出现的字段并 `revision + 1`）。契约门禁 `commandContract.test.ts` 的命令数 51 → 54。涉及 `desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,commandContract.test}.ts`、`desktop/src/bridge/{MockDesktopBridge,TauriDesktopBridge}.test.ts`、`desktop/src/test/bridgeStub.ts`；验证：`npm test` **22 文件 / 255 passed**、`npm run typecheck` 通过。
  - 有意的 Mock 差异（注释已写明）：`limit` 越界夹取、空白 query 不过滤（核心分别是 `validation_error` 与 `invalid_query`）；未知 `mode` / `kind` / `cloudPolicy` 明确报错。UI 的错误分支不能依赖 Mock 行为。
  - `UpdateItemInput.summary` 核心会写入存储元数据，但桌面 `LibraryItem` 没有该字段，写后无法回显；T6.2 若要在详情页展示摘要需先补 DTO。

- 2026-12-04（M4 T4.2 / M6 T6.0）：`relation_build` 新增的三个语义通道选项（`semantic_candidates` 20 / `semantic_min_similarity` 0.7 / `semantic_weight` 0）随核心 definitions 自动出现在流水线设置页；`MockDesktopBridge.test.ts` 的 `stages[1].options` 断言改为跟随 fixture 默认值。修复任务完成后列表与分类 / 叙事计数不刷新的缺陷：`useJobs` 现在对「新观察到的 succeeded 任务」也触发一次 `onSettled`（每轮轮询至多一次，取列表首个），此前只在「先看到非 succeeded、再变 succeeded」时触发，流水线在轮询间隔内完成时刷新被漏掉。涉及 `desktop/src/hooks/{useJobs.ts,useJobs.test.tsx}`、`desktop/src/bridge/MockDesktopBridge.test.ts`；验证：`npm test` **22 文件 / 250 passed**、`npm run typecheck` 通过；真实 Tauri WebView 未验收（E2E 场景仍用切页强制重读）。

- 2026-12-03（审查修正）：`test/bridgeStub.ts` 的注释"三个内置工序"改为四个（代码与 fixture 本就是四工序）。涉及 `desktop/src/test/bridgeStub.ts`；验证：`npm test` **22 文件 / 246 passed**、typecheck 通过。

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

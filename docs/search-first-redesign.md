# InfoWorld 桌面端「搜索优先（Search-First）」交互重构设计方案

> **状态**：已确认设计方案（2026-12-05），分 Phase 1 → Phase 4 实施。
> **适用范围**：`crates/iw-{domain,storage,rag,agent,core}`、`desktop/src-tauri/`、`desktop/src/`
> **设计基线**：全 Rust 本地优先核心（SQLite schema `v6` → `v7`、桌面契约 65 → 70 command + `iw-asset://` 协议、React 19 + Tauri 2 + `DesktopBridge`）。

---

## 1. 设计目标与产品定位

将 InfoWorld 桌面端从「`Agent 对话` / `文件检索` 双页签工作台」演进为**「搜索优先（Search-First）」单主工作区**，把“找信息”和“让 Agent 理解并推荐信息”统一到一条递进式交互链路中：

1. **谷歌式居中搜索入口**：打开主页即见居中搜索框；输入时实时触发本地「文本（FTS5）+ 向量（RRF）」混合检索并在搜索框下方即时呈现结果；空查询时下方保留快捷入口（全部条目 / 分类浏览 / 叙事浏览）与快捷收入。
2. **两段式递进智能（Perplexity / Google AI 概览模式）**：按 `Enter` 将当前查询与实时检索上下文交给 Agent，Agent 在上方流式展开深度思考、综合研判与**全新的搜索结果推荐**（去重补盲、关联发散、支持多轮追问），本地数据库命中保留在下方并支持视图切分。
3. **左侧搜索历史抽屉与极简外壳**：左侧为可收起/可固定抽屉侧栏，集中承载搜索历史（统一记录「回车提交的 Agent 搜索」与「点击打开结果的检索」，独立于持久记忆采集开关，支持置顶、删除与清空），底部固定「任务中心」「设置」「主题切换」与运行模式自述。
4. **多格式原生展示与受控本地资产预览**：按格式提供差异化卡片与查看器（Markdown / 代码 / JSON / 表格 / PDF / Word / PPT / 图片 / 音视频 / 网页书签 / 密码保险箱 / 叙事），并在核心提供受控 `iw-asset://` 本地媒体预览通道（图片缩略图、音视频 Range 流、PDF 预览）。
5. **双轨 Agent 富图文展示扩展机制**：
   - **轨道 A（声明式结构化展示协议）**：`ui_present` 工具 + 强类型组件注册表（摘要、推荐卡片、对比表、时间轴、图文画廊、叙事簇、关联图谱、指标条、延伸检索词、预留沙箱槽位），Rust 侧逐条核验 `itemId` 防幻觉并水合元数据。
   - **轨道 B（沙箱化即时编程 / Generative UI）**：`ui_render_widget` 工具 + 无同源隔离 `iframe`（`sandbox="allow-scripts"`、无 `allow-same-origin`、零外联 CSP）+ 受限只读 `postMessage` 桥接（仅限本次 `allowedItemIds` 作用域），支持 Agent 即时生成交互图文与图表推荐。

---

## 2. 总体交互状态与布局

### 2.1 三态主页状态机

- **`HomeIdle`（初始空态）**：居中搜索框（左侧 `+` 快速收入菜单：文本/密码/文件选择；右侧模式与过滤胶囊）+ 下方快捷浏览入口（全部条目 / 分类浏览 / 叙事浏览 + 常用分类芯片）。
- **`LiveSearch`（输入实时检索态）**：搜索框过渡置顶；180ms 防抖并行触发 `search_hybrid`（文本+向量 RRF 融合）与 `semantic_entity_search`（分类/标签/叙事实体直达条）；支持 `智能混排 / 列表 / 卡片网格 / 图库` 四视图。普通卡片主按钮或“详情”按钮打开居中「条目详情模态窗」并记录 `instant_click`；文件夹主按钮在原卡片下方展开当前查询匹配的子项，文件夹“详情”按钮仍打开完整模态窗。
- **`AgentActive`（回车 Agent 推荐态）**：搜索框保持置顶；视图切分支持「综合视图 / 仅 Agent 推荐 / 全部本地结果」；上方流式呈现 Agent 思考步骤、文字解读、Track A 声明式图文块与 Track B 沙箱视图，底部带延伸搜索词与追问输入框（含「允许本次写入」单次复位授权开关）；下方保留本地数据库实时命中。

### 2.2 左侧搜索历史抽屉

- 默认收起（左上角按钮 / `Ctrl+B` 展开，宽屏可固定），顶部含「+ 新搜索」与历史关键词过滤；主体按 `置顶 / 今天 / 昨天 / 最近 7 天 / 更早` 分组，区分 `AI 推荐` 与 `本地检索` 徽标，支持置顶、单条内联删除、一键清空；底部固定「任务中心（带 `runningCount` 徽标）」「设置」「深浅主题切换」与运行模式状态。

### 2.3 结果区键盘导航（2026-12-08 补充）

- 输入框按**无修饰键 Tab** 把焦点移入本地搜索结果：优先当前键盘游标，没有游标取第一条；无结果、结果区未渲染、筛选/收入弹层展开或输入法合成态时不拦截，保持浏览器原生焦点顺序。Shift+Tab 与带 Ctrl/Alt/Meta 的 Tab 也不拦截。
- 结果区采用真实 DOM 焦点 + roving tabindex，导航序列按 DOM 顺序（智能混排的媒体带瓦片在前，结果卡在后）：`↑` / `↓` 循环切换游标，`Home` / `End` 跳首末条，`Enter` / `Space` 走主按钮原生行为（普通条目打开详情模态窗，文件夹切换内联子项展开，均记录 `instant_click`），`Tab` / `Shift+Tab` 保持原生顺序。独立“详情”按钮不参与方向键游标序列。
- 游标只是焦点与高亮：不打开条目、不写搜索历史、不触发密码解密。改写查询、回到主页、恢复历史或接收浮窗移交时游标清空；结果刷新让游标节点卸载、焦点落回 `body` 时恢复到游标卡，结果被清空则回搜索框。
- 主窗口与全局快速搜索浮窗共用同一套实现（`useSearchWorkspace.activeHitId`、`SearchHeroBar.onFocusResults`、`SearchResultFeed.focusResultNavigation`），实现状态见 [`modules/desktop-ui.md`](modules/desktop-ui.md)。

---

## 3. Schema v7 与数据契约

### 3.1 SQLite Schema v7 迁移（`crates/iw-storage/src/schema.rs`）

- 新增 `search_history(id, query, kind, search_mode, filters_json, session_id, clicked_item_id, result_count, pinned, created_at, updated_at)` 表与排序/会话索引；`v6 -> v7` 迁移时自动将存量 `agent_sessions` 回填为 `kind='agent'` 记录。
- `agent_messages` 新增可空列 `presentation_json TEXT`，持久化该轮 Agent 产出的声明式展示块与沙箱视图快照，点击搜索历史时无损回放。
- **同轮搜索一条历史（2026-12-06 执行口径）**：相同 trim 后的 query、规范化 search mode 与完整 filters，在最近 `updated_at` 的十分钟滑动窗口内跨 `agent` / `instant_click` 合并。点击本地结果可更新 Agent 历史但不得改变其 kind/session；Agent 新会话可采纳最近的 instant 历史，绑定 session 并保留 clicked item、pinned 与 created_at；不同 Agent session 不互相合并。schema v7 不变，既有重复行不做启发式迁移。
  - T1（第一批，存储单线程）：只改 `crates/iw-storage/src/search_history.rs` 与 `crates/iw-storage/tests/search_history.rs`；验收 `cargo test -p iw-storage --test search_history`，覆盖两种写入顺序、字段保留、不同 Agent session 隔离与窗口外新建。
  - T2（第二批，T1 审查后）：只改 `desktop/src/bridge/MockDesktopBridge.ts`、`desktop/src/bridge/MockDesktopBridge.test.ts` 与必要的 `desktop/src/app/App.test.tsx`；验收局部 Vitest + `npm run typecheck`，覆盖同轮一条历史与 Agent 恢复。
  - T3（收尾）：主代理审查真实 diff、重跑仓库门禁并同步模块文档；不新增 schema 或 DTO。
  - 落地验证：`iw-storage` 搜索历史 **7 passed**、真实核心同轮 facade **1 passed**、前端 **30 文件 / 379 passed** + typecheck、桌面 Rust **31 passed**；全仓 rustfmt/clippy 与一项既有 `HybridSearchHit` 字段断言仍有阻塞，未借本次功能修改做无关清理。

### 3.2 检索命中补齐（`HybridSearchHit`）

补齐多格式与双通道展示所需字段：`format`、`sourceKind`、`hasSecret`（查 `EXISTS` 不读密文）、`ftsRank`、`vectorRank`、`vectorSimilarity`、`assetPreview`（`assetId`, `mimeType`, `originalName`, `sizeBytes`, `previewKind`）。

### 3.3 新增 Tauri Command（65 → 70）与协议

- `list_search_history`、`record_search_history`、`pin_search_history`、`delete_search_history`、`clear_search_history`
- 自定义协议 `iw-asset://localhost/<itemId>/<assetId>[?thumb=1|page=N]`：UUID 严格校验、软删除拦截、MIME 白名单（拒绝 SVG/HTML 可执行加载）、HTTP Range 206 流式读取、`<data>/cache/thumbs/` 缩略图缓存、响应头 `X-Content-Type-Options: nosniff`。

---

## 4. Agent 富图文双轨协议与安全边界

- **事件通道**：`AgentEvent` 新增 `EventType::Presentation`（`AgentStreamEvent.presentation`），由工具调用 `ui_present` / `ui_render_widget` 在流式运行中即时发射并落盘。
- **轨道 A（`ui_present`）**：支持 `callout`、`item_cards`、`comparison_table`、`timeline`、`gallery`、`narrative_cluster`、`relation_map`、`metric_strip`、`followup_queries`、`widget_slot` 十类块；Rust 侧核验所有 `itemId` 与 `narrativeId` 并自动水合真实元数据，过滤幻觉与软删除条目。
- **轨道 B（`ui_render_widget`）**：64 KiB 上限 + 静态标签预检 + 仅绑定本次 run 的 `allowedItemIds` 作用域；前端以 `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" srcDoc=...>` 渲染（无 `allow-same-origin`、内嵌零外联 CSP `default-src 'none'; connect-src 'none'`），通过带实例 `nonce` 的受限 `postMessage` 只读桥接实现高度自适应、主题同步、条目详情打开与白名单资产读取。

---

## 5. 不变量与分期实施

- **安全不变量**：密码明文永不进入搜索命中、搜索历史、Agent 工具输出、Track A 卡片或 Track B 沙箱；新收入默认 `local_only` 且 `private` 永不允许云端处理；Agent 写授权逐次复位；Mock 模式诚实标注不持久化。
- **分期**：
  - **Phase 1**：Schema v7 + 搜索历史后端 + 补齐 `HybridSearchHit` + 搜索优先外壳与左侧历史抽屉。
  - **Phase 2**：`AgentStartInput.searchContext` + `EventType::Presentation` + `ui_present` + Perplexity 风格 Agent 推荐区与 Track A 声明式展示。
  - **Phase 3**：`iw-asset://` 受控本地媒体预览 + 多格式卡片与查看器（智能混排 / 列表 / 网格 / 图库）。
  - **Phase 4**：`ui_render_widget` + 隔离沙箱 `WidgetSandboxFrame` + 红队安全测试与全仓门禁。

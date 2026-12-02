# 实施记录：文件检索三视图落地（2026-12）

> 用户已确认文件检索 HTML 原型的方向（原型已在评审后移除），本轮把它接入真实 React/DesktopBridge/Rust 数据链路。round24 仅记录原型，本轮才改变应用实现。

## 1. 公共契约（主代理定稿，不得各自改名）

### 1.1 分类与叙事 DTO / command

```text
CategorySummary { name: string, count: number }   // Rust count: u64，ts-rs number
```

- 新增 `list_categories() -> CategorySummary[]`：只统计未删除且 category 非空的条目；按 `count DESC, name ASC`；不读取正文、不触发分类或模型。
- 新增 `list_narratives(limit?: number, offset?: number) -> NarrativeSummary[]`：桌面默认 limit=50、offset=0；核心沿用 1–200 校验；最近更新在前；React 首版读取最近 200 条。
- `search_items` 增加可选 `category?: string`：省略/null 保持原行为；空查询使用 `ListQuery.category`；非空查询使用 `SearchFilters.category`。过滤必须在存储查询/检索阶段完成，不能先取一页再前端过滤。空白 category 返回 `validation_error(field=category)`。
- 桌面总数由 39 增至 **41 = 39 数据 + 2 窗口**；复用 `SearchItemsResult`、`NarrativeSummary`，只新增 `CategorySummary` 的 ts-rs 导出。

核心方法固定为：

```rust
IwCore::list_in_category(category: &str, limit: u32) -> Result<Vec<LibraryItem>>
IwCore::search_in_category(query: &str, category: &str, limit: u32) -> Result<Vec<LibraryItem>>
IwCore::desktop_list_categories() -> Result<Vec<CategorySummary>>
IwCore::desktop_list_narratives(limit: u32, offset: u32) -> Result<Vec<NarrativeSummary>>
iw_storage::repositories::list_category_counts(conn) -> Result<Vec<(String, u64)>>
```

### 1.2 DesktopBridge / 前端状态

```ts
searchItems(input?: { query?: string; limit?: number; category?: string }): Promise<SearchItemsResult>
listCategories(): Promise<CategorySummary[]>
listNarratives(options?: { limit?: number; offset?: number }): Promise<NarrativeSummary[]>
```

`LibraryView = "all" | "categories" | "narratives"`；`useLibrary` 初始为 `categories`，新增 `view/setView`、`category/setCategory`（`string | null`）。`openItem` 与文本收入回到 `all` 并清类别；删除/刷新保留当前类别。类别改变立即重读，关键词仍 180ms 防抖，旧请求失效规则不变。

新增 `useLibraryCollections(bridge, enabled, view)`：用 `useAsyncResource` 读取分类与最近 200 条叙事；分类在文件页启用时读取，叙事仅在叙事视图启用时读取；暴露 `categories/categoriesState/categoriesError`、`narratives/narrativesState/narrativesError` 与对应 refresh。任务完成/文件收入刷新集合。

### 1.3 页面行为

- 按已确认原型：顶部标题与收入按钮、三视图页签、当前视图搜索、结果数；分类三栏（类别/条目/详情），全部两栏（条目/详情），叙事两栏（叙事/详情）。
- 收入控件默认收起到“收入条目”抽屉；保留文本收入、非 Mock 文件选择、拖放消息与真实错误。
- 分类计数与错误来自核心；叙事卡片展示用途/状态/摘要/成员数；选中叙事按 itemIds 经 `getItem` 读取成员，支持加载/错误/重试，点击成员回原始条目。
- 保留 ItemDetail、ItemList 删除确认与 Agent/任务引用跳转；Mock 有明确内存演示分类/叙事，`persistence=false` 横幅不变。
- 视觉移植原型暖纸/焦糖、选中态、空态、键盘页签、响应式与 reduced-motion；新样式放独立 `library-workspace.css`，避免污染 Agent/设置。

## 2. 批次与文件所有权

### T0：主代理契约与方案（已完成）

- 完成上述契约、批次和本文件；不改业务代码。

### 第 1 批 T1：Rust + Tauri + 生成类型（一个实现代理，串行门控）

目标：完成 §1.1 全部后端行为和测试。

可写边界：
- `crates/iw-storage/src/repositories.rs`、`crates/iw-storage/tests/repositories.rs`
- `crates/iw-core/src/{core.rs,pipeline.rs,dto.rs,export.rs}`、`crates/iw-core/tests/{core.rs,pipeline.rs}`
- `desktop/src-tauri/src/{support.rs,lib.rs}`、`desktop/src-tauri/src/commands/{library.rs,jobs.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`
- `desktop/src/bridge/generated/**`（只能用 core export 生成，禁止手改）

禁止：前端非 generated 文件、文档、根配置、其他 crate。验收：分类计数排除删除/空类别且排序正确；分类空查询/非空搜索只返回目标类别；无匹配/非法输入正确；叙事映射与分页正确；41 command 冻结测试通过；`cargo test -p iw-storage --test repositories`、`cargo test -p iw-core`、桌面 `cargo test` 通过；导出一致性测试通过。

### 第 2 批 T2A：前端桥接与状态（与 T2B 文件不重叠，可并行）

可写边界：
- `desktop/src/bridge/{DesktopBridge.ts,TauriDesktopBridge.ts,MockDesktopBridge.ts,TauriDesktopBridge.test.ts,MockDesktopBridge.test.ts}`
- `desktop/src/hooks/{useLibrary.ts,useLibraryCollections.ts}` 及两者专属新测试
- `desktop/src/test/bridgeStub.ts`

目标：完成 §1.2，保持旧请求失效、收入/删除/引用语义；Mock 从内存数据派生分类，提供显式内存叙事并支持 narrativesForItem 过滤。禁止改 App、组件、CSS、Rust、文档。

### 第 2 批 T2B：React 三视图与样式（与 T2A 文件不重叠，可并行）

可写边界：
- `desktop/src/app/{App.tsx,App.test.tsx}`
- `desktop/src/components/ItemList.tsx` 及专属测试（如需要）
- 新增 `desktop/src/components/library-workspace/**` 及专属测试
- 新增 `desktop/src/hooks/useLibraryCollections.ts` 的类型消费，但**不得修改该 hook**（归 T2A）
- `desktop/src/main.tsx`、新增 `desktop/src/library-workspace.css`

目标：按 §1.3 与原型实现页面；使用既定 controller/bridge 名称，不发明后端字段。保留现有 App/Agent/任务/设置行为；补分类、叙事、搜索空态、成员跳转与收入抽屉测试。禁止改桥接、useLibrary、Rust、generated、文档。

### 第 3 批：主代理集成审查与全量门禁

- 先审查每批真实 diff；发现问题优先主代理小修，设计问题返工同一代理。
- 局部：后端各包测试、前端桥接/hook/组件测试。
- 全量：`cmd /c scripts\check.cmd`；`cd desktop && npm test && npm run typecheck && npm run build`；`cd desktop/src-tauri && cargo test`。
- 真实 WebView 视觉/数据时序若无法自动验收，明确列未验证，不能用 jsdom 代替。

### 第 4 批：文档

更新 `docs/modules/{rust-storage,rust-core,desktop-tauri,desktop-ui}.md`、`docs/desktop-contract.md`、根 README 能力（如需要）、`docs/README.md`、`docs/implementation-plan.md` 与本文件。记录真实测试数字、已知限制和审查修正。

## 3. 实际交付

### 3.1 Rust / Tauri

- `list_category_counts` 在一次存储查询中返回未删除、非空类别的真实计数，按 count desc/name asc；core 以 snapshot 映射 `CategorySummary`。
- `list_in_category` 在 `ListQuery` 阶段过滤；`search_in_category` 与原 search 共用候选窗、排名、item 去重和搜索事件，类别经 `SearchFilters` 在检索阶段生效，没有页面后过滤。
- `desktop_list_narratives` 复用叙事摘要映射；新增 `list_categories`、`list_narratives` command，`search_items` 增加可选 category。桌面冻结为 **41 = 39 数据 + 2 窗口**。
- `CategorySummary` 经 ts-rs 导出；checked-in 目录实际为 **69 个 TS 文件**（68 类型 + index），与临时目录官方导出逐字节一致。

### 3.2 React / 样式 / Mock

- 新增 `components/library-workspace/`：三视图页签、收入抽屉、分类栏、叙事卡片/详情与成员读取；新增独立 `library-workspace.css` 和 `useLibraryCollections`。
- `useLibrary` 管理视图、类别、关键词、列表和详情；Agent/任务引用与收入回全部视图，删除/刷新保留类别；集合与成员请求均有迟到失效。
- 分类显示核心计数并支持类别内搜索；叙事首版读取最近 200 条，本地过滤，成员逐个 `getItem`，有加载/错误/重试/缺失状态，点击成员回原文。
- Mock 从内存条目派生分类，提供明确演示叙事并随删除清理成员；`persistence=false` 与不运行真实 Worker 的边界未变。
- 保留 ItemDetail、删除确认、文本/文件收入、任务中心、Agent 与设置。分类/叙事预览仅用于验收，已按用户要求在核对后删除。

## 4. 门控审查发现与处理

- T1 主代理预审发现测试把文本 `SourceKind` 错写成 `inline`，改为 `text`；补分类删空后的真实断言与错误注释。完全权限复跑核心 167 项通过。
- 桌面既有资源测试固定写 `src-tauri/target`，在自定义 `CARGO_TARGET_DIR` 下失败；主代理改为优先使用该环境目录，仅测试 scratch 路径变化，桌面 20 项通过。
- 工作区继承 ACL 禁止直接清理 checked-in generated；未放宽安全 ACL。官方导出器改为写临时目录成功，69 个文件与 checked-in 全部 SHA-256 一致，core 导出一致性测试同时通过。代理早先报告的 68 是导出器顶层计数，主代理按实际文件树纠正为 69。
- T2A 发现 `commandContract.test.ts` 仍是 39，主代理同步为 41 并补 `desktop-contract.md` 两个新命令；该门禁 2 项通过。
- T2B 主代理发现选中类别后“全部分类”会误用类别内 total，改为隐藏不可信总数并新增回归断言；补叙事专用搜索提示，避免把本地摘要过滤描述成正文检索。最终联动审查又发现删除条目未刷新分类计数，改为仅在删除成功后 `refreshCategories`，失败保留卡片且不刷新，并补回归断言。
- 工作区同时存在独立纸质圆圈改动；本轮未回退或接管其文件。上述交付仅使用任务卡授权边界。

## 5. 真实测试结果（2026-12-02）

| 门禁 | 结果 |
| --- | --- |
| `cargo test -p iw-storage --test repositories` | **20 passed / 0 failed** |
| `cargo test -p iw-core` | **167 passed / 0 failed / 0 ignored** |
| `cmd /c scripts\check.cmd` | fmt/clippy 通过；106 条 ok 行朴素求和 **1674 passed / 0 failed / 0 ignored**（含既有 3 条多进程重复输出） |
| desktop `cargo test --locked` | **20 passed / 0 failed / 0 ignored**（lib 16 + no_legacy_core 4） |
| 前端 `npm test` | **20 files / 218 passed / 0 failed** |
| 前端 `npm run typecheck` | 通过 |
| 前端 `npm run build` | 通过；仅既有 Tauri dynamic-import 警告 |
| generated | 临时目录导出 69 文件，checked-in 逐字节 mismatch=0 |
| 最终 Chromium 浏览器验收 | 临时 `target/validate-library-ui.mjs` **14 项通过**：分类计数/过滤/类别内搜索、叙事列表/成员/跳回、收入抽屉、深色、760px 无横向溢出；应用错误 0（既有 `/favicon.ico` 404 单列） |

## 6. 仍未验证 / 已知限制

- 未在真实 Tauri WebView 中验收新三视图、真实核心数据时序、滚动与深色主题；Chromium + Mock 不代替 WebView 验收。
- 叙事首版只读最近 200 条，没有“加载更多”或编辑；成员逐个 `getItem`，大成员集会产生多次桥接调用。
- 条目 `SearchItemsResult.total` 仍是本页条数；选中类别后隐藏不可信的全局总数，未新增全库 count 契约。
- 真实模型的分类/叙事质量、慢请求与后台任务完成后的 WebView 刷新时序未验证。

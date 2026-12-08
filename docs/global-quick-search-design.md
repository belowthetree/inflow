# InfoWorld 全局快捷键快速搜索浮窗设计方案

> **状态**：已确认并实施（2026-12-07）  
> **适用范围**：`desktop/src-tauri/`、`desktop/src/`、`docs/`（不改动 Rust 核心 `crates/iw-*` 与 SQLite schema）  
> **设计基线**：全 Rust 进程内核心 `Arc<IwCore>`、Tauri 2 + React 19、Search-First 搜索工作区（`desktop/src/hooks/useSearchWorkspace.ts`）、晨雾 / 石墨视觉规范（[`ui-design-spec.md`](ui-design-spec.md)）、桌面契约 84 command（76 数据 + 8 纯窗口，[`desktop-contract.md`](desktop-contract.md)）。

---

## 1. 目标与边界

1. **全局一键唤出**：无论 InfoWorld 主窗口处于打开、最小化还是隐藏在系统托盘状态，在桌面任意位置按下全局快捷键（默认 `Alt+Space`，可在「设置 → 快捷搜索」自定义与启停），立即在**当前光标所在显示器的屏幕中间偏上位置**唤出独立悬浮搜索框，**不打开、不激活应用主窗口**。
2. **行为逻辑与主页搜索一致**：完整复用 `useSearchWorkspace`、`SearchHeroBar`、`EntityQuickStrip`、`AgentRecommendSection`、`SearchResultFeed` 与同一进程内 `Arc<IwCore>`：
   - 输入关键词 → 180ms 防抖并行触发 `search_hybrid` 与 `semantic_entity_search`，支持混合 / 文本 / 语义模式与分类 / 格式 / 标签筛选。
   - 按 `Enter`（或点击「问 Agent」）→ 携带实时命中上下文（`AgentSearchContext`）流式调用 Agent（`agent_start` + `agent_events`），展示思考轨迹、Markdown 回答 + `[1]` 引用、Track A 声明式视图块（`PresentationHost`）、Track B 离线沙箱视图（`WidgetSandboxFrame`）与多轮追问（含单次复位「允许本次写入」）。
   - 写入同一 `search_history`（10 分钟跨类型合并），并通过跨窗口同步刷新主窗口侧栏历史。
3. **极简纯搜索形态**：不渲染左侧历史抽屉、空态 Hero 大标、浏览三卡、任务中心或设置入口；**仅在搜索框下方按需展开搜索结果、Agent 深度建议与浮窗内条目详情预览**（点击结果或 `[1]` 引用仍在浮窗内查看，并保留显式「在主窗口打开」移交按钮）。
4. **ESC 即刻关闭**：按 `ESC`（保护输入法合成态、优先关闭筛选弹层/图片灯箱，若打开浮窗内详情则先返回结果再按关闭，支持 Track B 沙箱内 `iw:escape` 透传）隐藏浮窗并立即清空已解密密码明文。

---

## 2. 窗口与快捷键架构

### 2.1 预热透明窗口（`quick-search`）
- 在 `desktop/src-tauri/tauri.conf.json` 预创建第三个独立窗口 `label: "quick-search"`（`url: "quick-search.html"`，`visible: false`，`decorations: false`，`transparent: true`，`alwaysOnTop: true`，`skipTaskbar: true`，`shadow: false`，`resizable: false`），不挂靠为 `main` 子窗口。
- `desktop/src-tauri/capabilities/quick-search.json` 仅授予 `core:event:allow-listen` / `core:event:allow-unlisten` 最小权限，显隐与尺寸调整全部经 Rust 命令受控完成。
- `tray.rs` 对 `quick-search` 的 `CloseRequested` 返回 `CloseDecision::HideToTray`，托盘右键菜单新增「快速搜索（快捷键）」入口并随设置实时更新文案。

### 2.2 Win32 原生全局热键（`desktop/src-tauri/src/hotkey.rs`）
- 复用已锁定的 `windows = "0.62"`（新增 `Win32_UI_Input_KeyboardAndMouse`、`Win32_Graphics_Gdi`、`Win32_System_Threading` feature），零新增外部 crate。
- 独立轻量 OS 线程通过 `RegisterHotKey` + `GetMessageW` 监听 `WM_HOTKEY`，双槽位（`SLOT_A / SLOT_B`）实现原子热重绑（新键冲突时保持旧键不变）；`RunEvent::Exit` 发送 `WM_QUIT` 注销并回收线程。
- 快捷键配置持久化在 `<app_config_dir>/quick-search.json`（不污染 `iw-core` SQLite 与 CLI/MCP）；启动冲突不阻塞应用启动，只在设置页提示冲突并允许一键改键。
- 强校验规则（Rust `hotkey.rs` 与前端 `lib/quickSearchShortcut.ts` 同源）：必须包含 `Ctrl` / `Alt` / `Win` 至少其一，拒绝裸键、仅 `Shift` 组合与系统保留键（`Alt+F4`、`Alt+Tab`、`Alt+Escape`、`Win+L`、`Ctrl+Alt+Delete`、`Ctrl+Shift+Escape`）。

### 2.3 屏幕中间偏上定位与动态高度（`desktop/src-tauri/src/quick_search.rs`）
- 唤出时通过 Win32 `GetCursorPos` + `MonitorFromPoint` + `GetMonitorInfoW` 读取当前光标所在显示器工作区 `rcWork` 与 DPI 缩放：
  - 逻辑宽 `780px`（可见搜索框 `740px` + 左右 `20px` 投影留白），水平居中；
  - 顶部锚点固定于 `work.top + work.height * 0.18`（屏幕中间偏上），并钳制最大展开高度 `min(720px, work_h * 0.74)` 不越过任务栏。
- 前端通过 `ResizeObserver` 测量 `.quick-search-stage` 实际高度（rAF 节流 + 2px 死区）上报 `resize_quick_search(height)`，Rust 侧只调高度、锁定顶部 `(x, y)` 锚点，避免透明空白区域拦截桌面点击，同时搜索框在展开结果时绝不跳动。
- `WindowEvent::Focused(false)` 结合 180ms 唤出宽限期实现失焦自动隐藏（可在设置中关闭）。

### 2.4 晨雾 / 石墨透明窗视觉适配
- 因 Windows WebView2 透明窗口的 CSS `backdrop-filter` 无法模糊背后的系统桌面，搜索框与结果浮卡使用高不透明度实体表面（晨雾 `rgba(255,255,255,0.97)` / 石墨 `rgba(20,21,24,0.97)`）+ `1px solid var(--line-2)` 描边与投影，完整继承主题变量并随 `infoworld.theme` / `infoworld.icon` 实时同步。

---

## 3. 契约变更与安全不变量

- 新增 5 条纯窗口 Tauri command（契约 79 → 84 = 76 数据 + 8 纯窗口，详见 [`desktop-contract.md`](desktop-contract.md) §3）：
  - `hide_quick_search`、`resize_quick_search`、`handoff_quick_search_to_main`、`get_quick_search_settings`、`update_quick_search_settings`。
- 安全不变量：
  - 密码明文永不进搜索列表/历史；浮窗内若解密密码，隐藏瞬间强制清空 `detailItem` 卸载 `SecretSection` 与定时器；
  - Track B `WidgetSandboxFrame` 仍严格 `sandbox="allow-scripts"` 与零联网 CSP，仅通过 `nonce` 校验的 `iw:escape` 透传 `Escape`；
  - 除显式点击「在主窗口打开」外，绝不唤起主窗口。

---

## 4. 结果区键盘导航（2026-12-08 补充）

- 输入框按无修饰键 `Tab` 把焦点移入下拉结果区（当前键盘游标，无游标取第一条）；浮窗处于条目详情视图、无结果、筛选弹层展开或输入法合成态时不拦截，保持原生焦点顺序。
- 结果区采用真实 DOM 焦点 + roving tabindex：`↑` / `↓` 循环切换游标，`Home` / `End` 跳首末条，`Enter` / `Space` 在浮窗内展开条目详情（不打开主窗口），`Tab` / `Shift+Tab` 保持原生顺序。
- 层级 `ESC` 不变：筛选弹层 → 浮窗内详情 → 隐藏浮窗；键盘游标只移动焦点，不写搜索历史、不触发密码解密。
- 与主窗口共用 `useSearchWorkspace.activeHitId`、`SearchHeroBar.onFocusResults` 与 `SearchResultFeed`（`focusResultNavigation`），实现状态见 [`modules/desktop-ui.md`](modules/desktop-ui.md)。

---
name: ui-dev
description: >-
  Guides desktop UI development in InfoWorld (`desktop/src/`), covering the
  "Morning Mist / Graphite" visual spec, three-window architecture, CSS module
  cascade, keyboard navigation, accessibility, DesktopBridge/Mock boundaries,
  secret-handling hygiene, and Vitest/typecheck verification. Use when modifying
  React components, desktop CSS styles, themes, icons, modals, settings tabs,
  or frontend hooks/tests.
---

# InfoWorld 界面开发指引（ui-dev）

适用于 `desktop/src/` 下全部 React 界面、样式、交互状态机与前端测试改动。涉及新增后端命令或 DTO 时，同步遵循 `feature-dev`。

## 1. 开工必读

1. [`docs/ui-design-spec.md`](../../../docs/ui-design-spec.md) —— 唯一视觉规范（「晨雾」浅色 /「石墨」深色）。
2. [`docs/modules/desktop-ui.md`](../../../docs/modules/desktop-ui.md) —— 界面模块当前实现、组件位置、不变量与已知限制。
3. [`docs/desktop-contract.md`](../../../docs/desktop-contract.md) —— 如需消费桥接命令、错误码或参数边界，核对契约 §3。

## 2. 「晨雾 / 石墨」视觉硬约束

1. **按钮与文字仅用中性灰阶**：主强调色在浅色为墨色 `#0F172A`、深色为近白 `#F3F4F6`；禁止彩色渐变按钮、彩色文字或彩色高亮底。
2. **彩色只允许出现在四处**：
   - `BrandMark` 品牌标与桌面浮窗磁贴；
   - 文件格式图标（实心色块 + 白色线性图形）；
   - 缩略图 / 图片；
   - 状态点（`--live`）。
3. **严格三原色**：仅限红 `#EA4335`（实心白字标签底用 `#D93025` 以满足对比度）、绿 `#34A853`、蓝 `#4285F4`。**严禁引入琥珀、黄、紫、青**；语义映射固定为：错误 = 红、警告/降级 = 蓝、成功/在线 = 绿。
4. **对比度与变量驱动**：
   - 颜色一律走 CSS 变量（`desktop/src/styles/tokens.css` 与 `desktop/src/styles/theme-dark.css`），同步检查浅色 `:root` 与深色 `[data-theme="dark"]`。
   - 正文及三级元信息（`--text-3`）对比度保持 `>= 4.5:1`。
   - 动效仅限克制的状态点脉冲与微抬升，且必须在 `prefers-reduced-motion: reduce` 下全部关闭。

## 3. 样式组织与纯界面偏好

- **模块化级联**：
  - 全局入口 [`desktop/src/styles.css`](../../../desktop/src/styles.css) 按级联顺序 `@import` `styles/` 下的 20 个模块。
  - 搜索工作台入口 [`desktop/src/search-workspace.css`](../../../desktop/src/search-workspace.css) 按级联顺序 `@import` `styles/search/` 下的 11 个模块。
  - 禁止打乱 `@import` 级联顺序或堆砌大段内联样式。
- **纯界面偏好不出端**：
  - 主题（`light` / `dark`，键 `infoworld.theme`，`desktop/src/lib/theme.ts`）与图标背景色（`app` / `floating` 独立，键 `infoworld.icon`，`desktop/src/lib/iconSettings.ts`）仅存 `localStorage`，经 `storage` 事件与 `BroadcastChannel` 跨窗口同步，绝不提交给 Rust 核心。

## 4. 三窗口结构与交互规范

- **三窗口入口**：
  - 主窗口 `desktop/src/main.tsx` → `App`（Search-First 工作台、左侧搜索历史抽屉、`ItemDetailModal`、`LibraryPage`、`TaskCenter`、`SettingsDialog`）；
  - 桌面浮窗 `desktop/src/floating.tsx` → `FloatingBall`（96×96 透明置顶双面片磁贴，仅负责唤起主窗口与拖放收入）；
  - 全局快速搜索浮窗 `desktop/src/quick-search.tsx` → `QuickSearchApp`（复用 `useSearchWorkspace`、`SearchHeroBar`、`SearchResultFeed`）。
- **键盘导航与无障碍**：
  - 搜索结果键盘导航复用 `SearchResultFeed` roving tabindex（输入框无修饰 `Tab` 进入结果区，`↑`/`↓` 到首末条停住不循环、`Home`/`End` 跳首末、`Enter` 打开；游标卡常驻选中态 `is-active`）；文件夹卡展开后焦点落到第一个子项，展开区内 `↑`/`↓` 在子项间移动、首项按 `↑` 回卡片主按钮；禁止把独立「查看详情」或重分析按钮塞进方向键序列。
  - 卡片主按钮与次级操作按钮（删除、查看详情、重新分析）必须为**兄弟节点**，严禁 `<button>` 嵌套。
  - 模态窗（如 `ItemDetailModal`）打开聚焦关闭按钮，`Escape`/遮罩关闭并回焦仍在 DOM 的来源元素。
- **异步与设置表单规范**：
  - 统一复用 `desktop/src/hooks/useAsyncResource.ts`（`useRequestGuard` 作废迟到响应、`useSaveAction` 管理保存态并重抛错误）。
  - 保存失败时保留用户草稿与真实错误信息，绝不假装成功或静默回退默认值。
  - 新增流水线选项优先在核心 `StageDefinition.options` 声明，[`PipelineSettingsPanel.tsx`](../../../desktop/src/components/PipelineSettingsPanel.tsx) 会自动按定义渲染控件、校验数字与提示错误。

## 5. 桥接与安全红线

1. 全部数据读写必须经 `DesktopBridge`（`TauriDesktopBridge` / `MockDesktopBridge`）；界面不得直接读写 SQLite、本地文件或发业务 HTTP 请求。
2. DTO 类型只从 [`desktop/src/bridge/types.ts`](../../../desktop/src/bridge/types.ts) 导入；**严禁手改** `desktop/src/bridge/generated/`。
3. Mock 模式（`info.persistence === false`）必须显示开发模式提示，禁止伪装已落盘；增改 `DesktopBridge` 方法时同步更新 `MockDesktopBridge.ts` 与 `desktop/src/test/bridgeStub.ts`。
4. 密码明文（`captureSecret` / `revealSecret`）只保存在组件 state 中，30 秒倒计时、切条目或关闭/隐藏窗口时立即清除，绝不写入 `localStorage`、URL、DOM 属性、日志或错误文本。
5. 受控本地资源一律走 `iw-asset://localhost/...`（`desktop/src/lib/assetUrl.ts`）；Agent Track B 沙箱 `iframe` 禁止 `allow-same-origin` 与联网；Markdown 渲染只用纯 React `SafeMarkdown`，禁止 `dangerouslySetInnerHTML`。

## 6. 验证与收尾

运行以下前端门禁（若 `node.exe` 不在默认 `PATH`，先将本机 Node 目录加入当前会话 `PATH`）：

```powershell
npm --prefix desktop test
npm --prefix desktop run typecheck
npm --prefix desktop run build   # 涉及样式或打包资源改动时必跑
```

收工前：
- 确认 `commandContract.test.ts`、`SettingsDialog.test.tsx`、`MockDesktopBridge.test.ts` 与本次改动组件的 Vitest 用例全绿。
- 同步更新 [`docs/modules/desktop-ui.md`](../../../docs/modules/desktop-ui.md)（若修改了视觉规范或色值变量，同步 [`docs/ui-design-spec.md`](../../../docs/ui-design-spec.md)）。

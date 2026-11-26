# InfoWorld 桌面端（IW-2）

Windows 优先的 Tauri 2 + React + TypeScript 桌面基础工程。当前交付桌面壳、主窗口信息库、悬浮球快速收入和可替换桥接层；业务持久化仍由后续的本地核心服务负责。

## 运行

环境要求：Node.js 20.19+（本次使用 Node 24.16 / npm 10.9）。只有执行 Tauri 原生构建时才需要 Rust stable、Cargo 和 Windows C++ 构建工具。

```bash
npm install
npm run dev        # Vite 开发服务器 http://127.0.0.1:1420
npm test           # Vitest + Testing Library
npm run test:watch
npm run typecheck
npm run build      # tsc --noEmit + Vite production build
npm run tauri:dev  # 需要 cargo/rustc，本环境未安装，未执行
npm run tauri:build
```

浏览器中运行 `npm run dev` 会使用 `MockDesktopBridge`，主窗口地址为 `/`，悬浮球预览地址为 `/floating.html`。Tauri 窗口配置见 `src-tauri/tauri.conf.json`。

## 界面能力

### 主窗口

- 快速收入：正文必填，标题可选（默认取首行）；支持 `Ctrl + Enter` 提交。
- 条目列表：类型、标题、正文摘要、更新时间、标签和选中态。
- 关键词搜索：对标题、正文和标签做本地 Mock 过滤，带 180ms 防抖和请求竞态保护。
- 条目详情：正文、来源、标签、保存方式、安全级别、修订号和时间；详情通过 `getItem` 单独读取。
- 状态：首次加载骨架屏、搜索中提示、空信息库、无搜索结果、列表错误与重试、详情错误与重试、收入成功/失败。
- 开发模式提示：当桥接层 `persistence=false` 时，顶栏与横幅明确标注“开发模式 / 本地核心未连接”，不把 Mock 数据伪装成持久化。

### 悬浮球

- 96×96 无边框透明窗口（Tauri 配置），始终置顶、跳过任务栏。
- 点击球体经桥接层唤起主窗口；按住并移动超过 5px 时调用原生窗口拖动。
- “+” 展开快速文本收入面板；Tauri 中通过 `setSize` 将窗口调整为 372×324，收起时恢复 96×96。
- 快速收入失败/成功都有明确反馈；Mock 面板明确提示“仅当前窗口内存、不同步主窗口、不写磁盘”。
- 浏览器预览不执行原生拖动与窗口缩放，其余交互与 Tauri 共用同一组件。

### 可访问性与克制风格

- 所有输入有可访问名称，列表项使用按钮，提供 `aria-live` 状态、`role="alert"` 错误与键盘焦点样式。
- 不引入组件库或大型状态库；样式为单文件原生 CSS，支持 `prefers-reduced-motion`。

## 桥接层

| 文件 | 作用 |
| --- | --- |
| `src/bridge/types.ts` | `LibraryItem`、收入、搜索、桥接自述等数据类型；字段可映射设计文档领域模型 |
| `src/bridge/DesktopBridge.ts` | 桌面端唯一数据接口 `DesktopBridge`、`DesktopBridgeError`、错误消息转换 |
| `src/bridge/MockDesktopBridge.ts` | 纯内存实现；示例数据、搜索、收入、详情；不访问磁盘或 IPC |
| `src/bridge/TauriDesktopBridge.ts` | Tauri IPC 正式位置；调用 `capture_text` / `search_items` / `get_item` / `open_main_window` |
| `src/bridge/createDesktopBridge.ts` | 根据 `__TAURI_INTERNALS__` 选择 Tauri 或 Mock 实现 |
| `src/platform/tauriWindow.ts` | Tauri 环境检测、悬浮窗 `setSize` 和 `startDragging`，动态导入窗口 API |
| `src/hooks/useLibrary.ts` | 列表、搜索、选中详情、收入的轻量状态机 |
| `src/components/` | 快速收入、搜索、列表、详情、空/加载/错误、开发模式横幅 |
| `src/floating/FloatingBall.tsx` | 悬浮球与快速收入面板 |

`DesktopBridge` 契约：

```ts
interface DesktopBridge {
  readonly info: DesktopBridgeInfo;
  captureText(input: CaptureTextInput): Promise<CaptureTextResult>;
  searchItems(input?: SearchItemsInput): Promise<SearchItemsResult>;
  getItem(id: string): Promise<LibraryItem | null>;
  openMainWindow(): Promise<void>;
}
```

与现有 Python 核心的映射建议：

| 桌面字段 | 核心来源 |
| --- | --- |
| `LibraryItem.id` | `Item.id` |
| `primaryType` | `Item.primary_type`（类型名已与 `domain.enums.ItemType` 对齐） |
| `content` | 最新 `Document.canonical_text`；无文档时由适配层明确降级 |
| `revision` | `Item.current_revision` |
| `source.kind` / `location` | `Source.kind` / `Source.uri` |
| `saveMode` | `Asset.storage_mode`；纯文本为 `inline` |
| `securityLevel` | `Item.security_level` |
| `createdAt` / `updatedAt` | `Item.created_at` / `Item.updated_at`（ISO UTC） |
| `jobId` | M1 无后台任务时为 `null`，M2 接任务队列后返回真实 ID |

适配层应调用 `InfoService.capture_text`、`search`、`list_items`、`get_item`，并补齐桌面列表所需的正文摘要；不得绕过应用服务。

### Mock 边界

- 数据只存在于当前 JS 实例的内存中；刷新页面即丢失，跨窗口不共享。
- `jobId` 始终为 `null`，不伪装后台解析或索引任务。
- 不写 SQLite、不访问文件、不发起网络请求。
- 浏览器开发模式下，悬浮球与主窗口各自拥有独立 Mock 实例，因此快速收入不会同步到主窗口；界面已明确说明。

### Tauri IPC 集成边界

`src-tauri/src/bridge.rs` 固定了前端调用形状，四个数据命令当前一律返回“本地核心服务尚未接入”的显式错误，不会返回伪造成功数据。后续接入时应：

1. Rust 命令只做 IPC 转发，不直接写 SQLite、不读取任意文件、不执行 Shell；
2. 通过 Windows 命名管道 + JSON-RPC 调用单实例 Python 核心；
3. 保持返回 JSON 与 `desktop/src/bridge/types.ts` 一致；
4. 将 `TauriDesktopBridge.info.storage` 从 `pending-core` 改为 `local-core`、`persistence` 改为 `true`，并补充真实错误码映射；
5. 悬浮球的 `open_main_window` 已实现，可直接复用。

## Tauri 配置与最小权限

- 主窗口：1200×780，最小 880×600，可缩放。
- 悬浮球：96×96，无边框、透明、置顶、跳过任务栏、不可缩放，加载 `floating.html`。
- 生产 CSP：`default-src 'self'`，仅放行 Tauri IPC、样式、字体和 data/asset 图片；开发 CSP 关闭以兼容 Vite HMR。
- 能力配置：
  - `capabilities/main.json`：仅 `core:window:allow-show`、`allow-set-focus`、`allow-unminimize`。
  - `capabilities/floating.json`：仅 `core:window:allow-start-dragging`、`allow-set-size`。
  - 未启用文件系统、Shell、HTTP、剪贴板等插件权限。
- 图标为本地生成的 `src-tauri/icons/*`，不依赖外部资源。

## 测试与构建结果

本次在 `desktop/` 内执行：

```text
npm test
Test Files  3 passed (3)
Tests       17 passed (17)

npm run build
✓ tsc --noEmit
✓ 41 modules transformed
✓ built in ~130ms
产物：dist/index.html、dist/floating.html、dist/assets/*
```

测试覆盖：

- `MockDesktopBridge.test.ts`：空库收入、标题推导、标签规范化、关键词/多词搜索、结果上限、详情副本隔离、空输入/秘密内容拒绝、实例隔离、持久化自述、主窗口回调和运行时选择。
- `App.test.tsx`：开发模式/空状态、收入后列表与详情、搜索与清除、错误重试、初始加载状态。
- `FloatingBall.test.tsx`：打开主窗口、展开快速收入并保存、空内容错误、收起、核心未连接提示、快速面板主窗口入口。

另外使用临时安装的 headless Chrome/Puppeteer 对 production 构建做了 1200×780 主窗口、96×96 悬浮球和 372×324 快速面板的视觉冒烟检查（该工具仅用于本地验证，未加入项目依赖）。

## 本轮范围外

- 托盘图标、全局快捷键、Windows 右键菜单/MSIX 和文件拖放收入；
- 文件/URL 收入界面、解析、任务中心、Agent、检索索引；
- 真实本地核心连接和持久化（当前由 Mock 与显式 IPC 占位提供）。

## 未验证部分（缺少 Rust 工具链）

当前环境没有 `cargo` / `rustc`，因此以下内容**未编译、未运行验证**：

- `cargo check`、`tauri dev`、`tauri build`、MSI/NSIS 打包；
- `Cargo.lock` 未生成（需要 Cargo）；
- Tauri 2 配置、能力文件和 Rust 命令的实际编译与 ACL 生效；
- 透明窗口、始终置顶、跳过任务栏、原生拖动、`setSize` 展开/收起；
- `capture_text` 等占位命令的真实 IPC 往返与错误序列化；
- Windows 高 DPI、多显示器位置和 WebView2 运行时行为。

`npx tauri info` 能读取 `tauri.conf.json`（识别到 React/Vite、CSP、devUrl、frontendDist），但这不等于 Rust 构建通过。安装 Rust 后应先执行：

```bash
npm run tauri:dev
```

重点验证悬浮球展开尺寸、拖动权限和 IPC 占位错误能否在 UI 中正确显示。

## 文件边界

本轮只创建/修改 `desktop/**`；未修改根 `pyproject.toml`、`src/`、`tests/`、`docs/`，未执行任何 Git 操作。Web 依赖仅安装在 `desktop/node_modules`。

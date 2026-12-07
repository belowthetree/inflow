# 界面设计规范：晨雾 / 石墨

> 状态：**已实施（2026-12-06）**。2026-12-05 确认桌面界面以「晨雾」（浅色）与「石墨」（深色）作为目标样式；2026-12-06 在 `desktop/src/` 落地（主题变量、字体、主页组件、格式图标 §2.5 配色、状态点与动效），交互不变。两个可选项未实施：进度胶囊移位（§6.5）与摘要关键词 `--mark` 高亮（§6.7），见模块文档已知限制。
> 范围：桌面主窗口主页（Search-First 工作台）的版式，以及全局主题变量。设置、任务中心、条目详情等次级页面沿用同一套主题变量，本规范不单独设计它们的版式。
> 来源：由自包含 HTML 参考页与截图评审收敛而来；参考稿与截图已按要求删除，本文是唯一的规范来源。
> 相关：[桌面界面模块](modules/desktop-ui.md)、[Search-First 交互重设计](search-first-redesign.md)

## 1. 设计原则

1. **按钮与文字只用中性色。** 墨色与灰阶，不用彩色渐变、彩色文字、彩色高亮。
2. **彩色只出现在四个地方**：品牌标、文件格式图标、缩略图 / 图片、状态点。
3. **彩色只有三种**：红 `#EA4335`、绿 `#34A853`、蓝 `#4285F4`。图标是实心色块 + 白色图形。做法参考 [Google Antigravity](https://antigravity.google/) 首页：白底、黑色按钮，彩色只出现在小图形上。
4. **强调靠对比，不靠颜色。** 主按钮是墨色实心（深色是近白实心）；选中态是「浅底 + 细描边 + 墨色字」。
5. **动效克制。** 只有状态点脉冲、按钮与卡片微抬升；`prefers-reduced-motion` 下全部关闭。

## 2. 配色

### 2.1 三种彩色

| 名称 | 值 | 用途 |
| --- | --- | --- |
| 红 | `#EA4335` | PDF、密码条目、错误图标 |
| 绿 | `#34A853` | Excel / 表格、音频、状态点、成功图标 |
| 蓝 | `#4285F4` | Markdown / 文本、图片、提示图标、晨雾品牌标 |

- 彩色文字只允许出现在实心标签里（例如「本地加密」），一律白字。
- 红色标签底用 `#D93025`：白字对比度 4.77:1。`#EA4335` 上白字只有 3.92:1，只用于图标与色块（图形对象要求 3:1）。
- 语义色复用这三种：错误 = 红，警告 / 降级 = 蓝，成功 / 在线 = 绿。不再引入琥珀、紫、青等颜色。

### 2.2 晨雾（浅色）

| 变量 | 值 | 用途 |
| --- | --- | --- |
| `color-scheme` | `light` | |
| `--bg` | `#F3F5F9` | 舞台底色 |
| `--bg-2` | `#FFFFFF` | 舞台顶部径向提亮 |
| `--rail` | `rgba(255,255,255,.82)` | 侧栏底色 |
| `--panel` | `#FFFFFF` | 卡片、结果行、Agent 卡 |
| `--panel-2` | `#F5F7FB` | 悬停态、次级按钮底 |
| `--panel-3` | `#EDF0F6` | 内嵌面：输入框、分段控件、代码、表格块 |
| `--glass` | `rgba(255,255,255,.76)` | 搜索框、吸顶头部（配合 `backdrop-filter`） |
| `--line` | `rgba(15,23,42,.075)` | 常规描边、分隔线 |
| `--line-2` | `rgba(15,23,42,.14)` | 强调描边、输入框描边 |
| `--text` | `#0F172A` | 主文字、墨色按钮 |
| `--text-2` | `#475569` | 次级文字、摘要 |
| `--text-3` | `#5F6B80` | 三级文字：元信息、标签、时间 |
| `--accent` / `--ai` | `#0F172A` | 强调色（墨色）；AI 元素同色 |
| `--accent-soft` / `--ai-soft` | `rgba(15,23,42,.055)` | 选中底、徽标底、图标块底 |
| `--accent-soft-2` | `rgba(15,23,42,.08)` | 悬停底、Agent 卡顶部柔光 |
| `--accent-line` | `rgba(15,23,42,.20)` | 选中描边、进度胶囊描边 |
| `--ai-line` | `rgba(15,23,42,.18)` | Agent 卡与入口横幅描边 |
| `--on-accent` | `#FFFFFF` | 墨色按钮上的文字 |
| `--grad` | `linear-gradient(180deg,#1E293B,#0F172A)` | 主按钮、品牌标以外的所有实心强调块 |
| `--glow` | `rgba(15,23,42,.24)` | 主按钮、搜索框投影色 |
| `--ok` / `--ok-soft` | `#334155` / `rgba(15,23,42,.08)` | 完成态图标（中性） |
| `--live` | `#34A853` | 状态点 |
| `--shadow-1` | `0 1px 2px rgba(15,23,42,.05),0 10px 26px -18px rgba(15,23,42,.20)` | 卡片 |
| `--shadow-2` | `0 26px 60px -30px rgba(15,23,42,.32),0 2px 6px rgba(15,23,42,.05)` | 搜索框、Agent 卡、悬停抬升 |
| `--ring` | `linear-gradient(180deg,rgba(15,23,42,.20),rgba(15,23,42,.07))` | 搜索框 1px 渐变描边 |
| `--mark` | `rgba(15,23,42,.09)` | 关键词高亮底 |
| `--scroll` | `rgba(15,23,42,.18)` | 滚动条 |
| `--grid` | `rgba(15,23,42,.035)` | 背景细网格 |
| `--orb-1` / `--orb-2` / `--orb-3` | `rgba(66,133,244,.07)` / `rgba(15,23,42,.035)` / `rgba(66,133,244,.05)` | 背景柔光 |

文字对比度（对 `--bg` / `--panel` / `--panel-3`）：`--text` 15.6–17.9:1，`--text-2` 6.6–7.6:1，`--text-3` 4.7–5.4:1；主按钮白字对墨色 17.9:1。

`--text-3` 在参考稿里是 `#7B879B`（3.2–3.6:1），这里改为 `#5F6B80` 以达到 4.5:1。其余变量与参考稿一致。

### 2.3 石墨（深色）

| 变量 | 值 | 用途 |
| --- | --- | --- |
| `color-scheme` | `dark` | |
| `--bg` | `#0B0C0E` | 舞台底色 |
| `--bg-2` | `#15171A` | 舞台顶部径向提亮 |
| `--rail` | `rgba(17,18,21,.82)` | 侧栏底色 |
| `--panel` | `#141518` | 卡片、结果行、Agent 卡 |
| `--panel-2` | `#1B1D21` | 悬停态、次级按钮底 |
| `--panel-3` | `#0F1013` | 内嵌面：输入框、分段控件、代码、表格块 |
| `--glass` | `rgba(20,21,24,.72)` | 搜索框、吸顶头部 |
| `--line` | `rgba(255,255,255,.08)` | 常规描边、分隔线 |
| `--line-2` | `rgba(255,255,255,.15)` | 强调描边、输入框描边 |
| `--text` | `#ECEEF1` | 主文字 |
| `--text-2` | `#A8ADB7` | 次级文字、摘要 |
| `--text-3` | `#858A94` | 三级文字：元信息、标签、时间 |
| `--accent` / `--ai` | `#F3F4F6` | 强调色（近白）；AI 元素同色 |
| `--accent-soft` / `--ai-soft` | `rgba(255,255,255,.07)` | 选中底、徽标底、图标块底 |
| `--accent-soft-2` | `rgba(255,255,255,.10)` | 悬停底、Agent 卡顶部柔光 |
| `--accent-line` | `rgba(255,255,255,.22)` | 选中描边、进度胶囊描边 |
| `--ai-line` | `rgba(255,255,255,.20)` | Agent 卡与入口横幅描边 |
| `--on-accent` | `#0B0C0E` | 近白按钮上的文字 |
| `--grad` | `linear-gradient(180deg,#FFFFFF,#D9DCE2)` | 主按钮 |
| `--glow` | `rgba(255,255,255,.10)` | 主按钮、搜索框柔光 |
| `--ok` / `--ok-soft` | `#D4D4D8` / `rgba(255,255,255,.10)` | 完成态图标（中性） |
| `--live` | `#34A853` | 状态点 |
| `--shadow-1` | `inset 0 1px 0 rgba(255,255,255,.03),0 12px 30px -20px rgba(0,0,0,.9)` | 卡片 |
| `--shadow-2` | `0 34px 80px -34px rgba(0,0,0,.95),0 0 0 1px rgba(255,255,255,.04)` | 搜索框、Agent 卡、悬停抬升 |
| `--ring` | `linear-gradient(180deg,rgba(255,255,255,.26),rgba(255,255,255,.08))` | 搜索框 1px 渐变描边 |
| `--mark` | `rgba(255,255,255,.12)` | 关键词高亮底 |
| `--scroll` | `rgba(255,255,255,.20)` | 滚动条 |
| `--grid` | `rgba(255,255,255,.035)` | 背景细网格 |
| `--orb-1` / `--orb-2` / `--orb-3` | `rgba(255,255,255,.05)` / `rgba(255,255,255,.035)` / `rgba(255,255,255,.03)` | 背景柔光 |

文字对比度（对 `--bg` / `--panel` / `--panel-3`）：`--text` 15.7–16.8:1，`--text-2` 8.1–8.7:1，`--text-3` 5.3–5.7:1；主按钮深色字对近白 17.8:1。

`--text-3` 在参考稿里是 `#70757F`（3.9–4.2:1），这里改为 `#858A94` 以达到 4.5:1。其余变量与参考稿一致。

### 2.4 两套共用

| 变量 | 值 | 用途 |
| --- | --- | --- |
| `--c-red` | `#EA4335` | 红色图标与色块 |
| `--c-red-ink` | `#D93025` | 红色实心标签底（白字） |
| `--c-green` | `#34A853` | 绿色图标与色块、状态点 |
| `--c-blue` | `#4285F4` | 蓝色图标与色块 |
| `--danger-bg` / `--danger-line` | `rgba(234,67,53,.10)` / `rgba(234,67,53,.30)` | 错误底与描边；错误文字用 `--text` 配红色图标 |
| `--font-sans` | `"Segoe UI Variable Text","Segoe UI","Microsoft YaHei UI","PingFang SC","HarmonyOS Sans SC","Noto Sans SC",system-ui,sans-serif` | 界面字体 |
| `--font-mono` | `"Cascadia Mono","Cascadia Code","Consolas","SFMono-Regular",ui-monospace,monospace` | 工具名、数值、耗时、快捷键 |
| `--rail-w` | `280px` | 侧栏宽度 |
| `--ease` | `cubic-bezier(.2,.8,.2,1)` | 过渡曲线 |

### 2.5 格式图标颜色映射

图标块是实心色块 + 白色线性图形（描边 1.7–1.9）。列表里 42×42、圆角 12；网格卡里 34×34、圆角 10。

| 格式 | 颜色 |
| --- | --- |
| PDF | 红 |
| Markdown / 文本 | 蓝 |
| Excel / 表格 | 绿 |
| 图片 | 蓝 |
| 密码条目（锁） | 红 |
| 音频 | 绿 |

- 密码条目的「本地加密」标签：底 `#D93025`、白字、白色锁图标。
- 缩略图占位：图片用蓝底白色线条，音频用绿底白色波形。
- 分类速览的色点取消，分类胶囊只有文字和数量。

### 2.6 与现有主题变量的对照

现有变量在 `desktop/src/styles.css` 的 `:root`（浅色）与 `[data-theme="dark"]`（深色）。落地时 `lib/theme.ts` 的 `light` / `dark` 语义不变，只换值。

| 现有变量 | 晨雾 | 石墨 |
| --- | --- | --- |
| `--bg` | `#F3F5F9` | `#0B0C0E` |
| `--bg-soft` | `#EDF0F6` | `#0F1013` |
| `--panel` | `#FFFFFF` | `#141518` |
| `--panel-muted` | `#F5F7FB` | `#1B1D21` |
| `--ink` | `#0F172A` | `#ECEEF1` |
| `--ink-soft` | `#475569` | `#A8ADB7` |
| `--muted` | `#5F6B80` | `#858A94` |
| `--muted-soft` | 同 `--muted` | 同 `--muted` |
| `--line` | `rgba(15,23,42,.075)` | `rgba(255,255,255,.08)` |
| `--line-strong` | `rgba(15,23,42,.14)` | `rgba(255,255,255,.15)` |
| `--accent` | `#0F172A` | `#F3F4F6` |
| `--accent-strong` | `#0F172A` | `#FFFFFF` |
| `--accent-soft` | `rgba(15,23,42,.055)` | `rgba(255,255,255,.07)` |
| `--shadow-sm` | `--shadow-1` | `--shadow-1` |
| `--shadow-card` | `--shadow-1` | `--shadow-1` |
| `--amber-bg` / `--amber-line` / `--amber-ink` | 取消琥珀：警示改蓝色图标 + 中性底，密码改红色图标 / 标签 | 同左 |
| `--danger-bg` / `--danger-line` / `--danger-ink` | `rgba(234,67,53,.10)` / `rgba(234,67,53,.30)` / `--ink` | 同左 |

新增变量：`--c-red`、`--c-red-ink`、`--c-green`、`--c-blue`、`--live`、`--glass`、`--ring`、`--mark`、`--scroll`、`--grid`、`--orb-1..3`、`--shadow-2`。（`--logo-bg` / `--logo-ink` 随品牌标改为图形组件后已删除，见 §2.7。）

### 2.7 应用图标、品牌标与桌面浮窗

- 图形语义：**信息收纳**——两片重叠的面片，前片是左下角的方片，后片是右上的竖版长片（文件）。**不使用任何文字、字母或数字**。
- 画布 1024×1024；底是全出血 22.5% 圆角的圆角方块（半径 232），默认墨色 `#0F172A`；不用阴影、发光、渐变。
- 图形坐标（1024 画布）：
  - 后片：384×544、圆角 36，位于 (408, 228)，默认白色 `#FFFFFF`；
  - 前片：400×400、圆角 48，位于 (232, 396)，默认蓝色 `#4285F4`。
- 背景色可在「设置 → 图标与浮窗」里设置（纯界面偏好，存在 localStorage `infoworld.icon`，主窗口与浮窗实时同步）。**应用内图标与桌面浮窗分开设置**，互不影响；默认都是墨色。每种背景色带三块颜色（磁贴底 / 前片 / 后片）：

  | 背景色 | 磁贴底 | 前片 | 后片 |
  | --- | --- | --- | --- |
  | 墨色（默认） | `#0F172A` | `#4285F4` | `#FFFFFF` |
  | 蓝色 | `#4285F4` | `#0F172A` | `#FFFFFF` |
  | 绿色 | `#34A853` | `#0F172A` | `#FFFFFF` |
  | 红色 | `#EA4335` | `#0F172A` | `#FFFFFF` |
  | 白色 | `#FFFFFF` | `#4285F4` | `#0F172A` |

  白底多一条 12% 墨色内缘细描边，只用于在浅色任务栏 / 界面上界定边缘。
- 母版：`desktop/src-tauri/icons/icon.svg`（矢量，几何的唯一来源，固定用默认墨色）；`icon-source.png`（1024×1024）由母版按透明背景渲染。
- 重生成：`cd desktop && npm run tauri -- icon src-tauri/icons/icon-source.png`；仓库只保留 `icon.svg`、`icon-source.png`、`icon.ico`（16/24/32/48/64/256）、`32x32.png`、`128x128.png`、`128x128@2x.png` 与 `icon.png`，命令额外产出的 `.icns`、Store 图、64×64、Android / iOS 图不入库。
- 应用内品牌标（侧栏 `brand-mark` 34、Hero `search-idle-logo` 60、Agent 欢迎标 54、详情占位标 58、Agent 消息头像 30）与桌面浮窗使用**同一个 React 组件** `desktop/src/components/BrandMark.tsx`（内联 SVG，与母版同一套几何）。背景色不随主题变化，只跟随设置。
- 桌面浮窗（`floating.html`，96×96 透明窗口）：
  - 磁贴 76×76；点击唤起主窗口、按住原生拖动、文件拖入松手即收入；
  - **合并**（静止）：两片按原位重叠；
  - **张开**（鼠标悬浮或文件拖入）：后片向右上拉开并绕画布中心转 7°，前片向左下让开；移开或松手后合回，过渡 0.36s，`prefers-reduced-motion` 下直接到位；
  - 文件拖入时外圈出现虚线靶标，纸签「松开收入」贴在磁贴下沿，不遮挡图形。
- 约束：彩色只有红、绿、蓝三种（§2.1）加黑白灰，前片与磁贴底用色只在品牌标 / 浮窗 / 应用图标这一处，符合 §1.2「彩色只出现在品牌标、格式图标、缩略图、状态点」。

## 3. 字体、字号、圆角、间距

### 3.1 字号

| 用途 | 字号 / 行高 | 字重 | 颜色 |
| --- | --- | --- | --- |
| Hero 标题 | 46px / 1.1 | 700 | `--text` |
| Hero 标语 | 15px | 400 | `--text-2` |
| 搜索框输入 | 17px（Hero）/ 15px（吸顶） | 400 | `--text` |
| 卡片标题（列表） | 15px / 1.35 | 600 | `--text` |
| 卡片标题（网格） | 13.5px / 1.4 | 600 | `--text` |
| 侧栏品牌名 | 14.5px / 1.2 | 650 | `--text` |
| 历史查询 | 13px | 500 | `--text` |
| 正文摘要 | 13.5px / 1.65 | 400 | `--text-2` |
| Agent 卡标题 | 15.5px | 650 | `--text` |
| Agent 回答正文 | 14px / 1.7 | 400 | `--text-2` |
| 表格 | 12.5px | 400 | `--text-2` |
| 元信息（分类 · 格式 · 时间） | 12px | 400 | `--text-3` |
| 回答小节标题（结论 / 建议） | 12px | 650 | `--text-3` |
| 标签 | 11.5px | 400 | `--text-3` |
| 侧栏副标题、分组标题 | 11px | 600 | `--text-3` |
| 等宽（工具名、数值、耗时） | 10–12.5px | 400–600 | `--text-3` / `--text` |

- 主按钮 14.5px（搜索框）/ 13px（横幅、追问），字重 650。
- 数值一律 `font-variant-numeric: tabular-nums`。
- 标题字距 `-0.01em` 至 `-0.025em`；中文小标题字距 `+0.06em` 至 `+0.08em`。

### 3.2 圆角

| 圆角 | 用途 |
| --- | --- |
| 999px | 搜索框、状态胶囊、分段控件、筛选胶囊、引用胶囊、标签胶囊 |
| 20px | Agent 卡 |
| 16px | 结果行、浏览卡、网格卡、Agent 入口横幅 |
| 14px | 视图块 |
| 12px | 按钮、分段控件外框、输入框、状态块、格式图标（列表） |
| 10px | 侧栏图标按钮、筛选输入、格式图标（网格） |
| 7–9px | 迷你按钮、图标按钮 |

### 3.3 间距

基础单位 4px。常用值 6 / 8 / 10 / 12 / 14 / 16 / 18 / 22 / 24。组件内边距与间隙：

| 组件 | 内边距 | 间隙 |
| --- | --- | --- |
| 侧栏 | `14px 12px 12px` | 12px |
| 结果行 | `14px 16px` | 14px（列） |
| 网格卡 | 14px | 8px |
| Agent 卡头 | `14px 18px 10px` | 14px |
| 回答区 | `2px 18px 8px` | 3px（列表项） |
| 追问区 | `10px 18px 14px` | 8px |
| 结果画布 | `18px 24px 40px` | 16px |
| 吸顶头部 | `14px 24px 12px` | 10px |

## 4. 阴影与描边

- 卡片用 `--shadow-1` + 1px `--line`；悬停时描边换成 `--accent-line`，阴影升到 `--shadow-2`。
- 搜索框、Agent 卡用 `--shadow-2`。
- 搜索框的 1px 渐变描边用 `--ring`，实现方式是 1px 内边距的伪元素加 `mask-composite` 镂空；吸顶状态下默认隐藏，聚焦时显示。
- Agent 卡另有一圈「左上、右下有颜色、其余透明」的 1px 描边（`--ai-line`）。
- 键盘焦点：`:focus-visible` 用 2px `--accent-line`，偏移 2px。

## 5. 动效

| 动效 | 参数 |
| --- | --- |
| 状态点脉冲 | 2.6s 循环，外圈由 0.35 透明度扩散至 1.9 倍后消失 |
| 按钮悬停 | 150ms，上移 1px，亮度 1.06 |
| 卡片悬停 | 180ms，上移 2px |
| 描边、底色过渡 | 150–180ms |

`@media (prefers-reduced-motion: reduce)` 下所有动画与过渡关闭。

## 6. 布局与组件

### 6.1 壳层

- 两栏网格：侧栏 `280px` + 主舞台 `1fr`；侧栏与舞台都 `overflow: hidden`，各自内部滚动。
- 主舞台底色：`radial-gradient(1100px 560px at 50% -12%, var(--bg-2), transparent 72%), var(--bg)`。
- 背景层（不拦截指针）：三团柔光（`--orb-1..3`）、40px 细网格（`--grid`，向边缘渐隐）、5% 透明度的噪点。

### 6.2 左侧搜索历史侧栏

- 底色 `--rail` + 右侧 1px `--line` + `backdrop-filter: blur(20px)`。
- 品牌行：34×34 品牌标（`BrandMark` 双面片磁贴，§2.7）+ 品牌名 + 副标题 + 30×30 折叠按钮。
- 「新搜索」：高 40px、圆角 12px、底 `--accent-soft`、描边 `--accent-line`、文字 `--text`。
- 筛选输入：高 34px、圆角 10px、底 `--panel-3`。
- 历史条目：圆角 12px；悬停底 `--panel-2`；选中底 `--accent-soft`、描边 `--accent-line`、左侧 2px 强调条。
- 条目内：类型徽标（AI 推荐 / 本地检索，高 18px）、时间、查询（单行省略）、元信息（`N 条关联 · 分类`）；悬停显示置顶与删除。
- 底部：任务中心 / 设置 / 主题三列图标按钮（图标 18px + 11px 文字），运行模式状态块（8px 状态点 + 名称 + 桥接名）。

### 6.3 空态 Hero

- 垂直居中，宽度 `min(880px, 100%)`，块间 22px。
- 状态胶囊：高 28px，「本地索引就绪 · N 条目 · 向量覆盖 N%」。
- 品牌标 60×60（`BrandMark` 双面片磁贴，§2.7）；标题 46px 纯色（不用渐变）。
- 快捷浏览三卡：图标块 40×40 + 标题 + 副标题 + 右侧大号数字。
- 分类速览：30px 高胶囊，文字 + 等宽数量，无色点。

### 6.4 搜索框

- Hero：高 66px；吸顶：高 54px。底 `--glass`，1px `--line-2`，`backdrop-filter: blur(18px) saturate(140%)`。
- 内部从左到右：`＋` 快速收入（圆形按钮）、放大镜、输入、清除（吸顶有值时）、检索通道分段（混合 / 文本 / 语义）、筛选按钮、「问 Agent」主按钮。
- 「问 Agent」：底 `--grad`、字 `--on-accent`、圆角 999px、字重 650。
- Hero 状态下搜索框是视觉焦点：渐变描边 + 4px `--accent-soft` 光环 + `--shadow-2`。

### 6.5 吸顶头部

- 底 `--glass` + 底部 1px `--line` + `backdrop-filter: blur(20px) saturate(140%)`；内容宽 `max-width: 960px` 居中。
- 第二行：左侧「语义直达」胶囊（分类 / 标签 / 叙事 + 数量，选中态用 `--accent-soft`），右侧进度胶囊（18px 环形进度 + 文案 + 百分比）。
- 进度胶囊放在这一行，不放窗口右上角悬浮，避免遮住搜索框。

### 6.6 结果画布与工具栏

- 画布内边距 `18px 24px 40px`，内容宽 `max-width: 960px` 居中，块间 16px。
- 工具栏左侧：实时检索时显示「本地命中 N 条」+ 耗时与通道小标签；Agent 阶段显示三段页签（综合视图 / 仅 Agent 推荐 / 全部本地结果）。
- 工具栏右侧：视图切换（智能 / 列表 / 卡片 / 画廊）。
- Agent 入口横幅：圆角 16px、描边 `--ai-line`、左侧 36×36 强调块、右侧「立即问 Agent」主按钮。

### 6.7 结果列表

- 每行三列：格式图标块（42×42）| 正文 | 右侧信息。
- 正文：标题（单行省略）→ 元信息 → 摘要（最多两行，关键词用 `--mark` 中性高亮）→ 标签。
- 右侧：语义相关度（`语义 0.93` + 56×4 进度条）；图片与音频另有 96×64 缩略图。
- 密码条目：锁形图标块（红）+「本地加密」实心标签；列表与卡片永不显示明文。

### 6.8 Agent 深度推荐卡

- 圆角 20px、底 `--panel`、描边 `--line`、阴影 `--shadow-2`、四角渐变描边、顶部柔光。
- 卡头：38×38 强调块 + 标题 + 状态副标题 + 「即时沙箱视图」开关。
- 思考轨迹：横向步骤条，每步是「状态点 + 步骤名 + 等宽工具名」；已完成用中性对勾，进行中用强调块。
- 回答：14px 正文；引用是编号小胶囊（`--ai-soft` 底、`--ai-line` 描边）。
- 视图块：圆角 14px、底 `--panel-3`；表头 11px；最佳行用 `--ai-soft` 底 + 「最佳」实心标签；指标带 64×5 进度条。
- 核验依据：引用胶囊（编号 + 标题）。
- 追问区：建议追问胶囊（虚线描边）+ 输入框 + 「追问」主按钮 + 「允许本次写入」复选。

### 6.9 本地命中网格

- 三列网格，间隙 12px；卡片圆角 16px、悬停上移 2px。
- 卡片：格式图标（34×34）+ 标题（最多两行）→ 摘要（最多两行）→ 底部标签与相关度。

### 6.10 按钮与标签速查

| 类型 | 样式 |
| --- | --- |
| 主按钮 | 底 `--grad`、字 `--on-accent`、字重 650、圆角 999px 或 11–12px |
| 次按钮 | 底 `--panel-2` 或 `--panel-3`、描边 `--line`、字 `--text-2` |
| 选中态（分段、页签、视图切换、筛选胶囊） | 底 `--accent-soft`、描边 `--accent-line`、字 `--accent` |
| 标签 | 高 22px、底 `--panel-3`、描边 `--line`、字 `--text-3` |
| 危险操作（删除确认） | 墨色主按钮 + 红色警示图标；不用红色按钮 |

## 7. 与现有实现的对应关系

| 规范元素 | 现有实现 |
| --- | --- |
| 左侧历史侧栏 | `SearchHistoryDrawer` |
| 搜索框（Hero / 吸顶） | `SearchHeroBar` |
| 快捷浏览三卡、分类速览 | `SearchHomePage` |
| 语义直达条 | `EntityQuickStrip` |
| 结果工具栏、视图切换 | `search-results-toolbar`、`view-mode-switcher`、`search-split-tabs` |
| Agent 入口横幅 | `agent-cta-banner` |
| Agent 深度推荐卡 | `AgentRecommendSection` |
| 视图块（表格） | `PresentationHost` Track A 结构块 |
| 结果列表 / 卡片网格 | `SearchResultFeed`、`formatRegistry` |
| 进度胶囊 | `EmbeddingProgressBadge` |
| 主题切换 | `lib/theme.ts`（`data-theme` + localStorage `infoworld.theme`） |

主页样式集中在 `desktop/src/search-workspace.css`，全局变量与次级页面样式在 `desktop/src/styles.css`。

## 8. 落地步骤

1. **主题变量**：按 §2.6 替换 `styles.css` 里 `:root` 与 `[data-theme="dark"]` 的变量值，并新增 §2.6 列出的变量。`lib/theme.ts` 不改。
2. **字体**：把 `--font-ui` 换成 `--font-sans` 的字体栈，`--font-mono` 同步。
3. **主页组件**：按 §6 调整 `search-workspace.css`（圆角、描边、间距、搜索框渐变描边、Agent 卡、背景层）。次级页面只跟随变量，不改版式。
4. **图标上色**：按 §2.5 给 `formatRegistry` / `HitPresenterCard` 的格式图标上色（实心色块 + 白色图形），密码锁标与 `hasSecret` 标记同步；取消分类色点。
5. **状态点**：运行模式、索引就绪等状态点改用 `--live`。
6. **验收**：按 §10 逐项检查，两种主题各截一次主页三态。

## 9. 可选增强项（需产品确认）

以下元素不在现有界面里，不做不影响风格落地：

1. 空态顶部的状态胶囊「本地索引就绪 · N 条目 · 向量覆盖 N%」。
2. 搜索框下方的操作提示行（Enter / 实时检索 / 拖入文件）。
3. 结果工具栏的耗时与通道小标签（`12 ms`、`FTS + 向量`）。
4. 追问输入框上方的三个建议追问胶囊。
5. 进度胶囊从窗口右上角悬浮改为语义直达条右侧；空态下不显示。

## 10. 验收清单

- [ ] 两种主题下主页三态（空态 / 实时检索 / Agent 推荐）都截图核对。
- [ ] 除品牌标、格式图标、缩略图、状态点、红色「本地加密」标签外，不出现彩色按钮或彩色文字。
- [ ] 格式图标颜色符合 §2.5，且为实心色块 + 白色图形。
- [ ] 文字对比度不低于 4.5:1（§2.2、§2.3 的三级文字均达标），主按钮不低于 4.5:1。
- [ ] 键盘焦点可见；`prefers-reduced-motion` 下无动画。
- [ ] 1280×900 窄窗口下布局不溢出。
- [ ] 真实 Tauri WebView 渲染（字体回退、`backdrop-filter`、高 DPI）。

## 11. 变更记录

- 2026-12-07：§2.7 重写为「应用图标、品牌标与桌面浮窗」。按用户确认的扁平化双面片方案（前片方片 + 后片竖版长片）落地：矢量母版 `desktop/src-tauri/icons/icon.svg` 是几何的唯一来源，应用内品牌标与桌面浮窗改用同一套几何的 `BrandMark`（SVG）；桌面浮窗磁贴悬浮或拖入文件时两片张开、离开合并；设置新增「图标与浮窗」分区，应用内图标与桌面浮窗各自的背景色分开设置。漩涡图标 `VortexIcon`、`vortexSettings` 与「外观与悬浮球」设置分区一并移除。涉及 `desktop/src-tauri/icons/**`、`desktop/src/{components/BrandMark.tsx,lib/iconSettings.ts,components/settings/IconSettingsSection.tsx,floating/FloatingBall.tsx,styles/{floating,brand-mark,icon-settings,settings-dialog,base,agent-panel,search/home}.css,components/SettingsDialog.tsx,components/{ItemDetail.tsx,history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx},test/setup.ts}`、`docs/ui-icon-preview.html`（确认后已删除）、`docs/ui-design-spec.md`；验证：`npm test` **34 文件 / 404 passed**、`npm run typecheck` 与 `npm run build` exit 0、`icon.ico` 六档尺寸、桌面 `cargo test --locked` 36 passed；Vite 预览 + 无头 Chromium 截图核对浮窗合并 / 张开、各背景色、设置分区浅色与深色，以及主窗口改设置后浮窗实时同步；真实 Tauri 透明浮窗未验收。

- 2026-12-06：§2.7 改为「应用图标与品牌标」：应用图标与应用内品牌标、悬浮球统一为三原色漩涡（用户给定参数：200 颗 / 外侧 1× / 内侧 0.6× / 速度 3×）。应用图标母版改为白底 squircle + 漩涡；应用内改用 Canvas 组件 `VortexIcon`，浅色主题白底、深色主题墨底，替换原蓝色渐变三臂涡流与 `brand-glyph.png` mask。涉及 `desktop/src-tauri/icons/**`、`desktop/src/components/VortexIcon.tsx`、`desktop/src/floating/**`、`desktop/src/components/{history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx,ItemDetail.tsx}`、`desktop/src/styles/{floating,base,search/home,agent-panel,detail}.css`、`docs/ui-design-spec.md`；验证：见 [`modules/desktop-ui.md`](modules/desktop-ui.md) 与 [`modules/desktop-tauri.md`](modules/desktop-tauri.md) 当日变更记录。

- 2026-12-06：应用内品牌标同步为涡流。侧栏 `brand-mark`、Hero `search-idle-logo`、Agent 欢迎标、详情占位标与 Agent 消息头像统一改用 `brand-glyph` mask（`desktop/src/assets/brand-glyph.png`，颜色 `currentColor`），不再渲染 `IW` 文字；相应清理字号/字重/字距。涉及 `desktop/src/components/{history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx,ItemDetail.tsx}`、`desktop/src/styles/{base,search/home,agent-panel,detail}.css`、`desktop/src/assets/brand-glyph.png`；验证：`npm run typecheck` 通过、`npm test` **30 文件 / 376 passed**、浅色与深色 mock 截图（1440×900）确认品牌标为涡流。

- 2026-12-06：新增 §2.7 应用图标规范，并据此重做应用图标：全出血 22.5% 圆角 squircle、135° `#4285F4 → #1A73E8` 渐变、白色三臂涡流（无文字），替换原先不在配色规范内的深绿底 `i` 图标。涡流图形用本机 Qwen-Image 生成、阈值清理后合成到规范底板，母版 `desktop/src-tauri/icons/icon-source.png`；`npm run tauri -- icon` 重生成 `icon.ico`（16/24/32/48/64/256）、`icon.icns` 与各尺寸 PNG/Store 图。涉及 `desktop/src-tauri/icons/**`、`docs/ui-design-spec.md`、`docs/modules/desktop-tauri.md`；验证：`icon.ico` 六档尺寸、32 px 下涡流仍可辨、`run.bat build` 重建 NSIS/MSI 与便携包通过。

- 2026-12-05：新增本规范；确认以「晨雾」（浅色）与「石墨」（深色）作为桌面界面目标样式，参考稿与截图已删除。涉及 `docs/ui-design-spec.md`、`docs/README.md`、`docs/modules/desktop-ui.md`；验证：文档内变量值与参考稿逐项比对、文字对比度计算、`git diff --check`。

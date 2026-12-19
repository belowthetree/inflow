# 界面设计规范：暖雾 / 石墨

> 状态：**已实施（2026-12-06；2026-12-15 扁平化与低饱和度视觉精简；2026-12-19 暖雾纸感调色）**。2026-12-05 确认桌面界面以「晨雾」（浅色）与「石墨」（深色）作为目标样式；2026-12-06 在 `desktop/src/` 落地；2026-12-15 按极简扁平方向精简线条、投影与框线层级，缩小格式与密码图标的彩色面积并降低饱和度；2026-12-19 将浅色主题调整为「暖雾」，以低饱和暖灰白与灰绿墨色降低冷白疲劳，布局与深色主题保持原样。两个可选项未实施：进度胶囊移位（§6.5）与摘要关键词 `--mark` 高亮（§6.7），见模块文档已知限制。
> 范围：桌面主窗口主页（Search-First 工作台）的版式，以及全局主题变量。设置、任务中心、条目详情等次级页面沿用同一套主题变量，本规范不单独设计它们的版式。
> 来源：由自包含 HTML 参考页与截图评审收敛而来；参考稿与截图已按要求删除，本文是唯一的规范来源。
> 相关：[桌面界面模块](modules/desktop-ui.md)

## 1. 设计原则

1. **按钮与文字只用中性色。** 墨色与灰阶，不用彩色渐变、彩色文字、彩色高亮。
2. **彩色只出现在四个地方**：品牌标、文件格式图标（中性底块内的细线图形）、缩略图 / 图片、状态点。
3. **彩色只保留红、绿、蓝三种色相，且界面图标/标签整体降饱和度、缩小着色面积**：格式与文档/密码图标采用「中性平底块 + 克制低饱和彩色细线」，「本地加密」标签改用柔底深/亮色文字；`BrandMark` 品牌标与桌面浮窗（§2.7）保留原品牌三色，默认透明背景仅移除磁贴底板。
4. **扁平与留白优先，减少线条与嵌套边框。** 主按钮是扁平实心 `--accent`（不用渐变与投影）；卡片、列表行与内嵌容器取消常驻投影和多余边框/虚线框，依靠底色微差与留白划分层级；选中态是「浅底 + 细描边或底色差」。
5. **动效克制。** 只有状态点脉冲与克制微过渡；`prefers-reduced-motion` 下全部关闭。

## 2. 配色

### 2.1 三种低饱和彩色（红 / 绿 / 蓝）

| 名称 | 暖雾（浅色）图标 / 文字 | 石墨（深色）图标 / 文字 | 用途 |
| --- | --- | --- | --- |
| 红 | `--c-red: #B25B55` / `--c-red-ink: #8F403B` | `--c-red: #C47E78` / `--c-red-ink: #D69B96` | PDF、密码条目、错误图标 |
| 绿 | `--c-green: #4B8760` / `--c-green-ink: #356947` | `--c-green: #74A885` / `--c-green-ink: #94C2A3` | Excel / 表格、音频、状态点、成功图标 |
| 蓝 | `--c-blue: #5078A8` / `--c-blue-ink: #3A5C87` | `--c-blue: #7A9BC4` / `--c-blue-ink: #9EB9DA` | Markdown / 文本、图片、文件夹、3D、提示图标 |

- 格式图标不再整块填满高饱和纯色，而是把彩色收束到线性图标描边（`--c-red` / `--c-green` / `--c-blue`），底块使用中性面（`--panel-2` / `--panel`），仅在细线部分体现色相。
- 「本地加密」标签与密码模式滑块底使用低饱和柔底（`--danger-bg` / `--c-red-soft`）配高对比文字/图标（`--c-red-ink`，浅色 6.41:1、深色 6.98:1）。
- 语义色继续复用这三种色相：错误 = 红，警告 / 降级 = 蓝，成功 / 在线 = 绿。不再引入琥珀、紫、青等颜色。

### 2.2 暖雾（浅色）

| 变量 | 值 | 用途 |
| --- | --- | --- |
| `color-scheme` | `light` | |
| `--bg` / `--bg-2` | `#F5F5F0` | 暖灰白舞台底色 |
| `--rail` | `#F8F8F4` | 侧栏底色 |
| `--panel` | `#FCFCFA` | 卡片、结果行、搜索框、Agent 卡 |
| `--panel-2` | `#F0F1EB` | 悬停态、次级按钮底、中性图标块、无框芯片底 |
| `--panel-3` | `#E5E7DF` | 分段控件轨道、表头与内嵌分隔面 |
| `--glass` | `rgba(252,252,250,.94)` | 顶栏/弹窗高不透明底 |
| `--line` | `rgba(41,45,40,.065)` | 极细常规描边、分隔线 |
| `--line-2` | `rgba(41,45,40,.11)` | 强调描边、输入框聚焦描边、浮层边框 |
| `--text` | `#292D28` | 主文字、灰绿墨色按钮 |
| `--text-2` | `#515850` | 次级文字、摘要 |
| `--text-3` | `#606860` | 三级文字：元信息、标签、时间（舞台底对比度 `5.27:1`，内容面 `5.61:1`，次级面最低 `4.61:1`） |
| `--accent` / `--ai` | `#2C352E` | 强调色（灰绿墨色）；AI 元素同色 |
| `--accent-soft` / `--ai-soft` | `rgba(64,84,68,.06)` | 选中底、聚焦光环、横幅柔底 |
| `--accent-soft-2` | `rgba(64,84,68,.09)` | 悬停底 |
| `--accent-line` | `rgba(64,84,68,.18)` | 选中描边 |
| `--ai-line` | `rgba(64,84,68,.15)` | AI 关联描边 |
| `--on-accent` | `#FCFCFA` | 墨色按钮上的文字（对比度 `12.35:1`） |
| `--grad` | `#2C352E` | 扁平实心主按钮（无渐变） |
| `--glow` | `transparent` | 取消主按钮投影 |
| `--ok` / `--ok-soft` | `#3F5145` / `rgba(64,84,68,.07)` | 完成态图标（灰绿中性） |
| `--live` | `var(--c-green)` | 状态点 |
| `--shadow-1` | `none` | 行内卡片与控件全扁平无阴影 |
| `--shadow-2` | `0 6px 20px -12px rgba(41,45,40,.16),0 1px 3px rgba(41,45,40,.06)` | 仅用于弹窗、弹层、Tips 与右键快捷操作等浮层 |
| `--ring` | `none` | 取消搜索框双层渐变描边 |
| `--mark` | `rgba(41,45,40,.08)` | 关键词高亮底 |
| `--scroll` | `rgba(41,45,40,.14)` | 滚动条 |
| `--grid` / `--orb-1..3` | `transparent` | 取消背景网格与柔光 |

### 2.3 石墨（深色）

| 变量 | 值 | 用途 |
| --- | --- | --- |
| `color-scheme` | `dark` | |
| `--bg` / `--bg-2` | `#0E1013` | 净面舞台底色 |
| `--rail` | `#121418` | 侧栏底色 |
| `--panel` | `#15171B` | 卡片、结果行、搜索框、Agent 卡 |
| `--panel-2` | `#1C1F24` | 悬停态、次级按钮底、中性图标块 |
| `--panel-3` | `#22262C` | 抬升分段轨道、标签轨道（与 `--bg`/`--panel` 保持清晰层次） |
| `--glass` | `rgba(21,23,27,.94)` | 顶栏/弹窗高不透明底 |
| `--line` | `rgba(255,255,255,.065)` | 极细常规描边、分隔线 |
| `--line-2` | `rgba(255,255,255,.12)` | 强调描边、输入框聚焦描边、浮层边框 |
| `--text` | `#ECEEF1` | 主文字 |
| `--text-2` | `#A8ADB7` | 次级文字、摘要 |
| `--text-3` | `#9097A3` | 三级文字：元信息、标签、时间（对比度 `>= 5.17:1`） |
| `--accent` / `--ai` | `#F1F3F6` | 强调色（近白）；AI 元素同色 |
| `--accent-soft` / `--ai-soft` | `rgba(255,255,255,.055)` | 选中底、聚焦光环、横幅柔底 |
| `--accent-soft-2` | `rgba(255,255,255,.085)` | 悬停底 |
| `--accent-line` | `rgba(255,255,255,.18)` | 选中描边 |
| `--ai-line` | `rgba(255,255,255,.15)` | AI 关联描边 |
| `--on-accent` | `#0E1013` | 近白按钮上的文字 |
| `--grad` | `#F1F3F6` | 扁平实心主按钮（无渐变） |
| `--glow` | `transparent` | 取消主按钮投影 |
| `--ok` / `--ok-soft` | `#D4D4D8` / `rgba(255,255,255,.07)` | 完成态图标（中性） |
| `--live` | `var(--c-green)` | 状态点 |
| `--shadow-1` | `none` | 行内卡片与控件全扁平无阴影 |
| `--shadow-2` | `0 10px 28px -14px rgba(0,0,0,.6),0 1px 3px rgba(0,0,0,.35)` | 仅用于弹窗、弹层、Tips 与右键快捷操作等浮层 |
| `--ring` | `none` | 取消搜索框双层渐变描边 |
| `--mark` | `rgba(255,255,255,.10)` | 关键词高亮底 |
| `--scroll` | `rgba(255,255,255,.16)` | 滚动条 |
| `--grid` / `--orb-1..3` | `transparent` | 取消背景网格与柔光 |

### 2.4 两套共用

| 变量 | 暖雾（浅色） | 石墨（深色） | 用途 |
| --- | --- | --- | --- |
| `--c-red` / `--c-red-ink` | `#B25B55` / `#8F403B` | `#C47E78` / `#D69B96` | 低饱和红色图标 / 高对比文本与徽标字 |
| `--c-green` / `--c-green-ink` | `#4B8760` / `#356947` | `#74A885` / `#94C2A3` | 低饱和绿色图标 / 完成态文本 |
| `--c-blue` / `--c-blue-ink` | `#5078A8` / `#3A5C87` | `#7A9BC4` / `#9EB9DA` | 低饱和蓝色图标 / 警示文本 |
| `--c-red-soft` / `--c-green-soft` / `--c-blue-soft` | `rgba(178,91,85,.12)` / `(.09)` / `(.09)` | `rgba(196,126,120,.18)` / `(.14)` / `(.14)` | 柔底状态/模式底色 |
| `--danger-bg` / `--danger-line` | `rgba(178,91,85,.08)` / `(.24)` | `rgba(196,126,120,.12)` / `(.28)` | 错误底与描边、密码标签底 |
| `--font-sans` | `-apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI Variable Text","Segoe UI","Microsoft YaHei UI","PingFang SC","HarmonyOS Sans SC","Noto Sans SC",system-ui,sans-serif` | 同左 | 界面字体 |
| `--font-mono` | `"SFMono-Regular","Cascadia Mono","Cascadia Code","Consolas",ui-monospace,monospace` | 同左 | 工具名、数值、耗时、快捷键 |
| `--rail-w` | `268px` | `268px` | 侧栏宽度 |
| `--ease` | `cubic-bezier(.2,.8,.2,1)` | 同左 | 过渡曲线 |

### 2.5 格式图标颜色映射

图标块是**中性平底块（`--panel-2`）+ 细线低饱和彩色图形**（描边 `1.65`）。列表里 `36×36`、圆角 `10`（图形 `18×18`）；网格卡里 `30×30`、圆角 `8`（图形 `16×16`）。

| 格式 | 图形描边色 |
| --- | --- |
| PDF | `--c-red` |
| Markdown / 文本 | `--c-blue` |
| Excel / 表格 | `--c-green` |
| 图片 | `--c-blue` |
| 密码条目（锁） | `--c-red` |
| 音频 | `--c-green` |
| 文件夹 / 3D 模型 | `--c-blue` |
| 视频 / JSON / 网页 / 文档 / 笔记 | `--muted`（中性灰） |

- 密码条目的「本地加密」标签：淡红底 `--danger-bg` + 深/亮红字 `--c-red-ink`；左侧 4 档药丸开关密码态圆球底为 `--c-red-soft` 配 `--c-red-ink` 锁形图标。
- 画廊封面占位：中性 `--panel-2` 底无边框，中心 `24×24` 细线图标继承上述低饱和色值。
- 分类速览的色点取消，分类胶囊无边框、仅文字和数量。

### 2.6 与现有主题变量的对照

现有变量在 `desktop/src/styles/tokens.css`（`:root` 浅色）与 `desktop/src/styles/theme-dark.css`（`[data-theme="dark"]` 深色）。落地时 `lib/theme.ts` 的 `light` / `dark` 语义不变，只换值。

| 现有变量 | 暖雾 | 石墨 |
| --- | --- | --- |
| `--bg` | `#F5F5F0` | `#0E1013` |
| `--bg-soft` | `#ECEEE7` | `#111317` |
| `--panel` | `#FCFCFA` | `#15171B` |
| `--panel-muted` | `#F0F1EB` | `#1C1F24` |
| `--ink` | `#292D28` | `#ECEEF1` |
| `--ink-soft` | `#515850` | `#A8ADB7` |
| `--muted` | `#606860` | `#9097A3` |
| `--muted-soft` | 同 `--muted` | 同 `--muted` |
| `--line` | `rgba(41,45,40,.065)` | `rgba(255,255,255,.065)` |
| `--line-strong` | `rgba(41,45,40,.11)` | `rgba(255,255,255,.12)` |
| `--accent` | `#2C352E` | `#F1F3F6` |
| `--accent-strong` | `#2C352E` | `#FFFFFF` |
| `--accent-soft` | `rgba(64,84,68,.06)` | `rgba(255,255,255,.055)` |
| `--shadow-sm` / `--shadow-card` | `none` | `none` |
| `--amber-bg` / `--amber-line` / `--amber-ink` | 取消琥珀：低饱和蓝 `--c-blue` / `--c-blue-ink` | 同左 |
| `--danger-bg` / `--danger-line` / `--danger-ink` | `rgba(178,91,85,.08)` / `(.24)` / `--ink` | `rgba(196,126,120,.12)` / `(.28)` / `--ink` |

新增变量：`--c-red`、`--c-red-ink`、`--c-red-soft`、`--c-green`、`--c-green-ink`、`--c-green-soft`、`--c-green-line`、`--c-blue`、`--c-blue-ink`、`--c-blue-soft`、`--live`、`--glass`、`--ring`、`--mark`、`--scroll`、`--grid`、`--orb-1..3`、`--shadow-2`。（`--logo-bg` / `--logo-ink` 随品牌标改为图形组件后已删除，见 §2.7。）

### 2.7 应用图标、品牌标与桌面浮窗

- 图形语义：**信息收纳**——两片重叠的面片，前片是左下角的方片，后片是右上的竖版长片（文件）。**不使用任何文字、字母或数字**。
- 画布 1024×1024；底是全出血 22.5% 圆角的圆角方块（半径 232），原生应用图标默认墨色 `#0F172A`；不用阴影、发光、渐变。
- 图形坐标（1024 画布）：
  - 后片：384×544、圆角 36，位于 (408, 228)，默认白色 `#FFFFFF`；
  - 前片：400×400、圆角 48，位于 (232, 396)，默认蓝色 `#4285F4`。
- 背景可在「设置 → 图标与浮窗」里设置（纯界面偏好，存在 localStorage `inflow.icon`，主窗口与浮窗实时同步）。**应用内图标与桌面浮窗分开设置**，互不影响；默认都是透明。透明仅移除磁贴底板，保留蓝白双纸片。每种背景带三块颜色（磁贴底 / 前片 / 后片）：

  | 背景 | 磁贴底 | 前片 | 后片 |
  | --- | --- | --- | --- |
  | 透明（默认） | `transparent` | `#4285F4` | `#FFFFFF` |
  | 墨色 | `#0F172A` | `#4285F4` | `#FFFFFF` |
  | 蓝色 | `#4285F4` | `#0F172A` | `#FFFFFF` |
  | 绿色 | `#34A853` | `#0F172A` | `#FFFFFF` |
  | 红色 | `#EA4335` | `#0F172A` | `#FFFFFF` |
  | 白色 | `#FFFFFF` | `#4285F4` | `#0F172A` |

  设置页的透明色块用棋盘格表示；白底多一条 12% 墨色内缘细描边，只用于在浅色任务栏 / 界面上界定边缘。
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

- 行内卡片与控件全面扁平化（`--shadow-1: none`），常规 1px `--line`；悬停时微调底色或描边到 `--line-2`，不再抬升或投射阴影。
- `--shadow-2` 仅用于真正悬浮的浮层（详情模态窗、设置对话框、任务中心抽屉、筛选弹层、Tips 弹窗、右键快捷操作与独立快速搜索浮窗）。
- 取消搜索框 1px 渐变描边环与 Agent 卡四角渐变描边，取消背景网格与柔光光斑；输入框与搜索框仅保留单层 1px `--line-2` 描边并在聚焦时呈柔和 `--accent-soft` 外环。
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

- 两栏网格：侧栏 `268px` + 主舞台 `1fr`；侧栏与舞台都 `overflow: hidden`，各自内部滚动。
- 主舞台底色：纯净 `--bg` 舞台面（取消径向柔光、背景细网格与噪点）。

### 6.2 左侧搜索历史侧栏

- 实体净面 `--rail` + 右侧 1px `--line`（取消毛玻璃模糊）。
- 品牌行：34×34 品牌标（`BrandMark` 双面片磁贴，§2.7）+ 品牌名 + 副标题 + 无框 30×30 折叠按钮。
- 「新搜索」：高 38px、圆角 10px、无框 `--panel-2` 底、文字 `--ink`。
- 筛选输入：高 34px、圆角 9px、无框 `--panel-2` 底，聚焦时切至 `--panel` + `--line-2` 描边。
- 历史条目：圆角 10px、无框；悬停底 `--panel-2`；选中底 `--accent-soft` + 标题加粗（取消左侧 2px 强调条）。
- 条目内：类型徽标改为纯文本标签（无胶囊底色）、时间、查询（单行省略）、元信息（`N 条关联 · 分类`）；置顶与删除操作默认隐藏，仅在悬停、聚焦、当前选中或已置顶/删除确认时显示。
- 底部：任务中心 / 设置 / 使用说明去框线透明行按钮（悬停给 `--panel-2` 柔底），运行模式状态块（6px 状态点 + 名称 + 桥接名，取消多余顶部分隔线）。

### 6.3 空态 Hero

- 垂直居中，宽度 `min(760px, 100%)`，块间 28px，留白更舒展。
- 品牌标 60×60（`BrandMark` 双面片磁贴，§2.7）；标题 `38px` 字重 `680` 纯色（不用渐变）。
- 快捷浏览三卡：扁平净面（无阴影），线性图标（`1.65` 描边）直接放置（取消内嵌方块底）+ 标题 + 副标题 + 右侧等宽数字。
- 分类速览：28px 高无框 `--panel-2` 胶囊，文字 + 等宽数量，无色点。

### 6.4 搜索框

- 宽 `max-width: 760px`；Hero：高 58px；吸顶：高 48px。实体净面 `--panel` + 单层 1px `--line-2`（取消玻璃模糊与双层渐变环），聚焦时 `3px` `--accent-soft` 外环。
- 内部从左到右：4 档药丸圆球滑块开关（自动 / 搜索 / 文本 / 密码，密码态滑块使用低饱和 `--c-red-soft` 底配 `--c-red-ink` 图标）、输入、清除（有值时）、模式与筛选无框按钮、「问 Agent」实心扁平主按钮（`--accent` 底、`--on-accent` 字，无渐变与投影）。

### 6.5 吸顶头部

- 纯净 `--bg` + 底部 1px `--line`；内容宽 `max-width: 880px` 居中。
- 第二行：左侧「语义直达」无框浅底胶囊（分类 / 标签 / 叙事 + 数量，选中态用 `--accent-soft` + `--accent-line`），右侧进度胶囊。

### 6.6 结果画布与工具栏

- 画布内边距 `22px 28px 48px`，内容宽 `max-width: 880px` 居中，块间 18px。
- 工具栏左侧：实时检索时显示「本地命中 N 条」；Agent 阶段显示无边框 `--panel-3` 轨道三段页签（综合视图 / 仅 Agent 推荐 / 全部本地结果，选中块为 `--panel`）。
- 工具栏右侧：无边框 `--panel-3` 轨道视图切换（智能 / 列表 / 卡片 / 画廊）。
- Agent 入口横幅：圆角 12px、无框 `--accent-soft` 柔底、去框线 `✦` 标记、右侧「立即问 Agent」扁平主按钮。

### 6.7 结果列表

- 每行圆角 12px、极细 `--line` 描边、无阴影、悬停仅微调描边不浮起；三列布局：中性平底格式图标块（`36×36`，内含 `18×18` 低饱和细线图标）| 正文 | 右侧缩略图。
- 正文：头部小标签（格式低饱和方块、纯文字检索渠道、域名、时间）→ 标题 → 摘要 / 无框密码掩码。
- 底部：列表模式与正文左对齐，分类使用无框 `--panel-2` 柔底、标签使用去框线纯文字，右侧「打开网页 ↗」「查看详情」「重新分析」均为去框线幽灵按钮，悬停才现 `--panel-2` 底。
- 密码条目：中性平底红色细线锁图标 + 低饱和「本地加密」柔底标签（`--danger-bg` + `--c-red-ink`）；列表与卡片永不显示明文。

### 6.8 Agent 深度推荐卡

- 圆角 14px、底 `--panel`、1px `--line` 边框（无阴影、无顶部渐变与斜角描边）。
- 卡头：去框线星标 + 标题 + 状态副标题 + 「即时沙箱视图」开关。
- 思考轨迹、呈示宿主与追问气泡：去多余边框，以 `--panel-2` 底色区分区域。

### 6.9 本地命中网格

- 三列网格，间隙 14px；卡片圆角 12px、无投影、悬停不上移。
- 卡片：中性平底格式图标（`30×30`，内含 `16×16` 细线图标）+ 标题 → 摘要 → 底部标签与动作。

### 6.10 按钮与标签速查

| 类型 | 样式 |
| --- | --- |
| 主按钮 | 扁平实心 `--accent`、字 `--on-accent`、字重 600、圆角 999px 或 8px（无渐变/投影） |
| 次按钮 | 底 `--panel`、描边 `--line-2`、字 `--ink-soft`；卡片行内动作去框线透明底 |
| 选中态（分段、页签、视图切换） | `--panel-3` 无框轨道上的 `--panel` 实体块 |
| 标签 | 高 22px、无框 `--panel-2` 或透明底、字 `--muted` |
| 危险操作（删除确认） | 墨色主按钮 + 红色警示图标；不用高饱和红色按钮 |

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
| 主题切换 | `lib/theme.ts`（`data-theme` + localStorage `inflow.theme`） |

主页样式集中在 `desktop/src/search-workspace.css`，全局变量与次级页面样式在 `desktop/src/styles.css`。

## 8. 落地步骤

1. **主题变量**：按 §2.6 替换 `styles.css` 里 `:root` 与 `[data-theme="dark"]` 的变量值，并新增 §2.6 列出的变量。`lib/theme.ts` 不改。
2. **字体**：把 `--font-ui` 换成 `--font-sans` 的字体栈，`--font-mono` 同步。
3. **主页组件**：按 §6 调整 `search-workspace.css`（圆角、描边、间距、搜索框渐变描边、Agent 卡、背景层）。次级页面只跟随变量，不改版式。
4. **图标上色**：按 §2.5 给 `formatRegistry` / `HitPresenterCard` 的格式图标上色（中性平底块 + 细线低饱和彩色描边），密码锁标与 `hasSecret` 标记同步；取消分类色点。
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
- [ ] 格式图标颜色符合 §2.5，且为中性平底块 + 细线低饱和彩色描边。
- [ ] 文字对比度不低于 4.5:1（§2.2、§2.3 的三级文字均达标），主按钮不低于 4.5:1。
- [ ] 键盘焦点可见；`prefers-reduced-motion` 下无动画。
- [ ] 1280×900 窄窗口下布局不溢出。
- [ ] 真实 Tauri WebView 渲染（字体回退、`backdrop-filter`、高 DPI）。

## 11. 变更记录

- 2026-12-19：应用内图标与桌面浮窗恢复原蓝黑 / 亮蓝 / 纯白配色，原生 SVG、ICO、ICNS 与 PNG 资源同步恢复；新增 `transparent` 背景并设为两处默认值，仅移除磁贴底板，保留 `#4285F4` 前片与 `#FFFFFF` 后片。背景选项增至透明 / 墨 / 蓝 / 绿 / 红 / 白六种，设置页透明色块用棋盘格表示，旧 `inflow.icon` 存储值继续兼容，恢复默认与非法值回退均为透明。更新 `iconSettings`、`BrandMark`、双语标签与设置页回归断言；验证：图标定向 **24 passed**、完整前端 **69 文件 / 690 passed**、typecheck、`npm run build` 与 `check:i18n` 通过；真实 Tauri 主窗口、透明浮窗与设置页截图确认两处默认透明及棋盘格色块。

- 2026-12-19：浅色「晨雾」调整为「暖雾」纸感色板。舞台改为暖灰白 `#F5F5F0`，侧栏与内容面分别改为 `#F8F8F4` / `#FCFCFA`，次级表面与描边转为低饱和暖灰绿，文字与主按钮改为 `#292D28` / `#515850` / `#606860` / `#2C352E`；快速搜索、采集提示、悬浮球状态条与骨架屏的白色硬编码收敛到 `--panel` / `--glass`。布局、深色主题、格式图标和 `BrandMark` 品牌标保持原样。三级文字在舞台底、内容面与最暗次级面上的对比度分别为 `5.27:1` / `5.61:1` / `4.61:1`，主按钮文字为 `12.35:1`。涉及 `desktop/src/styles/{tokens,quick-search,capture-toast,floating,items}.css`、相关主题注释与 `docs/{README,ui-design-spec,i18n-design,quick-capture-design,unified-search-capture-plan,modules/desktop-ui}.md`。验证：前端 **69 文件 / 690 passed**、`npm run build`、`npm run check:i18n` 通过；真实 Tauri WebView 主页与实时检索结果页截图核对，页面脚本错误为 0。

- 2026-12-15：UI 极简扁平化与低饱和度图标精简。① 全面扁平化「晨雾 / 石墨」表面与线条体系：移除舞台背景网格/柔光/径向渐变、移除搜索框与 Agent 卡片双层渐变描边及行内卡片阴影与悬停抬升、`--grad` 改扁平纯色、简化虚线边框与毛玻璃、分段控件与标签/次级操作按钮去框线并扩大 Hero 与结果区留白；② 缩小密码、文档等格式图标与引导页图标的彩色面积并大幅降低红/绿/蓝三色饱和度：格式图标与引导图标块改中性平底块 + 细线低饱和彩色描边（`strokeWidth` 降至 `1.65`–`1.7`），「本地加密」标签与密码滑块改柔底低饱和高对比方案（浅/深色分别调校确保 `>= 4.9:1` 文本对比度与 `>= 3.86:1` 图形对比度），`BrandMark` 品牌标与桌面浮窗配色保持不变。涉及 `desktop/src/styles/{tokens,theme-dark,sidebar,base,capture,items,detail,capture-toast,settings-base,settings-dialog,task-center,pipeline,agent-panel,icon-settings,onboarding,quick-search,library-extras,theme-dark-components}.css`、`desktop/src/styles/search/{shell,drawer,home,searchbox,results,feed,folder,agent,presentation,viewer,markdown,misc}.css`、`desktop/src/library-workspace.css`、`desktop/src/components/{presenters/formatRegistry,search-home/SearchHomePage,search-home/OmniModeSwitch}.tsx` 与 `docs/{ui-design-spec,modules/desktop-ui}.md`。

- 2026-12-07：§2.7 重写为「应用图标、品牌标与桌面浮窗」。按用户确认的扁平化双面片方案（前片方片 + 后片竖版长片）落地：矢量母版 `desktop/src-tauri/icons/icon.svg` 是几何的唯一来源，应用内品牌标与桌面浮窗改用同一套几何的 `BrandMark`（SVG）；桌面浮窗磁贴悬浮或拖入文件时两片张开、离开合并；设置新增「图标与浮窗」分区，应用内图标与桌面浮窗各自的背景色分开设置。漩涡图标 `VortexIcon`、`vortexSettings` 与「外观与悬浮球」设置分区一并移除。涉及 `desktop/src-tauri/icons/**`、`desktop/src/{components/BrandMark.tsx,lib/iconSettings.ts,components/settings/IconSettingsSection.tsx,floating/FloatingBall.tsx,styles/{floating,brand-mark,icon-settings,settings-dialog,base,agent-panel,search/home}.css,components/SettingsDialog.tsx,components/{ItemDetail.tsx,history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx},test/setup.ts}`、`docs/ui-icon-preview.html`（确认后已删除）、`docs/ui-design-spec.md`；验证：`npm test` **34 文件 / 404 passed**、`npm run typecheck` 与 `npm run build` exit 0、`icon.ico` 六档尺寸、桌面 `cargo test --locked` 36 passed；Vite 预览 + 无头 Chromium 截图核对浮窗合并 / 张开、各背景色、设置分区浅色与深色，以及主窗口改设置后浮窗实时同步；真实 Tauri 透明浮窗未验收。

- 2026-12-06：§2.7 改为「应用图标与品牌标」：应用图标与应用内品牌标、悬浮球统一为三原色漩涡（用户给定参数：200 颗 / 外侧 1× / 内侧 0.6× / 速度 3×）。应用图标母版改为白底 squircle + 漩涡；应用内改用 Canvas 组件 `VortexIcon`，浅色主题白底、深色主题墨底，替换原蓝色渐变三臂涡流与 `brand-glyph.png` mask。涉及 `desktop/src-tauri/icons/**`、`desktop/src/components/VortexIcon.tsx`、`desktop/src/floating/**`、`desktop/src/components/{history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx,ItemDetail.tsx}`、`desktop/src/styles/{floating,base,search/home,agent-panel,detail}.css`、`docs/ui-design-spec.md`；验证：见 [`modules/desktop-ui.md`](modules/desktop-ui.md) 与 [`modules/desktop-tauri.md`](modules/desktop-tauri.md) 当日变更记录。

- 2026-12-06：应用内品牌标同步为涡流。侧栏 `brand-mark`、Hero `search-idle-logo`、Agent 欢迎标、详情占位标与 Agent 消息头像统一改用 `brand-glyph` mask（`desktop/src/assets/brand-glyph.png`，颜色 `currentColor`），不再渲染 `IW` 文字；相应清理字号/字重/字距。涉及 `desktop/src/components/{history-drawer/SearchHistoryDrawer.tsx,search-home/SearchHomePage.tsx,agent-panel/AgentMessageList.tsx,ItemDetail.tsx}`、`desktop/src/styles/{base,search/home,agent-panel,detail}.css`、`desktop/src/assets/brand-glyph.png`；验证：`npm run typecheck` 通过、`npm test` **30 文件 / 376 passed**、浅色与深色 mock 截图（1440×900）确认品牌标为涡流。

- 2026-12-06：新增 §2.7 应用图标规范，并据此重做应用图标：全出血 22.5% 圆角 squircle、135° `#4285F4 → #1A73E8` 渐变、白色三臂涡流（无文字），替换原先不在配色规范内的深绿底 `i` 图标。涡流图形用本机 Qwen-Image 生成、阈值清理后合成到规范底板，母版 `desktop/src-tauri/icons/icon-source.png`；`npm run tauri -- icon` 重生成 `icon.ico`（16/24/32/48/64/256）、`icon.icns` 与各尺寸 PNG/Store 图。涉及 `desktop/src-tauri/icons/**`、`docs/ui-design-spec.md`、`docs/modules/desktop-tauri.md`；验证：`icon.ico` 六档尺寸、32 px 下涡流仍可辨、`run.bat build` 重建 NSIS/MSI 与便携包通过。

- 2026-12-05：新增本规范；确认以「晨雾」（浅色）与「石墨」（深色）作为桌面界面目标样式，参考稿与截图已删除。涉及 `docs/ui-design-spec.md`、`docs/README.md`、`docs/modules/desktop-ui.md`；验证：文档内变量值与参考稿逐项比对、文字对比度计算、`git diff --check`。

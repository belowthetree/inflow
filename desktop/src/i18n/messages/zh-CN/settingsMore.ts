export const zhSettingsMore = {
  "settings.actions.save": "保存设置",
  "settings.actions.saving": "保存中…",
  "settings.actions.cancel": "取消",

  "settings.parsing.title": "解析引擎",
  "settings.parsing.subtitle":
    "配置图片与扫描 PDF 的 OCR、音视频语音转写，以及 3D 模型解析与快照渲染。",
  "settings.parsing.loading": "正在读取引擎状态…",
  "settings.parsing.saved": "解析设置已保存，新收入的文件会使用新的引擎配置。",
  "settings.parsing.redetect": "重新检测",
  "settings.parsing.saveEmbedded": "保存解析设置",
  "settings.parsing.ocrMode.autoWindows": "自动（优先 Windows OCR）",
  "settings.parsing.ocrMode.autoMacos": "自动（优先 Apple Vision OCR）",
  "settings.parsing.ocrMode.windows": "Windows 内置 OCR",
  "settings.parsing.ocrMode.windowsOnly": "Windows 内置 OCR（仅 Windows 可用）",
  "settings.parsing.ocrMode.appleVision": "Apple Vision 内置 OCR",
  "settings.parsing.ocrMode.tesseract": "Tesseract（可选）",
  "settings.parsing.ocrMode.off": "关闭 OCR",
  "settings.parsing.asrMode.auto": "自动检测 whisper.cpp",
  "settings.parsing.asrMode.whisperCpp": "whisper.cpp（whisper-cli）",
  "settings.parsing.asrMode.off": "关闭语音转写",
  "settings.parsing.modelRenderer.auto": "自动（内置纯 Rust 软渲染器）",
  "settings.parsing.modelRenderer.software": "内置纯 Rust 软渲染器",
  "settings.parsing.modelRenderer.off": "关闭快照（仅解析结构与文本）",
  "settings.parsing.snapshotSize.512": "512 × 512（轻快）",
  "settings.parsing.snapshotSize.640": "640 × 640（推荐）",
  "settings.parsing.snapshotSize.1024": "1024 × 1024（高清）",
  "settings.parsing.snapshotViews.single": "单主视角（3/4 工作室视角）",
  "settings.parsing.snapshotViews.sheet": "主视角 + 四视图拼图",
  "settings.parsing.ocr.title": "OCR · 图片与扫描 PDF",
  "settings.parsing.ocr.badge": "系统能力优先",
  "settings.parsing.ocr.hintMacos":
    "macOS 14+ 自带 Apple Vision OCR；Tesseract 可用于额外语言或特定识别需求。",
  "settings.parsing.ocr.hintWindows":
    "Windows 10/11 自带 OCR；Tesseract 可用于额外语言或特定识别需求。",
  "settings.parsing.ocr.engineLabel": "OCR 引擎",
  "settings.parsing.ocr.windowsLangLabel": "Windows OCR 语言标签",
  "settings.parsing.ocr.windowsLangPlaceholder": "留空使用系统默认，如 zh-Hans",
  "settings.parsing.ocr.tesseractLangLabel": "Tesseract 语言",
  "settings.parsing.ocr.tesseractPathLabel": "Tesseract 可执行文件（可选）",
  "settings.parsing.ocr.tesseractPathAria": "Tesseract 可执行文件",
  "settings.parsing.ocr.tesseractPathPlaceholderMacos":
    "留空使用 PATH（含 Homebrew），或填写完整 tesseract 路径",
  "settings.parsing.ocr.tesseractPathPlaceholderWindows":
    "留空使用 PATH，或填写完整 tesseract.exe 路径",
  "settings.parsing.asr.title": "ASR · 音频与视频",
  "settings.parsing.asr.badge": "模型按需安装",
  "settings.parsing.asr.hint":
    "使用 whisper-cli（whisper.cpp）与本机 ggml 模型文件；界面只保存 命令与模型路径，语音转写由本地核心调用。",
  "settings.parsing.asr.engineLabel": "ASR 引擎",
  "settings.parsing.asr.langLabel": "转写语言",
  "settings.parsing.asr.nonZhHint":
    "当前语音转写语言默认为 zh（中文）。如需识别英文或多语音频，建议设为 auto（自动检测）或 en。",
  "settings.parsing.asr.applyAuto": "设为 auto",
  "settings.parsing.asr.appliedAuto": "已将转写语言切换为 auto（自动检测）。",
  "settings.parsing.asr.commandLabel": "whisper-cli 命令或路径",
  "settings.parsing.asr.commandPlaceholderMacos":
    "留空使用内置 sidecar 或 PATH，或填写 whisper-cli 完整路径",
  "settings.parsing.asr.commandPlaceholderWindows":
    "留空使用 PATH，或填写 whisper-cli.exe 完整路径",
  "settings.parsing.asr.modelLabel": "模型文件（whisper.cpp 必需）",
  "settings.parsing.asr.modelAria": "语音模型文件",
  "settings.parsing.asr.modelPlaceholder": "例如 ggml-small.bin 的完整路径",
  "settings.parsing.model3d.title": "3D 模型 · 解析与快照",
  "settings.parsing.model3d.badge": "内置纯 Rust",
  "settings.parsing.model3d.hint":
    "支持 FBX、glTF / GLB、OBJ、STL、3MF 的本地结构提取与离线离屏快照渲染，无需外部程序或 GPU 驱动。",
  "settings.parsing.model3d.rendererLabel": "3D 快照渲染器",
  "settings.parsing.model3d.sizeLabel": "快照分辨率",
  "settings.parsing.model3d.viewsLabel": "快照视角模式",
  "settings.parsing.status.aria": "引擎检测结果",
  "settings.parsing.status.available": "可用",
  "settings.parsing.status.unavailable": "不可用",

  "settings.quickCapture.title": "采集与集成",
  "settings.quickCapture.subtitle":
    "管理从系统资源管理器、浏览器与桌面全局快速收入信息的方式。",
  "settings.quickCapture.badge.syncError": "同步异常",
  "settings.quickCapture.badge.skippedInDev": "开发模式已跳过",
  "settings.quickCapture.badge.unregistered": "未注册",
  "settings.quickCapture.badge.missingHost": "缺少宿主程序",
  "settings.quickCapture.badge.awaitingAccessibility": "等待辅助功能权限",
  "settings.quickCapture.badge.hotkeyConflict": "快捷键冲突",
  "settings.quickCapture.badge.inactive": "未激活",
  "settings.quickCapture.contextMenu.loadError": "无法读取系统右键菜单设置。",
  "settings.quickCapture.contextMenu.saveError": "保存系统右键菜单设置失败。",
  "settings.quickCapture.contextMenu.resetNotice":
    "已恢复默认系统右键菜单设置。",
  "settings.quickCapture.contextMenu.loading": "正在读取系统右键菜单设置…",
  "settings.quickCapture.contextMenu.title": "系统右键菜单",
  "settings.quickCapture.contextMenu.desc":
    "在文件与文件夹右键菜单中显示「添加到信息流」",
  "settings.quickCapture.contextMenu.enableTitle": "启用系统右键菜单",
  "settings.quickCapture.contextMenu.enableDescMacos":
    "在 ~/Library/Services/ 写入「添加到信息流.workflow」快速操作，单次接收全部选中文件或文件夹",
  "settings.quickCapture.contextMenu.enableDescWindows":
    "为单个或多选文件、文件夹添加右键快捷入口（默认开启，仅写入当前用户 HKCU 注册表）",
  "settings.quickCapture.contextMenu.enabledNotice": "已启用系统右键菜单。",
  "settings.quickCapture.contextMenu.disabledNotice": "已关闭系统右键菜单。",
  "settings.quickCapture.contextMenu.backgroundTitle": "包含文件夹空白处右键",
  "settings.quickCapture.contextMenu.backgroundDesc":
    "在打开的文件夹空白处右键可直接将当前目录加入信息流（默认开启）",
  "settings.quickCapture.contextMenu.backgroundEnabledNotice":
    "已开启文件夹空白处右键入口。",
  "settings.quickCapture.contextMenu.backgroundDisabledNotice":
    "已关闭文件夹空白处右键入口。",
  "settings.quickCapture.contextMenu.devHintMacos":
    "当前处于开发模式，启动时会自动跳过写入 ~/Library/Services/ 快速操作以免覆盖本机已安装版本；手动切换开关会立即生效。",
  "settings.quickCapture.contextMenu.devHintWindows":
    "当前处于开发模式，启动时会自动跳过写入系统注册表以免覆盖本机已安装版本；手动切换开关会立即生效。",
  "settings.quickCapture.contextMenu.hintMacos":
    "应用内置 macOS 系统服务（NSServices，右键 → 服务 → 添加到信息流，支持文件/文本/网址/PNG/TIFF）；开启上方开关可额外生成 Finder「快速操作」工作流。从 DMG 或 AppTranslocation 运行时请先拖入“应用程序”文件夹。",
  "settings.quickCapture.contextMenu.hintWindows":
    "Windows 10 默认直接在一级右键菜单显示「添加到信息流」；Windows 11 在引入签名包身份前位于「显示更多选项」（Shift+F10）子菜单中，且经典多选单次上限为 15 项。",
  "settings.quickCapture.browser.loadError": "无法读取浏览器扩展桥接设置。",
  "settings.quickCapture.browser.saveError": "保存浏览器扩展桥接设置失败。",
  "settings.quickCapture.browser.openFolderError": "无法打开浏览器扩展目录。",
  "settings.quickCapture.browser.resetNotice":
    "已恢复默认浏览器扩展桥接设置。",
  "settings.quickCapture.browser.loading": "正在读取浏览器扩展桥接设置…",
  "settings.quickCapture.browser.title": "浏览器右键剪藏",
  "settings.quickCapture.browser.desc":
    "右键网页图片、选中文字或页面，通过 Native Messaging 快速收入信息流",
  "settings.quickCapture.browser.enableTitle": "启用浏览器扩展桥接",
  "settings.quickCapture.browser.enableDescMacos":
    "自动向 ~/Library/Application Support/ 写入 Chrome / Edge / Brave / Arc / Firefox 的原生宿主清单（默认开启）",
  "settings.quickCapture.browser.enableDescWindows":
    "自动维护 Chrome / Edge / Brave / Firefox 的原生宿主清单与当前用户注册表（默认开启）",
  "settings.quickCapture.browser.enabledNotice": "已启用浏览器扩展桥接。",
  "settings.quickCapture.browser.disabledNotice": "已关闭浏览器扩展桥接。",
  "settings.quickCapture.browser.openFolder": "打开扩展目录",
  "settings.quickCapture.browser.builtinIdLabel": "内置扩展 ID",
  "settings.quickCapture.browser.customIdsLabel":
    "自定义 Chromium 扩展 ID（可选，多个以逗号或空格分隔）",
  "settings.quickCapture.browser.customIdsPlaceholder":
    "例如：32 位本地调试扩展 ID",
  "settings.quickCapture.browser.saveIds": "保存扩展 ID",
  "settings.quickCapture.browser.savedIdsNotice": "已更新浏览器扩展白名单。",
  "settings.quickCapture.browser.devHint":
    "当前处于开发模式，启动时会自动跳过写入系统注册表以免覆盖本机已安装版本；手动切换或保存扩展 ID 会立即生效。",
  "settings.quickCapture.browser.missingCli":
    "未检测到随应用分发的 inflow CLI 宿主程序，浏览器扩展将无法连接本地信息流。",
  "settings.quickCapture.browser.hintMacos":
    "安装扩展：在 Chrome / Edge / Brave / Arc 打开扩展管理页 → 开启「开发者模式」→ 点击「加载已解压的扩展程序」并选择打开的目录；Firefox 可在 about:debugging 加载 manifest.firefox.json。从 DMG 运行时请先拖入“应用程序”文件夹。",
  "settings.quickCapture.browser.hintWindows":
    "安装扩展：在 Chrome / Edge 打开扩展管理页 → 开启「开发者模式」→ 点击「加载已解压的扩展程序」并选择打开的目录。",
  "settings.quickCapture.selection.loadError": "无法读取全局划词设置。",
  "settings.quickCapture.selection.saveError": "保存全局划词设置失败。",
  "settings.quickCapture.selection.openAccessibilityError":
    "无法打开系统辅助功能设置。",
  "settings.quickCapture.selection.hotkeyUpdated":
    "已将划词快捷键更新为 {shortcut}。",
  "settings.quickCapture.selection.hotkeySwitched":
    "已切换划词快捷键为 {shortcut}。",
  "settings.quickCapture.selection.excludedEmpty":
    "请输入要排除的应用进程名称（如 wechat.exe）。",
  "settings.quickCapture.selection.excludedExists": "{app} 已在排除列表中。",
  "settings.quickCapture.selection.excludedAdded": "已将 {app} 加入排除列表。",
  "settings.quickCapture.selection.excludedRemoved":
    "已从排除列表移除 {app}。",
  "settings.quickCapture.selection.excludedRemoveAria": "移除 {app}",
  "settings.quickCapture.selection.resetNotice": "已恢复默认全局划词设置。",
  "settings.quickCapture.selection.loading": "正在读取全局划词设置…",
  "settings.quickCapture.selection.title": "全局划词添加",
  "settings.quickCapture.selection.desc":
    "选中任意应用文字后在光标附近弹出「添加为信息」，也可在托盘右键菜单随时开关",
  "settings.quickCapture.selection.enableTitle": "启用全局划词添加",
  "settings.quickCapture.selection.enableDesc":
    "选中文本后弹出轻量化操作胶囊，全文仅暂存本地内存，确认后才入库（默认开启）",
  "settings.quickCapture.selection.enabledNotice": "已启用全局划词添加。",
  "settings.quickCapture.selection.disabledNotice": "已关闭全局划词添加。",
  "settings.quickCapture.selection.grantAccessibility": "前往系统设置授权",
  "settings.quickCapture.selection.accessibilityHint":
    "macOS 需在「系统设置 → 隐私与安全性 → 辅助功能」勾选信息流后方可生效，授权后会自动激活。",
  "settings.quickCapture.selection.triggerModeLabel": "触发方式",
  "settings.quickCapture.selection.triggerModeUpdated": "已更新划词触发方式。",
  "settings.quickCapture.selection.triggerAuto": "自动弹出（拖拽或双三击）",
  "settings.quickCapture.selection.triggerAlt": "按住 Alt / Option 划词弹出",
  "settings.quickCapture.selection.triggerHotkeyOnly": "仅使用全局快捷键",
  "settings.quickCapture.selection.hotkeyLabel": "全局划词快捷键",
  "settings.quickCapture.selection.recordingPrompt":
    "按下新的快捷键（Esc 取消）…",
  "settings.quickCapture.selection.cancelRecord": "取消录制",
  "settings.quickCapture.selection.changeHotkey": "修改快捷键",
  "settings.quickCapture.selection.presetsAria": "常用划词快捷键预设",
  "settings.quickCapture.selection.presetsLabel": "常用组合：",
  "settings.quickCapture.selection.clipboardTitle": "允许剪贴板受控回退",
  "settings.quickCapture.selection.clipboardDescMacos":
    "覆盖无辅助树文本接口的应用（自动跳过终端与密码输入，绝不向 Terminal/iTerm2 等发送 Cmd+C，读取后还原原剪贴板并附加隐私标记）",
  "settings.quickCapture.selection.clipboardDescWindows":
    "覆盖无辅助树文本接口的应用（自动跳过终端绝不发 Ctrl+C，读取后还原原剪贴板并屏蔽 Win+V 历史）",
  "settings.quickCapture.selection.clipboardEnabledNotice":
    "已开启剪贴板受控回退。",
  "settings.quickCapture.selection.clipboardDisabledNotice":
    "已关闭剪贴板受控回退（仅使用系统辅助树读取）。",
  "settings.quickCapture.selection.fullscreenTitle": "全屏时自动抑制",
  "settings.quickCapture.selection.fullscreenDesc":
    "全屏游戏、幻灯片演示或视频播放期间不弹出划词胶囊",
  "settings.quickCapture.selection.fullscreenEnabledNotice":
    "已开启全屏自动抑制。",
  "settings.quickCapture.selection.fullscreenDisabledNotice":
    "已关闭全屏自动抑制。",
  "settings.quickCapture.selection.excludedLabel":
    "排除应用列表（命中的进程与密码管理器不会触发划词）",
  "settings.quickCapture.selection.excludedPlaceholder": "例如：wechat.exe",
  "settings.quickCapture.selection.excludedAdd": "添加",
  "settings.quickCapture.selection.devHint":
    "当前处于开发模式，启动时未挂载系统低级鼠标钩子；手动切换设置可立即生效，或点击托盘「划词添加」开启。",

  "settings.quickSearch.title": "快捷搜索",
  "settings.quickSearch.subtitle":
    "使用全局快捷键在屏幕中间偏上唤出悬浮搜索框，不打开主窗口即可实时检索本地内容与获取 Agent 建议，按 ESC 关闭。",
  "settings.quickSearch.loadError": "无法读取快捷搜索设置。",
  "settings.quickSearch.saveError": "保存快捷搜索设置失败。",
  "settings.quickSearch.loading": "正在读取快捷搜索配置…",
  "settings.quickSearch.badge.conflict": "快捷键冲突",
  "settings.quickSearch.badge.active": "已生效",
  "settings.quickSearch.badge.unregistered": "未注册",
  "settings.quickSearch.enableTitle": "启用全局快捷键唤出",
  "settings.quickSearch.enableDescMacos":
    "应用驻留顶部菜单栏时也能直接按快捷键打开搜索框",
  "settings.quickSearch.enableDescWindows":
    "应用驻留系统托盘时也能直接按快捷键打开搜索框",
  "settings.quickSearch.enabledNotice": "已启用全局快捷键（{shortcut}）。",
  "settings.quickSearch.disabledNotice": "已关闭全局快捷键。",
  "settings.quickSearch.hotkeyLabel": "唤出快捷键",
  "settings.quickSearch.hotkeyUpdated": "已将全局快捷键更新为 {shortcut}。",
  "settings.quickSearch.hotkeySwitched": "已切换为 {shortcut}。",
  "settings.quickSearch.recordingPrompt": "请按下组合键（ESC 取消）…",
  "settings.quickSearch.cancelRecord": "取消录制",
  "settings.quickSearch.changeHotkey": "修改快捷键",
  "settings.quickSearch.presetsAria": "常用快捷键预设",
  "settings.quickSearch.presetsLabel": "常用组合：",
  "settings.quickSearch.hideOnBlurTitle": "点击窗口外自动隐藏",
  "settings.quickSearch.hideOnBlurDesc":
    "切换到其他应用时自动收起搜索框；关闭后仅按 ESC 或再次按快捷键关闭",
  "settings.quickSearch.hideOnBlurEnabledNotice": "已开启失焦自动隐藏。",
  "settings.quickSearch.hideOnBlurDisabledNotice": "已关闭失焦自动隐藏。",
  "settings.quickSearch.hintMacos":
    "快捷键仅保存在当前电脑的桌面壳配置中，不随信息库同步。如果默认组合与其他启动器冲突，请选择其他 Ctrl / Option / Cmd 组合键。",
  "settings.quickSearch.hintWindows":
    "快捷键仅保存在当前电脑的桌面壳配置中，不随信息库同步。如果默认组合与其他启动器冲突，请选择其他 Ctrl / Alt 组合键。",
  "settings.quickSearch.resetNotice": "已恢复默认快捷搜索设置。",

  "settings.storage.title": "数据存储",
  "settings.storage.subtitle":
    "修改定位配置，不迁移旧数据；运行中的核心在重启后才会使用新目录。",
  "settings.storage.restartRequired": "等待重启",
  "settings.storage.loading": "正在读取数据目录…",
  "settings.storage.currentDir": "当前活动目录",
  "settings.storage.defaultDir": "默认目录",
  "settings.storage.configuredDir": "配置目录",
  "settings.storage.sourceLabel": "配置来源",
  "settings.storage.source.explicit": "显式 CLI 参数",
  "settings.storage.source.environment": "环境变量覆盖",
  "settings.storage.source.settings": "已保存设置",
  "settings.storage.source.default": "默认目录",
  "settings.storage.lockedTitle": "当前目录由启动覆盖锁定",
  "settings.storage.lockedExplicit":
    "显式 --data-dir 参数优先于界面设置。请移除该参数并重启后再修改。",
  "settings.storage.lockedEnv":
    "INFOWORLD_DATA_DIR 环境变量优先于界面设置。请移除环境变量并重启后再修改。",
  "settings.storage.newDirLabel": "新数据目录",
  "settings.storage.hint":
    "保存只更新 bootstrap 定位并验证目标可创建，不覆盖目标数据库，也不删除旧目录。",
  "settings.storage.notLoaded": "数据目录尚未读取，请重新读取后重试。",
  "settings.storage.validationRequired": "请输入数据目录。",
  "settings.storage.savedMockNotice":
    "仅更新了此 Mock 实例的内存目录值；不会写入 bootstrap 或改变真实核心。",
  "settings.storage.savedNotice":
    "数据目录已保存，重启信息流后生效。旧数据不会自动迁移或删除。",
  "settings.storage.reload": "重新读取",
  "settings.storage.saveEmbedded": "保存目录",

  "settings.update.badge.readyVersion": "更新就绪 v{version}",
  "settings.update.badge.verifying": "正在校验更新",
  "settings.update.badge.downloadingVersion": "正在下载 v{version}",
  "settings.update.badge.readyDetail": "点击前往常规设置重启安装",
  "settings.update.badge.connecting": "连接 GitHub 发布资产…",
  "settings.update.badge.ariaLabel": "{label}，{detail}",
  "settings.update.badge.title": "{label}：{detail}",
  "settings.update.badge.readyShort": "就绪",
  "settings.update.badge.progressAria": "应用更新进度",
  "settings.update.installKind.nsis": "NSIS 安装版",
  "settings.update.installKind.msi": "MSI 安装版",
  "settings.update.installKind.portable": "便携版",
  "settings.update.installKind.macosApp": "macOS 应用版",
  "settings.update.installKind.dev": "开发调试模式",
  "settings.update.neverChecked": "尚未检查",
  "settings.update.status.checking": "检查中…",
  "settings.update.status.upToDate": "已是最新",
  "settings.update.status.availableVersion": "有新版本 v{version}",
  "settings.update.status.available": "有新版本",
  "settings.update.status.downloading": "下载中",
  "settings.update.status.verifying": "校验与解压中",
  "settings.update.status.readyToInstall": "准备重启更新",
  "settings.update.status.installing": "正在启动安装…",
  "settings.update.status.error": "更新异常",
  "settings.update.status.idle": "就绪",
  "settings.update.title": "版本与更新",
  "settings.update.currentVersion": "当前版本 v{version}",
  "settings.update.lastChecked": "上次检查：{time}",
  "settings.update.autoCheckTitle": "启动时自动检查更新",
  "settings.update.autoCheckDesc":
    "每日后台对比 GitHub 已签名更新清单，不主动打断工作流",
  "settings.update.channelTitle": "更新渠道",
  "settings.update.channelDescPrereleaseMacos":
    "预发布版包含较新特性（macOS 预发布提供应用内更新与 DMG 安装包）",
  "settings.update.channelDescPrereleaseWindows":
    "预发布版包含较新特性（Windows 预发布仅分发 NSIS 与便携包）",
  "settings.update.channelDescStable": "正式版仅接收经过完整验证的稳定发行版本",
  "settings.update.channelStable": "正式版",
  "settings.update.channelPrerelease": "预发布版",
  "settings.update.skippedVersion": "已忽略版本：v{version}",
  "settings.update.unskip": "取消忽略",
  "settings.update.releaseFound": "发现新版本 v{version}",
  "settings.update.prereleaseBadge": "预发布",
  "settings.update.skippedBadge": "已忽略",
  "settings.update.releaseMetaWithSize": "安装包 {size} · 发布于 {time}",
  "settings.update.releaseMeta": "发布于 {time}",
  "settings.update.downloadProgressAria": "更新包下载进度",
  "settings.update.verifyingDetail": "正在校验签名与 SHA-256 / 准备文件…",
  "settings.update.downloadedDetail": "已下载 {downloaded} / {total}",
  "settings.update.agentConfirmPrompt":
    "当前有 Agent 对话正在运行，重启安装将中断本次回复，是否继续？",
  "settings.update.agentConfirmRestart": "确认重启并更新",
  "settings.update.agentConfirmLater": "稍后更新",
  "settings.update.checkNow": "立即检查更新",
  "settings.update.download": "下载更新",
  "settings.update.retryDownload": "重试下载",
  "settings.update.cancelDownload": "取消下载",
  "settings.update.installingBtn": "正在退出并安装…",
  "settings.update.installAndRestart": "立即重启并更新",
  "settings.update.skipVersion": "忽略此版本",
  "settings.update.viewOnGithub": "在 GitHub 查看",
  "settings.update.mirrorSummary": "下载网络加速（可选 GitHub HTTPS 镜像前缀）",
  "settings.update.mirrorPlaceholder":
    "例如 https://mirror.example.com（留空则直连 GitHub）",
  "settings.update.mirrorAria": "GitHub 下载镜像前缀",
  "settings.update.mirrorApply": "应用",
  "settings.update.mirrorHint":
    "镜像仅加速传输链路，客户端始终强制验证内置 Ed25519 公钥签名与包体 SHA-256。",

  "settings.watch.title": "监控与节能",
  "settings.watch.subtitle":
    "基于操作系统底层文件系统事件（非定时轮询）自动感知外部文件与文件夹变动，并在电池或系统省电模式下自动降频、延后重型解析与启用 EcoQoS。",
  "settings.watch.energySaverSuffix": "（系统省电）",
  "settings.watch.loading": "正在读取外部监控配置…",
  "settings.watch.telemetry.engine": "监控引擎",
  "settings.watch.telemetry.running": "运行中",
  "settings.watch.telemetry.standby": "待机",
  "settings.watch.telemetry.handles": "OS 监听句柄",
  "settings.watch.telemetry.activeTargets": "活跃目标",
  "settings.watch.telemetry.deferredThrottled": "省电延后 / 节流",
  "settings.watch.telemetry.missingCloud": "失效 / 云端占位",
  "settings.watch.enableTitle": "启用外部文件与文件夹监控",
  "settings.watch.enableDesc":
    "关闭后将释放全部操作系统目录监听句柄，零后台唤醒",
  "settings.watch.scopeLabel": "默认监控范围",
  "settings.watch.scopeFolders":
    "已收入文件夹（自动增量指纹比对与复用采样摘要）",
  "settings.watch.scopeReferenceFiles":
    "原址引用文件（不复制字节，原文件改动后自动重解析）",
  "settings.watch.scopeManagedFiles":
    "受管复制文件的原路径（默认关闭以保持快照独立；也可在条目详情单独开启）",
  "settings.watch.scopeNetworkDrives":
    "允许监控网络共享盘 / UNC 路径（不推荐，可能增加网络 I/O）",
  "settings.watch.powerModeLabel": "电源与节能策略",
  "settings.watch.debounceLabel": "防抖静默时间（秒，1–300）",
  "settings.watch.batteryThresholdLabel": "低电量暂停阈值（%，5–80）",
  "settings.watch.autoPipelineLabel": "自动 AI 流水线门控",
  "settings.watch.deferHeavyLabel":
    "使用电池时延后大文件（≥ 20 MiB）、3D 模型、PDF 与音视频重解析，插电后自动补跑",
  "settings.watch.extraIgnoreLabel": "附加忽略规则（逗号分隔，支持 `*` 通配符）",
  "settings.watch.extraIgnorePlaceholder": "例如：*.bak, *.log, draft_*",
  "settings.watch.hint":
    "外部文件被删除或移动时，信息流绝不会删除已入库条目或受管副本，仅标记为「路径失效」。OneDrive 等云端占位文件不会触发自动下载。",
  "settings.watch.reconciling": "正在检查…",
  "settings.watch.reconcileNow": "立即检查全部变动",
  "settings.watch.refreshStatus": "刷新状态",

  "settings.webTools.title": "联网工具",
  "settings.webTools.subtitle":
    "配置 DeepSeek Web Tools（fetch）代理抓取网页正文；未启用或未配置密钥时自动使用内置抓取器。",
  "settings.webTools.loadError": "无法读取联网工具设置。",
  "settings.webTools.savedNotice": "已保存联网工具设置。",
  "settings.webTools.saveError": "保存联网工具设置失败。",
  "settings.webTools.clearedNotice":
    "已清除 DeepSeek API 密钥，后续抓取将回退到内置抓取器。",
  "settings.webTools.clearError": "清除密钥失败。",
  "settings.webTools.quickEnabledNotice":
    "已开启 DeepSeek 网页抓取，后续链接抓取与重试将优先通过 DeepSeek fetch。",
  "settings.webTools.quickEnableError": "开启 DeepSeek 网页抓取失败。",
  "settings.webTools.testError": "测试 DeepSeek 网页抓取失败。",
  "settings.webTools.resetNotice": "已恢复默认联网工具设置。",
  "settings.webTools.resetError": "恢复默认设置失败。",
  "settings.webTools.loading": "正在读取联网工具设置…",
  "settings.webTools.badge.enabled": "DeepSeek Fetch 已启用",
  "settings.webTools.badge.paused": "已暂停（当前用内置抓取）",
  "settings.webTools.badge.builtinOnly": "内置抓取模式（未配置密钥）",
  "settings.webTools.pausedBanner":
    "已保存 DeepSeek API 密钥，但「启用 DeepSeek 网页抓取」当前关闭；后台抓取仍使用内置抓取器（部分站点可能返回 403）。",
  "settings.webTools.quickEnable": "立即启用 DeepSeek 抓取",
  "settings.webTools.enableTitle": "启用 DeepSeek 网页抓取",
  "settings.webTools.enableDesc":
    "对允许云端处理的普通网页优先调用 DeepSeek fetch API，适合存在反爬拦截（如 403）的站点",
  "settings.webTools.apiKeyLabel": "DeepSeek API 密钥",
  "settings.webTools.apiKeyPlaceholderConfigured":
    "已配置密钥（留空保留原密钥，输入新值可替换）",
  "settings.webTools.apiKeyPlaceholderEmpty": "输入 DeepSeek API Key (sk-...)",
  "settings.webTools.clearKey": "清除密钥",
  "settings.webTools.apiKeyMetaConfigured":
    "密钥已通过{storage}加密存储在本地凭据库（secrets.json），不会明文回显。",
  "settings.webTools.apiKeyMetaEmpty":
    "未保存密钥；保存密钥并开启上方开关后才会使用 DeepSeek 抓取。",
  "settings.webTools.baseUrlLabel": "DeepSeek 接口地址",
  "settings.webTools.testUrlLabel": "连通性测试 URL（可选）",
  "settings.webTools.testUrlPlaceholder": "example.com 或 https://example.com",
  "settings.webTools.testing": "测试中…",
  "settings.webTools.testBtn": "测试抓取",
  "settings.webTools.untitled": "（无标题）",
  "settings.webTools.testResult":
    "测试成功 · 标题「{title}」 · 正文 {chars} 字 · 耗时 {ms} ms",
  "settings.webTools.testResultUnsaved":
    "（当前更改尚未保存，请点击下方「保存联网设置」后在后台抓取中生效）",
  "settings.webTools.hintPrefix":
    "私密或禁止云端的外链始终只保留在本地抓取，绝不发送到 DeepSeek 云端。接口规范见",
  "settings.webTools.hintSuffixMock":
    "（当前为浏览器预览模式，配置仅保存在内存。）",
  "settings.webTools.hintSuffix": "。",
  "settings.webTools.save": "保存联网设置",

  "settings.whisper.title": "whisper 模型 · 语音转写",
  "settings.whisper.badge": "按需获取",
  "settings.whisper.hint":
    "模型不随安装包分发。应用内下载只使用固定 whisper.cpp 官方目录并校验 SHA1；也可以导入本机 ggml 文件，或直接选用已有文件。",
  "settings.whisper.loading": "正在读取 whisper 模型状态…",
  "settings.whisper.statusAria": "whisper 模型状态",
  "settings.whisper.asrStatusLabel": "ASR 状态",
  "settings.whisper.available": "可用",
  "settings.whisper.unavailable": "不可用",
  "settings.whisper.configuredModelLabel": "已配置模型",
  "settings.whisper.configuredModelValue": "{name}（{size}，{origin}）",
  "settings.whisper.unconfigured": "未配置",
  "settings.whisper.detailLabel": "说明",
  "settings.whisper.origin.managed": "受管目录",
  "settings.whisper.origin.custom": "自定义路径",
  "settings.whisper.catalogLabel": "固定模型目录",
  "settings.whisper.catalogAria": "固定 whisper 模型",
  "settings.whisper.downloadSectionLabel": "下载与取消",
  "settings.whisper.downloadAria": "下载并启用模型",
  "settings.whisper.downloading": "下载中…",
  "settings.whisper.download": "下载并启用",
  "settings.whisper.cancelAria": "取消模型下载",
  "settings.whisper.cancel": "取消下载",
  "settings.whisper.downloaded": "已下载 {downloaded} / {total}",
  "settings.whisper.localPathLabel": "本机模型文件路径",
  "settings.whisper.localPathPlaceholder": "例如 D:\\\\models\\\\ggml-small.bin",
  "settings.whisper.usePathAria": "使用此模型文件",
  "settings.whisper.usePath": "使用此文件",
  "settings.whisper.importAria": "导入模型文件",
  "settings.whisper.import": "导入模型文件…",
  "settings.whisper.pickOrImportError": "无法打开文件选择器或导入模型。",
} as const satisfies Record<string, string>;

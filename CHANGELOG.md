# 更新日志

本文件遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 约定，版本遵循语义化版本（SemVer 2.0）。
发布流水线会在构建时自动提取对应版本章节写入 GitHub Release 说明与 `update-manifest.json`。

## [Unreleased]

## [0.1.18] - 2026-12-20

### 变更
- 默认数据根目录更正为 `~/.inflow`（取代 0.1.17 中误用的 `~/.infoflow`）；不自动从 `~/.infoworld` 或 `~/.infoflow` 迁移，请手动将数据目录改为新名称。

## [0.1.17] - 2026-12-20

### 变更
- 默认数据根目录由 `~/.infoworld` 调整为 `~/.infoflow`，数据库文件名、`INFOWORLD_*` 环境变量与目录解析优先级保持不变；不自动迁移旧数据，升级前请手动将旧目录改名。

## [0.1.16] - 2026-12-19

### 修复
- 修复 Windows 全局划词胶囊在源应用取消选区后仍残留并阻挡鼠标的问题：胶囊可见时响应非注入键盘活动并及时关闭，原生窗口隐藏前启用鼠标穿透、再次显示前恢复交互，同时清理暂存选区。

## [0.1.15] - 2026-12-19

### 新增
- 应用内图标与桌面浮窗新增透明背景并设为默认，保留透明 / 墨色 / 蓝色 / 绿色 / 红色 / 白色六种独立背景选择；透明选项仅移除磁贴底板，保留原蓝白双纸片与张开动效。

### 变更
- 浅色主题由冷灰白「晨雾」调整为低饱和暖灰白与灰绿墨色的「暖雾」，同步主窗口、快速搜索、采集提示与悬浮球状态表面；深色主题保持「石墨」。重制中英文 README 宣传海报并改用对应语言的界面截图。

### 修复
- 修复便携版冷启动时历史记录请求早于核心状态装配而短暂显示“桌面核心当前不可用”的问题，首次加载现在会针对瞬时不可用进行有界自动重试。
- 修复 Windows `run.bat` 仍只识别旧中文 HTML 标题、把正常 Vite 页面误判为外部服务并等待 60 秒超时的问题；页面指纹现兼容 `inflow` 与旧中文标题。
- 修复 macOS CI 在 `inflow-storage` 的 Windows 专用 UTF-16 辅助函数上触发 `dead_code`、被 `-D warnings` 终止的问题。

## [0.1.14] - 2026-12-18

### 新增
- macOS 直接运行入口：新增根目录 `run.sh`、`run.command` 与 `scripts/start-desktop-app.sh` 快速启动器，补齐 macOS 与 Windows 一致的直接运行、构建与自检体验。
- 多语言门禁与实机验收（Phase 6）：新增 `desktop/e2e/scenarios/09-i18n-locale-switch.mjs` 真实 WebView2 四窗口端到端验收场景（动态响应 `INFOWORLD_LANG` 并在不支持取值时启动前快速失败、严格校验 `main` / `floating` / `quick-search` / `capture-overlay` 四窗口挂载与同步）、`INFOWORLD_LOCALE_CONFIG` 隔离配置覆盖及 `desktop/e2e/run.mjs` `--scenario` 过滤。

### 变更
- 将 i18n 硬编码中文与 HTML 静态 `lang` 扫描（`scripts/check-i18n.mjs`）、浏览器扩展多语言同步校验（`sync-extension-locales.mjs --check` 与 `protocol.test.mjs`）以及 `desktop/src-tauri` 格式化/Clippy/测试接入 `.github/workflows/ci.yml` 与 `scripts/check.{ps1,sh}`，并同步更新中英文 README、设计文档与模块说明。

### 修复
- 清理英文词库 `settingsMore.ts` 中残留的中文 `.workflow` 文件名并补充英文词库无 CJK 回归单测。

## [0.1.13] - 2026-12-16

### 新增
- 全端多语言支持（Phase 1–5，首批 `zh-CN` / `en`，支持「跟随系统 / 简体中文 / English」，`system` 模式下 `zh-*` 归入 `zh-CN`，其余回退 `en`，零数据库 schema 迁移、零新增第三方运行时依赖）：
  - 共享底座与四窗口桌面 UI：新增 `inflow-domain::locale`、`LocaleManager`（`<app_config_dir>/locale.json` 经 `.tmp` + `.bak` 备份回滚替换写入）、`get_locale_settings` / `update_locale_settings`（契约 124 command）与 `locale:changed` 跨窗口同步，完成全部 4 窗口（主窗口、悬浮球、快捷搜索、采集浮窗）与设置/引导页迁移（2,462 对词条，11 个域模块）。
  - 核心文案、错误码、目录与 AI 生成语言：补全 100 个 `ErrorCode` 与 104 条 `ERROR_REASON_SPECS` 映射、9 分类 / 13 标签展示映射、`ItemSource.label_kind`、流水线/模型目录本地化、英文态 `bge-m3` 推荐与 ASR `auto` 提示，并将「AI 生成语言」（`follow_content` / `follow_ui` / `zh-CN` / `en`）接入 Agent、RAG 回答、文件夹分析、叙事与语义分类提示词及降级文案。
  - 原生壳、更新器与 `inflow` CLI：支持托盘 4 项与 tooltip、macOS 菜单栏、4 窗口原生标题、Win32/macOS 文件选择器、Windows 右键菜单与 macOS Finder `.workflow`、浏览器宿主清单描述及结构化外部采集通知（英文划词胶囊宽 320）实时同步；`inflow-updater` 新增 `errorCode` / `notesByLocale` 与 `--changelog-en`；`inflow` CLI 新增全局 `--lang`、`INFOWORLD_LANG` 优先级解析与双语帮助/人类可读输出（`--json` 信封与 MCP 协议保持不变）。
  - 浏览器扩展与双平台安装包：零构建 MV3 扩展 `extensions/browser-clipper` 新增 `_locales/{en,zh_CN,zh_TW,zh_HK}`（93 键，含同步脚本）与 `lib/i18n.js`，`inflow native-host` 新增向后兼容 `messageKey` / `messageParams`；Windows NSIS 启用 `["English", "SimpChinese"]`（自动匹配、不弹语言选择窗），WiX MSI 保持单语 `en-US`，便携版 `README.txt` 改为英中双语并修正 Whisper 路径指引；macOS 新增 `Info.plist` 本地化声明与 `resources/{en,zh-Hans}.lproj/{InfoPlist,ServicesMenu}.strings`。

### 变更
- 更新根目录中英文 `README.md` / `README.en.md` 与双平台宣传海报。

### 修复
- 修复 Windows 应用内更新引导脚本 `inflow-updater::launcher` 两处问题：移除与 Windows PowerShell 5.1 不兼容的 `DETACHED_PROCESS`（仅保留 `CREATE_NO_WINDOW` 与 `Stdio::null()`），并将 `Write-UpdateLog` 由 `Add-Content` 改为 `FileStream` 共享追加（`FileShare.ReadWrite | Delete`）+ 20×25ms 重试，避免与并发读取或扫描句柄冲突导致日志丢行。
- 修复英文 Mock 界面 `MockDesktopBridge.info.description` 仍显示中文的问题。

## [0.1.12] - 2026-12-16

### 修复
- 修复 `release.yml` macOS 打包校验步骤在 `/bin/bash`（Bash 3.2）下因 `$()` 内嵌 `case` 导致的语法错误，并补齐 `capture_ingress` 与 `browser_bridge` 中两处单元测试的跨平台路径断言；本版本包含 `0.1.11` 与 `0.1.10` 的全部构建与快速采集修复（详见下方条目）。

## [0.1.11] - 2026-12-16

### 修复
- macOS 构建与 CI 稳定性修复：补充 `objc2-app-kit` `libc` 特性并修正 `ServicesIvars` 可见性、清理 macOS 跨平台未使用告警，同时兼容 Windows CI 内置管理员账号 `;LA)` SDDL ACL 断言；本版本包含 `0.1.10` 全部快速采集审查修复（详见下方 `0.1.10` 条目）。

## [0.1.10] - 2026-12-16

### 修复
- 图片采集与存储去重：`find_active_managed_image_by_sha256` 新增 `security_level` 条件阻断 `normal`/`private` 跨安全级别去重；内存图片改按 `SourceKind::File` 分类保留 `"图片"` 类别，先算 SHA-256 并在写事务内复查去重、保留合法 Unicode 文件名，共用 `captured_image_decode_limits()` 分辨率/像素限制；`webpage.rs` 每跳绑定 `resolve_to_addrs` 解析 IP 防止 DNS 重绑定。
- 回环 IPC 与 `native-host` 协调：`ingress` 将并发上限升至 128、加入 2s 读头超时与 `shutdown` 句柄等待、拆分 `IngressSendOutcome`、原子创建端点文件及加固 Unix `StartupLock`；`inflow native-host` 改为 `Ping` 先行探活、图像 URL 超时升至 65s、离线打开前持 `StartupLock` 二次 `Ping`，并在 `Ping` 确认在线或遇传输错误后禁止静默双写。
- 非激活采集浮窗与系统集成：Windows / macOS 统一多屏工作区解析，锁同步几何状态、`set_capture_overlay_hover` 携带 `seq` 防过期、前端槽位绑定 `key` 与 `onMouseDown` `preventDefault()`；macOS 采用保留 `TaoWindow` 的 Option A 方案（`focusable: false` + `acceptFirstMouse: true` + `active_source_pid` 焦点归还）。Windows 新增 `%V\.` 目录背景占位、20s 启动锁并发退避转发、关闭静默排空与 WiX `uninstall-cleanup.wxs` 清理 8 处用户集成子键（`Run\InfoWorld` 补充由 `hooks.nsh` 清理）；`browser_bridge` 补齐 Chromium macOS 清单路径与 `.app` 扩展副本复制。
- 全局划词、macOS Services 与浏览器剪藏扩展：扩展 29 项终端黑名单、补强 Windows DPI / UIA PID / strict `Edit` UTF-16 代理对 / 剪贴板序列号及非合成格式防护，macOS 端补强 `autoreleasepool`、客户区/光标 TIFF 校验、多条目 `NSPasteboardItem` 恢复及浮窗矩形防穿透，`macos_services` 改 Finder 快速操作为 `nohup ... &` 并支持 `filePathURL()` / `NSFilenamesPboardType`；浏览器扩展增加 DNR 临时 `Referer`、流式有界抓取、`createPortClient` 超时、SVG `viewBox` 尺寸归一化、Firefox CSP、全入口 `isHttpUrl` 校验与 Offscreen 30s 空闲清理。

### 变更
- 更新与发行包打包：`inflow-updater` 便携更新替换/回滚纳入 `browser-clipper` 目录，`scripts/package-portable.ps1` 改用 `Compress-Archive -LiteralPath`，`scripts/prepare-tauri-bundle.mjs` 支持 `--target` 传参，发布流水线分别输出 `inflow-browser-clipper-<version>-chromium.zip` 与 `-firefox.zip`。

## [0.1.9] - 2026-12-16

### 新增
- 共享快速采集底座与本地入库通道：新增 20 MiB 图片采集配额与 SHA-256 去重查询、光栅图校验与 TIFF 转 PNG、带 HMAC 校验的 `IFW1` 回环 IPC 协议与启动锁，以及 `capture-overlay` 浮窗、批量聚合与设置页「采集与集成」分区。
- 全局划词浮窗采集（默认开启）：Windows 端支持全局鼠标/前台监听、UIA/`EM_GETSEL` 与非终端 `IDC_IBEAM` 受保护剪贴板回退（抑制 `Win+V` 历史）、UIPI 校验、无抢焦点浮窗与托盘/热键入口；macOS 端支持辅助功能权限检查与引导、`NSEvent`/`AXUIElement` 与 `NSPasteboard` 瞬态标记恢复。
- 零构建 MV3 浏览器剪藏扩展（Chromium / Firefox）与隐藏命令 `inflow native-host`：支持右键图片、选中文本与网页采集，在线直连桌面端 IPC，离线经 `IwCore` 直接入库（不启动后台 worker），并提供 Native Messaging 清单自动管理与发布归档。
- 系统右键上下文菜单（默认开启）：Windows 端注册当前用户文件、目录与目录空白处菜单并附带 NSIS 卸载清理；macOS 端接入 `Info.plist` `NSServices` 服务与可选 Finder `.workflow` 快速操作（含 `/Volumes/` 与 `/AppTranslocation/` 防护）。

### 修复
- 修复 `reanalyze_item` 对 `ItemType::Image` + `SourceKind::Url` 条目的处理问题，以及详情页 `primaryType === "webpage"` 的内容展示。

## [0.1.8] - 2026-12-16

### 新增
- 完成 macOS（Apple Silicon）跨平台适配：支持 Keychain 密钥存储、FSEvents 路径监控、Apple Vision OCR、PDFium 与 Metal `whisper-cli` 打包、托盘模板图标、全局热键、开机自启、原生菜单与 WKWebView PDF 预览回退。
- 新增 macOS arm64 应用内自动更新支持（`.app.tar.gz` 校验、原子替换与回滚脚本），并扩展多平台发布流水线以同步构建 Windows x64 与 macOS arm64 产物及统一签名更新清单。

### 变更
- 简约桌面端 UI（浅色「晨雾」与深色「石墨」双主题）：移除舞台背景网格、柔光光斑、毛玻璃、渐变描边环与行内卡片投影，精简多余框线并扩大留白，统一快捷搜索与工具栏的扁平层次。
- 缩小密码、文档等格式图标与引导图标的彩色区域并降低饱和度，改为中性平底块配细线低饱和彩色描边；「本地加密」标签与密码模式滑块改用柔底高对比配色。

### 修复
- 引入全进程 PDFium 串行锁以修复多核并发解析竞态；保留 macOS 文件监控路径大小写（适配 APFS 大小写敏感卷），并过滤 macOS 噪点目录与不透明包目录。
- 修复多平台发布工作流 `release.yml` 中 Markdown heredoc 缩进问题，规范导出夹具 CRLF 校验，并完善 Windows CI 的 OCR 语言包与 `ffmpeg` 测试适配。

## [0.1.7] - 2026-12-15

### 新增
- 主应用与全局快速搜索浮窗添加信息（文本、网页、密码、文件/文件夹）后弹出结果 Tips 提醒，支持自动消失、手动关闭与一键查看条目。

### 修复
- 修复统一搜索输入台录入密码描述时按退格键删空内容会退出密码录入态并清空已填密码的问题。

## [0.1.6] - 2026-12-14

### 新增
- 基于 GitHub Release 的应用内自动更新系统（Ed25519 离线签名 + SHA-256 校验，支持 NSIS / MSI / 便携版自动替换及正式/预发布双渠道切换）。

## [0.1.5] - 2026-12-14

### 修复
- 修复 GitHub Actions 发布流水线 `release.yml` 在 job 级 `env` 中引用 `runner.temp` 导致工作流校验直接失败的问题，并触发 `v0.1.5` 正式打包发布。

## [0.1.4] - 2026-12-14

### 新增
- 首次打开使用说明新增模型提供商 API 配置与本地运行依赖（向量模型 / Whisper）下载引导步骤。

### 修复
- 修复 GitHub Actions 打包缺少 `DirectML.dll` 的问题：增加 `ORT_CACHE_DIR` 缓存并在 Cargo 缓存命中时自动清理失效 `ort-sys` 产物。

## [0.1.3] - 2026-12-14

### 新增
- 主界面与全局快捷浮窗统一输入台：支持自动识别 / 搜索 / 收入 / 密码模式切换与类密码候选优先确认弹窗。

## [0.1.2] - 2026-12-12

### 变更
- 项目更名为「信息流 / inflow」，发布首个 Windows x64（NSIS / MSI / 便携包）完整版本。

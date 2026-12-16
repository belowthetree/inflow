# 更新日志

本文件遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 约定，版本遵循语义化版本（SemVer 2.0）。
发布流水线会在构建时自动提取对应版本章节写入 GitHub Release 说明与 `update-manifest.json`。

## [Unreleased]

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

# 信息流文档

文档分两层：**模块文档**记录当前真实状态，**契约与规范文档**固定跨层接口与视觉标准。开工先读模块文档与对应开发指引技能。历史审查记录、Python 归档文档、已废弃契约与迭代计划已于 2026-12-03 删除，临时/迭代设计方案文档已于 2026-12-09 清理；当前状态以模块文档、代码与测试为准。

> **当前状态（2026-12-09；2026-12-16 落地全局快速采集 Phase 1–5）**：核心已全量 Rust 化，桌面为 Tauri 2 + React + 进程内 `IwCore`，没有 Python sidecar、命名管道或 `runtime/core.json`。存储升至 **schema v10**（v9 新增 `item_snapshots`，v10 新增 `watch_targets`），已落地**外部文件/文件夹实时监控与节能引擎**（`notify 8` 句柄合并、L1–L4 五级漏斗、动态 `powrprof.dll` 原生电源事件回调、Win32 EcoQoS、OneDrive 占位符防误水合、`WorkerWakeup` 事件唤醒消除 500ms 空闲轮询与设置第 9 分区「监控与节能」）及全纯 Safe Rust 3D 模型解析与视觉快照（`builtin.model_3d/1`）；桌面契约 **90 command**（82 数据 + 8 纯窗口）与 **145 个 ts-rs 生成文件**。2026-12-08 补充**搜索结果键盘导航**：输入框按 Tab 焦点进入本地搜索结果，结果区内 ↑/↓ 循环切换游标、Home/End 跳首末条、Enter 打开（主窗口与快速搜索浮窗共用实现）。本次验证：`inflow-domain` **146 passed**、`inflow-storage` **225 passed**、`inflow-jobs` **72 passed**、`inflow-parsing` 纯 Rust **237 passed**、`inflow-core` 监控/导出/契约回归 **27 passed / 1 ignored**（含真实文件系统 live 监控 `tests/watch.rs` 6/6）、桌面 Rust **44 passed**（lib 36 + `no_legacy_core` 8）、前端 **444 passed**（40 文件）+ typecheck + build 通过。2026-12-09 补充**搜索卡片居中详情模态窗与文件夹向下展开**：普通卡片主按钮/详情按钮打开同一模态窗，文件夹点击或 Enter 展开当前查询匹配的子文件/子目录，目录查询覆盖已抽样摘录；本轮 `inflow-storage` **226 passed**、核心 folders **2 passed / 1 ignored**、前端 **459 passed**（41 文件）+ typecheck + build 通过。本轮新增模型提供商五档思考强度（OpenAI `reasoning_effort` / Ollama `think`）、叙事与文件夹分析唯一 `submit_narratives` / `submit_folder_analysis` 工具及任务详情正式中文 `stageName`：`inflow-rag` **253 passed**、`inflow-pipeline` **171 passed**、core RAG **19 passed**、pipeline 内联 **13 passed**、前端 **464 passed**（41 文件）+ typecheck + build 通过。失败断言和实机发现的 MCP async 阻塞问题已修复，workspace **127 suites / 2099 passed / 0 failed / 5 ignored**、core **322 passed / 0 failed / 5 ignored**、CLI/MCP **69 passed**、桌面 Rust **45 passed**；真实 OpenCode Go/DeepSeek 隔离 `high` 档位 CLI/MCP 叙事/文件夹工具、五工序和 LLM 问答通过（零重试）；`max` 普通/多条目叙事工具及文件夹五工序也成功，但 MCP 笔记持续 provider error，未记为全量通过，源库 `max` 配置未改，`max` 工具参数与网关稳定性风险保留。普通新收入条目默认 `cloud_allowed`，`security_level=private` 默认并强制保持 `local_only`。M8 发布缺口（whisper-cli/模型、签名、干净 Win11）仍未关闭；真实 Windows WebView2 中 `inflow-asset://localhost/snapshot/...`、透明浮窗、全局热键及电池/省电/休眠唤醒硬件切换待实机验收。2026-12-12 项目更名为「信息流 / inflow」：crate 前缀 `iw-*` → `inflow-*`（11 个 crate 的包名、lib 名与目录名）、二进制 `inflow`、npm 包 `inflow-desktop`、bundle identifier `com.inflow.desktop`、自定义协议 `inflow-asset://`、MCP server 名 `inflow`；数据目录 `.infoworld`、数据库 `infoworld.db`、`INFOWORLD_*` 环境变量、`InfoWorld-toolchain` 与开机自启注册表值保留以兼容既有数据。本轮门禁：workspace **127 suites / 2121 passed / 0 failed / 5 ignored**、桌面 Rust **60 passed**、前端 **43 文件 / 497 passed** + `typecheck`。2026-12-13 加固数据库 schema v13、任务 attempt 守卫与 WorkerPool 心跳续租、流水线 `withheld_item_ids` 叙事保护、`semantic_index` 提交守卫、`relation_build` 事务内向量新鲜度校验、阶段指纹检查点续跑及 `folder_synthesis` 严格闭合 Schema 校验（`inflow-storage` **232 passed**、`inflow-jobs` **78 passed**、`inflow-rag` **256 passed**、`inflow-pipeline` **193 passed**）。2026-12-14 将数据库升至 **schema v14** 并修正 v12/v13→v14 迁移对混合修订/部分嵌入 `item_vectors` 的严格校验与重派生，同时修复存在关系边时 `narrative_update` 检查点因关系 UUID/`removed_count` 导致的跨 attempt 失效（`inflow-storage` **234 passed**、`inflow-pipeline` **195 passed**）。2026-12-16 按 [`quick-capture-design.md`](quick-capture-design.md) 完成全局快速采集 **Phase 1–5**（三项默认开启并带 `Dev` / 环境变量 / 权限守卫，契约升至 **122 command = 92 数据 + 30 纯窗口/桌面壳**，`generated` **147 文件**保持不变）：`inflow-core` 新增 `capture_image_bytes`/`capture_image_url`/`transcode_tiff_to_png` 与 `IFW1` 本地鉴权入口（`StartupLock` 含 Windows 锁文件与 Unix `flock`）；`inflow` CLI 新增隐藏子命令 `native-host` 配合 `extensions/browser-clipper/` MV3 浏览器扩展；桌面壳落地单实例转发与批聚、`capture-overlay`（Toast 与 `264×48` 划词胶囊）、Windows 资源管理器右键与 NSIS 卸载清理、`browser_bridge` 与 `selection/` 全局划词及 macOS 14+ `NSServices`/Finder `.workflow`/浏览器清单/`AXIsProcessTrusted` + `NSEvent` + `AXUIElement` 适配与「采集与集成」设置页签；macOS 14+ 编译与真机、Windows 实机 GUI 交互及依赖签名的 Phase 6 待验收。2026-12-18 完成全端多语言支持（i18n）**Phase 1–6**（契约 **124 command = 94 数据 + 30 纯窗口/桌面壳**，`generated` **161 跟踪文件**，`SCHEMA_VERSION = 14` 不变）：将 `desktop/src-tauri` fmt/clippy/test 与 `check-i18n.mjs`（含 4 份 HTML 守卫）/ `sync-extension-locales.mjs --check` / `protocol.test.mjs` 纳入 `scripts/check.*` 与 `.github/workflows/ci.yml`，修复英文词典残留中文并新增 `en` 无 CJK 单测，为 `LocaleManager` 补充 `INFOWORLD_LOCALE_CONFIG` 隔离并完成 Windows 真实 WebView2 四窗口切换 E2E 冒烟与 `inflow.exe` CLI 双语验收；本轮门禁：`cmd /c scripts\check.cmd`（workspace **132 suites / 2249 passed / 0 failed / 5 ignored** + `desktop/src-tauri` **4 suites / 117 passed / 0 failed** + `check-i18n` **139 文件 / 0 违规** + 扩展测试 **11 passed**）、`inflow-core --lib export --locked`（**2 passed**）、前端（`typecheck` + `check:i18n` + Vitest **65 文件 / 672 passed** + `build`）、WebView2 E2E 场景 `09-i18n-locale-switch`（**6/6 步骤通过**，0 `consoleErrors`）；macOS 实机、NSIS/浏览器扩展人工实机与 GitHub Actions 云端执行标注「未验证」（详见 [`i18n-design.md`](i18n-design.md) §10.3）。

## 模块文档（当前实现，随代码维护）

代码按 crate/端划分，每个模块一份文档。改动哪个模块，就更新哪份文档；跨模块改动更新多份。

| 模块 | 文档 | 覆盖代码 |
| --- | --- | --- |
| Rust 工作区与门禁 | [`modules/rust-workspace.md`](modules/rust-workspace.md) | `Cargo.toml`、`rust-toolchain.toml`、`scripts/check.*`、`crates/inflow-domain/`、`crates/inflow-testkit/` |
| 存储与领域 | [`modules/rust-storage.md`](modules/rust-storage.md) | `crates/inflow-storage/`、`crates/inflow-domain/src/{models,retrieval}.rs` |
| 用例核心 | [`modules/rust-core.md`](modules/rust-core.md) | `crates/inflow-core/`、`desktop/src/bridge/generated/` |
| 后台任务 | [`modules/rust-jobs.md`](modules/rust-jobs.md) | `crates/inflow-jobs/` |
| 任务流水线、关联与叙事 | [`modules/rust-pipeline.md`](modules/rust-pipeline.md) | `crates/inflow-pipeline/` |
| 解析与分类 | [`modules/rust-parsing.md`](modules/rust-parsing.md) | `crates/inflow-parsing/` |
| RAG 与模型接入 | [`modules/rust-rag.md`](modules/rust-rag.md) | `crates/inflow-rag/` |
| Agent 编排 | [`modules/rust-agent.md`](modules/rust-agent.md) | `crates/inflow-agent/` |
| 持久记忆 | [`modules/rust-memory.md`](modules/rust-memory.md) | `crates/inflow-memory/` |
| CLI 与 MCP | [`modules/rust-cli.md`](modules/rust-cli.md) | `crates/inflow-cli/`（`inflow` 二进制） |
| 桌面界面 | [`modules/desktop-ui.md`](modules/desktop-ui.md) | `desktop/src/` |
| 桌面桥接（Rust） | [`modules/desktop-tauri.md`](modules/desktop-tauri.md) | `desktop/src-tauri/src/` |

每份模块文档固定七节：职责与边界、关键文件、当前实现、不变量与安全约束、已知限制、测试、变更记录。只写当前真实状态，不写历史过程；历史过程压缩成「变更记录」里的条目。

## 开发指引技能

按改动性质选用 `.agents/skills/` 下的对应指引：

| 指引 | 技能文件 | 适用场景 |
| --- | --- | --- |
| 界面开发 | [`.agents/skills/ui-dev/SKILL.md`](../.agents/skills/ui-dev/SKILL.md) | `desktop/src/` React 组件、CSS 变量与主题样式、键盘导航、三窗口交互与前端测试 |
| 功能开发 | [`.agents/skills/feature-dev/SKILL.md`](../.agents/skills/feature-dev/SKILL.md) | Rust 核心与跨层功能实现、缺陷修复、数据库迁移、流水线配置、Tauri 命令与 CLI/MCP |
| 架构开发 | [`.agents/skills/arch-dev/SKILL.md`](../.agents/skills/arch-dev/SKILL.md) | 跨 crate 边界重构、新增子系统/crate、并发与事务模型、安全隐私边界与构建架构 |

## 契约与规范

| 文档 | 内容 |
| --- | --- |
| [`desktop-contract.md`](desktop-contract.md) | **当前桌面契约**：Tauri 144 个 command（114 数据 + 30 纯窗口/桌面壳）、`inflow-asset://` 受控资产与 3D 快照协议、生成类型（212 文件）、`IwError` 映射、启动/退出与安全边界 |
| [`updater-design.md`](updater-design.md) | **已实施（2026-12-14）**：基于 GitHub 的应用内自动更新设计（`crates/inflow-updater` 引擎、Ed25519 离线签名 + SHA-256、正式/预发布双渠道、NSIS/MSI/便携包支持与 `CHANGELOG.md` 提取） |
| [`macos-adaptation-plan.md`](macos-adaptation-plan.md) | **设计归档（2026-12-15，待实施）**：macOS Apple Silicon（`aarch64-apple-darwin`）全栈适配方案（存储 ACL / Keychain 信封加密、FSEvents 与 IOKit 节能、Apple Vision OCR / Metal whisper-cli / PDFium、Tauri 原生壳与前端交互、自研更新器与无证书 ad-hoc 分发流水线） |
| [`ui-design-spec.md`](ui-design-spec.md) | **已实施（2026-12-06；2026-12-19 暖雾调色）**：桌面界面「暖雾」（浅色）/「石墨」（深色）设计规范——配色变量、字体、圆角、阴影、动效、主页组件规范与验收清单 |
| [`quick-capture-design.md`](quick-capture-design.md) | **已实施 Phase 1–5（2026-12-16；Phase 6 待后续）**：全局快速采集设计——划词弹出添加、浏览器右键图片（及选中文字/网页）添加与系统右键上下文添加（共享 `capture_image_bytes` / `IFW1` 本地鉴权入口 / `capture-overlay` 非激活浮窗，默认开启，覆盖 Windows 10/11 与 macOS 14+） |
| [`i18n-design.md`](i18n-design.md) | **已实施 Phase 1–6（2026-12-18）**：全端多语言支持（i18n）设计方案与双平台验收矩阵——首批 `zh-CN` / `en` 与「跟随系统（`zh-*` → `zh-CN`，其余回退 `en`）」，覆盖桌面四窗口 UI、核心展示文案与错误码、Tauri 原生壳、AI/LLM 输出语言与模型引导、MV3 浏览器扩展（`_locales` 4 目录 + `native_host` `messageKey`）、NSIS/WiX 安装包与 macOS `Info.plist`/`.lproj`、`inflow` CLI 及 CI/E2E 门禁收口（零 schema 迁移、零新增第三方运行时依赖） |
| [`subscription-design.md`](subscription-design.md) | **已实施 Phase 1–4（2026-12-19；OAuth2 与 JMAP 继续延后）**：统一外部订阅自动收入体系（Phase 1 底座 + RSS/Atom/JSON Feed/OPML 零新增依赖闭环 → Phase 2 纯 Rust IMAP4rev1 + 应用密码只读邮件订阅 → Phase 3 AI 定期订阅简报与引用溯源 → Phase 4 无 RSS 网页 CSS 选择器变更监控 `WebPage` 与严格只读本机 `LocalMaildir`/`.eml` 目录订阅）；SQLite `SCHEMA_VERSION = 17` 增量去重台账、订阅凭证隔离存 `SecretFile`、默认 `Normal + CloudAllowed` 且遵守 `private ⇒ local_only`、复用 `PowerMonitor` 电源节流与 SSRF 防护 |
| [`sync-design.md`](sync-design.md) | **设计定稿（2026-12-21，待实施）**：个人多机端到端加密同步与自建中枢方案（`inflow-sync` 协议/HLC/E2EE + 独立部署 `server/inflow-sync-server` 存储与 SSE 实时中转）；SQLite 计划升至 `SCHEMA_VERSION = 18`、基于 `ring` 的 `IFO1`/`IFB1`/`IFS1` 零知识加密与盲化对象去重、高敏数据（`private`/密码箱描述与密文/`secrets.json`）默认不同步、大文件按需懒下载与异机引用文件只读浏览 |

代码变化后以模块文档为准；跨端契约变化（桌面 command、DTO、schema 迁移、设置版本）必须同步 [`desktop-contract.md`](desktop-contract.md)。

## 文档更新规则

每次工作结束（代码改动完成、测试跑完）必须更新文档，未更新视为任务未完成：

1. 更新受影响模块的 `modules/<模块>.md`：当前实现、不变量与安全约束、已知限制、测试四节按实际改动修改。
2. 在该模块「变更记录」追加一条，**最新在最上**，格式：
   `- YYYY-MM-DD：<做了什么>；涉及 `<文件/目录>`；验证：`<命令>` → <通过/失败/未验证>`
3. 跨层契约变化同步 `desktop-contract.md`；能力变化同步根目录 `README.md`。
4. 新增模块：按七节结构新建 `modules/<slug>.md`，更新本文件模块索引，并同步 [`.agents/skills/feature-dev/SKILL.md`](../.agents/skills/feature-dev/SKILL.md) 与 [`.dsh/skills/dev/SKILL.md`](../.dsh/skills/dev/SKILL.md) 的模块文档索引。
5. 模块文档与代码冲突时以代码和测试为准，当场修正文档；不确定的内容标注「未验证」，不要猜测。

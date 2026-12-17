# 信息流 · inflow 多语言支持（i18n）设计方案

> 状态：Phase 1–6 已实施（2026-12-18，Windows 全量自动化门禁全绿 + Windows 实机 WebView2 四窗口热切换 E2E / `inflow` CLI 双语 / `browser-clipper` 扩展 `_locales` 暂存验收通过；macOS 实机与部分平台 GUI 交互项见 §10.3 如实标注「未验证」；含 Phase 1–5 共享底座、四窗口 UI、核心文案/错误码/目录/AI 生成语言、原生壳与更新器、`inflow` CLI、零构建 MV3 浏览器扩展 `_locales/{en,zh_CN,zh_TW,zh_HK}` + `lib/i18n.js` + `scripts/sync-extension-locales.mjs`、`native_host.rs` `messageKey`/`messageParams`、Windows NSIS `["English", "SimpChinese"]` / WiX `"en-US"` / 便携版双语 `README.txt`、macOS `Info.plist` + `resources/{en,zh-Hans}.lproj` + `build.rs` 与 Phase 6 `check-i18n` 4 HTML 扫描、`en` 词典无中文断言、`ci.yml`/`check.*`/`run.*` 门禁收口及 `INFOWORLD_LOCALE_CONFIG` 隔离 E2E 冒烟）
> 覆盖范围：桌面四窗口 UI、核心展示文案与错误码、Tauri 原生壳、AI/LLM 输出语言与默认模型引导、浏览器扩展（`browser-clipper`）、双平台安装包与 macOS `Info.plist`、`inflow` CLI 终端输出
> 首批语种：简体中文（`zh-CN`）+ 英文（`en`），提供「跟随系统（`system`，默认）/ 简体中文 / English」；`system` 模式下 `zh-*` 归入 `zh-CN`，其余回退 `en`
> 约束前提：零数据库 schema 迁移（保持 `SCHEMA_VERSION = 14`）、零新增第三方 Rust/npm 运行时依赖、遵守 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 与 [`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts) 门禁

---

## 1. 目标、已确认决策与现状基线

### 1.1 已确认产品决策

本方案为信息流（inflow）建立覆盖桌面前端、原生壳、进程内核心、AI 生成、浏览器扩展、安装包与 CLI 的统一多语言架构，所有决策已与项目约定对齐：

1. **首批语种与切换选项**：首批支持 **`zh-CN`（简体中文）** 与 **`en`（English）**，界面语言偏好支持三态：`system`（默认，跟随系统）、`zh-CN`、`en`。语言选择器内使用各语言**原生自称（endonym）**（`简体中文`、`English`），避免用户误切到不熟悉的语言后无法切回。
2. **「跟随系统」回退规则**：按系统/浏览器**首选语言列表顺序**做 BCP-47 协商，命中首个受支持语种：
   - 任意中文标签（主语种为 `zh`，不区分大小写，兼容 `zh`、`zh-CN`、`zh_CN`、`zh-Hans`、`zh-TW`、`zh-HK`、`zh-SG`）→ `zh-CN`；
   - 英文标签（`en` / `en-*`）→ `en`；
   - 列表为空、无法识别或均为未支持语种（如 `ja-JP`、`fr-FR`、`de-DE`）→ **`en`**。
   - *说明*：若用户将系统首选语言设为 `["en-US", "zh-Hans-CN"]`（英文排第一），优先命中 `en`；设为 `["ja-JP", "zh-TW"]` 时首个受支持语种为 `zh-CN`。后续新增 `zh-TW`、`ja`、`ko` 等语种时只需扩展枚举、匹配优先级（精确/script 优先于主语种）与词典，无需改动存储或契约结构。
3. **全端覆盖**：覆盖全部六个面——桌面四窗口 UI 与核心展示文案、Tauri 原生壳、MV3 浏览器扩展、AI/LLM 输出语言与默认模型引导、安装包与 macOS `Info.plist` 本地化、`inflow` CLI 终端输出。
4. **文档先行、分阶段落地**：先定稿本设计方案并在 [`docs/README.md`](./README.md) 登记索引，随后按第 10 节的 Phase 1–6 渐进实施并同步模块文档。

### 1.2 仓库现状与关键约束基线

以下为 2026-12-16 对仓库源码的实测基线（排除 `docs/`、`fixtures/`、注释、`generated/` 与测试文件）：

| 编号 | 现状事实 / 缺口 | 位置 | 对本方案的约束与改造要求 |
| --- | --- | --- | --- |
| 1 | 前端生产依赖极简，存在大量硬编码中文与 `zh-CN` 格式化调用 | [`desktop/package.json`](../desktop/package.json)、`desktop/src/` | 生产依赖仅 `@tauri-apps/api`、`react`（19.3）、`react-dom`（19.3），搭配 TypeScript 7 + Vite 8。共有 **116 个**非测试 TS/TSX 文件含中文代码行（约 **2,369 行**），**4 个** HTML 入口均硬编码 `<html lang="zh-CN">` 与中文 `<title>`；**11 个**文件含 **21 处**硬编码 `"zh-CN"`（`localeCompare` 17、`toLocaleLowerCase` 17、`toLocaleString` 9、`Intl.DateTimeFormat` 2）。适合零第三方依赖的轻量类型安全 `i18n` 模块。 |
| 2 | 桌面四窗口独立挂载，但已全部开放事件监听权限 | [`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json#L13-L82)、[`desktop/vite.config.ts`](../desktop/vite.config.ts#L5-L35)、[`capabilities/*.json`](../desktop/src-tauri/capabilities/main.json) | 四个窗口（`main`、`floating`、`quick-search`、`capture-overlay`）均在 `tauri.conf.json` 静态声明且初始 `visible: false`，并均已授予 `core:event:allow-listen` / `allow-unlisten`，可直接接收 `locale:changed` 广播并结合 `localStorage` + `BroadcastChannel` 同步。 |
| 3 | 既有前端单测与 E2E 依赖中文基线与 `localStorage` 键数不变 | [`desktop/src/test/setup.ts`](../desktop/src/test/setup.ts)、[`07-secret-vault.mjs`](../desktop/e2e/scenarios/07-secret-vault.mjs#L178-L505)、[`08-memory-settings.mjs`](../desktop/e2e/scenarios/08-memory-settings.mjs#L12-L13) | Vitest/jsdom 默认 `navigator.language` 为 `en-US`，而仓库内 **64 个**前端测试文件含中文断言；`setup.ts` 必须固定默认测试语言为 `zh-CN`。E2E 场景 07/08 断言运行期间 `localStorage.length` 不变，因此读取语言偏好必须**只读不写**（与 [`iconSettings.ts`](../desktop/src/lib/iconSettings.ts#L10-L12) 一致）。 |
| 4 | 契约冻结、静态守卫与独立 `Cargo.lock` | [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs#L19-L427)、[`commandContract.test.ts`](../desktop/src/bridge/commandContract.test.ts)、[`desktop/src-tauri/Cargo.lock`](../desktop/src-tauri/Cargo.lock) | 当前冻结 **122 个 command**（92 数据 + 30 纯窗口/桌面壳，14 个模块）；每条数据 command 必须恰好含 **1 次** `State<'_, Arc<IwCore>>` 与 **1 次** `run_core_blocking(`，纯窗口 command 为 **0 次**；严禁 `Command::new` / `std::process::Command`。新增 command 须同步四清单（`lib.rs`、`commands/**`、`TauriDesktopBridge.ts`、`docs/desktop-contract.md` §3）。 |
| 5 | 内置分类与错误码已具稳定契约，但文案散布于 Rust | [`classification.rs`](../crates/inflow-parsing/src/classification.rs#L18-L47)、[`error.rs`](../crates/inflow-domain/src/error.rs#L57-L158)、[`DesktopBridge.ts`](../desktop/src/bridge/DesktopBridge.ts#L626-L637) | 9 个内置分类（`笔记`…`其他`）直接持久化在 SQLite `items.category` 且被 [`completeness.rs`](../crates/inflow-memory/src/completeness.rs#L89) 引用，不可改写存储值；[`ErrorCode`](../crates/inflow-domain/src/error.rs#L30) 已有 **100 个**稳定 `snake_case` 码，但 `describeError` 目前直接回显 `error.message` 原文。 |
| 6 | 存在隐蔽的语言绑定点：AI 提示词、向量前缀、OCR/ASR 默认值 | [`folder_synthesis.rs`](../crates/inflow-pipeline/src/folder_synthesis.rs#L72-L74)、[`catalog.rs`](../crates/inflow-rag/src/builtin/catalog.rs#L240-L283)、[`parsing/src/settings.rs`](../crates/inflow-parsing/src/settings.rs#L46-L48) | `folder_synthesis` 提示词硬编码 `in Simplified Chinese`；`narrative/prompt.rs` 未声明输出语言；`bge-small-zh-v1.5` 的 `query_prefix`（中文检索指令）与模型权重强绑定**绝不可翻译**；解析设置默认 `ocr_languages = "chi_sim+eng"`、`asr_language = "zh"`。 |
| 7 | Tauri 壳层、扩展与 CLI 存在各自独立的硬编码文案与打包形态 | [`tray.rs`](../desktop/src-tauri/src/tray.rs)、[`lib.rs`](../desktop/src-tauri/src/lib.rs#L420-L467)、[`context_menu.rs`](../desktop/src-tauri/src/context_menu.rs#L20)、[`macos_services.rs`](../desktop/src-tauri/src/macos_services.rs#L14)、[`Info.plist`](../desktop/src-tauri/Info.plist)、[`extensions/browser-clipper/`](../extensions/browser-clipper/manifest.json)、[`crates/inflow-cli/`](../crates/inflow-cli/src/cli/present.rs) | 托盘仅缓存了 2/4 菜单项句柄；macOS `setup_macos_app_menu` 将 `app.on_menu_event` 内联注册（重建菜单须防重复监听）；`Info.plist` 无 `CFBundleLocalizations`；[`release.yml`](../.github/workflows/release.yml#L536-L539) 仅发布单个 `.msi`；`inflow-cli` 主体输出已是英文（[`cli.rs:469`](../crates/inflow-cli/tests/cli.rs#L469) 断言 `Captured`），仅 `pending_job_hint` 与 `native_host.rs` 为中文。 |
| 8 | 窄浮窗存在英文文本溢出风险 | [`capture_overlay.rs`](../desktop/src-tauri/src/capture_overlay.rs#L25-L28)、[`capture-overlay.css`](../desktop/src/styles/capture-overlay.css#L142-L144)、[`floating.css`](../desktop/src/styles/floating.css#L87-L120) | 划词胶囊固定逻辑宽 `264×48`（错误态 `max-width: 206px`）；悬浮球固定 `96×96`（磁贴 `76×76`），英文文案较中文平均长 1.4–2.0 倍，须配套收紧文案与微调宽度。 |

### 1.3 品牌名与「永不翻译」边界

术语口径与 [`README.md`](../README.md)、[`README.en.md`](../README.en.md)、[`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json#L3) 及 [`.dsh/bundles/inflow-mcp/locale/`](../.dsh/bundles/inflow-mcp/locale/en.json) 保持一致：

- **产品名称**：`zh-CN` 为 **`信息流`**（或主标题场景 `信息流 · inflow`）；`en` 为 **`inflow`**（全小写）。
- **核心术语对照表**（实施期跨端共享，避免同词异译）：

| 简体中文（`zh-CN`） | 英文（`en`） | 备注 / 约束 |
| --- | --- | --- |
| 信息流 | `inflow` | 英文全小写 |
| 晨雾 / 石墨 | `Morning Mist` / `Graphite` | 浅色 / 深色主题名 |
| 信息库 | `Library` | 完整本地信息库 |
| 条目 | `Item` | 复数 `Items` |
| 收入 / 添加 / 采集 | `Save` / `Add` / `Capture` | 按钮/菜单优先用简短 `Save` 或 `Add` |
| 叙事 | `Narrative` | 复数 `Narratives` |
| 任务流水线 / 工序 | `Pipeline` / `Stage` | 对应 `pipeline` 设置与详情 |
| 任务中心 | `Task Center` | 侧栏与对话框标题 |
| 快捷搜索 | `Quick Search` | 全局快捷键浮窗 |
| 桌面浮窗 / 悬浮球 | `Floating tile` | 与 `README.en.md` 保持一致 |
| 划词添加 | `Selection capture` | 设置项与托盘菜单 |
| 采集与集成 | `Capture & Integrations` | 设置第 9 分区（或窄栏 `Capture`） |
| 监控与节能 | `Watch & Power` | 设置监控分区 |
| 添加到信息流 | `Save to inflow` | 系统右键、Finder、浏览器右键 |
| 信息流剪藏 | `inflow Clipper` | 浏览器扩展名 |
| 文本入库 / 受管复制 / 原址引用 | `Inline` / `Managed copy` / `Reference` | 对应 `StorageMode` |
| 允许云端模型处理 / 仅本地处理 | `Cloud allowed` / `Local only` | 对应 `CloudPolicy` |
| 密码 / 秘密 / 私密 | `Password` / `Secret` / `Private` | 对应输入台与 `SecurityLevel` |

- **永不翻译的稳定标识符**：
  - 二进制与包名：`inflow`、`inflow-desktop`、`com.inflow.desktop`、`inflow-asset://`；
  - 环境变量与数据路径：`INFOWORLD_DATA_DIR`、`INFOWORLD_HOME`、`INFOWORLD_WHISPER_CLI`、`INFOWORLD_LANG`、`IW_PDFIUM_DLL`、`.infoworld`、`infoworld.db`、`bootstrap.json`；
  - 系统注册表键名与扩展标识：`InfoWorldAdd`、`Run\InfoWorld`、Chrome 扩展 `key`、Firefox `clipper@inflow.app`、`app.inflow.desktop.quick-action`；
  - CLI 子命令/参数名与 MCP 协议：`inflow process`、`--json`、`--lang`、`mcp__inflow__*`；
  - 领域枚举与存储键：`ErrorCode::as_str()`、SQLite `items.category` 的 9 个规范存储值、`StageDefinition.id` / `option.key`、`narrative.purpose_key`（ASCII `snake_case`）、`item_id`、`entry_id`；
  - 模型标识符与检索前缀：`bge-small-zh-v1.5`、`bge-m3`、`all-MiniLM-L6-v2`、Whisper profile `id`、[`catalog.rs:247`](../crates/inflow-rag/src/builtin/catalog.rs#L247) 的 `query_prefix`；
  - Agent 协议哨兵：`INSUFFICIENT_EVIDENCE`。

---

## 2. 总体架构与语言偏好事实源

### 2.1 分层事实源与同步流

不同运行面具有不同的生命周期与作用域：**界面语言**属于**本机设备偏好**（切换信息库目录不应导致界面语言突变，且桌面壳在 `IwCore::open` 之前就需要它渲染窗口/托盘）；**AI 输出语言**属于**信息库内容偏好**（英文工作库与中文个人库可独立配置，且 CLI `inflow process` 可直接读取）；**浏览器扩展**受 MV3 平台机制约束，跟随浏览器 UI 语言。

```mermaid
flowchart TB
  subgraph OS["操作系统 / 浏览器"]
    WinAPI["Windows: GetUserPreferredUILanguages"]
    MacAPI["macOS: CFLocaleCopyPreferredLanguages"]
    EnvAPI["Unix/CLI: LC_ALL / LC_MESSAGES / LANG"]
    NavAPI["WebView/Mock: navigator.languages"]
  end

  subgraph Persist["持久化事实源（零 schema 迁移）"]
    ShellJson["app_config_dir/locale.json（本机界面偏好: system / zh-CN / en）"]
    AppMeta["SQLite app_metadata.language_settings（库级 AI 语言: follow_content / follow_ui / zh-CN / en）"]
    LSCache["localStorage inflow.locale（仅非 system 时的首帧防闪烁缓存；默认不写）"]
  end

  subgraph Domain["crates/inflow-domain/src/locale.rs"]
    Resolve["Locale / LocalePreference / AiOutputLanguage — match_locale_tag 与 resolve_locale"]
  end

  subgraph Desktop["inflow-desktop (Tauri 2)"]
    LocMgr["LocaleManager（setup 同步读取 + 热更新）"]
    Core["IwCore（runtime_locale: AtomicU8 + app_metadata）"]
    Native["原生壳: 托盘 / macOS 菜单 / 4 窗口标题 / 文件选择器 / 右键菜单 / .workflow"]
    WV["4 个 WebView 窗口: main / floating / quick-search / capture-overlay"]
  end

  subgraph Other["独立进程 / 端"]
    CLI["inflow CLI（--lang > INFOWORLD_LANG > LC_* > OS）"]
    Ext["browser-clipper MV3（_locales: en, zh_CN, zh_TW, zh_HK）"]
  end

  OS --> Resolve
  ShellJson --> LocMgr
  Resolve --> LocMgr
  LocMgr -->|"set_runtime_locale"| Core
  AppMeta --> Core
  LocMgr --> Native
  LocMgr -->|"event: locale:changed"| WV
  LSCache -.->|"首帧同步读"| WV
  WV <-->|"BroadcastChannel + storage"| WV
  WV -->|"update_locale_settings"| LocMgr
  AppMeta --> CLI
  Resolve --> CLI
```

### 2.2 领域类型与协商算法（`crates/inflow-domain/src/locale.rs`）

在纯逻辑、无 I/O 的 `inflow-domain` 新增 `locale.rs`（条件派生 `ts-rs::TS`，与 `enums.rs` 一致），供所有 crate 与前端共享：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum Locale {
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[default]
    #[serde(rename = "en")]
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
pub enum LocalePreference {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en")]
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AiOutputLanguage {
    #[default]
    FollowContent,
    FollowUi,
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en")]
    En,
}
```

- **`match_locale_tag(raw: &str) -> Option<Locale>`**：
  1. 去除首尾空白；若含 `.`（如 `zh_CN.UTF-8`）或 `@`（如 `en_US@euro`）截断后缀；将 `_` 替换为 `-` 并转 ASCII 小写。
  2. 空串返回 `None`（跳过继续检查下一候选）；`"c"`、`"posix"` 返回 `Some(Locale::En)`（符合 POSIX `LC_ALL=C` 显式覆盖 `LANG` 的语义）。
  3. 取首段主语种子标签 `primary`：`"zh"` → `Some(Locale::ZhCn)`；`"en"` → `Some(Locale::En)`；其余返回 `None`。
- **`resolve_locale(pref: LocalePreference, preferred_tags: &[String]) -> Locale`**：
  - `ZhCn` / `En` 直接返回；
  - `System` 依次遍历 `preferred_tags`，返回首个 `match_locale_tag` 为 `Some(locale)` 的值；全部未命中时返回 `Locale::En`。
- 前端 `desktop/src/i18n/locale.ts` 实现**逐字等价**的 `resolveLocale`（并在双方单元测试中共享同一组用例向量）。

### 2.3 操作系统首选语言探测（零新增 crate）

复用 [`crates/inflow-storage/Cargo.toml`](../crates/inflow-storage/Cargo.toml#L20-L38) 既有的平台依赖，在 `crates/inflow-storage/src/platform/` 新增 `pub fn preferred_ui_languages() -> Vec<String>`（经 `inflow-core` 转发，供 `inflow-desktop` 与 `inflow-cli` 共用，**零** `Command::new`）：

| 平台 | 实现方式 | 依赖变更 | 说明 |
| --- | --- | --- | --- |
| Windows | `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, ...)`，为空时回退 `GetUserDefaultLocaleName` | 仅在 `crates/inflow-storage/Cargo.toml` 为已有 `windows = "0.62"` 启用 `"Win32_Globalization"` feature | 读取「Windows 显示语言」有序列表，避免把「英文系统 + 中国区域格式」误判为中文。 |
| macOS | `core_foundation::locale` / `CFLocaleCopyPreferredLanguages()` | 零变更（已有 `core-foundation.workspace = true`） | 返回「系统设置 → 通用 → 语言与地区」首选语言有序列表（如 `["en-US", "zh-Hans-CN"]`）。 |
| Linux / 其他 | 依次读取 `LC_ALL`、`LC_MESSAGES`、`LANG` | 零变更 | 过滤空值并交给 `match_locale_tag` 解析。 |

- **环境变量覆盖（用于 CI / E2E / 排查）**：`INFOWORLD_LANG`（非空且不等于 `system` 时覆盖自动探测；桌面端 `LocaleManager` 仅在偏好为 `system` 时优先读取它，或在 CLI/E2E 隔离时使用；显式配置优先顺序见第 2.4 与第 9.1 节）。

### 2.4 持久化格式与跨层契约（+2 command，+5 生成类型）

#### 1. 本机桌面壳配置：`<app_config_dir>/locale.json`

沿用 `autostart.json`、`context-menu.json`、`updater.json` 的原子写盘模式（同目录 `.tmp` + rename）：

```json
{
  "version": 1,
  "preference": "system"
}
```

文件缺失、JSON 损坏或字段非法时静默回退 `preference: "system"`，绝不阻断启动，也不在只读阶段自动写盘。

#### 2. 库级 AI 语言配置：`app_metadata["language_settings"]`

沿用 [`pipeline/src/settings.rs`](../crates/inflow-pipeline/src/settings.rs#L42) 与 [`parsing/src/settings.rs`](../crates/inflow-parsing/src/settings.rs#L28) 的 `read_metadata` / `write_metadata` 机制，**不升级 `SCHEMA_VERSION`**：

```json
{
  "version": 1,
  "aiOutputLanguage": "follow_content"
}
```

#### 3. 进程内运行时语言：`IwCore`

- `IwCore` 持有 `Arc<AtomicU8>`（`0 = En`，`1 = ZhCn`），提供无锁 `runtime_locale(&self) -> Locale` 与 `set_runtime_locale(&self, locale: Locale)`，同步共享给 `WorkerPool`、流水线阶段与 Agent 服务。
- `lib.rs::setup()` 在 `IwCore::open(None)?` 之前即加载 `LocaleManager`（确保启动失败提示、托盘、macOS 菜单与 4 窗口标题在首帧前就绪），在 `IwCore::open(None)?` 成功之后立即调用 `embedded.set_runtime_locale(locale_mgr.resolved())`。

#### 4. 新增 Tauri command 与 DTO（`122 → 124 = 94 数据 + 30 纯窗口/桌面壳`）

放在现有 [`desktop/src-tauri/src/commands/settings.rs`](../desktop/src-tauri/src/commands/settings.rs)（`COMMAND_MODULES` 保持 **14** 不变）：

| command | 分类 | 参数 | 返回 |
| --- | --- | --- | --- |
| `get_locale_settings` | 数据 | 无 | `LocaleSettingsView` |
| `update_locale_settings` | 数据 | `input: LocaleSettingsInput` | `LocaleSettingsView` |

DTO 定义在 `crates/inflow-core/src/dto.rs`（导出 `ts-rs` 至 `desktop/src/bridge/generated/`，跟踪文件数 `156 → 161`，新增 `Locale`、`LocalePreference`、`AiOutputLanguage`、`LocaleSettingsView`、`LocaleSettingsInput`）：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LocaleSettingsView {
    pub preference: LocalePreference,
    pub resolved: Locale,
    pub system_locale: Locale,
    pub ai_output_language: AiOutputLanguage,
}

#[derive(Debug, Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LocaleSettingsInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preference: Option<LocalePreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ai_output_language: Option<AiOutputLanguage>,
}
```

- **单次 `run_core_blocking` 约束与失败回滚**：为严格满足 [`no_legacy_core.rs:424`](../desktop/src-tauri/tests/no_legacy_core.rs#L424)（每条数据 command 在命令体中恰好 1 次 `run_core_blocking(` 与 1 次 `State<'_, Arc<IwCore>>`），`update_locale_settings` 按以下顺序执行：
  1. 空补丁（`preference.is_none() && ai_output_language.is_none()`）直接返回 `validation_error(field = "locale")`。
  2. 在**唯一一次** `run_core_blocking` 闭包内：先校验并写入 `app_metadata["language_settings"]`（仅当 `ai_output_language.is_some()`）；再通过 `LocaleManager` 原子写入 `<app_config_dir>/locale.json`（仅当 `preference.is_some()`）；若后者失败且前者已改写，在同一闭包内将 `app_metadata` 补偿写回旧值并返回错误。
  3. 持久化全部成功后，更新 `LocaleManager` 内存态与 `core.set_runtime_locale(next_resolved)`，再在主线程刷新原生壳表面并 `app.emit("locale:changed", &view)`。
- **跨清单同步**：实施时同步更新 `lib.rs`、`tests/no_legacy_core.rs`、`DesktopBridge.ts`、`TauriDesktopBridge.ts`、`MockDesktopBridge.ts`、`desktop/src/test/bridgeStub.ts`、`docs/desktop-contract.md` §3。

#### 5. 前端首帧防闪烁与 `localStorage` 只读约定

- `localStorage` 键名：`inflow.locale`（命名与 `inflow.theme`、`inflow.icon`、`inflow.onboarding.v1` 对齐）；仅存储显式值 `"zh-CN"` 或 `"en"`。
- 当偏好为 `system` 时**删除**该键（`removeItem`），首次启动不写入任何键，完全兼容 E2E 场景 07/08 的 `localStorage.length` 基线断言。
- 四个窗口入口（`main.tsx`、`floating.tsx`、`quick-search.tsx`、`capture-overlay.tsx`）在 `createRoot` 之前，紧随 `applyInitialTheme()` 调用 `applyInitialLocale()`：
  1. 若 `localStorage["inflow.locale"]` 为 `"zh-CN"` 或 `"en"`，直接使用；否则用 `navigator.languages ?? [navigator.language]` 经 `resolveLocale` 计算首帧语言。
  2. 同步设置 `document.documentElement.lang` 与 `document.title`（按窗口标识选择对应标题键）。
- 挂载后异步调用 `hydrateLocaleFromBridge(bridge)`：
  - **Tauri 运行时**：调用 `bridge.getLocaleSettings()`，用 Rust 端探测到的真实 `resolved` 与 `preference` 校准内存快照（仅当 `preference !== "system"` 且与当前缓存不同，或 `preference === "system"` 且缓存残留旧值时才同步更新 `localStorage`），并注册 `listen("locale:changed", ...)`。
  - **Mock 运行时**：仅依赖内存 + `localStorage["inflow.locale"]` + `storage` 事件 + `BroadcastChannel("inflow.locale")`，行为与 [`iconSettings.ts`](../desktop/src/lib/iconSettings.ts#L172-L227) 完全一致。
- 4 个静态 HTML（[`desktop/index.html`](../desktop/index.html) 等）保留 `<html lang="en">` 与中性 `<title>inflow</title>`（或保持现有并在窗口 `visible: false` → `setup()` 设置原生标题 + `applyInitialLocale()` 更新 DOM，避免英文系统用户短暂看到中文标题栏）。

---

## 3. 桌面四窗口 UI（`desktop/src/`）

### 3.1 零依赖类型安全 `i18n` 模块（`desktop/src/i18n/`）

不引入 `i18next` / `react-intl`：当前仅有 2 个语种（约 2,000 条短文案，静态打包 gzip 后约 20 KB），直接随 Vite 同步打入，切换语言**零异步加载、零闪烁**（对 `<50ms` 弹出的 `quick-search` 与 `capture-overlay` 尤为关键），且天然兼容 React 19 + TypeScript 7。

```text
desktop/src/i18n/
  index.ts           # 公共导出：t, tPlural, useI18n, getLocale, applyInitialLocale, hydrateLocaleFromBridge
  types.ts           # Locale, LocalePreference, MessageKey, MessageParams<K>
  locale.ts          # BCP-47 协商、useSyncExternalStore 订阅、localStorage/BroadcastChannel/Tauri 事件同步
  format.ts          # 插值 {name}、Intl.PluralRules、日期/数字/排序/大小写辅助
  errorText.ts       # 统一 ErrorCode + details.reason -> 本地化错误文案
  catalogText.ts     # 分类/标签/来源/流水线工序/Whisper/Embedding/格式/枚举展示辅助
  messages/
    zh-CN/           # 源词典（common, errors, shell, search, library, agent, tasks, settings）
    en/              # 英文词典（同 8 个模块，严格 satisfies Record<MessageKey, string>）
    index.ts         # 合并导出 MESSAGES = { "zh-CN": zhCN, en }
```

- **编译期键与占位符校验**：以 `zh-CN` 为键集类型基准（`type Messages = typeof zhCN`、`type MessageKey = keyof Messages`），通过模板字面量递归提取 `{param}` 生成 `MessageParams<K>`：
  - 无占位符的键：`t("common.done")`（不允许误传多余参数）；
  - 有占位符的键：`t("library.matchCount", { count })`（缺参或拼写错误在 `tsc --noEmit` 直接报错）；
  - `en` 词典声明 `satisfies Record<MessageKey, string>`，缺键或多余键直接编译失败。
- **单复数处理**：使用浏览器原生 `Intl.PluralRules(locale)` 封装 `tPlural(baseKey, count, params?)`（键命名如 `library.itemCount.one` / `library.itemCount.other`），英文正确输出 `1 item` / `0 items` / `2 items`，中文统一使用 `.other`（`{count} 条`）。
- **安全约束**：`t()` 只返回纯字符串（替换 `{name}` 为 `String(value)`），绝不输出 HTML 或配合 `dangerouslySetInnerHTML`。
- **React 绑定**：
  - 组件内调用 `const { t, locale, preference, aiOutputLanguage } = useI18n()`（基于 `useSyncExternalStore`，`locale` 变化时自动重渲染）；
  - 纯函数/回调/Hook 可直接调用 `t(...)`（读取当前最新 `getLocale()`）；注意不要把 `t(...)` 的返回值固化在模块顶层常量中。

### 3.2 静态标签表与 `Intl` / 区域敏感调用迁移

1. **模块级常量标签表改造**：
   - [`desktop/src/bridge/types.ts`](../desktop/src/bridge/types.ts#L39-L100) 中的 `ITEM_TYPE_LABELS`、`SECURITY_LEVEL_LABELS`、`SAVE_MODE_LABELS`、`FORMAT_LABELS`、`FOLDER_KIND_LABELS`、`FOLDER_FAMILY_LABELS` 等改为函数（如 `getItemTypeLabel(type)`）或 `labelKey: MessageKey`；
   - [`desktop/src/lib/iconSettings.ts`](../desktop/src/lib/iconSettings.ts#L27-L61) 的 `ICON_BACKGROUNDS.label`、`ICON_SURFACES.{label,hint}` 改为 `labelKey` / `hintKey`；
   - [`desktop/src/components/library-workspace/libraryLabels.ts`](../desktop/src/components/library-workspace/libraryLabels.ts#L5-L49) 与 [`desktop/src/components/SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx#L133-L143) 改为在渲染/调用时经 `t()` 取值；
   - [`desktop/src/lib/format.ts`](../desktop/src/lib/format.ts#L1-L28) 按 `locale` 缓存 `Map<Locale, Intl.DateTimeFormat>`，替换顶层固定的 `new Intl.DateTimeFormat("zh-CN", ...)` 与 `"时间未知"`。
2. **全部 21 处硬编码 `"zh-CN"` 替换**（分布于 11 个文件：`MockDesktopBridge.ts`、`JobDetailsPanel.tsx`、`libraryLabels.ts`、`FolderContentViewer.tsx`、`FormatContentViewer.tsx`、`formatRegistry.tsx`、`UpdateSettingsCard.tsx`、`agentText.ts`、`format.ts`、`jobGroups.ts`、`providerRules.ts`）：统一经 `i18n/format.ts` 的 `formatDateTime` / `formatShortDate` / `formatNumber` / `compareStrings` / `toLowerLocale` 调用当前 `locale`。
3. **Mock 演示数据**：[`MockDesktopBridge.ts`](../desktop/src/bridge/MockDesktopBridge.ts) 保留中文演示数据（或按 `getLocale()` 提供精简英/中两套种子），避免 376 行演示文案膨胀主词典包体；Mock 错误提示改走 `DesktopBridgeError` 稳定 `code`。

### 3.3 设置页与引导页 UI 变更

- **不新增第 10 个设置分组**（保持 9 个分组），在 [`SettingsDialog.tsx:139`](../desktop/src/components/SettingsDialog.tsx#L139) 将「常规」副标题改为「语言、开机自启与版本更新」（`Language, startup & updates`）。
- 在 [`GeneralSettingsSection.tsx`](../desktop/src/components/settings/GeneralSettingsSection.tsx) 顶部新增 **「语言 / Language」** 卡片（样式复用现有 `.quick-search-settings-card` 与表单控件，严格遵守「晨雾 / 石墨」中性灰阶规范）：
  1. **界面语言（Interface language）**：下拉选择或单选组，选项为：
     - `跟随系统（简体中文）` / `Follow system (English)`（括号内显示 `systemLocale` 原生名）
     - `简体中文`
     - `English`
     - 选中即调 `bridge.updateLocaleSettings({ preference })`，立即热生效，**无需重启**。
  2. **AI 生成语言（AI output language）**：下拉选择，选项为：
     - `跟随内容语言（默认）` / `Follow content language (default)`
     - `跟随界面语言` / `Follow interface language`
     - `简体中文`
     - `English`
     - 附一行灰字说明：仅作用于后续新生成的问答、分类、叙事与文件夹解读，不自动重跑已有条目，也不改变已保存的原文；该项随当前信息库保存。
  3. 卡片右侧状态或错误反馈复用既有 `field-error` / `settings-saved`；**「恢复默认」** 按钮同步将 `preference` 恢复为 `system`（`aiOutputLanguage` 恢复为 `follow_content`）。
- **初次使用向导第 1 页（[`OnboardingGuide.tsx`](../desktop/src/components/OnboardingGuide.tsx)）**：右上角提供轻量语言切换控件（与设置页共用 `updateLocaleSettings`），方便系统语言与期望语言不一致的新用户在首启即切换，并在第 3 页「依赖下载」实时刷新推荐向量模型。

### 3.4 排版、窄容器与输入法/文本启发式适配

| 位置 | 现状尺寸 / 规则 | 英文适配方案 |
| --- | --- | --- |
| [`tokens.css:84-86`](../desktop/src/styles/tokens.css#L84-L86) | `--font-sans` 已将西文字体置前（`SF Pro Text` / `Segoe UI` 优先于中文字体） | 保持字体栈不变；仅在需要时用 `:lang(en)` 覆盖偏大的 CJK `letter-spacing`。 |
| [`capture_overlay.rs:27-28`](../desktop/src-tauri/src/capture_overlay.rs#L27-L28)、[`capture-overlay.css:142-144`](../desktop/src/styles/capture-overlay.css#L142-L144) | 划词胶囊 `264×48`，错误态 `max-width: 206px` | 英文态按 `locale` 动态取窗宽（`zh-CN`: `264`，`en`: `320`，`max-width` 改为 `calc(100% - 58px)`）；英文胶囊文案保持极简：`Save` / `Save page` / `Local only` / `Disable here` / `Saved · View`。 |
| [`floating.css:87-120`](../desktop/src/styles/floating.css#L87-L120)、[`FloatingBall.tsx:226-238`](../desktop/src/floating/FloatingBall.tsx#L226-L238) | 窗口固定 `96×96`，磁贴 `76×76` | `松开收入` → `Drop here`（`:lang(en)` 下 `letter-spacing: 0.02em`、`padding: 3px 6px`）；`已收入 N 个文件` → `Added {count}`。 |
| [`tokens.css:90`](../desktop/src/styles/tokens.css#L90) | 侧栏 `--rail-w: 268px` | 徽标文案使用短词 `AI` / `Local`，底部功能行保留 `text-overflow: ellipsis` + `title`。 |
| [`SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx#L133-L143) | 9 个左侧导航项 | 使用短标题与短副标题（如 `Models & Web`、`Data & Engine`、`Pipeline`、`Watch & Power`、`Memory`、`General`、`Quick Search`、`Capture`、`Icon & Tile`），检查窄窗（`minWidth: 880`）不折行错位。 |
| [`OmniModeSwitch.tsx`](../desktop/src/components/search-home/OmniModeSwitch.tsx) | 4 档药丸滑块 | 使用短词 `Auto` / `Search` / `Add` / `Secret`。 |
| [`omniIntent.ts:5`](../desktop/src/lib/omniIntent.ts#L5) | `AUTO_LONG_TEXT_LENGTH = 80`；[`LABELED_SECRET_RE:34-35`](../desktop/src/lib/omniIntent.ts#L34-L35) 已支持英文关键词 | `80` 字符对纯英文约 12–15 词，可能偶发把长搜索句误判为长文；**首期不改动此阈值**以保持意图单测稳定，若英文实测反馈较多再单独引入纯 ASCII 阈值（如 `140`）。 |

### 3.5 前端分批迁移体量参考（116 文件 / 2,369 行）

按目录体量拆分为 5 个可独立 PR/提交的小批次，每批完成后跑通 `typecheck` + `test`：

| 批次 | 目录范围 | 文件数 | 含中文代码行 |
| --- | --- | ---: | ---: |
| B1 底座与格式化 | `bridge/`、`lib/`（含 21 处 `"zh-CN"`）、4 个顶层 `.tsx` 入口 | 22 | 439 |
| B2 浮窗、壳层与向导 | `app/`、`history-drawer/`、`floating/`、`quick-search/`、`capture-overlay/`、`onboarding/` 及 `DevModeBanner`/`EmptyState`/`ErrorNotice`/`OnboardingGuide`/`BrandMark` | 10 | 261 |
| B3 搜索、信息库与呈现器 | `search-home/`、`library-workspace/`、`presenters/` 及 `CaptureComposer`/`CaptureToast`/`ItemDetail`/`ItemDetailModal`/`ItemList`/`ItemQuickActions`/`ReanalyzeButton`/`SearchField` | 26 | 689 |
| B4 Agent、任务与 Hooks | `agent-panel/`、`agent-presentation/`、`task-center/`、`hooks/` 及 `AgentPanel`/`TaskCenter`/`JobDetailsPanel` | 33 | 262 |
| B5 设置与模型提供商 | `components/settings/`、`components/model-providers/` 及 `SettingsDialog`/`ModelProvidersPanel`/`PipelineSettingsPanel` | 25 | 718 |
| **合计** | 全部非测试 TS/TSX 源文件（不含 `generated/`） | **116** | **2,369** |

---

## 4. 核心展示文案、错误码与持久化数据（`crates/inflow-*`）

为避免破坏既有 SQLite 数据、`--json` 契约与测试夹具，所有 Rust 层用户可见文案严格按以下四类处理：

### 4.1 A 类：固定 ID 目录（前端按 ID 本地化，零破坏性变更）

核心 DTO 字段保留原有中文作为向后兼容回退（`desktop/src/test/fixtures/{pipeline-definitions,whisper-catalog}.json` 保持不变），前端 `i18n/catalogText.ts` 按稳定 ID 优先查词典，未知 ID 回退 DTO 原文：

| 数据来源 | 稳定键 | 本地化字段 |
| --- | --- | --- |
| 流水线工序定义（[`registry.rs`](../crates/inflow-pipeline/src/registry.rs)、[`semantic_index.rs`](../crates/inflow-pipeline/src/semantic_index.rs)、[`folder_synthesis.rs`](../crates/inflow-pipeline/src/folder_synthesis.rs)） | 5 个 `stage.id`（`semantic_classification`、`relation_build`、`narrative_update`、`semantic_index`、`folder_synthesis`）及 `option.key` | `name`、`description`、`option.label`、`option.description` |
| 任务详情工序名（[`dto.rs:931-936`](../crates/inflow-core/src/dto.rs#L931-L936)、[`pipeline.rs:403`](../crates/inflow-core/src/pipeline.rs#L403)） | `stageId`（空或未知时用 `pipeline.stage.unnamed`） | `stageName` |
| 内置向量模型目录（[`catalog.rs:238-284`](../crates/inflow-rag/src/builtin/catalog.rs#L238-L284)） | `bge-small-zh-v1.5`、`bge-m3`、`all-MiniLM-L6-v2` | `name`、`description`、`languages`（**绝不改 `query_prefix`**） |
| Whisper 语音模型目录（[`models.rs:161-205`](../crates/inflow-core/src/models.rs#L161-L205)） | `tiny`、`base`、`small`、`medium`、`large-v3`、`large-v3-turbo`、`large-v3-turbo-q5_0` | `label`（由 `id` + 格式化 `sizeBytes` + 中性描述拼接，英文去掉“中文质量差”等中文专属评价） |
| 模型提供商内置类型（[`rag/src/settings/catalog.rs:41`](../crates/inflow-rag/src/settings/catalog.rs#L41)） | `openai_compatible` | 显示名称 |

- **条目来源标签（[`dto.rs:123-129`](../crates/inflow-core/src/dto.rs#L123-L129)、[`core.rs:150-162, 3565-3604`](../crates/inflow-core/src/core.rs#L3565-L3604)）**：
  - 为 `ItemSource` 新增可选字段 `#[serde(skip_serializing_if = "Option::is_none")] #[ts(optional)] pub label_kind: Option<String>`（仅当 `label` 为系统内置占位或 `source_app` 友好名时填充：`manual`、`unknown`、`file`、`folder`、`url`、`selection_popup`、`browser_extension`、`os_context_menu`、`macos_service`；当 `label` 是真实文件名/域名时为 `None`）。
  - 既避免与用户真的名为 `本地文件` 的文件冲突，又保持向后兼容。

### 4.2 B 类：内置分类与关键词标签（规范键存储 + 展示层映射）

- **9 个内置分类（[`classification.rs:18-47`](../crates/inflow-parsing/src/classification.rs#L18-L47)）**：
  - **严禁迁移或改写 SQLite `items.category` 中的既有值**，否则切换语言后同一信息库会分裂出 `图片` 与 `Images` 两套分类。
  - 将这 9 个中文字符串视作**规范存储键**，仅在 UI 展示时经 `displayCategory(raw)` 映射：

| 规范存储键 | `zh-CN` | `en` | 规范存储键 | `zh-CN` | `en` |
| --- | --- | --- | --- | --- | --- |
| `笔记` | `笔记` | `Notes` | `文件` | `文件` | `Files` |
| `文档` | `文档` | `Documents` | `文件夹` | `文件夹` | `Folders` |
| `网页` | `网页` | `Webpages` | `3D 模型` | `3D 模型` | `3D Models` |
| `图片` | `图片` | `Images` | `其他` | `其他` | `Other` |
| `音视频` | `音视频` | `Media` | | | |

  - 调用 `search_items(category=...)` / `update_item` 时，**必须传回原始规范键**（`CategorySummary.name`），而非翻译后的展示文本。
  - 用户手动输入或 LLM 生成的自由语义分类名（如 `技术方案`、`Travel`）原样透传展示，不做猜测翻译。
- **13 个确定性关键词标签（[`classification.rs:137-151`](../crates/inflow-parsing/src/classification.rs#L137-L151)）**：
  - 现有匹配规则已同时包含中英文关键词（如 `("会议", &["会议", "纪要", "meeting", "minutes"])`）。
  - 在只读标签芯片（chip）中按展示层映射（如 `会议` → `meeting`、`代码` → `code`、`发票` → `invoice`）；在标签筛选输入与纠错编辑中支持规范键与内置英文别名双向归一化（提交给核心仍使用规范键），自定义标签与 LLM 标签原样透传。

### 4.3 C 类：结构化错误码与自动更新错误

1. **100 个 `ErrorCode` 与 `details.reason`（[`error.rs`](../crates/inflow-domain/src/error.rs#L57-L158)）**：
   - 将 [`DesktopBridge.ts:626-637`](../desktop/src/bridge/DesktopBridge.ts#L626-L637) 的 `describeError(error, fallback)` 升级为委托 `i18n/errorText.ts`：
     1. 若为 `DesktopBridgeError` 且 `code` + `details.reason` 命中细粒度模板（如 `secret_store_error.{no_secret, decrypt_failed, key_unavailable}`、`validation_error.private_requires_local_only`），使用该模板（复用并收口现有 [`secretErrors.ts`](../desktop/src/lib/secretErrors.ts) 与 [`memoryText.ts`](../desktop/src/lib/memoryText.ts)）。
     2. 否则若 `code` 命中 100 个 `ErrorCode` 或 6 个桥接传输码（`invalid_input`、`ipc_error`、`core_unavailable`、`not_found`、`unauthorized`、`core_error`）的通用模板，渲染该模板。
     3. 若均未命中，回退 `error.message`（确保经脱敏，不泄露密钥与本机路径）或调用方传入的 `fallback`。
   - 对当前依赖纯中文 `message` 而缺少 `details.reason` 的调用点补齐稳定 `reason` 与安全参数（仅传数字/枚举/字段名/键位名，绝不传密钥或路径）：
     - `desktop/src-tauri/src/hotkey.rs`（34 行中文校验消息：如 `hotkey_conflict` + `{ shortcut }`、`hotkey_empty`、`hotkey_duplicate_modifier` + `{ modifier }`、`hotkey_reserved_macos`）；
     - `desktop/src-tauri/src/autostart.rs`（14 行：如 `macos_app_translocated`、`exe_path_unavailable`）；
     - `desktop/src-tauri/src/browser_bridge.rs`（21 行：如 `extension_id_invalid`、`extension_id_limit` + `{ max }`）；
     - `desktop/src-tauri/src/commands/{folder,window,updater}.rs`、`selection/{windows,macos}.rs`；
     - `crates/inflow-core/src/{asset_preview,folder,image_capture}.rs`（如 `image_empty`、`image_too_large`、`image_unsupported_format`、`image_dimensions_exceeded`、`folder_root_forbidden`、`folder_path_occupied`、`folder_credential_protected`）。
2. **自动更新错误与更新日志（`crates/inflow-updater/`）**：
   - 为 `UpdaterError` 与 `UpdateStatus` 增加稳定 `errorCode`（`invalid_semver`、`manifest_invalid`、`signature_invalid`、`untrusted_url`、`network_error`、`http_status`、`sha256_mismatch`、`zip_slip`、`dev_mode_unsupported`、`readonly_bundle`、`no_update_available`、`platform_asset_missing`），供 `UpdateSettingsCard.tsx` 本地化展示。
   - [`UpdateManifest`](../crates/inflow-updater/src/manifest.rs#L90-L99) 保持 `schema_version = 1` 向后兼容，新增可选字段：
     ```rust
     #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
     pub notes_by_locale: BTreeMap<String, String>,
     ```
     发布流水线在存在 `CHANGELOG.en.md` 时一并提取并写入 `notesByLocale["en"]`（`notes` 保持主日志兼容旧客户端）；客户端优先取 `notesByLocale[resolved]`，缺失时回退 `notes`。

### 4.4 D 类：运行时生成文案与索引正文

| 位置 | 现状 | 改造策略 |
| --- | --- | --- |
| [`capture_overlay.rs:41-47`](../desktop/src-tauri/src/capture_overlay.rs#L41-L47)、[`capture_ingress.rs:382-484`](../desktop/src-tauri/src/capture_ingress.rs#L382-L484) | `ExternalCaptureNotice` 仅发预拼接中文 `title` / `message` | 增加可选 `noticeKind` + `params`（`title`、`count`、`errorCode`、`errorReason`），前端 `CaptureOverlayApp` 与主窗口按实时 `locale` 渲染；Rust 仍用 `LocaleManager::resolved()` 填充 `title`/`message` 作为兼容回退。 |
| [`presentation.rs:540, 606-633`](../crates/inflow-core/src/presentation.rs#L540-L633) | 回退卡片区标题、依据原因与 3 个追问建议硬编码中文 | 根据 `effective_ai_locale(query, ai_output_language, runtime_locale)` 生成对应中文或英文文案。 |
| [`rag/src/answer.rs:72`](../crates/inflow-rag/src/answer.rs#L72) | `"信息库中没有找到足够证据回答这个问题。"` | 按 `effective_ai_locale` 输出中/英文。 |
| [`image_capture.rs:533`](../crates/inflow-core/src/image_capture.rs#L533)、[`core.rs:141`](../crates/inflow-core/src/core.rs#L141) | `网页图片 {timestamp}.{ext}` 与 `Untitled note`（中英混用） | 统一按 `runtime_locale` 生成：`zh-CN` 为 `网页图片 …` / `未命名笔记`，`en` 为 `Web image …` / `Untitled note`（仅影响新建条目；既有测试如断言 `Untitled note` 须固定 `Locale::En` 或同步更新）。 |
| [`webpage.rs:785-920`](../crates/inflow-core/src/webpage.rs#L785)、[`model3d/text.rs`](../crates/inflow-parsing/src/model3d/text.rs)、[`folder.rs`](../crates/inflow-parsing/src/folder.rs)、[`session_preferences.rs:141-146`](../crates/inflow-memory/src/session_preferences.rs#L141) | 新生成的降级备注、3D 模型概览 Markdown、文件夹目录摘要与记忆候选 | 在 Phase 4 接入 `runtime_locale` 模板；**切换语言不自动重解析既有 `documents`**，用户可对单条点击「重新分析」刷新。 |

---

## 5. AI / LLM 输出语言与默认模型引导

### 5.1 四处 LLM 提示词统一语言指令

在 `inflow-domain` 或 `inflow-core` 提供共享辅助 `language_instruction(policy: AiOutputLanguage, ui_locale: Locale, kind: PromptTarget) -> &'static str`：

- `FollowContent`：使用提问/条目正文的**主要语言**输出；若输入为语言中性（如纯代码、数字、文件名），回退到 `ui_locale` 对应语言（`Simplified Chinese` 或 `English`）。
- `FollowUi` / `ZhCn` / `En`：强制指定 `Simplified Chinese` 或 `English`。

| 阶段 / 位置 | 现状 | 改造点 | 不可改变的约束 |
| --- | --- | --- | --- |
| [`folder_synthesis.rs:72-74`](../crates/inflow-pipeline/src/folder_synthesis.rs#L72-L74) | 硬编码 `in Simplified Chinese` | 替换为动态 `language_instruction`，作用于 `overview`、`purpose`、`structureNotes[].role`、`keyFindings`、`recommendedFiles[].reason` | 相对路径 `path` 必须原样保留；仍强制调用 `submit_folder_analysis` |
| [`narrative/prompt.rs:12-21`](../crates/inflow-pipeline/src/narrative/prompt.rs#L12-L21) | 未指定输出语言（易受英文系统提示词牵引） | 补充 `language_instruction`，作用于 `title`、`purpose`、`summary` | `purpose_key` 保持 ASCII 小写 `snake_case`；`item_ids` 原样保留 |
| [`classification.rs:91-100`](../crates/inflow-pipeline/src/classification.rs#L91-L100) | 已要求 `in its own language` | `FollowContent` 保持现状并补充中性回退；其余档位注入覆盖指令（作用于 `category`、`tags`、`rationale`、`summary`） | 仍强制调用 `submit_classification` |
| [`agent/src/engine.rs:87-91`](../crates/inflow-agent/src/engine.rs#L87-L91)、[`core/src/agent.rs:1340-1352`](../crates/inflow-core/src/agent.rs#L1340-L1352) | 已要求与提问同语言 | `FollowContent` 保持现状；其余档位注入覆盖指令（同步覆盖 `ui_present` 内的 `title`、`summary`、`reason`、`followups`） | **`INSUFFICIENT_EVIDENCE` 哨兵、`item_id`、`entry_id` 与工具名永不翻译** |

- **检查点与成本控制**：切换 `aiOutputLanguage` **不触发**全库后台重跑，避免静默消耗用户云端模型 API 额度；仅作用于后续新入队任务或用户显式点击「重新分析」（`reanalyze_item`）的条目（将生效目标语言纳入相关阶段指纹，确保用户手动重跑时不会命中旧语言检查点缓存）。

### 5.2 默认向量模型推荐与解析提示

- **保留核心常量**：[`crates/inflow-rag/src/builtin/catalog.rs:133`](../crates/inflow-rag/src/builtin/catalog.rs#L133) 的 `DEFAULT_MODEL_ID = "bge-small-zh-v1.5"` 保持不变（避免破坏既有核心测试与已安装用户配置；新库在用户下载内置模型前默认处于 `local_hashing`）。
- **前端按语言推荐与排序**（[`OnboardingDepsStep.tsx`](../desktop/src/components/onboarding/OnboardingDepsStep.tsx#L96) 与 [`EmbeddingSettingsSection.tsx`](../desktop/src/components/settings/EmbeddingSettingsSection.tsx)）：
  - `zh-CN`：推荐 **`bge-small-zh-v1.5`**（轻量、中文快；排首位并标注「推荐」），次推 `bge-m3`（多语/长上下文）。
  - `en`（及未来非中文语种）：推荐 **`bge-m3`**（多语/8192 上下文；排首位并标注 `Recommended`），同时将 `all-MiniLM-L6-v2` 标注为英文轻量备选（低内存/低磁盘设备提示）。
  - **严格保留 `bge-small-zh-v1.5` 的 `query_prefix`**（[`catalog.rs:247`](../crates/inflow-rag/src/builtin/catalog.rs#L247)），不得翻译或清空。
- **OCR / ASR 默认值提示（[`crates/inflow-parsing/src/settings.rs:46, 48`](../crates/inflow-parsing/src/settings.rs#L46-L48)）**：
  - 既有默认值 `ocr_languages = "chi_sim+eng"`、`asr_language = "zh"` 不修改已保存记录。
  - 在 `en` 界面且 `parsing_settings` 仍为未修改默认值时，在解析设置页与向导展示温和提示，建议将 `asr_language` 设为 `auto`（Whisper 自动语种检测）或 `en`（并在 `en` 下提供一键应用按钮，避免把英文语音强制按中文转写）。

---

## 6. Tauri 原生壳热更新（`desktop/src-tauri/`）

新增 `desktop/src-tauri/src/locale.rs`（管理 `LocaleManager`、读写 `<app_config_dir>/locale.json`、集中存放约 40 条壳层原生词条 `match locale { Locale::ZhCn => ..., Locale::En => ... }`）。

| 原生表面 | 位置 | 现状问题 | 改造方案 |
| --- | --- | --- | --- |
| 系统托盘菜单与 Tooltip | [`tray.rs:19, 55-86, 127-172`](../desktop/src-tauri/src/tray.rs#L127-L172) | 仅缓存 `quick_search` 与 `selection_capture` 两项句柄，`show_main` / `quit` / tooltip 未缓存 | 扩展 `TrayMenuHandles` 缓存全部 4 项句柄；`setup_tray` 接收初始 `Locale`；新增 `sync_tray_locale(app, locale, ...)` 同步 4 项 `.set_text()` 与 `tray_by_id(TRAY_ID)?.set_tooltip(...)`（注意英文括号使用半角 `Quick Search (Alt+Space)`，中文保持全角 `快速搜索（Alt+Space）`）。 |
| macOS 顶部菜单栏 | [`lib.rs:420-467`](../desktop/src-tauri/src/lib.rs#L420-L467) | `setup_macos_app_menu` 内联调用 `app.on_menu_event` | 将 `app.on_menu_event` 拆出在 `setup()` 中**仅注册一次**；`apply_macos_app_menu(app, locale)` 改为幂等重建或更新 `App` / `Edit` / `Window` 子菜单及 `Quit inflow` 与常用 `PredefinedMenuItem` 文本（切换语言即时生效，不叠加上次监听器）。 |
| 4 个窗口原生标题 | [`tauri.conf.json:14-64`](../desktop/src-tauri/tauri.conf.json#L14-L64) | 静态中文标题（任务栏、Alt+Tab、macOS 窗口菜单可见） | `setup()` 与 `update_locale_settings` 遍历 `["main", "floating", "quick-search", "capture-overlay"]` 调用 `window.set_title(...)`。 |
| 系统文件 / 文件夹选择器 | [`commands/window.rs:253-258, 358, 422, 447`](../desktop/src-tauri/src/commands/window.rs#L253-L258) | Win32 `GetOpenFileNameW`（过滤器 + 标题）、`IFileOpenDialog` 与 macOS `NSOpenPanel` 硬编码中文 | `pick_files` / `pick_folder` 读取 `State<'_, LocaleManager>` 当前 `resolved` 并传入平台函数（注意 Windows `lpstrFilter` 保持双 `\0\0` 结尾 UTF-16）。 |
| Windows 资源管理器右键菜单 | [`context_menu.rs:20`](../desktop/src-tauri/src/context_menu.rs#L20) | `MENU_LABEL = "添加到信息流"` 常量 | 改为 `menu_label(locale)`（`添加到信息流` / `Save to inflow`）；键名 `InfoWorldAdd` **不变**；切换语言时若 `enabled == true` 且非 `Dev` / 未被 `INFOWORLD_DISABLE_CONTEXT_MENU=1` 禁用，重同步 3 处 `HKCU` 注册表默认值（仍禁止调用 `SHChangeNotify`）。 |
| macOS Finder 快速操作（`.workflow`） | [`macos_services.rs:14, 34-58, 241-266`](../desktop/src-tauri/src/macos_services.rs#L14-L25) | 目录名硬编码 `添加到信息流.workflow` | 切换语言或启用时，按当前 `locale` 写入目标 `.workflow`（`添加到信息流.workflow` / `Save to inflow.workflow`），并**主动清理另一语种的旧 `.workflow` 目录**（防止 Finder 出现重复两项）；`CFBundleIdentifier` 保持 `app.inflow.desktop.quick-action` 不变；`render_quick_action_info_plist(locale)` 同步更新 `CFBundleName` 与 `NSMenuItem.default`。 |
| 启动期 `stderr` 错误与单实例提示 | [`lib.rs:90-92, 331`](../desktop/src-tauri/src/lib.rs#L90-L92) | 硬编码中文 | 使用启动前加载的 `LocaleManager` / `locale::resolve_startup_locale()` 输出对应语种。 |
| 外部采集 Toast / 划词窗宽 | [`capture_ingress.rs:358-484`](../desktop/src-tauri/src/capture_ingress.rs#L358-L484)、[`capture_overlay.rs:25-28`](../desktop/src-tauri/src/capture_overlay.rs#L25-L28) | 中文 `title`/`message`；Toast `360.0`、划词固定 `264.0` 宽 | 附带结构化 `noticeKind` + `params`（见第 4.4 节）并按 `locale` 填充回退文案；Toast 保持 `360.0`（保留省略号裁切），划词模式宽度按 `locale` 取 `264.0` / `320.0`。 |
| 浏览器宿主清单描述 | [`browser_bridge.rs:22`](../desktop/src-tauri/src/browser_bridge.rs#L22) | `description` 为中文 | 随 `locale` 生成英文/中文 `description`（仅元信息，不影响 Native Messaging 通信）。 |

---

## 7. 浏览器扩展（`extensions/browser-clipper/`）

保持**零构建** MV3 形态，同时兼容 Chromium（Chrome / Edge / Brave / Chromium）与 Firefox 115+：

### 7.1 `_locales` 目录与回退对齐

```text
extensions/browser-clipper/
  _locales/
    en/messages.json       # 默认语种（default_locale = "en"）
    zh_CN/messages.json    # 简体中文源词典
    zh_TW/messages.json    # 由 zh_CN 同步（见下方说明）
    zh_HK/messages.json    # 由 zh_CN 同步（见下方说明）
```

> [!NOTE]
> Chrome/Firefox MV3 中，若缺少 `zh_TW` / `zh_HK`，繁体中文浏览器会直接回退到 `default_locale`（`en`）而非 `zh_CN`。在正式引入繁体中文翻译前，先通过脚本同步 `zh_TW` 与 `zh_HK` 副本（并在单测中校验一致），使扩展严格遵循「`zh-*` → 简体中文，其余 → 英文」的统一规则。

- **`manifest.json` 与 `manifest.firefox.json`**：
  - 增加 `"default_locale": "en"`；
  - `"name": "__MSG_extName__"`、`"description": "__MSG_extDescription__"`、`"action": { "default_title": "__MSG_extName__" }`；
  - **不动** Chromium `"key"` 与 Firefox `browser_specific_settings.gecko.id`。
- **`popup.html` / `popup.js`**：
  - 在 [`popup.html`](../extensions/browser-clipper/popup.html) 为静态文本添加 `data-i18n` 与 `data-i18n-attr`（如 `alt`），不引入任何内联脚本（满足 [`manifest.firefox.json:44`](../extensions/browser-clipper/manifest.firefox.json#L44) 的 `script-src 'self'` CSP）。
  - `popup.js` 启动时设置 `document.documentElement.lang = api.i18n.getUILanguage()` 并批量填充节点。
- **`background.js` / `lib/protocol.js`**：
  - 新增小型共享辅助 `extensions/browser-clipper/lib/i18n.js`：`msg(key, substitutions, fallback)`（优先 `api?.i18n?.getMessage`，在 Node.js `protocol.test.mjs` 无浏览器 API 环境下回退 `fallback`）。
  - 替换 [`background.js:641-655`](../extensions/browser-clipper/background.js#L641-L655) 三处右键菜单标题、系统通知文案、以及 `protocol.js` 的 17 行中文错误提示。
  - **与 `inflow native-host` 解耦**：扩展 [`crates/inflow-cli/src/cli/native_host.rs`](../crates/inflow-cli/src/cli/native_host.rs#L350-L420) 的 `NativeResponse`，增加可选 `messageKey`、`messageParams`（如 `captured_offline`、`image_deduplicated`、`captured_webpage`、`captured_text`、`error_invalid_request`、`error_frame_incomplete`、`error_frame_too_large`）；扩展优先按 `messageKey` 经 `chrome.i18n` 渲染通知（遵循浏览器语言，即使用户把桌面端切了另一种语言也保持扩展内部一致），仅在未知键或旧版宿主时回退 `response.message`。
- **打包链路核验**：仓库内全部 5 处复制逻辑（[`scripts/prepare-tauri-bundle.mjs:184-196`](../scripts/prepare-tauri-bundle.mjs#L184-L196)、[`scripts/prepare-tauri-bundle.ps1:361-371`](../scripts/prepare-tauri-bundle.ps1#L361-L371)、[`scripts/package-portable.ps1:75-85`](../scripts/package-portable.ps1#L75-L85)、[`browser_bridge.rs:247-270`](../desktop/src-tauri/src/browser_bridge.rs#L247-L270)、[`.github/workflows/release.yml:521-534`](../.github/workflows/release.yml#L521-L534)）均已**递归复制** `extensions/browser-clipper` 全部子目录（仅排除 `*.test.*` 与 `.DS_Store`），因此 `_locales/**` 会自动随包分发，无需改写复制逻辑（只需在 `build.rs` 补充 `rerun-if-changed` 提示并在 CI 抽查打包产物）。

---

## 8. 安装包（NSIS / WiX）与 macOS `Info.plist` 本地化

### 8.1 Windows NSIS（主安装包）与便携版

- **[`desktop/src-tauri/tauri.windows.conf.json`](../desktop/src-tauri/tauri.windows.conf.json#L22-L27)**：
  ```json
  "nsis": {
    "installMode": "currentUser",
    "languages": ["English", "SimpChinese"],
    "displayLanguageSelector": false,
    "installerIcon": "icons/icon.ico",
    "uninstallerIcon": "icons/icon.ico",
    "installerHooks": "windows/hooks.nsh"
  }
  ```
  - 将 `"English"` 排在首位：Tauri 2 NSIS 会自动匹配 Windows 系统 UI 语言，未命中时回退首位（`English`），与本方案 `system` 回退规则一致；`displayLanguageSelector: false` 保持静默/零额外弹窗体验（与 WebView2 `silent: true` 一致）。
  - [`windows/hooks.nsh`](../desktop/src-tauri/windows/hooks.nsh) 仅含注册表清理宏，无可见文本，无需改动。
  - *注*：若后续需要允许用户手动选安装语言，仅需将 `displayLanguageSelector` 切换为 `true`；实际 NSIS 多语匹配行为须在 Phase 5/6 构建真包后实机确认。
- **便携版说明（[`scripts/package-portable.ps1:88-95`](../scripts/package-portable.ps1#L88-L95)）**：将单一中文 `README.txt` 改为**英中双语** `README.txt`（英文在前、简体中文在后），并顺带修正第 93 行过时的「设置 → 语音」路径指引。

### 8.2 Windows WiX MSI 权衡

- WiX 3.x 单个 `.msi` 受限于单一 `ProductLanguage` 与代码页（`1252` vs `936`）：在 Tauri 2 中设置 `wix.language: ["en-US", "zh-CN"]` 会产出**两份独立 `.msi`**，而 [`release.yml:536-539`](../.github/workflows/release.yml#L536-L539) 与 [`PlatformAssets.msi`](../crates/inflow-updater/src/manifest.rs#L68) 当前均为**单文件契约**。
- **推荐策略**：WiX MSI 显式固定 `"language": "en-US"`（国际通用默认，不破坏单 `.msi` 发布与更新清单 schema v1），NSIS 作为 Windows 首选双语交互式安装包。若未来企业分发确需中文 MSI，再单独评估双 `.msi` 产物或 `MsiTran` MST 语言变换补丁。[`windows/uninstall-cleanup.wxs`](../desktop/src-tauri/windows/uninstall-cleanup.wxs) 无可见文案，保持不变。

### 8.3 macOS `.app` 包（`Info.plist` + `*.lproj`）

- **[`desktop/src-tauri/Info.plist`](../desktop/src-tauri/Info.plist)**：
  - 新增 `CFBundleDevelopmentRegion` = `en`、`LSHasLocalizedDisplayName` = `true`、`CFBundleLocalizations` = `["en", "zh-Hans"]`；
  - 将 5 条 TCC 目录权限说明（`NSDesktopFolderUsageDescription`、`NSDocumentsFolderUsageDescription`、`NSDownloadsFolderUsageDescription`、`NSRemovableVolumesUsageDescription`、`NSNetworkVolumesUsageDescription`）默认值改为英文；
  - 将 `NSServices[0].NSMenuItem.default` 改为 `"Save to inflow"`（与 `README.en.md` 对齐）。
- **新增资源目录**：
  ```text
  desktop/src-tauri/resources/
    en.lproj/
      InfoPlist.strings       # CFBundleDisplayName = "inflow"; 5 条英文 TCC 权限说明
      ServicesMenu.strings    # "Save to inflow" = "Save to inflow";
    zh-Hans.lproj/
      InfoPlist.strings       # CFBundleDisplayName = "信息流"; 5 条简体中文 TCC 权限说明
      ServicesMenu.strings    # "Save to inflow" = "添加到信息流";
  ```
  - *说明*：macOS LaunchServices / `pbs` 读取 `NSServices` 菜单译文时查找 **`ServicesMenu.strings`**（而非 `InfoPlist.strings`），键必须与 `Info.plist` 中 `NSMenuItem.default` 逐字一致。
  - *注*：若需覆盖 `zh-Hant`（`zh-TW`/`zh-HK`）系统下的 TCC 弹窗，可同步提供 `zh-Hant.lproj`（并加入 `CFBundleLocalizations`）；当前按现代 Apple 规范先提供 `en.lproj` 与 `zh-Hans.lproj`（并在已知限制中注明繁体 macOS 系统若首选语言列表不含 `zh-Hans` 时会由系统展示英文 TCC 弹窗，或按需增补 `zh-Hant.lproj` 副本）。
- **[`tauri.macos.conf.json`](../desktop/src-tauri/tauri.macos.conf.json#L12-L15) 与 [`build.rs`](../desktop/src-tauri/build.rs#L45-L66)**：
  - 在 `bundle.resources` 映射 `"resources/en.lproj": "en.lproj"` 与 `"resources/zh-Hans.lproj": "zh-Hans.lproj"`（确保落入 `inflow.app/Contents/Resources/`）；
  - 在 `build.rs` 登记 `cargo:rerun-if-changed`；
  - [`.github/workflows/release.yml:386`](../.github/workflows/release.yml#L386) 在打包完成后执行 `codesign --force --deep --sign - "$APP_PATH"`，新增 `.lproj` 会自动纳入签名。

---

## 9. `inflow` CLI 终端输出（`crates/inflow-cli/`）

### 9.1 语言解析优先级与全局参数

在 [`crates/inflow-cli/src/cli/args.rs:16-25`](../crates/inflow-cli/src/cli/args.rs#L16-L25) 的 `Cli` 结构体新增全局参数（与 `--data-dir`、`--json` 并列）：

```rust
/// Display language for CLI output (system, zh-CN, en)
#[arg(long, global = true, value_name = "LOCALE")]
pub(super) lang: Option<String>,
```

解析优先级（从高到低）：
1. `--lang`（非 `system` 时直接生效；非法值返回退出码 `2` 或 `4` 并列出合法取值 `system | zh-CN | en`）；
2. `INFOWORLD_LANG` 环境变量（非空且非 `system`）；
3. `LC_ALL` → `LC_MESSAGES` → `LANG`；
4. `inflow_core::preferred_ui_languages()`（Windows/macOS OS API）；
5. 回退 `Locale::En`。

打开 `IwCore` 后立即调用 `core.set_runtime_locale(locale)`，使 `inflow ask` / `inflow process` 在 `ai_output_language = follow_ui` 或语言中性内容下共享同一回退语言。

### 9.2 输出本地化与 `--json` / MCP 契约冻结

- **新建 `crates/inflow-cli/src/cli/messages.rs`**：集中管理 `present.rs`、[`contracts.rs:130`](../crates/inflow-cli/src/contracts.rs#L130)（`pending_job_hint`）与 `dispatch.rs` 错误输出的双语模板（零外部依赖，纯 `match locale`）。
- **`clap` 帮助文本**：在 `dispatch.rs` 调用 `try_get_matches_from` 之前轻扫参数与环境变量确定 `Locale`，动态覆盖 `Command` / 子命令的 `about` 与关键参数 `help`（不改变任何子命令名、长短参数名与 `ValueEnum` 取值）。
- **`--json` 稳定信封不变**：
  - `ok`、`data`、`error.code`、`error.operation`、`error.details` 键名、所有退出码（`0–5`）、枚举值及 RFC 3339 时间戳**永不翻译**；
  - `data.hint` 随 `locale` 输出（`zh-CN`: ``任务已保存，运行 `inflow process` 或启动桌面处理。``；`en`: ``Task saved. Run `inflow process` or launch the desktop app to process.``），两者均保留 `` `inflow process` `` 字面量，兼容 [`cli.rs:166-169`](../crates/inflow-cli/tests/cli.rs#L166-L169)。
- **MCP 协议保持英文**：`mcp_server.rs` 与 `mcp/tools.rs` 的工具名、JSON Schema 与英文 `description` 保持不变（供外部 LLM 消费）；`stdout` 仍仅输出协议帧。
- **现有集成测试兼容**：[`crates/inflow-cli/tests/cli.rs`](../crates/inflow-cli/tests/cli.rs#L469) 的进程内 `run_with_stdin()` 在未显式传入 `--lang` 时前置 `--lang en`（避免并行测试线程调用 `env::set_var` 竞态），真实二进制子进程用例显式注入 `INFOWORLD_LANG=en`；同时新增 `--lang zh-CN`、`--lang en`、`INFOWORLD_LANG` 覆盖、`--help` 与非法值（退出码 2）用例。

---

## 10. 分阶段实施路线与验证门禁

### 10.1 实施顺序（Phase 1–6）

| 阶段 | 核心交付 | 主要涉及文件 | 完成标志（Exit Criteria） |
| --- | --- | --- | --- |
| **Phase 1**<br/>共享底座与切换闭环 | `inflow-domain::locale`、`inflow-storage::platform::preferred_ui_languages`、`IwCore` `runtime_locale` + `app_metadata["language_settings"]`、`LocaleManager` + 2 条 command（`122 → 124`）+ `locale:changed`、`desktop/src/i18n/` 框架、4 窗口 `applyInitialLocale()`、`GeneralSettingsSection` 语言卡片、`setup.ts` 固定 `zh-CN` | `crates/inflow-{domain,storage,core}/`、`desktop/src-tauri/src/{locale.rs,lib.rs,commands/settings.rs}`、`desktop/src-tauri/tests/no_legacy_core.rs`、`desktop/src/{i18n,bridge,main,floating,quick-search,capture-overlay,test}/`、`GeneralSettingsSection.tsx`、`docs/desktop-contract.md` | 4 窗口与 `LocaleManager` 实时切换 `system / zh-CN / en`；`commandContract.test.ts` 与 `no_legacy_core.rs` 全绿；既有 64 个前端测试全绿；`ts-rs` 导出一致性通过；冷启动零 `localStorage` 写入。 |
| **Phase 2**<br/>前端四窗口全量迁移 | 按 B1–B5 五批提取全部 116 文件 / ~2,369 行中文文案与 21 处 `"zh-CN"`；完成 `OnboardingGuide` 第 1 页轻量切换；微调 `capture-overlay`、`floating`、侧栏与设置导航的英文排版 | `desktop/src/**`、`desktop/src/styles/`、`desktop/*.html`、`desktop/src/i18n/messages/{zh-CN,en}/` | 词典键集与占位符 100% 一致；硬编码中文静态守卫覆盖全部 5 个批次目录（仅放行显式注释/正则/规范分类键）；`typecheck` + `npm test` + `npm run build` 全绿。 |
| **Phase 3**<br/>核心文案、错误码与 AI 策略 | 100 个 `ErrorCode` + `details.reason` 补全与 `describeError`；9 分类 + 13 标签展示映射；`ItemSource.label_kind`；流水线/Whisper/Embedding 目录前端本地化；4 处 LLM 提示词语言指令；`presentation.rs`/`answer.rs`/`image_capture.rs`；非中文推荐 `bge-m3` 与 ASR `auto` 提示 | `crates/inflow-{core,pipeline,rag,parsing}/`、`desktop/src-tauri/src/`、`desktop/src/i18n/{errorText,catalogText}.ts`、`OnboardingDepsStep.tsx`、`EmbeddingSettingsSection.tsx` | 英文模式下触发常见错误、浏览分类、查看流水线设置/任务详情/模型目录无中文残留；`folder_synthesis` / `narrative` / `classification` / `agent` 提示词单测覆盖 4 档 `AiOutputLanguage`；`bge-small-zh-v1.5` `query_prefix` 断言未变。 |
| **Phase 4**<br/>原生壳与 `inflow` CLI | 托盘 4 项与 tooltip 热更新；macOS 菜单栏与单次监听去重；4 窗口原生标题；Win32/macOS 文件选择器；Windows HKCU 右键 & macOS `.workflow` 旧名清理；`inflow-updater` `errorCode` 与 `notesByLocale`；CLI `--lang` / `INFOWORLD_LANG` / `messages.rs` / `clap` 帮助 | `desktop/src-tauri/src/{tray,lib,context_menu,macos_services,browser_bridge,capture_ingress,capture_overlay,updater,commands/window}.rs`、`crates/inflow-updater/`、`crates/inflow-cli/` | 桌面切换语言后托盘、窗口标题、文件选择器、系统右键立即同步且无重复菜单/事件监听；CLI `cli.rs` 全绿并覆盖 `--lang zh-CN` / `en` / `INFOWORLD_LANG` / `--json`。 |
| **Phase 5**<br/>浏览器扩展与安装包 | `browser-clipper/_locales/{en,zh_CN,zh_TW,zh_HK}`、`manifest*.json`、`popup.*`、`background.js`、`protocol.js`、`native_host.rs` `messageKey`；NSIS `["English", "SimpChinese"]`、WiX `"en-US"`、便携版双语 `README.txt`；macOS `Info.plist` + `en.lproj`/`zh-Hans.lproj` | `extensions/browser-clipper/`、`crates/inflow-cli/src/cli/native_host.rs`、`desktop/src-tauri/{tauri.windows.conf.json,tauri.macos.conf.json,Info.plist,build.rs,resources/}`、`scripts/package-portable.ps1` | 扩展 `_locales` 键/占位符/Firefox CSP 校验通过；`zh_TW`/`zh_HK` 同步校验通过；双平台 `prepare-tauri-bundle` 与 `release.yml` 打包产物包含 `_locales` 与 `.lproj`。 |
| **Phase 6**<br/>门禁收口与实机验收 | 接入 CI 词典一致性与零新增硬编码中文门禁；`desktop/e2e` 锁定 `INFOWORLD_LANG=zh-CN` 并新增英文切换冒烟；Windows 10/11 与 macOS 14+ 实机 GUI/NSIS/TCC/右键/划词/扩展验收；同步全部模块文档与中英文 README | `.github/workflows/ci.yml`、`scripts/check.*`、`desktop/e2e/`、`docs/modules/*.md`、`docs/desktop-contract.md`、`README*.md` | 自动化门禁全绿；双平台实机验收清单勾选完成（无法本机执行的平台项在文档中如实标注「未验证」）。 |

### 10.2 自动化校验与回归门禁

1. **词典完整性测试（Vitest + Node 扩展测试）**：
   - `zh-CN` 与 `en` 键集合完全相等，无空字符串；
   - 同键的 `{placeholder}` 集合完全一致；
   - 浏览器扩展 `_locales/{en,zh_CN,zh_TW,zh_HK}/messages.json` 键集与占位符一致，且 `zh_TW` / `zh_HK` 暂与 `zh_CN` 一致。
2. **硬编码中文零回归守卫**：
   - Phase 2 起新增轻量扫描脚本（如 `scripts/check-i18n.mjs`）纳入 `desktop` `npm test` 或 `ci.yml`：扫描 `desktop/src/` 非测试、非 `i18n/messages/`、非 `generated/` 文件的非注释代码行；迁移期间使用**只减不增**的目录/文件豁免清单，Phase 2 完成后清空豁免清单（仅允许显式注释标注的规范分类键/标签键/多语正则如 `LABELED_SECRET_RE` 与 `MockDesktopBridge` 种子）。
3. **常规仓库门禁**：
   - Rust workspace：`cmd /c scripts\check.cmd`（Windows） / `bash ./scripts/check.sh`（macOS）；
   - `ts-rs` 与夹具一致性：`cargo test -p inflow-core --lib export --locked`；
   - 桌面 Rust：`cargo fmt --check`、`cargo clippy --all-targets --locked -- -D warnings`、`cargo test --locked`（含 `no_legacy_core.rs`）；
   - 前端：`npm --prefix desktop run typecheck`、`npm --prefix desktop test`、`npm --prefix desktop run build`；
   - 浏览器扩展：`node --test extensions/browser-clipper/*.test.mjs`。

### 10.3 双平台实机验收矩阵（2026-12-18）

| 类别 | 检查项 | 结果 | 实测依据 / 说明 |
| --- | --- | --- | --- |
| **自动化门禁（Windows 主机）** | 全仓 + 桌面 Rust + i18n/扩展统一门禁（`cmd /c scripts\check.cmd`） | ✅ 通过 | `rustfmt`、`clippy -D warnings`、`desktop/src-tauri`（`fmt`/`clippy`/4 suites **117 passed**，含 `locale::tests` 7/7 与 `no_legacy_core` 11/11）、workspace `cargo test`（**132 suites / 2249 passed / 0 failed / 5 ignored**）、`check-i18n.mjs`（**139 文件 / 0 违规**，含 4 份 HTML）、`sync-extension-locales.mjs --check` 通过、`protocol.test.mjs`（**11 passed / 0 failed**） |
| **自动化门禁（Windows 主机）** | 前端类型、词典与生产构建 | ✅ 通过 | `cargo test -p inflow-core --lib export --locked`（**2 passed**，161 生成文件）、`npm --prefix desktop run typecheck`、`check:i18n`（139 文件 / 0 违规）、`npm test`（**65 文件 / 672 passed / 0 failed**，含 `i18n.test.ts` 13 项与 `en` 无 CJK 校验）、`npm run build` exit 0、`desktop/e2e` `npm run check` exit 0 |
| **自动化门禁（脚本静态）** | 双平台检查脚本编码、语法与 CI 配置 | ✅ 通过 | `scripts/check.ps1` 保持 UTF-8 BOM（`EF BB BF`）且在 PowerShell 5.1 与 pwsh 7 AST 解析 0 错误；`scripts/check.sh` 与 `run.sh` 保持 LF 无 CR；`.github/workflows/ci.yml` PyYAML 校验通过；`scripts/package-portable.ps1` 双宿主 AST 0 错误 |
| **Windows 实机** | WebView2 四窗口热切换 E2E（`scripts\e2e-webview.cmd --scenario i18n-locale-switch`） | ✅ 通过 | 真实 debug `inflow-desktop.exe` + `INFOWORLD_LOCALE_CONFIG` 隔离：`target/e2e/report.json` `ok: true`、0 `consoleErrors`、0 `http404`；冷启动 `system`（`zh-CN`）只读不写 `inflow.locale` 与 `locale.json`；引导第 1 页与设置常规切换 `en` ↔ `system` 实时更新 4 窗口（`main`/`floating`/`capture-overlay`/`quick-search`）`<html lang>` 与 `document.title`；`locale.json` 原子落盘并可「恢复默认」；截图人工核对无溢出/无英文态中文 UI 残留 |
| **Windows 实机** | `inflow.exe` CLI 双语与 `--json` 契约 | ✅ 通过 | `target\debug\inflow.exe` 隔离目录实测：`--lang en/zh-CN --help`、`add-text`/`list`、`INFOWORLD_LANG=en/zh-CN --json`（信封键名与数值不变、`data.hint` 按语言输出）、非法 `--lang fr-FR` 退出码 `2` |
| **Windows 实机** | 扩展 `_locales` 与打包暂存（`prepare-tauri-bundle.ps1`） | ✅ 通过 | `desktop/src-tauri/binaries/browser-clipper/` 已刷新含 `_locales/{en,zh_CN,zh_TW,zh_HK}/messages.json` 与 `lib/i18n.js` 且不含 `*.test.*`；`package-portable.ps1` 双语 `README.txt` 源码与 AST 校验通过 |
| **Windows 实机（人工/外置条件）** | NSIS/WiX 安装向导语言匹配、便携包 zip 重打、真实 Chrome/Edge/Firefox 扩展、托盘/选择器/右键/划词手工交互 | ⏸️ **未验证** | 便携包 zip 重打因本机已有运行中的便携实例占用输出目录跳过；NSIS 安装器多语自动匹配、浏览器加载扩展剪藏、桌面托盘与 Explorer/文件选择器/划词胶囊人工视觉交互待在目标干净环境或手工验收 |
| **macOS 14+（无本机硬件）** | macOS 编译、`./scripts/check.sh`、`plutil`/`codesign`/TCC/`ServicesMenu`/Finder `.workflow`/WKWebView | ⏸️ **未验证** | 当前执行环境为 Windows x64，无法本机编译或运行 macOS 目标及 Xcode/Apple 框架相关实机项目 |
| **GitHub Actions 云端** | `ci.yml`（`windows-latest` + `macos-15`）与 `release.yml` 完整运行 | ⏸️ **未验证** | 工作流配置已校验 YAML 语法并在本地复现对应检查命令，实际远端 Runner 执行待推送触发验证 |

---

## 11. 风险、权衡与已知限制

| 风险 / 限制 | 影响说明 | 缓解措施 |
| --- | --- | --- |
| **既有用户库中已有中文 AI 摘要/叙事/3D 概览** | 切换到英文后，旧条目的已保存标题、AI 分类、摘要、文件夹解读不会自动翻译。 | 属于用户已落盘数据，遵循“不静默改写、不消耗意外 API 额度”；用户可对单条使用「重新分析」或手动编辑。 |
| **LLM 自由分类名与 9 个内置分类的并存** | 英文模式下 LLM 可能为新条目产出 `"Notes"`，与旧库规范键 `"笔记"`（展示为 `Notes`）并列显示。 | Phase 3 在 `semantic_classification` 提示词或提交后处理中，明确记录该行为并在侧栏区分或优先展示已知分类列表（`info_categories`）；若后续需要合并，另行设计显式别名表而不偷偷改写旧行。 |
| **WebView2 与 Windows 显示语言短暂偏差** | 首次 `system` 模式下，挂载前 `navigator.languages` 可能与 `GetUserPreferredUILanguages` 不一致（如区域设置差异）。 | 4 个窗口在 `tauri.conf.json` 初始为 `visible: false`，且挂载后 `hydrateLocaleFromBridge` 立即以 Rust 端结果校准；若需彻底消除极端首帧闪烁，可在 `App` 挂起主内容直至 `getLocaleSettings` 返回（本地 IPC `<5ms`）。 |
| **macOS 14+ TCC 弹窗与 Finder `.workflow` 缓存** | macOS 静态权限弹窗跟随系统语言而非应用内切换；修改 `.workflow` 后 Finder 偶发延迟刷新服务列表。 | `.lproj` 遵循系统语言为 Apple 平台标准行为；`.workflow` 变更后清理旧目录并在设置页提示“如 Finder 菜单未立即更新，请重新打开右键菜单或重启 Finder”。 |
| **WiX MSI 保持单语 `en-US`** | 中文 Windows 用户若选择 `.msi` 安装，安装向导界面为英文（安装后的应用本体仍自动跟随系统为中文）。 | 推荐普通用户使用双语 NSIS 安装包；保留单一 `.msi` 以不破坏 `update-manifest.json` schema v1。 |
| **测试断言与中文开发机差异** | `inflow-cli` 与前端单测若读取真实 OS/jsdom 语言，会随宿主机环境漂移。 | 前端 `setup.ts` 固定 `zh-CN`，CLI 测试辅助固定 `INFOWORLD_LANG=en`，E2E 隔离配置锁定 `zh-CN` 并独立补充英文冒烟用例。 |

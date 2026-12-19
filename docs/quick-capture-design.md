# 信息流 · inflow 全局快速采集设计方案

> 状态：Phase 1–5 代码与自动化测试已实施（2026-12-16；Windows 实机 GUI、macOS 14+ 编译/真机验收及 Phase 6 签名/商店依赖项待后续完成）
> 覆盖能力：全局划词弹出添加、浏览器右键图片添加、系统右键上下文添加
> 平台与顺序：Windows 10/11 优先（Phase 1–4），macOS 14+ 后置补齐（Phase 5），签名依赖项后续扩展（Phase 6）
> 约束前提：零数据库 schema 迁移、零常驻 sidecar、零新增第三方 workspace crate、遵守 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 静态守卫

---

## 1. 目标、已确认决策与现状约束

### 1.1 能力目标与已确认决策

本方案为信息流补齐三项桌面端外部快速采集入口，使所有外部采集与主窗口、全局搜索浮窗共用同一套进程内核心 [`IwCore`](../crates/inflow-core/src/core.rs) 事务、任务队列、OCR/嵌入/五阶段流水线与隐私安全边界：

1. **都默认开启（配合安全守卫）**：三项配置（`selection-capture.json`、`context-menu.json`、`browser-bridge.json`）在首次初始化时均默认 `enabled: true`，与现有 [`autostart.rs`](../desktop/src-tauri/src/autostart.rs) 和 [`hotkey.rs`](../desktop/src-tauri/src/hotkey.rs)（`quick-search.json`）保持一致；同时内置环境变量开关、`Dev` 模式防覆盖守卫、便携版自愈以及 macOS 权限/只读路径守卫（详见第 2–5 节与第 7 节）。
2. **包含 macOS 14+（放到最后阶段补齐）**：Windows 10/11 端到端链路在 Phase 1–4 优先落地并验收，macOS 14+ 原生适配（`flock` 启动锁、非激活浮窗 `NSPopUpMenuWindowLevel`、`NSServices`/Finder 快速操作、`NativeMessagingHosts`、`NSEvent` + `AXUIElement` 划词）统一安排在 **Phase 5**，需要代码签名或商店分发的能力安排在 **Phase 6**。
3. **浏览器扩展同时提供文本与网页右键**：在主入口右键图片「添加到信息流」之外，扩展同步提供极低成本的选中文字（附带 `pageUrl`/`pageTitle`）与当前网页右键采集入口。
4. **文档先行并在实施后同步**：设计先在 `docs/` 定稿，Phase 1–5 实施后同步更新 [`docs/desktop-contract.md`](./desktop-contract.md)、受影响 `docs/modules/*.md` 及根目录 [`README.md`](../README.md)。

### 1.2 必须尊重的 5 个仓库现状与缺口

| 编号 | 现状事实 / 缺口 | 位置 | 对本方案的约束与改造要求 |
| --- | --- | --- | --- |
| 1 | 缺少单实例转发机制 | [`desktop/src-tauri/src/lib.rs`](../desktop/src-tauri/src/lib.rs#L67-L76) | 第二个桌面进程遇 `ErrorCode::JobStateError` 直接 `std::process::exit(2)`；系统右键多选会并发拉起多个进程，必须先完成启动前单实例快速转发。 |
| 2 | 后台工人空闲休眠上限 `30s` | [`crates/inflow-jobs/src/worker.rs`](../crates/inflow-jobs/src/worker.rs#L72) | `DEFAULT_IDLE_POLL_CAP` 为 30 秒，且 [`db.rs`](../crates/inflow-storage/src/db.rs#L33-L34) 单写库带 `BUSY_TIMEOUT = 5000ms`；外部进程绝不能绕过运行中的桌面端直接写库，否则无法实时唤醒工人、刷新 UI 或弹窗反馈。 |
| 3 | 缺少无监控字节级图片写入接口 | [`crates/inflow-core/src/core.rs`](../crates/inflow-core/src/core.rs#L1173-L1355) | `capture_file` 必须传入磁盘文件路径并无条件写入 `watch_targets`（临时文件删后会被误标 `missing`）；`capture_url` 不带浏览器登录态 Cookie/Referer 且禁止私网，无法读取 `blob:`、`data:` 或防盗链图片。 |
| 4 | `SourceKind::Url` 被宽泛视作网页 | [`core.rs`](../crates/inflow-core/src/core.rs#L2316-L2320)、[`FormatContentViewer.tsx`](../desktop/src/components/presenters/FormatContentViewer.tsx#L192-L194)、[`MockDesktopBridge.ts`](../desktop/src/bridge/MockDesktopBridge.ts#L1969) | 这 3 处将所有 `source.kind == url` 一律按网页处理；若直接写入 `ItemType::Image + SourceKind::Url` 会导致详情渲染成网页视图或重新分析误入 `FetchWebpage`，需同步收敛判定条件。 |
| 5 | 静态守卫、冻结契约与未签名产物 | [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs#L255-L264)、[`tauri.windows.conf.json`](../desktop/src-tauri/tauri.windows.conf.json)、[`tauri.macos.conf.json`](../desktop/src-tauri/tauri.macos.conf.json) | `desktop/src-tauri/src/**` 严禁出现 `named_pipe`、`Command::new`、`std::process::Command` 等字面量；当前冻结 109 个 command（91 数据 + 18 纯窗口/壳，14 个模块）；主程序为 `inflow-desktop.exe`（与旁路 CLI `inflow.exe` 分离）；发布产物当前未签名（macOS `hardenedRuntime: false`）。 |

### 1.3 统一采集数据流

```mermaid
flowchart LR
  Sel["划词监听 (Windows UIA / macOS AX)"] --> Overlay["capture-overlay 浮窗 (非激活)"]
  Overlay -->|"confirm_selection_capture"| Core["inflow-desktop 进程内 IwCore"]

  Ext["浏览器扩展 (MV3)"] -->|"Native Messaging 4B+JSON 分片"| Host["inflow native-host"]
  Host -->|"桌面运行中: IFW1 鉴权帧"| Ingress["capture_ingress (127.0.0.1:0)"]
  Host -.->|"桌面未运行: 离线直写"| DirectCore["IwCore::open(None)"]

  WinCtx["Win 右键 (HKCU) / macOS 服务"] -->|"--capture-path 或 NSServices"| Ingress
  Ingress -->|"300ms 批量聚合"| Core

  Core -->|"notify_worker"| Worker["WorkerPool (OCR / 嵌入 / 流水线)"]
  Core -->|"library:mutated"| UI["main / quick-search 刷新"]
  Core -->|"不在前台时提示"| Overlay
```

---

## 2. 共享底座设计

### 2.1 核心图片采集 API 与限幅统一

#### 2.1.1 域限幅与解析器对齐

- 在 [`crates/inflow-domain/src/limits.rs`](../crates/inflow-domain/src/limits.rs) 新增以下单一事实来源常量（现有 `MAX_INPUT_BYTES = 5 MiB`、`MAX_TEXT_CHARS = 1_000_000`、[`asset_preview.rs`](../crates/inflow-core/src/asset_preview.rs#L38) 的 `MAX_THUMB_SOURCE_BYTES = 32 MiB` 与 [`fileDrop.ts`](../desktop/src/lib/fileDrop.ts#L5) 的 `MAX_DROP_FILES = 20` 保持不变）：
  - `MAX_IMAGE_INPUT_BYTES: usize = 20 * 1024 * 1024`（20 MiB，单张浏览器采集图片原始字节上限）
  - `MAX_CAPTURED_IMAGE_DIMENSION: u32 = 16_384`（防极端单边像素炸弹）
  - `MAX_CAPTURED_IMAGE_PIXELS: u64 = 64_000_000`（宽 × 高像素总上限，约 6400 万像素）
  - `MAX_INGRESS_FRAME_BYTES: usize = 24 * 1024 * 1024`（本地入口帧总长上限，覆盖 20 MiB 图片 + 元数据 JSON）
  - `MAX_CONTEXT_MENU_BATCH: usize = 64`（系统右键聚合单批路径处理上限）
- 同步调整 [`crates/inflow-parsing/src/contracts.rs`](../crates/inflow-parsing/src/contracts.rs)、[`crates/inflow-parsing/src/registry.rs`](../crates/inflow-parsing/src/registry.rs) 与 [`crates/inflow-parsing/src/handler.rs`](../crates/inflow-parsing/src/handler.rs)：在 `ParseInput::is_image()`（排除 `image/svg+xml`）、`ParserRegistry::{max_image_input_bytes, with_max_image_input_bytes}`（默认对齐 `limits::MAX_IMAGE_INPUT_BYTES`，即 20 MiB）与 `ParseHandler` 大小路由中为栅格图片分配独立 20 MiB 输入预算，防止 5–20 MiB 的高清网页图片保存成功后在 OCR 解析阶段触发 `input_too_large`。

#### 2.1.2 魔数校验复用与防畸形图片保护

- 将 [`crates/inflow-core/src/webpage.rs`](../crates/inflow-core/src/webpage.rs#L1498-L1517) 中私有的 `inspect_raster_image` 抽离为 `crates/inflow-core` 公共辅助（可置于 [`asset_preview.rs`](../crates/inflow-core/src/asset_preview.rs) 或独立子模块供 `webpage.rs` 与图片采集共用），并增加尺寸与总像素上限校验：
  - 通过 `image::guess_format` 按魔数严格识别 **`PNG / JPEG / WebP / GIF / BMP`** 五种安全栅格格式，完全忽略远端 `Content-Type` 或文件名后缀伪装。
  - 校验 `width >= 1 && height >= 1`、`width <= MAX_CAPTURED_IMAGE_DIMENSION`、`height <= MAX_CAPTURED_IMAGE_DIMENSION`、`u64::from(width) * u64::from(height) <= MAX_CAPTURED_IMAGE_PIXELS`，在解码缩略图或 OCR 前拦截像素炸弹。
  - 显式拒绝 `SVG`、`HTML`、`JS` 等可执行或文本格式输入（浏览器扩展侧会在 `OffscreenCanvas` 内预先将合法 SVG/AVIF 光栅化为 PNG）。

#### 2.1.3 核心用例：`capture_image_bytes` 与 `capture_image_url`

| 字段 / 类型 | 类型 | 说明与约束 |
| --- | --- | --- |
| `CaptureImageInput.bytes` | `Vec<u8>` | 原始图片字节（`1..=MAX_IMAGE_INPUT_BYTES`）；手写 `Debug` 脱敏为 `<bytes len=...>` |
| `CaptureImageInput.file_name` | `Option<String>` | 原始文件名（扩展可选，作为默认标题候选之一，最终按魔数规范化扩展名） |
| `CaptureImageInput.title` | `Option<String>` | 显式标题；缺省按优先级派生 |
| `CaptureImageInput.source_url` | `Option<String>` | 所在页面 URL（如 `pageUrl`）；仅有效 `http://`/`https://` 才写入 `SourceKind::Url` |
| `CaptureImageInput.image_url` | `Option<String>` | 图片自身 URL（`blob:` / `data:` / `http(s):`）；仅存入 `source.metadata_json` 供溯源 |
| `CaptureImageInput.alt_text` | `Option<String>` | 图片 `alt` / `title` 属性摘要 |
| `CaptureImageInput.security_level` | `Option<SecurityLevel>` | 缺省 `Normal`，拒绝 `Secret`（`secret_not_supported`） |
| `CaptureImageInput.cloud_policy` | `Option<CloudPolicy>` | 普通条目缺省 `CloudAllowed`，`Private` 强制且只允许 `LocalOnly` |
| `CaptureImageInput.source_app` | `Option<String>` | 如 `"browser_extension"`、`"macos_service"` |
| `CaptureImageInput.metadata` | `Option<JsonMap>` | 附加 `pageTitle`、`browser` 等结构化对象字段 |
| `CaptureImageInput.enqueue_parse` | `bool` | 桌面采集固定 `true`（入队 `ParseDocument`） |
| `CaptureImageResult` | `{ item, job_id, deduplicated }` | 去重命中时返回已有 `item`、`job_id: None`、`deduplicated: true` |

执行不变量：
1. **先对象库、后单事务写库**：调用 [`ObjectStore::put_bytes`](../crates/inflow-storage/src/objects.rs#L182) 写入 `<data_dir>/objects/ab/cd/<sha256>`，利用内容寻址自动完成物理字节去重。
2. **逻辑去重**：在 [`crates/inflow-storage/src/repositories.rs`](../crates/inflow-storage/src/repositories.rs) 新增 `find_active_managed_image_by_sha256(conn, sha256, source_url, security_level)`；写入前先计算内存字节 SHA-256 并在写事务内加 `security_level` 条件复查未软删、相同 `sha256` 与相同规范化 `source_url`（或同为空）的 `ItemType::Image + StorageMode::Managed` 条目，防止 `normal`/`private` 跨安全级别误去重或并发重复写。图片分类显式按 `SourceKind::File` 归为 `"图片"`，并由 `asset_preview::captured_image_decode_limits()` 统一限幅解码、`webpage.rs` 对每跳 HTTP 请求通过 `resolve_to_addrs` 绑定已校验解析 IP 防止 DNS 重绑定。
3. **无监控写入与安全来源映射**：单事务写入 `ItemType::Image`、`ItemFormat::Image`、`StorageMode::Managed` 与首个 `Revision`，**绝不写入 `watch_targets`**。来源行规则：
   - 存在有效 HTTP(S) `source_url`（或 `source_url` 缺失而 `image_url` 为有效 HTTP(S)）时：写入 `SourceKind::Url`（`uri_or_path` 为规范化后的 HTTP(S) URL），保留 [`ItemDetail.tsx`](../desktop/src/components/ItemDetail.tsx#L1015-L1030) 与 [`open_item_url`](../desktop/src-tauri/src/commands/folder.rs#L148-L158) 的回跳能力；
   - 来源为 `data:` / `blob:` 或无 HTTP(S) URL 时：绝不将 `data:`/`blob:` 写入 `SourceKind::Url`，改记为 `SourceKind::File` 并使用合成标识 `inline-image:<item_id>` 满足 `Source::from_parts` 非空约束；`core.rs::item_source` 会过滤该 `inline-image:` 合成标识而不暴露给 `ItemSource.location`，[`resolve_item_location`](../crates/inflow-core/src/folder.rs#L1091) 会自然回落至 `assets` 的 `object_key` 供「打开/定位」。
   - `imageUrl`、`pageUrl`、`pageTitle`、`altText`、`browser` 等字段统一写入 `source.metadata_json`。
4. **默认标题派生优先级**：显式 `title` → 清洗后的 `alt_text` → 清洗后的 `file_name`（去重名占位符）→ `page_title` → `网页图片 YYYY-MM-DD HH-mm.<ext>`。
5. **URL 回退用例**：`IwCore::capture_image_url(CaptureImageUrlInput)` 供扩展因权限/CORS 无法直读像素时回退，复用 [`ReqwestWebpageTransport::fetch`](../crates/inflow-core/src/webpage.rs#L184)（携带完整 SSRF 拦截与 5 跳重定向检查）下载字节（上限 `MAX_IMAGE_INPUT_BYTES`），通过同一套 `inspect_raster_image` 校验后转入 `capture_image_bytes`。

#### 2.1.4 `SourceKind::Url` 与 `item_source` 边界修正

- **收敛 3 处 `is_webpage` 误判**：
  1. [`core.rs`](../crates/inflow-core/src/core.rs#L2316-L2320)（`reanalyze_item`）：判定条件改为 `item.primary_type() == ItemType::Webpage || (sources.iter().any(|s| s.kind() == SourceKind::Url) && !has_managed_asset)`，使带 `SourceKind::Url` 的托管图片走 `ParseDocument`（重跑 OCR → 嵌入 → 流水线）而不是 `FetchWebpage`。
  2. [`FormatContentViewer.tsx`](../desktop/src/components/presenters/FormatContentViewer.tsx#L192-L194)：`isWebpageItem` 收敛为 `!item.hasSecret && item.primaryType === "webpage"`，使 `ItemType::Image` 使用原生图片预览器而非网页双栏阅读视图，同时不影响 `ItemDetail.tsx` 来源区显示原始 URL 与跳转按钮。
  3. [`MockDesktopBridge.ts`](../desktop/src/bridge/MockDesktopBridge.ts#L1969)：同步收敛 `isWebpage` 与 `reanalyzeItem` Mock 分支，确保前后端契约一致。
- **友好来源文案（[`core.rs`](../crates/inflow-core/src/core.rs#L3555-L3598)）**：`item_source` 在 `source_app == None` 时严格保持 `"手动输入"` 不变；当 `source_app` 分别为 `"selection_popup"`、`"browser_extension"`、`"os_context_menu"`、`"macos_service"` 时映射为 `"划词添加"`、`"浏览器扩展"`、`"系统右键菜单"`、`"系统服务"`（对 `SourceKind::Text` / `File` / `Folder` 等展示友好来源描述）。

---

### 2.2 单实例与本地鉴权入口（`ingress`）

为规避 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs#L255-L264) 的禁用字面量且实现跨平台零弹窗通信，采用**纯本地回环 TCP（`127.0.0.1:0`）+ 独立非 HTTP 二进制魔数 + 32 字节随机令牌**协议，模块拆分为核心侧与桌面壳侧：

- **公共协议层**：`crates/inflow-core/src/ingress.rs`（`inflow-core` 与 `inflow-cli` 共用；[`crates/inflow-core/Cargo.toml`](../crates/inflow-core/Cargo.toml) 继承根 `Cargo.toml` 已有的 `ring.workspace = true`，用于 `ring::rand::SystemRandom` 与 `ring::hmac::{sign, verify}` 恒定时间 `HMAC_SHA256` 令牌校验）。
- **桌面壳接入层**：`desktop/src-tauri/src/capture_ingress.rs`。

#### 2.2.1 发现文件与二进制帧协议

- **发现文件**：桌面端在 `setup()` 中于 `IwCore::open` 与 `start_worker` 成功之后绑定 `127.0.0.1:0`（只监听回环地址，不触发 Windows 防火墙公用/专用网络弹窗），并原子写入 `<data_dir>/tmp/desktop-ingress.json`：
  ```json
  {
    "version": 1,
    "pid": 12345,
    "port": 54321,
    "tokenHex": "<64-hex-chars>",
    "dataDirHash": "<sha256-prefix-16-hex>"
  }
  ```
  - Windows 继承 `<data_dir>` 的严格 ACL（仅当前用户 + `SYSTEM`）；macOS 显式设文件权限 `0600`。
  - `dataDirHash` 隔离使用 `INFOWORLD_DATA_DIR` 的测试/开发实例与用户主库。
  - `RunEvent::Exit` 时删除该发现文件；若上次进程异常崩溃遗留旧文件，新客户端连接失败或令牌校验不匹配会自动判定失效。
- **非 HTTP 二进制帧格式**：
  - 请求/响应格式：`magic("IFW1", 4B) + token(32B) + json_len(u32 LE) + bin_len(u32 LE) + json(UTF-8) + bin(原始字节)`，校验 `json_len + bin_len <= MAX_INGRESS_FRAME_BYTES`（24 MiB）。
  - **安全优势**：首 4 字节若不是 `"IFW1"` 则立即断开 TCP 连接，浏览器任意页面发起的 HTTP Fetch / XHR / Form / WebSocket / DNS Rebinding 攻击在第一帧即被拒绝；同时图片原始字节走 `bin` 负载段，从 `inflow native-host` 到 `inflow-desktop` **零 Base64 膨胀**。
- **消息类型**：
  - 请求枚举：`Ping`、`ShowMain { itemId? }`、`CapturePaths { paths, sourceApp }`、`CaptureText(CaptureTextInput)`、`CaptureUrl(CaptureUrlInput)`、`CaptureImage { meta: CaptureImageMeta, /* 字节随 bin 段传输 */ }`、`CaptureImageUrl(CaptureImageUrlInput)`。
  - 响应枚举：`Pong { pid }`、`Ok { message, itemId?, deduplicated, count }`、`Err { code, message }`。

#### 2.2.2 启动前单实例转发与并发防竞态

```mermaid
flowchart TD
  Start["inflow-desktop 启动 (解析 args_os)"] --> Lock["获取按用户临时目录排他锁文件 StartupLock (inflow-desktop-init-hash.lock, 支持受限环境回退目录)"]
  Lock --> Probe{"desktop-ingress.json 可连通?"}
  Probe -->|"是 (已运行实例)"| Send["发送 CapturePaths 或 ShowMain"]
  Send --> WaitAck["收到 Ok 并 exit(0) (约 5-15ms, 不起 WebView2)"]
  Probe -->|"否 (冷启动)"| Boot["初始化 IwCore + start_worker + 启动 ingress 监听"]
  Boot --> Unlock["释放启动互斥锁 (并发右击实例立即进入转发)"]
  Unlock --> Own{"携带 --capture-path?"}
  Own -->|"是"| Silent["托盘静默模式入队自身路径并弹轻提示"]
  Own -->|"否"| Normal["按 --autostart 策略显窗或驻留托盘"]
```

- **修复既有双开体验**：此前双击第二个 `inflow-desktop.exe` 会触发 `JobStateError` 后 `exit(2)` 报错退出；接入单实例转发后，无参启动直接发送 `ShowMain` 唤起已有主窗口并 `exit(0)`。
- **冷启动静默规则**：当桌面未运行且通过右键 `--capture-path` 拉起时，视作后台快速采集启动（不弹出庞大的主窗口），完成采集后在右下角 `capture-overlay` 给出轻提示，点击「查看」才拉起主窗口并定位该条目。

#### 2.2.3 右键批量聚合与反馈分发

- Explorer 对多个选中文件会并行启动多个进程分别发送 `CapturePaths`。`capture_ingress.rs` 使用 **`300ms` 滑动防抖窗口（硬上限 `1000ms`）** 聚合同批路径：
  - 按规范化绝对路径去重，单批上限 `MAX_CONTEXT_MENU_BATCH = 64`。
  - 在单个 `spawn_blocking` 任务中依次调用 [`core.capture_path`](../crates/inflow-core/src/folder.rs#L610)（`source_app = Some("os_context_menu")`），单条失败不阻断同批其余路径。
  - 全部处理完后向 `main` 与 `quick-search` 发射 Tauri 事件 `library:mutated`（复用 [`App.tsx`](../desktop/src/app/App.tsx#L226-L236) 既有刷新链路刷新列表、分类与当前搜索页）。
  - 反馈路由：若 `main` 窗口当前可见且持有焦点，直接复用到主窗口内现有 [`CaptureToast`](../desktop/src/components/CaptureToast.tsx)；否则通过共享非激活浮窗 `capture-overlay` 在桌面右下角展示单条汇总轻提示（含「查看」按钮）。

---

### 2.3 共享非激活浮窗（`capture-overlay`）

为节省 WebView2 内存与启动开销，划词动作条与桌面右下角采集轻提示**共用同一个预热透明窗口 `capture-overlay`**（全应用仅新增 **1 个** WebView）：

- **窗口配置**：在 [`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json)、[`vite.config.ts`](../desktop/vite.config.ts) 与新增最小权限 `desktop/src-tauri/capabilities/capture-overlay.json`（仅允许 `core:event:allow-listen` 与 `core:event:allow-unlisten`）中声明 `capture-overlay.html`：
  - `decorations: false`、`transparent: true`、`alwaysOnTop: true`、`skipTaskbar: true`、`shadow: false`、`resizable: false`、`focus: false`、`focusable: false`、`acceptFirstMouse: true`、`visible: false`；前端按 `seq` 绑定槽位 `key`、`activeSeqRef` 防过期悬停回调并在所有交互按钮与 Toast 槽位拦截 `onMouseDown` `preventDefault()`。
  - 前端样式自动监听并同步主窗口的浅色「暖雾」/ 深色「石墨」主题（复用 [`theme.ts`](../desktop/src/lib/theme.ts) 的 `localStorage` 与 `storage` 事件）。
- **绝不抢夺宿主窗口焦点**：
  - **Windows（Phase 1/4）**：在窗口初始化时追加扩展样式 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`；显窗一律使用 `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` 与 `SetWindowPos(..., SWP_NOACTIVATE)`；通过窗口子类回调拦截 `WM_MOUSEACTIVATE` 返回 `MA_NOACTIVATE`。若实机测试发现部分 WebView2/Chromium 版本在未激活窗口上拒绝触发 DOM `click`，则在鼠标按下前记录 `prev_hwnd = GetForegroundWindow()`，短暂放行点击并在命令执行后立即切回 `prev_hwnd`（点击「查看」跳转主窗口除外）。
  - **macOS（Phase 5，Option A 保留 `TaoWindow`）**：显式**不**将 `TaoWindow` cast 为 `NSPanel`（`objc2 0.6.5` `AnyObject::set_class` 要求严格等大小且 `TaoWindow` 与 `NSPanel` 为同级子类、`TaoWindowDelegate` 直接解引用 `TaoWindow` ivars），保留 `TaoWindow` 并启用 `"focus": false, "focusable": false, "acceptFirstMouse": true`、配置 `NSWindowCollectionBehavior::{CanJoinAllSpaces, FullScreenAuxiliary, Stationary, IgnoresCycle}`、`setHidesOnDeactivate(false)` 与 `NSPopUpMenuWindowLevel`、`orderFrontRegardless()` 显窗；工作区监听忽略自身 PID 激活事件，同时记录 `active_source_pid`，在确认采集或非「查看主窗口」关闭后自动将焦点还给原宿主应用。
- **工作区定位与防遮挡**：统一由 [`quick_search.rs`](../desktop/src-tauri/src/quick_search.rs) 提供 Windows `rcWork` 与 macOS `NSScreen` Cocoa 坐标的多屏 `resolve_monitor_for_point` 解析，配合锁同步的 `OVERLAY_VISIBLE` / `OVERLAY_RECT_*` 与 `seq`/`token` 校验：
  - **`toast` 模式**：锚定当前显示器工作区右下角（距底/右边缘各留 `16px` 逻辑间距）。
  - **`selection` 模式**：默认锚定在鼠标抬起坐标下方 `12px` 逻辑像素处并水平居中于光标；若底部将超出工作区（靠近任务栏/Dock），自动翻转到光标上方 `12px`，左右始终钳制在当前屏幕 `WorkArea` 内。

---

## 3. 功能一：划词获取选中文字与弹出「添加为信息」

### 3.1 配置契约与生命周期

- 配置文件 `<app_config_dir>/selection-capture.json`（原子写入，损坏自动回退默认值；与 `quick-search.json` / `autostart.json` 同结构）：
  ```json
  {
    "version": 1,
    "enabled": true,
    "triggerMode": "auto",
    "hotkey": "Alt+Shift+S",
    "clipboardFallback": true,
    "ignoreFullscreen": true,
    "minChars": 1,
    "autoHideMs": 5000,
    "excludedApps": [
      "1password.exe",
      "keepass.exe",
      "keepassxc.exe",
      "bitwarden.exe",
      "enpass.exe",
      "lastpass.exe",
      "1password",
      "keepassxc",
      "bitwarden"
    ]
  }
  ```
- **字段语义**：
  - `enabled`：默认 `true`（环境变量 `INFOWORLD_DISABLE_SELECTION_CAPTURE=1` 可强制跳过启动挂钩，供 E2E 与自动化测试使用）。
  - `triggerMode`：`"auto"`（划词拖拽/双三击自动弹出）| `"modifier_alt"`（按住 `Alt`/`Option` 划词时弹出）| `"hotkey_only"`（仅按全局快捷键读取当前选中并弹出）。
  - `hotkey`：全局划词快捷键（默认 `Alt+Shift+S`）。需将 [`hotkey.rs`](../desktop/src-tauri/src/hotkey.rs) 的双槽位热键服务重构为支持多热键 ID（如 `QUICK_SEARCH`、`SELECTION_CAPTURE`），Windows 共用同一条 `iw-global-hotkey` 消息线程（`WM_HOTKEY` 按 `wParam` 分发），macOS 共用同一个 Carbon 事件处理器。
  - `clipboardFallback`：默认 `true`，仅作为非终端应用的 Tier 2 回退；设置页透明告知机理并支持一键关闭。
  - `ignoreFullscreen`：默认 `true`，全屏游戏、PPT 演示或视频播放时静默抑制。
- **托盘快捷控制**：在 [`tray.rs`](../desktop/src-tauri/src/tray.rs) 系统托盘右键菜单新增可勾选菜单项 **「划词添加」**，用户可随时单手暂停/恢复，同步持久化到 `selection-capture.json`。

### 3.2 鼠标手势监听与安全过滤

- **Windows（Phase 4）**：仅在 `enabled && triggerMode != "hotkey_only"` 时在独立 OS 线程安装 `SetWindowsHookExW(WH_MOUSE_LL)`；关闭或切换为 `hotkey_only` 时立即 `UnhookWindowsHookEx` 卸载钩子。
  - **关键时延红线**：低级鼠标/键盘钩子回调内禁止任何 I/O、COM、UIA、剪贴板或加锁等待，仅向有界通道 `sync_channel(64)` 执行 `try_send` 后立刻 `CallNextHookEx`（严格 `< 1ms`，防止触发 Windows `LowLevelHooksTimeout` 导致被系统静默摘钩）。鼠标事件记录时间戳/坐标；键盘事件仅在划词胶囊可见时转发非注入 keydown 活动，忽略模拟输入且不读取键码，用于源应用键盘取消。
- **macOS（Phase 5）**：受 TCC「辅助功能（Accessibility）」权限约束；启动时检查 `AXIsProcessTrusted()`（**绝不在冷启动自动弹出系统授权弹窗**）。即使 `enabled = true`，在未获授权前不挂载全局监听与 `AXUIElement` 路径，而是在托盘菜单标示状态并在设置页展示「等待辅助功能权限」提示与「前往系统设置授权」按钮；一旦授权即挂载 `NSEvent::addGlobalMonitorForEventsMatchingMask` 监听左键按下/抬起。
- **有效划词手势判定**：
  - 左键拖拽逻辑距离 `>= 8px` 且按下至抬起时长在 `40ms..=3000ms` 之间；或系统双击时间阈值内的连续双击/三击（覆写单词/整行选中）。
- **前置强制忽略条件（命中任一即放弃，不触发 Tier 1/2）**：
  1. 目标窗口属于 `inflow-desktop` 自身 PID（信息流内部自有搜索与正文选区，不干扰应用内复制）；
  2. 按下与抬起不在同一顶层窗口（排除窗口拖动误判）；
  3. 鼠标命中非客户区（`WM_NCHITTEST != HTCLIENT`，排除拖动标题栏、调整边框或拖动滚动条）；
  4. 全屏或独占演示状态（Windows 检查 `SHQueryUserNotificationState` 为 `QUNS_BUSY`/`QUNS_RUNNING_D3D_FULL_SCREEN`/`QUNS_PRESENTATION_MODE`；macOS 检查前台窗口全屏覆盖）；
  5. 抬起或拖拽过程按住了 `Ctrl`、`Win` 或 `Cmd`（`Shift` 放行，以正常支持 `Shift+Click` 扩展选区）；
  6. 前台进程命中 `excludedApps`（内置主流密码管理器，用户亦可在胶囊菜单「在此应用中禁用」一键追加）；
  7. 聚焦控件为密码框（Windows UIA `CurrentIsPassword` 或 Win32 `ES_PASSWORD`；macOS `AXSecureTextField` 或 `IsSecureEventInputEnabled()` 返回 `true`）。

### 3.3 两级选中文本提取策略

| 平台 | Tier 1：零副作用首选（不碰剪贴板、不发模拟按键） | Tier 2：受控回退（覆盖 Chrome / Electron / 微信等未暴露文本树的控件） |
| --- | --- | --- |
| **Windows** | 经 `GetDpiForMonitor`/`GetDpiForWindow` 换算像素坐标，通过 `IUIAutomation::GetFocusedElement`（核对 `CurrentProcessId == target_pid` 且 `CurrentIsPassword == false`，失败回退 `ElementFromPoint`）读取 `IUIAutomationTextPattern::GetSelection`；对传统 Win32 `Edit`（`IsWindowUnicode` + `EM_GETPASSWORDCHAR == 0` + UTF-16 代理对边界对齐）通过 `SendMessageTimeoutW(EM_GETSEL, 100ms)` 兜底。 | 仅在满足全部守卫时执行：<br>1. `clipboardFallback == true` 且非 29 项 **终端黑名单**（校验窗口句柄及焦点控件类名，含 `cmd.exe`、`powershell.exe`、`pwsh.exe`、`windowsterminal.exe`、`wt.exe`、`mintty.exe`、`putty.exe`、`alacritty.exe`、`wezterm-gui.exe`、`kitty.exe` 等）；<br>2. 当前光标为 `IDC_IBEAM` 且无鼠标按键按下；<br>3. 等待 500ms 释放仅划词修饰键且前台窗口 PID 匹配；<br>4. 目标窗口非管理员权限，检查 `GetOpenClipboardWindow` 空闲并备份非合成剪贴板格式（跳过 `CF_BITMAP`/`CF_PALETTE`/`CF_METAFILEPICT`/`CF_ENHMETAFILE`/`DataObject`/`Ole Private Data`，超 16 MiB 或延迟渲染则放弃）→ `SendInput(Ctrl+C)` → 轮询最多 250ms 等待序列号递增后读取 `CF_UNICODETEXT` → 校验序列号再 `EmptyClipboard` 原样恢复快照并附带 `Win+V` 隐私标志。 |
| **macOS**（Phase 5） | 包裹 `autoreleasepool`，经 `AXUIElementCopyElementAtPosition` + `CFHash` 区分客户区与 `AXParent` 非客户区、`AXUIElementCreateSystemWide` → `kAXFocusedUIElementAttribute`（校验 PID 与非 `AXSecureTextField`）读取 `kAXSelectedTextAttribute`；工作区点击同时排除命中 `capture-overlay` 自身矩形。 | 仅在 `clipboardFallback == true`、非终端黑名单、无残余修饰键、等待 500ms 释放且 `NSCursor::currentSystemCursor` TIFF 字节匹配 `IBeamCursor`/`IBeamCursorForVerticalLayout` 时执行：在主线程对 `NSPasteboardItem` 多条目做完整类型快照与恢复（写入 `TransientType`/`AutoGeneratedType`）→ `CGEvent` `Cmd+C` → 最多等待 250ms 读取纯文本 → 还原剪贴板原状。 |

> 重复弹窗隔离策略：浏览器内嵌内容脚本在 Phase 1–5 不注入划词悬浮球，由桌面端划词统一承载；若用户在浏览器中需要保留 `pageUrl`/`pageTitle` 元数据，可通过第 4 节的浏览器右键菜单「添加到信息流」完成。后续若增加扩展侧划词，将通过配置同步自动屏蔽桌面端对浏览器进程的重复响应。

### 3.4 浮窗交互与隐私边界

- **全文零跨进程复制，仅驻留 Rust 内存**：提取的完整选中文本（最长可达 `MAX_TEXT_CHARS = 1_000_000`）以单调递增 `token: u64` 仅缓存在 `SelectionCaptureManager` 内存中，不写入磁盘、不进日志，也不发送给 WebView。前端 `capture-overlay` 仅收到：`{ mode: "selection", token, previewText, charCount, detectedKind, sourceAppName }`（`previewText` 截断至 `<= 80` 字符）。
- **智能动作标签**：若选中内容经 [`inflow_parsing::webpage::extract_text_links`](../crates/inflow-parsing/src/webpage.rs) 判定为单一独立 HTTP(S) 链接或无协议域名，主按钮文案显示 **「添加网页」**；否则显示 **「添加为信息」**。
- **胶囊操作**：
  - 主按钮 **「添加为信息 / 添加网页」**：调用 `confirm_selection_capture(token, cloudPolicy?)`（单次 `run_core_blocking` 委托 `IwCore::desktop_capture_text`，携带 `source_app: Some("selection_popup")` 与 `metadata: { sourceProcess }`）。
  - 折叠菜单 **`···`**：提供 **「仅本地保存」**（强制 `cloudPolicy: "local_only"` 采集该条）与 **「在此应用中禁用」**（调用 `exclude_selection_app(processName)` 写入 `excludedApps` 并立即收起）。
  - 采集成功后胶囊原地切换为 **`✓ 已添加 · 查看`**（`1.5s` 自动淡出；点击「查看」唤醒主窗口并打开对应条目详情）。
- **即时收起与内存清理**：以下任一事件发生时立即隐藏 `capture-overlay` 并清零/释放暂存文本：`capture-overlay` 外部鼠标点击、外部滚轮滚动、前台窗口切换（Windows `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` / macOS `NSWorkspaceDidActivateApplicationNotification`）、新选区触发、源应用键盘活动（含 `Esc`；Windows 仅在胶囊可见时转发非注入 keydown，不读取键码），或 `autoHideMs` 超时（鼠标悬停于胶囊上时暂停倒计时）。原生窗口隐藏前先启用鼠标穿透，下一次显示前恢复交互，避免 WebView 清空后透明窗口仍截获点击。

---

## 4. 功能二：右键浏览器图片添加为信息

浏览器进程与网页内容均运行在沙箱内，且常见图片可能依赖 Cookie 登录态、特定 `Referer` 防盗链、页面内存 `blob:` URL 或动态 `canvas`/`data:` 数据，无法仅靠外部程序读取网址下载。因此采用 **「轻量零构建 MV3 浏览器扩展 + 既有 `inflow` CLI 原生消息宿主」** 方案。

### 4.1 浏览器扩展架构（`extensions/browser-clipper/`）

采用纯原生 ES Module JavaScript + HTML + CSS（**零 webpack/vite/bundler 构建步骤**，打包脚本直接复制或压为 ZIP），结构如下：

```text
extensions/browser-clipper/
  manifest.json            # Chromium MV3 (Chrome / Edge / Brave / Arc / Vivaldi)，含固定 RSA "key" 以锁定确定性扩展 ID
  manifest.firefox.json    # Firefox MV3，含 browser_specific_settings.gecko.id = "clipper@inflow.app"
  background.js            # Service Worker / Background：右键菜单、三级取图、AVIF/SVG 转码协调、Native Messaging 分片上传
  offscreen.html           # Chromium Offscreen Document (AVIF/SVG -> PNG 光栅化)
  offscreen.js
  popup.html               # 扩展弹出页：连接状态检测、一键采集当前页/剪贴
  popup.js
  icons/                   # 复用 desktop/src-tauri/icons/icon.svg 导出的 16/32/48/128 PNG
```

- **最小权限与右键菜单**：
  - 声明权限：`contextMenus`、`nativeMessaging`、`scripting`、`activeTab`、`notifications`、`offscreen`（仅 Chromium Manifest），以及 `host_permissions: ["http://*/*", "https://*/*"]`（用于携带站点 Cookie 与 `Referer` 抓取跨 CDN 图床图片，避免对每张图片所在 CDN 域名弹出权限询问；未来上架 Chrome/Edge 商店若需精简可切换为 `optional_host_permissions`）。
  - 注册右键菜单项：
    1. `contexts: ["image"]`：**「添加图片到信息流」**（核心功能）；
    2. `contexts: ["selection"]`：**「添加选中文字到信息流」**（自动附带 `pageUrl` 与 `pageTitle`）；
    3. `contexts: ["page"]`：**「收藏当前网页到信息流」**。
- *Safari 说明*：Safari Web Extension 需要独立 Xcode App Extension 工程及 Apple Developer ID 签名，当前仓库未包含 Xcode 工程且尚未购买证书，统一放到 **Phase 6**。

### 4.2 三级图片获取与规范化管线

`background.js` 收到图片右键回调 `(info, tab)` 后按以下顺序解析真实像素字节（上限 `20 MiB`）：

1. **`data:image/...` 内联数据**：直接解码 Base64/URL 编码字节流，无需网络请求。
2. **`blob:` 内存对象 URL**：通过 `chrome.scripting.executeScript({ target: { tabId: tab.id, frameIds: [info.frameId] }, ... })` 在目标图片所属 frame 的页面上下文内执行 `fetch(info.srcUrl)` 并返回字节，同时顺带提取对应 `<img>` 的 `alt` 与 `title` 属性。
3. **常规 `http://` / `https://` 图片**：由 `background.js` 发起 `fetch(info.srcUrl, { credentials: "include", referrer: info.pageUrl })`，完整携带用户在当前浏览器会话内的 Cookie 登录态与来源页面 `Referer`，覆盖需要鉴权或防盗链的图片（如私有仓库、文档平台、微信/微博图床等）。
4. **现代格式光栅化与失败回退**：
   - 若响应或魔数为 **AVIF** 或 **SVG**，转发至 `offscreen.js`（Firefox 直接在后台页）使用 `createImageBitmap` + `OffscreenCanvas`（最长边钳制 `<= 8192px`）导出为无损 `PNG` 字节，确保核心仓库保持 `PNG/JPEG/WebP/GIF/BMP` 5 种安全栅格格式不变而不引入复杂 C 解码依赖。
   - 若因极端 CORS/CSP 限制无法读取字节，自动降级发送 `capture_image_url` 请求，交由核心侧 [`IwCore::capture_image_url`](#213-核心用例capture_image_bytes-与-capture_image_url) 直接请求下载。
   - 若 `info.srcUrl` 为 `file://` 协议，因扩展默认无权访问本地磁盘，直接展示简短通知引导用户改用系统文件管理器右键（第 5 节）。

### 4.3 Native Messaging 宿主与分片传输（`inflow native-host`）

复用安装与打包时已随主程序一同分发的 `inflow` CLI 二进制（[`tauri.windows.conf.json`](../desktop/src-tauri/tauri.windows.conf.json#L11) 中的 `externalBin: ["binaries/inflow"]`），**不新增独立常驻后台进程、不生成 `.bat` 包装脚本**：

- 新增隐藏或显式 CLI 子命令 `inflow native-host`（源码位于 [`crates/inflow-cli/src/cli/native_host.rs`](../crates/inflow-cli/src/cli/native_host.rs)），自动忽略浏览器附带的 `chrome-extension://<id>/` 或 Firefox 清单路径参数。由于 Chrome/Firefox 原生消息清单仅声明 `"path"` 而不支持 `"args"` 数组，当二进制直接被传入 `chrome-extension://`、`moz-extension://` 或 `com.inflow.desktop*.json` 参数时也会在 `clap` 解析前自动进入 Native Messaging 模式（无需 `.bat` 包装脚本）。
- 严格遵循 Native Messaging 标准：从 `stdin` 读取 `u32`（本机小端字节序）长度前缀 + UTF-8 JSON，向 `stdout` 写入同格式 JSON（`stdout` 严禁任何诊断日志输出，与 `inflow mcp serve --stdio` 一致）。
- **分片上传规避浏览器限制**：浏览器原生消息单条从扩展发往宿主虽上限较大（Chrome 64 MiB），但大 JSON 序列化峰值内存较高；从宿主回传浏览器上限严格为 `1 MiB`。因此扩展采用临时端口会话（`chrome.runtime.connectNative("com.inflow.desktop")`）分片发送：
  - `image_begin { transferId, meta, totalBytes }`
  - `image_chunk { transferId, seq, dataBase64 }`（每片原始字节 `1 MiB`，编码后约 `1.33 MiB`）
  - `image_commit { transferId }`
  - 宿主严格校验 `totalBytes <= MAX_IMAGE_INPUT_BYTES`（20 MiB）、分片序号连续、总长度一致及 `15s` 空闲超时；回包仅返回 `< 4 KiB` 的精简状态 `{ ok, itemId, title, deduplicated, queuedOffline, errorCode?, message? }`。发送完毕即断开端口，**宿主进程随即退出，空闲内存占用为 0**。
- **双通道投递策略**：
  1. **桌面运行中**：优先读取 `<data_dir>/tmp/desktop-ingress.json`，将已组装的原始字节通过 `IFW1` 二进制帧（零 Base64 膨胀）转发给运行中的桌面端 `IwCore`；立刻唤醒工人执行 OCR/嵌入/流水线，刷新主窗口/搜索浮窗，并在浏览器工具栏图标显示绿色 `✓` 徽标 `2s`（不打断浏览）。
  2. **桌面未运行（离线兜底）**：直接调用 `IwCore::open(None)` 执行同事务落库与入队 `ParseDocument`（不启动桌面工人），回包携带 `queuedOffline: true`，由扩展弹出系统通知：「已添加到信息流，下次打开桌面端后自动解析」。

### 4.4 宿主清单自动注册与扩展分发

在桌面壳新增 `desktop/src-tauri/src/browser_bridge.rs`（抽象 `BrowserBridgeBackend` Trait 供单测屏蔽真实注册表/文件操作）：

- **宿主 ID 与双清单分离**：宿主名统一为 `com.inflow.desktop`（与 [`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json#L5) 一致）。因 Chromium 的 `allowed_origins` 与 Firefox 的 `allowed_extensions` 字段互斥，分别在 `<app_config_dir>/native-messaging/` 下原子生成两份清单：
  - `com.inflow.desktop.chromium.json`（包含内置固定扩展 ID + 用户在设置页添加的 `customExtensionIds`）
  - `com.inflow.desktop.firefox.json`（`allowed_extensions: ["clipper@inflow.app"]`）
- **Windows 注册（Phase 3，零 UAC，写 `HKCU`）**：注册到以下 5 处 `NativeMessagingHosts\com.inflow.desktop`：
  - `HKCU\Software\Google\Chrome\NativeMessagingHosts\com.inflow.desktop`
  - `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.inflow.desktop`
  - `HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.inflow.desktop`
  - `HKCU\Software\Chromium\NativeMessagingHosts\com.inflow.desktop`
  - `HKCU\Software\Mozilla\NativeMessagingHosts\com.inflow.desktop`
- **macOS 注册（Phase 5，写当前用户目录）**：写入 `~/Library/Application Support/{Google/Chrome,Microsoft Edge,BraveSoftware/Brave-Browser,Chromium,Arc/User Data,Mozilla}/NativeMessagingHosts/com.inflow.desktop.json`，并复用 [`autostart.rs`](../desktop/src-tauri/src/autostart.rs#L88-L98) 的校验拒绝 `/Volumes/` 与 `/AppTranslocation/`。
- **默认开启与路径自愈**：`browser-bridge.json` 默认 `enabled: true`（受 `INFOWORLD_DISABLE_BROWSER_BRIDGE=1` 与 `Dev` 模式跳过自动写入守卫保护）。每次冷启动校验注册表/清单内的 `"path"` 是否指向当前 `inflow` 可执行文件（复用 [`lib.rs`](../desktop/src-tauri/src/lib.rs#L377-L387) 的资源路径解析逻辑），便携版移动目录或自动更新后自动修复。
- **打包与安装引导**：在 [`scripts/prepare-tauri-bundle.mjs`](../scripts/prepare-tauri-bundle.mjs)（及 `prepare-tauri-bundle.ps1`、`inflow-updater` 便携包更新回滚中的 `browser-clipper` 目录替换）将 `extensions/browser-clipper` 作为应用资源打包随安装包分发（并在 [`.github/workflows/release.yml`](../.github/workflows/release.yml) 分别产出 `inflow-browser-clipper-<version>-chromium.zip` 与 `-firefox.zip`）。未上架商店期间，设置页提供 **「打开扩展目录」** 按钮（`open_browser_extension_folder`，`.app` 捆绑形态自动同步副本至安全用户目录再打开）、两步加载说明以及可选自定义扩展 ID 输入框；扩展内置有界流式抓取（`readResponseBytesBounded` + `AbortController`）、Chromium `declarativeNetRequestWithHostAccess` 临时 `Referer` 规则与启动清理、`ensureSvgExplicitDimensions` `viewBox` 尺寸兜底、Firefox CSP（`content_security_policy.extension_pages`）、全入口 `isHttpUrl` 校验、Offscreen 30s 空闲清理与 `createPortClient` 请求超时断开。

---

## 5. 功能三：系统右键上下文添加为信息

### 5.1 Windows 10 / 11 经典系统右键（Phase 2）

新增 `desktop/src-tauri/src/context_menu.rs`（抽象 `ContextMenuBackend` 以便全量单元测试），全部注册于当前用户 **`HKCU\Software\Classes`**（零管理员权限 / 零 UAC，兼容 NSIS `currentUser`、MSI 与便携版）：

| 右键目标 | 注册表路径 | 默认命令值与辅助键值 | 说明与边界 |
| --- | --- | --- | --- |
| 所有文件 | `HKCU\Software\Classes\*\shell\InfoWorldAdd` | `MUIVerb = "添加到信息流"`<br>`Icon = "<exe_path>,0"`<br>`MultiSelectModel = "Document"`<br>`command = "\"<exe_path>\" --capture-path \"%1\""` | `MultiSelectModel = "Document"` 支持单选/多选（静默多选上限 15 个，超限改由 Phase 6 扩展解决） |
| 文件夹图标 | `HKCU\Software\Classes\Directory\shell\InfoWorldAdd` | 同上（`"%1"`） | 直接收藏文件夹（原址引用 + 目录树扫描） |
| 文件夹背景空白处 | `HKCU\Software\Classes\Directory\Background\shell\InfoWorldAdd` | `command = "\"<exe_path>\" --capture-path \"%V\\.\""` | 使用 **`%V\.`**（避免驱动器根末尾反斜杠转义引号）；受配置 `includeBackground` 控制（默认开启）；**刻意不注册** `Drive\shell` 与桌面背景空白处，避免误收藏整盘或桌面；若用户在根目录或系统目录误点，[`folder.rs`](../crates/inflow-core/src/folder.rs#L144-L186) 的 `is_disallowed_root_or_system_dir` 会清晰拦截并反馈提示。 |

- **已知 Win11 显示差异**：在未完成代码签名与 Sparse Package 打包身份前，Windows 11 默认将经典注册表动词收纳在右键菜单 **「显示更多选项」（`Shift+F10`）** 中，Windows 10 则直接显示在一级菜单。设置页清晰说明该系统机制与「Phase 6 签名后升级一级菜单」预期。
- **默认开启与安全保护**：
  - `context-menu.json` 默认 `{ "version": 1, "enabled": true, "includeBackground": true }`。
  - 环境变量 `INFOWORLD_DISABLE_CONTEXT_MENU=1` 供 E2E/CI 测试跳过写注册表；`InstallKind::Dev`（开发运行态）不自动覆盖已有注册表项，避免 `run.bat dev` 污染本机已安装正式版。
  - **禁止调用 `SHChangeNotify(SHCNE_ASSOCCHANGED)`**：避免用户在设置页开关右键菜单时引起整个桌面与任务栏图标闪烁重建。
- **卸载彻底清理**：在 `desktop/src-tauri/windows/hooks.nsh` 添加 NSIS 卸载钩子（清理 `HKCU\Software\Classes\{*,Directory,Directory\Background}\shell\InfoWorldAdd`、5 处 `NativeMessagingHosts\com.inflow.desktop` 与 `HKCU\...\Run\InfoWorld`），并在 [`desktop/src-tauri/windows/uninstall-cleanup.wxs`](../desktop/src-tauri/windows/uninstall-cleanup.wxs)（经 [`tauri.windows.conf.json`](../desktop/src-tauri/tauri.windows.conf.json) 引入）为 MSI 安装包提供相同 8 处用户集成子键的卸载清理。

### 5.2 macOS 14+ 系统右键与快速操作（Phase 5）

采用完全符合当前无 Xcode/无 `Command::new` 约束的纯 Rust + Cocoa 方案：

- **主方案 — 系统服务（`NSServices`）**：
  - 在 [`desktop/src-tauri/Info.plist`](../desktop/src-tauri/Info.plist) 声明 `NSServices` 数组，注册服务菜单项 **`添加到信息流`**（对应 Objective-C selector `captureFromService:userData:error:`），声明支持剪贴板/拖拽类型：`public.file-url`、`NSFilenamesPboardType`、`public.utf8-plain-text`、`public.url`、`public.png`、`public.tiff`。
  - 在 `desktop/src-tauri/src/macos_services.rs` 中通过 `objc2::define_class!` 定义服务接收对象，在主线程调用 `NSApplication::setServicesProvider` 挂载（**绝不替换 Tauri/tao 自有的 `NSApplicationDelegate`**）；文件路径提取优先通过 `NSURL::filePathURL()` 解析文件引用 URL 并回退 `NSFilenamesPboardType`。
  - 接收载荷后直接按类型分流：文件/文件夹 URL → 批量聚合 `capture_path(..., Some("macos_service"))`；图片（TIFF 自动通过 `image` crate 转 PNG）→ `capture_image_bytes`；纯文本/网址 → `desktop_capture_text`。即使用户右键时信息流尚未启动，macOS LaunchServices 也会自动拉起应用并投递服务消息。
- **可选增强 — Finder「快速操作」工作流**：
  - 在设置页提供可选开关，开启后原子向 `~/Library/Services/添加到信息流.workflow/Contents/` 写入纯 XML 的 `Info.plist` 与 `document.wflow`（通过 `nohup ... >/dev/null 2>&1 </dev/null &` 后台拉起 `inflow-desktop --capture-path` 避免 Finder 快速操作超时；复用 [`autostart.rs`](../desktop/src-tauri/src/autostart.rs#L88-L114) 的路径校验与 XML 转义，零外部命令调用），使其直接出现在 Finder 右键 → **「快速操作」** 菜单并支持单次接收全部选中路径。

### 5.3 Windows 11 一级右键菜单（Phase 6，依赖代码签名证书）

待后续引入受信任代码签名证书后扩展：
- 新增轻量纯 Rust `cdylib` COM 外壳扩展 DLL（`inflow-shell-ext.dll`），实现 `IExplorerCommand` 接口，直接进入 Windows 11 一级右键菜单，并通过 `IShellItemArray` 一次传入任意数量选中文件/文件夹（彻底突破经典菜单 15 项上限）。
- 打包配套已签名的 Sparse Package 清单（`inflow-sparse.msix`），首次运行时由主程序通过 WinRT `PackageManager::AddPackageByUriAsync` 配合 `ExternalLocationUri` 注册打包身份；未签名或便携版本无缝回退 5.1 经典右键菜单。

---

## 6. 跨端契约、命令增量、依赖与设置 UI

### 6.1 桌面 Command 契约增量（109 → 122）

当前 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 冻结 109 个命令（91 数据 + 18 纯窗口/壳）。全部阶段落地后新增 **13 个** command（+1 数据，+12 纯窗口/壳，总数 **122 = 92 数据 + 30 纯窗口/壳**），三端（[`lib.rs`](../desktop/src-tauri/src/lib.rs)、[`TauriDesktopBridge.ts`](../desktop/src/bridge/TauriDesktopBridge.ts)、[`MockDesktopBridge.ts`](../desktop/src/bridge/MockDesktopBridge.ts)、[`docs/desktop-contract.md`](./desktop-contract.md) 与 `commandContract.test.ts`）必须随各阶段同步更新：

| 命令名 | 类别 | 所属阶段 | 入参 / 返回摘要 |
| --- | --- | --- | --- |
| `confirm_selection_capture` | **数据（+1）** | Phase 4 | `(token: u64, cloudPolicy?: CloudPolicy) -> CaptureTextResult`；严格 1 次 `run_core_blocking` 委托 `desktop_capture_text`，消费即焚内存暂存 |
| `dismiss_capture_overlay` | 纯窗口/壳 | Phase 1 | `() -> ()`；隐藏浮窗并清空在途划词暂存 |
| `set_capture_overlay_hover` | 纯窗口/壳 | Phase 1 | `(hovered: bool, seq?: number) -> ()`；按 `seq` 防过期地暂停/恢复自动隐藏计时器 |
| `open_captured_item_in_main` | 纯窗口/壳 | Phase 1 | `(itemId?: string) -> ()`；唤起 `main` 并复用 `quick-search:handoff` 定位条目 |
| `get_context_menu_settings` | 纯窗口/壳 | Phase 2 | `() -> ContextMenuSettingsView` |
| `update_context_menu_settings` | 纯窗口/壳 | Phase 2 | `(input: ContextMenuSettingsInput) -> ContextMenuSettingsView` |
| `get_browser_bridge_settings` | 纯窗口/壳 | Phase 3 | `() -> BrowserBridgeSettingsView` |
| `update_browser_bridge_settings` | 纯窗口/壳 | Phase 3 | `(input: BrowserBridgeSettingsInput) -> BrowserBridgeSettingsView` |
| `open_browser_extension_folder` | 纯窗口/壳 | Phase 3 | `() -> ()`；使用原生文件管理器打开打包的 `browser-clipper` 扩展目录 |
| `exclude_selection_app` | 纯窗口/壳 | Phase 4 | `(processName: String) -> SelectionCaptureSettingsView`；加入黑名单并立即隐藏浮窗 |
| `get_selection_capture_settings` | 纯窗口/壳 | Phase 4 | `() -> SelectionCaptureSettingsView` |
| `update_selection_capture_settings` | 纯窗口/壳 | Phase 4 | `(input: SelectionCaptureSettingsInput) -> SelectionCaptureSettingsView` |
| `open_selection_accessibility_settings` | 纯窗口/壳 | Phase 5 | `() -> ()`；macOS 打开「系统设置 → 隐私与安全性 → 辅助功能」（Windows 返回 `unsupported_operation`） |

### 6.2 Cargo 依赖与特性增量（零新增第三方包）

| Crate / 清单 | 新增条目（均复用根 [`Cargo.toml`](../Cargo.toml) 已有版本） | 用途 |
| --- | --- | --- |
| [`crates/inflow-core/Cargo.toml`](../crates/inflow-core/Cargo.toml) | `ring.workspace = true` | `ingress.rs` 随机 32B 令牌与常量时间比对 |
| [`crates/inflow-cli/Cargo.toml`](../crates/inflow-cli/Cargo.toml) | `base64.workspace = true` | `inflow native-host` 分片图像解码与 Native Messaging 协议传输 |
| [`desktop/src-tauri/Cargo.toml`](../desktop/src-tauri/Cargo.toml)（Windows） | `windows` 增加 `Win32_UI_Accessibility`、`Win32_System_DataExchange`、`Win32_System_Memory` | UIA 选区读取、剪贴板快照读写与非激活窗口消息（`SetWindowLongPtrW`） |
| [`desktop/src-tauri/Cargo.toml`](../desktop/src-tauri/Cargo.toml)（macOS，Phase 5） | `block2 = "0.6"`；`objc2-foundation` 增加 `NSData`/`NSError`/`NSNotification`/`NSObject`/`NSOperation`/`block2`；`objc2-app-kit` 增加 `NSPasteboard`/`NSPasteboardItem`/`NSRunningApplication`/`block2`（同步更新 `desktop/src-tauri/Cargo.lock`） | `NSServices`、全局鼠标监听与工作区切换回调及 `NSPasteboard` 快照恢复；TIFF → PNG 复用 `inflow_core::transcode_tiff_to_png` |

> 实施时若修改 `inflow-core` 依赖，须同步刷新 `desktop/src-tauri/Cargo.lock` 并保证 `--locked` 门禁通过。

### 6.3 设置 UI 与文件变更总图

- **设置页新分区**：在 [`SettingsDialog.tsx`](../desktop/src/components/SettingsDialog.tsx#L131-L140) 的 `SECTIONS` 数组新增第 9 个分区 `{ id: "quick_capture", label: "采集与集成", description: "划词、浏览器与系统右键" }`，对应新组件 `desktop/src/components/settings/QuickCaptureSettingsSection.tsx`，内部包含三张设置卡片：
  1. **系统右键菜单**（Phase 2 落地，Phase 5 补充 macOS `NSServices`/快速操作说明）；
  2. **浏览器右键剪藏**（Phase 3 落地：宿主状态徽标、一键打开扩展目录、2 步安装指引、自定义扩展 ID）；
  3. **全局划词添加**（Phase 4 落地：主开关、触发模式、全局快捷键录制、剪贴板回退开关、全屏抑制、应用黑名单管理、Phase 5 增加 macOS 辅助功能授权状态与引导按钮）。
- **主要变更文件分布**：
  - 核心与 CLI：`crates/inflow-domain/src/limits.rs`、`crates/inflow-storage/src/repositories.rs`、`crates/inflow-parsing/src/{contracts,handler,registry}.rs`、`crates/inflow-core/src/{core,dto,asset_preview,image_capture,webpage,ingress,lib}.rs`、`crates/inflow-cli/src/{cli/{args,dispatch,mod,native_host},lib,main}.rs`
  - 桌面壳 Rust：`desktop/src-tauri/src/{lib,autostart,tray,hotkey,capture_ingress,capture_overlay,context_menu,browser_bridge,macos_services,selection/}.rs`、`desktop/src-tauri/src/commands/{folder,library,window}.rs`、`desktop/src-tauri/{tauri.conf.json,tauri.windows.conf.json,tauri.macos.conf.json,Info.plist,build.rs,Cargo.toml,Cargo.lock}`、`desktop/src-tauri/capabilities/capture-overlay.json`、`desktop/src-tauri/windows/{hooks.nsh,uninstall-cleanup.wxs}`、`desktop/src-tauri/tests/no_legacy_core.rs`
  - 前端：`desktop/capture-overlay.html`、`desktop/vite.config.ts`、`desktop/src/capture-overlay.tsx`、`desktop/src/capture-overlay/`、`desktop/src/app/App.tsx`、`desktop/src/bridge/{DesktopBridge,TauriDesktopBridge,MockDesktopBridge,commandContract.test,types}.ts`、`desktop/src/components/{SettingsDialog,settings/QuickCaptureSettingsSection,presenters/FormatContentViewer}.tsx`、`desktop/src/styles/{capture-overlay,quick-search}.css`、`desktop/src/test/bridgeStub.ts`
  - 扩展与构建：`extensions/browser-clipper/**`、`scripts/prepare-tauri-bundle.{mjs,ps1}`、`scripts/package-portable.ps1`、`.github/workflows/release.yml`
  - 文档（各阶段实现后同步更新）：`docs/desktop-contract.md`、`docs/modules/{rust-core,rust-cli,rust-parsing,rust-storage,desktop-tauri,desktop-ui}.md`、`README.md`

---

## 7. 风险与安全边界矩阵

| 风险点 | 潜在影响 | 设计缓解措施 |
| --- | --- | --- |
| `WH_MOUSE_LL` 超时 | 鼠标卡顿或被 Windows 静默摘钩 | 钩子回调严格 `< 1ms`，仅向有界 `sync_channel(64)` 做 `try_send`，严禁 I/O/UIA/剪贴板操作 |
| 终端内触发剪贴板回退 | 发送 `Ctrl+C`/`Cmd+C` 导致终端进程被 `SIGINT` 中断 | 内置完整终端黑名单，终端内仅允许 Tier 1（UIA/AX），严禁任何模拟复制按键 |
| 密码框与敏感信息泄露 | 划词读取明文密码或被持久化/记录 | 跳过密码控件（`CurrentIsPassword`/`ES_PASSWORD`/`AXSecureTextField`/`IsSecureEventInputEnabled`）及密码管理器黑名单；全文仅暂存 Rust 内存且用后即焚、不落盘/不写日志 |
| 剪贴板破坏与 `Win+V` 污染 | 丢失用户原有大图片/延迟渲染数据或历史记录刷屏 | 超过 `16 MiB` 或延迟渲染对象放弃回退；还原与写入附带 `CanIncludeInClipboardHistory = 0` 和 `ExcludeClipboardContentFromMonitorProcessing = 1`；限定 `IDC_IBEAM` 与 `250ms` 限流 |
| 未签名 + 默认开启误报风险 | 未签名安装包配合低级钩子/`SendInput` 可能触发部分杀软拦截 | 划词在 `Dev` 下不挂钩，通过环境变量可关，`SendInput` 仅限非终端 `IDC_IBEAM` 兜底；托盘与设置可一键关闭；长期通过 Phase 6 代码签名彻底消除 |
| 浮窗抢焦点或无法点击 | 破坏宿主应用选区焦点导致用户操作中断 | Windows `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` + `WM_MOUSEACTIVATE`；若 WebView2 需激活才响应点击，则保存并立即归还前台 `HWND`；macOS 使用 `NSPopUpMenuWindowLevel` |
| 浏览器恶意/畸形图片 | XSS（SVG/HTML）、压缩/像素炸弹、SSR 绕过 | 核心层按魔数白名单（`PNG/JPEG/WebP/GIF/BMP`）+ `20 MiB` + `16384` / `64MP` 校验；AVIF/SVG 先在扩展沙箱 Canvas 光栅化为 PNG；URL 回退经严格 SSRF 检查 |
| 恶意网页或同机进程攻击本地入口 | 未授权网页静默写入垃圾信息或探测端口 | 扩展与宿主强绑定 `allowed_origins`/`allowed_extensions`；桌面入口只听 `127.0.0.1`、强制 `"IFW1"` 非 HTTP 魔数 + 常量时间 32B 令牌校验 + 严控发现文件 ACL/`0600` + `dataDirHash` 隔离 |
| Explorer 多选并发与 30s 工人休眠 | 多进程锁冲突报错或采集后久不解析 | 启动互斥锁 + `capture_ingress` 单实例转发 + `300ms` 聚合；采集统一走进程内 `IwCore` 立即 `notify_worker()` 并刷新 UI |
| `no_legacy_core.rs` 静态违规 | 触发桌面 Rust 门禁失败 | `desktop/src-tauri/src/**` 不出现 `Command::new`/`std::process::Command`/`named_pipe` 字面量；扩展进程仅由浏览器按 Native Messaging 规范拉起 |
| macOS 更新后 TCC 权限失效 | ad-hoc 重签替换二进制导致辅助功能开关假开启 | 设置页实时轮询 `AXIsProcessTrusted()`，未授权时不强行挂钩不弹干扰窗，仅展示状态徽标与一键跳转授权按钮 |

---

## 8. 分期实施计划与验收门禁

### Phase 1 — 共享底座（Windows 优先）✅ 代码与自动化测试已落地
- **交付内容**：`limits.rs` 新上限、`ParseInput::is_image()` 与 `ParserRegistry` 20 MiB 路由、`inspect_captured_raster_image` 魔数/尺寸校验、`IwCore::capture_image_bytes` / `capture_image_url`（无 `watch_targets` 与 `inline-image:<item_id>` 兜底）、修复 3 处 `SourceKind::Url` `is_webpage` 误判与 `item_source` 来源文案、`inflow_core::ingress`（`IFW1` 帧 + `ring::hmac::verify` + 发现文件 + Windows/Unix `flock` 启动锁）、Windows 启动前单实例转发与 `300ms`/`1000ms` 批量聚合、`capture-overlay`（toast 模式，112 = 91 + 21）、主窗口 `library:mutated`/`external-capture:notice` 事件刷新与跳转。
- **阶段验收**：`inflow-core` 单测覆盖像素炸弹拦截、逻辑去重、`no_watch_target` 与 `IFW1` 非 HTTP/错令牌拒绝；Windows 实机双开/命令转发与后台提示待实机验收。

### Phase 2 — Windows 系统右键上下文 ✅ 代码与自动化测试已落地
- **交付内容**：`context_menu.rs`（`HKCU\Software\Classes` 文件/文件夹/目录背景，默认开启，无 `SHChangeNotify`，含 `INFOWORLD_DISABLE_CONTEXT_MENU=1` 与 `Dev` 守卫）、`desktop/src-tauri/windows/hooks.nsh` NSIS 卸载清理、`SettingsDialog` 第 9 分区「采集与集成」与系统右键卡片、`get_context_menu_settings`/`update_context_menu_settings`（114 = 91 + 23）。
- **阶段验收**：单测覆盖键路径、卸载清理与 `Dev` 跳过策略；Windows 10/11 实机多选右键与 NSIS 卸载清理待实机验收。

### Phase 3 — 浏览器右键图片添加（含选中文字/网页）✅ 代码与自动化测试已落地
- **交付内容**：`inflow native-host` 分片接收与双通道投递、`browser_bridge.rs`（Windows `HKCU` 五大浏览器宿主清单注册与自愈，`117 = 91 + 26`）、`extensions/browser-clipper/`（Chromium + Firefox MV3 扩展，含 `image`/`selection`/`page` 菜单、三级取图、AVIF/SVG 光栅化、`popup` 状态页与 `protocol.test.mjs` 6 项单测）、`prepare-tauri-bundle` / `build.rs` / `package-portable.ps1` / `release.yml` 扩展打包暂存、设置页浏览器集成卡片与 `open_browser_extension_folder`。
- **阶段验收**：CLI/核心/扩展单测全绿；Chrome/Edge/Firefox 实机加载扩展右键图片/选中文字/网页入库待实机验收。

### Phase 4 — Windows 全局划词弹出 ✅ 代码与自动化测试已落地
- **交付内容**：`hotkey.rs` 多槽位扩展、`selection/`（Windows `WH_MOUSE_LL` 监听、非客户区/全屏/密码框/自身进程/黑名单过滤、UIA + `EM_GETSEL` 读取、受控非终端 `IDC_IBEAM` 剪贴板回退与 `Win+V` 屏蔽）、`capture-overlay` `264×48` 划词胶囊（主按钮与内联 `···` 折叠菜单含「仅本地保存 / 在此应用中禁用」）、`confirm_selection_capture` / `exclude_selection_app` 等 4 条命令（`121 = 92 + 29`）、托盘「划词添加」开关、设置页划词卡片与 `selection-capture:settings-changed` 事件。
- **阶段验收**：核心与桌面单测及前端组件单测全绿；Windows 实机记事本/浏览器/终端/密码框/全屏与焦点不丢失待实机验收。

### Phase 5 — macOS 14+ 全量适配 ✅ 代码与跨平台单测已落地（macOS 宿主机编译/真机待验收）
- **交付内容**：Unix `flock` 启动锁与 `0o600` 发现文件、`inflow_core::transcode_tiff_to_png` 有界 TIFF→PNG 转码、`capture-overlay` macOS Option A（保留 `TaoWindow` + `focusable: false` + `acceptFirstMouse: true` + `NSPopUpMenuWindowLevel` 与全屏 Spaces 非激活置顶 + `active_source_pid` 焦点归还）、`Info.plist` `NSServices` + `macos_services.rs`（`InflowServicesProvider` 解析 `filePathURL`/`NSFilenamesPboardType`，`.workflow` `nohup` 后台拉起）、`browser_bridge.rs` macOS 5 浏览器清单与 `.app` 安全副本打开、`selection/macos.rs`（`NSEvent` + `NSWorkspace` 忽略自身 PID + `autoreleasepool` + `AXUIElementCopyElementAtPosition`/`CFHash` 客户区判定 + `NSCursor` TIFF 校验 + 多条目 `NSPasteboardItem` 快照恢复 + 浮窗矩形防穿透，最终契约 **`122 = 92 + 30`**）。
- **阶段验收**：在 Windows 宿主机已完成 `Info.plist`、Finder `.workflow`、macOS 清单后端、Cocoa 坐标换算与 `transcode_tiff_to_png` 的跨平台单测；**macOS 14+ 编译、`./scripts/check.sh` 与真机 GUI 验收尚待 macOS 宿主机执行**。

### Phase 6 — 后续扩展（依赖代码签名证书）
- **交付内容**：Windows 11 一级右键菜单（`inflow-shell-ext.dll` `IExplorerCommand` + 签名 Sparse Package `inflow-sparse.msix`，突破 15 项多选上限）、Safari Web Extension（Xcode target）、Chrome Web Store / Edge Add-ons / Firefox AMO 商店上架与 Apple 公证。

### 每阶段通用门禁（收工必跑）
1. Rust 工作区：`cmd /c scripts\check.cmd`（macOS 同步跑 `./scripts/check.sh`）
2. 桌面壳：`cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked`（含 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs)）
3. 前端：`npm --prefix desktop test`（含 `commandContract.test.ts`）、`npm --prefix desktop run typecheck`、`npm --prefix desktop run build`
4. 契约同步（改动 DTO 时）：`cargo test -p inflow-core --lib export --locked` 与 `cargo run -p inflow-core --bin export`
5. 文档同步：每阶段完成后按 [`docs/README.md`](./README.md) 规则更新 [`docs/desktop-contract.md`](./desktop-contract.md)、受影响 `docs/modules/*.md` 及根目录 [`README.md`](../README.md)。

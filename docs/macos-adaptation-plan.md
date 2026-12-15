# 信息流 · inflow macOS（Apple Silicon）适配设计方案

> 状态：**Phase 1–4 已全部落地并通过双端测试、实机 `.app`/`.dmg` 打包与多平台更新清单签发验证（2026-12-15）**
> 适用范围：仅覆盖基于 `crates/*` 与 `desktop/` 的当前单进程 Rust 架构。

---

## 0. 已锁定决策与架构不变量

### 0.1 已确认的工程决策

1. **目标架构范围**：仅支持 **macOS 14+ Apple Silicon（`aarch64-apple-darwin`）**。不构建 Intel `x86_64-apple-darwin` 产物，也不制作 Universal Binary（避免 `libpdfium.dylib`、`whisper-cli` 与 ONNX Runtime 双架构冗余导致安装包膨胀）。
2. **代码签名与公证**：**无 Apple Developer ID 证书**。CI 与本地打包统一采用 **ad-hoc 签名**（`codesign --force --deep --sign -`），在 Release 说明与文档中明确给出首次移除隔离属性命令（`xattr -dr com.apple.quarantine /Applications/inflow.app`），并显式说明 ad-hoc 构建跨版本更新对 Keychain 与 TCC 授权的影响；架构上预留未来接入 Developer ID + `notarytool` 公证的平滑扩展点。
3. **默认数据目录**：**与 Windows 保持一致（`~/.infoworld`）**。目录解析优先级严格维持 `--data-dir` → `INFOWORLD_DATA_DIR` → `<default_root>/bootstrap.json` → `INFOWORLD_HOME` / `~/.infoworld`，确保桌面端、CLI 与 MCP 共享同一个用户数据根目录；桌面壳纯 UI 偏好（`autostart.json`、`quick-search.json`、`floating-window.json`、`updater.json`）继续交由 Tauri `app_config_dir()` 落盘于 `~/Library/Application Support/com.inflow.desktop/`。
4. **交付节奏**：本轮仅完成设计方案归档，暂不修改业务源码。

### 0.2 必须守住的仓库核心不变量

- **单进程核心与结构守卫**：继续维持桌面端、CLI、MCP 共用进程内 `IwCore`，不引入常驻 sidecar 守护进程；严格遵守 [`desktop/src-tauri/tests/no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 的编译/静态检查约束：
  - `desktop/src-tauri/src/**` 中**禁止出现** `std::process::Command` 与 `Command::new`；
  - 维持冻结的 **109 个 Tauri command**（91 个数据 command + 18 个纯窗口/桌面壳 command），纯窗口/壳 command 严禁持有 `State<'_, Arc<IwCore>>`；
  - 所有 macOS 桌面壳原生能力优先直接调用 Apple Framework（复用 [`desktop/src-tauri/Cargo.lock`](../desktop/src-tauri/Cargo.lock) 中已锁定的 `objc2 = "0.6.5"`、`objc2-foundation = "0.3.2"`、`objc2-app-kit = "0.3.2"`、`core-foundation = "0.10.1"`、`security-framework = "3.7.0"`），脱离式更新子进程启动器继续保留在工作区 crate `crates/inflow-updater`。
- **Fail-Closed 安全底线**：绝不以纯 `chmod` 冒充保护而忽略验证、绝不落盘明文凭据或密码、绝不在跨端边界泄露绝对路径与密钥。
- **更新清单向后兼容**：继续沿用 `update-manifest.json` 的 `schemaVersion = 1`，仅通过新增 `macos-aarch64` 平台键与可选字段扩展，保证已发布 Windows 客户端平滑忽略未知平台条目。

---

## 1. 现状审计：macOS 阻塞点与隐患清单

基于仓库当前源码审计，macOS 适配存在以下 P0/P1/P2 级问题：

| 级别 | 模块 / 位置 | 现状问题与影响 |
| :--- | :--- | :--- |
| **P0 编译失败** | [`desktop/src-tauri/src/commands/folder.rs`](../desktop/src-tauri/src/commands/folder.rs)（L212–L216、L306–L312） | `#[cfg(not(windows))]` 下存在两个重复定义的 `open_external_url` 函数，在 macOS 上编译直接报错 |
| **P0 启动失败** | [`crates/inflow-storage/src/paths.rs`](../crates/inflow-storage/src/paths.rs)（L384–L401）、[`crates/inflow-storage/src/platform/mod.rs`](../crates/inflow-storage/src/platform/mod.rs)（L133–L136） | `default_dir_acl()` 在非 Windows 返回 `UnsupportedDirAcl`（`AclOutcome::Unsupported`），`prepare_data_dir` 按 Fail-Closed 策略直接报 `runtime_acl_error` 拒绝打开数据库 |
| **P0 密钥不可用** | [`crates/inflow-storage/src/platform/mod.rs`](../crates/inflow-storage/src/platform/mod.rs)（L113–L116）、[`crates/inflow-storage/src/secrets.rs`](../crates/inflow-storage/src/secrets.rs)（L250–L281） | 非 Windows 返回 `UnavailableSecretStore`，且 `SecretFile::encode_entry` / `decode_entry` 硬编码仅接受 `SecretStoreKind::DpapiCurrentUser` |
| **P0 进程锁失效** | [`crates/inflow-core/src/core.rs`](../crates/inflow-core/src/core.rs)（L257–L285） | `WorkerFileLock` 在 `#[cfg(not(windows))]` 下为 no-op，导致多实例并发或崩溃恢复缺少 OS 排他锁保护 |
| **P0 打包不可用** | [`desktop/src-tauri/tauri.conf.json`](../desktop/src-tauri/tauri.conf.json)、[`desktop/src-tauri/build.rs`](../desktop/src-tauri/build.rs)、[`desktop/src-tauri/src/lib.rs`](../desktop/src-tauri/src/lib.rs) | `beforeBuildCommand` 硬编码 `powershell ... prepare-tauri-bundle.ps1`；打包资源硬编码 `pdfium.dll`、`DirectML.dll`、`whisper-cli.exe` 与 `nsis`/`msi`；`icons/` 缺少 `icon.icns` 与菜单栏模板图标 |
| **P1 FD 耗尽风险** | 根 [`Cargo.toml`](../Cargo.toml)（L34）、[`Cargo.lock`](../Cargo.lock)（L2121–L2131） | `notify` 关闭了默认 feature 且未启用 `macos_fsevent`，macOS 会回退至 `kqueue`（每个文件/子目录占用 1 个文件描述符，监控中等目录即可打满 `ulimit -n`） |
| **P1 桌面壳缺失** | [`window.rs`](../desktop/src-tauri/src/commands/window.rs)、[`hotkey.rs`](../desktop/src-tauri/src/hotkey.rs)、[`autostart.rs`](../desktop/src-tauri/src/autostart.rs)、[`quick_search.rs`](../desktop/src-tauri/src/quick_search.rs) | 文件/文件夹选择器、全局热键、开机自启、光标所在屏幕工作区计算及强制置顶聚焦在非 Windows 均为占位实现或返回 `unsupported_operation` |
| **P1 WKWebView 坑** | [`lib.rs`](../desktop/src-tauri/src/lib.rs)、[`tray.rs`](../desktop/src-tauri/src/tray.rs)、[`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json) | 缺少原生 `NSMenu`（WKWebView 输入框 `Cmd+C/V/X/A/Z` 失效且 `Cmd+Q` 被 `should_prevent_app_exit` 拦截）；缺少 `RunEvent::Reopen` Dock 点击恢复；透明浮窗需要 `macOSPrivateApi: true` + `macos-private-api` feature；CSP 缺少 `object-src` |
| **P1 解析与 PATH 盲区** | [`pdf_render.rs`](../crates/inflow-parsing/src/pdf_render.rs)、[`builtin.rs`](../crates/inflow-parsing/src/builtin.rs)、[`asr.rs`](../crates/inflow-parsing/src/asr.rs)、[`ocr.rs`](../crates/inflow-parsing/src/ocr.rs) | 硬编码 `pdfium.dll`；缺少 Apple Vision OCR；Finder 启动 `.app` 时环境变量 `PATH` 不包含 `/opt/homebrew/bin`，导致无法发现 Homebrew 安装的 `ffmpeg` / `tesseract` |
| **P2 更新与 CI** | [`crates/inflow-updater`](../crates/inflow-updater/src/lib.rs)、[`updater.rs`](../desktop/src-tauri/src/updater.rs)、[`release.yml`](../.github/workflows/release.yml) | 更新清单、安装形态识别、脱离式 PowerShell 替换脚本与 CI 发布流水线仅支持 Windows x64 |

---

## 2. 存储安全、密钥库与进程锁（`inflow-storage` & `inflow-core`）

### 2.1 POSIX 目录与文件权限（`UnixDirAcl`）

- 在 `crates/inflow-storage/src/platform/unix.rs` 新增 `UnixDirAcl`（在 [`crates/inflow-storage/src/platform/mod.rs`](../crates/inflow-storage/src/platform/mod.rs) 通过 `#[cfg(unix)]` 装配）：
  - **`harden_dir(dir)`**：使用 `std::os::unix::fs::PermissionsExt::from_mode(0o700)` 收紧目录权限，随后**回读** `symlink_metadata` 校验 `(meta.mode() & 0o777) == 0o700` 且 `meta.uid() == libc::geteuid()`；若路径为符号链接或权限/属主不符，立即返回 `ErrorCode::RuntimeAclError`（注意：macOS 默认 `umask 0022` 下新建子目录不会自动收紧到 `0o700`，因此 `prepare_data_dir` 按顺序显式加固 `root`、`objects`、`tmp`、`models` 与既有策略契合）。
  - **`restrict_file(file)`**：收紧为 `0o600` 并回读验证 `(mode & 0o777) == 0o600` 与当前 `euid`；同步调整 [`secrets.rs`](../crates/inflow-storage/src/secrets.rs) 与 [`vault.rs`](../crates/inflow-storage/src/vault.rs) 在创建 `.secrets.*.tmp` / `.vault-key.*.tmp` 时在 `#[cfg(unix)]` 下通过 `OpenOptionsExt::mode(0o600)` 建文件，彻底消除创建到改权限之间的竞态窗口。
  - **`current_sddl(path)`**：返回 `Ok(Some(format!("{:04o}", meta.mode() & 0o777)))`，满足诊断输出与现有契约。

### 2.2 macOS Keychain 信封加密（`MacosKeychainSecretStore`）

- **方案选型**：采用 **「单 KEK 存登录钥匙串 + `ring` AES-256-GCM 信封加密」**，而不将每条 API Key 或密码保险箱条目直接写入 Keychain：
  1. **架构零侵入**：完全兼容无状态的 `SecretStore` trait（[`crates/inflow-storage/src/platform/mod.rs`](../crates/inflow-storage/src/platform/mod.rs)），保持 `secrets.json` 与 `vault.key` 的原子写与按 `INFOWORLD_DATA_DIR` 多库隔离特性不变；
  2. **极小化 Keychain 弹窗**：整个应用仅在登录钥匙串维护 **1 个** 32 字节随机 KEK（`service = "com.inflow.desktop.secret-store"`，`account = "kek-v1"`，访问属性 `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`），由 `OnceLock` 在进程生命周期内安全缓存，避免频繁解析/后台任务触发多次系统认证框。
- **格式与加解密**：
  - 在 `SecretStoreKind` 新增变体 `MacosKeychainAead`，线缆字符串（`as_str()`）为 `"macos_keychain_aead"`；
  - `protect(plaintext)`：使用 `ring::rand::SystemRandom` 生成 12 字节随机 nonce，通过 `ring::aead::AES_256_GCM`（空 AAD）封存，输出负载格式 `0x01 (1B version) || nonce (12B) || ciphertext || tag (16B)`；
  - `unprotect(ciphertext)`：校验版本字节 `0x01` 与最小长度，取 KEK 解密并验证 GCM Tag。
- **修复 [`secrets.rs`](../crates/inflow-storage/src/secrets.rs) 硬编码**：
  - `encode_entry` 改为校验 `self.store.kind() != SecretStoreKind::Unavailable`（再写为 `kind.as_str()`）；
  - `decode_entry` 改为校验 `entry.kind == self.store.kind().as_str()`，既支持 macOS `macos_keychain_aead`，又保持严格跨平台隔离（从 Windows 拷贝过来的 `dpapi_current_user` 密文在 macOS 上仍明确报 `secret_not_supported`）。
- **无证书 ad-hoc 签名的重要行为说明与边界**：
  - 由于无 Apple Developer ID，每次重新编译或应用内升级后可执行文件的 ad-hoc CDHash 会变化，macOS Keychain 可能在首次读取时再次弹出钥匙串访问确认框（且 `inflow.app` 与独立 CLI/MCP 二进制 `inflow` 之间无同一 Team ID + Keychain Access Group 签名时，跨进程共享 KEK 也可能触发一次确认），需在文档/引导中说明点击「始终允许 / Always Allow」；
  - 在无交互式钥匙串会话（如未解锁 Keychain 的 SSH 后台）下，创建或读取 KEK 失败必须 Fail-Closed 返回 `ErrorCode::SecretStoreError`，禁止任何形式退化为本地固定密钥或明文。

### 2.3 数据目录与单实例文件锁

- **数据目录**：[`paths.rs`](../crates/inflow-storage/src/paths.rs#L468-L481) 的 `home_directory()` 已按 `["USERPROFILE", "HOME"]` 顺序解析，在 macOS 下自然落到 `~/.infoworld`；无需改动路径解析逻辑，仅将注释与错误提示从 Windows 专属表述拓展为通用表述。
- **单实例进程锁（`WorkerFileLock`）**：
  - 在 [`crates/inflow-core/src/core.rs`](../crates/inflow-core/src/core.rs#L205-L286) 为 `#[cfg(unix)]` 实现基于 `libc::flock(fd, LOCK_EX | LOCK_NB)` 的文件锁（绑定到 `<data>/tmp/jobs.worker.lock`）；
  - 当返回 `EWOULDBLOCK` / `EAGAIN` 时，与 Windows `ERROR_SHARING_VIOLATION` 对齐返回 `ErrorCode::JobStateError`（`details["name"] = "jobs.worker"`，`details["reason"] = "already_running"`）；
  - 延续既有 `prev_owner_id` 读写与清理逻辑，进程崩溃时内核自动关闭 fd 并释放 `flock`，保证次日重启可无缝接管租约。

---

## 3. 文件监控、电源节能与文件夹边界（`inflow-core/src/watch` & `folder.rs`）

### 3.1 强制启用 macOS FSEvents

- 在根 [`Cargo.toml`](../Cargo.toml#L34) 中将 `notify` 依赖调整为：
  ```toml
  notify = { version = "8", default-features = false, features = ["macos_fsevent"] }
  ```
- 启用 `macos_fsevent` 后（仅在 macOS 生效，不影响 Windows 构建），`RecommendedWatcher` 将使用内核级 `FSEvents` 流而非 `kqueue`：单目录树仅消耗少量内核监听句柄，彻底避免监控大型项目文件夹时耗尽进程文件描述符上限，且与现有 `WatchRouter` 的根合并与前缀路由契合。

### 3.2 电源感知、休眠唤醒监听与 E-Core QoS（[`watch/platform.rs`](../crates/inflow-core/src/watch/platform.rs)）

1. **同步电源快照（`query_system_power_state`）**：
   - 调用 `IOKit`（`IOPSCopyPowerSourcesInfo` / `IOPSGetProvidingPowerSourceType` / `IOPSCopyPowerSourcesList` / `IOPSGetPowerSourceDescription`）解析 `on_ac`（是否接通 `AC Power`）与 `battery_percent`（`kIOPSCurrentCapacityKey` / `kIOPSMaxCapacityKey`）；
   - 通过 `objc2-foundation` 读取 `NSProcessInfo.processInfo.isLowPowerModeEnabled()` 映射到 `energy_saver`（系统低电量模式开启即切为 `PowerProfile::EcoSaver`）。
2. **异步电源与休眠事件监听（`spawn_power_broadcast_listener`）**：
   - 在独立后台线程启动 `CFRunLoop`，同时注册：
     - `IOPSNotificationCreateRunLoopSource`：电源插拔或电量变化推送 `PowerEvent::StatusChanged(...)`；
     - `IORegisterForSystemPower`：监听 `kIOMessageSystemWillSleep`（推送 `PowerEvent::Suspend`，记得及时调用 `IOAllowPowerChange` 避免卡住系统休眠）与 `kIOMessageSystemHasPoweredOn`（推送 `PowerEvent::Resume`，唤醒后触发现有 10 秒延迟对账）；
     - `NSProcessInfoPowerStateDidChangeNotification`：捕捉用户在控制中心切换低电量模式。
   - `PowerListenerHandle::drop` 通过 `CFRunLoopStop` 唤醒并回收监听线程。
3. **Apple Silicon 能效核节流（`EcoQosGuard`）**：
   - 在 `#[cfg(target_os = "macos")]` 下，通过 `libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0)` 将后台监控扫描与解析线程降至后台 QoS（优先调度到 Apple Silicon E-cores，降低功耗与风扇噪声）；
   - 进入前保存 `pthread_get_qos_class_np`，`Drop` 时恢复原有 QoS 级别与相对优先级。

### 3.3 云端占位符防误水合与驱动器类型识别

- **防误水合（`is_cloud_placeholder_meta`）**：
  - 在 macOS 上通过 `std::os::darwin::fs::MetadataExt::st_flags()` 检查 `SF_DATALESS`（`0x4000_0000`），该标记由 APFS 与 macOS FileProvider 统一维护，同时覆盖 **iCloud Drive**、**macOS 版 OneDrive**、**Google Drive** 与 **Dropbox** 的云端未下载占位文件；
  - 叠加检查 `.icloud` 传统占位文件名后缀，确保 `stat_file_meta` 在不 `open()` 读取文件内容的前提下准确返回 `FileStatOutcome::CloudPlaceholder`。
- **驱动器类型（`detect_drive_kind_os`）**：
  - 使用 `libc::statfs` 读取 `f_flags` 与 `f_fstypename`：若未设置 `MNT_LOCAL` 或文件系统类型为 `smbfs`、`nfs`、`afpfs`、`webdav`、`cifs`，返回 `WatchDriveKind::Network`；
  - 对本地卷使用 `NSURL::fileURLWithPath` 查询 `NSURLVolumeIsRemovableKey` / `NSURLVolumeIsEjectableKey` 区分 `WatchDriveKind::Removable`（外接 U 盘/移动硬盘）与 `WatchDriveKind::Fixed`。
- **写入锁定探测（`is_file_write_locked`）**：保留现有 1.5s `QUIESCENCE_PROBE_DELAY` 静默期探测，并在 `#[cfg(unix)]` 下通过非阻塞 `fcntl(F_GETLK)` / `flock(LOCK_SH | LOCK_NB)` 辅助识别部分持有咨询锁的写入进程。

### 3.4 路径规范化、系统目录红线与噪音过滤

1. **路径前缀键规范化（[`watch/filter.rs`](../crates/inflow-core/src/watch/filter.rs)）**：
   - 处理 macOS 常见系统符号链接映射（如 `/var` → `/private/var`、`/tmp` → `/private/tmp`）；
   - 针对 APFS/HFS+ 默认大小写不敏感且保留 Unicode NFD 分解的特性，在 `#[cfg(target_os = "macos")]` 下对事件路径键执行规范化（小写折叠 + 末尾 `/` 裁剪，必要时统一 NFC/NFD 比对），防止 FSEvents 上报路径与 `canonicalize` 后存库路径因大小写或组合重音字符编码差异无法匹配。
2. **噪音文件与 Bundle 跳过**：
   - 在 [`watch/filter.rs`](../crates/inflow-core/src/watch/filter.rs) 的 `is_temp_or_noise_filename` 增加 `._*`（AppleDouble 资源分叉文件）、`.Spotlight-V100`、`.Trashes`、`.fseventsd`、`.TemporaryItems`、`.DocumentRevisions-V100`、`__MACOSX`；
   - 在 [`inflow-parsing/src/folder.rs`](../crates/inflow-parsing/src/folder.rs#L81-L103) 将上述目录纳入 `IGNORED_DIR_NAMES`，同时把 macOS Package Bundle（如 `.app`、`.framework`、`.photoslibrary`、`.fcpbundle`）视为不透明包而非普通源码目录树进行深层递归，避免吞入海量内部资源文件。
3. **禁止收入的系统根目录（[`inflow-core/src/folder.rs`](../crates/inflow-core/src/folder.rs#L188-L208)）**：
   - 在 `#[cfg(not(windows))]` 的 `is_disallowed_root_or_system_dir` 中补充 `/applications`、`/private`、`/private/var`、`/private/etc`、`/private/tmp`、`/volumes`、`/cores`（已有 `/`、`/bin`、`/sbin`、`/usr`、`/etc`、`/var`、`/dev`、`/proc`、`/sys`、`/system`、`/library`）。

---

## 4. 本地解析、OCR、ASR 与向量嵌入（`inflow-parsing` & `inflow-rag`）

### 4.1 PDFium 动态库（[`pdf_render.rs`](../crates/inflow-parsing/src/pdf_render.rs)）

- 按目标平台定义文件名常量：
  ```rust
  #[cfg(windows)]
  pub const PDFIUM_DLL_FILE_NAME: &str = "pdfium.dll";
  #[cfg(target_os = "macos")]
  pub const PDFIUM_DLL_FILE_NAME: &str = "libpdfium.dylib";
  ```
- 环境变量仍沿用 `IW_PDFIUM_DLL`（文档说明其指向当前平台动态库路径）；
- **发现顺序补充**：在 `discover_resolution()` 中，`#[cfg(target_os = "macos")]` 增加检查 `current_exe().parent()/../Resources/libpdfium.dylib`（即 `.app/Contents/Resources/libpdfium.dylib`），确保桌面主程序与包内 `inflow` CLI/MCP sidecar（位于 `Contents/MacOS/`）直接运行均可自动发现同一份 PDFium；开发回退路径保留 `.venv/lib/python*/site-packages/pypdfium2_raw/libpdfium.dylib`；
- **二进制获取与校验**：CI 与本地打包脚本从 PyPI `pypdfium2 5.15.2` 拉取 `macosx_13_0_arm64` wheel，严格核对 wheel 与内部 `libpdfium.dylib` 的 SHA-256 校验值后再打包。

### 4.2 原生 Apple Vision OCR（新增 `crates/inflow-parsing/src/macos_ocr.rs`）

- **能力实现**：在 `inflow-parsing` 添加 `[target.'cfg(target_os = "macos")'.dependencies]`（`objc2`、`objc2-foundation`、`objc2-vision`），实现 `AppleVisionOcrEngine`（`name() = "apple-vision"`）：
  - 在 `objc2::rc::autoreleasepool` 内创建 `NSData` → `VNImageRequestHandler::initWithData_options` → `VNRecognizeTextRequest`；
  - 配置识别级别为 `VNRequestTextRecognitionLevel::Accurate`、开启 `usesLanguageCorrection = true`、`automaticallyDetectsLanguage = true`（macOS 13+），默认候选语言顺序 `["zh-Hans", "zh-Hant", "en-US"]`（支持用户在设置中覆盖，空值自动检测）；
  - 无需额外安装任何系统语言包即可直接离线识别中英文及混排扫描件，稳定映射 `ocr_unavailable` / `ocr_failed` / `ocr_no_text` 错误码；非 macOS 目标提供同接口 `#[cfg(not(target_os = "macos"))]` 不可用占位类型以便跨平台单测 type-check。
- **配置与自动装配（[`settings.rs`](../crates/inflow-parsing/src/settings.rs) & [`builtin.rs`](../crates/inflow-parsing/src/builtin.rs)）**：
  - `OCR_ENGINE_MODES` 扩展为 `["auto", "off", "tesseract", "windows", "apple_vision"]`（保留 `"windows"` 以兼容跨平台同步库配置，仅在非 Windows 选择时诚实报告 `ocr_unavailable`）；
  - `auto_ocr_engine` 在 `#[cfg(target_os = "macos")]` 下按 `AppleVisionOcrEngine -> TesseractOcrEngine` 顺序选取，`auto` 无可用时回退给出可读提示。

### 4.3 `whisper-cli` Metal 静态构建与 Homebrew `PATH` 兜底

- **单文件 Metal 加速 `whisper-cli`**：从仓库固定版本 `whisper.cpp v1.9.6`（commit `96ec4d9823e9d0211944172da35f9f29134af990`）源码编译：
  ```bash
  cmake -S src -B build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=14.0 \
    -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF \
    -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_ACCELERATE=ON
  cmake --build build --config Release --target whisper-cli --parallel
  ```
  - `-DGGML_METAL_EMBED_LIBRARY=ON` 将 Metal shader 内嵌进二进制，`BUILD_SHARED_LIBS=OFF` 消除外部 `libggml*.dylib` 依赖，产出单文件 `desktop/src-tauri/binaries/whisper-cli-aarch64-apple-darwin`，开箱即用享受 Apple Silicon GPU 推理加速。
- **修复 Finder 启动 `.app` 的 `PATH` 盲区（[`asr.rs`](../crates/inflow-parsing/src/asr.rs#L807-L827) & [`ocr.rs`](../crates/inflow-parsing/src/ocr.rs#L360-L380)）**：
  - 从 Finder / Spotlight 启动的 macOS GUI 进程默认 `PATH` 仅包含 `/usr/bin:/bin:/usr/sbin:/sbin`，不含 Homebrew 路径；
  - 在 `resolve_executable()` 的 `#[cfg(target_os = "macos")]` 分支，当标准 `PATH` 未命中时，追加探测 `["/opt/homebrew/bin", "/usr/local/bin"]` 以及 `current_exe().parent()`，确保无需用户手工改系统环境变量即可找到 `brew install ffmpeg` / `brew install tesseract`。

### 4.4 本地 ONNX 向量嵌入（[`inflow-rag`](../crates/inflow-rag/Cargo.toml)）

- 在非 Windows 平台，[`crates/inflow-rag/Cargo.toml`](../crates/inflow-rag/Cargo.toml#L27-L28) 已声明不带 `directml` 的 `fastembed`；在 `aarch64-apple-darwin` 上 `ort = "=2.0.0-rc.15"` 会拉取并静态链接官方 macOS arm64 ONNX Runtime，**无需随安装包分发任何额外推理 DLL/dylib**。
- **分步落地策略**：
  1. **首期（稳定优先）**：macOS 下 `EmbeddingDevice::Auto` 默认走 Apple Silicon NEON / Accelerate CPU 推理（现有目录模型均为 INT8 量化 `onnx/model_int8.onnx`，在 M 系列 CPU 上吞吐与延迟表现已很理想），`provider.rs` 行为与现有 `if !cfg!(windows)` 一致；
  2. **二期（实机基准后可选开启）**：在真机对 `bge-small-zh-v1.5`、`bge-m3`、`all-MiniLM-L6-v2` 实测 `ort` 的 `CoreMLExecutionProvider`；鉴于 INT8 动态量化 Transformer 在 CoreML 上易出现算子回退 CPU 拷贝反而变慢的现象，仅当实测吞吐提升且向量余弦相似度精度无损时，才在 `#[cfg(target_os = "macos")]` 下接入 CoreML EP 并保留运行时失败自动回退 CPU 机制。

---

## 5. Tauri 桌面壳与 macOS 原生体验（`desktop/src-tauri`）

所有桌面壳实现严格保持在 Apple 原生框架内（`objc2` / `core-foundation` / Carbon），**不引入 `Command::new`**，完全符合 [`no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs)。

### 5.1 Finder 定位与系统打开（[`commands/folder.rs`](../desktop/src-tauri/src/commands/folder.rs)）

- 清理现有 `#[cfg(not(windows))]` 下重复定义的 `open_external_url`；
- 新增 `#[cfg(target_os = "macos")]` 实现，使用 `objc2-app-kit::NSWorkspace::sharedWorkspace()`：
  - `open_external_url(url)`：`NSURL::URLWithString` → `workspace.openURL(&nsurl)`（严格保留 `validate_external_http_url` 仅放行 `http://`/`https://`）；
  - `open_with_default_app(location)`：`NSURL::fileURLWithPath` → `workspace.openURL(&file_url)`（用系统默认应用打开文件，或用 Finder 打开目录）；
  - `reveal_in_file_manager` / `select_in_file_manager`：
    - `ResolvedItemLocation::Directory(dir)`（仅 `open_item_location`）：`workspace.openURL(&dir_url)`；
    - `ResolvedItemLocation::SelectTarget(target)` 与 `reveal_item_in_file_manager`：构造 `NSArray` 传入 `workspace.activateFileViewerSelectingURLs(&urls)`，精准唤醒 Finder 并高亮选中文件或文件夹本身（对齐 Windows `SHOpenFolderAndSelectItems` 语义）。

### 5.2 原生文件与文件夹选择器（[`commands/window.rs`](../desktop/src-tauri/src/commands/window.rs)）

- **关键线程模型约束**：macOS AppKit 的 `NSOpenPanel` **必须在主线程运行**（不同于 Windows `GetOpenFileNameW` / `IFileOpenDialog` 可以在 `spawn_blocking` 工作线程模态弹出，在后台线程调用 `NSOpenPanel` 会触发 AppKit 主线程断言崩溃）；
- 因此在 macOS 实现中，`pick_files` 与 `pick_folder`（均保留为纯窗口 command，注入 `app: tauri::AppHandle` 而不接触 `IwCore`）继续持有 `BlurHideGuard` 防快搜窗误隐藏，内部通过 `app.run_on_main_thread` 创建 `NSOpenPanel`，配置 `canChooseFiles` / `canChooseDirectories` / `allowsMultipleSelection` 与扩展名过滤（`UTType` / `allowedFileTypes`），调用 `beginWithCompletionHandler`（或主线程模态 `runModal`）通过 `tokio::sync::oneshot` 回传绝对路径结果。

### 5.3 系统级全局热键（[`hotkey.rs`](../desktop/src-tauri/src/hotkey.rs)）

- **技术选型**：使用 **Carbon `RegisterEventHotKey` + `InstallApplicationEventHandler`**（`HIToolbox.framework`）：
  - 与 `CGEventTap` 相比，**无需向用户申请「辅助功能（Accessibility）」或「输入监控（Input Monitoring）」TCC 权限**，ad-hoc 签名下也能直接稳定工作，且应用内无密码/敏感按键窃听面；
  - 注册/注销在主线程事件循环中即时完成，`rebind` 通过 `app.run_on_main_thread` 原生切换槽位。
- **默认键位与保留键规则**：
  - 现有 `DEFAULT_SHORTCUT` 为 `"Alt+Space"`，在 macOS 下 `Alt` 即 `Option` 键（`Option+Space`），**不会与 macOS 系统 Spotlight（`Cmd+Space`）冲突**，可作为跨平台一致默认值（仅界面展示与默认提示文本在 macOS 渲染为 `Option+Space`）；
  - 在 `hotkey.rs` 中将 `ParsedShortcut` 的跨平台主键识别与 Windows `vk` / macOS Carbon 虚拟键码（`kVK_ANSI_*` / `kVK_Space` / `kVK_F1..F12` 等）拆分为按平台映射；
  - `is_reserved_system_shortcut` 在 `#[cfg(target_os = "macos")]` 新增拦截 macOS 系统级保留组合：`Cmd+Q`、`Cmd+W`、`Cmd+H`、`Cmd+M`、`Cmd+Tab`、`Cmd+Space`（Spotlight）、`Cmd+Option+Escape`（强制退出）。

### 5.4 快速搜索浮窗与桌面悬浮球（[`quick_search.rs`](../desktop/src-tauri/src/quick_search.rs) & [`floating.rs`](../desktop/src-tauri/src/floating.rs)）

1. **透明无边框窗口**：在 [`desktop/src-tauri/Cargo.toml`](../desktop/src-tauri/Cargo.toml) 为 `tauri` 启用 `macos-private-api`（`[target.'cfg(target_os = "macos")'.dependencies]`），并在 `tauri.macos.conf.json` 设置 `"macOSPrivateApi": true`，使 `floating`（96×96 双面片磁贴）与 `quick-search`（780 宽圆角浮窗）实现真透明背景与原生圆角阴影控制。
2. **全屏空间（Spaces）与非激活主窗聚焦**：
   - 在 `setup()` 初始化 `floating` 与 `quick-search` 时，通过 `window.ns_window()` 设置 `NSWindowCollectionBehavior::CanJoinAllSpaces | FullScreenAuxiliary`（且对 `floating` 设置 `hidesOnDeactivate = false`），保证用户切换全屏 App 或虚拟桌面时悬浮球与快捷搜索依然可用；
   - `force_window_foreground` 在 macOS 下调用 `NSApplication::sharedApplication().activateIgnoringOtherApps(true)` 并对 `quick-search` 执行 `makeKeyAndOrderFront`，确保按下 `Option+Space` 时无需拉起 `main` 窗口即可立刻输入。
3. **多屏光标定位与坐标原点转换**：
   - `resolve_active_monitor` 在 `#[cfg(target_os = "macos")]` 下读取 `NSEvent::mouseLocation`（Cocoa 全局坐标：主屏左下角为原点、Y 轴向上、单位为逻辑点）匹配 `NSScreen::screens`（取 `visibleFrame` 排除菜单栏与 Dock），转换为 **Tauri 物理坐标（主屏左上角为原点、Y 轴向下）**：
     $$y_{\text{top-left}} = (\text{primaryFrameHeight} - (\text{visibleFrame.y} + \text{visibleFrame.height})) \times \text{scale}$$
   - `floating.rs` 的 `clamp_to_monitor`、`resolve_position` 与 `PhysicalPosition` 持久化逻辑由此可完全复用，无需修改算法本体。

### 5.5 原生菜单栏（`NSMenu`）、Dock 行为与系统托盘（[`lib.rs`](../desktop/src-tauri/src/lib.rs) & [`tray.rs`](../desktop/src-tauri/src/tray.rs)）

- **原生应用菜单（`NSMenu`）**：Tauri 应用在 macOS 若不挂载标准菜单栏，WKWebView 内置文本输入将**无法响应 `Cmd+C`/`Cmd+V`/`Cmd+X`/`Cmd+A`/`Cmd+Z`**。需在 `lib.rs::setup` 的 `#[cfg(target_os = "macos")]` 中构建标准菜单：
  - **应用菜单（「信息流」)**：含「关于信息流」、隐藏（`Cmd+H`）、隐藏其他、退出（`Cmd+Q` —— 显式绑定菜单动作调用 `tray::request_app_exit(app)`，防止 `Cmd+Q` 触发 `ExitRequested` 后被 `should_prevent_app_exit` 静默吞掉）；
  - **编辑菜单（「编辑」）**：标准 `PredefinedMenuItem` 撤销、重做、剪切、拷贝、粘贴、全选；
  - **窗口菜单（「窗口」）**：最小化（`Cmd+M`）、关闭当前窗口（`Cmd+W`，走关闭隐藏而非退出）。
- **Dock 图标点击恢复（`RunEvent::Reopen`）**：在 [`lib.rs`](../desktop/src-tauri/src/lib.rs#L217-L269) 的 `app.run` 回调增加：
  ```rust
  #[cfg(target_os = "macos")]
  tauri::RunEvent::Reopen { has_visible_windows, .. } => {
      if !has_visible_windows {
          let _ = tray::show_main_window(app_handle);
      }
  }
  ```
  解决主窗口关闭隐藏后用户点击 Dock 图标无反应的问题。
- **状态栏（Menu Bar）托盘适配（[`tray.rs`](../desktop/src-tauri/src/tray.rs)）**：
  - macOS 状态栏图标使用黑白单色模板图标（`icons/tray-macos-template.png` / `@2x`），创建 `TrayIconBuilder` 时在 `#[cfg(target_os = "macos")]` 开启 `.icon_as_template(true)` 与 `.show_menu_on_left_click(true)`（符合 macOS 菜单栏左键展开菜单习惯；「打开主窗口」与「快速搜索」均在菜单内一键可达）。

### 5.6 开机自启动（[`autostart.rs`](../desktop/src-tauri/src/autostart.rs)）

- 首期采用 **Per-User LaunchAgent（`~/Library/LaunchAgents/com.inflow.desktop.plist`）**：
  - 完全基于纯文件读写，无需 `Command::new` 调用 `launchctl`，支持直接配置 `ProgramArguments` 为 `[<exe_path>, "--autostart"]` 实现静默启动驻留，且**不依赖 Apple Developer ID 签名**即可生效；
  - 写入前校验当前可执行文件路径：若位于 `/Volumes/`（DMG 只读挂载镜像内直接运行）或包含 `/AppTranslocation/`（Gatekeeper 路径随机化沙箱），拒绝注册并返回清晰中文提示「请先将应用拖入“应用程序”文件夹后再开启开机启动」，避免在系统里留下失效启动项；
  - 关闭自启时删除该 `.plist` 文件并同步清理历史遗留状态。

### 5.7 Tauri 配置拆分、打包脚本与构建守卫

1. **按平台拆分 Tauri 配置**：
   - [`desktop/src-tauri/tauri.conf.json`](../desktop/src-tauri/tauri.conf.json)：保留跨平台公共窗口、CSP、productName、identifier、version 与公共图标；`beforeBuildCommand` 改为 `"npm run build && node ../scripts/prepare-tauri-bundle.mjs"`；
   - 新增 `desktop/src-tauri/tauri.windows.conf.json`：迁入 Windows 专属的 `bundle.targets: ["nsis", "msi"]`、`externalBin`、`resources`（`pdfium.dll`、`DirectML.dll`）与 `bundle.windows`；
   - 新增 `desktop/src-tauri/tauri.macos.conf.json`（Tauri 2 会按当前 OS 自动合并同名平台配置文件）：
     - `app.macOSPrivateApi: true`；
     - `bundle.targets: ["app", "dmg"]`；
     - `bundle.icon`: 增加 `icons/icon.icns`；
     - `bundle.externalBin`: `["binaries/inflow", "binaries/whisper-cli"]`；
     - `bundle.resources`: `{ "binaries/libpdfium.dylib": "libpdfium.dylib" }`（不再携带 `DirectML.dll`）；
     - `bundle.macOS`: `minimumSystemVersion: "14.0"`、`hardenedRuntime: false`（与 ad-hoc 签名及自由加载 Homebrew / 自选路径模型兼容；若未来升级正式签名则同步启用 `hardenedRuntime: true` 与 `entitlements.plist`）、自定义 `Info.plist` 合并项（`NSDesktopFolderUsageDescription`、`NSDocumentsFolderUsageDescription`、`NSDownloadsFolderUsageDescription`、`NSRemovableVolumesUsageDescription`、`NSNetworkVolumesUsageDescription` 中文权限用途说明）。
2. **构建脚本与图标资源**：
   - 更新 [`desktop/src-tauri/build.rs`](../desktop/src-tauri/build.rs)：按 `CARGO_CFG_TARGET_OS` 检查对应平台 staged 产物（Windows 校验 `.exe` + `pdfium.dll` + `DirectML.dll`；macOS 校验 `inflow-aarch64-apple-darwin`、`whisper-cli-aarch64-apple-darwin` 与 `libpdfium.dylib`），并 watch `icons/icon.icns` 与 `icons/tray-macos-template.png`；
   - 更新 [`desktop/src-tauri/src/lib.rs`](../desktop/src-tauri/src/lib.rs#L17-L25)：按 `#[cfg(target_os = "macos")]` 定义 `PDFIUM_DLL_NAME = "libpdfium.dylib"` 与 `WHISPER_CLI_NAME = "whisper-cli"`；
   - 新增跨平台 `scripts/prepare-tauri-bundle.mjs`（逐步取代 Windows 独占的前置打包钩子，`scripts/prepare-tauri-bundle.ps1` 仍可由 `build.bat` / Windows 独立工具兼容保留）：在 macOS 下编译 `inflow-cli` release 二进制、校验或拷贝 `libpdfium.dylib` 与 `whisper-cli-aarch64-apple-darwin`、用 `file` / `lipo -archs` 校验 Mach-O `arm64` 架构，并用 `otool -L` 断言无对本地 Homebrew/构建机绝对路径的非系统 dylib 泄漏。

---

## 6. 前端界面与 WKWebView 兼容性（`desktop/src`）

前端底层已具备良好跨平台兼容性：[`assetUrl.ts`](../desktop/src/lib/assetUrl.ts#L29-L33) 已在非 Windows 浏览器内核使用 `inflow-asset://localhost/...`；[`App.tsx`](../desktop/src/app/App.tsx#L202) 与 [`SearchHeroBar.tsx`](../desktop/src/components/search-home/SearchHeroBar.tsx#L386) 已同时识别 `ctrlKey || metaKey`。适配工作聚焦在以下 5 项体验打磨：

1. **平台识别工具（新增 `desktop/src/lib/platform.ts`）**：封装 `isMacOS()` / `isWindows()`，避免平台判断分散在各组件内。
2. **快捷键录制与预设（[`quickSearchShortcut.ts`](../desktop/src/lib/quickSearchShortcut.ts) & [`QuickSearchSettingsSection.tsx`](../desktop/src/components/settings/QuickSearchSettingsSection.tsx)）**：
   - 保持内部存储与 Rust `ParsedShortcut` 一致（支持 `Win`/`Meta`/`Cmd` 互认），在 macOS UI 展示层与录制提示中将 `metaKey` 展示为 `Cmd`（`⌘`）、`Alt` 展示为 `Option`（`⌥`）；
   - macOS 预设快捷组合提供：`Option+Space`、`Ctrl+Option+Space`、`Cmd+Shift+Space`、`Option+K`；同步校验并提示 macOS 系统保留快捷键。
3. **去 Windows 硬编码文案**：
   - [`OnboardingApiStep.tsx`](../desktop/src/components/onboarding/OnboardingApiStep.tsx#L582)：「DPAPI 加密存储」→ macOS 显示「系统钥匙串加密存储」；
   - [`GeneralSettingsSection.tsx`](../desktop/src/components/settings/GeneralSettingsSection.tsx#L149-L189)：自启说明由「Windows 系统 / 系统托盘与桌面悬浮球」在 macOS 替换为「登录 macOS 后自动静默启动，仅驻留顶部菜单栏与桌面悬浮球」；
   - [`ParsingSettingsSection.tsx`](../desktop/src/components/settings/ParsingSettingsSection.tsx#L11-L214)：macOS OCR 下拉选项展示「自动（优先 Apple Vision OCR）」「Apple Vision 内置 OCR」「Tesseract（可选）」「关闭 OCR」；隐藏仅对 Windows 生效的「Windows OCR 语言标签」输入框；占位符移除 `.exe` 后缀；
   - [`EmbeddingSettingsSection.tsx`](../desktop/src/components/settings/EmbeddingSettingsSection.tsx#L35-L59)：macOS 隐藏 `DirectML` 专属文案（首期默认 CPU，显示 `CPU（Apple Silicon）`）；
   - [`FolderContentViewer.tsx`](../desktop/src/components/presenters/FolderContentViewer.tsx#L658) 等处：「在资源管理器中定位」在 macOS 显示「在访达中显示」；
   - [`UpdateSettingsCard.tsx`](../desktop/src/components/settings/UpdateSettingsCard.tsx#L14-L25)：`installKindLabel` 新增 `"macos_app"` →「macOS 应用版」。
4. **字体栈优化（[`tokens.css`](../desktop/src/styles/tokens.css#L79-L83)）**：
   - `--font-sans` 最前方补充 `-apple-system, BlinkMacSystemFont, "SF Pro Text"`，确保 macOS 英文字母与数字自动使用原生 San Francisco，中文使用 PingFang SC。
5. **WKWebView 原件 PDF 预览兜底**：
   - [`tauri.conf.json`](../desktop/src-tauri/tauri.conf.json#L63) 的 `csp` 补充 `object-src 'self' inflow-asset: http://inflow-asset.localhost blob:`；
   - 在 macOS WKWebView 实测 [`FormatContentViewer.tsx`](../desktop/src/components/presenters/FormatContentViewer.tsx#L771-L782) 的 `<object data="inflow-asset://...">` 内嵌 PDF 能力：若 WKWebView 对自定义协议 `<object>` 限制展示，自动降级为受控 `fetch -> Blob URL`（受大小上限约束）或展示「用系统默认程序预览」操作按钮（复用 `open_item_with_default_app` 调起 macOS「预览.app」）。

---

## 7. 自动更新、无证书 ad-hoc 分发与 CI/CD

### 7.1 `inflow-updater` 与 `updater.rs` 扩展（保持 `schemaVersion = 1`）

- **[`crates/inflow-updater/src/lib.rs`](../crates/inflow-updater/src/lib.rs)**：新增 `pub const PLATFORM_MACOS_ARM64: &str = "macos-aarch64";` 与编译期 `current_platform_key()`。
- **[`crates/inflow-updater/src/manifest.rs`](../crates/inflow-updater/src/manifest.rs)**：
  - `InstallKind` 新增 `MacosApp`（`#[serde(rename = "macos_app")]`）；
  - `PlatformAssets` 新增可选字段 `app_tar_gz: Option<AssetEntry>`（用于应用内静默替换，使用 `tar`/`ditto` 保留 `.app` 内部符号链接与 Mach-O 权限）与 `dmg: Option<AssetEntry>`（用于首次手动下载安装），均标注 `#[serde(default, skip_serializing_if = "Option::is_none")]`。既有的 Windows 客户端不校验未知平台键且新字段对 Windows 平台省略，实现 **100% 向后兼容**；
  - 对应扩展 `inflow-updater-sign build-manifest` 参数（支持同时传入 `--windows-nsis` / `--windows-msi` / `--windows-portable` / `--macos-arm64-app` / `--macos-arm64-dmg` 或按 `--platform` 组网，同时保持旧参数向后兼容）。
- **[`desktop/src-tauri/src/updater.rs`](../desktop/src-tauri/src/updater.rs)**：
  - `build_release_info` 通过 `current_platform_key()` 选用 `macos-aarch64` 资产；
  - `detect_install_kind` 在 `#[cfg(target_os = "macos")]` 下检查 `exe_path` 是否位于 `*.app/Contents/MacOS/` 且非调试模式 → 返回 `InstallKind::MacosApp`；
  - 若检测到 `.app` 正在 `/Volumes/`（DMG 镜像）或 `/AppTranslocation/` 中运行，标记 `can_install_in_app = false` 并给出清晰指引：「当前应用运行在只读磁盘镜像或临时隔离目录，请先拖入“应用程序”文件夹后再使用应用内更新」。
- **[`crates/inflow-updater/src/launcher.rs`](../crates/inflow-updater/src/launcher.rs)**：
  - `#[cfg(target_os = "macos")]` 生成脱离式 `/bin/sh` 更新脚本（通过 `nohup /bin/sh ... >/dev/null 2>&1 &` 后台脱离子进程启动）：
    1. 轮询 `kill -0 "$TARGET_PID"` 等待主进程优雅退出（最长 30 秒，确保 `IwCore::shutdown` 完成并释放 `flock`）；
    2. 校验已解包 staging 中的新版 `inflow.app/Contents/MacOS/inflow-desktop` 存在且可执行；
    3. 检查目标 `.app` 所在父目录可写（若不可写，例如未归属当前用户的全局路径，写日志退出并提示用户通过 DMG 手动覆盖）；
    4. 同卷备份旧版 `inflow.app` → 原子 `mv` 替换新版 `.app`（失败自动回滚备份）→ 若新版含 quarantine 扩展属性则执行 `xattr -dr com.apple.quarantine` → 执行 `open -n "<app_bundle>"` 重启新版应用。

### 7.2 无证书 ad-hoc 分发策略与将来平滑升级路径

- **构建期签名**：由于当前无 Apple Developer ID 证书，CI 在 `tauri build` 完成后对 `inflow.app` 内层原生产物（`Contents/MacOS/inflow`、`Contents/MacOS/whisper-cli`、`Contents/Resources/libpdfium.dylib`）及最外层 `.app` 执行确定性 ad-hoc 重签（`codesign --force --deep --sign -`），保证 `.app` 内部哈希完整性，并重新打包 `.app.tar.gz` 与 `.dmg`；
- **Gatekeeper 首次引导**：未公证的 `.dmg` / `.app` 在 macOS Sequoia（15+）直接双击打开会触发 Gatekeeper「无法验证开发者 / 已移至废纸篓」拦截，Release Notes 与用户文档固定附带两步启用指引：
  1. 将 `inflow.app` 拖入 `/Applications`；
  2. 在终端执行 `xattr -dr com.apple.quarantine /Applications/inflow.app` 后再打开（或在「系统设置 → 隐私与安全性」中确认允许）。
- **未来零破坏升级至正式签名**：所有架构均不阻断未来接入 Developer ID：只需在 GitHub Secret 补入 `APPLE_CERTIFICATE`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID` / App-Specific Password 与 `APPLE_TEAM_ID`，启用 `tauri.macos.conf.json` 的 `hardenedRuntime: true` 与 `entitlements.plist` 即可无缝切换为受公证（Notarized）版本。

### 7.3 CI/CD 流水线改造（`.github/workflows/`）

1. **重构发布流水线（[`.github/workflows/release.yml`](../.github/workflows/release.yml)）**：改为「版本检测 → 多平台并行构建（扇出）→ 统一签发清单与发布（扇入）」三段式：
   - **`check`（`ubuntu-latest`）**：检查 `desktop/src-tauri/tauri.conf.json` 版本号是否变更；
   - **`build-windows-x64`（`windows-latest`）**：保留既有 Windows 构建链路（`pdfium.dll`、`whisper-cli`、`DirectML.dll`、NSIS/MSI/Portable），上传平台构建产物 artifact；
   - **`build-macos-arm64`（`macos-15`）**：
     - 固定拉取 `pypdfium2-5.15.2-py3-none-macosx_13_0_arm64.whl` 并校验 `libpdfium.dylib` SHA-256；
     - 按 `v1.9.6`（commit `96ec4d9823e9d0211944172da35f9f29134af990`）源码启用 Metal + Accelerate 静态编译 `whisper-cli-aarch64-apple-darwin`；
     - 运行 `npm run tauri build` 产出 `.app` 与 `.dmg`，执行 ad-hoc `codesign`、`otool -L` 依赖检查并归档 `.app.tar.gz`，上传 `inflow-macos-arm64` artifact；
   - **`publish`（`ubuntu-latest`）**：下载上述两个 artifact，编译运行 `inflow-updater-sign build-manifest` **一次性合并生成包含 `windows-x86_64` 与 `macos-aarch64` 的单一 `update-manifest.json` 与 `.sig`**，创建/更新 GitHub Release 并推送 `update-channels` 分支。
2. **新增持续集成门禁（`.github/workflows/ci.yml`）**：
   - 在 `windows-latest` 与 `macos-15` 双平台矩阵对每次 PR 与 `master` 推送运行 Rust workspace 门禁（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）、`desktop/src-tauri` 测试（含 `no_legacy_core`）及前端 `npm test` / `npm run typecheck`，确保日常提交不会引入跨平台编译或行为回归；同时补充仓库根目录 `scripts/check.sh` 与 `scripts/check.ps1` 对齐。

---

## 8. 分阶段实施路线与验收门禁

| 阶段 | 核心交付内容 | 验收门禁与验证环境 |
| :--- | :--- | :--- |
| **Phase 1：核心可编译与 CLI/MCP 跑通**（已完成 `6a00bbd`） | 修复 `commands/folder.rs` 重复定义；实现 `UnixDirAcl`、`MacosKeychainSecretStore`、`WorkerFileLock(flock)`；开启 `notify/macos_fsevent`；支持 `libpdfium.dylib` 与 Homebrew `PATH` 发现；新增 `scripts/check.sh` 与 `.github/workflows/ci.yml` | **Windows 本地 + macOS 15.7.4 实机已验证**：`cargo test --workspace` 全绿；macOS 实机验证 `inflow add / search / mcp serve` 与密码/API Key 加密读写闭环 |
| **Phase 2：桌面壳原生能力与解析闭环**（已完成 `e088231`） | 实现 `AppleVisionOcrEngine`、`NSWorkspace` 打开/选中、`NSOpenPanel` 主线程选择器、Carbon `RegisterEventHotKey`、LaunchAgent 自启、原生 `NSMenu`（含 Edit 菜单与 `Cmd+Q`）、`RunEvent::Reopen`、透明浮窗与全屏 Spaces 支持、多屏光标坐标转换、IOKit 电源监听、`EcoQosGuard`、`WatchService::start` 就绪握手与 `PDFIUM_LOCK` 并发串行 | **Windows 本地 + macOS 15.7.4 实机已验证**：Windows workspace **2195 passed** / `desktop/src-tauri` **69 passed**；macOS workspace **2156 passed**（含 Apple Vision OCR 真实图片/扫描 PDF 与 6 项 `watch` 集成测试）/ `desktop/src-tauri` **68 passed**（含 `no_legacy_core` 10/10）与 `clippy -D warnings` 全绿；GUI 交互热键/浮窗拖拽待 Phase 3 `.app` 打包后实测 |
| **Phase 3：前端体验与本地安装包**（已完成 `9afb385`） | 生成 `icons/icon.icns` 与 `icons/tray-macos-template.png`；拆分 `tauri.macos.conf.json` / `tauri.windows.conf.json`（含 `Info.plist` 五项中文 TCC 说明；注：Tauri 2.12.7 中 `transparent` 无需 `macos-private-api`，`tauri-build` 仅静态核对顶层依赖故已移除该 no-op 特性）；跨平台 `scripts/prepare-tauri-bundle.mjs`；新增 `crates/inflow-rag/build.rs` 解决 macOS release/LTO 链接 `clang_rt.osx`；在 macOS 静态编译 Metal `whisper-cli`（`v1.9.6`）；完成前端 `platform.ts`、快捷键文案、平台提示、字体与 WKWebView PDF Blob + 预览.app 兜底 | **双端门禁 + macOS 实机打包已验证**：Windows/macOS 前端 **59 文件 / 619 passed** + `typecheck`/`build` 全绿；Windows workspace **2195 passed** / desktop **69 passed**；macOS workspace **2156 passed** / desktop **69 passed**；`CI=true npm run tauri:build` 产出 `inflow.app`（85.13 MiB）与 `inflow_0.1.7_aarch64.dmg`（34.80 MiB），ad-hoc `codesign --verify --deep --strict`、`otool -L` 与 `hdiutil verify` 全部通过（GUI 交互待图形桌面手工点检） |
| **Phase 4：多平台自动更新与发布流水线**（已完成） | `inflow-updater` 扩展 `PLATFORM_MACOS_ARM64`、`InstallKind::MacosApp`（`"macos_app"`）、向后兼容 `PlatformAssets.{app_tar_gz,dmg}`、`macos_bundle.rs` 安全解包与符号链接逃逸校验、`launcher.rs` POSIX `/bin/sh`（`ditto` + `xattr` + 原子替换回滚 + `open -n`）及 `inflow-updater-sign` 多平台参数；`updater.rs` 识别 `.app` 与拒绝 `/Volumes/`/`/AppTranslocation/` 只读升级；重构 `.github/workflows/release.yml` 为 `check` → `build-windows-x64` / `build-macos-arm64`（`macos-15` `--bundles app` + ad-hoc `codesign` + `.app.tar.gz`/`.dmg`）→ `publish` 合并签名发布 | **双平台全绿 + 端到端冒烟已验证**：Windows workspace **131 suites / 2197 passed**、`desktop/src-tauri` **70 passed**、前端 **59 文件 / 619 passed**；macOS workspace **131 suites / 2161 passed**（含 `inflow-updater` **17 passed** 实机 tar/symlink 与 `sh -n`/swap 回滚测试）、`desktop/src-tauri` **70 passed**（含 `no_legacy_core` **10/10**）、`release.yml` YAML 解析与真实 `inflow.app`/`.dmg` 合并 Windows 假包 `inflow-updater-sign` 签发验签全过 |

### 环境分工边界说明

- **可在当前 Windows 开发环境直接完成**：所有跨平台接口重构、macOS 平台模块代码编写、Windows 侧回归测试、前端改造与 Vitest / TypeScript 验证、`inflow-updater` 清单扩展与单元测试。
- **需依赖 GitHub Actions `macos-15` Runner 自动验证**：Apple Framework FFI 编译（`objc2-*`、`security-framework`、`IOKit`、Carbon）、`libpdfium.dylib` 与 Metal `whisper-cli` 构建、`cargo clippy` / `cargo test --workspace`、`tauri build` `.app` / `.dmg` 打包与 `otool -L` 检查。
- **必须由真实 Apple Silicon Mac 手工实机验收**：ad-hoc 签名下首次移除 quarantine 与 Keychain 授权弹窗体验、Carbon 全局热键（`Option+Space`）与跨全屏 Space 悬浮球表现、`NSOpenPanel`、Menu Bar 模板图标观感、WKWebView 内嵌 PDF 渲染与真实笔记本电池/低电量切换响应。

# 信息流 · inflow 应用自动更新设计方案

> 状态：已定稿并进入实施（2026-12-14）
> 仓库源：`belowthetree/inflow`（纯 GitHub 分发，零自建服务端）

---

## 1. 设计目标与选型

1. **技术路线（路线 A — 自研轻量 Rust 更新引擎）**：
   - 不引入 `tauri-plugin-updater` 及其外围插件/权限树，直接基于工作区已有依赖（`reqwest`、`rustls`、`ring`、`sha2`、`zip`、`base64`、`serde`、`chrono`）实现轻量工作区 crate `crates/inflow-updater`。
   - 原生覆盖 Windows x64 全部三种发行形态：**NSIS 安装版**、**MSI 安装版**、**免安装便携版（ZIP）**，并在开发态（`Dev`）降级为仅检查与外链。
   - 与桌面端已有单实例锁（`jobs.worker`）及「关闭主窗口默认隐藏托盘」生命周期协同，重启安装前主动释放核心锁与子进程。
2. **一步到位安全链（Ed25519 + SHA-256）**：
   - 离线生成 Ed25519 密钥对，私钥仅存于 GitHub Actions Secret `INFLOW_UPDATER_SIGNING_KEY`；公钥数组（`BUILTIN_PUBLIC_KEYS`）编入客户端，预留多公钥同时生效能力以便未来密钥轮换。
   - CI 对 `update-manifest.json` 原始字节流签出 `update-manifest.json.sig`；客户端必须**先验证 `.sig` 通过**，再校验证明版号严格大于当前版本（SemVer 2.0 防降级），最后流式下载并验证安装包精确 `size` 与 `sha256`。
   - 全部请求仅在 Rust 后端发起，保持 `desktop/src-tauri/tauri.conf.json` 的严格 `connect-src` CSP 不变。
3. **双渠道与 Changelog**：
   - 仓库根目录引入 `CHANGELOG.md`（Keep a Changelog 格式），发版流水线自动抽取对应版本章节写入 Release Notes 与 `update-manifest.json`。
   - 接入 **正式版（`stable`）** 与 **预发布版（`prerelease`）** 双更新渠道切换。

---

## 2. GitHub 双渠道信息源与预发布约束

### 2.1 清单获取策略（绕开 GitHub REST API 60 次/小时 IP 限流）

| 渠道 | 主入口（静态直连，无限流） | 兜底入口（主入口不可达时） |
| :--- | :--- | :--- |
| `stable` | `https://github.com/belowthetree/inflow/releases/latest/download/update-manifest.json`（及 `.sig`） | 提示网络异常并在需要时打开 GitHub Releases 页 |
| `prerelease` | `https://raw.githubusercontent.com/belowthetree/inflow/update-channels/prerelease.json`（及 `.sig`） | 携带持久化 `ETag`（`If-None-Match`）请求 `https://api.github.com/repos/belowthetree/inflow/releases?per_page=10`，取最高 SemVer Release 下的 `update-manifest.json` + `.sig` |

- `update-channels` 为独立孤儿分支，由 `.github/workflows/release.yml` 在 `push` 发布成功时用已有 `contents: write` 权限维护，仅存放 `stable.json`、`stable.json.sig`、`prerelease.json`、`prerelease.json.sig`，不污染 `master` 提交历史。
- **正式版覆盖预发布渠道规则**：当新正式版 SemVer 高于或等于当前 `prerelease.json`（例如 `0.2.0 > 0.2.0-rc.1`），CI 同步更新 `stable.json` 与 `prerelease.json`，确保订阅预发布的用户可平滑升回正式版；用户手动切回 `stable` 时不降级，等待更高正式版自然接管。

### 2.2 预发布版的 Windows MSI 限制处理

- Tauri 2 调用 WiX 打包 MSI 时强制要求版本号仅由数字段组成（含 `-beta.1` / `-rc.1` 等 SemVer 预发布后缀会直接报错）。
- 因此 [`.github/workflows/release.yml`](.github/workflows/release.yml) 按 `desktop/src-tauri/tauri.conf.json` 的 `version` 是否包含 `-` 自动分流：
  - **正式版**（无 `-`）：构建 `NSIS + MSI + Portable ZIP`，发布普通 Release，清单中 `nsis`、`msi`、`portable` 均非空。
  - **预发布版**（含 `-`）：执行 `npm run tauri build -- --bundles nsis` 并打包 `Portable ZIP`，发布带 `--prerelease` 标记的 Release，清单中 `msi: null`。
- 若本机为 **MSI 安装形态** 且切换为 `prerelease` 渠道发现仅含 NSIS/便携包的预发布版本，前端禁用应用内一键升级并明确提示「预发布版仅提供 NSIS 安装包与便携版，可前往 GitHub 查看或等待正式版」，避免静默安装两份并存。

---

## 3. 清单契约与网络安全校验

### 3.1 `update-manifest.json` 结构（`schemaVersion = 1`）

```json
{
  "schemaVersion": 1,
  "version": "0.1.6",
  "tag": "v0.1.6",
  "channel": "stable",
  "publishedAt": "2026-12-15T08:00:00Z",
  "releaseUrl": "https://github.com/belowthetree/inflow/releases/tag/v0.1.6",
  "notes": "### 新增\n- ...",
  "platforms": {
    "windows-x86_64": {
      "nsis": {
        "fileName": "inflow_0.1.6_x64-setup.exe",
        "url": "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64-setup.exe",
        "size": 123456789,
        "sha256": "<64 lowercase hex>"
      },
      "msi": {
        "fileName": "inflow_0.1.6_x64_en-US.msi",
        "url": "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64_en-US.msi",
        "size": 123456789,
        "sha256": "<64 lowercase hex>"
      },
      "portable": {
        "fileName": "inflow_0.1.6_x64_portable.zip",
        "url": "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64_portable.zip",
        "size": 123456789,
        "sha256": "<64 lowercase hex>"
      }
    }
  }
}
```

### 3.2 校验不变量

1. **URL 白名单**：无镜像时仅允许 `https://` 且 Host 属于 GitHub 官方域（`github.com`、`raw.githubusercontent.com`、`api.github.com`、`objects.githubusercontent.com`、`release-assets.githubusercontent.com`、`github-releases.githubusercontent.com`）；清单内 `releaseUrl` 必须前缀匹配 `https://github.com/belowthetree/inflow/`，资产 `url` 必须前缀匹配 `https://github.com/belowthetree/inflow/releases/download/`，`fileName` 禁止包含路径分隔符或 `..`。
2. **可选镜像前缀（`mirrorPrefix`）**：仅允许 `https://` 且无空白、查询串或锚点；拼接格式为 `<mirrorPrefix>/<originUrl>`。**即便开启镜像，仍强制使用内置公钥验证 `.sig` 与包体 `sha256`**，镜像无法篡改内容。
3. **断点续传与下载完整性**：基于 `<dest>.part` 与 HTTP `Range: bytes=<offset>-` 续传（处理 `206` / `200` / `416`）；完成后核对总字节数及全文件 SHA-256，不匹配立即删除 `.part` 并报错。

---

## 4. 模块划分与安全退出安装流程

### 4.1 代码落位（遵守 `desktop-tauri` 结构不变量）

- [`desktop/src-tauri/tests/no_legacy_core.rs`](../desktop/src-tauri/tests/no_legacy_core.rs) 禁止在 `desktop/src-tauri/src/**` 中出现 `std::process::Command` / `Command::new`，且要求纯窗口/壳命令不持有 `Arc<IwCore>`。
- 因此更新底层能力统一放在工作区 crate **`crates/inflow-updater/`**：
  - `semver.rs`：SemVer 2.0 解析与比较（支持 `alpha`/`beta`/`rc` 等多段预发布排序）。
  - `manifest.rs`：清单 Schema、URL 白名单与镜像前缀校验。
  - `crypto.rs`：`BUILTIN_PUBLIC_KEYS`、`ring` Ed25519 密钥生成/签名/验签。
  - `changelog.rs`：`CHANGELOG.md` 指定版本章节抽取。
  - `client.rs`：显式安装 `rustls::crypto::ring::default_provider()`、双渠道检查（含 `ETag` 兜底）与 `Range` 断点续传下载器。
  - `portable.rs`：ZIP 防 Zip-Slip 解压到 staging 目录并核验 `inflow-desktop.exe`、`inflow.exe`、`whisper-cli.exe`、`pdfium.dll`、`DirectML.dll` 五文件齐全。
  - `launcher.rs`：写出脱离子进程的更新引导脚本（PowerShell），以 `CREATE_NO_WINDOW | DETACHED_PROCESS` 启动。
  - `src/bin/inflow_updater_sign.rs`：离线密钥生成（`keygen`）、清单构造签名（`build-manifest`）、验签（`verify`）与版本比较（`compare-semver`）。
- **桌面壳适配层**：
  - `desktop/src-tauri/src/updater.rs`：读写 `<app_config_dir>/updater.json`、识别本机安装形态（`Dev` / `Portable`（优先检测 `.portable` 标记，兼容无标记历史便携包 `README.txt`）/ `Nsis`（检测 `uninstall.exe`）/ `Msi`）、维护更新状态机与下载缓存目录（`<app_local_data_dir>/updates`，启动时异步清理旧版本缓存）。
  - `desktop/src-tauri/src/commands/updater.rs`：暴露 8 个纯壳层 IPC 命令：
    - `get_update_settings` / `update_update_settings`
    - `get_update_status`
    - `check_for_updates`
    - `download_update` / `cancel_update_download`
    - `install_update_and_restart`
    - `open_update_release_page`

### 4.2 优雅退出与安装接管

1. 前端在发现有正在运行的 Agent 会话时先弹确认提示，用户确认「立即重启并更新」后调用 `install_update_and_restart`。
2. `UpdateManager` 调用 `inflow_updater::launcher::spawn_apply_update` 启动隐藏的 PowerShell 引导脚本（轮询等待当前 `inflow-desktop.exe` PID 退出，最长 30 秒），随后设置 `ExitState::mark_quitting()` 并调用 `app.exit(0)`，走标准 `RunEvent::Exit` 链取消 Agent、停止 Worker 并释放 `jobs.worker` 锁。
3. 引导脚本确认进程完全退出后执行：
   - **NSIS**：静默运行 `inflow_<ver>_x64-setup.exe /S`（当前配置为 `currentUser`，无 UAC 弹窗）并拉起新版主程序。
   - **MSI**：运行 `msiexec.exe /i "<msi>" /qb` 升级并拉起新版主程序。
   - **Portable**：将已验证的 5 个受管文件及 `README.txt`、`.portable` 从 staging 目录原子替换到安装目录（先备份至 `.update-backup`，失败自动回滚；不触碰数据目录及用户自定义文件），清理备份后拉起新版。

---

## 5. 前端交互与设置集成

1. **「设置 → 常规」新增「版本与更新」卡片**：
   - 展示当前版本、安装形态标签（安装版 / 便携版 / 开发模式）与更新状态徽章。
   - 提供「启动时自动检查更新」开关、「更新渠道」切换（`正式版` / `预发布版`，切换后即时检查），以及可折叠的「下载加速镜像」输入。
   - 发现可用更新后内联渲染 `CHANGELOG.md` 说明（预发布版带徽标），提供「立即检查更新」「下载更新」「取消下载」「立即重启并更新」「忽略此版本」「在 GitHub 查看」。
2. **主窗口轻量提示（克制不打扰）**：
   - 启动后延迟 15 秒静默检查（遵循 24 小时冷却与 `--autostart` 不打扰原则）。
   - 有新版本且未被忽略时，在侧栏底部版本号旁展示温和提示胶囊，点击直接打开「设置 → 常规」。
   - 下载中、校验中与待重启就绪状态复用主窗口右上角 `.app-progress-anchor` 悬浮进度胶囊（`UpdateProgressBadge`），关闭设置后仍可持续观察与触发重启。

---

## 6. 密钥管理与轮换流程

1. 离线运行一次密钥生成（私钥仅写入临时文件并直接导入 GitHub Secret，不落库）：
   ```powershell
   cargo run --package inflow-updater --bin inflow-updater-sign -- keygen --private-out <temp_key_file>
   ```
2. 将生成的公钥填入 `crates/inflow-updater/src/crypto.rs` 的 `BUILTIN_PUBLIC_KEYS` 数组，将私钥写入 GitHub Secret `INFLOW_UPDATER_SIGNING_KEY` 后立即销毁本地临时私钥文件。
3. 未来如需轮换密钥：先在客户端新版本的 `BUILTIN_PUBLIC_KEYS` 同时保留 `[new_pub, old_pub]` 发布一个过渡版本，待旧版本过渡完成再替换 GitHub Secret 并移除旧公钥。

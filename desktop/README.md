# 信息流桌面端

Windows 优先的 Tauri 2 + React + TypeScript 桌面壳。当前 Tauri 使用**进程内嵌入式 Rust 核心**：`invoke` → `Arc<IwCore>` → `inflow-storage`，不启动 Python sidecar、不读取 `runtime/core.json`、不使用命名管道。

> 状态（2026-11-29，M7 已交付 / M8 T1–T3 完成但 M8 不标记交付）：30 个数据 command + 2 个窗口 command 全部直连 `inflow-core`，ts-rs 生成类型覆盖全部页面；真实 GUI 已验收收入、文件收入+默认 Worker、Agent 流式/历史、设置与稳定错误码。M8 已生成真实 NSIS/MSI **诊断安装包**（含 `pdfium.dll` 与 `inflow` CLI；**缺 whisper-cli、未签名**），默认 `npm run tauri build` 在缺真实 `whisper-cli.exe` 时明确失败；T3 已通过安装路径 CLI/GUI 冒烟与非管理员卸载/重装/数据保留闭环，干净 Win11 验收仍缺，详见 [`../docs/desktop-contract.md`](../docs/desktop-contract.md) §7。

## 当前能力

- 主窗口：Agent 对话（流式、工具状态、停止、历史会话）与文件检索（收入、列表、搜索、详情）双页签。
- 文件收入：拖放或原生多选；`capture_file` 固定 enqueue parse，由默认 Worker 解析后刷新正文；悬浮球支持文件投放。
- 任务中心：状态计数、进度、失败原因、取消/重试；Agent 运行可取消并保留已生成文本。
- 设置：模型提供商（卡片、独立密钥、获取模型、测试连接）、数据存储目录、解析引擎 OCR/ASR、whisper 模型下载/取消/导入/指定路径。
- 浏览器开发预览与 Vitest 使用纯内存 `MockDesktopBridge`（`persistence=false`，界面明确提示不落盘）；Tauri 使用 `TauriDesktopBridge`，失败如实报错，不回退 Mock。

完整契约（32 个 command、参数/返回、错误映射）见 [`../docs/desktop-contract.md`](../docs/desktop-contract.md)。

## 环境与运行

要求 Node.js 20.19+、Rust stable/Cargo 和 Windows C++ 构建工具。仓库使用仓库外工具链或 PATH 中的 cargo，不修改系统 PATH：

```powershell
$toolchain = 'E:\Project\InfoWorld-toolchain'  # 按实际路径调整
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:CARGO_HOME = "$toolchain\cargo"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"
```

```powershell
cd desktop
npm install
npm run dev          # 浏览器 Mock：http://127.0.0.1:1420，悬浮球 /floating.html
npm run tauri:dev    # 真实 Tauri + 嵌入式 IwCore
npm test             # Vitest
npm run typecheck
npm run build        # tsc --noEmit + vite build，产物 desktop/dist/
```

仓库根 `run.bat` 是统一入口：默认 / `app` 在 debug exe 新鲜时跳过 Cargo 并自管或复用 Vite，exe 缺失、输入更新或构建覆盖不确定时回退完整开发启动；`dev` 始终走 `npm run tauri:dev` 并监听 Rust。`dev` / `browser` 会先用 TCP 监听表复检 1420，被占用时报出 PID 与处置方式。另有 `browser`、`check`、`build`，其中 `run.bat check` 会跑 Rust workspace 门禁 + 本目录的 `npm test`/`npm run typecheck`。打包用仓库根 `build.bat`：默认 `full` 构建 NSIS/MSI 并生成便携 zip，`installer` / `portable` 可分开执行。

单独跑桌面 Rust：

```powershell
cd desktop\src-tauri
cargo test
```

## 打包（Windows）

`npm run tauri build` 的 `beforeBuildCommand` 会先构建前端，再运行仓库根
`scripts/prepare-tauri-bundle.ps1` 暂存真实原生输入：

```powershell
cd desktop
npm install
npm run tauri build
```

- 脚本从当前源码构建 release `inflow`（`inflow-cli`）与复制真实 `pdfium.dll`，按
  `inflow-x86_64-pc-windows-msvc.exe` / `pdfium.dll` 命名；
- `whisper-cli` 必须来自真实文件（`-WhisperCli` / `INFOWORLD_WHISPER_CLI` / PATH /
  已暂存），缺失时脚本**明确失败，不创建空文件占位**；
- 缺 `whisper-cli` 的机器可用 `IW_ALLOW_MISSING_WHISPER=1` + 生成的
  `src-tauri/target/tauri-bundle-without-whisper.json` 构建**不含 ASR 的诊断包**，
  该包不能作为发布版；
- 产物：`src-tauri/target/release/bundle/{nsis,msi}/`；未配置代码签名。
- 主程序安装名为 `inflow-desktop.exe`（避免与 CLI `inflow.exe` 在
  Windows 大小写不敏感文件系统上冲突）。

开发/测试构建（`cargo test`、`cargo build`、`tauri dev`）在打包输入未暂存时不会
校验安装包资源；release 打包始终严格校验。

## 数据目录

解析顺序由 `inflow-storage::paths` 决定：显式参数 → `INFOWORLD_DATA_DIR` → 默认根目录 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`。启动执行 `prepare_data_dir`（创建布局并把 ACL 强化到当前用户 + SYSTEM，失败则 setup 失败）。

测试/演示务必使用隔离目录，不要写真实用户库：

```powershell
$env:INFOWORLD_DATA_DIR = 'E:\Project\InfoWorld\target\desktop-demo-data'
$env:INFOWORLD_HOME = 'E:\Project\InfoWorld\target\desktop-demo-home'
```

设置页切换数据目录只写 `bootstrap.json` 并验证目标可写，不迁移、不删除旧数据，重启生效。

## 桥接与生成类型

| 文件 | 当前职责 |
| --- | --- |
| `src-tauri/src/lib.rs` | `IwCore::open(None)` + `start_worker()`、32 个 command 注册、退出清理 |
| `src-tauri/src/bridge.rs` | 30 个数据 command、参数限幅、`run_core_blocking`、文件选择与主窗口唤起 |
| `src/bridge/TauriDesktopBridge.ts` | `invoke` 同名转发、原样保留稳定错误码 |
| `src/bridge/types.ts` | `export * from "./generated"` + 纯界面常量 |
| `src/bridge/generated/` | `inflow-core::dto` 生成的 TypeScript，禁止手改 |

重新生成 TS（仓库根）：

```powershell
cargo run -p inflow-core --bin export
```

默认输出 `desktop/src/bridge/generated/`。`inflow-core` 的导出测试会检查确定性与 checked-in 产物一致。

## 验证（M7 基线）

```text
# 根 workspace
scripts\check.cmd
rustfmt / clippy 通过；92 条 test result 朴素求和 1491 passed / 0 failed / 0 ignored
（含多进程子进程重复打印的 3 条，与 M7/T1 同口径）

# desktop/src-tauri
cargo test                    11 passed / 0 failed / 0 ignored

# desktop
npm test                      12 files / 94 passed / 0 failed
npm run typecheck             0 错误
npm run build                 通过
```

真实 WebView（隔离目录）验收：文本/文件收入、默认 Worker 解析、列表/详情/搜索、Agent 流式与历史、设置与稳定错误码。真实大模型下载/推理未在 GUI 实测。

M8 T2 复跑（2026-11-29）：workspace 92 条 test result 朴素求和 **1491 passed / 0 failed / 0 ignored**（同口径含 3 条子进程重复打印）、桌面 Rust **11 passed / 0 ignored**、前端 **12 files / 94 passed**，typecheck/build 通过；真实 NSIS/MSI（无 whisper-cli 诊断版）构建成功，MSI File 表/静默安装目录检查与安装后 CLI 中文 PDF 解析通过。

M8 T3 复跑（2026-11-29）：上述门禁数字复跑全绿（日志 `../target/m8-t3-*.log`）；NSIS 中文+空格路径静默安装、安装路径 CLI 冒烟与隔离环境 GUI 启动、C 盘非管理员卸载/重装/数据保留闭环通过；工作区目录内卸载失败为本机沙箱/ACL 环境坑（非包缺陷）；MSI 实装需管理员权限未验证。

## 尚未验证 / 后续

- **发布阻塞**：缺真实 `whisper-cli.exe`（未打包、无空占位）、未签名、WebView2 离线分发未配置；默认 `npm run tauri build` 因缺 whisper-cli 明确失败。
- **干净机首启未验证**：本机默认 WebView2 profile 损坏（HRESULT 0x800700AA/0x8000FFFF），安装路径 GUI 需隔离 `WEBVIEW2_USER_DATA_FOLDER` + `--disable-gpu` 绕过；干净 Win11 首启（含 bootstrapper 下载）与 MSI 管理员实装未验收。注意不要把 `E:\Project\InfoWorld\` 工作区目录当验收安装位置（本机沙箱/ACL 会使卸载器失败）。
- 真实 whisper-cli 推理、真实 Tesseract、非 Windows 桌面窗口交互。
- 设置页 ASR 下拉仍保留旧 `faster_whisper`/`whisper` 选项，核心会拒绝；待 UI 清理。
- 高 DPI/多显示器透明悬浮窗、强制退出子进程兜底。
- `npm test` 的 configLoader 与 Vite dynamic-import 提示为既有警告，本轮未为消除提示改配置。

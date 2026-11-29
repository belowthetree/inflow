# 第十七轮审查记录：Rust 重写 M8（Python 清理与 Windows 发布）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §8 M8、§12、§16
> 基线：M7 已交付，workspace **1491 passed / 0 failed / 0 ignored**，桌面 Rust **10 passed**，前端 **94 passed**，Python **1162 passed**（删除前最后基线）。
> 状态：**T0–T3 已完成（最终审计已做，缺口如实列出）；M8 不标记交付**——缺真实 whisper-cli/模型、代码签名与干净 Win11 验收，详见 §3 T3。
> 模型：实现子代理使用官方 `deepseek-account/deepseek-flash`；每批主代理审查真实 diff 并亲跑验收。

## 1. 目标与边界

完成全量 Rust 替换的最后收尾：删除 Python 核心/测试/运行时依赖与旧 IPC 参考、重写开发脚本、更新模块与 README、删除 spikes、生成并验证 Windows 安装包。

- 删除 `src/`、`tests/`、`pyproject.toml`、`.venv`（若被 git 跟踪则删除跟踪文件，未跟踪本地环境不强行清理）、旧 IPC/运行时代码、临时参考与 `spikes/`；不得删除 Rust crates、桌面或真实用户数据目录。
- `run.bat` 只保留 Rust/Node 开发入口；`scripts/check.*` 保留 Rust 门禁，不再调用 pytest。`ipc-contract.md` 明确 superseded；模块文档与 README 不再把 Python 当运行依赖。
- 安装包包含内嵌核心、CLI/MCP、whisper-cli sidecar、pdfium.dll；模型不打包，数据目录不随安装迁移。打包不伪造签名/干净机验收。
- 全部 Rust/前端测试与真实 WebView 验收必须通过；安装包构建失败/缺少 WebView2/签名/干净机器必须明确列出，不用“应该没问题”。

## 2. 分批任务卡

### T0 — 主代理：清理清单与验收基线

- 验收：`git status` 范围、`git ls-files` 删除清单、当前全量门禁数字已记录；明确不删除真实用户目录。
- 边界：round17、方案/计划状态。

### T1 — 子代理：删除 Python/旧参考并重写脚本与文档

- 目标：删除方案 §12 清单中的 Python/旧参考，更新 run.bat/scripts/docs/README/模块索引，移除 Python 运行时/测试引用；保留 Rust/桌面功能。
- 验收：全仓 Rust、桌面 Rust、前端 Vitest/typecheck/build；搜索无 Python 运行依赖，无意外删除 crates/desktop。
- 边界：方案 §12 清单、run.bat、scripts/check.*、docs/**、README.md；不得改业务 Rust 逻辑，不执行 Git 写操作。

### T2 — 子代理：Tauri 安装包配置与真实构建

- 目标：§16 的 externalBin/resources/WebView2/运行时路径、CLI/MCP/whisper/pdfium 落点；生成 NSIS/MSI 或如实记录缺工具/签名失败；不下载真实大模型。
- 验收：`npm run tauri build` 或明确的原生失败原因；产物路径/内容检查、真实安装包启动可用性。
- 边界：desktop/src-tauri/{tauri.conf.json,Cargo.*,src/**} 与打包脚本；不得伪造安装包/签名。

### T3 — 主代理：最终审计与干净机验收清单

- 目标：全仓测试、文档无 Python 运行依赖、安装包内容与 §16.7 清单逐项；标记真实未验证项，更新方案状态。
- 验收：全仓 Rust/桌面/前端、真实 GUI/安装包；未验证项单列，不宣称全量完成直到证据齐全。

## 3. 审查记录

### T0（主代理，规划基线）

- 已读取 M8 方案、§12 删除清单、§16 发布要求与 M7 的真实 GUI 结果；当前工作区包含本轮全部未提交改动，禁止 git reset/checkout 清理。
- 尚未派发实现批次；先确认清理边界，避免误删真实用户数据或 Rust 核心。

### T1（主代理审查通过）

- 官方 Flash 子代理删除 `src/` 107、`tests/` 64、`spikes/` 87、`pyproject.toml` 与旧参考，未跟踪 `.venv` 保留；M7 已删除的 desktop core/** 不重复计入。run.bat、scripts、README、模块索引与 ipc-contract 已改 Rust/superseded；主代理另移除 ASR 废弃 faster-whisper/whisper 选项。
- 主代理核对 `src/tests/spikes/pyproject.toml` 均不存在，未删除 crates/desktop/真实用户目录；全仓 `cmd /c scripts\check.cmd` 通过，唯一 Rust 用例 **1488**（多进程子进程重复 stdout 的朴素汇总 1491 不重复计）。desktop **10 passed**、前端 **94 passed** 与 typecheck/build 通过。

### T2（主代理审查通过，但发布未验收）

- 官方 Flash 子代理交付 Tauri bundle 配置、资源准备脚本、生产 Pdfium/whisper 路径与真实诊断构建。默认构建缺真实 whisper-cli 明确失败；`IW_ALLOW_MISSING_WHISPER=1` overlay 仅用于诊断，不能当发布版。
- 真实 NSIS/MSI 已生成，包内 CLI/pdfium 真实文件与哈希匹配；NSIS 静默安装后的 CLI 真实解析中文 PDF、parse/embed succeeded，证明 Pdfium 落点有效。主代理复核全仓门禁通过、desktop **11 passed**。
- 明确未完成：whisper-cli/模型不在包内、无代码签名；安装路径 GUI 因本机 WebView2 `0x800700AA/E_UNEXPECTED` 失败；干净 Win11 §16.7、MSI 实装、卸载/数据保留未验证。M8 不标记完成，真实环境缺口不得被测试通过掩盖。

### T3（最终审计，2026-11-29 完成；缺口如实列出）

- **全量门禁复跑**（日志 `target/m8-t3-{check,desktop-cargo,frontend}.log`）：`scripts\check.cmd` → rustfmt 通过、clippy `-D warnings` 0 警告、cargo test 92 条 `test result: ok` 朴素求和 **1491 passed / 0 failed / 0 ignored**（含 `concurrent.rs` 多进程子进程重复打印的 3 条，与 M7/T1/T2 同口径）；desktop Rust **11 passed / 0 failed / 0 ignored**；前端 **12 files / 94 passed**、typecheck 0 错误、build 通过。
- **文档审计**：磁盘上 `src/`、`tests/`、`spikes/`、`pyproject.toml` 均不存在（删除未入暂存，与本机工作区状态一致）；当前状态文档（根 README、`docs/README`、rust-* 模块文档、`desktop-contract.md`）中 Python 仅作历史归档或否定表述，无运行依赖。
- **安装包审计**：NSIS/MSI 与 T2 记录逐字节一致（sha256 `dbfc393d…f01175` / `5501c49f…1a679ae5`），仍是**诊断版（无 whisper-cli、未签名）**，不得当发布版。
- **本机验收新增证据**：
  - NSIS 静默安装到中文+空格路径 exit 0，4 个文件落点/大小与 `desktop-contract.md` §7 一致；安装路径 CLI 冒烟通过（`add-text` → `process` succeeded → `list` → 混合检索命中，数据目录隔离）。
  - 安装路径 GUI：隔离 `INFOWORLD_DATA_DIR`/`WEBVIEW2_USER_DATA_FOLDER` + `--disable-gpu` 启动，25 秒存活、建库成功、正常退出（绕过本机默认 WebView2 profile 损坏，不证明干净机首启）。早前对构建目录 release exe 的同法探针（`target/m8-t3-webview-probe`）同样通过。
  - 卸载/数据保留闭环（C 盘 `%LOCALAPPDATA%` 路径、非管理员会话）：安装 → 读既有数据 → 静默卸载 exit 0（文件与注册表全清）→ 数据目录保留 → 重装 → 旧数据可读。§16.7-7 通过。
  - **本机环境坑（非安装包缺陷）**：安装到 `E:\Project\InfoWorld\`（DSH 会话工作区）内时卸载器启动即报 "Error writing temporary file"（exit 2）；同一安装包在 C 盘、`E:\`、`E:\Project\` 下安装/卸载全部正常，手工复现 NSIS 自复制机制（复制 `uninstall.exe` 到 TEMP + `_?=`）也正常。工作区根有本机特有 `Everyone Deny DeleteSubdirectoriesAndFiles` ACE 且路径受 DSH 沙箱中介，移除目标目录 deny 后仍失败；边界实验证实失败以工作区目录为界。结论：本机工作区目录不是有效验收安装位置，真实用户环境（C 盘用户目录）行为正常。
- **MSI**：`msiexec /qn` 在非管理员会话返回 **1925**（per-machine MSI 按设计需要管理员；日志 `target/m8-t3-msi-install.log`），实装未验证；MSI File 表内容检查见 T2。
- **§16.7 清单逐项定级**：1 干净 Win11 **未验证**；2 无需管理员安装 **通过**（NSIS currentUser 非管理员会话实测）；3 首启 WebView2 自动安装 **未验证**（本机已有 158.0.4370.45，bootstrapper 下载路径需干净机）；4 中文 PDF 文本层 **通过**（T2 安装后 CLI 实测），OCR 为开发环境既有证据、安装路径未重测；5 搜索/Agent/任务/设置开发目录真实 GUI **通过**（M7），安装路径仅验证启动/建库；6 whisper-cli 转写 **未验证**；7 卸载数据保留/重装 **通过**；8 中文+空格路径 **通过**，只读目录 **未验证**。
- **遗留缺口（M8 不标记交付）**：真实 whisper-cli + ggml 模型、代码签名、干净 Win11 全清单、MSI 实装（需管理员）、WebView2 bootstrapper 首启、只读路径。另发现本机两个 Python 时代遗留 `core serve` 进程（`.venv\Scripts\infoworld.exe`，数据目录 `%LOCALAPPDATA%\InfoWorld\data` 与 `~/.infoworld`）仍在运行，属 M8 前残留，已报告用户、未代杀。

### T1（子代理交付，主代理待复核）

- **真实删除**：`src/` 107 个文件、`tests/` 64 个文件、`spikes/` 87 个文件、`pyproject.toml` 1 个，共 **259 个跟踪文件**；未跟踪的 `.pytest_cache/` 缓存删除。`desktop/src-tauri/src/core/**` 的 7 个删除是 M7 已完成项，不计入本批。未跟踪 `.venv/` 按要求**未递归删除、未使用 Git 清理**；未删除任何 Rust crate、桌面功能或真实用户数据目录（默认 `~/.infoworld` 未被触碰）。
- **脚本/配置**：`run.bat` 重写为 Rust/Node 开发入口（`app`/`dev`、`browser`、`check`、`build`、`help`），不再创建 Python venv 或启动常驻核心；`scripts/check.ps1|cmd` 保持纯 Rust 门禁（fmt + clippy `-D warnings` + test），不调用 pytest；根 `Cargo.toml` 去掉 `spikes/*` 排除；`.gitignore` 删除 Python/spike 条目，仅保留本地 `.venv/` 忽略以免污染 `git status`（注释说明不是构建/运行依赖）。
- **文档**：根 `README.md` 重写为 Rust/Node 使用说明与当前能力/边界；`docs/README.md` 模块索引改为 crate 维度并新增「历史归档：Python 实现（M8 已删除）」；`docs/ipc-contract.md` 顶部标 **SUPERSEDED**；新增 `docs/desktop-contract.md`（32 command、生成类型、错误映射）；新增 `docs/modules/rust-cli.md`（CLI 16 顶级/31 叶子 + MCP 10 工具）；11 个旧 Python 模块文档加历史归档 banner；设计/计划文档加「实现现状（M8）」banner；更新 `desktop-tauri.md`、`desktop-ui.md`、`rust-workspace.md`、`rust-core.md`、`rust-agent.md`、`rust-memory.md`、`rust-rag.md`、`rust-parsing.md`；`ERROR_CODES.md` 标注为冻结历史对照表。
- **门禁真实输出**：`cmd /c scripts\check.cmd` → **检查通过**（rustfmt / clippy 0 警告 / cargo test 全绿）；`cargo test --workspace -- --list` 收集 **1488 个测试**，全部 0 failed / 0 ignored；cargo 日志中 92 条 `test result: ok` 的朴素求和为 **1491**，多出的 3 条是 `iw-storage/tests/concurrent.rs` 多进程子进程自己打印的结果行（M7 基线 1491 同口径），未增删测试。`cmd /c run.bat check` 端到端 → **[完成] Rust 与前端门禁通过**（Rust 之后跑前端 Vitest/typecheck）。桌面 `cargo test` → **10 passed / 0 failed / 0 ignored**；前端 `npm test` → **12 files / 94 passed**，`npm run typecheck` 0 错误，`npm run build` 通过。
- **残留与保留**：`crates/iw-domain/tools/{scan_codes,gen_error_codes}.py` 是 M0 错误码生成器（非运行依赖，§12 未列，保留作历史资料，`ERROR_CODES.md` 已声明冻结）；`iw-parsing` 的 debug PDF DLL 发现仍保留已删除 `spikes/` 与 `.venv` 的兼容分支，开发机测试经 `.venv` 获得 `pdfium.dll`，干净 checkout 需 `IW_PDFIUM_DLL`，安装包由 §16 随附；设置页 ASR 下拉仍列旧 `faster_whisper`/`whisper` 选项、核心会拒绝（UI 待清理）；历史审查/设计文档中的 Python/sidecar 路径按归档保留，不代表运行依赖。
- **未验证**：NSIS/MSI 安装包、签名、WebView2 分发、干净 Win11 验收（T2/T3）；真实 whisper-cli+模型、真实 Tesseract、非 Windows 桌面、真实远端模型端点。未宣称这些已完成。


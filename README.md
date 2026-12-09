# InfoWorld 信息管家

Windows 优先、本地优先的信息管家。核心已全量 Rust 化：Cargo workspace（`crates/iw-*`）+ Tauri 2 / React 桌面，**没有 Python 运行时、sidecar、命名管道或 `runtime/core.json`**。桌面、CLI 与 MCP 都调用同一个进程内 `IwCore`，数据默认保存在 `%USERPROFILE%\.infoworld`。

> **当前开发状态（2026-12-09）**：主窗口为 **Search-First 搜索工作台**（居中搜索框、实时本地 FTS + 向量混合检索与实体语义直达、Enter 触发 Perplexity 风格 Agent 深度推荐与双轨富图文呈现；左侧可折叠搜索历史抽屉；居中多格式受控详情模态窗与 `iw-asset://` 缩略图/音视频 Range/PDF/3D 模型快照预览及单条监控开关；全局快捷键 `Alt+Space` 独立快速搜索浮窗；文件夹原址拖入、两级分析与搜索卡片内联子项展开）。存储已升至 **schema v10**（v9 新增 `item_snapshots`，v10 新增 `watch_targets`），已落地**外部文件/文件夹实时监控与节能自动重分析引擎**（`notify 8` 句柄合并、L1–L4 五级漏斗、动态 `powrprof.dll` 原生电源与休眠唤醒回调、Win32 EcoQoS、OneDrive 占位符防误水合、`WorkerWakeup` 事件唤醒消除 500ms 空闲轮询与设置第 9 分区「监控与节能」）及全纯 Safe Rust **3D 模型解析与视觉快照**（`.fbx`/`.glb`/`.gltf`/`.obj`/`.stl`/`.3mf`）；桌面契约为 **90 command（82 数据 + 8 纯窗口）**与 **145 个 ts-rs 生成文件**。本次外部监控与节能改动已通过 `iw-domain` **146 passed**、`iw-storage` **225 passed**、`iw-jobs` **72 passed**、`iw-parsing` 纯 Rust **237 passed**、`iw-core` 监控/导出/契约回归 **27 passed / 1 ignored**（含真实文件系统 live 监控 `tests/watch.rs` 6/6）、桌面 Rust **44 passed**、前端 **39 文件 / 427 passed** + `typecheck` + `vite build`。2026-12-09 本轮搜索卡片模态详情与文件夹展开验证：`iw-storage` **226 passed**、核心 folders **2 passed / 1 ignored**、前端 **41 文件 / 459 passed** + typecheck + build。本轮新增模型思考强度、叙事/文件夹工具分析与正式中文工序名：`iw-rag` **253 passed**、`iw-pipeline` **171 passed**、core RAG **19 passed**、pipeline 内联 **13 passed**、前端 **41 文件 / 464 passed** + typecheck + build。失败断言与 MCP async 阻塞边界已修复，最终 workspace **127 suites / 2099 passed / 0 failed / 5 ignored**、core **322 passed / 0 failed / 5 ignored**、CLI/MCP **69 passed**、桌面 Rust **45 passed**；真实 OpenCode Go/DeepSeek 的隔离 `high` 档位 CLI/MCP 叙事/文件夹工具、五工序与 LLM 问答通过（零重试，MCP 2 条引用、stderr clean）；`max` 普通/多条目叙事工具及文件夹五工序也成功，但 MCP 笔记持续 provider error，未记为全量通过，`max` 工具参数与网关稳定性风险保留；真实 Windows WebView2 及电池/省电/休眠唤醒硬件切换待实机验收。

文档入口：[`docs/README.md`](docs/README.md)（模块索引与开发指引），桌面契约见 [`docs/desktop-contract.md`](docs/desktop-contract.md)，界面设计规范见 [`docs/ui-design-spec.md`](docs/ui-design-spec.md)，桌面界面见 [`docs/modules/desktop-ui.md`](docs/modules/desktop-ui.md)，CLI/MCP 见 [`docs/modules/rust-cli.md`](docs/modules/rust-cli.md)。

## 当前可用能力

- **收入**：文本、本地文件、HTTP(S) URL（只保存元数据，不联网抓取）；`managed` 文件进入 SHA-256 内容寻址对象库并物理去重，`reference` 保留原路径；条目修订、软删除与重启持久化。
- **存储**：SQLite WAL + 外键 + schema `user_version = 10`（42 张普通表 + 2 个 FTS 表，含密码保险箱 `secrets`、Search-First 搜索历史 `search_history`、文件夹快照 `folder_snapshots`/`folder_entries`、3D 视觉快照 `item_snapshots` 与外部监控目标 `watch_targets`）；FTS5 `trigram` 中文检索，查询 < 3 字退回原表 LIKE；索引代际只读活动代际；向量表与 embedding 代际绑定；对象库、DPAPI 密钥文件、数据目录 ACL（仅当前用户 + SYSTEM）。
- **外部监控与节能自动重分析**：与桌面 `WorkerPool` 生命周期绑定，基于 `notify 8`（Windows 原生 `ReadDirectoryChangesW`）+ 父目录合并与嵌套目录去重（上限 64 OS 句柄 / 500 条目）；按 L1（自写免疫/临时交换文件/敏感红线/文件夹相对忽略目录）→ L2（自适应防抖/风暴升窗/热点退避）→ L3（OneDrive 占位符防误水合/`GetDriveTypeW`/`stat`+SHA-256 与文件夹前置元数据指纹短路）→ L4（动态 `powrprof.dll` 原生电源与休眠唤醒回调、AC/Battery/EcoSaver 四档策略、Win32 EcoQoS、前台搜索/Agent 3 秒让路、`content_hash` + `auto_pipeline_mode` 远端 LLM 成本门控）逐级短路；外部文件删除/移动绝不删除 InfoWorld 已有条目与快照，仅标 `missing`；`WorkerWakeup` 事件唤醒消除 500ms 空闲轮询。
- **解析**：文本/Markdown/JSON/HTML、PDF（文本层 + 扫描版 Windows OCR，OCR 最多 20 页/次）、DOCX/XLSX/PPTX、图片 OCR、音频/视频 whisper-cli ASR（非 16 kHz WAV 经 ffmpeg 前置转码）、**3D 模型（纯 Safe Rust 解析 `.fbx`/`.glb`/`.gltf`/`.obj`/`.stl`/`.3mf` + 内置 2× SSAA CPU 软件光栅化棚拍快照与可选四视图拼图，零外部运行时依赖）**；文档输入 5 MiB、媒体与 3D 模型各 200 MiB、规范文本 1,000,000 字符、PDF 500 页、Office/3MF 解压 128 MiB 等上限集中校验；失败保留原文并返回稳定错误码。
- **任务**：持久化任务队列，原子领取、租约/心跳、重试/取消、幂等键、崩溃恢复；默认 WorkerPool 在桌面启动时拉起，CLI 用 `process` 显式跑一次前台 pass。
- **任务流水线**：信息经 Agent 语义分类（单个分类 + 关键词标签）→ 动态关联（共享分类/标签评分与证据）→ 叙事更新（多个可能用途）→ 语义实体索引 → 文件夹语义解读；每道工序可启停、可配置并保存逐 attempt 结果/日志，任务详情显示正式中文工序名。叙事更新只接受 `submit_narratives` 工具参数，文件夹分析只接受 `submit_folder_analysis` 工具参数，均不再从对话文本提取 JSON。新收入默认 `local_only`，云端处理需在收入时显式开启（桌面收入抽屉的「允许云端模型处理」或 CLI `--cloud-policy`），`private` 条目永不允许外发；可在设置里从已配置模型中选择流水线专用模型；无模型时保留规则分类并明确跳过 Agent 工序。孤立条目（无任何动态关系）也会生成且只生成一条叙事。
- **关联与叙事**：规范化无向关系只重建受影响边；叙事与信息是多对多索引，支持组件增长、缩边和拆分；核心可分页列出叙事或按条目反查，任务详情与文件检索的独立叙事视图均可浏览，成员可跳回原始条目；孤立条目有单条叙事。
- **RAG**：内置哈希 embedding（离线、无模型）、**应用内 ONNX 本地推理（bge-small-zh-v1.5 / bge-m3 / all-MiniLM-L6-v2，模型按需下载到 `models/embeddings`；Windows 可选 DirectML GPU，默认自动优先 GPU、失败回退 CPU）**、OpenAI 兼容 / Ollama embedding 与聊天、FTS+向量 RRF 混合召回、预过滤、抽取式/LLM 回答与引用校验、`no_answer`、`cloud_policy` 逐条拦截（含远端 embedding 只索引 cloud_allowed）、多提供商模型设置与独立密钥（只写不读）；每个提供商可配置思考强度（跟随模型默认/低/中/高/最高），OpenAI 兼容/OpenCode Go 使用 `reasoning_effort`、Ollama 使用 `think`。
- **实体向量**：流水线 `semantic_index` 把条目的分类、标签和叙事写成独立实体向量（schema v4），供按分类/标签/叙事语义检索；远端 embedding 会跳过仍含 `local_only`/secret 成员的叙事，标签 key 统一小写。`IwCore::semantic_entity_search` 已提供（只返回仍在使用的实体），桌面/CLI 入口后续接入。
- **Agent**：工具注册/风险分级/scope/确认/审计、无 LLM 时的确定性计划、有界工具调用循环、流式事件（`agent_start`/`agent_events`/`agent_cancel`）、会话与消息持久化；桌面 Agent 页支持增量回复、工具状态、停止与历史会话继续。
- **持久记忆**：组成/完成度/7-30-90 天需求、条目/修订/证据、一次性令牌遗忘、pin、快照、outbox、完整性检查；**行为采集默认开启、不存 query 文本**（可在设置里关闭）、无历史回填；agent 可在用户逐次确认后写 candidate 条目（`memory_upsert` / `memory_feedback`，只允许 preference / note 与 confirm / pin）；检索可按 active demand 加权（默认关）、会话后可生成候选偏好（默认关）；桌面「记忆」分区可开关、清除行为历史、查看条目并 confirm / reject / pin。经 CLI/MCP/Agent/桌面使用。
- **CLI**：`infoworld` 二进制，18 个顶级 / 37 个叶子命令，`--json` 稳定信封与退出码 0–5；`add*` 在任务 pending 时提示运行 `process` 或启动桌面。
- **MCP**：`infoworld mcp serve --stdio`，17 个工具（13 个 info + 4 个只读 memory；含任务详情、流水线设置读/写、叙事与关联读取、分类/标签/叙事实体语义检索），读写/提问/LLM/记忆权限分别显式开关；stdout 只走协议，越权返回结构化拒绝。
- **桌面**：82 个数据 command + 8 个纯窗口 command（共 90 command）与 `iw-asset://` 受控资产/文件夹/3D 快照协议直连 `iw-core`，ts-rs 生成类型（145 文件）是唯一 DTO 来源；主窗口采用 Search-First 搜索主页、左侧可折叠搜索历史抽屉与居中多格式条目详情模态窗（主按钮/详情按钮/引用/任务/收入共用，支持焦点回收）；结果卡常驻「查看详情」，文件夹卡点击或 Enter 在下方展开当前查询匹配的子文件/子目录（名称、路径和已抽样摘录）；保留 3D 模型预览、文件夹目录树、单条监控策略、密码按需解密、快速搜索浮窗、桌面浮窗与原生拖放；浏览器预览使用明确标识的内存 Mock。

## 开发与运行

要求：**Node.js 20.19+**、**Rust stable（MSVC）** 与 Windows C++ 构建工具。仓库不修改系统 PATH，可使用 PATH 中的 `cargo`，或把独立工具链放在 `..\InfoWorld-toolchain`，或设置 `INFOWORLD_TOOLCHAIN` 指向包含 `cargo\bin\cargo.exe` 的目录；`run.bat`/`scripts/check.*` 只在本次进程内设置 `CARGO_HOME`/`RUSTUP_HOME`。

仓库根目录的 `run.bat` 是开发入口；`build.bat` 是它的打包快捷方式（内部仍调用 `run.bat build`，不另起一套构建）：

| 命令 | 作用 |
| --- | --- |
| `run.bat` / `run.bat app` | 快速启动 Tauri 桌面：debug 核心新鲜时直接运行；核心缺失、源码更新或构建配置无法复用时自动回退完整开发构建 |
| `run.bat dev` | 完整 Tauri 开发启动，始终经过 `npm run tauri:dev` 并监听 Rust 源码变化 |
| `run.bat browser` | 浏览器 Mock 预览：`http://127.0.0.1:1420`，悬浮球 `/floating.html`，刷新即丢失 |
| `run.bat check` | Rust workspace 门禁（`scripts\check.cmd`：fmt/clippy/test）+ 前端 `npm test` + `npm run typecheck` |
| `run.bat build` | 先由 `scripts/prepare-tauri-bundle.ps1` 暂存真实 `infoworld`/`pdfium.dll`，再 `npm run tauri:build` 构建 NSIS/MSI；缺真实 `whisper-cli.exe` 时明确失败（不建占位） |
| `run.bat help` | 帮助 |
| `build.bat` / `build.bat full` | 打包：构建 NSIS + MSI，再用 `scripts/package-portable.ps1` 生成便携 zip；完成后列出产物并打开目录（`NO_OPEN=1` 可禁止） |
| `build.bat installer` | 只构建 NSIS + MSI 安装包 |
| `build.bat portable` | 不重新编译，只用现有 release 产物重打便携 zip |

打包注意：`bundle.externalBin` 只接受**单文件** `whisper-cli.exe`，而 whisper.cpp 官方 `whisper-bin-x64.zip` 是动态链接包（附带 `whisper.dll`/`ggml*.dll`）。请用源码静态编译并放到 `desktop\src-tauri\binaries\whisper-cli-x86_64-pc-windows-msvc.exe`：

```bat
cmake -S whisper.cpp -B build -G "NMake Makefiles" -DCMAKE_BUILD_TYPE=Release ^
  -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF
cmake --build build --target whisper-cli
```

快速模式会复用 `127.0.0.1:1420` 上经页面指纹确认的 InfoWorld Vite 服务，或服务缺失时自行启动并在退出时清理；不会关闭复用的已有服务。端口判断以 TCP 监听表为准，没有服务时（即使本机对空闲端口的连接表现为超时）不会误报占用；真正被占用时会报出监听地址与 PID/进程名。`dev` / `browser` 在进入 `npm` 前会先复检 1420，被占用（包括本项目的另一份 Vite）时直接给出处置提示。`CARGO_TARGET_DIR` 相对路径以 `desktop/src-tauri` 为基准。快速模式使用 mtime 做保守新鲜度检查且不提供 Rust watch；需要持续改 Rust 或排障时使用 `run.bat dev`。

等价的手动命令：

```powershell
# Rust workspace：rustfmt + clippy -D warnings + cargo test
cmd /c scripts\check.cmd

# 桌面 Rust（独立 workspace）
$env:CARGO_HOME = 'E:\Project\InfoWorld-toolchain\cargo'
$env:RUSTUP_HOME = 'E:\Project\InfoWorld-toolchain\rustup'
$env:PATH = 'E:\Project\InfoWorld-toolchain\cargo\bin;' + $env:PATH
cd desktop\src-tauri
cargo test

# 前端
cd desktop
npm install
npm test
npm run typecheck
npm run build
```

### CLI 与 MCP

未安装安装包时，从仓库根用 `cargo run -p iw-cli -- ...` 调用（二进制名 `infoworld`）：

```powershell
cargo run -p iw-cli -- add-text "第一条本地笔记" --title "示例"
cargo run -p iw-cli -- add "E:\资料\example.txt"
cargo run -p iw-cli -- list --json
cargo run -p iw-cli -- search "预算 确认" --mode hybrid --limit 5
cargo run -p iw-cli -- ask "预算由谁确认？" --json
cargo run -p iw-cli -- jobs
cargo run -p iw-cli -- process
cargo run -p iw-cli -- memory status
```

```powershell
# MCP stdio（默认只读；按需授予提问/写入/LLM/记忆权限）
cargo run -p iw-cli -- mcp serve --stdio
cargo run -p iw-cli -- mcp serve --stdio --allow-ask --allow-write
cargo run -p iw-cli -- mcp serve --stdio --allow-ask --allow-llm
cargo run -p iw-cli -- mcp serve --stdio --allow-memory-read
```

`INFOWORLD_DATA_DIR` 可指定数据目录；MCP 另支持 `INFOWORLD_MCP_ALLOW_WRITE` / `INFOWORLD_MCP_ALLOW_ASK` / `INFOWORLD_MCP_ALLOW_LLM` / `INFOWORLD_MCP_ALLOW_MEMORY_READ` 等环境开关。数据目录解析顺序：显式 `--data-dir` → `INFOWORLD_DATA_DIR` → 默认根目录 `bootstrap.json` → `INFOWORLD_HOME` 或 `%USERPROFILE%\.infoworld`。

### 数据目录与秘密

- 默认数据根目录 `~/.infoworld`；主库 `infoworld.db`、对象库 `objects/`、独立密钥文件 `secrets.json`、运行文件均在活动数据目录。安装/卸载/升级都不迁移数据。
- **不兼容 Python 时代的旧库**：旧实现的数据库 `user_version=5/6`，Rust 核心（schema v3）启动时会拒绝打开并报 `schema_error`。从 Python 版升级过来的机器，先把 `~/.infoworld` 改名备份（如 `~/.infoworld.python-backup-*`）再启动，全新建库；旧数据没有迁移路径。
- 桌面“设置 → 数据存储”只更新 `bootstrap.json` 并验证可写，**不自动迁移、删除或覆盖旧数据**，重启生效；`--data-dir` 或 `INFOWORLD_DATA_DIR` 覆盖时界面禁止误修改。
- 模型提供商 API Key 通过只写接口保存到独立 `secrets.json`（Windows DPAPI CurrentUser + ACL），读取只返回配置状态；桌面可获取模型、测试连接，草稿密钥只进入请求头。思考强度随提供商保存并用于实际聊天与连接测试，`auto` 不发送对应参数，旧客户端省略时继承已存档位。分类/叙事/文件夹的必交工具在 OpenAI 兼容通道指定函数并至少使用 4096 tokens，避免小预算截断 JSON arguments；普通聊天和 Agent 保持原预算。
- whisper 模型不随安装包内置：支持用户指定、应用内固定 URL + SHA1 下载（可取消/续传/原子改名）、本地导入，落到 `<data>/models/whisper/`。

## 代码结构

```text
crates/
  iw-domain/    # 枚举、ID、稳定错误码、上限、领域值对象、校验与脱敏
  iw-storage/   # SQLite schema、事务、仓储、FTS/LIKE、索引代际、向量、对象库、平台能力
  iw-core/      # 用例 facade、收入/列表/搜索/任务/Agent/记忆/模型设置、ts-rs DTO 导出
  iw-jobs/      # 队列、租约、进程锁/fencing、handler、WorkerPool
  iw-pipeline/  # 可扩展工序、Agent 分类、动态关系、叙事、运行日志与设置
  iw-parsing/   # 全格式解析、PDF/Office、Windows OCR、whisper-cli ASR、设置
  iw-rag/       # 本地/远端 embedding、混合检索、回答、模型 HTTP 与设置
  iw-agent/     # 工具注册/策略/审计、有界工具循环、流式事件
  iw-memory/    # 持久记忆：事件、组成/完成度/需求、条目/证据、快照与维护任务
  iw-cli/       # infoworld 二进制：CLI + MCP stdio
  iw-testkit/   # 临时数据目录与测试辅助
desktop/        # Tauri 2 + React + TypeScript；src-tauri 是独立 Cargo workspace
  src/bridge/generated/  # iw-core 经 ts-rs 生成的 TS 类型（禁止手改）
.agents/skills/# 界面 / 功能 / 架构开发指引技能（ui-dev / feature-dev / arch-dev）
docs/           # 模块文档、桌面契约与视觉规范
scripts/        # Rust 门禁（check.ps1 / check.cmd）+ 打包资源准备（prepare-tauri-bundle.ps1）
run.bat         # 开发入口（app/browser/check/build）
```

数据类型与字段的权威来源是 `crates/iw-core/src/dto.rs`；重新生成前端类型：

```powershell
cargo run -p iw-core --bin export
```

## 当前边界

- **发布未完成**：已生成 NSIS/MSI 诊断安装包（真实 `pdfium.dll`/`infoworld` CLI，**缺 whisper-cli、未签名、不含模型**）；默认构建在缺 `whisper-cli.exe` 时失败。安装路径 GUI 启动、干净 Win11 验收、签名与 WebView2 离线分发仍未完成，当前不能声称已有可发布安装包（详见 [`docs/desktop-contract.md`](docs/desktop-contract.md) §7）。
- **未实机验证**：真实 whisper-cli + ggml 推理、真实 Tesseract、非 Windows 桌面交互、真实远端 embedding 端点（自动化只用本地 mock）。真实远端 LLM 已于 2026-12-01 在隔离目录验证分类/叙事场景，但质量、延迟与提示注入未系统评测。PDF/Office/Windows OCR/ffmpeg 转码已在开发机实测。
- 开发期 PDF 依赖本机 `pdfium.dll`（`IW_PDFIUM_DLL` 或应用目录）；仓库不再附带 spike/venv 内的原生库。
- 向量检索默认暴力余弦扫描；ANN 索引、Reranker、中文 RAG 自动评测集未实现。
- 默认本地哈希 embedding 是词法近似信号，不是语义模型；需要语义质量时在设置「向量检索」中下载内置 ONNX 模型（bge-small/bge-m3/MiniLM）或切换到 Ollama/OpenAI 兼容模型。ONNX Runtime 静态链接进桌面二进制，安装包体积与首次推理内存尚未在安装包上验收。
- GPU 向量推理只在 Windows 且 exe 同目录存在 DirectML 1.15+ 时生效（安装包 staging 已实现但未实机验收；Windows 自带 1.8 会回退 CPU）；没有 CUDA/TensorRT 或多 GPU 选择。切换设备后建议重建向量索引（CPU 与 GPU 的 int8 向量存在小幅数值差异）。
- Agent 写工具的策略/确认/审计已实现，但桌面确认交互与批量写工具（link/delete）未实现；CLI 默认只读。
- 流水线已用真实模型在隔离目录验证分类/叙事场景（项目/旅行/多叙事/增长拆分/孤立单条），但准确率、提示注入、超大关联组件性能与新三视图的真实 Tauri WebView 验收仍未完成；`submit_narratives` 与 `submit_folder_analysis` 已迁移为受控工具参数；真实 OpenCode Go/DeepSeek 的工具调用仍可能出现超长参数或暂时性 provider 错误，核心严格校验、自动退避和显式 CLI 重试必须保留；关系 SQL 预筛的非 ASCII 大小写变体存在已知限制。叙事浏览为只读，首版只取最近 200 条且成员逐个读取，没有分页加载更多或编辑页。
- 删除为软删除（隐藏列表/搜索/详情并清理关系与 agent 叙事成员），没有回收站/恢复 UI；桌面 Agent 仍无 delete 工具。
- 远端模型驱动的 Agent 工序要求条目 `cloud_policy=cloud_allowed`；2026-12-04 起新收入默认 `local_only`（云端处理显式开启），`private` 条目永不允许 `cloud_allowed`，CLI `add*` 的 `--cloud-policy` 与 MCP `info_capture`/`info_update` 可逐条设置；桌面在收入抽屉提供「允许云端模型处理」开关、详情可切换（`private` 条目禁用），但没有全局默认设置。流水线可另选专用模型（设置 → 任务流水线 → 流水线模型），失效选择回退活动模型。
- 持久记忆的桌面入口只有设置分区（开关 / 清除 / 条目查看与反馈），没有独立的记忆浏览页；MCP 侧仍只有 4 个只读记忆工具，`memory:write` 在 MCP 无对应工具。行为采集默认开启（可在设置里关闭）、无历史回填；会话候选偏好与 demand 加权默认关闭。
- 强退/崩溃尚未用 Job Object 兜底清理子进程；长任务心跳与多 Worker 资源编排未实现。
- 索引重建在打开数据库时同步执行；大资料库需要后台重建与进度展示。对象库在事务失败时可能留下无引用对象，后续需要 GC。
- 尚无 CI 配置；门禁目前靠本地脚本。安装包签名与自动更新不在 M8 范围。

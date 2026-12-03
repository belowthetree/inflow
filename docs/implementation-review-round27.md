# 第 27 轮审查：内置 ONNX 向量模型 GPU 支持（DirectML）

> 日期：2026-12-03
> 范围：`crates/iw-rag`、`crates/iw-core`、`crates/iw-cli`、`desktop/src`、`desktop/src-tauri`、`scripts/`
> 交付方式：主代理定契约并完成 Rust 核心（设置、DirectML 执行提供器、回退、DTO、CLI、打包 staging）与真实 GPU 验证；桌面设备 UI 与测试由 `deepseek-v4.1-flash` 子代理实现，主代理逐文件审查、修正并重跑门禁。

## 1. 交付

- **设备契约**：`embedding.device`（`auto` 默认 / `cpu`）加入 v2 设置；旧 payload 缺字段按 `auto` 解码。`EmbeddingSettingsView.device`、`EmbeddingSettingsInput.device?`、新增 `EmbeddingRuntimeStatus { requestedDevice, activeDevice, fallbackReason }` 与 `EmbeddingPage.runtime`。
- **DirectML 推理**：Windows 上 `BuiltinOnnxEmbedding` 在 `auto` 时通过 `fastembed/directml`（内部启用 `ort/directml`）传入 DirectML 执行提供器；其它平台/`cpu` 保持 CPU。`fastembed` 的 `InitOptionsUserDefined::with_execution_providers` 承载 EP，fastembed 的 DML 分支自动关闭 memory pattern 与并行执行。
- **双重回退**：GPU 会话创建失败 → 重建 CPU 会话；会话可用但首次/后续推理失败（驱动、DirectML 版本、显存、算子不支持）→ 丢弃 GPU 会话、重建一次 CPU 会话并重试同一批。`DeviceReport` 记录实际设备；失败原因经 `redact_sensitive` 截断且不含路径。设备报告不触发模型加载。
- **缓存与状态**：provider 进程级缓存键加入 device；`EmbeddingPage` 读取 runtime 不加载模型（加载前 `activeDevice=null`）。桌面设置页提供「自动（优先 GPU）/ 仅 CPU」单选、实际设备与回退原因；非内置 provider 不显示设备行。保存设备不自动重建，UI 提示重建。
- **CLI**：`rag configure --embedding-device auto|cpu`，经 `update_rag_settings` 同步重建代际；非法值由 clap 以用法错误拒绝。
- **打包**：`scripts/prepare-tauri-bundle.ps1` 从 ort 构建缓存/参数解析 `DirectML.dll`，校验 PE 架构与版本 ≥ 1.15（排除 `tmp.*` 缓存），复制到 `desktop/src-tauri/binaries/`；`tauri.conf.json` 的 `resources` 映射为 exe 同目录；`build.rs` 的 release 输入清单同步。缺少时默认失败，`-AllowMissingDirectMl`/`IW_ALLOW_MISSING_DIRECTML=1` 是显式的仅 CPU 诊断出口。
- **真实 GPU 验证**：`crates/iw-rag/tests/gpu_embedding.rs` 为 opt-in 测试（`INFOWORLD_GPU_TEST=1` + `INFOWORLD_GPU_MODEL_DIR`）。父进程把 ort 缓存里的 DirectML 1.15.4 staging 到测试 exe 目录后重执行子进程（Windows 只允许应用目录覆盖 `System32` 的 1.8），子进程断言 `active=gpu`、`detail=None` 并打印批次耗时。

## 2. 契约冻结

- `EmbeddingPage = { settings, models, vector, runtime }`，command 数量不变（**51 = 49 数据 + 2 窗口**）；generated **79 文件**（78 类型 + `index.ts`）。
- `device` 只接受 `auto`/`cpu`；`gpu`/`cuda`/`directml` 等值回 `validation_error`，错误不回显被拒值。
- `runtime.activeDevice` 只可能是 `gpu`/`cpu`/`null`；`fallbackReason` 是最多 200 字的脱敏原因。设备状态不是“节点全在 GPU”的承诺，而是“DirectML 会话已创建且推理成功”。
- 设备进入 provider 缓存键，但不进入向量代际身份；切换设备后桌面只提示重建，CLI 的 `update_rag_settings` 走同步 ensure/重建。

## 3. 验证

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace`（107 suites） | **1695 passed / 0 failed / 0 ignored** |
| 桌面 `cargo test`（独立 target） | **20 passed**（lib 16 + `no_legacy_core` 4） |
| `npm test` | **22 文件 / 246 passed** |
| `npm run typecheck` / `npm run build` | 通过（build 仅既有 Tauri dynamic-import 警告） |
| 真实 DirectML GPU（`INFOWORLD_GPU_TEST=1`，bge-m3 int8，RTX 5070 Ti，DirectML 1.15.4） | **active=gpu / detail=None**；8 条文本 **8.5–8.8 ms/text**（debug）；同机 CPU 临时基线约 **20.1 ms/text** |
| DirectML 1.8（System32）回退 | 首次推理 `SkipLayerNormalization` 报 `E_INVALIDARG` → `active=cpu`，`fallbackReason` 含脱敏原因，未中断测试 |
| `npm run tauri build` / 安装器 GPU 链路 | **未验证** |

## 4. 审查修正

- **子代理越界（低）**：`desktop/src/test/bridgeStub.ts` 不在授权清单内，但因 `TEST_EMBEDDING_PAGE: EmbeddingPage` 新增必填 `runtime`，不改会导致 typecheck 与四个套件全部编译失败。主代理接受该改动（仅 fixture 补字段与 save 回填），并据此更新任务边界说明。
- **误导性状态行（中）**：子代理把「推理设备」无条件加到向量状态 meta；哈希/外部 provider 没有本机设备，会显示“尚未加载”误导用户。主代理改为仅 `provider === "builtin_onnx"` 时渲染，并补回归断言。
- **旧断言调整（低）**：设备状态新增第二个 `role="status"` 后，原“设置已保存”的 `getByRole("status")` 会命中两个节点；改为按完整文案断言，没有放宽校验。
- **未修（记入限制）**：设备切换不强制重建；DirectML 版本不做运行前探测（靠回退）；没有多 GPU 选择；`npm run tauri build` 未跑。

## 5. 已知限制

- GPU 只在 Windows DirectML 构建上生效；没有 CUDA/TensorRT。DirectML 依赖 exe 同目录的 1.15+ `DirectML.dll`；Windows 自带 1.8 会回退 CPU。
- 设备不进向量代际：CPU 与 GPU 的 int8 向量存在小幅数值差异（本轮 bge-m3 8 条最小余弦 **0.9824**），切换后建议重建；桌面不自动重建。
- 安装包 staging 已实现但未实际构建/安装验收；开发机未放置新 DLL 时只能得到 CPU 结果。
- `bge-m3` 加载需数百 MB 内存；批量固定 32，未按显存自动调大；目录仍只有 3 个模型，无自定义 ONNX 导入。
- 真实远端 provider/TLS、真实 Tauri WebView 的 GPU 状态展示、非 Windows 秘密分支与 I/O 故障注入仍未验证。

## 6. 涉及文件

- Rust：`crates/iw-rag/src/{builtin/provider.rs,contracts.rs,settings/{types,validation,mod}.rs,embeddings.rs,lib.rs}`、`crates/iw-rag/tests/{settings.rs,remote_embeddings.rs,gpu_embedding.rs}`、`crates/iw-rag/Cargo.toml`、`crates/iw-core/src/{dto.rs,rag.rs,export.rs}`、`crates/iw-core/tests/rag.rs`、`crates/iw-cli/src/cli/{args.rs,index_rag.rs}`、`crates/iw-cli/tests/cli.rs`。
- 桌面：`desktop/src/components/settings/EmbeddingSettingsSection.tsx` 及测试、`desktop/src/bridge/{MockDesktopBridge.ts,MockDesktopBridge.test.ts}`、`desktop/src/components/SettingsDialog.test.tsx`、`desktop/src/test/bridgeStub.ts`、`desktop/src/bridge/generated/*`、`desktop/src-tauri/{build.rs,tauri.conf.json}`。
- 脚本/文档：`scripts/prepare-tauri-bundle.ps1`、`docs/modules/{rust-rag,desktop-ui,desktop-tauri,rust-cli}.md`、`docs/desktop-contract.md`、`README.md`、`docs/README.md`、`docs/implementation-plan.md`。

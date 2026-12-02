# 第 26 轮审查：向量检索设置与应用内 ONNX 推理

> 日期：2026-12-02
> 范围：`crates/iw-rag`、`crates/iw-core`、`crates/iw-storage`、`crates/iw-cli`、`desktop/src-tauri`、`desktop/src`
> 交付方式：主代理定契约与后端实现，前端分区/钩子由主代理实现；全部改动经主代理审查、格式化、clippy 与全量测试。

## 1. 交付

- **内置 ONNX 目录**（`iw-rag/src/builtin/`）：`bge-small-zh-v1.5`（512 维，默认）、`bge-m3`（1024 维/8192 上下文）、`all-MiniLM-L6-v2`（384 维，英文）；每个模型 pin 5 个文件的字节数/SHA-256、pooling、query/document 前缀、许可与 ModelScope → hf-mirror → Hugging Face 三源 URL。调用方只能传目录 id。
- **本地推理 provider**：`builtin_onnx` 第四种 embedding provider；`fastembed` 加载用户目录的 int8 ONNX + tokenizer 四件套，构造不读文件、首个 `embed` 惰性加载，进程级 provider 缓存复用 ONNX 会话；维度由目录固定，切换模型/维度自动新代际；检索走 `embed_query` 使用 query 前缀，文档走 document 前缀。
- **模型管理**（`iw-core/src/embedding_models.rs`）：`<data>/models/embeddings/<id>/` 下的多文件下载、`.part` Range 续传、三源回退、逐文件 SHA-256、清单原子写；单活动下载、进度/取消、删除、全量校验。
- **设置与命令**：`rag_settings.embedding` 新增 `builtin_onnx`；桌面新增「向量检索」分区（宽屏两列/窄屏单列的模式切换、外部提供商表单、3 个模型卡片、下载进度/取消/校验/删除/启用、typed 向量状态与重建；本分区保存条不 sticky，切换模式按需滚动）。`save_embedding_settings` 只保存不重建；重建为显式阻塞命令。桌面 command 41 → **51**（49 数据 + 2 窗口），生成文件 69 → **78**。
- **安全修正**：`Embedder::is_remote()` 按端点判定 loopback（本机 Ollama/LM Studio 仍索引 local_only，非 loopback 才排除）+ storage 的 scoped rebuild/progress/pending；覆盖计数口径一致，避免永久 incomplete。查询向量仍会发给所选服务（检索语义决定，已写入文档）。
- **CLI**：`rag configure --embedding-provider builtin_onnx` 可用；内置模型下载/删除仍只在桌面设置页。

## 2. 契约冻结

- `EmbeddingPage = { settings, models, vector }`；`EmbeddingSettingsView`、`EmbeddingModelInfo`、`EmbeddingModelsStatus`、`EmbeddingVectorStatus`、`EmbeddingSettingsInput`、`EmbeddingDownloadProgress`、`EmbeddingDownloadCancelResult`、`EmbeddingRebuildProgress` 以 `iw-core::dto` 为唯一来源，ts-rs 生成。
- 命令：`get_embedding_page`、`save_embedding_settings`、`download_embedding_model`、`cancel_embedding_model_download`、`embedding_model_download_progress`、`delete_embedding_model`、`verify_embedding_model`、`get_vector_status`、`rebuild_vector_index`。
- 内置模型 `dimensions` 由目录固定，`base_url`/`api_key_env` 必须为空；使用中的模型不可删除；未安装的模型不可选。

## 3. 验证

| 门禁 | 结果 |
| --- | --- |
| `cargo fmt --all --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| `cargo test --workspace`（106 suites） | **1691 passed / 0 failed / 0 ignored** |
| 桌面 `cargo test`（独立 target） | **20 passed**（lib 16 + no_legacy_core 4） |
| `npm test` | **22 文件 / 240 passed** |
| `npm run typecheck` / `npm run build` | 通过（仅既有 Tauri dynamic-import 警告） |
| 真实网络下载（临时测试，已删） | bge-small **24,343,727 B / 2.95 s**；5/5 SHA 一致；installed/verify/保存/重建/chunk_embeddings 全部通过 |
| 真实 ONNX 加载（手动 spike，验证后移除测试文件） | bge-small int8、512 维、L2 归一、约 0.15 s |

## 4. 审查修正

- **查询前缀（中）**：storage 检索原先调用 `Embedder::embed`，BGE 的 query instruction 成了死字段。现将 `embed_query` 提升到 storage `Embedder` trait 默认方法，`search_text` 只走该路径；内置 provider 覆写并用 `query_prefix`，文档批量用 `document_prefix`。新增 `search_uses_the_query_side_embedding_path`（query-only embedder，旧实现会直接报错）。
- **缓存释放（中）**：通用 `update_rag_settings` 在 embedding 变化时补 `clear_embedder_cache()`，切换走后不再常驻 ONNX 会话。
- **本机端点判定（中）**：`is_remote` 改为按 base_url 判定 loopback（localhost/127.0.0.0/8/::1）；默认 Ollama、LM Studio 等继续索引 local_only，私网与公网仍视为远端。新增 loopback 单测。
- **低优先项**：下载落盘 `flush + sync_all` 后再 rename；`PENDING_ITEMS_CLOUD_SQL` 取代字符串 replace；内置 provider 复用 `validate_texts`/`validate_text`。
- **未修（已记入限制）**：重试无退避、manifest 临时名固定、三处模型目录推导、`status` 未区分 stale、下载器 416/Content-Range 不匹配矩阵缺测试。

## 5. 增量：进度与任务计数（2026-12-03）

- **下载进度**：应用窗口右上角新增 `EmbeddingProgressBadge`（挂在 App 根节点、fixed 定位、z-index 高于设置/任务中心遮罩），下载/重建共用，显示百分比、字节或 chunk 详情，点击打开设置的「向量检索」分区；模型卡内仍保留逐文件/取消详情。修复阻塞命令首拍 `active=false` 时轮询提前停止的竞态：轮询改为持续到命令 resolve/reject，`finally` 用布尔 ref 停止，避免完成后仍有迟到 tick。
- **重建进度**：storage `rebuild_with_progress` 在快照后与每批嵌入后回调；core 新增非持久化 `EmbeddingRebuildProgress` 状态与 `vector_rebuild_progress()`；Tauri 新增 `get_vector_rebuild_progress`（总 **51** command = 49 数据 + 2 窗口），generated **78** 文件。向量区同时显示“X / Y 块”。
- **任务计数**：侧栏任务中心徽标与任务中心「进行中」页签改为 `counts.running`（真正正在运行），不再含 queued/retry_wait；排队/待重试仍在上方统计中展示。`useJobs` 新增 `runningCount`，保留 `activeCount` 给需要“全部活跃”语义的调用方。
- **验证**：`cargo test -p iw-storage --test vectors` **40 passed**、`cargo test -p iw-core --test rag vector_index_administration` 通过、desktop Rust **20 passed**；前端 **22 文件 / 240 passed**、typecheck/build 通过；workspace **1691 passed**。

## 6. 已知限制
- 真实 Tauri WebView 未验收：下载进度轮询、取消、完成后刷新、重建长等待、ONNX Runtime 静态链接后的安装包体积/首次推理内存都只在 Vitest/Mock 与 CLI 环境验证。外部提供商表单已用无头 Edge 在 1280/700/640 三档核对首屏与无横向溢出，但真机窗口/DPI 未验收。
- ONNX Runtime 通过 `ort/download-binaries` 静态链接，桌面二进制明显变大；`bge-m3` 加载需数百 MB 内存；暂只支持 CPU、批量 32。
- 目录只有 3 个模型；自定义 ONNX/本地目录导入未提供；模型下载没有跨进程锁（与 whisper 一致，靠 SHA/原子改名兜底）。
- 远端/non-loopback embedding 的查询向量本身会发给服务；`local_only` 条目不会被索引。loopback Ollama/LM Studio 仍索引 local_only，但 UI 还没有“因云策略排除多少条”的显式计数。
- 真实下载已对 bge-small 跑通（含保存 builtin 与向量写入）；bge-m3 / all-MiniLM-L6-v2、真实断点续传/取消、hf-mirror/HF 回退分支、桌面下载按钮仍未实机验收。

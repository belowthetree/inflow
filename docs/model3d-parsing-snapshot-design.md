# InfoWorld 3D 模型解析与快照生成设计方案

> **状态**：已实施并验证（2026-12-08）  
> **适用范围**：`crates/iw-domain/`、`crates/iw-storage/`、`crates/iw-parsing/`、`crates/iw-core/`、`desktop/src-tauri/`、`desktop/src/`、`docs/`  
> **设计基线**：全 Rust 进程内核心（`crates/iw-*`）、SQLite schema v9、受控本地预览协议 `iw-asset://`、Tauri 2 + React 19、晨雾 / 石墨视觉规范（[`ui-design-spec.md`](ui-design-spec.md)）。

---

## 1. 目标与边界

1. **多格式 3D 本地解析**：内置零外部运行时依赖，支持 **FBX（Binary & ASCII）**、**glTF / GLB**、**OBJ**、**STL（Binary & ASCII）** 与 **3MF**（复用已有 ZIP + XML 能力），后续可通过可插拔引擎扩展外部渲染器。
2. **解析后自动获取快照**：`parse_document` 后台解析产出规范 Markdown 文本的同时，经内置纯 Rust CPU 软件光栅化器生成居中的棚拍视觉快照（默认 `640×640` 2× SSAA 抗锯齿 PNG，可选附加四视图拼图 `contact_sheet`），内容寻址持久化于 `ObjectStore`，在桌面、快速搜索浮窗、CLI `process` 与 `reference` 原址引用离线状态下均可稳定展示。
3. **语义结构化可检索**：抽取模型格式、制作工具、拓扑面数/尺寸、场景节点/网格名、材质与内嵌贴图、骨骼与动画片段，生成规范 Markdown，自动进入 `documents_fts`、`chunks`、本地/远端向量索引与 Agent 分类/关联/叙事流水线。
4. **不变量与安全红线**：
   - 3D 模型使用独立 200 MiB 输入上限（先于格式选型校验）；
   - 全格式均采用 **纯 Safe Rust** 内存解析（零 C/C++ FFI 与构建脚本）：`fbx-rs`（`#![forbid(unsafe_code)]`）强制 `Limits` 内存/对象预算；`tobj::load_obj_buf` 使用 no-op MTL 回调零触盘；`gltf::Gltf::from_slice` 仅解码 GLB 二进制块与 `data:` URI，拒绝外部文件路径与网络访问；3MF 复用 `archive::ensure_zip_budget` 防 ZIP 炸弹；
   - 派生快照存入独立表 `item_snapshots`（schema v9），不污染原始 `assets`；
   - 快照渲染非致命失败优雅降级，保留规范文本与元数据并附带清晰 warning。

---

## 2. 技术选型

- **解析库（全纯 Safe Rust，零原生 FFI）**：
  - `fbx-rs`（`#![forbid(unsafe_code)]`，无构建脚本，负责 Binary & ASCII FBX 5.8–6.x / 7.1–7.7，解析几何、坐标系/单位归一化、节点层次、材质、内嵌贴图、骨骼链与动画信息）；
  - `tobj`（`default-features = false`，纯内存 `load_obj_buf` + no-op MTL 回调，负责 Wavefront OBJ，零外部文件读盘）；
  - `gltf`（`default-features = false`，`utils/names/extras`，纯内存解析 GLB 与内嵌 `data:` URI 的 glTF 2.0）；
  - `stl_io`（Binary & ASCII STL，含 Z-up → Y-up 归一化）；
  - 复用现有 `zip` / `archive::ensure_zip_budget` + `quick-xml`（3MF，含 ZIP 成员数与实际展开字节预算、Z-up → Y-up 归一化）。
- **快照渲染引擎**：默认内置纯 Rust CPU 软件光栅化器（`glam` + 已有 `image` crate，2× SSAA、三点棚拍光照、半球环境光、双面法线、双线性贴图采样、接触阴影、无面数骨骼线框回退与可选 2×2 四视图拼图），无 GPU/驱动/无头环境兼容风险、100% 像素确定性、支持面数抽样与超时熔断；抽象 `ModelSnapshotRenderer` trait 预留 Phase 2 外部高精度渲染器（如 `f3d` / `blender`）扩展点。
- **快照存储与协议**：快照字节经 `ObjectStore::put_bytes` 原子写入与去重，元数据记录于 SQLite `item_snapshots`；通过受控协议 `iw-asset://localhost/snapshot/<item_id>/<snapshot_id>`（含 `?thumb=1` 480px JPEG 缩略图缓存，且 `read_asset_thumbnail` 已修复为按魔数探测无扩展名对象库文件）提供只读访问。

---

## 3. 核心契约变更

1. **领域层（`iw-domain`）**：
   - `ItemType::Model3d => "model_3d"`、`ItemFormat::Model3d => "model_3d"`；
   - 集中上限：`MAX_MODEL_INPUT_BYTES`（200 MiB）、`MAX_MODEL_DECODE_MEMORY_BYTES`（256 MiB）、`MAX_MODEL_ALLOCATIONS`（2,000,000）、`MAX_MODEL_VERTICES`（5,000,000）、`MAX_MODEL_RENDER_TRIANGLES`（500,000）、`MAX_MODEL_TEXTURES_DECODED`（32）、`MAX_MODEL_TEXTURE_DIMENSION`（2048）、`DEFAULT_MODEL_SNAPSHOT_EDGE`（640）、`MAX_SNAPSHOT_DIMENSION`（2048）、`MAX_SNAPSHOT_BYTES`（4 MiB）、`MAX_SNAPSHOTS_PER_DOCUMENT`（4）、`DEFAULT_MODEL_RENDER_TIMEOUT_SECONDS`（30）；
   - 新增稳定错误码：`invalid_model_3d`、`model_3d_empty`、`model_3d_too_complex`、`model_render_failed`、`model_renderer_unavailable`。
2. **存储层（`iw-storage`，schema v8 → v9）**：
   - 新增 `item_snapshots` 表与 `(item_id, revision DESC, role)` 索引；v8 → v9 幂等迁移零数据重写。
3. **解析层（`iw-parsing`）**：
   - `ParseInput::is_model_3d`、`ParsedSnapshot` 与 `ParsedDocument::snapshots`；
   - 新增 `builtin.model_3d/1`（priority 30）与 `ModelSnapshotRenderer` trait；
   - `ParsingSettings` 向后兼容扩展 `model_renderer`、`model_snapshot_size`、`model_snapshot_views`，`ParsingStatusPayload` 增加 `model3d`；
   - `ParseHandler::commit` 先写 `ObjectStore::put_bytes`，再在单次 `Db::write` 事务内原子提交文档、分块、`item_snapshots`、分类与 `embed_document`/`process_pipeline` Outbox；
   - `folder.rs` 将 3D 扩展名归入 `model3d` 文件家族。
4. **核心、桌面桥接与前端（`iw-core` / `desktop`）**：
   - 新增 DTO `SnapshotPreviewMeta`、`Model3dSummary`（`desktop/src/bridge/generated/` 升至 **136 个文件**），批量水合至 `LibraryItem`、`HybridSearchHit` 与 Agent `VerifiedItemSummary`（零 N+1）；
   - `iw-asset://localhost/snapshot/<item_id>/<snapshot_id>[?thumb=1]` 受控路由（复用既有 84 条 Tauri command，不新增 command）；
   - 前端新增 `model3d` 呈现器（列表/网格/画廊缩略图、Agent 卡片、文件夹 `model3d` 筛选、详情与快速搜索浮窗 `Model3dContentViewer` 主视图/四视图切换 + Lightbox + 4 格 3D 指标卡）与解析设置分区配置。

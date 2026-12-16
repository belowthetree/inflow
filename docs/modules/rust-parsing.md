# Rust 解析与分类（M3 `inflow-parsing`）

> 覆盖代码：`crates/inflow-parsing/`
> 状态：**M3 已交付；2026-12-08 落地 3D 模型解析与视觉快照、外部变动增量重解析优化与条目手动重新分析支持**（`builtin.model_3d/1`，11 个内置解析插件 + 12 字段解析设置；`ParseHandler` 支持多版本最新资产读取、用户分类/标签保留、`content_hash` + `watch_settings.auto_pipeline_mode` 自动监控门控，以及 `parse_document:reanalyze:*` 手动重解析时在提交事务内原子推进 revision 并跳过短路直接补排嵌入与流水线；`folder.rs` 支持前置元数据指纹短路、未变采样文件摘录复用，以及 `analyze_folder:reanalyze:*` 在目录未变动时仍补排嵌入与流水线）。解析器、规则分类仍保留为离线基线，Agent 分类与关联/叙事见 [`rust-pipeline.md`](rust-pipeline.md)。

## 职责与边界

`inflow-parsing` 负责把不可信本地字节转换为规范文本与诊断元数据，提供结构化分块、确定性分类、OCR/ASR 适配和真实 parse job handler。解析器本身不写数据库、不联网、不执行文档内容；持久化由 handler 组合 `inflow-storage`/`inflow-jobs`，外部 UI 仍必须经 `inflow-core`。

依赖方向固定为 `inflow-domain ← inflow-storage ← inflow-jobs ← inflow-parsing ← inflow-core`，禁止 jobs 反向依赖 parsing。

## 关键文件

| 路径 | 当前作用 |
| --- | --- |
| `src/contracts.rs` | `ParseInput`（含 `is_model_3d`）、`ParsedSnapshot`、`ParsedDocument`（含 `snapshots`）、`ParserCapabilities`、`Parser` 与规范化校验 |
| `src/engines.rs` | `OcrEngine`、`PdfRenderer`、`RenderedPage`、`Transcriber`、`ModelSnapshotRenderer` / `ModelRenderOptions` 注入边界 |
| `src/registry.rs` | 有序注册/替换、能力选择、输入输出上限、结果契约与 panic 隔离 |
| `src/text.rs` | 严格 UTF-8 解码、`clamp_text`、纯文本 parser |
| `src/markdown.rs` | Markdown 原文、ATX 标题、inline 标题清理与围栏诊断 |
| `src/json.rs` | 严格 JSON、确定性美化、995 层边界、任意精度数字 |
| `src/html.rs` | HTML 正文/标题/链接、编码回退与危险子树跳过 |
| `src/chunking.rs` | chunker v1、Unicode span、标题/段落/长文切分 |
| `src/classification.rs` | 本地类别、格式与关键词标签 |
| `src/archive.rs` | OOXML 成员数、声明/实际展开量预算与只读 Package |
| `src/docx.rs` | DOCX 段落/表格/core title/页眉脚/超链接 |
| `src/xlsx.rs` | XLSX 缓存值、合并区域和分页分栏上限 |
| `src/pptx.rs` | PPTX 关系定序、标题占位符、文本/表格/备注 |
| `src/lib.rs` | crate 公开出口；后续任务逐步加入其余格式与 handler |
| `src/model3d/` | 纯 Safe Rust 3D 解析与快照模块：`mod.rs`（`builtin.model_3d/1`）、`fbx.rs`（`fbx-rs` Binary/ASCII）、`obj.rs`（`tobj` 零触盘）、`gltf.rs`（`gltf` 仅 GLB/`data:` URI）、`stl.rs`（`stl_io`）、`threemf.rs`（ZIP 预算 + `quick-xml`）、`scene.rs`（统一场景与 1–99% 包围盒）、`text.rs`（规范 Markdown）、`software_renderer.rs`（纯 Rust 2× SSAA 三点棚拍 CPU 光栅化器 + 四视图拼图 + 骨骼线框） |
| `src/folder.rs` | 文件夹扫描与家族分类（含 `model3d` 文件家族）及增量扫描 `scan_folder_incremental`（前置纯元数据指纹短路 + 未变采样文件摘录复用） |
| `src/settings.rs` | 十二字段设置校验/合并（向后兼容 9 字段旧 JSON）、`app_metadata.parsing_settings` v1 读写与损坏回退 |
| `src/builtin.rs` | OCR/ASR/3D 渲染器工厂、安全状态（含 `model3d`、macOS `apple_vision` OCR 选择）与默认 11 插件装配 |
| `src/macos_ocr.rs` | Apple Vision 原生 OCR 适配器（`AppleVisionOcrEngine`，`objc2-vision` `VNRecognizeTextRequest` + `@autoreleasepool`）；非 macOS 占位返回 `ocr_unavailable` |
| `src/pdf_render.rs` | 进程级单次 `Pdfium` 动态库发现/绑定与全进程 `PDFIUM_LOCK` 串行执行（`with_pdfium`）、BGR 渲染与像素预算 |
| `src/handler.rs` | 真实 `parse_document` handler、worker registry、快照落盘 `ObjectStore` 与单事务性派生提交（含 `item_snapshots`） |
| `tests/model3d.rs` | FBX（ASCII/Binary/纯骨骼）、GLB/glTF、OBJ、STL、3MF、四视图拼图、降级与 `ParseHandler` 端到端回归（12 项） |
| `tests/handler.rs` | handler 持久化、对象校验、失败、幂等与取消/revision 竞争 |
| `tests/{settings,builtin}.rs` | 设置持久化、引擎工厂、真实 OCR 与默认装配回归 |
| `tests/{registry,text_formats,chunking,classification,office}.rs` | 当前基础解析、分类与 Office 回归测试 |
| `tests/fixtures/{text,markdown,json,html}/` | 22 个真实小型样张与失败样例 |
| `tests/fixtures/office/` | 22 个 DOCX/XLSX/PPTX 样张与失败/边界样例 |

## 当前实现

### 契约与注册表

- T0 已定义不可变解析输入/输出、能力匹配与外部引擎 trait。输入支持 UUID/MIME/扩展名规范化、诊断文件名脱敏和音频视频识别；输出保留 parser id/version、标题、语言、metadata 与 warnings。
- `ParserRegistry` 以 `Arc<dyn Parser>` 有序注册；重复 id 必须显式 replace 且保留位置，最高 priority 优先，同优先级先注册者胜出；unregister 后位置索引仍有效。
- `ParseInput` 新增 `is_image()`（基于规范化 MIME/扩展名识别静态图片且排除 `image/svg+xml`），`ParserRegistry` 对静态栅格图片输入放宽至 `MAX_IMAGE_INPUT_BYTES`（20 MiB），与全局快速采集保持一致；普通文档仍 5 MiB，音视频/3D 模型仍 200 MiB。未知格式错误带安全 display_name、MIME、扩展名和已注册 id，不泄漏绝对路径。
- 插件调用由 `catch_unwind` 隔离，panic 映射为 `parse_failed` 且结构化错误不含 payload；稳定 `IwError` 原样透出。返回结果的 id/version 必须等于选中插件，空文本仅在通用契约层合法。

### 基础文本格式

- `builtin.text/1`：仅 UTF-8/UTF-8 BOM；UTF-16/32 BOM 为 `unsupported_encoding`，NUL 为 `binary_content`，非法序列为 `text_encoding_error`；保留原文、行数与 BOM 诊断，不执行可疑内容。
- `builtin.markdown/1`：canonical text 是原始 Markdown；最多 200 个围栏外 ATX 标题，清理 inline 标记，首标题最长 500 字并以省略号截断；未闭合围栏产生 warning。
- `builtin.json/1`：拒绝 NaN/Infinity/注释/尾随内容，sort keys + 2 空格美化；语法错误带 line/column/reason。词法预扫描固定 995 层接受、996 层 `json_too_deep`，通过后才禁用 serde 递归限制并调用 `end()` 完整校验；2 MiB 栈测试覆盖反序列化、序列化和 drop。
- JSON 使用 `arbitrary_precision`：任意精度整数逐字保留，纯整数/浮点字面量决定 `root_type`；`1e400` 按 Python `allow_nan=False` 语义返回 `invalid_json`。浮点保留有效数字与负零，指数只规范为 `e±`，与 Python float repr 的受控差异已登记方案 §2.3。
- `builtin.html/1`：使用 scraper/html5ever，跳过 script/style/noscript/template/svg 子树，抽取 title、正文、链接数和块级换行；编码顺序为 BOM→meta charset→UTF-8→GB18030→替换 warning；无正文为 `html_no_text`，canonical text 超限用 `clamp_text` 截断并警告，不加载远程资源。

### 分块与分类

- `TextChunker` 实现 `inflow_storage::index::Chunker`，`CHUNKER_VERSION = "1"` 不变。覆盖 Unicode scalar 偏移、CRLF、Markdown/编号标题、长段标点切分、短段合并、10,000 块上限余文并入尾块、纯标题无 body chunk。
- 编号标题匹配补齐 Python 正则回溯语义（例如 `1.2 方法`），修复 M1.5 Rust 移植漏判；版本仍代表 Python v1 算法。
- `Classification`/`classify_item`/`classify_text` 覆盖 ItemType/source_kind、扩展名→MIME→ItemType 回退、text/url 渠道、13 组关键词、最多 8 个标签和大小写去重；格式独立，不进入 tags。

### Office 与 ZIP 预算

- 三种 Office 都先检查 ZIP：成员数≤4096、声明展开总量≤128 MiB，再用 64 KiB 固定缓冲流式复核实际总量；非 ZIP/无法解压为 `invalid_office_package`，超预算为 `office_archive_too_complex`/`office_archive_too_large`（details 区分 declared/actual）。预算通过后的内容错误才是格式专属 invalid 码。
- `builtin.docx/1` 使用 docx-rs：body 顺序段落与表格、core.xml 标题、页眉/页脚和超链接锚文本，图片计数 warning，空文本 `docx_no_text`。docProps 由 quick-xml 补充读取，docx-rs panic 仍统一由 registry 隔离。
- `builtin.xlsx/1` 使用 calamine 缓存值，不计算公式；50 表×5000 行×100 列、单元格 2000 字，合并区域只保留左上并 warning，所有截断显式记录；空值工作簿为 `xlsx_no_text`。
- `builtin.pptx/1` 使用 zip+quick-xml，按 `p:sldIdLst`+relationships 定序，抽取文本框、表格、备注并跳过备注 `a:fld` 页码域；300 页/表格 500 行，图片/图表/SmartArt 只计数并 warning，空文本 `pptx_no_text`。
- PPTX 标题严格来自 `p:ph type="title|ctrTitle"`，与形状顺序无关；无标题占位符不拿正文首行冒充。标题折叠空白且最多 500 字，metadata titles 与文档 title 同源。

### OCR 与图片

- `builtin.image_ocr/1` 通过注入的 `OcrEngine` 处理 `image/*` 与 8 种图片扩展名；无引擎映射为 `image_ocr_unavailable` 并附安装提示，空结果为 `ocr_no_text`，成功结果记录引擎、MIME、大小和 OCR 警告，canonical text 显式截断。
- Windows OCR 使用进程级懒启动的长驻 MTA runtime 线程 `iw-windows-ocr`：语言枚举、引擎创建、识别与释放均经 channel 在该线程串行执行；`WindowsOcrEngine` 只持 `Send + Sync` 的 u64 句柄，Drop 投递释放。这样避免短命 STA/MTA 公寓首次激活后导致后续 `0xc0000005`，也避免 STA 上直接阻塞等待 WinRT 异步操作。
- WinRT 从内存流解码并用 `OcrResult.Lines()` 保行、清理 CJK 间空格；不使用 StorageFile。macOS 使用 `AppleVisionOcrEngine`（`VNRecognizeTextRequest` + `Accurate` + 语言纠错与中英自动检测，在 `@autoreleasepool` 内执行，无需额外安装语言包）。Tesseract 使用参数数组、120 秒超时、受控临时图片和 stdout/stderr 并行排空；缺二进制为 `ocr_unavailable`，非零退出为 `ocr_failed`，空输出为 `ocr_no_text`。
- 外部 stderr 与 WinRT reason 统一经 `inflow_domain::redact_sensitive`：绝对路径整体替换为 `<path>`，凭据/token 形态替换为 `<secret>`，其余按 Unicode scalar 截断，避免带空格路径部分泄露。

### PDF 与扫描回退

- `builtin.pdf/2` 用 Pdfium 读取文本层与标题，CRLF 归一为 LF，最多抽取 500 页并保留文档顺序；单页失败/空页不丢其他页，文本层存在时绝不调用 OCR/renderer。加密且空密码不可读为 `pdf_encrypted`，坏文件为 `invalid_pdf`。
- 整篇无文本时依次检查 OCR 与 renderer，渲染前 20 页、按页码排序后 OCR；`pdf_no_text` 的 reason 固定为 `no_ocr_engine`/`no_pdf_renderer`/`no_rendered_pages`/`ocr_no_text`。单页 `ocr_no_text` 可跳过，其他 OCR/渲染错误如实传播。
- `PdfiumLibrary` 通过进程级 OnceLock 单次 bind，并校验后续句柄指向同一 canonical DLL；文本与渲染通过 `with_pdfium` 在进程级互斥锁 `PDFIUM_LOCK` 保护下共享并串行访问 C++ `pdfium`（规避多核并发触发 `FPDF_GetLastError()` 全局错误串台）。发现顺序为 `IW_PDFIUM_DLL` → exe 同目录（macOS 含 `Contents/Resources/`）→ debug 下 `desktop/src-tauri/binaries` 与 `.venv`（旧 `spikes/s1-pdfium/lib` 分支在 M8 删除后已无文件，仅保留兼容代码）。release 不依赖开发环境；错误只含来源类别，不含 DLL 路径。
- Pdfium 以 150dpi、单页 BGR 位图渲染后转灰度 PNG（规避本机 Gray 全白问题），长边最大 5000 像素，原始位图一次只保留一张。Windows OCR Drop 会等待 runtime 释放回执（最长 5 秒），避免进程退出与原生识别器销毁竞争；真实 Pdfium→WinRT 扫描 PDF 端到端有持续回归。

### 媒体 ASR 与转码

- `builtin.media_asr/1` 匹配 audio/video MIME 与 12 个扩展名，priority 15；通过 `Transcriber` 注入引擎，成功记录 `asr`/引擎/MIME/大小与识别风险 warning，空文本为 `asr_no_text`，无引擎为 `transcription_unavailable` 与安全安装提示。
- `WhisperCliTranscriber` 只接 whisper.cpp，固定 `-m/-f/-l/-otxt/-of` 参数数组，默认 zh/1800 秒；严格 UTF-8 读回 transcript，退出 0 无输出为 `asr_no_text/output_missing`。stdout/stderr 双线程持续排空，超时 kill+wait，错误诊断统一脱敏并限 1024 字。
- 直喂 whisper 的输入必须通过真实 RIFF/WAVE header 验证为 16 kHz、单声道、16-bit PCM；其他 WAV、MP3/MP4/MKV 等都先经 ffmpeg 转为该形状并复核。ffmpeg 默认 600 秒，缺二进制为 `transcription_unavailable/ffmpeg_missing`，转码失败/无有效输出为 `asr_failed` 对应 reason。
- 每次转写在可注入 scratch root 下建立独立 TempDir，成功、失败与超时均清理；媒体 parser 本身不写盘。`NullTranscriber` 诚实不可用，不提供 faster-whisper/OpenAI whisper 路径。

### 3D 模型解析与视觉快照（2026-12-08）

- `builtin.model_3d/1`（priority 30，独立 200 MiB 输入预算）采用全纯 Safe Rust 内存解析栈，零 C/C++ FFI 与外部构建脚本：
  - **FBX**（`fbx-rs`，`#![forbid(unsafe_code)]`，Binary & ASCII 5.8–6.x / 7.1–7.7）：强制 `Limits` 内存/对象预算，坐标系/单位归一化至 Y-up 1m，支持几何三角化、节点层次、材质、内嵌贴图解码、动画/BlendShape 统计与纯骨骼（0 面数）`BoneSegment` 线框回退；
  - **OBJ**（`tobj::load_obj_buf`，`default-features = false`）：通过 no-op MTL 回调彻底禁止外部文件读盘，仅以 `safe_basename` 记录外部 `.mtl` 缺失警告；
  - **glTF / GLB**（`gltf::Gltf::from_slice`）：仅读取 GLB 内嵌二进制块与 `data:` base64 URI，拒绝外部文件路径与网络访问；
  - **STL**（`stl_io`，Binary & ASCII）与 **3MF**（复用 `archive::ensure_zip_budget` + `zip` + `quick-xml` 4096 成员 / 128 MiB 预算，支持 12 浮点变换矩阵）：均统一旋转为 Y-up 坐标系。
- **内置 CPU 软件光栅化快照引擎**（`SoftwareModelRenderer`，引擎名 `builtin-software`）：零 GPU/驱动/CLI 依赖，100% 确定性输出。采用 `glam` 显式右手 `[0, 1]` 透视投影、1–99% 离群点稳健包围盒构图、2× SSAA 抗锯齿、三点棚拍光照 + 半球环境光 + 边缘光、双面法线、双线性贴图采样、地面接触阴影、纯骨骼线框渲染与可选 2×2 四视图拼图（`contact_sheet`）；受 `MAX_MODEL_RENDER_TRIANGLES`（500,000 面步长抽样）与 30 秒超时熔断保护。
- 渲染失败或设置为 `off`（`NullModelRenderer`）时优雅降级：保留规范 Markdown 文本（含格式、制作工具、顶点数/面数/尺寸/节点/材质/贴图/骨骼/动画摘要，经 `redact_sensitive` 与 `clamp_text`）并记录 warning，不因快照失败阻断入库与检索。

### 设置与默认装配

- `ParsingSettings` 现为 12 个字段（在既有 9 字段之上向后兼容扩展 `model_renderer`: `auto|software|off`、`model_snapshot_size`: `512|640|768|1024`、`model_snapshot_views`: `single|quad`，旧 9 字段 v1 JSON 读回自动补默认值），路径/语言/模型分别限 1024/100/260 字并拒绝 NUL、未知字段和非文本；OCR 支持 `auto|windows|apple_vision|tesseract|off`，ASR 仅 `auto|whisper_cpp|off`，旧 faster_whisper/whisper 明确 `validation_error`。merge 先校验完整结果，失败不持久化。
- 设置存 `app_metadata.parsing_settings`、紧凑排序 JSON + 数值 version=1；缺失、损坏、非对象、版本不符或非法内容回退默认，DB 错误如实返回。load 不执行程序，save 在单个 `Db::write` 内 upsert。
- OCR `auto` 在 Windows 依次选可用 Windows/Tesseract、在 macOS 依次选可用 Apple Vision/Tesseract 并保留可操作 hint；ASR auto/whisper_cpp 只构造 whisper-cli，配置为空时按字段读对应环境变量；3D 渲染器 `auto`/`software` 构造 `SoftwareModelRenderer`，`off` 构造 `NullModelRenderer`。status 新增 `model3d` 引擎条目，detail 不回显命令、模型路径或秘密。
- 默认 registry 固定 text→Markdown→JSON→HTML→PDF→DOCX→XLSX→PPTX→图片→媒体→3D 模型，共 **11 个插件**；PDF/图片共享同一 OCR Arc，PDF 文本与渲染共享同一 PdfiumLibrary，媒体使用同一 Transcriber，3D 模型使用注入的 `ModelSnapshotRenderer`。每次重新装配读取最新设置；支持显式 PdfiumLibrary 与可选 ASR scratch 注入。

### 真实 parse handler

- `ParseHandler` 只处理 `parse_document`，按 job subject 读取持久化 item/source/asset，不接收调用方路径。选取**最新**非 inline 资产（`assets.iter().rev().find(...)`，适配外部文件变动 append-only 追加新 `Asset` + `Revision + 1`）。managed 经 ObjectStore key 有界读取并校验 SHA-256/大小；reference 仅流式读取该 item 记录的 File source 绝对路径。缺失、损坏、secret、无 asset 均稳定失败且不回显路径。
- 当前 revision 已有 document 时普通 `parse_document` 幂等成功；若任务 `idempotency_key` 带 `REANALYZE_PARSE_KEY_PREFIX`（`parse_document:reanalyze:`），则强制重新读取最新资产并重新解析，在单事务提交时才原子推进 `items.current_revision + 1` 并写入 `reanalyze_parse` 修订（避免解析中/失败时破坏既有检索可见性，且不触碰 `category`/`tags` 人工分类锁），同时经 `enqueue_reanalyze_derived_in` 绕过 `content_hash` 与自动监控门控直接补排 `embed_document` + `process_pipeline`。解析与快照渲染在写事务外执行，非空快照先经 `ObjectStore::put_bytes` 原子落盘并去重，随后在单个 `Db::write` 内重读 job 必须仍 running、item revision 必须匹配，一次性原子提交 Document/`documents_fts`、活动代际 chunks/FTS、`item_snapshots` 与分类（重同步新 revision 时保留既有用户分类与标签）；冲突或取消不写派生数据，不覆盖新 revision、不改用户标题。普通解析与已有文档幂等路径通过 `enqueue_derived_for_job_in` 原子维护下游 Outbox：若新文档规范文本 `content_hash` 与上一 revision 文档完全相同则直接短路跳过 `embed_document` 与 `process_pipeline`；否则确保 `embed_document`（priority=-1），并在 `priority <= WATCH_JOB_PRIORITY` 的自动监控任务中按 `app_metadata["watch_settings"].auto_pipeline_mode`（`local_only` / `on_meaningful_change` 120s 冷却 / `always`）门控 `process_pipeline`（priority=-2）；任一入队失败整体回滚，失败/取消/stale revision 不入队。`AnalyzeFolderHandler` 对带 `REANALYZE_FOLDER_KEY_PREFIX`（`analyze_folder:reanalyze:`）的手动重分析任务即使磁盘元数据指纹未变，也会刷新 `scanned_at` 并调用 `enqueue_reanalyze_derived_in` 触发新的嵌入与流水线分析。
- 只有 parse panic、临时 I/O、存储/internal 错误重试；格式、依赖、编码、无文本、上限和 contract 错误确定性失败。worker 装配每次重载设置，ASR scratch 通过统一 builtin 工厂固定 `<data>/tmp`，没有重复的路径/env 解析。

## 不变量与安全约束

1. 解析失败保留原文与稳定错误，不把空文本伪造成成功；未知格式和依赖缺失不可无限重试。
2. 输入上限先于格式选择；ZIP 展开、页/表/行/字符等边界必须显式截断警告或稳定拒绝。
3. 插件不执行输入、不联网、不直接写库；第三方 panic 由 registry/worker 边界隔离且结构化错误不泄漏 payload。
4. JSON 任意精度整数不得经过 f64 丢精度；嵌套上限必须先于禁用 serde 递归限制。
5. OCR/ASR/ffmpeg 使用参数数组和受控临时目录，错误不泄漏绝对路径、秘密或完整 stderr。
6. 文件 item/source/asset/revision 与 parse job 同事务；解析后的 document/FTS/chunks/分类提交不能覆盖新 revision。
7. chunker 算法版本保持 `1`；分类只产生本地确定性类别、格式和关键词标签。

## 已知限制

- handler 当前只在成功终态写 progress=100，没有旧 Python 的 20/70 阶段进度；`process_jobs` 仅接受 max_jobs 并使用默认 lease。核心 MIME 猜测是内置常见扩展名表，不复制系统 `mimetypes` 全集；未知扩展仍安全回退 octet-stream 并由扩展名能力匹配。
- Windows OCR auto 的“Windows 不可用后回退 Tesseract”在本机不可达，非 Windows 分支未实际运行；真实 Tesseract 识别未验证。status 与 registry 各自构造引擎实例，但配置语义一致。
- 真实 ffmpeg 已覆盖 22.05k WAV、44.1k stereo WAV、MP3/MP4/MKV 与畸形输入；本机没有 whisper-cli 和 ggml 模型，真实 whisper 推理质量、argv 兼容与退出行为未验证。ASR 设置命令仅接受可执行路径，批处理 shim 仅用于测试；生产包装脚本/孙进程的超时管道风险仍需遵守 S4 限制。
- Windows OCR 的所有调用在单个长驻 runtime 线程串行执行，并行 OCR 吞吐为 1；尚无识别 watchdog/取消，非 Windows 空实现未在本机实际运行。Tesseract 是否安装仅探测并如实报告，本机真实 Tesseract 识别未验证。
- Office XML 部件按 UTF-8 读取；DOCX 页眉脚表格、修订/内容控件不展开；XLSX 公式文本不读（仅缓存值）、duration 以序列数并 warning；PPTX 图表数据/SmartArt 仅计数，备注表格按普通段落。
- Office ZIP 预算会流式展开成员一次以复核实际大小，128 MiB 上限内存在额外 CPU 成本；128MiB+1 声明值测试约 4 秒。
- JSON 浮点词法与 Python `float.__repr__` 不完全一致（方案 §2.3 已登记）；995 层数组的 pretty text 为 1,980,050 字符，默认预算仍正确返回 `text_too_large`。
- html5ever 是容错解析器，旧 `invalid_html` 没有正常触发路径；无正文和解码失败仍稳定处理，不能伪造 HTML 解析异常。
- Windows 中文/英文 OCR、Pdfium 文本/渲染及二者同进程扫描 PDF 已真实验证。PDF 多栏/浮层的视觉阅读顺序仍未验证，当前与旧实现一样以内容流顺序为主；Pdfium 原生访问违例无法由 catch_unwind 隔离。
- 桌面 command 与默认 worker 启动已在 M7 交付；本 crate 的解析能力由 core/CLI/桌面共用。
- M8 删除 `spikes/` 后，开发机 PDF 测试依赖 `IW_PDFIUM_DLL` 或本机 `.venv`/应用目录中的 `pdfium.dll`；干净 checkout 不包含原生 DLL。生产安装包必须按方案 §16 随附 `pdfium.dll`。

## 测试

| 范围 | 当前覆盖 |
| --- | --- |
| crate 内联（88） | contracts/registry、文本/JSON/Markdown/HTML、classification、Office、OCR/PDF 生命周期、WAV/ASR/媒体内部规则 |
| `tests/registry.rs`（17） | 选择/替换/移除、未知格式、输入输出上限、契约违规、panic、Send+Sync |
| `tests/text_formats.rs`（39） | 四格式正常/畸形/边界、22 个真实样张、JSON 995/996 与 2 MiB 线程、大整数、HTML 编码 |
| `tests/chunking.rs`（16） | Python 全部旧断言、chunk cap、纯标题、编号标题回溯、storage trait |
| `tests/classification.rs`（14） | Python 全部旧断言、扩展名/MIME/类型、渠道、标签边界与稳定性 |
| `tests/office.rs`（29） | DOCX/XLSX/PPTX 真实样张、错误分层、上下限、PPTX 标题顺序、ZIP 声明/实际预算 |
| `tests/ocr.rs`（18） | 图片/Tesseract、真实 Windows OCR、Pdfium 初始化后 OCR 释放与进程退出回归 |
| `tests/pdf.rs`（23） | 11 个真实 PDF、文本层/加密/坏文件、500/501 页、20/21 页 OCR、真实渲染与 Pdfium→WinRT 端到端 |
| `tests/media.rs`（30） | 8 个媒体夹具、parser/registry、精确 argv、WAV 直通、显式转码、错误/超时/管道/清理与真实 ffmpeg |
| `tests/settings.rs`（10） | 九字段、校验/合并、持久化/重开、损坏回退、废弃引擎与 load 不执行程序 |
| `tests/builtin.rs`（10） | 10 插件顺序/优先级、工厂/安全 status、设置重建、共享 Pdfium 与真实 Windows OCR |
| `tests/handler.rs`（15） | 真库/对象、失败与重试、幂等、revision/取消竞争、统一 ASR scratch、embed+pipeline 入队优先级及分别注入入队失败的同事务回滚 |
| 合计 | **309 passed / 0 failed / 0 ignored**（主代理复跑；M3 基线 308） |
| Python 规格 | `test_parsing_*.py` 60 个测试函数 + `test_classification.py` 10 个；T1 对应基线 **72 passed**，T3 的 OCR 规格 **11 passed**，完整迁移覆盖在 T8 审计 |

M3 当时基线（仅存档；Python 实现在 M8 已删除，以下 `pytest` 数字不可再复跑）：全 workspace **711 passed / 0 failed / 0 ignored**，rustfmt 与 clippy `-D warnings` 通过；Python 全量 **1162 passed**（其中解析/分类规格 70 个测试函数、pytest 展开 104 项均通过）；桌面 Rust **59 passed / 1 ignored**（旧 Python sidecar 用例保持原状）；前端 **12 文件 / 86 passed**，typecheck 通过。真实 Windows OCR、Pdfium 及二者同进程扫描 PDF、ffmpeg 转码均验证；真实 whisper-cli+模型未验证，不计入通过数。全仓测试使用 `INFOWORLD_TEST_TEMP=<repo>/target/testkit-tmp`。M8 T1 复跑 workspace **1488 项 / 0 failed / 0 ignored**，真实 Windows OCR/Pdfium/ffmpeg 仍通过。

## 变更记录

- 2026-12-16（多语言支持 Phase 4 — 3D 模型与文件夹概览 Markdown 双语化）：`model3d/text.rs` 新增 `build_canonical_markdown_for_locale`（保留 `build_canonical_markdown` 默认中文），`model3d/mod.rs` 新增 `Model3dParser::with_locale`，`builtin.rs` / `handler.rs` / `lib.rs` 新增并导出 `build_default_registry_for_locale` 与 `build_worker_registry_for_locale`；`folder.rs` 新增并导出 `scan_folder_for_locale` / `scan_folder_incremental_for_locale` 与 `AnalyzeFolderHandler::with_locale`，按 `Locale` 渲染目录画像、规则摘要、概览/结构/文件清单标题与 `[文件]`/`[File]`（保留原有中文目录名启发式识别关键词不变，既有函数签名默认 `Locale::ZhCn`）；补充 3D 模型与文件夹英文概览单测。涉及 `crates/inflow-parsing/src/{model3d/{mod,text},builtin,handler,folder,lib}.rs`；验证：`cargo fmt --all --check` 通过、`cargo clippy -p inflow-parsing --all-targets --locked -- -D warnings` 0 警告、`cargo test -p inflow-parsing --locked` **14 suites / 340 passed / 0 failed**。

- 2026-12-16：在 `contracts.rs`/`registry.rs`/`handler.rs` 为静态栅格图片（`ParseInput::is_image()`，排除 SVG）对齐 `MAX_IMAGE_INPUT_BYTES`（20 MiB）解析输入上限并补充单测；涉及 `crates/inflow-parsing/src/{contracts,handler,registry}.rs`；验证：`cmd /c scripts\check.cmd` → `inflow-parsing` **13 suites / 339 passed / 0 failed**。

- 2026-12-15（macOS Phase 2：Apple Vision OCR、macOS 包目录护栏与 PDFium 进程级串行化）：新增 `src/macos_ocr.rs`（`AppleVisionOcrEngine`、`apple-vision` / `apple_vision`，在 macOS 通过 `objc2-vision` 调用 `VNRecognizeTextRequest` + `Accurate` + 语言纠错离线识别中英文及混排扫描件，非 macOS 返回稳定 `ocr_unavailable`）；扩展 `settings.rs::OCR_ENGINE_MODES` 与 `builtin.rs` 使 `auto` 在 macOS 优先选用 Apple Vision；在 `folder.rs` / `lib.rs` 加入 macOS 系统噪点目录过滤与 `is_opaque_package_bundle_dir_name`（跳过递归进入 `.app`/`.framework`/`.photoslibrary`/`.fcpbundle` 包内容）；并在 `pdf_render.rs` / `pdf.rs` 引入全进程 `PDFIUM_LOCK` 串行护栏（`PdfiumLibrary::with_pdfium`），修复多核并行解析下 C++ PDFium 全局 `FPDF_GetLastError()` 竞态并在 `tests/pdf.rs` 新增 8 线程并发加密/损坏 PDF 回归测试。涉及 `crates/inflow-parsing/{Cargo.toml,src/{macos_ocr,builtin,folder,lib,ocr,pdf,pdf_render,settings}.rs,tests/{builtin,ocr,pdf,settings}.rs}`；验证：macOS 实机真夹具（`zh_text.png`、`zh_multiline.png`、`en_text.png`、`blank.png`、`corrupt.png`、`zh-scanned-1p.pdf`）Apple Vision OCR 与双端 `tests/pdf.rs` 并发回归全部通过，Windows `cmd /c scripts\check.cmd`（**131 suites / 2195 passed / 5 ignored**）与 macOS `bash ./scripts/check.sh`（**131 suites / 2156 passed / 5 ignored**）全绿。

- 2026-12-15（macOS Phase 1：libpdfium.dylib 与可执行工具发现）：`src/pdf_render.rs` 将 `PDFIUM_DLL_FILE_NAME`、`PDFIUM_HINT`、`REASON_NOT_FOUND` 改为按目标平台分流（Windows `pdfium.dll` / macOS `libpdfium.dylib` / 其它 `libpdfium.so`），并在 `discover_resolution()` 补充 macOS `.app/Contents/Resources/libpdfium.dylib`、debug 期 `desktop/src-tauri/binaries/<name>` 与 Unix `.venv/lib/python*/site-packages/pypdfium2_raw/<name>` 探测；将 `src/ocr.rs` 与 `src/asr.rs` 重复的 `resolve_executable` 抽取至 `src/lib.rs` 共用实现并补充 macOS 回退目录（`current_exe().parent()`、`/opt/homebrew/bin`、`/usr/local/bin`）及单测（使用 `inflow_testkit::TempDataDir`），且 `TesseractOcrEngine::command_line()` 现将 `resolve_executable()` 返回的完整 `PathBuf` 传入 `Command::new`（不再丢弃兜底目录路径），同时在 `src/ocr.rs` 补充 `tesseract_spawns_resolved_executable_from_fallback_dir_outside_path` 回归测试；另为 `src/windows_ocr.rs::Command` 增补 `#[cfg_attr(not(windows), allow(dead_code))]`、为 `tests/{builtin,handler}.rs` 仅 Windows 用例使用的导入补充 `#[cfg(windows)]`。涉及 `crates/inflow-parsing/src/{lib,ocr,asr,pdf_render,windows_ocr}.rs`、`crates/inflow-parsing/tests/{builtin,handler}.rs`；验证：macOS 实机从 PyPI `pypdfium2 5.15.2` `macosx_13_0_arm64` 暂存 `libpdfium.dylib`（SHA-256 `5574cd4164a1317bc6b2f3168a4f433ca84561aa1b33f570422ce20f199d3765`），Windows `cmd /c scripts\check.cmd`（**2190 passed / 5 ignored**）与 macOS `./scripts/check.sh`（**2144 passed / 5 ignored**）均 `clippy -D warnings` 0 警告且全通过。

- 2026-12-12（项目更名「信息流 / inflow」）：crate 由 `iw-parsing` 改为 `inflow-parsing`（包名、lib 名 `inflow_parsing`、目录名与全部引用）；`crates/inflow-parsing/tests/fixtures/**` 下 11 个非 UTF-8 夹具按字节保留未改，其中二进制夹具 `zh-text-25p.pdf` 的 `/Title` 仍是旧名（仓库无夹具生成器），故 `tests/pdf.rs` 的标题断言按夹具实际内容断言。涉及 `crates/inflow-parsing/`；验证：`scripts\check.cmd`（`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`）→ 全部通过，127 suites / 2121 passed / 0 failed / 5 ignored

- 2026-12-08（手动重新分析支持）：`handler.rs` 新增 `REANALYZE_PARSE_KEY_PREFIX`（`"parse_document:reanalyze:"`）与 `enqueue_reanalyze_derived_in`，使手动重分析文件任务即使当前 revision 已有文档也重新解析，在提交写事务时原子推进 `items.current_revision + 1`（写 `reanalyze_parse` 修订、保留未提交前检索可见性且不触发人工分类锁）并无条件补排 `embed_document` + `process_pipeline`（绕过 `content_hash` 短路与自动监控门控）；`folder.rs` 新增 `REANALYZE_FOLDER_KEY_PREFIX`（`"analyze_folder:reanalyze:"`），确保文件夹磁盘内容未变时手动重分析仍刷新 `scanned_at` 并补排嵌入与流水线；`lib.rs` 公开导出两常量供 `inflow-core::reanalyze_item` 使用。涉及 `crates/inflow-parsing/src/{handler,folder,lib}.rs`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-parsing --all-targets -- -D warnings` 0 警告、`cargo test -p inflow-parsing --lib -- --skip pdf_render::tests` **85 passed / 0 failed**（跳过 `pdf_render::tests` 既有沙箱 DLL 限制）、`cargo test -p inflow-parsing --test handler` **15 passed / 0 failed**（端到端手动重分析由 `inflow-core` `tests/reanalyze.rs` 4 项验证）。

- 2026-12-08（外部监控增量重解析与 LLM 成本门控）：`handler.rs` 改为选取最新非 inline 资产（`.rev().find(...)`）以支持外部文件同步追加新 `Asset` + `Revision + 1`；重同步时保留既有用户分类/标签；新增 `enqueue_derived_for_job_in` 实现三级短路——规范文本 `content_hash` 与上一 revision 一致时跳过 `embed_document` 与 `process_pipeline`，自动监控低优任务（`priority <= WATCH_JOB_PRIORITY`）遵循 `watch_settings.auto_pipeline_mode`（`local_only` / `on_meaningful_change` 120s 冷却 / `always`）控制远端 LLM 流水线调用并刷新 `watch_targets.last_pipeline_at`；`folder.rs` 新增 `scan_folder_incremental` 与 `FolderScanOutcome::Unchanged`，将 `compute_fingerprint` 前置到 `sample_key_files` 之前，未变动文件夹零采样读取，变动文件夹对 `(size_bytes, mtime)` 未变的采样文件直接复用旧快照 `excerpt`。涉及 `crates/inflow-parsing/src/{handler,folder,lib}.rs`；验证：`rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-parsing --all-targets -- -D warnings` 0 警告；纯 Rust 套件 **237 passed / 0 failed**（`--lib -- --skip pdf_render::tests` 85 + `chunking` 16 + `classification` 14 + `handler` 15 + `model3d` 12 + `office` 29 + `registry` 17 + `settings` 10 + `text_formats` 39；注：`pdf_render::tests` 4 项为沙箱环境 `pdfium.dll` 既有加载限制）。

- 2026-12-08（3D 模型解析与视觉快照）：新增纯 Safe Rust `src/model3d/` 模块（`fbx-rs`、`tobj`、`gltf`、`stl_io`、`zip`/`quick-xml` + `glam`/`image` CPU 软件光栅化器 `SoftwareModelRenderer`）与第 11 个内置解析器 `builtin.model_3d/1`（priority 30，支持 `.fbx`/`.glb`/`.gltf`/`.obj`/`.stl`/`.3mf`，独立 200 MiB 输入预算，零 C/FFI 与零外部触盘）。`contracts.rs` 新增 `ParseInput::is_model_3d`、`ParsedSnapshot` 与 `ParsedDocument::snapshots`；`engines.rs` 新增 `ModelSnapshotRenderer` trait；`classification.rs` 新增 `CATEGORY_MODEL_3D = "3D 模型"` 与 3D 格式识别；`folder.rs` 新增 `"model3d"` 文件家族；`settings.rs` 向后兼容扩展至 12 字段（`model_renderer`/`model_snapshot_size`/`model_snapshot_views`），`ParsingStatusPayload` 增加 `model3d`；`ParseHandler` 在写事务外将快照原子落盘 `ObjectStore` 并在单个 `Db::write` 内提交 `item_snapshots`；新增 `tests/model3d.rs`（12 项覆盖六种格式、纯骨骼线框、四视图拼图、降级、畸形/超限拒绝与真库提交）。涉及 `crates/inflow-parsing/{Cargo.toml,src/{model3d/**,contracts,engines,registry,classification,folder,settings,builtin,handler,lib}.rs,tests/{model3d,settings,classification,handler,builtin}.rs}`；验证：改动文件 `rustfmt --edition 2021 --check` 通过、`cargo clippy -p inflow-parsing --all-targets -- -D warnings` 0 警告；纯 Rust 套件全绿：`--test model3d` 12、`--test settings` 10、`--test classification` 14、`--test handler` 15、`--test office` 29、`--test registry` 17、`--test text_formats` 39、`--test chunking` 16、`--test builtin`（跳过 pdf/winrt）5、`--lib` 88/92 通过（仅 4 项 `pdf_render::tests::*` 及外部 `pdfium.dll`/`ffmpeg.exe`/WinRT OCR 套件因沙箱环境原生 DLL `0xC0000142` 未在此环境跑通，与本次改动无关）。

- 2026-12-02：架构优化 Phase 2 收尾：新增 `ParsingStatusPayload`（typed ocr/asr + settings 以 `to_map()` 序列化保持 9 字段 snake_case），`build_parsing_status` 返回 typed 并保留 `build_parsing_status_value`；`inflow-core` 的 parsing/whisper 状态直接消费 typed，删除两处 `serde_json::from_value`。涉及 `crates/inflow-parsing/src/{builtin,lib}.rs`、`tests/builtin.rs`（仅签名适配）；验证：`cargo test -p inflow-parsing` **311 passed**、workspace **1669 passed / 0 failed**。
- 2026-12-02：架构优化 Phase 2：`settings.rs` 的 app_metadata 读取由 COUNT+SELECT 两条查询改为一次 `read_metadata`，保存走 `write_metadata`；缺失/损坏/未知版本回默认的语义不变。涉及 `crates/inflow-parsing/src/settings.rs`；验证：`cargo test -p inflow-parsing` **311 passed / 0 failed**、workspace **1668 passed / 0 failed**。
- 2026-11-30：parse 正常提交与已有文档幂等路径同事务 ensure embed + process_pipeline；新增两类派生入队失败的独立回滚测试。涉及 `crates/inflow-parsing/src/handler.rs`、`tests/handler.rs`；验证：handler **15 passed**，全 workspace **1605 passed / 0 failed**。
- 2026-11-29：M8 T1 更新 PDF DLL 发现说明（`spikes/` 已删除、开发期依赖 `IW_PDFIUM_DLL`/`.venv`）与 M7 桌面接线状态，删除 Python 实现的当前依赖表述。涉及 `docs/modules/rust-parsing.md`；验证：全仓门禁见 round17。
- 2026-11-29：M4 core 集成在 parse 成功/幂等路径同事务确保 embed 入队，派生优先级 -1 低于 source parse；入队失败回滚、取消/失败不 enqueue。涉及 `crates/inflow-parsing/src/handler.rs`、`tests/handler.rs`；验证：handler **13 passed**、全仓 **950 passed**。
- 2026-11-29：M3 T7/T8 交付真实 parse handler、对象/reference 读取、revision/取消安全与统一 worker 装配，并完成 70 个 Python 测试函数/P0/夹具覆盖审计；涉及 `crates/inflow-parsing/src/{handler,builtin}.rs`、`tests/handler.rs`；验证：parsing **308 passed**、workspace **711 passed**、Python **1162 passed**、桌面 Rust **59 passed / 1 ignored**、前端 **86 passed**；真实 whisper 未验证。
- 2026-11-29：M3 T6 由官方 Flash 交付九字段设置、持久化/回退、OCR/ASR 工厂、安全 status 与默认 10 插件装配；主代理集中设置长度上限并核对真实 OCR/Pdfium。涉及 `crates/inflow-parsing/src/{settings,builtin}.rs`、`tests/{settings,builtin}.rs`；验证：两测试目标顺序/并行各 **20 passed**，package **294 passed**，全仓 **686 passed**，真实 whisper/Tesseract 未验证。
- 2026-11-29：M3 T5 由官方 Flash 交付媒体 ASR、whisper-cli、WAV 实际格式检查与 ffmpeg 前置转码；主代理集中数值上限，并修复 timeout 测试依赖 shim marker 的并行竞态。涉及 `crates/inflow-parsing/src/{asr,media}.rs`、`tests/media.rs`、`tests/fixtures/media/`；验证：media 并行 5 次 + 顺序 1 次均 **30 passed**，package **274 passed**，全仓 **666 passed**，真实 ffmpeg 通过，真实 whisper 未验证。
- 2026-11-29：M3 T4 交付 Pdfium 文本层/动态库单例/内存渲染、500 页与 20 页 OCR 上限及 11 个真实 PDF；主代理拒绝删除原生共存用例，返工以 Windows OCR Release 回执修复进程退出竞态，并保留真实 Pdfium→WinRT 回归。涉及 `crates/inflow-parsing/src/{pdf,pdf_render,windows_ocr}.rs`、`tests/{pdf,ocr}.rs`、`tests/fixtures/pdf/`；验证：PDF 顺序/并行各 5 次均 **23 passed**，package **228 passed**，全仓 **620 passed**，rustfmt/clippy 通过。
- 2026-11-28：M3 T3 交付 Windows/Tesseract/Null OCR 与图片解析；主代理门控抓到真实 WinRT 顺序复跑 `0xc0000005`，返工为长驻 MTA runtime 线程并新增 STA/跨线程/重复生命周期回归，同时接入 domain 统一脱敏。涉及 `crates/inflow-parsing/src/{ocr,windows_ocr,image}.rs`、`tests/ocr.rs`、`tests/fixtures/images/`；验证：真实 OCR 顺序 5 次 + 并行 3 次均通过，`scripts\check.cmd -Package inflow-parsing` → **192 passed**，全仓 **584 passed**，rustfmt/clippy 通过。
- 2026-11-28：M3 T2 交付 Office/ZIP 双重预算、DOCX/XLSX/PPTX 与 22 个样张；主代理返工 PPTX 标题占位符并新增 reordered/no-title 回归。涉及 `crates/inflow-parsing/src/{archive,docx,xlsx,pptx}.rs`、`tests/office.rs`、`tests/fixtures/office/`；验证：`scripts\check.cmd -Package inflow-parsing` → **163 passed**，全仓 **555 passed**，rustfmt/clippy 通过。
- 2026-11-28：M3 T1 交付注册表、text/Markdown/JSON/HTML、chunker v1 与 classification；主代理返工 JSON 深度/大整数保真并补齐 22 个真实样张。涉及 `crates/inflow-parsing/src/{lib,registry,text,markdown,json,html,chunking,classification}.rs` 与对应测试；验证：`scripts\check.cmd -Package inflow-parsing` → **118 passed**，全仓 `scripts\check.cmd` → **510 passed**，rustfmt/clippy 通过。
- 2026-11-28：M3 T0 建立 `inflow-parsing` 契约骨架、外部引擎接口和 200 MiB 媒体上限；涉及 `crates/inflow-parsing/`、`crates/inflow-domain/src/limits.rs`、workspace 依赖；验证：`cmd /c scripts\check.cmd -Package inflow-parsing` → **6 passed**，`-Package inflow-domain` → **138 passed**，rustfmt/clippy 均通过。

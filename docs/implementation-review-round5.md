# 第五轮审查：任务中心、文件入口、分块与 OCR/ASR

> 范围：迭代 2 剩余部分（任务中心、文件选择器/悬浮球拖放、结构化分块、自动分类、索引代际、OCR/ASR 适配）。
> 结论：代码、迁移、测试与桌面构建已完成；真实 OS 拖放、原生文件对话框、Windows OCR 语言包与 ASR 实机效果仍需人工验收。

## 1. 本轮交付

### 任务中心

- 核心新增 `job_counts`、`cancel_job`，`list_jobs` 批量补齐 `item_title` / `item_type`。
- Worker 在读取资产、解析完成、文档提交后更新 `progress`（20/70/90，成功 100），失败保留最后阶段。
- 桌面标题栏增加“任务”入口与进行中/失败徽标；面板显示排队、解析中、待重试、失败、完成计数。
- 任务行显示进度条、尝试次数、更新时间、稳定错误码与原因；支持取消、重试、查看条目。
- 面板打开时 1.5 秒轮询，关闭时 4 秒刷新徽标；观察到 `succeeded` 转换时自动刷新列表与详情。

### 文件入口

- 主窗口新增 Windows 原生多选文件对话框（`GetOpenFileNameW`），仅返回用户选择的绝对路径。
- 悬浮球新增文件拖放监听，拖到球体即收入；显示“松开收入”和收入数量，失败显示核心错误。
- 拖放与选择器共用 `captureDroppedPaths`：去重、单次最多 20 个、逐个调用 `capture_file`、部分失败不影响成功项。
- 悬浮球能力配置新增事件监听权限；未引入文件系统、Shell、对话框插件。

### 结构化分块与自动分类

- 新增纯函数分块器 `parsing/chunking.py`：识别 Markdown/编号标题，按段落合并，超长段落按标点切分，记录字符偏移、标题与内容哈希。
- 新增 `chunks` / `chunks_fts` / `index_generations` 表，SQLite schema v2；旧 v1 数据库在打开时自动迁移并回填分块。
- 分块与 FTS 行绑定活动索引代际；`CHUNKER_VERSION` 变化时自动构建新代际，旧代际保留一代用于回滚，搜索只读取活动代际。
- 搜索改为命中分块：同一文档多个命中块只保留最佳一条，短 CJK 词继续使用绑定 LIKE 回退；旧修订的块由 `documents.revision = items.current_revision` 过滤。
- 自动分类基于类型、扩展名/MIME 与关键词表生成类别和最多 8 个标签；文件解析完成后用正文刷新分类，原文不变。
- 桌面详情展示类别与标签；`library` DTO 映射 `category` / `tags`。

### OCR / ASR 适配

- **Windows 内置 OCR**（`windows_ocr.py`）：通过 `winsdk` 调用 `Windows.Media.Ocr`，无需安装 Tesseract；自动使用当前用户语言包，并清理 Windows OCR 在 CJK 字符间插入的空格。
- `parsing/ocr.py`：保留可选 Tesseract CLI 适配器，支持 `INFOWORLD_TESSERACT` / PATH、超时、临时文件清理与稳定错误码；自动模式优先 Windows OCR，其次 Tesseract。
- `parsing/image_parser.py`：`image/*` 图片 OCR；引擎缺失时报 `image_ocr_unavailable` 并给出语言包/安装提示。
- `parsing/pdf_render.py`：`pypdfium2` 页面渲染；`pdf_parser.py` 在无文本层时渲染最多 20 页并 OCR，仍失败时返回带原因的 `pdf_no_text`。
- `parsing/asr.py` + `media_parser.py`：优先 `faster-whisper`，其次 whisper / whisper-cli；支持 `INFOWORLD_WHISPER_MODEL`、语言与超时；引擎缺失时报 `transcription_unavailable`。
- **解析设置**（`parsing/settings.py` + `parsing/engines.py`）：OCR/ASR 引擎、Tesseract/whisper 路径、模型、语言和 Windows OCR 语言标签持久化在 `app_metadata`；桌面“设置”实时显示引擎可用性。Worker 每次处理使用保存后的注册表，无需重启核心。
- 依赖：`winsdk`（Windows 标记依赖）、`pypdfium2`、`Pillow`；`run.bat` 的依赖检查同步更新。

## 2. 数据库迁移

- `SCHEMA_VERSION = 2`。
- `items` 增加 `category`、`tags_json`；新增 `index_generations`、`chunks` 及索引。
- v1 数据库迁移在单事务内执行：建表、创建与现有 tokenizer 一致的 `chunks_fts`、写入 `schema_migrations(2)`、更新 `user_version`。
- 首次打开 v2 数据库由 `IndexManager.ensure_current()` 建立代际并回填全部分块；旧库不会因升级丢失文档。

## 3. 验证结果

| 检查 | 结果 |
| --- | --- |
| `pytest -q` | **362 passed** |
| `npm test`（desktop） | 10 文件 / **46 passed** |
| `npm run build` | `tsc --noEmit` + Vite 通过 |
| `cargo check --all-targets` | 通过 |
| `cargo test` | **14 passed**，1 ignored（原生 sidecar 往返） |
| `cargo build` | 通过 |
| 真实 Rust ↔ Python 往返 | 文本、搜索、详情、HTML 文件收入/解析、优雅停止通过 |
| 迁移测试 | v1 库升级到 v2 后分块回填、搜索命中 |
| OCR/ASR 测试 | 伪造引擎覆盖图片、扫描 PDF、依赖缺失、临时文件清理、whisper-cli 输出解析；真实 Windows OCR 图片识别；设置持久化/切换/Worker 生效 |

新增测试：`tests/test_parsing_chunking.py`、`tests/test_classification.py`、`tests/test_index_generations.py`、`tests/test_parsing_ocr.py`、CLI 的索引/取消命令测试；桌面新增任务中心、任务轮询、文件选择器、悬浮球拖放、分类展示测试。

## 4. 已知限制与人工验收

- 未在真实桌面会话中验证：Explorer 拖入主窗口/悬浮球、原生文件对话框、Windows OCR 语言包、faster-whisper/whisper-cli 实际转写。
- Windows OCR 依赖系统已安装的 OCR 语言包；默认中文系统通常已具备。ASR 模型体积较大，不随安装包内置，需要通过设置指向已安装引擎/模型；未配置时返回依赖错误，这是有意的失败语义，不是静默空文本。
- OCR 扫描 PDF 最多处理 20 页（文本层 PDF 仍支持 500 页）；超大资料库的代际重建目前同步执行，后续需要后台任务与进度。
- 分块器只识别 Markdown/编号标题；Office/PDF 的视觉结构仍以抽取文本的段落为准。
- 任务取消在解析阶段边界生效，无法中断已经进入的单个解析库调用。
- 生产 sidecar 打包、MSI/NSIS、右键菜单仍未开始。

## 5. 涉及文件

- 后端：`src/infoworld/classification.py`、`parsing/chunking.py`、`parsing/ocr.py`、`parsing/windows_ocr.py`、`parsing/settings.py`、`parsing/engines.py`、`parsing/asr.py`、`parsing/image_parser.py`、`parsing/media_parser.py`、`parsing/pdf_render.py`、`storage/index.py`、`storage/database.py`、`storage/repositories.py`、`jobs/worker.py`、`services/info_service.py`、`api/application.py`、`ipc/protocol.py`、`ipc/application.py`、`runtime/core.py`、`cli.py`。
- 桌面：`src/hooks/useJobs.ts`、`src/hooks/useParsingSettings.ts`、`src/components/TaskCenter.tsx`、`src/components/SettingsDialog.tsx`、`src/hooks/useFileDrop.ts`、`src/floating/FloatingBall.tsx`、`src-tauri/src/bridge.rs`、`src-tauri/src/core/dto.rs`、`capabilities/*.json`。
- 文档：`README.md`、`desktop/README.md`、`docs/ipc-contract.md`、`docs/implementation-plan.md`、本文件。

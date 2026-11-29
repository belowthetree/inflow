# 模块：解析与分类（parsing）

> **历史归档（M8，2026-11-29）：本文件描述的 Python 实现已从仓库删除，仅保留为历史记录，不代表当前状态，也不构成运行依赖。当前实现见 docs/README.md 的 Rust 模块索引：[`rust-parsing.md`](rust-parsing.md)。**

> 代码位置：`src/infoworld/parsing/`、`src/infoworld/classification.py`
> 相关设计：[总体设计](../information-butler-design.md) §7 可扩展解析与信息收入、§8.1 分类体系、§8.2 分块与索引；[RAG/Agent/MCP 设计](../rag-agent-mcp-design.md) §2 数据模型；[后台整理 Agent 设计](../background-organization-agent-design.md)（目标，未实施）；审查记录：[round4](../implementation-review-round4.md) §2、[round5](../implementation-review-round5.md) §4

## 职责与边界

- 把已入库的只读字节解码为**规范文本**与诊断元数据（`ParserInput` → `ParserResult`），供任务层写 `documents` 与 FTS。
- 以声明式能力（MIME / 扩展名 / 优先级）选择解析器，调用插件前强制输入上限、返回后校验结果与输出上限。
- 提供纯函数的**结构化分块**（`chunk_text`）与**确定性分类**（`classify_item`：类别 + 独立格式 + 最多 8 个关键词标签）。
- 适配可选 OCR（Windows OCR / Tesseract）与 ASR（faster-whisper / whisper / whisper-cli），把缺失依赖转成稳定、不可重试的错误。
- 不负责：抓取与对象存储、任务调度与重试、写数据库、FTS/向量代际、摘要与关联、模型语义分类。解析器不执行输入内容、不联网、不跟随链接。

## 关键文件

| 文件 | 作用 |
| --- | --- |
| `src/infoworld/parsing/__init__.py` | 公开导出契约、注册表、内置解析器、OCR/ASR 引擎与设置函数 |
| `src/infoworld/parsing/contracts.py` | `ParserInput` / `ParserResult` / `ParserCapabilities` / `ParserPlugin` 契约与字段校验 |
| `src/infoworld/parsing/registry.py` | 注册、能力选择、输入/输出上限与结果校验（默认 5 MiB / 1,000,000 字符） |
| `src/infoworld/parsing/errors.py` | 稳定错误码层级（`ParsingError` 及子类，含 `retryable` 标记） |
| `src/infoworld/parsing/limits.py` | `clamp_text`：把规范文本截到全局上限并追加警告 |
| `src/infoworld/parsing/chunking.py` | `chunk_text` / `TextChunk`：结构感知、带字符偏移与标题的分块，`CHUNKER_VERSION` |
| `src/infoworld/parsing/builtin.py` | `build_default_registry`：按固定顺序注册 10 个内置解析器 |
| `src/infoworld/parsing/settings.py` | `ParsingSettings` 持久化（`app_metadata.parsing_settings` v1）与校验 |
| `src/infoworld/parsing/engines.py` | 由设置构造 OCR/ASR 引擎；`build_parsing_status` 供设置页显示可用性 |
| `src/infoworld/parsing/text.py` | `TextParser` + `decode_utf8_text`（仅 UTF-8 / UTF-8-BOM） |
| `src/infoworld/parsing/markdown.py` | `MarkdownParser`：保留原文，抽取标题大纲与围栏警告 |
| `src/infoworld/parsing/json_parser.py` | `JsonParser`：校验后确定性美化输出 |
| `src/infoworld/parsing/html_parser.py` | `HtmlParser`：标准库正文抽取、编码探测、`<title>` |
| `src/infoworld/parsing/docx_parser.py` | `DocxParser`：段落 + 表格，图片计数警告 |
| `src/infoworld/parsing/xlsx_parser.py` | `XlsxParser`：只读缓存值，表/行/列/单元格上限 |
| `src/infoworld/parsing/pptx_parser.py` | `PptxParser`：文本框 / 表格 / 备注，页数与表格行上限 |
| `src/infoworld/parsing/pdf_parser.py` | `PdfParser`：文本层优先，扫描页 OCR 回退 |
| `src/infoworld/parsing/pdf_render.py` | `PdfRenderer` / `PdfiumRenderer`：150 dpi 灰度 JPEG 渲染 |
| `src/infoworld/parsing/image_parser.py` | `ImageOcrParser`：`image/*` 走 OCR |
| `src/infoworld/parsing/ocr.py` | `OcrEngine` / `TesseractOcrEngine` / `NullOcrEngine` 与 OCR 错误类型 |
| `src/infoworld/parsing/windows_ocr.py` | `WindowsOcrEngine`（WinRT）与 `auto_ocr_engine` 选择顺序 |
| `src/infoworld/parsing/asr.py` | `Transcriber` 适配：faster-whisper / whisper / whisper-cli |
| `src/infoworld/parsing/media_parser.py` | `MediaTranscriberParser`：音频视频走 ASR |
| `src/infoworld/parsing/archive.py` | `ensure_zip_budget`：OOXML 成员数与解压总量预算 |
| `src/infoworld/classification.py` | `classify_item`：确定性类别 + 格式 + 关键词标签（位于 `src/infoworld/` 根，不属于 `parsing/` 包） |

## 当前实现

### 解析器契约与注册表

- `ParserInput`：冻结 dataclass；`item_id` / `asset_id` 走 `coerce_uuid`，`mime_type` 归一化，`metadata` 必须是可 JSON 序列化的映射（包装成 `MappingProxyType`）；提供 `size_bytes` 与小写含点的 `extension`。
- `ParserResult`：`text`、`parser_id`、`parser_version`、可选 `title` / `language` / `source_locator`、`metadata`、`warnings`（去空、转元组）。
- `ParserCapabilities.matches`：扩展名 → 精确 MIME → MIME 前缀 → MIME 后缀，任一命中即匹配；`priority` 越大越优先。
- `ParserRegistry`：`register` 重复 id 报 `parser_registration_error`（`replace=True` 保留原注册顺序）；`select` 取最高 priority、同优先级按注册顺序；`parse` 先查输入字节上限（`input_too_large`，早于格式选择），插件抛 `ParsingError` 原样透出、其他异常包成可重试的 `ParserExecutionError`，随后校验 `parser_id`/`parser_version` 必须等于选中插件（否则 `parser_contract_error`），最后拒绝超长文本（`text_too_large`）。
- `build_default_registry` 的注册顺序为 text → markdown → json → html → pdf → docx → xlsx → pptx → image_ocr → media_asr；优先级 text 10、media_asr 15、markdown/image_ocr 20、html 25、json/pdf/office 30。

### 格式支持

- 文本 `builtin.text` v1：仅 UTF-8 与 UTF-8-BOM；UTF-16/32 BOM、NUL 字节、非法序列分别报 `unsupported_encoding` / `binary_content` / `text_encoding_error`；扩展名覆盖 `.txt/.log/.csv/.tsv/.rst/.ini/.cfg/.conf/.yaml/.yml/.toml` 等。
- Markdown `builtin.markdown` v1：规范文本仍是原文；抽取最多 200 个 ATX 标题（`headings` / `heading_count`），首个标题作 `title`（≤500 字符）；未闭合围栏记警告；不渲染 HTML。
- JSON `builtin.json` v1：严格 `json.loads`（拒绝 `NaN` / `Infinity`），按键排序、缩进 2 重新序列化；错误带 `line` / `column` / `reason`，嵌套过深报 `json_too_deep`。
- HTML `builtin.html` v1：标准库 `HTMLParser`，跳过 `script/style/noscript/template/svg`，统计链接数，块级标签换算行；编码顺序 BOM → `<meta charset>` → UTF-8 → GB18030，全部失败时替换字符并警告；无正文报 `html_no_text`。
- PDF `builtin.pdf` v2：优先文本层；`strict=False`；加密且空密码解不开报 `pdf_encrypted`；最多 500 页（超出记警告）；单页抽取异常只跳过该页；整篇无文本层时渲染并 OCR 最多 20 页，失败统一 `pdf_no_text` 并带 `reason`（`no_ocr_engine` / `no_pdf_renderer` / `no_rendered_pages` / `ocr_no_text`）。
- Office：DOCX 按 body 顺序取段落与表格，图片只计数警告，标题取 `core_properties`；XLSX 只读 `data_only=True`（不计算公式），≤50 表 × 5000 行 × 100 列、单元格 ≤2000 字符；PPTX 取文本框/表格/备注，≤300 页、表格 ≤500 行，图片与图表只计数。三者打开前都过 `ensure_zip_budget`。
- 图片 `builtin.image_ocr` v1 与音视频 `builtin.media_asr` v1：把字节交给 OCR/ASR 引擎，产出纯文本并把引擎名写进 `metadata` 与 `warnings`；不产出坐标或时间戳。

### 资源上限

- 单次解析：输入 ≤5 MiB、规范文本 ≤1,000,000 字符；文档解析器先经 `limits.clamp_text` 按 1,000,000 字符上限截断并追加 `canonical text truncated to …` 警告（非静默），注册表随后仍按配置的 `max_text_chars` 拒绝超限结果（`text_too_large`）。
- OOXML：成员数 ≤4096、解压总量 ≤128 MiB（`archive.py`）。
- 分页/表格：PDF 500 页（OCR 20 页）、PPTX 300 页、XLSX 50 表 × 5000 行 × 100 列。
- OCR / ASR 子进程超时 120 s / 1800 s，stderr 截断 300 字符；临时文件一律在 `finally` 删除。
- 分块 ≤10,000 块。

### 分块与分类

- `chunk_text(text, *, max_chars=1200)`：`CHUNKER_VERSION="1"`、`MIN_MAX_CHARS=100`；按空行切段，Markdown ATX 标题与“第X章/一、/2.1”式编号标题另起一块，标题文本记在 `heading` 而不写进正文；超长段落在后半段找标点切分；相邻短段合并到上限内。
- `TextChunk(ordinal, text, char_start, char_end, heading)` 带原文偏移与 `content_hash`（sha256）；`MAX_CHUNKS=10,000`，超限时把剩余文本并入最后一块。
- `classify_item(title, item_type, mime_type, original_name, text, source_kind)` 返回 `Classification(category, tags, format)`：
  - 类别由 `ItemType` / `source_kind` 决定（笔记/文档/网页/图片/音视频/文件/其他）。
  - `format` 是条目的固有格式，取值为 `pdf|word|excel|ppt|html|markdown|json|text|image|audio|video` 或 `None`：`source_kind=text` → `text`，`source_kind=url` → `None`（不抓取）；文件先按 `original_name` 扩展名，其次 MIME（精确表优先于 `text/*` 等前缀表），最后按 `ItemType` 的 image/audio/video 回退，未知格式为 `None`。格式按家族归一（`.doc` 与 `.docx` 都是 `word`），不是精确后缀。
  - 标签只来自关键词：在标题 + 文件名 + 正文前 20,000 字符里匹配 13 组关键词，最多 8 个、每个 ≤32 字符、`casefold` 去重；格式不再作为标签。
- Worker 在文档提交后用 `canonical_text` 重新分类，并同时写回类别、标签与格式（`src/infoworld/jobs/worker.py`）。

### OCR / ASR 适配

- `OcrEngine`：`name` / `available()` / `recognize(bytes)`。`WindowsOcrEngine` 走 `winsdk` 的 `Windows.Media.Ocr`（可选语言标签，缺省用户语言包），用短生命周期 `asyncio` 驱动并清理 CJK 间空格；`TesseractOcrEngine` 取 `INFOWORLD_TESSERACT` 或 PATH，命令形如 `[exe, image, stdout, -l <lang>, --psm 6]`；`auto_ocr_engine()` 在 win32 上先 Windows OCR 再 Tesseract，非 Windows 直接用 Tesseract。
- `PdfiumRenderer`：`pypdfium2` + `PIL`，150 dpi、灰度、JPEG q80。
- `Transcriber`：`FasterWhisperTranscriber`（`base` / cpu / int8 / `vad_filter=True`）、`WhisperCliTranscriber`（OpenAI `whisper --output_format txt`，whisper.cpp `-otxt -of`）；`default_transcriber()` 读 `INFOWORLD_WHISPER_MODEL` / `INFOWORLD_ASR_LANGUAGE`。
- `engines.build_ocr_engine` / `build_transcriber` 把 `ParsingSettings` 映射成引擎（`auto` 按平台与可用性挑）；`build_parsing_status` 返回设置、引擎名、`available` 与人可读 `detail`。

### 设置

- `ParsingSettings` 共 9 个字段（OCR 引擎/路径/语言/Windows 语言标签、ASR 引擎/命令/模型/语言/faster-whisper 模型），默认 `ocr_engine="auto"`、`ocr_languages="chi_sim+eng"`、`asr_engine="auto"`、`asr_language="zh"`、`faster_whisper_model="base"`；存 `app_metadata.parsing_settings`，`version=1`。
- 校验：引擎名必须在白名单（OCR `auto|windows|tesseract|off`；ASR `auto|faster_whisper|whisper|whisper_cpp|off`），路径 ≤1024、模型 ≤260、语言 ≤100，禁止 NUL；未知字段与非文本值报 `ValidationError`。
- 加载时 JSON 损坏、版本不符或校验失败一律回退默认值；`merge_settings` 用当前值合并补丁；`InfoService` 在打开时与每次保存解析设置后按保存值重建注册表并交给 Worker（直接构造 Worker 时使用默认引擎）。

## 不变量与安全约束

- 解析器是纯函数：只读 bytes，不执行内容、不联网、不跟随链接、不写数据库；HTML 不加载远程资源；Office 不执行宏，XLSX 公式不计算（`data_only=True`）。
- 失败不伪造成功：无法解码、无正文、加密、坏包分别抛稳定错误码，绝不返回空文档冒充成功；未知格式报 `unsupported_format` 并附带 MIME、扩展名与已注册 id，原文与失败记录由任务层保留。
- 超限先拒绝后截断：输入超限在选插件前拒绝；容器解压超预算在打开前拒绝；页/表/行超限时截断但必写警告，规范文本截断同样带警告。
- 溯源一致：入库的 `parser_id` / `parser_version` 必须等于实际选中的插件，否则 `parser_contract_error`。
- 依赖缺失不可重试：`ParserDependencyError`（`parser_dependency_missing`）避免任务无限重试；只有 `ParserExecutionError` 标记 `retryable = True`。
- 临时文件与隐私：OCR/ASR 只写系统临时目录并在 `finally` 删除；解析器自己不把绝对路径写进 `metadata`，`source_locator` 只由调用方传入。
- 分块不丢文本：偏移指向原文字符串（CRLF 场景成立），块数超限时并入尾块。

## 已知限制

- OCR 只处理图片与扫描 PDF；扫描 PDF 最多 20 页，文本层 PDF 最多 500 页（[round5](../implementation-review-round5.md) §4）。
- 分块器只识别 Markdown/编号标题，Office/PDF 的视觉结构仍以抽取文本的段落为准（round5 §4）。
- 任务取消在解析阶段边界生效，无法中断已经进入的解析库调用（round5 §4）。
- Windows OCR 依赖系统已安装的语言包；ASR 模型不随安装包内置，未配置时按依赖错误失败（round5 §4）；真实 faster-whisper / whisper-cli 转写未在自动化测试中执行。
- PDF/DOCX/PPTX 内嵌图片与图表不 OCR、不转数据，只计数并警告（[round4](../implementation-review-round4.md) §2）。
- 与设计差异：§7.2 的压缩包解析器未实现，`archive.py` 只做解压预算检查，不解压、不列清单。
- 与设计差异：§7.2 的“带时间戳转写”“带坐标文字块”未实现，ASR 与 OCR 只产出纯文本。
- 与设计差异：§7.3 的插件契约提到临时工作目录、子条目/附件描述与预览生成参数；实际 `ParserInput`/`ParserResult` 只有字节、来源、文本、元数据与警告，临时文件由 OCR/ASR 适配器自行管理。
- 与设计差异：§8.1 的可选模型分类、置信度与可撤销来源未实现，`Classification` 只有 `category` / `tags` / `format`。
- 格式是家族级（`word` 覆盖 doc/docx/odt/rtf，`excel` 覆盖 xls/xlsx/ods/csv），不保存精确后缀或 MIME；v5 旧库升级到 v6 只加列不回填，旧条目 `format` 为 `NULL`、历史 tags 中的格式词也不会被清理（开发期不做兼容）。
- 与设计差异：§8.2 建议每块约 400–800 Token 且相邻重叠，`chunk_text` 按字符计量（默认 1200、最小 100）且块间无重叠。
- 未验证：`TextChunk.content_hash` 在索引层是否被用于跳过未变化分块——索引实现位于 `src/infoworld/storage/index.py`，不在本模块范围。

## 测试

| 测试文件 | 覆盖点 |
| --- | --- |
| `tests/test_parsing_parsers.py` | 契约与注册表：`ParserInput` 规范化与非法值拒绝、UTF-8/BOM、NUL 与 UTF-16 拒绝、Markdown 标题与未闭合围栏、JSON 确定性输出与错误行列、优先级选择、未知格式诊断、输入/输出上限、契约违规与异常包装、重复注册 |
| `tests/test_parsing_documents.py` | HTML 标题与脚本忽略、声明编码、无正文报错；PDF 文本层与页数、无文本层不静默为空；DOCX 段落/表格/标题与坏包；XLSX 表与值、空工作簿；PPTX 幻灯片/表格/备注；按扩展名回退选择；zip 解压预算；HTML 文件收入后可搜索；坏 PDF 保留原文并记录失败 |
| `tests/test_parsing_ocr.py` | 图片 OCR 注入引擎与缺失引擎提示、扫描 PDF OCR 回退及缺引擎/缺渲染器原因、Tesseract 外部命令与 PATH 缺失、媒体转写后临时文件已删除、whisper-cli 读取输出文件、默认注册表选中媒体与图片解析器 |
| `tests/test_parsing_settings.py` | 设置默认值与持久化往返、未知引擎拒绝、设置 API 往返、引擎工厂按模式构造、设置变更在下一轮 Worker 生效（Windows OCR 用例在语言包缺失时 skip）、Windows OCR 中文空格清理、默认注册表使用 Windows OCR |
| `tests/test_parsing_chunking.py` | 空文本无块、单块偏移与哈希、Markdown/编号标题另起块、超长段落按标点切分且不丢内容、段落合并不超上限、CRLF 偏移、非法参数拒绝 |
| `tests/test_classification.py` | 笔记类别与关键词标签；文本收入格式为 `text`、URL 为 `None`；文件按扩展名优先、MIME 回退、`ItemType` 回退；未知格式为 `None`；格式不再出现在标签中；标签上限与去重；同输入结果稳定 |

## 变更记录

- 2026-11-28：格式从标签中拆为独立字段 `Item.format`（schema v6），`classify_item` 只保留类别与关键词标签，新增扩展名/MIME/类型三级格式判定；涉及 `src/infoworld/classification.py`、`src/infoworld/domain/{enums,models,validation}.py`、`tests/test_classification.py`；验证：`pytest -q tests/test_classification.py` → 通过（见本轮总体验证记录）。
- 2026-11-28：新增[后台知识整理 Agent 目标设计](../background-organization-agent-design.md)，明确规则分类基线、已有词表/关联证据、人工字段锁与派生分类双基线 CAS；**仅设计，本次未修改分类代码**；涉及 `docs/background-organization-agent-design.md`、`docs/README.md`、本文件；验证：`git diff --check` 与自定义 Markdown 链接/JSON/围栏检查 → 通过（仅文档，未跑代码测试）。
- 2026-11-27 初始文档：按当前源码与既有设计/审查记录整理，未改代码。


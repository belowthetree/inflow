# 第十二轮审查记录：Rust 重写 M3（解析）与后续里程碑

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §5、§6、§8 M3–M8、§9、§10、附录 A-S1～S4
> 当前状态文档：[`modules/rust-parsing.md`](modules/rust-parsing.md)、[`modules/rust-core.md`](modules/rust-core.md)、[`modules/rust-jobs.md`](modules/rust-jobs.md)
> 日期：2026-11-28　｜　状态：**M3 已交付（T0–T8 全通过，2026-11-29）；下一步 M4**

## 1. 目标、顺序与总体验收

本轮从已经验收的 M2 基线继续。先交付 M3 `iw-parsing`，再按依赖顺序推进 M4 RAG、M5 Agent、M6 记忆、M7 对外接口、M8 清理与发布。不得用 Mock 成功、跳过测试或重新接回 Python sidecar 冒充迁移完成。

- M3：注册表与契约、文本/Markdown/JSON/HTML、Office、PDF/OCR、图片 OCR、媒体 ASR 与必要转码、分块/分类、解析设置、真实 parse handler，以及文件收入与 parse job 同事务。
- M4～M8：每个里程碑开工前在本文件或新的 round 文档补齐同等详细的任务卡；M3 未通过全量门控不得提前并行污染公共契约。
- 每批实现优先使用 `dsh-opencode-go/deepseek-v4.1-flash`；**2026-11-29 用户通知该子代理额度耗尽后，后续批次改用官方 `deepseek-account/deepseek-flash`（DeepSeek-V4.1-Flash）**。每批结束主代理必须看真实 diff、对照任务卡审查并亲跑验收，返工优先交给原子代理。
- 最终每里程碑至少运行 `cmd /c scripts\check.cmd`；桌面受影响时运行 desktop Rust/Vitest/typecheck；Python 保留到 M8 前运行 `.\.venv\Scripts\python.exe -m pytest -q` 作为回归规格。

M2 开工基线已由主代理在 2026-11-28 复跑：rustfmt/clippy 通过，workspace **356 passed / 0 failed / 0 ignored**。

## 2. M3 冻结公共契约（T0，主代理）

### 2.1 crate 与依赖方向

新增 `crates/iw-parsing`。为消除方案 §5 旧依赖图与 M2 handler 接线说明的矛盾，本里程碑采用已经澄清的后者：

```text
iw-domain ← iw-storage ← iw-jobs ← iw-parsing ← iw-core
```

`JobHandler` 仍只在 `iw-jobs` 定义；`iw-parsing` 实现真实 parse handler；`iw-core` 负责装配。`iw-jobs` 不反向依赖 parsing/rag/memory。方案 §5 的旧文字在 M3 收尾时同步修正。

### 2.2 解析输入、输出与插件

公共类型命名采用 Rust 方案中的 `ParseInput` / `ParsedDocument` / `ParserCapabilities` / `Parser` / `ParserRegistry`，不再另造一套 DTO。

- `ParseInput`：规范化 UUID `item_id`、可选 UUID `asset_id`、只读字节、规范化 MIME、非空显示文件名、可选 source locator 与 JSON metadata。扩展名是小写且含前导点；字节长度可查询。文件名用于诊断时只保留末段，禁止输出绝对路径。
- `ParsedDocument`：`text`、`parser_id`、`parser_version`、可选 `title` / `language` / `source_locator`、JSON metadata、去空 warnings；空文本在插件契约层合法，具体格式是否拒绝空文本由该格式稳定错误码决定。
- `ParserCapabilities`：扩展名、精确 MIME、前缀、后缀与 priority；扩展名命中或任意 MIME 规则命中即匹配。
- `Parser: Send + Sync`：稳定 id/version/capabilities + `parse(&ParseInput)`。实现必须是纯解析，不写数据库、不联网、不执行文档内容。
- `ParserRegistry`：有序注册，重复 id 需要显式 replace；最高 priority 优先，同优先级先注册者优先。输入上限先于格式选择；结果 id/version 必须等于选中插件；输出按 Unicode 字符数检查。
- 解析统一返回 `iw_domain::Result<T>`。可预期的输入/格式/依赖失败是非重试；registry 捕获插件 panic 并映射为 `parse_failed`（可重试），不得泄漏 panic payload。handler 只对 `parse_failed`、明确临时 I/O/存储/internal 错误重试，其余解析错误不无限重试。
- 默认插件 id/version 保持：`builtin.text/1`、`builtin.markdown/1`、`builtin.json/1`、`builtin.html/1`、`builtin.pdf/2`、`builtin.docx/1`、`builtin.xlsx/1`、`builtin.pptx/1`、`builtin.image_ocr/1`、`builtin.media_asr/1`。内联文本的 `core.text/1` 不变。

### 2.3 上限与外部引擎

- 文档类输入 5 MiB；音频/视频按 MIME 或已知扩展名识别，单列 200 MiB；canonical text 1,000,000 Unicode 字符。
- PDF 500 页、扫描 OCR 20 页；PPTX 300 页/表格 500 行；XLSX 50 表 × 5000 行 × 100 列、单元格 2000 字；Office ZIP 4096 成员/展开 128 MiB；分块最多 10,000，余文并入尾块。
- `OcrEngine: Send + Sync` 暴露 name/available/recognize；`PdfRenderer` 暴露按页渲染为内存图片；`Transcriber` 暴露 name/available/transcribe。图片与 PDF 渲染只通过内存字节交接，不依赖 `StorageFile`。
- Windows OCR 使用 `OcrResult.Lines()` 保行并清理 CJK 间空格；Tesseract 保持受控参数子进程，120 秒超时；缺二进制/语言包返回稳定不可重试错误。
- ASR 只保留 `whisper-cli`；模型外置。非 16 kHz 单声道 WAV 输入必须经显式 ffmpeg 转码，不得假定 whisper 内部兜底。ffmpeg/whisper 参数数组传参，不经过 shell；stderr 截断，临时目录必清理，绝对路径与秘密不得进入错误。
- 外部程序诊断统一调用 `iw_domain::redact_sensitive(value, max_chars)`：检测到任意绝对路径时完整替换为 `<path>`，检测到凭据/token 形态时完整替换为 `<secret>`，其余文本折叠空白并按 Unicode scalar 截断。禁止各适配器按空格自行替换路径，以免带空格路径的剩余部分泄露。
- `pdfium-render` 采用 `=0.9.6` 动态库、进程级一次初始化并向下注入；重复 bind 不得发生。PDF/DOCX 等第三方解析调用置于 registry/worker panic 边界内。

### 2.4 分块、分类与设置

- `TextChunker` 从 `iw-core::text` 移入 `iw-parsing`，`CHUNKER_VERSION = "1"` 不变；偏移按 Unicode scalar，CRLF 正确，标题仅作为 heading，纯标题无 body chunk 的旧语义保留。
- `Classification { category, tags, format }` 覆盖文件扩展名 → MIME → ItemType 回退、text/url 渠道优先级、13 组关键词、最多 8 个标签与大小写去重。`classify_text` 继续服务内联文本。
- 设置仍存 `app_metadata.parsing_settings`、version 1；缺失/损坏/版本不符回退默认。Rust 只实现 `auto|windows|tesseract|off` OCR 与 `auto|whisper_cpp|off` ASR；Python 的 faster-whisper/whisper 引擎不再构造。保留既有字段形状供 M7 设置页映射，但废弃引擎模式必须明确拒绝，不得伪装可用。
- 加载设置不执行程序；构建 registry 时才解析外部引擎配置。保存设置后，下一次 core/worker 装配必须使用新值。

### 2.5 parse handler 与文件收入

- 文件收入支持 managed/reference，拒绝 inline/目录/secret；managed 先由 ObjectStore 完整落盘，再在一个 `Db::write` 中写 item/source/asset/revision 和 `parse_document` job。任一步失败整体回滚，允许孤儿对象但不允许半条 item/job。
- handler 只根据 job 中的 item id 读取已持久化 asset/source，不接收调用方路径。managed 经 ObjectStore key 读；reference 只读该 item 已记录的 source URI；缺失/删除/secret/无 asset 均稳定失败。
- 当前 revision 已有 document 时幂等成功；解析在写事务外进行，提交前再次检查 job running 与 item revision。document/FTS、活动代际 chunks、分类更新必须在同一事务，冲突不能覆盖新 revision。
- `CaptureFileInput` 固定字段为 `path`、`storage_mode`、`title`、`mime_type`、`item_type`、`security_level`、`cloud_policy`、`source_app`、`metadata`、`enqueue_parse`；默认 managed、normal、local_only，`enqueue_parse=false` 与旧服务一致。core 返回现有 `{ item, job_id }` 形状；非法/缺失/目录路径错误只带字段与稳定码，不在错误中回显绝对路径。M7 再决定 TS 导出与桌面 command，本批不得改 desktop 文件。
- 每个显式 core worker pass 重新 load parsing settings 并构造默认 registry/handler，确保设置变化在下一 pass 生效；生产 ASR scratch 使用 `<data>/tmp`，不使用真实用户目录做测试。
- 失败保留 item/source/asset 原文，仅 job 记录稳定错误；坏 PDF/未知格式不得生成空 document。成功后才允许 M4 的 embed 接线，本轮不伪造 embedding。

## 3. M3 任务卡与门控

### T0 — 主代理：契约、依赖与骨架

- **目标**：完成 §2 公共类型与校验、workspace 依赖、媒体上限常量、crate 骨架和本任务卡。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；`cmd /c scripts\check.cmd -Package iw-domain`。
- **边界**：根 `Cargo.toml`/`Cargo.lock`；`crates/iw-domain/src/limits.rs`；`crates/iw-parsing/{Cargo.toml,src/lib.rs,src/contracts.rs,src/engines.rs}`；本文件与模块索引。
- **依赖**：M2 基线全绿。

### T1 — 子代理：注册表、基础文本格式、分块与分类

- **目标**：实现 §2.2/§2.3/§2.4 的 registry、text/Markdown/JSON/HTML、完整 chunker/classification；迁移 Python 对应断言，含畸形输入、上限、确定性、CRLF 与契约违规。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,registry.rs,text.rs,markdown.rs,json.rs,html.rs,chunking.rs,classification.rs}` 与 `crates/iw-parsing/tests/{registry.rs,text_formats.rs,chunking.rs,classification.rs,fixtures/**}`；不得改 T0 契约、workspace、core/jobs/desktop/docs/Python。
- **依赖**：T0 审查通过。
- **先读**：本文件 §2；`docs/modules/parsing.md`；Python contracts/registry/text/markdown/json/html/chunking、`src/infoworld/classification.py`；`tests/test_parsing_{parsers,chunking}.py`、`tests/test_classification.py`；`crates/iw-core/src/text.rs` 与其测试。

### T2 — 子代理：Office 与 ZIP 预算

- **目标**：实现 DOCX/XLSX/PPTX、统一 ZIP 预算、截断 warnings、空文档/坏包稳定错误；每种格式至少 3 个真实夹具且含畸形样例，覆盖段落/表格/标题/备注/值与合并单元格。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,archive.rs,docx.rs,xlsx.rs,pptx.rs}`、`crates/iw-parsing/tests/{office.rs,fixtures/office/**}`；不得改 registry/contracts/其他格式/workspace/docs。
- **依赖**：T1 审查通过。
- **先读**：本文件；方案附录 A-S3；`spikes/s3-office/{src,tests,README.md}`；Python office/archive 与 `tests/test_parsing_documents.py` 对应断言。

### T3 — 子代理：OCR 引擎与图片解析

- **目标**：实现 OCR trait 的 Windows/Tesseract/Null 适配、图片 parser、CJK 行清理、子进程超时/错误脱敏/临时文件清理；真实 Windows OCR 按本机能力验证，不可用时明确记录而非 skip 全组。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；另运行真实 Windows OCR 定向测试并报告结果。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,ocr.rs,windows_ocr.rs,image.rs}`、`crates/iw-parsing/tests/{ocr.rs,fixtures/images/**}`；不得改 PDF/settings/registry/contracts/workspace/docs。
- **依赖**：T1 审查通过（T2 可先于它完成，但不共享文件）。
- **先读**：本文件；方案附录 A-S2；`spikes/s2-winrt-ocr/`；Python ocr/windows_ocr/image_parser 与 `tests/test_parsing_ocr.py`。

### T4 — 子代理：PDF 文本层、渲染与扫描 OCR

- **目标**：实现 PDF 文本层、500 页上限、加密/坏文件/无文本稳定错误、扫描页最多 20 页 OCR 回退与 Pdfium 单点注入；每类至少 3 个真实 PDF 夹具并包含扫描和畸形文件。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；pdfium 定向测试必须使用本机真实 DLL 并报告路径来源（不输出到错误/文档秘密）。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,pdf.rs,pdf_render.rs}`、`crates/iw-parsing/tests/{pdf.rs,fixtures/pdf/**}`；不得改 OCR/contracts/registry/workspace/docs。
- **依赖**：T1、T3 审查通过。
- **先读**：本文件；方案附录 A-S1；`spikes/s1-pdfium/`；Python pdf_parser/pdf_render 与 PDF 断言。

### T5 — 子代理：whisper-cli、ffmpeg 转码与媒体解析

- **目标**：实现媒体 parser、whisper-cli 子进程、非 16 kHz 单声道 WAV 的 ffmpeg 前置转码、1800 秒超时、无输出 `asr_no_text`、临时文件清理与 200 MiB 媒体上限；以可控假外部程序覆盖参数/失败，真实非 WAV 转码按本机工具可用性验证。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；真实 ffmpeg/whisper 可用性分别如实报告。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,asr.rs,media.rs}`、`crates/iw-parsing/tests/{media.rs,fixtures/media/**}`；不得改 settings/contracts/registry/workspace/docs。
- **依赖**：T1 审查通过。
- **先读**：本文件；方案 §2.3、附录 A-S4；`spikes/s4-whisper-cli/`；Python asr/media_parser 与媒体断言。

### T6 — 子代理：设置、默认注册表与引擎工厂

- **目标**：实现 ParsingSettings 持久化/合并/损坏回退、默认 10 插件注册顺序与优先级、按设置构造 OCR/ASR/PDF 引擎；废弃 Python 引擎明确拒绝，设置变化可通过新装配生效。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；`cmd /c scripts\check.cmd`。
- **边界**：仅 `crates/iw-parsing/src/{lib.rs,settings.rs,builtin.rs}`、`crates/iw-parsing/tests/{settings.rs,builtin.rs}`；不得改具体 parser/core/workspace/docs。
- **依赖**：T1–T5 全部审查通过。
- **先读**：本文件；Python settings/engines/builtin 与 `tests/test_parsing_settings.py`。

### T7 — 子代理：真实 parse handler 与 core 文件收入

- **目标**：实现 §2.5；`IwCore` 改用 `iw-parsing::TextChunker`，提供 managed/reference 文件收入与显式 worker pass 的 core 内用例，成功可搜索、失败原文保留、item+job 同事务、重试/取消/revision 竞争安全。桌面 command 留到 M7，不在此批提前扩散。
- **验收**：`cmd /c scripts\check.cmd -Package iw-parsing`；`cmd /c scripts\check.cmd -Package iw-core`；`cmd /c scripts\check.cmd`。
- **边界**：`crates/iw-parsing/src/{lib.rs,handler.rs}`、`crates/iw-parsing/tests/handler.rs`；`crates/iw-core/{Cargo.toml,src/lib.rs,src/core.rs,src/dto.rs,src/text.rs,tests/core.rs,tests/text.rs,tests/files.rs}`；必要时 `crates/iw-storage/src/objects.rs` 只能增加受控读字节/hash 辅助，禁止改 schema；不得改 desktop/Python/docs。
- **依赖**：T6 审查通过。
- **先读**：本文件；Python `jobs/worker.py` 与 `services/info_service.py::capture_file`；M2 handler/queue；M1.5 core 事务与 storage repositories/index/objects。

### T8 — 主代理：M3 覆盖审计、文档与全量验收

- **目标**：核对 70 组 Python parsing/classification 断言至少 80% 有 Rust 对应且每类都有覆盖；检查每格式夹具数量、P0 不变量、无 `#[ignore]`/lint allow/恒真断言；补齐小修，更新模块/方案/计划/审查记录。
- **验收**：`cmd /c scripts\check.cmd`；`.\.venv\Scripts\python.exe -m pytest -q`；desktop Rust/前端回归（若 T7 未改桌面，仍作为全量回归运行）；记录真实数字与未验证原生项。
- **依赖**：T7 审查通过。

## 4. 后续里程碑入口（不得提前宣称交付）

| 里程碑 | 开工前置 | 首批必须先冻结的契约 | 验收来源 |
| --- | --- | --- | --- |
| M4 RAG | M3/T8 通过 | `iw-rag` embedding identity、RRF/answer DTO、`rag_settings` v2、多提供商密钥边界、真实 embed handler | `test_rag_*` / `test_model_settings`，cloud_policy mock server |
| M5 Agent | M4 通过 | §5 全部 Port、工具风险/scope/确认、事件序列、会话/审计模型 | `test_agent_*`，桌面流式与取消真机验收 |
| M6 记忆 | M5 通过 | 13 张表、ref/一次性遗忘令牌、默认采集关闭、真实 memory handlers | `test_memory_*`，正文不复制与令牌重放 |
| M7 接口 | M6 通过 | CLI/MCP/26 commands、生成 TS、模型下载校验与取消、desktop contract | CLI/MCP 进程测试、桌面人工验收 |
| M8 收尾 | M7 通过 | Python 删除清单、打包资源与干净机验收清单 | 全仓测试、NSIS、§16.7；无法访问干净机器必须标未验证 |

## 5. 审查与验证记录

### 基线（主代理，已通过）

- 工作树开始时干净；未执行任何 Git 写操作。
- `cmd /c scripts\check.cmd` → rustfmt/clippy 通过，workspace **356 passed / 0 failed / 0 ignored**。

### T0（主代理，已通过）

- 已落地 `iw-parsing` 输入/输出、能力匹配和 OCR/PDF/ASR 引擎 trait；媒体上限 200 MiB 进入 `iw-domain::limits`。依赖图修正为 jobs 不反向依赖业务 crate。
- 真实 diff 仅包含 T0 契约、workspace 依赖/锁文件和对应文档；`git diff --check` 通过，无 Git 写操作。首次 fmt 失败已用仓库 `-Fix` 修正后复跑，不是测试豁免。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-parsing` → rustfmt/clippy 通过，**6 passed / 0 failed**；`-Package iw-domain` → **138 passed / 0 failed**。后续具体模块尚未使用的外部依赖暂时产生 Cargo unused-dependency 提示，随 T1–T7 接入消失，不用 lint allow 掩盖。

### T1（返工后通过）

- 主代理逐项读取 registry、text/Markdown/JSON/HTML、chunking/classification 与测试；文件边界合规，无 `#[ignore]`、lint allow、恒真断言或库代码 unwrap/expect。对应 Python 规格基线亲跑 **72 passed**。
- **初审抓到 JSON 深度回退**：初版 `MAX_JSON_DEPTH=100` 会拒绝 Python 可接受的 101–995 层文档；另发现默认 Number 可能把任意精度整数近似为 f64。原 T1 子代理返工为 995/996 确定性边界、`unbounded_depth` 仅预扫描后启用、2 MiB 线程验证，以及 `arbitrary_precision` 精确整数。
- **初审抓到真实夹具缺口**：初版只有内联字节。返工补齐 22 个 text/Markdown/JSON/HTML 文件，每格式至少 3 个正常样例并有失败样例，全部通过 `include_bytes!` 和真实 registry 断言使用。
- 主代理核对 Python：995 层可解析、996 层 `RecursionError`；995 层 `json.dumps(indent=2)` 为 **1,980,050** 字符，默认 registry 因输出上限返回 `text_too_large`，宽预算下才验证深度成功，测试没有混淆两道上限。
- 浮点词法保留（`1.50`、`1E3`→`1e+3`、`-0`）与 Python repr 不同，但不丢有效数字且修复整数精度问题；作为受控差异登记方案 §2.3，不伪装成逐字兼容。chunker 编号标题补齐 Python 正则回溯语义，算法版本仍 `1`（版本代表 Python v1 算法，M1.5 Rust 漏判是实现缺口）。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-parsing` → **118 passed / 0 failed / 0 ignored**；`cmd /c scripts\check.cmd` → workspace **510 passed / 0 failed / 0 ignored**，rustfmt/clippy 均通过。

### T2（返工后通过）

- 实际改动仅限 archive/DOCX/XLSX/PPTX、lib 出口、Office 测试与夹具。ZIP 预算先检查 4096 成员/128 MiB 声明值，再以 64 KiB 缓冲流式复核实际展开量；坏 ZIP 与格式内容错误分层正确。
- DOCX 覆盖 body 顺序段落/表格、core title、页眉脚/超链接和图片计数；XLSX 覆盖缓存值、合并左上、sheet/row/column/cell 上限和 warning；PPTX 按 sldIdLst+rels 定序，覆盖文本/表格/备注/媒体计数与上限。22 个磁盘夹具均实际使用，另有动态预算样例。
- **初审抓到 PPTX 标题回退**：初版以首个正文行当标题。主代理用 python-pptx 验证形状重排后 `slide.shapes.title` 仍指向真正标题，原子代理改为 `p:ph type="title|ctrTitle"`，新增 body-before-title 与 no-title 两个真实夹具，正文 XML 顺序不变。
- 子代理提示的 XLSX date-only 风险经主代理用 openpyxl 实测排除：样张返回 `datetime`，所以 `00:00:00` 与旧 `_cell_text` 一致，未进行不必要改动。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-parsing` → **163 passed / 0 failed / 0 ignored**；`cmd /c scripts\check.cmd` → workspace **555 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。已知限制（DOCX 修订/内容控件、XLSX duration/浮点 repr、PPTX 图表数据/SmartArt 仅计数、XML 部件 UTF-8）留入模块文档。

### T3（返工后通过）

- 接续会话时工作区已存在未登记的 OCR/Windows OCR/图片实现与 5 个图片夹具；主代理按原任务卡重新审查，不把既有文件视为已验收。
- 主代理亲跑 `cmd /c scripts\check.cmd -Package iw-parsing` → rustfmt/clippy 通过，**190 passed / 0 failed / 0 ignored**；其中真实 Windows OCR 三个测试曾在并行门禁中通过。
- **门控失败**：主代理另跑 `cargo test -p iw-parsing --test ocr windows_ocr -- --nocapture --test-threads=1`，STA 用例通过后，语言枚举/引擎创建用例使测试进程以 `0xc0000005 STATUS_ACCESS_VIOLATION` 退出。该原生崩溃可重复性、COM/WinRT 生命周期与跨线程共享必须由原任务范围的替代实现代理修复并做真实回归；禁止 skip、ignore 或删除真实断言。审查中还发现 stderr 脱敏未使用方案 §9 指定的 `iw-domain` 统一 helper，待原生崩溃修复后一并处理。
- Flash 子代理用 13 组生命周期场景复现并定位：短命 STA/MTA 公寓完成首次 OCR 激活后销毁会让后续调用访问违例，STA 直接 join 还可能永久阻塞。修复为进程级懒启动长驻 MTA runtime 线程，语言枚举、引擎创建、识别与释放全部在该线程执行；公开 `WindowsOcrEngine` 只持 Send+Sync 句柄。新增 STA 内真实识别及退出后复跑、跨线程共享、重复创建/识别/drop 回归。
- 主代理阅读全部真实实现和测试后，亲跑真实 OCR 定向测试顺序 **5 次**、默认并行 **3 次**，每次均 **4 passed / 0 failed**。真实 `en-US`/`zh-Hans-CN`、中文多行、英文、空白/坏图与 STA/跨线程路径均通过，无 ignore/skip/lint allow。
- 主代理补齐 `iw_domain::redact_sensitive` 并接入 Tesseract stderr 与 WinRT reason：绝对路径/凭据形态分别整体替换 `<path>`/`<secret>`，覆盖带空格 Windows 路径，消除原先逐 token 脱敏的泄漏缺口。
- 最终主代理亲跑 `cmd /c scripts\check.cmd -Package iw-parsing` → **192 passed / 0 failed / 0 ignored**；全仓 `cmd /c scripts\check.cmd` → **584 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。全仓命令使用 `INFOWORLD_TEST_TEMP=<repo>/target/testkit-tmp`；受限沙箱两次因真实 ACL 强化报 `RuntimeAclError`，权限诊断已验证补齐 `target` 和 `target/testkit-tmp` 的当前用户控制权限但受限调用仍被拒，非受限同命令全绿，确认是沙箱权限边界而非代码回归。恢复记录位于 `target/acl-recovery/`，未改业务文件所有者或内容。

### T4（返工后通过）

- 子代理已报告 PDF 文本/渲染与 11 个真实夹具初版完成，并实测修正 Pdfium 灰度渲染全白问题（改 BGR 后转灰度 PNG）。这些自述尚未经主代理验收，不计为通过。
- **新增阻断**：同一 `tests/pdf.rs` 进程先初始化 Pdfium、再执行真实 Windows OCR 端到端时，进程退出阶段高概率 `0xc0000005`/`0xc0000409`；单独 Pdfium 或单独 OCR 测试不崩。主代理不接受删除真实端到端用例换绿，因为 M3 handler 会在同一桌面/worker 进程组合这两条链路。
- 方案调整：T4 保持原 PDF 文件边界，并额外允许同一子代理仅为修复该生命周期问题修改 `crates/iw-parsing/src/windows_ocr.rs` 与 `crates/iw-parsing/tests/ocr.rs`；不得改公共 trait、稳定码或削弱真实断言。必须保留真实 Pdfium→Windows OCR 回归并验证重复退出稳定；无法修复则明确阻塞，不得宣称 T4 完成。
- 主代理初审读完全部 PDF/Pdfium 实现、23 个集成测试与 11 个真实夹具。文本层优先、标题/空页、500/501 页、加密/owner-only、坏文件、无引擎/无 renderer/无渲染页、20/21 页及单页无文本均有真实断言；真实扫描 PDF 使用 150dpi BGR→灰度 PNG。渲染长边 5000 上限由主代理收回 `iw-domain::limits::MAX_PDF_RENDER_DIMENSION`。
- 子代理按主代理提示验证 Release 竞态并改为带回执的释放：runtime 先移除并销毁 WinRT recognizer，再回应 Drop；channel 断开立即返回，异常等待最多 5 秒。真实 Pdfium→Windows OCR 用例和 OCR 侧 Pdfium 初始化后释放回归均保留，无 ignore/skip/恒真断言。
- OpenCode 子代理额度在收尾时耗尽，用户指示后续切换官方 `deepseek-account/deepseek-flash`；T4 已落盘代码由主代理直接完成审查，不再重复委派。
- 主代理亲跑完整 `tests/pdf.rs` 顺序 **5 次**、默认并行 **5 次**，每次 **23 passed / 0 failed / 0 ignored**，真实 Pdfium→WinRT 均在列且进程正常退出。`cmd /c scripts\check.cmd -Package iw-parsing` → **228 passed**；全仓 `cmd /c scripts\check.cmd` → **620 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。真实 DLL 来源为 spike；文本层中文、真实渲染与 OCR 内容断言均通过。

### T5（返工后通过）

- 官方 Flash 子代理交付媒体 parser、whisper-cli、显式 ffmpeg 转码、8 个真实/畸形媒体夹具与 30 个集成测试。主代理已逐文件阅读实现和测试，确认 WAV header、argv、双管道排空、错误码、清理与真实 ffmpeg 路径均有覆盖；真实 whisper-cli+模型本机缺失，必须保留为未验证项。
- 主代理小修将 ASR 1800 秒、ffmpeg 600 秒、诊断 1024 字与流摘录 16 KiB 集中到 `iw-domain::limits`，行为不变。
- **并行门控失败**：主代理亲跑 media 顺序 30 passed，但默认并行出现 **29 passed / 1 failed**；ffmpeg timeout 用例的 300ms 预算可能先于 cmd shim 写 `started` 文件，文件标记断言因此不稳定。已让原代理把启动证明改为 spawn 后才能产生的 TIMEOUT outcome + `elapsed_ms >= 预算`，同时保留超时上限、清理与 whisper 未运行断言；通过五轮并行复跑前不进入 T6。
- 原官方 Flash 代理仅改 `tests/media.rs` 完成返工：whisper/ffmpeg timeout 均校验 code/reason、配置预算、`elapsed_ms >= timeout_ms` 与上限、清理，ffmpeg 仍断言 whisper 未运行；没有提高预算或删除行为覆盖。
- 主代理亲跑 media 默认并行 **5 次** + 顺序 **1 次**，每次 **30 passed / 0 failed / 0 ignored**；真实 ffmpeg 的 5 个有效输入与 2 个畸形输入均通过。`cmd /c scripts\check.cmd -Package iw-parsing` → **274 passed**，全仓 `cmd /c scripts\check.cmd` → **666 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。子代理初报的 workspace 669 是计数误差，主代理按各 test binary 实际结果汇总为 666。
- 真实 whisper-cli 与 ggml 模型本机不存在，未做真实推理，未以条件测试或 ignore 冒充；该缺口保留到模块文档和 M3 最终验收。

### T6（主代理小修后通过）

- 官方 Flash 子代理仅改授权的 settings/builtin/lib 与两个测试文件。主代理逐项核对九字段默认值、null/未知字段、废弃 ASR 拒绝、损坏回退、确定性持久化、auto 选择、安全 detail、10 插件顺序/优先级及 OCR/Pdfium 共享装配，未见越界或测试豁免。
- 主代理将设置路径 1024、语言 100、模型 260 字上限集中到 `iw-domain::limits`，行为不变。
- 主代理亲跑 `cargo test -p iw-parsing --test settings --test builtin -- --test-threads=1` 与默认并行：两目标各 **10 passed**，合计 20；`cmd /c scripts\check.cmd -Package iw-parsing` → **294 passed**；全仓 `cmd /c scripts\check.cmd` → **686 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。真实 off→windows 重建、auto 图片 OCR、默认 registry 扫描 PDF 与显式 PdfiumLibrary 均通过。
- 子代理连续两轮把全仓总数多算 3（T5 报 669、T6 报 689）；主代理按真实 binary 汇总修正为 666/686，不采纳自述数字。真实 whisper/Tesseract、auto 的 Windows 缺失回退和非 Windows 运行仍列未验证。

### T7（主代理集成修正后通过）

- 官方 Flash 子代理交付 ParseHandler、core managed/reference capture、显式 process_jobs、12 个 handler 与 11 个 files 真库测试。主代理阅读 handler/core/objects 与全部新增测试，确认：managed 对象有界读取+SHA/大小校验；reference 只读自身 source；解析在事务外，commit 重查 job running/revision；Document+FTS+chunks+分类同事务；取消/版本竞争不写派生数据；失败保留原文。
- 主代理将 scratch root 收进 `builtin` 的统一可选装配参数，删除 handler 中重复的 whisper 路径/env 解析；初次集成出现内部 enum 未转 Arc 的编译错误，当场修复并由后续全量门禁覆盖。另补齐 AAC/WMV 的 MIME 推断。CaptureFile DTO 暂不接 TS/桌面，留 M7。
- 主代理亲跑 handler **12 passed**、files **11 passed**，`cmd /c scripts\check.cmd -Package iw-parsing` → **308 passed**，`-Package iw-core` → **37 passed**，全仓 `cmd /c scripts\check.cmd` → **711 passed / 0 failed / 0 ignored**，rustfmt/clippy 通过。子代理所报 714 仍多算 3，以实际 binary 汇总 711 为准。
- 真实 off→windows→retry 下一 pass OCR、ASR `<data>/tmp` 路径与清理、事务故障回滚、对象损坏/缺失、reference 删除、取消与 revision 竞争全部通过；真实 whisper 推理仍未验证。

### T8（M3 覆盖审计与全量验收，通过）

- Python 规格基线按测试函数核对：`test_parsing_parsers.py` 20、`documents` 14、`ocr` 11、`settings` 7、`chunking` 8、`classification` 10，合计 **70**；pytest 展开后 **104 passed**。Rust parsing 308 个测试已超过 80% 数量门槛，且每类语义都有真实断言，不是只凑数量。
- 夹具：text/Markdown/JSON/HTML 22、Office 22、图片 5、PDF 11、媒体 8，均被 include_bytes/真实读取使用。坏输入、上下限、空文本、原始字节保留、稳定码均有覆盖。源码/测试无真实 `#[ignore]` 或 `#[allow]`；仅注释提到 ignore。
- P0 对照：item+job 事务、对象去坏、活动代际/chunker v1、revision 单调与冲突、任务恢复、错误/日志路径脱敏、文档/媒体/Office 上限、ACL fail-closed 与 UTC 均有既有或 M3 测试；RAG/Agent/记忆专属不变量属于后续里程碑，不冒充已验证。
- 主代理全量：`cmd /c scripts\check.cmd` → workspace **711 passed / 0 failed / 0 ignored**；`.venv\Scripts\python.exe -m pytest -q -p no:cacheprovider` → **1162 passed**；desktop `cargo test` → **59 passed / 1 ignored**（旧 Python sidecar 用例原状保留）；`npm test` → **12 文件 / 86 passed**，`npm run typecheck` 通过。desktop Cargo.lock 仅因 core 新增 parsing/jobs path 依赖更新。
- 真实 whisper-cli+模型、真实 Tesseract、非 Windows 运行、桌面文件 GUI、PDF 多栏视觉顺序与非普通设备文件仍未验证；均已写入模块已知限制。M3 完成，不宣称 M4+ 已交付。

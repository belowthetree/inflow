# S3：Office 读取覆盖度验证（M0.5）

用本地生成的 9 个中文样张验证 `docx-rs` / `calamine` / `pptx` 三个 crate 的读取能力，
逐格式给出「通过 / 换兜底方案」的结论。所有断言都在 `tests/` 里，`cargo test` 可复跑；
样张由 `tools/gen_fixtures.py` 生成，不涉及任何真实用户文档。

## 1. 结论

| 格式 | 结论 | 方案 | 版本 | 覆盖度 | 缺失构造 |
| --- | --- | --- | --- | --- | --- |
| DOCX | **通过，采用** | `docx-rs` 读取（`read_docx_with_options`） | 0.4.22 | 段落、样式 id、粗/斜体、列表、表格、**页眉页脚**、超链接文本+目标 | 文档核心属性（标题/作者）、修订与域、页眉页脚内的表格、图片内容（只有计数） |
| XLSX | **通过，采用** | `calamine` | 0.38.0 | 中文 sheet 名、单元格文本/数值/日期、空行、超长中文、公式文本 | 公式**值**（样张无缓存值，与 Python `data_only=True` 行为一致）、合并区域只保留左上角 |
| PPTX | **不采用 `pptx` crate，改手写 `zip` + `quick-xml`** | 兜底实现（`src/slides.rs::extract_with_fallback`，约 150 行） | `zip` 9.8.2 + `quick-xml` 0.42.0 | 与 `pptx` crate 同等的正文/备注，**额外读到表格单元格** | 图表数据、SmartArt、图片（未验证：样张不含） |

一句话：S3 **通过**，但 PPTX 走手写兜底。`pptx` 0.1.0 能编译、能读正文与演讲者备注，
也能*识别*到表格图形框（`has_table = true`），但**不暴露单元格文本**——而现有
`python-pptx` 解析器是读表格的，等于能力回退，所以 PPTX 不用它。

## 2. 逐构造覆盖表

### DOCX（`docx_rs::read_docx_with_options`）

| 构造 | 结果 | 证据 |
| --- | --- | --- |
| Heading 1 / 2 文本 | 读到 | `paragraphs[0] == "第一季度技术评审报告"` |
| 段落样式 id | 读到 | `paragraph_styles == ["Heading1","Heading2",…,"ListBullet","ListNumber"]` |
| 粗体 / 斜体 | 读到（run 属性） | `bold_runs == 2`、`italic_runs == 2`（粗斜体 run 同时计入两边） |
| 项目符号 / 编号列表文本 | 读到 | 三条 bullet 文本逐条断言 |
| 列表的 `numPr` | **读不到** | `numbering_count == 0`：样张的列表来自命名样式（`ListBullet`/`ListNumber`），段落上没有直接 `<w:numPr>`，只能靠样式 id 判断列表成员 |
| 列表符号字形（•、1.） | 读不到 | 符号由渲染器生成，不在 `w:t` 里（与 `python-docx` 一致） |
| 3×3 表格 | 读到，9 格逐格断言 | `cell_count == 9`，行/列顺序与文档一致 |
| 表格内多段落 | 读到（用空格合并） | 实现见 `docx::table_grid` |
| 页眉 / 页脚 | **读到（Python 基线读不到）** | `headers == ["内部资料 · 请勿外传"]`、`footers == ["第 1 页 共 3 页"]` |
| 超链接锚文本 | 读到 | `hyperlinks[0].text == "技术规范附件"` |
| 超链接目标 URL | 读到 | 用 `Docx::hyperlinks` 把 `r:id` 解析成 `https://example.invalid/spec` |
| 内嵌图片 | 只计数 | `image_count == 1`，无 OCR（M3 交给 OCR adapter） |
| 文档核心属性标题 | **读不到** | `docx-rs` 不解析 `docProps/core.xml`，`CoreProps` 也没有公开 getter，`title == None` |
| 修订、域、内容控件 | 读不到 | 只遍历 run / hyperlink，其余计入 `ignored_children` |
| 合并单元格 | **未验证** | 样张按任务要求未含合并单元格；M3 需补样张 |
| 页眉页脚内的表格 | 读不到 | 会写入 warning，不静默丢弃 |

### XLSX（`calamine`）

| 构造 | 结果 | 证据 |
| --- | --- | --- |
| 中文 sheet 名 | 读到 | `["销售数据","人员名单","备注说明"]` |
| 表头 / 文本 / 数值 | 读到 | `299`、`12`、`无线键盘` 逐格断言 |
| 日期 | 读到（依赖单元格数字格式） | `2026-01-15`；用 `ExcelDateTime::to_ymd_hms_milli`，不引入 `chrono` |
| 公式值 | **读不到**（本样张） | 4 个公式单元格全部为空：openpyxl 不写缓存值 |
| 公式文本 | 读到 | `worksheet_formula` 二次遍历，`formula_count == 4` |
| 合并单元格 | 只保留左上角 | `A1:E1` 合并后 `(0,0)` 有值、`(0,1)…(0,4)` 为空；warning 已记录 |
| 空行 | 读到并可识别 | `empty_rows == 1`（第 6 行） |
| 超长中文文本 | 读到，原样 | 141 字单元格 `chars().count() == 141`，另有 55 字单元格 |
| 布尔 / 错误单元格 | **未验证** | 样张未含；实现里分别映射为 `TRUE/FALSE` 与 `#ERROR(…)` |
| `.xls` / `.ods` | 未验证 | calamine 支持，但 S3 只要求 XLSX |

### PPTX（两条路径对比）

| 构造 | `pptx` 0.1.0 crate | `zip` + `quick-xml` 兜底 |
| --- | --- | --- |
| 幻灯片数 / 顺序 | 读到（3） | 读到（3，按 `p:sldIdLst` 顺序，非文件名） |
| 标题 | 读到（取该页第一个文本框） | 读到（取该页第一段文本） |
| 正文项目符号 | 读到，逐条断言 | 读到，逐条断言 |
| **表格单元格** | **读不到**（只知有表） | **读到 6 格逐格断言** |
| 演讲者备注 | 读到（2 条） | 读到（2 条，跳过 `a:fld` 页码域） |
| 占位符类型 / 版式 | 读不到（未暴露） | 读不到（不解析 `p:ph`） |
| 图片 / 图表 / SmartArt | 读不到 | 读不到（只读 `<a:t>`），样张未含，故未验证 |
| 段落/换行边界 | 保留（按段） | 保留（按 `<a:p>` 切行） |

兜底路径的回归护栏：`fallback_keeps_every_string_the_crate_path_reads` 断言
「crate 读到的每个中文字串，兜底也必须读到」，防止手写实现打折。

## 3. 关键数据

| 项目 | 数值 |
| --- | --- |
| crate 版本 | `docx-rs` 0.4.22、`calamine` 0.38.0、`pptx` 0.1.0、`zip` 9.8.2、`quick-xml` 0.42.0 |
| 冷编译（`cargo clean` 后 `cargo build --tests`） | **13.2 s**，编译 70 个 crate（含本 crate；`Cargo.lock` 共 84 个包） |
| `cargo build --release --lib` | 18.8 s |
| 体积 | 本 crate release rlib 2.37 MB；依赖 release rlib：`docx-rs` 19.6 MB、`pptx` 7.2 MB、`calamine` 4.5 MB（rlib 含元数据，非最终二进制；安装包体积留待 M7 复测） |
| 直接依赖下载量 | docx-rs 261 KB、pptx 270 KB、calamine 188 KB、zip 256 KB、quick-xml 228 KB |
| 抽取字数 | `docx_rich` 300 字（12 段 + 9 格 + 页眉脚）；`xlsx_rich` 519 字（3 sheet/15 行/47 格）；`pptx_rich` crate 207 字 / 兜底 239 字（多出 6 个表格单元格） |
| 测试 | 14 个测试全绿（docx 4、xlsx 4、pptx 6） |
| 备注 | 关闭了 `docx-rs` 默认 feature `image`（`default-features = false`），`image` crate 未进入依赖图 |

## 4. 失败路径（损坏样张）

9 个样张里有 3 个是把 rich 样张截断到 60% 字节得到的非法 zip。三格式均返回 `Err`，
**没有 panic**（测试用 `catch_unwind` 包裹，panic 即失败）：

| 样张 | 结果 |
| --- | --- |
| `docx_broken.docx` | `invalid_package`："docx is not a readable package: Failed to read from zip." |
| `xlsx_broken.xlsx` | `invalid_package`："xlsx is not a readable package: Cannot detect file format" |
| `pptx_broken.pptx` | `invalid_package`：crate 报 `Could not find EOCD`，兜底同 |
| 合法 zip 但不是该格式 | docx→`invalid_package`、xlsx→`invalid_package`、pptx 兜底→`malformed_part`（`ppt/presentation.xml` 缺失） |

错误码沿用现有 Python 解析器的稳定码语义：`invalid_package` / `malformed_part` / `no_text`。

## 5. 复跑

```powershell
cd E:\Project\InfoWorld\spikes\s3-office
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

# 1) 重新生成样张（幂等，覆盖同名文件）
E:\Project\InfoWorld\.venv\Scripts\python.exe tools\gen_fixtures.py

# 2) 验收
cargo test
cargo clippy --all-targets -- -D warnings

# 3) 查看抽取统计（段落数/单元格数/幻灯片数/字数/错误信息）
cargo test -- --nocapture
```

## 6. 对 M3 解析里程碑的提醒

1. **PPTX 直接按兜底方案排期**：`pptx` crate 的表格能力缺口不是配置问题，是 API 缺失
   （`GraphicFrame` 只有 `has_table: bool`）。M3 用 `zip` + `quick-xml`，并补：图表数据、
   SmartArt、合并单元格、占位符类型。
2. **DOCX 必须保留 `catch_unwind`**：`docx-rs` 的读取路径里有若干 `.expect(...)`
   （例如 header/footer 路径转 `&str`），截断样张没触发不代表永不 panic。`iw-parsers`
   的统一入口要按根 `Cargo.toml` 的约定保留 `panic = "abort"` 之外的可捕获 panic。
3. **DOCX 标题/作者要另找来源**：`docx-rs` 不解析 `docProps/core.xml`，而现有
   `python-docx` 解析器用 `core_properties.title` 作为文档标题。M3 要么用 `quick-xml`
   直接读 `docProps/core.xml`（十几行），要么接受标题缺失。
4. **XLSX 公式语义要和产品确认**：现状 `data_only=True` 只取缓存值；calamine 等价。
   若产品希望公式本身可检索，`worksheet_formula` 已经可用，额外成本很低。
5. **XLSX 合并区域**：0.38 的 `merge_cells_by_sheet_name` 能拿到区域列表（本次未接），
   需要「合并单元格按左上角铺满」时再补，不要指望 `worksheet_range` 自动展开。
6. **日期依赖数字格式识别**：calamine 只有在单元格数字格式被识别为日期时才给
   `Data::DateTime`；纯文本日期仍是字符串。`to_ymd_hms_milli` 免掉 `chrono` 依赖，
   但时区/1904 基准要按现有 `xlsx_parser.py` 的行为对齐。
7. **页眉页脚是这次唯一的净增益**：DOCX 页眉页脚现在能读到，且不在 Python 基线的输出里，
   入库文本会变——M3 的解析回归基线要重新生成，否则会出现「内容变多」的假失败。

## 7. 目录

```
spikes/s3-office/
├── Cargo.toml            # 自带空 [workspace]，依赖版本显式写死，不继承根 workspace
├── fixtures/             # 9 个样张（脚本生成，可删可重建）
├── src/lib.rs            # ExtractError / Format / HyperlinkRef
├── src/docx.rs           # docx-rs 读取 + 逐构造统计
├── src/xlsx.rs           # calamine 读取 + 公式二次遍历
├── src/slides.rs         # pptx crate 路径 + zip/quick-xml 兜底
├── src/ooxml.rs          # zip 包访问 + <a:t> 抽取（兜底共用）
├── tests/{docx,xlsx,pptx}.rs
├── tests/common/mod.rs   # 样张加载 + catch_unwind 包装
└── tools/gen_fixtures.py # python-docx / openpyxl / python-pptx 生成样张（幂等）
```

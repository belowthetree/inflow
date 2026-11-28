# S1：`pdfium-render` 中文 PDF 文本抽取 + 300 dpi 渲染

M0.5 技术验证 S1。结论先行：

> **通过。** `pdfium-render` 0.9.6 + 动态 `pdfium.dll` 可以承担 PDF 文本抽取与页面渲染，不需要退回 `lopdf` + 外部 `pdftoppm`。

验证日期：2026-11-28。机器：Windows 11 Pro 22631（x64），Ryzen 9 5950X，64 GiB RAM，
`cargo 1.100.0` / `rustc 1.100.0` stable-msvc。

## 1. 结论

| 维度 | 结果 |
| --- | --- |
| 中文文本抽取 | **通过**。3 个中文 PDF 的 CJK 字符数与 `pypdf` 基线**逐项完全一致**，无 U+FFFD、无典型 mojibake；关键词、页内标题→标记→页脚顺序断言通过 |
| 300 dpi 渲染 | **通过**。A4 页面渲染为 2479×3508 或 2480×3508，与页面尺寸/dpi 推导误差 0–1 px；文本页 10–12.6 ms/页，整页图片封面 67.7 ms |
| 无文本层降级 | **通过**。扫描版 PDF 返回空字符串，不 panic；渲染正常 |
| 20 页上限 | **通过**。25 页中文样张、33 页英文样张都只抽取/渲染前 20 页 |
| 依赖形态 | 动态加载 `pdfium.dll`（7,835,648 B，来自 `pypdfium2_raw`），不静态链接 C++，符合 D5 |

**保留意见**：文本顺序按 PDF 内容流（即文档定义顺序），不是视觉阅读顺序；本次样张都是单栏排版，
多栏/浮层排版未验证，M3 仍应保留 `PdfPageText::inside_rect` / 文本段的兜底路径。

## 2. 实测数据

### 2.1 文本抽取（前 20 页）

| 样张 | 总页数 | 抽取页 | `pdfium-render` 字符 / CJK | `pypdf` 字符 / CJK | U+FFFD | 结论 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `fixtures/zh-text-25p.pdf`（Chromium 打印，中文文本层） | 25 | 20 | 6,931 / 4,840 | 6,691 / 4,840 | 0 | CJK 与非空白字符（6,151）完全一致；差额 240 全部是 pdfium 用 CRLF、pypdf 用 LF 多出的 `\r` |
| 本机真实中文养老保单（64 页，含个人信息，**未复制**） | 64 | 20 | 19,512 / 13,661 | 19,051 / 13,661 | 0 | CJK 完全一致；非空白字符 17,158 vs 17,160（差 2 个，0.01%），其余差异来自空白/换行口径 |
| 本机真实中文自评估报告（3 页，含个人信息，**未复制**） | 3 | 3 | 977 / 670 | 1,089 / 670 | 0 | CJK 与非空白字符（838）完全一致；差额来自空白/换行 |
| `fixtures/en-hermes-kanban-spec.pdf`（英文） | 33 | 20 | 38,279 / 0 | 37,774 / — | 0 | 20 页上限生效 |

中文样张第 1 页前 400 字（`cargo test -- --nocapture` 实际输出）：

```text
信息世界 技术验证
IW-PAGE-01
本文档用于验证 pdfium 对中文 PDF 的文本抽取与页面渲染能力，覆盖中文标点、数字、英文
缩写与多段排版。
离线知识库需要稳定地读取中文文本层，并在本地完成检索与归档，不应依赖任何云端服务。
页面渲染用于生成缩略图与扫描版回退，要求位图尺寸与页面物理尺寸、分辨率之间的换算关系
正确。
这一段包含较长的中文句子，用来检查字符顺序是否与阅读顺序一致，同时检查是否出现替换字
符或典型的乱码组合。
技术验证的结论只有两种：通过，或者更换方案；不允许用恒真断言掩盖失败。
```

### 2.2 300 dpi 渲染（`zh-text-25p.pdf` 前 20 页，debug 构建）

| 指标 | 实测 |
| --- | --- |
| 位图尺寸 | 2479×3508（页面 594.96×841.89 pt），期望 2479×3508，误差 0 px |
| 单页渲染调用 | 9.7–12.6 ms，中位数约 10.5 ms |
| 20 页总耗时 | 4.205 s（含每页 `as_raw_bytes()` 全量拷贝 + 逐像素非白扫描，平均 210 ms/页） |
| 单页位图 | 34,785,328 B ≈ 33.17 MiB（按 `width*height*4` 估算，实测 `as_raw_bytes().len()` 一致） |
| 工作集 | 渲染前 9.9 MiB；采样峰值增长 **+69.9 MiB**；进程生命周期峰值 79.8 MiB |
| 非白像素 | 3.33%（纯文本页），断言 > 0.1% 通过 |

补充：

- 真实保单的整页图片封面：300 dpi 下 **67.7 ms/页**，非白像素 99.35%。
- 扫描版 `zh-scanned-1p.pdf`：2480×3508，25.0 ms（含拷贝/扫描），0 字符。
- 工作集增长约为 2× 位图大小（位图 + `as_raw_bytes` 副本）。生产实现应使用
  `PdfBitmap::empty()` + `render_into_bitmap_with_config()` 复用缓冲区，或直接编码输出，
  可把峰值压到约 1 张位图。

## 3. 复跑命令

```powershell
cd E:\Project\InfoWorld\spikes\s1-pdfium
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cargo test -- --nocapture        # 4 个测试；打印文本样本、逐页耗时、内存
cargo clippy --all-targets -- -D warnings
```

手动跑任意 PDF（不会输出原文，适合含隐私的真实样张）：

```powershell
cargo run --example audit_pdf -- "D:\some\real.pdf" 20 "关键词1,关键词2"
cargo run -- "D:\some\real.pdf" 300 20   # 会打印前 400 字样本，注意隐私
```

重新生成中文样张（需要 Edge + 项目 venv 的 `pypdfium2`/`Pillow`）：

```powershell
E:\Project\InfoWorld\.venv\Scripts\python.exe tools\make_fixtures.py
```

## 4. `pdfium.dll` 定位顺序

`src/lib.rs::discover_pdfium_dll` 严格按以下顺序，找不到时 `panic!` 并打印全部尝试路径
（测试语义为「未验证 S1」，不会静默跳过）：

1. 环境变量 `IW_PDFIUM_DLL`（设置了但文件不存在时直接报错，避免拼写错误被当成缺依赖）；
2. `spikes/s1-pdfium/lib/pdfium.dll`（本机已复制，根 `.gitignore` 的 `/spikes/**/lib/` 已忽略，不进 Git）；
3. `E:\Project\InfoWorld\.venv\Lib\site-packages\pypdfium2_raw\pdfium.dll`（本次实测的 7,835,648 B）。

## 5. 风险与限制

1. **平台/架构**：只验证 Windows x64 + MSVC。`pdfium.dll` 必须与进程位数一致；M8 打包时放
   `bundle.resources` 并与 exe 同目录，按 §16 在干净机器复验。
2. **全局单例**：`pdfium-render` 的 `Pdfium::bind_to_library` / `Pdfium::new` 每个进程只能初始化
   一次（内部 `BINDINGS: OnceLock`），重复调用返回 `PdfiumLibraryBindingsAlreadyInitialized`。
   `iw-parsing` 应把 `Pdfium` 放进 `OnceLock` 注入，而不是每个解析任务各自初始化。
3. **线程模型**：默认开启 `thread_safe`，它用全局互斥锁串行化**每次** pdfium FFI 调用；多线程
   并行解析 PDF 不会线性扩展，反而可能互相阻塞。先在单线程解析 worker 内使用；若要多进程并发，
   每个进程独立加载 DLL 即可。
4. **文本顺序**：`PdfPageText::all()` 是内容流顺序，多栏、表格、页眉页脚混合时可能与阅读顺序
   不同。M3 需要按视觉行/文本段重排；必要时用 `inside_rect()` 分块。本次真实保单/报告是简单
   单栏，未暴露问题。
5. **无 OCR**：扫描版没有文本层时返回空字符串是正确的降级，但必须接入现有 OCR 分支，不能把
   空文本当成解析成功。`pdfium` 本身不做 OCR。
6. **内存**：300 dpi A4 单页位图 33.17 MiB；当前 spike 每页新建位图并拷贝，20 页循环峰值
   +69.9 MiB。生产应复用 `PdfBitmap` 或流式编码，并把「同时渲染页数」限制为 1。
7. **原生代码崩溃**：pdfium 是 C++，`catch_unwind` 接不住访问违例；畸形 PDF 仍可能使进程崩溃。
   当前 Python 链路同样使用 `pypdfium2`，因此这不是回归；若要求「解析绝不拖垮 UI」，解析进程
   隔离需要在 M3 单独评估。
8. **样张代表性**：`zh-text-25p.pdf` 是 Chromium + 微软雅黑生成的标准文本层，不能覆盖所有
   CID/ToUnicode 变体；已额外用两个真实中文 PDF 做了对照，但这两个样张含个人信息，没有复制进
   仓库，`cargo test` 不依赖它们。M3 应补 3 个可公开的真实 PDF 夹具。
9. **计时口径**：debug 构建、单机、单次测量；渲染耗时主要花在 pdfium C++ 内部，release 预计
   差距不大，但这不是基准测试。`render_elapsed` 只包住 `render_with_config`，不含
   `as_raw_bytes` 拷贝和像素扫描。
10. **乱码断言口径**：`U+FFFD` 为硬失败；Latin-1 只匹配典型 mojibake 字母（`Ã/Â/å/ä/æ/ç/è/é/...`），
    排除 `×`、`÷` 等正常符号——英文样张里出现过合法的 `2×N`，第一版过宽的「Latin-1 全禁」会误报。

## 6. 对 §11 风险表的结论

| 风险 | S1 结论 |
| --- | --- |
| PDF/Office 中文抽取质量下降 | **本次未观察到下降**。3 个中文 PDF 的 CJK 计数与 `pypdf` 完全一致，`U+FFFD` 为 0；字符总数差异来自空白/换行。保留 `pypdf` 基线做 M3 回归对照即可，暂不需要 `pdfium` + `lopdf` 双路 |
| 原生依赖分发（`pdfium.dll`） | 动态加载可行；DLL 约 7.47 MiB，需与 exe 同目录分发，M8 干净机器复验。API 侧只有一个全局初始化点，封装成本低 |

## 7. 文件清单

```text
spikes/s1-pdfium/
  Cargo.toml / Cargo.lock
  README.md
  src/lib.rs                 # DLL 发现、文本抽取、渲染、内存采样
  src/main.rs                # 手动 runner
  examples/audit_pdf.rs      # 只打印统计，不输出原文（隐私安全）
  tests/s1_pdfium.rs         # 4 个 #[test]，cargo test 可复跑
  tools/make_fixtures.py     # 生成中文文本层 / 扫描版样张
  tools/inspect_pdfs.py      # pypdf 基线检查
  fixtures/zh-text-25p.pdf
  fixtures/zh-scanned-1p.pdf
  fixtures/en-hermes-kanban-spec.pdf
  lib/pdfium.dll             # 7,835,648 B，已被 .gitignore 忽略
```

样张来源：`en-hermes-kanban-spec.pdf` 复制自本机 `E:\Project\hermes-agent\docs`（设计文档，
无个人信息）；两个中文样张由 `tools/make_fixtures.py` 生成；真实中文 PDF 仅按绝对路径读取，
未复制。

# S2：`windows` crate 调 WinRT `Windows.Media.Ocr` 做中文 OCR

M0.5 技术验证（对应 `docs/rust-core-rewrite-plan.md` §8 的 S2 行、§4.3 的 `OcrEngine` trait、§6 的「Windows OCR」选型）。

- 仓库根：`E:\Project\InfoWorld`，随附工具链 cargo / rustc **1.100.0 stable-msvc**。
- 本目录不在 Rust workspace 内（根 `Cargo.toml` 已 `exclude = ["spikes/*"]`），`Cargo.toml` 自带空 `[workspace]` 表、依赖版本显式写死。
- 该目录是一次性验证工程：结论写进方案文档附录 A 后即可删除。

---

## 1. 结论

**通过。** 维持 §6 选型：Windows 上用 `windows` crate 走 `Windows.Media.Ocr`，Tesseract 继续以子进程兜底。

| 通过标准（§8 S2） | 结果 |
| --- | --- |
| 中文图片识别成功 | ✅ `zh-Hans-CN` 引擎识别出样张全部中文，与现有 Python `winsdk` 适配器输出**逐字节一致** |
| 线程模型不冲突 | ✅ `std::thread::spawn` 的 worker 上重复识别 3 次结果全等；STA 线程也能建引擎；唯一限制是 `join()` 会阻塞调用线程 |

补充结论（比原计划更有价值的两条）：

1. **`OcrResult::Lines()` 比 `Text()` 更适合解析链路**：现有 Python 适配器用 `result.text`，把样张的两行合并成一行（行结构丢失）；`Lines()` 能逐行返回。建议 M3 移植时改用 `Lines()`，行结构是分段/分块的直接证据。
2. **识别不需要临时文件，也不需要 `StorageFile`**：改用 `InMemoryRandomAccessStream` 直接喂内存字节，比 Python 现状（落临时文件 + `StorageFile`）更短、更安全。这条并不只是优化——见 §5，`StorageFile` 在本进程被系统拒绝，内存流是唯一可行路径。

## 2. 环境与语言包现状

机器：Windows 11，系统区域 zh-CN。

```
C:\Windows\OCR\en-us\MsOcrRes.orp
C:\Windows\OCR\zh-cn\MsOcrRes.orp
```

`OcrEngine::AvailableRecognizerLanguages()` 实测返回 **2 个**（只列已安装语言包，不是系统全部可用语言）：

| 语言标签 | 说明 |
| --- | --- |
| `en-US` | English (United States) |
| `zh-Hans-CN` | 中文(简体，中国) —— **中文引擎存在** |

- `OcrEngine::TryCreateFromUserProfileLanguages()` 解析到 `zh-Hans-CN`（当前用户档案即中文）。
- `OcrEngine::IsLanguageSupported("zh-Hans-CN") == true`，与枚举一致。
- 因此**本机不是「环境受限」**：中文 OCR 是真实识别，不是拿英文结果冒充。若某台机器没有 `zh-*` 语言包，`available_language_tags` 会缺项，`tests/ocr.rs` 的中文用例会**直接失败并打印实际语言列表**（不是 `#[ignore]`、不是恒真断言）。
- 语言包只能由用户/部署在「设置 → 时间和语言 → 语言和区域 → 语言 → 可选功能 → 光学字符识别」安装；应用侧不能静默安装，缺失时只能报 `ocr_unavailable`。

## 3. 识别样本

样张 `fixtures/zh_text.png`：1400×360 PNG、37 720 字节，`C:\Windows\Fonts\msyh.ttc`（微软雅黑）64 px，白底黑字，由 `tools/gen_image.py` 生成。

期望文案（测试常量 `LINE_ONE` / `LINE_TWO`）：

```
信息管家：本地优先的个人知识库
OCR 验证 2026 Version 1.0
```

`OcrResult::Text()`（清洗后，与 Python 适配器**逐字节一致**）：

```
信息管家：本地优先的个人知识库 OCR 验证 2026 Version 1 · 0
```

`OcrResult::Lines()`（推荐给解析链路）：

```text
["信息管家：本地优先的个人知识库", "OCR 验证 2026 Version 1 · 0"]
```

保真度观察：

- 中文全部正确，`信息管家` / `本地优先` / `个人知识库` 均连续命中（Windows OCR 会在汉字间插入空格，`clean_ocr_text` 已按 Python 同款规则清掉）。
- 两行被 `Text()` 用空格合并成一行 —— **Python 现状如此，不是 Rust 引入的**。
- 第二行末尾 `1.0` 的句点被识别为间隔号 `·`（U+00B7）。Python 输出同样是 `1 · 0`，属语言包本身的行为，不是移植回归。

耗时（同一进程，1400×360 样张，release 未开优化即 `cargo test` 的 dev profile）：

| 轮次 | 耗时 |
| --- | --- |
| 第 1 次（含建引擎 + 预热） | 47 ms |
| 第 2 次 | 20 ms |
| 第 3 次 | 20 ms |

## 4. 线程模型结论

| 问题 | 结论 |
| --- | --- |
| 能否在后台线程安全调用 | **能**。`std::thread::spawn` 的 worker 内建引擎、连续识别 3 次，结果 `assert_eq!` 全等，无崩溃。默认并行跑 6 个集成测试（每个测试一个 OS 线程、各自建引擎）也全部通过，说明「每线程一个引擎」的并发用法成立。 |
| 是否需要每线程 init | **需要**，每线程一次 `RoInitialize(RO_INIT_MULTITHREADED)`。已封装在 `ensure_apartment()`，在本实现的每个入口（建引擎、枚举语言、识别）自动调用，可重复调用。 |
| 是否与既有 STA / Tauri 主线程冲突 | **无 COM 冲突，但有阻塞冲突**。线程已在别的 apartment 时 `RoInitialize(MTA)` 返回 `RPC_E_CHANGED_MODE`（0x80010106），本实现视为「已初始化，继续用」；实测 STA 线程同样能建 `Media.Ocr` 引擎并识别。真正的限制是 `IAsyncOperation::join()` 会**阻塞调用线程**（`windows-future` 内部是 `CreateEventW` + `WaitForSingleObject`，**不泵消息循环**），所以：放 Tauri 主线程会卡住窗口消息泵 ~20 ms/张；放 `tokio` 工作线程会按住一个 runtime 线程。 |
| 建议落点 | OCR 放 `iw-jobs` 的 worker 线程（MTA，普通 `std::thread`），**不要**在 Tauri 主线程或 async 运行时线程里直接 `join()`。 |
| 引擎能否跨线程共享 | **未验证**。本实现刻意不共享：引擎只花一次调用成本（首轮 47 ms 含创建），每 worker 线程各建一个即可，也避免 apartment 亲和性讨论。 |
| 要不要 `RoUninitialize` | **不调用**（刻意）。`RoInitialize` 返回 `S_FALSE` 时无法从 `windows-rs` 的 `Result` 区分「本次真的初始化」和「本线程早已初始化」，配对 `RoUninitialize` 会多减一次引用计数。公寓留到线程结束由系统回收，对长驻桌面进程正好。 |
| panic / `catch_unwind` 是否安全 | **安全**。根 `Cargo.toml` 保留 `panic = "unwind"` 是因为解析跑在 `catch_unwind` 下；`examples/panic_probe.rs` 实测：OCR 成功后主动 panic → `catch_unwind` 捕获 → worker 线程 panic → 主线程 join → **后续 OCR 仍正常，进程存活**。 |

## 5. `StorageFile` 在本进程被拒（为什么必须用内存流）

Python 适配器（`src/infoworld/parsing/windows_ocr.py`）走的是「写临时文件 → `StorageFile.GetFileFromPathAsync` → `OpenAsync` → `BitmapDecoder`」。Rust 侧照抄这条路**走不通**：

```
StorageFile::GetFileFromPathAsync("…\fixtures\zh_text.png")
  -> E_ACCESSDENIED (0x80070005)
     "该项目没有位于应用程序可以访问的位置…请确认未使用系统或隐藏文件属性标记该文件"
```

排查结果（`cargo run --example probe_storage`，全部实测）：

| 调用方式 | 结果 |
| --- | --- |
| `C:\Windows\win.ini` | 同样 `0x80070005` |
| crate 内 `Cargo.toml` | 同样 `0x80070005` |
| 本工程样张 | 同样 `0x80070005` |
| MTA 线程 / STA 线程 / 完全不 `RoInitialize` | 三种都一样拒绝 |
| `std::fs::canonicalize` 后的 `\\?\E:\…` | `0x800700A1`（路径含无效字符） |

同一时刻、同一会话、同一文件，**Python 的 `winsdk` 调同一个 API 成功**（`tools/crosscheck_python.py`，`win.ini` 也成功）。所以这不是路径、不是卷、不是 apartment、也不是文件属性，而是该投影/进程上下文与 `winsdk` 的差异 —— **具体原因未查明，本次不阻塞**。

处理方式：`WinOcr::recognize_file` 用 `std::fs::read` 读字节，再走内存流识别；`recognize_bytes` 直接用调用方手里的字节。**生产链路本来就把图片字节拿在手上**，不需要临时文件也不需要 `StorageFile`，因此这条更短、也没有这个坑。

如果后续坚持要走 `StorageFile`，需要先单独查清该差异（M3 之前不必）。

## 6. 「引擎不可用」的错误码映射（对应 Python 现状）

Python 现状：`OcrUnavailableError.default_code = "ocr_unavailable"`，`image_parser.py` 在图片解析里报 `image_ocr_unavailable`；另有 `ocr_failed` / `ocr_no_text`。Rust 侧建议一一对应：

| WinRT 结果 | 稳定码 | 本实现的变体 | 可重试 |
| --- | --- | --- | --- |
| `TryCreateFromUserProfileLanguages` 返回空（无语言包） | `ocr_unavailable` | `OcrError::Unavailable` | 否 |
| `IsLanguageSupported(tag) == false`（指定语言没装） | `ocr_unavailable` | `OcrError::Unavailable` | 否 |
| `Language::CreateLanguage` 拒绝标签（配置错） | `ocr_unavailable` | `OcrError::Unavailable` | 否 |
| 解码 / `RecognizeAsync` 抛 `HRESULT` | `ocr_failed` | `OcrError::Failed` | 是 |
| 解码成功但清洗后为空 | `ocr_no_text` | `OcrError::NoText` | 否 |

实测校验（`tests/ocr.rs::unsupported_language_maps_to_ocr_unavailable`）：对一个没有 OCR 包的合法 BCP-47 标签（本机取 `cy-GB`）调 `WinOcr::for_language`，返回 `code() == "ocr_unavailable"`，`message` 里带「去设置装语言包」的可操作提示 —— 即 Python `install_hint` 的等价物。

另外两点映射建议：

- `WindowsOcrEngine.available()` 的语义在 Rust 里等于「能否构造引擎」，因此 `available() == false` 必须映射 `ocr_unavailable` 而**不是** `ocr_no_text`（空实现不能变成「识别为空」）。
- 缺包时**不要**退回英文引擎硬识别：那会把「没装中文包」变成「识别出一堆错字」，与 Python 现状和验收要求都不符。

## 7. 复跑命令

```powershell
# Rust 工具链不在默认 PATH
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cd spikes\s2-winrt-ocr
cargo test                                   # 验收：9 个测试（3 单元 + 6 集成）
cargo clippy --all-targets -- -D warnings    # 验收：0 warning
cargo fmt --check                            # 沿用根 rustfmt.toml（max_width = 100）

# 看语言列表 / 识别原文 / 每轮耗时（cargo test 会吞掉 println）
cargo test -- --nocapture

# 佐证用的一次性探针
cargo run --example probe_storage   # StorageFile 各路径/各 apartment 的返回
cargo run --example probe_limits    # OcrEngine::MaxImageDimension
cargo run --example panic_probe     # panic + catch_unwind 是否安全

# 重新生成样张（仅需 Pillow，仓库 .venv 已装）
..\..\.venv\Scripts\python.exe tools\gen_image.py

# 与现有 Python 适配器对照（可选，最后参数为 UTF-8 输出文件）
..\..\.venv\Scripts\python.exe tools\crosscheck_python.py target\python_ocr.txt
```

`cargo test` 不依赖 Python、不依赖网络：样张已提交，Python 只用于「重新生成样张」和「对照」。

## 8. 风险与后续

| 风险 | 影响 | 处置 |
| --- | --- | --- |
| **语言包依赖** | 只在装了对应 OCR 可选功能的机器上可用；本机仅 `en-US` + `zh-Hans-CN` | 缺失即 `ocr_unavailable` + 可操作提示；保留 Tesseract 兜底；部署文档写清「需要装中文 OCR 语言包」 |
| **异步模型无超时** | `join()` 只能等，不能超时/取消；畸形大图可能长时间不返回 | worker 外包 watchdog（对照 Tesseract 现状的 120 s 超时），超时调 `IAsyncOperation::Cancel()` 并报 `ocr_failed` |
| **`join()` 阻塞** | 误用在主线程会卡 UI；误用在 async 线程会占住 runtime | 只在 `iw-jobs` 的专用 worker 线程调用；trait 方法保持同步签名，不暴露 `Future` |
| **识别保真度** | `Text()` 丢行结构、`1.0` 的句点变 `·`（与 Python 一致） | M3 用 `Lines()` 保行；句点类差异需在解析/分词层容错，不要试图在 OCR 层修 |
| **尺寸上限** | `OcrEngine::MaxImageDimension = 10000 px`（实测）；A4@300dpi 2480×3508 安全，大图/长截图可能超限 | 渲染端限长边，超大图先缩放再识别 |
| **`StorageFile` 在本进程被拒** | 照抄 Python 的临时文件路线会直接失败 | 已绕开：`std::fs::read` + 内存流（§5）；原因未查明，不影响结论 |
| **一次性 `0xc0000005`** | 修复前的一次失败运行中，测试进程在断言 panic 之后以 `STATUS_ACCESS_VIOLATION` 退出；之后未再复现 | `examples/panic_probe` 已单独验证 `catch_unwind` 路径安全；建议 M3 保留一条「panic 后仍能继续 OCR」的回归用例 |
| **与 Tesseract 的关系** | 两套引擎的行为差异（行结构、`psm`、语言包） | 保持双引擎：Windows OCR 为 Windows 默认（零安装），Tesseract 子进程兜底（缺语言包、需要 `--psm` 控制、非 Windows）。用 §4.3 的 `OcrEngine` trait + Null 实现隔离，非 Windows 上空实现返回 `ocr_unavailable`（不返回空文本） |

## 9. 依赖与文件清单

依赖（`windows` crate 显式版本 0.62.2，2026-08-06 发布；`cargo tree` 带入 15 个包）：

```toml
[target.'cfg(windows)'.dependencies]
windows = { version = "0.62", features = [
    "Foundation", "Foundation_Collections", "Globalization", "Graphics_Imaging",
    "Media_Ocr", "Security_Cryptography", "Storage", "Storage_Streams",
    "Win32_Foundation", "Win32_System_WinRT",
] }
```

- 不需要直接依赖 `windows-future` / `windows-core`：`windows` 已重导出，`IAsyncOperation::join()`（阻塞等待）与 `HRESULT` 都从 `windows::Foundation` / `windows::core` 拿到。
- `Storage` / `Storage_Streams`：`InMemoryRandomAccessStream` 在 `Storage_Streams`；`Storage` 仅为 `examples/probe_storage.rs` 保留（复核 `StorageFile` 现状）。
- `Win32_System_WinRT`：`RoInitialize` / `RO_INIT_MULTITHREADED`。
- `windows` 放在 `[target.'cfg(windows)'.dependencies]` 下，与 §4.3 的生产布局一致；`src/lib.rs` 的 `imp` 模块按 `cfg(windows)` / `cfg(not(windows))` 二选一，非 Windows 编译的是返回 `ocr_unavailable` 的诚实空实现。

文件：

| 文件 | 作用 |
| --- | --- |
| `Cargo.toml` | 自带空 `[workspace]`、显式版本、Windows-only 依赖 |
| `src/lib.rs` | `OcrError`（稳定码）、`OcrEngine` trait、`clean_ocr_text`（CJK 去空格）、`WinOcr`（`for_language` / `for_user_profile` / `recognize_bytes` / `recognize_bytes_lines` / `recognize_file`）、`ensure_apartment` |
| `tests/ocr.rs` | 6 个集成用例：语言枚举 + 中文引擎存在、中文识别与子串断言、worker 线程 3 次一致、字节流与文件路线一致、`Lines()` 保行、错误码映射 |
| `tools/gen_image.py` | 生成 `fixtures/zh_text.png`（msyh.ttc 64 px，确定性输出） |
| `tools/crosscheck_python.py` | 用现有 Python `WindowsOcrEngine` 跑同一张图，做输出对照 |
| `fixtures/zh_text.png` | 中文样张（1400×360，已提交） |
| `examples/probe_storage.rs` | 复核 `StorageFile` 在各路径 / 各 apartment 的表现（§5 证据） |
| `examples/probe_limits.rs` | `OcrEngine::MaxImageDimension` 实测 |
| `examples/panic_probe.rs` | `panic` / `catch_unwind` 安全性 |

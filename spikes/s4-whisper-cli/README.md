# S4：`whisper-cli` 子进程转写契约验证（M0.5）

对应 `docs/rust-core-rewrite-plan.md` §8 M0.5 的 S4 行、§15.1（为什么选 `whisper-cli`）、
§15.2（模型来源与档位）、§16.2–§16.4（sidecar 分发与路径解析）。

本目录是**一次性 spike**，不在根 workspace（根 `Cargo.toml` 已 `exclude = ["spikes/*"]`），
自己的 manifest 里带空 `[workspace]` 表。结论记入计划文档后整目录可删。

---

## 1. 结论

| 项 | 结论 | 说明 |
| --- | --- | --- |
| 契约层（argv、子进程、超时、错误码、读回文件） | **通过** | 20 个测试全绿：5 个单元 + 15 个集成；`cargo clippy --all-targets -- -D warnings` 干净 |
| 真实转写（`whisper-cli.exe` + ggml 模型跑本仓库 10 秒中文样张） | **未验证** | 本机 `whisper-cli` 不在 PATH、无 ggml 模型；按任务约束不下载模型、不安装 whisper-cli |
| 500 行级别的进程契约是否够用 | **够用** | 稳定码 3 个、子原因 11 个，全部有测试断言；无异步运行时，无额外进程库 |

真实转写不是"没做"，而是**运行时条件跳过**：设好 `IW_WHISPER_CLI` 与 `IW_WHISPER_MODEL`
后同一条命令就会真的跑模型并断言非空文本（见 §4）。跳过时测试**仍然通过**，并在
`--nocapture` 下打印明确提示，不用 `#[ignore]` 藏起来。

---

## 2. 契约（`src/lib.rs`）

```rust
AsrRequest {
    binary: PathBuf,   // whisper-cli.exe 绝对路径（sidecar 解析后传入）
    model: PathBuf,    // ggml-*.bin 绝对路径
    audio: PathBuf,    // 音频文件
    language: String,  // 空串回落 "zh"
    timeout: Duration, // 子进程预算，默认 1800s（对齐 Python）
}
transcribe(&AsrRequest) -> Result<Transcript, AsrError>
```

* 命令形状固定为 `-m <model> -f <audio> -l <lang> -otxt -of <scratch>/transcript`，
  输出从 `<scratch>/transcript.txt` 读回；`-otxt` 而非 `--output-json`——JSON 字段集
  在 whisper.cpp 各版本间漂移，而核心 MVP 只需要纯文本。
* 参数通过 `Command::args()` 逐个传递（Windows 引号由 std 处理），不拼命令行字符串。
  已验证含空格与中文的 `-m` / `-f` 路径可用（见测试 `supports_paths_with_spaces_and_cjk_characters`）。
* stderr/stdout 由**独立线程**实时排空，各只保留 ≤ 1 KB 摘录（`EXCERPT_LIMIT`），
  其余读掉即丢弃。这样既不会因子进程写满 64 KiB 管道而互锁，也不会把整段日志塞进错误值。
  错误值的 `detail` 恒为短句，stderr 摘录只放在 `AsrError::process` 里。
* 超时：`Child::try_wait` 每 25 ms 轮询，超时即 `kill()` 再 `wait()` 回收；`ProcessOutcome`
  始终带真实 `ExitStatus`，`elapsed` 在子进程退出那一刻取值（不含读线程 join）。
* 输出读取：严格 UTF-8 + 去 BOM + `\r\n` 归一 + 逐行 trim + 丢空行。**非 UTF-8 直接失败**，
  不落库乱码。
* 临时目录：`<scratch_root>/infoworld-asr-*`（`TempDir`，drop 即删）；`scratch_root` 默认
  `%TEMP%`，可用 `set_scratch_root()` 覆盖（见 §6）。

### 错误码映射表

稳定码只有 3 个，与 Python `src/infoworld/parsing/asr.py` 完全一致（`transcription_unavailable` /
`asr_failed` / `asr_no_text`）；`reason` 是新增的**稳定子原因**，只用于日志与测试，不改变码集合。

| 场景 | `code` | `reason` | 子进程 |
| --- | --- | --- | --- |
| binary 路径不是文件 | `transcription_unavailable` | `binary_missing` | 未启动 |
| 模型路径不是文件 | `transcription_unavailable` | `model_missing` | 未启动 |
| 音频路径不是文件 | `asr_failed` | `audio_missing` | 未启动 |
| scratch 根目录/临时目录建不出来 | `asr_failed` | `temp_dir_failed` | 未启动 |
| 进程启动失败（权限、exe 损坏等） | `transcription_unavailable` | `spawn_failed` | 未启动 |
| 超过 `timeout` | `asr_failed` | `timeout` | 已启动，已 kill + reap |
| 退出码非 0 | `asr_failed` | `exit_status` | 已启动 |
| 退出 0 但没写 `<prefix>.txt` | `asr_no_text` | `output_missing` | 已启动 |
| `<prefix>.txt` 读失败（非 NotFound） | `asr_failed` | `output_unreadable` | 已启动 |
| `<prefix>.txt` 不是 UTF-8 | `asr_failed` | `output_not_utf8` | 已启动 |
| 清洗后文本为空 | `asr_no_text` | `empty_text` | 已启动 |

**与 Python 现状的一处差异（需在移植时统一）**：Python 把"读输出文件失败（含文件不存在）"
映射为 `asr_failed`；本 spike 按 S4 契约把"退出 0 且无输出文件"映射为 `asr_no_text`
（引擎正常结束但没产出文本），只有真正的 IO 错误才留在 `asr_failed`。
建议 M2 移植时以本表为准，并回头把 Python 的 `asr_failed` 收窄。

`AsrError::process == None` 恒表示"一个进程都没起"，`Some(..)` 表示起过进程
（带 argv、streams、elapsed、timed_out）——测试据此断言 preflight 失败不触碰磁盘/进程。

---

## 3. 测试覆盖点（`cargo test`）

单元测试（`src/lib.rs`，纯函数）：

| 测试 | 证明 |
| --- | --- |
| `default_request_mirrors_the_python_defaults` | 默认 `zh` / 1800s 与 Python 对齐 |
| `blank_language_falls_back_to_zh` | 空/空白 language 回落 `zh`，不会传空 `-l` |
| `arguments_keep_the_documented_shape` | argv 九项的**顺序与内容**固定 |
| `clean_text_normalises_whisper_output` | CRLF、行首尾空白、空行、BOM 归一 |
| `truncation_respects_char_boundaries` | 1 KB 截断不切碎 UTF-8 多字节字符 |

集成测试（`tests/contract.rs`，用批处理 stub 冒充 `whisper-cli`）：

| 测试 | 证明 |
| --- | --- |
| `reads_back_the_utf8_transcript` | 中文多行样张按 UTF-8 读回、行序不变；stderr 被捕获 |
| `forwards_exactly_the_documented_arguments` | stub 落盘的 argv 与适配器自述 argv 逐项相同；`-of` 前缀名为 `transcript`，读回 `<prefix>.txt` |
| `exit_code_three_maps_to_asr_failed` | 退出码 3 → `asr_failed/exit_status`；2 KB stderr 被截到 ≤1 KB 且**不进 `detail`** |
| `missing_transcript_file_maps_to_asr_no_text` | 退出 0 无文件 → `asr_no_text/output_missing` |
| `empty_transcript_maps_to_asr_no_text` | 0 字节输出 → `asr_no_text/empty_text` |
| `whitespace_only_transcript_maps_to_asr_no_text` | 只有空白 → 同上 |
| `missing_binary_maps_to_transcription_unavailable` | 路径不存在 → `transcription_unavailable`，且未起进程 |
| `missing_model_maps_to_transcription_unavailable` | 同上（模型） |
| `missing_audio_maps_to_asr_failed` | 音频缺失 → `asr_failed/audio_missing`，未起进程 |
| `timeout_kills_the_child_and_reports_asr_failed` | stub 睡 5 s、预算 300 ms：`asr_failed/timeout`；`started.txt` 在、`finished.txt` 不在；`elapsed` < 2 s；子进程可回收 |
| `run_with_timeout_kills_and_reaps` | 直接验证 kill 后 `wait()` 拿到真实 `ExitStatus`（非成功） |
| `chatty_child_does_not_deadlock_the_pipes` | stdout/stderr 各写 100 KiB 仍正常返回，证明边跑边排空 |
| `supports_paths_with_spaces_and_cjk_characters` | `-m`/`-f` 含空格与中文的参数转发正确 |
| `gbk_transcript_fails_loudly_instead_of_storing_mojibake` | GBK 字节输出 → `asr_failed/output_not_utf8`，不落乱码 |
| `real_transcription_when_configured` | 条件执行：两条环境变量都指向真实文件时跑真模型并断言非空文本；否则打印未验证提示并通过 |

stub 的产物全部落在 `target/test-scratch/` 下的临时目录，测试结束即删；脚本本身 ASCII-only
（`cmd.exe` 按控制台代码页解析批处理，中文会变 GBK 字节而污染样张），中文用 `copy /b` 原样搬运。

---

## 4. 真实转写：为什么未验证、怎么复跑

**原因**：本机 `whisper-cli` 不在 PATH，`.venv` 里也没有；任务明确禁止下载模型（75 MiB–2.9 GiB）
与安装 whisper-cli。因此**模型推理质量、真实中文识别效果、真实退出码与耗时均未验证**。
契约层的全部行为已由 stub 在真实 `std::process` 路径上覆盖。

**复跑只需准备两条路径**：

1. `whisper-cli.exe`（whisper.cpp release 包，3–6 MB；或自行编译 `whisper.cpp`）
2. 一个 ggml 模型，推荐 `ggml-large-v3-turbo-q5_0.bin`（547 MiB）或 `ggml-small.bin`（466 MiB）
   来源：`https://huggingface.co/ggerganov/whisper.cpp`（MIT，模型卡给了 SHA1，可校验）

```powershell
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cd E:\Project\InfoWorld\spikes\s4-whisper-cli
$env:IW_WHISPER_CLI   = "E:\tools\whisper.cpp\whisper-cli.exe"
$env:IW_WHISPER_MODEL = "E:\models\ggml-small.bin"
cargo test real_transcription -- --nocapture
```

预期：`S4 real transcription: 已验证，N 个字符（耗时）：…`，且文本里能认出
"这是一段用于验证语音转写功能的中文测试音频…"。未设变量时的提示：

```
S4 real transcription: 未验证（环境缺 whisper-cli.exe 与 ggml 模型）。设置 IW_WHISPER_CLI 与
IW_WHISPER_MODEL 指向真实文件后复跑：cargo test real_transcription -- --nocapture
```

**样张**：`fixtures/speech_zh.wav` 是**真实语音合成**（不是静音兜底）——Windows
`System.Speech` + 内置 zh-CN 声音 `Microsoft Huihui Desktop`，10.92 s，PCM 16-bit 单声道
22.05 kHz，内容为"这是一段用于验证语音转写功能的中文测试音频。请确认转写结果中包含这句话。测试结束。"。
可用 `fixtures/make_speech.ps1` 重新生成；装不了中文声音的机器上用
`ffmpeg -f lavfi -i anullsrc=r=16000:cl=mono -t 10 -c:a pcm_s16le fixtures/speech_zh.wav`
兜底（此时识别结果应为空，只用于验证"空文本 → `asr_no_text`"这一条，不能验证识别质量）。

---

## 5. 本机环境发现（会影响后续实现，必须记录）

1. **`%TEMP%` 在当前沙箱里不可写**：本会话的 Windows 沙箱对 workspace 之外的目录创建返回
   `ACCESS_DENIED`（`%TEMP%` 与 `Documents` 都试过，`E:\Project\InfoWorld\...` 正常）。
   这既是测试必须用 `target/` 的原因，也是**产品层面**的输入：临时目录不能写死 `%TEMP%`，
   必须可配置（`set_scratch_root`；正式实现从配置传入，建议 `<data>\tmp`）。
   在不受限机器上默认值仍是 `%TEMP%`。
2. **批处理 stub 的坑**（都已修，写进测试文件注释）：
   * 用 `%~dp0` 取脚本目录不可靠：经 `cmd /c` 拉起时至少出现过一次解析为空串，
     stub 把 argv 报告写进了进程工作目录，`copy` 于是按相对路径找不到 payload
     （表现为"退出 0 但没生成 transcript"）。现在 payload/argv/marker 路径由测试
     **烘成绝对路径**写进脚本，不再依赖 `%~dp0`。
   * 脚本统一 CRLF 是**防御性**做法：`cmd.exe` 按字节偏移定位 `goto` 标签，混用换行
     属已知隐患（本次单独做了混用试验，仍能正常解析——所以没把它当作根因，但也没必要冒险）。
   * 批处理里的中文字面量会按控制台代码页（GBK）写进文件，进而污染样张；stub 保持
     ASCII-only，中文一律由测试以 UTF-8 写入后用 `copy /b` 原样搬运。
3. **kill 只终止直接子进程**：stub 里的 `ping` 是孙进程，`TerminateProcess(cmd.exe)` 之后
   孙进程仍持有继承来的管道写端，读线程要等它退出（约 5 s），所以超时测试的端到端耗时
   约 5 s（`elapsed` 仍为 ~300 ms，见 `ProcessOutcome`）。真实 `whisper-cli.exe` 不派生
   子进程，不受影响；**包装脚本/bat 形式的 sidecar 会踩到**——正式实现建议
   `AssignProcessToJobObject`（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）或干脆只接受 `.exe`。

---

## 6. Tauri sidecar 分发要点（与 §16 对齐）

* **打包**：`bundle.externalBin = ["binaries/whisper-cli"]`，源文件名必须带
  `-$TARGET_TRIPLE`（`x86_64-pc-windows-msvc`），Tauri 打包时去掉后缀，最终落在安装根；
  运行时用 `app.shell().sidecar("whisper-cli")`（需 `tauri-plugin-shell` 初始化）。
* **不要**把 sidecar 路径写死成 `resource_dir()/whisper-cli.exe`：`externalBin` 与
  `resources` 的落点不同——`externalBin` 在安装根，`pdfium.dll` 这类才用
  `resource_dir()`（§16.4）。契约层只接收绝对路径，解析责任在 `iw-core`/Tauri 层。
* **模型不打包**：放 `<data>/models/whisper/ggml-*.bin`（`%USERPROFILE%\.infoworld\...`，
  不随安装目录移动）。三条获取策略见 §15.2：用户指定路径 / 应用内下载（固定 URL + SHA1 +
  临时文件 + 原子改名，可取消续传）/ 离线导入。
* **参数与超时由 `iw-parsing` 拼**（§16.4），不要散落在 Tauri 命令里；本 spike 的
  `build_arguments` 就是这份形状的参考实现。
* **无控制台闪窗**：`CREATE_NO_WINDOW`（Python 现状同款），已封在 `hide_window`。
* **scratch 放 `<data>/tmp`**（而非 `%TEMP%`）：磁盘配额可控、清理策略明确，也绕开上面
  §5.1 那类"临时目录不可写"的企业策略。

---

## 7. 风险清单

| 风险 | 评估 | 缓解 |
| --- | --- | --- |
| `-otxt` / `-of` / `-m` / `-l` 短参数兼容性 | 中：whisper.cpp 上游近年保持短参数，但曾调整过参数名与默认值（如 `-of` 语义、新 `-oj`） | 只依赖 argv 形状 + 退出码；启动失败即 `asr_failed`，把 stderr 摘录带进日志；M2 前用钉死的 release tag 实测 |
| 输出编码 GBK / UTF-8 | 低（已验证）：`-otxt` 由引擎按 UTF-8 写文件，适配器严格 UTF-8；非 UTF-8 直接 `asr_failed/output_not_utf8` 而不是落乱码 | 保持严格；**不要**加"猜编码"逻辑；控制台 stderr 是 GBK，仅作 lossy 诊断 |
| 超时与僵尸进程 | 中：`kill()` 只杀直接子进程；孙进程会拖住管道读线程（见 §5.3）。Windows 无僵尸进程概念，`wait()` 已回收句柄 | 生产只用 `.exe`；或加 Job Object 杀进程树；超时预算按"音频时长 × 系数 + 冷启动"设，默认 1800 s 偏保守 |
| 模型体积与下载 | 高（产品侧）：75 MiB–2.9 GiB，不能进安装包；MIT 许可可再分发但要校验 | 固定 URL + SHA1 + 断点续传 + 原子改名；缓存到 `<data>/models/whisper/`；下载失败不影响主流程（`transcription_unavailable`，原件保留） |
| 中文路径 / 只读目录 | 中：已验证含空格与中文的 `-m`/`-f` 可用；但 `-of` 前缀建议留在 ASCII scratch 目录，避开引擎窄字符路径差异 | scratch 目录用 ASCII 前缀；`<data>` 若含中文，仅作 audio/模型来源 |
| 空模型（0 字节） | 低：契约只检查存在性，0 字节模型会在引擎内失败 → `asr_failed`，不会误报 `transcription_unavailable` | 如需更早发现，M2 加最小体积/魔数检查 |
| `-l auto` vs `-l zh` | 低：中文短音频用 `auto` 容易识别成英文 | 显式传语言，空值回落 `zh` |

---

## 8. 复跑命令

```powershell
$env:CARGO_HOME="E:\Project\InfoWorld-toolchain\cargo"
$env:RUSTUP_HOME="E:\Project\InfoWorld-toolchain\rustup"
$env:PATH="E:\Project\InfoWorld-toolchain\cargo\bin;$env:PATH"

cd E:\Project\InfoWorld\spikes\s4-whisper-cli
cargo test                                                    # 20 passed（5 单元 + 15 集成）
cargo test -- --nocapture                                     # 看"未验证"提示与诊断
cargo clippy --all-targets -- -D warnings                     # 干净
```

## 9. 文件清单

| 文件 | 作用 |
| --- | --- |
| `Cargo.toml` | 独立 workspace（空 `[workspace]`）、显式依赖版本（仅 `tempfile = "3"`） |
| `src/lib.rs` | 契约层：`AsrRequest`/`transcribe`/`run_with_timeout`/错误码与原因、`set_scratch_root` |
| `tests/contract.rs` | 15 个集成测试 + 批处理 stub 生成器 + 条件式真实转写 |
| `fixtures/speech_zh.wav` | 10.92 s 中文 TTS 样张（System.Speech，Huihui zh-CN） |
| `fixtures/make_speech.ps1` | 样张再生成脚本（含无中文声音时的 ffmpeg 兜底说明） |
| `README.md` | 本文件 |

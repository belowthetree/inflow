# 第八轮审查记录：Rust 重写 M0（基础设施）+ M0.5（技术验证）

> 对应方案：[`rust-core-rewrite-plan.md`](rust-core-rewrite-plan.md) §8 M0 / M0.5、§9 不变量、附录 A
> 当前状态文档：[`modules/rust-workspace.md`](modules/rust-workspace.md)
> 日期：2026-11-28　｜　范围：`Cargo.toml`、`scripts/`、`crates/iw-domain/`、`crates/iw-testkit/`、`spikes/s1-*`…`spikes/s7-*`

## 1. 本轮交付

本轮把方案从「草案」推进到「M0 + M0.5 已交付」，Python 核心未改动（`src/`、`tests/` 零 diff），Python 仍是唯一可运行实现。

| 交付 | 内容 |
| --- | --- |
| M0 工作区 | 根 `Cargo.toml`（虚拟 workspace、`members = ["crates/*"]`、`exclude = ["desktop/src-tauri", "spikes/*"]`、`[workspace.dependencies]`、release profile）、`rust-toolchain.toml`（`stable`）、`rustfmt.toml`、`clippy.toml`、`scripts/check.ps1` + `scripts/check.cmd`、`.gitignore` |
| M0 `iw-domain` | `ErrorCode`（94 个稳定码，宏保证 `ALL`/`as_str`/serde 三者同源）+ `IwError`（结构体，`Clone`、无 source 链、`{"code","message","details"}`）+ `Result`；10 个枚举（`JobStatus::TERMINAL/ACTIVE` 等）；10 个 ID 类型（裸 UUID v7 + `ses_`/`run-` 前缀）；33 个上限常量；13 个校验函数；`ERROR_CODES.md` 生成器（`tools/scan_codes.py`、`gen_error_codes.py`） |
| M0 `iw-testkit` | `TempDataDir`、`with_temp_dir`、`EnvVarGuard`；不依赖 `iw-domain`（避免 M1 起成环） |
| M0.5 七个验证 | `spikes/s1-pdfium`、`s2-winrt-ocr`、`s3-office`、`s4-whisper-cli`、`s5-rmcp`、`s6-fts5`、`s7-ts-rs`，结论与移植要求已写进方案附录 A |

任务分派：主代理先定稿跨 crate 契约（错误形状、码表、ID 前缀、上限出处、依赖方向）并写死根工作区文件，再按文件所有权并行派发 8 个子代理（1 个 M0 + 7 个 spike），互不重叠；全部完成后由主代理逐项复核真实 diff、重跑全部命令。

## 2. 审查发现与处理

审查先看真实改动（`git status` / 逐文件读），再重跑命令，不看子代理自述。

| # | 发现 | 处理 |
| --- | --- | --- |
| 1 | 根 `Cargo.toml` 带 2 条 cargo manifest 警告：`authors` 无人继承、`rusqlite` 提前列进 `[workspace.dependencies]` 但无成员使用（`unused_workspace_dependencies`）。这类警告**不会**被 clippy `-D warnings` 拦下，容易长期残留 | 主代理直接删掉 `authors` 与 `rusqlite`，并在注释里写明「M1 的 `iw-storage` 落地时加回」，同时把已验证的 `rusqlite 0.43 bundled` 记录到方案 §8.7 |
| 2 | `validate::ensure_utc` 只接受 `DateTime<FixedOffset>`，M1+ 手里全是 `DateTime<Utc>` 时每次都要先 `.fixed_offset()` | 主代理改成 `ensure_utc<Tz: TimeZone>(DateTime<Tz>)`，并补一条「传入 Utc 保持原值」的测试 |
| 3 | `scripts/check.ps1` 在本机跑不起来：默认执行策略拒绝未签名 `.ps1`（`PSSecurityException`）。方案要求 `cargo fmt/clippy/test` 是可执行门禁，门禁本身跑不起来等于没有 | 新增 `scripts/check.cmd`，用 `-ExecutionPolicy Bypass` 只对本次进程放行，不改系统设置；已验证端到端可跑 |
| 4 | 复核 `test` 时撞到 `iw-domain` 2 个测试失败（`normalize_object_key`），原因是我在子代理仍在改写文件时跑测试，拿到的是中间态 | 重跑即 105 通过；实现本身正确。记录为流程教训：审查必须等子代理报完成后再跑，否则会误判 |
| 5 | `spikes/s4-whisper-cli` 的 stub 测试把 argv 写到了仓库根的 `argv.txt` | 子代理已自行清理。最终 `git status` 无该文件；仍要求后续 spike 的临时产物落在 `target/` 或临时目录 |
| 6 | 子代理（S4）报告与 Python 现状有一处行为差异：「退出 0 但没有输出文件」Python 记 `asr_failed`，spike 定为 `asr_no_text` | 接受该差异（更精确，且两个码都在稳定集合内），写入附录 A-S4 作为 M3 的契约基准，并要求 M3 同步更新 `docs/modules/parsing.md` |
| 7 | S3 发现 `pptx 0.1.0` 只暴露 `has_table: bool`，读不到表格文字——直接采用会造成相对 Python 的**能力回退** | 接受「换方案」结论：PPTX 用手写 `zip` + `quick-xml`，并已连带修正方案 §8 M3 的排期口径 |
| 8 | S6 发现 `trigram` 对 **2 字中文查询恒返回 0 行**（静默失败），而 2 字词是中文最常见查询形态 | 结论改为「`trigram` + 查询 < 3 字退回原表 LIKE」的混合策略，并连带修正方案 §6、§8 M1；另外记录「LIKE 加 `ESCAPE` 会让 trigram 的 LIKE 优化失效（2.85 ms → 23.8 ms）」 |

边界合规：8 个子代理全部只在自己目录内新增文件；`src/`、`tests/`、`desktop/`、`docs/` 零改动；`git diff` 仅 3 个跟踪文件（`.gitignore`、`docs/README.md`、`docs/rust-core-rewrite-plan.md`），其余为新增未跟踪文件。

## 3. 验证结果（主代理亲自重跑）

| 命令 | 结果 |
| --- | --- |
| `scripts\check.cmd`（rustfmt + clippy + workspace test） | **通过**：rustfmt 无差异；`cargo clippy --workspace --all-targets -- -D warnings` 0 警告；`cargo test --workspace` **113 passed / 0 failed**（`iw-domain` 105、`iw-testkit` 8），manifest 0 警告 |
| `spikes/s1-pdfium`：`cargo test` | 4 passed / 0 failed（clippy 0） |
| `spikes/s2-winrt-ocr`：`cargo test` | 3 + 6 passed / 0 failed（clippy 0） |
| `spikes/s3-office`：`cargo test` | 4 + 6 + 4 passed / 0 failed（clippy 0） |
| `spikes/s4-whisper-cli`：`cargo test` | 5 + 15 passed / 0 failed（clippy 0）；真实转写按运行时条件跳过 |
| `spikes/s5-rmcp`：`cargo test` | 8 passed / 0 failed（clippy 0） |
| `spikes/s6-fts5`：`cargo test` | 7 + 13 passed / 0 failed（clippy 0） |
| `spikes/s7-ts-rs`：`cargo test` + `tsc -p tsconfig.json` | 6 passed / 0 failed，`tsc` exit 0（clippy 0） |
| `.venv\Scripts\python.exe -m pytest -q` | **1162 passed**（Python 侧零改动，作为回归基线） |

## 4. 已知限制与未验证项

- **S4 真实转写未验证**：本机没有 `whisper-cli.exe` 与 ggml 模型。契约层（参数、输出清洗、超时杀进程、错误码）已用 stub + 真实 TTS 样张覆盖；真实转写复跑命令写在附录 A。
- **M0 只到领域层**：`Item`/`Source`/`Document`/`SearchFilters` 等领域值对象尚未移植（随 M1/M4）；`ErrorCode` 里多数变体在 M1–M7 前无使用者。
- **平台能力未落地**：`SecretStore`/`DirAcl`/`OcrEngine` 三个 trait（§4.3 B 方案）还没有 trait 定义与实现，M1/M3 才写；本轮只验证了 WinRT OCR 的可行性。
- **S6 数据的时效性**：语料是从 `docs/` 现场抽取的 472 段（指纹 `4d760ab1638b55dc`），本轮改文档后指纹已变，数字不可原样复现；结论（trigram 覆盖 ≥3 字、2 字为 0、LIKE 兜底等价现状）不依赖具体语料，但重新评测要按新指纹重跑。
- **spike 样张的许可与体积**：`spikes/**` 共约 1.3 MB 样张（含一个英文第三方规格 PDF、一段 TTS WAV、9 个 Office 样张），仅作验证用，M8 随目录删除；`pdfium.dll` 已被 `.gitignore` 排除。
- **未做**：CI 配置、`cargo doc`、往届 Python 模块文档的 Rust 改写（M8 统一处理）、`desktop/src-tauri` 并入 workspace（M7）。

## 5. 下一步（M1 入口条件）

进入 M1「存储与领域」前，方案 §8 M0.5 的退出条件已满足（七项全部有结论，S3/S5/S7 均已按结论改写方案）。M1 的固定输入：

1. `[workspace.dependencies]` 加回 `rusqlite = { version = "0.43", features = ["bundled"] }`，由 `iw-storage` 使用。
2. 用 `iw-domain` 的错误/ID/上限/校验，不自建第二套；`iw-storage` 以 `-dev` 依赖 `iw-testkit`。
3. FTS5 按附录 A-S6 的 DDL 与「< 3 字走原表 LIKE、LIKE 不加 ESCAPE」规则实现；索引体积按原文 4× 预留。
4. 平台能力按 §4.3 抽 `SecretStore`/`DirAcl` trait（Windows 唯一真实实现），非 Windows 返回 `secret_not_supported`。
5. 每个里程碑收工跑 `scripts\check.cmd`，并把结论写回 `docs/modules/rust-workspace.md` 或新建对应 crate 文档。

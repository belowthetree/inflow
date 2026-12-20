<div align="center">

<img src="desktop/src-tauri/icons/128x128@2x.png" width="80" height="80" alt="inflow" />

<h1>inflow</h1>

<p><strong>A local-first personal multimodal information hub and AI workspace for Windows &amp; macOS.</strong></p>

<p>
Powered by a single in-process Rust core (<code>inflow-core</code>) unifying the Tauri 2 desktop workbench,<br />
CLI, and MCP server over local SQLite — no external runtime or sidecar daemon.
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react&logoColor=black" alt="React 19" />
  <img src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL + FTS5" />
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon-000000?style=flat-square&logo=apple&logoColor=white" alt="macOS Apple Silicon" />
  <a href="https://github.com/belowthetree/inflow/releases"><img src="https://img.shields.io/github/v/release/belowthetree/inflow?display_name=tag&style=flat-square&label=Release&color=0F172A" alt="GitHub Release" /></a>
</p>

<p>
  <a href="./README.md">简体中文</a> · <strong>English</strong>
</p>

<p>
  <a href="#key-features">Features</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#cli-and-mcp">CLI &amp; MCP</a> ·
  <a href="#privacy-and-data-storage">Privacy</a> ·
  <a href="#project-structure">Structure</a> ·
  <a href="#documentation-and-status">Docs &amp; Status</a>
</p>

</div>

<div align="center">
  <img src="docs/assets/poster-en.jpg" alt="inflow Warm Mist workspace, quick search and quick capture poster" />
</div>

---

## Key Features

- **Search-First Unified Bar & Desktop Workbench**
  Features a flat, minimalist dual-theme UI ("Warm Mist" light / "Graphite" dark), with transparent in-app and floating-icon backgrounds by default plus six choices (Transparent / Ink / Blue / Green / Red / White), and a 5-page first-run onboarding guide (including model API and runtime dependency downloads). A centered 4-mode input bar (`Auto` / `Search` / `Capture` / `Password`) handles smart routing, password-candidate confirmation dialogs, and non-intrusive capture toast feedback. Typing triggers instant hybrid recall (FTS5 + vector + semantic entities); pressing `Enter` launches Perplexity-style grounded AI synthesis with inline citations and dual-track rich views, alongside a collapsible history drawer, an `Alt+Space` (`Option+Space` on macOS) global quick-search & capture overlay, keyboard navigation, card right-click quick actions, a floating drag-and-drop tile, and a multi-format preview modal (`inflow-asset://` thumbnails, audio/video, PDF with macOS `WKWebView` fallback, 3D snapshots, inline folder expansion, and on-demand secret reveal).

- **Global Quick Capture (On by Default)**
  Three cross-platform capture channels work out of the box, each independently configurable under **Settings → Capture & Integrations**:
  - **Global Selection Capsule**: Highlighting text anywhere pops a non-activating floating pill near the cursor (`Save to inflow` / `Save Webpage`, plus `Local only` and `Disable in this app`), backed by a terminal blacklist, password-field avoidance, in-memory-only full text buffering, and `Alt+Shift+S` (`Option+Shift+S` on macOS) hotkey capture.
  - **Zero-Build MV3 Browser Clipper**: Chromium and Firefox extensions ([`extensions/browser-clipper/`](extensions/browser-clipper/README.md)) capture right-clicked images, selected text, or the active page with browser cookies/referer and automatic canvas rasterization of AVIF/SVG to PNG. Connects to the running desktop app via `inflow native-host` over HMAC-authenticated `IFW1` loopback IPC, or writes directly via `IwCore` when offline without spawning background workers.
  - **OS Context Menu ("Save to inflow")**: Adds native integration for single/multi-selected files, folders, and folder backgrounds in Windows Explorer (with NSIS/WiX uninstall cleanup), plus macOS `NSServices` and optional Finder Quick Actions (`.workflow`, guarded against `/Volumes/` and `/AppTranslocation/`).

- **Multi-Modal Parsing, Webpage Fetching & Pure-Rust 3D Snapshots**
  Extracts and indexes text, Markdown, JSON, HTML, PDFs (text layer + Windows OCR / macOS Apple Vision OCR), Office documents (DOCX, XLSX, PPTX), image OCR, and audio/video transcripts (`whisper-cli` + `ffmpeg`; macOS releases bundle static Metal `whisper-cli`). Supports automatic link detection and SSRF/DNS-rebinding-protected webpage fetching (with optional DeepSeek web fetch config). Includes a pure Safe Rust 3D parser and built-in 2× SSAA CPU software rasterizer to render studio preview snapshots for `.fbx`, `.glb`, `.gltf`, `.obj`, `.stl`, and `.3mf` models with zero external 3D runtime dependencies.

- **Hybrid RAG, Pipelines & Persistent Memory**
  Ships with in-process ONNX embeddings (`bge-small-zh-v1.5`, `bge-m3`, `all-MiniLM-L6-v2` — **optional DirectML GPU acceleration on Windows; CPU on macOS and fallback**), an offline hash fallback, and Ollama / OpenAI-compatible providers (with per-provider reasoning effort controls). A durable SQLite job queue drives a configurable five-stage pipeline (semantic classification → dynamic relations → narrative synthesis → entity vector indexing → folder synthesis, with stage-checkpoint resume and strict schema validation) alongside user-controllable persistent memory.

- **Power-Aware Live File Watching**
  Uses `notify` native backends (Windows `ReadDirectoryChangesW` / macOS `FSEvents`, preserving macOS filename case sensitivity while filtering OS noise and bundle directories) with handle coalescing, adaptive debouncing, Windows OneDrive placeholder protection, Win32 EcoQoS / macOS `IOKit` native power events, and AC/Battery/Eco profiles. Sync is strictly non-destructive: deleting or moving files on disk marks items `missing` without erasing captured knowledge.

- **Signed In-App Auto-Updates**
  Built-in `inflow-updater` integrates with GitHub Releases using offline Ed25519-signed `update-manifest.json` and SHA-256 verification across `stable` and `prerelease` channels, supporting atomic replacement and rollback for Windows NSIS / MSI / portable (`inflow-win64`) and macOS `arm64` `.app.tar.gz` bundles.

- **Scriptable CLI & Least-Privilege MCP Server**
  A single `inflow` binary provides structured `--json` envelopes and deterministic exit codes (`0–5`), the hidden `inflow native-host` subcommand for browser extensions, and a built-in `stdio` MCP server (`19` tools: 15 info + 4 read-only memory). The MCP server is read-only by default and requires explicit opt-in flags or environment grants for asking, writing, LLM generation, and memory access.

- **Local-First Privacy & Security**
  Stores data in SQLite WAL and a SHA-256 content-addressed object store inside a locked-down directory (Windows ACLs for current user + `SYSTEM` / macOS POSIX `0700` dirs and `0600` files). Provider API keys and password-vault entries are sealed via Windows DPAPI (`CurrentUser`) or macOS login Keychain KEK + `ring` AES-256-GCM envelope encryption; `private` items and raw secret values never leave the device.

- **Full-Stack Localization (`English` / `简体中文`)**
  Ships with English (`en`) and Simplified Chinese (`zh-CN`), defaulting to `Follow system` (any `zh-*` tag resolves to `zh-CN`; everything else falls back to `en`). Includes live switching in **Settings → General** (and the onboarding welcome screen) across all four desktop windows, system tray, macOS menu bar, file pickers, OS context menus, MV3 browser clipper (`_locales`), Windows NSIS / macOS `.lproj` installers, and the `inflow` CLI (`--lang` / `INFOWORLD_LANG`), plus per-library AI output language settings (`Follow content` / `Follow interface` / `zh-CN` / `en`).

---

## Architecture

The desktop app, CLI (including `native-host`), and MCP server share one in-process Rust use-case facade, `IwCore` (`crates/inflow-core`). Validation, permissions, transactional indexing, and background orchestration live in a single core, while `ts-rs` generates TypeScript bindings directly from `crates/inflow-core/src/dto.rs`.

```mermaid
flowchart LR
  Desktop["Desktop UI (Tauri 2 + React)"] --> Core
  BrowserExt["Browser Extension (MV3)"] -. "native-host / IFW1" .-> CLI
  CLI["CLI (inflow)"] --> Core
  MCP["MCP Server (rmcp stdio)"] --> Core
  Core["inflow-core (In-Process Rust Facade)"]
  Core --> Store["SQLite WAL + FTS5 & Object Store"]
  Core --> Vault["DPAPI / Keychain Vault (secrets.json)"]
  Core --> Engine["Parsing · 3D · Watch · Jobs · Pipeline · Updater"]
  Core --> AI["Hybrid RAG & Agent (ONNX / Ollama / OpenAI)"]
```

---

## Quick Start

### Download & Install (Recommended)

Prebuilt binaries are published on [GitHub Releases](https://github.com/belowthetree/inflow/releases) (see [CHANGELOG.md](CHANGELOG.md) for release notes):

- **Windows x64**: NSIS installer (`inflow_<version>_x64-setup.exe`), MSI installer (`inflow_<version>_x64_en-US.msi`), or portable archive (`inflow_<version>_x64_portable.zip`).
- **macOS Apple Silicon (`arm64`)**: Disk image (`inflow_<version>_aarch64.dmg`) or app archive (`inflow_<version>_aarch64.app.tar.gz`, also used for in-app auto-updates).
- **Browser Clipper Extensions**: `inflow-browser-clipper-<version>-chromium.zip` and `inflow-browser-clipper-<version>-firefox.zip` (install instructions in [`extensions/browser-clipper/README.md`](extensions/browser-clipper/README.md)).
- **Update Manifest**: `update-manifest.json` and `update-manifest.json.sig`.

> [!NOTE]
> - **Windows**: Installers and portable builds are currently unsigned. If SmartScreen shows "Unknown publisher", click **More info → Run anyway** or extract the portable zip.
> - **macOS (Apple Silicon · macOS 14+)**: App bundles are currently ad-hoc signed without Apple notarization. On first launch, allow via **System Settings → Privacy & Security → Open Anyway**, or run `xattr -dr com.apple.quarantine /Applications/inflow.app` after copying to `/Applications`.

### Build Prerequisites

- **OS**: Windows 10 / 11 (x64) or macOS 14+ (Apple Silicon / `arm64`)
- **Node.js**: `20.19+`
- **Rust**: `stable` (Windows MSVC + C++ Build Tools; macOS Xcode Command Line Tools + `aarch64-apple-darwin` target)

> On Windows, toolchain discovery never mutates your system `PATH`: scripts use `cargo` on `PATH`, or automatically pick up a standalone toolchain via `INFOWORLD_TOOLCHAIN` or a sibling `..\InfoWorld-toolchain` directory.

### Windows Entrypoint Commands (Recommended)

Use `run.bat` and `build.bat` at the repository root for everyday development, verification, and packaging:

| Command | Purpose |
| --- | --- |
| `run.bat` / `run.bat app` | Fast-launch the Tauri desktop app (reuses a fresh debug binary; rebuilds automatically when sources change) |
| `run.bat dev` | Full Tauri dev mode via `npm run tauri:dev` with Rust source watching |
| `run.bat browser` | Browser mock preview at `http://127.0.0.1:1420` (floating tile at `/floating.html`, quick search at `/quick-search.html`, in-memory non-persistent store) |
| `run.bat check` | Full verification gate: Rust workspace (`fmt` / `clippy` / `test`) + `desktop/src-tauri` (`fmt` / `clippy` / `test`) + i18n static guard & extension tests + frontend `npm test` and `typecheck` |
| `run.bat build` | Stages native resources and builds NSIS / MSI installers via `npm run tauri:build` |
| `build.bat` / `build.bat full` | Builds NSIS + MSI installers and packages a portable zip (set `NO_OPEN=1` to skip opening the output folder) |
| `build.bat installer` | Builds NSIS and MSI installers only |
| `build.bat portable` | Repackages the portable zip from existing release artifacts without recompiling |

### macOS Entrypoint Commands (Recommended)

Use `run.sh` (Terminal) and `run.command` (double-click in Finder) at the repository root for everyday development, verification, and packaging — mirroring Windows `run.bat` and automatically discovering Homebrew, Cargo, Node version managers, and `/usr/sbin`:

| Command | Purpose |
| --- | --- |
| `./run.sh` / `./run.sh app` or double-click `run.command` | Fast-launch the Tauri desktop app (reuses a fresh debug binary; rebuilds automatically when sources change) |
| `./run.sh dev` | Full Tauri dev mode via `npm run tauri:dev` with Rust source watching |
| `./run.sh browser` | Browser mock preview at `http://127.0.0.1:1420` (floating tile at `/floating.html`, quick search at `/quick-search.html`, in-memory non-persistent store) |
| `./run.sh check` | Full verification gate: `scripts/check.sh` (provisions an isolated temporary keychain; runs Rust workspace + `desktop/src-tauri` + i18n static guard & extension tests) + frontend `npm test` and `typecheck` |
| `./run.sh build` | Stages native resources and builds macOS `.app` / `.dmg` via `npm run tauri:build` (requires `libpdfium.dylib` & static `whisper-cli`) |

```bash
# Or run Rust-only checks / app-only bundling directly:
bash ./scripts/check.sh
node scripts/prepare-tauri-bundle.mjs
cd desktop && npm run tauri build -- --bundles app
```

<details>
<summary>Manual Commands, DTO Codegen & Cross-Platform Release Native Inputs</summary>

#### Manual Checks & Builds (Windows PowerShell)

```powershell
# Optional: when using a standalone toolchain outside global PATH
$toolchain = (Resolve-Path '..\InfoWorld-toolchain').Path
$env:CARGO_HOME = "$toolchain\cargo"
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

# 1. Full repository gate (workspace + desktop/src-tauri fmt/clippy/test + check-i18n + extension tests)
cmd /c scripts\check.cmd

# 2. Frontend checks & production bundle
cd desktop
npm install
npm test
npm run typecheck
npm run check:i18n
npm run build
```

#### Regenerating TypeScript DTOs

`crates/inflow-core/src/dto.rs` is the single source of truth for desktop types exported to `desktop/src/bridge/generated/` (do not edit generated files by hand):

```powershell
cargo run -p inflow-core --bin export
```

#### Native Release Inputs (`whisper-cli` & PDFium)

GitHub Actions [`release.yml`](.github/workflows/release.yml) automatically stages pinned PDFium (`pypdfium2 5.15.2`, SHA-256 verified) and builds static `whisper.cpp v1.9.6` from source. For local release bundling:

- **Windows Audio/Video ASR**: Tauri `externalBin` requires a statically linked single-binary `whisper-cli.exe` placed at `desktop\src-tauri\binaries\whisper-cli-x86_64-pc-windows-msvc.exe` (or pointed to by `INFOWORLD_WHISPER_CLI`):

  ```bat
  cmake -S whisper.cpp -B build -G "NMake Makefiles" -DCMAKE_BUILD_TYPE=Release ^
    -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF
  cmake --build build --target whisper-cli
  ```

- **macOS Audio/Video ASR**: `prepare-tauri-bundle.mjs` expects a static Metal-embedded `desktop/src-tauri/binaries/whisper-cli-aarch64-apple-darwin` (`-DBUILD_SHARED_LIBS=OFF -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_ACCELERATE=ON -DGGML_OPENMP=OFF`) with no `/opt/homebrew` or `/usr/local` dylib dependencies.
- **PDF Parsing & Rendering**: Development builds expect `pdfium.dll` (Windows) / `libpdfium.dylib` (macOS) next to the binary or referenced via `IW_PDFIUM_DLL`.

</details>

---

## CLI and MCP

Run CLI commands from source with `cargo run -p inflow-cli -- ...` (or invoke `inflow` directly from an installed build):

```powershell
# Capture notes, local files, and URLs (`add-url` saves metadata only without fetching)
cargo run -p inflow-cli -- add-text "Q4 budget approved by finance" --title "Meeting Notes"
cargo run -p inflow-cli -- add "C:\path\to\example.pdf"
cargo run -p inflow-cli -- add-url "https://example.com/spec" --title "Reference Spec"

# Hybrid search, grounded Q&A, and entity vector search
cargo run -p inflow-cli -- search "budget approval" --mode hybrid --limit 5
cargo run -p inflow-cli -- ask "Who approved the Q4 budget?" --json
cargo run -p inflow-cli -- entities search --query "project review" --kind narrative

# Inspect and run background jobs or memory status (supports global `--lang system|zh-CN|en`)
cargo run -p inflow-cli -- jobs
cargo run -p inflow-cli -- process --lang en
cargo run -p inflow-cli -- memory status
```

The browser clipper invokes the hidden `inflow native-host` subcommand automatically over Chrome/Firefox Native Messaging.

### MCP Server (`stdio`)

The built-in MCP server starts **read-only by default** with `stdout` dedicated strictly to protocol frames. Grant additional capabilities explicitly via flags or environment variables:

```powershell
# Read-only info tools (default)
inflow mcp serve --stdio

# Opt in to write, Q&A, LLM synthesis, and persistent memory reads
inflow mcp serve --stdio --allow-write --allow-ask --allow-llm --allow-memory-read
```

<details>
<summary>MCP Client Configuration Example (JSON)</summary>

```json
{
  "mcpServers": {
    "inflow": {
      "command": "inflow",
      "args": [
        "mcp",
        "serve",
        "--stdio",
        "--allow-ask",
        "--allow-llm",
        "--allow-memory-read"
      ]
    }
  }
}
```

</details>

### Environment Variables

| Variable | Purpose |
| --- | --- |
| `INFOWORLD_DATA_DIR` | Overrides the active data directory (takes precedence over `bootstrap.json`) |
| `INFOWORLD_HOME` | Overrides the default root location (`%USERPROFILE%\.inflow` on Windows, `~/.inflow` on macOS) |
| `INFOWORLD_TOOLCHAIN` | Points to a standalone Rust toolchain root on Windows containing `cargo\bin\cargo.exe` |
| `INFOWORLD_MCP_ALLOW_WRITE` | Equivalent to `--allow-write` (`1` / `true` / `yes` / `on`) |
| `INFOWORLD_MCP_ALLOW_ASK` | Equivalent to `--allow-ask` |
| `INFOWORLD_MCP_ALLOW_LLM` | Equivalent to `--allow-llm` |
| `INFOWORLD_MCP_ALLOW_MEMORY_READ` | Equivalent to `--allow-memory-read` |
| `IW_PDFIUM_DLL` | Full path to a local `pdfium.dll` (Windows) or `libpdfium.dylib` (macOS) binary |
| `INFOWORLD_WHISPER_CLI` | Explicit path to the `whisper-cli` executable |
| `INFOWORLD_FFMPEG` | Explicit path to `ffmpeg` for audio/video resampling before ASR |
| `INFOWORLD_KEYCHAIN_PATH` | Isolated temporary Keychain path used on macOS during tests/CI (`scripts/check.sh`) |
| `INFOWORLD_LANG` | Overrides system UI locale detection for CLI and Desktop (`system` / `zh-CN` / `en`) |

---

## Privacy and Data Storage

- **Storage Layout & Resolution**: Data lives by default in `%USERPROFILE%\.inflow` (Windows) or `~/.inflow` (macOS) — containing `infoworld.db`, content-addressed `objects/`, encrypted `secrets.json`, and on-demand `models/` — protected by strict OS permissions (Windows user + `SYSTEM` ACLs; macOS POSIX `0700` directories and `0600` files). Resolution order: `--data-dir` → `INFOWORLD_DATA_DIR` → `bootstrap.json` under the default root → `INFOWORLD_HOME` or default home directory.
- **Per-Item `cloud_policy`**: Normal captures default to `cloud_allowed` to enable semantic pipeline processing and can be restricted to `local_only` at capture time (including the selection capsule and CLI `--cloud-policy local_only`) or in item details across Desktop, CLI, and MCP. Items with `security_level=private` are permanently locked to `local_only` and cannot be relaxed.
- **Zero-Leak Secrets**: Provider API keys and password-vault entries are sealed via Windows DPAPI (`CurrentUser`) or macOS login Keychain KEK + `ring` AES-256-GCM behind write-only secret APIs. Raw secret values never enter documents, chunks, vectors, prompts, logs, or outbound requests, and are revealed only on demand in the desktop detail modal.
- **Safe Data Directory Switching**: Changing the storage path in Settings verifies writability and updates `bootstrap.json` (effective on restart) without copying, overwriting, or deleting existing files. UI edits are locked whenever `--data-dir` or `INFOWORLD_DATA_DIR` is active.

---

## Project Structure

```text
crates/
  inflow-domain/     # Domain enums, IDs, stable error codes, limits, validation & redaction
  inflow-storage/    # SQLite WAL / FTS5 / vector store, object store, DPAPI / Keychain vault & ACLs
  inflow-core/       # Single IwCore facade, watch & power engine, IFW1 loopback IPC, ts-rs DTO export
  inflow-jobs/       # Durable job queue, leases, process lock & WorkerPool
  inflow-pipeline/   # 5-stage pipeline (classify / relations / narratives / entity index / folder)
  inflow-parsing/    # Multi-format parsing, Windows / Apple Vision OCR, whisper ASR & 3D snapshots
  inflow-rag/        # Built-in ONNX / hash / remote embeddings, RRF hybrid search & Q&A
  inflow-agent/      # Tool registry, risk policies, bounded tool loop, streaming & history
  inflow-memory/     # Persistent memory, behavior signals, demand boosting & maintenance
  inflow-updater/    # GitHub Releases updater engine with Ed25519 signature & SHA-256 checks
  inflow-cli/        # inflow binary: CLI subcommands, native-host bridge & rmcp stdio MCP server
  inflow-testkit/    # Isolated temporary data directories and integration test helpers
desktop/             # Tauri 2 + React 19 + TypeScript desktop shell (src-tauri workspace)
  src/bridge/generated/  # TypeScript bindings auto-generated from inflow-core
extensions/
  browser-clipper/   # Zero-build MV3 Chromium & Firefox extension + protocol tests
.github/workflows/   # Dual-platform GitHub Actions CI and multi-platform release pipelines
docs/                # Module docs, desktop IPC contract, design specs & poster assets
scripts/             # Cross-platform check scripts, bundle staging, portable packaging & poster renderer
CHANGELOG.md         # Version history consumed by the automated release pipeline
run.bat              # Windows unified dev entrypoint (app / dev / browser / check / build)
run.sh / run.command # macOS unified dev entrypoint (Terminal: run.sh, Finder double-click: run.command)
build.bat            # Windows unified packaging entrypoint (full / installer / portable)
```

---

## Documentation and Status

| Document | Scope |
| --- | --- |
| [`docs/README.md`](docs/README.md) | Documentation index, module map, and maintenance rules |
| [`docs/desktop-contract.md`](docs/desktop-contract.md) | Desktop Tauri IPC contract, `inflow-asset://` protocol, and DTO boundaries |
| [`docs/ui-design-spec.md`](docs/ui-design-spec.md) | Visual design specification ("Warm Mist" light / "Graphite" dark themes) |
| [`docs/quick-capture-design.md`](docs/quick-capture-design.md) | Global quick capture design (selection capsule, browser clipper & OS context menu) |
| [`docs/i18n-design.md`](docs/i18n-design.md) | Full-stack localization (i18n) design and verification matrix |
| [`docs/updater-design.md`](docs/updater-design.md) | In-app updater design (Ed25519 signing, dual channels & rollback) |
| [`docs/modules/rust-cli.md`](docs/modules/rust-cli.md) | `inflow` CLI commands and MCP capability / tool matrix |
| [`docs/modules/desktop-ui.md`](docs/modules/desktop-ui.md) | Desktop workbench layout, interaction states, and frontend architecture |
| [`extensions/browser-clipper/README.md`](extensions/browser-clipper/README.md) | Chromium / Firefox clipper installation & Native Messaging notes |
| [`CHANGELOG.md`](CHANGELOG.md) | Release changelog extracted automatically into GitHub Releases |

> [!NOTE]
> **Project Status (Pre-1.0 · Windows x64 & macOS Apple Silicon arm64)**
> This repository is under active development: dual-platform GitHub Actions CI and automated Release pipelines are live (bundling pinned PDFium, static `whisper-cli`, browser clipper zips, and signed update manifests), though Windows installers and macOS `.app` bundles are currently unsigned / ad-hoc signed without notarization. Local ONNX and Whisper models are downloaded on demand, and clean-machine / native OS integration verification is ongoing. See [`docs/desktop-contract.md`](docs/desktop-contract.md) and [`CHANGELOG.md`](CHANGELOG.md) for details.

---

## License

Licensed under the [MIT + NO CLAUDE License (MITNC-1.0)](LICENSE). SPDX identifier: `LicenseRef-MITNC-1.0`.

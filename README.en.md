<div align="center">

<img src="desktop/src-tauri/icons/128x128@2x.png" width="80" height="80" alt="inflow" />

<h1>inflow</h1>

<p><strong>A local-first, Windows-first personal information hub and AI workspace.</strong></p>

<p>
Powered by a single in-process Rust core (<code>inflow-core</code>) unifying the Tauri 2 desktop workbench,<br />
CLI, and MCP server over local SQLite — no external runtime or sidecar daemon.
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react&logoColor=black" alt="React 19" />
  <img src="https://img.shields.io/badge/SQLite-WAL%20%2B%20FTS5-003B57?style=flat-square&logo=sqlite&logoColor=white" alt="SQLite WAL + FTS5" />
  <img src="https://img.shields.io/badge/Platform-Windows-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Platform Windows" />
</p>

<p>
  <a href="./README.md">简体中文</a> · <strong>English</strong>
</p>

<p>
  <a href="#key-features">Features</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#cli-and-mcp">CLI & MCP</a> ·
  <a href="#privacy-and-data-storage">Privacy</a> ·
  <a href="#project-structure">Structure</a> ·
  <a href="#documentation-and-status">Docs & Status</a>
</p>

</div>

<div align="center">
  <img src="docs/assets/poster-en.jpg" alt="inflow poster" />
</div>

---

## Key Features

- **Search-First Desktop Workbench**
  A centered search bar serves as the primary workspace entry point with instant hybrid retrieval (FTS5 + vector + semantic entities). Pressing `Enter` triggers Perplexity-style grounded AI synthesis with inline citations and dual-track rich views, backed by a collapsible search history drawer, an `Alt+Space` global quick-search overlay, a floating drag-and-drop tile, and a multi-format preview modal (`inflow-asset://`) with inline folder expansion and on-demand secret reveal.

- **Multi-Modal Local Parsing & Pure-Rust 3D Snapshots**
  Extracts and indexes text, Markdown, JSON, HTML, PDFs (text layer + Windows OCR), Office documents (DOCX, XLSX, PPTX), image OCR, and audio/video transcripts (`whisper-cli` + `ffmpeg`). Includes a pure Safe Rust parser and built-in 2× SSAA CPU software rasterizer to generate studio preview snapshots for `.fbx`, `.glb`, `.gltf`, `.obj`, `.stl`, and `.3mf` models with zero external 3D runtime dependencies.

- **Hybrid RAG, Pipelines & Persistent Memory**
  Ships with in-process ONNX embeddings (`bge-small-zh-v1.5`, `bge-m3`, `all-MiniLM-L6-v2` with optional DirectML GPU acceleration), an offline hash fallback, and Ollama / OpenAI-compatible model providers (with per-provider reasoning effort controls). A durable SQLite job queue drives a configurable five-stage pipeline (semantic classification → dynamic relations → narrative synthesis → entity vector indexing → folder synthesis) alongside user-controllable persistent memory.

- **Power-Aware Live File Watching**
  Uses native Windows `ReadDirectoryChangesW` with handle coalescing, adaptive debouncing, OneDrive placeholder protection to prevent accidental cloud hydration, Win32 EcoQoS, and AC/Battery/Eco power profiles. Sync is strictly non-destructive: deleting or moving files on disk marks items `missing` without erasing captured knowledge.

- **Scriptable CLI & Least-Privilege MCP Server**
  A single `inflow` binary provides structured `--json` envelopes and deterministic exit codes (`0–5`), plus a built-in `stdio` MCP server (`19` tools: 15 info + 4 read-only memory). The MCP server is read-only by default and requires explicit opt-in flags or environment grants for asking, writing, LLM generation, and memory access.

- **Local-First Privacy & Security**
  Stores data in SQLite WAL and a SHA-256 content-addressed object store inside a directory locked down with strict Windows ACLs (current user + `SYSTEM`). Provider API keys and password-vault secrets are encrypted with Windows DPAPI (`CurrentUser`); `private` items and raw secret values never leave the device.

---

## Architecture

The desktop app, CLI, and MCP server share one in-process Rust use-case facade, `IwCore` (`crates/inflow-core`). Validation, permissions, transactional indexing, and background orchestration live in a single core, while `ts-rs` generates TypeScript bindings directly from `crates/inflow-core/src/dto.rs`.

```mermaid
flowchart LR
  Desktop["Desktop UI (Tauri 2 + React)"] --> Core
  CLI["CLI (inflow)"] --> Core
  MCP["MCP Server (rmcp stdio)"] --> Core
  Core["inflow-core (In-Process Rust Facade)"]
  Core --> Store["SQLite WAL + FTS5 & Object Store"]
  Core --> Vault["DPAPI Vault (secrets.json)"]
  Core --> Engine["Parsing · 3D · Watch · Jobs · Pipeline"]
  Core --> AI["Hybrid RAG & Agent (ONNX / Ollama / OpenAI)"]
```

---

## Quick Start

### Prerequisites

- **OS**: Windows 10 / 11 (x64)
- **Node.js**: `20.19+`
- **Rust**: `stable` (MSVC) + Windows C++ Build Tools

> Toolchain discovery never mutates your system `PATH`: scripts use `cargo` on `PATH`, or automatically pick up a standalone toolchain via `INFOWORLD_TOOLCHAIN` or a sibling `..\InfoWorld-toolchain` directory.

### Entrypoint Commands

Use `run.bat` and `build.bat` at the repository root for everyday development, verification, and packaging:

| Command | Purpose |
| --- | --- |
| `run.bat` / `run.bat app` | Fast-launch the Tauri desktop app (reuses a fresh debug binary; rebuilds automatically when sources change) |
| `run.bat dev` | Full Tauri dev mode via `npm run tauri:dev` with Rust source watching |
| `run.bat browser` | Browser mock preview at `http://127.0.0.1:1420` (floating tile at `/floating.html`, non-persistent in-memory store) |
| `run.bat check` | Full verification gate: Rust workspace (`fmt` / `clippy` / `test`) + frontend `npm test` and `typecheck` |
| `run.bat build` | Stages native resources and builds NSIS / MSI installers via `npm run tauri:build` |
| `build.bat` / `build.bat full` | Builds NSIS + MSI installers and packages a portable zip (set `NO_OPEN=1` to skip opening the output folder) |
| `build.bat installer` | Builds NSIS and MSI installers only |
| `build.bat portable` | Repackages the portable zip from existing release artifacts without recompiling |

<details>
<summary>Manual PowerShell Commands, DTO Codegen & Native Bundling Notes</summary>

#### Manual Checks & Builds

```powershell
# Optional: when using a standalone toolchain outside global PATH
$toolchain = (Resolve-Path '..\InfoWorld-toolchain').Path
$env:CARGO_HOME = "$toolchain\cargo"
$env:RUSTUP_HOME = "$toolchain\rustup"
$env:PATH = "$toolchain\cargo\bin;$env:PATH"

# 1. Rust workspace gate (rustfmt + clippy -D warnings + cargo test)
cmd /c scripts\check.cmd

# 2. Desktop Rust crate tests (separate Cargo workspace)
cd desktop\src-tauri
cargo test

# 3. Frontend tests, typecheck, and production bundle
cd desktop
npm install
npm test
npm run typecheck
npm run build
```

#### Regenerating TypeScript DTOs

`crates/inflow-core/src/dto.rs` is the single source of truth for desktop types exported to `desktop/src/bridge/generated/` (do not edit generated files by hand):

```powershell
cargo run -p inflow-core --bin export
```

#### Native Release Inputs (`whisper-cli` & `pdfium.dll`)

- **Audio/Video ASR**: Tauri `externalBin` requires a **statically linked single-binary** `whisper-cli.exe` (upstream `whisper-bin-x64.zip` ships dynamic DLLs). Build from source and place it at `desktop\src-tauri\binaries\whisper-cli-x86_64-pc-windows-msvc.exe` (or point `INFOWORLD_WHISPER_CLI` to it):

  ```bat
  cmake -S whisper.cpp -B build -G "NMake Makefiles" -DCMAKE_BUILD_TYPE=Release ^
    -DBUILD_SHARED_LIBS=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF
  cmake --build build --target whisper-cli
  ```

- **PDF Parsing & Rendering**: Development builds expect `pdfium.dll` next to the binary or referenced via `IW_PDFIUM_DLL`.

</details>

---

## CLI and MCP

Run CLI commands from source with `cargo run -p inflow-cli -- ...` (or invoke `inflow` directly from an installed build):

```powershell
# Capture notes, local files, and URLs (URLs store metadata only without fetching)
cargo run -p inflow-cli -- add-text "Q4 budget approved by finance" --title "Meeting Notes"
cargo run -p inflow-cli -- add "C:\path\to\example.pdf"
cargo run -p inflow-cli -- add-url "https://example.com/spec" --title "Reference Spec"

# Hybrid search, grounded Q&A, and entity vector search
cargo run -p inflow-cli -- search "budget approval" --mode hybrid --limit 5
cargo run -p inflow-cli -- ask "Who approved the Q4 budget?" --json
cargo run -p inflow-cli -- entities search --query "project review" --kind narrative

# Inspect and run background jobs or memory status
cargo run -p inflow-cli -- jobs
cargo run -p inflow-cli -- process
cargo run -p inflow-cli -- memory status
```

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
| `INFOWORLD_HOME` | Overrides the default root location (defaults to `%USERPROFILE%\.infoworld`) |
| `INFOWORLD_TOOLCHAIN` | Points to a standalone Rust toolchain root containing `cargo\bin\cargo.exe` |
| `INFOWORLD_MCP_ALLOW_WRITE` | Equivalent to `--allow-write` (`1` / `true` / `yes` / `on`) |
| `INFOWORLD_MCP_ALLOW_ASK` | Equivalent to `--allow-ask` |
| `INFOWORLD_MCP_ALLOW_LLM` | Equivalent to `--allow-llm` |
| `INFOWORLD_MCP_ALLOW_MEMORY_READ` | Equivalent to `--allow-memory-read` |
| `IW_PDFIUM_DLL` | Full path to a local `pdfium.dll` binary |

---

## Privacy and Data Storage

- **Storage Layout & Resolution**: Data lives by default in `%USERPROFILE%\.infoworld` (`infoworld.db`, content-addressed `objects/`, encrypted `secrets.json`, and on-demand `models/`). Resolution order: `--data-dir` → `INFOWORLD_DATA_DIR` → `bootstrap.json` under the default root → `INFOWORLD_HOME` or `%USERPROFILE%\.infoworld`.
- **Per-Item `cloud_policy`**: Normal captures default to `cloud_allowed` to enable semantic pipeline processing and can be restricted to `local_only` at capture time or in item details across Desktop, CLI (`--cloud-policy local_only`), and MCP. Items with `security_level=private` are permanently locked to `local_only` and cannot be relaxed.
- **Zero-Leak Secrets**: Provider API keys and password-vault entries are sealed via Windows DPAPI (`CurrentUser`) behind write-only secret APIs. Raw secret values never enter documents, chunks, vectors, prompts, logs, or outbound requests, and are revealed only on demand in the desktop detail modal.
- **Safe Data Directory Switching**: Changing the storage path in Settings verifies writability and updates `bootstrap.json` (effective on restart) without copying, overwriting, or deleting existing files. UI edits are locked whenever `--data-dir` or `INFOWORLD_DATA_DIR` is active.

---

## Project Structure

```text
crates/
  inflow-domain/     # Domain enums, IDs, stable error codes, limits, validation & redaction
  inflow-storage/    # SQLite WAL / FTS5 / vector store, object store, DPAPI vault & ACLs
  inflow-core/       # Single IwCore facade, live watch & power engine, ts-rs DTO export
  inflow-jobs/       # Durable job queue, leases, process lock & WorkerPool
  inflow-pipeline/   # 5-stage pipeline (classify / relations / narratives / entity index / folder)
  inflow-parsing/    # Multi-format parsing, Windows OCR, whisper ASR & pure-Rust 3D snapshots
  inflow-rag/        # Built-in ONNX / hash / remote embeddings, RRF hybrid search & Q&A
  inflow-agent/      # Tool registry, risk policies, bounded tool loop, streaming & history
  inflow-memory/     # Persistent memory, behavior signals, demand boosting & maintenance
  inflow-cli/        # inflow binary: CLI subcommands and rmcp stdio MCP server
  inflow-testkit/    # Isolated temporary data directories and integration test helpers
desktop/             # Tauri 2 + React 19 + TypeScript desktop shell (src-tauri workspace)
  src/bridge/generated/  # TypeScript bindings auto-generated from inflow-core
docs/                # Module docs, desktop IPC contract, and UI design specification
scripts/             # Rust check scripts (check.*), bundle staging & verification scripts
run.bat              # Unified dev entrypoint (app / dev / browser / check / build)
build.bat            # Unified packaging entrypoint (full / installer / portable)
```

---

## Documentation and Status

| Document | Scope |
| --- | --- |
| [`docs/README.md`](docs/README.md) | Documentation index, module map, and maintenance rules |
| [`docs/desktop-contract.md`](docs/desktop-contract.md) | Desktop Tauri IPC contract, `inflow-asset://` protocol, and DTO boundaries |
| [`docs/ui-design-spec.md`](docs/ui-design-spec.md) | Visual design specification ("Morning Mist" light / "Graphite" dark themes) |
| [`docs/modules/rust-cli.md`](docs/modules/rust-cli.md) | `inflow` CLI commands and MCP capability / tool matrix |
| [`docs/modules/desktop-ui.md`](docs/modules/desktop-ui.md) | Desktop workbench layout, interaction states, and frontend architecture |

> [!NOTE]
> **Project Status (Pre-1.0 · Windows-First)**
> This repository is under active development: release installers are currently unsigned, full audio/video ASR bundling requires providing a statically linked `whisper-cli.exe`, local ONNX and Whisper models are downloaded on demand, and clean-machine Windows 11 installer verification and CI automation are still in progress. See [`docs/desktop-contract.md`](docs/desktop-contract.md) for details.

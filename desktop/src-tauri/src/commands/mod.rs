//! Tauri command layer, split by domain.
//!
//! The 63 data command names are a frozen frontend contract: the WebView invokes
//! `capture_text`, `list_jobs`, `pick_files`, ... by function name, and Tauri
//! derives the invoke name from the function name, so registering a
//! `commands::<module>::<command>` path in `tauri::generate_handler!` never
//! changes the string the frontend sends.
//!
//! Every data command runs exactly one `inflow_core::IwCore` use case on the
//! blocking pool through `crate::support::run_core_blocking` and returns the
//! `inflow-core` wire DTO that `ts-rs` generates into
//! `desktop/src/bridge/generated`. There is no second mapping layer and no
//! Python sidecar / named-pipe path in this crate. `window` holds the two pure
//! window capabilities, which never touch the core.

pub mod agent;
pub mod embedding;
pub mod folder;
pub mod history;
pub mod jobs;
pub mod library;
pub mod memory;
pub mod models;
pub mod pipeline;
pub mod settings;
pub mod subscriptions;
pub mod updater;
pub mod watch;
pub mod whisper;
pub mod window;

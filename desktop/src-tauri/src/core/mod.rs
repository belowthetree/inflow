//! Desktop-side client for the InfoWorld local core.
//!
//! The IPC contract lives in `docs/ipc-contract.md`.  This module owns only the
//! Windows named-pipe transport, connection discovery, controlled sidecar
//! startup and DTO mapping; it never opens SQLite, imports Python code, or runs
//! a shell string.

pub mod api;
pub mod client;
pub mod connection;
pub mod dto;
pub mod error;
pub mod manager;

pub use manager::CoreManager;

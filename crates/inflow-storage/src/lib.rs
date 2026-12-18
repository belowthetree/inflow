//! # inflow-storage
//!
//! SQLite persistence for the inflow core: connection handling, schema v7,
//! transactions, repositories, full-text search, vector index, the
//! content-addressed object store, data-directory resolution and platform
//! secrets.
//!
//! ## Layering
//!
//! ```text
//! inflow-domain  <-  inflow-storage  <-  inflow-parsing / inflow-jobs / inflow-rag / inflow-memory / inflow-agent  <-  inflow-core
//! ```
//!
//! This crate never depends on a higher layer. It exposes plain data access and
//! orchestration-free primitives; use-case logic (capture, parse, index) lives
//! in `inflow-core`.
//!
//! ## Module map
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`schema`] | the single current DDL and `PRAGMA user_version` bookkeeping |
//! | [`db`] | open/configure/migrate, write transactions, read snapshots, SQLite→[`inflow_domain::IwError`] mapping |
//! | [`repositories`] | items, sources, assets, documents, chunks, revisions |
//! | [`search`] | FTS5 `trigram` MATCH / `LIKE` fallback, snippets, filters |
//! | [`index`] | index generations and chunk lifecycle |
//! | [`vectors`] | embedding generations and cosine-similarity search |
//! | [`entity_vectors`] | semantic vectors for pipeline categories, tags and narratives |
//! | [`item_vectors`] | item-level vectors derived from chunk means, with exact neighbour search |
//! | [`objects`] | SHA-256 content-addressed object store |
//! | [`paths`] | data-directory precedence and well-known subpaths |
//! | [`secrets`] | provider API keys in `secrets.json` (DPAPI on Windows) |
//! | [`vault`] | password vault: master key, AES-256-GCM sealing and the `secrets` table |
//! | [`platform`] | `SecretStore` / `DirAcl` traits with Windows and null impls |
//!
//! ## Connection model
//!
//! One writer connection behind `Mutex<Connection>` plus any number of
//! read-only snapshot connections, all with `journal_mode=WAL`,
//! `synchronous=FULL`, `foreign_keys=ON`, `busy_timeout=5000` (see plan §7.2).
//! Writes always run inside `BEGIN IMMEDIATE`; concurrent processes are
//! tolerated, the writer lock is what serialises them.
//!
//! ## Invariants that live here
//!
//! * every write goes through [`db::Db::write`], which commits or rolls back as
//!   one unit (plan §9.2, §9.15);
//! * content-addressed objects are written "file first, row second" so a failed
//!   transaction leaves an orphan at worst, never a corrupt object (§9.3);
//! * index reads are always bound to the active generation (§9.4);
//! * secrets are only ever returned to *internal* callers — the public API
//!   reports configured-or-not, never the value (§9.10).

pub mod db;
pub mod entity_vectors;
pub mod folders;
pub mod index;
pub mod item_vectors;
pub mod objects;
pub mod paths;
pub mod platform;
pub mod repositories;
pub mod schema;
pub mod search;
pub mod search_history;
pub mod secrets;
pub mod snapshots;
pub mod subscriptions;
pub mod vault;
pub mod vectors;
pub mod watch;

pub use db::Db;

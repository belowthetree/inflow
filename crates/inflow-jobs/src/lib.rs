//! Durable background jobs for the inflow Rust core.
//!
//! M2 owns queue policy, leases, process/worker locks and the generic worker
//! pool. Real parse, embedding and memory handlers are injected by later
//! milestones through [`JobHandler`]; this crate never depends on those higher
//! layers.
//!
//! [`JobQueue`] is the public entry point for ledger state: an idempotent
//! enqueue (item and global-memory variants), inspection with combined filters,
//! an atomic lease-based claim, and the guarded state machine (`renew_lease`,
//! `update_progress`, `succeed`, `fail`, `cancel`, `retry`,
//! `reclaim_expired_leases`). [`ProcessLock`] provides the cross-process named
//! mutex with fencing tokens. [`Worker`] maps handler success/failure/panic onto
//! the queue, and [`WorkerPool`] runs a fixed set of workers plus a lock
//! heartbeat. [`repository`] holds the parameterised SQL and [`models`] the
//! validated values; both are public so later milestones can compose writes
//! inside one `Db::write` transaction.

pub mod locks;
pub mod models;
pub mod queue;
pub mod repository;
pub mod worker;

pub use locks::{
    LockToken, ProcessLock, DEFAULT_LOCK_LEASE_SECONDS, MAX_LOCK_LEASE_SECONDS,
    MAX_LOCK_NAME_LENGTH,
};
pub use models::{EnqueueResult, Job, JobCounts, JobListQuery, JobParts};
pub use queue::{
    JobQueue, DEFAULT_LEASE_SECONDS, DEFAULT_MAX_RETRY_SECONDS, DEFAULT_MEMORY_ALGORITHM_VERSION,
    DEFAULT_MEMORY_SUBJECT_ID, DEFAULT_RETRY_BASE_SECONDS, LEASE_EXPIRED_CODE,
    LEASE_EXPIRED_MESSAGE, MAX_LEASE_SECONDS,
};
pub use worker::{
    HandlerRegistry, JobExecutionHook, JobFailure, JobHandler, JobResult, Worker, WorkerPool,
    WorkerPoolConfig, WorkerWakeup, DEFAULT_IDLE_POLL_CAP, DEFAULT_POLL_INTERVAL,
    MAX_POLL_INTERVAL, MAX_WORKER_COUNT, MIN_POLL_INTERVAL, WORKER_LOCK_NAME,
};

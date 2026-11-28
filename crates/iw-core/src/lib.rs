//! InfoWorld's use-case facade and wire-facing desktop contracts.
//!
//! The M1.5 walking skeleton exposes text capture, aggregate list/search and
//! item detail. All persistence goes through `iw-storage`; UI callers never
//! receive a repository or database connection.

pub mod core;
pub mod dto;
pub mod export;
pub mod text;

pub use crate::core::IwCore;
pub use iw_domain::{ErrorCode, IwError, Result};

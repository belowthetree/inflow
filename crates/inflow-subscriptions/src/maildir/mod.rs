//! Strictly read-only local Maildir and `.eml` folder subscription connector.

pub mod config;
pub mod connector;

pub use config::{LocalMaildirConfig, LocalMaildirCursor};
pub use connector::LocalMaildirConnector;

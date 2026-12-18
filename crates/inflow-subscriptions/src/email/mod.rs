//! Strictly read-only Email (IMAP4rev1 + MIME) subscription connector modules.

pub mod config;
pub mod connector;
pub mod imap_wire;
pub mod mime;
pub mod utf7;

pub use config::{
    find_email_preset, is_loopback_host, EmailAttachmentPolicy, EmailCursor, EmailImapConfig,
    EmailImapPreset, EmailMailboxCursor, ImapSecurity, EMAIL_IMAP_PRESETS,
};
pub use connector::EmailImapConnector;
pub use imap_wire::{
    ExamineInfo, FetchedRawMessage, ImapConnectOutcome, ImapConnectRequest, ImapOpError,
    ImapSession, ImapStream, ImapTransport, MAX_EMAIL_BATCH_BYTES, UID_FETCH_CHUNK_SIZE,
    UID_SEARCH_WINDOW,
};
pub use mime::{
    decode_rfc2047_text, fold_email_quotes, parse_raw_email, parse_raw_email_with_options,
    EmailAttachmentRecord, EmailParseOptions, ParsedEmail, MAX_ATTACHMENTS_PER_EMAIL,
    MAX_ATTACHMENT_BYTES, MAX_EMAIL_RAW_BYTES,
};
pub use utf7::{decode_mailbox_name, encode_mailbox_name};

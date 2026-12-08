//! Typed identifiers: UUIDv7 inside, a stable string form outside.
//!
//! Two families exist, matching the values the legacy Python core persisted:
//!
//! * **bare** — the canonical lowercase hyphenated UUID (`ItemId`, `JobId`, …);
//! * **prefixed** — `ses_` + 32 lowercase hex characters (`SessionId`) and
//!   `run-` + lowercase hyphenated UUID (`AgentRunId`).
//!
//! Parsing is strict about the *shape* so that ids read back from the database,
//! from JSON or from a CLI argument cannot silently disagree. Bare ids accept
//! upper case and normalise it (the legacy `coerce_uuid` did the same);
//! prefixed ids reject upper case because the prefix form is compared and
//! generated verbatim.

use crate::error::{IwError, Result};
use crate::validate;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// How the prefix is followed by the UUID text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdStyle {
    /// 32 lowercase hex characters (no hyphens).
    Simple,
    /// 36 characters: lowercase hex with hyphens at 8/13/18/23.
    Hyphenated,
}

fn shape_error(field: &str, prefix: &str, style: IdStyle) -> IwError {
    let shape = match style {
        IdStyle::Simple => "32 lowercase hex characters",
        IdStyle::Hyphenated => "a lowercase hyphenated UUID",
    };
    IwError::validation(
        field,
        format!("{field} must be '{prefix}' followed by {shape}"),
    )
}

fn is_lower_hyphenated_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase(),
    })
}

fn decode(value: &str, prefix: &str, style: IdStyle, field: &str) -> Result<Uuid> {
    let invalid = || shape_error(field, prefix, style);
    let rest = value.strip_prefix(prefix).ok_or_else(invalid)?;
    let shaped = match style {
        IdStyle::Simple => {
            rest.len() == 32
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        }
        IdStyle::Hyphenated => is_lower_hyphenated_uuid(rest),
    };
    if !shaped {
        return Err(invalid());
    }
    Uuid::parse_str(rest).map_err(|_| invalid())
}

/// Declare one identifier newtype wrapping a UUID.
macro_rules! id_type {
    (
        $(#[$meta:meta])*
        $name:ident, bare
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// Generate a new time-ordered (UUIDv7) identifier.
            pub fn new_v7() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wrap an existing UUID.
            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// The wrapped UUID.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }

            /// Parse the canonical hyphenated UUID form, normalising upper case.
            pub fn parse(value: &str, field: &str) -> Result<Self> {
                validate::parse_uuid(value, field).map(Self)
            }
        }

        impl fmt::Display for $name {
            /// Lowercase hyphenated UUID, no prefix.
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl FromStr for $name {
            type Err = IwError;

            fn from_str(value: &str) -> Result<Self> {
                Self::parse(value, stringify!($name))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::parse(&raw, stringify!($name)).map_err(serde::de::Error::custom)
            }
        }
    };
    (
        $(#[$meta:meta])*
        $name:ident, $prefix:literal, $style:ident
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// The fixed textual prefix.
            pub const PREFIX: &'static str = $prefix;

            /// Generate a new time-ordered (UUIDv7) identifier.
            pub fn new_v7() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wrap an existing UUID.
            pub fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// The wrapped UUID.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }

            /// Parse the prefixed form, rejecting a missing prefix, upper case,
            /// a wrong length, or trailing characters.
            pub fn parse(value: &str, field: &str) -> Result<Self> {
                decode(value, $prefix, IdStyle::$style, field).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str($prefix)?;
                match IdStyle::$style {
                    IdStyle::Simple => write!(f, "{}", self.0.simple()),
                    IdStyle::Hyphenated => write!(f, "{}", self.0.hyphenated()),
                }
            }
        }

        impl FromStr for $name {
            type Err = IwError;

            fn from_str(value: &str) -> Result<Self> {
                Self::parse(value, stringify!($name))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(
                &self,
                serializer: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::parse(&raw, stringify!($name)).map_err(serde::de::Error::custom)
            }
        }
    };
}

id_type! {
    /// An item (the user-visible unit of captured information).
    ItemId, bare
}

id_type! {
    /// One capture source of an item (text, file, URL).
    SourceId, bare
}

id_type! {
    /// One stored asset (original bytes) of an item.
    AssetId, bare
}

id_type! {
    /// One derived visual snapshot of an item revision.
    SnapshotId, bare
}

id_type! {
    /// One parsed document of an item revision.
    DocumentId, bare
}

id_type! {
    /// One item revision.
    RevisionId, bare
}

id_type! {
    /// One background job.
    JobId, bare
}

id_type! {
    /// One retrievable chunk of a document.
    ChunkId, bare
}

id_type! {
    /// One persistent-memory entry.
    MemoryEntryId, bare
}

id_type! {
    /// One agent conversation session (`ses_` + 32 lowercase hex characters).
    SessionId, "ses_", Simple
}

id_type! {
    /// One agent run inside a session (`run-` + lowercase hyphenated UUID).
    AgentRunId, "run-", Hyphenated
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const UUID_TEXT: &str = "123e4567-e89b-42d3-a456-426614174000";
    const UUID_TEXT_UPPER: &str = "123E4567-E89B-42D3-A456-426614174000";
    const UUID_SIMPLE: &str = "123e4567e89b42d3a456426614174000";
    const SESSION_TEXT: &str = "ses_123e4567e89b42d3a456426614174000";
    const RUN_TEXT: &str = "run-123e4567-e89b-42d3-a456-426614174000";

    #[test]
    fn bare_ids_round_trip_through_display_and_parse() {
        let id = ItemId::parse(UUID_TEXT, "item_id").expect("parse");
        assert_eq!(id.to_string(), UUID_TEXT);
        assert_eq!(id.as_uuid().to_string(), UUID_TEXT);

        let parsed: ItemId = UUID_TEXT.parse().expect("from_str");
        assert_eq!(parsed, id);
        assert_eq!(id.as_uuid().get_version_num(), 4);
    }

    #[test]
    fn bare_id_parse_normalises_upper_case() {
        let id = ItemId::parse(UUID_TEXT_UPPER, "item_id").expect("parse");
        assert_eq!(id.to_string(), UUID_TEXT);
        assert_eq!(id, ItemId::parse(UUID_TEXT, "item_id").expect("parse"));
    }

    #[test]
    fn bare_id_parse_rejects_non_canonical_shapes() {
        for bad in [
            UUID_SIMPLE,
            "urn:uuid:123e4567-e89b-42d3-a456-426614174000",
            "{123e4567-e89b-42d3-a456-426614174000}",
            "123e4567-e89b-42d3-a456-42661417400",
            "123e4567-e89b-42d3-a456-4266141740000",
            "123e4567-e89b-42d3-a456-42661417400g",
            "not-a-uuid",
            "",
        ] {
            let error = ItemId::parse(bad, "item_id").expect_err(bad);
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
            assert_eq!(error.message(), "item_id must be a UUID string");
        }
    }

    #[test]
    fn bare_id_parse_reports_the_caller_field() {
        let error = JobId::parse("nope", "job_id").expect_err("reject");
        assert_eq!(error.details()["field"], "job_id");
    }

    #[test]
    fn bare_id_serde_is_a_plain_string() {
        let id = DocumentId::parse(UUID_TEXT, "document_id").expect("parse");
        let json = serde_json::to_string(&id).expect("serialise");
        assert_eq!(json, format!("\"{UUID_TEXT}\""));
        let back: DocumentId = serde_json::from_str(&json).expect("deserialise");
        assert_eq!(back, id);

        assert!(serde_json::from_str::<DocumentId>("\"not-a-uuid\"").is_err());
        assert!(serde_json::from_str::<DocumentId>("42").is_err());
        assert!(serde_json::from_str::<DocumentId>("null").is_err());
    }

    #[test]
    fn new_v7_generates_version_7_identifiers() {
        let id = JobId::new_v7();
        assert_eq!(id.as_uuid().get_version_num(), 7);
        assert_eq!(id.to_string().len(), 36);

        let session = SessionId::new_v7();
        assert_eq!(session.as_uuid().get_version_num(), 7);
        assert!(session.to_string().starts_with("ses_"));
        assert_eq!(session.to_string().len(), 4 + 32);
    }

    #[test]
    fn new_v7_ids_are_distinct() {
        let ids: HashSet<ChunkId> = (0..64).map(|_| ChunkId::new_v7()).collect();
        assert_eq!(ids.len(), 64);
    }

    #[test]
    fn from_uuid_and_as_uuid_preserve_the_value() {
        let uuid = Uuid::parse_str(UUID_TEXT).expect("uuid");
        let item = ItemId::from_uuid(uuid);
        assert_eq!(item.as_uuid(), uuid);
        assert_eq!(item, ItemId::parse(UUID_TEXT, "item_id").expect("parse"));
    }

    #[test]
    fn ids_are_ordered_by_their_uuid() {
        let mut ids = [
            ItemId::from_uuid(Uuid::parse_str("00000000-0000-7000-8000-000000000002").unwrap()),
            ItemId::from_uuid(Uuid::parse_str("00000000-0000-7000-8000-000000000001").unwrap()),
        ];
        ids.sort();
        assert_eq!(ids[0].to_string(), "00000000-0000-7000-8000-000000000001");
    }

    #[test]
    fn session_id_display_has_the_ses_prefix_and_simple_shape() {
        let session = SessionId::parse(SESSION_TEXT, "session_id").expect("parse");
        assert_eq!(session.to_string(), SESSION_TEXT);
        assert_eq!(session.as_uuid().to_string(), UUID_TEXT);
        assert_eq!(SessionId::PREFIX, "ses_");
    }

    #[test]
    fn session_id_parse_rejects_bad_forms() {
        let cases = [
            UUID_TEXT,                                  // missing prefix
            "ses_123E4567E89B42D3A456426614174000",     // upper case hex
            "SES_123e4567e89b42d3a456426614174000",     // upper case prefix
            "ses-123e4567e89b42d3a456426614174000",     // wrong separator
            "ses_123e4567e89b42d3a45642661417400",      // one char short
            "ses_123e4567e89b42d3a4564266141740000",    // one char long
            "ses_123e4567e89b42d3a456426614174000x",    // trailing char
            "ses-123e4567-e89b-42d3-a456-426614174000", // hyphenated body
            "",                                         // empty
            "ses_",                                     // prefix only
        ];
        for bad in cases {
            let error = SessionId::parse(bad, "session_id").expect_err(bad);
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
            assert_eq!(error.details()["field"], "session_id");
        }
    }

    #[test]
    fn agent_run_id_display_has_the_run_prefix_and_hyphens() {
        let run = AgentRunId::parse(RUN_TEXT, "run_id").expect("parse");
        assert_eq!(run.to_string(), RUN_TEXT);
        assert_eq!(AgentRunId::PREFIX, "run-");
    }

    #[test]
    fn agent_run_id_parse_rejects_bad_forms() {
        let cases = [
            UUID_TEXT,                                   // missing prefix
            UUID_SIMPLE,                                 // missing prefix and hyphens
            "run-123E4567-E89B-42D3-A456-426614174000",  // upper case
            "run_123e4567-e89b-42d3-a456-426614174000",  // wrong separator
            "run-123e4567e89b42d3a456426614174000",      // no hyphens in body
            "run-123e4567-e89b-42d3-a456-42661417400",   // too short
            "run-123e4567-e89b-42d3-a456-4266141740001", // too long
            "run-",                                      // prefix only
        ];
        for bad in cases {
            let error = AgentRunId::parse(bad, "run_id").expect_err(bad);
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
            assert_eq!(error.details()["field"], "run_id");
        }
    }

    #[test]
    fn prefixed_ids_round_trip_through_serde() {
        let session = SessionId::parse(SESSION_TEXT, "session_id").expect("parse");
        let json = serde_json::to_string(&session).expect("serialise");
        assert_eq!(json, format!("\"{SESSION_TEXT}\""));
        let back: SessionId = serde_json::from_str(&json).expect("deserialise");
        assert_eq!(back, session);

        let run = AgentRunId::parse(RUN_TEXT, "run_id").expect("parse");
        let json = serde_json::to_string(&run).expect("serialise");
        assert_eq!(json, format!("\"{RUN_TEXT}\""));
        let back: AgentRunId = serde_json::from_str(&json).expect("deserialise");
        assert_eq!(back, run);

        assert!(serde_json::from_str::<SessionId>(&format!("\"{UUID_TEXT}\"")).is_err());
    }

    #[test]
    fn prefixed_ids_from_uuid_render_the_canonical_form() {
        let uuid = Uuid::parse_str(UUID_TEXT).expect("uuid");
        assert_eq!(
            SessionId::from_uuid(uuid).to_string(),
            "ses_123e4567e89b42d3a456426614174000"
        );
        assert_eq!(AgentRunId::from_uuid(uuid).to_string(), RUN_TEXT);
    }

    #[test]
    fn every_id_type_is_copy_hashable_and_displayable() {
        fn assert_id<T: Copy + std::hash::Hash + fmt::Display + fmt::Debug>() {}
        assert_id::<ItemId>();
        assert_id::<SourceId>();
        assert_id::<AssetId>();
        assert_id::<SnapshotId>();
        assert_id::<DocumentId>();
        assert_id::<RevisionId>();
        assert_id::<JobId>();
        assert_id::<ChunkId>();
        assert_id::<MemoryEntryId>();
        assert_id::<SessionId>();
        assert_id::<AgentRunId>();

        let mut set = HashSet::new();
        set.insert(MemoryEntryId::new_v7());
        let id = *set.iter().next().expect("one id");
        assert_eq!(format!("{id}").len(), 36);
    }
}

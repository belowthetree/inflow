//! Shared public contracts for retrieval, answers and model providers.
//!
//! These types deliberately reuse domain IDs/enums and the storage `Embedder`
//! trait. M4 implementation tasks must not invent parallel DTO or vector types.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::vectors::Embedder;
use serde_json::Value;

macro_rules! string_enum {
    ($name:ident, $field:literal, { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire),+
                }
            }

            /// Parse a stable wire value, trimming surrounding whitespace.
            pub fn parse(value: &str) -> Result<Self> {
                let cleaned = value.trim().to_ascii_lowercase();
                match cleaned.as_str() {
                    $($wire => Ok(Self::$variant)),+,
                    _ => Err(IwError::validation(
                        $field,
                        concat!("invalid ", $field),
                    )),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }

        impl std::str::FromStr for $name {
            type Err = IwError;

            fn from_str(value: &str) -> Result<Self> {
                Self::parse(value)
            }
        }
    };
}

string_enum!(SearchMode, "mode", {
    Hybrid => "hybrid",
    Fts => "fts",
    Vector => "vector",
});
string_enum!(AnswerMode, "mode", {
    Auto => "auto",
    Extractive => "extractive",
    Llm => "llm",
});
string_enum!(AnswerStatus, "status", {
    Answered => "answered",
    NoAnswer => "no_answer",
});

/// One chunk selected by FTS/vector RRF fusion.
#[derive(Debug, Clone, PartialEq)]
pub struct HybridHit {
    pub item_id: ItemId,
    pub document_id: DocumentId,
    pub chunk_id: ChunkId,
    pub title: String,
    pub primary_type: ItemType,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub snippet: String,
    pub content: String,
    pub score: f64,
    pub updated_at: DateTime<Utc>,
    pub source_locator: Option<String>,
    pub cloud_policy: CloudPolicy,
    pub security_level: SecurityLevel,
    pub fts_rank: Option<u32>,
    pub vector_rank: Option<u32>,
    pub vector_similarity: Option<f64>,
}

/// One numbered source available to the answer/context builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    pub index: u32,
    pub item_id: ItemId,
    pub document_id: DocumentId,
    pub chunk_id: ChunkId,
    pub title: String,
    pub source_locator: Option<String>,
    pub snippet: String,
}

pub type AnswerCitation = Citation;

/// Retrieval result, including honest channel degradation diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct HybridSearchResult {
    pub query: String,
    pub mode: SearchMode,
    pub hits: Vec<HybridHit>,
    pub degraded: bool,
    pub degraded_reason: Option<String>,
    pub vector: Value,
    pub channels: BTreeMap<String, u32>,
}

/// Full answer shape used by the existing application service.
#[derive(Debug, Clone, PartialEq)]
pub struct RagAnswer {
    pub status: AnswerStatus,
    /// The actual path taken: `extractive` or `llm`, never `auto`.
    pub mode: String,
    pub answer: Option<String>,
    pub citations: Vec<AnswerCitation>,
    pub evidence: Vec<JsonMap>,
    pub grounded: bool,
    pub degraded: bool,
    pub degraded_reason: Option<String>,
    pub model: Option<JsonMap>,
    pub context_chars: usize,
    pub truncated: bool,
    pub excluded_cloud_items: usize,
    pub citation_warnings: Vec<u32>,
}

/// One validated tool call returned by a chat model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: JsonMap,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatReply {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCall>,
}

/// Object-safe chat boundary used by RAG and, later, inflow-agent.
pub trait ChatProvider: Send + Sync {
    fn provider_id(&self) -> &str;
    fn model(&self) -> &str;
    fn supports_tools(&self) -> bool;
    /// Whether image previews can be sent to this provider.
    fn supports_vision(&self) -> bool {
        false
    }
    /// Whether requests leave localhost/loopback (drives `local_only` image gating).
    fn is_remote(&self) -> bool {
        true
    }
    fn available(&self) -> bool;

    /// Execute one bounded chat request. Messages and tool schemas are JSON
    /// objects; implementations must not echo credentials into errors.
    fn chat(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply>;

    /// Execute one bounded request whose only valid result is `tool`.
    ///
    /// Providers with explicit tool-choice support should override this to name
    /// the required function on the wire. The default preserves compatibility
    /// for other providers and test doubles by supplying the schema normally.
    fn chat_with_required_tool(&self, messages: &[JsonMap], tool: &JsonMap) -> Result<ChatReply> {
        self.chat(messages, Some(std::slice::from_ref(tool)))
    }

    /// Stream one chat request, delivering text increments in arrival order.
    ///
    /// The cancellation callback is checked between transport reads and parsed
    /// events. The default keeps non-streaming providers usable: their final
    /// text is delivered once. Cancellation is reported as `llm_cancelled`.
    fn chat_stream(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        on_text: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<ChatReply> {
        if cancel() {
            return Err(IwError::new(
                ErrorCode::LlmCancelled,
                "chat request cancelled",
            ));
        }
        let reply = self.chat(messages, tools)?;
        if let Some(text) = reply.text.as_deref().filter(|text| !text.is_empty()) {
            on_text(text);
        }
        Ok(reply)
    }
}

/// Runtime acceleration state of one embedding provider.
///
/// This is a diagnostics value, not a credential or a path: the detail is a
/// short, already-redacted reason for a CPU fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceReport {
    /// The configured preference: `auto` or `cpu`.
    pub requested: &'static str,
    /// The device actually in use once a session has loaded: `gpu` or `cpu`.
    /// `None` before the first embedding call (loading is lazy).
    pub active: Option<&'static str>,
    /// Why the GPU was not used; `None` when there is no fallback.
    pub detail: Option<String>,
}

/// Storage-compatible embedding with availability.
///
/// Query embedding lives on the [`Embedder`] supertrait
/// (`Embedder::embed_query`), so storage's retrieval path and every provider
/// share one definition.
pub trait EmbeddingProvider: Embedder {
    /// Configuration availability only; this method must not probe the network.
    fn available(&self) -> bool;

    /// Runtime accelerator state. Providers without a device concept (hashing,
    /// remote HTTP) keep the default `None`.
    fn device_report(&self) -> Option<DeviceReport> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_keep_their_stable_wire_values() {
        for (value, expected) in [
            ("hybrid", SearchMode::Hybrid),
            ("fts", SearchMode::Fts),
            ("vector", SearchMode::Vector),
        ] {
            assert_eq!(SearchMode::parse(value).expect("valid mode"), expected);
            assert_eq!(expected.as_str(), value);
        }
        assert!(SearchMode::parse("auto").is_err());
        assert_eq!(AnswerStatus::NoAnswer.as_str(), "no_answer");
    }

    struct OneEmbedding;

    impl Embedder for OneEmbedding {
        fn provider_id(&self) -> &str {
            "test"
        }
        fn model(&self) -> &str {
            "one"
        }
        fn dimensions(&self) -> u32 {
            1
        }
        fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(vec![vec![1.0]])
        }
    }

    impl EmbeddingProvider for OneEmbedding {
        fn available(&self) -> bool {
            true
        }
    }

    #[test]
    fn embedding_query_preserves_the_single_vector_contract() {
        assert_eq!(
            OneEmbedding.embed_query("question").expect("one vector"),
            vec![1.0]
        );
    }
}

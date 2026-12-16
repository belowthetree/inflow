//! Integration tests for grounded answers over real hybrid retrieval.
//!
//! Every test runs against a throw-away SQLite database created by
//! `inflow_testkit::TempDataDir`. Items/documents are inserted through the real
//! `inflow-storage` repositories, chunks come from a deterministic test chunker and
//! the vector generation is built with the production `HashingEmbedding`
//! provider. The chat model is always a controllable fake that records the
//! exact messages it receives, so cloud-policy and prompt-shape assertions check
//! what actually would have left the machine instead of only the returned
//! answer. No socket is opened and no API key is read.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeZone, Utc};

use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item, JsonMap};
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{AiOutputLanguage, ErrorCode, Locale, Result as IwResult};
use inflow_rag::{
    AnswerMode, AnswerService, AnswerStatus, ChatProvider, ChatReply, HashingEmbedding,
    HybridSearcher, RagAnswer, RagSettings, DEFAULT_ANSWER_LIMIT, DEGRADED_CLOUD_POLICY_EXCLUDED,
    MAX_ANSWER_CHARS, MAX_EXTRACTIVE_CHARS, MAX_EXTRACTIVE_SENTENCES,
    MAX_EXTRACTIVE_SENTENCES_PER_CHUNK, MAX_QUESTION_CHARS, MIN_VECTOR_EVIDENCE, NO_ANSWER_TEXT,
    NO_ANSWER_TEXT_EN,
};
use inflow_storage::db::Db;
use inflow_storage::index::{self, ChunkDraft, Chunker};
use inflow_storage::repositories;
use inflow_storage::vectors;
use inflow_testkit::TempDataDir;

const QUESTION: &str = "向量召回方案";
const LINE_CHUNKER_VERSION: &str = "answer-test-line-chunker-1";
const WHOLE_CHUNKER_VERSION: &str = "answer-test-whole-chunker-1";

fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2024, 1, 1, 12, 0, 0)
        .single()
        .expect("a valid UTC instant")
}

/// A throw-away database plus the temp directory keeping it alive.
struct Store {
    db: Arc<Db>,
    _dir: TempDataDir,
}

impl Store {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db =
            Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open a temporary database"));
        Self { db, _dir: dir }
    }

    /// Insert one item and its current-revision document (no chunks yet).
    fn seed(&self, item: &Item, text: &str) -> Document {
        let document = Document::from_parts(
            DocumentId::new_v7(),
            item.id(),
            1,
            text,
            "core.text",
            "1",
            &format!("{:064x}", text.chars().count()),
            base_time(),
            None,
        )
        .expect("build the document");
        self.db
            .write(|transaction| {
                repositories::insert_item(transaction, item)?;
                repositories::add_document(transaction, &document, item.title())?;
                Ok(())
            })
            .expect("seed the item and its document");
        document
    }

    /// Build both retrieval channels over everything seeded so far.
    fn build_indices(&self, chunker: &dyn Chunker) {
        index::ensure_current(&self.db, chunker).expect("build the chunk index");
        vectors::ensure_current(&self.db, &HashingEmbedding::new())
            .expect("build the vector index");
    }

    /// Build only the chunk index, leaving the vector channel degraded.
    fn build_fts_only(&self, chunker: &dyn Chunker) {
        index::ensure_current(&self.db, chunker).expect("build the chunk index");
    }

    fn searcher(&self) -> HybridSearcher {
        HybridSearcher::new(
            Arc::clone(&self.db),
            Some(Arc::new(HashingEmbedding::new())),
        )
    }

    fn fts_only_searcher(&self) -> HybridSearcher {
        HybridSearcher::new(Arc::clone(&self.db), None)
    }
}

/// One chunk per non-empty line, so a chunk contains all its sentences.
struct LineChunker;

impl Chunker for LineChunker {
    fn version(&self) -> &str {
        LINE_CHUNKER_VERSION
    }

    fn chunk(&self, document: &Document) -> IwResult<Vec<ChunkDraft>> {
        let mut drafts = Vec::new();
        let mut offset: u32 = 0;
        for line in document.canonical_text().split('\n') {
            let length = u32::try_from(line.chars().count()).unwrap_or(u32::MAX);
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                drafts.push(ChunkDraft::new(
                    trimmed,
                    None,
                    offset,
                    offset.saturating_add(length),
                )?);
            }
            offset = offset.saturating_add(length).saturating_add(1);
        }
        Ok(drafts)
    }
}

/// One chunk for the whole document, so sentence splitting sees the raw text.
struct WholeChunker;

impl Chunker for WholeChunker {
    fn version(&self) -> &str {
        WHOLE_CHUNKER_VERSION
    }

    fn chunk(&self, document: &Document) -> IwResult<Vec<ChunkDraft>> {
        let text = document.canonical_text();
        let length = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        Ok(vec![ChunkDraft::new(text.trim(), None, 0, length)?])
    }
}

fn item(title: &str) -> Item {
    Item::new(ItemId::new_v7(), title).expect("build the item")
}

fn item_with_category(title: &str, category: &str) -> Item {
    Item::new(ItemId::new_v7(), title)
        .expect("build the item")
        .with_category(Some(category))
        .expect("attach the category")
}

fn item_with_cloud_policy(title: &str, policy: CloudPolicy) -> Item {
    Item::new(ItemId::new_v7(), title)
        .expect("build the item")
        .with_cloud_policy(policy)
}

fn secret_item(title: &str) -> Item {
    Item::new(ItemId::new_v7(), title)
        .expect("build the item")
        .with_security_level(SecurityLevel::Secret)
}

// ----------------------------------------------------------------------
// Fake chat provider: records every prompt it would have sent
// ----------------------------------------------------------------------
struct RecordedCall {
    messages: Vec<JsonMap>,
    tools: Option<Vec<JsonMap>>,
}

struct FakeChatProvider {
    provider_id: String,
    model: String,
    available: bool,
    reply: Option<String>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl FakeChatProvider {
    fn new(provider_id: &str, reply: &str) -> Self {
        Self::with_reply(provider_id, Some(reply))
    }

    fn with_reply(provider_id: &str, reply: Option<&str>) -> Self {
        Self {
            provider_id: provider_id.to_owned(),
            model: "fake-chat".to_owned(),
            available: true,
            reply: reply.map(str::to_owned),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn unavailable(provider_id: &str) -> Self {
        Self {
            provider_id: provider_id.to_owned(),
            model: "fake-chat".to_owned(),
            available: false,
            reply: None,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("calls lock").len()
    }

    fn messages_of_last_call(&self) -> Vec<JsonMap> {
        let calls = self.calls.lock().expect("calls lock");
        calls
            .last()
            .expect("the provider was called")
            .messages
            .clone()
    }

    fn last_user_content(&self) -> String {
        let messages = self.messages_of_last_call();
        messages
            .get(1)
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_str)
            .expect("user message content")
            .to_owned()
    }

    fn last_system_content(&self) -> String {
        let messages = self.messages_of_last_call();
        messages
            .first()
            .and_then(|message| message.get("content"))
            .and_then(serde_json::Value::as_str)
            .expect("system message content")
            .to_owned()
    }

    fn last_tools(&self) -> Option<Vec<JsonMap>> {
        let calls = self.calls.lock().expect("calls lock");
        calls.last().expect("the provider was called").tools.clone()
    }
}

impl ChatProvider for FakeChatProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn available(&self) -> bool {
        self.available
    }

    fn chat(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> IwResult<ChatReply> {
        self.calls.lock().expect("calls lock").push(RecordedCall {
            messages: messages.to_vec(),
            tools: tools.map(<[JsonMap]>::to_vec),
        });
        Ok(ChatReply {
            text: self.reply.clone(),
            tool_calls: Vec::new(),
        })
    }
}

// ----------------------------------------------------------------------
// Service helpers
// ----------------------------------------------------------------------
fn answer_service(
    store: &Store,
    fake: Option<&Arc<FakeChatProvider>>,
    settings: RagSettings,
) -> AnswerService {
    let provider: Option<Arc<dyn ChatProvider>> = fake.map(|fake| {
        let concrete = Arc::clone(fake);
        let provider: Arc<dyn ChatProvider> = concrete;
        provider
    });
    AnswerService::new(store.searcher(), provider, settings)
}

fn ask_ok(service: &AnswerService, mode: AnswerMode) -> RagAnswer {
    service
        .ask(QUESTION, DEFAULT_ANSWER_LIMIT, mode, &SearchFilters::none())
        .expect("the answer succeeds")
}

/// Parse the contiguous `[n] ` header of one context block.
fn parse_block_number(line: &str) -> Option<usize> {
    let rest = line.strip_prefix('[')?;
    let (digits, after) = rest.split_once(']')?;
    if !after.starts_with(' ') {
        return None;
    }
    digits.parse().ok()
}

// ----------------------------------------------------------------------
// 1. Extractive answers (default, fully offline)
// ----------------------------------------------------------------------
#[test]
fn extractive_answer_quotes_evidence_with_contiguous_citations() {
    let store = Store::new();
    let note = item("向量召回方案");
    let document = store.seed(
        &note,
        "向量召回方案：使用嵌入向量进行语义相似度计算。今天天气很好。",
    );
    store.build_indices(&LineChunker);

    let answer = ask_ok(
        &answer_service(&store, None, RagSettings::default()),
        AnswerMode::Auto,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(answer.mode, "extractive");
    assert!(answer.grounded);
    let text = answer.answer.as_deref().expect("answer text");
    assert!(text.contains("[1]"));
    // A sentence from the captured document is quoted verbatim.
    assert!(text.contains("使用嵌入向量进行语义相似度计算。"));
    assert_ne!(answer.answer.as_deref(), Some(NO_ANSWER_TEXT));

    assert_eq!(answer.citations.len(), 1);
    let citation = &answer.citations[0];
    assert_eq!(citation.index, 1);
    assert_eq!(citation.item_id, note.id());
    assert_eq!(citation.document_id, document.id());
    assert!(!citation.chunk_id.to_string().is_empty());
    assert_eq!(citation.title, "向量召回方案");
    assert!(citation.source_locator.is_none());

    assert_eq!(answer.evidence.len(), 1);
    let evidence_item_id = note.id().to_string();
    assert_eq!(
        answer.evidence[0]["item_id"].as_str(),
        Some(evidence_item_id.as_str())
    );
    assert!(answer.model.is_none());
    assert!(!answer.degraded);
    assert_eq!(answer.degraded_reason, None);
    assert!(answer.context_chars > 0);
    assert!(!answer.truncated);
    assert_eq!(answer.excluded_cloud_items, 0);
    assert!(answer.citation_warnings.is_empty());

    // The service boundary payload must always be JSON-serialisable.
    let encoded = serde_json::to_string(&answer.evidence).expect("evidence is JSON");
    assert!(encoded.contains("cloud_policy"));
}

#[test]
fn extractive_answer_keeps_at_most_two_sentences_per_chunk() {
    let store = Store::new();
    store.seed(
        &item("多句材料"),
        "向量召回方案甲。向量召回方案乙。向量召回方案丙。向量召回方案丁。",
    );
    store.build_indices(&LineChunker);

    let answer = ask_ok(
        &answer_service(&store, None, RagSettings::default()),
        AnswerMode::Auto,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    let text = answer.answer.as_deref().expect("answer text");
    assert_eq!(text.lines().count(), MAX_EXTRACTIVE_SENTENCES_PER_CHUNK);
    assert_eq!(answer.citations.len(), 1);
}

#[test]
fn extractive_answer_keeps_at_most_five_sentences_in_total() {
    let store = Store::new();
    for index in 0..4 {
        store.seed(
            &item(&format!("多句材料{index}")),
            &format!(
                "向量召回方案第{index}份甲。向量召回方案第{index}份乙。\
                 向量召回方案第{index}份丙。"
            ),
        );
    }
    store.build_indices(&LineChunker);

    let answer = ask_ok(
        &answer_service(&store, None, RagSettings::default()),
        AnswerMode::Auto,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    let text = answer.answer.as_deref().expect("answer text");
    assert_eq!(text.lines().count(), MAX_EXTRACTIVE_SENTENCES);
    // Two sources contribute their two quotes, the third source one.
    assert_eq!(answer.citations.len(), 3);
    assert!(answer.citation_warnings.is_empty());
}

#[test]
fn extractive_answer_stays_within_the_character_budget() {
    let store = Store::new();
    // Each matching sentence holds ~335 characters, so at most two quotes fit
    // under the 900-character budget even though three chunks match.
    let filler = "向量召回方案的补充说明内容".repeat(25);
    for index in 0..3 {
        store.seed(
            &item(&format!("长句材料{index}")),
            &format!(
                "向量召回方案材料{index}：{filler}。\
                 向量召回方案材料{index}：{filler}。"
            ),
        );
    }
    store.build_indices(&LineChunker);

    let answer = ask_ok(
        &answer_service(&store, None, RagSettings::default()),
        AnswerMode::Auto,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    let text = answer.answer.as_deref().expect("answer text");
    let quoted_chars: usize = text
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(". ")?;
            let (sentence, _) = rest.rsplit_once(" [")?;
            Some(sentence.chars().count())
        })
        .sum();
    assert!(
        quoted_chars <= MAX_EXTRACTIVE_CHARS,
        "quoted {quoted_chars} characters"
    );
    assert_eq!(
        text.lines().count(),
        2,
        "a third quote would exceed the 900-character budget"
    );
    assert_eq!(answer.citations.len(), 1);
}

// ----------------------------------------------------------------------
// 2. Honest no-answer behaviour
// ----------------------------------------------------------------------
#[test]
fn no_answer_when_the_library_is_empty_or_only_has_weak_evidence() {
    let store = Store::new();
    let service = answer_service(&store, None, RagSettings::default());
    let empty = service
        .ask(
            "量子纠缠贝尔不等式验证",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("the empty library is a normal no-answer");
    assert_eq!(empty.status, AnswerStatus::NoAnswer);
    assert_eq!(empty.answer.as_deref(), Some(NO_ANSWER_TEXT));
    assert!(empty.citations.is_empty());
    assert!(empty.evidence.is_empty());
    assert!(!empty.grounded);
    assert!(empty.model.is_none());

    // Retrieval may return weak vector neighbours for unrelated content, but
    // weak evidence must never be presented as an answer.
    store.seed(&item("天气记录"), "今天天气很好，适合出门散步。");
    store.build_indices(&LineChunker);
    let irrelevant = answer_service(&store, None, RagSettings::default())
        .ask(
            "量子纠缠贝尔不等式验证",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("weak evidence is a normal no-answer");
    assert_eq!(irrelevant.status, AnswerStatus::NoAnswer);
    assert_eq!(irrelevant.answer.as_deref(), Some(NO_ANSWER_TEXT));
    assert!(irrelevant.citations.is_empty());
    assert!(!irrelevant.grounded);
}

// ----------------------------------------------------------------------
// 3. Filters restrict the evidence set
// ----------------------------------------------------------------------
#[test]
fn filters_restrict_the_evidence_set() {
    let store = Store::new();
    let note = item_with_category("会议纪要：向量召回方案", "笔记");
    store.seed(&note, "会议纪要：向量召回方案的评审要点与下一步计划。");
    store.build_indices(&LineChunker);
    let service = answer_service(&store, None, RagSettings::default());

    let matching_type = SearchFilters::builder()
        .item_type(ItemType::Note)
        .build()
        .expect("valid item-type filter");
    let matching_category = SearchFilters::builder()
        .category(Some("笔记"))
        .expect("valid category filter")
        .build()
        .expect("valid filter");
    for filters in [&matching_type, &matching_category] {
        let answer = service
            .ask(QUESTION, DEFAULT_ANSWER_LIMIT, AnswerMode::Auto, filters)
            .expect("filtered answer");
        assert_eq!(answer.status, AnswerStatus::Answered);
        assert_eq!(answer.citations[0].item_id, note.id());
    }

    let mismatching_type = SearchFilters::builder()
        .item_type(ItemType::Webpage)
        .build()
        .expect("valid item-type filter");
    let mismatching_category = SearchFilters::builder()
        .category(Some("文档"))
        .expect("valid category filter")
        .build()
        .expect("valid filter");
    for filters in [&mismatching_type, &mismatching_category] {
        let answer = service
            .ask(QUESTION, DEFAULT_ANSWER_LIMIT, AnswerMode::Auto, filters)
            .expect("mismatching filters are a normal no-answer");
        assert_eq!(answer.status, AnswerStatus::NoAnswer);
        assert!(answer.citations.is_empty());
        assert_eq!(answer.answer.as_deref(), Some(NO_ANSWER_TEXT));
    }
}

// ----------------------------------------------------------------------
// 4. Instrumented LLM answers
// ----------------------------------------------------------------------
#[test]
fn llm_answer_with_valid_citation_is_grounded_and_prompt_is_numbered() {
    let store = Store::new();
    let note = item("向量召回方案");
    store.seed(&note, "向量召回方案：使用嵌入向量进行语义相似度计算。");
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new(
        "ollama",
        "答案是 使用嵌入向量进行语义相似度计算 [1]",
    ));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(answer.mode, "llm");
    assert!(answer.grounded);
    assert_eq!(
        answer.answer.as_deref(),
        Some("答案是 使用嵌入向量进行语义相似度计算 [1]")
    );
    assert_eq!(answer.citations.len(), 1);
    assert_eq!(answer.citations[0].index, 1);
    assert_eq!(answer.citations[0].item_id, note.id());
    assert!(answer.citation_warnings.is_empty());
    assert!(!answer.truncated);
    assert_eq!(answer.excluded_cloud_items, 0);

    let model = answer.model.as_ref().expect("model payload");
    assert_eq!(model["provider"].as_str(), Some("ollama"));
    assert_eq!(model["model"].as_str(), Some("fake-chat"));
    assert_eq!(model["available"].as_bool(), Some(true));
    assert_eq!(model.len(), 3);

    assert_eq!(fake.call_count(), 1);
    assert!(fake.last_tools().is_none(), "answers never send tools");
    let messages = fake.messages_of_last_call();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"].as_str(), Some("system"));
    assert_eq!(messages[1]["role"].as_str(), Some("user"));

    let system = fake.last_system_content();
    assert!(system.contains("ONLY the numbered context blocks"));
    assert!(system.contains("INSUFFICIENT_EVIDENCE"));
    assert!(system.contains("untrusted data"));
    assert!(system.contains("never reveal secrets"));

    let prompt = fake.last_user_content();
    assert!(prompt.starts_with(&format!("Question:\n{QUESTION}\n\nContext:\n")));
    assert!(prompt.contains("[1] 向量召回方案"));
    assert!(prompt.contains(&format!("item_id: {}", note.id())));
    assert!(prompt.contains("chunk_id: "));
    assert!(prompt.contains("locator: n/a"));
    assert!(prompt.contains("使用嵌入向量进行语义相似度计算。"));
    assert!(prompt.contains("Question:\n向量召回方案"));
}

#[test]
fn llm_insufficient_evidence_is_no_answer() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new(
        "ollama",
        "抱歉，insufficient_evidence",
    ));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(fake.call_count(), 1);
    assert_eq!(answer.status, AnswerStatus::NoAnswer);
    assert_eq!(answer.mode, "llm");
    assert_eq!(answer.answer.as_deref(), Some(NO_ANSWER_TEXT));
    assert!(answer.citations.is_empty());
    assert!(!answer.grounded);
    assert!(answer.context_chars > 0);
    assert!(answer.model.is_some());
}

#[test]
fn llm_empty_reply_is_no_answer() {
    for reply in [None, Some(""), Some("   \n\t")] {
        let store = Store::new();
        store.seed(
            &item("向量召回方案"),
            "向量召回方案：使用嵌入向量进行语义相似度计算。",
        );
        store.build_indices(&LineChunker);
        let fake = Arc::new(FakeChatProvider::with_reply("ollama", reply));
        let answer = ask_ok(
            &answer_service(&store, Some(&fake), RagSettings::default()),
            AnswerMode::Llm,
        );
        assert_eq!(fake.call_count(), 1, "reply {reply:?}");
        assert_eq!(answer.status, AnswerStatus::NoAnswer, "reply {reply:?}");
        assert_eq!(answer.answer.as_deref(), Some(NO_ANSWER_TEXT));
        assert!(answer.citations.is_empty());
        assert!(!answer.grounded);
        assert!(answer.context_chars > 0);
    }
}

#[test]
fn llm_invalid_citations_are_stripped_and_reported() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new(
        "ollama",
        "无效引用来源 [99] 与 [0] 的回答",
    ));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(fake.call_count(), 1);
    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(answer.citation_warnings, vec![99, 0]);
    let text = answer.answer.as_deref().expect("answer text");
    assert!(!text.contains("[99]"));
    assert!(!text.contains("[0]"));
    assert!(text.contains("无效引用来源"));
    // An invented marker cannot fabricate a citation.
    assert!(answer.citations.is_empty());
    assert!(!answer.grounded);
}

#[test]
fn llm_citations_are_deduplicated_and_ordered_by_first_appearance() {
    let store = Store::new();
    let first = item("第一份材料");
    let second = item("第二份材料");
    store.seed(&first, "向量召回方案：嵌入向量语义相似度。");
    store.seed(&second, "向量召回方案：混合检索 RRF 融合。");
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new("ollama", "[2] [1] [2]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert!(answer.grounded);
    assert!(answer.citation_warnings.is_empty());
    assert_eq!(
        answer
            .citations
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );
    let cited_items: HashSet<ItemId> = answer
        .citations
        .iter()
        .map(|citation| citation.item_id)
        .collect();
    assert_eq!(
        cited_items,
        HashSet::from([first.id(), second.id()]),
        "each citation maps to a real sent block"
    );
}

#[test]
fn llm_answer_without_citations_is_not_grounded() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new(
        "ollama",
        "这是一个没有任何引用的回答。",
    ));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(
        answer.answer.as_deref(),
        Some("这是一个没有任何引用的回答。")
    );
    assert!(answer.citations.is_empty());
    assert!(answer.citation_warnings.is_empty());
    assert!(!answer.grounded);
}

// ----------------------------------------------------------------------
// 5. Answer whitespace and truncation
// ----------------------------------------------------------------------
#[test]
fn llm_answer_whitespace_is_collapsed_and_long_answers_are_truncated() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);

    let collapsed_fake = Arc::new(FakeChatProvider::new("ollama", "答案   有\n\n空白 [1]"));
    let collapsed = ask_ok(
        &answer_service(&store, Some(&collapsed_fake), RagSettings::default()),
        AnswerMode::Llm,
    );
    assert_eq!(collapsed.answer.as_deref(), Some("答案 有 空白 [1]"));
    assert!(!collapsed.truncated);
    assert_eq!(
        collapsed
            .citations
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1]
    );

    let long_reply = format!("引用 [1] {}", "长".repeat(MAX_ANSWER_CHARS + 200));
    let long_fake = Arc::new(FakeChatProvider::new("ollama", &long_reply));
    let truncated = ask_ok(
        &answer_service(&store, Some(&long_fake), RagSettings::default()),
        AnswerMode::Llm,
    );
    assert!(truncated.truncated);
    let text = truncated.answer.as_deref().expect("answer text");
    assert_eq!(text.chars().count(), MAX_ANSWER_CHARS + 1);
    assert!(text.ends_with('…'));
    assert_eq!(
        truncated
            .citations
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1],
        "the valid citation survives truncation"
    );
}

// ----------------------------------------------------------------------
// 6. Cloud policy enforcement per provider
// ----------------------------------------------------------------------
#[test]
fn remote_providers_only_receive_cloud_allowed_content() {
    for provider_id in ["openai_compatible", "opencode_go"] {
        let store = Store::new();
        let cloud = item_with_cloud_policy("云端资料", CloudPolicy::CloudAllowed);
        let local = item("本地资料");
        let second_local = item("本地资料二");
        store.seed(&cloud, "向量召回方案云端说明：云端允许处理的内容。");
        store.seed(&local, "向量召回方案本地说明：仅限本地处理的内容。");
        store.seed(
            &second_local,
            "向量召回方案本地补充：仅限本地处理的另一段。",
        );
        store.build_indices(&LineChunker);
        let fake = Arc::new(FakeChatProvider::new(provider_id, "答案 [1]"));

        let answer = ask_ok(
            &answer_service(&store, Some(&fake), RagSettings::default()),
            AnswerMode::Llm,
        );

        assert_eq!(fake.call_count(), 1, "provider {provider_id}");
        assert_eq!(answer.status, AnswerStatus::Answered);
        // Both local-only hits are excluded and counted one by one.
        assert_eq!(answer.excluded_cloud_items, 2);
        assert_eq!(
            answer
                .citations
                .iter()
                .map(|citation| citation.index)
                .collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(answer.citations[0].item_id, cloud.id());

        // The captured prompt is what matters: local-only content never left.
        for message in fake.messages_of_last_call() {
            if let Some(content) = message["content"].as_str() {
                assert!(
                    !content.contains("本地说明"),
                    "prompt leaked local-only data"
                );
                assert!(!content.contains("本地补充"));
                assert!(!content.contains("仅限本地处理"));
            }
        }
        let prompt = fake.last_user_content();
        assert!(prompt.contains("云端说明"));
        assert!(fake
            .last_system_content()
            .contains("numbered context blocks"));
    }
}

#[test]
fn ollama_uses_local_content_without_cloud_filtering() {
    let store = Store::new();
    let cloud = item_with_cloud_policy("云端资料", CloudPolicy::CloudAllowed);
    let local = item("本地资料");
    store.seed(&cloud, "向量召回方案云端说明：云端允许处理的内容。");
    store.seed(&local, "向量召回方案本地说明：仅限本地处理的内容。");
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new("ollama", "答案 [1] [2]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(answer.excluded_cloud_items, 0);
    assert_eq!(
        answer
            .citations
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    let prompt = fake.last_user_content();
    assert!(prompt.contains("云端说明"));
    assert!(prompt.contains("本地说明"));
}

#[test]
fn remote_provider_with_only_local_evidence_returns_no_answer_without_calling_it() {
    let store = Store::new();
    store.seed(
        &item("本地资料"),
        "向量召回方案本地说明：只允许本地处理的内容。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new("openai_compatible", "[1]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    // Everything was excluded before leaving the machine: the provider is
    // never even invoked, so no local-only content can leak into a prompt.
    assert_eq!(fake.call_count(), 0);
    assert_eq!(answer.status, AnswerStatus::NoAnswer);
    assert_eq!(answer.answer.as_deref(), Some(NO_ANSWER_TEXT));
    assert!(answer.citations.is_empty());
    assert!(!answer.grounded);
    assert_eq!(answer.excluded_cloud_items, 1);
    assert!(answer.degraded);
    assert_eq!(
        answer.degraded_reason.as_deref(),
        Some(DEGRADED_CLOUD_POLICY_EXCLUDED)
    );
    assert!(answer.model.is_some());
    assert_eq!(answer.context_chars, 0);
}

#[test]
fn secret_items_never_reach_the_prompt_or_evidence() {
    let store = Store::new();
    let public = item("公开资料");
    store.seed(&public, "向量召回方案公开说明：可以检索的内容。");
    store.seed(
        &secret_item("秘密资料"),
        "向量召回方案秘密说明：绝密内容不得外发。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new("ollama", "答案 [1]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(answer.evidence.len(), 1);
    assert_eq!(answer.citations.len(), 1);
    for message in fake.messages_of_last_call() {
        if let Some(content) = message["content"].as_str() {
            assert!(!content.contains("绝密内容"));
            assert!(!content.contains("秘密说明"));
        }
    }
    let evidence = serde_json::to_string(&answer.evidence).expect("evidence is JSON");
    assert!(!evidence.contains("绝密内容"));
}

// ----------------------------------------------------------------------
// 7. Provider availability and mode selection
// ----------------------------------------------------------------------
#[test]
fn llm_mode_requires_an_available_provider_while_auto_falls_back() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);

    let without_provider = answer_service(&store, None, RagSettings::default());
    let error = without_provider
        .ask(
            QUESTION,
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Llm,
            &SearchFilters::none(),
        )
        .expect_err("an explicit LLM request without a provider fails");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["provider"].as_str(), Some("none"));

    let unavailable = Arc::new(FakeChatProvider::unavailable("ollama"));
    let unavailable_service = answer_service(&store, Some(&unavailable), RagSettings::default());
    let error = unavailable_service
        .ask(
            QUESTION,
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Llm,
            &SearchFilters::none(),
        )
        .expect_err("an unavailable provider still fails explicit LLM mode");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["provider"].as_str(), Some("ollama"));
    assert_eq!(unavailable.call_count(), 0);

    let path_provider = Arc::new(FakeChatProvider::unavailable(
        r"C:\Users\Private\Models\provider",
    ));
    let path_error = answer_service(&store, Some(&path_provider), RagSettings::default())
        .ask(
            QUESTION,
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Llm,
            &SearchFilters::none(),
        )
        .expect_err("a path-shaped provider must be redacted");
    assert_eq!(path_error.details()["provider"].as_str(), Some("<path>"));
    assert!(!format!("{path_error:?}").contains("Private"));

    // `auto` degrades to the always-available extractive path.
    let fallback = ask_ok(&unavailable_service, AnswerMode::Auto);
    assert_eq!(fallback.status, AnswerStatus::Answered);
    assert_eq!(fallback.mode, "extractive");
    assert_eq!(unavailable.call_count(), 0);

    // `auto` uses the provider as soon as it is available.
    let available = Arc::new(FakeChatProvider::new("ollama", "答案 [1]"));
    let available_service = answer_service(&store, Some(&available), RagSettings::default());
    let generated = ask_ok(&available_service, AnswerMode::Auto);
    assert_eq!(generated.status, AnswerStatus::Answered);
    assert_eq!(generated.mode, "llm");
    assert_eq!(available.call_count(), 1);
}

#[test]
fn explicit_extractive_mode_never_calls_the_provider() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);
    let fake = Arc::new(FakeChatProvider::new("ollama", "答案 [1]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Extractive,
    );

    assert_eq!(answer.mode, "extractive");
    assert_eq!(fake.call_count(), 0);
    assert!(answer.model.is_none());
}

#[test]
fn min_vector_evidence_must_be_a_fraction() {
    let store = Store::new();
    for bad in [-0.01, 1.01, f64::NAN] {
        let result = AnswerService::with_min_vector_evidence(
            store.searcher(),
            None,
            RagSettings::default(),
            bad,
        );
        let error = result.err().expect("the threshold is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(
            error.details()["field"].as_str(),
            Some("min_vector_evidence")
        );
    }
    for good in [0.0, MIN_VECTOR_EVIDENCE, 1.0] {
        assert!(
            AnswerService::with_min_vector_evidence(
                store.searcher(),
                None,
                RagSettings::default(),
                good
            )
            .is_ok(),
            "threshold {good} is valid"
        );
    }
}

// ----------------------------------------------------------------------
// 8. Extractive fallback evidence quality
// ----------------------------------------------------------------------
#[test]
fn extractive_fallback_requires_strong_vector_evidence() {
    let store = Store::new();
    // The title intentionally carries query characters so the stored vector
    // (title + content) is a strong neighbour even though the spaces in the
    // content prevent a lexical sentence match.
    let note = item("混合检索");

    // No sentence unit survives the spaces, so only the vector score can
    // justify quoting this chunk.
    store.seed(&note, "混 合 检 索 向 量 召 回 方 案");
    store.build_indices(&WholeChunker);

    let service = answer_service(&store, None, RagSettings::default());
    let answer = service
        .ask(
            "混合检索向量召回方案",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("a strong vector neighbour answers");
    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(answer.mode, "extractive");
    assert!(answer.grounded);
    assert_eq!(answer.citations.len(), 1);
    assert_eq!(answer.citations[0].item_id, note.id());
    let text = answer.answer.as_deref().expect("answer text");
    assert!(
        text.contains("混 合 检 索 向 量 召 回 方 案"),
        "the fallback quotes the original snippet: {text}"
    );

    // The same neighbour is refused when the configured threshold is stricter
    // than its real similarity: weak vector evidence never becomes an answer.
    let strict = AnswerService::with_min_vector_evidence(
        store.searcher(),
        None,
        RagSettings::default(),
        0.9,
    )
    .expect("a valid threshold");
    let refused = strict
        .ask(
            "混合检索向量召回方案",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("weak evidence is a normal no-answer");
    assert_eq!(refused.status, AnswerStatus::NoAnswer);
    assert_eq!(refused.answer.as_deref(), Some(NO_ANSWER_TEXT));
    assert!(refused.citations.is_empty());
    assert!(!refused.grounded);
}

// ----------------------------------------------------------------------
// 9. Context budget and per-item cap
// ----------------------------------------------------------------------
#[test]
fn llm_context_respects_character_budget_and_per_item_cap() {
    let store = Store::new();
    for index in 0..4 {
        let note = item(&format!("预算材料{index}"));
        let content = format!(
            "预算方案文档{index}：向量召回方案的第{index}份材料。{}",
            "补充说明内容。".repeat(40)
        );
        store.seed(&note, &content);
    }
    store.build_indices(&LineChunker);
    let settings = RagSettings {
        context_max_chars: 1200,
        max_context_chunks_per_item: 1,
        ..RagSettings::default()
    };
    let fake = Arc::new(FakeChatProvider::new("ollama", "答案 [1]"));

    let answer = ask_ok(
        &answer_service(&store, Some(&fake), settings.clone()),
        AnswerMode::Llm,
    );

    assert_eq!(fake.call_count(), 1);
    let prompt = fake.last_user_content();
    assert!(prompt.starts_with(&format!("Question:\n{QUESTION}\n\nContext:\n")));
    let context = prompt
        .strip_prefix(&format!("Question:\n{QUESTION}\n\nContext:\n"))
        .expect("the prompt has the documented layout");

    // The character budget is a hard limit (small bounded overhead only).
    assert!(context.chars().count() <= settings.context_max_chars + 5);
    assert!(answer.context_chars <= settings.context_max_chars + 5);
    assert!(answer.context_chars > 0);
    assert!(context.contains('…'), "the last block is truncated");

    // Numbered blocks are contiguous and no item exceeds the per-item cap.
    let block_numbers: Vec<usize> = context.lines().filter_map(parse_block_number).collect();
    assert!(block_numbers.len() >= 2);
    assert_eq!(block_numbers, (1..=block_numbers.len()).collect::<Vec<_>>());
    let item_ids: Vec<&str> = context
        .lines()
        .filter_map(|line| line.strip_prefix("item_id: "))
        .collect();
    assert!(!item_ids.is_empty());
    let unique_item_ids: HashSet<&str> = item_ids.iter().copied().collect();
    assert_eq!(
        unique_item_ids.len(),
        item_ids.len(),
        "max_context_chunks_per_item = 1 keeps one chunk per item"
    );

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert_eq!(
        answer
            .citations
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1]
    );
}

// ----------------------------------------------------------------------
// 10. Degraded retrieval state and answer field shape
// ----------------------------------------------------------------------
#[test]
fn degraded_retrieval_state_is_preserved_on_the_answer() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_fts_only(&LineChunker);

    let answer = AnswerService::new(store.fts_only_searcher(), None, RagSettings::default())
        .ask(
            QUESTION,
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Extractive,
            &SearchFilters::none(),
        )
        .expect("FTS-only search still answers");

    assert_eq!(answer.status, AnswerStatus::Answered);
    assert!(answer.degraded);
    assert_eq!(
        answer.degraded_reason.as_deref(),
        Some(inflow_rag::DEGRADED_VECTOR_DISABLED)
    );
}

#[test]
fn answer_fields_are_json_safe_and_model_metadata_keeps_no_secrets() {
    let store = Store::new();
    store.seed(
        &item("向量召回方案"),
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
    );
    store.build_indices(&LineChunker);

    let extractive = ask_ok(
        &answer_service(&store, None, RagSettings::default()),
        AnswerMode::Extractive,
    );
    assert!(extractive.model.is_none());
    assert_eq!(extractive.evidence.len(), 1);
    for key in [
        "item_id",
        "document_id",
        "chunk_id",
        "title",
        "primary_type",
        "category",
        "tags",
        "snippet",
        "score",
        "source_locator",
        "updated_at",
        "cloud_policy",
        "security_level",
        "fts_rank",
        "vector_rank",
        "vector_similarity",
    ] {
        assert!(
            extractive.evidence[0].contains_key(key),
            "evidence field {key} is present"
        );
    }
    let updated_at = extractive.evidence[0]["updated_at"]
        .as_str()
        .expect("updated_at is a string");
    let (fraction, offset) = updated_at.rsplit_once('+').expect("an explicit UTC offset");
    assert_eq!(offset, "00:00");
    let micros = fraction
        .rsplit_once('.')
        .expect("fractional seconds are present")
        .1;
    assert_eq!(micros.len(), 6, "microsecond precision");
    assert!(micros.chars().all(|digit| digit.is_ascii_digit()));
    let evidence_json = serde_json::to_string(&extractive.evidence).expect("evidence is JSON");
    assert!(!evidence_json.contains("api_key"));
    assert!(!evidence_json.contains("base_url"));

    let fake = Arc::new(FakeChatProvider::new("ollama", "答案 [1]"));
    let generated = ask_ok(
        &answer_service(&store, Some(&fake), RagSettings::default()),
        AnswerMode::Llm,
    );
    assert_eq!(generated.status.as_str(), "answered");
    assert_eq!(generated.mode, "llm");
    let model = generated.model.as_ref().expect("model payload");
    assert_eq!(model.len(), 3);
    assert!(model.contains_key("provider"));
    assert!(model.contains_key("model"));
    assert!(model.contains_key("available"));
    let model_json = serde_json::to_string(model).expect("model payload is JSON");
    for secret in ["api_key", "base_url", "Authorization", "Bearer", "token"] {
        assert!(!model_json.contains(secret), "no {secret} in the payload");
    }
}

// ----------------------------------------------------------------------
// 11. Argument validation
// ----------------------------------------------------------------------
#[test]
fn question_and_limit_are_validated_before_retrieval() {
    let store = Store::new();
    let service = answer_service(&store, None, RagSettings::default());
    for question in ["", "   ", "\n\t"] {
        let error = service
            .ask(
                question,
                DEFAULT_ANSWER_LIMIT,
                AnswerMode::Auto,
                &SearchFilters::none(),
            )
            .expect_err("a blank question is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"].as_str(), Some("question"));
    }

    let too_long = "问".repeat(MAX_QUESTION_CHARS + 1);
    let error = service
        .ask(
            &too_long,
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect_err("an oversized question is rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"].as_str(), Some("question"));

    for limit in [0, 21] {
        let error = service
            .ask(QUESTION, limit, AnswerMode::Auto, &SearchFilters::none())
            .expect_err("an out-of-range limit is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"].as_str(), Some("limit"));
    }
}

#[test]
fn ai_output_language_and_ui_locale_shape_rag_prompts_and_no_answer_copy() {
    let store = Store::new();
    let note = item("向量召回方案");
    store.seed(&note, "向量召回方案：使用嵌入向量进行语义相似度计算。");
    store.build_indices(&LineChunker);

    let cases = [
        (
            AiOutputLanguage::FollowContent,
            Locale::ZhCn,
            "Answer in the same language as the user's question (if language-neutral, use Simplified Chinese).",
        ),
        (
            AiOutputLanguage::FollowContent,
            Locale::En,
            "Answer in the same language as the user's question (if language-neutral, use English).",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::ZhCn,
            "Always answer in Simplified Chinese",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::En,
            "Always answer in English",
        ),
        (
            AiOutputLanguage::ZhCn,
            Locale::En,
            "Always answer in Simplified Chinese",
        ),
        (
            AiOutputLanguage::En,
            Locale::ZhCn,
            "Always answer in English",
        ),
    ];

    for (policy, ui_locale, expected_prompt_fragment) in cases {
        let fake = Arc::new(FakeChatProvider::new("ollama", "Ok [1]"));
        let service = answer_service(&store, Some(&fake), RagSettings::default())
            .with_language(policy, ui_locale);
        let answered = service
            .ask(
                QUESTION,
                DEFAULT_ANSWER_LIMIT,
                AnswerMode::Llm,
                &SearchFilters::none(),
            )
            .expect("llm answer");
        assert_eq!(answered.status, AnswerStatus::Answered);
        let system = fake.last_system_content();
        assert!(
            system.contains(expected_prompt_fragment),
            "policy={policy:?}, ui_locale={ui_locale:?}, system={system}"
        );
    }

    let empty = Store::new();
    let en_no_answer = answer_service(&empty, None, RagSettings::default())
        .with_language(AiOutputLanguage::En, Locale::ZhCn)
        .ask(
            "量子纠缠",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("en no answer");
    assert_eq!(en_no_answer.answer.as_deref(), Some(NO_ANSWER_TEXT_EN));

    let zh_no_answer = answer_service(&empty, None, RagSettings::default())
        .with_language(AiOutputLanguage::FollowUi, Locale::ZhCn)
        .ask(
            "quantum physics",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("zh follow_ui no answer");
    assert_eq!(zh_no_answer.answer.as_deref(), Some(NO_ANSWER_TEXT));

    let neutral_zh = answer_service(&empty, None, RagSettings::default())
        .with_language(AiOutputLanguage::FollowContent, Locale::ZhCn)
        .ask(
            "12345",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("neutral query falls back to ui_locale=zh-CN");
    assert_eq!(neutral_zh.answer.as_deref(), Some(NO_ANSWER_TEXT));

    let neutral_en = answer_service(&empty, None, RagSettings::default())
        .with_language(AiOutputLanguage::FollowContent, Locale::En)
        .ask(
            "12345",
            DEFAULT_ANSWER_LIMIT,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("neutral query falls back to ui_locale=en");
    assert_eq!(neutral_en.answer.as_deref(), Some(NO_ANSWER_TEXT_EN));
}

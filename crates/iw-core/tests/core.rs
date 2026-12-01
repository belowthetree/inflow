//! End-to-end tests of the M1.5 facade: capture, list, search, detail,
//! persistence after a restart, and the transaction/rollback guarantees.

use chrono::DateTime;
use sha2::{Digest, Sha256};

use iw_core::dto::CaptureTextInput;
use iw_core::IwCore;
use iw_domain::enums::{
    ActorKind, CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use iw_domain::ids::{AssetId, ItemId, SourceId};
use iw_domain::limits;
use iw_domain::models::{Asset, Item, JsonMap, Source};
use iw_domain::retrieval::SearchFilters;
use iw_domain::validate::utc_now;
use iw_domain::{ErrorCode, IwError};
use iw_storage::db::Db;
use iw_storage::index;
use iw_storage::repositories;
use iw_storage::search::search_chunks;
use iw_testkit::TempDataDir;

fn input(text: &str) -> CaptureTextInput {
    CaptureTextInput {
        text: text.to_owned(),
        title: None,
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    }
}

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a storage handle")
}

fn count(db: &Db, sql: &str) -> i64 {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("count rows"))
    })
    .expect("read a count")
}

fn sha256_hex(value: &str) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[test]
fn open_reports_a_data_directory_failure_before_creating_a_database() {
    let dir = TempDataDir::new();
    let blocker = dir.join("blocked-root");
    std::fs::write(&blocker, b"not a directory").expect("write the blocker");

    let error = IwCore::open(Some(&blocker))
        .err()
        .expect("must refuse to start");
    assert_eq!(error.code(), ErrorCode::DataDirectoryError);
    assert!(
        !dir.join("infoworld.db").exists(),
        "no database may be created when the data directory cannot be prepared"
    );
    assert!(blocker.is_file(), "the blocker must be left untouched");
}

#[test]
fn capture_text_persists_item_source_document_revision_and_chunks() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let text = "# 会议纪要\n\n讨论数据库设计。\n\n第二段内容。";
    let result = core.capture_text(input(text)).expect("capture the text");
    assert!(
        result.job_id.is_some(),
        "text capture enqueues its embed_document job"
    );

    let item = result.item;
    assert_eq!(item.title, "会议纪要");
    assert_eq!(item.primary_type, ItemType::Note);
    assert_eq!(item.security_level, SecurityLevel::Normal);
    assert_eq!(item.category.as_deref(), Some("笔记"));
    assert_eq!(item.format, Some(ItemFormat::Text));
    assert!(
        item.tags.contains(&"会议".to_owned()),
        "keyword tags: {:?}",
        item.tags
    );
    assert_eq!(item.content, text, "the exact text must be preserved");
    assert_eq!(item.revision, 1);
    assert_eq!(item.created_at, item.updated_at);
    assert_eq!(item.save_mode, StorageMode::Inline);
    assert_eq!(item.source.kind, SourceKind::Text);
    assert_eq!(item.source.label, "手动输入");
    let expected_location = format!("inline:{}", item.id);
    assert_eq!(
        item.source.location.as_deref(),
        Some(expected_location.as_str())
    );

    // The wire shape the desktop consumes: camelCase, enum literals and an
    // RFC3339 timestamp.
    let wire = serde_json::to_value(&item).expect("serialise the item");
    assert_eq!(wire["primaryType"], "note");
    assert_eq!(wire["format"], "text");
    assert_eq!(wire["saveMode"], "inline");
    assert_eq!(wire["securityLevel"], "normal");
    assert_eq!(wire["source"]["kind"], "text");
    assert_eq!(wire["source"]["label"], "手动输入");
    assert_eq!(wire["source"]["location"], expected_location);
    assert_eq!(wire["revision"], serde_json::json!(1));
    let created_at = wire["createdAt"].as_str().expect("createdAt is a string");
    DateTime::parse_from_rfc3339(created_at).expect("createdAt is RFC3339");

    // List and detail return the very same aggregate as the capture result.
    let listed = core.list(10, 0).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(serde_json::to_value(&listed[0]).expect("list wire"), wire);
    let loaded = core.get_item(&item.id).expect("get").expect("present");
    assert_eq!(serde_json::to_value(&loaded).expect("detail wire"), wire);

    let db = storage_db(&dir);
    let item_id = ItemId::parse(&item.id, "item_id").expect("item id");
    assert_eq!(db.read(repositories::count_items).expect("count"), 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM jobs"), 2);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'embed_document' AND status = 'queued'"
        ),
        1,
        "the capture transaction must enqueue exactly one embed_document job"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'process_pipeline' AND status = 'queued'"
        ),
        1,
        "the capture transaction must enqueue exactly one process_pipeline job"
    );

    let sources = db
        .read(|connection| repositories::sources_for_item(connection, item_id))
        .expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].kind(), SourceKind::Text);
    assert_eq!(sources[0].uri(), expected_location);
    assert!(sources[0].source_app().is_none());

    let documents = db
        .read(|connection| repositories::documents_for_item(connection, item_id))
        .expect("documents");
    assert_eq!(documents.len(), 1);
    let document = &documents[0];
    assert_eq!(document.revision(), 1);
    assert_eq!(document.canonical_text(), text);
    assert_eq!(document.parser_id(), "core.text");
    assert_eq!(document.parser_version(), "1");
    assert_eq!(document.content_hash(), sha256_hex(text));

    let revisions = db
        .read(|connection| repositories::revisions_for_item(connection, item_id))
        .expect("revisions");
    assert_eq!(revisions.len(), 1);
    let revision = &revisions[0];
    assert_eq!(revision.revision(), 1);
    assert_eq!(revision.actor(), ActorKind::User);
    assert_eq!(revision.patch()["operation"], "capture_text");
    let details = revision.patch()["details"]
        .as_object()
        .expect("details object");
    assert_eq!(details["document_id"], document.id().to_string());
    assert_eq!(details["content_hash"], sha256_hex(text));
    assert_eq!(details["title"], "会议纪要");

    // The active generation holds the chunk, its FTS mirror is searchable by a
    // word that only appears in the heading, and the span points at the text.
    let generation = db.read(index::active_generation).expect("generation");
    assert_eq!(generation, 1);
    let chunks = db
        .read(|connection| repositories::chunks_for_document(connection, document.id(), generation))
        .expect("chunks");
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.ordinal(), 0);
    assert_eq!(chunk.generation(), generation);
    assert_eq!(chunk.chunker_version(), limits::CHUNKER_VERSION);
    assert_eq!(chunk.heading(), Some("会议纪要"));
    assert_eq!(chunk.content(), "讨论数据库设计。\n\n第二段内容。");
    assert_eq!(chunk.revision(), 1);
    let chars: Vec<char> = text.chars().collect();
    let start = usize::try_from(chunk.char_start()).expect("start");
    let end = usize::try_from(chunk.char_end()).expect("end");
    assert!(end > start && end <= chars.len());
    let spanned: String = chars[start..end].iter().collect();
    assert!(spanned.contains(chunk.content()));

    let heading_hits = db
        .read(|connection| {
            search_chunks(
                connection,
                "会议纪要",
                10,
                generation,
                &SearchFilters::none(),
            )
        })
        .expect("search the heading word");
    assert_eq!(heading_hits.len(), 1);
    assert_eq!(heading_hits[0].item_id(), item_id);
    let body_hits = db
        .read(|connection| {
            search_chunks(
                connection,
                "第二段内容",
                10,
                generation,
                &SearchFilters::none(),
            )
        })
        .expect("search the body word");
    assert_eq!(body_hits.len(), 1);
}

#[test]
fn explicit_titles_are_normalised_and_missing_titles_are_derived() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let explicit = core
        .capture_text(CaptureTextInput {
            text: "正文内容。".to_owned(),
            title: Some("  项目   周报  ".to_owned()),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture with an explicit title")
        .item;
    assert_eq!(explicit.title, "项目 周报");

    let derived = core
        .capture_text(input("## 设计评审\n\n正文。"))
        .expect("capture with a derived title")
        .item;
    assert_eq!(derived.title, "设计评审");

    let blank = core
        .capture_text(CaptureTextInput {
            text: "正文内容。".to_owned(),
            title: Some("   ".to_owned()),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect_err("an explicit blank title must be rejected");
    assert_eq!(blank.code(), ErrorCode::ValidationError);
    assert_eq!(blank.details()["field"], "title");

    let overlong = core
        .capture_text(CaptureTextInput {
            text: "正文内容。".to_owned(),
            title: Some("x".repeat(limits::MAX_TITLE_LENGTH + 1)),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect_err("an overlong title must be rejected");
    assert_eq!(overlong.code(), ErrorCode::ValidationError);
    assert_eq!(overlong.details()["field"], "title");

    assert_eq!(
        core.list(10, 0).expect("list").len(),
        2,
        "rejected captures must not be stored"
    );
}

#[test]
fn capture_text_rejects_blank_secret_and_oversized_input_without_writing() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    for blank in ["", "   ", "\n\t \r\n"] {
        let error = core
            .capture_text(input(blank))
            .expect_err("blank text must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{blank:?}");
        assert_eq!(error.details()["field"], "text");
    }

    let secret = core
        .capture_text(CaptureTextInput {
            text: "秘密内容".to_owned(),
            title: None,
            security_level: Some(SecurityLevel::Secret),
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect_err("secret must be refused");
    assert_eq!(secret.code(), ErrorCode::SecretNotSupported);
    assert_eq!(secret.details()["field"], "security_level");

    let oversized = "a".repeat(limits::MAX_TEXT_CHARS + 1);
    let error = core
        .capture_text(input(&oversized))
        .expect_err("oversized text must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "text");
    assert_eq!(
        error.details()["max_length"],
        serde_json::json!(limits::MAX_TEXT_CHARS)
    );

    let db = storage_db(&dir);
    for table in [
        "items",
        "sources",
        "documents",
        "documents_fts",
        "chunks",
        "chunks_fts",
        "revisions",
    ] {
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table} must stay empty"
        );
    }
    assert!(core.list(10, 0).expect("list").is_empty());

    // `private` is supported and persisted.
    let private = core
        .capture_text(CaptureTextInput {
            text: "私密笔记".to_owned(),
            title: None,
            security_level: Some(SecurityLevel::Private),
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("private is supported")
        .item;
    assert_eq!(private.security_level, SecurityLevel::Private);
}

#[test]
fn list_returns_newest_first_and_validates_the_page_size() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let mut captured = Vec::new();
    for index in 0..3 {
        captured.push(
            core.capture_text(input(&format!("第{index}条 列表排序正文")))
                .expect("capture")
                .item,
        );
    }

    let all = core.list(10, 0).expect("list");
    assert_eq!(all.len(), 3);
    for pair in all.windows(2) {
        assert!(
            pair[0].created_at > pair[1].created_at
                || (pair[0].created_at == pair[1].created_at && pair[0].id > pair[1].id),
            "list must be ordered created_at DESC, id DESC"
        );
    }
    let listed: Vec<&str> = all.iter().map(|item| item.id.as_str()).collect();
    for item in &captured {
        assert!(listed.contains(&item.id.as_str()), "{} is missing", item.id);
    }

    let first_page = core.list(2, 0).expect("first page");
    assert_eq!(first_page.len(), 2);
    assert_eq!(first_page[0].id, all[0].id);
    assert_eq!(first_page[1].id, all[1].id);
    let second_page = core.list(2, 1).expect("offset page");
    assert_eq!(second_page.len(), 2);
    assert_eq!(second_page[0].id, all[1].id);
    assert_eq!(second_page[1].id, all[2].id);
    assert!(core.list(10, 3).expect("past the end").is_empty());
    assert_eq!(core.list(200, 0).expect("largest page").len(), 3);

    for invalid in [0u32, 201] {
        let error = core.list(invalid, 0).expect_err("invalid page size");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "limit");
        assert_eq!(error.details()["max"], serde_json::json!(200));
    }
}

#[test]
fn search_finds_english_and_chinese_terms_including_two_character_queries() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let english = core
        .capture_text(input(
            "Meeting notes about the database design and the query planner",
        ))
        .expect("capture english")
        .item;
    let chinese = core
        .capture_text(input("记忆系统设计：讨论索引代际与检索"))
        .expect("capture chinese")
        .item;

    let english_hits = core.search("database", 10).expect("english search");
    assert_eq!(english_hits.len(), 1);
    assert_eq!(english_hits[0].id, english.id);

    let upper = core
        .search("DATABASE", 10)
        .expect("case-insensitive search");
    assert_eq!(upper.len(), 1);
    assert_eq!(upper[0].id, english.id);

    // Two-character Chinese cannot be answered by the trigram index; the
    // storage layer takes the bound LIKE path and must still match.
    let short = core.search("记忆", 10).expect("two-character search");
    assert_eq!(short.len(), 1);
    assert_eq!(short[0].id, chinese.id);

    let long = core.search("记忆系统", 10).expect("FTS Chinese search");
    assert_eq!(long.len(), 1);
    assert_eq!(long[0].id, chinese.id);

    let second = core.search("索引代际", 10).expect("second Chinese search");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].id, chinese.id);

    assert!(core
        .search("nonexistentword", 10)
        .expect("missing term")
        .is_empty());

    for invalid in [0u32, 101] {
        let error = core.search("database", invalid).expect_err("invalid limit");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "limit");
        assert_eq!(error.details()["max"], serde_json::json!(100));
    }

    for unusable in ["", "   ", "，。！？ "] {
        let error = core.search(unusable, 10).expect_err("unusable query");
        assert_eq!(error.code(), ErrorCode::InvalidQuery, "{unusable:?}");
        assert_eq!(error.details()["field"], "query");
    }
}

#[test]
fn search_deduplicates_items_and_keeps_the_ranked_order() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    // Two short chunks of the first item contain the term (the heading between
    // them starts a second chunk), so both rank ahead of the other items' only
    // (longer) hits and a naive candidate cut would drop them from the page.
    let first = core
        .capture_text(input("共用检索词\n\n# 甲\n\n共用检索词"))
        .expect("capture the first item")
        .item;
    let second = core
        .capture_text(input("共用检索词 别的文档"))
        .expect("capture the second item")
        .item;
    let third = core
        .capture_text(input("共用检索词 第三份文档"))
        .expect("capture the third item")
        .item;
    assert_ne!(first.id, second.id);
    assert_ne!(second.id, third.id);

    let db = storage_db(&dir);
    let raw_ids = db
        .read(|connection| {
            let generation = index::active_generation(connection)?;
            let hits = search_chunks(
                connection,
                "共用检索词",
                10,
                generation,
                &SearchFilters::none(),
            )?;
            Ok(hits
                .iter()
                .map(|hit| hit.item_id().to_string())
                .collect::<Vec<String>>())
        })
        .expect("raw chunk search");
    assert!(
        raw_ids.iter().filter(|id| **id == first.id).count() >= 2,
        "the first item must have several ranked chunk hits: {raw_ids:?}"
    );
    assert!(
        raw_ids.iter().take(2).all(|id| *id == first.id),
        "the fixture must rank both hits of the first item ahead of the other \
         items, otherwise the candidate window would not be exercised: {raw_ids:?}"
    );

    let mut expected: Vec<String> = Vec::new();
    for id in &raw_ids {
        if !expected.contains(id) {
            expected.push(id.clone());
        }
    }
    assert_eq!(expected.len(), 3);
    let expected_ids: Vec<&str> = expected.iter().map(String::as_str).collect();

    let hits = core.search("共用检索词", 10).expect("search");
    let ids: Vec<&str> = hits.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, expected, "items must be deduplicated in rank order");

    // Deduplication happens *after* reading a candidate window: with limit=2 the
    // two hits of the first item must not consume both slots, and the page must
    // still be cut to the requested size.
    let two = core.search("共用检索词", 2).expect("two-item search");
    let two_ids: Vec<&str> = two.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        two_ids,
        expected_ids[..2],
        "limit=2 must return the top two items even though one item has two ranked hits"
    );

    let limited = core.search("共用检索词", 1).expect("limited search");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].id, expected[0]);
}

#[test]
fn reopening_the_core_keeps_the_library_list_and_search() {
    let dir = TempDataDir::new();
    let (chinese_id, english_id, chinese_created) = {
        let core = open_core(&dir);
        let chinese = core
            .capture_text(input("记忆系统设计：讨论索引代际"))
            .expect("capture chinese")
            .item;
        let english = core
            .capture_text(input("Meeting notes about database design"))
            .expect("capture english")
            .item;
        (chinese.id, english.id, chinese.created_at)
    };

    let reopened = open_core(&dir);
    let listed = reopened.list(10, 0).expect("list after the restart");
    assert_eq!(listed.len(), 2);
    let ids: Vec<&str> = listed.iter().map(|item| item.id.as_str()).collect();
    assert!(ids.contains(&chinese_id.as_str()));
    assert!(ids.contains(&english_id.as_str()));

    let chinese = reopened
        .get_item(&chinese_id)
        .expect("get after the restart")
        .expect("present after the restart");
    assert_eq!(chinese.content, "记忆系统设计：讨论索引代际");
    assert_eq!(chinese.created_at, chinese_created);

    assert_eq!(
        reopened.search("记忆系统", 10).expect("FTS search").len(),
        1
    );
    assert_eq!(
        reopened
            .search("记忆", 10)
            .expect("two-character search")
            .len(),
        1
    );
    assert_eq!(
        reopened
            .search("database", 10)
            .expect("english search")
            .len(),
        1
    );
}

#[test]
fn get_item_reports_invalid_ids_and_hides_missing_or_deleted_items() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item = core
        .capture_text(input("会被软删除的笔记"))
        .expect("capture")
        .item;

    for invalid in ["", "not-a-uuid", "123e4567e89b42d3a456426614174000x"] {
        let error = core.get_item(invalid).expect_err("invalid id");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{invalid:?}");
        assert_eq!(error.details()["field"], "item_id");
    }

    let missing = "123e4567-e89b-42d3-a456-426614174000";
    assert!(
        core.get_item(missing)
            .expect("missing is not an error")
            .is_none(),
        "an absent item is Ok(None)"
    );

    let db = storage_db(&dir);
    let item_id = ItemId::parse(&item.id, "item_id").expect("item id");
    db.write(|transaction| {
        let stored = repositories::get_item(transaction, item_id, true)?.expect("stored item");
        let deleted = stored.with_deleted_at(Some(utc_now()));
        repositories::update_item(transaction, &deleted)?;
        Ok(())
    })
    .expect("soft delete the item");

    assert!(
        core.get_item(&item.id).expect("soft-deleted get").is_none(),
        "a soft-deleted item is Ok(None)"
    );
    assert!(core.list(10, 0).expect("list").is_empty());
    assert!(core.search("会被软删除", 10).expect("search").is_empty());
}

#[test]
fn library_items_map_every_source_and_storage_mode_like_the_desktop() {
    let dir = TempDataDir::new();
    let db = storage_db(&dir);
    let now = utc_now();
    let digest = "a".repeat(64);

    // File and URL rows are seeded directly: M1.5 only captures text, but the
    // list/detail mapping must already describe the rows M2+ will write.
    let file_item = Item::from_parts(
        ItemId::new_v7(),
        "合同.pdf",
        ItemType::Document,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        Some("文档"),
        &[],
        Some("pdf"),
    )
    .expect("file item");
    let file_source = Source::from_parts(
        SourceId::new_v7(),
        file_item.id(),
        SourceKind::File,
        "C:\\docs\\合同.pdf",
        now,
        None,
        JsonMap::new(),
    )
    .expect("file source");
    let asset = Asset::from_parts(
        AssetId::new_v7(),
        file_item.id(),
        StorageMode::Managed,
        "合同.pdf",
        "application/pdf",
        12,
        &digest,
        now,
        Some(&format!("aa/bb/{digest}")),
    )
    .expect("asset");

    let url_item = Item::from_parts(
        ItemId::new_v7(),
        "Example",
        ItemType::Webpage,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        Some("网页"),
        &[],
        None,
    )
    .expect("url item");
    let url_source = Source::from_parts(
        SourceId::new_v7(),
        url_item.id(),
        SourceKind::Url,
        "https://example.com/a?b=1",
        now,
        None,
        JsonMap::new(),
    )
    .expect("url source");

    let orphan_item = Item::from_parts(
        ItemId::new_v7(),
        "无来源条目",
        ItemType::Other,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("orphan item");

    db.write(|transaction| {
        repositories::insert_item(transaction, &file_item)?;
        repositories::add_source(transaction, &file_source)?;
        repositories::add_asset(transaction, &asset)?;
        repositories::insert_item(transaction, &url_item)?;
        repositories::add_source(transaction, &url_source)?;
        repositories::insert_item(transaction, &orphan_item)
    })
    .expect("seed the file and URL rows");
    drop(db);

    let core = open_core(&dir);
    let file = core
        .get_item(&file_item.id().to_string())
        .expect("get file")
        .expect("present");
    assert_eq!(
        file.content, "",
        "a file without a parsed document has empty content"
    );
    assert_eq!(file.source.kind, SourceKind::File);
    assert_eq!(file.source.label, "合同.pdf");
    assert_eq!(
        file.source.location.as_deref(),
        Some("C:\\docs\\合同.pdf"),
        "a file location is the source path"
    );
    assert_eq!(file.save_mode, StorageMode::Managed);
    assert_eq!(file.format, Some(ItemFormat::Pdf));
    assert_eq!(file.category.as_deref(), Some("文档"));

    let url = core
        .get_item(&url_item.id().to_string())
        .expect("get url")
        .expect("present");
    assert_eq!(url.source.kind, SourceKind::Url);
    assert_eq!(url.source.label, "example.com");
    assert_eq!(
        url.source.location.as_deref(),
        Some("https://example.com/a?b=1")
    );
    assert_eq!(url.save_mode, StorageMode::Inline);
    assert_eq!(url.format, None);

    let orphan = core
        .get_item(&orphan_item.id().to_string())
        .expect("get orphan")
        .expect("present");
    assert_eq!(orphan.source.kind, SourceKind::Text);
    assert_eq!(orphan.source.label, "未知来源");
    assert_eq!(orphan.source.location, None);
    assert_eq!(orphan.save_mode, StorageMode::Inline);

    let listed = core.list(10, 0).expect("list");
    assert_eq!(listed.len(), 3);
    let ids: Vec<&str> = listed.iter().map(|item| item.id.as_str()).collect();
    for item in [&file_item, &url_item, &orphan_item] {
        let id = item.id().to_string();
        assert!(ids.contains(&id.as_str()), "{id} is missing from the list");
    }
}

#[test]
fn a_failure_in_any_capture_step_rolls_the_whole_capture_back() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);

    // A genuine write failure at the last step (the revision insert), injected
    // with a SQLite trigger instead of a test-only hook in production code.
    db.write(|transaction| {
        transaction
            .execute(
                "CREATE TRIGGER infoworld_test_fail_revision BEFORE INSERT ON revisions \
                 BEGIN SELECT RAISE(ABORT, 'injected revision failure'); END",
                [],
            )
            .map_err(|error| {
                IwError::storage(format!("failed to install the test trigger: {error}"))
            })?;
        Ok(())
    })
    .expect("install the failure trigger");

    let error = core
        .capture_text(input("这条收入必须整体回滚"))
        .expect_err("the capture must fail");
    assert_eq!(error.code(), ErrorCode::StorageError);

    for table in [
        "items",
        "sources",
        "documents",
        "documents_fts",
        "chunks",
        "chunks_fts",
        "revisions",
        "jobs",
    ] {
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table} must be rolled back"
        );
    }
    let status = index::status(&db, limits::CHUNKER_VERSION).expect("index status");
    assert_eq!(status.active_generation, 1);
    assert_eq!(status.chunk_count, 0);
    assert_eq!(status.document_count, 0);
    assert!(core.list(10, 0).expect("list after the failure").is_empty());

    db.write(|transaction| {
        transaction
            .execute("DROP TRIGGER infoworld_test_fail_revision", [])
            .map_err(|error| {
                IwError::storage(format!("failed to drop the test trigger: {error}"))
            })?;
        Ok(())
    })
    .expect("remove the failure trigger");

    let captured = core
        .capture_text(input("触发器移除后可以正常收入"))
        .expect("capture after the trigger is gone");
    assert_eq!(captured.item.revision, 1);
    assert_eq!(core.list(10, 0).expect("list").len(), 1);
    assert_eq!(
        core.search("触发器移除", 10).expect("search").len(),
        1,
        "the capture after the rollback must be searchable"
    );
}

#[test]
fn the_core_is_shareable_across_threads() {
    let dir = TempDataDir::new();
    let core = std::sync::Arc::new(open_core(&dir));
    let worker = std::sync::Arc::clone(&core);
    let handle = std::thread::spawn(move || {
        worker
            .capture_text(input("来自后台线程的笔记"))
            .expect("capture on a worker thread")
            .item
            .id
    });
    let captured_id = handle.join().expect("worker thread");

    assert_eq!(core.list(10, 0).expect("list").len(), 1);
    assert!(core.get_item(&captured_id).expect("get").is_some());
}

#[test]
fn capture_text_cloud_policy_defaults_to_cloud_allowed_and_honours_local_only() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // The current default: text without a cloud policy may use remote models.
    let default = core
        .capture_text(input("默认云策略正文"))
        .expect("capture with the default policy")
        .item;
    assert_eq!(default.cloud_policy, CloudPolicy::CloudAllowed);
    let loaded = core
        .get_item(&default.id)
        .expect("get the default item")
        .expect("the default item exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        core.get_item_detail(&default.id).expect("default detail")["cloud_policy"],
        "cloud_allowed"
    );

    // An explicit local_only still opts the text out of remote processing.
    let mut local_input = input("只允许本地处理的正文");
    local_input.cloud_policy = Some(CloudPolicy::LocalOnly);
    let local = core
        .capture_text(local_input)
        .expect("capture with an explicit local policy")
        .item;
    assert_eq!(local.cloud_policy, CloudPolicy::LocalOnly);
    let loaded = core
        .get_item(&local.id)
        .expect("get the local-only item")
        .expect("the local-only item exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item_detail(&local.id).expect("local-only detail")["cloud_policy"],
        "local_only"
    );

    // A caller may opt the text into remote-model processing explicitly.
    let mut allowed_input = input("允许远端模型处理的正文");
    allowed_input.cloud_policy = Some(CloudPolicy::CloudAllowed);
    let allowed = core
        .capture_text(allowed_input)
        .expect("capture with an explicit cloud policy")
        .item;
    assert_eq!(allowed.cloud_policy, CloudPolicy::CloudAllowed);
    let loaded = core
        .get_item(&allowed.id)
        .expect("get the cloud-allowed item")
        .expect("the cloud-allowed item exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        core.get_item_detail(&allowed.id)
            .expect("cloud-allowed detail")["cloud_policy"],
        "cloud_allowed"
    );
}

#[test]
fn update_item_changes_cloud_policy_and_rejects_unknown_values() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text({
            let mut input = input("云策略更新正文");
            input.cloud_policy = Some(CloudPolicy::LocalOnly);
            input
        })
        .expect("capture the policy note")
        .item;
    assert_eq!(captured.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(captured.revision, 1);

    let mut patch = JsonMap::new();
    patch.insert(
        "cloud_policy".to_owned(),
        serde_json::json!("cloud_allowed"),
    );
    let updated = core
        .update_item(&captured.id, 1, &patch)
        .expect("update the cloud policy");
    assert_eq!(updated["cloud_policy"], "cloud_allowed");
    assert_eq!(updated["current_revision"], 2);

    let loaded = core
        .get_item(&captured.id)
        .expect("get the updated item")
        .expect("the updated item exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(loaded.revision, 2, "one revision per metadata update");
    assert_eq!(
        core.get_item_detail(&captured.id).expect("updated detail")["cloud_policy"],
        "cloud_allowed"
    );

    // `null` means "leave the policy unchanged" even when another field is set.
    let mut title_patch = JsonMap::new();
    title_patch.insert("title".to_owned(), serde_json::json!("云策略标题"));
    title_patch.insert("cloud_policy".to_owned(), serde_json::Value::Null);
    let retitled = core
        .update_item(&captured.id, 2, &title_patch)
        .expect("update the title with a null policy");
    assert_eq!(retitled["current_revision"], 3);
    assert_eq!(retitled["cloud_policy"], "cloud_allowed");
    let loaded = core
        .get_item(&captured.id)
        .expect("get after the title update")
        .expect("the item still exists");
    assert_eq!(loaded.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(loaded.title, "云策略标题");

    // An unknown value is a field-scoped validation error and writes nothing.
    let mut invalid = JsonMap::new();
    invalid.insert("cloud_policy".to_owned(), serde_json::json!("sometimes"));
    let error = core
        .update_item(&captured.id, 3, &invalid)
        .expect_err("an unknown cloud policy must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "cloud_policy");
    assert_eq!(
        error.details()["allowed"],
        serde_json::json!(["local_only", "cloud_allowed"])
    );
    let unchanged = core
        .get_item(&captured.id)
        .expect("get after the rejected update")
        .expect("the item still exists");
    assert_eq!(unchanged.revision, 3, "a rejected patch must not write");
    assert_eq!(unchanged.cloud_policy, CloudPolicy::CloudAllowed);

    // A non-string value is the same validation_error.
    let mut wrong_type = JsonMap::new();
    wrong_type.insert("cloud_policy".to_owned(), serde_json::json!(true));
    let error = core
        .update_item(&captured.id, 3, &wrong_type)
        .expect_err("a non-string cloud policy must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "cloud_policy");
}

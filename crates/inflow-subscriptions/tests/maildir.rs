use std::fs;
use std::path::Path;

use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::ErrorCode;
use inflow_subscriptions::{
    FetchBatchOutcome, LocalMaildirConfig, LocalMaildirConnector, SubscriptionConnector,
    SubscriptionCredential, SyncCursor, SyncFetchOptions, MAX_EMAIL_RAW_BYTES,
};
use inflow_testkit::TempDataDir;
use serde_json::json;

fn write_eml(path: &Path, msg_id: &str, subject: &str, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let raw = format!(
        "From: \"Newsletter\" <news@example.com>\r\nTo: reader@example.com\r\nSubject: {subject}\r\nDate: Mon, 15 Jan 2026 09:00:00 +0000\r\nMessage-ID: <{msg_id}>\r\nList-Unsubscribe: <mailto:unsub@example.com>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    );
    fs::write(path, raw.as_bytes()).expect("write eml");
}

#[test]
fn maildir_config_validates_absolute_path_and_bounds() {
    let rel_err = LocalMaildirConfig::from_value(&json!({
        "rootPath": "relative/maildir",
    }))
    .expect_err("relative path rejected");
    assert_eq!(rel_err.code(), ErrorCode::ValidationError);

    let bad_days = LocalMaildirConfig::from_value(&json!({
        "rootPath": TempDataDir::new().path().to_string_lossy().to_string(),
        "lookbackDays": 99999,
    }))
    .expect_err("lookback out of range");
    assert_eq!(bad_days.code(), ErrorCode::ValidationError);
}

#[test]
fn maildir_scans_maildir_subfolders_and_plain_eml_read_only_without_reingest_on_flag_rename() {
    let dir = TempDataDir::new();
    let root = dir.path().join("MailArchive");
    fs::create_dir_all(root.join("new")).expect("new");
    fs::create_dir_all(root.join("cur")).expect("cur");
    fs::create_dir_all(root.join("tmp")).expect("tmp");
    fs::create_dir_all(root.join(".Work.Reports").join("cur")).expect("sub cur");

    let f_new = root.join("new").join("1700000001.M100.host");
    let f_cur = root.join("cur").join("1700000002.M200.host;2,S");
    let f_tmp = root.join("tmp").join("1700000003.M300.host");
    let f_sub = root
        .join(".Work.Reports")
        .join("cur")
        .join("1700000004.M400.host;2,S");
    let f_plain = root.join("exported.eml");

    write_eml(&f_new, "m1@example.com", "New Bucket Mail", "Body 1");
    write_eml(&f_cur, "m2@example.com", "Cur Bucket Mail", "Body 2");
    write_eml(&f_tmp, "m3@example.com", "Tmp Should Be Ignored", "Body 3");
    write_eml(&f_sub, "m4@example.com", "Subfolder Report", "Body 4");
    write_eml(&f_plain, "m5@example.com", "Plain EML File", "Body 5");

    let connector = LocalMaildirConnector::new();
    assert_eq!(connector.kind(), SubscriptionKind::LocalMaildir);

    let cfg = json!({
        "rootPath": root.to_string_lossy().to_string(),
        "includeSubfolders": true,
        "lookbackDays": 0,
        "initialMaxItems": 30
    });

    // Credentials are strictly rejected for local_maildir
    let cred_err = connector
        .test_connection(
            &cfg,
            Some(&SubscriptionCredential::HttpBearer {
                header_name: None,
                token: "x".to_owned(),
            }),
        )
        .expect_err("local_maildir rejects credentials");
    assert_eq!(cred_err.code(), ErrorCode::ValidationError);

    let probe = connector.test_connection(&cfg, None).expect("probe");
    assert!(probe.ok);
    assert_eq!(probe.resolved_kind, SubscriptionKind::LocalMaildir);
    assert_eq!(probe.resolved_title.as_deref(), Some("MailArchive"));
    assert_eq!(probe.sample_count, 4); // tmp ignored
    assert_eq!(probe.mailboxes, vec!["INBOX", "Work/Reports"]);

    let FetchBatchOutcome::Entries {
        entries,
        candidate_cursor: cursor1,
        has_more,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 30,
                max_batch_bytes: None,
            },
        )
        .expect("initial sync")
    else {
        panic!("expected entries");
    };
    assert!(!has_more);
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|e| e.item_type == ItemType::Email));
    assert!(entries
        .iter()
        .all(|e| !e.title.contains("Tmp Should Be Ignored")));
    assert!(entries.iter().any(|e| {
        e.title == "Subfolder Report" && e.metadata["email"]["mailbox"] == json!("Work/Reports")
    }));

    // Read-only invariant: original `new/` file must NOT have been moved to `cur/`!
    assert!(f_new.exists(), "connector must stay strictly read-only");
    assert!(f_tmp.exists());

    // Simulate an external Maildir client moving `new/<base>` -> `cur/<base>;2,S`
    // (or `:2,S` on POSIX): base identifier stays identical so incremental sync emits 0 entries!
    let moved_to_cur = root.join("cur").join("1700000001.M100.host;2,S");
    fs::rename(&f_new, &moved_to_cur).expect("external mail client move");

    let FetchBatchOutcome::Entries {
        entries: entries2,
        candidate_cursor: cursor2,
        ..
    } = connector
        .fetch_incremental(&cfg, &cursor1, None, &SyncFetchOptions::default())
        .expect("post-rename incremental sync")
    else {
        panic!("expected entries");
    };
    assert!(
        entries2.is_empty(),
        "Maildir flag move new->cur:2,S must keep cursor identity"
    );

    // Deleting a file from disk prunes its stale hash cleanly while keeping existing hashes
    fs::remove_file(&f_plain).expect("remove plain eml");
    let FetchBatchOutcome::Entries {
        entries: entries3,
        candidate_cursor: cursor3,
        ..
    } = connector
        .fetch_incremental(&cfg, &cursor2, None, &SyncFetchOptions::default())
        .expect("post-delete sync")
    else {
        panic!("expected entries");
    };
    assert!(entries3.is_empty());
    assert_eq!(cursor3.as_maildir().seen_hashes.len(), 3);
}

#[test]
fn maildir_incremental_pagination_respects_batch_limit_byte_cap_and_oversize_skip() {
    let dir = TempDataDir::new();
    let root = dir.path().join("Inbox");
    fs::create_dir_all(&root).expect("root");

    for idx in 1..=5 {
        let path = root.join(format!("msg-{idx}.eml"));
        let padding = "x".repeat(400);
        write_eml(
            &path,
            &format!("batch-{idx}@example.com"),
            &format!("Message {idx}"),
            &padding,
        );
    }
    // Create an oversized 26 MiB file; it must be safely skipped without halting incremental sync.
    let huge = vec![b'A'; MAX_EMAIL_RAW_BYTES + 1024];
    fs::write(root.join("msg-9-huge.eml"), huge).expect("write huge file");

    let connector = LocalMaildirConnector::new();
    let cfg = json!({
        "rootPath": root.to_string_lossy().to_string(),
        "includeSubfolders": false,
        "lookbackDays": 0
    });

    // Sync batch 1 with batch_limit = 2
    let FetchBatchOutcome::Entries {
        entries: b1,
        candidate_cursor: c1,
        has_more: more1,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 2,
                max_batch_bytes: None,
            },
        )
        .expect("batch 1")
    else {
        panic!("expected entries");
    };
    assert_eq!(b1.len(), 2);
    assert!(more1);

    // Sync batch 2 with tiny `max_batch_bytes` to ensure byte cap stops cleanly with `has_more`
    let FetchBatchOutcome::Entries {
        entries: b2,
        candidate_cursor: c2,
        has_more: more2,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &c1,
            None,
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 10,
                max_batch_bytes: Some(700),
            },
        )
        .expect("batch 2 byte-capped")
    else {
        panic!("expected entries");
    };
    assert!(more2);
    assert!(b2.len() < 4);

    // Drain remaining entries + verify oversized file was skipped without error
    let mut cursor = c2;
    let mut collected = b1.len() + b2.len();
    loop {
        let FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } = connector
            .fetch_incremental(&cfg, &cursor, None, &SyncFetchOptions::default())
            .expect("drain batch")
        else {
            panic!("expected entries");
        };
        collected += entries.len();
        cursor = candidate_cursor;
        if !has_more {
            break;
        }
    }
    assert_eq!(
        collected, 5,
        "all 5 valid emails ingested; 26 MiB file skipped"
    );
}

#[test]
fn maildir_ignores_non_ascii_non_eml_files_without_panicking_and_ingests_non_ascii_eml() {
    let dir = TempDataDir::new();
    let root = dir.path().join("MailUnicode");
    fs::create_dir_all(&root).expect("root");

    // Non-ASCII names without `.eml` where byte_len - 4 is inside a UTF-8 char boundary.
    fs::write(root.join("邮件"), b"plain note 1").expect("write 邮件");
    fs::write(root.join("草稿"), b"plain note 2").expect("write 草稿");
    fs::write(root.join("备忘.txt"), b"plain text").expect("write 备忘.txt");
    write_eml(
        &root.join("重要报告.eml"),
        "unicode-1@example.com",
        "Unicode Lowercase EML",
        "First unicode body",
    );
    write_eml(
        &root.join("中文通知.EML"),
        "unicode-2@example.com",
        "Unicode Uppercase EML",
        "Second unicode body",
    );

    let connector = LocalMaildirConnector::new();
    let cfg = json!({
        "rootPath": root.to_string_lossy().to_string(),
        "includeSubfolders": false,
        "lookbackDays": 0,
        "initialMaxItems": 30
    });

    let probe = connector.test_connection(&cfg, None).expect("probe");
    assert!(probe.ok);
    assert_eq!(probe.sample_count, 2);

    let FetchBatchOutcome::Entries { entries, .. } = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 30,
                max_batch_bytes: None,
            },
        )
        .expect("initial sync")
    else {
        panic!("expected entries");
    };
    assert_eq!(entries.len(), 2);
}

#[test]
fn maildir_transient_read_failures_defer_cursor_until_readable_on_initial_and_incremental_sync() {
    let dir = TempDataDir::new();
    let root = dir.path().join("MailRetry");
    let new_dir = root.join("new");
    fs::create_dir_all(&new_dir).expect("new dir");

    let ready_initial = new_dir.join("001-ready.eml");
    let empty_initial = new_dir.join("002-incomplete.eml");
    write_eml(
        &ready_initial,
        "retry-1@example.com",
        "Ready Initial Mail",
        "Initial ready body",
    );
    // 0-byte incomplete file during initial sync must not be marked seen.
    fs::write(&empty_initial, b"").expect("write empty initial");

    let connector = LocalMaildirConnector::new();
    let cfg = json!({
        "rootPath": root.to_string_lossy().to_string(),
        "includeSubfolders": false,
        "lookbackDays": 0,
        "initialMaxItems": 30
    });

    let FetchBatchOutcome::Entries {
        entries: init_entries,
        candidate_cursor: c1,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 30,
                max_batch_bytes: None,
            },
        )
        .expect("initial sync")
    else {
        panic!("expected entries");
    };
    assert_eq!(init_entries.len(), 1);
    assert_eq!(init_entries[0].title, "Ready Initial Mail");
    assert_eq!(c1.as_maildir().seen_hashes.len(), 1);

    // Finish flushing the previously empty initial file; incremental sync should ingest it now.
    write_eml(
        &empty_initial,
        "retry-2@example.com",
        "Recovered Initial Mail",
        "Flushed body after initial sync",
    );

    // Also stage an incomplete incremental file alongside a healthy incremental file.
    let inc_empty = new_dir.join("003-copying.eml");
    let inc_healthy = new_dir.join("004-healthy.eml");
    fs::write(&inc_empty, b"").expect("write empty inc");
    write_eml(
        &inc_healthy,
        "retry-4@example.com",
        "Healthy Incremental Mail",
        "Should not be starved by deferred file",
    );

    // batch_limit = 2 should ingest both readable messages (`002` + `004`) while keeping `003` pending.
    let FetchBatchOutcome::Entries {
        entries: inc1,
        candidate_cursor: c2,
        has_more: more1,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &c1,
            None,
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 2,
                max_batch_bytes: None,
            },
        )
        .expect("incremental sync 1")
    else {
        panic!("expected entries");
    };
    assert!(!more1);
    assert_eq!(inc1.len(), 2);
    assert_eq!(c2.as_maildir().seen_hashes.len(), 3);

    // Now populate `003-copying.eml` and ensure it is picked up next sync.
    write_eml(
        &inc_empty,
        "retry-3@example.com",
        "Recovered Copying Mail",
        "Body after copy finished",
    );
    let FetchBatchOutcome::Entries {
        entries: inc2,
        candidate_cursor: c3,
        ..
    } = connector
        .fetch_incremental(&cfg, &c2, None, &SyncFetchOptions::default())
        .expect("incremental sync 2")
    else {
        panic!("expected entries");
    };
    assert_eq!(inc2.len(), 1);
    assert_eq!(inc2[0].title, "Recovered Copying Mail");
    assert_eq!(c3.as_maildir().seen_hashes.len(), 4);

    // On Windows, verify an exclusively locked readable file is also deferred and does not
    // consume `batch_limit` or poison `seen_hashes`, then ingests once unlocked.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        let locked_path = new_dir.join("005-locked.eml");
        let after_locked = new_dir.join("006-after-lock.eml");
        write_eml(
            &locked_path,
            "retry-5@example.com",
            "Temporarily Locked Mail",
            "Locked body",
        );
        write_eml(
            &after_locked,
            "retry-6@example.com",
            "Unlocked Sibling Mail",
            "Sibling body",
        );

        let lock_guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked_path)
            .expect("lock file exclusively");

        let FetchBatchOutcome::Entries {
            entries: lock_pass_entries,
            candidate_cursor: c4,
            has_more: more_locked,
            ..
        } = connector
            .fetch_incremental(
                &cfg,
                &c3,
                None,
                &SyncFetchOptions {
                    is_initial_sync: false,
                    batch_limit: 1,
                    max_batch_bytes: None,
                },
            )
            .expect("locked sync")
        else {
            panic!("expected entries");
        };
        assert!(!more_locked);
        assert_eq!(lock_pass_entries.len(), 1);
        assert_eq!(lock_pass_entries[0].title, "Unlocked Sibling Mail");
        assert_eq!(c4.as_maildir().seen_hashes.len(), 5);

        drop(lock_guard);

        let FetchBatchOutcome::Entries {
            entries: unlocked_entries,
            candidate_cursor: c5,
            ..
        } = connector
            .fetch_incremental(&cfg, &c4, None, &SyncFetchOptions::default())
            .expect("unlocked sync")
        else {
            panic!("expected entries");
        };
        assert_eq!(unlocked_entries.len(), 1);
        assert_eq!(unlocked_entries[0].title, "Temporarily Locked Mail");
        assert_eq!(c5.as_maildir().seen_hashes.len(), 6);
    }
}

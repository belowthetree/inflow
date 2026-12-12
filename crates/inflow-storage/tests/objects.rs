//! Content-addressed object store (M1, task A4): deduplication, key shape,
//! traversal rejection, streaming writes and temporary-file hygiene.

use std::path::{Path, PathBuf};

use inflow_storage::objects::ObjectStore;
use inflow_testkit::TempDataDir;

/// Fixed payload with a digest computed independently of the implementation.
const CONTENT: &[u8] = "hello 对象库\n".as_bytes();
const CONTENT_SHA256: &str = "6dd368aaf069fd9a9f3d66c86be6fcd498ae9ac589ae0a4eeefaf958bd2f6e44";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn new_store(temp: &TempDataDir) -> ObjectStore {
    ObjectStore::new(temp.join("objects"))
}

/// Every physical object file below the store root, excluding `<root>/tmp`.
fn object_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "tmp") {
                    continue;
                }
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// `*.tmp` files left in `<root>/tmp`.
fn temporary_files(store: &ObjectStore) -> Vec<PathBuf> {
    let directory = store.temporary_directory();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "tmp") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[test]
fn put_bytes_is_content_addressed_and_physically_deduplicated() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);

    let first = store.put_bytes(CONTENT).expect("first write");
    assert_eq!(first.sha256(), CONTENT_SHA256);
    assert_eq!(first.size_bytes(), CONTENT.len() as u64);
    assert_eq!(
        first.key(),
        ObjectStore::key_for_sha256(CONTENT_SHA256).expect("key")
    );
    assert_eq!(
        first.key(),
        format!(
            "{}/{}/{}",
            &CONTENT_SHA256[..2],
            &CONTENT_SHA256[2..4],
            CONTENT_SHA256
        )
    );
    assert!(!first.deduplicated());

    let path = store.path_for(first.key()).expect("object path");
    assert_eq!(std::fs::read(&path).expect("read object"), CONTENT);
    assert!(store.exists(first.key()));

    let second = store.put_bytes(CONTENT).expect("second write");
    assert_eq!(second.key(), first.key());
    assert_eq!(second.sha256(), first.sha256());
    assert_eq!(second.size_bytes(), first.size_bytes());
    assert!(second.deduplicated(), "identical content must deduplicate");

    let physical = object_files(store.root());
    assert_eq!(
        physical.len(),
        1,
        "exactly one physical object: {physical:?}"
    );
    assert_eq!(physical[0], path);
    assert!(
        temporary_files(&store).is_empty(),
        "no temporary file may remain"
    );
}

#[test]
fn put_file_matches_put_bytes_and_leaves_the_source_untouched() {
    let temp = TempDataDir::new();
    let source = temp.join("source.txt");
    std::fs::write(&source, CONTENT).expect("write source");

    let by_file = ObjectStore::new(temp.join("by-file"));
    let by_bytes = ObjectStore::new(temp.join("by-bytes"));

    let from_file = by_file.put_file(&source).expect("put_file");
    let from_bytes = by_bytes.put_bytes(CONTENT).expect("put_bytes");

    assert_eq!(from_file.key(), from_bytes.key());
    assert_eq!(from_file.sha256(), from_bytes.sha256());
    assert_eq!(from_file.size_bytes(), CONTENT.len() as u64);
    assert!(!from_file.deduplicated());

    assert_eq!(std::fs::read(&source).expect("read source"), CONTENT);
    let stored = std::fs::read(by_file.path_for(from_file.key()).expect("path"))
        .expect("read stored object");
    assert_eq!(stored, CONTENT);
    assert!(temporary_files(&by_file).is_empty());
}

#[test]
fn duplicate_files_are_physically_deduplicated() {
    let temp = TempDataDir::new();
    let first = temp.join("first.txt");
    let second = temp.join("second.txt");
    std::fs::write(&first, CONTENT).expect("write first");
    std::fs::write(&second, CONTENT).expect("write second");

    let store = new_store(&temp);
    let one = store.put_file(&first).expect("first");
    let two = store.put_file(&second).expect("second");

    assert_eq!(one.key(), two.key());
    assert!(!one.deduplicated());
    assert!(two.deduplicated());
    let physical = object_files(store.root());
    assert_eq!(
        physical.len(),
        1,
        "one object for identical content: {physical:?}"
    );
    assert_eq!(std::fs::read(&physical[0]).expect("read"), CONTENT);
    assert!(temporary_files(&store).is_empty());
}

#[test]
fn put_file_streams_inputs_larger_than_the_read_chunk() {
    // 9 MiB: above the 8 MiB ceiling for "read it all at once", and far above
    // the 1 MiB streaming buffer, so a regression to `fs::read` is exercised.
    let payload: Vec<u8> = (0..(9 * 1024 * 1024u32)).map(|i| (i % 251) as u8).collect();
    let temp = TempDataDir::new();
    let source = temp.join("large.bin");
    std::fs::write(&source, &payload).expect("write large source");

    let by_file = ObjectStore::new(temp.join("by-file"));
    let from_file = by_file.put_file(&source).expect("put_file");
    assert_eq!(from_file.size_bytes(), payload.len() as u64);
    assert!(!from_file.deduplicated());

    let stored =
        std::fs::read(by_file.path_for(from_file.key()).expect("path")).expect("read large object");
    assert_eq!(stored, payload);

    // Same bytes through the in-memory path must produce the same key.
    let by_bytes = ObjectStore::new(temp.join("by-bytes"));
    let from_bytes = by_bytes.put_bytes(&payload).expect("put_bytes");
    assert_eq!(from_file.key(), from_bytes.key());
    assert_eq!(from_file.sha256(), from_bytes.sha256());
    assert!(temporary_files(&by_file).is_empty());
}

#[test]
fn empty_content_is_stored_once() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);

    let empty = store.put_bytes(b"").expect("store empty bytes");
    assert_eq!(empty.sha256(), EMPTY_SHA256);
    assert_eq!(empty.size_bytes(), 0);
    assert!(!empty.deduplicated());
    assert_eq!(
        std::fs::read(store.path_for(empty.key()).expect("path")).expect("read"),
        b""
    );

    let again = store.put_bytes(b"").expect("store empty bytes again");
    assert_eq!(again.key(), empty.key());
    assert!(again.deduplicated());

    // The same empty content through a file is the same object.
    let empty_file = temp.join("empty.bin");
    std::fs::write(&empty_file, b"").expect("write empty file");
    let from_file = store.put_file(&empty_file).expect("put_file");
    assert_eq!(from_file.key(), empty.key());
    assert!(from_file.deduplicated());
    assert_eq!(object_files(store.root()).len(), 1);
}

#[test]
fn key_shape_and_digest_validation() {
    let key = ObjectStore::key_for_sha256(CONTENT_SHA256).expect("key");
    assert_eq!(key.len(), 70);
    assert_eq!(
        key,
        format!(
            "{}/{}/{}",
            &CONTENT_SHA256[..2],
            &CONTENT_SHA256[2..4],
            CONTENT_SHA256
        )
    );
    assert!(ObjectStore::is_valid_key(&key));

    // Upper-case digests would be a second spelling of the same content.
    let error = ObjectStore::key_for_sha256(&CONTENT_SHA256.to_uppercase()).expect_err("upper");
    assert_eq!(error.code().as_str(), "object_store_error");
    let error = ObjectStore::key_for_sha256(&"a".repeat(63)).expect_err("short");
    assert_eq!(error.code().as_str(), "object_store_error");
    assert!(ObjectStore::key_for_sha256(&"g".repeat(64)).is_err());

    let invalid = [
        String::new(),
        format!(
            "{}/{}/{}",
            &CONTENT_SHA256[..2],
            &CONTENT_SHA256[2..4],
            "A".repeat(64)
        ),
        format!("AA/{}/{}", &CONTENT_SHA256[2..4], CONTENT_SHA256),
        format!("aa/bb/{}", "a".repeat(63)),
        format!("aa/bb/cc/{}", "a".repeat(64)),
        "aa/bb/../x".to_owned(),
    ];
    for candidate in invalid {
        assert!(
            !ObjectStore::is_valid_key(&candidate),
            "must reject {candidate}"
        );
    }
}

#[test]
fn path_for_rejects_traversal_absolute_and_upper_case_keys() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);
    let absolute = std::env::temp_dir().join("escape.txt");
    let malicious = [
        "../x".to_owned(),
        "..".to_owned(),
        "aa/bb/../x".to_owned(),
        "C:\\Windows\\System32\\config\\SAM".to_owned(),
        absolute.to_string_lossy().into_owned(),
        format!("aa/bb/{}", "A".repeat(64)),
        format!("{}/bb/{}", &CONTENT_SHA256[..2], "a".repeat(64)).to_uppercase(),
        String::new(),
    ];

    for key in malicious {
        let error = store.path_for(&key).expect_err("must reject the key");
        assert_eq!(error.code().as_str(), "object_store_error", "key: {key}");
        assert_eq!(error.details()["key"], key.as_str());
        assert!(!store.exists(&key), "invalid key must not exist: {key}");
    }

    // Nothing may have been created outside the store, and the store itself
    // must still be empty.
    assert!(object_files(store.root()).is_empty());
    assert!(!absolute.exists());
}

#[test]
fn path_for_reports_a_missing_object() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);
    let missing = ObjectStore::key_for_sha256(&"a".repeat(64)).expect("key");

    let error = store.path_for(&missing).expect_err("missing object");
    assert_eq!(error.code().as_str(), "object_store_error");
    assert_eq!(error.details()["key"], missing.as_str());
    assert!(!store.exists(&missing));
}

#[test]
fn put_file_rejects_missing_and_directory_sources() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);

    let error = store
        .put_file(&temp.join("does-not-exist.txt"))
        .expect_err("missing source");
    assert_eq!(error.code().as_str(), "object_store_error");

    let error = store.put_file(temp.path()).expect_err("directory source");
    assert_eq!(error.code().as_str(), "object_store_error");

    assert!(object_files(store.root()).is_empty());
    assert!(temporary_files(&store).is_empty());
}

#[test]
fn cleanup_removes_only_abandoned_temp_files_inside_the_store() {
    let temp = TempDataDir::new();
    let store = new_store(&temp);
    let object = store.put_bytes(CONTENT).expect("object");

    let temporary_directory = store.temporary_directory();
    std::fs::create_dir_all(&temporary_directory).expect("create tmp dir");
    let abandoned = temporary_directory.join("abandoned.tmp");
    std::fs::write(&abandoned, b"partial").expect("write abandoned temp");
    let keep = temporary_directory.join("keep.bin");
    std::fs::write(&keep, b"keep me").expect("write non-temp file");

    assert_eq!(store.cleanup_temporary_files().expect("cleanup"), 1);
    assert!(!abandoned.exists(), "abandoned temp file must be removed");
    assert!(keep.exists(), "non-temp files must be kept");
    assert!(store.exists(object.key()), "objects must be untouched");

    // A `.tmp` file outside `<root>/tmp` is not the store's business.
    let outside = store.root().join("outside.tmp");
    std::fs::write(&outside, b"not ours").expect("write outside temp");
    assert_eq!(store.cleanup_temporary_files().expect("cleanup again"), 0);
    assert!(outside.exists());
}

#[test]
fn cleanup_on_an_uncreated_store_is_a_no_op() {
    let temp = TempDataDir::new();
    let store = ObjectStore::new(temp.join("never-created"));
    assert_eq!(store.cleanup_temporary_files().expect("cleanup"), 0);
    assert!(!store.root().exists(), "cleanup must not create the store");
}

#[test]
fn writes_leave_no_temporary_files_outside_the_tmp_directory() {
    let temp = TempDataDir::new();
    let source = temp.join("payload.txt");
    std::fs::write(&source, CONTENT).expect("write source");
    let store = new_store(&temp);

    store.put_file(&source).expect("put_file");
    store.put_bytes(b"second payload").expect("put_bytes");

    let mut pending = vec![store.root().to_path_buf()];
    let mut stray = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).expect("list").flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "tmp") {
                stray.push(path);
            }
        }
    }
    assert!(stray.is_empty(), "temporary files left behind: {stray:?}");
    assert!(temporary_files(&store).is_empty());
    assert_eq!(object_files(store.root()).len(), 2);
}

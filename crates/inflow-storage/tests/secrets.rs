//! `secrets.json`: provider-scoped round trips, the write-only public surface,
//! legacy migration and every fail-closed path (M1, task A4).

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;

use inflow_storage::secrets::{
    provider_secret_name, subscription_secret_name, validate_api_key, validate_subscription_secret,
    SecretFile, API_KEY_SECRET_NAME, PROVIDER_SECRET_PREFIX, SUBSCRIPTION_SECRET_PREFIX,
};
use inflow_testkit::TempDataDir;

/// Mirrors `inflow_domain::limits::MAX_API_KEY_CHARS` (not a dev-dependency).
const MAX_API_KEY_CHARS: usize = 8192;

/// base64("garbage"): a well-formed but undecryptable entry payload.
#[cfg(windows)]
const GARBAGE_BASE64: &str = "Z2FyYmFnZQ==";

/// base64("plaintext-secret"): a plaintext value an attacker might plant.
#[cfg(windows)]
const PLAINTEXT_SECRET_BASE64: &str = "cGxhaW50ZXh0LXNlY3JldA==";

fn file_path(temp: &TempDataDir) -> PathBuf {
    temp.join("secrets.json")
}

#[cfg(windows)]
fn read_file(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read secrets.json")
}

/// Extract the base64 `data` of one DPAPI entry, asserting the entry shape.
#[cfg(windows)]
fn entry_data(json: &str, name: &str) -> String {
    let marker = format!("\"{name}\":{{\"kind\":\"dpapi_current_user\",\"data\":\"");
    let start = json
        .find(&marker)
        .unwrap_or_else(|| panic!("entry {name} missing or not DPAPI-protected: {json}"))
        + marker.len();
    let rest = &json[start..];
    let end = rest
        .find('"')
        .unwrap_or_else(|| panic!("entry {name} has an unterminated data field"));
    rest[..end].to_owned()
}

#[cfg(windows)]
fn leftover_temporary_files(temp: &TempDataDir) -> Vec<PathBuf> {
    let mut leftovers: Vec<PathBuf> = std::fs::read_dir(temp.path())
        .expect("list the data directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".secrets."))
        })
        .collect();
    leftovers.sort();
    leftovers
}

#[test]
fn provider_secret_names_are_scoped_and_validated() {
    assert_eq!(PROVIDER_SECRET_PREFIX, "llm_api_key:");
    assert_eq!(API_KEY_SECRET_NAME, "llm_api_key");
    assert_eq!(provider_secret_name("go").expect("valid"), "llm_api_key:go");
    assert_eq!(
        provider_secret_name(&"a".repeat(64)).expect("valid"),
        format!("llm_api_key:{}", "a".repeat(64))
    );

    let mut invalid: Vec<String> = ["", "GO", "1go", "_go", "has space", "go:extra"]
        .iter()
        .map(|value| (*value).to_owned())
        .collect();
    invalid.push("a".repeat(65));
    for value in invalid {
        let error = provider_secret_name(&value).expect_err("must reject the provider id");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "provider_id");
        if !value.is_empty() {
            assert!(
                !error.message().contains(&value),
                "the error must not echo {value}"
            );
        }
    }
}

#[test]
fn validate_api_key_rejects_without_echoing_the_value() {
    for blank in ["", "   ", " \t "] {
        let error = validate_api_key(blank).expect_err("blank key");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "api_key");
    }

    for control in ["line\nbreak", "carriage\rreturn", "nul\0byte"] {
        let error = validate_api_key(control).expect_err("control characters");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "api_key");
        assert!(
            !error.message().contains(control),
            "must not echo the value"
        );
    }

    let too_long = "x".repeat(MAX_API_KEY_CHARS + 1);
    let error = validate_api_key(&too_long).expect_err("over the limit");
    assert_eq!(error.message(), "api_key must be at most 8192 characters");
    assert!(!error.message().contains(&too_long));

    validate_api_key(&"x".repeat(MAX_API_KEY_CHARS)).expect("at the limit is allowed");
    validate_api_key("sk-live-abc 123").expect("a normal key is allowed");
}

#[cfg(windows)]
mod windows {
    use super::*;
    use inflow_storage::platform::default_dir_acl;
    use inflow_storage::platform::win::current_user_sid;

    fn secret_file(temp: &TempDataDir) -> SecretFile {
        SecretFile::new(file_path(temp))
    }

    fn sddl_mentions_user(sddl: &str, user_sid: &str) -> bool {
        sddl.contains(user_sid)
            || (user_sid.starts_with("S-1-5-21-")
                && user_sid.ends_with("-500")
                && sddl.contains(";LA)"))
    }

    fn broad_groups(sddl: &str) {
        for broad in [
            "WD",
            "BU",
            "AU",
            "CO",
            "S-1-1-0",
            "S-1-5-11",
            "S-1-5-32-545",
            "S-1-5-32-544",
        ] {
            assert!(!sddl.contains(broad), "broad group {broad} in {sddl}");
        }
    }

    #[test]
    fn write_read_round_trip_and_the_disk_holds_no_plaintext() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);
        assert_eq!(secrets.path(), file_path(&temp));

        let key = "sk-live-round-trip-0123456789";
        secrets
            .write_provider_api_key("go", key)
            .expect("write the key");
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read"),
            Some(key.to_owned())
        );
        assert!(secrets.api_key_configured("go").expect("configured"));
        assert!(!secrets.api_key_configured("local").expect("configured"));

        let raw = read_file(&file_path(&temp));
        assert!(
            !raw.contains(key),
            "the plaintext key leaked into secrets.json"
        );
        assert!(raw.contains("\"version\":1"), "payload: {raw}");
        assert!(
            raw.contains("\"kind\":\"dpapi_current_user\""),
            "payload: {raw}"
        );
        let entry = entry_data(&raw, "llm_api_key:go");
        assert!(!entry.is_empty(), "the entry must carry a payload");
        assert!(!entry.contains("sk-live"), "entry: {entry}");
        assert!(leftover_temporary_files(&temp).is_empty());

        // Replacing keeps a single entry for the provider and no plaintext.
        secrets
            .write_provider_api_key("go", "sk-live-replacement")
            .expect("replace the key");
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read"),
            Some("sk-live-replacement".to_owned())
        );
        let raw = read_file(&file_path(&temp));
        assert_eq!(raw.matches("llm_api_key:go").count(), 1);
        assert!(!raw.contains("sk-live-replacement"));
    }

    #[test]
    fn providers_are_independent_and_clearing_is_idempotent() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);

        secrets
            .write_provider_api_key("go", "go-provider-secret")
            .expect("write go");
        secrets
            .write_provider_api_key("local", "local-provider-secret")
            .expect("write local");

        assert_eq!(
            secrets.read_provider_api_key("go").expect("read go"),
            Some("go-provider-secret".to_owned())
        );
        assert_eq!(
            secrets.read_provider_api_key("local").expect("read local"),
            Some("local-provider-secret".to_owned())
        );
        assert_eq!(
            secrets
                .read_provider_api_key("missing")
                .expect("read missing"),
            None
        );

        let raw = read_file(&file_path(&temp));
        assert!(!raw.contains("go-provider-secret"));
        assert!(!raw.contains("local-provider-secret"));
        assert!(raw.contains("\"llm_api_key:go\""), "payload: {raw}");
        assert!(raw.contains("\"llm_api_key:local\""), "payload: {raw}");

        secrets.clear_provider_api_key("go").expect("clear go");
        assert_eq!(secrets.read_provider_api_key("go").expect("read go"), None);
        assert_eq!(
            secrets.read_provider_api_key("local").expect("read local"),
            Some("local-provider-secret".to_owned())
        );
        // Clearing again, or a provider that never existed, is a no-op.
        secrets.clear_provider_api_key("go").expect("clear twice");
        secrets
            .clear_provider_api_key("missing")
            .expect("clear a missing provider");
        assert!(leftover_temporary_files(&temp).is_empty());
    }

    #[test]
    fn migrate_legacy_copies_once_and_keeps_the_legacy_slot() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);
        let path = file_path(&temp);
        let legacy = "legacy-single-provider-secret";

        assert!(
            !secrets
                .migrate_legacy_api_key("go")
                .expect("nothing to migrate"),
            "there is no legacy entry yet"
        );

        // Build a pre-multi-provider file: one real DPAPI blob under the legacy
        // slot name (the test cannot call DPAPI directly, so it reuses a blob
        // the store itself produced for this user).
        secrets
            .write_provider_api_key("go", legacy)
            .expect("write a real blob");
        let data = entry_data(&read_file(&path), "llm_api_key:go");
        let crafted = format!(
            "{{\"version\":1,\"entries\":{{\"{API_KEY_SECRET_NAME}\":{{\"kind\":\"dpapi_current_user\",\"data\":\"{data}\"}}}}}}"
        );
        std::fs::write(&path, crafted).expect("craft the legacy store");

        assert!(
            secrets
                .migrate_legacy_api_key("go")
                .expect("migrate the legacy key"),
            "the provider entry was written"
        );
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read go"),
            Some(legacy.to_owned())
        );

        // The legacy entry is copied byte for byte and still present.
        let raw = read_file(&path);
        assert!(
            raw.contains(&format!("\"{API_KEY_SECRET_NAME}\":")),
            "the legacy slot must be kept: {raw}"
        );
        assert_eq!(entry_data(&raw, API_KEY_SECRET_NAME), data);
        assert!(!raw.contains(legacy), "no plaintext may be written");

        // Idempotent, and an explicit provider key is never overwritten.
        assert!(!secrets
            .migrate_legacy_api_key("go")
            .expect("second migrate"));
        secrets
            .write_provider_api_key("go", "explicit-provider-key")
            .expect("replace go");
        assert!(!secrets.migrate_legacy_api_key("go").expect("third migrate"));
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read go"),
            Some("explicit-provider-key".to_owned())
        );

        // A second provider gets its own copy, independent of the first slot.
        assert!(secrets
            .migrate_legacy_api_key("local")
            .expect("migrate local"));
        assert_eq!(
            secrets.read_provider_api_key("local").expect("read local"),
            Some(legacy.to_owned())
        );
        secrets.clear_provider_api_key("go").expect("clear go");
        assert_eq!(
            secrets.read_provider_api_key("local").expect("read local"),
            Some(legacy.to_owned())
        );
        assert!(leftover_temporary_files(&temp).is_empty());
    }

    #[test]
    fn tampered_entries_fail_closed_instead_of_returning_empty() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);
        let path = file_path(&temp);

        secrets
            .write_provider_api_key("go", "go-provider-secret")
            .expect("write go");
        secrets
            .write_provider_api_key("local", "local-provider-secret")
            .expect("write local");

        // Corrupt only the `local` payload.
        let raw = read_file(&path);
        let local_data = entry_data(&raw, "llm_api_key:local");
        let tampered = raw.replace(&local_data, GARBAGE_BASE64);
        assert_ne!(
            tampered, raw,
            "the payload replacement must change the file"
        );
        std::fs::write(&path, &tampered).expect("write the tampered store");

        let error = secrets
            .read_provider_api_key("local")
            .expect_err("a corrupt payload must not decrypt");
        assert_eq!(error.code().as_str(), "secret_store_error");
        assert!(!error.message().contains("local-provider-secret"));
        // "Configured" is an existence check; it must not decrypt (or panic).
        assert!(secrets.api_key_configured("local").expect("configured"));
        // The other provider is unaffected.
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read go"),
            Some("go-provider-secret".to_owned())
        );

        // A plaintext entry (the legacy non-Windows fallback, or a planted one)
        // is refused with `secret_not_supported`, never decoded and returned.
        let plaintext_entry = format!(
            "{{\"version\":1,\"entries\":{{\"llm_api_key:legacy\":{{\"kind\":\"none\",\"data\":\"{PLAINTEXT_SECRET_BASE64}\"}}}}}}"
        );
        std::fs::write(&path, plaintext_entry).expect("write the plaintext entry");
        let error = secrets
            .read_provider_api_key("legacy")
            .expect_err("plaintext entries are not credentials");
        assert_eq!(error.code().as_str(), "secret_not_supported");
        assert!(!error.message().contains("plaintext-secret"));
    }

    #[test]
    fn corrupt_files_report_stable_errors_without_leaking_contents() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);
        let path = file_path(&temp);
        let leaked = "corrupt-file-secret-that-must-not-leak";

        std::fs::write(&path, format!("{leaked}{{not-json")).expect("write a corrupt file");
        let error = secrets
            .read_provider_api_key("go")
            .expect_err("a corrupt file must be reported");
        assert_eq!(error.code().as_str(), "secret_store_error");
        assert!(!error.message().contains(leaked));
        assert!(!format!("{:?}", error.details()).contains(leaked));

        for raw in [
            r#"{"version":2,"entries":{}}"#,
            r#"{"version":1}"#,
            r#"{"version":true,"entries":{}}"#,
            r#"[]"#,
            r#"{"version":1,"entries":[]}"#,
        ] {
            std::fs::write(&path, raw).expect("write an invalid payload");
            let error = secrets
                .read_provider_api_key("go")
                .expect_err("invalid payloads must be reported");
            assert_eq!(error.code().as_str(), "secret_store_error", "raw: {raw}");
        }

        // A missing file is not an error: the provider is simply not configured.
        std::fs::remove_file(&path).expect("remove the file");
        assert_eq!(secrets.read_provider_api_key("go").expect("read"), None);
        assert!(!secrets.api_key_configured("go").expect("configured"));
    }

    #[test]
    fn invalid_writes_never_create_the_file() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);

        for value in ["", "   ", "line\nbreak", "nul\0byte"] {
            let error = secrets
                .write_provider_api_key("go", value)
                .expect_err("invalid key");
            assert_eq!(
                error.code().as_str(),
                "validation_error",
                "value: {value:?}"
            );
        }
        let too_long = "x".repeat(MAX_API_KEY_CHARS + 1);
        let error = secrets
            .write_provider_api_key("go", &too_long)
            .expect_err("over-long key");
        assert_eq!(error.code().as_str(), "validation_error");

        let error = secrets
            .write_provider_api_key("GO", "value")
            .expect_err("invalid provider id");
        assert_eq!(error.code().as_str(), "validation_error");
        let error = secrets
            .read_provider_api_key("go:extra")
            .expect_err("invalid provider id");
        assert_eq!(error.code().as_str(), "validation_error");

        assert!(
            !file_path(&temp).exists(),
            "a rejected write must not create secrets.json"
        );
    }

    #[test]
    fn the_secret_file_acl_is_restricted_to_system_and_the_user() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);
        secrets
            .write_provider_api_key("go", "sk-live-acl-check")
            .expect("write the key");

        let acl = default_dir_acl();
        let sddl = acl
            .current_sddl(&file_path(&temp))
            .expect("query the ACL")
            .expect("the secret file ACL must be readable");
        assert!(sddl.starts_with("D:P"), "protected DACL expected: {sddl}");
        assert!(sddl.contains("SY"), "SYSTEM must keep access: {sddl}");
        let user_sid = current_user_sid().expect("current user SID");
        assert!(
            sddl_mentions_user(&sddl, &user_sid),
            "missing {user_sid}: {sddl}"
        );
        assert!(
            !sddl.contains("OICI"),
            "a secret file must not pass entries on: {sddl}"
        );
        broad_groups(&sddl);
    }

    #[test]
    fn deepseek_web_tools_api_key_round_trip_stays_isolated_from_providers() {
        let temp = TempDataDir::new();
        let secrets = secret_file(&temp);

        assert!(!secrets
            .deepseek_web_tools_api_key_configured()
            .expect("initial configured check"));
        assert_eq!(
            secrets
                .read_deepseek_web_tools_api_key()
                .expect("initial read"),
            None
        );

        // Idempotent clear before file exists must not create secrets.json.
        secrets
            .clear_deepseek_web_tools_api_key()
            .expect("idempotent clear");
        assert!(!file_path(&temp).exists());

        secrets
            .write_provider_api_key("deepseek", "sk-llm-provider-key")
            .expect("write llm key");
        secrets
            .write_deepseek_web_tools_api_key("sk-web-tools-key")
            .expect("write web tools key");

        assert!(secrets
            .deepseek_web_tools_api_key_configured()
            .expect("configured"));
        assert_eq!(
            secrets
                .read_deepseek_web_tools_api_key()
                .expect("read web tools key"),
            Some("sk-web-tools-key".to_owned())
        );
        assert_eq!(
            secrets
                .read_provider_api_key("deepseek")
                .expect("provider key untouched"),
            Some("sk-llm-provider-key".to_owned())
        );

        let raw = read_file(&file_path(&temp));
        assert!(!raw.contains("sk-web-tools-key"));

        secrets
            .clear_deepseek_web_tools_api_key()
            .expect("clear web tools key");
        assert!(!secrets
            .deepseek_web_tools_api_key_configured()
            .expect("cleared"));
        assert_eq!(
            secrets
                .read_deepseek_web_tools_api_key()
                .expect("read after clear"),
            None
        );
        assert_eq!(
            secrets
                .read_provider_api_key("deepseek")
                .expect("provider key still untouched"),
            Some("sk-llm-provider-key".to_owned())
        );
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use inflow_storage::platform::default_dir_acl;

    #[test]
    fn write_read_delete_round_trip_and_restrict_mode_0600() {
        let temp = TempDataDir::new();
        let path = file_path(&temp);
        let secrets = SecretFile::new(&path);

        let key = "sk-live-macos-round-trip-0123456789";
        secrets
            .write_provider_api_key("go", key)
            .expect("write the key");
        assert_eq!(
            secrets.read_provider_api_key("go").expect("read"),
            Some(key.to_owned())
        );
        assert!(secrets.api_key_configured("go").expect("configured"));

        let raw = std::fs::read_to_string(&path).expect("read secrets.json");
        assert!(!raw.contains(key), "plaintext leaked into secrets.json");
        assert!(
            raw.contains("\"kind\":\"macos_keychain_aead\""),
            "unexpected payload: {raw}"
        );
        assert_eq!(
            default_dir_acl()
                .current_sddl(&path)
                .expect("query mode")
                .as_deref(),
            Some("0600")
        );

        secrets
            .clear_provider_api_key("go")
            .expect("delete the key");
        assert_eq!(secrets.read_provider_api_key("go").expect("deleted"), None);
    }

    #[test]
    fn rejects_foreign_dpapi_protection_scheme() {
        let temp = TempDataDir::new();
        let path = file_path(&temp);
        let foreign = r#"{"version":1,"entries":{"llm_api_key:go":{"kind":"dpapi_current_user","data":"Z2FyYmFnZQ=="}}}"#;
        std::fs::write(&path, foreign).expect("write foreign secrets.json");

        let secrets = SecretFile::new(&path);
        let error = secrets
            .read_provider_api_key("go")
            .expect_err("foreign dpapi entry must fail closed on macOS");
        assert_eq!(error.code().as_str(), "secret_not_supported");
    }
}

#[test]
fn subscription_secret_names_and_validation_reject_invalid_values() {
    assert_eq!(SUBSCRIPTION_SECRET_PREFIX, "subscription_secret:");
    let id = "11111111-1111-4111-8111-111111111111";
    assert_eq!(
        subscription_secret_name(id).expect("valid uuid"),
        format!("subscription_secret:{id}")
    );
    let bad = subscription_secret_name("not-a-uuid").expect_err("reject non-uuid");
    assert_eq!(bad.code().as_str(), "validation_error");
    assert!(!bad.message().contains("not-a-uuid"));

    validate_subscription_secret(
        r#"{"kind":"http_auth","headerName":"Authorization","token":"abc"}"#,
    )
    .expect("compact JSON credential is allowed");
    let multiline = validate_subscription_secret("bad\nsecret").expect_err("reject newline");
    assert_eq!(multiline.code().as_str(), "validation_error");
    assert!(!multiline.message().contains("secret"));

    #[cfg(any(windows, target_os = "macos"))]
    {
        let temp = TempDataDir::new();
        let secrets = SecretFile::new(file_path(&temp));
        assert!(!secrets
            .subscription_secret_configured(id)
            .expect("check absent"));
        secrets
            .write_subscription_secret(id, r#"{"kind":"http_auth","token":"secret-xyz"}"#)
            .expect("write subscription secret");
        assert!(secrets
            .subscription_secret_configured(id)
            .expect("check present"));
        assert_eq!(
            secrets
                .read_subscription_secret(id)
                .expect("read")
                .as_deref(),
            Some(r#"{"kind":"http_auth","token":"secret-xyz"}"#)
        );
        secrets
            .clear_subscription_secret(id)
            .expect("clear subscription secret");
        assert!(!secrets
            .subscription_secret_configured(id)
            .expect("check cleared"));
        assert_eq!(
            secrets.read_subscription_secret(id).expect("read cleared"),
            None
        );
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod other_platforms {
    use super::*;

    #[test]
    fn writing_a_key_fails_closed_and_creates_nothing() {
        let temp = TempDataDir::new();
        let secrets = SecretFile::new(file_path(&temp));

        let error = secrets
            .write_provider_api_key("go", "sk-live-secret")
            .expect_err("no platform secret store");
        assert_eq!(error.code().as_str(), "secret_not_supported");
        assert!(
            !file_path(&temp).exists(),
            "no plaintext fallback file may be created"
        );
        assert_eq!(
            secrets.read_provider_api_key("go").expect("missing file"),
            None
        );
    }
}

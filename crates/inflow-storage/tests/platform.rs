//! Platform traits: the fail-closed null implementations, DPAPI round trips and
//! SDDL hardening (M1, task A4).
//!
//! The null-implementation tests run on **every** target because those types are
//! compiled everywhere; the Windows tests read the effective DACL back and
//! assert it contains only SYSTEM and the current user.

use std::path::Path;

use inflow_storage::platform::null::{UnavailableSecretStore, UnsupportedDirAcl};
use inflow_storage::platform::{
    default_dir_acl, default_secret_store, AclOutcome, DirAcl, SecretStore, SecretStoreKind,
};

/// The exact bits a broad, legacy DACL would contain; none may survive.
#[cfg(windows)]
const BROAD_GROUPS: &[&str] = &[
    "WD",           // Everyone
    "BU",           // Built-in Users
    "AU",           // Authenticated Users
    "CO",           // Creator Owner
    "S-1-1-0",      // Everyone
    "S-1-5-11",     // Authenticated Users
    "S-1-5-32-545", // Users
    "S-1-5-32-544", // Administrators
];

#[cfg(windows)]
fn sddl_mentions_user(sddl: &str, user_sid: &str) -> bool {
    sddl.contains(user_sid)
        || (user_sid.starts_with("S-1-5-21-")
            && user_sid.ends_with("-500")
            && sddl.contains(";LA)"))
}

#[cfg(windows)]
fn assert_private(sddl: &str, user_sid: &str) {
    assert!(sddl.contains("SY"), "SYSTEM must keep access: {sddl}");
    assert!(
        sddl_mentions_user(sddl, user_sid),
        "missing current user {user_sid}: {sddl}"
    );
    for broad in BROAD_GROUPS {
        assert!(!sddl.contains(broad), "broad group {broad} in {sddl}");
    }
}

#[test]
fn secret_store_kinds_have_stable_wire_strings() {
    assert_eq!(
        SecretStoreKind::DpapiCurrentUser.as_str(),
        "dpapi_current_user"
    );
    assert_eq!(
        SecretStoreKind::MacosKeychainAead.as_str(),
        "macos_keychain_aead"
    );
    assert_eq!(SecretStoreKind::Unavailable.as_str(), "unavailable");
    assert_ne!(
        SecretStoreKind::DpapiCurrentUser.as_str(),
        SecretStoreKind::Unavailable.as_str()
    );
    assert_ne!(
        SecretStoreKind::MacosKeychainAead.as_str(),
        SecretStoreKind::DpapiCurrentUser.as_str()
    );
}

#[test]
fn null_secret_store_fails_closed_in_both_directions() {
    let store = UnavailableSecretStore;
    assert_eq!(store.kind(), SecretStoreKind::Unavailable);

    let protect = store
        .protect(b"sk-live-secret-that-must-not-hit-disk")
        .expect_err("must refuse to protect");
    assert_eq!(protect.code().as_str(), "secret_not_supported");

    let unprotect = store
        .unprotect(b"opaque-bytes")
        .expect_err("must refuse to invent a plaintext");
    assert_eq!(unprotect.code().as_str(), "secret_not_supported");
}

#[test]
fn null_dir_acl_never_claims_to_harden() {
    let acl = UnsupportedDirAcl;
    assert_eq!(
        acl.harden_dir(Path::new("unused"))
            .expect("the null ACL never errors"),
        AclOutcome::Unsupported
    );
    assert_eq!(
        acl.restrict_file(Path::new("unused"))
            .expect("the null ACL never errors"),
        AclOutcome::Unsupported
    );
    assert_eq!(
        acl.current_sddl(Path::new("unused"))
            .expect("the null ACL never errors"),
        None
    );
}

#[cfg(windows)]
mod windows {
    use super::*;
    use inflow_storage::platform::win::current_user_sid;
    use inflow_testkit::TempDataDir;

    fn current_sid() -> String {
        current_user_sid().expect("current user SID")
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn dpapi_round_trips_bytes_without_embedding_the_plaintext() {
        let store = default_secret_store();
        assert_eq!(store.kind(), SecretStoreKind::DpapiCurrentUser);

        let plaintext = b"sk-live-round-trip-secret-0123456789";
        let ciphertext = store.protect(plaintext).expect("protect");
        assert_ne!(ciphertext.as_slice(), plaintext.as_slice());
        assert!(
            !contains(&ciphertext, plaintext),
            "ciphertext must not embed the plaintext"
        );

        let decrypted = store.unprotect(&ciphertext).expect("unprotect");
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn dpapi_rejects_foreign_and_empty_ciphertext() {
        let store = default_secret_store();
        for garbage in [b"not-a-dpapi-blob".as_slice(), b"".as_slice()] {
            let error = store.unprotect(garbage).expect_err("must not decrypt");
            assert_eq!(error.code().as_str(), "secret_store_error");
            assert!(!error.message().contains("not-a-dpapi-blob"));
        }
    }

    #[test]
    fn current_user_sid_looks_like_a_windows_sid() {
        let sid = current_sid();
        assert!(sid.starts_with("S-1-"), "unexpected SID: {sid}");
        assert_eq!(sid, current_sid(), "the SID must be stable");
    }

    #[test]
    fn harden_dir_restricts_to_system_and_the_current_user() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        let dir = temp.join("private-dir");
        std::fs::create_dir_all(&dir).expect("create the directory");

        assert_eq!(acl.harden_dir(&dir).expect("harden"), AclOutcome::Hardened);

        let sddl = acl
            .current_sddl(&dir)
            .expect("query the ACL")
            .expect("the ACL must be readable");
        assert_private(&sddl, &current_sid());
        assert!(
            sddl.starts_with("D:P"),
            "the DACL must be protected (D:P): {sddl}"
        );
        // Documents the exact template so a drift in the SDDL is visible.
        assert!(
            sddl.contains("(A;OICI;FA;;;SY)"),
            "SYSTEM must inherit into children: {sddl}"
        );
    }

    #[test]
    fn hardening_is_idempotent() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        let dir = temp.join("private-dir");
        std::fs::create_dir_all(&dir).expect("create the directory");

        assert_eq!(acl.harden_dir(&dir).expect("first"), AclOutcome::Hardened);
        let first = acl.current_sddl(&dir).expect("query").expect("readable");
        assert_eq!(acl.harden_dir(&dir).expect("second"), AclOutcome::Hardened);
        let second = acl.current_sddl(&dir).expect("query").expect("readable");
        assert_eq!(first, second, "re-hardening must not change the DACL");
    }

    #[test]
    fn files_created_after_hardening_inherit_the_private_dacl() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        let dir = temp.join("private-dir");
        std::fs::create_dir_all(&dir).expect("create the directory");
        acl.harden_dir(&dir).expect("harden");

        let probe = dir.join("probe.txt");
        std::fs::write(&probe, b"token-like").expect("write inside the private dir");

        let sddl = acl
            .current_sddl(&probe)
            .expect("query the ACL")
            .expect("the file ACL must be readable");
        assert_private(&sddl, &current_sid());
    }

    #[test]
    fn restrict_file_removes_inheritance() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        // Inherit a broad DACL from the temporary directory first.
        let file = temp.join("secrets.json");
        std::fs::write(&file, b"{}").expect("write the file");

        assert_eq!(
            acl.restrict_file(&file).expect("restrict"),
            AclOutcome::Hardened
        );

        let sddl = acl
            .current_sddl(&file)
            .expect("query the ACL")
            .expect("the file ACL must be readable");
        assert_private(&sddl, &current_sid());
        assert!(
            sddl.starts_with("D:P"),
            "the DACL must be protected: {sddl}"
        );
        assert!(
            !sddl.contains("OICI"),
            "a secret file must not pass entries on: {sddl}"
        );
        assert!(!sddl.contains("ID"), "no inherited ACE may remain: {sddl}");
    }

    #[test]
    fn hardening_a_missing_path_fails_closed() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        let missing = temp.join("missing");
        let error = acl.harden_dir(&missing).expect_err("must fail");
        assert_eq!(error.code().as_str(), "runtime_acl_error");

        let error = acl.restrict_file(&missing).expect_err("must fail");
        assert_eq!(error.code().as_str(), "runtime_acl_error");
    }

    #[test]
    fn current_sddl_reports_none_when_the_acl_cannot_be_read() {
        let temp = TempDataDir::new();
        let acl = default_dir_acl();
        assert_eq!(
            acl.current_sddl(&temp.join("missing")).expect("query"),
            None
        );
    }

    #[test]
    fn sddl_mentions_user_accepts_la_alias_only_for_rid_500() {
        let sddl = "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;LA)";
        assert!(sddl_mentions_user(
            sddl,
            "S-1-5-21-305700462-3032579219-2959144209-500"
        ));
        assert!(!sddl_mentions_user(
            sddl,
            "S-1-5-21-305700462-3032579219-2959144209-1001"
        ));
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use inflow_testkit::TempDataDir;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn default_dir_acl_hardens_dirs_and_files_and_rejects_symlinks() {
        let temp = TempDataDir::new();
        let dir = temp.join("private-dir");
        std::fs::create_dir_all(&dir).expect("create dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))
            .expect("widen dir permissions");

        let file = dir.join("secret.bin");
        std::fs::write(&file, b"secret").expect("write file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
            .expect("widen file permissions");

        let acl = default_dir_acl();
        assert_eq!(
            acl.harden_dir(&dir).expect("harden dir"),
            AclOutcome::Hardened
        );
        assert_eq!(
            acl.restrict_file(&file).expect("restrict file"),
            AclOutcome::Hardened
        );
        assert_eq!(
            acl.current_sddl(&dir).expect("dir mode").as_deref(),
            Some("0700")
        );
        assert_eq!(
            acl.current_sddl(&file).expect("file mode").as_deref(),
            Some("0600")
        );
        assert_eq!(
            acl.current_sddl(&temp.join("missing"))
                .expect("missing mode"),
            None
        );

        let dir_link = temp.join("dir-link");
        symlink(&dir, &dir_link).expect("symlink dir");
        let err = acl
            .harden_dir(&dir_link)
            .expect_err("symlinks must be rejected");
        assert_eq!(err.code().as_str(), "runtime_acl_error");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn keychain_aead_round_trips_bytes_without_embedding_the_plaintext() {
        let store = default_secret_store();
        assert_eq!(store.kind(), SecretStoreKind::MacosKeychainAead);

        let plaintext = b"sk-live-macos-round-trip-secret-0123456789";
        let ciphertext = store.protect(plaintext).expect("protect");
        assert_ne!(ciphertext.as_slice(), plaintext.as_slice());
        assert!(
            !contains(&ciphertext, plaintext),
            "ciphertext must not embed the plaintext"
        );

        let decrypted = store.unprotect(&ciphertext).expect("unprotect");
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn keychain_aead_rejects_foreign_empty_and_tampered_ciphertext() {
        let store = default_secret_store();
        for garbage in [b"not-a-keychain-blob".as_slice(), b"".as_slice()] {
            let error = store.unprotect(garbage).expect_err("must not decrypt");
            assert_eq!(error.code().as_str(), "secret_store_error");
            assert!(!error.message().contains("not-a-keychain-blob"));
        }

        let mut ciphertext = store.protect(b"sk-tamper-check").expect("protect");
        let last = ciphertext.len() - 1;
        ciphertext[last] ^= 0xff;
        let error = store
            .unprotect(&ciphertext)
            .expect_err("tampered payload must fail authentication");
        assert_eq!(error.code().as_str(), "secret_store_error");
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod no_secret_store_platforms {
    use super::*;

    #[test]
    fn the_default_secret_store_is_unavailable_and_fails_closed() {
        let store = default_secret_store();
        assert_eq!(store.kind(), SecretStoreKind::Unavailable);
        let protect = store.protect(b"sk-live-secret").expect_err("must refuse");
        assert_eq!(protect.code().as_str(), "secret_not_supported");
        let unprotect = store.unprotect(b"opaque").expect_err("must refuse");
        assert_eq!(unprotect.code().as_str(), "secret_not_supported");
    }
}

#[cfg(not(any(windows, unix)))]
mod other_platforms {
    use super::*;

    #[test]
    fn the_default_dir_acl_reports_unsupported() {
        let acl = default_dir_acl();
        assert_eq!(
            acl.harden_dir(Path::new("unused")).expect("no error"),
            AclOutcome::Unsupported
        );
        assert_eq!(
            acl.restrict_file(Path::new("unused")).expect("no error"),
            AclOutcome::Unsupported
        );
        assert_eq!(
            acl.current_sddl(Path::new("unused")).expect("no error"),
            None
        );
    }
}

//! Data-directory precedence, the `bootstrap.json` locator and the
//! `prepare_data_dir` layout/ACL gate (M1, task A4).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use inflow_storage::paths::{
    bootstrap_path, database_path, default_root_data_dir, models_dir, objects_dir,
    prepare_data_dir, read_bootstrap_data_dir, resolve_data_dir, secrets_path, tmp_dir,
    update_bootstrap_data_dir, DataDirSource, BOOTSTRAP_FILENAME, BOOTSTRAP_VERSION, DATA_DIR_ENV,
    HOME_ENV,
};
use inflow_testkit::{EnvVarGuard, TempDataDir};

/// Serialises the path tests and owns both path environment variables.
///
/// `EnvVarGuard` holds a single non-reentrant lock, so a test may hold exactly
/// one guard. This helper takes that lock by removing `INFOWORLD_DATA_DIR`
/// (restored on drop) and mutates `INFOWORLD_HOME` directly while the lock is
/// held, which keeps every test in this file from observing another one's
/// environment.
struct PathEnv {
    _lock: EnvVarGuard,
    saved_home: Option<OsString>,
}

impl PathEnv {
    fn acquire() -> Self {
        let lock = EnvVarGuard::remove(DATA_DIR_ENV);
        let saved_home = std::env::var_os(HOME_ENV);
        std::env::remove_var(HOME_ENV);
        Self {
            _lock: lock,
            saved_home,
        }
    }

    fn set_home(&self, home: &Path) {
        std::env::set_var(HOME_ENV, home);
    }

    fn clear_home(&self) {
        std::env::remove_var(HOME_ENV);
    }

    fn set_data_dir(&self, path: &Path) {
        std::env::set_var(DATA_DIR_ENV, path);
    }

    fn set_data_dir_str(&self, value: &str) {
        std::env::set_var(DATA_DIR_ENV, value);
    }
}

impl Drop for PathEnv {
    fn drop(&mut self) {
        match self.saved_home.take() {
            Some(home) => std::env::set_var(HOME_ENV, home),
            None => std::env::remove_var(HOME_ENV),
        }
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).expect("path must become absolute")
}

/// JSON-encode one string value; enough for the locator, no dependency needed.
fn json_string(value: &str) -> String {
    let mut encoded = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            character => encoded.push(character),
        }
    }
    encoded.push('"');
    encoded
}

fn bootstrap_json(data_dir: &str) -> String {
    format!(
        "{{\"version\":{BOOTSTRAP_VERSION},\"data_dir\":{}}}",
        json_string(data_dir)
    )
}

fn write_bootstrap(home: &Path, raw: &str) {
    std::fs::create_dir_all(home).expect("create the default root");
    std::fs::write(bootstrap_path(home), raw).expect("write bootstrap.json");
}

fn user_home() -> PathBuf {
    let value = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .expect("a user home directory must be discoverable");
    PathBuf::from(value)
}

#[test]
fn explicit_environment_locator_and_default_precedence() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    let configured = temp.join("from-bootstrap");
    let environment = temp.join("from-environment");
    let explicit = temp.join("from-explicit");
    write_bootstrap(&home, &bootstrap_json(&configured.to_string_lossy()));
    env.set_home(&home);
    env.set_data_dir(&environment);

    // explicit > environment > locator
    let resolution = resolve_data_dir(Some(&explicit)).expect("explicit");
    assert_eq!(resolution.source(), DataDirSource::Explicit);
    assert_eq!(resolution.source().as_str(), "explicit");
    assert_eq!(resolution.path(), absolute(&explicit));
    assert_eq!(resolution.default_data_dir(), absolute(&home));
    assert_eq!(resolution.configured_data_dir(), absolute(&configured));
    assert!(
        !resolution.can_update(),
        "explicit input is read-only for the UI"
    );

    let resolution = resolve_data_dir(None).expect("environment");
    assert_eq!(resolution.source(), DataDirSource::Environment);
    assert_eq!(resolution.source().as_str(), "environment");
    assert_eq!(resolution.path(), absolute(&environment));
    assert_eq!(resolution.configured_data_dir(), absolute(&configured));
    assert!(
        !resolution.can_update(),
        "the environment is read-only for the UI"
    );

    // A blank environment variable means "not set", so the locator wins.
    env.set_data_dir_str("   ");
    let resolution = resolve_data_dir(None).expect("locator");
    assert_eq!(resolution.source(), DataDirSource::Settings);
    assert_eq!(resolution.source().as_str(), "settings");
    assert_eq!(resolution.path(), absolute(&configured));
    assert_eq!(resolution.default_data_dir(), absolute(&home));
    assert_eq!(resolution.configured_data_dir(), absolute(&configured));
    assert!(resolution.can_update());

    // Without a usable locator the default root is used.
    std::fs::remove_file(bootstrap_path(&home)).expect("remove the locator");
    let resolution = resolve_data_dir(None).expect("default");
    assert_eq!(resolution.source(), DataDirSource::Default);
    assert_eq!(resolution.source().as_str(), "default");
    assert_eq!(resolution.path(), absolute(&home));
    assert_eq!(resolution.configured_data_dir(), absolute(&home));
    assert!(resolution.can_update());
}

#[test]
fn default_root_honours_infoworld_home_then_the_user_profile() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");

    env.set_home(&home);
    assert_eq!(
        default_root_data_dir().expect("home override"),
        absolute(&home)
    );
    assert_eq!(bootstrap_path(&home), home.join(BOOTSTRAP_FILENAME));

    // Without the override the conventional `~/.infoworld` root is used.
    env.clear_home();
    let expected = absolute(&user_home().join(".infoworld"));
    assert_eq!(default_root_data_dir().expect("default root"), expected);
    assert!(expected.ends_with(".infoworld"));
}

#[test]
fn bootstrap_relative_paths_and_unknown_fields_are_supported() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    env.set_home(&home);

    write_bootstrap(
        &home,
        r#"{"version":1,"data_dir":"relative-data","future_field":"ignored"}"#,
    );
    assert_eq!(
        read_bootstrap_data_dir(&home).expect("read"),
        Some(absolute(&home.join("relative-data")))
    );
    let resolution = resolve_data_dir(None).expect("settings");
    assert_eq!(resolution.source(), DataDirSource::Settings);
    assert_eq!(resolution.path(), absolute(&home.join("relative-data")));

    // `~` expands to the user's home directory, not to the default root.
    write_bootstrap(&home, &bootstrap_json("~/infoworld-tilde"));
    assert_eq!(
        read_bootstrap_data_dir(&home).expect("read"),
        Some(absolute(&user_home().join("infoworld-tilde")))
    );
}

#[test]
fn missing_or_corrupt_bootstrap_falls_back_to_default() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    env.set_home(&home);

    // Absent file: no locator, no error.
    assert_eq!(read_bootstrap_data_dir(&home).expect("absent"), None);
    let resolution = resolve_data_dir(None).expect("default");
    assert_eq!(resolution.source(), DataDirSource::Default);
    assert_eq!(resolution.path(), absolute(&home));

    // A broken optional locator must not prevent the default library from
    // opening: every malformed shape reads as "no locator" and falls back.
    let too_long = "a".repeat(4097);
    let corrupt = [
        "not-json".to_owned(),
        "[]".to_owned(),
        "null".to_owned(),
        "{}".to_owned(),
        r#"{"version":true,"data_dir":"elsewhere"}"#.to_owned(),
        r#"{"version":"1","data_dir":"elsewhere"}"#.to_owned(),
        r#"{"version":1.0,"data_dir":"elsewhere"}"#.to_owned(),
        r#"{"version":2,"data_dir":"elsewhere"}"#.to_owned(),
        r#"{"version":1,"data_dir":null}"#.to_owned(),
        r#"{"version":1,"data_dir":"   "}"#.to_owned(),
        r#"{"version":1,"data_dir":123}"#.to_owned(),
        r#"{"version":1}"#.to_owned(),
        r#"{"version":1,"data_dir":"bad\u0000value"}"#.to_owned(),
        bootstrap_json(&too_long),
    ];
    for raw in corrupt {
        write_bootstrap(&home, &raw);
        assert_eq!(
            read_bootstrap_data_dir(&home).expect("corrupt locator is not an I/O error"),
            None,
            "raw locator: {raw}"
        );
        let resolution = resolve_data_dir(None).expect("falls back to the default");
        assert_eq!(resolution.source(), DataDirSource::Default, "raw: {raw}");
        assert_eq!(resolution.path(), absolute(&home), "raw: {raw}");
        assert_eq!(
            resolution.configured_data_dir(),
            absolute(&home),
            "raw: {raw}"
        );
    }
}

#[test]
fn update_bootstrap_writes_only_the_locator_and_round_trips() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    env.set_home(&home);

    let target = temp.join("new-active-data");
    let resolution = update_bootstrap_data_dir(&target).expect("update");
    assert_eq!(resolution.source(), DataDirSource::Settings);
    assert_eq!(resolution.path(), absolute(&target));
    assert_eq!(resolution.default_data_dir(), absolute(&home));
    assert_eq!(resolution.configured_data_dir(), absolute(&target));
    assert!(resolution.can_update());
    assert!(target.is_dir(), "the target directory must be created");

    // Only the locator is written: no database, no nested locator.
    assert!(!database_path(&target).exists());
    assert!(!target.join(BOOTSTRAP_FILENAME).exists());
    assert_eq!(
        std::fs::read_dir(&target).expect("list target").count(),
        0,
        "the target must stay untouched"
    );

    // Write-then-read round trip through the public reader.
    assert_eq!(
        read_bootstrap_data_dir(&home).expect("read back"),
        Some(absolute(&target))
    );
    let raw = std::fs::read_to_string(bootstrap_path(&home)).expect("read locator");
    assert!(raw.contains("\"version\":1"), "locator: {raw}");
    assert!(raw.contains("new-active-data"), "locator: {raw}");
    assert!(raw.ends_with('\n'), "the locator ends with a newline");
    let leftovers: Vec<_> = std::fs::read_dir(&home)
        .expect("list the default root")
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".bootstrap.")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary locators left: {leftovers:?}"
    );

    // Overwrite: the new value wins and a fresh resolution reports it.
    let second = temp.join("second-active-data");
    update_bootstrap_data_dir(&second).expect("second update");
    assert_eq!(
        read_bootstrap_data_dir(&home).expect("read back"),
        Some(absolute(&second))
    );
    let resolution = resolve_data_dir(None).expect("resolve");
    assert_eq!(resolution.source(), DataDirSource::Settings);
    assert_eq!(resolution.path(), absolute(&second));

    // Non-ASCII paths survive the round trip unescaped (matching the legacy
    // `ensure_ascii=False` writer).
    let chinese = temp.join("数据 目录");
    update_bootstrap_data_dir(&chinese).expect("update to a non-ASCII path");
    let raw = std::fs::read_to_string(bootstrap_path(&home)).expect("read locator");
    assert!(raw.contains("数据 目录"), "locator: {raw}");
    assert_eq!(
        read_bootstrap_data_dir(&home).expect("read back"),
        Some(absolute(&chinese))
    );
}

#[test]
fn update_bootstrap_rejects_an_unwritable_target() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    env.set_home(&home);

    // A regular file where the target directory should be.
    let blocked = temp.join("blocked");
    std::fs::write(&blocked, b"not a directory").expect("write the blocker");
    let error = update_bootstrap_data_dir(&blocked).expect_err("must fail");
    assert_eq!(error.code().as_str(), "data_directory_error");
    assert!(
        !bootstrap_path(&home).exists(),
        "a failed update must not write the locator"
    );
}

#[test]
fn rejects_empty_nul_and_overlong_paths() {
    let temp = TempDataDir::new();
    let env = PathEnv::acquire();
    let home = temp.join("portable-home");
    env.set_home(&home);

    for blank in [Path::new(""), Path::new("   ")] {
        let error = resolve_data_dir(Some(blank)).expect_err("blank explicit path");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "data_dir");
    }

    let error = resolve_data_dir(Some(Path::new("bad\0name"))).expect_err("NUL path");
    assert_eq!(error.code().as_str(), "validation_error");

    let too_long = "a".repeat(4097);
    let error = resolve_data_dir(Some(Path::new(&too_long))).expect_err("overlong path");
    assert_eq!(error.code().as_str(), "validation_error");

    // The environment variable is validated the same way.
    env.set_data_dir_str(&too_long);
    let error = resolve_data_dir(None).expect_err("overlong environment value");
    assert_eq!(error.code().as_str(), "validation_error");
    assert_eq!(error.details()["field"], DATA_DIR_ENV);

    // ... while a blank variable is simply "not set".
    env.set_data_dir_str("   ");
    let resolution = resolve_data_dir(None).expect("blank environment is ignored");
    assert_eq!(resolution.source(), DataDirSource::Default);
    assert_eq!(resolution.path(), absolute(&home));

    // The locator writer validates its input too.
    let error = update_bootstrap_data_dir(Path::new("")).expect_err("blank target");
    assert_eq!(error.code().as_str(), "validation_error");
    let error = update_bootstrap_data_dir(Path::new(&too_long)).expect_err("overlong target");
    assert_eq!(error.code().as_str(), "validation_error");
}

#[test]
fn well_known_subpaths_are_fixed() {
    let base = Path::new("base-dir");
    assert_eq!(database_path(base), base.join("infoworld.db"));
    assert_eq!(objects_dir(base), base.join("objects"));
    assert_eq!(secrets_path(base), base.join("secrets.json"));
    assert_eq!(models_dir(base), base.join("models"));
    assert_eq!(tmp_dir(base), base.join("tmp"));
}

#[cfg(windows)]
mod windows {
    use super::*;
    use inflow_storage::platform::default_dir_acl;
    use inflow_storage::platform::win::current_user_sid;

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
    fn prepare_creates_the_layout_before_any_database() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let data_dir = temp.join("nested").join("data");
        let resolution = resolve_data_dir(Some(&data_dir)).expect("resolve");
        let paths = prepare_data_dir(&resolution).expect("prepare");

        assert_eq!(paths.root(), absolute(&data_dir));
        assert_eq!(paths.database(), absolute(&database_path(&data_dir)));
        assert_eq!(paths.objects(), absolute(&objects_dir(&data_dir)));
        assert_eq!(paths.secrets(), absolute(&secrets_path(&data_dir)));
        assert_eq!(paths.models(), absolute(&models_dir(&data_dir)));
        assert_eq!(paths.tmp(), absolute(&tmp_dir(&data_dir)));

        for directory in [paths.root(), paths.objects(), paths.tmp(), paths.models()] {
            assert!(directory.is_dir(), "{directory:?} must exist");
        }
        for path in [
            paths.root(),
            paths.database(),
            paths.objects(),
            paths.secrets(),
            paths.models(),
            paths.tmp(),
        ] {
            assert!(path.is_absolute(), "{path:?} must be absolute");
        }
        // Preparing the layout must not create the database or the secret file.
        assert!(!paths.database().exists());
        assert!(!paths.secrets().exists());

        // Idempotent: a second call keeps the same layout.
        let again = prepare_data_dir(&resolution).expect("prepare again");
        assert_eq!(again.root(), paths.root());
        assert_eq!(again.objects(), paths.objects());
    }

    #[test]
    fn prepare_hardens_the_acl_and_new_files_inherit_it() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let data_dir = temp.join("private-data");
        let resolution = resolve_data_dir(Some(&data_dir)).expect("resolve");
        let paths = prepare_data_dir(&resolution).expect("prepare");

        let acl = default_dir_acl();
        let user_sid = current_user_sid().expect("current user SID");
        let sddl = acl
            .current_sddl(paths.root())
            .expect("query the data directory ACL")
            .expect("the data directory ACL must be readable");
        assert!(sddl.starts_with("D:P"), "protected DACL expected: {sddl}");
        assert!(sddl.contains("SY"), "SYSTEM must keep access: {sddl}");
        assert!(
            sddl_mentions_user(&sddl, &user_sid),
            "missing {user_sid}: {sddl}"
        );
        broad_groups(&sddl);

        for directory in [paths.objects(), paths.tmp(), paths.models()] {
            let sddl = acl
                .current_sddl(directory)
                .expect("query")
                .expect("readable");
            assert!(sddl.contains("SY"), "{sddl}");
            assert!(
                sddl_mentions_user(&sddl, &user_sid),
                "missing {user_sid}: {sddl}"
            );
            broad_groups(&sddl);
        }

        // A file created inside the hardened directory inherits the DACL.
        let probe = paths.root().join("probe.txt");
        std::fs::write(&probe, b"token-like").expect("write inside the data directory");
        let sddl = acl
            .current_sddl(&probe)
            .expect("query")
            .expect("the file ACL must be readable");
        assert!(sddl.contains("SY"), "{sddl}");
        assert!(
            sddl_mentions_user(&sddl, &user_sid),
            "missing {user_sid}: {sddl}"
        );
        broad_groups(&sddl);
    }

    #[test]
    fn prepare_reports_a_file_where_the_root_should_be() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let blocked = temp.join("blocked-root");
        std::fs::write(&blocked, b"not a directory").expect("write the blocker");
        let resolution = resolve_data_dir(Some(&blocked)).expect("resolve");
        let error = prepare_data_dir(&resolution).expect_err("must fail");
        assert_eq!(error.code().as_str(), "data_directory_error");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use inflow_storage::platform::default_dir_acl;

    #[test]
    fn prepare_creates_layout_and_hardens_posix_permissions_to_0700() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let data_dir = temp.join("private-data");
        let resolution = resolve_data_dir(Some(&data_dir)).expect("resolve");
        let paths = prepare_data_dir(&resolution).expect("prepare");

        let acl = default_dir_acl();
        for directory in [paths.root(), paths.objects(), paths.tmp(), paths.models()] {
            assert!(directory.is_dir(), "{directory:?} must exist");
            assert_eq!(
                acl.current_sddl(directory).expect("query mode").as_deref(),
                Some("0700")
            );
        }
        assert!(!paths.database().exists());
        assert!(!paths.secrets().exists());
    }

    #[test]
    fn prepare_reports_a_file_where_the_root_should_be() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let blocked = temp.join("blocked-root");
        std::fs::write(&blocked, b"not a directory").expect("write the blocker");
        let resolution = resolve_data_dir(Some(&blocked)).expect("resolve");
        let error = prepare_data_dir(&resolution).expect_err("must fail");
        assert_eq!(error.code().as_str(), "data_directory_error");
    }
}

#[cfg(not(any(windows, unix)))]
mod other_platforms {
    use super::*;

    #[test]
    fn prepare_refuses_platforms_without_acl_support() {
        let temp = TempDataDir::new();
        let env = PathEnv::acquire();
        let home = temp.join("portable-home");
        env.set_home(&home);

        let data_dir = temp.join("data");
        let resolution = resolve_data_dir(Some(&data_dir)).expect("resolve");
        let error = prepare_data_dir(&resolution).expect_err("must refuse to start writing");
        assert_eq!(error.code().as_str(), "runtime_acl_error");
        assert!(
            !database_path(resolution.path()).exists(),
            "no database may be created before the ACL gate passes"
        );
    }
}

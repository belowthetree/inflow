//! Data-directory precedence, the `bootstrap.json` locator and well-known
//! subpaths (M1, task A4).
//!
//! The locator lives *below the default root*, never inside the directory it
//! points to, and contains no credentials and no application data:
//!
//! ```json
//! {"version":1,"data_dir":"C:\\Users\\me\\InfoWorldData"}
//! ```
//!
//! Precedence is `explicit -> INFOWORLD_DATA_DIR -> bootstrap.json -> default`
//! where the default root is `INFOWORLD_HOME`, else `%USERPROFILE%\.infoworld`.
//! Explicit input and the environment win over the locator; only a
//! locator-driven or default directory may be changed from a settings page
//! ([`DataDirResolution::can_update`]).
//!
//! A broken optional locator never prevents an offline default library from
//! opening: absent, unreadable-by-format, wrong-version and malformed locators
//! all read as `Ok(None)`, exactly like the legacy
//! `src/infoworld/runtime/data_dir.py`. Only genuine I/O failures while reading
//! the file surface as `data_directory_error`, because those mean the disk (not
//! the file's contents) is the problem.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

use inflow_domain::{ErrorCode, IwError, Result};
use serde::Serialize;
use uuid::Uuid;

use crate::platform::{default_dir_acl, AclOutcome};

/// Environment variable holding an explicit data directory (second priority).
pub const DATA_DIR_ENV: &str = "INFOWORLD_DATA_DIR";

/// Environment variable overriding the *default root* (not the active dir).
pub const HOME_ENV: &str = "INFOWORLD_HOME";

/// Name of the locator file below the default root.
pub const BOOTSTRAP_FILENAME: &str = "bootstrap.json";

/// Locator format version; anything else is treated as "no locator".
pub const BOOTSTRAP_VERSION: u32 = 1;

/// Longest accepted path, in characters (matches the legacy `_MAX_PATH_CHARS`).
const MAX_PATH_CHARS: usize = 4096;

const DATA_DIR_FIELD: &str = "data_dir";
const DATABASE_FILENAME: &str = "infoworld.db";
const OBJECTS_DIRNAME: &str = "objects";
const SECRETS_FILENAME: &str = "secrets.json";
const MODELS_DIRNAME: &str = "models";
const TMP_DIRNAME: &str = "tmp";

/// How the active data directory was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirSource {
    /// A `--data-dir` style argument.
    Explicit,
    /// `INFOWORLD_DATA_DIR`.
    Environment,
    /// The `bootstrap.json` locator (the settings page writes it).
    Settings,
    /// The default root itself.
    Default,
}

impl DataDirSource {
    /// The stable string used by the storage-settings payload and the UI.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Environment => "environment",
            Self::Settings => "settings",
            Self::Default => "default",
        }
    }
}

/// The active data directory plus the immutable facts about how it was picked.
///
/// All three paths are absolute and lexically normalised (`std::path::absolute`:
/// `.`/`..` are removed, symbolic links are not resolved).
#[derive(Debug, Clone)]
pub struct DataDirResolution {
    data_dir: PathBuf,
    default_data_dir: PathBuf,
    configured_data_dir: PathBuf,
    source: DataDirSource,
}

impl DataDirResolution {
    /// The active data directory (where the database and objects live).
    pub fn path(&self) -> &Path {
        &self.data_dir
    }

    /// The default root (`INFOWORLD_HOME` or `~/.infoworld`) that holds the locator.
    pub fn default_data_dir(&self) -> &Path {
        &self.default_data_dir
    }

    /// What the locator says, or the default root when there is no locator.
    pub fn configured_data_dir(&self) -> &Path {
        &self.configured_data_dir
    }

    /// How the active directory was selected.
    pub fn source(&self) -> DataDirSource {
        self.source
    }

    /// Whether the settings page may move the data directory.
    ///
    /// An explicit argument or `INFOWORLD_DATA_DIR` outranks the locator, so
    /// rewriting `bootstrap.json` would be silently ignored; those sources are
    /// therefore read-only for the UI.
    pub fn can_update(&self) -> bool {
        matches!(
            self.source,
            DataDirSource::Settings | DataDirSource::Default
        )
    }
}

/// The default root: `INFOWORLD_HOME` when set, else `<home>/.infoworld`.
pub fn default_root_data_dir() -> Result<PathBuf> {
    if let Some(value) = std::env::var_os(HOME_ENV) {
        if !value.to_string_lossy().trim().is_empty() {
            return normalise_os_path(&value, HOME_ENV);
        }
    }
    let home = home_directory()?;
    std::path::absolute(home.join(".infoworld"))
        .map_err(|_| data_dir_error("cannot determine the default data directory"))
}

/// `<default_dir>/bootstrap.json`.
pub fn bootstrap_path(default_dir: &Path) -> PathBuf {
    default_dir.join(BOOTSTRAP_FILENAME)
}

/// Read the locator, or `Ok(None)` when there is no usable locator.
///
/// A hand-authored locator may use a relative path (interpreted against the
/// directory that contains `bootstrap.json`, so a portable `INFOWORLD_HOME` is
/// self-contained) and `~` (expanded to the user's home). Unknown JSON fields
/// are ignored so a newer writer can add non-secret metadata.
pub fn read_bootstrap_data_dir(default_dir: &Path) -> Result<Option<PathBuf>> {
    let path = bootstrap_path(default_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(data_dir_error("cannot read the data directory locator")),
    };

    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(None);
    };
    let Some(object) = payload.as_object() else {
        return Ok(None);
    };
    // `as_u64` rejects `true`, `"1"` and `1.0`, matching the legacy int check.
    if object.get("version").and_then(serde_json::Value::as_u64)
        != Some(u64::from(BOOTSTRAP_VERSION))
    {
        return Ok(None);
    }
    let Some(value) = object.get("data_dir").and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() || value.contains('\0') || value.chars().count() > MAX_PATH_CHARS {
        return Ok(None);
    }

    let candidate = expand_home(Path::new(value));
    let candidate = if candidate.is_absolute() {
        candidate
    } else {
        default_dir.join(candidate)
    };
    // A path that cannot be made absolute is as unusable as a corrupt file.
    match std::path::absolute(&candidate) {
        Ok(resolved) => Ok(Some(resolved)),
        Err(_) => Ok(None),
    }
}

/// Resolve explicit > environment > locator > default.
///
/// The default root and the locator are always read, even when an explicit
/// argument wins, because [`DataDirResolution::configured_data_dir`] reports
/// what the settings page would switch to.
pub fn resolve_data_dir(explicit: Option<&Path>) -> Result<DataDirResolution> {
    let default_dir = default_root_data_dir()?;
    let configured_from_settings = read_bootstrap_data_dir(&default_dir)?;
    let configured = configured_from_settings
        .clone()
        .unwrap_or_else(|| default_dir.clone());

    if let Some(explicit) = explicit {
        return Ok(DataDirResolution {
            data_dir: normalise_os_path(explicit.as_os_str(), DATA_DIR_FIELD)?,
            default_data_dir: default_dir,
            configured_data_dir: configured,
            source: DataDirSource::Explicit,
        });
    }

    if let Some(environment) = environment_data_dir()? {
        return Ok(DataDirResolution {
            data_dir: environment,
            default_data_dir: default_dir,
            configured_data_dir: configured,
            source: DataDirSource::Environment,
        });
    }

    if let Some(configured) = configured_from_settings {
        return Ok(DataDirResolution {
            data_dir: configured.clone(),
            default_data_dir: default_dir,
            configured_data_dir: configured,
            source: DataDirSource::Settings,
        });
    }

    Ok(DataDirResolution {
        data_dir: default_dir.clone(),
        default_data_dir: default_dir.clone(),
        configured_data_dir: default_dir,
        source: DataDirSource::Default,
    })
}

/// Validate `dir`, prove it is writable, then atomically rewrite the locator.
///
/// No database is opened and nothing inside `dir` is copied, moved or deleted:
/// only a tiny probe file is created and removed, and only the locator file
/// below the default root is replaced (temp file + `fsync` + `rename`).
pub fn update_bootstrap_data_dir(dir: &Path) -> Result<DataDirResolution> {
    let target = normalise_os_path(dir.as_os_str(), DATA_DIR_FIELD)?;
    let default_dir = default_root_data_dir()?;
    ensure_writable_directory(&target)?;
    write_locator(&bootstrap_path(&default_dir), &target)?;

    Ok(DataDirResolution {
        data_dir: target.clone(),
        default_data_dir: default_dir,
        configured_data_dir: target,
        source: DataDirSource::Settings,
    })
}

// ---------------------------------------------------------------------------
// Well-known subpaths
// ---------------------------------------------------------------------------

/// `<dir>/infoworld.db`.
pub fn database_path(dir: &Path) -> PathBuf {
    dir.join(DATABASE_FILENAME)
}

/// `<dir>/objects` — root of the content-addressed object store.
pub fn objects_dir(dir: &Path) -> PathBuf {
    dir.join(OBJECTS_DIRNAME)
}

/// `<dir>/secrets.json` — the provider API-key file.
pub fn secrets_path(dir: &Path) -> PathBuf {
    dir.join(SECRETS_FILENAME)
}

/// `<dir>/models` — downloaded or imported model weights.
pub fn models_dir(dir: &Path) -> PathBuf {
    dir.join(MODELS_DIRNAME)
}

/// `<dir>/tmp` — general scratch space for the core.
pub fn tmp_dir(dir: &Path) -> PathBuf {
    dir.join(TMP_DIRNAME)
}

/// Every location derived from one resolved data directory.
///
/// Constructing the [`Db`](crate::Db), the object store and the secret file
/// from one [`DataPaths`] keeps them from disagreeing about the root.
#[derive(Debug, Clone)]
pub struct DataPaths {
    root: PathBuf,
    database: PathBuf,
    objects: PathBuf,
    secrets: PathBuf,
    models: PathBuf,
    tmp: PathBuf,
}

impl DataPaths {
    /// The data directory itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/infoworld.db`.
    pub fn database(&self) -> &Path {
        &self.database
    }

    /// `<root>/objects`.
    pub fn objects(&self) -> &Path {
        &self.objects
    }

    /// `<root>/secrets.json`.
    pub fn secrets(&self) -> &Path {
        &self.secrets
    }

    /// `<root>/models`.
    pub fn models(&self) -> &Path {
        &self.models
    }

    /// `<root>/tmp`.
    pub fn tmp(&self) -> &Path {
        &self.tmp
    }

    fn all(&self) -> [&Path; 6] {
        [
            &self.root,
            &self.database,
            &self.objects,
            &self.secrets,
            &self.models,
            &self.tmp,
        ]
    }
}

/// Create the data directory layout, validate it and harden its DACL.
///
/// Runs **before** any database is opened so a core that cannot keep its data
/// private refuses to start writing (plan §9, invariant 17): an
/// [`AclOutcome::Unsupported`] platform or an ACL error fails here, not after
/// the first row was committed. Idempotent: calling it again on an existing
/// layout only re-applies the same private DACL.
pub fn prepare_data_dir(resolution: &DataDirResolution) -> Result<DataPaths> {
    let root = resolution.path().to_path_buf();
    std::fs::create_dir_all(&root)
        .map_err(|_| data_dir_error("cannot create the data directory"))?;

    let fixture = DataPaths {
        database: database_path(&root),
        objects: objects_dir(&root),
        secrets: secrets_path(&root),
        models: models_dir(&root),
        tmp: tmp_dir(&root),
        root,
    };

    for (entry, directory) in [
        ("objects", fixture.objects()),
        ("tmp", fixture.tmp()),
        ("models", fixture.models()),
    ] {
        std::fs::create_dir_all(directory)
            .map_err(|_| data_dir_error("cannot create the data directory layout"))?;
        if !directory.is_dir() {
            return Err(data_dir_error("cannot create the data directory layout")
                .with_detail("entry", entry));
        }
    }

    for path in fixture.all() {
        validate_data_path(path)?;
    }

    // The root is hardened first: its `OI`/`CI` entries are inherited by files
    // created later. The directories are then hardened explicitly so a layout
    // created before this call cannot keep a broader inherited DACL.
    let acl = default_dir_acl();
    for directory in [
        fixture.root(),
        fixture.objects(),
        fixture.tmp(),
        fixture.models(),
    ] {
        match acl.harden_dir(directory)? {
            AclOutcome::Hardened => {}
            AclOutcome::Unsupported => {
                return Err(IwError::new(
                    ErrorCode::RuntimeAclError,
                    "the data directory cannot be restricted on this platform",
                )
                .with_detail("platform", std::env::consts::OS));
            }
        }
    }

    Ok(fixture)
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

fn data_dir_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::DataDirectoryError, message)
}

fn environment_data_dir() -> Result<Option<PathBuf>> {
    let Some(value) = std::env::var_os(DATA_DIR_ENV) else {
        return Ok(None);
    };
    // A blank variable means "not set" (the legacy behaviour); a blank explicit
    // argument is an error instead, because the caller passed something.
    if value.to_string_lossy().trim().is_empty() {
        return Ok(None);
    }
    normalise_os_path(&value, DATA_DIR_ENV).map(Some)
}

/// Validate a caller-supplied path and return its absolute, normalised form.
fn normalise_os_path(value: &OsStr, field: &str) -> Result<PathBuf> {
    let text = value.to_string_lossy();
    if text.trim().is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must not be empty"),
        ));
    }
    if text.chars().count() > MAX_PATH_CHARS || text.contains('\0') {
        return Err(IwError::validation(
            field,
            format!("{field} is not a valid path"),
        ));
    }
    let expanded = expand_home(Path::new(value));
    std::path::absolute(&expanded)
        .map_err(|_| IwError::validation(field, format!("{field} is not a valid path")))
}

/// Expand a leading `~` to the user's home directory (`~user` is not supported).
fn expand_home(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(rest) = text.strip_prefix('~') else {
        return path.to_path_buf();
    };
    if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
        return path.to_path_buf();
    }
    let Ok(home) = home_directory() else {
        return path.to_path_buf();
    };
    let rest = rest.trim_start_matches(['\\', '/']);
    if rest.is_empty() {
        home
    } else {
        home.join(rest)
    }
}

fn home_directory() -> Result<PathBuf> {
    for key in ["USERPROFILE", "HOME"] {
        let Some(value) = std::env::var_os(key) else {
            continue;
        };
        if value.to_string_lossy().trim().is_empty() {
            continue;
        }
        if let Ok(absolute) = std::path::absolute(Path::new(value.as_os_str())) {
            return Ok(absolute);
        }
    }
    Err(data_dir_error("cannot determine the user home directory"))
}

fn validate_data_path(path: &Path) -> Result<()> {
    let text = path.to_string_lossy();
    if !path.is_absolute() || text.chars().count() > MAX_PATH_CHARS || text.contains('\0') {
        return Err(data_dir_error("the data directory path is invalid"));
    }
    Ok(())
}

fn ensure_writable_directory(target: &Path) -> Result<()> {
    let write_error = || data_dir_error("cannot create or write the requested data directory");
    std::fs::create_dir_all(target).map_err(|_| write_error())?;
    if !target.is_dir() {
        return Err(write_error());
    }
    let probe = target.join(format!(".infoworld-write-test-{}", Uuid::now_v7()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|_| write_error())?;
    std::fs::remove_file(&probe).map_err(|_| write_error())?;
    Ok(())
}

/// The locator shape; field order is fixed so the file matches the documented
/// `{"version":1,"data_dir":"…"}` form.
#[derive(Serialize)]
struct BootstrapFile<'a> {
    version: u32,
    data_dir: &'a str,
}

fn write_locator(locator: &Path, target: &Path) -> Result<()> {
    let locator_error = || data_dir_error("cannot update the data directory locator");

    let target_text = target.to_str().ok_or_else(locator_error)?;
    let parent = locator.parent().ok_or_else(locator_error)?;
    std::fs::create_dir_all(parent).map_err(|_| locator_error())?;

    let temporary = parent.join(format!(".bootstrap.{}.tmp", Uuid::now_v7()));
    let payload = BootstrapFile {
        version: BOOTSTRAP_VERSION,
        data_dir: target_text,
    };
    let outcome = (|| -> Result<()> {
        let mut bytes = serde_json::to_vec(&payload).map_err(|_| locator_error())?;
        bytes.push(b'\n');
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|_| locator_error())?;
        file.write_all(&bytes).map_err(|_| locator_error())?;
        file.sync_all().map_err(|_| locator_error())?;
        drop(file);
        std::fs::rename(&temporary, locator).map_err(|_| locator_error())?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    outcome
}

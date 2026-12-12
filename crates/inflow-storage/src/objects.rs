//! SHA-256 content-addressed object store (M1, task A4).
//!
//! Managed assets are streamed into a temporary file while being hashed,
//! fsynced, and then atomically moved into `objects/ab/cd/<sha256>`. Identical
//! content is stored only once: the second write of the same bytes returns the
//! same [`StoredObject::key`] with `deduplicated = true` and no second physical
//! file. Reference-asset captures never pass through this store; their live
//! source files are only hashed and read.
//!
//! Crash safety follows plan §7.2 and invariant 3: a writer that dies mid-copy
//! leaves at worst a `*.tmp` file in `<root>/tmp` (removed by
//! [`ObjectStore::cleanup_temporary_files`]), never a half-written object under
//! a real key.
//!
//! Keys are always `^[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}$`. Anything else —
//! `../x`, an absolute path, upper-case hex — is rejected before it can reach
//! the filesystem, so a captured key can never escape the store root.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use inflow_domain::{IwError, Result};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Read buffer for streaming a source file; deliberately well below the 8 MiB
/// ceiling the task sets for "one file at a time" memory use.
const READ_CHUNK: usize = 1024 * 1024;

/// Scratch directory below the store root for in-flight writes.
const TMP_DIRNAME: &str = "tmp";

/// Suffix of a temporary file; [`ObjectStore::cleanup_temporary_files`] only
/// removes files that match it.
const TMP_SUFFIX: &str = ".tmp";

/// Length of a lower-case SHA-256 hex digest.
const SHA256_HEX_LEN: usize = 64;

/// Length of a canonical key (`ab/cd/` plus 64 hex characters).
const KEY_LEN: usize = 70;

/// Result of storing or deduplicating a content-addressed object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredObject {
    key: String,
    sha256: String,
    size_bytes: u64,
    deduplicated: bool,
}

impl StoredObject {
    /// The bucket key (`ab/cd/<sha256>`) under the store root.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The lower-case SHA-256 hex digest of the stored bytes.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The number of bytes actually written (or matched, for a dedup hit).
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    /// `true` when this content already existed physically in the store.
    pub fn deduplicated(&self) -> bool {
        self.deduplicated
    }
}

/// A local content-addressed store rooted at a data directory.
#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    /// Wrap `root` without touching the filesystem.
    ///
    /// Directories are created on the first write (or by
    /// [`prepare_data_dir`](crate::paths::prepare_data_dir) for the data
    /// directory layout), so constructing a store can never fail.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store root (`<data>/objects` in a normal layout).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/tmp`, where in-flight writes live.
    pub fn temporary_directory(&self) -> PathBuf {
        self.root.join(TMP_DIRNAME)
    }

    /// Validate a SHA-256 digest and return its bucket key.
    ///
    /// Upper-case or non-hex digests are rejected: keys are lower-case by
    /// construction, and accepting two spellings would defeat deduplication.
    pub fn key_for_sha256(sha256: &str) -> Result<String> {
        if !is_lower_hex(sha256) {
            return Err(IwError::object_store(
                "sha256 must be a lower-case hex digest",
            ));
        }
        Ok(format!("{}/{}/{}", &sha256[..2], &sha256[2..4], sha256))
    }

    /// Whether `key` has the canonical `ab/cd/<sha256>` shape.
    ///
    /// The fixed layout is also the traversal guard: a key can never contain
    /// `..`, a drive prefix or a path separator other than the two fixed `/`.
    pub fn is_valid_key(key: &str) -> bool {
        let bytes = key.as_bytes();
        if bytes.len() != KEY_LEN || bytes[2] != b'/' || bytes[5] != b'/' {
            return false;
        }
        bytes
            .iter()
            .copied()
            .enumerate()
            .all(|(index, byte)| matches!(index, 2 | 5) || is_lower_hex_digit(byte))
    }

    /// Copy a regular file into the store, streaming and deduplicating by hash.
    ///
    /// The source is opened read-only and never modified. The copy goes to
    /// `<root>/tmp/put-*.tmp`, is `sync_all`ed, and is then renamed to its
    /// content key; on any failure the temporary file is removed.
    pub fn put_file(&self, source: &Path) -> Result<StoredObject> {
        let metadata = std::fs::metadata(source)
            .map_err(|_| IwError::object_store("source is not a regular file"))?;
        if !metadata.is_file() {
            return Err(IwError::object_store("source is not a regular file"));
        }

        let temporary = self.new_temporary_file()?;
        let outcome = (|| -> Result<(String, String, u64, bool)> {
            let mut reader = std::fs::File::open(source)
                .map_err(|_| IwError::object_store("failed to store object"))?;
            let mut writer = temporary.create()?;
            // 1 MiB at a time: a 5 MiB capture never sits in memory whole.

            let mut hasher = Sha256::new();
            let mut buffer = vec![0u8; READ_CHUNK];
            let mut size: u64 = 0;
            loop {
                let read = reader
                    .read(&mut buffer)
                    .map_err(|_| IwError::object_store("failed to store object"))?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                writer
                    .write_all(&buffer[..read])
                    .map_err(|_| IwError::object_store("failed to store object"))?;
                size += read as u64;
            }
            writer
                .sync_all()
                .map_err(|_| IwError::object_store("failed to store object"))?;
            drop(writer);
            let sha256 = hex_digest(&hasher.finalize());
            self.persist(&temporary, &sha256, size)
        })()?;

        let (key, sha256, size_bytes, deduplicated) = outcome;
        Ok(StoredObject {
            key,
            sha256,
            size_bytes,
            deduplicated,
        })
    }

    /// Store in-memory bytes under their content key.
    pub fn put_bytes(&self, data: &[u8]) -> Result<StoredObject> {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let sha256 = hex_digest(&hasher.finalize());
        let key = Self::key_for_sha256(&sha256)?;
        let size_bytes = data.len() as u64;
        let destination = self.object_path(&key);

        if destination.is_file() {
            return Ok(StoredObject {
                key,
                sha256,
                size_bytes,
                deduplicated: true,
            });
        }

        let temporary = self.new_temporary_file()?;
        (|| -> Result<()> {
            let mut writer = temporary.create()?;
            writer
                .write_all(data)
                .map_err(|_| IwError::object_store("failed to store object bytes"))?;
            writer
                .sync_all()
                .map_err(|_| IwError::object_store("failed to store object bytes"))?;
            drop(writer);
            self.publish(&temporary, &destination)
        })()?;

        Ok(StoredObject {
            key,
            sha256,
            size_bytes,
            deduplicated: false,
        })
    }

    /// Resolve a key to an existing object path.
    ///
    /// Rejects a malformed key (`object_store_error`) and a well-formed key
    /// whose object is missing (also `object_store_error`, so callers cannot
    /// mistake a missing object for an empty one).
    pub fn path_for(&self, key: &str) -> Result<PathBuf> {
        if !Self::is_valid_key(key) {
            return Err(IwError::object_store("invalid object key").with_detail("key", key));
        }
        let path = self.object_path(key);
        if !path.is_file() {
            return Err(IwError::object_store("object does not exist").with_detail("key", key));
        }
        Ok(path)
    }

    /// Whether `key` names an object that is present on disk.
    ///
    /// A malformed key is simply "not present"; use [`ObjectStore::path_for`]
    /// when the difference between invalid and missing matters.
    pub fn exists(&self, key: &str) -> bool {
        Self::is_valid_key(key) && self.object_path(key).is_file()
    }

    /// Read at most `max_bytes` of a stored object, without following a key
    /// outside the store.
    ///
    /// The caller resolves the key through [`Self::path_for`], so a malformed or
    /// missing key is the same stable `object_store_error` as the other read
    /// helpers; the error never contains the physical path. Bytes beyond
    /// `max_bytes` are not read, which lets a caller that already knows the
    /// expected size request `size + 1`: a returned length other than the
    /// expected one then proves the stored object no longer matches its metadata.
    pub fn read_bytes(&self, key: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let path = self.path_for(key)?;
        let mut reader = std::fs::File::open(&path)
            .map_err(|_| IwError::object_store("failed to read object"))?;
        let mut data = Vec::new();
        let mut chunk = vec![0u8; READ_CHUNK.min(max_bytes.saturating_add(1)).max(1)];
        loop {
            if data.len() >= max_bytes {
                break;
            }
            let read = reader
                .read(&mut chunk)
                .map_err(|_| IwError::object_store("failed to read object"))?;
            if read == 0 {
                break;
            }
            let remaining = max_bytes - data.len();
            let keep = read.min(remaining);
            data.extend_from_slice(&chunk[..keep]);
            if keep < read {
                break;
            }
        }
        Ok(data)
    }

    /// Remove abandoned `*.tmp` files from `<root>/tmp`; returns the count.
    ///
    /// A missing temporary directory means there is nothing to clean and is not
    /// an error. This never looks outside `<root>/tmp`.
    pub fn cleanup_temporary_files(&self) -> Result<usize> {
        let temporary_directory = self.temporary_directory();
        let entries = match std::fs::read_dir(&temporary_directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(_) => return Err(cleanup_error()),
        };

        let mut removed = 0usize;
        for entry in entries {
            let entry = entry.map_err(|_| cleanup_error())?;
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "tmp") && path.is_file() {
                std::fs::remove_file(&path).map_err(|_| cleanup_error())?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    // ------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------

    fn object_path(&self, key: &str) -> PathBuf {
        let mut path = self.root.clone();
        for part in key.split('/') {
            path.push(part);
        }
        path
    }

    fn new_temporary_file(&self) -> Result<TemporaryFile> {
        let directory = self.temporary_directory();
        std::fs::create_dir_all(&directory)
            .map_err(|_| IwError::object_store("failed to create the object store"))?;
        Ok(TemporaryFile {
            path: directory.join(format!("put-{}{TMP_SUFFIX}", Uuid::now_v7())),
        })
    }

    /// Rename the finished temporary file onto its content key.
    ///
    /// Returns `(key, sha256, size, deduplicated)`; `deduplicated` is true when
    /// an identical object was already present, in which case the in-flight
    /// copy is simply dropped.
    fn persist(
        &self,
        temporary: &TemporaryFile,
        sha256: &str,
        size: u64,
    ) -> Result<(String, String, u64, bool)> {
        let key = Self::key_for_sha256(sha256)?;
        let destination = self.object_path(&key);
        if destination.is_file() {
            return Ok((key, sha256.to_owned(), size, true));
        }
        self.publish(temporary, &destination)?;
        Ok((key, sha256.to_owned(), size, false))
    }

    fn publish(&self, temporary: &TemporaryFile, destination: &Path) -> Result<()> {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|_| IwError::object_store("failed to create the object store"))?;
        }
        std::fs::rename(&temporary.path, destination)
            .map_err(|_| IwError::object_store("failed to store object"))
    }
}

fn cleanup_error() -> IwError {
    IwError::object_store("failed to clean object store temporary files")
}

fn is_lower_hex(value: &str) -> bool {
    value.len() == SHA256_HEX_LEN && value.bytes().all(is_lower_hex_digit)
}

fn is_lower_hex_digit(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// Lower-case hex encoding of a digest (no `hex` dependency needed).
fn hex_digest(digest: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

/// A temporary file that removes itself unless it was renamed away.
///
/// The file is created lazily by [`TemporaryFile::create`] so a failure before
/// the first write leaves nothing behind.
struct TemporaryFile {
    path: PathBuf,
}

impl TemporaryFile {
    fn create(&self) -> Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.path)
            .map_err(|_| IwError::object_store("failed to create a temporary object file"))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

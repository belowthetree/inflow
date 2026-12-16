//! macOS Keychain KEK + local AES-256-GCM envelope encryption for [`SecretStore`].
//!
//! Instead of writing every individual API key or vault payload to macOS
//! Keychain, this store maintains one 256-bit Key Encryption Key (KEK) in the
//! user's login keychain (`service = "com.inflow.desktop.secret-store"`,
//! `account = "kek-v1"`) and encrypts payloads locally with `ring` AES-256-GCM
//! in `0x01 || nonce(12B) || ciphertext || tag(16B)` format.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use core_foundation::array::{CFArray, CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
use core_foundation::base::{
    CFEqual, CFGetTypeID, CFRelease, CFType, CFTypeRef, OSStatus, TCFType,
};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::{CFData, CFDataGetTypeID, CFDataRef};
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringGetTypeID, CFStringRef};
use inflow_domain::{ErrorCode, IwError, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use security_framework_sys::access_control::kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;
use security_framework_sys::base::{
    errSecDuplicateItem, errSecItemNotFound, errSecSuccess, SecAccessRef, SecKeychainRef,
};
use security_framework_sys::item::{
    kSecAttrAccount, kSecAttrService, kSecClass, kSecClassGenericPassword, kSecMatchLimit,
    kSecMatchSearchList, kSecReturnData, kSecUseKeychain, kSecValueData,
};
use security_framework_sys::keychain::SecKeychainOpen;
#[cfg(test)]
use security_framework_sys::keychain_item::SecItemDelete;
use security_framework_sys::keychain_item::{SecItemAdd, SecItemCopyMatching};

use super::{SecretStore, SecretStoreKind};

/// Optional override targeting an isolated file keychain path (for tests/CI).
pub const KEYCHAIN_PATH_ENV: &str = "INFOWORLD_KEYCHAIN_PATH";

const KEYCHAIN_SERVICE: &str = "com.inflow.desktop.secret-store";
const KEYCHAIN_ACCOUNT: &str = "kek-v1";
const KEK_LEN: usize = 32;
const ENVELOPE_VERSION: u8 = 0x01;
const MIN_ENVELOPE_LEN: usize = 1 + NONCE_LEN + 16;

#[allow(non_upper_case_globals)]
const errSecInteractionNotAllowed: OSStatus = -25308;

static KEK_CACHE: OnceLock<Mutex<Option<[u8; KEK_LEN]>>> = OnceLock::new();

enum OpaqueSecACLRef {}
type SecACLRef = *mut OpaqueSecACLRef;

#[link(name = "Security", kind = "framework")]
extern "C" {
    static kSecAttrAccess: CFStringRef;
    static kSecAttrAccessible: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
    static kSecACLAuthorizationPartitionID: CFStringRef;

    fn SecAccessCreate(
        descriptor: CFStringRef,
        trustedlist: CFArrayRef,
        accessRef: *mut SecAccessRef,
    ) -> OSStatus;

    fn SecAccessCopyACLList(accessRef: SecAccessRef, aclList: *mut CFArrayRef) -> OSStatus;

    fn SecACLCopyAuthorizations(acl: SecACLRef) -> CFArrayRef;

    fn SecACLCopyContents(
        acl: SecACLRef,
        applicationList: *mut CFArrayRef,
        description: *mut CFStringRef,
        promptSelector: *mut u16,
    ) -> OSStatus;

    fn SecACLSetContents(
        acl: SecACLRef,
        applicationList: CFArrayRef,
        description: CFStringRef,
        promptSelector: u16,
    ) -> OSStatus;
}

/// RAII guard for retained CoreFoundation / Security references returned via out-parameters.
struct CfOwned(CFTypeRef);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` came from a CoreFoundation Create/Copy API with +1 retain count.
            unsafe { CFRelease(self.0) };
        }
    }
}

struct KeychainSpec<'a> {
    service: &'a str,
    account: &'a str,
    cache: Option<&'static Mutex<Option<[u8; KEK_LEN]>>>,
}

impl KeychainSpec<'static> {
    fn production() -> Self {
        Self {
            service: KEYCHAIN_SERVICE,
            account: KEYCHAIN_ACCOUNT,
            cache: Some(KEK_CACHE.get_or_init(|| Mutex::new(None))),
        }
    }
}

/// macOS Keychain-backed envelope [`SecretStore`].
#[derive(Debug, Clone, Copy, Default)]
pub struct MacosKeychainSecretStore;

impl SecretStore for MacosKeychainSecretStore {
    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::MacosKeychainAead
    }

    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let spec = KeychainSpec::production();
        protect_with_spec(&spec, plaintext)
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let spec = KeychainSpec::production();
        unprotect_with_spec(&spec, ciphertext)
    }
}

fn secret_error(message: &str) -> IwError {
    IwError::new(ErrorCode::SecretStoreError, message)
}

fn keychain_status_error(message: &str, status: OSStatus) -> IwError {
    let detail_message = if status == errSecInteractionNotAllowed {
        "macOS Keychain access was denied because interaction is not allowed (keychain may be locked)"
    } else {
        message
    };
    secret_error(detail_message).with_detail("os_status", status)
}

fn protect_with_spec(spec: &KeychainSpec<'_>, plaintext: &[u8]) -> Result<Vec<u8>> {
    let kek = get_or_create_kek(spec)?;
    let key = make_aead_key(&kek)?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| secret_error("failed to generate random AEAD nonce"))?;

    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::empty(),
        &mut in_out,
    )
    .map_err(|_| secret_error("failed to seal secret payload"))?;

    let mut envelope = Vec::with_capacity(1 + NONCE_LEN + in_out.len());
    envelope.push(ENVELOPE_VERSION);
    envelope.extend_from_slice(&nonce_bytes);
    envelope.extend_from_slice(&in_out);
    Ok(envelope)
}

fn unprotect_with_spec(spec: &KeychainSpec<'_>, ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.len() < MIN_ENVELOPE_LEN {
        return Err(secret_error("macOS Keychain envelope payload is truncated"));
    }
    if ciphertext[0] != ENVELOPE_VERSION {
        return Err(secret_error(
            "unsupported macOS Keychain envelope payload version",
        ));
    }

    let kek = get_existing_kek(spec)?;
    let key = make_aead_key(&kek)?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&ciphertext[1..1 + NONCE_LEN]);
    let mut in_out = ciphertext[1 + NONCE_LEN..].to_vec();

    let plaintext = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::empty(),
            &mut in_out,
        )
        .map_err(|_| secret_error("failed to authenticate or decrypt secret payload"))?;

    Ok(plaintext.to_vec())
}

fn make_aead_key(kek: &[u8; KEK_LEN]) -> Result<LessSafeKey> {
    let unbound = UnboundKey::new(&AES_256_GCM, kek)
        .map_err(|_| secret_error("invalid AES-256-GCM key length"))?;
    Ok(LessSafeKey::new(unbound))
}

fn get_or_create_kek(spec: &KeychainSpec<'_>) -> Result<[u8; KEK_LEN]> {
    if let Some(cache) = spec.cache {
        let mut guard = cache
            .lock()
            .map_err(|_| secret_error("macOS Keychain KEK cache lock is poisoned"))?;
        if let Some(cached) = *guard {
            return Ok(cached);
        }
        let kek = load_or_create_kek_uncached(spec)?;
        *guard = Some(kek);
        return Ok(kek);
    }
    load_or_create_kek_uncached(spec)
}

fn get_existing_kek(spec: &KeychainSpec<'_>) -> Result<[u8; KEK_LEN]> {
    if let Some(cache) = spec.cache {
        let mut guard = cache
            .lock()
            .map_err(|_| secret_error("macOS Keychain KEK cache lock is poisoned"))?;
        if let Some(cached) = *guard {
            return Ok(cached);
        }
        let kek = read_kek_from_keychain(spec)?
            .ok_or_else(|| secret_error("macOS Keychain master key is not present"))?;
        *guard = Some(kek);
        return Ok(kek);
    }
    read_kek_from_keychain(spec)?
        .ok_or_else(|| secret_error("macOS Keychain master key is not present"))
}

fn load_or_create_kek_uncached(spec: &KeychainSpec<'_>) -> Result<[u8; KEK_LEN]> {
    if let Some(existing) = read_kek_from_keychain(spec)? {
        return Ok(existing);
    }

    let mut fresh = [0u8; KEK_LEN];
    SystemRandom::new()
        .fill(&mut fresh)
        .map_err(|_| secret_error("failed to generate macOS Keychain master key"))?;

    match add_kek_to_keychain(spec, &fresh) {
        Ok(()) => Ok(fresh),
        Err(AddOutcome::Duplicate) => read_kek_from_keychain(spec)?.ok_or_else(|| {
            secret_error("macOS Keychain reported duplicate KEK but item could not be loaded")
        }),
        Err(AddOutcome::Other(err)) => Err(err),
    }
}

enum AddOutcome {
    Duplicate,
    Other(IwError),
}

fn open_configured_keychain() -> Result<Option<CfOwned>> {
    let Some(raw) = std::env::var_os(KEYCHAIN_PATH_ENV) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    open_keychain_at_path(Path::new(&raw)).map(Some)
}

fn open_keychain_at_path(path: &Path) -> Result<CfOwned> {
    if !path.is_file() {
        return Err(secret_error(
            "configured macOS Keychain file does not exist",
        ));
    }
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| secret_error("configured macOS Keychain path contains a NUL byte"))?;

    let mut keychain_ref: SecKeychainRef = ptr::null_mut();
    // SAFETY: `c_path` is a valid NUL-terminated path and `keychain_ref` receives +1 ref on success.
    let status = unsafe { SecKeychainOpen(c_path.as_ptr(), &mut keychain_ref) };
    let owned = CfOwned(keychain_ref as CFTypeRef);
    if status != errSecSuccess || owned.0.is_null() {
        return Err(keychain_status_error(
            "failed to open configured macOS Keychain",
            status,
        ));
    }
    Ok(owned)
}

fn append_keychain_search_list(
    configured_keychain: &Option<CfOwned>,
    pairs: &mut Vec<(CFType, CFType)>,
) {
    if let Some(ref kc) = configured_keychain {
        // SAFETY: `kc.0` is a valid `SecKeychainRef` and `kSecMatchSearchList` is a static CFStringRef.
        unsafe {
            let list = CFArray::<CFType>::from_CFTypes(&[CFType::wrap_under_get_rule(kc.0)]);
            pairs.push((
                CFString::wrap_under_get_rule(kSecMatchSearchList).as_CFType(),
                list.as_CFType(),
            ));
        }
    }
}

fn read_kek_from_keychain(spec: &KeychainSpec<'_>) -> Result<Option<[u8; KEK_LEN]>> {
    let configured_keychain = open_configured_keychain()?;
    // SAFETY: Apple framework constant CFStringRefs are valid static references for process lifetime.
    let mut pairs = unsafe {
        vec![
            (
                CFString::wrap_under_get_rule(kSecClass).as_CFType(),
                CFString::wrap_under_get_rule(kSecClassGenericPassword).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrService).as_CFType(),
                CFString::new(spec.service).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrAccount).as_CFType(),
                CFString::new(spec.account).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecReturnData).as_CFType(),
                CFBoolean::true_value().as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecMatchLimit).as_CFType(),
                CFString::wrap_under_get_rule(kSecMatchLimitOne).as_CFType(),
            ),
        ]
    };
    append_keychain_search_list(&configured_keychain, &mut pairs);
    let query = CFDictionary::<CFType, CFType>::from_CFType_pairs(&pairs);

    let mut result: CFTypeRef = ptr::null();
    // SAFETY: `query` is a valid CFDictionaryRef and `result` receives a retained CFTypeRef on success.
    let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
    let owned_result = CfOwned(result);

    if status == errSecItemNotFound {
        return Ok(None);
    }
    if status != errSecSuccess {
        return Err(keychain_status_error(
            "failed to query master key from macOS Keychain",
            status,
        ));
    }
    if owned_result.0.is_null() {
        return Err(secret_error(
            "macOS Keychain returned empty data when reading master key",
        ));
    }

    // SAFETY: `owned_result.0` is non-null; `CFDataGetTypeID` verifies its concrete CF type before wrapping.
    let is_data = unsafe { CFGetTypeID(owned_result.0) == CFDataGetTypeID() };
    if !is_data {
        return Err(secret_error(
            "macOS Keychain returned an unexpected object type for master key",
        ));
    }

    // SAFETY: TypeID matched `CFDataGetTypeID`; `wrap_under_get_rule` borrows while `owned_result` owns.
    let data = unsafe { CFData::wrap_under_get_rule(owned_result.0 as CFDataRef) };
    let bytes = data.bytes();
    if bytes.len() != KEK_LEN {
        return Err(secret_error("macOS Keychain master key has invalid length")
            .with_detail("actual_bytes", bytes.len()));
    }

    let mut kek = [0u8; KEK_LEN];
    kek.copy_from_slice(bytes);
    Ok(Some(kek))
}

fn add_kek_to_keychain(
    spec: &KeychainSpec<'_>,
    kek: &[u8; KEK_LEN],
) -> std::result::Result<(), AddOutcome> {
    let configured_keychain = open_configured_keychain().map_err(AddOutcome::Other)?;
    let access = build_keychain_access(spec.service).map_err(AddOutcome::Other)?;
    // SAFETY: Apple framework constant CFStringRefs are valid static references; `access.0` is retained.
    let mut pairs = unsafe {
        vec![
            (
                CFString::wrap_under_get_rule(kSecClass).as_CFType(),
                CFString::wrap_under_get_rule(kSecClassGenericPassword).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrService).as_CFType(),
                CFString::new(spec.service).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrAccount).as_CFType(),
                CFString::new(spec.account).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrAccessible).as_CFType(),
                CFString::wrap_under_get_rule(kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
                    .as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrAccess).as_CFType(),
                CFType::wrap_under_get_rule(access.0),
            ),
            (
                CFString::wrap_under_get_rule(kSecValueData).as_CFType(),
                CFData::from_buffer(kek).as_CFType(),
            ),
        ]
    };
    if let Some(ref kc) = configured_keychain {
        // SAFETY: `kc.0` is a valid `SecKeychainRef` and `kSecUseKeychain` is a static CFStringRef.
        unsafe {
            pairs.push((
                CFString::wrap_under_get_rule(kSecUseKeychain).as_CFType(),
                CFType::wrap_under_get_rule(kc.0),
            ));
        }
    }
    let attrs: CFDictionary<CFType, CFType> = CFDictionary::from_CFType_pairs(&pairs);

    // SAFETY: `attrs` is a valid CFDictionaryRef containing Keychain item attributes.
    let status = unsafe { SecItemAdd(attrs.as_concrete_TypeRef(), ptr::null_mut()) };
    if status == errSecSuccess {
        return Ok(());
    }
    if status == errSecDuplicateItem {
        return Err(AddOutcome::Duplicate);
    }
    Err(AddOutcome::Other(keychain_status_error(
        "failed to create master key in macOS Keychain",
        status,
    )))
}

/// Create a `SecAccessRef` whose standard ACLs omit per-executable CDHash pinning
/// while leaving `kSecACLAuthorizationPartitionID` intact so ad-hoc rebuilds and
/// CLI/desktop sharing work once the user's login keychain is unlocked.
fn build_keychain_access(description: &str) -> Result<CfOwned> {
    let desc = CFString::new(description);
    let mut access_ref: SecAccessRef = ptr::null_mut();

    // SAFETY: `desc` is valid, `trustedlist` may be null per `SecAccessCreate`, `access_ref` receives +1 ref.
    let create_status =
        unsafe { SecAccessCreate(desc.as_concrete_TypeRef(), ptr::null(), &mut access_ref) };
    let access = CfOwned(access_ref as CFTypeRef);
    if create_status != errSecSuccess || access.0.is_null() {
        return Err(keychain_status_error(
            "failed to create macOS Keychain access descriptor",
            create_status,
        ));
    }

    let mut acl_list_ref: CFArrayRef = ptr::null();
    // SAFETY: `access.0` is a valid `SecAccessRef`; `acl_list_ref` receives a retained `CFArrayRef`.
    let copy_status = unsafe { SecAccessCopyACLList(access.0 as SecAccessRef, &mut acl_list_ref) };
    let acl_list = CfOwned(acl_list_ref as CFTypeRef);
    if copy_status != errSecSuccess || acl_list.0.is_null() {
        return Err(keychain_status_error(
            "failed to inspect macOS Keychain ACL list",
            copy_status,
        ));
    }

    // SAFETY: `acl_list_ref` is a valid `CFArrayRef` containing `SecACLRef` elements.
    let count = unsafe { CFArrayGetCount(acl_list_ref) };
    for idx in 0..count {
        // SAFETY: `idx` is within `0..count`.
        let acl = unsafe { CFArrayGetValueAtIndex(acl_list_ref, idx) as SecACLRef };
        if acl.is_null() || acl_has_partition_id(acl) {
            continue;
        }
        relax_acl_trusted_applications(acl, &desc)?;
    }

    Ok(access)
}

fn acl_has_partition_id(acl: SecACLRef) -> bool {
    // SAFETY: `acl` is a valid `SecACLRef`; returned CFArrayRef is owned by caller (+1).
    let auths_ref = unsafe { SecACLCopyAuthorizations(acl) };
    let auths = CfOwned(auths_ref as CFTypeRef);
    if auths.0.is_null() {
        return false;
    }

    // SAFETY: `auths_ref` is non-null CFArrayRef; `kSecACLAuthorizationPartitionID` is static CFStringRef.
    unsafe {
        let count = CFArrayGetCount(auths_ref);
        for idx in 0..count {
            let item = CFArrayGetValueAtIndex(auths_ref, idx);
            if !item.is_null() && CFEqual(item, kSecACLAuthorizationPartitionID as CFTypeRef) != 0 {
                return true;
            }
        }
    }
    false
}

fn relax_acl_trusted_applications(acl: SecACLRef, fallback_desc: &CFString) -> Result<()> {
    let mut app_list: CFArrayRef = ptr::null();
    let mut desc: CFStringRef = ptr::null();
    let mut prompt: u16 = 0;

    // SAFETY: `acl` is valid; out pointers receive retained references or valid prompt value.
    let copy_status = unsafe { SecACLCopyContents(acl, &mut app_list, &mut desc, &mut prompt) };
    let _owned_apps = CfOwned(app_list as CFTypeRef);
    let _owned_desc = CfOwned(desc as CFTypeRef);
    if copy_status != errSecSuccess {
        return Err(keychain_status_error(
            "failed to copy macOS Keychain ACL contents",
            copy_status,
        ));
    }

    let effective_desc = if desc.is_null() {
        fallback_desc.as_concrete_TypeRef()
    } else {
        desc
    };
    // SAFETY: `applicationList = NULL` permits local unlocked keychain access without per-CDHash prompt.
    let set_status = unsafe { SecACLSetContents(acl, ptr::null(), effective_desc, 0) };
    if set_status != errSecSuccess {
        return Err(keychain_status_error(
            "failed to update macOS Keychain ACL trusted applications",
            set_status,
        ));
    }
    Ok(())
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
}

/// Query macOS's ordered preferred UI languages via `CFLocaleCopyPreferredLanguages`.
pub(crate) fn preferred_ui_languages() -> Vec<String> {
    // SAFETY: CoreFoundation returns a +1 retained `CFArrayRef` of `CFStringRef`,
    // or NULL on allocation failure. `CfOwned` releases it on exit.
    let raw_array = unsafe { CFLocaleCopyPreferredLanguages() };
    if raw_array.is_null() {
        return Vec::new();
    }
    let _guard = CfOwned(raw_array.cast());
    // SAFETY: `raw_array` is a valid non-null `CFArrayRef`.
    let count = unsafe { CFArrayGetCount(raw_array) };
    if count <= 0 {
        return Vec::new();
    }
    // SAFETY: `CFStringGetTypeID` has no preconditions.
    let string_type_id = unsafe { CFStringGetTypeID() };
    let mut out = Vec::new();
    for index in 0..count {
        // SAFETY: `0 <= index < count`.
        let elem = unsafe { CFArrayGetValueAtIndex(raw_array, index) };
        if elem.is_null() {
            continue;
        }
        // SAFETY: `elem` is a borrowed non-null CF object inside `raw_array`.
        if unsafe { CFGetTypeID(elem) } != string_type_id {
            continue;
        }
        // SAFETY: Type id checked above; `wrap_under_get_rule` retains/releases cleanly.
        let value = unsafe { CFString::wrap_under_get_rule(elem as CFStringRef) }.to_string();
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
    out
}

#[cfg(test)]
fn delete_keychain_item(spec: &KeychainSpec<'_>) {
    let configured_keychain = match open_configured_keychain() {
        Ok(kc) => kc,
        Err(_) => return,
    };
    // SAFETY: Apple framework constant CFStringRefs are valid static references.
    let mut pairs = unsafe {
        vec![
            (
                CFString::wrap_under_get_rule(kSecClass).as_CFType(),
                CFString::wrap_under_get_rule(kSecClassGenericPassword).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrService).as_CFType(),
                CFString::new(spec.service).as_CFType(),
            ),
            (
                CFString::wrap_under_get_rule(kSecAttrAccount).as_CFType(),
                CFString::new(spec.account).as_CFType(),
            ),
        ]
    };
    append_keychain_search_list(&configured_keychain, &mut pairs);
    let query = CFDictionary::<CFType, CFType>::from_CFType_pairs(&pairs);
    // SAFETY: `query` is a valid CFDictionaryRef targeting the ephemeral test entry.
    let _ = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_service(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after epoch")
            .as_nanos();
        format!(
            "com.inflow.desktop.secret-store.test.{label}.{}.{nanos}",
            std::process::id()
        )
    }

    #[test]
    fn ephemeral_keychain_kek_round_trips_across_uncached_reads() {
        let service = unique_service("roundtrip");
        let spec = KeychainSpec {
            service: &service,
            account: "test-kek",
            cache: None,
        };
        delete_keychain_item(&spec);

        let plaintext = b"sk-test-macos-keychain-aead-value";
        let envelope = protect_with_spec(&spec, plaintext).expect("protect succeeds");
        assert_eq!(envelope.first().copied(), Some(ENVELOPE_VERSION));
        assert!(envelope.len() >= MIN_ENVELOPE_LEN + plaintext.len());
        assert_ne!(&envelope[..], plaintext);

        // Fresh uncached read hits Keychain directly to verify KEK persistence and ACL.
        let decrypted = unprotect_with_spec(&spec, &envelope).expect("unprotect succeeds");
        assert_eq!(decrypted, plaintext);

        // Second protect produces a distinct random nonce / ciphertext.
        let envelope_two = protect_with_spec(&spec, plaintext).expect("second protect succeeds");
        assert_ne!(envelope, envelope_two);
        assert_eq!(
            unprotect_with_spec(&spec, &envelope_two).expect("decrypt second envelope"),
            plaintext
        );

        delete_keychain_item(&spec);
    }

    #[test]
    fn rejects_tampered_version_and_truncated_envelopes() {
        let service = unique_service("tamper");
        let spec = KeychainSpec {
            service: &service,
            account: "test-kek",
            cache: None,
        };
        delete_keychain_item(&spec);

        let mut envelope = protect_with_spec(&spec, b"secret-payload").expect("protect succeeds");
        let last = envelope.len() - 1;
        envelope[last] ^= 0xff;
        assert_eq!(
            unprotect_with_spec(&spec, &envelope)
                .expect_err("tampered tag fails")
                .code(),
            ErrorCode::SecretStoreError
        );

        envelope[last] ^= 0xff;
        envelope[0] = 0x02;
        assert_eq!(
            unprotect_with_spec(&spec, &envelope)
                .expect_err("wrong version fails")
                .code(),
            ErrorCode::SecretStoreError
        );

        assert_eq!(
            unprotect_with_spec(&spec, &[ENVELOPE_VERSION; 8])
                .expect_err("truncated payload fails")
                .code(),
            ErrorCode::SecretStoreError
        );

        delete_keychain_item(&spec);
    }

    #[test]
    fn open_keychain_at_path_fails_closed_for_missing_file() {
        let missing = std::env::temp_dir().join(format!(
            "inflow-missing-keychain-{}.keychain-db",
            std::process::id()
        ));
        let err = match open_keychain_at_path(&missing) {
            Ok(_) => panic!("missing keychain file must fail closed"),
            Err(err) => err,
        };
        assert_eq!(err.code(), ErrorCode::SecretStoreError);
    }
}

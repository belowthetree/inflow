//! Windows implementation of the platform traits (M1, task A4).
//!
//! * [`DpapiSecretStore`] wraps DPAPI in `CurrentUser` scope
//!   (`CryptProtectData`/`CryptUnprotectData` with `CRYPTPROTECT_UI_FORBIDDEN`):
//!   a payload can only be decrypted by the same Windows user on the same
//!   machine, and no UI prompt can be triggered from a background worker.
//! * [`WindowsDirAcl`] applies the same SDDL as the legacy `runtime/acl.py`:
//!   `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;<user SID>)` for a directory and
//!   `D:P(A;;FA;;;SY)(A;;FA;;;<user SID>)` for a single secret-bearing file.
//!   `D:P` is a protected DACL (stop inheriting from the parent), `OICI` makes
//!   the directory entries inheritable so files created later are private too.
//!
//! The current user's SID always comes from the process token
//! (`OpenProcessToken` + `GetTokenInformation(TokenUser)` + `ConvertSidToStringSidW`),
//! never from a user-name string, so a renamed account cannot change the result.
//! Every ACL is read back after being applied: the call reports success only
//! when the observable DACL is exactly SYSTEM plus the current user.

use std::ffi::c_void;
use std::mem::offset_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use inflow_domain::{ErrorCode, IwError, Result};
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Globalization::{
    GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::Security::{
    GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
    TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
    OBJECT_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{AclOutcome, DirAcl, SecretStore, SecretStoreKind};

/// Well-known SID of `NT AUTHORITY\SYSTEM`; SYSTEM always keeps full control so
/// backup/restore and antivirus keep working.
const SYSTEM_SID: &str = "S-1-5-18";

// ACE type and flag values, from `winnt.h`. The `windows` crate models these as
// typed wrappers around `u32`, while `ACE_HEADER` stores plain `u8` fields, so
// the raw values are used directly here (the legacy `runtime/acl.py` did too).
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const OBJECT_INHERIT_ACE: u8 = 0x01;
const CONTAINER_INHERIT_ACE: u8 = 0x02;
const INHERIT_ONLY_ACE: u8 = 0x08;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn acl_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::RuntimeAclError, message)
}

fn secret_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::SecretStoreError, message)
}

// ---------------------------------------------------------------------------
// RAII helpers for Win32 allocations
// ---------------------------------------------------------------------------

/// Closes a process token when it goes out of scope.
struct TokenHandle(HANDLE);

impl Drop for TokenHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Frees a security descriptor produced by `GetNamedSecurityInfoW` or by
/// `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

impl Drop for SecurityDescriptorGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
        }
    }
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn wide_string(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Token / SID helpers
// ---------------------------------------------------------------------------

/// The current process user's SID in string form (for example
/// `S-1-5-21-…-1001`).
///
/// Exposed for diagnostics and tests; the ACL implementation uses it
/// internally. Fails with `runtime_acl_error` when the token cannot be queried,
/// because guessing an identity here would weaken the DACL.
pub fn current_user_sid() -> Result<String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .map_err(|_| acl_error("cannot identify the current Windows user"))?;
    let token = TokenHandle(token);

    // First call sizes the buffer and always fails with ERROR_INSUFFICIENT_BUFFER.
    let mut size = 0u32;
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut size) };
    if size == 0 {
        return Err(acl_error("cannot identify the current Windows user"));
    }

    let mut buffer = vec![0u8; size as usize];
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )
    }
    .map_err(|_| acl_error("cannot identify the current Windows user"))?;

    // `TOKEN_USER` holds a pointer, so the byte buffer is not guaranteed to be
    // pointer-aligned; read it unaligned instead of casting a reference.
    let user: TOKEN_USER = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast()) };
    sid_to_string(user.User.Sid)
}

fn sid_to_string(sid: PSID) -> Result<String> {
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut text) }
        .map_err(|_| acl_error("cannot identify a Windows security identifier"))?;
    let rendered = unsafe { text.to_string() }
        .map_err(|_| acl_error("cannot identify a Windows security identifier"));
    let _ = unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    rendered
}

// ---------------------------------------------------------------------------
// DACL application and inspection
// ---------------------------------------------------------------------------

/// The ACEs of an effective DACL, summarised the same way `runtime/acl.py` did.
struct AclSummary {
    protected: bool,
    allowed: Vec<String>,
    inheritable: Vec<String>,
    denied: Vec<String>,
}

fn same_sids(values: &[String], expected: &[&str]) -> bool {
    values.len() == expected.len()
        && expected
            .iter()
            .all(|sid| values.iter().any(|value| value == sid))
}

/// Build a self-relative descriptor from `sddl` and write its DACL onto `path`
/// as a protected DACL.
fn apply_dacl(path: &Path, sddl: &str, description: &str) -> Result<()> {
    let path_wide = wide_path(path);
    let sddl_wide = wide_string(sddl);

    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_wide.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(|_| {
        acl_error(format!(
            "cannot build the private {description} permissions"
        ))
    })?;
    if descriptor.is_invalid() {
        return Err(acl_error(format!(
            "cannot build the private {description} permissions"
        )));
    }
    let descriptor = SecurityDescriptorGuard(descriptor);

    let mut present = BOOL::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut defaulted = BOOL::default();
    unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted) }
        .map_err(|_| {
            acl_error(format!(
                "cannot build the private {description} permissions"
            ))
        })?;
    if !present.as_bool() || dacl.is_null() {
        return Err(acl_error(format!(
            "cannot build the private {description} permissions"
        )));
    }

    // `PROTECTED_DACL_SECURITY_INFORMATION` makes the kernel clear
    // SE_DACL_AUTO_INHERITED and mark the DACL protected, matching `D:P` in the
    // SDDL and the legacy `SetFileSecurityW` behaviour.
    let information = OBJECT_SECURITY_INFORMATION(
        DACL_SECURITY_INFORMATION.0 | PROTECTED_DACL_SECURITY_INFORMATION.0,
    );
    let status = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(path_wide.as_ptr()),
            SE_FILE_OBJECT,
            information,
            None,
            None,
            Some(dacl),
            None,
        )
    };
    if status.is_err() {
        return Err(acl_error(format!(
            "cannot restrict the {description} to the current user"
        )));
    }
    Ok(())
}

fn read_acl(path: &Path) -> Result<AclSummary> {
    let path_wide = wide_path(path);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            &mut descriptor,
        )
    };
    if status.is_err() || descriptor.is_invalid() {
        return Err(acl_error("cannot read the permissions"));
    }
    let descriptor = SecurityDescriptorGuard(descriptor);

    let mut control = 0u16;
    let mut revision = 0u32;
    unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) }
        .map_err(|_| acl_error("cannot inspect the permissions"))?;
    let protected = control & SE_DACL_PROTECTED.0 != 0;

    let mut summary = AclSummary {
        protected,
        allowed: Vec::new(),
        inheritable: Vec::new(),
        denied: Vec::new(),
    };
    if dacl.is_null() {
        return Ok(summary);
    }

    let ace_count = unsafe { (*dacl).AceCount };
    for index in 0..u32::from(ace_count) {
        let mut ace: *mut c_void = std::ptr::null_mut();
        unsafe { GetAce(dacl, index, &mut ace) }
            .map_err(|_| acl_error("cannot inspect the permissions"))?;
        if ace.is_null() {
            continue;
        }
        let header = unsafe { std::ptr::read_unaligned(ace.cast::<ACE_HEADER>()) };
        // Only plain allow/deny ACEs are produced by the two SDDL templates in
        // this module; object ACEs would need a different SID offset.
        let sid = unsafe {
            PSID(
                ace.cast::<u8>()
                    .add(offset_of!(ACCESS_ALLOWED_ACE, SidStart))
                    .cast::<c_void>(),
            )
        };
        if header.AceType == ACCESS_ALLOWED_ACE_TYPE {
            let sid = sid_to_string(sid)?;
            if header.AceFlags & OBJECT_INHERIT_ACE != 0
                && header.AceFlags & CONTAINER_INHERIT_ACE != 0
                && header.AceFlags & INHERIT_ONLY_ACE == 0
            {
                summary.inheritable.push(sid.clone());
            }
            summary.allowed.push(sid);
        } else if header.AceType == ACCESS_DENIED_ACE_TYPE {
            summary.denied.push(sid_to_string(sid)?);
        }
    }
    Ok(summary)
}

/// Render the effective DACL of `path` as SDDL (`D:P(A;OICI;FA;;;SY)…`).
fn render_sddl(path: &Path) -> Result<String> {
    let path_wide = wide_path(path);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(path_wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
    };
    if status.is_err() || descriptor.is_invalid() {
        return Err(acl_error("cannot read the permissions"));
    }
    let descriptor = SecurityDescriptorGuard(descriptor);

    let mut text = PWSTR::null();
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )
    }
    .map_err(|_| acl_error("cannot render the permissions"))?;
    let rendered =
        unsafe { text.to_string() }.map_err(|_| acl_error("cannot render the permissions"));
    let _ = unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    rendered
}

fn apply_and_verify(
    path: &Path,
    sddl: &str,
    description: &str,
    require_inheritable: bool,
    user_sid: &str,
) -> Result<AclOutcome> {
    apply_dacl(path, sddl, description)?;
    let acl = read_acl(path)?;
    let expected = [SYSTEM_SID, user_sid];
    let inheritable_ok = if require_inheritable {
        same_sids(&acl.inheritable, &expected)
    } else {
        acl.inheritable.is_empty()
    };
    if !acl.protected
        || !same_sids(&acl.allowed, &expected)
        || !inheritable_ok
        || !acl.denied.is_empty()
    {
        return Err(acl_error(format!(
            "cannot verify the {description} permissions"
        )));
    }
    Ok(AclOutcome::Hardened)
}

// ---------------------------------------------------------------------------
// DirAcl
// ---------------------------------------------------------------------------

/// Windows SDDL implementation of [`DirAcl`].
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsDirAcl;

impl DirAcl for WindowsDirAcl {
    fn harden_dir(&self, dir: &Path) -> Result<AclOutcome> {
        let user_sid = current_user_sid()?;
        let sddl = format!("D:P(A;OICI;FA;;;{SYSTEM_SID})(A;OICI;FA;;;{user_sid})");
        apply_and_verify(dir, &sddl, "data directory", true, &user_sid)
    }

    fn restrict_file(&self, file: &Path) -> Result<AclOutcome> {
        let user_sid = current_user_sid()?;
        // No `OICI` here: a credential file must not pass any entry on to a
        // child object, and the legacy code asserted `inheritable_sids == ()`.
        let sddl = format!("D:P(A;;FA;;;{SYSTEM_SID})(A;;FA;;;{user_sid})");
        apply_and_verify(file, &sddl, "secret file", false, &user_sid)
    }

    fn current_sddl(&self, path: &Path) -> Result<Option<String>> {
        Ok(render_sddl(path).ok())
    }
}

// ---------------------------------------------------------------------------
// DPAPI secret store
// ---------------------------------------------------------------------------

/// DPAPI `CurrentUser` implementation of [`SecretStore`].
#[derive(Debug, Clone, Copy, Default)]
pub struct DpapiSecretStore;

impl SecretStore for DpapiSecretStore {
    fn kind(&self) -> SecretStoreKind {
        SecretStoreKind::DpapiCurrentUser
    }

    fn protect(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let input = input_blob(plaintext);
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &input,
                w!("inflow model credential"),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|_| secret_error("cannot protect the model credential"))?;
        Ok(take_blob(&mut output))
    }

    fn unprotect(&self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        if ciphertext.is_empty() {
            return Err(secret_error("cannot decrypt the model credential"));
        }
        let input = input_blob(ciphertext);
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|_| secret_error("cannot decrypt the model credential"))?;
        Ok(take_blob(&mut output))
    }
}

fn input_blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        // DPAPI only reads the input; the cast keeps the Win32 struct shape.
        pbData: data.as_ptr().cast_mut(),
    }
}

/// Copy a DPAPI output blob into a `Vec` and free the native allocation.
fn take_blob(output: &mut CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = if output.pbData.is_null() || output.cbData == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(output.pbData.cast_const(), output.cbData as usize) }
            .to_vec()
    };
    if !output.pbData.is_null() {
        let _ = unsafe { LocalFree(Some(HLOCAL(output.pbData.cast()))) };
    }
    output.pbData = std::ptr::null_mut();
    output.cbData = 0;
    bytes
}

/// Fixed `LOCALE_NAME_MAX_LENGTH` constant from `winnt.h`.
const LOCALE_NAME_MAX_LEN: usize = 85;
/// Hard ceiling on the `GetUserPreferredUILanguages` UTF-16 buffer (32 KiB).
const MAX_UI_LANGUAGES_UTF16_LEN: usize = 16 * 1024;

/// Query the current Windows user's ordered display languages.
///
/// Uses `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME)` so an English Windows
/// install with a Chinese regional format still reports English first; falls
/// back to `GetUserDefaultLocaleName` when the preferred list is unavailable.
pub(crate) fn preferred_ui_languages() -> Vec<String> {
    let mut num_languages: u32 = 0;
    let mut buffer_len: u32 = 0;
    // SAFETY: Passing `None` for the buffer queries the required UTF-16 length.
    let sized = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut num_languages, None, &mut buffer_len)
    };
    if sized.is_ok() && buffer_len > 0 {
        let len = (buffer_len as usize).min(MAX_UI_LANGUAGES_UTF16_LEN);
        let mut buffer = vec![0u16; len];
        let mut actual_len = u32::try_from(len).unwrap_or(u32::MAX);
        // SAFETY: `buffer` is valid and writable for `actual_len` UTF-16 units.
        let filled = unsafe {
            GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut num_languages,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut actual_len,
            )
        };
        if filled.is_ok() {
            let parsed = super::parse_double_nul_utf16(&buffer);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    let mut fallback = [0u16; LOCALE_NAME_MAX_LEN];
    // SAFETY: `fallback` has exact length `LOCALE_NAME_MAX_LENGTH`.
    let written = unsafe { GetUserDefaultLocaleName(&mut fallback) };
    if written > 1 {
        let end = (written as usize).saturating_sub(1).min(fallback.len());
        let name = String::from_utf16_lossy(&fallback[..end]);
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return vec![trimmed.to_owned()];
        }
    }
    Vec::new()
}

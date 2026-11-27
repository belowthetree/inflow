"""Restrict the core runtime directory to the current Windows user.

``runtime/core.json`` carries the bearer token for every IPC request.  The
directory that contains it must therefore never be readable by other local
users, regardless of where the user asked the core to keep its data.  A
private data directory (``%LOCALAPPDATA%``) already has that property, but the
runtime directory may be created inside an arbitrary folder; this module makes
the restriction explicit instead of relying on the parent directory's ACL.

The resident core is Windows-only.  Loading this module on another platform
must not fail (tooling may import the package there), so the Windows API
bindings are created only on Windows and every public function is a no-op
elsewhere.
"""

from __future__ import annotations

import ctypes
import os
from ctypes import wintypes
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..ipc.errors import CoreIPCError
from .paths import runtime_directory

__all__ = [
    "DirectoryAcl",
    "read_directory_acl",
    "restrict_file_to_current_user",
    "secure_runtime_directory",
]

_IS_WINDOWS = os.name == "nt"

_SYSTEM_SID = "S-1-5-18"
_TOKEN_QUERY = 0x0008
_TOKEN_USER = 1
_SDDL_REVISION_1 = 1
_DACL_SECURITY_INFORMATION = 0x00000004
_SE_FILE_OBJECT = 1
_SE_DACL_PROTECTED = 0x00001000
_SE_SELF_RELATIVE = 0x8000
_ACCESS_ALLOWED_ACE_TYPE = 0
_ACCESS_DENIED_ACE_TYPE = 1
_ACL_SIZE_INFORMATION_CLASS = 1
_OBJECT_INHERIT_ACE = 0x01
_CONTAINER_INHERIT_ACE = 0x02
_INHERIT_ONLY_ACE = 0x08


class _SidAndAttributes(ctypes.Structure):
    _fields_ = [
        ("Sid", ctypes.c_void_p),
        ("Attributes", wintypes.DWORD),
    ]


class _TokenUser(ctypes.Structure):
    _fields_ = [("User", _SidAndAttributes)]


class _AceHeader(ctypes.Structure):
    _fields_ = [
        ("AceType", ctypes.c_ubyte),
        ("AceFlags", ctypes.c_ubyte),
        ("AceSize", wintypes.WORD),
    ]


class _AccessAllowedAce(ctypes.Structure):
    _fields_ = [
        ("Header", _AceHeader),
        ("Mask", wintypes.DWORD),
        ("SidStart", wintypes.DWORD),
    ]


class _AclSizeInformation(ctypes.Structure):
    _fields_ = [
        ("AceCount", wintypes.DWORD),
        ("AclBytesInUse", wintypes.DWORD),
        ("AclBytesFree", wintypes.DWORD),
    ]


@dataclass(frozen=True, slots=True)
class DirectoryAcl:
    """Observable effective DACL summary used for verification and tests."""

    protected: bool
    allowed_sids: tuple[str, ...]
    inheritable_sids: tuple[str, ...]
    denied_sids: tuple[str, ...]


_kernel32: Any = None
_advapi32: Any = None

if _IS_WINDOWS:  # pragma: no branch - platform switch
    _kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)

    _advapi32.OpenProcessToken.argtypes = (
        wintypes.HANDLE,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.HANDLE),
    )
    _advapi32.OpenProcessToken.restype = wintypes.BOOL
    _advapi32.GetTokenInformation.argtypes = (
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
    )
    _advapi32.GetTokenInformation.restype = wintypes.BOOL
    _advapi32.ConvertSidToStringSidW.argtypes = (
        ctypes.c_void_p,
        ctypes.POINTER(wintypes.LPWSTR),
    )
    _advapi32.ConvertSidToStringSidW.restype = wintypes.BOOL
    _advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = (
        wintypes.LPCWSTR,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(wintypes.ULONG),
    )
    _advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW.restype = (
        wintypes.BOOL
    )
    _advapi32.SetFileSecurityW.argtypes = (
        wintypes.LPCWSTR,
        wintypes.DWORD,
        ctypes.c_void_p,
    )
    _advapi32.SetFileSecurityW.restype = wintypes.BOOL
    _advapi32.GetNamedSecurityInfoW.argtypes = (
        wintypes.LPWSTR,
        ctypes.c_int,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
        ctypes.POINTER(ctypes.c_void_p),
    )
    _advapi32.GetNamedSecurityInfoW.restype = wintypes.DWORD
    _advapi32.GetAclInformation.argtypes = (
        ctypes.c_void_p,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.c_int,
    )
    _advapi32.GetAclInformation.restype = wintypes.BOOL
    _advapi32.GetAce.argtypes = (
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.c_void_p),
    )
    _advapi32.GetAce.restype = wintypes.BOOL

    _kernel32.GetCurrentProcess.restype = wintypes.HANDLE
    _kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    _kernel32.CloseHandle.restype = wintypes.BOOL
    _kernel32.LocalFree.argtypes = (wintypes.HLOCAL,)
    _kernel32.LocalFree.restype = wintypes.HLOCAL


def secure_runtime_directory(data_dir: str | Path) -> Path:
    """Create and restrict ``<data_dir>/runtime`` to the current user.

    Raises :class:`CoreIPCError` with ``runtime_acl_error`` when the directory
    cannot be protected, so the core never publishes a token into a directory
    other local users could read.
    """

    directory = runtime_directory(data_dir)
    try:
        directory.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        raise CoreIPCError(
            "cannot create the core runtime directory",
            code="runtime_acl_error",
        ) from exc

    if not _IS_WINDOWS:  # pragma: no cover - the core is Windows-only
        return directory

    user_sid = _current_user_sid()
    _apply_private_dacl(directory, user_sid)

    acl = _read_directory_acl(directory)
    expected = {_SYSTEM_SID, user_sid}
    if not acl.protected or set(acl.allowed_sids) != expected:
        raise CoreIPCError(
            "cannot restrict the core runtime directory to the current user",
            code="runtime_acl_error",
        )
    if acl.denied_sids:
        # The private DACL is replaced wholesale; a deny ACE here would mean an
        # unexpected policy object (for example a parent-inherited deny) and
        # must not be treated as a successful restriction.
        raise CoreIPCError(
            "the core runtime directory has an unexpected deny entry",
            code="runtime_acl_error",
        )
    return directory


def read_directory_acl(path: str | Path) -> DirectoryAcl:
    """Read the effective DACL summary for diagnostics and tests."""

    return _read_directory_acl(Path(path))


def restrict_file_to_current_user(path: str | Path) -> Path:
    """Restrict a secret-bearing file to the current user and SYSTEM.

    Windows uses a protected DACL with no inherited or inheritable entries.
    Other platforms use mode ``0600``.  Failure is explicit so a caller cannot
    mistake an inherited, broadly readable file for a protected secret store.
    """

    target = Path(path)
    if not _IS_WINDOWS:
        try:
            os.chmod(target, 0o600)
        except OSError as exc:
            raise CoreIPCError(
                "cannot restrict secret file permissions",
                code="runtime_acl_error",
            ) from exc
        return target

    user_sid = _current_user_sid()
    # D:P     protected DACL: do not inherit parent entries
    # A;;FA   full control on this file only (no child-inheritance flags)
    sddl = f"D:P(A;;FA;;;SY)(A;;FA;;;{user_sid})"
    descriptor = ctypes.c_void_p()
    size = wintypes.ULONG(0)
    if not _advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl,
        _SDDL_REVISION_1,
        ctypes.byref(descriptor),
        ctypes.byref(size),
    ):
        raise CoreIPCError(
            "cannot build secret file permissions",
            code="runtime_acl_error",
        )
    try:
        if not _advapi32.SetFileSecurityW(
            str(target), _DACL_SECURITY_INFORMATION, descriptor
        ):
            raise CoreIPCError(
                "cannot restrict secret file permissions",
                code="runtime_acl_error",
            )
    finally:
        _kernel32.LocalFree(descriptor)

    acl = _read_directory_acl(target)
    if (
        not acl.protected
        or set(acl.allowed_sids) != {_SYSTEM_SID, user_sid}
        or acl.inheritable_sids
        or acl.denied_sids
    ):
        raise CoreIPCError(
            "cannot verify secret file permissions",
            code="runtime_acl_error",
        )
    return target


def _read_directory_acl(path: Path) -> DirectoryAcl:
    if not _IS_WINDOWS:  # pragma: no cover - Windows-only core platform
        return DirectoryAcl(False, (), (), ())

    owner = ctypes.c_void_p()
    group = ctypes.c_void_p()
    dacl = ctypes.c_void_p()
    sacl = ctypes.c_void_p()
    descriptor = ctypes.c_void_p()
    result = _advapi32.GetNamedSecurityInfoW(
        str(path),
        _SE_FILE_OBJECT,
        _DACL_SECURITY_INFORMATION,
        ctypes.byref(owner),
        ctypes.byref(group),
        ctypes.byref(dacl),
        ctypes.byref(sacl),
        ctypes.byref(descriptor),
    )
    if result != 0 or not descriptor:
        raise CoreIPCError(
            "cannot read the core runtime directory permissions",
            code="runtime_acl_error",
        )

    try:
        protected = _descriptor_is_protected(descriptor)
        if not dacl:
            return DirectoryAcl(protected, (), (), ())

        info = _AclSizeInformation()
        if not _advapi32.GetAclInformation(
            dacl,
            ctypes.byref(info),
            ctypes.sizeof(info),
            _ACL_SIZE_INFORMATION_CLASS,
        ):
            raise CoreIPCError(
                "cannot inspect the core runtime directory permissions",
                code="runtime_acl_error",
            )

        allowed: list[str] = []
        inheritable: list[str] = []
        denied: list[str] = []
        for index in range(info.AceCount):
            ace_pointer = ctypes.c_void_p()
            if not _advapi32.GetAce(dacl, index, ctypes.byref(ace_pointer)):
                raise CoreIPCError(
                    "cannot inspect the core runtime directory permissions",
                    code="runtime_acl_error",
                )
            ace = ctypes.cast(
                ace_pointer, ctypes.POINTER(_AccessAllowedAce)
            ).contents
            sid_pointer = ctypes.c_void_p(
                ctypes.addressof(ace) + _AccessAllowedAce.SidStart.offset
            )
            sid = _sid_to_string(sid_pointer)
            if ace.Header.AceType == _ACCESS_ALLOWED_ACE_TYPE:
                allowed.append(sid)
                if (
                    ace.Header.AceFlags & _OBJECT_INHERIT_ACE
                    and ace.Header.AceFlags & _CONTAINER_INHERIT_ACE
                    and not ace.Header.AceFlags & _INHERIT_ONLY_ACE
                ):
                    inheritable.append(sid)
            elif ace.Header.AceType == _ACCESS_DENIED_ACE_TYPE:
                denied.append(sid)
        return DirectoryAcl(
            protected=protected,
            allowed_sids=tuple(allowed),
            inheritable_sids=tuple(inheritable),
            denied_sids=tuple(denied),
        )
    finally:
        _kernel32.LocalFree(descriptor)


def _descriptor_is_protected(descriptor: ctypes.c_void_p) -> bool:
    # A self-relative security descriptor starts with a 2-byte revision, a
    # 2-byte size, then the control flags.
    buffer = ctypes.cast(descriptor, ctypes.POINTER(ctypes.c_ubyte))
    control = buffer[2] | (buffer[3] << 8)
    if not control & _SE_SELF_RELATIVE:  # pragma: no cover - defensive
        raise CoreIPCError(
            "the core runtime directory descriptor is not self-relative",
            code="runtime_acl_error",
        )
    return bool(control & _SE_DACL_PROTECTED)


def _current_user_sid() -> str:
    token = wintypes.HANDLE()
    if not _advapi32.OpenProcessToken(
        _kernel32.GetCurrentProcess(),
        _TOKEN_QUERY,
        ctypes.byref(token),
    ):
        raise CoreIPCError(
            "cannot identify the current Windows user",
            code="runtime_acl_error",
        )
    try:
        size = wintypes.DWORD(0)
        _advapi32.GetTokenInformation(
            token, _TOKEN_USER, None, 0, ctypes.byref(size)
        )
        if size.value == 0:
            raise CoreIPCError(
                "cannot identify the current Windows user",
                code="runtime_acl_error",
            )
        buffer = ctypes.create_string_buffer(size.value)
        if not _advapi32.GetTokenInformation(
            token,
            _TOKEN_USER,
            ctypes.cast(buffer, ctypes.c_void_p),
            size,
            ctypes.byref(size),
        ):
            raise CoreIPCError(
                "cannot identify the current Windows user",
                code="runtime_acl_error",
            )
        token_user = ctypes.cast(
            buffer, ctypes.POINTER(_TokenUser)
        ).contents
        return _sid_to_string(token_user.User.Sid)
    finally:
        _kernel32.CloseHandle(token)


def _sid_to_string(sid: ctypes.c_void_p) -> str:
    text = wintypes.LPWSTR()
    if not _advapi32.ConvertSidToStringSidW(sid, ctypes.byref(text)):
        raise CoreIPCError(
            "cannot identify a Windows security identifier",
            code="runtime_acl_error",
        )
    try:
        return text.value or ""
    finally:
        _kernel32.LocalFree(text)


def _apply_private_dacl(directory: Path, user_sid: str) -> None:
    # D:P       protected DACL: stop inheriting from the parent directory
    # A;OICI;FA allow full control to this object and new children
    sddl = f"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user_sid})"
    descriptor = ctypes.c_void_p()
    size = wintypes.ULONG(0)
    if not _advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl,
        _SDDL_REVISION_1,
        ctypes.byref(descriptor),
        ctypes.byref(size),
    ):
        raise CoreIPCError(
            "cannot build the core runtime directory permissions",
            code="runtime_acl_error",
        )
    try:
        if not _advapi32.SetFileSecurityW(
            str(directory),
            _DACL_SECURITY_INFORMATION,
            descriptor,
        ):
            raise CoreIPCError(
                "cannot restrict the core runtime directory to the current user",
                code="runtime_acl_error",
            )
    finally:
        _kernel32.LocalFree(descriptor)

import type { zhErrors } from "../zh-CN/errors";

export const enErrors = {
  "error.coreRequestFailed": "Desktop core request failed: {command}",
  "error.secret.no_secret": "No password is stored for this item",
  "error.secret.decrypt_failed":
    "Failed to decrypt password; data may have been modified",
  "error.secret.key_unavailable": "Local vault key is unavailable",
  "error.secret.fallback": "Unable to read password.",

  "error.memory.not_found": "Entry does not exist or has been forgotten",
  "error.memory.suppressed": "This topic has been forgotten",
  "error.memory.invalid_ref": "Reference is no longer valid",
  "error.memory.cursor_expired": "List expired; please reload",
  "error.memory.confirmation_required":
    "Confirmation expired; please request again",
  "error.memory.revision_conflict": "Entry was modified; please reload",
  "error.memory.validation.settings":
    "Change at least one memory setting before saving.",
  "error.memory.validation.limit": "Entry limit must be an integer from 1 to 100.",
  "error.memory.validation.operation": "Unsupported confirmation operation.",
  "error.memory.validation.action": "Unsupported feedback action.",
  "error.memory.validation.confirmed_tools":
    "Agent write tool is not in the allowlist.",

  "error.provider.modelRequired": "Enter a model for the custom provider.",
  "error.provider.baseUrlRequired": "A Base URL is required for this provider.",
  "error.provider.invalidId": "Invalid provider ID: {id}",
  "error.provider.duplicateId": "Provider IDs must be unique.",
  "error.provider.missingModel": "Provider \"{label}\" has no model selected.",
  "error.provider.modelNotEnabled":
    "The active model must be in the enabled models list.",
  "error.provider.missingBaseUrl": "Provider \"{label}\" is missing a Base URL.",
  "error.provider.activeNotFound": "Active provider does not exist.",
  "error.provider.activeWithoutProviders":
    "Cannot set an active provider when no providers exist.",

  "error.shortcut.empty": "Shortcut cannot be empty.",
  "error.shortcut.incomplete":
    "Shortcut is incomplete; remove any blank key segments.",
  "error.shortcut.dupCtrl": "Shortcut contains duplicate Ctrl.",
  "error.shortcut.dupAlt": "Shortcut contains duplicate Alt.",
  "error.shortcut.dupShift": "Shortcut contains duplicate Shift.",
  "error.shortcut.dupWin": "Shortcut contains duplicate Win.",
  "error.shortcut.multipleKeys": "Shortcut can contain only one primary key.",
  "error.shortcut.unsupportedKey":
    "Unsupported key \"{key}\". Use Space, A–Z, 0–9, F1–F12, or common punctuation.",
  "error.shortcut.missingKey":
    "Shortcut must include a primary key (e.g. Space, K, F1).",
  "error.shortcut.shiftOnly":
    "Shift cannot be the only modifier. Combine it with {modHint}.",
  "error.shortcut.missingModifier":
    "Global shortcut must include at least one modifier ({modHint}).",
  "error.shortcut.reserved":
    "{shortcut} is reserved by the system. Choose another combination.",
  "error.shortcut.unsupportedEventKey":
    "Unsupported key. Press Space, A–Z, 0–9, F1–F12, or common punctuation.",
} as const satisfies Record<keyof typeof zhErrors, string>;

/**
 * 统一的结构化错误码与 `details.reason` 本地化渲染器。
 *
 * 使用结构化接口 `BridgeErrorLike` 而不从 `DesktopBridge.ts` 做运行时导入，
 * 避免 `DesktopBridge.ts <-> i18n` 循环依赖。
 */
import { interpolate } from "./format";
import { getLocale } from "./locale";
import { MESSAGES } from "./messages";
import type { Locale, MessageKey, NoParamMessageKey } from "./types";

export interface BridgeErrorLike {
  code: string;
  message: string;
  details?: unknown;
}

export interface FormatErrorOptions {
  /** Also resolve `validation_error` `details.field` keys scoped to memory settings/actions. */
  includeMemoryFields?: boolean;
}

const CJK_RE = /[\u4e00-\u9fff]/;
const HTTP_STATUS_CODES = new Set([
  "model_http_error",
  "llm_provider_error",
  "embedding_provider_error",
]);

/** 100 core `ErrorCode` variants + 5 bridge-only transport codes (105 unique). */
export const ERROR_CODE_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  agent_run_not_found: "error.code.agent_run_not_found",
  agent_session_not_found: "error.code.agent_session_not_found",
  asr_failed: "error.code.asr_failed",
  asr_no_text: "error.code.asr_no_text",
  binary_content: "error.code.binary_content",
  data_directory_error: "error.code.data_directory_error",
  database_closed: "error.code.database_closed",
  directory_capture_unsupported: "error.code.directory_capture_unsupported",
  docx_no_text: "error.code.docx_no_text",
  duplicate_tool: "error.code.duplicate_tool",
  embedding_dimension_mismatch: "error.code.embedding_dimension_mismatch",
  embedding_error: "error.code.embedding_error",
  embedding_provider_error: "error.code.embedding_provider_error",
  embedding_unavailable: "error.code.embedding_unavailable",
  filesystem_error: "error.code.filesystem_error",
  html_no_text: "error.code.html_no_text",
  image_ocr_unavailable: "error.code.image_ocr_unavailable",
  infoworld_error: "error.code.infoworld_error",
  input_too_large: "error.code.input_too_large",
  internal_error: "error.code.internal_error",
  invalid_docx: "error.code.invalid_docx",
  invalid_embedding_dimensions: "error.code.invalid_embedding_dimensions",
  invalid_html: "error.code.invalid_html",
  invalid_input: "error.code.invalid_input",
  invalid_json: "error.code.invalid_json",
  invalid_model3d: "error.code.invalid_model3d",
  invalid_office_package: "error.code.invalid_office_package",
  invalid_params: "error.code.invalid_params",
  invalid_pdf: "error.code.invalid_pdf",
  invalid_pptx: "error.code.invalid_pptx",
  invalid_query: "error.code.invalid_query",
  invalid_rag_settings: "error.code.invalid_rag_settings",
  invalid_url: "error.code.invalid_url",
  invalid_xlsx: "error.code.invalid_xlsx",
  item_not_found: "error.code.item_not_found",
  job_error: "error.code.job_error",
  job_not_found: "error.code.job_not_found",
  job_state_error: "error.code.job_state_error",
  json_too_deep: "error.code.json_too_deep",
  llm_cancelled: "error.code.llm_cancelled",
  llm_error: "error.code.llm_error",
  llm_provider_error: "error.code.llm_provider_error",
  llm_unavailable: "error.code.llm_unavailable",
  lease_expired: "error.code.lease_expired",
  memory_action_conflict: "error.code.memory_action_conflict",
  memory_cloud_denied: "error.code.memory_cloud_denied",
  memory_confirmation_required: "error.memory.confirmation_required",
  memory_cursor_expired: "error.memory.cursor_expired",
  memory_disabled: "error.code.memory_disabled",
  memory_error: "error.code.memory_error",
  memory_invalid_query: "error.code.memory_invalid_query",
  memory_invalid_ref: "error.memory.invalid_ref",
  memory_not_found: "error.memory.not_found",
  memory_revision_conflict: "error.memory.revision_conflict",
  memory_scope_changed: "error.code.memory_scope_changed",
  memory_snapshot_not_found: "error.code.memory_snapshot_not_found",
  memory_source_changed: "error.code.memory_source_changed",
  memory_suppressed: "error.memory.suppressed",
  memory_suppression_key_missing: "error.code.memory_suppression_key_missing",
  model3d_empty: "error.code.model3d_empty",
  model3d_too_complex: "error.code.model3d_too_complex",
  model_http_error: "error.code.model_http_error",
  model_render_failed: "error.code.model_render_failed",
  model_renderer_unavailable: "error.code.model_renderer_unavailable",
  object_store_error: "error.code.object_store_error",
  ocr_failed: "error.code.ocr_failed",
  ocr_no_text: "error.code.ocr_no_text",
  ocr_unavailable: "error.code.ocr_unavailable",
  office_archive_too_complex: "error.code.office_archive_too_complex",
  office_archive_too_large: "error.code.office_archive_too_large",
  parse_failed: "error.code.parse_failed",
  parser_contract_error: "error.code.parser_contract_error",
  parser_dependency_missing: "error.code.parser_dependency_missing",
  parser_registration_error: "error.code.parser_registration_error",
  pdf_encrypted: "error.code.pdf_encrypted",
  pdf_no_text: "error.code.pdf_no_text",
  pdf_render_failed: "error.code.pdf_render_failed",
  pdf_renderer_unavailable: "error.code.pdf_renderer_unavailable",
  pptx_no_text: "error.code.pptx_no_text",
  revision_conflict: "error.code.revision_conflict",
  runtime_acl_error: "error.code.runtime_acl_error",
  schema_error: "error.code.schema_error",
  secret_not_supported: "error.code.secret_not_supported",
  secret_store_error: "error.code.secret_store_error",
  security_violation: "error.code.security_violation",
  service_closed: "error.code.service_closed",
  storage_error: "error.code.storage_error",
  storage_update_forbidden: "error.code.storage_update_forbidden",
  subscription_auth_error: "error.code.subscription_auth_error",
  subscription_not_found: "error.code.subscription_not_found",
  subscription_sync_error: "error.code.subscription_sync_error",
  text_encoding_error: "error.code.text_encoding_error",
  text_too_large: "error.code.text_too_large",
  tool_error: "error.code.tool_error",
  transcription_unavailable: "error.code.transcription_unavailable",
  unsupported_encoding: "error.code.unsupported_encoding",
  unsupported_format: "error.code.unsupported_format",
  unsupported_operation: "error.code.unsupported_operation",
  validation_error: "error.code.validation_error",
  vector_index_generation_changed: "error.code.vector_index_generation_changed",
  vector_index_too_large: "error.code.vector_index_too_large",
  vector_index_unavailable: "error.code.vector_index_unavailable",
  xlsx_no_text: "error.code.xlsx_no_text",
  ipc_error: "error.code.ipc_error",
  core_unavailable: "error.code.core_unavailable",
  not_found: "error.code.not_found",
  unauthorized: "error.code.unauthorized",
  core_error: "error.code.core_error",
};

const SECRET_REASON_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  no_secret: "error.secret.no_secret",
  decrypt_failed: "error.secret.decrypt_failed",
  key_unavailable: "error.secret.key_unavailable",
};

const ALWAYS_OVERRIDE_MEMORY_CODES = new Set([
  "memory_not_found",
  "memory_suppressed",
  "memory_invalid_ref",
  "memory_cursor_expired",
  "memory_confirmation_required",
  "memory_revision_conflict",
]);

const MEMORY_VALIDATION_FIELD_KEYS: Readonly<Record<string, NoParamMessageKey>> =
  {
    settings: "error.memory.validation.settings",
    limit: "error.memory.validation.limit",
    operation: "error.memory.validation.operation",
    action: "error.memory.validation.action",
    confirmed_tools: "error.memory.validation.confirmed_tools",
  };

interface ReasonSpec {
  key: MessageKey;
  params?: readonly string[];
}

export const ERROR_REASON_SPECS: Readonly<Record<string, ReasonSpec>> = {
  private_requires_local_only: { key: "error.reason.private_requires_local_only" },
  empty_locale_patch: { key: "error.reason.empty_locale_patch" },
  locale_config_dir_failed: { key: "error.reason.locale_config_dir_failed" },
  locale_config_serialize_failed: {
    key: "error.reason.locale_config_serialize_failed",
  },
  locale_config_write_failed: { key: "error.reason.locale_config_write_failed" },
  locale_config_rename_failed: { key: "error.reason.locale_config_rename_failed" },
  already_running: { key: "error.reason.already_running" },

  image_empty: { key: "error.reason.image_empty" },
  image_too_large: { key: "error.reason.image_too_large" },
  image_unsupported_format: { key: "error.reason.image_unsupported_format" },
  image_dimensions_exceeded: { key: "error.reason.image_dimensions_exceeded" },
  tiff_invalid_format: { key: "error.reason.tiff_invalid_format" },
  tiff_decode_failed: { key: "error.reason.tiff_decode_failed" },
  tiff_encode_failed: { key: "error.reason.tiff_encode_failed" },

  disallowed_root_or_system_folder: {
    key: "error.reason.disallowed_root_or_system_folder",
  },
  folder_missing_name: { key: "error.reason.folder_missing_name" },
  folder_path_occupied: { key: "error.reason.folder_path_occupied" },
  folder_credential_protected: { key: "error.reason.folder_credential_protected" },

  shell_open_dir_failed: { key: "error.reason.shell_open_dir_failed" },
  shell_open_file_failed: { key: "error.reason.shell_open_file_failed" },
  shell_open_url_failed: { key: "error.reason.shell_open_url_failed" },
  shell_reveal_failed: { key: "error.reason.shell_reveal_failed" },
  shell_unsupported: { key: "error.reason.shell_unsupported" },
  shell_open_file_unsupported: { key: "error.reason.shell_open_file_unsupported" },
  shell_open_url_unsupported: { key: "error.reason.shell_open_url_unsupported" },
  url_scheme_not_http: { key: "error.reason.url_scheme_not_http" },
  url_invalid: { key: "error.reason.url_invalid" },

  file_picker_aborted: { key: "error.reason.file_picker_aborted" },
  folder_picker_aborted: { key: "error.reason.folder_picker_aborted" },
  file_picker_open_failed: { key: "error.reason.file_picker_open_failed" },
  folder_picker_open_failed: { key: "error.reason.folder_picker_open_failed" },
  folder_picker_read_failed: { key: "error.reason.folder_picker_read_failed" },
  folder_picker_invalid_path: { key: "error.reason.folder_picker_invalid_path" },
  file_picker_unsupported: { key: "error.reason.file_picker_unsupported" },
  folder_picker_unsupported: { key: "error.reason.folder_picker_unsupported" },
  update_check_aborted: { key: "error.reason.update_check_aborted" },

  macos_app_translocated: { key: "error.reason.macos_app_translocated" },
  exe_path_unavailable: { key: "error.reason.exe_path_unavailable" },
  autostart_unsupported: { key: "error.reason.autostart_unsupported" },
  autostart_enable_failed: { key: "error.reason.autostart_enable_failed" },
  autostart_disable_failed: { key: "error.reason.autostart_disable_failed" },
  autostart_save_failed: { key: "error.reason.autostart_save_failed" },

  browser_bridge_unsupported: { key: "error.reason.browser_bridge_unsupported" },
  extension_id_invalid: { key: "error.reason.extension_id_invalid" },
  extension_id_limit: { key: "error.reason.extension_id_limit", params: ["max"] },
  cli_unavailable: { key: "error.reason.cli_unavailable" },
  browser_bridge_enable_failed: {
    key: "error.reason.browser_bridge_enable_failed",
  },
  browser_bridge_disable_failed: {
    key: "error.reason.browser_bridge_disable_failed",
  },
  browser_bridge_save_failed: { key: "error.reason.browser_bridge_save_failed" },
  extension_dir_missing: { key: "error.reason.extension_dir_missing" },
  extension_dir_stage_failed: { key: "error.reason.extension_dir_stage_failed" },
  extension_dir_open_failed: { key: "error.reason.extension_dir_open_failed" },

  context_menu_unsupported: { key: "error.reason.context_menu_unsupported" },
  context_menu_enable_failed: { key: "error.reason.context_menu_enable_failed" },
  context_menu_disable_failed: { key: "error.reason.context_menu_disable_failed" },
  context_menu_save_failed: { key: "error.reason.context_menu_save_failed" },

  hotkey_empty: { key: "error.shortcut.empty" },
  hotkey_incomplete: { key: "error.shortcut.incomplete" },
  hotkey_duplicate_modifier: {
    key: "error.reason.hotkey_duplicate_modifier",
    params: ["modifier"],
  },
  hotkey_multiple_keys: { key: "error.shortcut.multipleKeys" },
  hotkey_missing_key: { key: "error.shortcut.missingKey" },
  hotkey_shift_only: { key: "error.reason.hotkey_shift_only" },
  hotkey_missing_modifier: { key: "error.reason.hotkey_missing_modifier" },
  hotkey_unsupported_key: { key: "error.shortcut.unsupportedKey", params: ["key"] },
  hotkey_reserved: { key: "error.shortcut.reserved", params: ["shortcut"] },
  hotkey_conflict: { key: "error.reason.hotkey_conflict", params: ["shortcut"] },
  hotkey_in_use: { key: "error.reason.hotkey_in_use", params: ["shortcut"] },
  hotkey_register_failed: {
    key: "error.reason.hotkey_register_failed",
    params: ["shortcut"],
  },
  hotkey_unsupported: { key: "error.reason.hotkey_unsupported" },
  hotkey_service_stopped: { key: "error.reason.hotkey_service_stopped" },
  hotkey_service_unavailable: { key: "error.reason.hotkey_service_unavailable" },
  hotkey_service_error: { key: "error.reason.hotkey_service_error" },

  quick_search_empty_patch: { key: "error.reason.quick_search_empty_patch" },
  quick_search_save_failed: { key: "error.reason.quick_search_save_failed" },

  selection_empty_patch: { key: "error.reason.selection_empty_patch" },
  selection_min_chars_range: {
    key: "error.reason.selection_min_chars_range",
    params: ["min", "max"],
  },
  selection_auto_hide_range: {
    key: "error.reason.selection_auto_hide_range",
    params: ["min", "max"],
  },
  selection_save_failed: { key: "error.reason.selection_save_failed" },
  selection_invalid_process_name: {
    key: "error.reason.selection_invalid_process_name",
  },
  selection_token_expired: { key: "error.reason.selection_token_expired" },
  accessibility_unsupported: { key: "error.reason.accessibility_unsupported" },
  accessibility_open_failed: { key: "error.reason.accessibility_open_failed" },

  no_update_available: { key: "error.reason.no_update_available" },
  update_not_ready: { key: "error.reason.update_not_ready" },
  update_release_url_untrusted: {
    key: "error.reason.update_release_url_untrusted",
  },
  updater_save_failed: { key: "error.reason.updater_save_failed" },
  updater_download_spawn_failed: {
    key: "error.reason.updater_download_spawn_failed",
  },

  invalid_semver: { key: "error.updater.invalid_semver" },
  manifest_invalid: { key: "error.updater.manifest_invalid" },
  signature_invalid: { key: "error.updater.signature_invalid" },
  untrusted_url: { key: "error.updater.untrusted_url" },
  network_error: { key: "error.updater.network_error" },
  http_status: { key: "error.updater.http_status" },
  sha256_mismatch: { key: "error.updater.sha256_mismatch" },
  size_mismatch: { key: "error.updater.size_mismatch" },
  cancelled: { key: "error.updater.cancelled" },
  zip_slip: { key: "error.updater.zip_slip" },
  archive_invalid: { key: "error.updater.archive_invalid" },
  unsupported_install_kind: { key: "error.updater.unsupported_install_kind" },
  io_error: { key: "error.updater.io_error" },

  dev_mode_unsupported: {
    key: "error.updater.unsupported.dev_mode_unsupported",
  },
  msi_prerelease_unsupported: {
    key: "error.updater.unsupported.msi_prerelease_unsupported",
  },
  platform_asset_missing: {
    key: "error.updater.unsupported.platform_asset_missing",
  },
  readonly_bundle: { key: "error.updater.unsupported.readonly_bundle" },
};

const UPDATER_ERROR_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  invalid_semver: "error.updater.invalid_semver",
  manifest_invalid: "error.updater.manifest_invalid",
  signature_invalid: "error.updater.signature_invalid",
  untrusted_url: "error.updater.untrusted_url",
  network_error: "error.updater.network_error",
  http_status: "error.updater.http_status",
  sha256_mismatch: "error.updater.sha256_mismatch",
  size_mismatch: "error.updater.size_mismatch",
  cancelled: "error.updater.cancelled",
  zip_slip: "error.updater.zip_slip",
  archive_invalid: "error.updater.archive_invalid",
  unsupported_install_kind: "error.updater.unsupported_install_kind",
  io_error: "error.updater.io_error",
};

const UPDATER_UNSUPPORTED_KEYS: Readonly<Record<string, NoParamMessageKey>> = {
  dev_mode_unsupported: "error.updater.unsupported.dev_mode_unsupported",
  msi_prerelease_unsupported:
    "error.updater.unsupported.msi_prerelease_unsupported",
  platform_asset_missing: "error.updater.unsupported.platform_asset_missing",
  readonly_bundle: "error.updater.unsupported.readonly_bundle",
  macos_app_translocated: "error.updater.unsupported.macos_app_translocated",
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isBridgeErrorLike(error: unknown): error is BridgeErrorLike {
  if (!isRecord(error) && !(error instanceof Error)) {
    return false;
  }
  const candidate = error as { code?: unknown; message?: unknown };
  return typeof candidate.code === "string" && typeof candidate.message === "string";
}

function lookupTemplate(locale: Locale, key: MessageKey): string {
  return MESSAGES[locale][key] ?? MESSAGES["zh-CN"][key];
}

function readSafeParam(
  details: Record<string, unknown>,
  name: string,
): string | number | null {
  const value = details[name];
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed.length > 0 && trimmed.length <= 64) {
      return trimmed;
    }
  }
  return null;
}

function renderReason(
  details: Record<string, unknown>,
  locale: Locale,
): string | null {
  const reason = details.reason;
  if (typeof reason !== "string") {
    return null;
  }
  const spec = ERROR_REASON_SPECS[reason];
  if (!spec) {
    return null;
  }
  const params: Record<string, string | number> = {};
  if (spec.params) {
    for (const name of spec.params) {
      const value = readSafeParam(details, name);
      if (value === null) {
        return null;
      }
      params[name] = value;
    }
  }
  return interpolate(lookupTemplate(locale, spec.key), params);
}

function renderCode(
  code: string,
  details: Record<string, unknown> | null,
  locale: Locale,
): string | null {
  const base = errorCodeText(code, locale);
  if (!base) {
    return null;
  }
  if (details && HTTP_STATUS_CODES.has(code)) {
    const status = details.status;
    if (
      typeof status === "number" &&
      Number.isInteger(status) &&
      status >= 100 &&
      status <= 599
    ) {
      return `${base} (HTTP ${status})`;
    }
  }
  return base;
}

/** Return the localized generic template for a known core/bridge error code. */
export function errorCodeText(
  code: string,
  locale: Locale = getLocale(),
): string | null {
  const key = ERROR_CODE_KEYS[code];
  return key ? lookupTemplate(locale, key) : null;
}

/**
 * Format a structured bridge error into localized display text.
 *
 * Resolution rules:
 * 1. `secret_store_error` known `details.reason` and the 6 `memory_*` UX codes
 *    always use their dedicated localized templates.
 * 2. When `includeMemoryFields` is set, memory `validation_error` `details.field`
 *    overrides when no fine-grained `details.reason` is present.
 * 3. Under `en`, always prefer fine-grained `details.reason`, then generic
 *    `ERROR_CODE_KEYS[code]` (with safe `(HTTP {status})` when present), so raw
 *    Chinese or internal Rust strings never leak into English UI.
 * 4. Under `zh-CN`, preserve specific CJK `error.message` (e.g. validation or
 *    OS detail strings) and otherwise fall back to `details.reason`, then
 *    `ERROR_CODE_KEYS[code]`.
 * 5. Otherwise return the non-empty raw message or `fallback`.
 */
export function formatBridgeError(
  error: BridgeErrorLike,
  fallback: string,
  locale: Locale = getLocale(),
  options: FormatErrorOptions = {},
): string {
  const details = isRecord(error.details) ? error.details : null;
  const rawMessage = error.message.trim();

  if (error.code === "secret_store_error" && details) {
    const reason = details.reason;
    const secretKey =
      typeof reason === "string" ? SECRET_REASON_KEYS[reason] : undefined;
    if (secretKey) {
      return lookupTemplate(locale, secretKey);
    }
  }

  if (ALWAYS_OVERRIDE_MEMORY_CODES.has(error.code)) {
    const memoryText = errorCodeText(error.code, locale);
    if (memoryText) {
      return memoryText;
    }
  }

  const reasonText = details ? renderReason(details, locale) : null;

  if (
    options.includeMemoryFields &&
    error.code === "validation_error" &&
    !reasonText &&
    details
  ) {
    const field = details.field;
    const fieldKey =
      typeof field === "string" ? MEMORY_VALIDATION_FIELD_KEYS[field] : undefined;
    if (fieldKey) {
      return lookupTemplate(locale, fieldKey);
    }
  }

  if (locale === "zh-CN" && CJK_RE.test(rawMessage)) {
    return error.message;
  }

  if (reasonText) {
    return reasonText;
  }

  const codeText = renderCode(error.code, details, locale);
  if (codeText) {
    return codeText;
  }

  return rawMessage ? error.message : fallback;
}

/** Convert an unknown thrown error into localized display text. */
export function describeErrorText(
  error: unknown,
  fallback?: string,
  locale: Locale = getLocale(),
  options: FormatErrorOptions = {},
): string {
  const resolvedFallback =
    fallback ?? lookupTemplate(locale, "common.operationFailed");
  if (isBridgeErrorLike(error)) {
    return formatBridgeError(error, resolvedFallback, locale, options);
  }
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }
  if (typeof error === "string" && error.trim()) {
    return error;
  }
  return resolvedFallback;
}

/** Localize an `UpdateStatus` error using its structured `errorCode` / `errorStatus`. */
export function formatUpdaterError(
  errorCode: string | null | undefined,
  errorStatus: number | null | undefined,
  rawMessage: string | null | undefined,
  locale: Locale = getLocale(),
): string | null {
  const trimmed = rawMessage?.trim() ?? "";
  if (locale === "zh-CN" && trimmed && CJK_RE.test(trimmed)) {
    return trimmed;
  }
  if (errorCode === "http_status" && typeof errorStatus === "number" && errorStatus > 0) {
    return interpolate(MESSAGES[locale]["error.updater.http_status_code"], {
      status: errorStatus,
    });
  }
  if (errorCode && errorCode in UPDATER_ERROR_KEYS) {
    return lookupTemplate(locale, UPDATER_ERROR_KEYS[errorCode]!);
  }
  if (trimmed) {
    return trimmed;
  }
  return errorCode ? lookupTemplate(locale, "common.operationFailed") : null;
}

/** Localize an `UpdateReleaseInfo` in-app update refusal reason using `unsupportedCode`. */
export function formatUpdaterUnsupported(
  unsupportedCode: string | null | undefined,
  rawReason: string | null | undefined,
  locale: Locale = getLocale(),
): string | null {
  const trimmed = rawReason?.trim() ?? "";
  if (locale === "zh-CN" && trimmed) {
    return trimmed;
  }
  if (unsupportedCode && unsupportedCode in UPDATER_UNSUPPORTED_KEYS) {
    return lookupTemplate(locale, UPDATER_UNSUPPORTED_KEYS[unsupportedCode]!);
  }
  if (trimmed && (locale === "zh-CN" || !CJK_RE.test(trimmed))) {
    return trimmed;
  }
  return unsupportedCode || trimmed
    ? lookupTemplate(locale, "error.updater.unsupported_install_kind")
    : null;
}

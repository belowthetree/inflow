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

  // ---- 100 core ErrorCode + 5 bridge-only transport codes ----
  "error.code.agent_run_not_found": "Agent run not found.",
  "error.code.agent_session_not_found": "Agent session not found.",
  "error.code.asr_failed": "Speech transcription failed.",
  "error.code.asr_no_text": "No speech text could be transcribed from this media.",
  "error.code.binary_content": "Binary content cannot be processed as text.",
  "error.code.data_directory_error": "Data directory is unavailable or inaccessible.",
  "error.code.database_closed": "Local database is closed.",
  "error.code.directory_capture_unsupported":
    "Folders cannot be captured through this entry point.",
  "error.code.docx_no_text": "No text could be extracted from the DOCX document.",
  "error.code.duplicate_tool": "A duplicate tool was registered.",
  "error.code.embedding_dimension_mismatch":
    "Embedding dimensions do not match the current index. Rebuild the index or switch models.",
  "error.code.embedding_error": "Failed to compute embeddings.",
  "error.code.embedding_provider_error": "Embedding provider request failed.",
  "error.code.embedding_unavailable": "Embedding model is currently unavailable.",
  "error.code.filesystem_error": "Local file access failed.",
  "error.code.html_no_text": "No readable text could be extracted from the HTML page.",
  "error.code.image_ocr_unavailable": "Image text recognition (OCR) is unavailable.",
  "error.code.infoworld_error": "Core processing failed.",
  "error.code.input_too_large": "Input exceeds the maximum allowed size.",
  "error.code.internal_error": "An internal error occurred. Please try again.",
  "error.code.invalid_docx": "The DOCX document is invalid or corrupted.",
  "error.code.invalid_embedding_dimensions": "Invalid embedding dimensions setting.",
  "error.code.invalid_html": "The HTML content is invalid.",
  "error.code.invalid_input": "Invalid input. Please check and try again.",
  "error.code.invalid_json": "Invalid JSON format.",
  "error.code.invalid_model3d": "The 3D model file is invalid or corrupted.",
  "error.code.invalid_office_package":
    "The Office document package is invalid or corrupted.",
  "error.code.invalid_params": "Invalid request parameters.",
  "error.code.invalid_pdf": "The PDF file is invalid or corrupted.",
  "error.code.invalid_pptx": "The PPTX presentation is invalid or corrupted.",
  "error.code.invalid_query": "Invalid search query. Please check and try again.",
  "error.code.invalid_rag_settings": "Invalid retrieval or embedding settings.",
  "error.code.invalid_url": "Invalid URL format.",
  "error.code.invalid_xlsx": "The XLSX spreadsheet is invalid or corrupted.",
  "error.code.item_not_found": "Item not found; it may have been deleted.",
  "error.code.job_error": "Background job failed.",
  "error.code.job_not_found": "Background job not found.",
  "error.code.job_state_error":
    "This action is not allowed in the job's current state.",
  "error.code.json_too_deep": "JSON nesting depth exceeds the allowed limit.",
  "error.code.llm_cancelled": "Model generation was cancelled.",
  "error.code.llm_error": "Language model call failed.",
  "error.code.llm_provider_error": "Language model provider request failed.",
  "error.code.llm_unavailable":
    "Language model is unavailable. Check your model settings.",
  "error.code.lease_expired": "Background job lease expired.",
  "error.code.memory_action_conflict":
    "This action is not allowed in the memory entry's current state.",
  "error.code.memory_cloud_denied":
    "Cloud policy does not allow processing this memory entry.",
  "error.code.memory_disabled": "Memory is currently disabled.",
  "error.code.memory_error": "Memory processing failed.",
  "error.code.memory_invalid_query": "Invalid memory query.",
  "error.code.memory_scope_changed": "Memory scope changed; please reload.",
  "error.code.memory_snapshot_not_found": "Memory snapshot not found.",
  "error.code.memory_source_changed": "Memory source changed; please confirm again.",
  "error.code.memory_suppression_key_missing":
    "Missing identifier required to forget this topic.",
  "error.code.model3d_empty": "The 3D model contains no readable geometry.",
  "error.code.model3d_too_complex":
    "The 3D model is too complex and exceeds the parsing limit.",
  "error.code.model_http_error": "Model service returned an HTTP error.",
  "error.code.model_render_failed": "Failed to render the 3D model preview.",
  "error.code.model_renderer_unavailable": "3D model renderer is unavailable.",
  "error.code.object_store_error": "Local object store access failed.",
  "error.code.ocr_failed": "Text recognition (OCR) failed.",
  "error.code.ocr_no_text": "No text could be recognized.",
  "error.code.ocr_unavailable": "Text recognition (OCR) engine is unavailable.",
  "error.code.office_archive_too_complex":
    "The Office document archive is too complex.",
  "error.code.office_archive_too_large":
    "The Office document exceeds the uncompressed size limit.",
  "error.code.parse_failed": "Failed to parse content.",
  "error.code.parser_contract_error":
    "Parser returned an unexpected result format.",
  "error.code.parser_dependency_missing":
    "A required parser dependency is missing.",
  "error.code.parser_registration_error": "Failed to register parser.",
  "error.code.pdf_encrypted": "This PDF is encrypted and cannot be parsed.",
  "error.code.pdf_no_text": "No text could be extracted from the PDF.",
  "error.code.pdf_render_failed": "Failed to render PDF page.",
  "error.code.pdf_renderer_unavailable": "PDF renderer is unavailable.",
  "error.code.pptx_no_text":
    "No text could be extracted from the PPTX presentation.",
  "error.code.revision_conflict":
    "This item was modified elsewhere. Refresh and try again.",
  "error.code.runtime_acl_error":
    "Failed to apply access permissions to the data directory.",
  "error.code.schema_error": "Local database schema check failed.",
  "error.code.secret_not_supported":
    "Passwords cannot be stored here. Use Secret capture instead.",
  "error.code.secret_store_error": "Unable to access the local vault.",
  "error.code.security_violation":
    "This action was blocked by security policy.",
  "error.code.service_closed": "Local service has stopped.",
  "error.code.storage_error": "Local storage operation failed.",
  "error.code.storage_update_forbidden":
    "Changing the data directory is not allowed in the current state.",
  "error.code.subscription_auth_error":
    "Subscription authentication failed. Check your credentials.",
  "error.code.subscription_not_found":
    "The requested subscription was not found.",
  "error.code.subscription_sync_error":
    "Subscription synchronization failed. Please try again.",
  "error.code.text_encoding_error": "Invalid text encoding; unable to decode.",
  "error.code.text_too_large": "Text exceeds the maximum allowed length.",
  "error.code.tool_error": "Tool execution failed.",
  "error.code.transcription_unavailable":
    "Speech transcription is currently unavailable.",
  "error.code.unsupported_encoding": "Unsupported text encoding.",
  "error.code.unsupported_format": "Unsupported file or content format.",
  "error.code.unsupported_operation":
    "This action is not supported in the current environment.",
  "error.code.validation_error":
    "Validation failed. Please check the entered values.",
  "error.code.vector_index_generation_changed":
    "Vector index was updated. Please search again.",
  "error.code.vector_index_too_large": "Vector index exceeds the allowed size.",
  "error.code.vector_index_unavailable": "Vector index is currently unavailable.",
  "error.code.xlsx_no_text":
    "No text could be extracted from the XLSX spreadsheet.",
  "error.code.ipc_error":
    "Failed to communicate with the desktop core. Please try again.",
  "error.code.core_unavailable": "Desktop core is currently unavailable.",
  "error.code.not_found": "The requested resource was not found.",
  "error.code.unauthorized": "Authentication failed or access denied.",
  "error.code.core_error": "Desktop core request failed. Please try again.",

  // ---- Fine-grained details.reason templates ----
  "error.reason.private_requires_local_only":
    "Private items must stay local-only and cannot allow cloud processing.",
  "error.reason.empty_locale_patch":
    "Change at least one language setting before saving.",
  "error.reason.locale_config_dir_failed":
    "Unable to create the language configuration directory.",
  "error.reason.locale_config_serialize_failed":
    "Unable to serialize language settings.",
  "error.reason.locale_config_write_failed":
    "Unable to write language settings.",
  "error.reason.locale_config_rename_failed":
    "Unable to save language settings.",
  "error.reason.already_running": "A background job is already running.",

  "error.reason.image_empty": "Image data cannot be empty.",
  "error.reason.image_too_large": "Image size exceeds the 20 MiB limit.",
  "error.reason.image_unsupported_format":
    "Only static PNG, JPEG, WebP, GIF, or BMP raster images are supported.",
  "error.reason.image_dimensions_exceeded":
    "Image resolution exceeds the allowed limit.",
  "error.reason.tiff_invalid_format": "Unrecognized TIFF image format.",
  "error.reason.tiff_decode_failed": "Unable to decode TIFF image data.",
  "error.reason.tiff_encode_failed": "Unable to convert TIFF image to PNG.",

  "error.reason.disallowed_root_or_system_folder":
    "Choose a specific project or document subfolder (drive roots and system folders are not supported).",
  "error.reason.folder_missing_name":
    "Choose a specific project or document subfolder (folder has no name).",
  "error.reason.folder_path_occupied":
    "This folder path is already used by another folder item in the library.",
  "error.reason.folder_credential_protected":
    "Sensitive credential files are protected and cannot be promoted directly into the library.",

  "error.reason.shell_open_dir_failed":
    "Unable to open this folder in the file manager.",
  "error.reason.shell_open_file_failed":
    "Unable to open this file with the default application.",
  "error.reason.shell_open_url_failed":
    "Unable to open this webpage in the default browser.",
  "error.reason.shell_reveal_failed":
    "Unable to locate this file in the file manager.",
  "error.reason.shell_unsupported":
    "Opening the file manager automatically is not supported on this platform.",
  "error.reason.shell_open_file_unsupported":
    "Opening files with the default application is not supported on this platform.",
  "error.reason.shell_open_url_unsupported":
    "Opening external links automatically is not supported on this platform.",
  "error.reason.url_scheme_not_http":
    "Only HTTP(S) links can be opened in the system browser.",
  "error.reason.url_invalid": "Unable to parse the webpage URL to open.",

  "error.reason.file_picker_aborted": "The file picker terminated unexpectedly.",
  "error.reason.folder_picker_aborted":
    "The folder picker terminated unexpectedly.",
  "error.reason.file_picker_open_failed":
    "Unable to open the system file picker.",
  "error.reason.folder_picker_open_failed":
    "Unable to open the system folder picker.",
  "error.reason.folder_picker_read_failed":
    "Unable to read the selected folder.",
  "error.reason.folder_picker_invalid_path":
    "The selected folder path contains invalid characters.",
  "error.reason.file_picker_unsupported":
    "Native file picker is not supported on this platform.",
  "error.reason.folder_picker_unsupported":
    "Native folder picker is not supported on this platform.",
  "error.reason.update_check_aborted":
    "The update check task terminated unexpectedly.",

  "error.reason.macos_app_translocated":
    "Move inflow.app into the Applications folder before enabling this option.",
  "error.reason.exe_path_unavailable":
    "Unable to resolve the current executable path.",
  "error.reason.autostart_unsupported":
    "Launch at startup is not supported on this platform.",
  "error.reason.autostart_enable_failed": "Unable to enable launch at startup.",
  "error.reason.autostart_disable_failed": "Unable to disable launch at startup.",
  "error.reason.autostart_save_failed": "Unable to save launch-at-startup settings.",

  "error.reason.browser_bridge_unsupported":
    "Browser extension Native Messaging registration is not supported on this platform.",
  "error.reason.extension_id_invalid":
    "Invalid extension ID: enter a 32-character Chrome/Edge ID (a-p) or chrome-extension:// origin.",
  "error.reason.extension_id_limit":
    "You can add up to {max} custom extension IDs.",
  "error.reason.cli_unavailable":
    "Bundled inflow CLI host binary was not found.",
  "error.reason.browser_bridge_enable_failed":
    "Unable to enable the browser extension bridge.",
  "error.reason.browser_bridge_disable_failed":
    "Unable to disable the browser extension bridge.",
  "error.reason.browser_bridge_save_failed":
    "Unable to save browser extension bridge settings.",
  "error.reason.extension_dir_missing":
    "Bundled browser extension folder was not found.",
  "error.reason.extension_dir_stage_failed":
    "Unable to prepare a writable copy of the browser extension.",
  "error.reason.extension_dir_open_failed":
    "Unable to open the browser extension folder in the file manager.",

  "error.reason.context_menu_unsupported":
    "System context menu integration is not supported on this platform.",
  "error.reason.context_menu_enable_failed":
    "Unable to enable system context menu integration.",
  "error.reason.context_menu_disable_failed":
    "Unable to disable system context menu integration.",
  "error.reason.context_menu_save_failed":
    "Unable to save system context menu settings.",

  "error.reason.hotkey_duplicate_modifier":
    "Shortcut contains duplicate {modifier}.",
  "error.reason.hotkey_shift_only":
    "Shift cannot be the only modifier. Combine it with Ctrl, Alt, or Win.",
  "error.reason.hotkey_missing_modifier":
    "Global shortcut must include at least one modifier (Ctrl, Alt, or Win).",
  "error.reason.hotkey_conflict":
    "Shortcut {shortcut} conflicts with another global shortcut in inflow. Choose another combination.",
  "error.reason.hotkey_in_use":
    "Shortcut {shortcut} is already in use by the system or another app. Choose another combination.",
  "error.reason.hotkey_register_failed":
    "Unable to register global shortcut {shortcut}.",
  "error.reason.hotkey_unsupported":
    "System-wide global shortcuts are not supported on this platform.",
  "error.reason.hotkey_service_stopped": "Global shortcut service has stopped.",
  "error.reason.hotkey_service_unavailable":
    "Global shortcut service is not initialized.",
  "error.reason.hotkey_service_error": "Global shortcut service error.",

  "error.reason.quick_search_empty_patch":
    "Change at least one quick search setting before saving.",
  "error.reason.quick_search_save_failed":
    "Unable to save quick search settings.",

  "error.reason.selection_empty_patch":
    "Change at least one selection capture setting before saving.",
  "error.reason.selection_min_chars_range":
    "Minimum character count must be between {min} and {max}.",
  "error.reason.selection_auto_hide_range":
    "Auto-hide delay must be between {min} and {max} ms.",
  "error.reason.selection_save_failed":
    "Unable to save selection capture settings.",
  "error.reason.selection_invalid_process_name": "Invalid application name.",
  "error.reason.selection_token_expired":
    "That selection has expired. Please select the text again.",
  "error.reason.accessibility_unsupported":
    "Opening macOS Accessibility settings is not supported on this platform.",
  "error.reason.accessibility_open_failed":
    "Unable to open the Accessibility pane in System Settings.",

  "error.reason.no_update_available": "No update is currently available to download.",
  "error.reason.update_not_ready":
    "The update package is not verified and ready yet. Download it first.",
  "error.reason.update_release_url_untrusted":
    "Only GitHub Release pages for the official repository can be opened in the browser.",
  "error.reason.updater_save_failed": "Unable to save auto-update settings.",
  "error.reason.updater_download_spawn_failed":
    "Unable to start the update download task.",

  "error.updater.invalid_semver": "Invalid update version number.",
  "error.updater.manifest_invalid":
    "The update manifest is invalid. Please try again later.",
  "error.updater.signature_invalid":
    "Update manifest signature verification failed. The update was rejected.",
  "error.updater.untrusted_url":
    "Untrusted update URL or mirror prefix. Use a valid HTTPS URL.",
  "error.updater.network_error":
    "Unable to reach the update server. Check your network or mirror settings.",
  "error.updater.http_status":
    "The update server returned an unexpected response. Please try again later.",
  "error.updater.http_status_code":
    "The update server returned an unexpected response (HTTP {status}). Please try again later.",
  "error.updater.sha256_mismatch":
    "Downloaded file SHA-256 verification failed. Please download again.",
  "error.updater.size_mismatch":
    "Downloaded file size did not match the manifest. Please download again.",
  "error.updater.cancelled": "Update download was cancelled.",
  "error.updater.zip_slip":
    "Unsafe path detected inside the update archive. Extraction was aborted.",
  "error.updater.archive_invalid":
    "Update archive verification or extraction failed. Please download again.",
  "error.updater.unsupported_install_kind":
    "In-app updates are not supported for this installation type.",
  "error.updater.io_error":
    "Failed to read or write update files. Check disk space and permissions.",

  "error.updater.unsupported.dev_mode_unsupported":
    "Running in local development mode (check-only). Download a release on GitHub or pull the latest code.",
  "error.updater.unsupported.msi_prerelease_unsupported":
    "Prereleases only ship NSIS installers and portable archives. View the release on GitHub or wait for the stable MSI release.",
  "error.updater.unsupported.platform_asset_missing":
    "This release does not include a package matching your installation type. Download it manually from GitHub.",
  "error.updater.unsupported.readonly_bundle":
    "inflow is running from a disk image (DMG). Drag inflow.app into Applications before updating, or download manually from GitHub.",
  "error.updater.unsupported.macos_app_translocated":
    "inflow is running from macOS App Translocation. Move inflow.app into Applications and reopen it, or download manually from GitHub.",
} as const satisfies Record<keyof typeof zhErrors, string>;

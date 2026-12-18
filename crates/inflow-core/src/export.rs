//! Deterministic `ts-rs` export and core data fixtures for the desktop.
//!
//! Two kinds of artifacts are generated from the same compiled-in contracts:
//!
//! * the TypeScript wire bindings under `desktop/src/bridge/generated`;
//! * the JSON fixtures under `desktop/src/test/fixtures` that let the desktop
//!   Mock bridge render the pipeline stage definitions and the whisper model
//!   catalog without keeping a second hand-written copy of the core rules.
//!
//! A test regenerates both into a temporary directory and compares them
//! byte-for-byte with the checked-in files, so stale fixtures fail the build.

use std::path::Path;

use serde::Serialize;
use ts_rs::{Config, ExportError, TS};

use inflow_pipeline::{PipelineRegistry, StageDefinition};

use crate::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentCitation, AgentRunPage, AgentRunStarted,
    AgentSearchContext, AgentSessionDetail, AgentSessionList, AgentSessionMessage,
    AgentSessionSummary, AgentStartInput, AgentStreamEvent, AiOutputLanguage, ApiKeySource,
    AssetPreviewMeta, BackgroundJob, CaptureFileInput, CaptureFileResult, CaptureFolderInput,
    CaptureFolderResult, CapturePathResult, CaptureSecretInput, CaptureSecretResult,
    CaptureTextInput, CaptureTextResult, CaptureUrlInput, CaptureUrlResult, CategorySummary,
    ClearJobsResult, ClearSearchHistoryInput, ClearSearchHistoryResult,
    CreateSubscriptionDigestInput, CreateSubscriptionInput, DeleteItemResult, DeleteJobResult,
    DeleteSearchHistoryResult, DeleteSubscriptionDigestInput, DeleteSubscriptionDigestResult,
    DeleteSubscriptionInput, DeleteSubscriptionResult, DiscoverFeedsInput,
    DiscoveredEntryPreviewDto, DiscoveredFeedDto, EmailAttachmentSummaryDto, EmailItemMetaDto,
    EmbeddingDownloadCancelResult, EmbeddingDownloadProgress, EmbeddingModelInfo,
    EmbeddingModelsStatus, EmbeddingPage, EmbeddingRebuildProgress, EmbeddingRuntimeStatus,
    EmbeddingSettingsInput, EmbeddingSettingsView, EmbeddingVectorStatus, EntitySearchHit,
    EntitySearchInput, EntitySearchResult, ExportOpmlResult, FolderAnalysisDto, FolderCardSummary,
    FolderDiffDto, FolderEntryDto, FolderEntryPageDto, FolderExtensionStatDto,
    FolderFormatBreakdownDto, FolderHealth, FolderLargestFileDto, FolderPreviewImageDto,
    FolderRecommendedFileDto, FolderSnapshotView, FolderStructureNoteDto, FolderSubdirStatDto,
    HybridSearchHit, HybridSearchInput, HybridSearchResult, ImportOpmlInput, ImportOpmlResult,
    ItemRelationSummary, ItemWatchStatus, JobCounts, JobDetails, JobStatus, LibraryItem,
    LinkedWebpageSummary, ListFolderEntriesInput, ListSubscriptionDigestRunsInput,
    ListSubscriptionRunsInput, Locale, LocalePreference, LocaleSettingsInput, LocaleSettingsView,
    MemoryClearBehaviorHistoryInput, MemoryClearBehaviorHistoryResult, MemoryConfirmationInput,
    MemoryConfirmationResult, MemoryEntryDetail, MemoryEntryPage, MemoryEntrySummary,
    MemoryFeedbackInput, MemorySettingsInput, MemorySettingsView, Model3dSummary, ModelList,
    ModelListInput, ModelProbe, ModelProbeInput, ModelProviderInput, ModelProviderKeyInput,
    ModelProviderKind, ModelProviderSettings, ModelProvidersPatch, ModelSettings, NarrativeSummary,
    OpenItemLocationInput, OpenItemUrlInput, ParsingEngineStatus, ParsingSettings, ParsingStatus,
    PinSearchHistoryInput, PipelineLogEntryDetails, PipelineModelInput, PipelineModelOption,
    PipelineModelSettings, PipelineOptionDefinition, PipelineOptionKind, PipelineRunDetails,
    PipelineSettingValue, PipelineSettings, PipelineSettingsView, PipelineStageDefinition,
    PipelineStageRunDetails, PipelineStageSetting, PowerProfile, PromoteFolderFileInput,
    PromoteFolderFileResult, ReanalyzeItemResult, RecordSearchHistoryInput, RelocateFolderInput,
    RescanFolderResult, RevealSecretResult, RunSubscriptionDigestInput, SearchHistoryEntry,
    SearchHistoryFilters, SearchHistoryKind, SearchHistoryPage, SearchItemsResult,
    SetItemWatchModeInput, SnapshotPreviewMeta, StorageSettings, StorageSource,
    SubscriptionAutoPipelineMode, SubscriptionCredentialInput, SubscriptionDigestCadence,
    SubscriptionDigestCitationDto, SubscriptionDigestDto, SubscriptionDigestGenerationMode,
    SubscriptionDigestMetaDto, SubscriptionDigestRunDto, SubscriptionDigestRunResult,
    SubscriptionDigestRunStatus, SubscriptionDigestScopeKind, SubscriptionDto,
    SubscriptionEmailAttachmentPolicy, SubscriptionEmailConfigDto, SubscriptionFeedConfigDto,
    SubscriptionFeedContentMode, SubscriptionFilterRulesDto, SubscriptionImapSecurity,
    SubscriptionKind, SubscriptionLocalMaildirConfigDto, SubscriptionRunDto, SubscriptionRunStatus,
    SubscriptionRunTrigger, SubscriptionRuntimeStatus, SubscriptionSettings, SubscriptionStatus,
    SubscriptionSyncResult, SubscriptionWebPageChangeMode, SubscriptionWebPageConfigDto,
    SyncAllSubscriptionsResult, TestSubscriptionInput, TestSubscriptionResult, TestWebToolsInput,
    TestWebToolsResult, UpdateItemInput, UpdateSecretInput, UpdateSubscriptionDigestInput,
    UpdateSubscriptionInput, UpdateWebToolsSettingsInput, WatchAutoPipelineMode, WatchPowerMode,
    WatchReconcileResult, WatchRuntimeStatus, WatchSettings, WebToolsSettings,
    WhisperDownloadCancelResult, WhisperDownloadProgress, WhisperModelInfo, WhisperModelOrigin,
    WhisperModelProfileInfo, WhisperModelStatus,
};

pub const GENERATED_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../desktop/src/bridge/generated"
);

/// Regenerate the checked-in desktop bindings.
pub fn export_bindings() -> Result<Vec<String>, ExportError> {
    export_bindings_to(Path::new(GENERATED_DIR))
}

/// Generate the same bindings below an explicit output directory.
///
/// Tests use a temporary directory: confined Windows test processes may write
/// `target/` while the source tree is only writable by the outer shell. The
/// generated files are then compared byte-for-byte with [`GENERATED_DIR`].
pub fn export_bindings_to(output: &Path) -> Result<Vec<String>, ExportError> {
    std::fs::create_dir_all(output)?;
    clean_generated_files(output)?;

    let config = Config::new().with_out_dir(output);
    CaptureTextInput::export_all(&config)?;
    CaptureTextResult::export_all(&config)?;
    CaptureUrlInput::export_all(&config)?;
    CaptureUrlResult::export_all(&config)?;
    CaptureFileInput::export_all(&config)?;
    CaptureFileResult::export_all(&config)?;
    CaptureSecretInput::export_all(&config)?;
    CaptureSecretResult::export_all(&config)?;
    UpdateSecretInput::export_all(&config)?;
    RevealSecretResult::export_all(&config)?;
    LibraryItem::export_all(&config)?;
    LinkedWebpageSummary::export_all(&config)?;
    SearchItemsResult::export_all(&config)?;
    CategorySummary::export_all(&config)?;
    DeleteItemResult::export_all(&config)?;
    ReanalyzeItemResult::export_all(&config)?;
    HybridSearchInput::export_all(&config)?;
    HybridSearchHit::export_all(&config)?;
    HybridSearchResult::export_all(&config)?;
    EntitySearchInput::export_all(&config)?;
    EntitySearchHit::export_all(&config)?;
    EntitySearchResult::export_all(&config)?;
    UpdateItemInput::export_all(&config)?;
    BackgroundJob::export_all(&config)?;
    JobCounts::export_all(&config)?;
    DeleteJobResult::export_all(&config)?;
    ClearJobsResult::export_all(&config)?;
    JobDetails::export_all(&config)?;
    PipelineOptionKind::export_all(&config)?;
    PipelineSettingValue::export_all(&config)?;
    PipelineOptionDefinition::export_all(&config)?;
    PipelineStageDefinition::export_all(&config)?;
    PipelineStageSetting::export_all(&config)?;
    PipelineSettings::export_all(&config)?;
    PipelineSettingsView::export_all(&config)?;
    PipelineStageRunDetails::export_all(&config)?;
    PipelineLogEntryDetails::export_all(&config)?;
    PipelineRunDetails::export_all(&config)?;
    NarrativeSummary::export_all(&config)?;
    ItemRelationSummary::export_all(&config)?;
    PipelineModelOption::export_all(&config)?;
    PipelineModelSettings::export_all(&config)?;
    PipelineModelInput::export_all(&config)?;
    JobStatus::export_all(&config)?;
    AgentAskInput::export_all(&config)?;
    AgentStartInput::export_all(&config)?;
    AgentAskResult::export_all(&config)?;
    AgentCitation::export_all(&config)?;
    AgentRunStarted::export_all(&config)?;
    AgentStreamEvent::export_all(&config)?;
    AgentRunPage::export_all(&config)?;
    AgentCancelResult::export_all(&config)?;
    AgentSessionSummary::export_all(&config)?;
    AgentSessionList::export_all(&config)?;
    AgentSessionMessage::export_all(&config)?;
    AgentSessionDetail::export_all(&config)?;
    ModelProviderKind::export_all(&config)?;
    ApiKeySource::export_all(&config)?;
    ModelProviderSettings::export_all(&config)?;
    ModelSettings::export_all(&config)?;
    ModelProviderInput::export_all(&config)?;
    ModelProvidersPatch::export_all(&config)?;
    ModelProviderKeyInput::export_all(&config)?;
    ModelListInput::export_all(&config)?;
    ModelProbeInput::export_all(&config)?;
    ModelList::export_all(&config)?;
    ModelProbe::export_all(&config)?;
    StorageSource::export_all(&config)?;
    StorageSettings::export_all(&config)?;
    ParsingEngineStatus::export_all(&config)?;
    ParsingSettings::export_all(&config)?;
    ParsingStatus::export_all(&config)?;
    WhisperModelOrigin::export_all(&config)?;
    WhisperModelProfileInfo::export_all(&config)?;
    WhisperModelInfo::export_all(&config)?;
    WhisperModelStatus::export_all(&config)?;
    WhisperDownloadProgress::export_all(&config)?;
    WhisperDownloadCancelResult::export_all(&config)?;
    EmbeddingSettingsView::export_all(&config)?;
    EmbeddingModelInfo::export_all(&config)?;
    EmbeddingModelsStatus::export_all(&config)?;
    EmbeddingVectorStatus::export_all(&config)?;
    EmbeddingRuntimeStatus::export_all(&config)?;
    EmbeddingPage::export_all(&config)?;
    EmbeddingSettingsInput::export_all(&config)?;
    EmbeddingDownloadProgress::export_all(&config)?;
    EmbeddingDownloadCancelResult::export_all(&config)?;
    EmbeddingRebuildProgress::export_all(&config)?;
    // Persistent memory: settings, one-time confirmations, entry browsing and
    // feedback. The token-bearing types are the only memory secrets on the wire.
    MemorySettingsView::export_all(&config)?;
    MemorySettingsInput::export_all(&config)?;
    MemoryConfirmationInput::export_all(&config)?;
    MemoryConfirmationResult::export_all(&config)?;
    MemoryClearBehaviorHistoryInput::export_all(&config)?;
    MemoryClearBehaviorHistoryResult::export_all(&config)?;
    MemoryEntrySummary::export_all(&config)?;
    MemoryEntryPage::export_all(&config)?;
    MemoryEntryDetail::export_all(&config)?;
    MemoryFeedbackInput::export_all(&config)?;
    // Search-First: asset previews, parsed snapshots, 3D summaries, search context & history.
    AssetPreviewMeta::export_all(&config)?;
    SnapshotPreviewMeta::export_all(&config)?;
    Model3dSummary::export_all(&config)?;
    AgentSearchContext::export_all(&config)?;
    SearchHistoryKind::export_all(&config)?;
    SearchHistoryFilters::export_all(&config)?;
    SearchHistoryEntry::export_all(&config)?;
    SearchHistoryPage::export_all(&config)?;
    RecordSearchHistoryInput::export_all(&config)?;
    PinSearchHistoryInput::export_all(&config)?;
    DeleteSearchHistoryResult::export_all(&config)?;
    ClearSearchHistoryInput::export_all(&config)?;
    ClearSearchHistoryResult::export_all(&config)?;
    // Folder capture, snapshots, directory tree & promotion.
    CaptureFolderInput::export_all(&config)?;
    CaptureFolderResult::export_all(&config)?;
    CapturePathResult::export_all(&config)?;
    FolderHealth::export_all(&config)?;
    FolderFormatBreakdownDto::export_all(&config)?;
    FolderExtensionStatDto::export_all(&config)?;
    FolderSubdirStatDto::export_all(&config)?;
    FolderLargestFileDto::export_all(&config)?;
    FolderStructureNoteDto::export_all(&config)?;
    FolderRecommendedFileDto::export_all(&config)?;
    FolderAnalysisDto::export_all(&config)?;
    FolderDiffDto::export_all(&config)?;
    FolderPreviewImageDto::export_all(&config)?;
    FolderCardSummary::export_all(&config)?;
    FolderEntryDto::export_all(&config)?;
    FolderSnapshotView::export_all(&config)?;
    ListFolderEntriesInput::export_all(&config)?;
    FolderEntryPageDto::export_all(&config)?;
    RescanFolderResult::export_all(&config)?;
    RelocateFolderInput::export_all(&config)?;
    PromoteFolderFileInput::export_all(&config)?;
    PromoteFolderFileResult::export_all(&config)?;
    OpenItemLocationInput::export_all(&config)?;
    OpenItemUrlInput::export_all(&config)?;
    // External file & folder watch settings, status and controls.
    PowerProfile::export_all(&config)?;
    WatchPowerMode::export_all(&config)?;
    WatchAutoPipelineMode::export_all(&config)?;
    WatchSettings::export_all(&config)?;
    ItemWatchStatus::export_all(&config)?;
    WatchRuntimeStatus::export_all(&config)?;
    SetItemWatchModeInput::export_all(&config)?;
    WatchReconcileResult::export_all(&config)?;
    // Web Tools (DeepSeek fetch) settings and connectivity probe.
    WebToolsSettings::export_all(&config)?;
    UpdateWebToolsSettingsInput::export_all(&config)?;
    TestWebToolsInput::export_all(&config)?;
    TestWebToolsResult::export_all(&config)?;
    // Interface locale (per-machine) and AI output language (per-library).
    Locale::export_all(&config)?;
    LocalePreference::export_all(&config)?;
    AiOutputLanguage::export_all(&config)?;
    LocaleSettingsView::export_all(&config)?;
    LocaleSettingsInput::export_all(&config)?;
    // External subscriptions.
    SubscriptionKind::export_all(&config)?;
    SubscriptionStatus::export_all(&config)?;
    SubscriptionAutoPipelineMode::export_all(&config)?;
    SubscriptionRunTrigger::export_all(&config)?;
    SubscriptionRunStatus::export_all(&config)?;
    SubscriptionFeedContentMode::export_all(&config)?;
    SubscriptionFilterRulesDto::export_all(&config)?;
    SubscriptionFeedConfigDto::export_all(&config)?;
    SubscriptionImapSecurity::export_all(&config)?;
    SubscriptionEmailAttachmentPolicy::export_all(&config)?;
    SubscriptionEmailConfigDto::export_all(&config)?;
    EmailAttachmentSummaryDto::export_all(&config)?;
    EmailItemMetaDto::export_all(&config)?;
    SubscriptionCredentialInput::export_all(&config)?;
    SubscriptionSettings::export_all(&config)?;
    DiscoverFeedsInput::export_all(&config)?;
    DiscoveredEntryPreviewDto::export_all(&config)?;
    DiscoveredFeedDto::export_all(&config)?;
    TestSubscriptionInput::export_all(&config)?;
    TestSubscriptionResult::export_all(&config)?;
    CreateSubscriptionInput::export_all(&config)?;
    UpdateSubscriptionInput::export_all(&config)?;
    DeleteSubscriptionInput::export_all(&config)?;
    DeleteSubscriptionResult::export_all(&config)?;
    SubscriptionRunDto::export_all(&config)?;
    SubscriptionDto::export_all(&config)?;
    SubscriptionSyncResult::export_all(&config)?;
    SyncAllSubscriptionsResult::export_all(&config)?;
    SubscriptionRuntimeStatus::export_all(&config)?;
    ListSubscriptionRunsInput::export_all(&config)?;
    ImportOpmlInput::export_all(&config)?;
    ImportOpmlResult::export_all(&config)?;
    ExportOpmlResult::export_all(&config)?;
    // Phase 3: Periodic subscription digests.
    SubscriptionDigestScopeKind::export_all(&config)?;
    SubscriptionDigestCadence::export_all(&config)?;
    SubscriptionDigestRunStatus::export_all(&config)?;
    SubscriptionDigestGenerationMode::export_all(&config)?;
    SubscriptionDigestCitationDto::export_all(&config)?;
    SubscriptionDigestMetaDto::export_all(&config)?;
    SubscriptionDigestRunDto::export_all(&config)?;
    SubscriptionDigestDto::export_all(&config)?;
    CreateSubscriptionDigestInput::export_all(&config)?;
    UpdateSubscriptionDigestInput::export_all(&config)?;
    DeleteSubscriptionDigestInput::export_all(&config)?;
    DeleteSubscriptionDigestResult::export_all(&config)?;
    RunSubscriptionDigestInput::export_all(&config)?;
    SubscriptionDigestRunResult::export_all(&config)?;
    ListSubscriptionDigestRunsInput::export_all(&config)?;
    // Phase 4: WebPage monitoring & Local Maildir/.eml.
    SubscriptionWebPageChangeMode::export_all(&config)?;
    SubscriptionWebPageConfigDto::export_all(&config)?;
    SubscriptionLocalMaildirConfigDto::export_all(&config)?;
    write_index(output)
}

/// Checked-in JSON fixtures consumed by the desktop Mock bridge.
pub const FIXTURES_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../desktop/src/test/fixtures"
);

/// The built-in pipeline stage definitions, exactly as the core registers them.
pub const PIPELINE_DEFINITIONS_FILE: &str = "pipeline-definitions.json";

/// The compiled-in whisper model catalog restricted to its public fields.
pub const WHISPER_CATALOG_FILE: &str = "whisper-catalog.json";

/// One whisper catalog profile as published to the desktop fixture.
///
/// Only the fields a caller may see are exported. The download URL and every
/// filesystem path stay inside the core, matching the `WhisperModelProfileInfo`
/// wire DTO plus the frozen SHA1 used for verification.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WhisperCatalogEntry<'a> {
    id: &'a str,
    label: &'a str,
    file_name: &'a str,
    size_bytes: u64,
    sha1: &'a str,
}

/// Regenerate the checked-in core data fixtures for the desktop Mock bridge.
pub fn export_fixtures() -> Result<Vec<String>, ExportError> {
    export_fixtures_to(Path::new(FIXTURES_DIR))
}

/// Write `pipeline-definitions.json` and `whisper-catalog.json` below `output`.
///
/// The pipeline file is [`PipelineRegistry::builtin`]'s definition list serialised
/// with the frozen stage contract; the whisper file is
/// [`WhisperModelCatalog::builtin`] limited to [`WhisperCatalogEntry`]. Both are
/// deterministic, so the checked-in copies can be byte-compared.
///
/// # Errors
///
/// `ExportError::Io` when the directory or a file cannot be written. A built-in
/// registry that fails its own validation is reported the same way: the frozen
/// contract is broken and no fixture may be produced.
pub fn export_fixtures_to(output: &Path) -> Result<Vec<String>, ExportError> {
    std::fs::create_dir_all(output)?;

    let definitions: Vec<StageDefinition> = PipelineRegistry::builtin()
        .map_err(|error| ExportError::Io(std::io::Error::other(error)))?
        .definitions();
    write_fixture(output, PIPELINE_DEFINITIONS_FILE, &definitions)?;

    let catalog = crate::models::WhisperModelCatalog::builtin();
    let profiles: Vec<WhisperCatalogEntry<'_>> = catalog
        .profiles()
        .iter()
        .map(|profile| WhisperCatalogEntry {
            id: &profile.id,
            label: &profile.label,
            file_name: &profile.file_name,
            size_bytes: profile.size_bytes,
            sha1: &profile.sha1,
        })
        .collect();
    write_fixture(output, WHISPER_CATALOG_FILE, &profiles)?;

    Ok(vec![
        PIPELINE_DEFINITIONS_FILE.to_owned(),
        WHISPER_CATALOG_FILE.to_owned(),
    ])
}

/// Serialise one fixture deterministically with a trailing newline.
fn write_fixture<T: Serialize>(output: &Path, name: &str, value: &T) -> Result<(), ExportError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| ExportError::Io(std::io::Error::other(error)))?;
    text.push('\n');
    std::fs::write(output.join(name), text)?;
    Ok(())
}

/// Remove stale bindings without deleting their parent directory. Some Windows
/// workspace sandbox ACLs deliberately allow file writes/deletes but reject
/// `remove_dir_all`, so the stable output directory itself stays in place.
fn clean_generated_files(directory: &Path) -> Result<(), ExportError> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            clean_generated_files(&path)?;
        } else if path.extension().and_then(|value| value.to_str()) == Some("ts") {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn write_index(base: &Path) -> Result<Vec<String>, ExportError> {
    let mut declarations = Vec::new();
    for entry in std::fs::read_dir(base)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("ts")
            || path.file_name().and_then(|value| value.to_str()) == Some("index.ts")
        {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        let names: Vec<String> = source
            .lines()
            .filter_map(declared_name)
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_owned();
        declarations.push((stem, names));
    }
    declarations.sort_by(|left, right| left.0.cmp(&right.0));

    let mut output = String::from(
        "// Generated by `cargo run -p inflow-core --bin export`; do not edit by hand.\n\n",
    );
    let mut files = Vec::new();
    for (stem, names) in declarations {
        for name in names {
            output.push_str(&format!("export type {{ {name} }} from \"./{stem}\";\n"));
        }
        files.push(format!("{stem}.ts"));
    }
    files.push("index.ts".to_owned());
    std::fs::write(base.join("index.ts"), output)?;
    Ok(files)
}

fn declared_name(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("export type ")
        .or_else(|| line.strip_prefix("export interface "))
        .or_else(|| line.strip_prefix("export enum "))?;
    let name = rest.split([' ', '=', '<', '{', ';']).next()?;
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(directory: &Path, name: &str) -> String {
        std::fs::read_to_string(directory.join(name))
            .unwrap_or_else(|error| panic!("failed to read {name}: {error}"))
    }

    #[test]
    fn export_is_deterministic_current_and_has_the_frozen_shapes() {
        inflow_testkit::with_temp_dir(|directory| {
            let output = directory;
            let mut first = export_bindings_to(output).expect("first export");
            first.sort();
            let first_contents: Vec<(String, String)> = first
                .iter()
                .map(|file| (file.clone(), read(output, file)))
                .collect();

            // ts-rs caches paths within one process. A separate output directory
            // exercises the same deterministic generation as a second CLI run.
            let second_output = output.join("second");
            let mut second = export_bindings_to(&second_output).expect("second export");
            second.sort();
            assert_eq!(first, second);
            for (file, contents) in &first_contents {
                assert_eq!(
                    &read(&second_output, file),
                    contents,
                    "unstable output: {file}"
                );
            }

            let item = read(output, "LibraryItem.ts");
            for needle in [
                "primaryType: ItemType",
                "summary?: string",
                "securityLevel: SecurityLevel",
                "hasSecret: boolean",
                "saveMode: StorageMode",
                "mediaAssets?: Array<AssetPreviewMeta>",
                "category?: string",
                "format?: ItemFormat",
                "createdAt: string",
                "updatedAt: string",
                "revision: number",
            ] {
                assert!(
                    item.contains(needle),
                    "LibraryItem missing {needle}:\n{item}"
                );
            }
            assert!(read(output, "CaptureTextResult.ts").contains("jobId: string | null"));
            // The password capture keeps the description and the secret in one
            // input but only the description item in the result.
            let secret_input = read(output, "CaptureSecretInput.ts");
            for needle in [
                "description: string",
                "secret: string",
                "title?: string",
                "securityLevel?: SecurityLevel",
                "cloudPolicy?: CloudPolicy",
            ] {
                assert!(
                    secret_input.contains(needle),
                    "CaptureSecretInput missing {needle}:\n{secret_input}"
                );
            }
            assert!(read(output, "CaptureSecretResult.ts").contains("item: LibraryItem"));
            assert!(read(output, "CaptureSecretResult.ts").contains("jobId: string | null"));
            // The update keeps the secret optional in the request and the plaintext
            // behind a single-field result.
            let update_secret = read(output, "UpdateSecretInput.ts");
            for needle in [
                "itemId: string",
                "expectedRevision: number",
                "description?: string",
                "secret?: string",
            ] {
                assert!(
                    update_secret.contains(needle),
                    "UpdateSecretInput missing {needle}:\n{update_secret}"
                );
            }
            let reveal = read(output, "RevealSecretResult.ts");
            assert!(
                reveal.contains("secret: string"),
                "RevealSecretResult:\n{reveal}"
            );
            assert!(read(output, "CaptureFileInput.ts").contains("path: string"));
            assert!(read(output, "CaptureFileInput.ts").contains("enqueueParse: boolean"));
            assert!(read(output, "CaptureFileResult.ts").contains("jobId: string | null"));
            let url_input = read(output, "CaptureUrlInput.ts");
            assert!(url_input.contains("url: string"));
            assert!(url_input.contains("enqueueFetch: boolean"));
            let url_result = read(output, "CaptureUrlResult.ts");
            assert!(url_result.contains("item: LibraryItem"));
            assert!(url_result.contains("jobId: string | null"));
            assert!(read(output, "OpenItemUrlInput.ts").contains("itemId: string"));
            assert!(read(output, "SearchItemsResult.ts").contains("total: number"));
            // The category summary keeps the frozen `{name, count}` shape and a
            // JavaScript `number` counter.
            let category = read(output, "CategorySummary.ts");
            assert!(
                category
                    .contains("export type CategorySummary = { name: string, count: number, };"),
                "CategorySummary:\n{category}"
            );
            assert!(read(output, "ItemType.ts").contains("\"note\""));
            let security = read(output, "SecurityLevel.ts");
            for needle in ["\"normal\"", "\"private\"", "\"secret\""] {
                assert!(security.contains(needle), "SecurityLevel missing {needle}");
            }

            // The task-center DTO keeps the pre-M7 wire names and types.
            let job = read(output, "BackgroundJob.ts");
            for needle in [
                "itemId: string",
                "itemTitle: string | null",
                "type: string",
                "status: JobStatus",
                "nextAttemptAt: string | null",
            ] {
                assert!(
                    job.contains(needle),
                    "BackgroundJob missing {needle}:\n{job}"
                );
            }
            assert!(read(output, "JobCounts.ts").contains("retry_wait: number"));
            let details = read(output, "JobDetails.ts");
            assert!(details.contains("job: BackgroundJob"));
            assert!(details.contains("pipeline: PipelineRunDetails | null"));
            let pipeline = read(output, "PipelineRunDetails.ts");
            for needle in [
                "inputRevision: number",
                "settings: PipelineSettings",
                "stages: Array<PipelineStageRunDetails>",
                "logs: Array<PipelineLogEntryDetails>",
            ] {
                assert!(
                    pipeline.contains(needle),
                    "PipelineRunDetails missing {needle}"
                );
            }
            let stage_run = read(output, "PipelineStageRunDetails.ts");
            assert!(stage_run.contains("stageId: string"));
            assert!(stage_run.contains("stageName: string"));
            assert!(stage_run.contains("durationMs: number | null"));
            assert!(stage_run.contains("result: { [key in string]: JsonValue }"));
            let settings = read(output, "PipelineSettingsView.ts");
            assert!(settings.contains("settings: PipelineSettings"));
            assert!(settings.contains("definitions: Array<PipelineStageDefinition>"));
            let status = read(output, "JobStatus.ts");
            for needle in ["\"retry_wait\"", "\"cancelled\""] {
                assert!(status.contains(needle), "JobStatus missing {needle}");
            }

            // u64 wire counters must stay TypeScript `number`, never `bigint`.
            assert!(read(output, "AgentSessionList.ts").contains("total: number"));
            assert!(read(output, "AgentCitation.ts").contains("index: number"));

            // The M6 semantic-layer entry points: request DTOs keep optional
            // fields, result DTOs keep nullable fields, and the u64 counters stay
            // JavaScript numbers.
            let hybrid_input = read(output, "HybridSearchInput.ts");
            for needle in [
                "query: string",
                "limit?: number",
                "mode?: string",
                "category?: string",
                "tags?: Array<string>",
                "updatedAfter?: string",
                "updatedBefore?: string",
            ] {
                assert!(
                    hybrid_input.contains(needle),
                    "HybridSearchInput missing {needle}:\n{hybrid_input}"
                );
            }
            let hybrid_hit = read(output, "HybridSearchHit.ts");
            for needle in [
                "itemId: string",
                "documentId: string",
                "chunkId: string",
                "primaryType: string",
                "category: string | null",
                "summary?: string",
                "score: number",
                "updatedAt: string",
                "sourceLocator: string | null",
                "cloudPolicy: string",
                "securityLevel: string",
            ] {
                assert!(
                    hybrid_hit.contains(needle),
                    "HybridSearchHit missing {needle}:\n{hybrid_hit}"
                );
            }
            let hybrid_result = read(output, "HybridSearchResult.ts");
            assert!(hybrid_result.contains("count: number"));
            assert!(hybrid_result.contains("degraded: boolean"));
            assert!(hybrid_result.contains("degradedReason: string | null"));
            assert!(hybrid_result.contains("hits: Array<HybridSearchHit>"));
            let entity_input = read(output, "EntitySearchInput.ts");
            assert!(entity_input.contains("kind: string"));
            assert!(entity_input.contains("limit?: number"));
            let entity_hit = read(output, "EntitySearchHit.ts");
            assert!(entity_hit.contains("key: string"));
            assert!(entity_hit.contains("score: number"));
            assert!(entity_hit.contains("title: string | null"));
            assert!(entity_hit.contains("summary: string | null"));
            assert!(entity_hit.contains("itemCount: number"));
            let entity_result = read(output, "EntitySearchResult.ts");
            assert!(entity_result.contains("providerId: string"));
            assert!(entity_result.contains("model: string"));
            assert!(entity_result.contains("dimensions: number"));
            assert!(entity_result.contains("total: number"));
            assert!(entity_result.contains("hits: Array<EntitySearchHit>"));
            let update_input = read(output, "UpdateItemInput.ts");
            for needle in [
                "itemId: string",
                "expectedRevision: number",
                "title?: string",
                "summary?: string",
                "category?: string",
                "tags?: Array<string>",
                "cloudPolicy?: string",
            ] {
                assert!(
                    update_input.contains(needle),
                    "UpdateItemInput missing {needle}:\n{update_input}"
                );
            }

            let relation = read(output, "ItemRelationSummary.ts");
            for needle in [
                "relationId: string",
                "otherItemId: string",
                "otherTitle: string | null",
                "kind: string",
                "score: number",
                "sharedCategory: string | null",
                "sharedTags: Array<string>",
                "semanticSimilarity: number | null",
            ] {
                assert!(
                    relation.contains(needle),
                    "ItemRelationSummary missing {needle}:\n{relation}"
                );
            }

            // Persistent memory: the settings view keeps JavaScript numbers, the
            // two token-bearing types stay plain strings, and the entry DTOs keep
            // `null` for absent intent/cursor while never exposing the body,
            // subject filter or hashes.
            let memory_settings = read(output, "MemorySettingsView.ts");
            for needle in [
                "demandCollectionEnabled: boolean",
                "storeQueryText: boolean",
                "sessionPreferenceCandidates: boolean",
                "settingsRevision: number",
                "defaults: boolean",
            ] {
                assert!(
                    memory_settings.contains(needle),
                    "MemorySettingsView missing {needle}:\n{memory_settings}"
                );
            }
            let memory_settings_input = read(output, "MemorySettingsInput.ts");
            for needle in [
                "demandCollectionEnabled?: boolean",
                "storeQueryText?: boolean",
                "sessionPreferenceCandidates?: boolean",
            ] {
                assert!(
                    memory_settings_input.contains(needle),
                    "MemorySettingsInput missing {needle}:\n{memory_settings_input}"
                );
            }
            let confirmation_input = read(output, "MemoryConfirmationInput.ts");
            for needle in [
                "operation: string",
                "targetId?: string",
                "expectedRevision?: number",
            ] {
                assert!(
                    confirmation_input.contains(needle),
                    "MemoryConfirmationInput missing {needle}:\n{confirmation_input}"
                );
            }
            let confirmation = read(output, "MemoryConfirmationResult.ts");
            assert!(confirmation.contains("token: string"), "{confirmation}");
            assert!(confirmation.contains("operation: string"), "{confirmation}");
            let clear_input = read(output, "MemoryClearBehaviorHistoryInput.ts");
            assert!(
                clear_input.contains("confirmationToken: string"),
                "{clear_input}"
            );
            let clear_result = read(output, "MemoryClearBehaviorHistoryResult.ts");
            for needle in [
                "clearedEvents: number",
                "clearedDerivedDemands: number",
                "keptEntries: number",
                "occurredAt: string",
            ] {
                assert!(
                    clear_result.contains(needle),
                    "MemoryClearBehaviorHistoryResult missing {needle}:\n{clear_result}"
                );
            }
            let memory_entry = read(output, "MemoryEntrySummary.ts");
            for needle in [
                "entryId: string",
                "kind: string",
                "status: string",
                "origin: string",
                "isDerived: boolean",
                "pinned: boolean",
                "userConfirmed: boolean",
                "intent: string | null",
                "evidenceState: string",
                "revision: number",
                "updatedAt: string",
                "ref: string",
            ] {
                assert!(
                    memory_entry.contains(needle),
                    "MemoryEntrySummary missing {needle}:\n{memory_entry}"
                );
            }
            let memory_page = read(output, "MemoryEntryPage.ts");
            for needle in [
                "entries: Array<MemoryEntrySummary>",
                "count: number",
                "limit: number",
                "cursor: string | null",
            ] {
                assert!(
                    memory_page.contains(needle),
                    "MemoryEntryPage missing {needle}:\n{memory_page}"
                );
            }
            let memory_detail = read(output, "MemoryEntryDetail.ts");
            for needle in [
                "entry: MemoryEntrySummary",
                "content: string",
                "current: boolean",
                "nextOffset: number | null",
            ] {
                assert!(
                    memory_detail.contains(needle),
                    "MemoryEntryDetail missing {needle}:\n{memory_detail}"
                );
            }
            let memory_feedback = read(output, "MemoryFeedbackInput.ts");
            for needle in [
                "entryId: string",
                "action: string",
                "expectedRevision: number",
            ] {
                assert!(
                    memory_feedback.contains(needle),
                    "MemoryFeedbackInput missing {needle}:\n{memory_feedback}"
                );
            }
            // The per-call write grant stays optional on both agent inputs, so an
            // older frontend that omits it keeps the read-only behaviour.
            assert!(read(output, "AgentAskInput.ts").contains("confirmedTools?: Array<string>"));
            assert!(read(output, "AgentStartInput.ts").contains("confirmedTools?: Array<string>"));

            let stream = read(output, "AgentStreamEvent.ts");
            assert!(stream.contains("text?: string"));
            assert!(stream.contains("ok?: boolean"));
            let provider = read(output, "ModelProviderKind.ts");
            for needle in ["\"opencode_go\"", "\"openai_compatible\"", "\"ollama\""] {
                assert!(
                    provider.contains(needle),
                    "ModelProviderKind missing {needle}"
                );
            }

            // The write-only credential inputs generate TS types but have no
            // Rust Serialize/Debug implementation.
            assert!(read(output, "ModelProviderKeyInput.ts").contains("apiKey?: string"));
            assert!(read(output, "ModelSettings.ts").contains("activeProvider: string"));
            assert!(read(output, "ApiKeySource.ts").contains("\"environment\""));

            // Parsing settings stay text fields (the engine allowed-list lives in
            // inflow-parsing and is not duplicated in TypeScript).
            let parsing = read(output, "ParsingSettings.ts");
            for needle in [
                "ocrEngine: string",
                "windowsOcrLanguage: string",
                "fasterWhisperModel: string",
                "modelRenderer: string",
                "modelSnapshotSize: string",
                "modelSnapshotViews: string",
            ] {
                assert!(parsing.contains(needle), "ParsingSettings missing {needle}");
            }
            assert!(read(output, "ParsingStatus.ts").contains("model3d: ParsingEngineStatus"));
            assert!(read(output, "SnapshotPreviewMeta.ts").contains("snapshotId: string"));
            assert!(read(output, "Model3dSummary.ts").contains("triangleCount: number"));
            assert!(read(output, "ItemType.ts").contains("\"model_3d\""));
            assert!(read(output, "StorageSettings.ts").contains("defaultDataDir: string"));

            // whisper model acquisition: sizes stay JS numbers, the status
            // carries a file name/origin instead of any local path, and the
            // profile/origin enums keep their stable wire values.
            let model_status = read(output, "WhisperModelStatus.ts");
            for needle in [
                "engine: string",
                "mode: string",
                "configured: boolean",
                "available: boolean",
                "model: WhisperModelInfo | null",
                "profiles: Array<WhisperModelProfileInfo>",
            ] {
                assert!(
                    model_status.contains(needle),
                    "WhisperModelStatus missing {needle}:\n{model_status}"
                );
            }
            assert!(read(output, "WhisperModelInfo.ts").contains("name: string"));
            assert!(read(output, "WhisperModelInfo.ts").contains("sizeBytes: number"));
            let origin = read(output, "WhisperModelOrigin.ts");
            for needle in ["\"managed\"", "\"custom\""] {
                assert!(
                    origin.contains(needle),
                    "WhisperModelOrigin missing {needle}"
                );
            }
            let progress = read(output, "WhisperDownloadProgress.ts");
            assert!(progress.contains("downloadedBytes: number"));
            assert!(progress.contains("totalBytes: number"));
            assert!(progress.contains("profileId: string"));

            // External watch & power-saving DTO shapes.
            let watch_settings = read(output, "WatchSettings.ts");
            for needle in [
                "enabled: boolean",
                "watchFolders: boolean",
                "watchReferenceFiles: boolean",
                "watchManagedFiles: boolean",
                "powerMode: WatchPowerMode",
                "batteryPauseThresholdPercent: number",
                "deferHeavyOnBattery: boolean",
                "debounceSeconds: number",
                "autoPipelineMode: WatchAutoPipelineMode",
                "watchNetworkDrives: boolean",
                "extraIgnorePatterns: Array<string>",
            ] {
                assert!(
                    watch_settings.contains(needle),
                    "WatchSettings missing {needle}:\n{watch_settings}"
                );
            }
            let watch_status = read(output, "WatchRuntimeStatus.ts");
            for needle in [
                "running: boolean",
                "powerProfile: PowerProfile",
                "osHandleCount: number",
                "activeTargets: number",
                "deferredTargets: number",
            ] {
                assert!(
                    watch_status.contains(needle),
                    "WatchRuntimeStatus missing {needle}:\n{watch_status}"
                );
            }
            assert!(read(output, "ItemWatchStatus.ts").contains("effectiveEnabled: boolean"));
            assert!(read(output, "SetItemWatchModeInput.ts").contains("watchMode: string"));
            assert!(read(output, "WatchReconcileResult.ts").contains("checkedTargets: number"));
            assert!(read(output, "LibraryItem.ts").contains("watchStatus?: ItemWatchStatus"));
            assert!(read(output, "LibraryItem.ts")
                .contains("linkedWebpages?: Array<LinkedWebpageSummary>"));
            assert!(read(output, "HybridSearchHit.ts")
                .contains("linkedWebpages?: Array<LinkedWebpageSummary>"));
            let linked_webpage = read(output, "LinkedWebpageSummary.ts");
            for needle in [
                "itemId: string",
                "url: string",
                "title: string",
                "summary?: string",
                "fetched: boolean",
                "assetPreview?: AssetPreviewMeta",
            ] {
                assert!(
                    linked_webpage.contains(needle),
                    "LinkedWebpageSummary missing {needle}:\n{linked_webpage}"
                );
            }
            let reanalyze = read(output, "ReanalyzeItemResult.ts");
            for needle in [
                "item: LibraryItem",
                "jobId: string",
                "jobType: string",
                "alreadyActive: boolean",
            ] {
                assert!(
                    reanalyze.contains(needle),
                    "ReanalyzeItemResult missing {needle}:\n{reanalyze}"
                );
            }
            let web_tools_settings = read(output, "WebToolsSettings.ts");
            for needle in [
                "enabled: boolean",
                "deepseekBaseUrl: string",
                "apiKeyConfigured: boolean",
            ] {
                assert!(
                    web_tools_settings.contains(needle),
                    "WebToolsSettings missing {needle}:\n{web_tools_settings}"
                );
            }
            let web_tools_update = read(output, "UpdateWebToolsSettingsInput.ts");
            for needle in [
                "enabled?: boolean",
                "deepseekBaseUrl?: string",
                "apiKey?: string",
                "clearApiKey?: boolean",
            ] {
                assert!(
                    web_tools_update.contains(needle),
                    "UpdateWebToolsSettingsInput missing {needle}:\n{web_tools_update}"
                );
            }
            let web_tools_test_in = read(output, "TestWebToolsInput.ts");
            for needle in [
                "deepseekBaseUrl?: string",
                "apiKey?: string",
                "testUrl?: string",
            ] {
                assert!(
                    web_tools_test_in.contains(needle),
                    "TestWebToolsInput missing {needle}:\n{web_tools_test_in}"
                );
            }
            let web_tools_test_out = read(output, "TestWebToolsResult.ts");
            for needle in [
                "ok: boolean",
                "endpoint: string",
                "testedUrl: string",
                "fetchedTitle?: string",
                "contentChars: number",
                "latencyMs: number",
            ] {
                assert!(
                    web_tools_test_out.contains(needle),
                    "TestWebToolsResult missing {needle}:\n{web_tools_test_out}"
                );
            }

            let mut checked_in_files = Vec::new();
            for entry in std::fs::read_dir(Path::new(GENERATED_DIR)).expect("checked-in dir") {
                let path = entry.expect("checked-in entry").path();
                if path.extension().and_then(|value| value.to_str()) == Some("ts") {
                    checked_in_files.push(
                        path.file_name()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
            }
            checked_in_files.sort();
            assert_eq!(checked_in_files, first, "stale extra or missing binding");

            for (file, contents) in &first_contents {
                assert!(
                    !contents.contains("bigint"),
                    "generated/{file} uses a non-JSON bigint: {contents}"
                );
                for line in contents.lines() {
                    let has_any = line
                        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                        .any(|word| word == "any");
                    assert!(!has_any, "generated/{file} contains any: {line}");
                }
                // Git on Windows with `core.autocrlf=true` may check out LF files with CRLF.
                let checked_in = read(Path::new(GENERATED_DIR), file).replace("\r\n", "\n");
                assert_eq!(&checked_in, contents, "stale checked-in binding: {file}");
            }
        });
    }

    #[test]
    fn checked_in_core_fixtures_match_the_live_export() {
        inflow_testkit::with_temp_dir(|directory| {
            let mut exported = export_fixtures_to(directory).expect("fixture export");
            exported.sort();
            assert_eq!(
                exported,
                vec![
                    PIPELINE_DEFINITIONS_FILE.to_owned(),
                    WHISPER_CATALOG_FILE.to_owned()
                ],
                "unexpected fixture file list"
            );

            for file in &exported {
                let live = read(directory, file);
                let checked_in = std::fs::read_to_string(Path::new(FIXTURES_DIR).join(file))
                    .unwrap_or_else(|error| {
                        panic!(
                            "missing checked-in fixture {file}: {error}; rerun \
                             `cargo run -p inflow-core --bin export -- --fixtures desktop/src/test/fixtures`"
                        )
                    })
                    .replace("\r\n", "\n");
                assert_eq!(
                    checked_in, live,
                    "stale checked-in fixture {file}: rerun \
                     `cargo run -p inflow-core --bin export -- --fixtures desktop/src/test/fixtures`"
                );
            }

            // The byte comparison alone would also pass if the export silently
            // stopped emitting the frozen contracts, so pin the expected shape.
            let pipeline: serde_json::Value =
                serde_json::from_str(&read(directory, PIPELINE_DEFINITIONS_FILE))
                    .expect("pipeline fixture is valid JSON");
            let stages = pipeline.as_array().expect("pipeline fixture is an array");
            let stage_ids: Vec<&str> = stages
                .iter()
                .map(|stage| stage["id"].as_str().unwrap_or_default())
                .collect();
            assert_eq!(
                stage_ids,
                vec![
                    "semantic_classification",
                    "relation_build",
                    "narrative_update",
                    "semantic_index",
                    "folder_synthesis"
                ]
            );
            let allow_cloud: Vec<&serde_json::Value> = stages
                .iter()
                .flat_map(|stage| {
                    stage["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|option| option["key"] == "allow_cloud")
                })
                .collect();
            assert_eq!(
                allow_cloud.len(),
                4,
                "agent stages, remote-embedding stage and folder synthesis opt in to cloud"
            );
            for option in allow_cloud {
                assert_eq!(option["kind"], "boolean");
                assert_eq!(option["default"], true);
            }

            let whisper: serde_json::Value =
                serde_json::from_str(&read(directory, WHISPER_CATALOG_FILE))
                    .expect("whisper fixture is valid JSON");
            let profiles = whisper.as_array().expect("whisper fixture is an array");
            assert_eq!(profiles.len(), 7);
            for profile in profiles {
                assert!(profile.get("url").is_none(), "fixture must not carry a URL");
                assert!(
                    profile.get("path").is_none(),
                    "fixture must not carry a path"
                );
                let sha1 = profile["sha1"].as_str().expect("sha1 is a string");
                assert_eq!(sha1.len(), 40);
                assert!(sha1.chars().all(|character| character.is_ascii_hexdigit()));
                assert_eq!(
                    profile["fileName"],
                    format!("ggml-{}.bin", profile["id"].as_str().unwrap_or_default())
                );
            }
        });
    }
}

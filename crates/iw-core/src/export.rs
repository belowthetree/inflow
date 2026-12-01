//! Deterministic `ts-rs` export for the desktop vertical slice.

use std::path::Path;
use ts_rs::{Config, ExportError, TS};

use crate::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentCitation, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentSessionMessage, AgentSessionSummary,
    AgentStartInput, AgentStreamEvent, ApiKeySource, BackgroundJob, CaptureFileInput,
    CaptureFileResult, CaptureTextInput, CaptureTextResult, DeleteItemResult, JobCounts,
    JobDetails, JobStatus, LibraryItem, ModelList, ModelListInput, ModelProbe, ModelProbeInput,
    ModelProviderInput, ModelProviderKeyInput, ModelProviderKind, ModelProviderSettings,
    ModelProvidersPatch, ModelSettings, NarrativeSummary, ParsingEngineStatus, ParsingSettings,
    ParsingStatus, PipelineLogEntryDetails, PipelineModelInput, PipelineModelOption,
    PipelineModelSettings, PipelineOptionDefinition, PipelineOptionKind, PipelineRunDetails,
    PipelineSettingValue, PipelineSettings, PipelineSettingsView, PipelineStageDefinition,
    PipelineStageRunDetails, PipelineStageSetting, SearchItemsResult, StorageSettings,
    StorageSource, WhisperDownloadCancelResult, WhisperDownloadProgress, WhisperModelInfo,
    WhisperModelOrigin, WhisperModelProfileInfo, WhisperModelStatus,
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
    CaptureFileInput::export_all(&config)?;
    CaptureFileResult::export_all(&config)?;
    LibraryItem::export_all(&config)?;
    SearchItemsResult::export_all(&config)?;
    DeleteItemResult::export_all(&config)?;
    BackgroundJob::export_all(&config)?;
    JobCounts::export_all(&config)?;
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
    write_index(output)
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
        "// Generated by `cargo run -p iw-core --bin export`; do not edit by hand.\n\n",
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
        iw_testkit::with_temp_dir(|directory| {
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
                "securityLevel: SecurityLevel",
                "saveMode: StorageMode",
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
            assert!(read(output, "CaptureFileInput.ts").contains("path: string"));
            assert!(read(output, "CaptureFileInput.ts").contains("enqueueParse: boolean"));
            assert!(read(output, "CaptureFileResult.ts").contains("jobId: string | null"));
            assert!(read(output, "SearchItemsResult.ts").contains("total: number"));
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
            // iw-parsing and is not duplicated in TypeScript).
            let parsing = read(output, "ParsingSettings.ts");
            for needle in [
                "ocrEngine: string",
                "windowsOcrLanguage: string",
                "fasterWhisperModel: string",
            ] {
                assert!(parsing.contains(needle), "ParsingSettings missing {needle}");
            }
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
                let checked_in = read(Path::new(GENERATED_DIR), file);
                assert_eq!(&checked_in, contents, "stale checked-in binding: {file}");
            }
        });
    }
}

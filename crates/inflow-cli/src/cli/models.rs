use super::args::{ModelDownloadArgs, ModelImportArgs, ModelUseArgs};
use super::present::{
    emit_model_status, model_status_value, origin_label, print_json, profile_line, yes_no,
};

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use std::io::Write;

// ----------------------------------------------------------------------
// whisper.cpp model acquisition
// ----------------------------------------------------------------------

pub(super) fn handle_models_status(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let status = core.whisper_model_status()?;
    if json {
        print_json(out, &success_envelope(model_status_value(&status)?));
        return Ok(());
    }
    let _ = writeln!(out, "ASR engine: {} ({})", status.engine, status.mode);
    let _ = writeln!(out, "available: {}", yes_no(status.available));
    let _ = writeln!(out, "detail: {}", status.detail);
    match &status.model {
        Some(model) => {
            let _ = writeln!(
                out,
                "model: {} ({} bytes, {})",
                model.name,
                model.size_bytes,
                origin_label(model.origin)
            );
        }
        None => {
            let _ = writeln!(out, "model: not configured");
        }
    }
    let _ = writeln!(out, "catalog: {} fixed profile(s)", status.profiles.len());
    Ok(())
}

pub(super) fn handle_models_list(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let profiles = core.whisper_model_profiles();
    if json {
        let data = serde_json::to_value(&profiles)
            .map_err(|_| IwError::internal("failed to serialize the whisper model catalog"))?;
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    if profiles.is_empty() {
        let _ = writeln!(out, "No whisper model profiles are compiled in.");
        return Ok(());
    }
    for profile in &profiles {
        let _ = writeln!(out, "{}", profile_line(profile));
    }
    Ok(())
}

pub(super) fn handle_models_download(
    args: &ModelDownloadArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    if !json {
        let _ = writeln!(
            out,
            "Downloading whisper model '{}' (SHA1 verified, resumable)…",
            args.profile
        );
    }
    let status = core.download_whisper_model(&args.profile)?;
    emit_model_status(out, json, &status)
}

pub(super) fn handle_models_import(
    args: &ModelImportArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let status = core.import_whisper_model(&args.path)?;
    emit_model_status(out, json, &status)
}

pub(super) fn handle_models_use(
    args: &ModelUseArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let status = core.set_whisper_model_path(&args.path)?;
    emit_model_status(out, json, &status)
}

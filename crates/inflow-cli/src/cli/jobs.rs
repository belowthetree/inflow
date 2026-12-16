use super::args::{JobIdArgs, JobsArgs, ProcessArgs};
use super::messages::pick;
use super::present::{print_jobs, print_json, text_field};
use super::u32_arg;

use crate::contracts::success_envelope;
use chrono::{DateTime, SecondsFormat, Utc};
use inflow_core::{IwCore, IwError, Job};
use serde_json::{json, Value};
use std::io::Write;

// ----------------------------------------------------------------------
// Jobs
// ----------------------------------------------------------------------

pub(super) fn handle_jobs(
    args: &JobsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let offset = u32_arg(args.offset, "offset")?;
    let data = core.list_jobs(
        args.status.as_deref(),
        args.item_id.as_deref(),
        limit,
        offset,
    )?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_jobs(&data, core.runtime_locale(), out);
    Ok(())
}

pub(super) fn handle_retry(
    args: &JobIdArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let job = core.retry_job(&args.job_id)?;
    if json {
        print_json(out, &success_envelope(job));
    } else {
        let _ = writeln!(
            out,
            "{} {} (status={})",
            pick(core.runtime_locale(), "已入队", "Queued"),
            text_field(&job, "id"),
            text_field(&job, "status")
        );
    }
    Ok(())
}

pub(super) fn handle_cancel(
    args: &JobIdArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let job = core.cancel_job(&args.job_id)?;
    if json {
        print_json(out, &success_envelope(job));
    } else {
        let _ = writeln!(
            out,
            "{} {} (status={})",
            pick(core.runtime_locale(), "已取消", "Cancelled"),
            text_field(&job, "id"),
            text_field(&job, "status")
        );
    }
    Ok(())
}

pub(super) fn handle_process(
    args: &ProcessArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    // Python's `process_jobs(max_jobs=None)` runs until idle; the embedded
    // worker takes a hard cap, so an omitted flag means "no practical cap".
    let max_jobs = match args.max_jobs {
        None => usize::MAX,
        Some(value) if value < 0 => {
            return Err(IwError::validation(
                "max_jobs",
                "max_jobs must be a non-negative integer",
            ))
        }
        Some(value) => usize::try_from(value).unwrap_or(usize::MAX),
    };
    let jobs = core.process_jobs(max_jobs)?;
    let payloads: Vec<Value> = jobs.iter().map(job_payload).collect();
    let data = json!({"jobs": payloads, "count": payloads.len()});
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let locale = core.runtime_locale();
    if payloads.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无就绪任务。", "No ready jobs."));
        return Ok(());
    }
    for job in &payloads {
        let _ = writeln!(
            out,
            "{}  {}  item={}  progress={}",
            text_field(job, "id"),
            text_field(job, "status"),
            text_field(job, "item_id"),
            text_field(job, "progress")
        );
        if let Some(error_code) = job.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(
                out,
                "  {}: {error_code}: {}",
                pick(locale, "错误", "error"),
                job.get("error_message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
        }
    }
    Ok(())
}

/// The Python `Job.to_dict()` shape for jobs returned by `process_jobs`.
pub(super) fn job_payload(job: &Job) -> Value {
    json!({
        "id": job.id().to_string(),
        "item_id": job.item_id().map(|item_id| item_id.to_string()),
        "subject_type": job.subject_type().as_str(),
        "subject_id": job.subject_id(),
        "item_revision": job.item_revision(),
        "index_generation": job.index_generation(),
        "embedding_generation": job.embedding_generation(),
        "type": job.job_type().as_str(),
        "status": job.status().as_str(),
        "priority": job.priority(),
        "idempotency_key": job.idempotency_key(),
        "attempts": job.attempts(),
        "max_attempts": job.max_attempts(),
        "lease_expires_at": job.lease_expires_at().map(timestamp),
        "next_attempt_at": job.next_attempt_at().map(timestamp),
        "progress": job.progress(),
        "error_code": job.error_code(),
        "error_message": job.error_message(),
        "created_at": timestamp(job.created_at()),
        "updated_at": timestamp(job.updated_at()),
        "started_at": job.started_at().map(timestamp),
        "finished_at": job.finished_at().map(timestamp),
    })
}

pub(super) fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, false)
}

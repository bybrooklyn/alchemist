//! Job CRUD, batch operations, queue control handlers.

use super::{AppState, api_error_response, api_ok_response, is_row_not_found};
use crate::db::{Job, JobState};
use crate::error::Result;
use crate::explanations::Explanation;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path as FsPath, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Serialize)]
struct BlockedJob {
    id: i64,
    status: JobState,
}

#[derive(Serialize)]
struct BlockedJobsResponse {
    message: String,
    blocked: Vec<BlockedJob>,
}

#[derive(Deserialize)]
pub(crate) struct EnqueueJobPayload {
    path: String,
}

#[derive(Serialize)]
pub(crate) struct EnqueueJobResponse {
    pub(crate) enqueued: bool,
    pub(crate) message: String,
}

pub(crate) fn blocked_jobs_response(message: impl Into<String>, blocked: &[Job]) -> Response {
    let payload = BlockedJobsResponse {
        message: message.into(),
        blocked: blocked
            .iter()
            .map(|job| BlockedJob {
                id: job.id,
                status: job.status,
            })
            .collect(),
    };
    (StatusCode::CONFLICT, axum::Json(payload)).into_response()
}

fn resolve_source_root(path: &FsPath, watch_dirs: &[crate::db::WatchDir]) -> Option<PathBuf> {
    watch_dirs
        .iter()
        .map(|watch_dir| PathBuf::from(&watch_dir.path))
        .filter(|watch_dir| path.starts_with(watch_dir))
        .max_by_key(|watch_dir| watch_dir.components().count())
}

async fn purge_resume_sessions_for_jobs(state: &AppState, ids: &[i64]) {
    let sessions = match state.db.get_resume_sessions_by_job_ids(ids).await {
        Ok(sessions) => sessions,
        Err(err) => {
            tracing::warn!("Failed to load resume sessions for purge: {}", err);
            return;
        }
    };

    for session in sessions {
        if let Err(err) = state.db.delete_resume_session(session.job_id).await {
            tracing::warn!(
                job_id = session.job_id,
                "Failed to delete resume session rows: {err}"
            );
            continue;
        }

        let temp_dir = PathBuf::from(&session.temp_dir);
        if temp_dir.exists()
            && let Err(err) = tokio::fs::remove_dir_all(&temp_dir).await
        {
            tracing::warn!(
                job_id = session.job_id,
                path = %temp_dir.display(),
                "Failed to remove resume temp dir: {err}"
            );
        }
    }
}

pub(crate) async fn enqueue_job_from_submitted_path(
    state: &AppState,
    submitted_path: &str,
) -> std::result::Result<EnqueueJobResponse, (StatusCode, &'static str, String)> {
    if submitted_path.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "ENQUEUE_PATH_EMPTY",
            "Path must not be empty.".to_string(),
        ));
    }

    let requested_path = PathBuf::from(submitted_path);
    if !requested_path.is_absolute() {
        return Err((
            StatusCode::BAD_REQUEST,
            "ENQUEUE_PATH_NOT_ABSOLUTE",
            "Path must be absolute.".to_string(),
        ));
    }

    let canonical_path = match tokio::fs::canonicalize(&requested_path).await {
        Ok(path) => path,
        Err(err) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "ENQUEUE_PATH_UNRESOLVED",
                format!("Unable to resolve path: {err}"),
            ));
        }
    };

    let metadata = match tokio::fs::metadata(&canonical_path).await {
        Ok(metadata) => metadata,
        Err(err) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "ENQUEUE_METADATA_READ_FAILED",
                format!("Unable to read file metadata: {err}"),
            ));
        }
    };
    if !metadata.is_file() {
        return Err((
            StatusCode::BAD_REQUEST,
            "ENQUEUE_PATH_NOT_FILE",
            "Path must point to a file.".to_string(),
        ));
    }

    // Loaded once and reused for both the allow-list check and source-root
    // resolution below. Previously this was fetched twice, and the first fetch
    // swallowed its error — a database blip silently narrowed the allow-list and
    // rejected a legitimate path as FORBIDDEN, while the second fetch of the same
    // data correctly returned a 500.
    let watch_dirs = match state.db.get_watch_dirs().await {
        Ok(watch_dirs) => watch_dirs,
        Err(err) => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "ENQUEUE_WATCH_DIRS_LOAD_FAILED",
                err.to_string(),
            ));
        }
    };

    // Security check: path must be inside an allowed root
    let mut allowed_roots: Vec<PathBuf> = {
        let config = state.config.read().await;
        config
            .scanner
            .directories
            .iter()
            .map(PathBuf::from)
            .collect()
    };
    allowed_roots.extend(watch_dirs.iter().map(|wd| PathBuf::from(&wd.path)));

    let mut is_allowed = false;
    for root in allowed_roots {
        if let Ok(canonical_root) = tokio::fs::canonicalize(&root).await
            && canonical_path.starts_with(&canonical_root)
        {
            is_allowed = true;
            break;
        }
    }

    if !is_allowed {
        return Err((
            StatusCode::FORBIDDEN,
            "ENQUEUE_PATH_FORBIDDEN",
            "Access to this path is restricted. It must be within a configured library folder."
                .to_string(),
        ));
    }

    let extension = canonical_path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    let supported = crate::media::scanner::Scanner::new().extensions;
    if extension
        .as_deref()
        .is_none_or(|value| !supported.iter().any(|candidate| candidate == value))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "ENQUEUE_UNSUPPORTED_TYPE",
            "File type is not supported for enqueue.".to_string(),
        ));
    }

    let discovered = crate::media::pipeline::DiscoveredMedia {
        path: canonical_path.clone(),
        mtime: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        source_root: resolve_source_root(&canonical_path, &watch_dirs),
    };

    match crate::media::pipeline::enqueue_discovered_with_db(state.db.as_ref(), discovered).await {
        Ok(true) => Ok(EnqueueJobResponse {
            enqueued: true,
            message: format!("Enqueued {}.", canonical_path.display()),
        }),
        Ok(false) => Ok(EnqueueJobResponse {
            enqueued: false,
            message: "File was not enqueued because it matched existing output or dedupe rules."
                .to_string(),
        }),
        Err(err) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "ENQUEUE_FAILED",
            err.to_string(),
        )),
    }
}

pub(crate) async fn enqueue_job_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<EnqueueJobPayload>,
) -> impl IntoResponse {
    match enqueue_job_from_submitted_path(state.as_ref(), payload.path.trim()).await {
        Ok(res) => axum::Json(res).into_response(),
        Err((status, code, msg)) => api_error_response(status, code, msg),
    }
}

pub(crate) async fn request_job_cancel(state: &AppState, job: &Job) -> Result<bool> {
    match job.status {
        JobState::Queued => {
            state.transcoder.add_cancel_request(job.id).await;
            if let Err(err) = state
                .db
                .update_job_status(job.id, JobState::Cancelled)
                .await
            {
                state.transcoder.remove_cancel_request(job.id).await;
                return Err(err);
            }
            state.transcoder.remove_cancel_request(job.id).await;
            // A queued job can hold segments from an interrupted earlier run.
            purge_resume_sessions_for_jobs(state, &[job.id]).await;
            Ok(true)
        }
        JobState::Analyzing | JobState::Resuming => {
            state.transcoder.add_cancel_request(job.id).await;
            if !state.transcoder.cancel_job(job.id) {
                state.transcoder.remove_cancel_request(job.id).await;
                return Ok(false);
            }
            if let Err(err) = state
                .db
                .update_job_status(job.id, JobState::Cancelled)
                .await
            {
                state.transcoder.remove_cancel_request(job.id).await;
                return Err(err);
            }
            state.transcoder.remove_cancel_request(job.id).await;
            Ok(true)
        }
        JobState::Encoding | JobState::Remuxing => {
            state.transcoder.add_cancel_request(job.id).await;
            if state.transcoder.cancel_job(job.id) {
                Ok(true)
            } else {
                state.transcoder.remove_cancel_request(job.id).await;
                Ok(false)
            }
        }
        _ => Ok(false),
    }
}

#[derive(Deserialize)]
pub(crate) struct JobTableParams {
    limit: Option<i64>,
    page: Option<i64>,
    status: Option<String>,
    search: Option<String>,
    sort: Option<String>,
    sort_by: Option<String>,
    sort_desc: Option<bool>,
    archived: Option<String>,
    reason_code: Option<String>,
    failure_code: Option<String>,
}

pub(crate) async fn jobs_table_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(params): axum::extract::Query<JobTableParams>,
) -> impl IntoResponse {
    let JobTableParams {
        limit,
        page,
        status,
        search,
        sort,
        sort_by,
        sort_desc,
        archived,
        reason_code,
        failure_code,
    } = params;

    let limit = limit.unwrap_or(50).clamp(1, 200);
    let page = page.unwrap_or(1).max(1);
    // Saturating: an absurd `?page=` (up to i64::MAX) would otherwise overflow —
    // a panic in a debug build, and a negative OFFSET in a release one.
    let offset = page.saturating_sub(1).saturating_mul(limit);

    let statuses = if let Some(s) = status {
        let mut list = Vec::new();
        for raw in s.split(',').map(str::trim).filter(|x| !x.is_empty()) {
            match serde_json::from_value::<JobState>(serde_json::Value::String(raw.to_string())) {
                Ok(parsed) => list.push(parsed),
                Err(_) => {
                    return api_error_response(
                        StatusCode::BAD_REQUEST,
                        "INVALID_JOB_STATUS_FILTER",
                        format!("Unknown job status: {}", raw),
                    )
                    .into_response();
                }
            }
        }
        if list.is_empty() { None } else { Some(list) }
    } else {
        None
    };

    let archived = match archived.as_deref() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(_) | None => Some(false),
    };

    match state
        .db
        .get_jobs_filtered(crate::db::JobFilterQuery {
            limit,
            offset,
            statuses,
            search,
            sort_by: sort_by.or(sort),
            sort_desc: sort_desc.unwrap_or(false),
            archived,
            reason_code: reason_code.filter(|s| !s.is_empty()),
            failure_code: failure_code.filter(|s| !s.is_empty()),
        })
        .await
    {
        Ok(jobs) => {
            let job_ids = jobs.iter().map(|job| job.id).collect::<Vec<_>>();
            let explanations = match state.db.get_job_decision_explanations(&job_ids).await {
                Ok(explanations) => explanations,
                Err(e) => {
                    return api_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "GET_EXPLANATIONS_FAILED",
                        e.to_string(),
                    );
                }
            };
            let failure_explanations = match state.db.get_job_failure_explanations(&job_ids).await {
                Ok(explanations) => explanations,
                Err(e) => {
                    return api_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "GET_EXPLANATIONS_FAILED",
                        e.to_string(),
                    );
                }
            };

            let payload = jobs
                .into_iter()
                .map(|job| JobResponse {
                    decision_explanation: explanations.get(&job.id).cloned(),
                    failure_explanation: failure_explanations.get(&job.id).cloned(),
                    job,
                })
                .collect::<Vec<_>>();

            axum::Json(payload).into_response()
        }
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "GET_JOBS_FAILED",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
pub(crate) struct BatchActionPayload {
    action: String,
    ids: Vec<i64>,
}

pub(crate) async fn batch_jobs_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<BatchActionPayload>,
) -> impl IntoResponse {
    let jobs = match state.db.get_jobs_by_ids(&payload.ids).await {
        Ok(jobs) => jobs,
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "BATCH_JOBS_LOAD_FAILED",
                e.to_string(),
            );
        }
    };

    match payload.action.as_str() {
        "cancel" => {
            // Collect IDs that can be immediately set to Cancelled in the DB.
            let mut immediate_ids: Vec<i64> = Vec::new();
            let mut active_count: u64 = 0;

            for job in &jobs {
                match job.status {
                    JobState::Queued => {
                        state.transcoder.add_cancel_request(job.id).await;
                        immediate_ids.push(job.id);
                    }
                    JobState::Analyzing | JobState::Resuming => {
                        state.transcoder.add_cancel_request(job.id).await;
                        if state.transcoder.cancel_job(job.id) {
                            immediate_ids.push(job.id);
                        } else {
                            state.transcoder.remove_cancel_request(job.id).await;
                        }
                    }
                    JobState::Encoding | JobState::Remuxing => {
                        state.transcoder.add_cancel_request(job.id).await;
                        if state.transcoder.cancel_job(job.id) {
                            active_count += 1;
                        } else {
                            state.transcoder.remove_cancel_request(job.id).await;
                        }
                    }
                    _ => {}
                }
            }

            // Single batch DB update instead of N individual queries.
            let mut immediate_count = 0_u64;
            if !immediate_ids.is_empty() {
                match state.db.batch_cancel_jobs(&immediate_ids).await {
                    Ok(count) => {
                        immediate_count = count;
                    }
                    Err(e) => {
                        for id in &immediate_ids {
                            state.transcoder.remove_cancel_request(*id).await;
                        }
                        return api_error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "BATCH_CANCEL_FAILED",
                            e.to_string(),
                        );
                    }
                }
                // Remove cancel requests for jobs already resolved in DB.
                for id in &immediate_ids {
                    state.transcoder.remove_cancel_request(*id).await;
                }
            }

            let count = immediate_count + active_count;
            axum::Json(serde_json::json!({ "count": count })).into_response()
        }
        "delete" | "restart" => {
            let blocked: Vec<_> = jobs.iter().filter(|job| job.is_active()).cloned().collect();
            if !blocked.is_empty() {
                return blocked_jobs_response(
                    format!("{} is blocked while jobs are active", payload.action),
                    &blocked,
                );
            }

            // De-duplicate requested ids so a repeated id can't manufacture a
            // false count mismatch below.
            let mut ids = payload.ids.clone();
            ids.sort_unstable();
            ids.dedup();

            // Atomic pre-check: `get_jobs_by_ids` already filters `archived = 0`,
            // and the `blocked` guard above guarantees no job in `jobs` is active,
            // so every fetched job is eligible to be mutated. If any requested id
            // is missing (nonexistent or archived), reject before touching the DB
            // rather than half-applying the batch and orphaning resume sessions.
            if jobs.len() != ids.len() {
                return api_error_response(
                    StatusCode::CONFLICT,
                    "BATCH_ACTION_CONFLICT",
                    "Some jobs could not be modified because they are active, archived, or do not exist.",
                );
            }

            let result = if payload.action == "delete" {
                for id in &ids {
                    state.transcoder.remove_cancel_request(*id).await;
                }
                state.db.batch_delete_jobs(&ids).await
            } else {
                state.db.batch_restart_jobs(&ids).await
            };

            match result {
                Ok(count) => {
                    if payload.action == "delete" {
                        purge_resume_sessions_for_jobs(state.as_ref(), &ids).await;
                    }
                    axum::Json(serde_json::json!({ "count": count })).into_response()
                }
                Err(e) => api_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "BATCH_ACTION_FAILED",
                    e.to_string(),
                ),
            }
        }
        _ => api_error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_BATCH_ACTION",
            "Invalid action",
        ),
    }
}

pub(crate) async fn cancel_job_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.get_job_by_id(id).await {
        Ok(Some(job)) => match request_job_cancel(&state, &job).await {
            Ok(true) => api_ok_response(),
            // UX-15: cancelling a job that is not cancellable must not
            // look like success — the UI toasts whatever this returns.
            Ok(false) => api_error_response(
                StatusCode::CONFLICT,
                "CANCEL_NOTHING_TO_CANCEL",
                "Job is not in a cancellable state.",
            ),
            Err(e) if is_row_not_found(&e) => {
                api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
            }
            Err(e) => api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "CANCEL_JOB_FAILED",
                e.to_string(),
            ),
        },
        Ok(None) => api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found"),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "GET_JOB_FAILED",
            e.to_string(),
        ),
    }
}

pub(crate) async fn restart_failed_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.restart_failed_jobs().await {
        Ok(count) => {
            let message = if count == 0 {
                "No failed or cancelled jobs were waiting to be retried.".to_string()
            } else if count == 1 {
                "Queued 1 failed or cancelled job for retry.".to_string()
            } else {
                format!("Queued {count} failed or cancelled jobs for retry.")
            };
            axum::Json(serde_json::json!({ "count": count, "message": message })).into_response()
        }
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RESTART_FAILED_JOBS_FAILED",
            err.to_string(),
        ),
    }
}

pub(crate) async fn clear_completed_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let completed_job_ids = match state.db.get_jobs_by_status(JobState::Completed).await {
        Ok(jobs) => jobs.into_iter().map(|job| job.id).collect::<Vec<_>>(),
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_COMPLETED_JOBS_FAILED",
                e.to_string(),
            );
        }
    };
    match state.db.clear_completed_jobs().await {
        Ok(count) => {
            purge_resume_sessions_for_jobs(state.as_ref(), &completed_job_ids).await;
            let message = if count == 0 {
                "No completed jobs were waiting to be cleared.".to_string()
            } else if count == 1 {
                "Cleared 1 completed job from the queue. Historical stats were preserved."
                    .to_string()
            } else {
                format!(
                    "Cleared {count} completed jobs from the queue. Historical stats were preserved."
                )
            };
            axum::Json(serde_json::json!({ "count": count, "message": message })).into_response()
        }
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "CLEAR_COMPLETED_FAILED",
            err.to_string(),
        ),
    }
}

pub(crate) async fn restart_job_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.get_job_by_id(id).await {
        Ok(Some(job)) => {
            if job.is_active() {
                return blocked_jobs_response("restart is blocked while the job is active", &[job]);
            }
            if let Err(e) = state.db.batch_restart_jobs(&[job.id]).await {
                return api_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "RESTART_JOB_FAILED",
                    e.to_string(),
                );
            }
            api_ok_response()
        }
        Ok(None) => api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found"),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "GET_JOB_FAILED",
            e.to_string(),
        ),
    }
}

pub(crate) async fn delete_job_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let job = match state.db.get_job_by_id(id).await {
        Ok(Some(job)) => job,
        Ok(None) => {
            return api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found");
        }
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_JOB_FAILED",
                e.to_string(),
            );
        }
    };

    if job.is_active() {
        return blocked_jobs_response("delete is blocked while the job is active", &[job]);
    }

    state.transcoder.remove_cancel_request(id).await;

    match state.db.delete_job(id).await {
        Ok(_) => {
            purge_resume_sessions_for_jobs(state.as_ref(), &[id]).await;
            api_ok_response()
        }
        Err(e) if is_row_not_found(&e) => {
            api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
        }
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DELETE_JOB_FAILED",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
pub(crate) struct UpdateJobPriorityPayload {
    priority: i32,
}

pub(crate) async fn update_job_priority_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    axum::Json(payload): axum::Json<UpdateJobPriorityPayload>,
) -> impl IntoResponse {
    match state.db.set_job_priority(id, payload.priority).await {
        Ok(true) => axum::Json(serde_json::json!({ "id": id, "priority": payload.priority }))
            .into_response(),
        Ok(false) => api_error_response(
            StatusCode::CONFLICT,
            "PRIORITY_JOB_INELIGIBLE",
            "Job priority can only be changed while the job is queued and unarchived.",
        ),
        Err(e) if is_row_not_found(&e) => {
            api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found")
        }
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SET_PRIORITY_FAILED",
            e.to_string(),
        ),
    }
}

#[derive(Serialize)]
pub(crate) struct EncodeHistoryRun {
    run_number: usize,
    current: bool,
    outcome: String,
    started_at: Option<String>,
    finished_at: String,
    failure_summary: Option<String>,
    input_size_bytes: Option<i64>,
    output_size_bytes: Option<i64>,
    encode_time_seconds: Option<f64>,
    attempts: Vec<crate::db::EncodeAttempt>,
}

fn group_encode_attempts_by_run(attempts: &[crate::db::EncodeAttempt]) -> Vec<EncodeHistoryRun> {
    let mut grouped_attempts: Vec<Vec<crate::db::EncodeAttempt>> = Vec::new();
    let mut current_group: Vec<crate::db::EncodeAttempt> = Vec::new();
    let mut last_attempt_number: Option<i32> = None;

    for attempt in attempts {
        if let Some(previous_attempt_number) = last_attempt_number
            && attempt.attempt_number <= previous_attempt_number
            && !current_group.is_empty()
        {
            grouped_attempts.push(std::mem::take(&mut current_group));
        }

        current_group.push(attempt.clone());
        last_attempt_number = Some(attempt.attempt_number);
    }

    if !current_group.is_empty() {
        grouped_attempts.push(current_group);
    }

    let run_count = grouped_attempts.len();
    grouped_attempts
        .into_iter()
        .enumerate()
        .filter_map(|(index, attempts)| {
            let final_attempt = attempts.last()?;
            let first_attempt = attempts.first()?;
            let run_number = index + 1;
            Some(EncodeHistoryRun {
                run_number,
                current: run_number == run_count,
                outcome: final_attempt.outcome.clone(),
                started_at: first_attempt.started_at.clone(),
                finished_at: final_attempt.finished_at.clone(),
                failure_summary: final_attempt.failure_summary.clone(),
                input_size_bytes: final_attempt.input_size_bytes,
                output_size_bytes: final_attempt.output_size_bytes,
                encode_time_seconds: final_attempt.encode_time_seconds,
                attempts,
            })
        })
        .collect()
}

#[derive(Serialize)]
pub(crate) struct JobResponse {
    #[serde(flatten)]
    job: Job,
    decision_explanation: Option<Explanation>,
    failure_explanation: Option<Explanation>,
}

#[derive(Serialize)]
pub(crate) struct JobDetailResponse {
    job: Job,
    metadata: Option<crate::media::pipeline::MediaMetadata>,
    encode_stats: Option<crate::db::DetailedEncodeStats>,
    encode_attempts: Vec<crate::db::EncodeAttempt>,
    encode_history_runs: Vec<EncodeHistoryRun>,
    job_logs: Vec<crate::db::LogEntry>,
    job_failure_summary: Option<String>,
    decision_explanation: Option<Explanation>,
    failure_explanation: Option<Explanation>,
    queue_position: Option<u32>,
}

pub(crate) async fn get_job_detail_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let job = match state.db.get_job_by_id(id).await {
        Ok(Some(j)) => j,
        Ok(None) => {
            return api_error_response(StatusCode::NOT_FOUND, "JOB_NOT_FOUND", "Job not found");
        }
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_JOB_FAILED",
                e.to_string(),
            );
        }
    };

    let metadata = job.input_metadata();

    // Try to get encode stats (using the subquery result or a specific query)
    // For now we'll just query the encode_stats table if completed
    let encode_stats = if job.status == JobState::Completed {
        match state.db.get_encode_stats_by_job_id(id).await {
            Ok(stats) => Some(stats),
            Err(err) if is_row_not_found(&err) => None,
            Err(err) => {
                return api_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "GET_ENCODE_STATS_FAILED",
                    err.to_string(),
                );
            }
        }
    } else {
        None
    };

    let job_logs = match state.db.get_logs_for_job(id, 200).await {
        Ok(logs) => logs,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_JOB_LOGS_FAILED",
                err.to_string(),
            );
        }
    };

    let decision_explanation = match state.db.get_job_decision_explanation(id).await {
        Ok(explanation) => explanation,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_DECISION_EXPLANATION_FAILED",
                err.to_string(),
            );
        }
    };

    let (job_failure_summary, failure_explanation) = if job.status == JobState::Failed {
        let legacy_summary = job_logs
            .iter()
            .rev()
            .find(|entry| entry.level.eq_ignore_ascii_case("error"))
            .map(|entry| entry.message.clone());
        let stored_failure = match state.db.get_job_failure_explanation(id).await {
            Ok(explanation) => explanation,
            Err(err) => {
                return api_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "GET_FAILURE_EXPLANATION_FAILED",
                    err.to_string(),
                );
            }
        };
        let summary = stored_failure
            .as_ref()
            .map(|explanation| explanation.legacy_reason.clone())
            .or(legacy_summary.clone());
        let explanation = stored_failure.or_else(|| {
            legacy_summary
                .as_deref()
                .map(crate::explanations::failure_from_summary)
        });
        (summary, explanation)
    } else {
        (None, None)
    };

    let encode_attempts = match state.db.get_encode_attempts_by_job(id).await {
        Ok(attempts) => attempts,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "GET_ENCODE_ATTEMPTS_FAILED",
                err.to_string(),
            );
        }
    };
    let encode_history_runs = group_encode_attempts_by_run(&encode_attempts);

    let queue_position = if job.status == JobState::Queued {
        match state.db.get_queue_position(id).await {
            Ok(position) => position,
            Err(err) => {
                return api_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "GET_QUEUE_POSITION_FAILED",
                    err.to_string(),
                );
            }
        }
    } else {
        None
    };

    axum::Json(JobDetailResponse {
        job,
        metadata,
        encode_stats,
        encode_attempts,
        encode_history_runs,
        job_logs,
        job_failure_summary,
        decision_explanation,
        failure_explanation,
        queue_position,
    })
    .into_response()
}

// Engine control handlers

pub(crate) async fn pause_engine_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.agent.stop_drain();
    state.agent.pause();
    axum::Json(serde_json::json!({ "status": "paused" }))
}

pub(crate) async fn resume_engine_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    if state.hardware_state.snapshot().await.is_none() {
        state.agent.pause();
        return api_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "HARDWARE_DETECTION_PENDING",
            "Hardware detection is still running",
        );
    }
    state.agent.stop_drain();
    state.agent.resume();
    axum::Json(serde_json::json!({ "status": "running" })).into_response()
}

pub(crate) async fn drain_engine_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.agent.drain();
    axum::Json(serde_json::json!({ "status": "draining" }))
}

pub(crate) async fn stop_drain_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.agent.stop_drain();
    axum::Json(serde_json::json!({ "status": "running" }))
}

pub(crate) async fn restart_engine_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    if state.hardware_state.snapshot().await.is_none() {
        state.agent.pause();
        return api_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "HARDWARE_DETECTION_PENDING",
            "Hardware detection is still running",
        );
    }
    state.agent.restart().await;
    axum::Json(serde_json::json!({ "status": "running" })).into_response()
}

pub(crate) async fn engine_status_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let hardware_pending = state.hardware_state.snapshot().await.is_none();
    axum::Json(serde_json::json!({
        "status": if state.agent.is_draining() {
            "draining"
        } else if state.agent.is_paused() {
            "paused"
        } else {
            "running"
        },
        "manual_paused": state.agent.is_manual_paused(),
        "scheduler_paused": state.agent.is_scheduler_paused(),
        "draining": state.agent.is_draining(),
        "disk_blocked": state.agent.is_disk_blocked(),
        "disk_block_reason": state.agent.disk_block_reason(),
        "mode": state.agent.current_mode().await.as_str(),
        "concurrent_limit": state.agent.concurrent_jobs_limit(),
        "is_manual_override": state.agent.is_manual_override(),
        "hardware_pending": hardware_pending,
    }))
}

pub(crate) async fn get_engine_mode_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    let cpu_count = {
        let sys = state.sys.lock().await;
        sys.cpus().len()
    };
    drop(config);
    axum::Json(serde_json::json!({
        "mode": state.agent.current_mode().await.as_str(),
        "is_manual_override": state.agent.is_manual_override(),
        "concurrent_limit": state.agent.concurrent_jobs_limit(),
        "cpu_count": cpu_count,
        "computed_limits": {
            "background": crate::config::EngineMode::Background
                .concurrent_jobs_for_cpu_count(cpu_count),
            "balanced": crate::config::EngineMode::Balanced
                .concurrent_jobs_for_cpu_count(cpu_count),
            "throughput": crate::config::EngineMode::Throughput
                .concurrent_jobs_for_cpu_count(cpu_count),
        }
    }))
}

#[derive(Deserialize)]
pub(crate) struct SetEngineModePayload {
    mode: crate::config::EngineMode,
    // Optional manual override of concurrent jobs.
    // If provided, bypasses mode auto-computation.
    concurrent_jobs_override: Option<usize>,
    // Optional manual thread override (0 = auto).
    threads_override: Option<usize>,
}

pub(crate) async fn set_engine_mode_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<SetEngineModePayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let cpu_count = {
        let sys = state.sys.lock().await;
        sys.cpus().len()
    };

    if matches!(payload.concurrent_jobs_override, Some(0)) {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "ENGINE_JOBS_OVERRIDE_INVALID",
            "concurrent_jobs_override must be > 0",
        );
    }

    let mut next_config = state.config.read().await.clone();
    next_config.system.engine_mode = payload.mode;
    if let Some(threads) = payload.threads_override {
        next_config.transcode.threads = threads;
    }
    if let Err(e) = super::save_config_or_response(&state, &next_config).await {
        return *e;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }

    if let Some(override_jobs) = payload.concurrent_jobs_override {
        state.agent.set_manual_override(true);
        state.agent.set_concurrent_jobs(override_jobs).await;
        *state.agent.engine_mode.write().await = payload.mode;
    } else {
        state.agent.apply_mode(payload.mode, cpu_count).await;
    }

    axum::Json(serde_json::json!({
        "status": "ok",
        "mode": payload.mode.as_str(),
        "concurrent_limit": state.agent.concurrent_jobs_limit(),
        "is_manual_override": state.agent.is_manual_override(),
    }))
    .into_response()
}

// Logs handlers

#[derive(Deserialize)]
pub(crate) struct LogParams {
    page: Option<i64>,
    limit: Option<i64>,
}

pub(crate) async fn logs_history_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(params): axum::extract::Query<LogParams>,
) -> impl IntoResponse {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let page = params.page.unwrap_or(1).max(1);
    let offset = (page - 1) * limit;

    match state.db.get_logs(limit, offset).await {
        Ok(logs) => axum::Json(logs).into_response(),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "GET_LOGS_FAILED",
            e.to_string(),
        ),
    }
}

pub(crate) async fn clear_logs_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.db.clear_logs().await {
        Ok(_) => api_ok_response(),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "CLEAR_LOGS_FAILED",
            e.to_string(),
        ),
    }
}

/// Streams the most recent rotating daemon log file as a download. The daily
/// appender suffixes the filename with the date, so we pick the newest
/// `alchemist.log*` file in the log directory.
pub(crate) async fn download_logs_handler() -> impl IntoResponse {
    let dir = crate::runtime::log_dir();
    let Some(path) = newest_log_file(&dir).await else {
        return api_error_response(
            StatusCode::NOT_FOUND,
            "LOG_FILE_UNAVAILABLE",
            "No log file is available yet. File logging may be disabled or the log directory is not writable.",
        );
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut response = (StatusCode::OK, bytes).into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"alchemist.log\""),
            );
            response
        }
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LOG_DOWNLOAD_FAILED",
            e.to_string(),
        ),
    }
}

/// Newest file in `dir` whose name starts with `alchemist.log`, by modified time.
async fn newest_log_file(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("alchemist.log") {
            continue;
        }
        let modified = entry
            .metadata()
            .await
            .ok()
            .and_then(|meta| meta.modified().ok());
        let Some(modified) = modified else { continue };
        if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
            newest = Some((modified, entry.path()));
        }
    }
    newest.map(|(_, path)| path)
}

#[derive(Deserialize)]
pub(crate) struct ClearHistoryParams {
    status: Option<String>,
    archived: Option<bool>,
}

pub(crate) async fn clear_history_handler(
    State(state): State<Arc<AppState>>,
    Query(params): Query<ClearHistoryParams>,
) -> impl IntoResponse {
    let statuses = match params.status {
        Some(raw) => {
            let parsed: Vec<JobState> = raw
                .split(',')
                .filter_map(|part| part.parse::<JobState>().ok())
                .collect();
            if !raw.trim().is_empty() && parsed.is_empty() {
                return api_error_response(
                    StatusCode::BAD_REQUEST,
                    "INVALID_STATUS_FILTER",
                    "status filter contained no recognised values",
                );
            }
            Some(parsed)
        }
        None => None,
    };

    match state
        .db
        .purge_jobs_by_filter(statuses, params.archived)
        .await
    {
        Ok(count) => axum::Json(serde_json::json!({ "count": count })).into_response(),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PURGE_JOBS_FAILED",
            e.to_string(),
        ),
    }
}

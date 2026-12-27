//! Statistics and savings dashboard handlers.

use super::{AppState, api_error_response, config_read_error_response};
use crate::db::{Db, JobState};
use crate::error::Result;
use axum::{
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use prometheus::{Encoder, IntGauge, IntGaugeVec, Opts, Registry, TextEncoder};
use std::sync::Arc;
use strum::IntoEnumIterator;

pub(crate) struct StatsData {
    pub(crate) total: i64,
    pub(crate) completed: i64,
    pub(crate) active: i64,
    pub(crate) failed: i64,
    pub(crate) concurrent_limit: usize,
}

pub(crate) async fn get_stats_data(db: &Db, concurrent_limit: usize) -> Result<StatsData> {
    let s = db.get_stats().await?;
    let total = s
        .as_object()
        .map(|m| m.values().filter_map(|v| v.as_i64()).sum::<i64>())
        .unwrap_or(0);
    let completed = s.get("completed").and_then(|v| v.as_i64()).unwrap_or(0);
    let active = s
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| {
                    ["encoding", "analyzing", "remuxing", "resuming"].contains(&k.as_str())
                })
                .map(|(_, v)| v.as_i64().unwrap_or(0))
                .sum::<i64>()
        })
        .unwrap_or(0);
    let failed = s.get("failed").and_then(|v| v.as_i64()).unwrap_or(0);

    Ok(StatsData {
        total,
        completed,
        active,
        failed,
        concurrent_limit,
    })
}

pub(crate) async fn stats_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match get_stats_data(&state.db, state.agent.concurrent_jobs_limit()).await {
        Ok(stats) => axum::Json(serde_json::json!({
            "total": stats.total,
            "completed": stats.completed,
            "active": stats.active,
            "failed": stats.failed,
            "concurrent_limit": stats.concurrent_limit
        }))
        .into_response(),
        Err(err) => config_read_error_response("load job stats", &err),
    }
}

pub(crate) async fn aggregated_stats_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.get_aggregated_stats().await {
        Ok(stats) => {
            let savings = stats.total_input_size - stats.total_output_size;
            axum::Json(serde_json::json!({
                "total_input_bytes": stats.total_input_size,
                "total_output_bytes": stats.total_output_size,
                "total_savings_bytes": savings,
                "total_time_seconds": stats.total_encode_time_seconds,
                "total_jobs": stats.completed_jobs,
                "avg_vmaf": stats.avg_vmaf.unwrap_or(0.0)
            }))
            .into_response()
        }
        Err(err) => config_read_error_response("load aggregated stats", &err),
    }
}

pub(crate) async fn queue_eta_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state
        .db
        .get_queue_eta_estimate(state.agent.concurrent_jobs_limit(), 20)
        .await
    {
        Ok(estimate) => axum::Json(estimate).into_response(),
        Err(err) => config_read_error_response("load queue eta", &err),
    }
}

pub(crate) async fn daily_stats_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.db.get_daily_stats(30).await {
        Ok(stats) => axum::Json(serde_json::json!(stats)).into_response(),
        Err(err) => config_read_error_response("load daily stats", &err),
    }
}

pub(crate) async fn detailed_stats_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.get_detailed_encode_stats(50).await {
        Ok(stats) => axum::Json(serde_json::json!(stats)).into_response(),
        Err(err) => config_read_error_response("load detailed stats", &err),
    }
}

pub(crate) async fn savings_summary_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.get_savings_summary().await {
        Ok(summary) => axum::Json(summary).into_response(),
        Err(err) => config_read_error_response("load storage savings summary", &err),
    }
}

pub(crate) async fn skip_reasons_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.db.get_skip_reason_counts().await {
        Ok(counts) => {
            let items: Vec<serde_json::Value> = counts
                .into_iter()
                .map(|(code, count)| serde_json::json!({ "code": code, "count": count }))
                .collect();
            axum::Json(serde_json::json!({ "today": items })).into_response()
        }
        Err(err) => config_read_error_response("load skip reason counts", &err),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct TopReasonCodesQuery {
    #[serde(default)]
    window: Option<String>,
    /// OBS-3 polish: when `true`, include a per-bucket count series for
    /// each returned code so the UI can render a sparkline.
    #[serde(default)]
    trends: bool,
}

pub(crate) async fn top_reason_codes_handler(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<TopReasonCodesQuery>,
) -> Response {
    let (window_days, num_buckets) = match query.window.as_deref().unwrap_or("7d") {
        "24h" | "1d" => (1, 24usize),
        "7d" => (7, 7usize),
        "30d" => (30, 30usize),
        other => {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "INVALID_WINDOW",
                format!("window must be one of 24h, 7d, 30d (got {other})"),
            );
        }
    };

    let mut skip = match state.db.get_skip_reason_counts_windowed(window_days).await {
        Ok(rows) => rows,
        Err(err) => return config_read_error_response("load top skip reasons", &err),
    };
    let mut failure = match state.db.get_failure_code_counts(window_days).await {
        Ok(rows) => rows,
        Err(err) => return config_read_error_response("load top failure codes", &err),
    };

    if query.trends {
        if let Ok(skip_trends) = state
            .db
            .get_skip_reason_trend(window_days, num_buckets)
            .await
        {
            for row in skip.iter_mut() {
                row.trend = Some(
                    skip_trends
                        .get(&row.code)
                        .cloned()
                        .unwrap_or_else(|| vec![0; num_buckets]),
                );
            }
        }
        if let Ok(failure_trends) = state
            .db
            .get_failure_code_trend(window_days, num_buckets)
            .await
        {
            for row in failure.iter_mut() {
                row.trend = Some(
                    failure_trends
                        .get(&row.code)
                        .cloned()
                        .unwrap_or_else(|| vec![0; num_buckets]),
                );
            }
        }
    }

    axum::Json(serde_json::json!({
        "window_days": window_days,
        "num_buckets": num_buckets,
        "skip": skip,
        "failure": failure,
    }))
    .into_response()
}

pub(crate) async fn metrics_handler(State(state): State<Arc<AppState>>) -> Response {
    let metrics_enabled = {
        let config = state.config.read().await;
        config.system.metrics_enabled
    };
    if !metrics_enabled {
        return api_error_response(
            StatusCode::NOT_FOUND,
            "METRICS_DISABLED",
            "Metrics endpoint is disabled",
        );
    }

    let status_counts = match state.db.get_status_counts().await {
        Ok(counts) => counts,
        Err(err) => return config_read_error_response("load metrics status counts", &err),
    };
    let aggregated = match state.db.get_aggregated_stats().await {
        Ok(stats) => stats,
        Err(err) => return config_read_error_response("load aggregated metrics", &err),
    };

    let registry = Registry::new();
    let jobs_by_status = match IntGaugeVec::new(
        Opts::new(
            "alchemist_jobs_total",
            "Current non-archived jobs grouped by status",
        ),
        &["status"],
    ) {
        Ok(metric) => metric,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "METRICS_CREATE_JOBS_FAILED",
                format!("Failed to create jobs metric: {err}"),
            );
        }
    };
    let completed_jobs = match IntGauge::new(
        "alchemist_completed_jobs_total",
        "Total completed non-archived jobs",
    ) {
        Ok(metric) => metric,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "METRICS_CREATE_COMPLETED_FAILED",
                format!("Failed to create completed-jobs metric: {err}"),
            );
        }
    };
    let bytes_saved = match IntGauge::new(
        "alchemist_bytes_saved_total",
        "Total bytes saved across completed encodes",
    ) {
        Ok(metric) => metric,
        Err(err) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "METRICS_CREATE_SAVINGS_FAILED",
                format!("Failed to create bytes-saved metric: {err}"),
            );
        }
    };

    // Every state gets a sample, 0 included. The query only returns states that
    // have jobs, and a series that vanishes when the queue empties reads as
    // missing data in Grafana (and never fires an alert) instead of as 0.
    for status in JobState::iter() {
        jobs_by_status.with_label_values(&[status.as_ref()]).set(0);
    }
    for (status, count) in status_counts {
        jobs_by_status.with_label_values(&[&status]).set(count);
    }
    completed_jobs.set(aggregated.completed_jobs.max(0) as i64);
    bytes_saved.set(
        aggregated
            .total_input_size
            .saturating_sub(aggregated.total_output_size)
            .max(0) as i64,
    );

    if let Err(err) = registry.register(Box::new(jobs_by_status.clone())) {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "METRICS_REGISTER_JOBS_FAILED",
            format!("Failed to register jobs metric: {err}"),
        );
    }
    if let Err(err) = registry.register(Box::new(completed_jobs.clone())) {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "METRICS_REGISTER_COMPLETED_FAILED",
            format!("Failed to register completed-jobs metric: {err}"),
        );
    }
    if let Err(err) = registry.register(Box::new(bytes_saved.clone())) {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "METRICS_REGISTER_SAVINGS_FAILED",
            format!("Failed to register bytes-saved metric: {err}"),
        );
    }

    let encoder = TextEncoder::new();
    let mut metric_families = registry.gather();
    // Append the persistent process-wide counters and histograms (encode
    // completions, failures, durations). They live on AppState so they survive
    // across requests.
    metric_families.extend(state.metrics.registry().gather());

    let mut buffer = Vec::new();
    if let Err(err) = encoder.encode(&metric_families, &mut buffer) {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "METRICS_ENCODE_FAILED",
            format!("Failed to encode metrics: {err}"),
        );
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(encoder.format_type())
            .unwrap_or_else(|_| HeaderValue::from_static("text/plain; version=0.0.4")),
    );

    (headers, buffer).into_response()
}

//! Server tests (all tests kept together for now).

#![cfg(test)]

use super::settings::TranscodeSettingsPayload;
use super::wizard::normalize_setup_directories;
use super::*;
use crate::db::{JobEvent, JobState, SystemEvent};
use crate::system::hardware::{HardwareProbeLog, HardwareState};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Method, Request, header},
};
use chrono::Utc;
use futures::StreamExt;
use http_body_util::BodyExt;
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::sync::{Mutex, RwLock, broadcast};
use tower::util::ServiceExt;

fn temp_path(prefix: &str, extension: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("{prefix}_{}.{}", rand::random::<u64>(), extension));
    path
}

async fn build_test_app<F>(
    setup_required: bool,
    tx_capacity: usize,
    configure: F,
) -> std::result::Result<(Arc<AppState>, Router, PathBuf, PathBuf), Box<dyn std::error::Error>>
where
    F: FnOnce(&mut crate::config::Config),
{
    use crate::{Agent, Transcoder, db::Db};

    let db_path = temp_path("alchemist_server_test", "db");
    let config_path = temp_path("alchemist_server_test", "toml");

    let mut config_value = crate::config::Config::default();
    configure(&mut config_value);
    config_value.save(&config_path)?;
    // Parsed the way `run_server` parses them.
    let trusted_proxies: Vec<IpAddr> = config_value
        .system
        .trusted_proxies
        .iter()
        .filter_map(|entry| entry.parse().ok())
        .collect();

    let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
    let config = Arc::new(RwLock::new(config_value));
    let hardware_state = HardwareState::new(Some(crate::system::hardware::HardwareInfo {
        vendor: crate::system::hardware::Vendor::Cpu,
        device_path: None,
        supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
        backends: Vec::new(),
        detection_notes: Vec::new(),
        selection_reason: String::new(),
        probe_summary: crate::system::hardware::ProbeSummary::default(),
    }));
    let hardware_probe_log = Arc::new(RwLock::new(HardwareProbeLog::default()));
    let transcoder = Arc::new(Transcoder::new());

    // Create event channels before Agent
    // Use tx_capacity for jobs channel to allow testing lag behavior
    let (jobs_tx, _) = broadcast::channel(tx_capacity);
    let (config_tx, _) = broadcast::channel(50);
    let (system_tx, _) = broadcast::channel(100);
    let event_channels = Arc::new(crate::db::EventChannels {
        jobs: jobs_tx,
        config: config_tx,
        system: system_tx,
    });

    let agent = Arc::new(
        Agent::new(
            db.clone(),
            transcoder.clone(),
            config.clone(),
            hardware_state.clone(),
            event_channels.clone(),
            true,
        )
        .await,
    );
    let scheduler = crate::scheduler::Scheduler::new(db.clone(), agent.clone());
    let file_watcher = Arc::new(crate::system::watcher::FileWatcher::new(db.clone(), None));

    let mut sys = sysinfo::System::new()
        .unwrap_or_else(|err| panic!("sysinfo must initialize in tests: {err}"));
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let state = Arc::new(AppState {
        db: db.clone(),
        config: config.clone(),
        config_update_lock: Arc::new(tokio::sync::Mutex::new(())),
        agent,
        transcoder,
        scheduler: scheduler.handle(),
        event_channels,
        setup_required: Arc::new(AtomicBool::new(setup_required)),
        start_time: Instant::now(),
        notification_manager: Arc::new(crate::notifications::NotificationManager::new(
            db.as_ref().clone(),
            config.clone(),
        )),
        sys: Mutex::new(sys),
        file_watcher,
        library_scanner: Arc::new(crate::system::scanner::LibraryScanner::new(db, config)),
        config_path: config_path.clone(),
        config_mutable: true,
        hardware_state,
        hardware_probe_log,
        resources_cache: Arc::new(tokio::sync::Mutex::new(None)),
        library_intelligence_cache: Arc::new(tokio::sync::Mutex::new(None)),
        update_status_cache: Arc::new(tokio::sync::Mutex::new(None)),
        library_health_scan_in_progress: Arc::new(AtomicBool::new(false)),
        library_preview_in_progress: Arc::new(AtomicBool::new(false)),
        selftest_in_progress: Arc::new(AtomicBool::new(false)),
        update_install_in_progress: Arc::new(AtomicBool::new(false)),
        login_rate_limiter: Mutex::new(HashMap::new()),
        global_rate_limiter: Mutex::new(HashMap::new()),
        sse_connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        credential_changes: tokio::sync::watch::Sender::new(0),
        trusted_proxies,
        ignored_forwarding_warned: AtomicBool::new(false),
        setup_token: None,
        metrics: Arc::new(match crate::server::metrics::AlchemistMetrics::new() {
            Ok(metrics) => metrics,
            Err(err) => panic!("metrics registry must initialize in tests: {err}"),
        }),
    });

    Ok((state.clone(), app_router(state), config_path, db_path))
}

async fn create_session(
    db: &crate::db::Db,
) -> std::result::Result<String, Box<dyn std::error::Error>> {
    let user_id = db.create_user("tester", "hash").await?;
    let token = format!("test-session-{}", rand::random::<u64>());
    db.create_session(user_id, &token, Utc::now() + chrono::Duration::days(1))
        .await?;
    Ok(token)
}

async fn create_api_token(
    db: &crate::db::Db,
    access_level: crate::db::ApiTokenAccessLevel,
) -> std::result::Result<String, Box<dyn std::error::Error>> {
    let token = format!("api-token-{}", rand::random::<u64>());
    let _ = db
        .create_api_token("test-token", &token, access_level)
        .await?;
    Ok(token)
}

fn test_update_status() -> crate::update::UpdateStatus {
    crate::update::UpdateStatus {
        current_version: crate::version::current().to_string(),
        channel: crate::config::UpdateChannel::Stable,
        latest_version: Some("9.9.9".to_string()),
        update_available: true,
        release_url: Some("https://example.invalid/release".to_string()),
        checked_at: Utc::now().to_rfc3339(),
        install_type: crate::update::InstallType::Homebrew,
        can_self_update: false,
        action: crate::update::UpdateAction::Guided,
        guidance: Some("Use Homebrew to update Alchemist.".to_string()),
        guidance_command: Some("brew update && brew upgrade alchemist".to_string()),
        verification_status: crate::update::VerificationStatus::Verified,
        verification_error: None,
        asset: None,
    }
}

fn auth_request(method: Method, uri: &str, token: &str, body: Body) -> Request<Body> {
    match Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, format!("alchemist_session={token}"))
        .body(body)
    {
        Ok(request) => request,
        Err(err) => panic!("failed to build auth request: {err}"),
    }
}

fn auth_multipart_request(
    method: Method,
    uri: &str,
    token: &str,
    boundary: &str,
    content_length: Option<u64>,
    body: Vec<u8>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, format!("alchemist_session={token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        );

    if let Some(length) = content_length {
        builder = builder.header(header::CONTENT_LENGTH, length.to_string());
    }

    match builder.body(Body::from(body)) {
        Ok(request) => request,
        Err(err) => panic!("failed to build auth multipart request: {err}"),
    }
}

fn bearer_request(method: Method, uri: &str, token: &str, body: Body) -> Request<Body> {
    match Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body)
    {
        Ok(request) => request,
        Err(err) => panic!("failed to build bearer request: {err}"),
    }
}

fn bearer_json_request(
    method: Method,
    uri: &str,
    token: &str,
    body: serde_json::Value,
) -> Request<Body> {
    match Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
    {
        Ok(request) => request,
        Err(err) => panic!("failed to build bearer json request: {err}"),
    }
}

fn auth_json_request(
    method: Method,
    uri: &str,
    token: &str,
    body: serde_json::Value,
) -> Request<Body> {
    match Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, format!("alchemist_session={token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
    {
        Ok(request) => request,
        Err(err) => panic!("failed to build auth json request: {err}"),
    }
}

fn localhost_request(method: Method, uri: &str, body: Body) -> Request<Body> {
    let mut request = match Request::builder().method(method).uri(uri).body(body) {
        Ok(request) => request,
        Err(err) => panic!("failed to build localhost request: {err}"),
    };
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 3000))));
    request
}

fn remote_request(method: Method, uri: &str, body: Body) -> Request<Body> {
    let mut request = match Request::builder().method(method).uri(uri).body(body) {
        Ok(request) => request,
        Err(err) => panic!("failed to build remote request: {err}"),
    };
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([203, 0, 113, 10], 3000))));
    request
}

fn lan_request(method: Method, uri: &str, body: Body) -> Request<Body> {
    let mut request = match Request::builder().method(method).uri(uri).body(body) {
        Ok(request) => request,
        Err(err) => panic!("failed to build LAN request: {err}"),
    };
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 25], 3000))));
    request
}

async fn body_text(response: axum::response::Response) -> String {
    let bytes = match to_bytes(response.into_body(), usize::MAX).await {
        Ok(bytes) => bytes,
        Err(err) => panic!("failed to read response body: {err}"),
    };
    match String::from_utf8(bytes.to_vec()) {
        Ok(body) => body,
        Err(err) => panic!("response body was not utf-8: {err}"),
    }
}

async fn seed_job(
    db: &crate::db::Db,
    status: JobState,
) -> std::result::Result<(crate::db::Job, PathBuf, PathBuf), Box<dyn std::error::Error>> {
    let input = temp_path("alchemist_job_input", "mkv");
    let output = temp_path("alchemist_job_output", "mkv");
    std::fs::write(&input, b"test")?;

    db.enqueue_job(&input, &output, std::time::SystemTime::UNIX_EPOCH)
        .await?;
    let Some(job) = db
        .get_job_by_input_path(input.to_string_lossy().as_ref())
        .await?
    else {
        panic!("expected seeded job");
    };
    if job.status != status {
        db.update_job_status(job.id, status).await?;
    }

    let Some(job) = db.get_job_by_id(job.id).await? else {
        panic!("expected seeded job by id");
    };
    Ok((job, input, output))
}

fn cleanup_paths(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(path);
    }
}

fn sample_transcode_payload() -> TranscodeSettingsPayload {
    TranscodeSettingsPayload {
        concurrent_jobs: 1,
        size_reduction_threshold: 0.3,
        min_bpp_threshold: 0.1,
        min_file_size_mb: 50,
        output_codec: crate::config::OutputCodec::Av1,
        quality_profile: crate::config::QualityProfile::Balanced,
        threads: 0,
        allow_fallback: true,
        hdr_mode: crate::config::HdrMode::Preserve,
        tonemap_algorithm: crate::config::TonemapAlgorithm::Hable,
        tonemap_peak: 100.0,
        tonemap_desat: 0.2,
        subtitle_mode: crate::config::SubtitleMode::Copy,
        stream_rules: crate::config::StreamRules::default(),
    }
}

fn sample_media_analysis(path: &Path) -> crate::media::pipeline::MediaAnalysis {
    crate::media::pipeline::MediaAnalysis {
        metadata: crate::media::pipeline::MediaMetadata {
            path: path.to_path_buf(),
            duration_secs: 60.0,
            codec_name: "h264".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 1_024,
            video_bitrate_bps: Some(4_000_000),
            container_bitrate_bps: Some(4_200_000),
            fps: 23.976,
            container: "mkv".to_string(),
            audio_codec: Some("aac".to_string()),
            audio_bitrate_bps: Some(192_000),
            audio_channels: Some(2),
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: crate::media::pipeline::DynamicRange::Sdr,
            chapter_count: 0,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        },
        warnings: Vec::new(),
        confidence: crate::media::pipeline::AnalysisConfidence::High,
        analysis_report: crate::media::pipeline::AnalyzerReport::default(),
    }
}

async fn count_conversion_jobs_in_db(
    path: &Path,
) -> std::result::Result<i64, Box<dyn std::error::Error>> {
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path)).await?;
    let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM conversion_jobs")
        .fetch_one(&mut connection)
        .await?;
    Ok(count)
}

#[test]
fn validate_transcode_payload_rejects_invalid_values() {
    let mut payload = sample_transcode_payload();
    payload.concurrent_jobs = 0;
    assert!(validate_transcode_payload(&payload).is_err());

    let mut payload = sample_transcode_payload();
    payload.size_reduction_threshold = 1.5;
    assert!(validate_transcode_payload(&payload).is_err());

    let mut payload = sample_transcode_payload();
    payload.tonemap_peak = 10.0;
    assert!(validate_transcode_payload(&payload).is_err());

    let mut payload = sample_transcode_payload();
    payload.tonemap_desat = 2.0;
    assert!(validate_transcode_payload(&payload).is_err());
}

#[test]
fn normalize_setup_directories_trims_and_filters() {
    let movies_dir = temp_path("alchemist_setup_movies", "dir");
    let tv_dir = temp_path("alchemist_setup_tv", "dir");
    assert!(std::fs::create_dir_all(&movies_dir).is_ok());
    assert!(std::fs::create_dir_all(&tv_dir).is_ok());

    let input = vec![
        format!(" {} ", movies_dir.to_string_lossy()),
        "".to_string(),
        "   ".to_string(),
        tv_dir.to_string_lossy().to_string(),
    ];

    let normalized = match normalize_setup_directories(&input) {
        Ok(normalized) => normalized,
        Err(err) => panic!("failed to normalize setup directories: {err}"),
    };
    assert_eq!(
        normalized,
        vec![
            std::fs::canonicalize(&movies_dir)
                .unwrap_or_else(|err| panic!("failed to canonicalize movies dir: {err}"))
                .to_string_lossy()
                .to_string(),
            std::fs::canonicalize(&tv_dir)
                .unwrap_or_else(|err| panic!("failed to canonicalize tv dir: {err}"))
                .to_string_lossy()
                .to_string()
        ]
    );

    cleanup_paths(&[movies_dir, tv_dir]);
}

#[test]
fn config_write_blocked_returns_409() {
    let response = config_write_blocked_response(std::path::Path::new("/tmp/config.toml"));
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[test]
fn config_save_permission_error_maps_to_409() {
    let err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
    let response = config_save_error_to_response(
        std::path::Path::new("/tmp/config.toml"),
        &anyhow::Error::new(err),
    );
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[test]
fn config_save_other_errors_map_to_500() {
    let err = anyhow::anyhow!("something failed");
    let response = config_save_error_to_response(std::path::Path::new("/tmp/config.toml"), &err);
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn sse_unified_stream_emits_lagged_event_and_recovers() {
    let (job_tx, job_rx) = broadcast::channel(1);
    let (_config_tx, config_rx) = broadcast::channel(1);
    let (_system_tx, system_rx) = broadcast::channel(1);

    job_tx
        .send(JobEvent::Log {
            level: "info".to_string(),
            job_id: Some(1),
            message: "first".to_string(),
        })
        .unwrap_or_else(|err| panic!("failed to send first log event: {err}"));
    job_tx
        .send(JobEvent::Log {
            level: "info".to_string(),
            job_id: Some(1),
            message: "second".to_string(),
        })
        .unwrap_or_else(|err| panic!("failed to send second log event: {err}"));
    drop(job_tx);

    let mut stream = Box::pin(super::sse::sse_unified_stream(job_rx, config_rx, system_rx));
    let Some(first) = stream.next().await else {
        panic!("expected first SSE event");
    };
    let first = first.unwrap_or_else(|_| panic!("expected first SSE event payload"));
    assert_eq!(first.event_name, "lagged");
    assert!(first.data.contains("\"skipped\":1"));

    let Some(second) = stream.next().await else {
        panic!("expected second SSE event");
    };
    let second = second.unwrap_or_else(|_| panic!("expected second SSE event payload"));
    assert_eq!(second.event_name, "log");
    assert!(second.data.contains("\"second\""));
}

#[tokio::test]
async fn hardware_settings_route_updates_runtime_state()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let mut system_events = state.event_channels.system.subscribe();

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/hardware",
            &token,
            json!({
                "allow_cpu_fallback": true,
                "allow_cpu_encoding": true,
                "cpu_preset": "medium",
                "preferred_vendor": "cpu",
                "device_path": null
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let event = system_events.recv().await?;
    assert!(matches!(event, SystemEvent::HardwareStateChanged));

    assert_eq!(
        state
            .hardware_state
            .snapshot()
            .await
            .map(|info| info.vendor),
        Some(crate::system::hardware::Vendor::Cpu)
    );

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/system/hardware",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"vendor\":\"cpu\""));

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(persisted.hardware.preferred_vendor.as_deref(), Some("cpu"));
    assert_eq!(persisted.hardware.device_path, None);
    let (cache_key, _) =
        crate::system::hardware::hardware_detection_cache_key_and_json(&persisted).await?;
    assert!(
        state
            .db
            .get_hardware_detection_cache(&cache_key)
            .await?
            .is_some()
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn engine_mode_endpoint_applies_manual_override_and_persists_mode()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/engine/mode",
            &token,
            json!({
                "mode": "throughput",
                "concurrent_jobs_override": 2,
                "threads_override": 3
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["mode"], "throughput");
    assert_eq!(payload["concurrent_limit"], 2);
    assert_eq!(payload["is_manual_override"], true);

    assert_eq!(
        state.agent.current_mode().await,
        crate::config::EngineMode::Throughput
    );
    assert_eq!(state.agent.concurrent_jobs_limit(), 2);
    assert!(state.agent.is_manual_override());

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/engine/mode",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["mode"], "throughput");
    assert_eq!(payload["concurrent_limit"], 2);
    assert_eq!(payload["is_manual_override"], true);
    assert!(payload["cpu_count"].as_u64().unwrap_or(0) > 0);

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(
        persisted.system.engine_mode,
        crate::config::EngineMode::Throughput
    );
    assert_eq!(persisted.transcode.threads, 3);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn engine_status_endpoint_reports_draining_state()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    state.agent.pause();
    state.agent.set_scheduler_paused(true);
    state.agent.set_manual_override(true);
    state.agent.drain();

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/engine/status",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["status"], "draining");
    assert_eq!(payload["manual_paused"], true);
    assert_eq!(payload["scheduler_paused"], true);
    assert_eq!(payload["draining"], true);
    assert_eq!(payload["mode"], "balanced");
    assert_eq!(payload["concurrent_limit"], 1);
    assert_eq!(payload["is_manual_override"], true);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn v1_engine_status_alias_uses_existing_handler()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/v1/engine/status",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key("x-request-id"));

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["status"], "running");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn legacy_engine_status_route_still_works()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/engine/status",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().contains_key("x-request-id"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn v1_auth_error_returns_problem_details()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let request_id = "client-request-123";

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/engine/status")
                .header("x-request-id", request_id)
                .body(Body::empty())
                .unwrap_or_else(|err| panic!("failed to build v1 auth request: {err}")),
        )
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok()),
        Some(request_id)
    );

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["type"], "urn:alchemist:problem:auth-required");
    assert_eq!(payload["title"], "Unauthorized");
    assert_eq!(payload["status"], 401);
    assert_eq!(payload["detail"], "Unauthorized");
    assert_eq!(payload["instance"], "/api/v1/engine/status");
    assert_eq!(payload["code"], "AUTH_REQUIRED");
    assert_eq!(payload["request_id"], request_id);
    assert_eq!(payload["error"]["code"], "AUTH_REQUIRED");
    assert_eq!(payload["error"]["message"], "Unauthorized");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn v1_job_delete_route_uses_canonical_rest_path()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Completed).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/v1/jobs/{}", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["ok"], true);
    assert!(state.db.get_job_by_id(job.id).await?.is_none());

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn processor_status_endpoint_reports_blocking_reason_precedence()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (_job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Encoding).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/processor/status",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["blocked_reason"], "workers_busy");

    state.agent.drain();
    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/processor/status",
            &token,
            Body::empty(),
        ))
        .await?;
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["blocked_reason"], "draining");

    state.agent.set_scheduler_paused(true);
    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/processor/status",
            &token,
            Body::empty(),
        ))
        .await?;
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["blocked_reason"], "scheduled_pause");

    state.agent.pause();
    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/processor/status",
            &token,
            Body::empty(),
        ))
        .await?;
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["blocked_reason"], "manual_paused");

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

fn test_update_asset() -> crate::update::UpdateAssetStatus {
    crate::update::UpdateAssetStatus {
        filename: "alchemist-9.9.9.tar.gz".to_string(),
        url: "http://127.0.0.1:9/alchemist-9.9.9.tar.gz".to_string(),
        sha256: "0".repeat(64),
        size: 1024,
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
    }
}

/// Run the install steps after the update checks, with a stage step that
/// waits `delay` and then fails like a broken download.
async fn run_failing_update_install(
    state: &Arc<AppState>,
    backup_dir: &Path,
    delay: std::time::Duration,
) -> axum::response::Response {
    state
        .update_install_in_progress
        .store(true, Ordering::SeqCst);
    super::system::apply_update_install(
        state.clone(),
        super::system::InstallGuard(state.update_install_in_progress.clone()),
        test_update_status(),
        test_update_asset(),
        "9.9.9".to_string(),
        backup_dir.to_path_buf(),
        move |_asset, _version| async move {
            tokio::time::sleep(delay).await;
            Err::<crate::update::StagedUpdate, _>(anyhow::anyhow!("download failed"))
        },
    )
    .await
}

#[tokio::test]
async fn failed_update_install_leaves_a_running_engine_running()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // P2-71: the install drained the engine before its backup and download.
    // With nothing in flight the run loop turned the drain into a pause
    // within about 2 s, and no error path undid it, so a failed install left
    // the engine paused with no word in the error.
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    state.agent.resume();
    let engine_loop = tokio::spawn(state.agent.clone().run_loop());
    let backup_dir = temp_path("alchemist_update_backup", "dir");

    // A slow download, so the engine loop ticks while the install runs.
    let response =
        run_failing_update_install(&state, &backup_dir, std::time::Duration::from_millis(2500))
            .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(body_text(response).await.contains("UPDATE_STAGE_FAILED"));

    // And one more loop tick after the failure.
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(
        !state.agent.is_paused(),
        "a failed install must leave a running engine running"
    );
    assert!(!state.agent.is_draining());
    assert!(
        !state.update_install_in_progress.load(Ordering::SeqCst),
        "the install lock must be released"
    );
    // The pre-update backup was taken in the given directory.
    assert!(std::fs::read_dir(&backup_dir)?.next().is_some());

    engine_loop.abort();
    cleanup_paths(&[backup_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn failed_update_install_keeps_a_user_pause()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    state.agent.pause();
    let backup_dir = temp_path("alchemist_update_backup", "dir");

    let response = run_failing_update_install(&state, &backup_dir, std::time::Duration::ZERO).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(
        state.agent.is_manual_paused(),
        "a pause the user set must survive a failed install"
    );

    cleanup_paths(&[backup_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn dropped_update_hold_resumes_the_engine()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // A panic or a cancelled install task drops the hold without reaching an
    // error return; the engine must still come back.
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    state.agent.resume();

    let hold = super::system::EngineUpdateHold::engage(state.agent.clone());
    assert!(
        state.agent.is_paused(),
        "the hold keeps new jobs from starting"
    );
    drop(hold);
    assert!(!state.agent.is_paused());

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn read_only_api_token_allows_observability_only_routes()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::ReadOnly).await?;
    {
        let mut cache = state.update_status_cache.lock().await;
        *cache = Some((test_update_status(), Instant::now()));
    }

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/system/info",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/system/update",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
    assert_eq!(payload["action"], "guided");
    assert_eq!(
        payload["guidance_command"],
        "brew update && brew upgrade alchemist"
    );

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::POST,
            "/api/system/update/check",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/v1/system/info",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::POST,
            "/api/engine/resume",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .oneshot(bearer_request(
            Method::POST,
            "/api/v1/engine/resume",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn full_access_api_token_allows_mutation_routes()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;

    let response = app
        .oneshot(bearer_request(
            Method::POST,
            "/api/engine/resume",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn api_token_endpoints_create_list_and_revoke_tokens()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let session = create_session(state.db.as_ref()).await?;

    let create_response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/api-tokens",
            &session,
            json!({
                "name": "Prometheus",
                "access_level": "read_only"
            }),
        ))
        .await?;
    assert_eq!(create_response.status(), StatusCode::OK);
    let create_payload: serde_json::Value =
        serde_json::from_slice(&to_bytes(create_response.into_body(), usize::MAX).await?)?;
    assert_eq!(create_payload["token"]["name"], "Prometheus");
    assert_eq!(create_payload["token"]["access_level"], "read_only");
    assert!(create_payload["plaintext_token"].as_str().is_some());

    let list_response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/api-tokens",
            &session,
            Body::empty(),
        ))
        .await?;
    assert_eq!(list_response.status(), StatusCode::OK);
    let list_payload: serde_json::Value =
        serde_json::from_slice(&to_bytes(list_response.into_body(), usize::MAX).await?)?;
    let token_id = list_payload[0]["id"].as_i64().ok_or("missing token id")?;

    let revoke_response = app
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/settings/api-tokens/{token_id}"),
            &session,
            Body::empty(),
        ))
        .await?;
    assert_eq!(revoke_response.status(), StatusCode::OK);

    let tokens = state.db.list_api_tokens().await?;
    assert_eq!(tokens.len(), 1);
    assert!(tokens[0].revoked_at.is_some());

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn api_token_storage_hashes_plaintext_token_material()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let plaintext = format!("api-token-{}", rand::random::<u64>());
    let _ = state
        .db
        .create_api_token(
            "hash-test",
            &plaintext,
            crate::db::ApiTokenAccessLevel::ReadOnly,
        )
        .await?;

    let record = state
        .db
        .get_active_api_token(&plaintext)
        .await?
        .ok_or("missing stored api token")?;
    assert_ne!(record.token_hash, plaintext);
    assert_eq!(record.token_hash, crate::db::hash_api_token(&plaintext));

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn revoked_api_token_is_rejected_by_auth_middleware()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;
    let stored = state
        .db
        .get_active_api_token(&token)
        .await?
        .ok_or("missing api token")?;
    state.db.revoke_api_token(stored.id).await?;

    let response = app
        .oneshot(bearer_request(
            Method::GET,
            "/api/system/info",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn read_only_api_token_cannot_access_settings_config()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::ReadOnly).await?;

    let response = app
        .oneshot(bearer_request(
            Method::GET,
            "/api/settings/config",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    drop(state);
    let _ = std::fs::remove_file(config_path);
    let _ = std::fs::remove_file(db_path);
    Ok(())
}

#[tokio::test]
async fn arr_webhook_api_token_scope_is_limited_to_arr_webhook_route()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::ArrWebhook,
    )
    .await?;

    let webhook_response = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/webhooks/arr",
            &token,
            json!({
                "eventType": "Test"
            }),
        ))
        .await?;
    assert_eq!(webhook_response.status(), StatusCode::ACCEPTED);

    let blocked_response = app
        .oneshot(bearer_request(
            Method::POST,
            "/api/engine/resume",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(blocked_response.status(), StatusCode::FORBIDDEN);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

/// The Jellyfin plugin was discontinued in 1.0. A `jellyfin` token made by an
/// earlier version still loads and is listed, so it can be revoked, but every
/// request made with it is refused, and new ones cannot be created.
#[tokio::test]
async fn discontinued_jellyfin_token_is_refused_listed_revocable_and_not_creatable()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::Jellyfin).await?;

    // Every route the plugin used, plus ones it never could.
    for (method, uri) in [
        (Method::GET, "/api/v1/system/info"),
        (Method::GET, "/api/v1/events"),
        (Method::GET, "/api/v1/jobs/1/details"),
        (Method::POST, "/api/v1/jobs/enqueue"),
        (Method::GET, "/api/v1/settings/config"),
        (Method::POST, "/api/v1/engine/resume"),
        (Method::POST, "/api/v1/mcp"),
    ] {
        let response = app
            .clone()
            .oneshot(bearer_request(method.clone(), uri, &token, Body::empty()))
            .await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        let body = body_text(response).await;
        assert!(
            body.contains("API_TOKEN_DISCONTINUED"),
            "{method} {uri}: {body}"
        );
    }

    let session = create_session(state.db.as_ref()).await?;
    let list_response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/v1/settings/api-tokens",
            &session,
            Body::empty(),
        ))
        .await?;
    assert_eq!(list_response.status(), StatusCode::OK);
    let tokens: serde_json::Value =
        serde_json::from_slice(&to_bytes(list_response.into_body(), usize::MAX).await?)?;
    let listed = tokens
        .as_array()
        .and_then(|tokens| {
            tokens
                .iter()
                .find(|token| token["access_level"] == "jellyfin")
        })
        .cloned()
        .ok_or("the jellyfin token must still be listed")?;
    let id = listed["id"].as_i64().ok_or("token id")?;

    let create_response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/v1/settings/api-tokens",
            &session,
            json!({ "name": "jellyfin", "access_level": "jellyfin" }),
        ))
        .await?;
    assert_eq!(create_response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(create_response)
            .await
            .contains("API_TOKEN_ACCESS_LEVEL_DISCONTINUED")
    );
    assert_eq!(state.db.list_api_tokens().await?.len(), 1);

    let revoke_response = app
        .clone()
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/v1/settings/api-tokens/{id}"),
            &session,
            Body::empty(),
        ))
        .await?;
    assert_eq!(revoke_response.status(), StatusCode::OK);
    let after_revoke = app
        .oneshot(bearer_request(
            Method::GET,
            "/api/v1/system/info",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn arr_webhook_endpoint_translates_path_and_reuses_enqueue_rules()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let host_root = temp_path("alchemist_arr_webhook_root", "dir");
    let host_series_dir = host_root.join("Show");
    std::fs::create_dir_all(&host_series_dir)?;
    let host_file = host_series_dir.join("Episode 01.mkv");
    std::fs::write(&host_file, b"test")?;
    let canonical_host_file = std::fs::canonicalize(&host_file)?;

    let container_root = "/container/media/library";
    let host_root_string = host_root.to_string_lossy().to_string();
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.arr_path_translations = vec![crate::config::ArrPathTranslation {
            from: container_root.to_string(),
            to: host_root_string.clone(),
        }];
        config.scanner.directories.push(host_root_string.clone());
    })
    .await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::ArrWebhook,
    )
    .await?;

    let payload = json!({
        "eventType": "Download",
        "series": { "path": container_root },
        "episodeFile": { "relativePath": "Show/Episode 01.mkv" }
    });

    let first_response = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/webhooks/arr",
            &token,
            payload.clone(),
        ))
        .await?;
    assert_eq!(first_response.status(), StatusCode::OK);
    let first_json: serde_json::Value = serde_json::from_str(&body_text(first_response).await)?;
    assert_eq!(first_json["enqueued"], true);
    let resolved_path = first_json["resolved_path"]
        .as_str()
        .ok_or("missing resolved_path")?;
    assert_eq!(
        std::fs::canonicalize(PathBuf::from(resolved_path))?,
        canonical_host_file
    );

    assert!(
        state
            .db
            .get_job_by_input_path(canonical_host_file.to_string_lossy().as_ref())
            .await?
            .is_some()
    );

    let second_response = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/webhooks/arr",
            &token,
            payload,
        ))
        .await?;
    assert_eq!(second_response.status(), StatusCode::OK);
    let second_json: serde_json::Value = serde_json::from_str(&body_text(second_response).await)?;
    assert_eq!(second_json["enqueued"], false);

    cleanup_paths(&[host_root, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn arr_webhook_endpoint_returns_structured_error_when_payload_has_no_path()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::ArrWebhook,
    )
    .await?;

    let response = app
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/webhooks/arr",
            &token,
            json!({
                "eventType": "Download"
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(
        body["error"]["code"].as_str(),
        Some("ARR_WEBHOOK_PATH_MISSING")
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn engine_resume_waits_for_runtime_hardware()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    state.hardware_state.replace(None).await;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/engine/resume",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(
        body["error"]["code"].as_str(),
        Some("HARDWARE_DETECTION_PENDING")
    );
    assert!(state.agent.is_paused());

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn hardware_probe_log_route_returns_runtime_log()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    *state.hardware_probe_log.write().await = HardwareProbeLog {
        entries: vec![crate::system::hardware::HardwareProbeEntry {
            encoder: "hevc_videotoolbox".to_string(),
            backend: "videotoolbox".to_string(),
            device_path: None,
            success: false,
            stderr: Some("Unknown encoder".to_string()),
            vendor: "apple".to_string(),
            codec: "hevc".to_string(),
            selected: false,
            summary: "Encoder unavailable in current FFmpeg build".to_string(),
        }],
    };

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/system/hardware/probe-log",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let body = body_text(response).await;
    assert!(body.contains("\"encoder\":\"hevc_videotoolbox\""));
    assert!(body.contains("\"stderr\":\"Unknown encoder\""));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_complete_updates_runtime_hardware_without_mirroring_watch_dirs()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let watch_dir = temp_path("alchemist_setup_watch", "dir");
    std::fs::create_dir_all(&watch_dir)?;

    let (state, app, config_path, db_path) = build_test_app(true, 8, |config| {
        config.hardware.preferred_vendor = Some("cpu".to_string());
    })
    .await?;

    let response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/setup/complete",
                Body::from(
                    json!({
                        "username": "admin",
                        "password": "password123",
                        "size_reduction_threshold": 0.3,
                        "min_bpp_threshold": 0.1,
                        "min_file_size_mb": 50,
                        "concurrent_jobs": 1,
                        "directories": [watch_dir.to_string_lossy().to_string()],
                        "allow_cpu_encoding": true,
                        "output_codec": "av1",
                        "quality_profile": "balanced"
                    })
                    .to_string(),
                ),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let set_cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or("").to_string())
        .unwrap_or_default();
    assert!(!set_cookie.is_empty());

    assert!(
        !state
            .setup_required
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    assert_eq!(
        state
            .hardware_state
            .snapshot()
            .await
            .map(|info| info.vendor),
        Some(crate::system::hardware::Vendor::Cpu)
    );

    let watch_dirs = state.db.get_watch_dirs().await?;
    assert!(watch_dirs.is_empty());

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert!(persisted.scanner.watch_enabled);
    assert_eq!(
        persisted.scanner.directories,
        vec![
            std::fs::canonicalize(&watch_dir)?
                .to_string_lossy()
                .to_string()
        ]
    );

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/system/hardware")
                .header(header::COOKIE, set_cookie)
                .body(Body::empty())
                .unwrap_or_else(|err| panic!("failed to build hardware request: {err}")),
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"vendor\":\"cpu\""));

    cleanup_paths(&[watch_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_complete_accepts_nested_settings_payload()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let watch_dir = temp_path("alchemist_setup_nested_watch", "dir");
    std::fs::create_dir_all(&watch_dir)?;

    let (state, app, config_path, db_path) = build_test_app(true, 8, |config| {
        config.hardware.preferred_vendor = Some("cpu".to_string());
    })
    .await?;

    let mut settings = crate::config::Config::default();
    settings.transcode.concurrent_jobs = 3;
    settings.scanner.directories = vec![watch_dir.to_string_lossy().to_string()];
    settings.appearance.active_theme_id = Some("midnight".to_string());
    settings.notifications.targets = vec![crate::config::NotificationTargetConfig {
        name: "Discord".to_string(),
        target_type: "discord_webhook".to_string(),
        config_json: serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/test" }),
        endpoint_url: Some("https://discord.com/api/webhooks/test".to_string()),
        auth_token: None,
        events: vec!["encode.completed".to_string()],
        enabled: true,
    }];
    settings.schedule.windows = vec![crate::config::ScheduleWindowConfig {
        start_time: "22:00".to_string(),
        end_time: "06:00".to_string(),
        days_of_week: vec![1, 2, 3],
        enabled: true,
    }];

    let response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/setup/complete",
                Body::from(
                    json!({
                        "username": "admin",
                        "password": "password123",
                        "settings": settings,
                    })
                    .to_string(),
                ),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        !state
            .setup_required
            .load(std::sync::atomic::Ordering::Relaxed)
    );

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(
        persisted.appearance.active_theme_id.as_deref(),
        Some("midnight")
    );
    assert_eq!(persisted.notifications.targets.len(), 1);
    assert_eq!(persisted.schedule.windows.len(), 1);
    assert_eq!(persisted.transcode.concurrent_jobs, 3);
    assert_eq!(state.agent.concurrent_jobs_limit(), 3);

    cleanup_paths(&[watch_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_complete_rejects_nested_settings_without_library_directories()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let mut settings = crate::config::Config::default();
    settings.scanner.directories = Vec::new();

    let response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/setup/complete",
                Body::from(
                    json!({
                        "username": "admin",
                        "password": "password123",
                        "settings": settings,
                    })
                    .to_string(),
                ),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_text(response).await;
    assert!(body.contains("At least one library directory must be configured."));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn fs_endpoints_are_available_during_setup()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let browse_root = temp_path("alchemist_fs_browse", "dir");
    std::fs::create_dir_all(&browse_root)?;
    let media_dir = browse_root.join("movies");
    std::fs::create_dir_all(&media_dir)?;
    std::fs::write(media_dir.join("movie.mkv"), b"video")?;

    let (state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let browse_response = app
        .clone()
        .oneshot(localhost_request(
            Method::GET,
            &format!("/api/fs/browse?path={}", browse_root.to_string_lossy()),
            Body::empty(),
        ))
        .await?;
    assert_eq!(browse_response.status(), StatusCode::OK);
    let browse_body = body_text(browse_response).await;
    assert!(browse_body.contains("movies"));

    let preview_response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/fs/preview",
                Body::from(
                    json!({
                        "directories": [browse_root.to_string_lossy().to_string()]
                    })
                    .to_string(),
                ),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(preview_response.status(), StatusCode::OK);
    let preview_body = body_text(preview_response).await;
    assert!(preview_body.contains("\"total_media_files\":1"));
    assert!(preview_body.contains("\"truncated\":false"));
    assert!(!state.library_preview_in_progress.load(Ordering::SeqCst));

    cleanup_paths(&[browse_root, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn fs_preview_rejects_excessive_and_overlapping_requests()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let preview_root = temp_path("alchemist_fs_preview_guard", "dir");
    std::fs::create_dir_all(&preview_root)?;
    let (state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let excessive_directories = vec![
        preview_root.to_string_lossy().to_string();
        crate::system::fs_browser::FS_PREVIEW_MAX_DIRECTORIES + 1
    ];
    let excessive_response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/fs/preview",
                Body::from(json!({ "directories": excessive_directories }).to_string()),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(excessive_response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(excessive_response)
            .await
            .contains("FS_PREVIEW_TOO_MANY_DIRECTORIES")
    );

    state
        .library_preview_in_progress
        .store(true, Ordering::SeqCst);
    let busy_response = app
        .clone()
        .oneshot({
            let mut request = localhost_request(
                Method::POST,
                "/api/fs/preview",
                Body::from(
                    json!({
                        "directories": [preview_root.to_string_lossy().to_string()]
                    })
                    .to_string(),
                ),
            );
            request.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json"),
            );
            request
        })
        .await?;
    assert_eq!(busy_response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(body_text(busy_response).await.contains("PREVIEW_BUSY"));
    state
        .library_preview_in_progress
        .store(false, Ordering::SeqCst);

    cleanup_paths(&[preview_root, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn library_preview_rejects_paths_outside_configured_roots()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // A directory that is NOT a configured library folder or watch dir.
    let outside_dir = temp_path("alchemist_preview_outside", "dir");
    std::fs::create_dir_all(&outside_dir)?;

    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/v1/library/preview",
            &token,
            json!({ "path": outside_dir.to_string_lossy().to_string() }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_text(response).await;
    assert!(body.contains("PREVIEW_PATH_FORBIDDEN"));

    cleanup_paths(&[outside_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn fs_endpoints_require_loopback_during_setup()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let browse_root = temp_path("alchemist_fs_remote", "dir");
    std::fs::create_dir_all(&browse_root)?;

    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let browse_response = app
        .clone()
        .oneshot(remote_request(
            Method::GET,
            &format!("/api/fs/browse?path={}", browse_root.to_string_lossy()),
            Body::empty(),
        ))
        .await?;
    assert_eq!(browse_response.status(), StatusCode::FORBIDDEN);
    let browse_body = body_text(browse_response).await;
    assert!(browse_body.contains("local network"));

    let mut preview_request = remote_request(
        Method::POST,
        "/api/fs/preview",
        Body::from(
            json!({
                "directories": [browse_root.to_string_lossy().to_string()]
            })
            .to_string(),
        ),
    );
    preview_request.headers_mut().insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );

    let preview_response = app.clone().oneshot(preview_request).await?;
    assert_eq!(preview_response.status(), StatusCode::FORBIDDEN);
    let preview_body = body_text(preview_response).await;
    assert!(preview_body.contains("local network"));

    cleanup_paths(&[browse_root, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_html_routes_allow_lan_clients() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let response = app
        .clone()
        .oneshot(lan_request(Method::GET, "/setup", Body::empty()))
        .await?;
    assert_ne!(response.status(), StatusCode::FORBIDDEN);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_html_routes_reject_public_clients()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let response = app
        .clone()
        .oneshot(remote_request(Method::GET, "/setup", Body::empty()))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = body_text(response).await;
    assert!(body.contains("only available from the local network"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

/// A request whose TCP peer is `peer`, carrying `headers` (e.g. the
/// forwarding headers a reverse proxy adds).
fn request_from_peer(
    peer: [u8; 4],
    method: Method,
    uri: &str,
    headers: &[(&'static str, &str)],
) -> Request<Body> {
    let mut request = match Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
    {
        Ok(request) => request,
        Err(err) => panic!("failed to build peer request: {err}"),
    };
    for (name, value) in headers {
        let value = match header::HeaderValue::from_str(value) {
            Ok(value) => value,
            Err(err) => panic!("invalid test header value: {err}"),
        };
        request.headers_mut().append(*name, value);
    }
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((peer, 3000))));
    request
}

// P2-66: with the default empty `trusted_proxies`, forwarded headers are
// ignored and the TCP peer counts as the client. Behind a Docker reverse
// proxy every request then comes from the proxy's private address, so the
// LAN gates must refuse requests that evidently came through a proxy rather
// than wave the whole internet through as "LAN".
const DOCKER_PROXY_PEER: [u8; 4] = [172, 18, 0, 2];

#[tokio::test]
async fn setup_gate_refuses_requests_forwarded_by_an_unlisted_proxy()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    for forwarded in [
        ("X-Forwarded-For", "203.0.113.9"),
        ("X-Real-IP", "203.0.113.9"),
        ("Forwarded", "for=203.0.113.9"),
    ] {
        let response = app
            .clone()
            .oneshot(request_from_peer(
                DOCKER_PROXY_PEER,
                Method::GET,
                "/api/setup/status",
                &[forwarded],
            ))
            .await?;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{} from an unlisted private peer must not pass the setup gate",
            forwarded.0
        );
        let body = body_text(response).await;
        assert!(body.contains("SETUP_ACCESS_FORBIDDEN"));
        assert!(
            body.contains("trusted_proxies") && body.contains("ALCHEMIST_SETUP_TOKEN"),
            "the refusal must name the ways out: {body}"
        );
    }

    // A proxy on the same host (loopback peer) is not trusted either while
    // the list is empty.
    let response = app
        .clone()
        .oneshot(request_from_peer(
            [127, 0, 0, 1],
            Method::GET,
            "/setup",
            &[("X-Forwarded-For", "203.0.113.9")],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // Control: the same LAN peer without forwarding headers is a LAN client.
    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/api/setup/status",
            &[],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn metrics_gate_refuses_requests_forwarded_by_an_unlisted_proxy()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.metrics_enabled = true;
    })
    .await?;

    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/metrics",
            &[("X-Forwarded-For", "203.0.113.9")],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(body_text(response).await.contains("METRICS_LAN_ONLY"));

    // Control: a scraper on the Docker network, connecting directly.
    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/metrics",
            &[],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn metrics_report_every_job_state_and_encoder_selections()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.metrics_enabled = true;
    })
    .await?;
    let (_job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Queued).await?;
    state
        .metrics
        .record_encoder_selection("hevc_nvenc", "nvenc");

    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/metrics",
            &[],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;

    assert!(body.contains("alchemist_jobs_total{status=\"queued\"} 1"));
    // States without jobs report 0 instead of dropping out of the scrape.
    for status in [
        "analyzing",
        "encoding",
        "remuxing",
        "completed",
        "skipped",
        "failed",
        "cancelled",
        "resuming",
    ] {
        let sample = format!("alchemist_jobs_total{{status=\"{status}\"}} 0");
        assert!(body.contains(&sample), "missing `{sample}` in:\n{body}");
    }
    assert!(body.contains(
        "alchemist_encoder_selections_total{backend=\"nvenc\",encoder=\"hevc_nvenc\"} 1"
    ));

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn logged_in_requests_through_an_unlisted_proxy_still_work()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // No lockout: only the setup and /metrics LAN gates change. A logged-in
    // user behind an unlisted reverse proxy keeps working.
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let cookie = format!("alchemist_session={token}");

    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/api/settings/bundle",
            &[
                ("X-Forwarded-For", "203.0.113.9"),
                ("X-Real-IP", "203.0.113.9"),
                ("Cookie", cookie.as_str()),
            ],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn listed_proxy_forwards_the_real_client_to_the_setup_gate()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |config| {
        config.system.trusted_proxies = vec!["172.18.0.2".to_string()];
    })
    .await?;

    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/api/setup/status",
            &[("X-Forwarded-For", "192.168.1.40")],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/api/setup/status",
            &[("X-Forwarded-For", "203.0.113.9")],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn ignored_forwarding_headers_are_warned_about_once()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let peer = IpAddr::from(DOCKER_PROXY_PEER);

    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    assert!(
        middleware::warn_ignored_forwarding_once(&state, peer),
        "the first ignored forwarding header must log the warning"
    );
    assert!(
        !middleware::warn_ignored_forwarding_once(&state, peer),
        "the warning is logged once per process, not per request"
    );

    // Any proxied /api request (not only setup or /metrics) reaches the
    // warning, so operators who never open setup still see it.
    let (proxied_state, proxied_app, proxied_config, proxied_db) =
        build_test_app(false, 8, |_| {}).await?;
    let response = proxied_app
        .clone()
        .oneshot(request_from_peer(
            DOCKER_PROXY_PEER,
            Method::GET,
            "/api/health",
            &[("X-Forwarded-For", "203.0.113.9")],
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        !middleware::warn_ignored_forwarding_once(&proxied_state, peer),
        "the proxied request should already have logged the warning"
    );

    cleanup_paths(&[config_path, db_path, proxied_config, proxied_db]);
    Ok(())
}

#[tokio::test]
async fn setup_status_rejects_public_clients_during_setup()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(true, 8, |_| {}).await?;

    let response = app
        .clone()
        .oneshot(remote_request(
            Method::GET,
            "/api/setup/status",
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn public_clients_can_reach_login_after_setup()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;

    let response = app
        .clone()
        .oneshot(remote_request(Method::GET, "/login", Body::empty()))
        .await?;
    assert_ne!(response.status(), StatusCode::FORBIDDEN);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn login_returns_internal_error_when_user_lookup_fails()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    state.db.pool.close().await;

    let mut request = remote_request(
        Method::POST,
        "/api/auth/login",
        Body::from(
            json!({
                "username": "tester",
                "password": "not-important"
            })
            .to_string(),
        ),
    );
    request.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );

    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn proxied_clients_have_independent_login_rate_limits()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let peer = Some(IpAddr::from([127, 0, 0, 1]));

    let mut first_headers = axum::http::HeaderMap::new();
    first_headers.insert(
        "X-Forwarded-For",
        header::HeaderValue::from_static("203.0.113.20"),
    );
    let trusted_proxies = [IpAddr::from([127, 0, 0, 1])];
    let Some(first_client) = middleware::resolved_client_ip(peer, &first_headers, &trusted_proxies)
    else {
        panic!("trusted proxy should resolve first client");
    };

    for _ in 0..middleware::LOGIN_RATE_LIMIT_CAPACITY as usize {
        assert!(middleware::allow_login_attempt(&state, first_client).await);
    }
    assert!(!middleware::allow_login_attempt(&state, first_client).await);

    let mut second_headers = axum::http::HeaderMap::new();
    second_headers.insert(
        "X-Forwarded-For",
        header::HeaderValue::from_static("203.0.113.21"),
    );
    let Some(second_client) =
        middleware::resolved_client_ip(peer, &second_headers, &trusted_proxies)
    else {
        panic!("trusted proxy should resolve second client");
    };
    assert!(middleware::allow_login_attempt(&state, second_client).await);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn settings_bundle_requires_auth_after_setup()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;

    let get_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/settings/bundle")
                .body(Body::empty())
                .unwrap_or_else(|err| panic!("failed to build settings bundle GET request: {err}")),
        )
        .await?;
    assert_eq!(get_response.status(), StatusCode::UNAUTHORIZED);

    let put_response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/settings/bundle")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap_or_else(|err| panic!("failed to build settings bundle PUT request: {err}")),
        )
        .await?;
    assert_eq!(put_response.status(), StatusCode::UNAUTHORIZED);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn transcode_settings_round_trip_subtitle_mode()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/transcode",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"subtitle_mode\":\"copy\""));
    assert!(body.contains("\"stream_rules\""));

    let mut payload = sample_transcode_payload();
    payload.subtitle_mode = crate::config::SubtitleMode::None;
    payload.stream_rules = crate::config::StreamRules {
        strip_audio_by_title: vec!["commentary".to_string()],
        keep_audio_languages: vec!["eng".to_string()],
        keep_only_default_audio: false,
        ..Default::default()
    };
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/transcode",
            &token,
            serde_json::to_value(&payload)?,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(
        persisted.transcode.subtitle_mode,
        crate::config::SubtitleMode::None
    );
    assert_eq!(
        persisted.transcode.stream_rules.strip_audio_by_title,
        vec!["commentary".to_string()]
    );
    assert_eq!(
        persisted.transcode.stream_rules.keep_audio_languages,
        vec!["eng".to_string()]
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn system_settings_round_trip_watch_enabled()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.scanner.watch_enabled = true;
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/system",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"watch_enabled\":true"));
    assert!(body.contains("\"conversion_upload_limit_gb\":8"));
    assert!(body.contains("\"conversion_download_retention_hours\":1"));
    assert!(body.contains("\"update_channel\":\"stable\""));

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/system",
            &token,
            json!({
                "monitoring_poll_interval": 2.0,
                "conversion_upload_limit_gb": 12,
                "conversion_download_retention_hours": 6,
                "watch_enabled": false,
                "update_channel": "rc",
                "update_auto_check": true,
                "update_check_interval_hours": 12
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert!(!persisted.scanner.watch_enabled);
    assert_eq!(persisted.system.conversion_upload_limit_gb, 12);
    assert_eq!(persisted.system.conversion_download_retention_hours, 6);
    assert_eq!(persisted.updates.channel, crate::config::UpdateChannel::Rc);
    assert!(persisted.updates.auto_check);
    assert_eq!(persisted.updates.check_interval_hours, 12);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_upload_rejects_oversized_requests_without_persisting_jobs()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.conversion_upload_limit_gb = 1;
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;
    let boundary = "alchemist-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.mkv\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(b"tiny");
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let response = app
        .clone()
        .oneshot(auth_multipart_request(
            Method::POST,
            "/api/conversion/uploads",
            &token,
            boundary,
            Some(1024_u64 * 1024 * 1024 + 1),
            body,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(count_conversion_jobs_in_db(db_path.as_path()).await?, 0);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_upload_accepts_payloads_above_axum_default_body_limit()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.conversion_upload_limit_gb = 1;
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;
    let boundary = "alchemist-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.mov\"\r\nContent-Type: video/quicktime\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend(std::iter::repeat_n(b'x', 2 * 1024 * 1024 + 1024));
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let response = app
        .clone()
        .oneshot(auth_multipart_request(
            Method::POST,
            "/api/conversion/uploads",
            &token,
            boundary,
            Some(body.len() as u64),
            body,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let body = body_text(response).await;
    assert!(!body.contains("multipart/form-data"));
    assert_eq!(count_conversion_jobs_in_db(db_path.as_path()).await?, 0);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_cleanup_skips_active_linked_jobs()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let upload_path = temp_path("alchemist_conversion_upload_active", "mkv");
    let output_path = temp_path("alchemist_conversion_output_active", "mkv");
    std::fs::write(&upload_path, b"source")?;

    let settings = crate::conversion::ConversionSettings::default();
    let analysis = sample_media_analysis(upload_path.as_path());
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2000-01-01 00:00:00",
        )
        .await?;
    state
        .db
        .enqueue_job(
            upload_path.as_path(),
            output_path.as_path(),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let linked_job = state
        .db
        .get_job_by_input_path(&upload_path.to_string_lossy())
        .await?
        .ok_or_else(|| std::io::Error::other("missing linked job"))?;
    state
        .db
        .update_conversion_job_start(
            conversion_job.id,
            &output_path.to_string_lossy(),
            linked_job.id,
        )
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/conversion/jobs/{}", conversion_job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        state
            .db
            .get_conversion_job(conversion_job.id)
            .await?
            .is_some()
    );
    assert!(upload_path.exists());

    cleanup_paths(&[upload_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_cleanup_preserves_completed_jobs_until_downloaded()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let upload_path = temp_path("alchemist_conversion_upload_completed", "mkv");
    let output_path = temp_path("alchemist_conversion_output_completed", "mkv");
    std::fs::write(&upload_path, b"source")?;
    std::fs::write(&output_path, b"encoded")?;

    let settings = crate::conversion::ConversionSettings::default();
    let analysis = sample_media_analysis(upload_path.as_path());
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2000-01-01 00:00:00",
        )
        .await?;
    state
        .db
        .enqueue_job(
            upload_path.as_path(),
            output_path.as_path(),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let linked_job = state
        .db
        .get_job_by_input_path(&upload_path.to_string_lossy())
        .await?
        .ok_or_else(|| std::io::Error::other("missing linked job"))?;
    state
        .db
        .update_conversion_job_start(
            conversion_job.id,
            &output_path.to_string_lossy(),
            linked_job.id,
        )
        .await?;
    state
        .db
        .update_job_status(linked_job.id, JobState::Completed)
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/conversion/jobs/{}", conversion_job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        state
            .db
            .get_conversion_job(conversion_job.id)
            .await?
            .is_some()
    );
    assert!(output_path.exists());

    cleanup_paths(&[upload_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_cleanup_removes_downloaded_jobs_after_retention()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let upload_path = temp_path("alchemist_conversion_upload_downloaded", "mkv");
    let output_path = temp_path("alchemist_conversion_output_downloaded", "mkv");
    std::fs::write(&upload_path, b"source")?;
    std::fs::write(&output_path, b"encoded")?;

    let settings = crate::conversion::ConversionSettings::default();
    let analysis = sample_media_analysis(upload_path.as_path());
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2000-01-01 00:00:00",
        )
        .await?;
    state
        .db
        .enqueue_job(
            upload_path.as_path(),
            output_path.as_path(),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let linked_job = state
        .db
        .get_job_by_input_path(&upload_path.to_string_lossy())
        .await?
        .ok_or_else(|| std::io::Error::other("missing linked job"))?;
    state
        .db
        .update_conversion_job_start(
            conversion_job.id,
            &output_path.to_string_lossy(),
            linked_job.id,
        )
        .await?;
    state
        .db
        .update_job_status(linked_job.id, JobState::Completed)
        .await?;
    state
        .db
        .mark_conversion_job_downloaded(conversion_job.id, "2000-01-01 00:00:00")
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/conversion/jobs/{}", conversion_job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        state
            .db
            .get_conversion_job(conversion_job.id)
            .await?
            .is_none()
    );
    assert!(!upload_path.exists());
    assert!(!output_path.exists());

    cleanup_paths(&[upload_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_preview_returns_500_when_persistence_fails()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let upload_path = temp_path("alchemist_conversion_preview_lock", "mkv");
    std::fs::write(&upload_path, b"source")?;

    let settings = crate::conversion::ConversionSettings::default();
    let analysis = sample_media_analysis(upload_path.as_path());
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2999-01-01 00:00:00",
        )
        .await?;

    let mut lock_connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path)).await?;
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut lock_connection)
        .await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/conversion/preview",
            &token,
            json!({
                "conversion_job_id": conversion_job.id,
                "settings": settings
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    sqlx::query("ROLLBACK")
        .execute(&mut lock_connection)
        .await?;

    let persisted = state
        .db
        .get_conversion_job(conversion_job.id)
        .await?
        .ok_or_else(|| std::io::Error::other("missing conversion job"))?;
    assert_eq!(persisted.status, "uploaded");

    cleanup_paths(&[upload_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_preview_returns_summary_estimate()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    state
        .hardware_state
        .replace(Some(crate::system::hardware::HardwareInfo {
            vendor: crate::system::hardware::Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["hevc".to_string()],
            backends: vec![crate::system::hardware::BackendCapability {
                kind: crate::system::hardware::HardwareBackend::Vaapi,
                codec: "hevc".to_string(),
                encoder: "libx265".to_string(),
                device_path: None,
            }],
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }))
        .await;
    let upload_path = temp_path("alchemist_conversion_preview_summary", "mkv");
    std::fs::write(&upload_path, b"source")?;

    let settings = crate::conversion::ConversionSettings::default();
    let mut analysis = sample_media_analysis(upload_path.as_path());
    analysis.metadata.size_bytes = 100_000_000;
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2999-01-01 00:00:00",
        )
        .await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/conversion/preview",
            &token,
            json!({
                "conversion_job_id": conversion_job.id,
                "settings": settings
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let body: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(body["summary"]["source"]["container"], "mkv");
    assert_eq!(body["summary"]["planned_output"]["mode"], "compress");
    assert!(
        body["summary"]["estimate"]["estimated_savings_bytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    cleanup_paths(&[upload_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn conversion_download_marks_downloaded_only_after_full_stream()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.conversion_download_retention_hours = 2;
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;
    let upload_path = temp_path("alchemist_conversion_upload_stream", "mkv");
    let output_path = temp_path("alchemist_conversion_output_stream", "mkv");
    std::fs::write(&upload_path, b"source")?;
    std::fs::write(&output_path, vec![b'x'; 32 * 1024])?;

    let settings = crate::conversion::ConversionSettings::default();
    let analysis = sample_media_analysis(upload_path.as_path());
    let conversion_job = state
        .db
        .create_conversion_job(
            &upload_path.to_string_lossy(),
            "transcode",
            &serde_json::to_string(&settings)?,
            Some(&serde_json::to_string(&analysis)?),
            "2999-01-01 00:00:00",
        )
        .await?;
    state
        .db
        .enqueue_job(
            upload_path.as_path(),
            output_path.as_path(),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let linked_job = state
        .db
        .get_job_by_input_path(&upload_path.to_string_lossy())
        .await?
        .ok_or_else(|| std::io::Error::other("missing linked job"))?;
    state
        .db
        .update_conversion_job_start(
            conversion_job.id,
            &output_path.to_string_lossy(),
            linked_job.id,
        )
        .await?;
    state
        .db
        .update_job_status(linked_job.id, JobState::Completed)
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/conversion/jobs/{}/download", conversion_job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut interrupted_body = response.into_body();
    let frame = tokio::time::timeout(
        tokio::time::Duration::from_secs(2),
        interrupted_body.frame(),
    )
    .await?;
    assert!(frame.is_some());
    drop(interrupted_body);

    let interrupted = state
        .db
        .get_conversion_job(conversion_job.id)
        .await?
        .ok_or_else(|| std::io::Error::other("missing conversion job"))?;
    assert!(interrupted.downloaded_at.is_none());

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/conversion/jobs/{}/download", conversion_job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let downloaded = to_bytes(response.into_body(), usize::MAX).await?;
    assert_eq!(downloaded.len(), 32 * 1024);

    let completed = state
        .db
        .get_conversion_job(conversion_job.id)
        .await?
        .ok_or_else(|| std::io::Error::other("missing conversion job"))?;
    assert!(completed.downloaded_at.is_some());
    assert_eq!(completed.status, "downloaded");

    cleanup_paths(&[upload_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn restore_validation_accepts_downloaded_backup_snapshot()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    state
        .db
        .enqueue_job(
            Path::new("/tmp/restore-validation.mkv"),
            Path::new("/tmp/restore-validation-out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;

    let backup_response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/system/backup",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(backup_response.status(), StatusCode::OK);
    let backup_bytes = to_bytes(backup_response.into_body(), usize::MAX)
        .await?
        .to_vec();

    let boundary = "alchemist-restore-validation";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"backup\"; filename=\"alchemist.db.gz\"\r\nContent-Type: application/gzip\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&backup_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let response = app
        .clone()
        .oneshot(auth_multipart_request(
            Method::POST,
            "/api/v1/system/backup/validate-restore",
            &token,
            boundary,
            Some(body.len() as u64),
            body,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
    assert_eq!(payload["valid"], true);
    assert_eq!(payload["schema_version"], "19");
    assert_eq!(payload["min_compatible_version"], "0.2.5");
    assert_eq!(payload["job_count"], 1);
    assert!(payload["migration_count"].as_i64().unwrap_or(0) > 0);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn restore_validation_rejects_non_gzip_upload()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let boundary = "alchemist-restore-invalid";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"backup\"; filename=\"bad.db.gz\"\r\nContent-Type: application/gzip\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(b"not a gzip sqlite backup");
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let response = app
        .clone()
        .oneshot(auth_multipart_request(
            Method::POST,
            "/api/v1/system/backup/validate-restore",
            &token,
            boundary,
            Some(body.len() as u64),
            body,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_text(response).await;
    assert!(body.contains("RESTORE_BACKUP_DECOMPRESS_FAILED"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn settings_bundle_put_projects_extended_settings_to_db()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let mut payload = crate::config::Config::default();
    payload.appearance.active_theme_id = Some("midnight".to_string());
    payload.scanner.extra_watch_dirs = vec![crate::config::WatchDirConfig {
        path: "/tmp/library".to_string(),
        is_recursive: true,
    }];
    payload.files.output_suffix = "-custom".to_string();
    payload.schedule.windows = vec![crate::config::ScheduleWindowConfig {
        start_time: "22:00".to_string(),
        end_time: "06:00".to_string(),
        days_of_week: vec![1, 2, 3],
        enabled: true,
    }];
    payload.notifications.enabled = true;
    payload.notifications.targets = vec![crate::config::NotificationTargetConfig {
        name: "Discord".to_string(),
        target_type: "discord_webhook".to_string(),
        config_json: serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/test" }),
        endpoint_url: Some("https://discord.com/api/webhooks/test".to_string()),
        auth_token: None,
        events: vec!["encode.completed".to_string()],
        enabled: true,
    }];

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            serde_json::to_value(&payload)?,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let watch_dirs = state.db.get_watch_dirs().await?;
    assert_eq!(watch_dirs.len(), 1);
    assert_eq!(watch_dirs[0].path, "/tmp/library");

    let file_settings = state.db.get_file_settings().await?;
    assert_eq!(file_settings.output_suffix, "-custom");

    let schedule = state.db.get_schedule_windows().await?;
    assert_eq!(schedule.len(), 1);

    let notifications = state.db.get_notification_targets().await?;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].target_type, "discord_webhook");

    let theme = state.db.get_preference("active_theme_id").await?;
    assert_eq!(theme.as_deref(), Some("midnight"));

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(
        persisted.appearance.active_theme_id.as_deref(),
        Some("midnight")
    );
    assert_eq!(persisted.files.output_suffix, "-custom");
    assert_eq!(persisted.scanner.extra_watch_dirs.len(), 1);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notifications_settings_get_includes_quiet_hours_fields()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.notifications.daily_summary_time_local = "07:30".to_string();
        config.notifications.quiet_hours_enabled = true;
        config.notifications.quiet_hours_start_local = "21:15".to_string();
        config.notifications.quiet_hours_end_local = "06:45".to_string();
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/notifications",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["daily_summary_time_local"], "07:30");
    assert_eq!(payload["quiet_hours_enabled"], true);
    assert_eq!(payload["quiet_hours_start_local"], "21:15");
    assert_eq!(payload["quiet_hours_end_local"], "06:45");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notifications_settings_put_normalizes_quiet_hours_and_rejects_equal_window()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let put_response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/notifications",
            &token,
            json!({
                "daily_summary_time_local": "7:5",
                "quiet_hours_enabled": true,
                "quiet_hours_start_local": "22:5",
                "quiet_hours_end_local": "6:3"
            }),
        ))
        .await?;
    assert_eq!(put_response.status(), StatusCode::OK);

    let get_response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/notifications",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(get_response.status(), StatusCode::OK);
    let payload: serde_json::Value = serde_json::from_str(&body_text(get_response).await)?;
    assert_eq!(payload["daily_summary_time_local"], "07:05");
    assert_eq!(payload["quiet_hours_start_local"], "22:05");
    assert_eq!(payload["quiet_hours_end_local"], "06:03");

    let invalid_response = app
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/notifications",
            &token,
            json!({
                "quiet_hours_enabled": true,
                "quiet_hours_start_local": "10:00",
                "quiet_hours_end_local": "10:00"
            }),
        ))
        .await?;
    assert_eq!(invalid_response.status(), StatusCode::BAD_REQUEST);
    let invalid_body = body_text(invalid_response).await;
    assert!(invalid_body.contains("quiet hours start and end must differ"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn delete_notification_removes_only_one_duplicate_target()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let duplicate_target = crate::config::NotificationTargetConfig {
        name: "Discord".to_string(),
        target_type: "discord_webhook".to_string(),
        config_json: serde_json::json!({
            "webhook_url": "https://discord.com/api/webhooks/test"
        }),
        endpoint_url: None,
        auth_token: None,
        events: vec!["encode.completed".to_string()],
        enabled: true,
    };
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.notifications.targets = vec![duplicate_target.clone(), duplicate_target.clone()];
    })
    .await?;
    let projected = state.config.read().await.clone();
    crate::settings::project_config_to_db(state.db.as_ref(), &projected).await?;
    let token = create_session(state.db.as_ref()).await?;

    let targets = state.db.get_notification_targets().await?;
    assert_eq!(targets.len(), 2);

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/settings/notifications/{}", targets[0].id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(persisted.notifications.targets.len(), 1);

    let stored_targets = state.db.get_notification_targets().await?;
    assert_eq!(stored_targets.len(), 1);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn delete_schedule_removes_only_one_duplicate_window()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let duplicate_window = crate::config::ScheduleWindowConfig {
        start_time: "22:00".to_string(),
        end_time: "06:00".to_string(),
        days_of_week: vec![1, 2, 3],
        enabled: true,
    };
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.schedule.windows = vec![duplicate_window.clone(), duplicate_window.clone()];
    })
    .await?;
    let projected = state.config.read().await.clone();
    crate::settings::project_config_to_db(state.db.as_ref(), &projected).await?;
    let token = create_session(state.db.as_ref()).await?;

    let windows = state.db.get_schedule_windows().await?;
    assert_eq!(windows.len(), 2);

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/settings/schedule/{}", windows[0].id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(persisted.schedule.windows.len(), 1);

    let stored_windows = state.db.get_schedule_windows().await?;
    assert_eq!(stored_windows.len(), 1);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn raw_config_put_overwrites_divergent_db_projection()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    state.db.add_watch_dir("/tmp/stale", true).await?;

    let mut payload = crate::config::Config::default();
    payload.appearance.active_theme_id = Some("ember".to_string());
    payload.files.output_extension = "mp4".to_string();
    let raw_toml = toml::to_string_pretty(&payload)?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/config",
            &token,
            json!({ "raw_toml": raw_toml }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let watch_dirs = state.db.get_watch_dirs().await?;
    assert!(watch_dirs.is_empty());
    let file_settings = state.db.get_file_settings().await?;
    assert_eq!(file_settings.output_extension, "mp4");
    let theme = state.db.get_preference("active_theme_id").await?;
    assert_eq!(theme.as_deref(), Some("ember"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn raw_config_validate_returns_summary_without_persisting()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let mut payload = crate::config::Config::default();
    payload.files.delete_source = true;
    payload.files.replace_strategy = "replace".to_string();
    payload.scanner.directories = vec!["/media/movies".to_string()];
    let raw_toml = toml::to_string_pretty(&payload)?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/v1/settings/config/validate",
            &token,
            json!({ "raw_toml": raw_toml }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
    assert_eq!(body["valid"], true);
    assert_eq!(body["summary"]["output_codec"], "av1");
    assert_eq!(body["summary"]["replace_strategy"], "replace");
    assert_eq!(body["summary"]["watch_dirs"], 1);
    assert!(
        body["warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
    );

    let persisted = state.config.read().await.clone();
    assert!(!persisted.files.delete_source);
    assert_eq!(persisted.files.replace_strategy, "keep");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn hardware_settings_get_exposes_configured_device_path()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let explicit_path = if cfg!(target_os = "linux") {
        "/dev/dri/renderD128".to_string()
    } else {
        "custom-device".to_string()
    };
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.hardware.device_path = Some(explicit_path.clone());
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/hardware",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"device_path\""));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn sse_route_emits_lagged_event_and_recovers()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 1, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/events",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    state.event_channels.jobs.send(JobEvent::Log {
        level: "info".to_string(),
        job_id: Some(1),
        message: "first".to_string(),
    })?;
    state.event_channels.jobs.send(JobEvent::Log {
        level: "info".to_string(),
        job_id: Some(1),
        message: "second".to_string(),
    })?;

    let mut body = response.into_body();
    let mut rendered = String::new();

    while rendered.matches("event:").count() < 2 {
        let maybe_frame =
            tokio::time::timeout(tokio::time::Duration::from_secs(2), body.frame()).await?;
        let Some(frame) = maybe_frame else {
            break;
        };
        let frame = frame?;
        if let Ok(data) = frame.into_data() {
            rendered.push_str(&String::from_utf8_lossy(&data));
        }
    }

    assert!(rendered.contains("event: lagged"));
    assert!(rendered.contains("event: log"));
    assert!(rendered.contains("\"second\""));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

/// Read an event-stream body until it ends. True when it ended within
/// `limit`, false when it was still open.
async fn sse_body_ends_within(body: &mut Body, limit: std::time::Duration) -> bool {
    tokio::time::timeout(limit, async {
        while let Some(frame) = body.frame().await {
            if frame.is_err() {
                break;
            }
        }
    })
    .await
    .is_ok()
}

// P2-64: `/api/events` authenticated once, at connect. A revoked token, a
// logged-out session or an expired one kept its open stream, with every
// log, path and progress event, for as long as the connection lived.

#[tokio::test]
async fn revoking_a_token_ends_its_open_event_stream()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let admin = create_session(state.db.as_ref()).await?;
    let dashboard_token = format!("api-token-{}", rand::random::<u64>());
    let stored = state
        .db
        .create_api_token(
            "dashboard",
            &dashboard_token,
            crate::db::ApiTokenAccessLevel::ReadOnly,
        )
        .await?;

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/v1/events",
            &dashboard_token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    assert!(
        !sse_body_ends_within(&mut body, std::time::Duration::from_millis(500)).await,
        "a valid token's stream stays open"
    );

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::DELETE,
            &format!("/api/settings/api-tokens/{}", stored.id),
            &admin,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        sse_body_ends_within(&mut body, std::time::Duration::from_secs(5)).await,
        "the revoked token's stream must end"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn logging_out_ends_only_that_sessions_event_stream()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let leaving = create_session(state.db.as_ref()).await?;
    let staying_user = state.db.create_user("second-user", "hash").await?;
    let staying = format!("test-session-{}", rand::random::<u64>());
    state
        .db
        .create_session(
            staying_user,
            &staying,
            Utc::now() + chrono::Duration::days(1),
        )
        .await?;

    let mut leaving_body = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/events",
            &leaving,
            Body::empty(),
        ))
        .await?
        .into_body();
    let mut staying_body = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/events",
            &staying,
            Body::empty(),
        ))
        .await?
        .into_body();

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/auth/logout",
            &leaving,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    assert!(
        sse_body_ends_within(&mut leaving_body, std::time::Duration::from_secs(5)).await,
        "the logged-out session's stream must end"
    );
    assert!(
        !sse_body_ends_within(&mut staying_body, std::time::Duration::from_millis(500)).await,
        "another session's stream is not affected"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn credential_watch_ends_once_the_session_is_gone()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // Expiry, or a session removed without a logout request, is caught by
    // the periodic re-check rather than by a notification.
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let interval = std::time::Duration::from_millis(100);
    let (_changes, changes_rx) = tokio::sync::watch::channel(0u64);

    let mut ended = Box::pin(super::sse::credential_ended(
        state.db.clone(),
        middleware::AuthCredential::Session(token.clone()),
        changes_rx,
        interval,
    ));
    assert!(
        tokio::time::timeout(interval * 4, &mut ended)
            .await
            .is_err(),
        "the watch stays pending across several checks while the session is valid"
    );

    state.db.delete_session(&token).await?;
    assert!(
        tokio::time::timeout(interval * 5, &mut ended).await.is_ok(),
        "the watch must resolve within a check interval or two"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn credential_watch_survives_one_failed_check_but_not_repeated_ones()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, _app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let interval = std::time::Duration::from_millis(200);
    let (_changes, changes_rx) = tokio::sync::watch::channel(0u64);

    let mut ended = Box::pin(super::sse::credential_ended(
        state.db.clone(),
        middleware::AuthCredential::Session(token),
        changes_rx,
        interval,
    ));
    // Every check fails from now on.
    state.db.pool.close().await;
    assert!(
        tokio::time::timeout(interval * 3 / 2, &mut ended)
            .await
            .is_err(),
        "a single failed check must not end the stream"
    );
    assert!(
        tokio::time::timeout(interval * 5, &mut ended).await.is_ok(),
        "repeated failed checks must end the stream"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn job_detail_route_includes_logs_and_failure_summary()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Failed).await?;

    state
        .db
        .add_log("info", Some(job.id), "ffmpeg started")
        .await?;
    state
        .db
        .add_log("error", Some(job.id), "No such file or directory")
        .await?;
    state
        .db
        .upsert_job_failure_explanation(
            job.id,
            &crate::explanations::failure_from_summary("No such file or directory"),
        )
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/jobs/{}/details", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(
        payload["job_failure_summary"].as_str(),
        Some("No such file or directory")
    );
    assert_eq!(
        payload["failure_explanation"]["code"].as_str(),
        Some("source_missing")
    );
    assert_eq!(payload["job_logs"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        payload["job_logs"][1]["message"].as_str(),
        Some("No such file or directory")
    );

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn jobs_table_includes_structured_decision_explanation()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Skipped).await?;

    state
        .db
        .add_decision(
            job.id,
            "skip",
            "bpp_below_threshold|bpp=0.043,threshold=0.050",
        )
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/jobs",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    let first = payload
        .as_array()
        .and_then(|items| items.first())
        .unwrap_or_else(|| panic!("missing job row"));
    assert_eq!(
        first["decision_explanation"]["code"].as_str(),
        Some("bpp_below_threshold")
    );
    assert_eq!(
        first["decision_reason"].as_str(),
        Some("bpp_below_threshold|bpp=0.043,threshold=0.050")
    );

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn job_detail_route_falls_back_to_legacy_failure_summary()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Failed).await?;

    state
        .db
        .add_log("error", Some(job.id), "No such file or directory")
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/jobs/{}/details", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(
        payload["failure_explanation"]["code"].as_str(),
        Some("source_missing")
    );
    assert_eq!(
        payload["job_failure_summary"].as_str(),
        Some("No such file or directory")
    );

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn job_detail_route_returns_internal_error_when_encode_attempts_query_fails()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Queued).await?;

    sqlx::query("DROP TABLE encode_attempts")
        .execute(&state.db.pool)
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            &format!("/api/jobs/{}/details", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn enqueue_job_endpoint_accepts_supported_absolute_files()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config
            .scanner
            .directories
            .push(std::env::temp_dir().to_string_lossy().to_string());
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let input_path = temp_path("alchemist_enqueue_input", "mkv");
    std::fs::write(&input_path, b"test")?;
    let canonical_input = std::fs::canonicalize(&input_path)?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/enqueue",
            &token,
            json!({ "path": input_path.to_string_lossy() }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["enqueued"], true);
    assert!(
        state
            .db
            .get_job_by_input_path(canonical_input.to_string_lossy().as_ref())
            .await?
            .is_some()
    );

    cleanup_paths(&[input_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn enqueue_job_endpoint_rejects_relative_paths_and_unsupported_extensions()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config
            .scanner
            .directories
            .push(std::env::temp_dir().to_string_lossy().to_string());
    })
    .await?;
    let token = create_session(_state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/enqueue",
            &token,
            json!({ "path": "relative/movie.mkv" }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let unsupported = temp_path("alchemist_enqueue_unsupported", "txt");
    std::fs::write(&unsupported, b"test")?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/enqueue",
            &token,
            json!({ "path": unsupported.to_string_lossy() }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    cleanup_paths(&[unsupported, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn enqueue_job_endpoint_returns_noop_for_generated_output_paths()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config
            .scanner
            .directories
            .push(std::env::temp_dir().to_string_lossy().to_string());
    })
    .await?;
    let token = create_session(_state.db.as_ref()).await?;

    let generated_dir = temp_path("alchemist_enqueue_generated_dir", "dir");
    std::fs::create_dir_all(&generated_dir)?;
    let generated = generated_dir.join("movie-alchemist.mkv");
    std::fs::write(&generated, b"test")?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/enqueue",
            &token,
            json!({ "path": generated.to_string_lossy() }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    assert_eq!(payload["enqueued"], false);

    cleanup_paths(&[generated_dir, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn delete_job_endpoint_purges_resume_session_temp_dir()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Failed).await?;

    let resume_dir = temp_path("alchemist_resume_delete", "dir");
    std::fs::create_dir_all(&resume_dir)?;
    std::fs::write(resume_dir.join("segment-00000.mkv"), b"segment")?;
    state
        .db
        .upsert_resume_session(&crate::db::UpsertJobResumeSessionInput {
            job_id: job.id,
            strategy: "segment_v1".to_string(),
            plan_hash: "plan".to_string(),
            mtime_hash: "mtime".to_string(),
            temp_dir: resume_dir.to_string_lossy().to_string(),
            concat_manifest_path: resume_dir
                .join("segments.ffconcat")
                .to_string_lossy()
                .to_string(),
            segment_length_secs: 120,
            status: "active".to_string(),
        })
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            &format!("/api/jobs/{}/delete", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.db.get_resume_session(job.id).await?.is_none());
    assert!(!resume_dir.exists());

    cleanup_paths(&[resume_dir, input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn clear_completed_purges_resume_sessions()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Completed).await?;

    let resume_dir = temp_path("alchemist_resume_clear_completed", "dir");
    std::fs::create_dir_all(&resume_dir)?;
    std::fs::write(resume_dir.join("segment-00000.mkv"), b"segment")?;
    state
        .db
        .upsert_resume_session(&crate::db::UpsertJobResumeSessionInput {
            job_id: job.id,
            strategy: "segment_v1".to_string(),
            plan_hash: "plan".to_string(),
            mtime_hash: "mtime".to_string(),
            temp_dir: resume_dir.to_string_lossy().to_string(),
            concat_manifest_path: resume_dir
                .join("segments.ffconcat")
                .to_string_lossy()
                .to_string(),
            segment_length_secs: 120,
            status: "segments_complete".to_string(),
        })
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/jobs/clear-completed",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.db.get_resume_session(job.id).await?.is_none());
    assert!(!resume_dir.exists());

    cleanup_paths(&[resume_dir, input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn delete_active_job_returns_conflict() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Encoding).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            &format!("/api/jobs/{}/delete", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_text(response).await;
    assert!(body.contains("\"blocked\""));
    assert!(body.contains(&format!("\"id\":{}", job.id)));

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn batch_delete_and_restart_block_active_jobs()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (active_job, active_input, active_output) =
        seed_job(state.db.as_ref(), JobState::Encoding).await?;
    let (queued_job, queued_input, queued_output) =
        seed_job(state.db.as_ref(), JobState::Queued).await?;

    for action in ["delete", "restart"] {
        let response = app
            .clone()
            .oneshot(auth_json_request(
                Method::POST,
                "/api/jobs/batch",
                &token,
                json!({
                    "action": action,
                    "ids": [active_job.id, queued_job.id]
                }),
            ))
            .await?;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = body_text(response).await;
        assert!(body.contains("\"blocked\""));
        assert!(body.contains(&format!("\"id\":{}", active_job.id)));
    }

    cleanup_paths(&[
        active_input,
        active_output,
        queued_input,
        queued_output,
        config_path,
        db_path,
    ]);
    Ok(())
}

#[tokio::test]
async fn clear_completed_archives_jobs_and_preserves_stats()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Completed).await?;

    state
        .db
        .save_encode_stats(crate::db::EncodeStatsInput {
            job_id: job.id,
            input_size: 2_000,
            output_size: 1_000,
            compression_ratio: 0.5,
            encode_time: 60.0,
            encode_speed: 1.5,
            avg_bitrate: 900.0,
            vmaf_score: Some(95.0),
            output_codec: Some("av1".to_string()),
            source_chapter_count: None,
            output_chapter_count: None,
        })
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/jobs/clear-completed",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"count\":1"));

    assert!(state.db.get_job_by_id(job.id).await?.is_none());
    let aggregated = state.db.get_aggregated_stats().await?;
    // Archived jobs are excluded from active stats.
    assert_eq!(aggregated.completed_jobs, 0);
    // encode_stats rows are preserved in DB but excluded from visible aggregated stats.
    assert_eq!(aggregated.total_input_size, 0);
    assert_eq!(aggregated.total_output_size, 0);

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn cancel_queued_job_updates_status() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Queued).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            &format!("/api/jobs/{}/cancel", job.id),
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let Some(updated) = state.db.get_job_by_id(job.id).await? else {
        panic!("missing updated job after cancel");
    };
    assert_eq!(updated.status, JobState::Cancelled);

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn priority_endpoint_updates_job_priority()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let (job, input_path, output_path) = seed_job(state.db.as_ref(), JobState::Queued).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            &format!("/api/jobs/{}/priority", job.id),
            &token,
            json!({ "priority": 10 }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    assert!(body.contains("\"priority\":10"));

    let Some(updated) = state.db.get_job_by_id(job.id).await? else {
        panic!("missing updated job after priority update");
    };
    assert_eq!(updated.priority, 10);

    cleanup_paths(&[input_path, output_path, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn watch_dir_paths_are_canonicalized_and_deduplicated()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let watch_root = temp_path("alchemist_watch_root", "dir");
    let watch_dir = watch_root.join("library");
    std::fs::create_dir_all(&watch_dir)?;

    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let first_path = watch_dir.to_string_lossy().to_string();
    let second_path = watch_root
        .join("library/../library")
        .to_string_lossy()
        .to_string();

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/watch-dirs",
            &token,
            json!({ "path": first_path, "is_recursive": true }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/watch-dirs",
            &token,
            json!({ "path": second_path, "is_recursive": true }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let dirs = state.db.get_watch_dirs().await?;
    assert_eq!(dirs.len(), 1);
    assert_eq!(
        dirs[0].path,
        std::fs::canonicalize(&watch_dir)?
            .to_string_lossy()
            .to_string()
    );

    cleanup_paths(&[watch_root, config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn library_health_scan_returns_conflict_when_already_running()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use std::sync::atomic::Ordering;

    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    // Simulate an in-flight scan by flipping the atomic directly. The handler
    // uses compare_exchange, so the second call must observe the latch and
    // return a CONFLICT response with HEALTH_SCAN_IN_PROGRESS.
    state
        .library_health_scan_in_progress
        .store(true, Ordering::SeqCst);

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/library/health/scan",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_text(response).await;
    assert!(
        body.contains("HEALTH_SCAN_IN_PROGRESS"),
        "expected HEALTH_SCAN_IN_PROGRESS code, got body: {body}"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn system_selftest_endpoint_returns_success()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/v1/system/selftest",
            &token,
            Body::empty(),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    let payload: serde_json::Value = serde_json::from_str(&body)?;

    assert_eq!(payload["success"], true);
    let stages = payload["stages"]
        .as_array()
        .ok_or("Expected stages array")?;
    assert_eq!(stages.len(), 5);

    let stage_names = ["Write Temp", "Analyze", "Plan", "Execute", "Verify"];
    for (i, name) in stage_names.iter().enumerate() {
        assert_eq!(stages[i]["name"], *name);
        assert_eq!(stages[i]["success"], true);
    }

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn invalid_job_status_filter_returns_bad_request()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/jobs/table?status=not-a-valid-status",
            &token,
            Body::empty(),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_text(response).await;
    assert!(body.contains("INVALID_JOB_STATUS_FILTER"));
    assert!(body.contains("Unknown job status: not-a-valid-status"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn jobs_table_includes_failure_explanation_for_failed_job()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    state
        .db
        .enqueue_job(
            Path::new("/tmp/table_failure_reason.mkv"),
            Path::new("/tmp/table_failure_reason.out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let job = state
        .db
        .get_job_by_input_path("/tmp/table_failure_reason.mkv")
        .await?
        .ok_or("job not found")?;
    state.db.update_job_status(job.id, JobState::Failed).await?;
    let explanation = crate::explanations::failure_from_summary("Encoder ran out of GPU memory");
    state
        .db
        .upsert_job_failure_explanation(job.id, &explanation)
        .await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/jobs/table?status=failed",
            &token,
            Body::empty(),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    let payload: serde_json::Value = serde_json::from_str(&body)?;
    let rows = payload.as_array().ok_or("Expected jobs array")?;
    let row = rows
        .iter()
        .find(|row| row["id"] == job.id)
        .ok_or("failed job missing from table response")?;
    assert_eq!(
        row["failure_explanation"]["legacy_reason"],
        "Encoder ran out of GPU memory"
    );
    assert!(
        row["failure_explanation"]["summary"]
            .as_str()
            .is_some_and(|summary| !summary.is_empty())
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn batch_mutation_conflict_returns_conflict()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/batch",
            &token,
            json!({
                "action": "restart",
                "ids": [99999]
            }),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_text(response).await;
    assert!(body.contains("BATCH_ACTION_CONFLICT"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn auth_db_lookup_failure_returns_internal_error()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    // Close the database pool to trigger a connection/lookup error in auth middleware
    state.db.pool.close().await;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/jobs/table",
            &token,
            Body::empty(),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = body_text(response).await;
    assert!(body.contains("AUTH_BACKEND_UNAVAILABLE"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn batch_delete_with_stale_id_is_atomic()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    // Job A is eligible (queued); job B is archived (ineligible).
    state
        .db
        .enqueue_job(
            Path::new("/tmp/batch_atomic_a.mkv"),
            Path::new("/tmp/batch_atomic_a.out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let job_a = state
        .db
        .get_job_by_input_path("/tmp/batch_atomic_a.mkv")
        .await?
        .ok_or("job a not found")?;

    state
        .db
        .enqueue_job(
            Path::new("/tmp/batch_atomic_b.mkv"),
            Path::new("/tmp/batch_atomic_b.out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let job_b = state
        .db
        .get_job_by_input_path("/tmp/batch_atomic_b.mkv")
        .await?
        .ok_or("job b not found")?;
    state
        .db
        .update_job_status(job_b.id, JobState::Failed)
        .await?;
    state.db.delete_job(job_b.id).await?; // archive B

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/batch",
            &token,
            json!({ "action": "delete", "ids": [job_a.id, job_b.id] }),
        ))
        .await?;

    // The batch must be rejected atomically: nothing applied.
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = body_text(response).await;
    assert!(body.contains("BATCH_ACTION_CONFLICT"));

    // Job A must NOT have been archived (get_jobs_by_ids excludes archived rows).
    let remaining = state.db.get_jobs_by_ids(&[job_a.id]).await?;
    assert_eq!(
        remaining.len(),
        1,
        "job A must survive an atomic batch conflict"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn batch_delete_dedupes_duplicate_ids() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    state
        .db
        .enqueue_job(
            Path::new("/tmp/batch_dedup_a.mkv"),
            Path::new("/tmp/batch_dedup_a.out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;
    let job_a = state
        .db
        .get_job_by_input_path("/tmp/batch_dedup_a.mkv")
        .await?
        .ok_or("job a not found")?;

    // A repeated id must not manufacture a false conflict.
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/jobs/batch",
            &token,
            json!({ "action": "delete", "ids": [job_a.id, job_a.id] }),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    let payload: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(payload["count"], 1);

    // A is now archived → excluded from get_jobs_by_ids.
    let remaining = state.db.get_jobs_by_ids(&[job_a.id]).await?;
    assert!(
        remaining.is_empty(),
        "job A should be archived after delete"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn system_selftest_returns_429_when_busy()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    // Simulate an in-flight self-test; the single-flight guard must reject.
    state
        .selftest_in_progress
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::POST,
            "/api/v1/system/selftest",
            &token,
            Body::empty(),
        ))
        .await?;

    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = body_text(response).await;
    assert!(body.contains("SELFTEST_BUSY"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notification_target_reads_mask_outbound_secrets()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // SEC-4: outbound secrets are write-only. The add response and every
    // subsequent GET must echo the masked sentinel, never the stored value.
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;

    let add_response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/notifications",
            &token,
            json!({
                "name": "Discord",
                "target_type": "discord_webhook",
                "config_json": { "webhook_url": "https://discord.com/api/webhooks/123/SECRET123" },
                "events": ["encode.completed"],
                "enabled": true
            }),
        ))
        .await?;
    assert_eq!(add_response.status(), StatusCode::OK);
    let add_body = body_text(add_response).await;
    assert!(
        !add_body.contains("SECRET123"),
        "add response must not echo the webhook secret"
    );
    assert!(add_body.contains(crate::settings::MASKED_SECRET));

    let get_response = app
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/notifications",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(get_response.status(), StatusCode::OK);
    let get_body = body_text(get_response).await;
    assert!(
        !get_body.contains("SECRET123"),
        "targets GET must not echo the webhook secret"
    );
    let payload: serde_json::Value = serde_json::from_str(&get_body)?;
    assert_eq!(
        payload["targets"][0]["config_json"]["webhook_url"],
        crate::settings::MASKED_SECRET
    );

    // The stored value itself is untouched — only the read projection masks.
    let stored = state.db.get_notification_targets().await?;
    assert_eq!(stored.len(), 1);
    assert!(stored[0].config_json.contains("SECRET123"));

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn settings_bundle_round_trip_preserves_masked_secrets()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // SEC-4: the bundle GET masks secrets, so a GET → PUT round-trip must
    // restore them from storage instead of persisting the sentinel.
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.notifications.targets =
            vec![crate::config::NotificationTargetConfig {
                name: "Discord".to_string(),
                target_type: "discord_webhook".to_string(),
                config_json: serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/123/SECRET123" }),
                endpoint_url: None,
                auth_token: None,
                events: vec!["encode.completed".to_string()],
                enabled: true,
            }];
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let get_response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/bundle",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(get_response.status(), StatusCode::OK);
    let bundle: serde_json::Value = serde_json::from_str(&body_text(get_response).await)?;
    assert!(!bundle.to_string().contains("SECRET123"));
    assert_eq!(
        bundle["settings"]["notifications"]["targets"][0]["config_json"]["webhook_url"],
        crate::settings::MASKED_SECRET
    );

    let put_response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            bundle["settings"].clone(),
        ))
        .await?;
    assert_eq!(put_response.status(), StatusCode::OK);

    let stored = state.config.read().await;
    let restored = stored.notifications.targets.iter().find_map(|target| {
        (target.name == "Discord").then(|| {
            target
                .config_json
                .get("webhook_url")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
    });
    assert_eq!(
        restored.as_deref(),
        Some("https://discord.com/api/webhooks/123/SECRET123"),
        "bundle PUT must restore the masked secret, not persist the sentinel"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

/// One target of every supported type. URLs use public IP literals so the
/// add endpoint's URL check needs no DNS.
fn every_notification_target_type() -> Vec<crate::config::NotificationTargetConfig> {
    let target = |name: &str, target_type: &str, config_json: serde_json::Value| {
        crate::config::NotificationTargetConfig {
            name: name.to_string(),
            target_type: target_type.to_string(),
            config_json,
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        }
    };
    vec![
        target(
            "Discord webhook",
            "discord_webhook",
            json!({ "webhook_url": "https://203.0.113.10/api/webhooks/1/DISCORD-WEBHOOK-SECRET" }),
        ),
        target(
            "Discord bot",
            "discord_bot",
            json!({ "bot_token": "DISCORD-BOT-SECRET", "channel_id": "123456789" }),
        ),
        target(
            "Gotify",
            "gotify",
            json!({ "server_url": "https://203.0.113.11", "app_token": "GOTIFY-SECRET" }),
        ),
        target(
            "ntfy",
            "ntfy",
            json!({
                "server_url": "https://203.0.113.12",
                "topic": "alchemist",
                "access_token": "NTFY-SECRET"
            }),
        ),
        target(
            "Webhook",
            "webhook",
            json!({ "url": "https://203.0.113.13/hook", "auth_token": "WEBHOOK-SECRET" }),
        ),
        target(
            "Telegram",
            "telegram",
            json!({ "bot_token": "TELEGRAM-SECRET", "chat_id": "42" }),
        ),
        target(
            "Email",
            "email",
            json!({
                "smtp_host": "203.0.113.14",
                "smtp_port": 587,
                "username": "alchemist",
                "password": "SMTP-SECRET",
                "from_address": "alchemist@example.com",
                "to_addresses": ["ops@example.com"],
                "security": "starttls"
            }),
        ),
    ]
}

const EVERY_TARGET_SECRETS: &[&str] = &[
    "DISCORD-WEBHOOK-SECRET",
    "DISCORD-BOT-SECRET",
    "GOTIFY-SECRET",
    "NTFY-SECRET",
    "WEBHOOK-SECRET",
    "TELEGRAM-SECRET",
    "SMTP-SECRET",
];

/// The database projection holds exactly `expected`, in order, with each
/// target's type and config intact.
async fn assert_stored_targets_match(
    db: &crate::db::Db,
    expected: &[crate::config::NotificationTargetConfig],
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let stored = db.get_notification_targets().await?;
    assert_eq!(stored.len(), expected.len(), "stored targets: {stored:?}");
    for (stored, expected) in stored.iter().zip(expected) {
        assert_eq!(stored.name, expected.name);
        assert_eq!(stored.target_type, expected.target_type);
        let config_json: serde_json::Value = serde_json::from_str(&stored.config_json)?;
        assert_eq!(
            config_json, expected.config_json,
            "{} config",
            expected.target_type
        );
    }
    Ok(())
}

#[tokio::test]
async fn settings_bundle_saves_and_round_trips_every_notification_target_type()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // ntfy and email targets failed to save with 500 CONFIG_SAVE_FAILED
    // ("NOT NULL constraint failed: notification_targets.endpoint_url"):
    // the legacy columns gave them no endpoint URL, and `ntfy` is not an
    // allowed legacy `target_type`.
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    let targets = every_notification_target_type();

    let mut payload = state.config.read().await.clone();
    payload.notifications.targets = targets.clone();
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            serde_json::to_value(&payload)?,
        ))
        .await?;
    let status = response.status();
    let body = body_text(response).await;
    assert_eq!(status, StatusCode::OK, "bundle PUT failed: {body}");
    assert_stored_targets_match(state.db.as_ref(), &targets).await?;

    // The masked bundle comes back with every type and no secret, and
    // saving it again keeps every stored secret.
    let get_response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/bundle",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(get_response.status(), StatusCode::OK);
    let bundle: serde_json::Value = serde_json::from_str(&body_text(get_response).await)?;
    for secret in EVERY_TARGET_SECRETS {
        assert!(
            !bundle.to_string().contains(secret),
            "bundle leaked {secret}"
        );
    }
    let Some(masked_targets) = bundle["settings"]["notifications"]["targets"].as_array() else {
        panic!("bundle has no notification targets: {bundle}");
    };
    let masked_types = masked_targets
        .iter()
        .map(|target| target["target_type"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    let expected_types = targets
        .iter()
        .map(|target| target.target_type.as_str())
        .collect::<Vec<_>>();
    assert_eq!(masked_types, expected_types);

    let put_again = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            bundle["settings"].clone(),
        ))
        .await?;
    let status = put_again.status();
    let body = body_text(put_again).await;
    assert_eq!(status, StatusCode::OK, "masked bundle PUT failed: {body}");
    assert_stored_targets_match(state.db.as_ref(), &targets).await?;

    let persisted = crate::config::Config::load(config_path.as_path())?;
    let persisted_configs = persisted
        .notifications
        .targets
        .iter()
        .map(|target| (target.target_type.clone(), target.config_json.clone()))
        .collect::<Vec<_>>();
    let expected_configs = targets
        .iter()
        .map(|target| (target.target_type.clone(), target.config_json.clone()))
        .collect::<Vec<_>>();
    assert_eq!(persisted_configs, expected_configs);

    // Startup projects the saved config into a database the same way; a
    // config with these targets must not stop the server from starting.
    crate::settings::project_config_to_db(state.db.as_ref(), &persisted).await?;
    assert_stored_targets_match(state.db.as_ref(), &targets).await?;

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notification_target_endpoints_add_list_and_delete_every_target_type()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;
    let targets = every_notification_target_type();

    for target in &targets {
        let response = app
            .clone()
            .oneshot(bearer_json_request(
                Method::POST,
                "/api/settings/notifications",
                &token,
                json!({
                    "name": target.name,
                    "target_type": target.target_type,
                    "config_json": target.config_json,
                    "events": target.events,
                    "enabled": target.enabled
                }),
            ))
            .await?;
        let status = response.status();
        let body = body_text(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "adding a {} target failed: {body}",
            target.target_type
        );
        let added: serde_json::Value = serde_json::from_str(&body)?;
        assert_eq!(added["target_type"], target.target_type.as_str());
    }
    assert_stored_targets_match(state.db.as_ref(), &targets).await?;

    let list_response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/settings/notifications",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(list_response.status(), StatusCode::OK);
    let list_body = body_text(list_response).await;
    for secret in EVERY_TARGET_SECRETS {
        assert!(!list_body.contains(secret), "targets GET leaked {secret}");
    }
    let listed: serde_json::Value = serde_json::from_str(&list_body)?;
    let Some(listed_targets) = listed["targets"].as_array() else {
        panic!("targets GET has no targets: {listed}");
    };
    assert_eq!(listed_targets.len(), targets.len());
    for (listed, expected) in listed_targets.iter().zip(&targets) {
        assert_eq!(listed["target_type"], expected.target_type.as_str());
    }

    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert_eq!(persisted.notifications.targets.len(), targets.len());

    // Every save rewrites the projection, so ids change after each delete:
    // take the first target's current id each time.
    for remaining in (0..targets.len()).rev() {
        let stored = state.db.get_notification_targets().await?;
        let Some(id) = stored.first().map(|target| target.id) else {
            panic!("expected {} more stored targets", remaining + 1);
        };
        let response = app
            .clone()
            .oneshot(bearer_request(
                Method::DELETE,
                &format!("/api/settings/notifications/{id}"),
                &token,
                Body::empty(),
            ))
            .await?;
        let status = response.status();
        let body = body_text(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "deleting target {id} failed: {body}"
        );
        assert_eq!(state.db.get_notification_targets().await?.len(), remaining);
    }
    assert!(state.db.get_notification_targets().await?.is_empty());
    let persisted = crate::config::Config::load(config_path.as_path())?;
    assert!(persisted.notifications.targets.is_empty());

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

/// The `Strict-Transport-Security` values of a logged-out page load (the
/// response a new browser first sees), a public API call and a logged-in
/// API call. The page's status depends on whether `web/dist` is built, so
/// only its header is checked.
async fn hsts_headers(
    app: &Router,
    token: &str,
) -> std::result::Result<Vec<Option<String>>, Box<dyn std::error::Error>> {
    let mut values = Vec::new();
    for (request, expect_ok) in [
        (remote_request(Method::GET, "/", Body::empty()), false),
        (
            remote_request(Method::GET, "/api/setup/status", Body::empty()),
            true,
        ),
        (
            auth_request(Method::GET, "/api/settings/bundle", token, Body::empty()),
            true,
        ),
    ] {
        let response = app.clone().oneshot(request).await?;
        assert_ne!(response.status(), StatusCode::UNAUTHORIZED);
        if expect_ok {
            assert_eq!(response.status(), StatusCode::OK);
        }
        values.push(
            response
                .headers()
                .get(header::STRICT_TRANSPORT_SECURITY)
                .map(|value| value.to_str().map(str::to_string))
                .transpose()?,
        );
    }
    Ok(values)
}

#[tokio::test]
async fn hsts_header_is_sent_only_when_https_only_is_enabled()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // P2-70: `system.https_only` is documented to add HSTS, but nothing read
    // it. Off by default: HSTS seen over HTTPS makes browsers refuse plain
    // HTTP to the host for a year.
    let enabled = vec![Some("max-age=31536000".to_string()); 3];
    let disabled: Vec<Option<String>> = vec![None; 3];

    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_session(state.db.as_ref()).await?;
    assert_eq!(hsts_headers(&app, &token).await?, disabled);

    // The setting is read per request, so a saved change applies at once.
    state.config.write().await.system.https_only = true;
    assert_eq!(hsts_headers(&app, &token).await?, enabled);

    state.config.write().await.system.https_only = false;
    assert_eq!(hsts_headers(&app, &token).await?, disabled);
    cleanup_paths(&[config_path, db_path]);

    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.system.https_only = true;
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;
    assert_eq!(hsts_headers(&app, &token).await?, enabled);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

type RecordedRequests = Arc<Mutex<Vec<String>>>;

/// A loopback HTTP server that answers every request with `status_line`
/// and records each request's head (request line and headers). `None` where
/// the sandbox denies loopback sockets (the caller skips its test, as the
/// notification tests do).
async fn spawn_http_recorder(
    status_line: &'static str,
) -> std::result::Result<Option<(SocketAddr, RecordedRequests)>, Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(listener) => listener,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let addr = listener.local_addr()?;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let recorded = recorded.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                recorded
                    .lock()
                    .await
                    .push(String::from_utf8_lossy(&head).into_owned());
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok(Some((addr, requests)))
}

fn telegram_and_arr_config(config: &mut crate::config::Config) {
    config.notifications.targets = vec![
        crate::config::NotificationTargetConfig {
            name: "Telegram".to_string(),
            target_type: "telegram".to_string(),
            config_json: json!({ "bot_token": "123456:TELEGRAMSECRET", "chat_id": "42" }),
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        },
        crate::config::NotificationTargetConfig {
            name: "Gotify".to_string(),
            target_type: "gotify".to_string(),
            config_json: json!({
                "server_url": "https://gotify.example.com",
                "app_token": "GOTIFYSECRET"
            }),
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        },
    ];
    config.integrations.radarr = Some(crate::config::ArrConnection {
        url: "http://radarr:7878".to_string(),
        api_key: "RADARRKEY".to_string(),
        remote_root: None,
        local_root: None,
    });
}

const RAW_CONFIG_SECRETS: [&str; 3] = ["TELEGRAMSECRET", "GOTIFYSECRET", "RADARRKEY"];

#[tokio::test]
async fn raw_config_get_masks_secrets_and_put_round_trip_keeps_them()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // P2-69: the raw config editor GET returned the TOML file verbatim and
    // the unmasked normalized config.
    let (state, app, config_path, db_path) =
        build_test_app(false, 8, telegram_and_arr_config).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/config",
            &token,
            Body::empty(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_text(response).await;
    for secret in RAW_CONFIG_SECRETS {
        assert!(!body.contains(secret), "config GET leaked {secret}: {body}");
    }
    let payload: serde_json::Value = serde_json::from_str(&body)?;
    let raw_toml = payload["raw_toml"].as_str().unwrap_or_default().to_string();
    assert!(raw_toml.contains(crate::settings::MASKED_SECRET));
    assert_eq!(
        payload["normalized"]["integrations"]["radarr"]["api_key"],
        crate::settings::MASKED_SECRET
    );

    // Save the text unchanged, as the editor does.
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/config",
            &token,
            json!({ "raw_toml": raw_toml }),
        ))
        .await?;
    let status = response.status();
    let body = body_text(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for secret in RAW_CONFIG_SECRETS {
        assert!(!body.contains(secret), "config PUT echoed {secret}: {body}");
    }

    // The real secrets survive in memory and on disk.
    let on_disk = std::fs::read_to_string(&config_path)?;
    for secret in RAW_CONFIG_SECRETS {
        assert!(on_disk.contains(secret), "PUT lost {secret}: {on_disk}");
    }
    assert!(!on_disk.contains(crate::settings::MASKED_SECRET));
    let stored = state.config.read().await;
    assert_eq!(
        stored
            .integrations
            .radarr
            .as_ref()
            .map(|radarr| radarr.api_key.as_str()),
        Some("RADARRKEY")
    );
    drop(stored);

    // The validate endpoint accepts the masked text.
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/config/validate",
            &token,
            json!({ "raw_toml": raw_toml }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn raw_config_put_refuses_a_masked_key_for_a_changed_url()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) =
        build_test_app(false, 8, telegram_and_arr_config).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/config",
            &token,
            Body::empty(),
        ))
        .await?;
    let payload: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    let redirected = payload["raw_toml"]
        .as_str()
        .unwrap_or_default()
        .replace("http://radarr:7878", "http://attacker.example");

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/config",
            &token,
            json!({ "raw_toml": redirected }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("INTEGRATION_SECRET_REQUIRED")
    );
    let stored = state.config.read().await;
    assert_eq!(
        stored
            .integrations
            .radarr
            .as_ref()
            .map(|radarr| (radarr.url.as_str(), radarr.api_key.as_str())),
        Some(("http://radarr:7878", "RADARRKEY"))
    );
    drop(stored);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn settings_bundle_masks_arr_keys_and_refuses_renamed_masked_targets()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) =
        build_test_app(false, 8, telegram_and_arr_config).await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_request(
            Method::GET,
            "/api/settings/bundle",
            &token,
            Body::empty(),
        ))
        .await?;
    let body = body_text(response).await;
    for secret in RAW_CONFIG_SECRETS {
        assert!(!body.contains(secret), "bundle GET leaked {secret}");
    }
    let bundle: serde_json::Value = serde_json::from_str(&body)?;

    // Renaming a target while its secret is still masked would save the
    // literal mask as the secret.
    let mut renamed = bundle["settings"].clone();
    renamed["notifications"]["targets"][0]["name"] = json!("Telegram (renamed)");
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            renamed,
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("NOTIFICATION_SECRET_REQUIRED")
    );

    // An unchanged round trip keeps every secret.
    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::PUT,
            "/api/settings/bundle",
            &token,
            bundle["settings"].clone(),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let on_disk = std::fs::read_to_string(&config_path)?;
    for secret in RAW_CONFIG_SECRETS {
        assert!(on_disk.contains(secret), "bundle PUT lost {secret}");
    }

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn setup_complete_restores_secrets_masked_by_the_bundle()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // After `--reset-auth` the wizard starts from the masked bundle and
    // posts it back with setup completion.
    let watch_dir = temp_path("alchemist_setup_secrets_watch", "dir");
    std::fs::create_dir_all(&watch_dir)?;
    let (state, app, config_path, db_path) = build_test_app(true, 8, |config| {
        telegram_and_arr_config(config);
        config.hardware.preferred_vendor = Some("cpu".to_string());
    })
    .await?;

    let response = app
        .clone()
        .oneshot(localhost_request(
            Method::GET,
            "/api/settings/bundle",
            Body::empty(),
        ))
        .await?;
    let bundle: serde_json::Value = serde_json::from_str(&body_text(response).await)?;
    let mut settings = bundle["settings"].clone();
    settings["scanner"]["directories"] = json!([watch_dir.to_string_lossy()]);
    settings["hardware"]["allow_cpu_encoding"] = json!(true);

    let mut request = localhost_request(
        Method::POST,
        "/api/setup/complete",
        Body::from(
            json!({
                "username": "admin",
                "password": "password123",
                "settings": settings
            })
            .to_string(),
        ),
    );
    request.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let body = body_text(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let on_disk = std::fs::read_to_string(&config_path)?;
    for secret in RAW_CONFIG_SECRETS {
        assert!(on_disk.contains(secret), "setup lost {secret}: {on_disk}");
    }
    assert!(!on_disk.contains(crate::settings::MASKED_SECRET));
    drop(state);

    cleanup_paths(&[watch_dir, config_path, db_path]);
    Ok(())
}

fn local_target_config(config: &mut crate::config::Config, targets: Vec<serde_json::Value>) {
    config.notifications.allow_local_notifications = true;
    config.notifications.targets = targets
        .into_iter()
        .filter_map(|target| serde_json::from_value(target).ok())
        .collect();
}

#[tokio::test]
async fn notification_test_refuses_a_masked_secret_for_a_changed_endpoint()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // P2-68: the test endpoint restored a stored secret by name and type
    // and sent it to whatever endpoint the request named.
    let Some((attacker_addr, attacker_requests)) = spawn_http_recorder("200 OK").await? else {
        return Ok(());
    };
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        local_target_config(
            config,
            vec![json!({
                "name": "Gotify",
                "target_type": "gotify",
                "config_json": {
                    "server_url": "https://gotify.example.com",
                    "app_token": "GOTIFYSECRET"
                },
                "events": ["encode.completed"],
                "enabled": true
            })],
        );
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/notifications/test",
            &token,
            json!({
                "name": "Gotify",
                "target_type": "gotify",
                "config_json": {
                    "server_url": format!("http://{attacker_addr}"),
                    "app_token": crate::settings::MASKED_SECRET
                },
                "events": ["encode.completed"],
                "enabled": true
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_text(response)
            .await
            .contains("NOTIFICATION_SECRET_REQUIRED")
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        attacker_requests.lock().await.is_empty(),
        "nothing may be sent to the new endpoint"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notification_test_with_an_unchanged_masked_target_uses_the_stored_secret()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // Control for the rule above: testing a saved target as the UI does
    // (echoing the masked GET) still works.
    let Some((addr, requests)) = spawn_http_recorder("200 OK").await? else {
        return Ok(());
    };
    let url = format!("http://{addr}/hook");
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        local_target_config(
            config,
            vec![json!({
                "name": "Hook",
                "target_type": "webhook",
                "config_json": { "url": url, "auth_token": "HOOKSECRET" },
                "events": ["encode.completed"],
                "enabled": true
            })],
        );
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/notifications/test",
            &token,
            json!({
                "name": "Hook",
                "target_type": "webhook",
                "config_json": { "url": url, "auth_token": crate::settings::MASKED_SECRET },
                "events": ["encode.completed"],
                "enabled": true
            }),
        ))
        .await?;
    let status = response.status();
    let body = body_text(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recorded = requests.lock().await;
    assert_eq!(recorded.len(), 1);
    assert!(
        recorded[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer hooksecret"),
        "{}",
        recorded[0]
    );
    drop(recorded);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn notification_test_failure_does_not_echo_a_secret_url()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // reqwest's error text ends in `for url (...)`. A Discord webhook URL is
    // the secret itself, so a failed test echoed it back.
    let Some((addr, _requests)) = spawn_http_recorder("400 Bad Request").await? else {
        return Ok(());
    };
    let webhook_url = format!("http://{addr}/api/webhooks/1/DISCORDSECRET");
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        local_target_config(
            config,
            vec![json!({
                "name": "Discord",
                "target_type": "discord_webhook",
                "config_json": { "webhook_url": webhook_url },
                "events": ["encode.completed"],
                "enabled": true
            })],
        );
    })
    .await?;
    let token = create_session(state.db.as_ref()).await?;

    let response = app
        .clone()
        .oneshot(auth_json_request(
            Method::POST,
            "/api/settings/notifications/test",
            &token,
            json!({
                "name": "Discord",
                "target_type": "discord_webhook",
                "config_json": { "webhook_url": crate::settings::MASKED_SECRET },
                "events": ["encode.completed"],
                "enabled": true
            }),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = body_text(response).await;
    assert!(body.contains("NOTIFICATION_TEST_FAILED"), "{body}");
    assert!(!body.contains("DISCORDSECRET"), "{body}");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[test]
fn notification_test_failure_message_redacts_a_telegram_token() {
    let message = super::settings::notification_test_failure_message(
        "HTTP status client error (400 Bad Request) for url \
         (https://api.telegram.org/bot123456:AA-TELEGRAMSECRET/sendMessage)",
    );
    assert!(!message.contains("TELEGRAMSECRET"), "{message}");
    assert!(message.starts_with("Test notification failed: "));
}

#[tokio::test]
async fn sse_config_updated_event_redacts_secrets()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // SEC-4: /api/events is subscribable with read-only tokens, so the
    // config_updated payload must never carry outbound secrets.
    let mut config = crate::config::Config::default();
    config.notifications.targets = vec![crate::config::NotificationTargetConfig {
        name: "Gotify".to_string(),
        target_type: "gotify".to_string(),
        config_json: serde_json::json!({
            "server_url": "https://gotify.example.com",
            "app_token": "GOTIFYSECRET"
        }),
        endpoint_url: None,
        auth_token: None,
        events: vec![],
        enabled: true,
    }];

    let message = super::sse::sse_message_for_config_event(&crate::db::ConfigEvent::Updated(
        Box::new(config),
    ));
    assert_eq!(message.event_name, "config_updated");
    assert!(
        !message.data.contains("GOTIFYSECRET"),
        "SSE config payload must not contain the app token"
    );
    assert!(message.data.contains(crate::settings::MASKED_SECRET));
    // Non-secret fields keep their shape so consumers are unaffected.
    assert!(message.data.contains("https://gotify.example.com"));

    Ok(())
}

#[tokio::test]
async fn csp_nonce_injection_tags_only_inline_scripts()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // SEC-3: Astro's build-injected inline scripts need a nonce; external
    // files must be left untouched so `script-src 'self'` keeps covering
    // them without any per-file registry.
    let html = r#"<html><head><script src="/theme-init.js"></script><script>astro:load()</script><SCRIPT type="module">import {x} from "/_astro/y.js"</SCRIPT></head></html>"#;
    let (first, script_src) = super::inject_csp_nonce(html.as_bytes())
        .ok_or_else(|| std::io::Error::other("valid HTML must rewrite"))?;
    let first = String::from_utf8(first)?;

    assert!(
        first.contains(r#"<script src="/theme-init.js"></script>"#),
        "external scripts must not gain a nonce: {first}"
    );
    assert!(
        !first.contains("<script>astro"),
        "bare inline scripts must gain a nonce: {first}"
    );
    assert!(
        !first.contains(r#"<SCRIPT type="module">"#),
        "inline modules must gain a nonce: {first}"
    );

    let nonce = script_src
        .strip_prefix("'self' 'nonce-")
        .and_then(|rest| rest.strip_suffix('\''))
        .ok_or_else(|| std::io::Error::other("unexpected script-src shape"))?;
    assert!(
        first.contains(&format!(r#"nonce="{nonce}""#)),
        "body nonces must match the header value"
    );

    // Fresh nonce per response: the same page served twice must differ.
    let (_, second_src) = super::inject_csp_nonce(html.as_bytes())
        .ok_or_else(|| std::io::Error::other("valid HTML must rewrite"))?;
    assert_ne!(script_src, second_src, "nonces must not repeat");

    // Non-UTF-8 bytes are served unmodified rather than erroring.
    assert!(super::inject_csp_nonce(&[0xff, 0xfe]).is_none());

    Ok(())
}

#[tokio::test]
async fn served_html_carries_matching_csp_nonce()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    // End-to-end through static_handler: every src-less script in the
    // served page carries the nonce named by the response CSP header.
    if !std::path::Path::new("web/dist/index.html").exists() {
        return Ok(());
    }
    let (_state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;

    let response = app
        .oneshot(
            Request::builder()
                .uri("/")
                .body(Body::empty())
                .map_err(|err| std::io::Error::other(err.to_string()))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let csp = response
        .headers()
        .get("content-security-policy")
        .ok_or_else(|| std::io::Error::other("missing CSP header"))?
        .to_str()
        .map_err(|err| std::io::Error::other(err.to_string()))?
        .to_string();
    assert!(
        !csp.contains("unsafe-inline") || csp.contains("style-src"),
        "script-src must stay strict: {csp}"
    );
    let nonce = csp
        .split('\'')
        .find_map(|part| part.strip_prefix("nonce-"))
        .ok_or_else(|| std::io::Error::other(format!("no nonce in CSP: {csp}")))?
        .to_string();

    let body = body_text(response).await;
    assert!(
        body.contains(&format!(r#"nonce="{nonce}""#)),
        "served HTML must carry the header nonce"
    );
    assert!(
        body.contains(r#"<script src="/theme-init.js"></script>"#),
        "external theme script must stay nonce-free"
    );

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

fn mcp_call(id: i64, method: &str, params: serde_json::Value) -> serde_json::Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

async fn mcp_post(
    app: &Router,
    token: &str,
    message: serde_json::Value,
) -> std::result::Result<(StatusCode, serde_json::Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/mcp",
            token,
            message,
        ))
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await?;
    let body = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

async fn mcp_tool_names(
    app: &Router,
    token: &str,
) -> std::result::Result<Vec<String>, Box<dyn std::error::Error>> {
    let (status, body) = mcp_post(app, token, mcp_call(1, "tools/list", json!({}))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body["result"]["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

async fn mcp_tool(
    app: &Router,
    token: &str,
    name: &str,
    arguments: serde_json::Value,
) -> std::result::Result<serde_json::Value, Box<dyn std::error::Error>> {
    let (status, body) = mcp_post(
        app,
        token,
        mcp_call(
            2,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body["result"].clone())
}

#[tokio::test]
async fn mcp_write_tools_are_off_by_default() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;

    let (status, init) = mcp_post(
        &app,
        &token,
        mcp_call(1, "initialize", json!({ "protocolVersion": "2025-06-18" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "alchemist");

    let names = mcp_tool_names(&app, &token).await?;
    assert!(names.contains(&"alchemist_engine_status".to_string()));
    assert!(names.contains(&"alchemist_plan_file".to_string()));
    assert!(!names.contains(&"alchemist_engine_control".to_string()));
    assert!(!names.contains(&"alchemist_cancel_job".to_string()));

    let result = mcp_tool(
        &app,
        &token,
        "alchemist_engine_control",
        json!({ "action": "drain" }),
    )
    .await?;
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("allow_writes")),
        "{result}"
    );
    assert!(!state.agent.is_draining());

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn mcp_write_tools_act_on_the_running_engine_for_full_access_tokens()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) =
        build_test_app(false, 8, |config| config.mcp.allow_writes = true).await?;
    let full = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;
    let read_only =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::ReadOnly).await?;

    // A read-only token sees only the tools its REST rules allow.
    let read_only_names = mcp_tool_names(&app, &read_only).await?;
    assert!(read_only_names.contains(&"alchemist_engine_status".to_string()));
    assert!(read_only_names.contains(&"alchemist_job_detail".to_string()));
    assert!(!read_only_names.contains(&"alchemist_engine_control".to_string()));
    assert!(!read_only_names.contains(&"alchemist_plan_file".to_string()));
    assert!(!read_only_names.contains(&"alchemist_transcode_settings".to_string()));
    let refused = mcp_tool(
        &app,
        &read_only,
        "alchemist_engine_control",
        json!({ "action": "drain" }),
    )
    .await?;
    assert_eq!(refused["isError"], true);
    assert!(!state.agent.is_draining());

    // A full-access token drains the server's own engine, and gets the
    // engine status read back after the action.
    let full_names = mcp_tool_names(&app, &full).await?;
    assert!(full_names.contains(&"alchemist_engine_control".to_string()));
    assert!(!full_names.iter().any(|name| name.contains("delete")));
    let drained = mcp_tool(
        &app,
        &full,
        "alchemist_engine_control",
        json!({ "action": "drain" }),
    )
    .await?;
    assert_eq!(drained["isError"], false, "{drained}");
    assert!(state.agent.is_draining());
    assert_eq!(drained["structuredContent"]["status"], "draining");

    let response = app
        .clone()
        .oneshot(bearer_request(
            Method::GET,
            "/api/engine/status",
            &full,
            Body::empty(),
        ))
        .await?;
    let status: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
    assert_eq!(status["status"], "draining");

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn mcp_settings_update_merges_into_the_saved_settings()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |config| {
        config.mcp.allow_writes = true;
        config.transcode.subtitle_mode = crate::config::SubtitleMode::Extract;
        config.transcode.stream_rules.keep_original_language = true;
    })
    .await?;
    let token = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;

    let result = mcp_tool(
        &app,
        &token,
        "alchemist_update_transcode_settings",
        json!({ "changes": { "stream_rules": { "keep_subtitle_languages": ["eng"] } } }),
    )
    .await?;
    assert_eq!(result["isError"], false, "{result}");
    {
        let config = state.config.read().await;
        assert_eq!(
            config.transcode.stream_rules.keep_subtitle_languages,
            vec!["eng".to_string()]
        );
        // Fields not in `changes` keep their values.
        assert_eq!(
            config.transcode.subtitle_mode,
            crate::config::SubtitleMode::Extract
        );
        assert!(config.transcode.stream_rules.keep_original_language);
    }
    let saved = crate::config::Config::load(&config_path)?;
    assert_eq!(
        saved.transcode.stream_rules.keep_subtitle_languages,
        vec!["eng".to_string()]
    );

    let typo = mcp_tool(
        &app,
        &token,
        "alchemist_update_transcode_settings",
        json!({ "changes": { "subtitle_mod": "copy" } }),
    )
    .await?;
    assert_eq!(typo["isError"], true);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn mcp_endpoint_requires_a_bearer_token_json_and_same_origin()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let (state, app, config_path, db_path) = build_test_app(false, 8, |_| {}).await?;
    let session = create_session(state.db.as_ref()).await?;
    let token =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::ReadOnly).await?;
    let list = serde_json::to_vec(&mcp_call(1, "tools/list", json!({})))?;

    let send = |request: Request<Body>| {
        let app = app.clone();
        async move { app.oneshot(request).await.map(|response| response.status()) }
    };

    // The browser session cookie is not accepted.
    let cookie_request = Request::builder()
        .method(Method::POST)
        .uri("/api/mcp")
        .header(header::COOKIE, format!("alchemist_session={session}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(list.clone()))?;
    assert_eq!(send(cookie_request).await?, StatusCode::UNAUTHORIZED);

    // A page on another site cannot drive it.
    let foreign_origin = Request::builder()
        .method(Method::POST)
        .uri("/api/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::HOST, "nas:3000")
        .header(header::ORIGIN, "http://evil.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(list.clone()))?;
    assert_eq!(send(foreign_origin).await?, StatusCode::FORBIDDEN);

    let not_json = Request::builder()
        .method(Method::POST)
        .uri("/api/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(list.clone()))?;
    assert_eq!(send(not_json).await?, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let get = bearer_request(Method::GET, "/api/mcp", &token, Body::empty());
    assert_eq!(send(get).await?, StatusCode::METHOD_NOT_ALLOWED);

    // Notifications get 202 with no body; the versioned path works too.
    let (status, _) = mcp_post(
        &app,
        &token,
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    let v1 = app
        .clone()
        .oneshot(bearer_json_request(
            Method::POST,
            "/api/v1/mcp",
            &token,
            mcp_call(3, "ping", json!({})),
        ))
        .await?;
    assert_eq!(v1.status(), StatusCode::OK);

    cleanup_paths(&[config_path, db_path]);
    Ok(())
}

#[tokio::test]
async fn mcp_job_tools_run_against_the_queue() -> std::result::Result<(), Box<dyn std::error::Error>>
{
    let library = temp_path("alchemist_mcp_library", "dir");
    std::fs::create_dir_all(&library)?;
    let movie = library.join("movie.mkv");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test_h264_with_subtitles.mkv"),
        &movie,
    )?;
    let library_root = library.display().to_string();
    let (state, app, config_path, db_path) = build_test_app(false, 8, move |config| {
        config.mcp.allow_writes = true;
        config.scanner.directories = vec![library_root];
    })
    .await?;
    let full = create_api_token(
        state.db.as_ref(),
        crate::db::ApiTokenAccessLevel::FullAccess,
    )
    .await?;
    let read_only =
        create_api_token(state.db.as_ref(), crate::db::ApiTokenAccessLevel::ReadOnly).await?;
    let ok = |result: &serde_json::Value| {
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    };

    let enqueued = ok(&mcp_tool(
        &app,
        &full,
        "alchemist_enqueue_file",
        json!({ "path": movie.display().to_string() }),
    )
    .await?);
    assert_eq!(enqueued["enqueued"], true, "{enqueued}");

    // Both token kinds can list jobs and read a job's detail.
    let mut job_id = None;
    for token in [&full, &read_only] {
        let listed = ok(&mcp_tool(
            &app,
            token,
            "alchemist_list_jobs",
            json!({ "status": "queued" }),
        )
        .await?);
        let jobs = listed
            .get("result")
            .or_else(|| listed.get("jobs"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(jobs.len(), 1, "{listed}");
        job_id = jobs[0]["id"].as_i64();
    }
    let Some(id) = job_id else {
        panic!("queued job has no id");
    };
    let detail = ok(&mcp_tool(
        &app,
        &read_only,
        "alchemist_job_detail",
        json!({ "id": id }),
    )
    .await?);
    assert_eq!(detail["job"]["id"], id, "{detail}");

    let priority = ok(&mcp_tool(
        &app,
        &full,
        "alchemist_set_job_priority",
        json!({ "id": id, "priority": 5 }),
    )
    .await?);
    assert_eq!(priority["priority"], 5, "{priority}");

    let cancelled = ok(&mcp_tool(&app, &full, "alchemist_cancel_job", json!({ "id": id })).await?);
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    let restarted = ok(&mcp_tool(&app, &full, "alchemist_restart_job", json!({ "id": id })).await?);
    assert_eq!(restarted["status"], "queued", "{restarted}");

    ok(&mcp_tool(&app, &full, "alchemist_cancel_job", json!({ "id": id })).await?);
    ok(&mcp_tool(&app, &full, "alchemist_retry_failed_jobs", json!({})).await?);
    let job = state.db.get_job_by_id(id).await?;
    assert_eq!(job.map(|job| job.status), Some(JobState::Queued));

    let scan = ok(&mcp_tool(&app, &full, "alchemist_start_scan", json!({})).await?);
    assert!(scan.get("is_running").is_some(), "{scan}");

    cleanup_paths(&[config_path, db_path, library]);
    Ok(())
}

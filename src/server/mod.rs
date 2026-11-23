//! HTTP server module: routes, state, middleware, and API handlers.

pub mod auth;
pub mod conversion;
pub mod jobs;
pub mod metrics;
pub mod middleware;
pub mod scan;
pub mod settings;
pub mod sse;
pub mod stats;
pub mod system;
pub mod webhooks;
pub mod wizard;

#[cfg(test)]
mod tests;

use crate::Agent;
use crate::Transcoder;
use crate::config::Config;
use crate::db::{Db, EventChannels, SystemEvent};
use crate::error::{AlchemistError, Result};
use crate::system::hardware::{HardwareInfo, HardwareProbeLog, HardwareState};
use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderValue, StatusCode, Uri, header},
    middleware as axum_middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
#[cfg(feature = "embed-web")]
use rust_embed::RustEmbed;
use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::net::lookup_host;
use tokio::sync::{Mutex, RwLock};
use tokio::time::Duration;
#[cfg(not(feature = "embed-web"))]
use tracing::warn;
use tracing::{error, info};
use uuid::Uuid;

use middleware::RateLimitEntry;

#[derive(Clone)]
pub(crate) struct ApiRequestContext {
    pub(crate) request_id: String,
    pub(crate) path: String,
}

tokio::task_local! {
    pub(crate) static API_REQUEST_CONTEXT: ApiRequestContext;
}

#[cfg(feature = "embed-web")]
#[derive(RustEmbed)]
#[folder = "web/dist/"]
struct Assets;

#[cfg(feature = "embed-web")]
#[derive(RustEmbed)]
#[folder = "docs/build/"]
struct DocsAssets;

/// Load a file of the built documentation site (`docs/build`). The embedded
/// copy wins; the on-disk directory is the fallback for `--no-default-features`
/// builds and local docs rebuilds.
fn load_docs_asset(path: &str) -> Option<Vec<u8>> {
    sanitize_asset_path(path)?;

    #[cfg(feature = "embed-web")]
    if let Some(content) = DocsAssets::get(path) {
        return Some(content.data.into_owned());
    }

    fs::read(PathBuf::from("docs/build").join(path)).ok()
}

fn load_static_asset(path: &str) -> Option<Vec<u8>> {
    sanitize_asset_path(path)?;

    #[cfg(feature = "embed-web")]
    if let Some(content) = Assets::get(path) {
        return Some(content.data.into_owned());
    }

    let full_path = PathBuf::from("web/dist").join(path);
    fs::read(full_path).ok()
}

pub(crate) fn api_error_response(
    status: StatusCode,
    code: impl Into<String>,
    message: impl Into<String>,
) -> Response {
    let code = code.into();
    let message = message.into();
    let context = API_REQUEST_CONTEXT.try_with(Clone::clone).ok();
    let request_id = context
        .as_ref()
        .map(|context| context.request_id.clone())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let instance = context.map(|context| context.path);
    let problem_type = format!("urn:alchemist:problem:{}", problem_slug(&code));
    let title = status.canonical_reason().unwrap_or("API Error").to_string();
    let docs_url = crate::explanations::docs_url_for_code(&code);

    let mut response = (
        status,
        axum::Json(serde_json::json!({
            "type": problem_type,
            "title": title,
            "status": status.as_u16(),
            "detail": message.clone(),
            "instance": instance,
            "code": code.clone(),
            "docs_url": docs_url.clone(),
            "request_id": request_id.clone(),
            "error": {
                "code": code,
                "message": message,
                "docs_url": docs_url,
            }
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

pub(crate) fn api_ok_response() -> Response {
    axum::Json(serde_json::json!({ "ok": true })).into_response()
}

pub(crate) fn api_accepted_response() -> Response {
    (
        StatusCode::ACCEPTED,
        axum::Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

fn problem_slug(code: &str) -> String {
    let mut slug = String::with_capacity(code.len());
    let mut previous_dash = false;
    for ch in code.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            previous_dash = false;
        } else if !previous_dash {
            slug.push('-');
            previous_dash = true;
        }
    }
    slug.trim_matches('-').to_string()
}

pub struct AppState {
    pub db: Arc<Db>,
    pub config: Arc<RwLock<Config>>,
    /// Serializes config read-modify-persist-write sequences in settings
    /// handlers. Without it, concurrent requests each clone the config, mutate
    /// their copy, persist, then overwrite the shared config — silently losing
    /// the other request's update. Held for the whole read→mutate→save→write.
    pub config_update_lock: Arc<tokio::sync::Mutex<()>>,
    pub agent: Arc<Agent>,
    pub transcoder: Arc<Transcoder>,
    pub scheduler: crate::scheduler::SchedulerHandle,
    pub event_channels: Arc<EventChannels>,
    pub setup_required: Arc<AtomicBool>,
    pub start_time: Instant,
    pub telemetry_runtime_id: String,
    pub notification_manager: Arc<crate::notifications::NotificationManager>,
    pub sys: Mutex<sysinfo::System>,
    pub file_watcher: Arc<crate::system::watcher::FileWatcher>,
    pub library_scanner: Arc<crate::system::scanner::LibraryScanner>,
    pub config_path: PathBuf,
    pub config_mutable: bool,
    pub hardware_state: HardwareState,
    pub hardware_probe_log: Arc<tokio::sync::RwLock<HardwareProbeLog>>,
    pub resources_cache: Arc<tokio::sync::Mutex<Option<(serde_json::Value, std::time::Instant)>>>,
    pub library_intelligence_cache:
        Arc<tokio::sync::Mutex<Option<(serde_json::Value, std::time::Instant)>>>,
    pub update_status_cache:
        Arc<tokio::sync::Mutex<Option<(crate::update::UpdateStatus, std::time::Instant)>>>,
    pub library_health_scan_in_progress: Arc<AtomicBool>,
    /// Single-flight guard for `preview_library_path_handler`. A preview can
    /// ffprobe many files; without this, concurrent previews would multiply
    /// subprocess load and pool contention. Cleared via RAII guard.
    pub library_preview_in_progress: Arc<AtomicBool>,
    /// Single-flight guard for `system_selftest_handler`. Each self-test spawns
    /// a real ffmpeg encode; without this, concurrent requests would multiply
    /// subprocess load against the live transcode pipeline. Cleared via RAII guard.
    pub selftest_in_progress: Arc<AtomicBool>,
    /// Set while `install_system_update_handler` is staging and spawning the
    /// helper. Prevents two concurrent installers from racing the running
    /// binary. Cleared via RAII guard on every early return; deliberately
    /// leaked on the success path because the process is about to exit.
    pub update_install_in_progress: Arc<AtomicBool>,
    pub(crate) login_rate_limiter: Mutex<HashMap<IpAddr, RateLimitEntry>>,
    pub(crate) global_rate_limiter: Mutex<HashMap<IpAddr, RateLimitEntry>>,
    pub(crate) sse_connections: Arc<std::sync::atomic::AtomicUsize>,
    /// IPs whose proxy headers are trusted. Empty = trust all private ranges.
    pub(crate) trusted_proxies: Vec<IpAddr>,
    /// If set, setup endpoints require `?token=<value>` query parameter.
    pub(crate) setup_token: Option<String>,
    /// Persistent Prometheus counters and histograms. Updated by a
    /// `JobEvent` subscriber spawned at startup; read by `metrics_handler`.
    pub metrics: Arc<metrics::AlchemistMetrics>,
}

pub struct RunServerArgs {
    pub db: Arc<Db>,
    pub config: Arc<RwLock<Config>>,
    pub agent: Arc<Agent>,
    pub transcoder: Arc<Transcoder>,
    pub scheduler: crate::scheduler::SchedulerHandle,
    pub event_channels: Arc<EventChannels>,
    pub setup_required: bool,
    pub config_path: PathBuf,
    pub config_mutable: bool,
    pub hardware_state: HardwareState,
    pub hardware_probe_log: Arc<tokio::sync::RwLock<HardwareProbeLog>>,
    pub notification_manager: Arc<crate::notifications::NotificationManager>,
    pub file_watcher: Arc<crate::system::watcher::FileWatcher>,
    pub library_scanner: Arc<crate::system::scanner::LibraryScanner>,
    pub library_intelligence_cache:
        Arc<tokio::sync::Mutex<Option<(serde_json::Value, std::time::Instant)>>>,
    pub library_health_scan_in_progress: Arc<AtomicBool>,
    pub update_install_in_progress: Arc<AtomicBool>,
}

const DEFAULT_SERVER_PORT: u16 = 3000;
const DEFAULT_SERVER_PORT_FALLBACK_ATTEMPTS: u16 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ServerPortSelection {
    requested_port: u16,
    user_specified: bool,
    max_attempts: u16,
}

fn parse_server_port_env(raw_value: Option<&str>) -> Result<ServerPortSelection> {
    let Some(value) = raw_value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(ServerPortSelection {
            requested_port: DEFAULT_SERVER_PORT,
            user_specified: false,
            max_attempts: DEFAULT_SERVER_PORT_FALLBACK_ATTEMPTS,
        });
    };

    let requested_port = value.parse::<u16>().map_err(|_| {
        AlchemistError::Config("ALCHEMIST_SERVER_PORT must be a valid u16".to_string())
    })?;

    Ok(ServerPortSelection {
        requested_port,
        user_specified: true,
        max_attempts: 1,
    })
}

fn server_port_selection_from_env() -> Result<ServerPortSelection> {
    parse_server_port_env(std::env::var("ALCHEMIST_SERVER_PORT").ok().as_deref())
}

fn port_range_end(start: u16, attempts: u16) -> u16 {
    start.saturating_add(attempts.saturating_sub(1))
}

fn browser_url_for_port(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

async fn bind_server_listener(
    selection: ServerPortSelection,
) -> Result<(tokio::net::TcpListener, SocketAddr)> {
    for attempt in 0..selection.max_attempts {
        let Some(try_port) = selection.requested_port.checked_add(attempt) else {
            break;
        };
        let addr = SocketAddr::from(([0, 0, 0, 0], try_port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                let bound_addr = listener.local_addr()?;
                return Ok((listener, bound_addr));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                if selection.user_specified {
                    return Err(AlchemistError::Config(format!(
                        "Port {try_port} is already in use. Set ALCHEMIST_SERVER_PORT to a different port."
                    )));
                }
            }
            Err(err) => return Err(AlchemistError::Io(err)),
        }
    }

    Err(AlchemistError::Config(format!(
        "Could not bind to any port in range {}-{}. Set ALCHEMIST_SERVER_PORT to use a specific port.",
        selection.requested_port,
        port_range_end(selection.requested_port, selection.max_attempts)
    )))
}

pub async fn run_server(args: RunServerArgs) -> Result<()> {
    let RunServerArgs {
        db,
        config,
        agent,
        transcoder,
        scheduler,
        event_channels,
        setup_required,
        config_path,
        config_mutable,
        hardware_state,
        hardware_probe_log,
        notification_manager,
        file_watcher,
        library_scanner,
        library_intelligence_cache,
        library_health_scan_in_progress,
        update_install_in_progress,
    } = args;
    #[cfg(not(feature = "embed-web"))]
    {
        let web_dist = PathBuf::from("web/dist");
        if !web_dist.exists() {
            let cwd = std::env::current_dir()
                .map(|p| format!("{}/", p.display()))
                .unwrap_or_default();
            warn!(
                "web/dist not found at {}web/dist — frontend will not be served. \
                 Build it first with `just web-build` or run from the repo root.",
                cwd
            );
        }
    }

    // Initialize sysinfo
    let mut sys = sysinfo::System::new();
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    // Read setup token from environment (opt-in security layer).
    let setup_token = std::env::var("ALCHEMIST_SETUP_TOKEN").ok();
    if setup_token.is_some() {
        info!("ALCHEMIST_SETUP_TOKEN is set — setup endpoints require token query param");
    }

    // Parse trusted proxy IPs from config. Unparseable entries are logged and skipped.
    let trusted_proxies: Vec<IpAddr> = {
        let cfg = config.read().await;
        cfg.system
            .trusted_proxies
            .iter()
            .filter_map(|s| {
                s.parse::<IpAddr>()
                    .map_err(|_| {
                        error!("Invalid trusted_proxy entry (not a valid IP address): {s}");
                    })
                    .ok()
            })
            .collect()
    };
    if !trusted_proxies.is_empty() {
        info!(
            "Trusted proxies configured ({}): only these IPs will be trusted for X-Forwarded-For headers",
            trusted_proxies.len()
        );
    }

    let app_metrics = Arc::new(metrics::AlchemistMetrics::new().map_err(|err| {
        AlchemistError::Unknown(format!("Failed to register Prometheus metrics: {err}"))
    })?);
    metrics::spawn_metrics_subscriber(
        db.clone(),
        app_metrics.clone(),
        event_channels.jobs.subscribe(),
    );

    let state = Arc::new(AppState {
        db,
        config,
        config_update_lock: Arc::new(tokio::sync::Mutex::new(())),
        agent,
        transcoder,
        scheduler,
        event_channels,
        setup_required: Arc::new(AtomicBool::new(setup_required)),
        start_time: std::time::Instant::now(),
        telemetry_runtime_id: Uuid::new_v4().to_string(),
        notification_manager,
        sys: Mutex::new(sys),
        file_watcher,
        library_scanner,
        config_path,
        config_mutable,
        hardware_state,
        hardware_probe_log,
        resources_cache: Arc::new(tokio::sync::Mutex::new(None)),
        library_intelligence_cache,
        update_status_cache: Arc::new(tokio::sync::Mutex::new(None)),
        library_health_scan_in_progress,
        library_preview_in_progress: Arc::new(AtomicBool::new(false)),
        selftest_in_progress: Arc::new(AtomicBool::new(false)),
        update_install_in_progress,
        login_rate_limiter: Mutex::new(HashMap::new()),
        global_rate_limiter: Mutex::new(HashMap::new()),
        sse_connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        trusted_proxies,
        setup_token,
        metrics: app_metrics,
    });
    spawn_update_auto_check(state.clone());

    // Clone agent for shutdown handler before moving state into router
    let shutdown_agent = state.agent.clone();

    let app = app_router(state.clone());

    let port_selection = server_port_selection_from_env()?;
    let requested_port = port_selection.requested_port;
    let user_specified_port = port_selection.user_specified;
    let (listener, bound_addr) = bind_server_listener(port_selection).await?;
    let bound_port = bound_addr.port();

    if !user_specified_port && requested_port != 0 && bound_port != requested_port {
        tracing::warn!("Port {requested_port} is in use; using {bound_port} instead.");
    }
    info!(
        "Alchemist UI available at {} (listening on {bound_addr})",
        browser_url_for_port(bound_port)
    );

    // Run server with graceful shutdown on Ctrl+C
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        // Wait for shutdown signal
        let ctrl_c = async {
            if let Err(err) = tokio::signal::ctrl_c().await {
                error!("Failed to install Ctrl+C handler: {}", err);
                std::future::pending::<()>().await;
            }
        };

        #[cfg(unix)]
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(err) => {
                    error!("Failed to install signal handler: {}", err);
                    std::future::pending::<()>().await;
                }
            }
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {
                info!("Received Ctrl+C, initiating graceful shutdown...");
            }
            _ = terminate => {
                info!("Received SIGTERM, initiating graceful shutdown...");
            }
        }

        // Forceful immediate shutdown of active jobs
        shutdown_agent.graceful_shutdown().await;
        info!("Shutdown complete. Forcing process exit.");
        std::process::exit(0);
    })
    .await
    .map_err(|e| AlchemistError::Unknown(format!("Server error: {}", e)))?;

    Ok(())
}

fn spawn_update_auto_check(state: Arc<AppState>) {
    tokio::spawn(async move {
        loop {
            let updates = {
                let config = state.config.read().await;
                config.updates.clone()
            };
            if updates.auto_check {
                match crate::update::check_for_updates(&updates).await {
                    Ok(status) => {
                        let mut cache = state.update_status_cache.lock().await;
                        *cache = Some((status, std::time::Instant::now()));
                    }
                    Err(err) => {
                        tracing::warn!("Background update check failed: {err}");
                    }
                }
            }
            let interval_hours = updates.check_interval_hours.clamp(1, 168);
            tokio::time::sleep(Duration::from_secs(u64::from(interval_hours) * 60 * 60)).await;
        }
    });
}

fn app_router(state: Arc<AppState>) -> Router {
    use auth::*;
    use conversion::*;
    use jobs::*;
    use scan::*;
    use settings::*;
    use sse::*;
    use stats::*;
    use system::*;
    use webhooks::*;
    use wizard::*;

    Router::new()
        .nest("/api/v1", v1_api_router())
        // API Routes
        .route("/api/scan/start", post(start_scan_handler))
        .route("/api/scan/status", get(get_scan_status_handler))
        .route("/api/scan", post(scan_handler))
        .route("/api/stats", get(stats_handler))
        .route("/api/stats/aggregated", get(aggregated_stats_handler))
        .route("/api/stats/queue-eta", get(queue_eta_handler))
        .route("/api/stats/daily", get(daily_stats_handler))
        .route("/api/stats/detailed", get(detailed_stats_handler))
        .route("/api/stats/savings", get(savings_summary_handler))
        .route("/api/stats/skip-reasons", get(skip_reasons_handler))
        .route("/api/stats/top-reason-codes", get(top_reason_codes_handler))
        // Canonical job list endpoint.
        .route("/api/jobs", get(jobs_table_handler))
        .route("/api/jobs/table", get(jobs_table_handler))
        .route("/api/jobs/enqueue", post(enqueue_job_handler))
        .route("/api/webhooks/arr", post(arr_webhook_handler))
        .route("/api/jobs/batch", post(batch_jobs_handler))
        .route("/api/logs/history", get(logs_history_handler))
        .route("/api/logs/download", get(download_logs_handler))
        .route("/api/logs", delete(clear_logs_handler))
        .route("/api/jobs/restart-failed", post(restart_failed_handler))
        .route("/api/jobs/clear-completed", post(clear_completed_handler))
        .route("/api/jobs/clear-history", post(clear_history_handler))
        .route("/api/jobs/{id}/cancel", post(cancel_job_handler))
        .route("/api/jobs/{id}/priority", post(update_job_priority_handler))
        .route("/api/jobs/{id}/restart", post(restart_job_handler))
        .route("/api/jobs/{id}/delete", post(delete_job_handler))
        .route("/api/jobs/{id}/details", get(get_job_detail_handler))
        .route(
            "/api/conversion/uploads",
            post(upload_conversion_handler).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/conversion/preview", post(preview_conversion_handler))
        .route(
            "/api/conversion/jobs/{id}/start",
            post(start_conversion_job_handler),
        )
        .route(
            "/api/conversion/jobs/{id}",
            get(get_conversion_job_handler).delete(delete_conversion_job_handler),
        )
        .route(
            "/api/conversion/jobs/{id}/download",
            get(download_conversion_job_handler),
        )
        .route("/api/events", get(sse_handler))
        .route("/api/engine/pause", post(pause_engine_handler))
        .route("/api/engine/resume", post(resume_engine_handler))
        .route("/api/engine/drain", post(drain_engine_handler))
        .route("/api/engine/stop-drain", post(stop_drain_handler))
        .route("/api/engine/restart", post(restart_engine_handler))
        .route(
            "/api/engine/mode",
            get(get_engine_mode_handler).post(set_engine_mode_handler),
        )
        .route("/api/engine/status", get(engine_status_handler))
        .route("/api/processor/status", get(processor_status_handler))
        .route(
            "/api/settings/transcode",
            get(get_transcode_settings_handler).post(update_transcode_settings_handler),
        )
        .route(
            "/api/settings/system",
            get(get_system_settings_handler).post(update_system_settings_handler),
        )
        .route(
            "/api/settings/bundle",
            get(get_settings_bundle_handler).put(update_settings_bundle_handler),
        )
        .route(
            "/api/settings/preferences",
            post(set_setting_preference_handler),
        )
        .route(
            "/api/settings/preferences/{key}",
            get(get_setting_preference_handler),
        )
        .route(
            "/api/settings/config",
            get(get_settings_config_handler).put(update_settings_config_handler),
        )
        .route(
            "/api/settings/config/validate",
            post(validate_settings_config_handler),
        )
        .route(
            "/api/settings/watch-dirs",
            get(get_watch_dirs_handler).post(add_watch_dir_handler),
        )
        .route("/api/settings/folders", post(sync_watch_dirs_handler))
        .route(
            "/api/settings/watch-dirs/{id}",
            delete(remove_watch_dir_handler),
        )
        .route(
            "/api/settings/watch-dirs/{id}/reanalyze",
            post(reanalyze_watch_dir_handler),
        )
        .route(
            "/api/watch-dirs/{id}/profile",
            axum::routing::patch(assign_watch_dir_profile_handler),
        )
        .route("/api/profiles/presets", get(get_profile_presets_handler))
        .route(
            "/api/profiles",
            get(list_profiles_handler).post(create_profile_handler),
        )
        .route(
            "/api/profiles/{id}",
            axum::routing::put(update_profile_handler).delete(delete_profile_handler),
        )
        .route(
            "/api/settings/notifications",
            get(get_notifications_handler)
                .put(update_notifications_settings_handler)
                .post(add_notification_handler),
        )
        .route(
            "/api/settings/notifications/{id}",
            delete(delete_notification_handler),
        )
        .route(
            "/api/settings/notifications/test",
            post(test_notification_handler),
        )
        .route(
            "/api/settings/api-tokens",
            get(list_api_tokens_handler).post(create_api_token_handler),
        )
        .route(
            "/api/settings/api-tokens/{id}",
            delete(revoke_api_token_handler),
        )
        .route(
            "/api/settings/files",
            get(get_file_settings_handler).post(update_file_settings_handler),
        )
        .route(
            "/api/settings/schedule",
            get(get_schedule_handler).post(add_schedule_handler),
        )
        .route(
            "/api/settings/hardware",
            get(get_hardware_settings_handler).post(update_hardware_settings_handler),
        )
        .route(
            "/api/settings/schedule/{id}",
            delete(delete_schedule_handler),
        )
        // Health Check Routes
        .route("/api/health", get(health_handler))
        .route("/api/ready", get(ready_handler))
        // System Routes
        .route("/api/system/resources", get(system_resources_handler))
        .route("/api/system/selftest", post(system_selftest_handler))
        .route("/api/system/info", get(get_system_info_handler))
        .route("/api/system/update", get(get_system_update_handler))
        .route(
            "/api/system/update/check",
            post(check_system_update_handler),
        )
        .route(
            "/api/system/update/install",
            post(install_system_update_handler),
        )
        .route("/api/system/hardware", get(get_hardware_info_handler))
        .route("/api/system/backup", post(backup_database_handler))
        .route(
            "/api/system/backup/validate-restore",
            post(validate_restore_backup_handler).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/system/hardware/probe-log",
            get(get_hardware_probe_log_handler),
        )
        .route(
            "/api/library/intelligence",
            get(library_intelligence_handler),
        )
        .route(
            "/api/library/reanalyze",
            post(reanalyze_library_root_handler),
        )
        .route("/api/library/health", get(library_health_handler))
        .route(
            "/api/library/health/scan",
            post(start_library_health_scan_handler),
        )
        .route(
            "/api/library/health/scan/{id}",
            post(rescan_library_health_issue_handler),
        )
        .route(
            "/api/library/health/issues",
            get(get_library_health_issues_handler),
        )
        .route("/api/fs/browse", get(fs_browse_handler))
        .route("/api/fs/recommendations", get(fs_recommendations_handler))
        .route("/api/fs/preview", post(fs_preview_handler))
        .route("/api/telemetry/payload", get(telemetry_payload_handler))
        .route("/metrics", get(metrics_handler))
        // Setup Routes
        .route("/api/setup/status", get(setup_status_handler))
        .route("/api/setup/complete", post(setup_complete_handler))
        .route("/api/auth/login", post(login_handler))
        .route("/api/auth/logout", post(logout_handler))
        .route(
            "/api/ui/preferences",
            get(get_preferences_handler).post(update_preferences_handler),
        )
        // Static Asset Routes
        .route("/", get(index_handler))
        .route("/{*file}", get(static_handler))
        .layer(axum_middleware::from_fn(
            middleware::security_headers_middleware,
        ))
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            middleware::auth_middleware,
        ))
        .layer(axum_middleware::from_fn_with_state(
            state.clone(),
            middleware::rate_limit_middleware,
        ))
        .layer(axum_middleware::from_fn(
            middleware::request_context_middleware,
        ))
        .with_state(state)
}

fn v1_api_router() -> Router<Arc<AppState>> {
    use auth::*;
    use conversion::*;
    use jobs::*;
    use scan::*;
    use settings::*;
    use sse::*;
    use stats::*;
    use system::*;
    use webhooks::*;
    use wizard::*;

    Router::new()
        .route("/scan/start", post(start_scan_handler))
        .route("/scan/status", get(get_scan_status_handler))
        .route("/scan", post(scan_handler))
        .route("/stats", get(stats_handler))
        .route("/stats/aggregated", get(aggregated_stats_handler))
        .route("/stats/queue-eta", get(queue_eta_handler))
        .route("/stats/daily", get(daily_stats_handler))
        .route("/stats/detailed", get(detailed_stats_handler))
        .route("/stats/savings", get(savings_summary_handler))
        .route("/stats/skip-reasons", get(skip_reasons_handler))
        .route("/stats/top-reason-codes", get(top_reason_codes_handler))
        .route("/jobs", get(jobs_table_handler))
        .route("/jobs/enqueue", post(enqueue_job_handler))
        .route("/jobs/batch", post(batch_jobs_handler))
        .route("/jobs/restart-failed", post(restart_failed_handler))
        .route("/jobs/clear-completed", post(clear_completed_handler))
        .route("/jobs/clear-history", post(clear_history_handler))
        .route("/jobs/{id}", delete(delete_job_handler))
        .route("/jobs/{id}/cancel", post(cancel_job_handler))
        .route("/jobs/{id}/priority", post(update_job_priority_handler))
        .route("/jobs/{id}/restart", post(restart_job_handler))
        .route("/jobs/{id}/details", get(get_job_detail_handler))
        .route(
            "/conversion/uploads",
            post(upload_conversion_handler).layer(DefaultBodyLimit::disable()),
        )
        .route("/conversion/preview", post(preview_conversion_handler))
        .route(
            "/conversion/jobs/{id}/start",
            post(start_conversion_job_handler),
        )
        .route(
            "/conversion/jobs/{id}",
            get(get_conversion_job_handler).delete(delete_conversion_job_handler),
        )
        .route(
            "/conversion/jobs/{id}/download",
            get(download_conversion_job_handler),
        )
        .route("/events", get(sse_handler))
        .route("/engine/pause", post(pause_engine_handler))
        .route("/engine/resume", post(resume_engine_handler))
        .route("/engine/drain", post(drain_engine_handler))
        .route("/engine/stop-drain", post(stop_drain_handler))
        .route("/engine/restart", post(restart_engine_handler))
        .route(
            "/engine/mode",
            get(get_engine_mode_handler).post(set_engine_mode_handler),
        )
        .route("/engine/status", get(engine_status_handler))
        .route("/processor/status", get(processor_status_handler))
        .route(
            "/settings/transcode",
            get(get_transcode_settings_handler).post(update_transcode_settings_handler),
        )
        .route(
            "/settings/system",
            get(get_system_settings_handler).post(update_system_settings_handler),
        )
        .route(
            "/settings/bundle",
            get(get_settings_bundle_handler).put(update_settings_bundle_handler),
        )
        .route(
            "/settings/preferences",
            post(set_setting_preference_handler),
        )
        .route(
            "/settings/preferences/{key}",
            get(get_setting_preference_handler),
        )
        .route(
            "/settings/config",
            get(get_settings_config_handler).put(update_settings_config_handler),
        )
        .route(
            "/settings/config/validate",
            post(validate_settings_config_handler),
        )
        .route(
            "/settings/watch-dirs",
            get(get_watch_dirs_handler).post(add_watch_dir_handler),
        )
        .route("/settings/folders", post(sync_watch_dirs_handler))
        .route(
            "/settings/watch-dirs/{id}",
            delete(remove_watch_dir_handler),
        )
        .route(
            "/settings/watch-dirs/{id}/reanalyze",
            post(reanalyze_watch_dir_handler),
        )
        .route(
            "/watch-dirs/{id}/profile",
            patch(assign_watch_dir_profile_handler),
        )
        .route("/profiles/presets", get(get_profile_presets_handler))
        .route(
            "/profiles",
            get(list_profiles_handler).post(create_profile_handler),
        )
        .route(
            "/profiles/{id}",
            put(update_profile_handler).delete(delete_profile_handler),
        )
        .route(
            "/settings/notifications",
            get(get_notifications_handler)
                .put(update_notifications_settings_handler)
                .post(add_notification_handler),
        )
        .route(
            "/settings/notifications/{id}",
            delete(delete_notification_handler),
        )
        .route(
            "/settings/notifications/test",
            post(test_notification_handler),
        )
        .route(
            "/settings/api-tokens",
            get(list_api_tokens_handler).post(create_api_token_handler),
        )
        .route(
            "/settings/api-tokens/{id}",
            delete(revoke_api_token_handler),
        )
        .route(
            "/settings/files",
            get(get_file_settings_handler).post(update_file_settings_handler),
        )
        .route(
            "/settings/schedule",
            get(get_schedule_handler).post(add_schedule_handler),
        )
        .route(
            "/settings/hardware",
            get(get_hardware_settings_handler).post(update_hardware_settings_handler),
        )
        .route("/settings/schedule/{id}", delete(delete_schedule_handler))
        .route("/health", get(health_handler))
        .route("/ready", get(ready_handler))
        .route("/system/resources", get(system_resources_handler))
        .route("/system/selftest", post(system_selftest_handler))
        .route("/system/info", get(get_system_info_handler))
        .route("/system/update", get(get_system_update_handler))
        .route("/system/update/check", post(check_system_update_handler))
        .route(
            "/system/update/install",
            post(install_system_update_handler),
        )
        .route("/system/hardware", get(get_hardware_info_handler))
        .route("/system/backup", post(backup_database_handler))
        .route(
            "/system/backup/validate-restore",
            post(validate_restore_backup_handler).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/system/hardware/probe-log",
            get(get_hardware_probe_log_handler),
        )
        .route("/library/intelligence", get(library_intelligence_handler))
        .route("/library/preview", post(preview_library_path_handler))
        .route("/library/reanalyze", post(reanalyze_library_root_handler))
        .route("/library/health", get(library_health_handler))
        .route(
            "/library/health/scan",
            post(start_library_health_scan_handler),
        )
        .route(
            "/library/health/scan/{id}",
            post(rescan_library_health_issue_handler),
        )
        .route(
            "/library/health/issues",
            get(get_library_health_issues_handler),
        )
        .route("/fs/browse", get(fs_browse_handler))
        .route("/fs/recommendations", get(fs_recommendations_handler))
        .route("/fs/preview", post(fs_preview_handler))
        .route("/telemetry/payload", get(telemetry_payload_handler))
        .route("/setup/status", get(setup_status_handler))
        .route("/setup/complete", post(setup_complete_handler))
        .route("/auth/login", post(login_handler))
        .route("/auth/logout", post(logout_handler))
        .route(
            "/ui/preferences",
            get(get_preferences_handler).post(update_preferences_handler),
        )
        .route("/webhooks/arr", post(arr_webhook_handler))
        .route("/logs/history", get(logs_history_handler))
        .route("/logs/download", get(download_logs_handler))
        .route("/logs", delete(clear_logs_handler))
}

// Helper functions used by multiple modules

pub(crate) async fn refresh_file_watcher(state: &AppState) {
    let config = state.config.read().await.clone();
    if let Err(e) = crate::system::watcher::refresh_from_sources(
        state.file_watcher.as_ref(),
        state.db.as_ref(),
        &config,
        state.setup_required.load(Ordering::Relaxed),
    )
    .await
    {
        error!("Failed to update file watcher: {}", e);
    }
}

pub(crate) async fn replace_runtime_hardware(
    state: &AppState,
    hardware_info: HardwareInfo,
    probe_log: HardwareProbeLog,
) {
    let cache_hardware_info = hardware_info.clone();
    let cache_probe_log = probe_log.clone();
    state.hardware_state.replace(Some(hardware_info)).await;
    *state.hardware_probe_log.write().await = probe_log;
    let _ = state
        .event_channels
        .system
        .send(SystemEvent::HardwareStateChanged);

    let config = state.config.read().await.clone();
    match crate::system::hardware::hardware_detection_cache_key_and_json(&config).await {
        Ok((cache_key, fingerprint_json)) => {
            if let Err(err) = state
                .db
                .upsert_hardware_detection_cache(
                    &cache_key,
                    &fingerprint_json,
                    &cache_hardware_info,
                    &cache_probe_log,
                )
                .await
            {
                tracing::warn!("Failed to persist hardware detection cache: {err}");
            }
        }
        Err(err) => tracing::warn!("Failed to build hardware detection cache key: {err}"),
    }
}

pub(crate) fn config_write_blocked_response(config_path: &FsPath) -> Response {
    api_error_response(
        StatusCode::CONFLICT,
        "CONFIG_WRITE_BLOCKED",
        format!(
            "Configuration updates are disabled (ALCHEMIST_CONFIG_MUTABLE=false). \
Set ALCHEMIST_CONFIG_MUTABLE=true and ensure {:?} is writable.",
            config_path
        ),
    )
}

pub(crate) fn config_save_error_to_response(config_path: &FsPath, err: &anyhow::Error) -> Response {
    if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
        let read_only = io_err
            .to_string()
            .to_ascii_lowercase()
            .contains("read-only");
        if io_err.kind() == std::io::ErrorKind::PermissionDenied || read_only {
            return api_error_response(
                StatusCode::CONFLICT,
                "CONFIG_NOT_WRITABLE",
                format!(
                    "Configuration file {:?} is not writable: {}",
                    config_path, io_err
                ),
            );
        }
    }

    api_error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "CONFIG_SAVE_FAILED",
        format!("Failed to save config at {:?}: {}", config_path, err),
    )
}

pub(crate) async fn save_config_or_response(
    state: &AppState,
    config: &Config,
) -> std::result::Result<(), Box<Response>> {
    if !state.config_mutable {
        return Err(Box::new(config_write_blocked_response(&state.config_path)));
    }

    if let Some(parent) = state.config_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Err(
            config_save_error_to_response(&state.config_path, &anyhow::Error::new(err)).into(),
        );
    }

    if let Err(err) = crate::settings::save_config_and_project(
        state.db.as_ref(),
        state.config_path.as_path(),
        config,
    )
    .await
    {
        return Err(config_save_error_to_response(
            &state.config_path,
            &anyhow::Error::msg(err.to_string()),
        )
        .into());
    }

    Ok(())
}

pub(crate) fn config_read_error_response(context: &str, err: &AlchemistError) -> Response {
    api_error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "CONFIG_READ_FAILED",
        format!("Failed to {context}: {err}"),
    )
}

pub(crate) fn hardware_error_response(err: &AlchemistError) -> Response {
    let status = match err {
        AlchemistError::Config(_) | AlchemistError::Hardware(_) => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    api_error_response(status, "HARDWARE_ERROR", err.to_string())
}

pub(crate) fn validate_transcode_payload(
    payload: &settings::TranscodeSettingsPayload,
) -> std::result::Result<(), &'static str> {
    if payload.concurrent_jobs == 0 {
        return Err("concurrent_jobs must be > 0");
    }
    if !(0.0..=1.0).contains(&payload.size_reduction_threshold) {
        return Err("size_reduction_threshold must be 0.0-1.0");
    }
    if payload.min_bpp_threshold < 0.0 {
        return Err("min_bpp_threshold must be >= 0.0");
    }
    if payload.threads > 512 {
        return Err("threads must be <= 512");
    }
    if !(50.0..=1000.0).contains(&payload.tonemap_peak) {
        return Err("tonemap_peak must be between 50 and 1000");
    }
    if !(0.0..=1.0).contains(&payload.tonemap_desat) {
        return Err("tonemap_desat must be between 0.0 and 1.0");
    }
    Ok(())
}

pub(crate) fn canonicalize_directory_path(
    value: &str,
    field_name: &str,
) -> std::result::Result<PathBuf, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field_name} must not be empty"));
    }
    if trimmed.contains('\0') {
        return Err(format!("{field_name} must not contain null bytes"));
    }

    let path = PathBuf::from(trimmed);
    if !path.is_dir() {
        return Err(format!("{field_name} must be an existing directory"));
    }

    fs::canonicalize(&path).map_err(|_| format!("{field_name} must be canonicalizable"))
}

pub(crate) fn normalize_optional_directory(
    value: Option<&str>,
    field_name: &str,
) -> std::result::Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    canonicalize_directory_path(trimmed, field_name)
        .map(|path| Some(path.to_string_lossy().to_string()))
}

pub(crate) fn normalize_optional_path(
    value: Option<&str>,
    field_name: &str,
) -> std::result::Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('\0') {
        return Err(format!("{field_name} must not contain null bytes"));
    }

    if cfg!(target_os = "linux") {
        let path = PathBuf::from(trimmed);
        if !path.exists() {
            return Err(format!("{field_name} must exist"));
        }
        return fs::canonicalize(path)
            .map(|path| Some(path.to_string_lossy().to_string()))
            .map_err(|_| format!("{field_name} must be canonicalizable"));
    }

    Ok(Some(trimmed.to_string()))
}

pub(crate) fn is_row_not_found(err: &AlchemistError) -> bool {
    matches!(err, AlchemistError::Database(sqlx::Error::RowNotFound))
}

pub(crate) fn has_path_separator(value: &str) -> bool {
    value.chars().any(|c| c == '/' || c == '\\')
}

pub(crate) fn normalize_schedule_time(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let hour: u32 = parts[0].parse().ok()?;
    let minute: u32 = parts[1].parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(format!("{:02}:{:02}", hour, minute))
}

pub(crate) async fn validate_notification_url(
    raw: &str,
    allow_local: bool,
) -> std::result::Result<(), String> {
    let url =
        reqwest::Url::parse(raw).map_err(|_| "endpoint_url must be a valid URL".to_string())?;
    match url.scheme() {
        "http" | "https" => {}
        _ => return Err("endpoint_url must use http or https".to_string()),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("endpoint_url must not contain embedded credentials".to_string());
    }
    if url.fragment().is_some() {
        return Err("endpoint_url must not include a URL fragment".to_string());
    }

    let host = url
        .host_str()
        .ok_or_else(|| "endpoint_url must include a host".to_string())?;

    if !allow_local && host.eq_ignore_ascii_case("localhost") {
        return Err("endpoint_url host is not allowed".to_string());
    }

    if let Ok(ip) = host.parse::<IpAddr>() {
        if !allow_local && is_private_ip(ip) {
            return Err("endpoint_url host is not allowed".to_string());
        }
    } else {
        let port = url
            .port_or_known_default()
            .ok_or_else(|| "endpoint_url must include a port".to_string())?;
        let host_port = format!("{}:{}", host, port);
        let mut resolved = false;
        let addrs = tokio::time::timeout(Duration::from_secs(3), lookup_host(host_port))
            .await
            .map_err(|_| "endpoint_url host resolution timed out".to_string())?
            .map_err(|_| "endpoint_url host could not be resolved".to_string())?;
        for addr in addrs {
            resolved = true;
            if !allow_local && is_private_ip(addr.ip()) {
                return Err("endpoint_url host is not allowed".to_string());
            }
        }
        if !resolved {
            return Err("endpoint_url host could not be resolved".to_string());
        }
    }

    Ok(())
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6.is_unspecified()
        }
    }
}

fn sanitize_asset_path(raw: &str) -> Option<String> {
    let normalized = raw.replace('\\', "/");
    let mut segments = Vec::new();

    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment);
    }

    if segments.is_empty() {
        Some("index.html".to_string())
    } else {
        Some(segments.join("/"))
    }
}

// Static asset handlers

/// Inject a fresh CSP nonce into every src-less `<script>` tag of a served
/// HTML page and return the rewritten bytes plus the matching `script-src`
/// value.
///
/// Astro injects inline scripts (island hydration runtime) into built HTML,
/// which cannot satisfy a static `script-src 'self'`. Rewriting them at
/// serve time with a per-response nonce keeps the policy strict without a
/// build-time hash registry. Tags carrying `src=` are external files and
/// are left untouched. Returns `None` when the bytes are not valid UTF-8,
/// in which case the caller serves the page unmodified under the static
/// policy (SEC-3).
fn inject_csp_nonce(html: &[u8]) -> Option<(Vec<u8>, String)> {
    let text = std::str::from_utf8(html).ok()?;
    let nonce: String = Uuid::new_v4().simple().to_string();
    let mut out = String::with_capacity(text.len() + 256);
    let mut rest = text;
    let mut injected = 0u32;
    while let Some(start) = find_script_tag_open(rest) {
        let tag_end = rest[start..].find('>')?;
        let tag = &rest[start..start + tag_end];
        out.push_str(&rest[..start]);
        if has_src_attribute(tag) {
            out.push_str(tag);
            out.push('>');
        } else {
            out.push_str(&tag[.."<script".len()]);
            out.push_str(&format!(r#" nonce="{nonce}""#));
            out.push_str(&tag["<script".len()..]);
            out.push('>');
            injected += 1;
        }
        rest = &rest[start + tag_end + 1..];
    }
    out.push_str(rest);
    let script_src = format!("'self' 'nonce-{nonce}'");
    debug_assert!(injected > 0, "HTML page served without any inline script");
    Some((out.into_bytes(), script_src))
}

/// Locate the next `<script` tag open (ASCII case-insensitive) in `text`.
/// The byte after `script` must not be alphanumeric so `<scripts>`-style
/// prefixes never match.
fn find_script_tag_open(text: &str) -> Option<usize> {
    const NEEDLE: &[u8] = b"<script";
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(NEEDLE.len())).find(|&i| {
        bytes[i..i + NEEDLE.len()].eq_ignore_ascii_case(NEEDLE)
            && bytes
                .get(i + NEEDLE.len())
                .is_none_or(|next| !next.is_ascii_alphanumeric())
    })
}

/// Whether a `<script ...` tag span (without the closing `>`) references an
/// external file via a `src=` attribute.
fn has_src_attribute(tag: &str) -> bool {
    const NEEDLE: &[u8] = b"src=";
    let bytes = tag.as_bytes();
    (0..bytes.len().saturating_sub(NEEDLE.len())).any(|i| {
        bytes[i..i + NEEDLE.len()].eq_ignore_ascii_case(NEEDLE)
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
    })
}

/// Serve pre-rendered HTML with a per-response CSP nonce (see
/// [`inject_csp_nonce`]). The nonce-bearing policy replaces the static
/// middleware value for this response.
fn html_response_with_nonce(content: Vec<u8>) -> Response {
    match inject_csp_nonce(&content) {
        Some((body, script_src)) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    &format!(
                        "default-src 'self'; script-src {script_src}; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'"
                    ),
                ),
            ],
            body,
        )
            .into_response(),
        None => (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            content,
        )
            .into_response(),
    }
}

/// Serve the documentation site mounted at `/docs/`. `rest` is the request
/// path below the mount point; directory paths resolve to their `index.html`
/// (Docusaurus emits `errors/index.html`).
fn docs_handler(rest: &str) -> Response {
    let Some(path) = sanitize_asset_path(rest) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let serve = |asset_path: &str, content: Vec<u8>, status: StatusCode| -> Response {
        let mime = mime_guess::from_path(asset_path).first_or_octet_stream();
        if mime.essence_str() == "text/html" {
            return (status, html_response_with_nonce(content)).into_response();
        }
        (
            status,
            [(header::CONTENT_TYPE, mime.as_ref().to_string())],
            content,
        )
            .into_response()
    };

    if let Some(content) = load_docs_asset(&path) {
        return serve(&path, content, StatusCode::OK);
    }
    if !path.contains('.') {
        let index_path = format!("{path}/index.html");
        if let Some(content) = load_docs_asset(&index_path) {
            return serve(&index_path, content, StatusCode::OK);
        }
        if let Some(content) = load_docs_asset("404.html") {
            return serve("404.html", content, StatusCode::NOT_FOUND);
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn index_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    static_handler(State(state), Uri::from_static("/index.html")).await
}

async fn static_handler(State(_state): State<Arc<AppState>>, uri: Uri) -> impl IntoResponse {
    if uri.path().starts_with("/api/") {
        return api_error_response(
            StatusCode::NOT_FOUND,
            "API_ROUTE_NOT_FOUND",
            "API route not found",
        );
    }

    if uri.path() == "/docs" {
        return axum::response::Redirect::permanent("/docs/").into_response();
    }
    if let Some(rest) = uri.path().strip_prefix("/docs/") {
        return docs_handler(rest);
    }

    let raw_path = uri.path().trim_start_matches('/');
    let path = match sanitize_asset_path(raw_path) {
        Some(path) => path,
        None => return StatusCode::NOT_FOUND.into_response(),
    };

    if let Some(content) = load_static_asset(&path) {
        let mime = mime_guess::from_path(&path).first_or_octet_stream();
        if mime.essence_str() == "text/html" {
            return html_response_with_nonce(content);
        }
        return ([(header::CONTENT_TYPE, mime.as_ref())], content).into_response();
    }

    // Attempt to serve index.html for directory paths (e.g. /jobs -> jobs/index.html)
    if !path.contains('.') {
        let index_path = format!("{}/index.html", path);
        if let Some(content) = load_static_asset(&index_path) {
            return html_response_with_nonce(content);
        }
    }

    if path == "index.html" {
        const MISSING_WEB_BUILD_PAGE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Alchemist UI Not Built</title></head>
<body>
<h1>Alchemist UI is not built</h1>
<p>The backend is running, but frontend assets are missing.</p>
<p>Run <code>cd web && bun install && bun run build</code>, then restart Alchemist.</p>
</body>
</html>"#;
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            MISSING_WEB_BUILD_PAGE,
        )
            .into_response();
    }

    if !path.contains('.')
        && let Some(content) = load_static_asset("404.html")
    {
        return (StatusCode::NOT_FOUND, html_response_with_nonce(content)).into_response();
    }

    // Default fallback to 404 for missing files.
    StatusCode::NOT_FOUND.into_response()
}

#[cfg(test)]
mod port_tests {
    use super::*;

    #[test]
    fn missing_or_empty_port_env_uses_default_with_fallback() -> Result<()> {
        let missing = parse_server_port_env(None)?;
        assert_eq!(missing.requested_port, DEFAULT_SERVER_PORT);
        assert!(!missing.user_specified);
        assert_eq!(missing.max_attempts, DEFAULT_SERVER_PORT_FALLBACK_ATTEMPTS);

        let empty = parse_server_port_env(Some("   "))?;
        assert_eq!(empty, missing);
        Ok(())
    }

    #[test]
    fn invalid_port_env_returns_config_error() {
        match parse_server_port_env(Some("not-a-port")) {
            Err(AlchemistError::Config(message)) => {
                assert!(message.contains("ALCHEMIST_SERVER_PORT"));
                assert!(message.contains("valid u16"));
            }
            Err(err) => panic!("expected config error, got {err}"),
            Ok(selection) => panic!("expected error, got {selection:?}"),
        }
    }

    #[test]
    fn explicit_port_disables_fallback() -> Result<()> {
        let selection = parse_server_port_env(Some("3017"))?;
        assert_eq!(selection.requested_port, 3017);
        assert!(selection.user_specified);
        assert_eq!(selection.max_attempts, 1);
        Ok(())
    }

    #[test]
    fn port_range_end_saturates_at_u16_max() {
        assert_eq!(port_range_end(65534, 10), u16::MAX);
        assert_eq!(port_range_end(3000, 10), 3009);
    }

    #[test]
    fn browser_url_uses_loopback_host() {
        assert_eq!(browser_url_for_port(3001), "http://127.0.0.1:3001");
    }

    #[tokio::test]
    async fn explicit_zero_port_binds_ephemeral_port() -> Result<()> {
        let selection = parse_server_port_env(Some("0"))?;
        assert_eq!(selection.requested_port, 0);
        assert!(selection.user_specified);

        let (_listener, bound_addr) = bind_server_listener(selection).await?;
        assert_ne!(bound_addr.port(), 0);
        assert_eq!(
            browser_url_for_port(bound_addr.port()),
            format!("http://127.0.0.1:{}", bound_addr.port())
        );
        Ok(())
    }

    #[tokio::test]
    async fn fallback_selection_uses_next_available_port() -> Result<()> {
        for _ in 0..50 {
            let reserved =
                tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await?;
            let reserved_port = reserved.local_addr()?.port();
            let Some(next_port) = reserved_port.checked_add(1) else {
                continue;
            };

            let Ok(next_probe) =
                tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], next_port))).await
            else {
                continue;
            };
            drop(next_probe);

            let selection = ServerPortSelection {
                requested_port: reserved_port,
                user_specified: false,
                max_attempts: 2,
            };
            let (_listener, bound_addr) = bind_server_listener(selection).await?;
            assert_eq!(bound_addr.port(), next_port);
            return Ok(());
        }

        panic!("could not find two adjacent available ports for fallback test");
    }

    #[tokio::test]
    async fn explicit_busy_port_returns_config_error() -> Result<()> {
        let reserved = tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await?;
        let reserved_port = reserved.local_addr()?.port();

        let selection = ServerPortSelection {
            requested_port: reserved_port,
            user_specified: true,
            max_attempts: 1,
        };

        match bind_server_listener(selection).await {
            Err(AlchemistError::Config(message)) => {
                assert!(message.contains(&reserved_port.to_string()));
                assert!(message.contains("ALCHEMIST_SERVER_PORT"));
            }
            Err(err) => panic!("expected config error, got {err}"),
            Ok((_listener, bound_addr)) => panic!("expected error, got {bound_addr}"),
        }

        Ok(())
    }
}

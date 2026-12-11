//! Configuration get/set, validation handlers.

use super::{
    AppState, api_error_response, api_ok_response, config_read_error_response,
    config_save_error_to_response, config_write_blocked_response, hardware_error_response,
    has_path_separator, normalize_optional_directory, normalize_optional_path,
    normalize_schedule_time, refresh_file_watcher, replace_runtime_hardware,
    save_config_or_response, validate_notification_url, validate_transcode_payload,
};
use crate::config::Config;
use crate::config::UpdateChannel;
use crate::db::ApiTokenAccessLevel;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::sync::Arc;

// Transcode settings

#[derive(Deserialize, Serialize)]
pub(crate) struct TranscodeSettingsPayload {
    pub(crate) concurrent_jobs: usize,
    pub(crate) size_reduction_threshold: f64,
    pub(crate) min_bpp_threshold: f64,
    pub(crate) min_file_size_mb: u64,
    pub(crate) output_codec: crate::config::OutputCodec,
    pub(crate) quality_profile: crate::config::QualityProfile,
    #[serde(default)]
    pub(crate) threads: usize,
    #[serde(default = "crate::config::default_allow_fallback")]
    pub(crate) allow_fallback: bool,
    #[serde(default)]
    pub(crate) hdr_mode: crate::config::HdrMode,
    #[serde(default)]
    pub(crate) tonemap_algorithm: crate::config::TonemapAlgorithm,
    #[serde(default = "crate::config::default_tonemap_peak")]
    pub(crate) tonemap_peak: f32,
    #[serde(default = "crate::config::default_tonemap_desat")]
    pub(crate) tonemap_desat: f32,
    #[serde(default)]
    pub(crate) subtitle_mode: crate::config::SubtitleMode,
    #[serde(default)]
    pub(crate) stream_rules: crate::config::StreamRules,
}

pub(crate) async fn get_transcode_settings_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    axum::Json(TranscodeSettingsPayload {
        concurrent_jobs: config.transcode.concurrent_jobs,
        size_reduction_threshold: config.transcode.size_reduction_threshold,
        min_bpp_threshold: config.transcode.min_bpp_threshold,
        min_file_size_mb: config.transcode.min_file_size_mb,
        output_codec: config.transcode.output_codec,
        quality_profile: config.transcode.quality_profile,
        threads: config.transcode.threads,
        allow_fallback: config.transcode.allow_fallback,
        hdr_mode: config.transcode.hdr_mode,
        tonemap_algorithm: config.transcode.tonemap_algorithm,
        tonemap_peak: config.transcode.tonemap_peak,
        tonemap_desat: config.transcode.tonemap_desat,
        subtitle_mode: config.transcode.subtitle_mode,
        stream_rules: config.transcode.stream_rules.clone(),
    })
}

pub(crate) async fn update_transcode_settings_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<TranscodeSettingsPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    if let Err(msg) = validate_transcode_payload(&payload) {
        return api_error_response(StatusCode::BAD_REQUEST, "TRANSCODE_SETTINGS_INVALID", msg);
    }

    let mut next_config = state.config.read().await.clone();
    next_config.transcode.concurrent_jobs = payload.concurrent_jobs;
    next_config.transcode.size_reduction_threshold = payload.size_reduction_threshold;
    next_config.transcode.min_bpp_threshold = payload.min_bpp_threshold;
    next_config.transcode.min_file_size_mb = payload.min_file_size_mb;
    next_config.transcode.output_codec = payload.output_codec;
    next_config.transcode.quality_profile = payload.quality_profile;
    next_config.transcode.threads = payload.threads;
    next_config.transcode.allow_fallback = payload.allow_fallback;
    next_config.transcode.hdr_mode = payload.hdr_mode;
    next_config.transcode.tonemap_algorithm = payload.tonemap_algorithm;
    next_config.transcode.tonemap_peak = payload.tonemap_peak;
    next_config.transcode.tonemap_desat = payload.tonemap_desat;
    next_config.transcode.subtitle_mode = payload.subtitle_mode;
    next_config.transcode.stream_rules = payload.stream_rules.clone();

    if let Err(e) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "TRANSCODE_SETTINGS_INVALID",
            e.to_string(),
        );
    }

    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }

    {
        let mut config = state.config.write().await;
        *config = next_config;
    }

    state.agent.set_manual_override(true);
    state
        .agent
        .set_concurrent_jobs(payload.concurrent_jobs)
        .await;

    api_ok_response()
}

// Hardware settings

#[derive(Serialize, Deserialize)]
pub(crate) struct HardwareSettingsPayload {
    allow_cpu_fallback: bool,
    allow_cpu_encoding: bool,
    cpu_preset: String,
    preferred_vendor: Option<String>,
    #[serde(default)]
    device_path: Option<String>,
}

pub(crate) async fn get_hardware_settings_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    axum::Json(HardwareSettingsPayload {
        allow_cpu_fallback: config.hardware.allow_cpu_fallback,
        allow_cpu_encoding: config.hardware.allow_cpu_encoding,
        cpu_preset: config.hardware.cpu_preset.to_string(),
        preferred_vendor: config.hardware.preferred_vendor.clone(),
        device_path: config.hardware.device_path.clone(),
    })
}

pub(crate) async fn update_hardware_settings_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<HardwareSettingsPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let mut next_config = state.config.read().await.clone();

    next_config.hardware.allow_cpu_fallback = payload.allow_cpu_fallback;
    next_config.hardware.allow_cpu_encoding = payload.allow_cpu_encoding;
    next_config.hardware.cpu_preset = match payload.cpu_preset.to_lowercase().as_str() {
        "slow" => crate::config::CpuPreset::Slow,
        "medium" => crate::config::CpuPreset::Medium,
        "fast" => crate::config::CpuPreset::Fast,
        "faster" => crate::config::CpuPreset::Faster,
        _ => crate::config::CpuPreset::Medium,
    };
    next_config.hardware.preferred_vendor = payload.preferred_vendor;
    next_config.hardware.device_path =
        match normalize_optional_path(payload.device_path.as_deref(), "device_path") {
            Ok(path) => path,
            Err(msg) => {
                return api_error_response(
                    StatusCode::BAD_REQUEST,
                    "HARDWARE_SETTINGS_INVALID",
                    msg,
                );
            }
        };

    if let Err(e) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "HARDWARE_SETTINGS_INVALID",
            e.to_string(),
        );
    }

    let (hardware_info, probe_log) =
        match crate::system::hardware::detect_hardware_with_log(&next_config).await {
            Ok(result) => result,
            Err(err) => return hardware_error_response(&err),
        };

    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }

    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    replace_runtime_hardware(state.as_ref(), hardware_info, probe_log).await;

    api_ok_response()
}

// System settings

#[derive(Serialize, Deserialize)]
pub(crate) struct SystemSettingsPayload {
    monitoring_poll_interval: f64,
    conversion_upload_limit_gb: u32,
    conversion_download_retention_hours: u32,
    #[serde(default)]
    watch_enabled: bool,
    #[serde(default)]
    ui_theme: Option<String>,
    #[serde(default)]
    update_channel: UpdateChannel,
    #[serde(default = "default_update_auto_check")]
    update_auto_check: bool,
    #[serde(default = "default_update_check_interval_hours")]
    update_check_interval_hours: u32,
}

fn default_update_auto_check() -> bool {
    true
}

fn default_update_check_interval_hours() -> u32 {
    24
}

pub(crate) async fn get_system_settings_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    axum::Json(SystemSettingsPayload {
        monitoring_poll_interval: config.system.monitoring_poll_interval,
        conversion_upload_limit_gb: config.system.conversion_upload_limit_gb,
        conversion_download_retention_hours: config.system.conversion_download_retention_hours,
        watch_enabled: config.scanner.watch_enabled,
        ui_theme: config.system.ui_theme.clone(),
        update_channel: config.updates.channel,
        update_auto_check: config.updates.auto_check,
        update_check_interval_hours: config.updates.check_interval_hours,
    })
}

pub(crate) async fn update_system_settings_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<SystemSettingsPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    if payload.monitoring_poll_interval < 0.5 || payload.monitoring_poll_interval > 10.0 {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SYSTEM_SETTINGS_INVALID",
            "monitoring_poll_interval must be between 0.5 and 10.0 seconds",
        );
    }
    if payload.conversion_upload_limit_gb == 0 {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SYSTEM_SETTINGS_INVALID",
            "conversion_upload_limit_gb must be >= 1",
        );
    }
    if !(1..=24).contains(&payload.conversion_download_retention_hours) {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SYSTEM_SETTINGS_INVALID",
            "conversion_download_retention_hours must be between 1 and 24",
        );
    }
    if payload.update_check_interval_hours == 0 || payload.update_check_interval_hours > 168 {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SYSTEM_SETTINGS_INVALID",
            "update_check_interval_hours must be between 1 and 168",
        );
    }

    let mut next_config = state.config.read().await.clone();
    next_config.system.monitoring_poll_interval = payload.monitoring_poll_interval;
    next_config.system.conversion_upload_limit_gb = payload.conversion_upload_limit_gb;
    next_config.system.conversion_download_retention_hours =
        payload.conversion_download_retention_hours;
    next_config.scanner.watch_enabled = payload.watch_enabled;
    next_config.system.ui_theme = payload.ui_theme;
    next_config.updates.channel = payload.update_channel;
    next_config.updates.auto_check = payload.update_auto_check;
    next_config.updates.check_interval_hours = payload.update_check_interval_hours;

    if let Err(e) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SYSTEM_SETTINGS_INVALID",
            e.to_string(),
        );
    }

    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }

    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    {
        let mut cache = state.update_status_cache.lock().await;
        *cache = None;
    }

    refresh_file_watcher(&state).await;

    api_ok_response()
}

// Settings bundle

pub(crate) async fn get_settings_bundle_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await.clone();
    axum::Json(crate::settings::bundle_response(config)).into_response()
}

pub(crate) async fn update_settings_bundle_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<Config>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    // The bundle GET masks outbound secrets, so a GET → PUT round-trip
    // arrives with sentinels where secrets were. Restore them from the
    // stored config before validating, or the mask would be persisted over
    // the real secret (SEC-4). A mask whose endpoint changed, or that has
    // nothing stored behind it, is refused (P2-68).
    let mut payload = payload;
    {
        let stored = state.config.read().await;
        if let Err(err) = crate::settings::restore_masked_config_secrets(&mut payload, &stored) {
            return masked_secret_error_response(&err);
        }
    }
    if let Err(err) = payload.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SETTINGS_BUNDLE_INVALID",
            err.to_string(),
        );
    }

    let (hardware_info, probe_log) =
        match crate::system::hardware::detect_hardware_with_log(&payload).await {
            Ok(result) => result,
            Err(err) => return hardware_error_response(&err),
        };

    if let Err(response) = save_config_or_response(&state, &payload).await {
        return *response;
    }

    {
        let mut config = state.config.write().await;
        *config = payload.clone();
    }

    state.agent.set_manual_override(true);
    *state.agent.engine_mode.write().await = payload.system.engine_mode;
    state
        .agent
        .set_concurrent_jobs(payload.transcode.concurrent_jobs)
        .await;
    replace_runtime_hardware(state.as_ref(), hardware_info, probe_log).await;
    refresh_file_watcher(&state).await;
    state.scheduler.trigger();

    axum::Json(crate::settings::bundle_response(payload)).into_response()
}

// Setting preferences

#[derive(Deserialize)]
pub(crate) struct SettingPreferencePayload {
    key: String,
    value: String,
}

#[derive(Serialize)]
struct SettingPreferenceResponse {
    key: String,
    value: String,
}

pub(crate) async fn set_setting_preference_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<SettingPreferencePayload>,
) -> impl IntoResponse {
    let key = payload.key.trim();
    if key.is_empty() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SETTING_PREFERENCE_KEY_INVALID",
            "key must not be empty",
        );
    }

    match state.db.set_preference(key, payload.value.as_str()).await {
        Ok(_) => axum::Json(SettingPreferenceResponse {
            key: key.to_string(),
            value: payload.value,
        })
        .into_response(),
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SETTING_PREFERENCE_SET_FAILED",
            err.to_string(),
        ),
    }
}

pub(crate) async fn get_setting_preference_handler(
    State(state): State<Arc<AppState>>,
    Path(key): Path<String>,
) -> impl IntoResponse {
    match state.db.get_preference(key.as_str()).await {
        Ok(Some(value)) => axum::Json(SettingPreferenceResponse { key, value }).into_response(),
        // An unset *optional* preference (e.g. saved job views before any are saved) is
        // a normal state, not an error. Return 200 with an empty value so the client can
        // treat it as "none" without the browser logging a 404 on every page load.
        Ok(None) => axum::Json(SettingPreferenceResponse {
            key,
            value: String::new(),
        })
        .into_response(),
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SETTING_PREFERENCE_READ_FAILED",
            err.to_string(),
        ),
    }
}

// Raw config

#[derive(Deserialize)]
pub(crate) struct RawConfigPayload {
    raw_toml: String,
}

#[derive(Serialize)]
pub(crate) struct ConfigValidationSummary {
    output_codec: String,
    replace_strategy: String,
    output_root_set: bool,
    delete_source: bool,
    watch_dirs: usize,
    notification_targets: usize,
    schedule_windows: usize,
}

#[derive(Serialize)]
pub(crate) struct ConfigValidationResponse {
    valid: bool,
    warnings: Vec<String>,
    summary: ConfigValidationSummary,
}

fn config_validation_warnings(config: &Config) -> Vec<String> {
    let mut warnings = Vec::new();
    if config.files.delete_source {
        warnings.push(
            "delete_source is enabled; successful future transcodes can remove originals."
                .to_string(),
        );
    }
    if config.files.replace_strategy == "replace" {
        warnings.push(
            "replace_strategy is replace; existing outputs can be replaced after verification."
                .to_string(),
        );
    }
    if config.scanner.directories.is_empty() && config.scanner.extra_watch_dirs.is_empty() {
        warnings.push("No library directories are configured.".to_string());
    }
    warnings
}

fn config_validation_response(mut config: Config) -> ConfigValidationResponse {
    config.canonicalize_for_save();
    ConfigValidationResponse {
        valid: true,
        warnings: config_validation_warnings(&config),
        summary: ConfigValidationSummary {
            output_codec: config.transcode.output_codec.as_str().to_string(),
            replace_strategy: config.files.replace_strategy.clone(),
            output_root_set: config.files.output_root.is_some(),
            delete_source: config.files.delete_source,
            watch_dirs: config.scanner.directories.len() + config.scanner.extra_watch_dirs.len(),
            notification_targets: config.notifications.targets.len(),
            schedule_windows: config.schedule.windows.len(),
        },
    }
}

pub(crate) fn masked_secret_error_response(
    err: &crate::settings::MaskedSecretError,
) -> axum::response::Response {
    api_error_response(StatusCode::BAD_REQUEST, err.code(), err.message())
}

pub(crate) async fn get_settings_config_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let raw_toml = match crate::settings::load_raw_config(state.config_path.as_path()) {
        Ok(raw_toml) => raw_toml,
        Err(err) => return config_read_error_response("load raw config", &err),
    };
    // Outbound secrets are write-only here too (P2-69): the editor shows the
    // sentinel, and the PUT below restores it from the stored config.
    let raw_toml = match crate::settings::mask_raw_config_secrets(&raw_toml) {
        Ok(raw_toml) => raw_toml,
        Err(err) => return config_read_error_response("mask raw config", &err),
    };
    let normalized = state.config.read().await.clone();
    axum::Json(crate::settings::config_response(raw_toml, normalized)).into_response()
}

pub(crate) async fn validate_settings_config_handler(
    axum::Json(payload): axum::Json<RawConfigPayload>,
) -> impl IntoResponse {
    let config = match crate::settings::parse_raw_config(&payload.raw_toml) {
        Ok(config) => config,
        Err(err) => {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "RAW_CONFIG_INVALID",
                err.to_string(),
            );
        }
    };

    axum::Json(config_validation_response(config)).into_response()
}

pub(crate) async fn update_settings_config_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<RawConfigPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let mut config = match crate::settings::deserialize_raw_config(&payload.raw_toml) {
        Ok(config) => config,
        Err(err) => {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "RAW_CONFIG_INVALID",
                err.to_string(),
            );
        }
    };
    // The GET shows secrets as the sentinel. Restore them from the stored
    // config before validating and saving, so the mask is never written
    // over a real secret (P2-69), and refuse a mask whose endpoint changed
    // (P2-68).
    {
        let stored = state.config.read().await;
        if let Err(err) = crate::settings::restore_masked_config_secrets(&mut config, &stored) {
            return masked_secret_error_response(&err);
        }
    }
    if let Err(err) = crate::settings::finish_raw_config(&mut config) {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "RAW_CONFIG_INVALID",
            err.to_string(),
        );
    }

    if let Err(err) = config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "RAW_CONFIG_INVALID",
            err.to_string(),
        );
    }

    let (hardware_info, probe_log) =
        match crate::system::hardware::detect_hardware_with_log(&config).await {
            Ok(result) => result,
            Err(err) => return hardware_error_response(&err),
        };

    if !state.config_mutable {
        return config_write_blocked_response(state.config_path.as_path());
    }

    if let Some(parent) = state.config_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return config_save_error_to_response(&state.config_path, &anyhow::Error::new(err));
    }

    if let Err(err) = crate::settings::save_config_and_project(
        state.db.as_ref(),
        state.config_path.as_path(),
        &config,
    )
    .await
    {
        return config_save_error_to_response(
            &state.config_path,
            &anyhow::Error::msg(err.to_string()),
        );
    }

    {
        let mut config_lock = state.config.write().await;
        *config_lock = config.clone();
    }

    state.agent.set_manual_override(true);
    *state.agent.engine_mode.write().await = config.system.engine_mode;
    state
        .agent
        .set_concurrent_jobs(config.transcode.concurrent_jobs)
        .await;
    replace_runtime_hardware(state.as_ref(), hardware_info, probe_log).await;
    refresh_file_watcher(&state).await;
    state.scheduler.trigger();

    // Echo the text with secrets masked, like the GET: a secret typed into
    // the editor is write-only too. The text parsed above, so masking cannot
    // realistically fail; if it does, the save still stands and the echo is
    // left empty rather than unmasked (the editor reloads with a GET).
    let raw_toml = match crate::settings::mask_raw_config_secrets(&payload.raw_toml) {
        Ok(raw_toml) => raw_toml,
        Err(err) => {
            tracing::warn!("Could not mask the saved raw config for the response: {err}");
            String::new()
        }
    };
    axum::Json(crate::settings::config_response(raw_toml, config)).into_response()
}

// Notification settings

#[derive(Deserialize)]
pub(crate) struct AddNotificationTargetPayload {
    name: String,
    target_type: String,
    #[serde(default)]
    config_json: JsonValue,
    #[serde(default)]
    endpoint_url: Option<String>,
    #[serde(default)]
    auth_token: Option<String>,
    events: Vec<String>,
    enabled: bool,
}

#[derive(Serialize)]
pub(crate) struct NotificationTargetResponse {
    id: i64,
    name: String,
    target_type: String,
    config_json: JsonValue,
    events: Vec<String>,
    enabled: bool,
    created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Serialize)]
pub(crate) struct NotificationsSettingsResponse {
    daily_summary_time_local: String,
    quiet_hours_enabled: bool,
    quiet_hours_start_local: String,
    quiet_hours_end_local: String,
    targets: Vec<NotificationTargetResponse>,
}

#[derive(Deserialize)]
pub(crate) struct UpdateNotificationsSettingsPayload {
    #[serde(default)]
    daily_summary_time_local: Option<String>,
    #[serde(default)]
    quiet_hours_enabled: Option<bool>,
    #[serde(default)]
    quiet_hours_start_local: Option<String>,
    #[serde(default)]
    quiet_hours_end_local: Option<String>,
}

fn normalize_notification_payload(
    payload: &AddNotificationTargetPayload,
) -> crate::config::NotificationTargetConfig {
    let mut config_json = payload.config_json.clone();
    if !config_json.is_object() {
        config_json = JsonValue::Object(JsonMap::new());
    }

    let Some(config_map) = config_json.as_object_mut() else {
        unreachable!("notification config_json should always be an object here");
    };
    match payload.target_type.as_str() {
        "discord_webhook" | "discord" if !config_map.contains_key("webhook_url") => {
            if let Some(endpoint_url) = payload.endpoint_url.as_ref() {
                config_map.insert(
                    "webhook_url".to_string(),
                    JsonValue::String(endpoint_url.clone()),
                );
            }
        }
        "gotify" => {
            if let Some(endpoint_url) = payload.endpoint_url.as_ref() {
                config_map
                    .entry("server_url".to_string())
                    .or_insert_with(|| JsonValue::String(endpoint_url.clone()));
            }
            if let Some(auth_token) = payload.auth_token.as_ref() {
                config_map
                    .entry("app_token".to_string())
                    .or_insert_with(|| JsonValue::String(auth_token.clone()));
            }
        }
        "webhook" => {
            if let Some(endpoint_url) = payload.endpoint_url.as_ref() {
                config_map
                    .entry("url".to_string())
                    .or_insert_with(|| JsonValue::String(endpoint_url.clone()));
            }
            if let Some(auth_token) = payload.auth_token.as_ref() {
                config_map
                    .entry("auth_token".to_string())
                    .or_insert_with(|| JsonValue::String(auth_token.clone()));
            }
        }
        _ => {}
    }

    let mut target = crate::config::NotificationTargetConfig {
        name: payload.name.clone(),
        target_type: payload.target_type.clone(),
        config_json,
        endpoint_url: payload.endpoint_url.clone(),
        auth_token: payload.auth_token.clone(),
        events: payload.events.clone(),
        enabled: payload.enabled,
    };
    target.migrate_legacy_shape();
    target
}

fn notification_target_response(
    target: crate::db::NotificationTarget,
) -> NotificationTargetResponse {
    // Outbound secrets are write-only: echo back a masked sentinel so a
    // live admin session cannot harvest integration secrets in one GET
    // (SEC-4). Write/test paths resolve the sentinel against storage.
    let mut config_json: JsonValue = serde_json::from_str(&target.config_json)
        .unwrap_or_else(|_| JsonValue::Object(JsonMap::new()));
    crate::settings::mask_notification_config_json(&mut config_json);
    NotificationTargetResponse {
        id: target.id,
        name: target.name,
        target_type: target.target_type,
        config_json,
        events: serde_json::from_str(&target.events).unwrap_or_default(),
        enabled: target.enabled,
        created_at: target.created_at,
    }
}

async fn validate_notification_target(
    state: &AppState,
    target: &crate::config::NotificationTargetConfig,
) -> std::result::Result<(), String> {
    target.validate().map_err(|err| err.to_string())?;

    let allow_local = state
        .config
        .read()
        .await
        .notifications
        .allow_local_notifications;
    let url = match target.target_type.as_str() {
        "discord_webhook" => target
            .config_json
            .get("webhook_url")
            .and_then(JsonValue::as_str)
            .map(str::to_string),
        "gotify" => target
            .config_json
            .get("server_url")
            .and_then(JsonValue::as_str)
            .map(str::to_string),
        "ntfy" => target
            .config_json
            .get("server_url")
            .and_then(JsonValue::as_str)
            .map(str::to_string),
        "webhook" => target
            .config_json
            .get("url")
            .and_then(JsonValue::as_str)
            .map(str::to_string),
        _ => None,
    };

    if let Some(url) = url {
        validate_notification_url(&url, allow_local).await?;
    }

    Ok(())
}

pub(crate) async fn get_notifications_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.get_notification_targets().await {
        Ok(t) => {
            let notifications = state.config.read().await.notifications.clone();
            axum::Json(NotificationsSettingsResponse {
                daily_summary_time_local: notifications.daily_summary_time_local,
                quiet_hours_enabled: notifications.quiet_hours_enabled,
                quiet_hours_start_local: notifications.quiet_hours_start_local,
                quiet_hours_end_local: notifications.quiet_hours_end_local,
                targets: t
                    .into_iter()
                    .map(notification_target_response)
                    .collect::<Vec<_>>(),
            })
            .into_response()
        }
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NOTIFICATIONS_LIST_FAILED",
            format!("Failed to load notification targets: {e}"),
        ),
    }
}

pub(crate) async fn update_notifications_settings_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<UpdateNotificationsSettingsPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let mut next_config = state.config.read().await.clone();
    if let Some(daily_summary_time_local) = payload.daily_summary_time_local.as_ref() {
        let Some(normalized) = normalize_schedule_time(daily_summary_time_local) else {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "NOTIFICATIONS_SETTINGS_INVALID",
                "daily_summary_time_local must be HH:MM",
            );
        };
        next_config.notifications.daily_summary_time_local = normalized;
    }
    if let Some(quiet_hours_enabled) = payload.quiet_hours_enabled {
        next_config.notifications.quiet_hours_enabled = quiet_hours_enabled;
    }
    if let Some(quiet_hours_start_local) = payload.quiet_hours_start_local.as_ref() {
        let Some(normalized) = normalize_schedule_time(quiet_hours_start_local) else {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "NOTIFICATIONS_SETTINGS_INVALID",
                "quiet_hours_start_local must be HH:MM",
            );
        };
        next_config.notifications.quiet_hours_start_local = normalized;
    }
    if let Some(quiet_hours_end_local) = payload.quiet_hours_end_local.as_ref() {
        let Some(normalized) = normalize_schedule_time(quiet_hours_end_local) else {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "NOTIFICATIONS_SETTINGS_INVALID",
                "quiet_hours_end_local must be HH:MM",
            );
        };
        next_config.notifications.quiet_hours_end_local = normalized;
    }
    if let Err(err) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "NOTIFICATIONS_SETTINGS_INVALID",
            err.to_string(),
        );
    }
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    api_ok_response()
}

pub(crate) async fn add_notification_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<AddNotificationTargetPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let target = normalize_notification_payload(&payload);
    if let Err(msg) = validate_notification_target(&state, &target).await {
        return api_error_response(StatusCode::BAD_REQUEST, "NOTIFICATION_TARGET_INVALID", msg);
    }

    let mut next_config = state.config.read().await.clone();
    next_config.notifications.targets.push(target);

    if let Err(e) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "NOTIFICATION_TARGET_INVALID",
            e.to_string(),
        );
    }
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }

    match state.db.get_notification_targets().await {
        Ok(mut targets) => targets
            .pop()
            .map(|target| axum::Json(notification_target_response(target)).into_response())
            .unwrap_or_else(api_ok_response),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NOTIFICATIONS_LIST_FAILED",
            format!("Failed to load notification targets: {e}"),
        ),
    }
}

pub(crate) async fn delete_notification_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let target_index = match state.db.get_notification_targets().await {
        Ok(targets) => targets.iter().position(|target| target.id == id),
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "NOTIFICATIONS_LIST_FAILED",
                format!("Failed to load notification targets: {e}"),
            );
        }
    };
    let Some(target_index) = target_index else {
        return api_error_response(
            StatusCode::NOT_FOUND,
            "NOTIFICATION_TARGET_NOT_FOUND",
            "Notification target not found",
        );
    };

    let mut next_config = state.config.read().await.clone();
    if target_index >= next_config.notifications.targets.len() {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NOTIFICATION_CONFIG_OUT_OF_SYNC",
            "notification settings projection is out of sync with config",
        );
    }
    next_config.notifications.targets.remove(target_index);
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    api_ok_response()
}

pub(crate) async fn test_notification_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<AddNotificationTargetPayload>,
) -> impl IntoResponse {
    let mut target_config = normalize_notification_payload(&payload);
    // The targets GET masks secrets, and clients test the echoed target
    // verbatim — so a masked value here means "use the stored secret".
    // Resolve sentinels against the in-memory config target with the same
    // name and type before validating, or testing a saved target would
    // always fail (SEC-4). A masked secret is only restored when the
    // target's endpoint is unchanged, so a caller cannot have the stored
    // secret sent to an endpoint of its choosing (P2-68). Fresh targets
    // without masks pass through and validate as before.
    {
        let stored = state.config.read().await;
        if let Err(err) = crate::settings::restore_notification_target_from(
            &mut target_config,
            &stored.notifications.targets,
        ) {
            return masked_secret_error_response(&err);
        }
    }
    if let Err(msg) = validate_notification_target(&state, &target_config).await {
        return api_error_response(StatusCode::BAD_REQUEST, "NOTIFICATION_TARGET_INVALID", msg);
    }

    let target = crate::db::NotificationTarget {
        id: 0,
        name: target_config.name,
        target_type: target_config.target_type,
        config_json: target_config.config_json.to_string(),
        events: serde_json::to_string(&target_config.events).unwrap_or_else(|_| "[]".to_string()),
        enabled: target_config.enabled,
        created_at: chrono::Utc::now(),
    };

    match state.notification_manager.send_test(&target).await {
        Ok(_) => api_ok_response(),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "NOTIFICATION_TEST_FAILED",
            notification_test_failure_message(&e.to_string()),
        ),
    }
}

/// The test endpoint's failure message. Senders already strip request URLs
/// from HTTP errors; redacting as well keeps a token that some other error
/// text carries (a Telegram bot token in a URL path, a `token=` pair) out of
/// the response (P2-68).
pub(crate) fn notification_test_failure_message(error: &str) -> String {
    format!(
        "Test notification failed: {}",
        crate::redact::redact_secrets(error)
    )
}

// API token settings

#[derive(Deserialize)]
pub(crate) struct CreateApiTokenPayload {
    name: String,
    access_level: ApiTokenAccessLevel,
}

#[derive(Serialize)]
pub(crate) struct CreatedApiTokenResponse {
    token: crate::db::ApiToken,
    plaintext_token: String,
}

pub(crate) async fn list_api_tokens_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.db.list_api_tokens().await {
        Ok(tokens) => axum::Json(tokens).into_response(),
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "API_TOKENS_LIST_FAILED",
            format!("Failed to list API tokens: {err}"),
        ),
    }
}

pub(crate) async fn create_api_token_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<CreateApiTokenPayload>,
) -> impl IntoResponse {
    if payload.name.trim().is_empty() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "API_TOKEN_NAME_INVALID",
            "token name must not be empty",
        );
    }
    if payload.access_level == ApiTokenAccessLevel::Jellyfin {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "API_TOKEN_ACCESS_LEVEL_DISCONTINUED",
            "the Jellyfin plugin was discontinued in Alchemist 1.0, so jellyfin tokens can no longer be created",
        );
    }

    let plaintext_token = format!(
        "alc_tok_{}",
        rand::rng()
            .sample_iter(rand::distr::Alphanumeric)
            .take(48)
            .map(char::from)
            .collect::<String>()
    );

    match state
        .db
        .create_api_token(payload.name.trim(), &plaintext_token, payload.access_level)
        .await
    {
        Ok(token) => axum::Json(CreatedApiTokenResponse {
            token,
            plaintext_token,
        })
        .into_response(),
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "API_TOKEN_CREATE_FAILED",
            err.to_string(),
        ),
    }
}

pub(crate) async fn revoke_api_token_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    match state.db.revoke_api_token(id).await {
        Ok(_) => {
            // End any event stream the token still has open (P2-64).
            super::sse::recheck_open_event_streams(&state);
            api_ok_response()
        }
        Err(err) if super::is_row_not_found(&err) => api_error_response(
            StatusCode::NOT_FOUND,
            "API_TOKEN_NOT_FOUND",
            "API token not found",
        ),
        Err(err) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "API_TOKEN_REVOKE_FAILED",
            err.to_string(),
        ),
    }
}

// Schedule settings

pub(crate) async fn get_schedule_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    match state.db.get_schedule_windows().await {
        Ok(w) => axum::Json(serde_json::json!(w)).into_response(),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SCHEDULE_LIST_FAILED",
            e.to_string(),
        ),
    }
}

#[derive(Deserialize)]
pub(crate) struct AddSchedulePayload {
    start_time: String,
    end_time: String,
    days_of_week: Vec<i32>,
    enabled: bool,
}

pub(crate) async fn add_schedule_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<AddSchedulePayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    if payload.days_of_week.is_empty()
        || payload.days_of_week.iter().any(|day| *day < 0 || *day > 6)
    {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "SCHEDULE_INVALID",
            "days_of_week must include values 0-6",
        );
    }

    let start_time = match normalize_schedule_time(&payload.start_time) {
        Some(value) => value,
        None => {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "SCHEDULE_INVALID",
                "start_time must be HH:MM",
            );
        }
    };
    let end_time = match normalize_schedule_time(&payload.end_time) {
        Some(value) => value,
        None => {
            return api_error_response(
                StatusCode::BAD_REQUEST,
                "SCHEDULE_INVALID",
                "end_time must be HH:MM",
            );
        }
    };

    let mut next_config = state.config.read().await.clone();
    next_config
        .schedule
        .windows
        .push(crate::config::ScheduleWindowConfig {
            start_time: start_time.clone(),
            end_time: end_time.clone(),
            days_of_week: payload.days_of_week.clone(),
            enabled: payload.enabled,
        });

    if let Err(e) = next_config.validate() {
        return api_error_response(StatusCode::BAD_REQUEST, "SCHEDULE_INVALID", e.to_string());
    }
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    state.scheduler.trigger();

    match state.db.get_schedule_windows().await {
        Ok(mut windows) => windows
            .pop()
            .map(|window| axum::Json(serde_json::json!(window)).into_response())
            .unwrap_or_else(api_ok_response),
        Err(e) => api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SCHEDULE_LIST_FAILED",
            e.to_string(),
        ),
    }
}

pub(crate) async fn delete_schedule_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let window_index = match state.db.get_schedule_windows().await {
        Ok(windows) => windows.iter().position(|window| window.id == id),
        Err(e) => {
            return api_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SCHEDULE_LIST_FAILED",
                e.to_string(),
            );
        }
    };
    let Some(window_index) = window_index else {
        return api_error_response(
            StatusCode::NOT_FOUND,
            "SCHEDULE_WINDOW_NOT_FOUND",
            "Schedule window not found",
        );
    };

    let mut next_config = state.config.read().await.clone();
    if window_index >= next_config.schedule.windows.len() {
        return api_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SCHEDULE_CONFIG_OUT_OF_SYNC",
            "schedule settings projection is out of sync with config",
        );
    }
    next_config.schedule.windows.remove(window_index);
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    state.scheduler.trigger();
    api_ok_response()
}

// File settings

pub(crate) async fn get_file_settings_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    axum::Json(serde_json::json!({
        "id": 1,
        "delete_source": config.files.delete_source,
        "output_extension": config.files.output_extension,
        "output_suffix": config.files.output_suffix,
        "replace_strategy": config.files.replace_strategy,
        "output_root": config.files.output_root,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct UpdateFileSettingsPayload {
    delete_source: bool,
    output_extension: String,
    output_suffix: String,
    replace_strategy: String,
    #[serde(default)]
    output_root: Option<String>,
}

pub(crate) async fn update_file_settings_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<UpdateFileSettingsPayload>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    if has_path_separator(&payload.output_extension) || has_path_separator(&payload.output_suffix) {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "FILE_SETTINGS_INVALID",
            "output_extension and output_suffix must not contain path separators",
        );
    }

    let output_root =
        match normalize_optional_directory(payload.output_root.as_deref(), "output_root") {
            Ok(value) => value,
            Err(msg) => {
                return api_error_response(StatusCode::BAD_REQUEST, "FILE_SETTINGS_INVALID", msg);
            }
        };

    let mut next_config = state.config.read().await.clone();
    next_config.files.delete_source = payload.delete_source;
    next_config.files.output_extension = payload.output_extension.clone();
    next_config.files.output_suffix = payload.output_suffix.clone();
    next_config.files.replace_strategy = payload.replace_strategy.clone();
    next_config.files.output_root = output_root.clone();

    if let Err(e) = next_config.validate() {
        return api_error_response(
            StatusCode::BAD_REQUEST,
            "FILE_SETTINGS_INVALID",
            e.to_string(),
        );
    }
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    axum::Json(serde_json::json!({
        "id": 1,
        "delete_source": payload.delete_source,
        "output_extension": payload.output_extension,
        "output_suffix": payload.output_suffix,
        "replace_strategy": payload.replace_strategy,
        "output_root": output_root,
    }))
    .into_response()
}

// UI Preferences

#[derive(Deserialize, Serialize)]
pub(crate) struct UiPreferences {
    active_theme_id: Option<String>,
}

pub(crate) async fn get_preferences_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let config = state.config.read().await;
    axum::Json(UiPreferences {
        active_theme_id: config.appearance.active_theme_id.clone(),
    })
    .into_response()
}

pub(crate) async fn update_preferences_handler(
    State(state): State<Arc<AppState>>,
    axum::Json(payload): axum::Json<UiPreferences>,
) -> impl IntoResponse {
    let _config_guard = state.config_update_lock.lock().await;
    let mut next_config = state.config.read().await.clone();
    next_config.appearance.active_theme_id = payload.active_theme_id;
    if let Err(response) = save_config_or_response(&state, &next_config).await {
        return *response;
    }
    {
        let mut config = state.config.write().await;
        *config = next_config;
    }
    api_ok_response()
}

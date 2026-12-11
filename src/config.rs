use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Config {
    #[serde(default)]
    pub appearance: AppearanceConfig,
    #[serde(default)]
    pub updates: UpdatesConfig,
    pub transcode: TranscodeConfig,
    pub hardware: HardwareConfig,
    pub scanner: ScannerConfig,
    #[serde(default)]
    pub notifications: NotificationsConfig,
    #[serde(default)]
    pub files: FileSettingsConfig,
    #[serde(default)]
    pub schedule: ScheduleConfig,
    #[serde(default)]
    pub quality: QualityConfig,
    #[serde(default)]
    pub system: SystemConfig,
    #[serde(default)]
    pub integrations: IntegrationsConfig,
    #[serde(default)]
    pub mcp: McpConfig,
}

/// The Model Context Protocol endpoint (`POST /api/mcp`) the server offers to
/// AI agents. Reading is always available to API tokens; changing anything is
/// opt-in.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct McpConfig {
    /// Offer tools that change state (queue files, cancel or retry jobs,
    /// pause/resume the engine, start a scan, change transcode settings) to
    /// full-access API tokens. Off by default: agents can only read.
    #[serde(default)]
    pub allow_writes: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct AppearanceConfig {
    #[serde(default)]
    pub active_theme_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Rc,
    Nightly,
}

impl UpdateChannel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Rc => "rc",
            Self::Nightly => "nightly",
        }
    }
}

impl std::fmt::Display for UpdateChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdatesConfig {
    #[serde(default)]
    pub channel: UpdateChannel,
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default = "default_update_check_interval_hours")]
    pub check_interval_hours: u32,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum QualityProfile {
    Quality,
    #[default]
    Balanced,
    Speed,
}

impl QualityProfile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Speed => "speed",
        }
    }
}

impl std::fmt::Display for QualityProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl QualityProfile {
    /// Get FFmpeg preset/CRF values for CPU encoding (libsvtav1)
    pub fn cpu_params(&self) -> (&'static str, &'static str) {
        match self {
            Self::Quality => ("4", "24"),
            Self::Balanced => ("8", "28"),
            Self::Speed => ("12", "32"),
        }
    }

    /// Get FFmpeg quality value for Intel QSV
    pub fn qsv_quality(&self) -> &'static str {
        match self {
            Self::Quality => "20",
            Self::Balanced => "25",
            Self::Speed => "30",
        }
    }

    /// Get FFmpeg -global_quality for VAAPI (ICQ/QP, 1-51, lower is better)
    pub fn vaapi_quality(&self) -> &'static str {
        match self {
            Self::Quality => "22",
            Self::Balanced => "26",
            Self::Speed => "30",
        }
    }

    /// Get FFmpeg preset for NVIDIA NVENC
    pub fn nvenc_preset(&self) -> &'static str {
        match self {
            Self::Quality => "p7",
            Self::Balanced => "p4",
            Self::Speed => "p1",
        }
    }

    /// Get FFmpeg quality value for Apple VideoToolbox (-q:v 1-100, lower is better)
    pub fn videotoolbox_quality(&self) -> &'static str {
        match self {
            Self::Quality => "24",
            Self::Balanced => "28",
            Self::Speed => "32",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum CpuPreset {
    Slow,
    #[default]
    Medium,
    Fast,
    Faster,
}

impl CpuPreset {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Slow => "slow",
            Self::Medium => "medium",
            Self::Fast => "fast",
            Self::Faster => "faster",
        }
    }

    pub fn params(&self) -> (&'static str, &'static str) {
        match self {
            Self::Slow => ("4", "28"),
            Self::Medium => ("8", "32"),
            Self::Fast => ("12", "35"),
            Self::Faster => ("13", "38"),
        }
    }
}

impl std::fmt::Display for CpuPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Output codec selection
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OutputCodec {
    #[default]
    Av1,
    Hevc,
    H264,
}

impl OutputCodec {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::Hevc => "hevc",
            Self::H264 => "h264",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    #[default]
    Copy,
    Aac,
    AacStereo,
}

impl AudioMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Aac => "aac",
            Self::AacStereo => "aac_stereo",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum HdrMode {
    #[default]
    Preserve,
    Tonemap,
}

impl HdrMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Preserve => "preserve",
            Self::Tonemap => "tonemap",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum TonemapAlgorithm {
    #[default]
    Hable,
    Mobius,
    Reinhard,
    Clip,
}

impl TonemapAlgorithm {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Hable => "hable",
            Self::Mobius => "mobius",
            Self::Reinhard => "reinhard",
            Self::Clip => "clip",
        }
    }
}

/// Subtitle handling mode
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleMode {
    #[default]
    Copy,
    Burn,
    Extract,
    None,
}

impl SubtitleMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Burn => "burn",
            Self::Extract => "extract",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum EngineMode {
    Background,
    #[default]
    Balanced,
    Throughput,
}

impl EngineMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Balanced => "balanced",
            Self::Throughput => "throughput",
        }
    }

    /// Compute the appropriate concurrent job count for this
    /// mode given the number of logical CPU cores available.
    /// Returns 0 to signal "use the stored manual override".
    #[allow(clippy::manual_clamp)]
    pub fn concurrent_jobs_for_cpu_count(&self, cpu_count: usize) -> usize {
        match self {
            // Background: always 1 job, minimal impact
            Self::Background => 1,
            // Balanced: half the cores, minimum 1, maximum 4
            Self::Balanced => (cpu_count / 2).max(1).min(4),
            // Throughput: half the cores uncapped, minimum 1
            Self::Throughput => (cpu_count / 2).max(1),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ScannerConfig {
    pub directories: Vec<String>,
    #[serde(default)]
    pub watch_enabled: bool,
    #[serde(default)]
    pub extra_watch_dirs: Vec<WatchDirConfig>,
    /// PERF-3 opt-in: when true, the scanner may skip recursing into
    /// directories whose mtime hasn't advanced past `last_scanned_at`.
    /// Off by default — only safe on filesystems that propagate child
    /// changes to parent dir mtime (ext4, APFS, NTFS local). NFS/SMB
    /// and some snapshot CoW filesystems lie about parent mtimes, so
    /// the safe-incremental probe-cache shortcut handles them instead.
    #[serde(default)]
    pub aggressive_directory_pruning: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct WatchDirConfig {
    pub path: String,
    #[serde(default = "default_true")]
    pub is_recursive: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TranscodeConfig {
    pub size_reduction_threshold: f64, // e.g., 0.3 for 30%
    pub min_bpp_threshold: f64,        // e.g., 0.1
    pub min_file_size_mb: u64,         // e.g., 50
    pub concurrent_jobs: usize,
    #[serde(default)]
    pub threads: usize, // 0 = auto
    #[serde(default)]
    pub quality_profile: QualityProfile,
    #[serde(default)]
    pub output_codec: OutputCodec,
    #[serde(default = "default_allow_fallback")]
    pub allow_fallback: bool,
    #[serde(default)]
    pub hdr_mode: HdrMode,
    #[serde(default)]
    pub tonemap_algorithm: TonemapAlgorithm,
    #[serde(default = "default_tonemap_peak")]
    pub tonemap_peak: f32,
    #[serde(default = "default_tonemap_desat")]
    pub tonemap_desat: f32,
    #[serde(default)]
    pub subtitle_mode: SubtitleMode,
    #[serde(default)]
    pub stream_rules: StreamRules,
    #[serde(default)]
    pub vmaf_min_score: Option<f64>,
    /// Skip sources taller than this many pixels (e.g. 1200 leaves 4K alone).
    /// 0 disables the limit.
    #[serde(default)]
    pub max_source_height: u32,
    /// What to do with lossless audio tracks.
    #[serde(default)]
    pub lossless_audio: LosslessAudioMode,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct StreamRules {
    /// Strip audio tracks whose title contains any of these
    /// strings (case-insensitive). Common use: ["commentary",
    /// "director"].
    #[serde(default)]
    pub strip_audio_by_title: Vec<String>,

    /// If non-empty, keep ONLY audio tracks whose language tag
    /// matches one of these ISO 639-2 codes (e.g. ["eng", "jpn"]).
    /// Tracks with no language tag are always kept.
    /// If empty, all languages are kept (default).
    #[serde(default)]
    pub keep_audio_languages: Vec<String>,

    /// If true, strip all audio tracks except the one marked
    /// default by the source file. Overridden by
    /// keep_audio_languages if both are set.
    #[serde(default)]
    pub keep_only_default_audio: bool,

    /// With `keep_audio_languages` set, also keep the audio of the title's
    /// original language, as reported by Radarr/Sonarr (see
    /// `[integrations]`). When the original language is unknown, every audio
    /// language is kept so nothing is dropped on a guess.
    #[serde(default)]
    pub keep_original_language: bool,

    /// If non-empty, keep ONLY subtitle tracks whose language tag matches one
    /// of these ISO 639-2 codes. Untagged and (with `keep_forced_subtitles`)
    /// forced tracks are always kept. Empty keeps every subtitle (default).
    #[serde(default)]
    pub keep_subtitle_languages: Vec<String>,

    /// Keep forced subtitle tracks regardless of language. Only applies when
    /// `keep_subtitle_languages` is set.
    #[serde(default = "default_true")]
    pub keep_forced_subtitles: bool,
}

impl Default for StreamRules {
    fn default() -> Self {
        Self {
            strip_audio_by_title: Vec::new(),
            keep_audio_languages: Vec::new(),
            keep_only_default_audio: false,
            keep_original_language: false,
            keep_subtitle_languages: Vec::new(),
            keep_forced_subtitles: true,
        }
    }
}

/// Lossless audio (TrueHD, DTS-HD MA, FLAC, PCM) re-encoding.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LosslessAudioMode {
    /// Re-encode lossless tracks to Opus at the same channel count (MKV only).
    #[default]
    Opus,
    /// Copy lossless tracks untouched.
    Copy,
}

/// Radarr/Sonarr connections. Used to learn a title's original language and
/// to tell them to rescan a folder after Alchemist replaces a file.
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct IntegrationsConfig {
    #[serde(default)]
    pub radarr: Option<ArrConnection>,
    #[serde(default)]
    pub sonarr: Option<ArrConnection>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ArrConnection {
    /// Base URL as Alchemist reaches it, e.g. "http://radarr:7878".
    pub url: String,
    pub api_key: String,
    /// The library root as Radarr/Sonarr see it, when it differs from
    /// Alchemist's view (e.g. "/movies" vs "/media/movies").
    #[serde(default)]
    pub remote_root: Option<String>,
    /// The same root as Alchemist sees it.
    #[serde(default)]
    pub local_root: Option<String>,
}

// Removed default_quality_profile helper as Default trait on enum handles it now.

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct HardwareConfig {
    pub preferred_vendor: Option<String>,
    pub device_path: Option<String>,
    pub allow_cpu_fallback: bool,
    #[serde(default)]
    pub cpu_preset: CpuPreset,
    #[serde(default = "default_allow_cpu_encoding")]
    pub allow_cpu_encoding: bool,
    /// Extra jobs encoded on the CPU alongside the GPU's jobs (the "CPU lane").
    /// 0 turns it off. Needs `allow_cpu_encoding`.
    #[serde(default)]
    pub cpu_lane_jobs: usize,
    /// SVT-AV1 preset for CPU-lane jobs (lower is slower and smaller).
    #[serde(default = "default_cpu_lane_preset")]
    pub cpu_lane_preset: u8,
    /// CRF for CPU-lane jobs. Unset follows the quality profile (Quality 20,
    /// Balanced 24, Speed 28), matched to the VAAPI levels on an Arc A380.
    #[serde(default)]
    pub cpu_lane_crf: Option<u8>,
}

fn default_cpu_lane_preset() -> u8 {
    8
}

// Removed default_cpu_preset helper as Default trait on enum handles it now.

fn default_allow_cpu_encoding() -> bool {
    true
}

pub(crate) fn default_allow_fallback() -> bool {
    true
}

pub(crate) fn default_tonemap_peak() -> f32 {
    // HDR10 content is typically mastered at 1000 nits. Using 100 (SDR level)
    // causes severe over-compression of highlights during tone-mapping.
    1000.0
}

pub(crate) fn default_tonemap_desat() -> f32 {
    0.2
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NotificationsConfig {
    pub enabled: bool,
    #[serde(default)]
    pub allow_local_notifications: bool,
    #[serde(default)]
    pub targets: Vec<NotificationTargetConfig>,
    #[serde(default = "default_daily_summary_time_local")]
    pub daily_summary_time_local: String,
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub discord_webhook: Option<String>,
    #[serde(default)]
    pub notify_on_complete: bool,
    #[serde(default)]
    pub notify_on_failure: bool,
    #[serde(default)]
    pub quiet_hours_enabled: bool,
    #[serde(default = "default_quiet_hours_start")]
    pub quiet_hours_start_local: String,
    #[serde(default = "default_quiet_hours_end")]
    pub quiet_hours_end_local: String,
}

fn default_quiet_hours_start() -> String {
    "22:00".to_string()
}

fn default_quiet_hours_end() -> String {
    "08:00".to_string()
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct NotificationTargetConfig {
    pub name: String,
    pub target_type: String,
    #[serde(default)]
    pub config_json: JsonValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_local_notifications: false,
            targets: Vec::new(),
            daily_summary_time_local: default_daily_summary_time_local(),
            webhook_url: None,
            discord_webhook: None,
            notify_on_complete: false,
            notify_on_failure: false,
            quiet_hours_enabled: false,
            quiet_hours_start_local: default_quiet_hours_start(),
            quiet_hours_end_local: default_quiet_hours_end(),
        }
    }
}

fn default_daily_summary_time_local() -> String {
    "09:00".to_string()
}

pub const NOTIFICATION_EVENT_ENCODE_QUEUED: &str = "encode.queued";
pub const NOTIFICATION_EVENT_ENCODE_STARTED: &str = "encode.started";
pub const NOTIFICATION_EVENT_ENCODE_COMPLETED: &str = "encode.completed";
pub const NOTIFICATION_EVENT_ENCODE_FAILED: &str = "encode.failed";
pub const NOTIFICATION_EVENT_SCAN_COMPLETED: &str = "scan.completed";
pub const NOTIFICATION_EVENT_ENGINE_IDLE: &str = "engine.idle";
pub const NOTIFICATION_EVENT_DISK_SPACE_LOW: &str = "disk.space_low";
pub const NOTIFICATION_EVENT_DAILY_SUMMARY: &str = "daily.summary";

pub const NOTIFICATION_EVENTS: [&str; 8] = [
    NOTIFICATION_EVENT_ENCODE_QUEUED,
    NOTIFICATION_EVENT_ENCODE_STARTED,
    NOTIFICATION_EVENT_ENCODE_COMPLETED,
    NOTIFICATION_EVENT_ENCODE_FAILED,
    NOTIFICATION_EVENT_SCAN_COMPLETED,
    NOTIFICATION_EVENT_ENGINE_IDLE,
    NOTIFICATION_EVENT_DISK_SPACE_LOW,
    NOTIFICATION_EVENT_DAILY_SUMMARY,
];

fn normalize_notification_event(event: &str) -> Option<&'static str> {
    match event.trim() {
        "queued" | "encode.queued" => Some(NOTIFICATION_EVENT_ENCODE_QUEUED),
        "encoding" | "remuxing" | "encode.started" => Some(NOTIFICATION_EVENT_ENCODE_STARTED),
        "completed" | "encode.completed" => Some(NOTIFICATION_EVENT_ENCODE_COMPLETED),
        "failed" | "encode.failed" => Some(NOTIFICATION_EVENT_ENCODE_FAILED),
        "scan.completed" => Some(NOTIFICATION_EVENT_SCAN_COMPLETED),
        "engine.idle" => Some(NOTIFICATION_EVENT_ENGINE_IDLE),
        "disk.space_low" => Some(NOTIFICATION_EVENT_DISK_SPACE_LOW),
        "daily.summary" => Some(NOTIFICATION_EVENT_DAILY_SUMMARY),
        _ => None,
    }
}

pub fn normalize_notification_events(events: &[String]) -> Vec<String> {
    let mut normalized = Vec::new();
    for event in events {
        if let Some(value) = normalize_notification_event(event)
            && !normalized.iter().any(|candidate| candidate == value)
        {
            normalized.push(value.to_string());
        }
    }
    normalized
}

fn config_json_string(config_json: &JsonValue, key: &str) -> Option<String> {
    config_json
        .get(key)
        .and_then(JsonValue::as_str)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

impl NotificationTargetConfig {
    pub fn migrate_legacy_shape(&mut self) {
        self.target_type = match self.target_type.as_str() {
            "discord" => "discord_webhook".to_string(),
            other => other.to_string(),
        };

        if !self.config_json.is_object() {
            self.config_json = JsonValue::Object(JsonMap::new());
        }

        let mut config_map = self
            .config_json
            .as_object()
            .cloned()
            .unwrap_or_else(JsonMap::new);

        match self.target_type.as_str() {
            "discord_webhook" => {
                if let Some(endpoint_url) = self.endpoint_url.clone() {
                    config_map
                        .entry("webhook_url".to_string())
                        .or_insert_with(|| JsonValue::String(endpoint_url));
                }
            }
            "gotify" => {
                if let Some(endpoint_url) = self.endpoint_url.clone() {
                    config_map
                        .entry("server_url".to_string())
                        .or_insert_with(|| JsonValue::String(endpoint_url));
                }
                if let Some(auth_token) = self.auth_token.clone() {
                    config_map
                        .entry("app_token".to_string())
                        .or_insert_with(|| JsonValue::String(auth_token));
                }
            }
            "webhook" => {
                if let Some(endpoint_url) = self.endpoint_url.clone() {
                    config_map
                        .entry("url".to_string())
                        .or_insert_with(|| JsonValue::String(endpoint_url));
                }
                if let Some(auth_token) = self.auth_token.clone() {
                    config_map
                        .entry("auth_token".to_string())
                        .or_insert_with(|| JsonValue::String(auth_token));
                }
            }
            _ => {}
        }

        self.config_json = JsonValue::Object(config_map);
        self.events = normalize_notification_events(&self.events);
    }

    pub fn canonicalize_for_save(&mut self) {
        self.endpoint_url = None;
        self.auth_token = None;
        self.events = normalize_notification_events(&self.events);
        if !self.config_json.is_object() {
            self.config_json = JsonValue::Object(JsonMap::new());
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            anyhow::bail!("notification target name must not be empty");
        }

        if !self.config_json.is_object() {
            anyhow::bail!("notification target config_json must be an object");
        }

        if self.events.is_empty() {
            anyhow::bail!("notification target events must not be empty");
        }

        for event in &self.events {
            if normalize_notification_event(event).is_none() {
                anyhow::bail!("unsupported notification event '{}'", event);
            }
        }

        match self.target_type.as_str() {
            "discord_webhook" => {
                if config_json_string(&self.config_json, "webhook_url").is_none() {
                    anyhow::bail!("discord_webhook target requires config_json.webhook_url");
                }
            }
            "discord_bot" => {
                if config_json_string(&self.config_json, "bot_token").is_none() {
                    anyhow::bail!("discord_bot target requires config_json.bot_token");
                }
                if config_json_string(&self.config_json, "channel_id").is_none() {
                    anyhow::bail!("discord_bot target requires config_json.channel_id");
                }
            }
            "gotify" => {
                if config_json_string(&self.config_json, "server_url").is_none() {
                    anyhow::bail!("gotify target requires config_json.server_url");
                }
                if config_json_string(&self.config_json, "app_token").is_none() {
                    anyhow::bail!("gotify target requires config_json.app_token");
                }
            }
            "ntfy" => {
                if config_json_string(&self.config_json, "server_url").is_none() {
                    anyhow::bail!("ntfy target requires config_json.server_url");
                }
                if config_json_string(&self.config_json, "topic").is_none() {
                    anyhow::bail!("ntfy target requires config_json.topic");
                }
            }
            "webhook" => {
                if config_json_string(&self.config_json, "url").is_none() {
                    anyhow::bail!("webhook target requires config_json.url");
                }
            }
            "telegram" => {
                if config_json_string(&self.config_json, "bot_token").is_none() {
                    anyhow::bail!("telegram target requires config_json.bot_token");
                }
                if config_json_string(&self.config_json, "chat_id").is_none() {
                    anyhow::bail!("telegram target requires config_json.chat_id");
                }
            }
            "email" => {
                if config_json_string(&self.config_json, "smtp_host").is_none() {
                    anyhow::bail!("email target requires config_json.smtp_host");
                }
                if config_json_string(&self.config_json, "from_address").is_none() {
                    anyhow::bail!("email target requires config_json.from_address");
                }
                if self
                    .config_json
                    .get("to_addresses")
                    .and_then(JsonValue::as_array)
                    .map(|values| !values.is_empty())
                    != Some(true)
                {
                    anyhow::bail!("email target requires non-empty config_json.to_addresses");
                }
            }
            other => anyhow::bail!("unsupported notification target type '{}'", other),
        }

        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FileSettingsConfig {
    pub delete_source: bool,
    pub output_extension: String,
    pub output_suffix: String,
    pub replace_strategy: String,
    #[serde(default)]
    pub output_root: Option<String>,
    /// Folder for resume segments while a job encodes (ideally a fast local
    /// disk). Unset keeps them in a hidden folder next to the output, which on
    /// a busy hard drive means extra seeking and three extra passes per file.
    #[serde(default)]
    pub scratch_dir: Option<String>,
}

impl Default for FileSettingsConfig {
    fn default() -> Self {
        Self {
            delete_source: false,
            output_extension: "mkv".to_string(),
            output_suffix: "-alchemist".to_string(),
            replace_strategy: "keep".to_string(),
            output_root: None,
            scratch_dir: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct ScheduleConfig {
    #[serde(default)]
    pub windows: Vec<ScheduleWindowConfig>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ScheduleWindowConfig {
    pub start_time: String,
    pub end_time: String,
    #[serde(default)]
    pub days_of_week: Vec<i32>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl ScheduleWindowConfig {
    pub fn validate(&self) -> Result<()> {
        validate_schedule_time(&self.start_time)?;
        validate_schedule_time(&self.end_time)?;
        let window_start = schedule_time_minutes(&self.start_time)?;
        let window_end = schedule_time_minutes(&self.end_time)?;
        if window_start == window_end {
            anyhow::bail!("schedule window start and end must differ");
        }
        if self.days_of_week.is_empty()
            || self.days_of_week.iter().any(|day| !(0..=6).contains(day))
        {
            anyhow::bail!("schedule.windows days_of_week must contain values 0-6");
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct QualityConfig {
    pub enable_vmaf: bool,
    pub min_vmaf_score: f64,
    pub revert_on_low_quality: bool,
}

impl Default for QualityConfig {
    fn default() -> Self {
        Self {
            enable_vmaf: false,
            min_vmaf_score: 90.0,
            revert_on_low_quality: true,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SystemConfig {
    #[serde(default = "default_poll_interval")]
    pub monitoring_poll_interval: f64,
    #[serde(default = "default_conversion_upload_limit_gb")]
    pub conversion_upload_limit_gb: u32,
    #[serde(default = "default_conversion_download_retention_hours")]
    pub conversion_download_retention_hours: u32,
    /// Minimum free space (GiB) required on a job's output filesystem before
    /// the engine starts it. When free space falls below this, the engine
    /// holds queued jobs (they stay queued and retry) instead of starting an
    /// encode that could fail by filling the disk mid-run. Set to 0 to disable
    /// the guardrail. Fails open: if free space cannot be determined for a
    /// path, the job is allowed to proceed. (AUTO-3)
    #[serde(default = "default_min_free_space_gb")]
    pub min_free_space_gb: u32,
    #[serde(default = "default_log_retention_days")]
    pub log_retention_days: Option<u32>,
    #[serde(default)]
    pub metrics_enabled: bool,
    #[serde(default)]
    pub engine_mode: EngineMode,
    /// Whether the background processing engine starts paused when the
    /// server boots, waiting for an explicit user action before it will
    /// pick up any jobs. Defaults to `true` so existing configs keep
    /// today's behaviour unchanged; set to `false` to have the engine
    /// start running immediately, with no separate API call needed.
    #[serde(default = "default_true")]
    pub start_paused: bool,
    /// Send `Strict-Transport-Security: max-age=31536000` (only enable if
    /// running behind HTTPS: browsers then refuse plain HTTP to this host
    /// for a year). Does not mark the session cookie `Secure`; that is
    /// `ALCHEMIST_COOKIE_SECURE`.
    #[serde(default)]
    pub https_only: bool,
    /// Reverse proxy IPs (e.g. "172.18.0.2") whose X-Forwarded-For /
    /// X-Real-IP headers are trusted. When non-empty, requests from these
    /// IPs (and loopback) are attributed to the client the headers name.
    /// Empty (the default): forwarding headers are ignored and the TCP peer
    /// is treated as the client, so behind a reverse proxy all clients share
    /// the proxy's rate-limit bucket, and the setup page and `/metrics`
    /// refuse requests that carry forwarding headers. Behind a reverse proxy,
    /// list the proxy's IP here.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    #[serde(default)]
    pub arr_path_translations: Vec<ArrPathTranslation>,
    #[serde(default)]
    pub ui_theme: Option<String>,
    #[serde(default)]
    pub log_format: LogFormat,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

impl LogFormat {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "text" | "compact" => Some(LogFormat::Text),
            "json" => Some(LogFormat::Json),
            _ => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ArrPathTranslation {
    pub from: String,
    pub to: String,
}

fn default_true() -> bool {
    true
}

fn default_min_free_space_gb() -> u32 {
    10
}

fn default_conversion_upload_limit_gb() -> u32 {
    8
}

fn default_conversion_download_retention_hours() -> u32 {
    1
}

fn default_poll_interval() -> f64 {
    2.0
}

fn default_log_retention_days() -> Option<u32> {
    Some(30)
}

fn default_update_check_interval_hours() -> u32 {
    24
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::Stable,
            auto_check: true,
            check_interval_hours: default_update_check_interval_hours(),
        }
    }
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            monitoring_poll_interval: default_poll_interval(),
            conversion_upload_limit_gb: default_conversion_upload_limit_gb(),
            conversion_download_retention_hours: default_conversion_download_retention_hours(),
            min_free_space_gb: default_min_free_space_gb(),
            log_retention_days: default_log_retention_days(),
            metrics_enabled: false,
            engine_mode: EngineMode::default(),
            start_paused: default_true(),
            https_only: false,
            trusted_proxies: Vec::new(),
            arr_path_translations: Vec::new(),
            ui_theme: None,
            log_format: LogFormat::default(),
        }
    }
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct BuiltInLibraryProfile {
    pub id: i64,
    pub name: &'static str,
    pub preset: &'static str,
    pub codec: OutputCodec,
    pub quality_profile: QualityProfile,
    pub hdr_mode: HdrMode,
    pub audio_mode: AudioMode,
    pub crf_override: Option<i32>,
    pub notes: Option<&'static str>,
}

pub const PRESET_SPACE_SAVER: BuiltInLibraryProfile = BuiltInLibraryProfile {
    id: 1,
    name: "Space Saver",
    preset: "space_saver",
    codec: OutputCodec::Av1,
    quality_profile: QualityProfile::Speed,
    hdr_mode: HdrMode::Tonemap,
    audio_mode: AudioMode::Aac,
    crf_override: None,
    notes: Some("Optimized for aggressive size reduction."),
};

pub const PRESET_QUALITY_FIRST: BuiltInLibraryProfile = BuiltInLibraryProfile {
    id: 2,
    name: "Quality First",
    preset: "quality_first",
    codec: OutputCodec::Hevc,
    quality_profile: QualityProfile::Quality,
    hdr_mode: HdrMode::Preserve,
    audio_mode: AudioMode::Copy,
    crf_override: None,
    notes: Some("Prioritizes fidelity over maximum compression."),
};

pub const PRESET_BALANCED: BuiltInLibraryProfile = BuiltInLibraryProfile {
    id: 3,
    name: "Balanced",
    preset: "balanced",
    codec: OutputCodec::Av1,
    quality_profile: QualityProfile::Balanced,
    hdr_mode: HdrMode::Preserve,
    audio_mode: AudioMode::Copy,
    crf_override: None,
    notes: Some("Balanced compression and playback quality."),
};

pub const PRESET_STREAMING: BuiltInLibraryProfile = BuiltInLibraryProfile {
    id: 4,
    name: "Streaming",
    preset: "streaming",
    codec: OutputCodec::H264,
    quality_profile: QualityProfile::Balanced,
    hdr_mode: HdrMode::Tonemap,
    audio_mode: AudioMode::AacStereo,
    crf_override: None,
    notes: Some("Maximizes compatibility for streaming clients."),
};

pub const BUILT_IN_LIBRARY_PROFILES: [BuiltInLibraryProfile; 4] = [
    PRESET_SPACE_SAVER,
    PRESET_QUALITY_FIRST,
    PRESET_BALANCED,
    PRESET_STREAMING,
];

impl Default for Config {
    fn default() -> Self {
        Self {
            appearance: AppearanceConfig::default(),
            updates: UpdatesConfig::default(),
            transcode: TranscodeConfig {
                size_reduction_threshold: 0.3,
                min_bpp_threshold: 0.1,
                min_file_size_mb: 50,
                concurrent_jobs: 1,
                threads: 0,
                quality_profile: QualityProfile::Balanced,
                output_codec: OutputCodec::Av1,
                allow_fallback: default_allow_fallback(),
                hdr_mode: HdrMode::Preserve,
                tonemap_algorithm: TonemapAlgorithm::Hable,
                tonemap_peak: default_tonemap_peak(),
                tonemap_desat: default_tonemap_desat(),
                subtitle_mode: SubtitleMode::Copy,
                stream_rules: StreamRules::default(),
                vmaf_min_score: None,
                max_source_height: 0,
                lossless_audio: LosslessAudioMode::Opus,
            },
            hardware: HardwareConfig {
                preferred_vendor: None,
                device_path: None,
                allow_cpu_fallback: true,
                cpu_preset: CpuPreset::Medium,
                allow_cpu_encoding: true,
                cpu_lane_jobs: 0,
                cpu_lane_preset: 8,
                cpu_lane_crf: None,
            },
            scanner: ScannerConfig {
                directories: Vec::new(),
                watch_enabled: false,
                extra_watch_dirs: Vec::new(),
                aggressive_directory_pruning: false,
            },
            notifications: NotificationsConfig::default(),
            files: FileSettingsConfig::default(),
            schedule: ScheduleConfig::default(),
            quality: QualityConfig::default(),
            system: SystemConfig {
                monitoring_poll_interval: default_poll_interval(),
                conversion_upload_limit_gb: default_conversion_upload_limit_gb(),
                conversion_download_retention_hours: default_conversion_download_retention_hours(),
                min_free_space_gb: default_min_free_space_gb(),
                log_retention_days: default_log_retention_days(),
                metrics_enabled: false,
                engine_mode: EngineMode::default(),
                start_paused: default_true(),
                https_only: false,
                trusted_proxies: Vec::new(),
                arr_path_translations: Vec::new(),
                ui_theme: None,
                log_format: LogFormat::default(),
            },
            integrations: IntegrationsConfig::default(),
            mcp: McpConfig::default(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path)?;
        let mut config: Config = toml::from_str(&content)?;
        config.migrate_legacy_notifications();
        config.apply_env_overrides();
        config.validate()?;
        Ok(config)
    }

    /// Validate configuration values
    pub fn validate(&self) -> Result<()> {
        // Enums automatically handle valid values via Serde,
        // so we don't need manual string checks for presets/profiles anymore.

        // Validate system monitoring poll interval
        if self.system.monitoring_poll_interval < 0.5 || self.system.monitoring_poll_interval > 10.0
        {
            anyhow::bail!(
                "monitoring_poll_interval must be between 0.5 and 10.0 seconds, got {}",
                self.system.monitoring_poll_interval
            );
        }

        if self.system.conversion_upload_limit_gb == 0 {
            anyhow::bail!("conversion_upload_limit_gb must be >= 1");
        }

        if !(1..=24).contains(&self.system.conversion_download_retention_hours) {
            anyhow::bail!(
                "conversion_download_retention_hours must be between 1 and 24, got {}",
                self.system.conversion_download_retention_hours
            );
        }
        if self.updates.check_interval_hours == 0 || self.updates.check_interval_hours > 168 {
            anyhow::bail!(
                "updates.check_interval_hours must be between 1 and 168, got {}",
                self.updates.check_interval_hours
            );
        }
        for translation in &self.system.arr_path_translations {
            if translation.from.trim().is_empty() {
                anyhow::bail!("system.arr_path_translations[].from must not be empty");
            }
            if translation.to.trim().is_empty() {
                anyhow::bail!("system.arr_path_translations[].to must not be empty");
            }
            if translation.from.contains('\0') || translation.to.contains('\0') {
                anyhow::bail!("system.arr_path_translations entries must not contain null bytes");
            }
        }

        // Validate thresholds
        if self.transcode.size_reduction_threshold < 0.0
            || self.transcode.size_reduction_threshold > 1.0
        {
            anyhow::bail!(
                "size_reduction_threshold must be between 0.0 and 1.0, got {}",
                self.transcode.size_reduction_threshold
            );
        }

        if self.transcode.min_bpp_threshold < 0.0 {
            anyhow::bail!(
                "min_bpp_threshold must be >= 0.0, got {}",
                self.transcode.min_bpp_threshold
            );
        }

        if self.transcode.concurrent_jobs == 0 {
            anyhow::bail!("concurrent_jobs must be >= 1");
        }

        if self.transcode.tonemap_peak < 50.0 || self.transcode.tonemap_peak > 1000.0 {
            anyhow::bail!(
                "tonemap_peak must be between 50 and 1000, got {}",
                self.transcode.tonemap_peak
            );
        }

        if !(0.0..=1.0).contains(&self.transcode.tonemap_desat) {
            anyhow::bail!(
                "tonemap_desat must be between 0.0 and 1.0, got {}",
                self.transcode.tonemap_desat
            );
        }

        if self
            .files
            .output_extension
            .chars()
            .any(|c| c == '/' || c == '\\')
        {
            anyhow::bail!("files.output_extension must not contain path separators");
        }

        if self
            .files
            .output_suffix
            .chars()
            .any(|c| c == '/' || c == '\\')
        {
            anyhow::bail!("files.output_suffix must not contain path separators");
        }

        for window in &self.schedule.windows {
            window.validate()?;
        }

        validate_schedule_time(&self.notifications.daily_summary_time_local)?;
        let quiet_start = schedule_time_minutes(&self.notifications.quiet_hours_start_local)?;
        let quiet_end = schedule_time_minutes(&self.notifications.quiet_hours_end_local)?;
        if self.notifications.quiet_hours_enabled && quiet_start == quiet_end {
            anyhow::bail!("quiet hours start and end must differ when quiet hours are enabled");
        }
        for target in &self.notifications.targets {
            target.validate()?;
        }

        // Validate VMAF threshold
        if self.quality.min_vmaf_score < 0.0 || self.quality.min_vmaf_score > 100.0 {
            anyhow::bail!(
                "min_vmaf_score must be between 0.0 and 100.0, got {}",
                self.quality.min_vmaf_score
            );
        }

        if let Some(vmaf_min_score) = self.transcode.vmaf_min_score
            && !(0.0..=100.0).contains(&vmaf_min_score)
        {
            anyhow::bail!(
                "vmaf_min_score must be between 0.0 and 100.0, got {}",
                vmaf_min_score
            );
        }

        Ok(())
    }

    /// Save config to file atomically (write to temp, then rename).
    /// This prevents corruption if the process crashes mid-write.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut config = self.clone();
        config.canonicalize_for_save();
        let content = toml::to_string_pretty(&config)?;

        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, &content)?;

        // Atomic rename: if this fails, the original config is still intact.
        if let Err(e) = std::fs::rename(&tmp, path) {
            // Clean up the temp file on rename failure
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }

        Ok(())
    }

    pub(crate) fn migrate_legacy_notifications(&mut self) {
        if self.notifications.targets.is_empty() {
            let mut targets = Vec::new();
            let events = normalize_notification_events(
                &[
                    self.notifications
                        .notify_on_complete
                        .then_some("completed".to_string()),
                    self.notifications
                        .notify_on_failure
                        .then_some("failed".to_string()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
            );

            if let Some(discord_webhook) = self.notifications.discord_webhook.clone() {
                targets.push(NotificationTargetConfig {
                    name: "Discord".to_string(),
                    target_type: "discord_webhook".to_string(),
                    config_json: serde_json::json!({ "webhook_url": discord_webhook }),
                    endpoint_url: None,
                    auth_token: None,
                    events: events.clone(),
                    enabled: self.notifications.enabled,
                });
            }

            if let Some(webhook_url) = self.notifications.webhook_url.clone() {
                targets.push(NotificationTargetConfig {
                    name: "Webhook".to_string(),
                    target_type: "webhook".to_string(),
                    config_json: serde_json::json!({ "url": webhook_url }),
                    endpoint_url: None,
                    auth_token: None,
                    events,
                    enabled: self.notifications.enabled,
                });
            }

            self.notifications.targets = targets;
        }

        for target in &mut self.notifications.targets {
            target.migrate_legacy_shape();
        }
        self.notifications.daily_summary_time_local = self
            .notifications
            .daily_summary_time_local
            .trim()
            .to_string();
        if self.notifications.daily_summary_time_local.is_empty() {
            self.notifications.daily_summary_time_local = default_daily_summary_time_local();
        }
        self.notifications.quiet_hours_start_local = self
            .notifications
            .quiet_hours_start_local
            .trim()
            .to_string();
        if self.notifications.quiet_hours_start_local.is_empty() {
            self.notifications.quiet_hours_start_local = default_quiet_hours_start();
        }
        self.notifications.quiet_hours_end_local =
            self.notifications.quiet_hours_end_local.trim().to_string();
        if self.notifications.quiet_hours_end_local.is_empty() {
            self.notifications.quiet_hours_end_local = default_quiet_hours_end();
        }
    }

    pub(crate) fn canonicalize_for_save(&mut self) {
        if !self.notifications.targets.is_empty() {
            self.notifications.webhook_url = None;
            self.notifications.discord_webhook = None;
            self.notifications.notify_on_complete = false;
            self.notifications.notify_on_failure = false;
        }
        self.notifications.daily_summary_time_local = self
            .notifications
            .daily_summary_time_local
            .trim()
            .to_string();
        if self.notifications.daily_summary_time_local.is_empty() {
            self.notifications.daily_summary_time_local = default_daily_summary_time_local();
        }
        self.notifications.quiet_hours_start_local = self
            .notifications
            .quiet_hours_start_local
            .trim()
            .to_string();
        if self.notifications.quiet_hours_start_local.is_empty() {
            self.notifications.quiet_hours_start_local = default_quiet_hours_start();
        }
        self.notifications.quiet_hours_end_local =
            self.notifications.quiet_hours_end_local.trim().to_string();
        if self.notifications.quiet_hours_end_local.is_empty() {
            self.notifications.quiet_hours_end_local = default_quiet_hours_end();
        }
        for target in &mut self.notifications.targets {
            target.canonicalize_for_save();
        }
    }

    pub(crate) fn apply_env_overrides(&mut self) {}

    pub fn apply_cli_overrides(&mut self, overrides: &CliOverrides) {
        if let Some(ref codec) = overrides.codec {
            match codec.to_lowercase().as_str() {
                "av1" => self.transcode.output_codec = OutputCodec::Av1,
                "hevc" => self.transcode.output_codec = OutputCodec::Hevc,
                "h264" => self.transcode.output_codec = OutputCodec::H264,
                _ => {}
            }
        }

        if let Some(ref append) = overrides.append {
            self.files.output_suffix = append.clone();
        }

        if let Some(allow) = overrides.allow_cpu_encoding {
            self.hardware.allow_cpu_encoding = allow;
        }

        if let Some(ref root) = overrides.output_directory {
            self.files.output_root = Some(root.to_string_lossy().to_string());
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct CliOverrides {
    pub codec: Option<String>,
    pub append: Option<String>,
    pub allow_cpu_encoding: Option<bool>,
    pub output_directory: Option<PathBuf>,
}

fn validate_schedule_time(value: &str) -> Result<()> {
    schedule_time_minutes(value)?;
    Ok(())
}

fn schedule_time_minutes(value: &str) -> Result<u32> {
    let trimmed = value.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 2 {
        anyhow::bail!("schedule time must be HH:MM");
    }
    let hour: u32 = parts[0].parse()?;
    let minute: u32 = parts[1].parse()?;
    if hour > 23 || minute > 59 {
        anyhow::bail!("schedule time must be HH:MM");
    }
    Ok(hour * 60 + minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_notification_fields_migrate_into_targets() {
        let raw = r#"
            [transcode]
            size_reduction_threshold = 0.3
            min_bpp_threshold = 0.1
            min_file_size_mb = 50
            concurrent_jobs = 1

            [hardware]
            preferred_vendor = "cpu"
            allow_cpu_fallback = true

            [scanner]
            directories = []

            [notifications]
            enabled = true
            discord_webhook = "https://discord.com/api/webhooks/test"
            notify_on_complete = true
            notify_on_failure = true
        "#;

        let mut config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(err) => panic!("failed to parse config fixture: {err}"),
        };
        config.migrate_legacy_notifications();

        assert_eq!(config.notifications.targets.len(), 1);
        assert_eq!(
            config.notifications.targets[0].target_type,
            "discord_webhook"
        );
        assert_eq!(
            config.notifications.targets[0].events,
            vec!["encode.completed".to_string(), "encode.failed".to_string()]
        );
    }

    #[test]
    fn save_canonicalizes_legacy_notification_fields() {
        let mut config = Config::default();
        config.notifications.targets = vec![NotificationTargetConfig {
            name: "Webhook".to_string(),
            target_type: "webhook".to_string(),
            config_json: serde_json::json!({ "url": "https://example.com/webhook" }),
            endpoint_url: Some("https://example.com/webhook".to_string()),
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        }];
        config.notifications.webhook_url = Some("https://legacy.example.com".to_string());
        config.notifications.notify_on_complete = true;

        config.canonicalize_for_save();
        assert!(config.notifications.webhook_url.is_none());
        assert!(!config.notifications.notify_on_complete);
    }

    #[test]
    fn validate_rejects_equal_quiet_hours_when_enabled() {
        let mut config = Config::default();
        config.notifications.quiet_hours_enabled = true;
        config.notifications.quiet_hours_start_local = "22:00".to_string();
        config.notifications.quiet_hours_end_local = "22:00".to_string();

        let result = config.validate();
        assert!(result.is_err());
        assert!(
            result
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default()
                .contains("quiet hours start and end must differ")
        );
    }

    #[test]
    fn canonicalize_applies_quiet_hours_defaults_when_blank() {
        let mut config = Config::default();
        config.notifications.quiet_hours_start_local = " ".to_string();
        config.notifications.quiet_hours_end_local = "".to_string();

        config.canonicalize_for_save();
        assert_eq!(config.notifications.quiet_hours_start_local, "22:00");
        assert_eq!(config.notifications.quiet_hours_end_local, "08:00");
    }

    #[test]
    fn validate_accepts_ntfy_notification_targets() {
        let mut config = Config::default();
        config.notifications.targets = vec![NotificationTargetConfig {
            name: "ntfy".to_string(),
            target_type: "ntfy".to_string(),
            config_json: serde_json::json!({
                "server_url": "https://ntfy.sh",
                "topic": "alchemist-alerts",
                "access_token": "optional-token"
            }),
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.failed".to_string()],
            enabled: true,
        }];

        assert!(config.validate().is_ok());
    }

    #[test]
    fn engine_mode_defaults_to_balanced() {
        assert_eq!(EngineMode::default(), EngineMode::Balanced);
        assert_eq!(EngineMode::Balanced.concurrent_jobs_for_cpu_count(8), 4);
    }

    #[test]
    fn system_config_without_start_paused_defaults_to_true() {
        let raw = r#"
            [transcode]
            size_reduction_threshold = 0.3
            min_bpp_threshold = 0.1
            min_file_size_mb = 50
            concurrent_jobs = 1

            [hardware]
            preferred_vendor = "cpu"
            allow_cpu_fallback = true

            [scanner]
            directories = []
        "#;

        let config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(err) => panic!("failed to parse config fixture: {err}"),
        };

        assert!(config.system.start_paused);
    }

    #[test]
    fn system_config_honors_explicit_start_paused_false() {
        let raw = r#"
            [transcode]
            size_reduction_threshold = 0.3
            min_bpp_threshold = 0.1
            min_file_size_mb = 50
            concurrent_jobs = 1

            [hardware]
            preferred_vendor = "cpu"
            allow_cpu_fallback = true

            [scanner]
            directories = []

            [system]
            start_paused = false
        "#;

        let config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(err) => panic!("failed to parse config fixture: {err}"),
        };

        assert!(!config.system.start_paused);
    }
}

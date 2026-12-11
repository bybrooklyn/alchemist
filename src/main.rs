#![deny(clippy::expect_used, clippy::unwrap_used)]

use alchemist::db::{EventChannels, SystemEvent};
use alchemist::error::Result;
use alchemist::mcp::McpServer;
use alchemist::media::pipeline::Planner as _;
use alchemist::system::hardware;
use alchemist::version;
use alchemist::wizard::ConfigWizard;
use alchemist::{Agent, Transcoder, config, db, runtime};
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use tracing::{debug, error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::time::time;

use notify::{RecursiveMode, Watcher};
use tokio::sync::RwLock;
use tokio::sync::broadcast;

#[derive(Parser, Debug)]
#[command(author, version = version::current(), about, long_about = None)]
struct Args {
    /// Reset admin user/password and sessions (forces setup mode)
    #[arg(long)]
    reset_auth: bool,

    /// Enable verbose terminal logging and default DEBUG filtering
    #[arg(long)]
    debug_flags: bool,

    /// Install Alchemist binary to a system path (/usr/local/bin or custom directory)
    #[arg(long)]
    install: bool,

    /// Run the interactive CLI setup wizard
    #[arg(long)]
    wizard: bool,

    /// Directory to install the binary to (default: /usr/local/bin or %APPDATA%/Alchemist/bin)
    #[arg(long, value_name = "PATH")]
    install_directory: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,

    /// Override the output codec (av1, hevc, h264)
    #[arg(long)]
    codec: Option<String>,

    /// Override the output filename suffix (default: -alchemist)
    #[arg(long)]
    append: Option<String>,

    /// Explicitly allow CPU encoding
    #[arg(long)]
    allow_cpu_encoding: Option<bool>,

    /// Set the monitoring server port
    #[arg(long)]
    port: Option<u16>,

    /// Set the output root directory
    #[arg(long)]
    output_directory: Option<PathBuf>,

    /// Start the Model Context Protocol (MCP) server
    #[arg(long)]
    mcp: bool,
}

#[derive(Subcommand, Debug, Clone)]
enum Commands {
    /// Scan directories and enqueue matching work, then exit
    Scan {
        #[arg(value_name = "DIR", required = true)]
        directories: Vec<PathBuf>,
    },
    /// Scan directories, enqueue work, and wait for processing to finish
    Run {
        #[arg(value_name = "DIR", required = true)]
        directories: Vec<PathBuf>,
        /// Don't actually transcode
        #[arg(short, long)]
        dry_run: bool,
    },
    /// Analyze files and report what Alchemist would do without enqueuing jobs
    Plan {
        #[arg(value_name = "DIR", required = true)]
        directories: Vec<PathBuf>,
        /// Emit machine-readable JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
    /// Run the embedded self-test pipeline to verify transcoding components
    Selftest,
}

#[derive(Debug, Serialize)]
struct CliPlanItem {
    input_path: String,
    output_path: Option<String>,
    profile: Option<String>,
    decision: String,
    reason: String,
    encoder: Option<String>,
    backend: Option<String>,
    rate_control: Option<String>,
    fallback: Option<String>,
    error: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    // 0. Ensure CWD is set to executable directory (fixes double-click issues on Windows)
    #[cfg(target_os = "windows")]
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            if let Err(e) = std::env::set_current_dir(exe_dir) {
                eprintln!("Failed to set working directory: {}", e);
            }
        }
    }

    match run().await {
        Ok(_) => Ok(()),
        Err(e) => {
            error!("Application error: {}", e);
            // On error, if we are in a terminal that might close, pause. Not
            // when stdin/stdout are pipes (MCP over stdio, `plan --json`):
            // the prompt would corrupt the output and swallow the next input.
            use std::io::IsTerminal;
            if std::env::var("ALCHEMIST_NO_PAUSE").is_err()
                && std::io::stdin().is_terminal()
                && std::io::stdout().is_terminal()
            {
                println!("\nPress Enter to exit...");
                let mut input = String::new();
                let _ = std::io::stdin().read_line(&mut input);
            }
            Err(e)
        }
    }
}

async fn apply_reloaded_config(
    db: &Arc<db::Db>,
    config_path: &Path,
    config_state: &Arc<RwLock<config::Config>>,
    agent: &Arc<Agent>,
    hardware_state: &hardware::HardwareState,
    hardware_probe_log: &Arc<RwLock<hardware::HardwareProbeLog>>,
    event_channels: &Arc<EventChannels>,
) -> Result<hardware::HardwareInfo> {
    let new_config = config::Config::load(config_path)
        .map_err(|err| alchemist::error::AlchemistError::Config(err.to_string()))?;
    let (detected_hardware, probe_log) = hardware::detect_hardware_with_log(&new_config).await?;
    let new_limit = new_config.transcode.concurrent_jobs;
    alchemist::settings::project_config_to_db(db.as_ref(), &new_config).await?;
    persist_hardware_detection_cache(db.as_ref(), &new_config, &detected_hardware, &probe_log)
        .await;

    {
        let mut config_guard = config_state.write().await;
        *config_guard = new_config;
    }

    hardware_state
        .replace(Some(detected_hardware.clone()))
        .await;
    *hardware_probe_log.write().await = probe_log.clone();
    let _ = event_channels
        .system
        .send(SystemEvent::HardwareStateChanged);
    agent.set_concurrent_jobs(new_limit).await;

    Ok(detected_hardware)
}

fn detection_config_for_mode(config: &config::Config, setup_mode: bool) -> config::Config {
    let mut detection_config = config.clone();
    if setup_mode {
        detection_config.hardware.allow_cpu_fallback = true;
    }
    detection_config
}

async fn persist_hardware_detection_cache(
    db: &db::Db,
    detection_config: &config::Config,
    hardware_info: &hardware::HardwareInfo,
    probe_log: &hardware::HardwareProbeLog,
) {
    match hardware::hardware_detection_cache_key_and_json(detection_config).await {
        Ok((cache_key, fingerprint_json)) => {
            if let Err(err) = db
                .upsert_hardware_detection_cache(
                    &cache_key,
                    &fingerprint_json,
                    hardware_info,
                    probe_log,
                )
                .await
            {
                warn!("Failed to persist hardware detection cache: {err}");
            }
        }
        Err(err) => warn!("Failed to build hardware detection cache key: {err}"),
    }
}

async fn load_cached_hardware_detection(
    db: &db::Db,
    detection_config: &config::Config,
    setup_mode: bool,
) -> (Option<hardware::HardwareInfo>, hardware::HardwareProbeLog) {
    let cache_key = match hardware::hardware_detection_cache_key_and_json(detection_config).await {
        Ok((cache_key, _)) => cache_key,
        Err(err) => {
            warn!("Failed to build hardware detection cache key: {err}");
            return (None, hardware::HardwareProbeLog::default());
        }
    };

    match db.get_hardware_detection_cache(&cache_key).await {
        Ok(Some(entry)) => {
            if !setup_mode
                && entry.hardware_info.vendor == hardware::Vendor::Cpu
                && !detection_config.hardware.allow_cpu_encoding
            {
                warn!("Ignoring cached CPU hardware state because CPU encoding is disabled.");
                return (None, hardware::HardwareProbeLog::default());
            }
            info!(
                target: "startup",
                "Loaded cached hardware detection from {}",
                entry.detected_at
            );
            (Some(entry.hardware_info), entry.probe_log)
        }
        Ok(None) => (None, hardware::HardwareProbeLog::default()),
        Err(err) => {
            warn!("Failed to load hardware detection cache: {err}");
            (None, hardware::HardwareProbeLog::default())
        }
    }
}

async fn detect_and_publish_hardware(
    db: Arc<db::Db>,
    detection_config: config::Config,
    hardware_state: hardware::HardwareState,
    hardware_probe_log: Arc<RwLock<hardware::HardwareProbeLog>>,
    event_channels: Arc<EventChannels>,
) -> Result<hardware::HardwareInfo> {
    let hw_start = Instant::now();
    let (detected_hardware, probe_log) =
        hardware::detect_hardware_with_log(&detection_config).await?;
    info!(
        target: "startup",
        "Hardware detection completed in {} ms",
        hw_start.elapsed().as_millis()
    );
    info!("Selected Hardware: {}", detected_hardware.vendor);
    if let Some(ref path) = detected_hardware.device_path {
        info!("  Device Path: {}", path);
    }

    hardware_state
        .replace(Some(detected_hardware.clone()))
        .await;
    *hardware_probe_log.write().await = probe_log.clone();
    persist_hardware_detection_cache(
        db.as_ref(),
        &detection_config,
        &detected_hardware,
        &probe_log,
    )
    .await;
    alchemist::media::ffmpeg::warm_encoder_cache();
    let _ = event_channels
        .system
        .send(SystemEvent::HardwareStateChanged);

    Ok(detected_hardware)
}

fn config_watch_target(config_path: &Path) -> &Path {
    config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn should_reload_config_for_event(event: &notify::Event, config_path: &Path) -> bool {
    if !event.paths.iter().any(|path| path == config_path) {
        return false;
    }

    matches!(
        &event.kind,
        notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Any
    )
}

fn orphaned_temp_output_path(output_path: &str, job_id: i64) -> PathBuf {
    PathBuf::from(format!("{output_path}.alchemist.{job_id}.tmp"))
}

fn load_startup_config(
    config_path: &Path,
    is_server_mode: bool,
) -> Result<(config::Config, bool, bool)> {
    if config_path.is_dir() {
        error!(
            "Config path {:?} is a directory, not a file. If you bind-mounted \
             config.toml in Docker, mount its parent directory instead \
             (e.g. ./config:/app/config) — Docker creates a directory when the \
             host file does not exist, and setup can never persist.",
            config_path
        );
        std::process::exit(1);
    }
    let config_exists = config_path.exists();
    let (config, setup_mode) = if !config_exists {
        let cwd = std::env::current_dir().ok();
        info!(
            target: "startup",
            "Config file not found at {:?} (cwd={:?})",
            config_path,
            cwd
        );
        if is_server_mode {
            info!("No configuration file found. Entering Setup Mode (Web UI).");
            (config::Config::default(), true)
        } else {
            warn!("No configuration file found. Using defaults.");
            (config::Config::default(), false)
        }
    } else {
        match config::Config::load(config_path) {
            Ok(c) => (c, false),
            Err(e) => {
                // A config file exists but could not be parsed/validated. Falling back
                // to defaults would silently discard every user setting — and a later
                // "Save Settings" would then overwrite the real file with defaults,
                // permanently destroying it. Per DESIGN_PHILOSOPHY (fail safe, not fail
                // open) we refuse to start instead, surfacing the exact error (the TOML
                // parse error already carries line/column) so the user can fix the file.
                // The file is left untouched.
                error!("Failed to load config file at {:?}: {}", config_path, e);
                error!(
                    "Refusing to start so your existing configuration is not overwritten. \
                     Fix the error above in {:?} (or move the file aside to run the setup \
                     wizard) and start Alchemist again.",
                    config_path
                );
                return Err(alchemist::error::AlchemistError::Config(format!(
                    "invalid configuration at {config_path:?}: {e}"
                )));
            }
        }
    };

    Ok((config, setup_mode, config_exists))
}

fn should_enter_setup_mode_for_missing_users(is_server_mode: bool, has_users: bool) -> bool {
    is_server_mode && !has_users
}

/// Whether the background processor should start paused, waiting for an
/// explicit user action before it will pick up any jobs. Setup mode always
/// starts paused regardless of configuration, since there is no verified
/// user configuration yet; otherwise this defers to the configured
/// `start_paused` setting.
fn should_start_paused(
    is_server_mode: bool,
    setup_mode: bool,
    configured_start_paused: bool,
) -> bool {
    setup_mode || (is_server_mode && configured_start_paused)
}

async fn run() -> Result<()> {
    let args = Args::parse();
    // Held for the lifetime of `run()` so the non-blocking file writer keeps
    // flushing; dropped on shutdown.
    let _log_guard = init_logging(args.debug_flags, terminal_logs_to_stderr(&args));

    if args.install {
        return install_binary(args.install_directory).await;
    }

    let config_path = runtime::config_path();

    if args.wizard {
        let db_path = runtime::db_path();
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent).map_err(alchemist::error::AlchemistError::Io)?;
        }
        let db = db::Db::new(db_path.to_string_lossy().as_ref()).await?;
        ConfigWizard::run(&config_path, Some(&db)).await?;
        info!("Wizard complete. You can now start Alchemist.");
        return Ok(());
    }

    let is_server_mode = args.command.is_none();

    let boot_start = Instant::now();

    info!(
        target: "startup",
        "Parsed CLI args: command={:?}, reset_auth={}, debug_flags={}",
        args.command,
        args.reset_auth,
        args.debug_flags
    );

    if is_server_mode {
        info!("▄▖▜   ▌      ▘  ▗ ");
        info!("▌▌▐ ▛▘▛▌█▌▛▛▌▌▛▘▜▘");
        info!("▛▌▐▖▙▖▌▌▙▖▌▌▌▌▄▌▐▖");
        info!("");
        info!("");
        let version = alchemist::version::current();
        let build_info = option_env!("BUILD_INFO")
            .or(option_env!("GIT_SHA"))
            .or(option_env!("VERGEN_GIT_SHA"))
            .unwrap_or("unknown");
        info!("Version: {}", version);
        info!("Build: {}", build_info);
        info!("");
        info!("System Information:");
        info!(
            "  OS: {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        info!("  CPUs: {}", num_cpus::get());
        info!("");
    }

    info!(target: "startup", "Resolved server mode: {}", is_server_mode);

    // 0. Load Configuration
    let config_start = Instant::now();
    let db_path = runtime::db_path();
    let config_mutable = runtime::config_mutable();

    if let Some(port) = args.port {
        unsafe {
            std::env::set_var("ALCHEMIST_SERVER_PORT", port.to_string());
        }
    }

    let (mut config, mut setup_mode, config_exists) = if is_server_mode {
        load_startup_config(config_path.as_path(), true)?
    } else {
        if !config_path.exists() {
            error!(
                "Configuration required. Run Alchemist in server mode to complete setup, or create {:?} manually.",
                config_path
            );
            return Err(alchemist::error::AlchemistError::Config(
                "Missing configuration".into(),
            ));
        }
        let config = config::Config::load(config_path.as_path())
            .map_err(|err| alchemist::error::AlchemistError::Config(err.to_string()))?;
        (config, false, true)
    };

    config.apply_cli_overrides(&config::CliOverrides {
        codec: args.codec,
        append: args.append,
        allow_cpu_encoding: args.allow_cpu_encoding,
        output_directory: args.output_directory,
    });
    info!(
        target: "startup",
        "Config loaded (path={:?}, exists={}, mutable={}, setup_mode={}) in {} ms",
        config_path,
        config_exists,
        config_mutable,
        setup_mode,
        config_start.elapsed().as_millis()
    );

    // 1. Initialize Database
    let db_start = Instant::now();
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent).map_err(alchemist::error::AlchemistError::Io)?;
    }
    let db = Arc::new(db::Db::new(db_path.to_string_lossy().as_ref()).await?);
    alchemist::settings::project_config_to_db(db.as_ref(), &config).await?;
    info!(
        target: "startup",
        "Database initialized at {:?} in {} ms",
        db_path,
        db_start.elapsed().as_millis()
    );

    let interrupted_jobs = {
        let mut jobs = Vec::new();
        match db.get_jobs_by_status(db::JobState::Encoding).await {
            Ok(mut encoding_jobs) => jobs.append(&mut encoding_jobs),
            Err(err) => error!("Failed to load interrupted encoding jobs: {}", err),
        }
        match db.get_jobs_by_status(db::JobState::Remuxing).await {
            Ok(mut remuxing_jobs) => jobs.append(&mut remuxing_jobs),
            Err(err) => error!("Failed to load interrupted remuxing jobs: {}", err),
        }
        match db.get_jobs_by_status(db::JobState::Resuming).await {
            Ok(mut resuming_jobs) => jobs.append(&mut resuming_jobs),
            Err(err) => error!("Failed to load interrupted resuming jobs: {}", err),
        }
        match db.get_jobs_by_status(db::JobState::Analyzing).await {
            Ok(mut analyzing_jobs) => jobs.append(&mut analyzing_jobs),
            Err(err) => error!("Failed to load interrupted analyzing jobs: {}", err),
        }
        jobs
    };

    match db.reset_interrupted_jobs().await {
        Ok(count) if count > 0 => {
            warn!("{} interrupted jobs reset to queued", count);
            for job in interrupted_jobs {
                let has_resume_session =
                    db.get_resume_session(job.id).await.ok().flatten().is_some();
                if has_resume_session {
                    continue;
                }
                let temp_path = orphaned_temp_output_path(&job.output_path, job.id);
                if std::fs::metadata(&temp_path).is_ok() {
                    match std::fs::remove_file(&temp_path) {
                        Ok(_) => warn!("Removed orphaned temp file: {}", temp_path.display()),
                        Err(err) => error!(
                            "Failed to remove orphaned temp file {}: {}",
                            temp_path.display(),
                            err
                        ),
                    }
                }
            }
        }
        Ok(_) => {}
        Err(err) => error!("Failed to reset interrupted jobs: {}", err),
    }

    // Also clean up any temp files left by cancelled jobs
    // (process was killed before runtime cleanup could run)
    match db.get_jobs_by_status(db::JobState::Cancelled).await {
        Ok(cancelled_jobs) => {
            for job in cancelled_jobs {
                let temp_path = orphaned_temp_output_path(&job.output_path, job.id);
                if std::fs::metadata(&temp_path).is_ok() {
                    match std::fs::remove_file(&temp_path) {
                        Ok(_) => warn!(
                            "Removed orphaned temp file \
                             from cancelled job: {}",
                            temp_path.display()
                        ),
                        Err(err) => error!(
                            "Failed to remove cancelled \
                             job temp file {}: {}",
                            temp_path.display(),
                            err
                        ),
                    }
                }
                // Also check for subtitle sidecar temps
                // Pattern: output_path + ".alchemist-part"
                // and output_path + ".N.alchemist-part"
                let sidecar_glob = format!("{}*.alchemist-part", job.output_path);
                // Use glob-style scan: check parent dir
                // for files matching the pattern
                if let Some(parent) = std::path::Path::new(&job.output_path).parent()
                    && let Ok(entries) = std::fs::read_dir(parent)
                {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.ends_with(".alchemist-part") {
                            let path = entry.path();
                            match std::fs::remove_file(&path) {
                                Ok(_) => warn!(
                                    "Removed orphaned \
                                         subtitle sidecar: {}",
                                    path.display()
                                ),
                                Err(err) => error!(
                                    "Failed to remove \
                                         sidecar {}: {}",
                                    path.display(),
                                    err
                                ),
                            }
                        }
                    }
                }
                drop(sidecar_glob);
            }
        }
        Err(err) => error!(
            "Failed to load cancelled jobs for \
             cleanup: {}",
            err
        ),
    }

    // Resume segments of jobs that will never resume (finished, cancelled,
    // failed for good, deleted) were never removed by older versions and can
    // add up to tens of GB. Runs in the background; queued and running jobs
    // keep theirs.
    {
        let sweep_db = db.clone();
        let scratch_dir = config.files.scratch_dir.clone();
        tokio::spawn(async move {
            match alchemist::media::pipeline::sweep_stale_resume_state(
                &sweep_db,
                scratch_dir.as_deref(),
            )
            .await
            {
                Ok((0, _)) => {}
                Ok((count, bytes)) => info!(
                    "Removed {} stale resume segment folder(s), {:.1} GB",
                    count,
                    bytes as f64 / 1e9
                ),
                Err(err) => error!("Failed to sweep stale resume segments: {}", err),
            }
        });
    }

    // Log cleanup can touch millions of rows on old databases, so it runs in
    // the background in small batches instead of delaying startup.
    {
        let cleanup_db = db.clone();
        let retention_days = config.system.log_retention_days.unwrap_or(30);
        tokio::spawn(async move {
            match cleanup_db.cleanup_noise_logs().await {
                Ok(count) if count > 0 => info!("Removed {} ffmpeg banner log rows", count),
                Ok(_) => {}
                Err(err) => error!("Failed to clean up noise logs: {}", err),
            }
            match cleanup_db.prune_old_logs(retention_days).await {
                Ok(count) if count > 0 => info!("Pruned {} old log rows", count),
                Ok(_) => {}
                Err(err) => error!("Failed to prune old logs: {}", err),
            }
            match cleanup_db
                .prune_logs_to_row_cap(alchemist::db::LOG_MAX_ROWS)
                .await
            {
                Ok(count) if count > 0 => info!("Pruned {} log rows over the row cap", count),
                Ok(_) => {}
                Err(err) => error!("Failed to cap log rows: {}", err),
            }
        });
    }

    match db.cleanup_expired_sessions().await {
        Ok(count) => debug!("Removed {} expired sessions at startup", count),
        Err(err) => error!("Failed to cleanup expired sessions: {}", err),
    }

    if args.reset_auth {
        db.reset_auth().await?;
        warn!("Auth reset requested. All users and sessions cleared.");
        setup_mode = true;
    }
    let has_users = db.has_users().await?;
    if is_server_mode {
        let users_start = Instant::now();
        info!(
            target: "startup",
            "User check completed (has_users={}) in {} ms",
            has_users,
            users_start.elapsed().as_millis()
        );
        if should_enter_setup_mode_for_missing_users(is_server_mode, has_users) {
            if !setup_mode {
                info!("No users found. Entering Setup Mode (Web UI).");
            }
            setup_mode = true;
        }
    } else if !has_users {
        error!(
            "Setup is not complete. Run Alchemist in server mode to finish creating the first account."
        );
        return Err(alchemist::error::AlchemistError::Config(
            "Setup incomplete".into(),
        ));
    }

    if !setup_mode {
        // Log Configuration only if not in setup mode
        info!("Configuration:");
        info!("  Concurrent Jobs: {}", config.transcode.concurrent_jobs);
        info!(
            "  Size Reduction Threshold: {:.1}%",
            config.transcode.size_reduction_threshold * 100.0
        );
        info!("  Min File Size: {} MB", config.transcode.min_file_size_mb);
        info!(
            "  CPU Fallback: {}",
            if config.hardware.allow_cpu_fallback {
                "Enabled"
            } else {
                "Disabled"
            }
        );
        info!(
            "  CPU Encoding: {}",
            if config.hardware.allow_cpu_encoding {
                "Enabled"
            } else {
                "Disabled"
            }
        );
        info!("  CPU Preset: {}", config.hardware.cpu_preset);
    }
    info!("");

    // 2. Hardware Detection
    let detection_config = detection_config_for_mode(&config, setup_mode);
    let (initial_hardware_info, initial_probe_log) = if is_server_mode {
        let (cached_hardware, cached_probe_log) =
            load_cached_hardware_detection(db.as_ref(), &detection_config, setup_mode).await;
        match cached_hardware.as_ref() {
            Some(info) => {
                info!(
                    "Using cached hardware while live detection runs: {}",
                    info.vendor
                );
                if let Some(ref path) = info.device_path {
                    info!("  Device Path: {}", path);
                }
            }
            None => {
                info!("Hardware detection pending; starting web server before live probing.");
            }
        }
        (cached_hardware, cached_probe_log)
    } else {
        let hw_start = Instant::now();
        let (detected_hardware, probe_log) =
            hardware::detect_hardware_with_log(&detection_config).await?;
        info!(
            target: "startup",
            "Hardware detection completed in {} ms",
            hw_start.elapsed().as_millis()
        );
        info!("Selected Hardware: {}", detected_hardware.vendor);
        if let Some(ref path) = detected_hardware.device_path {
            info!("  Device Path: {}", path);
        }
        alchemist::media::ffmpeg::warm_encoder_cache();
        (Some(detected_hardware), probe_log)
    };

    // Check CPU encoding policy
    if !setup_mode
        && initial_hardware_info
            .as_ref()
            .is_some_and(|info| info.vendor == hardware::Vendor::Cpu)
    {
        if !config.hardware.allow_cpu_encoding {
            // In setup mode, we might not have set this yet, so don't error out.
            error!("CPU encoding is disabled in configuration.");
            error!(
                "Set hardware.allow_cpu_encoding = true in {:?} to enable CPU fallback.",
                config_path
            );
            return Err(alchemist::error::AlchemistError::Config(
                "CPU encoding disabled".into(),
            ));
        }
        warn!("Running in CPU-only mode. Transcoding will be slower.");
    }
    info!("");

    // 3. Initialize Broadcast Channels, Orchestrator, and Processor
    let services_start = Instant::now();

    // Create separate event channels by type and volume
    let (jobs_tx, _jobs_rx) = broadcast::channel(1000); // High volume - job events
    let (config_tx, _config_rx) = broadcast::channel(50); // Low volume - config events
    let (system_tx, _system_rx) = broadcast::channel(100); // Medium volume - system events

    let event_channels = Arc::new(EventChannels {
        jobs: jobs_tx,
        config: config_tx,
        system: system_tx,
    });

    let transcoder = Arc::new(Transcoder::new());
    let hardware_state = hardware::HardwareState::new(initial_hardware_info);
    let hardware_probe_log = Arc::new(RwLock::new(initial_probe_log));
    let config = Arc::new(RwLock::new(config));

    if is_server_mode {
        let detection_db = db.clone();
        let detection_config = detection_config.clone();
        let detection_hardware_state = hardware_state.clone();
        let detection_probe_log = hardware_probe_log.clone();
        let detection_events = event_channels.clone();
        tokio::spawn(async move {
            info!("Hardware detection running in background.");
            if let Err(err) = detect_and_publish_hardware(
                detection_db,
                detection_config,
                detection_hardware_state,
                detection_probe_log,
                detection_events,
            )
            .await
            {
                error!("Background hardware detection failed: {err}");
            }
        });
    }

    // Initialize Notification Manager (needs config for allow_local_notifications)
    let notification_manager = Arc::new(alchemist::notifications::NotificationManager::new(
        db.as_ref().clone(),
        config.clone(),
    ));
    notification_manager.start_listener(&event_channels);

    let maintenance_db = db.clone();
    let maintenance_config = config.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60 * 60 * 24));
        interval.tick().await;
        loop {
            interval.tick().await;

            let retention_days = maintenance_config
                .read()
                .await
                .system
                .log_retention_days
                .unwrap_or(30);
            match maintenance_db.prune_old_logs(retention_days).await {
                Ok(count) if count > 0 => info!("Pruned {} old log rows", count),
                Ok(_) => {}
                Err(err) => error!("Failed to prune old logs: {}", err),
            }
            match maintenance_db
                .prune_logs_to_row_cap(alchemist::db::LOG_MAX_ROWS)
                .await
            {
                Ok(count) if count > 0 => info!("Pruned {} log rows over the row cap", count),
                Ok(_) => {}
                Err(err) => error!("Failed to cap log rows: {}", err),
            }

            match maintenance_db.cleanup_expired_sessions().await {
                Ok(count) => debug!("Removed {} expired sessions", count),
                Err(err) => error!("Failed to cleanup expired sessions: {}", err),
            }
        }
    });

    let agent = Arc::new(
        Agent::new(
            db.clone(),
            transcoder.clone(),
            config.clone(),
            hardware_state.clone(),
            event_channels.clone(),
            matches!(args.command, Some(Commands::Run { dry_run: true, .. })),
        )
        .await,
    );

    info!("Database and services initialized.");
    info!(
        target: "startup",
        "Core services initialized in {} ms",
        services_start.elapsed().as_millis()
    );

    if args.mcp {
        let library_scanner = Arc::new(alchemist::system::scanner::LibraryScanner::new(
            db.clone(),
            config.clone(),
        ));
        let mcp_server = McpServer::new(db, agent, Some(library_scanner));
        return mcp_server.run().await;
    }

    // 3. Start Background Processor Loop
    // In server mode the engine starts paused and waits for an explicit user action,
    // unless the config opts out via `system.start_paused = false`.
    if should_start_paused(
        is_server_mode,
        setup_mode,
        config.read().await.system.start_paused,
    ) {
        agent.pause();
    }
    let proc = agent.clone();
    tokio::spawn(async move {
        proc.run_loop().await;
    });
    let cpu_lane = agent.clone();
    tokio::spawn(async move {
        cpu_lane.run_cpu_lane_loop().await;
    });

    if is_server_mode {
        info!("Starting web server...");

        // Initialize File Watcher
        let file_watcher = Arc::new(alchemist::system::watcher::FileWatcher::new(
            db.clone(),
            Some(agent.clone()),
        ));

        // Initialize Library Scanner (shared between boot task and server)
        let library_scanner = Arc::new(alchemist::system::scanner::LibraryScanner::new(
            db.clone(),
            config.clone(),
        ));

        if !setup_mode {
            let scan_agent = agent.clone();
            let startup_scanner = library_scanner.clone();
            tokio::spawn(async move {
                // Small delay to let the server fully initialize
                tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

                // Trigger a full library scan first
                if let Err(e) = startup_scanner.start_scan().await {
                    error!("Startup scan failed: {e}");
                }

                // Wait for scan to complete (poll until not running)
                loop {
                    let status = startup_scanner.get_status().await;
                    if !status.is_running {
                        break;
                    }
                    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
                }

                // Now analyze all queued + failed jobs
                scan_agent.analyze_pending_jobs_boot().await;
            });
        }

        // Function to reload watcher (Config + DB)
        let reload_watcher = {
            let config = config.clone();
            let db = db.clone();
            let file_watcher = file_watcher.clone();

            move |setup_mode: bool| {
                let config = config.clone();
                let db = db.clone();
                let file_watcher = file_watcher.clone();
                async move {
                    let config_snapshot = config.read().await.clone();
                    match alchemist::system::watcher::resolve_watch_paths(
                        db.as_ref(),
                        &config_snapshot,
                        setup_mode,
                    )
                    .await
                    {
                        Ok(all_dirs) => {
                            info!("Updating file watcher with {} directories", all_dirs.len());
                            if let Err(e) = file_watcher.watch(&all_dirs) {
                                error!("Failed to update file watcher: {}", e);
                            }
                        }
                        Err(e) => {
                            error!("Failed to resolve watch dirs: {}", e);
                            if let Err(stop_err) = file_watcher.watch(&[]) {
                                debug!("Watcher stop after resolution failure: {}", stop_err);
                            }
                        }
                    }
                }
            }
        };

        // Initial Watcher Load (async to reduce boot latency)
        let reload_setup_mode = setup_mode;
        let reload_watcher_task = reload_watcher.clone();
        tokio::spawn(async move {
            let watcher_start = Instant::now();
            reload_watcher_task(reload_setup_mode).await;
            info!(
                target: "startup",
                "Initial file watcher load completed in {} ms",
                watcher_start.elapsed().as_millis()
            );
        });

        // Start Scheduler
        let scheduler = alchemist::scheduler::Scheduler::new(db.clone(), agent.clone());
        let scheduler_handle = scheduler.start();

        // Async Config Watcher
        let config_watcher_arc = config.clone();
        let reload_watcher_clone = reload_watcher.clone();
        let agent_for_config = agent.clone();
        let hardware_state_for_config = hardware_state.clone();
        let hardware_probe_log_for_config = hardware_probe_log.clone();
        let config_watch_path = config_path.clone();
        let db_for_config = db.clone();
        let event_channels_for_config = event_channels.clone();

        // Channel for file events
        let (tx_notify, mut rx_notify) = tokio::sync::mpsc::unbounded_channel();

        let tx_notify_clone = tx_notify.clone();
        let watcher_res = notify::recommended_watcher(
            move |res: std::result::Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    let _ = tx_notify_clone.send(event);
                }
            },
        );

        match watcher_res {
            Ok(mut watcher) => {
                let watch_target = config_watch_target(config_watch_path.as_path()).to_path_buf();
                if let Err(e) = watcher.watch(watch_target.as_path(), RecursiveMode::NonRecursive) {
                    error!(
                        "Failed to watch config path {:?} via {:?}: {}",
                        config_watch_path, watch_target, e
                    );
                } else {
                    // Prevent watcher from dropping by keeping it in the spawn if needed,
                    // or just spawning the processing loop.
                    // notify watcher works in background thread usually.
                    // We need to keep `watcher` alive.

                    tokio::spawn(async move {
                        // Keep watcher alive by moving it here
                        let _watcher = watcher;

                        while let Some(event) = rx_notify.recv().await {
                            if should_reload_config_for_event(&event, config_watch_path.as_path()) {
                                info!("Config file changed ({:?}). Reloading...", &event.kind);
                                tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

                                match apply_reloaded_config(
                                    &db_for_config,
                                    config_watch_path.as_path(),
                                    &config_watcher_arc,
                                    &agent_for_config,
                                    &hardware_state_for_config,
                                    &hardware_probe_log_for_config,
                                    &event_channels_for_config,
                                )
                                .await
                                {
                                    Ok(detected_hardware) => {
                                        info!("Configuration reloaded successfully.");
                                        info!(
                                            "Runtime hardware reloaded: {}",
                                            detected_hardware.vendor
                                        );
                                        reload_watcher_clone(false).await;
                                    }
                                    Err(e) => {
                                        error!("Failed to reload config: {}", e);
                                    }
                                }
                            }
                        }
                    });
                }
            }
            Err(e) => error!("Failed to create config watcher: {}", e),
        }

        info!(
            target: "startup",
            "Boot sequence completed in {} ms",
            boot_start.elapsed().as_millis()
        );
        let library_intelligence_cache = Arc::new(tokio::sync::Mutex::new(None));
        let library_health_scan_in_progress = Arc::new(AtomicBool::new(false));
        let update_install_in_progress = Arc::new(AtomicBool::new(false));
        let server_result = alchemist::server::run_server(alchemist::server::RunServerArgs {
            db,
            config,
            agent,
            transcoder,
            scheduler: scheduler_handle,
            event_channels,
            setup_required: setup_mode,
            config_path: config_path.clone(),
            config_mutable,
            hardware_state,
            hardware_probe_log,
            notification_manager: notification_manager.clone(),
            file_watcher,
            library_scanner,
            library_intelligence_cache,
            library_health_scan_in_progress,
            update_install_in_progress,
        })
        .await;

        // Background tasks (run_loop, scheduler, watcher,
        // maintenance) have no shutdown signal and run
        // forever. After run_server returns, graceful
        // shutdown is complete — all jobs are drained
        // and FFmpeg processes are cancelled. Exit cleanly.
        match server_result {
            Ok(()) => {
                info!("Server shutdown complete. Exiting.");
                std::process::exit(0);
            }
            Err(e) => {
                error!("Server exited with error: {e}");
                std::process::exit(1);
            }
        }
    } else {
        let command = match args.command.clone() {
            Some(command) => command,
            None => {
                return Err(alchemist::error::AlchemistError::Config(
                    "Missing CLI command".into(),
                ));
            }
        };

        match command {
            Commands::Scan { directories } => {
                agent.scan_and_enqueue(directories).await?;
                info!("Scan complete. Matching files were enqueued.");
            }
            Commands::Run { directories, .. } => {
                agent.scan_and_enqueue(directories).await?;
                wait_for_cli_jobs(db.as_ref()).await?;
                info!("All jobs processed.");
            }
            Commands::Plan { directories, json } => {
                let items =
                    build_cli_plan(db.as_ref(), config.clone(), &hardware_state, directories)
                        .await?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_string())
                    );
                } else {
                    print_cli_plan(&items);
                }
            }
            Commands::Selftest => {
                info!("Starting system self-test pipeline...");
                let response = alchemist::system::selftest::run_selftest().await;
                if response.success {
                    info!("Self-test succeeded!");
                } else {
                    error!("Self-test failed!");
                }
                for stage in &response.stages {
                    let mark = if stage.success { "✓" } else { "✗" };
                    println!(
                        "  [{}] {:<12} in {:>4}ms: {}",
                        mark, stage.name, stage.duration_ms, stage.message
                    );
                }
                if let Some(err) = response.error {
                    error!("Detailed error: {}", err);
                    std::process::exit(1);
                }
            }
        }
    }

    Ok(())
}

async fn wait_for_cli_jobs(db: &db::Db) -> Result<()> {
    info!("Waiting for jobs to complete...");
    loop {
        let stats = db.get_stats().await?;
        let active = stats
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
        let queued = stats.get("queued").and_then(|v| v.as_i64()).unwrap_or(0);

        if active + queued == 0 {
            break;
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
    }
    Ok(())
}

async fn install_binary(custom_dir: Option<PathBuf>) -> Result<()> {
    let current_exe = std::env::current_exe().map_err(|e| {
        alchemist::error::AlchemistError::Unknown(format!(
            "Failed to locate current executable: {e}"
        ))
    })?;

    let install_dir = if let Some(dir) = custom_dir {
        dir
    } else {
        #[cfg(target_os = "windows")]
        {
            let mut path = dirs::config_dir().ok_or_else(|| {
                alchemist::error::AlchemistError::Unknown(
                    "Failed to resolve config directory".into(),
                )
            })?;
            path.push("Alchemist");
            path.push("bin");
            path
        }
        #[cfg(not(target_os = "windows"))]
        {
            PathBuf::from("/usr/local/bin")
        }
    };

    if !install_dir.exists() {
        info!("Creating installation directory: {:?}", install_dir);
        std::fs::create_dir_all(&install_dir).map_err(alchemist::error::AlchemistError::Io)?;
    }

    let exe_name = current_exe.file_name().ok_or_else(|| {
        alchemist::error::AlchemistError::Unknown("Invalid executable name".into())
    })?;
    let mut target_path = install_dir.clone();
    target_path.push(exe_name);

    info!("Installing Alchemist to: {:?}", target_path);

    // Try atomic copy/rename first if on the same mount
    if let Err(e) = std::fs::copy(&current_exe, &target_path) {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            error!("Permission denied. Try running with elevated privileges (sudo/Administrator).");
        }
        return Err(alchemist::error::AlchemistError::Io(e));
    }

    #[cfg(not(target_os = "windows"))]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&target_path)
            .map_err(alchemist::error::AlchemistError::Io)?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&target_path, perms)
            .map_err(alchemist::error::AlchemistError::Io)?;
    }

    info!("Installation successful.");

    // Help the user with PATH if it's a non-standard directory
    #[cfg(not(target_os = "windows"))]
    {
        let path_env = std::env::var("PATH").unwrap_or_default();
        if !path_env.split(':').any(|p| Path::new(p) == install_dir) {
            warn!(
                "Installation directory {:?} is not in your PATH.",
                install_dir
            );
            warn!("Add it to your shell profile (e.g., .bashrc, .zshrc):");
            warn!("  export PATH=\"$PATH:{:?}\"", install_dir);
        }
    }

    Ok(())
}

async fn build_cli_plan(
    db: &db::Db,
    config_state: Arc<RwLock<config::Config>>,
    hardware_state: &hardware::HardwareState,
    directories: Vec<PathBuf>,
) -> Result<Vec<CliPlanItem>> {
    let files = tokio::task::spawn_blocking(move || {
        let scanner = alchemist::media::scanner::Scanner::new();
        scanner.scan(directories)
    })
    .await
    .map_err(|err| alchemist::error::AlchemistError::Unknown(format!("scan task failed: {err}")))?;

    let file_settings = match db.get_file_settings().await {
        Ok(settings) => settings,
        Err(err) => {
            error!("Failed to fetch file settings, using defaults: {}", err);
            alchemist::media::pipeline::default_file_settings()
        }
    };
    let config_snapshot = Arc::new(config_state.read().await.clone());
    let hw_info = hardware_state.snapshot().await;
    let planner = alchemist::media::planner::BasicPlanner::new(config_snapshot, hw_info);
    let analyzer = alchemist::media::analyzer::FfmpegAnalyzer;

    let mut items = Vec::new();
    for discovered in files {
        let input_path = discovered.path.clone();
        let input_path_string = input_path.display().to_string();

        if let Some(reason) = alchemist::media::pipeline::skip_reason_for_discovered_path(
            db,
            &input_path,
            &file_settings,
        )
        .await?
        {
            items.push(CliPlanItem {
                input_path: input_path_string,
                output_path: None,
                profile: None,
                decision: "skip".to_string(),
                reason: reason.to_string(),
                encoder: None,
                backend: None,
                rate_control: None,
                fallback: None,
                error: None,
            });
            continue;
        }

        let output_path =
            file_settings.output_path_for_source(&input_path, discovered.source_root.as_deref());
        if output_path.exists() && !file_settings.should_replace_existing_output() {
            items.push(CliPlanItem {
                input_path: input_path_string,
                output_path: Some(output_path.display().to_string()),
                profile: None,
                decision: "skip".to_string(),
                reason: "output exists and replace strategy is keep".to_string(),
                encoder: None,
                backend: None,
                rate_control: None,
                fallback: None,
                error: None,
            });
            continue;
        }

        let analysis = match analyzer.analyze_with_cache(db, &input_path).await {
            Ok(analysis) => analysis,
            Err(err) => {
                items.push(CliPlanItem {
                    input_path: input_path_string,
                    output_path: Some(output_path.display().to_string()),
                    profile: None,
                    decision: "error".to_string(),
                    reason: "analysis failed".to_string(),
                    encoder: None,
                    backend: None,
                    rate_control: None,
                    fallback: None,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };

        let profile = match db.get_profile_for_path(&input_path.to_string_lossy()).await {
            Ok(profile) => profile,
            Err(err) => {
                items.push(CliPlanItem {
                    input_path: input_path_string,
                    output_path: Some(output_path.display().to_string()),
                    profile: None,
                    decision: "error".to_string(),
                    reason: "profile resolution failed".to_string(),
                    encoder: None,
                    backend: None,
                    rate_control: None,
                    fallback: None,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };

        let plan = match planner
            .plan(&analysis, &output_path, profile.as_ref())
            .await
        {
            Ok(plan) => plan,
            Err(err) => {
                items.push(CliPlanItem {
                    input_path: input_path_string,
                    output_path: Some(output_path.display().to_string()),
                    profile: profile.as_ref().map(|p| p.name.clone()),
                    decision: "error".to_string(),
                    reason: "planning failed".to_string(),
                    encoder: None,
                    backend: None,
                    rate_control: None,
                    fallback: None,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };

        let (decision, reason) = match &plan.decision {
            alchemist::media::pipeline::TranscodeDecision::Skip { reason } => {
                ("skip".to_string(), reason.clone())
            }
            alchemist::media::pipeline::TranscodeDecision::Remux { reason } => {
                ("remux".to_string(), reason.clone())
            }
            alchemist::media::pipeline::TranscodeDecision::Transcode { reason } => {
                ("transcode".to_string(), reason.clone())
            }
        };

        items.push(CliPlanItem {
            input_path: input_path_string,
            output_path: Some(output_path.display().to_string()),
            profile: profile.as_ref().map(|p| p.name.clone()),
            decision,
            reason,
            encoder: plan
                .encoder
                .map(|encoder| encoder.ffmpeg_encoder_name().to_string()),
            backend: plan.backend.map(|backend| backend.as_str().to_string()),
            rate_control: plan.rate_control.as_ref().map(format_rate_control),
            fallback: plan
                .fallback
                .as_ref()
                .map(|fallback| fallback.reason.clone()),
            error: None,
        });
    }

    Ok(items)
}

fn format_rate_control(rate_control: &alchemist::media::pipeline::RateControl) -> String {
    match rate_control {
        alchemist::media::pipeline::RateControl::Crf { value } => format!("crf:{value}"),
        alchemist::media::pipeline::RateControl::Cq { value } => format!("cq:{value}"),
        alchemist::media::pipeline::RateControl::QsvQuality { value } => {
            format!("qsv_quality:{value}")
        }
        alchemist::media::pipeline::RateControl::Bitrate { kbps } => format!("bitrate:{kbps}k"),
    }
}

fn print_cli_plan(items: &[CliPlanItem]) {
    for item in items {
        println!("{}", item.input_path);
        println!("  decision: {} — {}", item.decision, item.reason);
        if let Some(output_path) = &item.output_path {
            println!("  output:   {}", output_path);
        }
        if let Some(profile) = &item.profile {
            println!("  profile:  {}", profile);
        }
        if let Some(encoder) = &item.encoder {
            let backend = item.backend.as_deref().unwrap_or("unknown");
            println!("  encoder:  {} ({})", encoder, backend);
        }
        if let Some(rate_control) = &item.rate_control {
            println!("  rate:     {}", rate_control);
        }
        if let Some(fallback) = &item.fallback {
            println!("  fallback: {}", fallback);
        }
        if let Some(error) = &item.error {
            println!("  error:    {}", error);
        }
        println!();
    }
}

/// A writer that runs every formatted log record through `redact_secrets`
/// before forwarding it to the inner writer. This guarantees nothing persisted
/// to `alchemist.log` (which is downloadable) — or emitted to stdout — contains
/// webhook/bot tokens or other secrets, regardless of which code path logged
/// them. `tracing_subscriber`'s fmt layer writes each event as a single buffer,
/// so redaction is applied per-record and cannot split a token across writes.
struct RedactingWriter<W: std::io::Write> {
    inner: W,
}

impl<W: std::io::Write> std::io::Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let redacted = alchemist::redact::redact_secrets(&text);
        self.inner.write_all(redacted.as_bytes())?;
        // Report the full input as consumed; the redacted output may differ in
        // length but every input byte was handled.
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// A `MakeWriter` that wraps another `MakeWriter` so every writer it hands out
/// redacts secrets. Applied to both the file appender and stdout.
struct RedactingMakeWriter<M> {
    inner: M,
}

impl<M> RedactingMakeWriter<M> {
    fn new(inner: M) -> Self {
        Self { inner }
    }
}

impl<'a, M> tracing_subscriber::fmt::MakeWriter<'a> for RedactingMakeWriter<M>
where
    M: tracing_subscriber::fmt::MakeWriter<'a>,
{
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.make_writer(),
        }
    }
}

/// Whether terminal logs must go to stderr because stdout carries machine
/// output: JSON-RPC for `--mcp` (the MCP stdio transport allows nothing else on
/// stdout) and the JSON document of `plan --json`.
fn terminal_logs_to_stderr(args: &Args) -> bool {
    args.mcp || matches!(args.command, Some(Commands::Plan { json: true, .. }))
}

fn terminal_log_writer(to_stderr: bool) -> tracing_subscriber::fmt::writer::BoxMakeWriter {
    if to_stderr {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::io::stderr)
    } else {
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::io::stdout)
    }
}

/// Initialise logging. Returns a `WorkerGuard` that must be kept alive for the
/// duration of the program — dropping it flushes the non-blocking file writer.
/// `None` is returned only when the log directory could not be created, in which
/// case logging still works on stdout.
#[must_use]
fn init_logging(
    debug_flags: bool,
    logs_to_stderr: bool,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let default_level = if debug_flags {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    };
    let env_filter = EnvFilter::from_default_env().add_directive(default_level.into());

    // Daily-rotating file beside the DB so logs survive restart and are
    // downloadable. Best-effort: if the directory can't be created we log to
    // stdout only rather than failing startup.
    let (file_layer, guard) = match std::fs::create_dir_all(runtime::log_dir()) {
        Ok(()) => {
            let appender = tracing_appender::rolling::daily(runtime::log_dir(), "alchemist.log");
            let (writer, guard) = tracing_appender::non_blocking(appender);
            let layer = tracing_subscriber::fmt::layer()
                .with_writer(RedactingMakeWriter::new(writer))
                .with_ansi(false)
                .with_target(true)
                .with_timer(time());
            (Some(layer), Some(guard))
        }
        Err(err) => {
            eprintln!("alchemist: could not open log directory, logging to stdout only: {err}");
            (None, None)
        }
    };

    let registry = tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer);

    match runtime::log_format() {
        config::LogFormat::Json => {
            registry
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_writer(RedactingMakeWriter::new(terminal_log_writer(
                            logs_to_stderr,
                        )))
                        .with_target(true)
                        .with_thread_ids(debug_flags)
                        .with_thread_names(debug_flags)
                        .with_timer(time())
                        .json()
                        .flatten_event(true)
                        .with_current_span(false)
                        .with_span_list(false),
                )
                .init();
        }
        config::LogFormat::Text => {
            if debug_flags {
                registry
                    .with(
                        tracing_subscriber::fmt::layer()
                            .with_writer(RedactingMakeWriter::new(terminal_log_writer(
                                logs_to_stderr,
                            )))
                            .with_target(true)
                            .with_thread_ids(true)
                            .with_thread_names(true)
                            .with_timer(time()),
                    )
                    .init();
            } else {
                registry
                    .with(
                        tracing_subscriber::fmt::layer()
                            .with_writer(RedactingMakeWriter::new(terminal_log_writer(
                                logs_to_stderr,
                            )))
                            .without_time()
                            .with_target(false)
                            .compact(),
                    )
                    .init();
            }
        }
    }

    guard
}

#[cfg(test)]
mod logging_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn machine_output_modes_log_to_stderr() {
        let parse = |argv: &[&str]| {
            Args::try_parse_from(argv)
                .unwrap_or_else(|err| panic!("failed to parse {argv:?}: {err}"))
        };
        assert!(terminal_logs_to_stderr(&parse(&["alchemist", "--mcp"])));
        assert!(terminal_logs_to_stderr(&parse(&[
            "alchemist",
            "plan",
            "--json",
            "/tmp/media"
        ])));
        assert!(!terminal_logs_to_stderr(&parse(&[
            "alchemist",
            "plan",
            "/tmp/media"
        ])));
        assert!(!terminal_logs_to_stderr(&parse(&["alchemist"])));
    }

    #[test]
    fn debug_flags_arg_parses() {
        let args = Args::try_parse_from(["alchemist", "--debug-flags"])
            .unwrap_or_else(|err| panic!("failed to parse debug flag: {err}"));
        assert!(args.debug_flags);
    }
}

#[cfg(test)]
mod version_cli_tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_command_uses_runtime_version_source() {
        let command = Args::command();
        let version = command.get_version().unwrap_or_default();
        assert_eq!(version, version::current());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use notify::{
        Event, EventKind,
        event::{CreateKind, ModifyKind, RenameMode},
    };
    fn temp_db_path(prefix: &str) -> PathBuf {
        let mut db_path = std::env::temp_dir();
        db_path.push(format!("{prefix}_{}.db", rand::random::<u64>()));
        db_path
    }

    fn temp_config_path(prefix: &str) -> PathBuf {
        let mut config_path = std::env::temp_dir();
        config_path.push(format!("{prefix}_{}.toml", rand::random::<u64>()));
        config_path
    }

    #[test]
    fn should_start_paused_server_mode_honors_config() {
        // Default config behaviour: server mode starts paused.
        assert!(should_start_paused(true, false, true));
        // Opting out via config: server mode starts running.
        assert!(!should_start_paused(true, false, false));
    }

    #[test]
    fn should_start_paused_setup_mode_always_pauses() {
        // Setup mode always pauses, regardless of the configured value.
        assert!(should_start_paused(true, true, true));
        assert!(should_start_paused(true, true, false));
    }

    #[test]
    fn should_start_paused_non_server_mode_ignores_config() {
        // CLI (non-server) runs never pause the background processor here.
        assert!(!should_start_paused(false, false, true));
        assert!(!should_start_paused(false, false, false));
    }

    #[test]
    fn args_reject_removed_output_dir_flag() {
        assert!(Args::try_parse_from(["alchemist", "--output-dir", "/tmp/out"]).is_err());
    }

    #[test]
    fn args_reject_removed_cli_flag() {
        assert!(Args::try_parse_from(["alchemist", "--cli"]).is_err());
    }

    #[tokio::test]
    async fn install_binary_copies_current_executable_to_custom_directory()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut install_dir = std::env::temp_dir();
        install_dir.push(format!("alchemist_install_{}", rand::random::<u64>()));

        install_binary(Some(install_dir.clone())).await?;

        let current_exe = std::env::current_exe()?;
        let exe_name = current_exe
            .file_name()
            .ok_or_else(|| std::io::Error::other("missing executable name"))?;
        assert!(install_dir.join(exe_name).is_file());

        let _ = std::fs::remove_dir_all(install_dir);
        Ok(())
    }

    #[test]
    fn scan_subcommand_parses() {
        let args = Args::try_parse_from(["alchemist", "scan", "/tmp/media"])
            .unwrap_or_else(|err| panic!("failed to parse scan subcommand: {err}"));
        assert!(matches!(
            args.command,
            Some(Commands::Scan { directories }) if directories == vec![PathBuf::from("/tmp/media")]
        ));
    }

    #[test]
    fn run_subcommand_parses_with_dry_run() {
        let args = Args::try_parse_from(["alchemist", "run", "/tmp/media", "--dry-run"])
            .unwrap_or_else(|err| panic!("failed to parse run subcommand: {err}"));
        assert!(matches!(
            args.command,
            Some(Commands::Run { directories, dry_run }) if directories == vec![PathBuf::from("/tmp/media")] && dry_run
        ));
    }

    #[test]
    fn plan_subcommand_parses_with_json() {
        let args = Args::try_parse_from(["alchemist", "plan", "/tmp/media", "--json"])
            .unwrap_or_else(|err| panic!("failed to parse plan subcommand: {err}"));
        assert!(matches!(
            args.command,
            Some(Commands::Plan { directories, json }) if directories == vec![PathBuf::from("/tmp/media")] && json
        ));
    }

    #[test]
    fn config_reload_matches_create_modify_and_rename_events() {
        let config_path = PathBuf::from("/tmp/alchemist-config.toml");

        let create = Event {
            kind: EventKind::Create(CreateKind::File),
            paths: vec![config_path.clone()],
            attrs: Default::default(),
        };
        assert!(should_reload_config_for_event(&create, &config_path));

        let rename = Event {
            kind: EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            paths: vec![
                PathBuf::from("/tmp/alchemist-config.toml.tmp"),
                config_path.clone(),
            ],
            attrs: Default::default(),
        };
        assert!(should_reload_config_for_event(&rename, &config_path));

        let unrelated = Event {
            kind: EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content)),
            paths: vec![PathBuf::from("/tmp/other.toml")],
            attrs: Default::default(),
        };
        assert!(!should_reload_config_for_event(&unrelated, &config_path));

        assert_eq!(
            config_watch_target(config_path.as_path()),
            Path::new("/tmp")
        );
    }

    #[test]
    fn invalid_config_aborts_startup_with_existing_users()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // A config file that exists but cannot be parsed must abort startup rather than
        // silently fall back to defaults (which a later save would persist over the real
        // file). Whether users exist is irrelevant — we never get as far as the user
        // check. The file itself must be left untouched.
        let config_path = temp_config_path("alchemist_invalid_config_users");
        let original = "not-valid = [";
        std::fs::write(&config_path, original)?;

        let result = load_startup_config(config_path.as_path(), true);

        assert!(result.is_err(), "invalid config must abort startup");
        assert_eq!(
            std::fs::read_to_string(&config_path)?,
            original,
            "the invalid config file must not be modified",
        );

        let _ = std::fs::remove_file(config_path);
        Ok(())
    }

    #[test]
    fn invalid_config_aborts_startup_in_non_server_mode()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // Same fail-safe abort regardless of server mode.
        let config_path = temp_config_path("alchemist_invalid_config_nonserver");
        std::fs::write(&config_path, "not-valid = [")?;

        assert!(load_startup_config(config_path.as_path(), false).is_err());

        let _ = std::fs::remove_file(config_path);
        Ok(())
    }

    #[test]
    fn missing_config_in_server_mode_enters_setup_without_aborting()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // The missing-file path is unchanged: server mode returns defaults + setup_mode.
        let config_path = temp_config_path("alchemist_missing_config_setup");
        let _ = std::fs::remove_file(&config_path);

        let (_config, setup_mode, config_exists) =
            load_startup_config(config_path.as_path(), true)?;

        assert!(!config_exists);
        assert!(setup_mode);
        Ok(())
    }

    #[tokio::test]
    async fn config_reload_refreshes_runtime_hardware_state()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let db_path = temp_db_path("alchemist_config_reload");
        let config_path = temp_config_path("alchemist_config_reload");
        let db = Arc::new(db::Db::new(db_path.to_string_lossy().as_ref()).await?);

        let initial_config = config::Config::default();
        initial_config.save(&config_path)?;
        let config_state = Arc::new(RwLock::new(initial_config.clone()));
        let hardware_state = hardware::HardwareState::new(Some(hardware::HardwareInfo {
            vendor: hardware::Vendor::Nvidia,
            device_path: None,
            supported_codecs: vec!["av1".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: hardware::ProbeSummary::default(),
        }));
        let hardware_probe_log = Arc::new(RwLock::new(hardware::HardwareProbeLog::default()));
        let transcoder = Arc::new(Transcoder::new());
        let (jobs_tx, _) = broadcast::channel(100);
        let (config_tx, _) = broadcast::channel(10);
        let (system_tx, _) = broadcast::channel(10);
        let event_channels = Arc::new(EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let agent = Arc::new(
            Agent::new(
                db.clone(),
                transcoder,
                config_state.clone(),
                hardware_state.clone(),
                event_channels.clone(),
                true,
            )
            .await,
        );

        let mut reloaded_config = initial_config;
        reloaded_config.hardware.preferred_vendor = Some("cpu".to_string());
        reloaded_config.hardware.allow_cpu_fallback = true;
        reloaded_config.hardware.allow_cpu_encoding = true;
        reloaded_config.transcode.concurrent_jobs = 2;
        reloaded_config.save(&config_path)?;

        let detected = apply_reloaded_config(
            &db,
            config_path.as_path(),
            &config_state,
            &agent,
            &hardware_state,
            &hardware_probe_log,
            &event_channels,
        )
        .await?;

        assert_eq!(detected.vendor, hardware::Vendor::Cpu);
        assert_eq!(
            hardware_state.snapshot().await.map(|info| info.vendor),
            Some(hardware::Vendor::Cpu)
        );

        let config_guard = config_state.read().await;
        assert_eq!(
            config_guard.hardware.preferred_vendor.as_deref(),
            Some("cpu")
        );
        assert_eq!(config_guard.transcode.concurrent_jobs, 2);
        drop(config_guard);

        drop(agent);
        drop(db);
        let _ = std::fs::remove_file(config_path);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }
}

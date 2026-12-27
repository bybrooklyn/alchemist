use alchemist::config::{CliOverrides, Config};
use alchemist::db::{Db, JobState};
use alchemist::settings::{ConfigSource, SettingsAdoption, adopt_and_project};
use anyhow::{Context, Result};
use sqlx::{
    Row,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::fs;
use std::path::PathBuf;

fn upgrade_fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("db_v0_2_5.sqlite")
}

fn temp_db_copy() -> Result<PathBuf> {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "alchemist_upgrade_test_{}.db",
        rand::random::<u64>()
    ));
    fs::copy(upgrade_fixture_path(), &path)?;
    Ok(path)
}

#[tokio::test]
async fn v0_2_5_fixture_upgrades_and_preserves_core_state() -> Result<()> {
    let db_path = temp_db_copy()?;
    let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

    let user = db
        .get_user_by_username("upgrade-admin")
        .await?
        .context("expected seeded user")?;
    assert_eq!(user.username, "upgrade-admin");

    let watch_dirs = db.get_watch_dirs().await?;
    assert_eq!(watch_dirs.len(), 1);
    assert_eq!(watch_dirs[0].path, "/srv/media");
    assert!(watch_dirs[0].is_recursive);

    let file_settings = db.get_file_settings().await?;
    assert_eq!(file_settings.output_extension, "mp4");
    assert_eq!(file_settings.output_suffix, "-legacy");
    assert_eq!(file_settings.replace_strategy, "replace");
    assert_eq!(file_settings.output_root, None);

    let notifications = db.get_notification_targets().await?;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].target_type, "discord_webhook");
    let notification_config: serde_json::Value =
        serde_json::from_str(&notifications[0].config_json)?;
    assert_eq!(
        notification_config["webhook_url"].as_str(),
        Some("https://discord.invalid/webhook")
    );

    let schedule_windows = db.get_schedule_windows().await?;
    assert_eq!(schedule_windows.len(), 1);
    assert_eq!(schedule_windows[0].start_time, "22:00");

    assert_eq!(
        db.get_preference("active_theme_id").await?,
        Some("midnight".to_string())
    );

    let job = db
        .get_job_by_input_path("/srv/media/movies/example.mkv")
        .await?
        .context("expected seeded job")?;
    assert_eq!(job.status, JobState::Completed);
    assert_eq!(
        job.decision_reason.as_deref(),
        Some("Legacy AV1 skip threshold")
    );
    let decision_explanation = db
        .get_job_decision_explanation(job.id)
        .await?
        .context("expected decision explanation fallback")?;
    assert_eq!(
        decision_explanation.category,
        alchemist::explanations::ExplanationCategory::Decision
    );
    assert_eq!(
        decision_explanation.code,
        "decision_legacy_av1_skip_threshold"
    );

    let stats = db.get_aggregated_stats().await?;
    assert_eq!(stats.total_jobs, 1);
    assert_eq!(stats.completed_jobs, 1);
    assert_eq!(stats.total_input_size, 1_000_000);
    assert_eq!(stats.total_output_size, 700_000);

    let profiles = db.get_all_profiles().await?;
    assert_eq!(profiles.len(), 4);
    assert!(profiles.iter().any(|profile| profile.name == "Balanced"));

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&db_path))
        .await?;

    let schema_version: String =
        sqlx::query("SELECT value FROM schema_info WHERE key = 'schema_version'")
            .fetch_one(&pool)
            .await?
            .get("value");
    assert_eq!(schema_version, "19");

    let min_compatible_version: String =
        sqlx::query("SELECT value FROM schema_info WHERE key = 'min_compatible_version'")
            .fetch_one(&pool)
            .await?
            .get("value");
    assert_eq!(min_compatible_version, "0.2.5");

    let file_settings_columns = sqlx::query("PRAGMA table_info(file_settings)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(
        file_settings_columns
            .iter()
            .any(|name| name == "output_root")
    );

    let jobs_columns = sqlx::query("PRAGMA table_info(jobs)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(jobs_columns.iter().any(|name| name == "archived"));
    assert!(jobs_columns.iter().any(|name| name == "health_issues"));
    assert!(jobs_columns.iter().any(|name| name == "last_health_check"));
    assert!(jobs_columns.iter().any(|name| name == "source_device"));

    let watch_dirs_columns = sqlx::query("PRAGMA table_info(watch_dirs)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(
        watch_dirs_columns
            .iter()
            .any(|name| name == "last_scanned_at")
    );

    let probe_cache_columns = sqlx::query("PRAGMA table_info(media_probe_cache)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(probe_cache_columns.iter().any(|name| name == "file_id"));

    let encode_stats_columns = sqlx::query("PRAGMA table_info(encode_stats)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    for column in ["source_chapter_count", "output_chapter_count"] {
        assert!(encode_stats_columns.iter().any(|name| name == column));
    }

    let decisions_columns = sqlx::query("PRAGMA table_info(decisions)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(decisions_columns.iter().any(|name| name == "reason_code"));
    assert!(
        decisions_columns
            .iter()
            .any(|name| name == "reason_payload_json")
    );

    let job_failure_explanations_exists: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master WHERE type = 'table' AND name = 'job_failure_explanations'",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(job_failure_explanations_exists, 1);

    // Schema 16: trend-query indexes for Stats top-reason-codes?trends=true.
    let trend_indexes: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master
         WHERE type = 'index'
           AND name IN (
                'idx_decisions_created_at_action',
                'idx_failure_explanations_updated_at'
           )",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(trend_indexes, 2);

    let notification_columns = sqlx::query("PRAGMA table_info(notification_targets)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(
        notification_columns
            .iter()
            .any(|name| name == "endpoint_url")
    );
    assert!(notification_columns.iter().any(|name| name == "auth_token"));
    assert!(
        notification_columns
            .iter()
            .any(|name| name == "target_type_v2")
    );
    assert!(
        notification_columns
            .iter()
            .any(|name| name == "config_json")
    );

    let api_token_columns = sqlx::query("PRAGMA table_info(api_tokens)")
        .fetch_all(&pool)
        .await?
        .into_iter()
        .map(|row| row.get::<String, _>("name"))
        .collect::<Vec<_>>();
    assert!(api_token_columns.iter().any(|name| name == "access_scope"));

    let resume_sessions_exists: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master WHERE type = 'table' AND name = 'job_resume_sessions'",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(resume_sessions_exists, 1);

    let resume_segments_exists: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master WHERE type = 'table' AND name = 'job_resume_segments'",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(resume_segments_exists, 1);

    let media_probe_cache_exists: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master WHERE type = 'table' AND name = 'media_probe_cache'",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(media_probe_cache_exists, 1);

    let hardware_detection_cache_exists: i64 = sqlx::query(
        "SELECT COUNT(*) as count FROM sqlite_master WHERE type = 'table' AND name = 'hardware_detection_cache'",
    )
    .fetch_one(&pool)
    .await?
    .get("count");
    assert_eq!(hardware_detection_cache_exists, 1);

    pool.close().await;
    drop(db);
    let _ = fs::remove_file(&db_path);
    Ok(())
}

/// Every notification target type saves into an upgraded v0.2.5 database,
/// whose `notification_targets` table still carries the original
/// `endpoint_url TEXT NOT NULL` column and the `gotify`/`discord`/`webhook`
/// check on `target_type`. ntfy and email targets used to fail here.
#[tokio::test]
async fn v0_2_5_fixture_saves_every_notification_target_type() -> Result<()> {
    let db_path = temp_db_copy()?;
    let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

    let target = |name: &str, target_type: &str, config_json: serde_json::Value| {
        alchemist::config::NotificationTargetConfig {
            name: name.to_string(),
            target_type: target_type.to_string(),
            config_json,
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        }
    };
    let targets = vec![
        target(
            "Discord webhook",
            "discord_webhook",
            serde_json::json!({ "webhook_url": "https://discord.invalid/api/webhooks/1/x" }),
        ),
        target(
            "Discord bot",
            "discord_bot",
            serde_json::json!({ "bot_token": "bot", "channel_id": "1" }),
        ),
        target(
            "Gotify",
            "gotify",
            serde_json::json!({ "server_url": "https://gotify.invalid", "app_token": "app" }),
        ),
        target(
            "ntfy",
            "ntfy",
            serde_json::json!({
                "server_url": "https://ntfy.invalid",
                "topic": "alchemist",
                "access_token": "tk"
            }),
        ),
        target(
            "ntfy without token",
            "ntfy",
            serde_json::json!({ "server_url": "https://ntfy.invalid", "topic": "open" }),
        ),
        target(
            "Webhook",
            "webhook",
            serde_json::json!({ "url": "https://hook.invalid", "auth_token": "auth" }),
        ),
        target(
            "Telegram",
            "telegram",
            serde_json::json!({ "bot_token": "tg", "chat_id": "42" }),
        ),
        target(
            "Email",
            "email",
            serde_json::json!({
                "smtp_host": "smtp.invalid",
                "smtp_port": 587,
                "username": "user",
                "password": "pass",
                "from_address": "alchemist@example.com",
                "to_addresses": ["ops@example.com"],
                "security": "starttls"
            }),
        ),
        target(
            "Email without login",
            "email",
            serde_json::json!({
                "smtp_host": "smtp.invalid",
                "smtp_port": 25,
                "from_address": "alchemist@example.com",
                "to_addresses": ["ops@example.com"],
                "security": "none"
            }),
        ),
    ];

    db.replace_notification_targets(&targets).await?;
    let stored = db.get_notification_targets().await?;
    assert_eq!(stored.len(), targets.len());
    for (stored, expected) in stored.iter().zip(&targets) {
        assert_eq!(stored.name, expected.name);
        assert_eq!(stored.target_type, expected.target_type);
        let config_json: serde_json::Value = serde_json::from_str(&stored.config_json)?;
        assert_eq!(config_json, expected.config_json);
    }

    for expected in targets
        .iter()
        .filter(|target| matches!(target.target_type.as_str(), "ntfy" | "email"))
    {
        let added = db
            .add_notification_target(
                &expected.name,
                &expected.target_type,
                &expected.config_json.to_string(),
                "[\"encode.completed\"]",
                true,
            )
            .await?;
        assert_eq!(added.target_type, expected.target_type);
        let config_json: serde_json::Value = serde_json::from_str(&added.config_json)?;
        assert_eq!(config_json, expected.config_json);
    }

    drop(db);
    let _ = fs::remove_file(&db_path);
    Ok(())
}

// ---------------------------------------------------------------------------
// P1-18: settings that Alchemist 0.2.x kept only in the database must survive
// the startup projection, which replaces those tables with config.toml.
// ---------------------------------------------------------------------------

/// A config.toml as Alchemist 0.2.9 writes it: only the sections 0.2.x had,
/// including its since-removed `system.enable_telemetry`.
const LEGACY_CONFIG_TOML: &str = r#"[transcode]
size_reduction_threshold = 0.3
min_bpp_threshold = 0.1
min_file_size_mb = 50
concurrent_jobs = 1
threads = 0
quality_profile = "balanced"
output_codec = "av1"
allow_fallback = true
hdr_mode = "preserve"
tonemap_algorithm = "hable"
tonemap_peak = 100.0
tonemap_desat = 0.2
subtitle_mode = "copy"

[hardware]
allow_cpu_fallback = true
cpu_preset = "medium"
allow_cpu_encoding = true

[scanner]
directories = ["/srv/library"]
watch_enabled = true

[notifications]
enabled = false
notify_on_complete = false
notify_on_failure = false

[quality]
enable_vmaf = false
min_vmaf_score = 90.0
revert_on_low_quality = true

[system]
monitoring_poll_interval = 2.0
enable_telemetry = true
"#;

/// A temp directory holding a copy of the v0.2.5 fixture with more 0.2.x
/// rows than its one per table: Gotify and webhook targets (one with no
/// token, which migration `20260407110000` turns into a JSON null, and one
/// disabled), a non-recursive watch folder and a disabled schedule window.
struct LegacyInstall {
    dir: PathBuf,
    db_path: PathBuf,
    config_path: PathBuf,
}

impl LegacyInstall {
    async fn new(label: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("alchemist_{label}_{}", rand::random::<u64>()));
        fs::create_dir_all(&dir)?;
        let db_path = dir.join("alchemist.db");
        fs::copy(upgrade_fixture_path(), &db_path)?;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&db_path))
            .await?;
        // The 0.2.5 shape: `target_type` limited to gotify/discord/webhook,
        // `endpoint_url` + `auth_token`, 0.2.x event names.
        sqlx::query(
            "INSERT INTO notification_targets
                (name, target_type, endpoint_url, auth_token, events, enabled)
             VALUES
                ('Gotify', 'gotify', 'https://gotify.invalid', 'gotify-secret', '[\"completed\"]', 1),
                ('Hook', 'webhook', 'https://hook.invalid/alchemist', NULL, '[\"failed\",\"queued\"]', 0),
                ('Hook with token', 'webhook', 'https://hook2.invalid', 'hook-secret', '[\"completed\"]', 1)",
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO watch_dirs (path, enabled, recursive) VALUES ('/srv/tv', 1, 0)")
            .execute(&pool)
            .await?;
        sqlx::query(
            "INSERT INTO schedule_windows (start_time, end_time, days_of_week, enabled)
             VALUES ('01:00', '05:00', '[0,6]', 0)",
        )
        .execute(&pool)
        .await?;
        pool.close().await;

        Ok(Self {
            config_path: dir.join("config.toml"),
            dir,
            db_path,
        })
    }

    fn write_legacy_config(&self) -> Result<()> {
        fs::write(&self.config_path, LEGACY_CONFIG_TOML)?;
        Ok(())
    }

    /// One start as `main.rs` runs it: load config.toml (the defaults when
    /// it is missing), open and migrate the database, then adopt and project.
    async fn start(&self, mutable: bool) -> Result<(Db, Config, SettingsAdoption)> {
        self.start_with(mutable, &CliOverrides::default()).await
    }

    async fn start_with(
        &self,
        mutable: bool,
        overrides: &CliOverrides,
    ) -> Result<(Db, Config, SettingsAdoption)> {
        let exists = self.config_path.exists();
        let mut config = if exists {
            Config::load(&self.config_path)?
        } else {
            Config::default()
        };
        let db = Db::new(self.db_path.to_string_lossy().as_ref()).await?;
        let adoption = adopt_and_project(
            &db,
            &mut config,
            ConfigSource {
                path: &self.config_path,
                exists,
                mutable,
            },
            overrides,
        )
        .await?;
        Ok((db, config, adoption))
    }

    async fn marker(&self) -> Result<Option<String>> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(&self.db_path))
            .await?;
        let value: Option<String> = sqlx::query_scalar(
            "SELECT value FROM schema_info WHERE key = 'legacy_settings_adoption'",
        )
        .fetch_optional(&pool)
        .await?;
        pool.close().await;
        Ok(value)
    }
}

impl Drop for LegacyInstall {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

type TargetState = (String, String, serde_json::Value, Vec<String>, bool);

/// The projected settings, compared by content: the projection deletes and
/// re-inserts rows on every start, so ids and timestamps change.
#[derive(Debug, PartialEq)]
struct SettingsState {
    watch_dirs: Vec<(String, bool)>,
    targets: Vec<TargetState>,
    windows: Vec<(String, String, Vec<i32>, bool)>,
    files: (bool, String, String, String, Option<String>),
    theme: Option<String>,
}

fn target_state(
    name: &str,
    target_type: &str,
    config_json: serde_json::Value,
    events: &[&str],
    enabled: bool,
) -> TargetState {
    (
        name.to_string(),
        target_type.to_string(),
        config_json,
        events.iter().map(|event| event.to_string()).collect(),
        enabled,
    )
}

/// Every 0.2.x setting in the seeded fixture, in the current shape.
fn legacy_settings() -> SettingsState {
    SettingsState {
        watch_dirs: vec![
            ("/srv/media".to_string(), true),
            ("/srv/tv".to_string(), false),
        ],
        targets: vec![
            target_state(
                "Discord",
                "discord_webhook",
                serde_json::json!({ "webhook_url": "https://discord.invalid/webhook" }),
                &["encode.failed", "encode.completed"],
                true,
            ),
            target_state(
                "Gotify",
                "gotify",
                serde_json::json!({
                    "server_url": "https://gotify.invalid",
                    "app_token": "gotify-secret"
                }),
                &["encode.completed"],
                true,
            ),
            target_state(
                "Hook",
                "webhook",
                serde_json::json!({ "url": "https://hook.invalid/alchemist" }),
                &["encode.failed", "encode.queued"],
                false,
            ),
            target_state(
                "Hook with token",
                "webhook",
                serde_json::json!({ "url": "https://hook2.invalid", "auth_token": "hook-secret" }),
                &["encode.completed"],
                true,
            ),
        ],
        windows: vec![
            (
                "22:00".to_string(),
                "06:00".to_string(),
                vec![1, 2, 3, 4, 5],
                true,
            ),
            ("01:00".to_string(), "05:00".to_string(), vec![0, 6], false),
        ],
        files: (
            false,
            "mp4".to_string(),
            "-legacy".to_string(),
            "replace".to_string(),
            None,
        ),
        theme: Some("midnight".to_string()),
    }
}

async fn database_state(db: &Db) -> Result<SettingsState> {
    let mut watch_dirs = db
        .get_watch_dirs()
        .await?
        .into_iter()
        .map(|dir| (dir.path, dir.is_recursive))
        .collect::<Vec<_>>();
    watch_dirs.sort();
    let mut targets = Vec::new();
    for target in db.get_notification_targets().await? {
        targets.push((
            target.name,
            target.target_type,
            serde_json::from_str(&target.config_json)?,
            serde_json::from_str(&target.events)?,
            target.enabled,
        ));
    }
    let mut windows = Vec::new();
    for window in db.get_schedule_windows().await? {
        windows.push((
            window.start_time,
            window.end_time,
            serde_json::from_str(&window.days_of_week)?,
            window.enabled,
        ));
    }
    let files = db.get_file_settings().await?;
    Ok(SettingsState {
        watch_dirs,
        targets,
        windows,
        files: (
            files.delete_source,
            files.output_extension,
            files.output_suffix,
            files.replace_strategy,
            files.output_root,
        ),
        theme: db.get_preference("active_theme_id").await?,
    })
}

fn config_state(config: &Config) -> SettingsState {
    let mut watch_dirs = config
        .scanner
        .extra_watch_dirs
        .iter()
        .map(|dir| (dir.path.clone(), dir.is_recursive))
        .collect::<Vec<_>>();
    watch_dirs.sort();
    SettingsState {
        watch_dirs,
        targets: config
            .notifications
            .targets
            .iter()
            .map(|target| {
                (
                    target.name.clone(),
                    target.target_type.clone(),
                    target.config_json.clone(),
                    target.events.clone(),
                    target.enabled,
                )
            })
            .collect(),
        windows: config
            .schedule
            .windows
            .iter()
            .map(|window| {
                (
                    window.start_time.clone(),
                    window.end_time.clone(),
                    window.days_of_week.clone(),
                    window.enabled,
                )
            })
            .collect(),
        files: (
            config.files.delete_source,
            config.files.output_extension.clone(),
            config.files.output_suffix.clone(),
            config.files.replace_strategy.clone(),
            config.files.output_root.clone(),
        ),
        theme: config.appearance.active_theme_id.clone(),
    }
}

fn assert_adopted_everything(adoption: &SettingsAdoption) {
    assert_eq!(adoption.watch_dirs, 2, "{adoption:?}");
    assert_eq!(adoption.notification_targets, 4, "{adoption:?}");
    assert_eq!(adoption.schedule_windows, 2, "{adoption:?}");
    assert!(adoption.file_settings, "{adoption:?}");
    assert!(adoption.theme, "{adoption:?}");
}

/// Upgrading a 0.2.x install that kept its config.toml: the first start
/// writes every database-held setting into config.toml and keeps it in the
/// database; the second start changes nothing.
#[tokio::test]
async fn v0_2_5_upgrade_with_legacy_config_keeps_database_settings() -> Result<()> {
    let install = LegacyInstall::new("upgrade_legacy_config").await?;
    install.write_legacy_config()?;

    let (db, config, adoption) = install.start(true).await?;
    assert_adopted_everything(&adoption);
    assert_eq!(database_state(&db).await?, legacy_settings());
    assert_eq!(config_state(&config), legacy_settings());
    drop(db);

    let saved = Config::load(&install.config_path)?;
    assert_eq!(config_state(&saved), legacy_settings());
    // The 0.2.x sections themselves are unchanged.
    assert_eq!(saved.scanner.directories, vec!["/srv/library".to_string()]);
    assert!(saved.scanner.watch_enabled);
    // The file it replaced is kept.
    let backup = install.dir.join("config.toml.before-db-settings.bak");
    assert_eq!(fs::read_to_string(&backup)?, LEGACY_CONFIG_TOML);
    assert_eq!(install.marker().await?.as_deref(), Some("done"));

    // Second start: nothing to adopt; the file and the database stay as they are.
    let saved_text = fs::read_to_string(&install.config_path)?;
    let (db, config, adoption) = install.start(true).await?;
    assert_eq!(adoption, SettingsAdoption::default());
    assert_eq!(fs::read_to_string(&install.config_path)?, saved_text);
    assert_eq!(database_state(&db).await?, legacy_settings());
    assert_eq!(config_state(&config), legacy_settings());
    Ok(())
}

/// A 0.2.x database whose config file is gone: every start rebuilds the
/// config from the database, and the projection leaves the database as it
/// was. No file is written, so setup mode still comes up as before; the
/// setup wizard starts from this config and its save writes the settings to
/// config.toml.
#[tokio::test]
async fn v0_2_5_upgrade_without_config_file_keeps_database_settings() -> Result<()> {
    let install = LegacyInstall::new("upgrade_missing_config").await?;

    for _ in 0..2 {
        let (db, config, adoption) = install.start(true).await?;
        assert_adopted_everything(&adoption);
        assert!(!install.config_path.exists());
        assert_eq!(database_state(&db).await?, legacy_settings());
        assert_eq!(config_state(&config), legacy_settings());
        drop(db);
        assert_eq!(install.marker().await?.as_deref(), Some("pending"));
    }

    // Setup completion as the wizard does it: it loads the settings bundle
    // (secrets masked) and posts it back; the server restores the masked
    // secrets from the running config, then saves and projects.
    let (db, config, _) = install.start(true).await?;
    let bundle =
        serde_json::to_value(alchemist::settings::bundle_response(config.clone()).settings)?;
    assert!(
        !bundle.to_string().contains("gotify-secret"),
        "the bundle must mask secrets"
    );
    let mut submitted: Config = serde_json::from_value(bundle)?;
    alchemist::settings::restore_masked_config_secrets(&mut submitted, &config)?;
    alchemist::settings::save_config_and_project(&db, &install.config_path, &submitted).await?;
    drop(db);
    assert_eq!(
        config_state(&Config::load(&install.config_path)?),
        legacy_settings()
    );

    // The next start finds config.toml holding everything and finishes.
    let saved_text = fs::read_to_string(&install.config_path)?;
    let (db, _, adoption) = install.start(true).await?;
    assert!(!adoption.changed_config(), "{adoption:?}");
    assert_eq!(fs::read_to_string(&install.config_path)?, saved_text);
    assert_eq!(database_state(&db).await?, legacy_settings());
    drop(db);
    assert_eq!(install.marker().await?.as_deref(), Some("done"));
    Ok(())
}

/// After adoption config.toml is the source of truth: a notification target
/// deleted from it stays deleted, and so does emptying every section.
#[tokio::test]
async fn settings_removed_from_config_after_adoption_stay_removed() -> Result<()> {
    let install = LegacyInstall::new("removed_after_adoption").await?;
    install.write_legacy_config()?;
    let (db, _, _) = install.start(true).await?;
    drop(db);

    let mut edited = Config::load(&install.config_path)?;
    edited
        .notifications
        .targets
        .retain(|target| target.name != "Gotify");
    edited.save(&install.config_path)?;

    let (db, config, adoption) = install.start(true).await?;
    assert_eq!(adoption, SettingsAdoption::default());
    let mut expected = legacy_settings();
    expected.targets.retain(|target| target.0 != "Gotify");
    assert_eq!(database_state(&db).await?, expected);
    assert_eq!(config_state(&config), expected);
    drop(db);
    assert_eq!(config_state(&Config::load(&install.config_path)?), expected);

    // Emptying every section, which is how a 0.2.x config looked, must not
    // bring the database's rows back either.
    let mut emptied = Config::load(&install.config_path)?;
    emptied.scanner.extra_watch_dirs.clear();
    emptied.notifications.targets.clear();
    emptied.schedule.windows.clear();
    emptied.files = alchemist::config::FileSettingsConfig::default();
    emptied.appearance.active_theme_id = None;
    emptied.save(&install.config_path)?;

    let (db, config, adoption) = install.start(true).await?;
    assert_eq!(adoption, SettingsAdoption::default());
    let empty = config_state(&emptied);
    assert!(empty.targets.is_empty() && empty.watch_dirs.is_empty());
    assert_eq!(database_state(&db).await?, empty);
    assert_eq!(config_state(&config), empty);
    Ok(())
}

/// With `ALCHEMIST_CONFIG_MUTABLE=false` config.toml is never written: every
/// start uses the adopted settings and keeps them in the database, until a
/// start may save them.
#[tokio::test]
async fn read_only_config_keeps_database_settings_until_saved() -> Result<()> {
    let install = LegacyInstall::new("read_only_config").await?;
    install.write_legacy_config()?;

    for _ in 0..2 {
        let (db, config, adoption) = install.start(false).await?;
        assert_adopted_everything(&adoption);
        assert_eq!(
            fs::read_to_string(&install.config_path)?,
            LEGACY_CONFIG_TOML
        );
        assert_eq!(database_state(&db).await?, legacy_settings());
        assert_eq!(config_state(&config), legacy_settings());
        drop(db);
        assert_eq!(install.marker().await?.as_deref(), Some("pending"));
    }

    let (db, _, adoption) = install.start(true).await?;
    assert_adopted_everything(&adoption);
    drop(db);
    assert_eq!(
        config_state(&Config::load(&install.config_path)?),
        legacy_settings()
    );
    assert_eq!(install.marker().await?.as_deref(), Some("done"));
    Ok(())
}

/// CLI flags change the running config but never reach config.toml through
/// the adoption save.
#[tokio::test]
async fn cli_overrides_are_not_saved_by_adoption() -> Result<()> {
    let install = LegacyInstall::new("cli_overrides").await?;
    install.write_legacy_config()?;

    let overrides = CliOverrides {
        append: Some("-cli".to_string()),
        ..CliOverrides::default()
    };
    let (db, config, adoption) = install.start_with(true, &overrides).await?;
    assert_adopted_everything(&adoption);
    assert_eq!(config.files.output_suffix, "-cli");
    assert_eq!(db.get_file_settings().await?.output_suffix, "-cli");
    assert_eq!(
        Config::load(&install.config_path)?.files.output_suffix,
        "-legacy"
    );
    Ok(())
}

/// A database that never belonged to 0.2.x is a projection of config.toml:
/// rows config.toml does not hold are replaced at startup, as before.
#[tokio::test]
async fn current_install_database_rows_missing_from_config_are_replaced() -> Result<()> {
    let dir = std::env::temp_dir().join(format!(
        "alchemist_current_install_{}",
        rand::random::<u64>()
    ));
    fs::create_dir_all(&dir)?;
    let db_path = dir.join("alchemist.db");
    let config_path = dir.join("config.toml");

    let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
    db.add_watch_dir("/srv/stray", true).await?;
    db.add_notification_target(
        "Stray",
        "webhook",
        r#"{"url":"https://stray.invalid"}"#,
        r#"["encode.completed"]"#,
        true,
    )
    .await?;
    db.add_schedule_window("01:00", "02:00", "[1]", true)
        .await?;
    db.set_preference("active_theme_id", "stray").await?;
    drop(db);
    Config::default().save(&config_path)?;
    let config_text = fs::read_to_string(&config_path)?;

    let mut config = Config::load(&config_path)?;
    let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
    assert!(!db.legacy_settings_adoption_pending().await?);
    let adoption = adopt_and_project(
        &db,
        &mut config,
        ConfigSource {
            path: &config_path,
            exists: true,
            mutable: true,
        },
        &CliOverrides::default(),
    )
    .await?;

    assert_eq!(adoption, SettingsAdoption::default());
    assert_eq!(fs::read_to_string(&config_path)?, config_text);
    let state = database_state(&db).await?;
    assert!(state.watch_dirs.is_empty(), "{state:?}");
    assert!(state.targets.is_empty(), "{state:?}");
    assert!(state.windows.is_empty(), "{state:?}");
    assert_eq!(state.theme, None);

    drop(db);
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

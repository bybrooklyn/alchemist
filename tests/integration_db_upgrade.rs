use alchemist::db::{Db, JobState};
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
    assert_eq!(schema_version, "18");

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

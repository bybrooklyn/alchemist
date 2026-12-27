mod config;
mod conversion;
mod events;
mod hardware_cache;
mod jobs;
mod probe_cache;
mod stats;
mod system;
pub use probe_cache::PROBE_CACHE_MAX_IDLE_DAYS;
pub use system::LOG_MAX_ROWS;
mod types;

pub use events::*;
pub use types::*;

use crate::error::{AlchemistError, Result};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use std::time::Duration;
use tokio::time::timeout;
use tracing::info;

/// Default timeout for potentially slow database queries
pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Execute a query with a timeout to prevent blocking the job loop
pub(crate) async fn timed_query<T, F, Fut>(operation: &str, f: F) -> Result<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    match timeout(QUERY_TIMEOUT, f()).await {
        Ok(result) => result,
        Err(_) => Err(AlchemistError::QueryTimeout(
            QUERY_TIMEOUT.as_secs(),
            operation.to_string(),
        )),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WatchDirSchemaFlags {
    has_is_recursive: bool,
    has_recursive: bool,
    has_enabled: bool,
    has_profile_id: bool,
    has_extensions: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct NotificationTargetSchemaFlags {
    has_target_type_v2: bool,
}

/// Maximum SQLite connections in the pool.
///
/// WAL mode (enabled in `Db::new`) supports one writer plus multiple
/// concurrent readers. A single pooled connection serialized *all* database
/// access — including the per-request session lookup in the auth middleware —
/// so a large library scan (thousands of per-file inserts) would starve every
/// interactive request (jobs list, settings save) until it finished. A small
/// pool lets reads proceed alongside the scan's writer; `busy_timeout`
/// (also set in `Db::new`) absorbs the brief moments two writers contend.
const DB_MAX_CONNECTIONS: u32 = 5;

/// Whether a SQLite path/URI refers to a private in-memory database. Such a
/// database exists only for the lifetime of a single connection, so it must be
/// pinned to a one-connection pool — see `Db::new`.
fn is_in_memory_db(db_path: &str) -> bool {
    let trimmed = db_path.trim();
    trimmed.is_empty() || trimmed == ":memory:" || trimmed.contains("mode=memory")
}

#[derive(Clone, Debug)]
pub struct Db {
    pub(crate) pool: SqlitePool,
    pub(crate) watch_dir_flags: std::sync::Arc<WatchDirSchemaFlags>,
    pub(crate) notification_target_flags: std::sync::Arc<NotificationTargetSchemaFlags>,
}

impl Db {
    pub async fn new(db_path: &str) -> Result<Self> {
        let start = std::time::Instant::now();
        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));

        // A `:memory:` database is private to each connection, so a multi-
        // connection pool would hand out several *separate* empty databases —
        // migrations would run on one connection while later queries hit an
        // un-migrated one ("no such table"). Pin in-memory databases to a
        // single shared connection; file-backed databases use the full pool.
        let max_connections = if is_in_memory_db(db_path) {
            1
        } else {
            DB_MAX_CONNECTIONS
        };

        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(max_connections)
            .connect_with(options)
            .await?;
        info!(
            target: "startup",
            "Database connection opened in {} ms",
            start.elapsed().as_millis()
        );

        // Before migrating, flag a database that Alchemist 0.2.x wrote last, so
        // startup can adopt its settings into config.toml before the projection
        // replaces them (P1-18). This has to come first: each migration commits
        // on its own, so after an interrupted run the schema version no longer
        // tells a 0.2.x database apart.
        config::flag_legacy_settings_database(&pool).await?;

        // Run migrations
        let migrate_start = std::time::Instant::now();
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| crate::error::AlchemistError::Database(e.into()))?;
        info!(
            target: "startup",
            "Database migrations completed in {} ms",
            migrate_start.elapsed().as_millis()
        );

        // Cache watch_dirs schema flags once at startup to avoid repeated PRAGMA queries.
        let check = |column: &str| {
            let pool = pool.clone();
            let column = column.to_string();
            async move {
                let row =
                    sqlx::query("SELECT name FROM pragma_table_info('watch_dirs') WHERE name = ?")
                        .bind(&column)
                        .fetch_optional(&pool)
                        .await
                        .unwrap_or(None);
                row.is_some()
            }
        };
        let watch_dir_flags = WatchDirSchemaFlags {
            has_is_recursive: check("is_recursive").await,
            has_recursive: check("recursive").await,
            has_enabled: check("enabled").await,
            has_profile_id: check("profile_id").await,
            has_extensions: check("extensions").await,
        };

        let notification_check = |column: &str| {
            let pool = pool.clone();
            let column = column.to_string();
            async move {
                let row = sqlx::query(
                    "SELECT name FROM pragma_table_info('notification_targets') WHERE name = ?",
                )
                .bind(&column)
                .fetch_optional(&pool)
                .await
                .unwrap_or(None);
                row.is_some()
            }
        };
        let notification_target_flags = NotificationTargetSchemaFlags {
            has_target_type_v2: notification_check("target_type_v2").await,
        };

        Ok(Self {
            pool,
            watch_dir_flags: std::sync::Arc::new(watch_dir_flags),
            notification_target_flags: std::sync::Arc::new(notification_target_flags),
        })
    }
}

/// Hash a session token using SHA256 for secure storage.
///
/// # Security: Timing Attack Resistance
///
/// Session tokens are hashed before storage and lookup. Token validation uses
/// SQL `WHERE token = ?` with the hashed value, so the comparison occurs in
/// SQLite rather than in Rust code. This is inherently constant-time from the
/// application's perspective because:
/// 1. The database performs the comparison, not our code
/// 2. Database query time doesn't leak information about partial matches
/// 3. No early-exit comparison in application code
///
/// This design makes timing attacks infeasible without requiring the `subtle`
/// crate for constant-time comparison.
pub(crate) fn hash_session_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", byte);
    }
    out
}

pub fn hash_api_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_in_memory_databases() {
        assert!(is_in_memory_db(":memory:"));
        assert!(is_in_memory_db(""));
        assert!(is_in_memory_db("  :memory:  "));
        assert!(is_in_memory_db("file::memory:?cache=shared&mode=memory"));
        assert!(!is_in_memory_db("alchemist.db"));
        assert!(!is_in_memory_db("/var/lib/alchemist/alchemist.db"));
    }

    #[tokio::test]
    async fn in_memory_db_stays_usable_across_queries() -> Result<()> {
        // Regression: a multi-connection pool over `:memory:` hands out
        // separate empty databases, so a write on one connection and a read on
        // another hit "no such table". Pinning in-memory databases to a single
        // connection keeps every query on the same migrated database (this is
        // the path `alchemist selftest` exercises).
        let db = Db::new(":memory:").await?;
        for i in 0..10 {
            db.add_log("info", None, &format!("selftest line {i}"))
                .await?;
        }
        let logs = db.get_logs(50, 0).await?;
        assert_eq!(logs.len(), 10);
        Ok(())
    }
}

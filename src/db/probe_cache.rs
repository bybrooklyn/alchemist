use crate::error::Result;

use super::Db;

/// Days without a read or write after which a cached probe that is no longer
/// useful is pruned.
pub const PROBE_CACHE_MAX_IDLE_DAYS: u32 = 90;
const PROBE_CACHE_PRUNE_BATCH: i64 = 5000;
const PROBE_CACHE_PRUNE_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// The inode part of a file identity. Rows written up to 1.0.0 hold
/// `dev:<n>:ino:<n>`, but the device number is not stable: btrfs, ZFS, NFS, SMB
/// and overlay mounts can get a new one each time they are mounted, and comparing
/// it then threw the whole cache away.
fn inode_identity(file_id: &str) -> &str {
    file_id.find("ino:").map_or(file_id, |at| &file_id[at..])
}

impl Db {
    pub async fn get_media_probe_cache(
        &self,
        input_path: &str,
        mtime_ns: i64,
        size_bytes: i64,
        probe_version: &str,
    ) -> Result<Option<String>> {
        self.get_media_probe_cache_with_file_id(
            input_path,
            mtime_ns,
            size_bytes,
            probe_version,
            None,
        )
        .await
    }

    /// PERF-3 cache read: looks up a cached probe by `(input_path, mtime_ns,
    /// size_bytes, probe_version)` and, when both the stored row and the
    /// caller supply a `file_id` identity hint, verifies they match before
    /// trusting the cache.
    ///
    /// Identity rules:
    /// - both `Some` and equal → cache hit
    /// - both `Some` and different → miss (the on-disk object was replaced
    ///   even though path/size/mtime collide; re-probe)
    /// - exactly one side `Some` → miss (cannot prove identity with only
    ///   half the information; re-probe rather than trust)
    /// - both `None` → hit (legacy rows / platforms without a file id)
    pub async fn get_media_probe_cache_with_file_id(
        &self,
        input_path: &str,
        mtime_ns: i64,
        size_bytes: i64,
        probe_version: &str,
        file_id: Option<&str>,
    ) -> Result<Option<String>> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT analysis_json, file_id
             FROM media_probe_cache
             WHERE input_path = ?
               AND mtime_ns = ?
               AND size_bytes = ?
               AND probe_version = ?",
        )
        .bind(input_path)
        .bind(mtime_ns)
        .bind(size_bytes)
        .bind(probe_version)
        .fetch_optional(&self.pool)
        .await?;

        let Some((cached_json, stored_file_id)) = row else {
            return Ok(None);
        };

        let identity_ok = match (stored_file_id.as_deref(), file_id) {
            (Some(stored), Some(current)) => inode_identity(stored) == inode_identity(current),
            (None, None) => true,
            // Half-known identity — don't trust a metadata-only match.
            _ => false,
        };
        if !identity_ok {
            return Ok(None);
        }

        let _ = sqlx::query(
            "UPDATE media_probe_cache
             SET last_accessed_at = CURRENT_TIMESTAMP
             WHERE input_path = ?
               AND mtime_ns = ?
               AND size_bytes = ?
               AND probe_version = ?",
        )
        .bind(input_path)
        .bind(mtime_ns)
        .bind(size_bytes)
        .bind(probe_version)
        .execute(&self.pool)
        .await;

        Ok(Some(cached_json))
    }

    pub async fn upsert_media_probe_cache(
        &self,
        input_path: &str,
        mtime_ns: i64,
        size_bytes: i64,
        probe_version: &str,
        analysis_json: &str,
    ) -> Result<()> {
        self.upsert_media_probe_cache_with_file_id(
            input_path,
            mtime_ns,
            size_bytes,
            probe_version,
            analysis_json,
            None,
        )
        .await
    }

    /// PERF-3 extension: store the optional `file_id` (inode on Unix, volume
    /// file index on Windows) alongside the cache row. When present on both
    /// the cached row and the file being checked, callers can verify that
    /// path+size+mtime really match the same on-disk object instead of a
    /// replaced inode that happens to share metadata.
    pub async fn upsert_media_probe_cache_with_file_id(
        &self,
        input_path: &str,
        mtime_ns: i64,
        size_bytes: i64,
        probe_version: &str,
        analysis_json: &str,
        file_id: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO media_probe_cache
                (input_path, mtime_ns, size_bytes, probe_version, analysis_json, file_id, updated_at, last_accessed_at)
             VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
             ON CONFLICT(input_path, mtime_ns, size_bytes, probe_version) DO UPDATE SET
                analysis_json = excluded.analysis_json,
                file_id = excluded.file_id,
                updated_at = CURRENT_TIMESTAMP,
                last_accessed_at = CURRENT_TIMESTAMP",
        )
        .bind(input_path)
        .bind(mtime_ns)
        .bind(size_bytes)
        .bind(probe_version)
        .bind(analysis_json)
        .bind(file_id)
        .execute(&self.pool)
        .await?;

        // A path holds one file at a time, so rows for its earlier contents (or
        // for another FFprobe version) can never be read again.
        sqlx::query(
            "DELETE FROM media_probe_cache
             WHERE input_path = ?
               AND NOT (mtime_ns = ? AND size_bytes = ? AND probe_version = ?)",
        )
        .bind(input_path)
        .bind(mtime_ns)
        .bind(size_bytes)
        .bind(probe_version)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Deletes cached probes idle for more than `max_idle_days` whose file is no
    /// longer in the job list, and leftovers of files that have a newer row.
    /// Files that still have a job keep their row, so re-analyzing a library
    /// stays fast however long ago it was probed. Runs in batches so the write
    /// lock is only held briefly.
    pub async fn prune_media_probe_cache(&self, max_idle_days: u32) -> Result<u64> {
        let mut total = 0u64;
        loop {
            let result = sqlx::query(
                "DELETE FROM media_probe_cache WHERE id IN (
                     SELECT c.id FROM media_probe_cache c
                     WHERE c.last_accessed_at < datetime('now', '-' || ? || ' days')
                       AND (NOT EXISTS (SELECT 1 FROM jobs j
                                        WHERE j.input_path = c.input_path
                                          AND j.archived = 0)
                            OR EXISTS (SELECT 1 FROM media_probe_cache newer
                                       WHERE newer.input_path = c.input_path
                                         AND newer.id > c.id))
                     LIMIT ?)",
            )
            .bind(max_idle_days as i64)
            .bind(PROBE_CACHE_PRUNE_BATCH)
            .execute(&self.pool)
            .await?;
            total += result.rows_affected();
            if (result.rows_affected() as i64) < PROBE_CACHE_PRUNE_BATCH {
                return Ok(total);
            }
            tokio::time::sleep(PROBE_CACHE_PRUNE_PAUSE).await;
        }
    }

    /// PERF-3: drop every cached probe whose input path lives under the
    /// supplied directory prefix. Used by the `Force full scan` flow so the
    /// next analysis pass for that watch root re-probes every file from
    /// scratch instead of trusting stale signatures.
    ///
    /// The trailing separator is preserved in the LIKE match so that
    /// `/media/movies` does not also match `/media/movies-archive`.
    pub async fn clear_media_probe_cache_under(&self, path_prefix: &str) -> Result<u64> {
        let normalized = if path_prefix.ends_with('/') || path_prefix.ends_with('\\') {
            path_prefix.to_string()
        } else if path_prefix.contains('\\') && !path_prefix.contains('/') {
            format!("{}\\", path_prefix)
        } else {
            format!("{}/", path_prefix)
        };
        // The LIKE escape character is `\`. Windows paths are full of
        // backslashes and library paths can contain `%`/`_`, so every
        // wildcard-significant character in the prefix must be escaped
        // before it is bound — otherwise the match is undefined behaviour
        // (see audit P2-29). Mirrors the search escaping in db/jobs.rs.
        let escaped = normalized
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like_pattern = format!("{}%", escaped);

        // Match exact root file *and* anything beneath it. The exact-equality
        // branch handles the edge case where a watch root is itself a file.
        let result = sqlx::query(
            "DELETE FROM media_probe_cache
             WHERE input_path = ? OR input_path LIKE ? ESCAPE '\\'",
        )
        .bind(path_prefix)
        .bind(like_pattern)
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::Db;
    use std::fs;

    fn temp_db_path(name: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("alchemist_{name}_{}.db", rand::random::<u64>()));
        path
    }

    #[tokio::test]
    async fn media_probe_cache_round_trips_and_keys_by_file_metadata() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_round_trip");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        let missing = db
            .get_media_probe_cache("/media/movie.mkv", 100, 200, "ffprobe 1")
            .await?;
        assert_eq!(missing, None);

        db.upsert_media_probe_cache(
            "/media/movie.mkv",
            100,
            200,
            "ffprobe 1",
            "{\"codec\":\"av1\"}",
        )
        .await?;

        let cached = db
            .get_media_probe_cache("/media/movie.mkv", 100, 200, "ffprobe 1")
            .await?;
        assert_eq!(cached.as_deref(), Some("{\"codec\":\"av1\"}"));

        let changed_size = db
            .get_media_probe_cache("/media/movie.mkv", 100, 201, "ffprobe 1")
            .await?;
        assert_eq!(changed_size, None);

        db.upsert_media_probe_cache(
            "/media/movie.mkv",
            100,
            200,
            "ffprobe 1",
            "{\"codec\":\"hevc\"}",
        )
        .await?;
        let updated = db
            .get_media_probe_cache("/media/movie.mkv", 100, 200, "ffprobe 1")
            .await?;
        assert_eq!(updated.as_deref(), Some("{\"codec\":\"hevc\"}"));

        drop(db);
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn file_id_mismatch_is_treated_as_cache_miss() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_file_id");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        db.upsert_media_probe_cache_with_file_id(
            "/media/movie.mkv",
            100,
            200,
            "ffprobe 1",
            "{\"codec\":\"av1\"}",
            Some("ino:1"),
        )
        .await?;

        // Same path/size/mtime but a different on-disk object → miss.
        let replaced = db
            .get_media_probe_cache_with_file_id(
                "/media/movie.mkv",
                100,
                200,
                "ffprobe 1",
                Some("ino:2"),
            )
            .await?;
        assert_eq!(replaced, None, "differing file_id must miss");

        // Matching identity → hit.
        let same = db
            .get_media_probe_cache_with_file_id(
                "/media/movie.mkv",
                100,
                200,
                "ffprobe 1",
                Some("ino:1"),
            )
            .await?;
        assert_eq!(same.as_deref(), Some("{\"codec\":\"av1\"}"));

        // Half-known identity (stored Some, caller None) → miss.
        let half = db
            .get_media_probe_cache_with_file_id("/media/movie.mkv", 100, 200, "ffprobe 1", None)
            .await?;
        assert_eq!(half, None, "half-known identity must not be trusted");

        drop(db);
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    /// Reboots and remounts can give btrfs, ZFS, NFS and SMB mounts a new device
    /// number; the file is still the same one.
    #[tokio::test]
    async fn a_new_device_number_keeps_the_cache() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_device_number");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        db.upsert_media_probe_cache_with_file_id(
            "/media/movie.mkv",
            100,
            200,
            "ffprobe 1",
            "{}",
            Some("dev:46:ino:1234"),
        )
        .await?;

        for (file_id, hit) in [
            ("dev:51:ino:1234", true),
            ("ino:1234", true),
            ("dev:46:ino:234", false),
            ("ino:234", false),
        ] {
            let cached = db
                .get_media_probe_cache_with_file_id(
                    "/media/movie.mkv",
                    100,
                    200,
                    "ffprobe 1",
                    Some(file_id),
                )
                .await?;
            assert_eq!(cached.is_some(), hit, "{file_id}");
        }

        db.pool.close().await;
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn a_new_probe_replaces_older_rows_for_the_path() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_superseded");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        db.upsert_media_probe_cache("/media/other.mkv", 1, 2, "ffprobe 1", "{}")
            .await?;
        for (mtime, size, version) in [
            (1, 2, "ffprobe 1"),
            (9, 2, "ffprobe 1"),
            (9, 3, "ffprobe 1"),
            (9, 3, "ffprobe 2"),
        ] {
            db.upsert_media_probe_cache("/media/movie.mkv", mtime, size, version, "{}")
                .await?;
        }

        let rows: Vec<(String, i64, i64, String)> = sqlx::query_as(
            "SELECT input_path, mtime_ns, size_bytes, probe_version
             FROM media_probe_cache ORDER BY input_path",
        )
        .fetch_all(&db.pool)
        .await?;
        assert_eq!(
            rows,
            [
                ("/media/movie.mkv".into(), 9, 3, "ffprobe 2".into()),
                ("/media/other.mkv".into(), 1, 2, "ffprobe 1".into()),
            ]
        );

        db.pool.close().await;
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn pruning_drops_idle_rows_without_a_job() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_prune");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        db.enqueue_job(
            std::path::Path::new("/media/tracked.mkv"),
            std::path::Path::new("/media/tracked-out.mkv"),
            std::time::SystemTime::UNIX_EPOCH,
        )
        .await?;

        // Inserted directly: the last pair is what 1.0.0 left behind when a
        // file changed.
        for (path, mtime, idle_days) in [
            ("/media/tracked.mkv", 1, 400),
            ("/media/gone.mkv", 1, 91),
            ("/media/recent.mkv", 1, 89),
            ("/media/changed.mkv", 1, 200),
            ("/media/changed.mkv", 2, 0),
        ] {
            sqlx::query(
                "INSERT INTO media_probe_cache
                     (input_path, mtime_ns, size_bytes, probe_version, analysis_json, last_accessed_at)
                 VALUES (?, ?, 1, 'ffprobe 1', '{}', datetime('now', '-' || ? || ' days'))",
            )
            .bind(path)
            .bind(mtime)
            .bind(idle_days)
            .execute(&db.pool)
            .await?;
        }

        assert_eq!(db.prune_media_probe_cache(90).await?, 2);
        let left: Vec<(String, i64)> = sqlx::query_as(
            "SELECT input_path, mtime_ns FROM media_probe_cache ORDER BY input_path",
        )
        .fetch_all(&db.pool)
        .await?;
        assert_eq!(
            left,
            [
                ("/media/changed.mkv".into(), 2),
                ("/media/recent.mkv".into(), 1),
                ("/media/tracked.mkv".into(), 1),
            ]
        );

        db.pool.close().await;
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_rows_without_file_id_still_hit() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_legacy_file_id");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        // Row written by the pre-PERF-3 path: no file_id stored.
        db.upsert_media_probe_cache(
            "/media/legacy.mkv",
            1,
            2,
            "ffprobe 1",
            "{\"codec\":\"hevc\"}",
        )
        .await?;

        let hit = db
            .get_media_probe_cache_with_file_id("/media/legacy.mkv", 1, 2, "ffprobe 1", None)
            .await?;
        assert_eq!(hit.as_deref(), Some("{\"codec\":\"hevc\"}"));

        drop(db);
        let _ = fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn clear_under_prefix_handles_windows_and_wildcard_paths() -> anyhow::Result<()> {
        let db_path = temp_db_path("probe_cache_clear_prefix");
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        // Windows-style prefix: backslashes must not be interpreted as LIKE
        // escape sequences.
        db.upsert_media_probe_cache("C:\\Users\\me\\movies\\a.mkv", 1, 2, "ffprobe 1", "{}")
            .await?;
        db.upsert_media_probe_cache("C:\\Users\\me\\music\\b.mp3", 1, 2, "ffprobe 1", "{}")
            .await?;
        let removed = db
            .clear_media_probe_cache_under("C:\\Users\\me\\movies")
            .await?;
        assert_eq!(removed, 1, "only the movies row should be cleared");
        assert!(
            db.get_media_probe_cache("C:\\Users\\me\\music\\b.mp3", 1, 2, "ffprobe 1")
                .await?
                .is_some(),
            "the music row must survive"
        );

        // Underscore in the prefix must be a literal, not a single-char
        // wildcard.
        db.upsert_media_probe_cache("/media/season_01/ep.mkv", 1, 2, "ffprobe 1", "{}")
            .await?;
        db.upsert_media_probe_cache("/media/seasonX01/ep.mkv", 1, 2, "ffprobe 1", "{}")
            .await?;
        let removed = db.clear_media_probe_cache_under("/media/season_01").await?;
        assert_eq!(
            removed, 1,
            "underscore must match literally, not as wildcard"
        );
        assert!(
            db.get_media_probe_cache("/media/seasonX01/ep.mkv", 1, 2, "ffprobe 1")
                .await?
                .is_some(),
        );

        drop(db);
        let _ = fs::remove_file(db_path);
        Ok(())
    }
}

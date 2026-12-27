use crate::error::Result;
use sqlx::Row;

use super::Db;
use super::timed_query;
use super::types::*;

impl Db {
    pub async fn get_status_counts(&self) -> Result<Vec<(String, i64)>> {
        let pool = &self.pool;
        timed_query("get_status_counts", || async {
            let rows = sqlx::query(
                "SELECT status, COUNT(*) as count
                 FROM jobs
                 WHERE archived = 0
                 GROUP BY status",
            )
            .fetch_all(pool)
            .await?;

            Ok(rows
                .into_iter()
                .map(|row| (row.get("status"), row.get("count")))
                .collect())
        })
        .await
    }

    pub async fn get_stats(&self) -> Result<serde_json::Value> {
        let pool = &self.pool;
        timed_query("get_stats", || async {
            let stats = sqlx::query(
                "SELECT status, count(*) as count FROM jobs WHERE archived = 0 GROUP BY status",
            )
            .fetch_all(pool)
            .await?;

            let mut map = serde_json::Map::new();
            for row in stats {
                use sqlx::Row;
                let status: String = row.get("status");
                let count: i64 = row.get("count");
                map.insert(status, serde_json::Value::Number(count.into()));
            }

            Ok(serde_json::Value::Object(map))
        })
        .await
    }

    /// Save encode statistics
    pub async fn save_encode_stats(&self, stats: EncodeStatsInput) -> Result<()> {
        let result = sqlx::query(
            "INSERT INTO encode_stats
             (job_id, input_size_bytes, output_size_bytes, compression_ratio,
              encode_time_seconds, encode_speed, avg_bitrate_kbps, vmaf_score, output_codec,
              source_chapter_count, output_chapter_count)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(job_id) DO UPDATE SET
             input_size_bytes = excluded.input_size_bytes,
             output_size_bytes = excluded.output_size_bytes,
             compression_ratio = excluded.compression_ratio,
             encode_time_seconds = excluded.encode_time_seconds,
             encode_speed = excluded.encode_speed,
             avg_bitrate_kbps = excluded.avg_bitrate_kbps,
             vmaf_score = excluded.vmaf_score,
             output_codec = excluded.output_codec,
             source_chapter_count = excluded.source_chapter_count,
             output_chapter_count = excluded.output_chapter_count",
        )
        .bind(stats.job_id)
        .bind(stats.input_size as i64)
        .bind(stats.output_size as i64)
        .bind(stats.compression_ratio)
        .bind(stats.encode_time)
        .bind(stats.encode_speed)
        .bind(stats.avg_bitrate)
        .bind(stats.vmaf_score)
        .bind(stats.output_codec)
        .bind(stats.source_chapter_count)
        .bind(stats.output_chapter_count)
        .execute(&self.pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(crate::error::AlchemistError::Database(
                sqlx::Error::RowNotFound,
            ));
        }

        Ok(())
    }

    /// Record a single encode attempt outcome
    pub async fn insert_encode_attempt(&self, input: EncodeAttemptInput) -> Result<()> {
        sqlx::query(
            "INSERT INTO encode_attempts
             (job_id, attempt_number, started_at, finished_at, outcome,
              failure_code, failure_summary, input_size_bytes, output_size_bytes,
              encode_time_seconds)
             VALUES (?, ?, ?, datetime('now'), ?, ?, ?, ?, ?, ?)",
        )
        .bind(input.job_id)
        .bind(input.attempt_number)
        .bind(input.started_at)
        .bind(input.outcome)
        .bind(input.failure_code)
        .bind(input.failure_summary)
        .bind(input.input_size_bytes)
        .bind(input.output_size_bytes)
        .bind(input.encode_time_seconds)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Get all encode attempts for a job in insertion order so reruns stay chronological.
    pub async fn get_encode_attempts_by_job(&self, job_id: i64) -> Result<Vec<EncodeAttempt>> {
        let attempts = sqlx::query_as::<_, EncodeAttempt>(
            "SELECT id, job_id, attempt_number, started_at, finished_at, outcome,
                    failure_code, failure_summary, input_size_bytes, output_size_bytes,
                    encode_time_seconds, created_at
             FROM encode_attempts
             WHERE job_id = ?
             ORDER BY created_at ASC, id ASC",
        )
        .bind(job_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(attempts)
    }

    /// Lightweight lookup used by the metrics subscriber. Returns `None` when
    /// the encode_stats row has not been written yet (rare; can happen if a
    /// terminal status fires before the finalizer persists stats).
    pub async fn get_encode_completion_summary(
        &self,
        job_id: i64,
    ) -> Result<Option<EncodeCompletionSummary>> {
        let row = sqlx::query_as::<_, EncodeCompletionSummary>(
            "SELECT output_codec AS codec, encode_time_seconds
             FROM encode_stats
             WHERE job_id = ?",
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn get_encode_stats_by_job_id(&self, job_id: i64) -> Result<DetailedEncodeStats> {
        let stats = sqlx::query_as::<_, DetailedEncodeStats>(
            "SELECT
                e.job_id,
                j.input_path,
                e.input_size_bytes,
                e.output_size_bytes,
                e.compression_ratio,
                e.encode_time_seconds,
                e.encode_speed,
                e.avg_bitrate_kbps,
                e.vmaf_score,
                e.source_chapter_count,
                e.output_chapter_count,
                e.created_at
             FROM encode_stats e
             JOIN jobs j ON e.job_id = j.id
             WHERE e.job_id = ?",
        )
        .bind(job_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(stats)
    }

    pub async fn get_queue_eta_estimate(
        &self,
        concurrent_limit: usize,
        sample_limit: i64,
    ) -> Result<QueueEtaEstimate> {
        let pool = &self.pool;
        timed_query("get_queue_eta_estimate", || async {
            let remaining_jobs: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)
                 FROM jobs
                 WHERE archived = 0
                   AND status IN ('queued', 'analyzing', 'encoding', 'remuxing', 'resuming')",
            )
            .fetch_one(pool)
            .await?;

            let sample = sqlx::query(
                "SELECT COUNT(*) AS sample_size, AVG(encode_time_seconds) AS avg_seconds
                 FROM (
                    SELECT encode_time_seconds
                    FROM encode_stats
                    WHERE encode_time_seconds > 0
                    ORDER BY created_at DESC
                    LIMIT ?
                 )",
            )
            .bind(sample_limit.max(1))
            .fetch_one(pool)
            .await?;

            let sample_size: i64 = sample.get("sample_size");
            let avg_seconds: Option<f64> = sample.try_get("avg_seconds")?;
            let est_seconds_remaining = match (remaining_jobs, sample_size, avg_seconds) {
                (remaining, samples, Some(avg)) if remaining > 0 && samples > 0 && avg > 0.0 => {
                    let concurrency = concurrent_limit.max(1) as f64;
                    Some(((remaining as f64 * avg) / concurrency).ceil() as i64)
                }
                _ => None,
            };

            Ok(QueueEtaEstimate {
                remaining_jobs,
                est_seconds_remaining,
                sample_size,
            })
        })
        .await
    }

    pub async fn get_aggregated_stats(&self) -> Result<AggregatedStats> {
        let pool = &self.pool;
        timed_query("get_aggregated_stats", || async {
            let row = sqlx::query(
                "SELECT
                    (SELECT COUNT(*) FROM jobs WHERE archived = 0) as total_jobs,
                    (SELECT COUNT(*) FROM jobs WHERE status = 'completed' AND archived = 0) as completed_jobs,
                    COALESCE(SUM(e.input_size_bytes), 0) as total_input_size,
                    COALESCE(SUM(e.output_size_bytes), 0) as total_output_size,
                    AVG(e.vmaf_score) as avg_vmaf,
                    COALESCE(SUM(e.encode_time_seconds), 0.0) as total_encode_time
                 FROM encode_stats e
                 JOIN jobs j ON e.job_id = j.id
                 WHERE j.archived = 0",
            )
            .fetch_one(pool)
            .await?;

            Ok(AggregatedStats {
                total_jobs: row.get("total_jobs"),
                completed_jobs: row.get("completed_jobs"),
                total_input_size: row.get("total_input_size"),
                total_output_size: row.get("total_output_size"),
                avg_vmaf: row.get("avg_vmaf"),
                total_encode_time_seconds: row.get("total_encode_time"),
            })
        })
        .await
    }

    /// Get daily statistics for the last N days (for time-series charts)
    pub async fn get_daily_stats(&self, days: i32) -> Result<Vec<DailyStats>> {
        let pool = &self.pool;
        let days_str = format!("{} days", days);
        timed_query("get_daily_stats", || async {
            let rows = sqlx::query(
                "SELECT
                    DATE(e.created_at) as date,
                    COUNT(*) as jobs_completed,
                    COALESCE(SUM(e.input_size_bytes - e.output_size_bytes), 0) as bytes_saved,
                    COALESCE(SUM(e.input_size_bytes), 0) as total_input_bytes,
                    COALESCE(SUM(e.output_size_bytes), 0) as total_output_bytes
                 FROM encode_stats e
                 WHERE e.created_at >= datetime('now', 'start of day', '-' || ?)
                 GROUP BY date
                 ORDER BY date ASC",
            )
            .bind(&days_str)
            .fetch_all(pool)
            .await?;

            let stats = rows
                .iter()
                .map(|row| DailyStats {
                    date: row.get("date"),
                    jobs_completed: row.get("jobs_completed"),
                    bytes_saved: row.get("bytes_saved"),
                    total_input_bytes: row.get("total_input_bytes"),
                    total_output_bytes: row.get("total_output_bytes"),
                })
                .collect();

            Ok(stats)
        })
        .await
    }

    /// Get detailed per-job encoding statistics (most recent first)
    pub async fn get_detailed_encode_stats(&self, limit: i32) -> Result<Vec<DetailedEncodeStats>> {
        let pool = &self.pool;
        timed_query("get_detailed_encode_stats", || async {
            let stats = sqlx::query_as::<_, DetailedEncodeStats>(
                "SELECT
                    e.job_id,
                    j.input_path,
                    e.input_size_bytes,
                    e.output_size_bytes,
                    e.compression_ratio,
                    e.encode_time_seconds,
                    e.encode_speed,
                    e.avg_bitrate_kbps,
                    e.vmaf_score,
                    e.source_chapter_count,
                    e.output_chapter_count,
                    e.created_at
                 FROM encode_stats e
                 JOIN jobs j ON e.job_id = j.id
                 ORDER BY e.created_at DESC
                 LIMIT ?",
            )
            .bind(limit)
            .fetch_all(pool)
            .await?;

            Ok(stats)
        })
        .await
    }

    pub async fn get_savings_summary(&self) -> Result<SavingsSummary> {
        let pool = &self.pool;
        timed_query("get_savings_summary", || async {
            let totals = sqlx::query(
                "SELECT
                    COALESCE(SUM(input_size_bytes), 0) as total_input_bytes,
                    COALESCE(SUM(output_size_bytes), 0) as total_output_bytes,
                    COUNT(*) as job_count
                 FROM encode_stats
                 WHERE output_size_bytes IS NOT NULL",
            )
            .fetch_one(pool)
            .await?;

            let total_input_bytes: i64 = totals.get("total_input_bytes");
            let total_output_bytes: i64 = totals.get("total_output_bytes");
            let job_count: i64 = totals.get("job_count");
            let total_bytes_saved = (total_input_bytes - total_output_bytes).max(0);
            let savings_percent = if total_input_bytes > 0 {
                (total_bytes_saved as f64 / total_input_bytes as f64) * 100.0
            } else {
                0.0
            };

            let savings_by_codec = sqlx::query(
                "SELECT
                    COALESCE(NULLIF(TRIM(e.output_codec), ''), 'unknown') as codec,
                    COALESCE(SUM(e.input_size_bytes - e.output_size_bytes), 0) as bytes_saved,
                    COUNT(*) as job_count
                 FROM encode_stats e
                 JOIN jobs j ON j.id = e.job_id
                 WHERE e.output_size_bytes IS NOT NULL
                 GROUP BY codec
                 ORDER BY bytes_saved DESC, codec ASC",
            )
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|row| CodecSavings {
                codec: row.get("codec"),
                bytes_saved: row.get("bytes_saved"),
                job_count: row.get("job_count"),
            })
            .collect::<Vec<_>>();

            let savings_over_time = sqlx::query(
                "SELECT
                    DATE(e.created_at) as date,
                    COALESCE(SUM(e.input_size_bytes - e.output_size_bytes), 0) as bytes_saved
                 FROM encode_stats e
                 WHERE e.output_size_bytes IS NOT NULL
                   AND e.created_at >= datetime('now', 'start of day', '-30 days')
                 GROUP BY date
                 ORDER BY date ASC",
            )
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|row| DailySavings {
                date: row.get("date"),
                bytes_saved: row.get("bytes_saved"),
            })
            .collect::<Vec<_>>();

            Ok(SavingsSummary {
                total_input_bytes,
                total_output_bytes,
                total_bytes_saved,
                savings_percent,
                job_count,
                savings_by_codec,
                savings_over_time,
            })
        })
        .await
    }

    pub async fn get_job_stats(&self) -> Result<JobStats> {
        let pool = &self.pool;
        timed_query("get_job_stats", || async {
            let rows = sqlx::query(
                "SELECT status, COUNT(*) as count FROM jobs WHERE archived = 0 GROUP BY status",
            )
            .fetch_all(pool)
            .await?;

            let mut stats = JobStats::default();
            for row in rows {
                let status_str: String = row.get("status");
                let count: i64 = row.get("count");

                match status_str.as_str() {
                    "queued" => stats.queued += count,
                    "encoding" | "analyzing" | "remuxing" | "resuming" => stats.active += count,
                    "completed" => stats.completed += count,
                    "failed" | "cancelled" => stats.failed += count,
                    _ => {}
                }
            }
            Ok(stats)
        })
        .await
    }

    pub async fn get_daily_summary_stats(&self) -> Result<DailySummaryStats> {
        let pool = &self.pool;
        timed_query("get_daily_summary_stats", || async {
            // Timestamp columns are stored in UTC. To bucket by the user's
            // LOCAL calendar day the modifiers must run in order: shift now to
            // local wall-clock, snap to local midnight, then convert back to
            // UTC so the boundary compares correctly against UTC-stored values.
            let row = sqlx::query(
                "SELECT
                    COALESCE(SUM(CASE WHEN status = 'completed' AND updated_at >= datetime('now', 'localtime', 'start of day', 'utc') THEN 1 ELSE 0 END), 0) AS completed,
                    COALESCE(SUM(CASE WHEN status = 'failed' AND updated_at >= datetime('now', 'localtime', 'start of day', 'utc') THEN 1 ELSE 0 END), 0) AS failed,
                    COALESCE(SUM(CASE WHEN status = 'skipped' AND updated_at >= datetime('now', 'localtime', 'start of day', 'utc') THEN 1 ELSE 0 END), 0) AS skipped
                 FROM jobs
                 WHERE archived = 0",
            )
            .fetch_one(pool)
            .await?;

            let completed: i64 = row.get("completed");
            let failed: i64 = row.get("failed");
            let skipped: i64 = row.get("skipped");

            let bytes_row = sqlx::query(
                "SELECT COALESCE(SUM(input_size_bytes - output_size_bytes), 0) AS bytes_saved
                 FROM encode_stats
                 WHERE created_at >= datetime('now', 'localtime', 'start of day', 'utc')",
            )
            .fetch_one(pool)
            .await?;
            let bytes_saved: i64 = bytes_row.get("bytes_saved");

            let failure_rows = sqlx::query(
                "SELECT f.code AS code, COUNT(*) AS count
                 FROM job_failure_explanations f
                 JOIN jobs j ON j.id = f.job_id
                 WHERE f.updated_at >= datetime('now', 'localtime', 'start of day', 'utc')
                   AND j.archived = 0
                 GROUP BY f.code
                 ORDER BY count DESC, code ASC
                 LIMIT 3",
            )
            .fetch_all(pool)
            .await?;
            let top_failure_reasons = failure_rows
                .into_iter()
                .map(|row| row.get::<String, _>("code"))
                .collect::<Vec<_>>();

            let skip_rows = sqlx::query(
                "SELECT COALESCE(d.reason_code, d.action) AS code, COUNT(*) AS count
                 FROM decisions d
                 JOIN jobs j ON j.id = d.job_id
                 WHERE d.action = 'skip'
                   AND d.created_at >= datetime('now', 'localtime', 'start of day', 'utc')
                   AND j.archived = 0
                 GROUP BY COALESCE(d.reason_code, d.action)
                 ORDER BY count DESC, code ASC
                 LIMIT 3",
            )
            .fetch_all(pool)
            .await?;
            let top_skip_reasons = skip_rows
                .into_iter()
                .map(|row| row.get::<String, _>("code"))
                .collect::<Vec<_>>();

            Ok(DailySummaryStats {
                completed,
                failed,
                skipped,
                bytes_saved,
                top_failure_reasons,
                top_skip_reasons,
            })
        })
        .await
    }

    pub async fn get_skip_reason_counts(&self) -> Result<Vec<(String, i64)>> {
        let pool = &self.pool;
        timed_query("get_skip_reason_counts", || async {
            // Local-day boundary in UTC terms: 'localtime' -> 'start of day'
            // (local midnight) -> 'utc' to match UTC-stored created_at values.
            let rows = sqlx::query(
                "SELECT COALESCE(d.reason_code, d.action) AS code, COUNT(*) AS count
                 FROM decisions d
                 JOIN jobs j ON j.id = d.job_id
                 WHERE d.action = 'skip'
                   AND d.created_at >= datetime('now', 'localtime', 'start of day', 'utc')
                   AND j.archived = 0
                 GROUP BY COALESCE(d.reason_code, d.action)
                 ORDER BY count DESC, code ASC
                 LIMIT 20",
            )
            .fetch_all(pool)
            .await?;
            Ok(rows
                .into_iter()
                .map(|row| {
                    let code: String = row.get("code");
                    let count: i64 = row.get("count");
                    (code, count)
                })
                .collect())
        })
        .await
    }

    /// Top skip reasons inside a sliding `window_days` window (e.g. 1, 7, 30).
    /// Returns at most 20 rows ordered by `count` descending.
    pub async fn get_skip_reason_counts_windowed(
        &self,
        window_days: i32,
    ) -> Result<Vec<ReasonCodeCount>> {
        let pool = &self.pool;
        let window = format!("-{} days", window_days.max(1));
        timed_query("get_skip_reason_counts_windowed", || async {
            let rows = sqlx::query(
                "SELECT COALESCE(d.reason_code, d.action) AS code,
                        COUNT(*) AS count,
                        MAX(d.created_at) AS last_seen
                 FROM decisions d
                 JOIN jobs j ON j.id = d.job_id
                 WHERE d.action = 'skip'
                   AND d.created_at >= datetime('now', ?)
                   AND j.archived = 0
                 GROUP BY COALESCE(d.reason_code, d.action)
                 ORDER BY count DESC, code ASC
                 LIMIT 20",
            )
            .bind(&window)
            .fetch_all(pool)
            .await?;
            Ok(rows
                .into_iter()
                .map(|row| ReasonCodeCount {
                    code: row.get("code"),
                    count: row.get("count"),
                    last_seen: row.get("last_seen"),
                    trend: None,
                })
                .collect())
        })
        .await
    }

    /// Top failure codes from `job_failure_explanations` inside a sliding
    /// `window_days` window. Returns at most 20 rows ordered by `count`
    /// descending.
    pub async fn get_failure_code_counts(&self, window_days: i32) -> Result<Vec<ReasonCodeCount>> {
        let pool = &self.pool;
        let window = format!("-{} days", window_days.max(1));
        timed_query("get_failure_code_counts", || async {
            let rows = sqlx::query(
                "SELECT f.code AS code,
                        COUNT(*) AS count,
                        MAX(f.updated_at) AS last_seen
                 FROM job_failure_explanations f
                 JOIN jobs j ON j.id = f.job_id
                 WHERE f.updated_at >= datetime('now', ?)
                   AND j.archived = 0
                 GROUP BY f.code
                 ORDER BY count DESC, code ASC
                 LIMIT 20",
            )
            .bind(&window)
            .fetch_all(pool)
            .await?;
            Ok(rows
                .into_iter()
                .map(|row| ReasonCodeCount {
                    code: row.get("code"),
                    count: row.get("count"),
                    last_seen: row.get("last_seen"),
                    trend: None,
                })
                .collect())
        })
        .await
    }

    /// OBS-3 trend support: returns `(code -> bucket counts)` over the
    /// window. Buckets are 1-hour wide for a 24h window and 1-day wide
    /// otherwise. The bucket array is always exactly `num_buckets` long
    /// and ordered oldest → newest so it can render directly as a
    /// sparkline. Bucket 0 is the oldest, bucket `num_buckets-1` is
    /// the most recent.
    pub async fn get_skip_reason_trend(
        &self,
        window_days: i32,
        num_buckets: usize,
    ) -> Result<std::collections::HashMap<String, Vec<i64>>> {
        let bucket_seconds = bucket_seconds_for(window_days, num_buckets);
        let window = format!("-{} days", window_days.max(1));
        let rows = sqlx::query(
            "SELECT COALESCE(d.reason_code, d.action) AS code,
                    CAST((strftime('%s','now') - strftime('%s', d.created_at)) AS INTEGER) AS age_secs
             FROM decisions d
             JOIN jobs j ON j.id = d.job_id
             WHERE d.action = 'skip'
               AND d.created_at >= datetime('now', ?)
               AND j.archived = 0",
        )
        .bind(&window)
        .fetch_all(&self.pool)
        .await?;
        Ok(bucketize_rows(
            rows,
            bucket_seconds,
            num_buckets,
            "code",
            "age_secs",
        ))
    }

    pub async fn get_failure_code_trend(
        &self,
        window_days: i32,
        num_buckets: usize,
    ) -> Result<std::collections::HashMap<String, Vec<i64>>> {
        let bucket_seconds = bucket_seconds_for(window_days, num_buckets);
        let window = format!("-{} days", window_days.max(1));
        let rows = sqlx::query(
            "SELECT f.code AS code,
                    CAST((strftime('%s','now') - strftime('%s', f.updated_at)) AS INTEGER) AS age_secs
             FROM job_failure_explanations f
             JOIN jobs j ON j.id = f.job_id
             WHERE f.updated_at >= datetime('now', ?)
               AND j.archived = 0",
        )
        .bind(&window)
        .fetch_all(&self.pool)
        .await?;
        Ok(bucketize_rows(
            rows,
            bucket_seconds,
            num_buckets,
            "code",
            "age_secs",
        ))
    }
}

fn bucket_seconds_for(window_days: i32, num_buckets: usize) -> i64 {
    let total_seconds = (window_days.max(1) as i64) * 86_400;
    (total_seconds / num_buckets.max(1) as i64).max(1)
}

fn bucketize_rows(
    rows: Vec<sqlx::sqlite::SqliteRow>,
    bucket_seconds: i64,
    num_buckets: usize,
    code_col: &str,
    age_col: &str,
) -> std::collections::HashMap<String, Vec<i64>> {
    let mut out: std::collections::HashMap<String, Vec<i64>> = std::collections::HashMap::new();
    for row in rows {
        let code: String = row.get(code_col);
        let age: i64 = row.get(age_col);
        if age < 0 {
            continue;
        }
        // Bucket 0 = oldest. Convert "seconds ago" → bucket index.
        let bucket_from_recent = (age / bucket_seconds) as usize;
        if bucket_from_recent >= num_buckets {
            continue;
        }
        let bucket_index = num_buckets - 1 - bucket_from_recent;
        let entry = out.entry(code).or_insert_with(|| vec![0; num_buckets]);
        entry[bucket_index] += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::SystemTime;

    #[tokio::test]
    async fn get_aggregated_stats_excludes_archived_jobs()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_stats_archived_{}.db", token));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        // 1. Enqueue two jobs
        let input1 = Path::new("/tmp/stats1.mkv");
        let input2 = Path::new("/tmp/stats2.mkv");
        db.enqueue_job(input1, Path::new("/tmp/out1.mkv"), SystemTime::UNIX_EPOCH)
            .await?;
        db.enqueue_job(input2, Path::new("/tmp/out2.mkv"), SystemTime::UNIX_EPOCH)
            .await?;

        let input1_str = input1
            .to_str()
            .ok_or_else(|| std::io::Error::other("invalid path1"))?;
        let input2_str = input2
            .to_str()
            .ok_or_else(|| std::io::Error::other("invalid path2"))?;

        let job1 = db
            .get_job_by_input_path(input1_str)
            .await?
            .ok_or_else(|| std::io::Error::other("missing job1"))?;
        let job2 = db
            .get_job_by_input_path(input2_str)
            .await?
            .ok_or_else(|| std::io::Error::other("missing job2"))?;

        // 2. Mark both as completed with stats
        db.update_job_status(job1.id, JobState::Completed).await?;
        db.update_job_status(job2.id, JobState::Completed).await?;

        db.save_encode_stats(EncodeStatsInput {
            job_id: job1.id,
            input_size: 1000,
            output_size: 600,
            compression_ratio: 0.6,
            encode_time: 10.0,
            encode_speed: 1.0,
            avg_bitrate: 1000.0,
            vmaf_score: Some(90.0),
            output_codec: Some("hevc".into()),
            source_chapter_count: None,
            output_chapter_count: None,
        })
        .await?;

        db.save_encode_stats(EncodeStatsInput {
            job_id: job2.id,
            input_size: 1000,
            output_size: 400,
            compression_ratio: 0.4,
            encode_time: 10.0,
            encode_speed: 1.0,
            avg_bitrate: 1000.0,
            vmaf_score: Some(80.0),
            output_codec: Some("hevc".into()),
            source_chapter_count: None,
            output_chapter_count: None,
        })
        .await?;

        // 3. Verify aggregated stats include both
        let stats = db.get_aggregated_stats().await?;
        assert_eq!(stats.completed_jobs, 2);
        assert_eq!(stats.total_input_size, 2000);
        assert_eq!(stats.total_output_size, 1000);

        // 4. Archive job1 and verify stats only include job2
        sqlx::query("UPDATE jobs SET archived = 1 WHERE id = ?")
            .bind(job1.id)
            .execute(&db.pool)
            .await?;

        let stats = db.get_aggregated_stats().await?;
        assert_eq!(stats.completed_jobs, 1);
        assert_eq!(stats.total_input_size, 1000);
        assert_eq!(stats.total_output_size, 400);
        assert_eq!(stats.avg_vmaf, Some(80.0));

        // get_stats() must also drop archived rows from its status map.
        let raw_stats = db.get_stats().await?;
        let completed = raw_stats
            .get("completed")
            .and_then(|value| value.as_i64())
            .unwrap_or(0);
        assert_eq!(completed, 1, "get_stats should exclude archived jobs");

        drop(db);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn queue_eta_uses_recent_encode_samples_and_concurrency()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_queue_eta_{}.db", token));
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        for i in 0..5 {
            db.enqueue_job(
                Path::new(&format!("/tmp/eta-{i}.mkv")),
                Path::new(&format!("/tmp/eta-{i}.out.mkv")),
                SystemTime::UNIX_EPOCH,
            )
            .await?;
        }

        for (path, encode_time) in [("/tmp/eta-0.mkv", 20.0), ("/tmp/eta-1.mkv", 40.0)] {
            let job = db
                .get_job_by_input_path(path)
                .await?
                .ok_or_else(|| std::io::Error::other("missing completed sample job"))?;
            db.update_job_status(job.id, JobState::Completed).await?;
            db.save_encode_stats(EncodeStatsInput {
                job_id: job.id,
                input_size: 1000,
                output_size: 500,
                compression_ratio: 0.5,
                encode_time,
                encode_speed: 1.0,
                avg_bitrate: 1000.0,
                vmaf_score: Some(90.0),
                output_codec: Some("hevc".into()),
                source_chapter_count: None,
                output_chapter_count: None,
            })
            .await?;
        }

        let estimate = db.get_queue_eta_estimate(2, 20).await?;
        assert_eq!(estimate.remaining_jobs, 3);
        assert_eq!(estimate.sample_size, 2);
        assert_eq!(estimate.est_seconds_remaining, Some(45));

        drop(db);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn reason_trends_exclude_archived_jobs()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use crate::explanations::failure_from_summary;

        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_reason_archived_{}.db", token));
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;

        let input = Path::new("/tmp/reason_archived.mkv");
        db.enqueue_job(
            input,
            Path::new("/tmp/reason_archived_out.mkv"),
            SystemTime::UNIX_EPOCH,
        )
        .await?;
        let job = db
            .get_job_by_input_path(
                input
                    .to_str()
                    .ok_or_else(|| std::io::Error::other("path"))?,
            )
            .await?
            .ok_or_else(|| std::io::Error::other("missing job"))?;

        db.add_decision(job.id, "skip", "Already AV1 10-bit")
            .await?;
        db.upsert_job_failure_explanation(job.id, &failure_from_summary("ffmpeg crashed"))
            .await?;

        // Before archiving, both the skip reason and the failure code appear.
        assert!(
            !db.get_skip_reason_counts_windowed(7).await?.is_empty(),
            "skip reason should be visible before archive"
        );
        assert!(
            !db.get_failure_code_counts(7).await?.is_empty(),
            "failure code should be visible before archive"
        );

        // Archiving the job must drop it from every reason query.
        sqlx::query("UPDATE jobs SET archived = 1 WHERE id = ?")
            .bind(job.id)
            .execute(&db.pool)
            .await?;

        assert!(
            db.get_skip_reason_counts_windowed(7).await?.is_empty(),
            "archived job must not contribute to windowed skip reasons"
        );
        assert!(
            db.get_failure_code_counts(7).await?.is_empty(),
            "archived job must not contribute to failure code counts"
        );
        assert!(
            db.get_skip_reason_counts().await?.is_empty(),
            "archived job must not contribute to today's skip reasons"
        );
        assert!(
            db.get_skip_reason_trend(7, 7).await?.is_empty(),
            "archived job must not contribute to the skip trend"
        );
        assert!(
            db.get_failure_code_trend(7, 7).await?.is_empty(),
            "archived job must not contribute to the failure trend"
        );

        drop(db);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }
}

use crate::error::{AlchemistError, Result};
use crate::media::ffmpeg::{
    FFmpegCommandBuilder, FFmpegProgress, FFmpegProgressState, is_progress_fragment,
};
use crate::media::pipeline::TranscodePlan;
use crate::system::hardware::HardwareInfo;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;
use tracing::{error, info, warn};

/// How long FFmpeg may keep printing progress reports without the encode moving
/// before it is treated as hung. The silence watchdog (no stderr at all for
/// 120s) does not catch this: a wedged hardware encoder can leave FFmpeg's main
/// loop emitting `progress=continue` ticks with the same frame, size and
/// timestamp forever. Ten minutes is far longer than any legitimate pause
/// (an input seek, a slow first 4K frame).
const PROGRESS_STALL_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// Tracks whether reported progress is still advancing.
#[derive(Debug)]
struct ProgressWatchdog {
    last_position: Option<(u64, u64, i64)>,
    last_advance: std::time::Instant,
    limit: std::time::Duration,
}

impl ProgressWatchdog {
    fn new(limit: std::time::Duration, now: std::time::Instant) -> Self {
        Self {
            last_position: None,
            last_advance: now,
            limit,
        }
    }

    /// Records one progress tick. Returns true once the frame count, output
    /// size and output timestamp have all stood still for longer than the limit.
    fn observe(&mut self, progress: &FFmpegProgress, now: std::time::Instant) -> bool {
        let position = (
            progress.frame,
            progress.total_size,
            (progress.time_seconds * 1000.0) as i64,
        );
        match self.last_position {
            Some(previous)
                if position.0 <= previous.0
                    && position.1 <= previous.1
                    && position.2 <= previous.2 =>
            {
                now.duration_since(self.last_advance) >= self.limit
            }
            _ => {
                self.last_position = Some(position);
                self.last_advance = now;
                false
            }
        }
    }
}

pub struct Transcoder {
    // std::sync::Mutex is intentional: critical sections never cross .await boundaries,
    // so there is no deadlock risk. Contention is negligible (≤ concurrent_jobs entries).
    cancel_channels: Arc<Mutex<HashMap<i64, oneshot::Sender<()>>>>,
    pending_cancels: Arc<Mutex<HashSet<i64>>>,
    pub(crate) cancel_requested: Arc<tokio::sync::RwLock<HashSet<i64>>>,
}

pub struct TranscodeRequest<'a> {
    pub job_id: Option<i64>,
    pub input: &'a Path,
    pub output: &'a Path,
    pub hw_info: Option<&'a HardwareInfo>,
    pub dry_run: bool,
    pub metadata: &'a crate::media::pipeline::MediaMetadata,
    pub plan: &'a TranscodePlan,
    pub observer: Option<Arc<dyn ExecutionObserver>>,
    pub clip_start_seconds: Option<f64>,
    pub clip_duration_seconds: Option<f64>,
}

#[allow(async_fn_in_trait)]
#[trait_variant::make(AsyncExecutionObserver: Send)]
pub trait LocalExecutionObserver {
    async fn on_log(&self, message: String);
    async fn on_progress(&self, progress: FFmpegProgress, total_duration: f64);
}

// The transcoder stores a trait object, so keep a dyn-safe adapter at the boundary
// while letting implementers use native async trait methods.
pub trait ExecutionObserver: Send + Sync {
    fn on_log(&self, message: String) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    fn on_progress(
        &self,
        progress: FFmpegProgress,
        total_duration: f64,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

impl<T> ExecutionObserver for T
where
    T: AsyncExecutionObserver + Send + Sync,
{
    fn on_log(&self, message: String) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(AsyncExecutionObserver::on_log(self, message))
    }

    fn on_progress(
        &self,
        progress: FFmpegProgress,
        total_duration: f64,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(AsyncExecutionObserver::on_progress(
            self,
            progress,
            total_duration,
        ))
    }
}

impl Default for Transcoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Transcoder {
    pub fn new() -> Self {
        Self {
            cancel_channels: Arc::new(Mutex::new(HashMap::new())),
            pending_cancels: Arc::new(Mutex::new(HashSet::new())),
            cancel_requested: Arc::new(tokio::sync::RwLock::new(HashSet::new())),
        }
    }

    pub async fn is_cancel_requested(&self, job_id: i64) -> bool {
        self.cancel_requested.read().await.contains(&job_id)
    }

    pub async fn remove_cancel_request(&self, job_id: i64) {
        self.cancel_requested.write().await.remove(&job_id);
    }

    pub async fn add_cancel_request(&self, job_id: i64) {
        self.cancel_requested.write().await.insert(job_id);
    }

    pub fn cancel_job(&self, job_id: i64) -> bool {
        let mut channels = match self.cancel_channels.lock() {
            Ok(channels) => channels,
            Err(e) => {
                error!("Cancel channels lock poisoned, recovering: {}", e);
                e.into_inner()
            }
        };
        match channels.remove(&job_id) {
            Some(tx) => {
                let _ = tx.send(());
                true
            }
            None => match self.pending_cancels.lock() {
                Ok(mut pending) => {
                    pending.insert(job_id);
                    true
                }
                Err(e) => {
                    error!("Pending cancels lock poisoned, recovering: {}", e);
                    let mut pending = e.into_inner();
                    pending.insert(job_id);
                    true
                }
            },
        }
    }

    /// Cancel all currently running jobs. Used during graceful shutdown.
    pub fn cancel_all_jobs(&self) -> usize {
        let mut channels = match self.cancel_channels.lock() {
            Ok(channels) => channels,
            Err(e) => {
                error!(
                    "Cancel channels lock poisoned during shutdown, recovering: {}",
                    e
                );
                e.into_inner()
            }
        };
        let count = channels.len();
        for (job_id, tx) in channels.drain() {
            info!("Cancelling job {} for shutdown", job_id);
            let _ = tx.send(());
        }
        count
    }

    /// Returns the number of currently active transcode jobs.
    pub fn active_job_count(&self) -> usize {
        match self.cancel_channels.lock() {
            Ok(channels) => channels.len(),
            Err(e) => e.into_inner().len(),
        }
    }

    pub async fn transcode_media(&self, request: TranscodeRequest<'_>) -> Result<()> {
        if request.dry_run {
            info!(
                "[DRY RUN] Transcoding {:?} to {:?} with {:?}",
                request.input, request.output, request.plan.encoder
            );
            return Ok(());
        }

        if request.input == request.output {
            return Err(AlchemistError::Config(
                "Output path matches input path".into(),
            ));
        }

        if let Some(parent) = request.output.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                error!("Failed to create output directory {:?}: {}", parent, e);
                AlchemistError::FFmpeg(format!(
                    "Failed to create output directory {:?}: {}",
                    parent, e
                ))
            })?;
        }

        let cmd = FFmpegCommandBuilder::new(
            request.input,
            request.output,
            request.metadata,
            request.plan,
        )
        .with_hardware(request.hw_info)
        .with_clip(request.clip_start_seconds, request.clip_duration_seconds)
        .build()?;

        info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        info!("Starting transcode:");
        info!("  Input:  {:?}", request.input);
        info!("  Output: {:?}", request.output);
        info!("  Encoder: {:?}", request.plan.encoder);
        info!("  Duration: {:.2}s", request.metadata.duration_secs);
        info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

        self.run_ffmpeg_command(
            cmd,
            request.job_id,
            request.observer,
            Some(request.metadata.duration_secs),
        )
        .await
    }

    pub async fn extract_subtitles(&self, request: TranscodeRequest<'_>) -> Result<()> {
        if request.dry_run {
            info!("[DRY RUN] Extracting subtitles from {:?}", request.input);
            return Ok(());
        }

        let builder = FFmpegCommandBuilder::new(
            request.input,
            request.output,
            request.metadata,
            request.plan,
        )
        .with_hardware(request.hw_info);
        let Some(cmd) = builder.build_subtitle_extract()? else {
            return Ok(());
        };

        for sidecar_output in request.plan.subtitles.sidecar_outputs() {
            if let Some(parent) = sidecar_output.temp_path.parent()
                && !parent.as_os_str().is_empty()
            {
                tokio::fs::create_dir_all(parent).await.map_err(|e| {
                    AlchemistError::FFmpeg(format!(
                        "Failed to create subtitle output directory {:?}: {}",
                        parent, e
                    ))
                })?;
            }
        }

        self.run_ffmpeg_command(cmd, request.job_id, request.observer, None)
            .await
    }

    async fn run_ffmpeg_command(
        &self,
        mut cmd: tokio::process::Command,
        job_id: Option<i64>,
        observer: Option<Arc<dyn ExecutionObserver>>,
        total_duration: Option<f64>,
    ) -> Result<()> {
        info!("Executing FFmpeg command: {:?}", cmd);
        let ffmpeg_start = std::time::Instant::now();
        cmd.stdout(Stdio::null()).stderr(Stdio::piped());

        if let Some(id) = job_id {
            let mut pending = match self.pending_cancels.lock() {
                Ok(pending) => pending,
                Err(e) => {
                    error!("Pending cancels lock poisoned, recovering: {}", e);
                    e.into_inner()
                }
            };
            if pending.remove(&id) {
                warn!("Job {id} cancelled before FFmpeg spawn");
                return Err(AlchemistError::Cancelled);
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| AlchemistError::FFmpeg(format!("Failed to spawn FFmpeg: {}", e)))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AlchemistError::FFmpeg("Failed to capture stderr".into()))?;

        let (kill_tx, kill_rx) = oneshot::channel();

        if let Some(id) = job_id {
            match self.cancel_channels.lock() {
                Ok(mut channels) => {
                    channels.insert(id, kill_tx);
                }
                Err(e) => {
                    error!("Cancel channels lock poisoned, recovering: {}", e);
                    e.into_inner().insert(id, kill_tx);
                }
            }
            // Enforce a single global lock order: never hold pending_cancels and
            // cancel_channels at the same time. Resolve the pending flag and drop
            // the pending_cancels guard before touching cancel_channels.
            let was_pending = {
                let mut pending = match self.pending_cancels.lock() {
                    Ok(pending) => pending,
                    Err(e) => {
                        error!("Pending cancels lock poisoned, recovering: {}", e);
                        e.into_inner()
                    }
                };
                pending.remove(&id)
            };
            if was_pending
                && let Ok(mut channels) = self.cancel_channels.lock()
                && let Some(tx) = channels.remove(&id)
            {
                let _ = tx.send(());
            }
        }

        info!(
            "Job {:?}: FFmpeg spawned ({:.3}s since command start)",
            job_id,
            ffmpeg_start.elapsed().as_secs_f64()
        );
        let mut reader = BufReader::new(stderr).lines();
        let mut kill_rx = kill_rx;
        let mut killed = false;
        let mut stalled: Option<String> = None;
        let mut last_lines = std::collections::VecDeque::with_capacity(20);
        let mut progress_state = FFmpegProgressState::default();
        let mut watchdog = ProgressWatchdog::new(PROGRESS_STALL_LIMIT, std::time::Instant::now());
        let mut first_frame_logged = false;

        loop {
            tokio::select! {
                line_res_timeout = tokio::time::timeout(tokio::time::Duration::from_secs(120), reader.next_line()) => {
                    match line_res_timeout {
                        Ok(line_res) => match line_res {
                            Ok(Some(line)) => {
                                let line = if line.len() > 4096 {
                                    // Truncate on a char boundary; &line[..4096] would
                                    // panic if 4096 lands mid-codepoint.
                                    let truncated: String = line.chars().take(4096).collect();
                                    format!("{truncated}...[truncated]")
                                } else {
                                    line
                                };
                                // Keep only real diagnostic output here. With
                                // `-progress pipe:2` ffmpeg emits ~11 `key=value`
                                // field lines every tick, so an unfiltered ring
                                // buffer holds nothing but two ticks of progress
                                // by the time a failure is reported — burying the
                                // actual error in "Last output:".
                                if !is_progress_fragment(&line) {
                                    last_lines.push_back(line.clone());
                                    if last_lines.len() > 20 {
                                        last_lines.pop_front();
                                    }
                                }

                                // Detect VideoToolbox software fallback
                                if line.contains("Using software encoder") || line.contains("using software encoder") {
                                    warn!(
                                        "Job {:?}: VideoToolbox falling back to software encoder ({}s elapsed)",
                                        job_id,
                                        ffmpeg_start.elapsed().as_secs_f64()
                                    );
                                }

                                let tick = progress_state.ingest_line(&line);
                                if let Some(progress) = tick.as_ref()
                                    && watchdog.observe(progress, std::time::Instant::now())
                                {
                                    let secs = PROGRESS_STALL_LIMIT.as_secs();
                                    error!(
                                        "Job {:?} stalled: FFmpeg progress has not advanced for {}s (frame {}, {:.1}s encoded). Killing process...",
                                        job_id, secs, progress.frame, progress.time_seconds
                                    );
                                    let _ = child.kill().await;
                                    killed = true;
                                    stalled = Some(format!(
                                        "FFmpeg kept running but its progress did not advance for {secs}s (stuck at frame {}, {:.1}s encoded) and was killed as stalled.",
                                        progress.frame, progress.time_seconds
                                    ));
                                    if let Some(id) = job_id {
                                        match self.cancel_channels.lock() {
                                            Ok(mut channels) => { channels.remove(&id); }
                                            Err(e) => { e.into_inner().remove(&id); }
                                        }
                                    }
                                    break;
                                }

                                if let Some(observer) = observer.as_ref() {
                                    if !is_progress_fragment(&line) {
                                        observer.on_log(line.clone()).await;
                                    }

                                    if let Some(total_duration) = total_duration
                                        && let Some(progress) = tick {
                                            if !first_frame_logged {
                                                first_frame_logged = true;
                                                info!(
                                                    "Job {:?}: first progress event ({:.3}s since spawn)",
                                                    job_id,
                                                    ffmpeg_start.elapsed().as_secs_f64()
                                                );
                                            }
                                            observer.on_progress(progress, total_duration).await;
                                        }
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                error!("Error reading FFmpeg stderr: {}", e);
                                break;
                            }
                        },
                        Err(_) => {
                            error!("Job {:?} stalled: No output from FFmpeg for 2 minutes. Killing process...", job_id);
                            let _ = child.kill().await;
                            killed = true;
                            stalled = Some(
                                "FFmpeg produced no output for 120s and was killed as stalled."
                                    .to_string(),
                            );
                            if let Some(id) = job_id {
                                match self.cancel_channels.lock() {
                                    Ok(mut channels) => { channels.remove(&id); }
                                    Err(e) => { e.into_inner().remove(&id); }
                                }
                            }
                            break;
                        }
                    }
                }
                _ = &mut kill_rx => {
                    warn!("Job {:?} cancelled. Killing FFmpeg process...", job_id);
                    let _ = child.kill().await;
                    killed = true;
                    if let Some(id) = job_id {
                        match self.cancel_channels.lock() {
                            Ok(mut channels) => { channels.remove(&id); }
                            Err(e) => { e.into_inner().remove(&id); }
                        }
                    }
                    break;
                }
            }
        }

        let status = child.wait().await?;

        if let Some(id) = job_id {
            match self.cancel_channels.lock() {
                Ok(mut channels) => {
                    channels.remove(&id);
                }
                Err(e) => {
                    e.into_inner().remove(&id);
                }
            }
            match self.pending_cancels.lock() {
                Ok(mut pending) => {
                    pending.remove(&id);
                }
                Err(e) => {
                    e.into_inner().remove(&id);
                }
            }
        }

        if let Some(reason) = stalled {
            // A watchdog kill is a failure, not a user cancellation. Reporting it
            // as `Cancelled` marked the job `cancelled`, skipped the failure
            // explanation, suppressed the transient retry, and reported the
            // failure reason as "cancelled" — so a hung encoder looked
            // exactly like someone pressing Cancel.
            let error_detail = last_lines.make_contiguous().join("\n");
            return Err(AlchemistError::FFmpeg(format!(
                "{reason} Last output:\n{error_detail}"
            )));
        }

        if killed {
            return Err(AlchemistError::Cancelled);
        }

        if status.success() {
            info!(
                "Job {:?}: FFmpeg completed successfully ({:.3}s total)",
                job_id,
                ffmpeg_start.elapsed().as_secs_f64()
            );
            Ok(())
        } else {
            let error_detail = last_lines.make_contiguous().join("\n");
            error!(
                "FFmpeg failed with status: {}\nDetails:\n{}",
                status, error_detail
            );
            Err(AlchemistError::FFmpeg(format!(
                "FFmpeg failed ({}). Last output:\n{}",
                status, error_detail
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn tick(frame: u64, size: u64, secs: f64) -> FFmpegProgress {
        FFmpegProgress {
            frame,
            total_size: size,
            time_seconds: secs,
            ..FFmpegProgress::default()
        }
    }

    #[test]
    fn watchdog_fires_only_after_progress_stands_still_past_the_limit() {
        let start = Instant::now();
        let limit = Duration::from_secs(600);
        let mut watchdog = ProgressWatchdog::new(limit, start);
        assert!(!watchdog.observe(&tick(100, 1000, 4.0), start));
        // The same position reported again and again, just under the limit.
        assert!(!watchdog.observe(&tick(100, 1000, 4.0), start + Duration::from_secs(599)));
        // Past the limit with nothing moving: stalled.
        assert!(watchdog.observe(&tick(100, 1000, 4.0), start + Duration::from_secs(601)));
    }

    #[test]
    fn any_advancing_field_resets_the_watchdog() {
        let start = Instant::now();
        let limit = Duration::from_secs(600);
        let mut watchdog = ProgressWatchdog::new(limit, start);
        assert!(!watchdog.observe(&tick(100, 1000, 4.0), start));
        // Only the output size grows (a muxer flushing while frames stall is
        // still progress).
        assert!(!watchdog.observe(&tick(100, 2000, 4.0), start + Duration::from_secs(500)));
        assert!(!watchdog.observe(&tick(100, 2000, 4.0), start + Duration::from_secs(1000)));
        // Only the frame count grows.
        assert!(!watchdog.observe(&tick(101, 2000, 4.0), start + Duration::from_secs(1100)));
        // Only the timestamp grows.
        assert!(!watchdog.observe(&tick(101, 2000, 4.5), start + Duration::from_secs(1650)));
        assert!(watchdog.observe(&tick(101, 2000, 4.5), start + Duration::from_secs(2251)));
    }
}

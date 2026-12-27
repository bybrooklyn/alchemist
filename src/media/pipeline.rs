use crate::db::Job;
use crate::error::Result;
use crate::media::analyzer::FfmpegAnalyzer;
use crate::media::executor::FfmpegExecutor;
use crate::media::planner::BasicPlanner;
use crate::orchestrator::AsyncExecutionObserver;
use crate::orchestrator::Transcoder;
use crate::system::hardware::HardwareState;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};
use tokio::sync::{Mutex, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaMetadata {
    pub path: PathBuf,
    pub duration_secs: f64,
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub bit_depth: Option<u8>,
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub size_bytes: u64,
    pub video_bitrate_bps: Option<u64>,
    pub container_bitrate_bps: Option<u64>,
    pub fps: f64,
    pub container: String,
    pub audio_codec: Option<String>,
    pub audio_bitrate_bps: Option<u64>,
    pub audio_channels: Option<u32>,
    pub audio_is_heavy: bool,
    pub subtitle_streams: Vec<SubtitleStreamMetadata>,
    pub audio_streams: Vec<AudioStreamMetadata>,
    pub dynamic_range: DynamicRange,
    #[serde(default)]
    pub chapter_count: u32,
    /// ISO 639-2 code of the title's original language, from Radarr/Sonarr
    /// when configured. Filled in by the pipeline, not by ffprobe.
    #[serde(default)]
    pub original_language: Option<String>,
    /// Seconds by which the audio runs past the last video packet (0 when the
    /// video ends last; None = not measured or the probe failed). A large
    /// value means the video was truncated while audio carries on. Measured
    /// against the audio, not the container duration, which subtitle tracks
    /// can stretch. Cached probes before v4 measured against the container.
    #[serde(default)]
    pub video_end_gap_secs: Option<f64>,
    /// End of the last video packet, in seconds from the start of the file
    /// (None = not measured or the probe failed). Resume segments are planned
    /// up to here, so none of them starts after the video has ended.
    #[serde(default)]
    pub video_end_secs: Option<f64>,
    /// Position of the analyzed video stream among the file's video streams,
    /// cover art included: the `N` the encode maps as `0:v:N` (P2-57). None
    /// for metadata stored before this field existed; the encode then maps
    /// the first video stream that is not an attached picture (`0:V:0`).
    #[serde(default)]
    pub video_stream_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleStreamMetadata {
    pub stream_index: usize,
    pub codec_name: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    pub burnable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioStreamMetadata {
    pub stream_index: usize,
    pub codec_name: String,
    /// FFprobe profile, e.g. "DTS-HD MA". Absent in metadata cached by older versions.
    #[serde(default)]
    pub profile: Option<String>,
    /// FFprobe channel layout, e.g. "5.1(side)".
    #[serde(default)]
    pub channel_layout: Option<String>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub channels: Option<u32>,
    pub default: bool,
    pub forced: bool,
}

/// True for lossless (or near-lossless, very large) audio worth re-encoding:
/// TrueHD/MLP, DTS-HD (MA and HRA, which ffprobe reports as codec `dts` with a
/// "DTS-HD" profile), FLAC, ALAC and PCM. Plain DTS, AC-3 and E-AC-3 are not.
pub fn is_lossless_audio(codec_name: &str, profile: Option<&str>) -> bool {
    let codec = codec_name.to_ascii_lowercase();
    match codec.as_str() {
        "truehd" | "mlp" | "flac" | "alac" => true,
        "dts" => profile.is_some_and(|profile| profile.to_ascii_uppercase().contains("DTS-HD")),
        other => other.starts_with("pcm_"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredMedia {
    pub path: PathBuf,
    pub mtime: SystemTime,
    pub source_root: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisWarning {
    MissingVideoBitrate,
    MissingContainerBitrate,
    MissingDuration,
    MissingFps,
    MissingBitDepth,
    UnrecognizedPixelFormat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisConfidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnalyzerLabel {
    HighBppDensity,
    LowBppDensity,
    RemuxLikeDensity,
    HeavyAudio,
    LosslessAudio,
    ImageSubtitle,
    StyledSubtitle,
    HdrMetadata,
    Bt2020WithoutTransfer,
    DolbyVisionMetadata,
    InterlacedMetadata,
    VariableFrameRateHint,
    MissingVideoBitrate,
    MissingContainerBitrate,
    MissingDuration,
    MissingFps,
    MissingBitDepth,
    UnrecognizedPixelFormat,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AnalyzerMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_bpp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_bpp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_container_bitrate_bps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bitrate_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_stream_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_stream_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_stream_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_subtitle_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_subtitle_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_metadata_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_bt2020_metadata: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_missing_color_transfer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps_from_average_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps_from_frame_count: Option<f64>,
}

impl AnalyzerMetrics {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AnalyzerReport {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<AnalyzerLabel>,
    #[serde(default, skip_serializing_if = "AnalyzerMetrics::is_empty")]
    pub metrics: AnalyzerMetrics,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAnalysis {
    pub metadata: MediaMetadata,
    pub warnings: Vec<AnalysisWarning>,
    pub confidence: AnalysisConfidence,
    #[serde(default)]
    pub analysis_report: AnalyzerReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DynamicRange {
    Sdr,
    Hdr10,
    Hlg,
    DolbyVision,
    Unknown,
}

impl DynamicRange {
    pub fn is_hdr(&self) -> bool {
        matches!(
            self,
            DynamicRange::Hdr10 | DynamicRange::Hlg | DynamicRange::DolbyVision
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TranscodeDecision {
    Skip { reason: String },
    Remux { reason: String },
    Transcode { reason: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Encoder {
    Av1Qsv,
    Av1Nvenc,
    Av1Vaapi,
    Av1Videotoolbox,
    Av1Amf,
    Av1Svt,
    Av1Aom,
    HevcQsv,
    HevcNvenc,
    HevcVaapi,
    HevcVideotoolbox,
    HevcAmf,
    HevcX265,
    H264Qsv,
    H264Nvenc,
    H264Vaapi,
    H264Videotoolbox,
    H264Amf,
    H264X264,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EncoderBackend {
    Cpu,
    Qsv,
    Nvenc,
    Vaapi,
    Amf,
    Videotoolbox,
}

impl EncoderBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Qsv => "qsv",
            Self::Nvenc => "nvenc",
            Self::Vaapi => "vaapi",
            Self::Amf => "amf",
            Self::Videotoolbox => "videotoolbox",
        }
    }
}

impl Encoder {
    pub fn backend(self) -> EncoderBackend {
        match self {
            Encoder::Av1Qsv | Encoder::HevcQsv | Encoder::H264Qsv => EncoderBackend::Qsv,
            Encoder::Av1Nvenc | Encoder::HevcNvenc | Encoder::H264Nvenc => EncoderBackend::Nvenc,
            Encoder::Av1Vaapi | Encoder::HevcVaapi | Encoder::H264Vaapi => EncoderBackend::Vaapi,
            Encoder::Av1Videotoolbox | Encoder::HevcVideotoolbox | Encoder::H264Videotoolbox => {
                EncoderBackend::Videotoolbox
            }
            Encoder::Av1Amf | Encoder::HevcAmf | Encoder::H264Amf => EncoderBackend::Amf,
            Encoder::Av1Svt | Encoder::Av1Aom | Encoder::HevcX265 | Encoder::H264X264 => {
                EncoderBackend::Cpu
            }
        }
    }

    /// Whether this encoder runs on a hardware backend (vs. a CPU encoder).
    pub fn is_hardware(self) -> bool {
        self.backend() != EncoderBackend::Cpu
    }

    /// The CPU/software encoder producing the same output codec, used for the
    /// one-time runtime fallback when a hardware encoder fails to open. Returns
    /// `None` if this is already a CPU encoder.
    pub fn cpu_equivalent(self) -> Option<Encoder> {
        if !self.is_hardware() {
            return None;
        }
        Some(match self.output_codec() {
            crate::config::OutputCodec::Av1 => Encoder::Av1Svt,
            crate::config::OutputCodec::Hevc => Encoder::HevcX265,
            crate::config::OutputCodec::H264 => Encoder::H264X264,
        })
    }

    pub fn output_codec(self) -> crate::config::OutputCodec {
        match self {
            Encoder::Av1Qsv
            | Encoder::Av1Nvenc
            | Encoder::Av1Vaapi
            | Encoder::Av1Videotoolbox
            | Encoder::Av1Amf
            | Encoder::Av1Svt
            | Encoder::Av1Aom => crate::config::OutputCodec::Av1,
            Encoder::HevcQsv
            | Encoder::HevcNvenc
            | Encoder::HevcVaapi
            | Encoder::HevcVideotoolbox
            | Encoder::HevcAmf
            | Encoder::HevcX265 => crate::config::OutputCodec::Hevc,
            Encoder::H264Qsv
            | Encoder::H264Nvenc
            | Encoder::H264Vaapi
            | Encoder::H264Videotoolbox
            | Encoder::H264Amf
            | Encoder::H264X264 => crate::config::OutputCodec::H264,
        }
    }

    pub fn ffmpeg_encoder_name(self) -> &'static str {
        match self {
            Encoder::Av1Qsv => "av1_qsv",
            Encoder::Av1Nvenc => "av1_nvenc",
            Encoder::Av1Vaapi => "av1_vaapi",
            Encoder::Av1Videotoolbox => "av1_videotoolbox",
            Encoder::Av1Amf => "av1_amf",
            Encoder::Av1Svt => "libsvtav1",
            Encoder::Av1Aom => "libaom-av1",
            Encoder::HevcQsv => "hevc_qsv",
            Encoder::HevcNvenc => "hevc_nvenc",
            Encoder::HevcVaapi => "hevc_vaapi",
            Encoder::HevcVideotoolbox => "hevc_videotoolbox",
            Encoder::HevcAmf => "hevc_amf",
            Encoder::HevcX265 => "libx265",
            Encoder::H264Qsv => "h264_qsv",
            Encoder::H264Nvenc => "h264_nvenc",
            Encoder::H264Vaapi => "h264_vaapi",
            Encoder::H264Videotoolbox => "h264_videotoolbox",
            Encoder::H264Amf => "h264_amf",
            Encoder::H264X264 => "libx264",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderLimits {
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub max_bitrate_bps: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareCapabilities {
    pub encoders: Vec<Encoder>,
    pub constraints: HashMap<Encoder, EncoderLimits>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RateControl {
    Crf { value: u8 },
    Cq { value: u8 },
    QsvQuality { value: u8 },
    Bitrate { kbps: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FallbackKind {
    Codec,
    Backend,
    Cpu,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlannedFallback {
    pub kind: FallbackKind,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Aac,
    Opus,
    Mp3,
}

impl AudioCodec {
    pub fn ffmpeg_name(&self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Opus => "libopus",
            Self::Mp3 => "libmp3lame",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AudioStreamPlan {
    Copy,
    Transcode {
        codec: AudioCodec,
        bitrate_kbps: u16,
        channels: Option<u32>,
    },
    Drop,
    /// A decision per kept source track, in output order. `audio_stream_indices`
    /// is ignored when this is used; the tracks list is the selection.
    PerTrack {
        tracks: Vec<AudioTrackPlan>,
    },
}

/// What happens to one source audio track.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioTrackPlan {
    /// Audio-relative index in the source (`0:a:N`).
    pub source_index: usize,
    pub action: AudioTrackAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioTrackAction {
    Copy,
    Transcode {
        codec: AudioCodec,
        bitrate_kbps: u16,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleStreamPlan {
    CopyAllCompatible,
    /// Copy only these subtitle tracks (subtitle-relative indices, `0:s:N`).
    CopySelected {
        indices: Vec<usize>,
    },
    Drop,
    Burn {
        stream_index: usize,
    },
    Extract {
        outputs: Vec<SidecarOutputPlan>,
        /// Tracks that cannot become sidecars (image subtitles such as DVD
        /// and PGS, and codecs with no sidecar format), copied into the
        /// output instead of being dropped (subtitle-relative, `0:s:N`).
        #[serde(default)]
        keep_indices: Vec<usize>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SidecarOutputPlan {
    pub stream_index: usize,
    pub codec: String,
    pub final_path: PathBuf,
    pub temp_path: PathBuf,
}

impl SubtitleStreamPlan {
    pub fn sidecar_outputs(&self) -> &[SidecarOutputPlan] {
        match self {
            SubtitleStreamPlan::Extract { outputs, .. } => outputs.as_slice(),
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FilterStep {
    Tonemap {
        algorithm: crate::config::TonemapAlgorithm,
        peak: f32,
        desat: f32,
    },
    Format {
        pixel_format: String,
    },
    SubtitleBurn {
        stream_index: usize,
    },
    HwUpload,
    Scale {
        width: u32,
        height: u32,
    },
    StripHdrMetadata,
    Custom {
        filter: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscodePlan {
    pub decision: TranscodeDecision,
    pub is_remux: bool,
    pub copy_video: bool,
    pub output_path: Option<PathBuf>,
    pub container: String,
    pub requested_codec: crate::config::OutputCodec,
    pub output_codec: Option<crate::config::OutputCodec>,
    pub encoder: Option<Encoder>,
    pub backend: Option<EncoderBackend>,
    pub rate_control: Option<RateControl>,
    pub encoder_preset: Option<String>,
    pub threads: usize,
    pub audio: AudioStreamPlan,
    /// If Some, only these audio stream indices are mapped.
    /// If None, all audio streams are mapped (default behavior).
    pub audio_stream_indices: Option<Vec<usize>>,
    pub subtitles: SubtitleStreamPlan,
    pub filters: Vec<FilterStep>,
    pub allow_fallback: bool,
    pub fallback: Option<PlannedFallback>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    pub requested_codec: crate::config::OutputCodec,
    pub planned_output_codec: crate::config::OutputCodec,
    pub requested_encoder: Option<Encoder>,
    pub used_encoder: Option<Encoder>,
    pub used_backend: Option<EncoderBackend>,
    pub fallback: Option<PlannedFallback>,
    pub fallback_occurred: bool,
    pub actual_output_codec: Option<crate::config::OutputCodec>,
    pub actual_encoder_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobFailure {
    Transient,
    MediaCorrupt,
    EncoderUnavailable,
    /// FFmpeg died from a fatal signal (SIGSEGV etc.). Deterministic for the
    /// input and encoder, so never retried.
    EncoderCrashed,
    PlannerBug,
}

#[allow(async_fn_in_trait)]
pub trait Analyzer: Send + Sync {
    async fn analyze(&self, path: &Path) -> Result<MediaAnalysis>;
}

#[allow(async_fn_in_trait)]
pub trait Planner: Send + Sync {
    async fn plan(
        &self,
        analysis: &MediaAnalysis,
        output_path: &Path,
        profile: Option<&crate::db::LibraryProfile>,
    ) -> Result<TranscodePlan>;
}

#[allow(async_fn_in_trait)]
pub trait Executor: Send + Sync {
    async fn execute(
        &self,
        job: &Job,
        plan: &TranscodePlan,
        analysis: &MediaAnalysis,
    ) -> Result<ExecutionResult>;
}

pub struct Pipeline {
    db: Arc<crate::db::Db>,
    orchestrator: Arc<Transcoder>,
    config: Arc<RwLock<crate::config::Config>>,
    hardware_state: HardwareState,
    event_channels: Arc<crate::db::EventChannels>,
    dry_run: bool,
    /// Plan this job for the CPU lane: software encoder, lane preset and CRF.
    cpu_lane: bool,
}

struct FinalizeJobContext<'a> {
    output_path: &'a Path,
    temp_output_path: &'a Path,
    plan: &'a TranscodePlan,
    bypass_quality_gates: bool,
    start_time: std::time::Instant,
    encode_started_at: chrono::DateTime<chrono::Utc>,
    attempt_number: i32,
    metadata: &'a MediaMetadata,
    execution_result: &'a ExecutionResult,
}

struct FinalizeFailureContext<'a> {
    plan: &'a TranscodePlan,
    metadata: &'a MediaMetadata,
    start_time: std::time::Instant,
    encode_started_at: chrono::DateTime<chrono::Utc>,
    attempt_number: i32,
    temp_output_path: &'a Path,
}

const RESUME_STRATEGY_SEGMENT_V1: &str = "segment_v1";
const RESUME_SESSION_STATUS_ACTIVE: &str = "active";
const RESUME_SESSION_STATUS_SEGMENTS_COMPLETE: &str = "segments_complete";
const RESUME_SEGMENT_STATUS_PENDING: &str = "pending";
const RESUME_SEGMENT_STATUS_ENCODING: &str = "encoding";
const RESUME_SEGMENT_STATUS_COMPLETED: &str = "completed";
/// Ten minutes: each segment starts a fresh FFmpeg (about 1.2-1.8 s of startup,
/// GPU init and seek), which cost about 7% at the old 2 minutes. An interrupted
/// job still loses at most one segment.
const RESUME_SEGMENT_LENGTH_SECS: i64 = 600;
#[cfg(test)]
thread_local! {
    /// Test-only override of `RESUME_SEGMENT_LENGTH_SECS`, per thread: each
    /// `#[tokio::test]` runs on its own thread and resume planning reads this
    /// on that thread, so tests running in parallel cannot reset each other's
    /// value (a process-wide override let one test's reset re-plan another's
    /// job with 600 s segments).
    static RESUME_SEGMENT_LENGTH_OVERRIDE: std::cell::Cell<Option<i64>> =
        const { std::cell::Cell::new(None) };
}

/// Deletes a job's resume session rows and its segment directory.
pub(crate) async fn purge_resume_session(db: &crate::db::Db, job_id: i64) -> Result<()> {
    let session = db.get_resume_session(job_id).await?;
    db.delete_resume_session(job_id).await?;
    if let Some(session) = session {
        remove_resume_dir(Path::new(&session.temp_dir)).await?;
    }
    Ok(())
}

async fn remove_resume_dir(temp_dir: &Path) -> Result<()> {
    if temp_dir.exists() {
        tokio::fs::remove_dir_all(temp_dir).await.map_err(|err| {
            crate::error::AlchemistError::Io(std::io::Error::new(
                err.kind(),
                format!(
                    "Failed to remove resume temp dir {}: {err}",
                    temp_dir.display()
                ),
            ))
        })?;
    }
    Ok(())
}

/// Removes resume state that can never be used again: sessions whose job
/// finished, was cancelled, failed for good or was deleted, and
/// `alchemist-resume-<id>` directories in the scratch dir that no session owns
/// (left by versions that did not clean up). Returns (sessions, bytes) freed.
/// Directories of queued or running jobs are never touched.
pub async fn sweep_stale_resume_state(
    db: &crate::db::Db,
    scratch_dir: Option<&str>,
) -> Result<(usize, u64)> {
    let mut removed = 0usize;
    let mut bytes = 0u64;
    for session in db.list_stale_resume_sessions().await? {
        let dir = PathBuf::from(&session.temp_dir);
        db.delete_resume_session(session.job_id).await?;
        // Only ever delete a directory named the way Alchemist names resume
        // folders, whatever the database row says.
        if !is_resume_dir_name(&dir, session.job_id) {
            tracing::warn!(
                job_id = session.job_id,
                path = %dir.display(),
                "Not removing resume temp dir with an unexpected name"
            );
            continue;
        }
        let size = dir_size(&dir).await;
        match remove_resume_dir(&dir).await {
            Ok(()) => {
                removed += 1;
                bytes += size;
            }
            Err(err) => tracing::warn!(job_id = session.job_id, "{err}"),
        }
    }

    if let Some(scratch) = scratch_dir.map(Path::new).filter(|path| path.is_dir()) {
        let mut entries = tokio::fs::read_dir(scratch).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let Some(job_id) = name
                .to_str()
                .and_then(|name| name.strip_prefix("alchemist-resume-"))
                .and_then(|id| id.parse::<i64>().ok())
            else {
                continue;
            };
            if db.get_resume_session(job_id).await?.is_some() {
                continue;
            }
            let active = matches!(
                db.get_job_by_id(job_id).await?.map(|job| job.status),
                Some(
                    crate::db::JobState::Queued
                        | crate::db::JobState::Analyzing
                        | crate::db::JobState::Encoding
                        | crate::db::JobState::Remuxing
                        | crate::db::JobState::Resuming
                )
            );
            if active {
                continue;
            }
            let dir = entry.path();
            let size = dir_size(&dir).await;
            match remove_resume_dir(&dir).await {
                Ok(()) => {
                    removed += 1;
                    bytes += size;
                }
                Err(err) => tracing::warn!(job_id, "{err}"),
            }
        }
    }
    Ok((removed, bytes))
}

/// True for `alchemist-resume-<id>` (scratch dir) or
/// `.<file>.alchemist.resume-<id>` (beside the output), the names
/// `resume_temp_dir_for` produces.
fn is_resume_dir_name(dir: &Path, job_id: i64) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name == format!("alchemist-resume-{job_id}")
                || (name.starts_with('.') && name.ends_with(&format!(".alchemist.resume-{job_id}")))
        })
}

async fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Ok(metadata) = entry.metadata().await
                && metadata.is_file()
            {
                total += metadata.len();
            }
        }
    }
    total
}

/// A final resume segment shorter than this (or than half a segment, if that
/// is less) is folded into the previous one.
const MIN_RESUME_TAIL_SECS: f64 = 5.0;

fn resume_segment_length_secs() -> i64 {
    #[cfg(test)]
    {
        RESUME_SEGMENT_LENGTH_OVERRIDE
            .with(std::cell::Cell::get)
            .unwrap_or(RESUME_SEGMENT_LENGTH_SECS)
    }

    #[cfg(not(test))]
    {
        RESUME_SEGMENT_LENGTH_SECS
    }
}

#[derive(Debug, Clone)]
struct ResumeSegment {
    segment_index: i64,
    start_secs: f64,
    duration_secs: f64,
    temp_path: PathBuf,
    status: String,
    attempt_count: i32,
}

struct ResumeSegmentObserver {
    job_id: i64,
    db: Arc<crate::db::Db>,
    event_channels: Arc<crate::db::EventChannels>,
    segment_start_secs: f64,
    segment_duration_secs: f64,
    total_duration_secs: f64,
    last_progress: Mutex<Option<(f64, Instant)>>,
}

impl ResumeSegmentObserver {
    fn new(
        job_id: i64,
        db: Arc<crate::db::Db>,
        event_channels: Arc<crate::db::EventChannels>,
        segment_start_secs: f64,
        segment_duration_secs: f64,
        total_duration_secs: f64,
    ) -> Self {
        Self {
            job_id,
            db,
            event_channels,
            segment_start_secs,
            segment_duration_secs,
            total_duration_secs,
            last_progress: Mutex::new(None),
        }
    }
}

impl AsyncExecutionObserver for ResumeSegmentObserver {
    async fn on_log(&self, message: String) {
        let _ = self.event_channels.jobs.send(crate::db::JobEvent::Log {
            level: "info".to_string(),
            job_id: Some(self.job_id),
            message: message.clone(),
        });
        let Some(level) = crate::media::log_filter::persist_level(&message) else {
            return;
        };
        if let Err(err) = self.db.add_log(level, Some(self.job_id), &message).await {
            tracing::warn!(
                job_id = self.job_id,
                "Failed to persist resume-segment log: {err}"
            );
        }
    }

    async fn on_progress(
        &self,
        progress: crate::media::ffmpeg::FFmpegProgress,
        total_duration: f64,
    ) {
        let segment_total = if total_duration > 0.0 {
            total_duration
        } else {
            self.segment_duration_secs
        };
        let segment_pct = progress.percentage(segment_total).clamp(0.0, 100.0);
        let completed_secs =
            self.segment_start_secs + (segment_pct / 100.0) * self.segment_duration_secs;
        let overall_pct = if self.total_duration_secs > 0.0 {
            (completed_secs / self.total_duration_secs * 100.0).clamp(0.0, 99.9)
        } else {
            0.0
        };
        let now = Instant::now();
        let mut last_progress = self.last_progress.lock().await;
        let should_persist = match *last_progress {
            Some((last_pct, last_time)) => {
                overall_pct >= last_pct + 0.5 || now.duration_since(last_time).as_secs() >= 2
            }
            None => true,
        };

        if should_persist {
            if let Err(err) = self.db.update_job_progress(self.job_id, overall_pct).await {
                tracing::warn!(
                    job_id = self.job_id,
                    "Failed to persist resume progress: {err}"
                );
            } else {
                *last_progress = Some((overall_pct, now));
            }
        }

        let _ = self
            .event_channels
            .jobs
            .send(crate::db::JobEvent::Progress {
                job_id: self.job_id,
                percentage: overall_pct,
                time: progress.time,
            });
    }
}

static CPU_LANE_PAUSED_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Stops the CPU lane from claiming jobs for a while (it handed one back).
pub(crate) fn pause_cpu_lane_for(duration: std::time::Duration) {
    CPU_LANE_PAUSED_UNTIL.store(
        unix_now_secs().saturating_add(duration.as_secs()),
        std::sync::atomic::Ordering::SeqCst,
    );
}

/// Whether the CPU lane is in such a pause.
pub(crate) fn cpu_lane_paused() -> bool {
    unix_now_secs() < CPU_LANE_PAUSED_UNTIL.load(std::sync::atomic::Ordering::SeqCst)
}

/// The CPU lane's encoder settings: SVT-AV1 (or x265/x264) at the lane preset
/// and a CRF matched to the GPU's quality profile. Measured on Big Hero 6
/// against an Arc A380 at ICQ 22 (XPSNR 40.2, 6.4 Mbit/s): SVT-AV1 preset 8
/// CRF 20 gave XPSNR 40.0 at 5.3 Mbit/s.
fn apply_cpu_lane_settings(
    mut plan: TranscodePlan,
    config: &crate::config::Config,
) -> TranscodePlan {
    let Some(encoder) = plan.encoder else {
        return plan;
    };
    if encoder.is_hardware() {
        return plan;
    }
    let crf = config
        .hardware
        .cpu_lane_crf
        .unwrap_or(match config.transcode.quality_profile {
            crate::config::QualityProfile::Quality => 20,
            crate::config::QualityProfile::Balanced => 24,
            crate::config::QualityProfile::Speed => 28,
        });
    if encoder == Encoder::Av1Svt {
        plan.encoder_preset = Some(config.hardware.cpu_lane_preset.to_string());
    }
    plan.rate_control = Some(RateControl::Crf { value: crf });
    plan
}

/// Returns why a finished output must not replace its source, or `None` when it
/// carries every stream the plan kept and has the source's length.
///
/// The duration allowance covers the few hundredths of a second each resume
/// segment join adds (about 2 s over a two-hour film).
fn output_replaces_source_problem(
    plan: &TranscodePlan,
    metadata: &MediaMetadata,
    actual: &crate::media::analyzer::StreamCounts,
) -> Option<String> {
    if actual.video == 0 {
        return Some("it has no video stream".to_string());
    }
    let expected_audio = match &plan.audio {
        AudioStreamPlan::Drop => 0,
        AudioStreamPlan::PerTrack { tracks } => tracks.len(),
        _ => plan
            .audio_stream_indices
            .as_ref()
            .map_or(metadata.audio_streams.len(), Vec::len),
    };
    if actual.audio != expected_audio {
        return Some(format!(
            "it has {} audio tracks, expected {expected_audio}",
            actual.audio
        ));
    }
    let expected_subtitles = match &plan.subtitles {
        SubtitleStreamPlan::CopyAllCompatible if plan.container.eq_ignore_ascii_case("mkv") => {
            Some(metadata.subtitle_streams.len())
        }
        SubtitleStreamPlan::CopyAllCompatible => None,
        SubtitleStreamPlan::CopySelected { indices }
        | SubtitleStreamPlan::Extract {
            keep_indices: indices,
            ..
        } => Some(indices.len()),
        SubtitleStreamPlan::Drop | SubtitleStreamPlan::Burn { .. } => Some(0),
    };
    if let Some(expected) = expected_subtitles
        && actual.subtitle != expected
    {
        return Some(format!(
            "it has {} subtitle tracks, expected {expected}",
            actual.subtitle
        ));
    }
    if metadata.duration_secs > 0.0 {
        let Some(output_duration) = actual.duration_secs else {
            return Some("its duration could not be read".to_string());
        };
        let allowance = 1.0 + metadata.duration_secs * 0.001;
        let difference = (output_duration - metadata.duration_secs).abs();
        if difference > allowance {
            return Some(format!(
                "it is {output_duration:.1} s long, the source is {:.1} s",
                metadata.duration_secs
            ));
        }
    }
    None
}

/// Arguments for joining resume segments back into one file.
///
/// `-map 0` is required: without it FFmpeg's default stream selection keeps
/// only one video, one audio and one subtitle stream, silently dropping every
/// other track the segments carry. The concat demuxer drops chapters, so they
/// come from an FFmetadata file written from the source's chapter list.
fn resume_concat_args(
    manifest_path: &Path,
    chapters_ffmetadata: Option<&Path>,
    muxer: &str,
    output_path: &Path,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "-hide_banner",
        "-y",
        "-loglevel",
        "error",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ]
    .iter()
    .map(Into::into)
    .collect();
    args.push(manifest_path.as_os_str().to_os_string());
    if let Some(chapters) = chapters_ffmetadata {
        args.push("-i".into());
        args.push(chapters.as_os_str().to_os_string());
    }
    args.push("-map".into());
    args.push("0".into());
    if chapters_ffmetadata.is_some() {
        args.push("-map_chapters".into());
        args.push("1".into());
    }
    for arg in ["-c", "copy", "-f", muxer] {
        args.push(arg.into());
    }
    args.push(output_path.as_os_str().to_os_string());
    args
}

/// The stream parameters of one resume segment that must be identical across
/// segments for a `-c copy` join to stay decodable: per audio stream the codec,
/// channel count, sample rate and codec header (extradata) hash; per video
/// stream the codec and frame size. Only the container header is read.
async fn segment_stream_signature(path: &Path) -> Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Probe {
        #[serde(default)]
        streams: Vec<Stream>,
    }
    #[derive(serde::Deserialize)]
    struct Stream {
        codec_type: Option<String>,
        codec_name: Option<String>,
        channels: Option<u32>,
        sample_rate: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        extradata_hash: Option<String>,
    }
    let output = tokio::process::Command::new("ffprobe")
        .kill_on_drop(true)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_data_hash",
            "MD5",
            "-show_entries",
            "stream=codec_type,codec_name,channels,sample_rate,width,height,extradata_hash",
        ])
        .arg(path)
        .output()
        .await?;
    if !output.status.success() {
        return Err(crate::error::AlchemistError::Analyzer(format!(
            "Could not probe resume segment {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let probe: Probe = serde_json::from_slice(&output.stdout)
        .map_err(|err| crate::error::AlchemistError::Analyzer(err.to_string()))?;
    let field = |value: &Option<String>| value.clone().unwrap_or_else(|| "?".to_string());
    Ok(probe
        .streams
        .iter()
        .map(|stream| {
            let kind = field(&stream.codec_type);
            let codec = field(&stream.codec_name);
            match kind.as_str() {
                "audio" => format!(
                    "audio {codec} {}ch {}Hz header {}",
                    stream.channels.unwrap_or(0),
                    field(&stream.sample_rate),
                    field(&stream.extradata_hash)
                ),
                "video" => format!(
                    "video {codec} {}x{}",
                    stream.width.unwrap_or(0),
                    stream.height.unwrap_or(0)
                ),
                _ => format!("{kind} {codec}"),
            }
        })
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
struct SegmentMismatch {
    segment: usize,
    expected: String,
    found: String,
}

/// The first segment whose stream signature differs from segment 0's, with the
/// first differing stream of each (or the whole list when the stream count
/// differs).
fn first_segment_mismatch(signatures: &[Vec<String>]) -> Option<SegmentMismatch> {
    let (first, rest) = signatures.split_first()?;
    for (offset, signature) in rest.iter().enumerate() {
        if signature == first {
            continue;
        }
        let segment = offset + 1;
        if signature.len() != first.len() {
            return Some(SegmentMismatch {
                segment,
                expected: first.join(", "),
                found: signature.join(", "),
            });
        }
        if let Some((expected, found)) = first
            .iter()
            .zip(signature.iter())
            .find(|(expected, found)| expected != found)
        {
            return Some(SegmentMismatch {
                segment,
                expected: expected.clone(),
                found: found.clone(),
            });
        }
    }
    None
}

/// Writes the source's chapters as an FFmetadata file. Returns false when the
/// source has none. Only the container header is read.
async fn write_chapters_ffmetadata(source: &Path, destination: &Path) -> Result<bool> {
    #[derive(serde::Deserialize)]
    struct Probe {
        #[serde(default)]
        chapters: Vec<Chapter>,
    }
    #[derive(serde::Deserialize)]
    struct Chapter {
        start_time: String,
        end_time: String,
        #[serde(default)]
        tags: std::collections::HashMap<String, String>,
    }
    let output = tokio::process::Command::new("ffprobe")
        .kill_on_drop(true)
        .args(["-v", "error", "-print_format", "json", "-show_chapters"])
        .arg(source)
        .output()
        .await?;
    if !output.status.success() {
        return Err(crate::error::AlchemistError::Analyzer(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let probe: Probe = serde_json::from_slice(&output.stdout)
        .map_err(|err| crate::error::AlchemistError::Analyzer(err.to_string()))?;
    if probe.chapters.is_empty() {
        return Ok(false);
    }
    let escape = |value: &str| {
        let mut escaped = String::with_capacity(value.len());
        for ch in value.chars() {
            if matches!(ch, '=' | ';' | '#' | '\\' | '\n') {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
        escaped
    };
    let millis = |seconds: &str| (seconds.parse::<f64>().unwrap_or(0.0) * 1000.0).round() as i64;
    let mut text = String::from(";FFMETADATA1\n");
    for chapter in probe.chapters {
        text.push_str("[CHAPTER]\nTIMEBASE=1/1000\n");
        text.push_str(&format!("START={}\n", millis(&chapter.start_time)));
        text.push_str(&format!("END={}\n", millis(&chapter.end_time)));
        if let Some(title) = chapter.tags.get("title") {
            text.push_str(&format!("title={}\n", escape(title)));
        }
    }
    tokio::fs::write(destination, text).await?;
    Ok(true)
}

impl Pipeline {
    pub fn new(
        db: Arc<crate::db::Db>,
        orchestrator: Arc<Transcoder>,
        config: Arc<RwLock<crate::config::Config>>,
        hardware_state: HardwareState,
        event_channels: Arc<crate::db::EventChannels>,
        dry_run: bool,
    ) -> Self {
        Self {
            db,
            orchestrator,
            config,
            hardware_state,
            event_channels,
            dry_run,
            cpu_lane: false,
        }
    }

    /// Runs jobs on the CPU lane: planned without the GPU, encoded in software
    /// with `hardware.cpu_lane_preset` / `cpu_lane_crf`.
    pub fn for_cpu_lane(mut self) -> Self {
        self.cpu_lane = true;
        self
    }

    async fn store_job_input_metadata(&self, job_id: i64, metadata: &MediaMetadata) {
        if let Err(err) = self.db.set_job_input_metadata(job_id, metadata).await {
            tracing::warn!(job_id, "Failed to store input metadata: {err}");
        }
    }

    async fn record_job_log(&self, job_id: i64, level: &str, message: &str) {
        if let Err(err) = self.db.add_log(level, Some(job_id), message).await {
            tracing::warn!(job_id, "Failed to record log: {err}");
        }
    }

    async fn record_job_decision(&self, job_id: i64, action: &str, reason: &str) {
        if let Err(err) = self.db.add_decision(job_id, action, reason).await {
            tracing::warn!(job_id, "Failed to record decision: {err}");
        }
    }

    async fn record_job_decision_with_explanation(
        &self,
        job_id: i64,
        action: &str,
        explanation: &crate::explanations::Explanation,
    ) {
        if let Err(err) = self
            .db
            .add_decision_with_explanation(job_id, action, explanation)
            .await
        {
            tracing::warn!(job_id, "Failed to record decision explanation: {err}");
        }
    }

    async fn record_job_failure_explanation(
        &self,
        job_id: i64,
        explanation: &crate::explanations::Explanation,
    ) {
        if let Err(err) = self
            .db
            .upsert_job_failure_explanation(job_id, explanation)
            .await
        {
            tracing::warn!(job_id, "Failed to record failure explanation: {err}");
        }
    }

    /// Record a terminal failure for a job: the error log line, the job log row,
    /// the failure explanation, and the `Failed` state transition. Every failure
    /// exit in `process_job` needs all four, and doing them by hand at each exit
    /// is how they drift apart.
    ///
    /// The caller still decides the `JobFailure` classification and returns it,
    /// because that choice (transient vs. corrupt vs. planner bug) is the part
    /// that genuinely differs per call site.
    async fn mark_job_failed(&self, job_id: i64, message: &str) {
        tracing::error!("Job {}: {}", job_id, message);
        self.record_job_log(job_id, "error", message).await;
        let explanation = crate::explanations::failure_from_summary(message);
        self.record_job_failure_explanation(job_id, &explanation)
            .await;
        if let Err(e) = self
            .update_job_state(job_id, crate::db::JobState::Failed)
            .await
        {
            tracing::warn!(job_id, "Failed to update job state to failed: {e}");
        }
    }

    /// Tells the metrics subscriber which encoder an attempt runs on. Remuxes
    /// have no encoder and send nothing.
    fn publish_encoder_selection(&self, job_id: i64, plan: &TranscodePlan) {
        let Some(encoder) = plan.encoder.filter(|_| !plan.is_remux) else {
            return;
        };
        let _ = self
            .event_channels
            .jobs
            .send(crate::db::JobEvent::EncoderSelected {
                job_id,
                encoder: encoder.ffmpeg_encoder_name().to_string(),
                backend: encoder.backend().as_str().to_string(),
            });
    }

    async fn record_encode_attempt(&self, job_id: i64, input: crate::db::EncodeAttemptInput) {
        if let Err(err) = self.db.insert_encode_attempt(input).await {
            tracing::warn!(job_id, "Failed to record encode attempt: {err}");
        }
    }

    /// Chapters in the finished output, or `None` when the source has none to
    /// lose or the output cannot be probed.
    async fn count_output_chapters(
        &self,
        job_id: i64,
        metadata: &MediaMetadata,
        output_path: &Path,
    ) -> Option<u32> {
        if metadata.chapter_count == 0 {
            return None;
        }

        match crate::media::analyzer::Analyzer::probe_chapter_count(output_path).await {
            Ok(output_chapters) => Some(output_chapters),
            Err(err) => {
                tracing::warn!(
                    job_id,
                    output_path = %output_path.display(),
                    "Failed to verify chapter preservation: {err}"
                );
                None
            }
        }
    }

    async fn purge_resume_session_state(&self, job_id: i64) -> Result<()> {
        purge_resume_session(&self.db, job_id).await
    }

    async fn prepare_resume_session(
        &self,
        job: &Job,
        plan: &TranscodePlan,
        metadata: &MediaMetadata,
        output_path: &Path,
    ) -> Result<Option<(crate::db::JobResumeSession, Vec<ResumeSegment>)>> {
        if !resumable_plan_supported(plan, metadata) {
            if self.db.get_resume_session(job.id).await?.is_some() {
                self.purge_resume_session_state(job.id).await?;
            }
            return Ok(None);
        }

        let mtime_hash = mtime_hash_from_path(Path::new(&job.input_path))?;
        let plan_hash =
            plan_hash_for_resume(plan, metadata.video_stream_index, output_path, &mtime_hash)?;
        let scratch_dir = self.config.read().await.files.scratch_dir.clone();
        let temp_dir = resume_temp_dir_for(output_path, job.id, scratch_dir.as_deref());
        let concat_manifest_path = concat_manifest_path_for(&temp_dir);
        let bounds = resume_plan_bounds(metadata, resume_segment_length_secs() as f64);
        let existing_session = self.db.get_resume_session(job.id).await?;
        let session_changed = existing_session.as_ref().is_some_and(|session| {
            session.strategy != RESUME_STRATEGY_SEGMENT_V1
                || session.plan_hash != plan_hash
                || session.mtime_hash != mtime_hash
                || Path::new(&session.temp_dir) != temp_dir.as_path()
        });
        // Checked with or without a session row: purges by older versions
        // left segment rows behind on their own.
        let bounds_changed =
            !stored_segments_match_bounds(&self.db.list_resume_segments(job.id).await?, &bounds);
        if session_changed || bounds_changed {
            self.purge_resume_session_state(job.id).await?;
        }

        tokio::fs::create_dir_all(&temp_dir).await?;
        let session = self
            .db
            .upsert_resume_session(&crate::db::UpsertJobResumeSessionInput {
                job_id: job.id,
                strategy: RESUME_STRATEGY_SEGMENT_V1.to_string(),
                plan_hash,
                mtime_hash,
                temp_dir: temp_dir.display().to_string(),
                concat_manifest_path: concat_manifest_path.display().to_string(),
                segment_length_secs: resume_segment_length_secs(),
                status: RESUME_SESSION_STATUS_ACTIVE.to_string(),
            })
            .await?;

        let existing_segments = self.db.list_resume_segments(job.id).await?;
        let segments =
            enumerate_resume_segments(&bounds, &temp_dir, output_path, &existing_segments);
        for segment in &segments {
            self.db
                .upsert_resume_segment(&crate::db::UpsertJobResumeSegmentInput {
                    job_id: job.id,
                    segment_index: segment.segment_index,
                    start_secs: segment.start_secs,
                    duration_secs: segment.duration_secs,
                    temp_path: segment.temp_path.display().to_string(),
                    status: segment.status.clone(),
                    attempt_count: segment.attempt_count,
                })
                .await?;
        }

        Ok(Some((session, segments)))
    }

    async fn encode_resume_segment(
        &self,
        job: &Job,
        plan: &TranscodePlan,
        metadata: &MediaMetadata,
        segment: &ResumeSegment,
    ) -> Result<()> {
        let next_attempt = segment.attempt_count + 1;
        self.db
            .set_resume_segment_status(
                job.id,
                segment.segment_index,
                RESUME_SEGMENT_STATUS_ENCODING,
                next_attempt,
            )
            .await?;

        if segment.temp_path.exists() {
            let _ = tokio::fs::remove_file(&segment.temp_path).await;
        }

        let mut segment_plan = plan.clone();
        segment_plan.output_path = Some(segment.temp_path.clone());
        let hardware_info = self.hardware_state.snapshot().await;
        let observer: Arc<dyn crate::orchestrator::ExecutionObserver> =
            Arc::new(ResumeSegmentObserver::new(
                job.id,
                self.db.clone(),
                self.event_channels.clone(),
                segment.start_secs,
                segment.duration_secs,
                metadata.duration_secs,
            ));

        let result = self
            .orchestrator
            .transcode_media(crate::orchestrator::TranscodeRequest {
                job_id: Some(job.id),
                input: Path::new(&job.input_path),
                output: &segment.temp_path,
                hw_info: hardware_info.as_ref(),
                dry_run: self.dry_run,
                metadata,
                plan: &segment_plan,
                observer: Some(observer),
                clip_start_seconds: Some(segment.start_secs),
                clip_duration_seconds: Some(segment.duration_secs),
            })
            .await;

        match result {
            Ok(()) => {
                self.db
                    .set_resume_segment_status(
                        job.id,
                        segment.segment_index,
                        RESUME_SEGMENT_STATUS_COMPLETED,
                        next_attempt,
                    )
                    .await?;
                let completed = self.db.completed_resume_duration_secs(job.id).await?;
                let progress = if metadata.duration_secs > 0.0 {
                    (completed / metadata.duration_secs * 100.0).clamp(0.0, 99.9)
                } else {
                    0.0
                };
                self.update_job_progress(job.id, progress).await;
                Ok(())
            }
            Err(err) => {
                let _ = tokio::fs::remove_file(&segment.temp_path).await;
                self.db
                    .set_resume_segment_status(
                        job.id,
                        segment.segment_index,
                        RESUME_SEGMENT_STATUS_PENDING,
                        next_attempt,
                    )
                    .await?;
                Err(err)
            }
        }
    }

    async fn concat_resume_segments(
        &self,
        job_id: i64,
        session: &crate::db::JobResumeSession,
        segments: &[ResumeSegment],
        // The original file, for its chapters.
        join_source: Option<&Path>,
        temp_output_path: &Path,
        container: &str,
    ) -> Result<()> {
        let manifest_path = PathBuf::from(&session.concat_manifest_path);
        let mut manifest = String::from("ffconcat version 1.0\n");
        for segment in segments {
            manifest.push_str("file '");
            manifest.push_str(&escape_ffconcat_path(&segment.temp_path));
            manifest.push_str("'\n");
            // The planned length, not whatever the segment file reports: a
            // subtitle cue running past the cut makes the file report a longer
            // duration, which used to leave a gap at the join.
            manifest.push_str(&format!("duration {:.6}\n", segment.duration_secs));
        }
        tokio::fs::write(&manifest_path, manifest).await?;

        // A `-c copy` join keeps only the first segment's codec headers. If any
        // later segment was encoded with different stream parameters (an Opus
        // track with a different channel layout, a different encoder after a
        // fallback), the joined file plays until that segment and then fails to
        // decode, and the source-deletion check cannot see it because the track
        // count and duration still match. Refuse to join instead, and drop the
        // resume state so a retry re-encodes every segment the same way.
        let mut signatures = Vec::with_capacity(segments.len());
        if segments.len() > 1 {
            for segment in segments {
                signatures.push(segment_stream_signature(&segment.temp_path).await?);
            }
        }
        if let Some(mismatch) = first_segment_mismatch(&signatures) {
            let message = format!(
                "Resume segment {} does not match segment 0 (segment 0: {}; segment {}: {}). Not joining; the original is kept and the segments are discarded so a retry starts clean.",
                mismatch.segment, mismatch.expected, mismatch.segment, mismatch.found
            );
            tracing::error!(job_id, "{message}");
            self.record_job_log(job_id, "error", &message).await;
            if let Err(err) = self.purge_resume_session_state(job_id).await {
                tracing::warn!(job_id, "Failed to purge mismatched resume segments: {err}");
            }
            return Err(crate::error::AlchemistError::FFmpeg(message));
        }

        // Chapters from a header-only probe of the source (reading the source
        // as a second input would read the whole file again).
        let chapters_file = match join_source {
            Some(source) => {
                let path = manifest_path.with_extension("chapters.ffmeta");
                match write_chapters_ffmetadata(source, &path).await {
                    Ok(true) => Some(path),
                    Ok(false) => None,
                    Err(err) => {
                        tracing::warn!(job_id, "Could not read source chapters: {err}");
                        None
                    }
                }
            }
            None => None,
        };

        if temp_output_path.exists() {
            let _ = tokio::fs::remove_file(temp_output_path).await;
        }

        let output = tokio::process::Command::new("ffmpeg")
            .args(resume_concat_args(
                &manifest_path,
                chapters_file.as_deref(),
                &ffmpeg_muxer_for_container(container),
                temp_output_path,
            ))
            .output()
            .await?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let message = if stderr.is_empty() {
                "FFmpeg concat failed".to_string()
            } else {
                format!("FFmpeg concat failed: {stderr}")
            };
            self.record_job_log(job_id, "error", &message).await;
            return Err(crate::error::AlchemistError::FFmpeg(message));
        }

        Ok(())
    }

    async fn build_execution_result_for_output(
        &self,
        job_id: i64,
        plan: &TranscodePlan,
        output_path: &Path,
    ) -> ExecutionResult {
        let encoder = plan.encoder;
        let planned_output_codec = plan.output_codec.unwrap_or_else(|| {
            encoder
                .map(Encoder::output_codec)
                .unwrap_or(plan.requested_codec)
        });
        let actual_probe = if !self.dry_run && output_path.exists() {
            crate::media::analyzer::Analyzer::probe_output_details(output_path)
                .await
                .ok()
        } else {
            None
        };
        let actual_output_codec = actual_probe
            .as_ref()
            .and_then(|probe| crate::media::executor::output_codec_from_name(&probe.codec_name));
        let actual_encoder_name = actual_probe
            .as_ref()
            .and_then(|probe| {
                probe
                    .stream_encoder_tag
                    .clone()
                    .or_else(|| probe.format_encoder_tag.clone())
            })
            .or_else(|| {
                if plan.is_remux {
                    Some("copy".to_string())
                } else {
                    encoder.map(|enc| enc.ffmpeg_encoder_name().to_string())
                }
            });
        let codec_mismatch =
            actual_output_codec.is_some_and(|actual_codec| actual_codec != planned_output_codec);
        let encoder_mismatch = encoder.is_some_and(|enc| {
            actual_probe
                .as_ref()
                .and_then(|probe| probe.stream_encoder_tag.as_deref())
                .is_some_and(|tag| !crate::media::executor::encoder_tag_matches(enc, tag))
        });

        if let (true, Some(codec)) = (codec_mismatch, actual_output_codec) {
            tracing::warn!(
                "Job {}: Planned codec {} but resumable output probed as {}",
                job_id,
                planned_output_codec.as_str(),
                codec.as_str()
            );
        }

        ExecutionResult {
            requested_codec: plan.requested_codec,
            planned_output_codec,
            requested_encoder: encoder,
            used_encoder: encoder,
            used_backend: plan.backend.or_else(|| encoder.map(Encoder::backend)),
            fallback: plan.fallback.clone(),
            fallback_occurred: plan.fallback.is_some() || codec_mismatch || encoder_mismatch,
            actual_output_codec,
            actual_encoder_name,
        }
    }

    async fn execute_resumable_transcode(
        &self,
        job: &Job,
        plan: &TranscodePlan,
        metadata: &MediaMetadata,
        temp_output_path: &Path,
    ) -> Result<Option<ExecutionResult>> {
        let Some((session, segments)) = self
            .prepare_resume_session(job, plan, metadata, Path::new(&job.output_path))
            .await?
        else {
            return Ok(None);
        };

        let pending_segments = segments
            .iter()
            .filter(|segment| segment.status != RESUME_SEGMENT_STATUS_COMPLETED)
            .cloned()
            .collect::<Vec<_>>();
        let completed_secs = segments
            .iter()
            .filter(|segment| segment.status == RESUME_SEGMENT_STATUS_COMPLETED)
            .map(|segment| segment.duration_secs)
            .sum::<f64>();
        if metadata.duration_secs > 0.0 && completed_secs > 0.0 {
            let progress = (completed_secs / metadata.duration_secs * 100.0).clamp(0.0, 99.9);
            self.update_job_progress(job.id, progress).await;
        }

        for segment in &pending_segments {
            if self.should_stop_job(job.id).await? {
                return Err(crate::error::AlchemistError::Cancelled);
            }
            // One retry per segment: segment encodes have failed under heavy GPU
            // load (an audio encoder opening late) and passed on a rerun.
            if let Err(err) = self
                .encode_resume_segment(job, plan, metadata, segment)
                .await
            {
                if matches!(err, crate::error::AlchemistError::Cancelled)
                    || self.should_stop_job(job.id).await?
                {
                    return Err(err);
                }
                // A crash (SIGSEGV etc.) is deterministic for this encoder and
                // input: rerunning the same command only crashes again. Surface
                // it so the job-level handler can try the CPU fallback once.
                if matches!(&err, crate::error::AlchemistError::FFmpeg(detail)
                    if crate::explanations::is_encoder_crash(detail))
                {
                    let message = format!(
                        "Segment {} crashed ({err}); not retrying the same encoder.",
                        segment.segment_index
                    );
                    tracing::warn!(job_id = job.id, "{message}");
                    self.record_job_log(job.id, "warn", &message).await;
                    return Err(err);
                }
                let message = format!(
                    "Segment {} failed ({err}); retrying it once.",
                    segment.segment_index
                );
                tracing::warn!(job_id = job.id, "{message}");
                self.record_job_log(job.id, "warn", &message).await;
                self.encode_resume_segment(job, plan, metadata, segment)
                    .await?;
            }
        }

        self.db
            .upsert_resume_session(&crate::db::UpsertJobResumeSessionInput {
                job_id: session.job_id,
                strategy: session.strategy.clone(),
                plan_hash: session.plan_hash.clone(),
                mtime_hash: session.mtime_hash.clone(),
                temp_dir: session.temp_dir.clone(),
                concat_manifest_path: session.concat_manifest_path.clone(),
                segment_length_secs: session.segment_length_secs,
                status: RESUME_SESSION_STATUS_SEGMENTS_COMPLETE.to_string(),
            })
            .await?;

        let completed_segments = self
            .db
            .list_resume_segments(job.id)
            .await?
            .into_iter()
            .map(|segment| ResumeSegment {
                segment_index: segment.segment_index,
                start_secs: segment.start_secs,
                duration_secs: segment.duration_secs,
                temp_path: PathBuf::from(segment.temp_path),
                status: segment.status,
                attempt_count: segment.attempt_count,
            })
            .collect::<Vec<_>>();

        self.concat_resume_segments(
            job.id,
            &session,
            &completed_segments,
            Some(Path::new(&job.input_path)),
            temp_output_path,
            &plan.container,
        )
        .await?;

        Ok(Some(
            self.build_execution_result_for_output(job.id, plan, temp_output_path)
                .await,
        ))
    }

    pub async fn enqueue_discovered(&self, discovered: DiscoveredMedia) -> Result<()> {
        let _ = enqueue_discovered_with_db(&self.db, discovered).await?;
        Ok(())
    }
}

pub async fn enqueue_discovered_with_db(
    db: &crate::db::Db,
    discovered: DiscoveredMedia,
) -> Result<bool> {
    let settings = match db.get_file_settings().await {
        Ok(settings) => settings,
        Err(e) => {
            tracing::error!("Failed to fetch file settings, using defaults: {}", e);
            default_file_settings()
        }
    };

    match resolve_discovered_for_enqueue(db, &discovered, &settings).await? {
        Some(prepared) => Ok(db
            .enqueue_jobs_batch(std::slice::from_ref(&prepared))
            .await?
            > 0),
        None => Ok(false),
    }
}

/// Resolve a discovered file into a row ready for insertion, or `None` if it
/// should be skipped (matches a generated-output pattern, already tracked as a
/// job output, or its output already exists and `replace_strategy = keep`).
/// A file whose path is not valid UTF-8 resolves to a row with `skip_reason`
/// set, which is recorded as a skipped job rather than queued.
///
/// Callers fetch `settings` once and reuse it across many files, avoiding the
/// per-file `get_file_settings` round-trip the old per-file path incurred. The
/// returned [`crate::db::PreparedEnqueue`] is written via
/// [`crate::db::Db::enqueue_jobs_batch`], letting the scan path batch a whole
/// chunk of files into a single write transaction.
pub async fn resolve_discovered_for_enqueue(
    db: &crate::db::Db,
    discovered: &DiscoveredMedia,
    settings: &crate::db::FileSettings,
) -> Result<Option<crate::db::PreparedEnqueue>> {
    if let Some(reason) = skip_reason_for_discovered_path(db, &discovered.path, settings).await? {
        tracing::info!("Skipping {:?} ({})", discovered.path, reason);
        return Ok(None);
    }

    let output_path =
        settings.output_path_for_source(&discovered.path, discovered.source_root.as_deref());
    if output_path.exists() && !settings.should_replace_existing_output() {
        tracing::info!(
            "Skipping {:?} (output exists, replace_strategy = keep)",
            discovered.path
        );
        return Ok(None);
    }

    if discovered.path == output_path {
        return Err(crate::error::AlchemistError::Config(
            "Output path matches input path".into(),
        ));
    }

    let source_device = crate::system::device_id::device_id_for_async(&discovered.path).await;
    let mtime_hash = crate::db::mtime_hash_string(discovered.mtime);

    // Job paths are stored as text, so a path that is not valid UTF-8 (a
    // legacy-encoded name on Linux, an unpaired surrogate on Windows) cannot
    // be stored or processed losslessly. Record it as a skipped job under its
    // lossy display path instead of dropping it unseen (P2-63). Nothing exists
    // at that path, so a restart only fails to find the file. (If a real file
    // has exactly that name, its own row wins: the insert does nothing.)
    let (Some(input_path), Some(output_path_str)) =
        (discovered.path.to_str(), output_path.to_str())
    else {
        tracing::info!(
            "Skipping {:?} ({PATH_NOT_UTF8_REASON}: the path is not valid UTF-8)",
            discovered.path
        );
        return Ok(Some(crate::db::PreparedEnqueue {
            input_path: discovered.path.to_string_lossy().into_owned(),
            output_path: output_path.to_string_lossy().into_owned(),
            mtime_hash,
            source_device,
            skip_reason: Some(PATH_NOT_UTF8_REASON.to_string()),
        }));
    };

    Ok(Some(crate::db::PreparedEnqueue {
        input_path: input_path.to_string(),
        output_path: output_path_str.to_string(),
        mtime_hash,
        source_device,
        skip_reason: None,
    }))
}

/// Decision reason for a discovered file whose path is not valid UTF-8.
pub const PATH_NOT_UTF8_REASON: &str = "path_not_utf8";

pub fn default_file_settings() -> crate::db::FileSettings {
    crate::db::FileSettings {
        id: 1,
        delete_source: false,
        output_extension: "mkv".to_string(),
        output_suffix: "-alchemist".to_string(),
        replace_strategy: "keep".to_string(),
        output_root: None,
    }
}

pub(crate) fn matches_generated_output_pattern(
    path: &Path,
    settings: &crate::db::FileSettings,
) -> bool {
    let expected_extension = settings.output_extension.trim_start_matches('.');
    if !expected_extension.is_empty() {
        let actual_extension = match path.extension().and_then(|extension| extension.to_str()) {
            Some(extension) => extension,
            None => return false,
        };
        if !actual_extension.eq_ignore_ascii_case(expected_extension) {
            return false;
        }
    }

    let suffix = if settings.output_suffix.is_empty() {
        "-alchemist"
    } else {
        settings.output_suffix.as_str()
    };

    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.ends_with(suffix))
}

pub async fn skip_reason_for_discovered_path(
    db: &crate::db::Db,
    path: &Path,
    settings: &crate::db::FileSettings,
) -> Result<Option<&'static str>> {
    if matches_generated_output_pattern(path, settings) {
        return Ok(Some("matches generated output naming pattern"));
    }

    let path_string = path.to_string_lossy();
    if db.has_job_with_output_path(path_string.as_ref()).await? {
        return Ok(Some("already tracked as a job output"));
    }

    Ok(None)
}

/// Creates a temporary output path for encoding.
/// Uses a predictable `.alchemist.<job_id>.tmp` suffix - this is acceptable because:
/// 1. The suffix is unique to Alchemist and unlikely to conflict
/// 2. Files are created in user-owned media directories
/// 3. The job id makes the temp path unique per job, so two jobs whose output
///    paths collide never share (and clobber) the same temp file
///
/// The job id keeps the path deterministic per job, preserving resume semantics.
fn temp_output_path_for(path: &Path, job_id: i64) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let filename = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("output");
    parent.join(format!("{filename}.alchemist.{job_id}.tmp"))
}

fn resume_temp_dir_for(output_path: &Path, job_id: i64, scratch_dir: Option<&str>) -> PathBuf {
    if let Some(scratch) = scratch_dir
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .filter(|path| path.is_dir())
    {
        return scratch.join(format!("alchemist-resume-{job_id}"));
    }
    let parent = output_path.parent().unwrap_or_else(|| Path::new(""));
    let filename = output_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("output");
    parent.join(format!(".{filename}.alchemist.resume-{job_id}"))
}

fn concat_manifest_path_for(temp_dir: &Path) -> PathBuf {
    temp_dir.join("segments.ffconcat")
}

fn escape_ffconcat_path(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

fn ffmpeg_muxer_for_container(container: &str) -> String {
    match container.to_ascii_lowercase().as_str() {
        "mkv" => "matroska".to_string(),
        "mp4" => "mp4".to_string(),
        "mov" => "mov".to_string(),
        "avi" => "avi".to_string(),
        other => other.to_string(),
    }
}

fn mtime_hash_from_path(path: &Path) -> Result<String> {
    let metadata = std::fs::metadata(path)?;
    let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let duration = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    Ok(format!(
        "{}.{:09}",
        duration.as_secs(),
        duration.subsec_nanos()
    ))
}

/// Bumped whenever the contents of a resume segment change, so sessions made
/// by an older version are discarded instead of joined with new segments.
/// 3: segments carry subtitles; the join uses planned durations (format 2
///    segments had no subtitles).
const RESUME_SEGMENT_FORMAT: u32 = 3;

/// `video_stream_index` is the source video stream the segments map
/// (`0:v:N`). Earlier versions always mapped `0:v:0`, so for index 0 the hash
/// is unchanged and those sessions still resume; anything else changes the
/// hash, which discards a session whose segments may hold another stream
/// (P2-57).
fn plan_hash_for_resume(
    plan: &TranscodePlan,
    video_stream_index: Option<usize>,
    output_path: &Path,
    mtime_hash: &str,
) -> Result<String> {
    let serialized = match video_stream_index {
        Some(0) => serde_json::to_vec(&(RESUME_SEGMENT_FORMAT, plan, output_path, mtime_hash)),
        other => serde_json::to_vec(&(RESUME_SEGMENT_FORMAT, plan, output_path, mtime_hash, other)),
    }
    .map_err(|err| crate::error::AlchemistError::Unknown(format!("Failed to hash plan: {err}")))?;
    let mut hasher = Sha256::new();
    hasher.update(serialized);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

/// Extract plans stay on the single-pass path: the resume runner does not
/// write sidecars. (Extract mode with nothing to extract is planned as
/// `CopySelected`, which does resume.)
fn resumable_plan_supported(plan: &TranscodePlan, metadata: &MediaMetadata) -> bool {
    matches!(plan.decision, TranscodeDecision::Transcode { .. })
        && !plan.is_remux
        && !matches!(plan.subtitles, SubtitleStreamPlan::Extract { .. })
        && metadata.duration_secs > 0.0
}

fn chapter_preservation_warning(source_chapters: u32, output_chapters: u32) -> Option<String> {
    if source_chapters > 0 && output_chapters < source_chapters {
        return Some(format!(
            "Output has fewer chapters than the source (source: {source_chapters}, output: {output_chapters})."
        ));
    }
    None
}

/// Start and length of each resume segment for a file of `total_duration_secs`
/// cut into `segment_length_secs` pieces. The pieces cover the whole duration
/// without gaps.
///
/// A container a few milliseconds longer than a whole number of segments
/// (600.032 s with 600 s segments) used to get a final segment holding no
/// complete video frame. Hardware encoders crash when flushed with zero frames
/// (av1_vaapi segfaults), so the job failed after every retry. A short tail is
/// folded into the segment before it instead.
fn resume_segment_bounds(total_duration_secs: f64, segment_length_secs: f64) -> Vec<(f64, f64)> {
    let mut count = (total_duration_secs / segment_length_secs).ceil() as i64;
    if count > 1 {
        let tail_secs = total_duration_secs - (count - 1) as f64 * segment_length_secs;
        if tail_secs < MIN_RESUME_TAIL_SECS.min(segment_length_secs / 2.0) {
            count -= 1;
        }
    }
    (0..count)
        .map(|index| {
            let start = index as f64 * segment_length_secs;
            let length = if index == count - 1 {
                // The last segment runs to the end, including any folded tail.
                total_duration_secs - start
            } else {
                segment_length_secs
            };
            (start, length)
        })
        .collect()
}

/// Resume segment bounds for `metadata`, planned over the video stream.
///
/// A container can run past the last video frame: Matroska's duration covers
/// every track, so a subtitle cue that outlasts the video (or a few seconds of
/// trailing audio) stretches it. Segments planned from the container duration
/// then included some that start after the video has ended, with no frame to
/// encode, and hardware encoders crash when flushed with zero frames. The
/// segments are therefore placed over the video stream (`video_end_secs`, when
/// it was measured and ends before the container), and only the last one runs
/// on to the container end, so nothing after the video is dropped. Without a
/// measured video end, the container duration is used as before.
fn resume_plan_bounds(metadata: &MediaMetadata, segment_length_secs: f64) -> Vec<(f64, f64)> {
    let total_duration_secs = metadata.duration_secs;
    let video_end_secs = metadata
        .video_end_secs
        .filter(|end| end.is_finite() && *end > 0.0 && *end < total_duration_secs)
        .unwrap_or(total_duration_secs);
    let mut bounds = resume_segment_bounds(video_end_secs, segment_length_secs);
    if let Some((start, length)) = bounds.last_mut() {
        *length = total_duration_secs - *start;
    }
    bounds
}

/// True when every stored segment row has the bounds planned for its index.
/// Rows planned differently (by an older version that planned up to the
/// container duration, or for another segment length) must not be joined with
/// newly planned segments: a completed row would stand for a stretch of the
/// file its segment file does not hold.
fn stored_segments_match_bounds(
    stored: &[crate::db::JobResumeSegment],
    bounds: &[(f64, f64)],
) -> bool {
    stored.iter().all(|segment| {
        usize::try_from(segment.segment_index)
            .ok()
            .and_then(|index| bounds.get(index))
            .is_some_and(|(start, length)| {
                (segment.start_secs - start).abs() < 1e-6
                    && (segment.duration_secs - length).abs() < 1e-6
            })
    })
}

fn enumerate_resume_segments(
    bounds: &[(f64, f64)],
    temp_dir: &Path,
    output_path: &Path,
    existing_segments: &[crate::db::JobResumeSegment],
) -> Vec<ResumeSegment> {
    let extension = output_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("mkv");
    let mut by_index = HashMap::new();
    for segment in existing_segments {
        by_index.insert(segment.segment_index, segment);
    }

    bounds
        .iter()
        .copied()
        .enumerate()
        .map(|(segment_index, (start_secs, duration_secs))| {
            let segment_index = segment_index as i64;
            let temp_path = temp_dir.join(format!("segment-{segment_index:05}.{extension}"));
            let existing = by_index.get(&segment_index);
            let status = match existing {
                Some(segment)
                    if segment.status == RESUME_SEGMENT_STATUS_COMPLETED && temp_path.exists() =>
                {
                    segment.status.clone()
                }
                Some(segment) => {
                    if segment.status == RESUME_SEGMENT_STATUS_COMPLETED && !temp_path.exists() {
                        RESUME_SEGMENT_STATUS_PENDING.to_string()
                    } else {
                        segment.status.clone()
                    }
                }
                None => RESUME_SEGMENT_STATUS_PENDING.to_string(),
            };
            ResumeSegment {
                segment_index,
                start_secs,
                duration_secs,
                temp_path,
                status,
                attempt_count: existing.map(|segment| segment.attempt_count).unwrap_or(0),
            }
        })
        .collect()
}

impl Pipeline {
    /// Runs only the analysis and planning phases for a job.
    /// Does not execute any encode. Used by the startup
    /// auto-analyzer to populate skip/transcode decisions.
    pub async fn analyze_job_only(&self, job: crate::db::Job) -> Result<()> {
        let job_id = job.id;

        // Update status to analyzing
        self.update_job_state(job_id, crate::db::JobState::Analyzing)
            .await?;

        // Run ffprobe analysis
        let analyzer = crate::media::analyzer::FfmpegAnalyzer;
        let analysis = match analyzer
            .analyze_with_cache(&self.db, std::path::Path::new(&job.input_path))
            .await
        {
            Ok(a) => {
                // Store analyzed metadata for completed job detail retrieval
                self.store_job_input_metadata(job_id, &a.metadata).await;
                a
            }
            Err(e) => {
                let reason = format!("analysis_failed|error={e}");
                let failure_explanation = crate::explanations::failure_from_summary(&reason);
                self.record_job_log(job_id, "error", &reason).await;
                self.record_job_failure_explanation(job_id, &failure_explanation)
                    .await;
                // Record the terminal decision too, not just the failure. The
                // auto-analysis batch selects jobs by `status IN ('queued',
                // 'failed') AND NOT EXISTS (decisions)`, and `failed` is inside
                // that set — without a decision row this job is re-selected on
                // every pass, re-probing an unreadable file forever.
                self.record_job_decision(job_id, "skip", &reason).await;
                self.update_job_state(job_id, crate::db::JobState::Failed)
                    .await?;
                return Ok(());
            }
        };

        // Get the output path for planning
        let output_path = std::path::PathBuf::from(&job.output_path);

        // Get profile for this job's input path (if any)
        let profile = match self.db.get_profile_for_path(&job.input_path).await {
            Ok(p) => p,
            Err(e) => {
                let reason = format!("profile_lookup_failed|error={e}");
                let failure_explanation = crate::explanations::failure_from_summary(&reason);
                self.record_job_log(job_id, "error", &reason).await;
                self.record_job_failure_explanation(job_id, &failure_explanation)
                    .await;
                // Deliberately no decision row here: this is a transient database
                // error, not a property of the file, so the job stays eligible for
                // the next analysis pass. `_run_analysis_pass`'s per-pass seen-set
                // is what stops it from spinning inside a single pass.
                self.update_job_state(job_id, crate::db::JobState::Failed)
                    .await?;
                return Ok(());
            }
        };

        // Run the planner
        let config_snapshot = Arc::new(self.config.read().await.clone());
        let hw_info = self.hardware_state.snapshot().await;
        let planner = crate::media::planner::BasicPlanner::new(config_snapshot, hw_info);
        let plan = match planner
            .plan(&analysis, &output_path, profile.as_ref())
            .await
        {
            Ok(p) => p,
            Err(e) => {
                let reason = format!("planning_failed|error={e}");
                let failure_explanation = crate::explanations::failure_from_summary(&reason);
                self.record_job_log(job_id, "error", &reason).await;
                self.record_job_failure_explanation(job_id, &failure_explanation)
                    .await;
                // Terminal for this file's current state — record the decision so
                // the auto-analysis batch stops re-selecting it (see the
                // analysis_failed branch above).
                self.record_job_decision(job_id, "skip", &reason).await;
                self.update_job_state(job_id, crate::db::JobState::Failed)
                    .await?;
                return Ok(());
            }
        };

        // Store the decision and return to queued — do NOT encode
        match &plan.decision {
            crate::media::pipeline::TranscodeDecision::Skip { reason } => {
                let skip_code = reason.split('|').next().unwrap_or(reason).trim();
                tracing::info!(
                    job_id = job_id,
                    skip_code = skip_code,
                    "Job skipped: {}",
                    skip_code
                );
                self.record_job_decision(job_id, "skip", reason).await;
                self.update_job_state(job_id, crate::db::JobState::Skipped)
                    .await?;
            }
            crate::media::pipeline::TranscodeDecision::Remux { reason } => {
                self.record_job_decision(job_id, "transcode", reason).await;
                // Leave as queued — will be picked up for remux when engine starts
                self.update_job_state(job_id, crate::db::JobState::Queued)
                    .await?;
            }
            crate::media::pipeline::TranscodeDecision::Transcode { reason } => {
                self.record_job_decision(job_id, "transcode", reason).await;
                // Leave as queued — will be picked up for encoding when engine starts
                self.update_job_state(job_id, crate::db::JobState::Queued)
                    .await?;
            }
        }

        Ok(())
    }

    pub async fn process_job(&self, job: Job) -> std::result::Result<(), JobFailure> {
        let file_path = PathBuf::from(&job.input_path);

        let file_settings = match self.db.get_file_settings().await {
            Ok(settings) => settings,
            Err(e) => {
                tracing::error!("Failed to fetch file settings, using defaults: {}", e);
                default_file_settings()
            }
        };

        let output_path = PathBuf::from(&job.output_path);
        let temp_output_path = temp_output_path_for(&output_path, job.id);

        if file_path == output_path {
            tracing::error!(
                "Job {}: Output path matches input path; refusing to overwrite source.",
                job.id
            );
            self.record_job_decision(job.id, "skip", "Output path matches input path")
                .await;
            let _ = self
                .update_job_state(job.id, crate::db::JobState::Skipped)
                .await;
            return Ok(());
        }

        if output_path.exists() && !file_settings.should_replace_existing_output() {
            tracing::info!(
                "Job {}: Output exists and replace_strategy is keep. Skipping.",
                job.id
            );
            self.record_job_decision(job.id, "skip", "Output already exists")
                .await;
            let _ = self
                .update_job_state(job.id, crate::db::JobState::Skipped)
                .await;
            return Ok(());
        }

        if temp_output_path.exists()
            && let Err(err) = std::fs::remove_file(&temp_output_path)
        {
            tracing::warn!(
                "Job {}: Failed to remove stale temp output {:?}: {}",
                job.id,
                temp_output_path,
                err
            );
        }

        let file_name = file_path.file_name().unwrap_or_default();
        tracing::info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        tracing::info!("📹 Processing Job #{}: {:?}", job.id, file_name);
        tracing::info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

        let start_time = std::time::Instant::now();

        tracing::info!("[Job {}] Phase 1: Analyzing media...", job.id);
        if self.db.increment_attempt_count(job.id).await.is_err() {
            return Err(JobFailure::Transient);
        }
        let current_attempt_number = job.attempt_count + 1;
        if self
            .update_job_state(job.id, crate::db::JobState::Analyzing)
            .await
            .is_err()
        {
            return Err(JobFailure::Transient);
        }
        self.update_job_progress(job.id, 0.0).await;

        let analyzer = FfmpegAnalyzer;
        let analyze_start = std::time::Instant::now();
        let analysis = match analyzer.analyze_with_cache(&self.db, &file_path).await {
            Ok(m) => m,
            Err(e) => {
                self.mark_job_failed(job.id, &format!("Probing failed: {e}"))
                    .await;
                return Err(JobFailure::MediaCorrupt);
            }
        };
        let metadata = &analysis.metadata;

        let analyze_duration = analyze_start.elapsed();
        tracing::info!(
            "[Job {}] Analysis complete in {:.2}s",
            job.id,
            analyze_duration.as_secs_f64()
        );

        tracing::info!(
            "[Job {}] Resolution: {}x{}",
            job.id,
            metadata.width,
            metadata.height
        );
        tracing::info!("[Job {}] Codec: {}", job.id, metadata.codec_name);

        match self.should_stop_job(job.id).await {
            Ok(true) => {
                tracing::info!("Job {} was cancelled before encode planning.", job.id);
                return Ok(());
            }
            Ok(false) => {}
            Err(_) => return Err(JobFailure::Transient),
        }

        let config_snapshot = self.config.read().await.clone();
        let hw_info = self.hardware_state.snapshot().await;
        let conversion_job = match self.db.get_conversion_job_by_linked_job_id(job.id).await {
            Ok(conversion_job) => conversion_job,
            Err(err) => {
                self.mark_job_failed(
                    job.id,
                    &format!("Failed to load linked conversion job: {err}"),
                )
                .await;
                return Err(JobFailure::Transient);
            }
        };
        let bypass_quality_gates = conversion_job.is_some();
        let mut plan = if let Some(conversion_job) = conversion_job.as_ref() {
            let settings: crate::conversion::ConversionSettings =
                match serde_json::from_str(&conversion_job.settings_json) {
                    Ok(settings) => settings,
                    Err(err) => {
                        self.mark_job_failed(
                            job.id,
                            &format!("Invalid conversion job settings: {err}"),
                        )
                        .await;
                        return Err(JobFailure::PlannerBug);
                    }
                };
            match crate::conversion::build_plan(&analysis, &output_path, &settings, hw_info.clone())
            {
                Ok(plan) => plan,
                Err(err) => {
                    self.mark_job_failed(job.id, &format!("Conversion planning failed: {err}"))
                        .await;
                    return Err(JobFailure::PlannerBug);
                }
            }
        } else {
            // The CPU lane plans without the GPU. "CPU fallback" is about rescuing
            // failed GPU encodes; the lane is its own choice, so it does not
            // depend on that switch (without this, a GPU-only config found
            // "no available encoders" and skipped the job).
            let (planner_config, planner_hw) = if self.cpu_lane {
                let mut lane_config = config_snapshot.clone();
                lane_config.hardware.allow_cpu_fallback = true;
                (lane_config, None)
            } else {
                (config_snapshot.clone(), hw_info.clone())
            };
            let planner = BasicPlanner::new(Arc::new(planner_config), planner_hw);
            let profile = match self.db.get_profile_for_path(&job.input_path).await {
                Ok(profile) => profile,
                Err(err) => {
                    self.mark_job_failed(
                        job.id,
                        &format!("Failed to resolve library profile: {err}"),
                    )
                    .await;
                    return Err(JobFailure::Transient);
                }
            };
            match planner
                .plan(&analysis, &output_path, profile.as_ref())
                .await
            {
                Ok(plan) if self.cpu_lane => apply_cpu_lane_settings(plan, &config_snapshot),
                Ok(plan) => plan,
                Err(e) => {
                    self.mark_job_failed(job.id, &format!("Planner failed: {e}"))
                        .await;
                    return Err(JobFailure::PlannerBug);
                }
            }
        };

        // Never let the CPU lane skip a file for lacking an encoder: that is a
        // property of the lane, not of the file. Hand the job back instead.
        if self.cpu_lane
            && let TranscodeDecision::Skip { reason } = &plan.decision
            && reason.starts_with("no_available_encoders")
        {
            tracing::warn!(
                job.id,
                "CPU lane has no usable encoder; returning the job to the queue and pausing the lane for 10 minutes"
            );
            pause_cpu_lane_for(std::time::Duration::from_secs(600));
            if let Err(err) = self
                .db
                .update_job_status(job.id, crate::db::JobState::Queued)
                .await
            {
                tracing::error!(job.id, "Failed to requeue job from the CPU lane: {err}");
            }
            return Ok(());
        }

        if !matches!(plan.decision, TranscodeDecision::Skip { .. }) {
            plan.output_path = Some(temp_output_path.clone());
        }

        for sidecar_output in plan.subtitles.sidecar_outputs() {
            if sidecar_output.temp_path.exists()
                && let Err(err) = std::fs::remove_file(&sidecar_output.temp_path)
            {
                tracing::warn!(
                    "Job {}: Failed to remove stale subtitle temp output {:?}: {}",
                    job.id,
                    sidecar_output.temp_path,
                    err
                );
            }
        }

        match self.should_stop_job(job.id).await {
            Ok(true) => {
                tracing::info!("Job {} was cancelled during encode planning.", job.id);
                return Ok(());
            }
            Ok(false) => {}
            Err(_) => return Err(JobFailure::Transient),
        }

        let (should_execute, action, reason, next_status) = match &plan.decision {
            TranscodeDecision::Transcode { reason } => (
                true,
                "encode",
                reason.clone(),
                crate::db::JobState::Encoding,
            ),
            TranscodeDecision::Remux { reason } => {
                tracing::info!(
                    "Job {}: Remuxing MP4→MKV (stream copy, no re-encode)",
                    job.id
                );
                (true, "remux", reason.clone(), crate::db::JobState::Remuxing)
            }
            TranscodeDecision::Skip { reason } => {
                (false, "skip", reason.clone(), crate::db::JobState::Skipped)
            }
        };

        if !should_execute {
            let explanation = crate::explanations::decision_from_legacy("skip", &reason);
            tracing::info!(
                "Decision: SKIP Job {} - {} (code={}, summary={})",
                job.id,
                &reason,
                explanation.code,
                explanation.summary
            );
            self.record_job_decision(job.id, "skip", &reason).await;
            if let Err(e) = self
                .update_job_state(job.id, crate::db::JobState::Skipped)
                .await
            {
                tracing::warn!(job_id = job.id, "Failed to update job state: {e}");
            }
            return Ok(());
        }

        tracing::info!(
            "Decision: {} Job {} - {}",
            action.to_ascii_uppercase(),
            job.id,
            &reason
        );
        let explanation = crate::explanations::decision_from_legacy(action, &reason);
        self.record_job_decision_with_explanation(job.id, action, &explanation)
            .await;
        let _ = self
            .event_channels
            .jobs
            .send(crate::db::JobEvent::Decision {
                job_id: job.id,
                action: action.to_string(),
                reason: explanation.legacy_reason.clone(),
                explanation: Some(explanation.clone()),
            });
        if self.update_job_state(job.id, next_status).await.is_err() {
            return Err(JobFailure::Transient);
        }
        self.update_job_progress(job.id, 0.0).await;

        match self.should_stop_job(job.id).await {
            Ok(true) => {
                tracing::info!("Job {} was cancelled before FFmpeg execution.", job.id);
                return Ok(());
            }
            Ok(false) => {}
            Err(_) => return Err(JobFailure::Transient),
        }

        let executor = FfmpegExecutor::new(
            self.orchestrator.clone(),
            self.db.clone(),
            hw_info.clone(),
            self.event_channels.clone(),
            self.dry_run,
        );

        self.publish_encoder_selection(job.id, &plan);
        let encode_started_at = chrono::Utc::now();
        let execution_result = match self
            .execute_resumable_transcode(&job, &plan, metadata, &temp_output_path)
            .await
        {
            Ok(Some(result)) => Ok(result),
            Ok(None) => executor.execute(&job, &plan, &analysis).await,
            Err(err) => Err(err),
        };

        // One-time CPU fallback: a hardware encoder that fails to *open* its
        // session (e.g. macOS VideoToolbox in a headless/daemon context) is a
        // deterministic failure — retrying the same command never recovers. When
        // CPU fallback is allowed, re-plan onto the CPU encoder and run once more
        // before treating the job as failed. See errors#encoder_open_failed.
        let execution_result = match execution_result {
            Err(crate::error::AlchemistError::FFmpeg(ref detail))
                if plan.allow_fallback
                    && config_snapshot.hardware.allow_cpu_fallback
                    && plan.encoder.is_some_and(Encoder::is_hardware)
                    && (crate::explanations::is_encoder_open_failure(detail)
                        || crate::explanations::is_encoder_crash(detail)) =>
            {
                let crashed = crate::explanations::is_encoder_crash(detail);
                let failure_code = if crashed {
                    "encoder_crashed"
                } else {
                    "encoder_open_failed"
                };
                let failure_what = if crashed { "crashed" } else { "failed to open" };
                match cpu_fallback_plan(&plan, &config_snapshot) {
                    Some(cpu_plan) => {
                        let message = format!(
                            "Hardware encoder {failure_what} ({}); retrying once on CPU ({}).",
                            plan.encoder
                                .map(Encoder::ffmpeg_encoder_name)
                                .unwrap_or("hardware"),
                            cpu_plan
                                .encoder
                                .map(Encoder::ffmpeg_encoder_name)
                                .unwrap_or("cpu"),
                        );
                        tracing::warn!(job_id = job.id, "{message}");
                        self.record_job_log(job.id, "warn", &message).await;
                        // Persist the failed hardware attempt so the self-heal is visible
                        // in the job's Attempt History (the CPU attempt below is recorded
                        // separately on success). Without this, a host whose hardware
                        // encoder always fails to open would show only fast-looking CPU
                        // encodes with no hint that acceleration is silently unavailable.
                        self.record_encode_attempt(
                            job.id,
                            crate::db::EncodeAttemptInput {
                                job_id: job.id,
                                attempt_number: current_attempt_number,
                                started_at: Some(encode_started_at.to_rfc3339()),
                                outcome: "failed".to_string(),
                                failure_code: Some(failure_code.to_string()),
                                failure_summary: Some(message.clone()),
                                input_size_bytes: Some(metadata.size_bytes as i64),
                                output_size_bytes: None,
                                encode_time_seconds: Some(start_time.elapsed().as_secs_f64()),
                            },
                        )
                        .await;
                        // Discard the partial hardware output and any resume state
                        // so the CPU attempt starts clean.
                        if temp_output_path.exists()
                            && let Err(err) = tokio::fs::remove_file(&temp_output_path).await
                        {
                            tracing::warn!(
                                job_id = job.id,
                                "Failed to remove partial hardware output before CPU fallback: {err}"
                            );
                        }
                        if let Err(err) = self.purge_resume_session_state(job.id).await {
                            tracing::warn!(
                                job_id = job.id,
                                "Failed to purge resume session before CPU fallback: {err}"
                            );
                        }
                        plan = cpu_plan;
                        self.publish_encoder_selection(job.id, &plan);
                        self.update_job_progress(job.id, 0.0).await;
                        executor.execute(&job, &plan, &analysis).await
                    }
                    // A crash with no CPU equivalent stays a crash (never retried);
                    // an open failure is reported as an unavailable encoder.
                    None if crashed => Err(crate::error::AlchemistError::FFmpeg(detail.clone())),
                    None => Err(crate::error::AlchemistError::EncoderUnavailable(
                        detail.clone(),
                    )),
                }
            }
            other => other,
        };

        match execution_result {
            Ok(result) => {
                if result.fallback_occurred && !plan.allow_fallback {
                    let summary = "Encoder fallback detected and not allowed.";
                    self.mark_job_failed(job.id, summary).await;
                    self.record_encode_attempt(
                        job.id,
                        crate::db::EncodeAttemptInput {
                            job_id: job.id,
                            attempt_number: current_attempt_number,
                            started_at: Some(encode_started_at.to_rfc3339()),
                            outcome: "failed".to_string(),
                            failure_code: Some("fallback_blocked".to_string()),
                            failure_summary: Some(summary.to_string()),
                            input_size_bytes: Some(metadata.size_bytes as i64),
                            output_size_bytes: None,
                            encode_time_seconds: Some(start_time.elapsed().as_secs_f64()),
                        },
                    )
                    .await;
                    return Err(JobFailure::EncoderUnavailable);
                }

                if let Err(err) = self
                    .finalize_job(
                        job.clone(),
                        &file_path,
                        FinalizeJobContext {
                            execution_result: &result,
                            output_path: &output_path,
                            temp_output_path: &temp_output_path,
                            plan: &plan,
                            bypass_quality_gates,
                            start_time,
                            encode_started_at,
                            attempt_number: current_attempt_number,
                            metadata,
                        },
                    )
                    .await
                {
                    self.handle_finalize_failure(
                        job.id,
                        FinalizeFailureContext {
                            plan: &plan,
                            metadata,
                            start_time,
                            encode_started_at,
                            attempt_number: current_attempt_number,
                            temp_output_path: &temp_output_path,
                        },
                        &err,
                    )
                    .await;
                    return Err(JobFailure::Transient);
                }

                if self
                    .db
                    .get_resume_session(job.id)
                    .await
                    .ok()
                    .flatten()
                    .is_some()
                    && let Err(err) = self.purge_resume_session_state(job.id).await
                {
                    tracing::warn!(
                        job_id = job.id,
                        "Failed to purge resume session after successful finalize: {err}"
                    );
                }

                Ok(())
            }
            Err(e) => {
                if temp_output_path.exists() {
                    if let Err(err) = tokio::fs::remove_file(&temp_output_path).await {
                        tracing::warn!(
                            "Job {}: Failed to remove partial output {:?}: {}",
                            job.id,
                            temp_output_path,
                            err
                        );
                    } else {
                        tracing::info!(
                            "Job {}: Removed partial output {:?}",
                            job.id,
                            temp_output_path
                        );
                    }
                }
                cleanup_temp_subtitle_output(job.id, &plan).await;
                if let crate::error::AlchemistError::Cancelled = e {
                    // Someone pressed Cancel (a cancel request is registered,
                    // or the job is already marked cancelled), or Alchemist is
                    // shutting down and killed every encode. Only the first is
                    // a cancellation: a restart used to mark running jobs
                    // cancelled, so they never resumed.
                    let user_cancelled = self.orchestrator.is_cancel_requested(job.id).await
                        || self.should_stop_job(job.id).await.unwrap_or(false);
                    if user_cancelled {
                        if let Err(e) = self
                            .update_job_state(job.id, crate::db::JobState::Cancelled)
                            .await
                        {
                            tracing::warn!(
                                job_id = job.id,
                                "Failed to update job state to cancelled: {e}"
                            );
                        }
                        // A cancelled job's segments are never resumed; they
                        // used to stay beside the media (or in the scratch
                        // dir) forever.
                        if let Err(err) = self.purge_resume_session_state(job.id).await {
                            tracing::warn!(
                                job_id = job.id,
                                "Failed to purge resume session after cancel: {err}"
                            );
                        }
                    } else {
                        // Interrupted by shutdown: queue it again and keep its
                        // resume segments so the next start carries on.
                        tracing::info!(
                            job_id = job.id,
                            "Encode interrupted by shutdown; requeued with its resume segments kept"
                        );
                        if let Err(e) = self
                            .db
                            .update_job_status(job.id, crate::db::JobState::Queued)
                            .await
                        {
                            tracing::warn!(
                                job_id = job.id,
                                "Failed to requeue job interrupted by shutdown: {e}"
                            );
                        }
                    }
                    self.record_encode_attempt(
                        job.id,
                        crate::db::EncodeAttemptInput {
                            job_id: job.id,
                            attempt_number: current_attempt_number,
                            started_at: Some(encode_started_at.to_rfc3339()),
                            outcome: "cancelled".to_string(),
                            failure_code: None,
                            failure_summary: None,
                            input_size_bytes: Some(metadata.size_bytes as i64),
                            output_size_bytes: None,
                            encode_time_seconds: Some(start_time.elapsed().as_secs_f64()),
                        },
                    )
                    .await;
                } else {
                    let msg = format!("Transcode failed: {e}");
                    // Recomputed rather than reused from `mark_job_failed`: the
                    // enclosing scope already binds `explanation` to this job's
                    // *decision* explanation, so the attempt row would silently
                    // record a decision code as its failure code.
                    let failure_explanation = crate::explanations::failure_from_summary(&msg);
                    self.mark_job_failed(job.id, &msg).await;
                    self.record_encode_attempt(
                        job.id,
                        crate::db::EncodeAttemptInput {
                            job_id: job.id,
                            attempt_number: current_attempt_number,
                            started_at: Some(encode_started_at.to_rfc3339()),
                            outcome: "failed".to_string(),
                            failure_code: Some(failure_explanation.code.clone()),
                            failure_summary: Some(msg),
                            input_size_bytes: Some(metadata.size_bytes as i64),
                            output_size_bytes: None,
                            encode_time_seconds: Some(start_time.elapsed().as_secs_f64()),
                        },
                    )
                    .await;
                }
                Err(map_failure(&e))
            }
        }
    }

    async fn update_job_state(&self, job_id: i64, status: crate::db::JobState) -> Result<()> {
        if self.orchestrator.is_cancel_requested(job_id).await {
            match status {
                crate::db::JobState::Encoding
                | crate::db::JobState::Remuxing
                | crate::db::JobState::Skipped
                | crate::db::JobState::Completed => {
                    tracing::info!(
                        "Intercepted state update to {:?} for job {} due to cancellation. Marking as Cancelled.",
                        status,
                        job_id
                    );
                    self.orchestrator.remove_cancel_request(job_id).await;
                    if let Err(e) = self
                        .db
                        .update_job_status(job_id, crate::db::JobState::Cancelled)
                        .await
                    {
                        tracing::error!(
                            "Failed to update job {} status to Cancelled: {}",
                            job_id,
                            e
                        );
                        return Err(e);
                    }
                    return Ok(());
                }
                _ => {}
            }
        }

        if let Err(e) = self.db.update_job_status(job_id, status).await {
            tracing::error!("Failed to update job {} status {:?}: {}", job_id, status, e);
            return Err(e);
        }

        // Remove from cancel_requested if it's a terminal state
        match status {
            crate::db::JobState::Completed
            | crate::db::JobState::Failed
            | crate::db::JobState::Cancelled
            | crate::db::JobState::Skipped => {
                self.orchestrator.remove_cancel_request(job_id).await;
            }
            _ => {}
        }

        let _ = self
            .event_channels
            .jobs
            .send(crate::db::JobEvent::StateChanged { job_id, status });
        Ok(())
    }

    async fn update_job_progress(&self, job_id: i64, progress: f64) {
        if let Err(e) = self.db.update_job_progress(job_id, progress).await {
            tracing::error!("Failed to update job progress: {}", e);
        }
    }

    async fn should_stop_job(&self, job_id: i64) -> Result<bool> {
        let Some(job) = self.db.get_job_by_id(job_id).await? else {
            return Err(crate::error::AlchemistError::Database(
                sqlx::Error::RowNotFound,
            ));
        };
        Ok(job.status == crate::db::JobState::Cancelled)
    }

    fn promote_temp_artifact(&self, temp_path: &Path, final_path: &Path) -> Result<()> {
        if cfg!(windows) && final_path.exists() {
            // Windows `rename` cannot atomically replace an existing file, so the
            // previous approach (`remove_file` then `rename`) left a window where
            // the destination was already gone — a crash there would lose the
            // user's original file. Instead: move the existing destination aside
            // to a backup name, move the new file into place, then delete the
            // backup. If putting the new file in place fails, restore the backup
            // so the original is never lost.
            let backup_name = {
                let mut name = final_path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("output")
                    .to_string();
                name.push_str(".alchemist.bak");
                name
            };
            let backup_path = final_path
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(backup_name);

            // Clear any stale backup left by a previously interrupted promotion.
            if backup_path.exists() {
                std::fs::remove_file(&backup_path)?;
            }
            std::fs::rename(final_path, &backup_path)?;
            match std::fs::rename(temp_path, final_path) {
                Ok(()) => {
                    // New file committed; drop the backup (best effort — a
                    // leftover backup is harmless and cleaned next time).
                    let _ = std::fs::remove_file(&backup_path);
                    Ok(())
                }
                Err(e) => {
                    // Restore the original destination from the backup.
                    let _ = std::fs::rename(&backup_path, final_path);
                    Err(e.into())
                }
            }
        } else {
            // POSIX `rename` atomically replaces the destination — no window.
            std::fs::rename(temp_path, final_path)?;
            Ok(())
        }
    }

    async fn finalize_job(
        &self,
        job: Job,
        input_path: &Path,
        context: FinalizeJobContext<'_>,
    ) -> Result<()> {
        let job_id = job.id;
        let input_metadata = std::fs::metadata(input_path)?;
        let input_size = input_metadata.len();

        let output_metadata = std::fs::metadata(context.temp_output_path)?;
        let output_size = output_metadata.len();

        if input_size == 0 {
            tracing::error!("Job {}: Input file is empty. Finalizing as failed.", job_id);
            let _ = std::fs::remove_file(context.temp_output_path);
            cleanup_temp_subtitle_output(job_id, context.plan).await;
            return Err(crate::error::AlchemistError::FFmpeg(
                "Input file is empty".to_string(),
            ));
        }

        let reduction = 1.0 - (output_size as f64 / input_size as f64);
        let encode_duration = context.start_time.elapsed().as_secs_f64();

        // Snapshot config to an owned value and release the read lock immediately.
        // The rest of finalize spans long `.await` points (VMAF spawn_blocking,
        // reprobe, save_encode_stats); holding the read guard across them would
        // stall every writer waiting for the config lock for the whole encode.
        let config = self.config.read().await.clone();

        // Integrity gate (ALWAYS enforced, even when quality gates are bypassed):
        // a zero-byte output is a failed encode, never a valid result. Promoting
        // it over the source would destroy the user's media. Basic plausibility
        // checks like this must never sit behind `bypass_quality_gates` — only the
        // compression-ratio / VMAF thresholds below are opt-out.
        if output_size == 0 {
            tracing::error!(
                "Job {}: Encoded output is empty (0 bytes). Finalizing as failed; source preserved.",
                job_id
            );
            let _ = std::fs::remove_file(context.temp_output_path);
            cleanup_temp_subtitle_output(job_id, context.plan).await;
            return Err(crate::error::AlchemistError::FFmpeg(
                "Encoded output is empty (0 bytes)".to_string(),
            ));
        }

        // Quality gate: compression-ratio threshold. Opt-out via bypass_quality_gates.
        if !context.bypass_quality_gates
            && !context.plan.is_remux
            && reduction < config.transcode.size_reduction_threshold
        {
            tracing::warn!(
                "Job {}: Size reduction gate failed ({:.2}%). Reverting.",
                job_id,
                reduction * 100.0
            );
            let _ = std::fs::remove_file(context.temp_output_path);
            cleanup_temp_subtitle_output(job_id, context.plan).await;
            let reason = format!(
                "size_reduction_insufficient|reduction={:.3},threshold={:.3},output_size={}",
                reduction, config.transcode.size_reduction_threshold, output_size
            );
            self.record_job_decision(job_id, "skip", &reason).await;
            self.update_job_state(job_id, crate::db::JobState::Skipped)
                .await?;
            return Ok(());
        }

        let mut vmaf_score = None;
        if !context.bypass_quality_gates && !context.plan.is_remux && config.quality.enable_vmaf {
            tracing::info!("[Job {}] Phase 2: Computing VMAF quality score...", job_id);
            let input_clone = input_path.to_path_buf();
            let output_clone = context.temp_output_path.to_path_buf();
            let source_video_stream_index = context.metadata.video_stream_index;
            let vmaf_result = tokio::task::spawn_blocking(move || {
                crate::media::ffmpeg::QualityScore::compute(
                    &input_clone,
                    &output_clone,
                    source_video_stream_index,
                )
            })
            .await;

            match vmaf_result {
                Ok(Ok(score)) => {
                    vmaf_score = score.vmaf;
                    if let Some(s) = vmaf_score {
                        tracing::info!("[Job {}] VMAF Score: {:.2}", job_id, s);
                        if let Some(threshold) = config.transcode.vmaf_min_score
                            && s < threshold
                        {
                            let _ = std::fs::remove_file(context.temp_output_path);
                            cleanup_temp_subtitle_output(job_id, context.plan).await;
                            return Err(crate::error::AlchemistError::QualityCheckFailed(format!(
                                "VMAF score {:.1} fell below the minimum threshold of {:.1}. The original file has been preserved.",
                                s, threshold
                            )));
                        }
                        if s < config.quality.min_vmaf_score && config.quality.revert_on_low_quality
                        {
                            tracing::warn!(
                                "Job {}: Quality gate failed ({:.2} < {}). Reverting.",
                                job_id,
                                s,
                                config.quality.min_vmaf_score
                            );
                            let _ = std::fs::remove_file(context.temp_output_path);
                            cleanup_temp_subtitle_output(job_id, context.plan).await;
                            self.record_job_decision(
                                job_id,
                                "skip",
                                &format!(
                                    "quality_below_threshold|metric=vmaf,score={:.1},threshold={:.1}",
                                    s, config.quality.min_vmaf_score
                                ),
                            )
                            .await;
                            self.update_job_state(job_id, crate::db::JobState::Skipped)
                                .await?;
                            return Ok(());
                        }
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("[Job {}] VMAF computation failed: {}", job_id, e);
                }
                Err(e) => {
                    tracing::warn!("[Job {}] VMAF spawn_blocking failed: {}", job_id, e);
                }
            }
        }

        let mut media_duration = context.metadata.duration_secs;
        if media_duration <= 0.0 {
            let reprobe_path = if context.temp_output_path.exists() {
                context.temp_output_path
            } else {
                context.output_path
            };
            match crate::media::analyzer::Analyzer::probe_async(reprobe_path).await {
                Ok(meta) => {
                    media_duration = meta.format.duration.parse::<f64>().unwrap_or(0.0);
                }
                Err(e) => {
                    tracing::warn!(
                        job_id,
                        path = %reprobe_path.display(),
                        "Failed to reprobe encoded output for duration: {e}"
                    );
                }
            }
        }

        let encode_speed = if encode_duration > 0.0 && media_duration > 0.0 {
            media_duration / encode_duration
        } else {
            0.0
        };

        let avg_bitrate_kbps = if media_duration > 0.0 {
            (output_size as f64 * 8.0) / (media_duration * 1000.0)
        } else {
            0.0
        };

        // Counted before the job turns Completed, so a client that reloads the
        // job on that event already sees the result.
        let output_chapter_count = self
            .count_output_chapters(job_id, context.metadata, context.temp_output_path)
            .await;

        self.db
            .save_encode_stats(crate::db::EncodeStatsInput {
                job_id,
                input_size,
                output_size,
                compression_ratio: reduction,
                encode_time: encode_duration,
                encode_speed,
                avg_bitrate: avg_bitrate_kbps,
                vmaf_score,
                output_codec: Some(
                    context
                        .execution_result
                        .actual_output_codec
                        .unwrap_or(context.execution_result.planned_output_codec)
                        .as_str()
                        .to_string(),
                ),
                source_chapter_count: Some(context.metadata.chapter_count),
                output_chapter_count,
            })
            .await?;

        tracing::info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        tracing::info!("✅ Job #{} COMPLETED", job_id);
        tracing::info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
        tracing::info!("  Input Size:  {} MB", input_size / 1_048_576);
        tracing::info!("  Output Size: {} MB", output_size / 1_048_576);
        tracing::info!("  Reduction:   {:.1}%", reduction * 100.0);
        if let Some(s) = vmaf_score {
            tracing::info!("  VMAF Score:  {:.2}", s);
        }
        tracing::info!("  Duration:    {:.2}s", encode_duration);
        tracing::info!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");

        if !context.plan.subtitles.sidecar_outputs().is_empty() {
            let mut promoted_sidecars: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
            for sidecar_output in context.plan.subtitles.sidecar_outputs() {
                if let Err(err) = self
                    .promote_temp_artifact(&sidecar_output.temp_path, &sidecar_output.final_path)
                {
                    for (temp, final_path) in &promoted_sidecars {
                        let _ = std::fs::rename(final_path, temp);
                    }
                    return Err(err);
                }
                promoted_sidecars.push((
                    sidecar_output.temp_path.clone(),
                    sidecar_output.final_path.clone(),
                ));
            }
            if let Err(err) =
                self.promote_temp_artifact(context.temp_output_path, context.output_path)
            {
                for (temp, final_path) in &promoted_sidecars {
                    let _ = std::fs::rename(final_path, temp);
                }
                return Err(err);
            }
        } else {
            self.promote_temp_artifact(context.temp_output_path, context.output_path)?;
        }
        // Point of no return: the encoded output is now committed on disk. If a
        // cancel raced in here, update_job_state would silently rewrite this
        // Completed to Cancelled and return Ok — yet finalize still records a
        // completed encode attempt and (if configured)
        // deletes the source. That leaves recorded state != on-disk result.
        // Force the terminal Completed state directly, bypassing the cancel
        // intercept, so the recorded state matches the promoted output.
        self.orchestrator.remove_cancel_request(job_id).await;
        if let Err(e) = self
            .db
            .update_job_status(job_id, crate::db::JobState::Completed)
            .await
        {
            tracing::error!(
                "Failed to mark job {} completed after promotion: {}",
                job_id,
                e
            );
            return Err(e);
        }
        let _ = self
            .event_channels
            .jobs
            .send(crate::db::JobEvent::StateChanged {
                job_id,
                status: crate::db::JobState::Completed,
            });
        self.update_job_progress(job_id, 100.0).await;
        self.record_encode_attempt(
            job_id,
            crate::db::EncodeAttemptInput {
                job_id,
                attempt_number: context.attempt_number,
                started_at: Some(context.encode_started_at.to_rfc3339()),
                outcome: "completed".to_string(),
                failure_code: None,
                failure_summary: None,
                input_size_bytes: Some(input_size as i64),
                output_size_bytes: Some(output_size as i64),
                encode_time_seconds: Some(encode_duration),
            },
        )
        .await;

        if let Some(message) = output_chapter_count
            .and_then(|count| chapter_preservation_warning(context.metadata.chapter_count, count))
        {
            tracing::warn!(job_id, "{}", message);
            self.record_job_log(job_id, "warn", &message).await;
        }

        // Let Radarr/Sonarr pick up the new file (best effort, off the job path).
        {
            let integrations = self.config.read().await.integrations.clone();
            if integrations.radarr.is_some() || integrations.sonarr.is_some() {
                let path = context.output_path.to_path_buf();
                tokio::spawn(async move {
                    if crate::integrations::request_rescan(&integrations, &path).await {
                        tracing::info!("Asked Radarr/Sonarr to rescan {}", path.display());
                    }
                });
            }
        }

        if let Ok(file_settings) = self.db.get_file_settings().await
            && file_settings.delete_source
        {
            // Safety: verify the promoted output is intact before destroying the source.
            // This prevents data loss if the filesystem silently corrupted the output
            // during rename (e.g., stale NFS/SMB mount, full disk), and refuses to
            // delete when the output is missing streams or is the wrong length.
            let content_check =
                match crate::media::analyzer::Analyzer::probe_stream_counts(context.output_path)
                    .await
                {
                    Ok(actual) => {
                        output_replaces_source_problem(context.plan, context.metadata, &actual)
                    }
                    Err(err) => Some(format!("could not probe the output ({err})")),
                };
            if let Some(problem) = content_check {
                let message = format!(
                    "Source kept: the output does not match it closely enough to delete the original: {problem}"
                );
                tracing::error!(job_id, "{}", message);
                self.record_job_log(job_id, "error", &message).await;
                return Ok(());
            }
            match std::fs::metadata(context.output_path) {
                Ok(m) if m.len() > 0 => {
                    if let Err(e) = std::fs::remove_file(input_path) {
                        tracing::warn!("Failed to delete source {:?}: {}", input_path, e);
                    }
                }
                Ok(_) => {
                    tracing::error!(
                        "Job {}: Output file {:?} is empty after promotion — source preserved to prevent data loss",
                        job_id,
                        context.output_path
                    );
                }
                Err(e) => {
                    tracing::error!(
                        "Job {}: Cannot verify output {:?} after promotion ({}). Source preserved to prevent data loss",
                        job_id,
                        context.output_path,
                        e
                    );
                }
            }
        }

        Ok(())
    }

    async fn handle_finalize_failure(
        &self,
        job_id: i64,
        context: FinalizeFailureContext<'_>,
        err: &crate::error::AlchemistError,
    ) {
        tracing::error!("Job {}: Finalization failed: {}", job_id, err);

        let message = format!("Finalization failed: {err}");
        self.record_job_log(job_id, "error", &message).await;
        let failure_explanation = crate::explanations::failure_from_summary(&message);
        self.record_job_failure_explanation(job_id, &failure_explanation)
            .await;
        if let crate::error::AlchemistError::QualityCheckFailed(reason) = err {
            self.record_job_decision(job_id, "reject", reason).await;
        }

        if context.temp_output_path.exists()
            && let Err(cleanup_err) = tokio::fs::remove_file(context.temp_output_path).await
        {
            tracing::warn!(
                "Job {}: Failed to remove temp output after finalize error {:?}: {}",
                job_id,
                context.temp_output_path,
                cleanup_err
            );
        }
        cleanup_temp_subtitle_output(job_id, context.plan).await;

        let _ = self
            .update_job_state(job_id, crate::db::JobState::Failed)
            .await;
        self.record_encode_attempt(
            job_id,
            crate::db::EncodeAttemptInput {
                job_id,
                attempt_number: context.attempt_number,
                started_at: Some(context.encode_started_at.to_rfc3339()),
                outcome: "failed".to_string(),
                failure_code: Some(failure_explanation.code.clone()),
                failure_summary: Some(message),
                input_size_bytes: Some(context.metadata.size_bytes as i64),
                output_size_bytes: None,
                encode_time_seconds: Some(context.start_time.elapsed().as_secs_f64()),
            },
        )
        .await;
    }
}

async fn cleanup_temp_subtitle_output(job_id: i64, plan: &TranscodePlan) {
    for sidecar_output in plan.subtitles.sidecar_outputs() {
        if sidecar_output.temp_path.exists()
            && let Err(err) = tokio::fs::remove_file(&sidecar_output.temp_path).await
        {
            tracing::warn!(
                "Job {}: Failed to remove subtitle temp output {:?}: {}",
                job_id,
                sidecar_output.temp_path,
                err
            );
        }
    }
}

fn map_failure(error: &crate::error::AlchemistError) -> JobFailure {
    use crate::error::AlchemistError;
    match error {
        AlchemistError::EncoderUnavailable(_) => JobFailure::EncoderUnavailable,
        AlchemistError::Analyzer(_) => JobFailure::MediaCorrupt,
        AlchemistError::Config(_) => JobFailure::PlannerBug,
        // A hardware encoder that cannot open its session is deterministic, not
        // transient: retrying the identical command just fails again. Classify it
        // as EncoderUnavailable so it stops retrying and surfaces an actionable,
        // coded explanation (errors#encoder_open_failed). The pipeline attempts a
        // one-time CPU fallback before this is ever reached.
        AlchemistError::FFmpeg(detail) if crate::explanations::is_encoder_open_failure(detail) => {
            JobFailure::EncoderUnavailable
        }
        // Death by SIGSEGV/SIGBUS/SIGILL/SIGABRT repeats identically; the
        // pipeline already tried the one-time CPU fallback where allowed.
        AlchemistError::FFmpeg(detail) if crate::explanations::is_encoder_crash(detail) => {
            JobFailure::EncoderCrashed
        }
        _ => JobFailure::Transient,
    }
}

/// Builds a CPU-encoder variant of `plan` for the one-time runtime fallback when
/// a hardware encoder fails to open its session. Returns `None` when the plan has
/// no hardware encoder to fall back from. CRF/preset mirror the planner's CPU
/// arms (`encoder_runtime_settings` in `planner.rs`).
fn cpu_fallback_plan(
    plan: &TranscodePlan,
    config: &crate::config::Config,
) -> Option<TranscodePlan> {
    use crate::config::CpuPreset;
    let hw_encoder = plan.encoder?;
    let cpu_encoder = hw_encoder.cpu_equivalent()?;
    let cpu_preset = config.hardware.cpu_preset;
    let (preset_str, crf): (String, u8) = match cpu_encoder {
        Encoder::Av1Svt => {
            let (preset, crf) = cpu_preset.params();
            (preset.to_string(), crf.parse().unwrap_or(28))
        }
        Encoder::HevcX265 => {
            let crf = match cpu_preset {
                CpuPreset::Slow => 20,
                CpuPreset::Medium => 24,
                CpuPreset::Fast => 26,
                CpuPreset::Faster => 28,
            };
            (cpu_preset.as_str().to_string(), crf)
        }
        Encoder::H264X264 => {
            let crf = match cpu_preset {
                CpuPreset::Slow => 18,
                CpuPreset::Medium => 21,
                CpuPreset::Fast => 23,
                CpuPreset::Faster => 25,
            };
            (cpu_preset.as_str().to_string(), crf)
        }
        _ => return None,
    };

    let mut cpu_plan = plan.clone();
    cpu_plan.backend = Some(cpu_encoder.backend());
    // Drop the GPU upload (and the pixel-format step that only prepares
    // frames for it): a CPU encoder cannot take hardware frames.
    let mut filters = Vec::with_capacity(plan.filters.len());
    for (index, step) in plan.filters.iter().enumerate() {
        let feeds_upload = matches!(step, FilterStep::Format { .. })
            && matches!(plan.filters.get(index + 1), Some(FilterStep::HwUpload));
        if matches!(step, FilterStep::HwUpload) || feeds_upload {
            continue;
        }
        filters.push(step.clone());
    }
    cpu_plan.filters = filters;
    cpu_plan.encoder = Some(cpu_encoder);
    cpu_plan.encoder_preset = Some(preset_str);
    cpu_plan.rate_control = Some(RateControl::Crf { value: crf });
    cpu_plan.fallback = Some(PlannedFallback {
        kind: FallbackKind::Cpu,
        reason: format!(
            "Hardware encoder {} failed to open; fell back to {}",
            hw_encoder.ffmpeg_encoder_name(),
            cpu_encoder.ffmpeg_encoder_name()
        ),
    });
    Some(cpu_plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transcoder;
    use crate::db::Db;
    use crate::system::hardware::{HardwareInfo, HardwareState, Vendor};
    use std::process::Command;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn ffmpeg_ready() -> bool {
        let ffmpeg = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        let ffprobe = Command::new("ffprobe")
            .arg("-version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        ffmpeg && ffprobe
    }

    #[tokio::test]
    async fn resume_concat_keeps_every_stream_the_chapters_and_no_gaps()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_resume_concat_streams_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;
        // A cue that runs past the end of each 1 s segment: the file then
        // reports a longer duration than planned.
        let subtitle = temp_root.join("subs.srt");
        std::fs::write(&subtitle, "1\n00:00:00,500 --> 00:00:01,900\nhello\n")?;
        let chapters = temp_root.join("chapters.txt");
        std::fs::write(
            &chapters,
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=One\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=1000\nEND=2000\ntitle=Two = 2\n",
        )?;
        let source = temp_root.join("source.mkv");
        let status = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "lavfi", "-i", "color=c=black:s=16x16:d=2"])
            .arg("-i")
            .arg(&chapters)
            .args(["-map", "0", "-map_chapters", "1"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&source)
            .status()?;
        assert!(status.success(), "failed to build test source");

        let mut manifest = String::from("ffconcat version 1.0\n");
        for index in 0..2 {
            let segment = temp_root.join(format!("segment-{index:05}.mkv"));
            let status = Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-y"])
                .args(["-f", "lavfi", "-i", "color=c=black:s=16x16:d=1:r=24"])
                .args(["-f", "lavfi", "-i", "sine=f=440:d=1"])
                .args(["-f", "lavfi", "-i", "sine=f=660:d=1"])
                .arg("-i")
                .arg(&subtitle)
                .args(["-map", "0", "-map", "1", "-map", "2", "-map", "3"])
                .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
                .args(["-c:s", "srt"])
                .arg(&segment)
                .status()?;
            assert!(status.success(), "failed to build test segment");
            manifest.push_str(&format!(
                "file '{}'\nduration 1.000000\n",
                segment.display()
            ));
        }
        let manifest_path = temp_root.join("concat.txt");
        std::fs::write(&manifest_path, manifest)?;
        let chapters_file = temp_root.join("source.chapters.ffmeta");
        assert!(write_chapters_ffmetadata(&source, &chapters_file).await?);
        let output = temp_root.join("joined.mkv");

        let status = Command::new("ffmpeg")
            .args(resume_concat_args(
                &manifest_path,
                Some(&chapters_file),
                "matroska",
                &output,
            ))
            .status()?;
        assert!(status.success(), "concat failed");

        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&output)
            .output()?;
        let types = String::from_utf8_lossy(&probe.stdout);
        let count = |kind: &str| types.lines().filter(|line| line.trim() == kind).count();
        assert_eq!(count("video"), 1);
        assert_eq!(count("audio"), 2, "second audio track was dropped");
        assert_eq!(count("subtitle"), 1);

        let chapter_probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_chapters", "-of", "csv=p=0"])
            .arg(&output)
            .output()?;
        let chapter_text = String::from_utf8_lossy(&chapter_probe.stdout);
        assert_eq!(chapter_text.lines().count(), 2, "chapters were dropped");
        assert!(
            chapter_text.contains("Two = 2"),
            "chapter title mangled: {chapter_text}"
        );

        // The second segment's video must start right at 1 s, not after the
        // first segment's subtitle tail.
        let packets = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0"])
            .args(["-show_entries", "packet=pts_time", "-of", "csv=p=0"])
            .arg(&output)
            .output()?;
        let mut times: Vec<f64> = String::from_utf8_lossy(&packets.stdout)
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        times.sort_by(|a, b| a.total_cmp(b));
        let largest_step = times
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(0.0_f64, f64::max);
        assert!(largest_step < 0.1, "gap of {largest_step:.3} s at a join");

        let _ = std::fs::remove_dir_all(&temp_root);
        Ok(())
    }

    #[test]
    fn resume_hash_changes_only_when_the_video_map_does() -> Result<()> {
        // P2-57: sessions from before the video stream index existed mapped
        // `0:v:0`. They still resume for index 0; any other index (or none)
        // must not join their segments.
        let (plan, _) = replace_check_fixture();
        let output = Path::new("/media/out.mkv");
        let legacy = {
            let serialized =
                serde_json::to_vec(&(RESUME_SEGMENT_FORMAT, &plan, output, "1.000000000"))
                    .map_err(|err| crate::error::AlchemistError::Unknown(err.to_string()))?;
            let digest = Sha256::digest(serialized);
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        assert_eq!(
            plan_hash_for_resume(&plan, Some(0), output, "1.000000000")?,
            legacy
        );
        assert_ne!(
            plan_hash_for_resume(&plan, Some(1), output, "1.000000000")?,
            legacy
        );
        assert_ne!(
            plan_hash_for_resume(&plan, None, output, "1.000000000")?,
            legacy
        );
        Ok(())
    }

    fn replace_check_fixture() -> (TranscodePlan, MediaMetadata) {
        let audio = |stream_index| AudioStreamMetadata {
            stream_index,
            codec_name: "ac3".to_string(),
            profile: None,
            channel_layout: None,
            language: None,
            title: None,
            channels: Some(6),
            default: stream_index == 0,
            forced: false,
        };
        let subtitle = |stream_index| SubtitleStreamMetadata {
            stream_index,
            codec_name: "hdmv_pgs_subtitle".to_string(),
            language: None,
            title: None,
            default: false,
            forced: false,
            burnable: true,
        };
        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: None,
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::Av1,
            output_codec: Some(crate::config::OutputCodec::Av1),
            encoder: Some(Encoder::Av1Vaapi),
            backend: Some(EncoderBackend::Vaapi),
            rate_control: Some(RateControl::Cq { value: 22 }),
            encoder_preset: None,
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::CopyAllCompatible,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };
        let metadata = MediaMetadata {
            path: PathBuf::from("/media/movie.mkv"),
            duration_secs: 7200.0,
            codec_name: "h264".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 30_000_000_000,
            video_bitrate_bps: Some(30_000_000),
            container_bitrate_bps: Some(33_000_000),
            fps: 23.976,
            container: "mkv".to_string(),
            audio_codec: Some("ac3".to_string()),
            audio_bitrate_bps: Some(640_000),
            audio_channels: Some(6),
            audio_is_heavy: false,
            subtitle_streams: (0..7).map(subtitle).collect(),
            audio_streams: (0..8).map(audio).collect(),
            dynamic_range: DynamicRange::Sdr,
            chapter_count: 2,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        };
        (plan, metadata)
    }

    #[test]
    fn a_short_final_segment_is_folded_into_the_previous_one() {
        let len = 600.0;
        let plan = |duration: f64| resume_segment_bounds(duration, len);
        // 0.032 s past a whole segment: one segment that runs to the end, not a
        // second one with no complete frame in it.
        let segments = plan(len + 0.032);
        assert_eq!(segments.len(), 1, "{segments:?}");
        assert!((segments[0].1 - (len + 0.032)).abs() < 1e-9);
        // A tail just under the limit joins the last full segment.
        let segments = plan(2.0 * len + MIN_RESUME_TAIL_SECS - 0.5);
        assert_eq!(segments.len(), 2, "{segments:?}");
        assert!((segments[1].0 - len).abs() < 1e-9);
        assert!((segments[1].1 - (len + MIN_RESUME_TAIL_SECS - 0.5)).abs() < 1e-9);
        // A real tail keeps its own segment.
        let segments = plan(2.0 * len + 30.0);
        assert_eq!(segments.len(), 3, "{segments:?}");
        assert!((segments[2].1 - 30.0).abs() < 1e-9);
        // An exact multiple and a short file are unchanged.
        assert_eq!(plan(2.0 * len).len(), 2);
        assert_eq!(plan(3.0).len(), 1);
        // With tiny segments the limit is half a segment, so a 1 s tail of
        // 1 s segments stays its own segment.
        assert_eq!(resume_segment_bounds(3.0, 1.0).len(), 3);
        assert_eq!(resume_segment_bounds(3.04, 1.0).len(), 3);
        // The segments always cover the whole duration without gaps.
        for duration in [len + 0.032, 2.0 * len + 4.0, 3.0 * len + 7.5, 1234.5] {
            let segments = plan(duration);
            let mut cursor = 0.0;
            for (start, length) in &segments {
                assert!(
                    (start - cursor).abs() < 1e-9,
                    "gap at {start} for {duration}"
                );
                cursor = start + length;
            }
            assert!(
                (cursor - duration).abs() < 1e-9,
                "{duration}: ends at {cursor}"
            );
        }
    }

    fn assert_bounds_cover(bounds: &[(f64, f64)], total: f64) {
        let mut cursor = 0.0;
        for (start, length) in bounds {
            assert!((start - cursor).abs() < 1e-9, "gap at {start}: {bounds:?}");
            cursor = start + length;
        }
        assert!(
            (cursor - total).abs() < 1e-9,
            "ends at {cursor}: {bounds:?}"
        );
    }

    #[test]
    fn resume_segments_are_planned_over_the_video_not_the_container() {
        let (_, fixture) = replace_check_fixture();
        let metadata = |duration: f64, video_end: Option<f64>| MediaMetadata {
            duration_secs: duration,
            video_end_secs: video_end,
            video_stream_index: Some(0),
            ..fixture.clone()
        };

        // Video ends at 1800 s, a subtitle cue at 1810 s. Planned from the
        // container this gave a fourth segment (1800 s, 10 s) with no video.
        let bounds = resume_plan_bounds(&metadata(1810.0, Some(1800.0)), 600.0);
        assert_eq!(bounds.len(), 3, "{bounds:?}");
        assert!((bounds[2].0 - 1200.0).abs() < 1e-9);
        assert_bounds_cover(&bounds, 1810.0);

        // Short tails are still folded, measured against the video end.
        let bounds = resume_plan_bounds(&metadata(1810.0, Some(1802.0)), 600.0);
        assert_eq!(bounds.len(), 3, "{bounds:?}");
        assert_bounds_cover(&bounds, 1810.0);

        // 20 s of video in a 30 s container: no segment starts after 20 s, and
        // the last one runs to 30 s.
        let bounds = resume_plan_bounds(&metadata(30.0, Some(20.0)), 4.0);
        assert_eq!(bounds.len(), 5, "{bounds:?}");
        assert!(bounds.iter().all(|(start, _)| *start < 20.0), "{bounds:?}");
        assert_bounds_cover(&bounds, 30.0);

        // Unknown, unusable or longer-than-container video ends plan from the
        // container duration, exactly as before.
        for video_end in [
            None,
            Some(0.0),
            Some(-3.0),
            Some(f64::NAN),
            Some(1810.0),
            Some(1900.0),
        ] {
            assert_eq!(
                resume_plan_bounds(&metadata(1810.0, video_end), 600.0),
                resume_segment_bounds(1810.0, 600.0),
                "video end {video_end:?}"
            );
        }
    }

    fn stored_segment(
        segment_index: i64,
        start_secs: f64,
        duration_secs: f64,
    ) -> crate::db::JobResumeSegment {
        crate::db::JobResumeSegment {
            id: segment_index + 1,
            job_id: 1,
            segment_index,
            start_secs,
            duration_secs,
            temp_path: format!("segment-{segment_index:05}.mkv"),
            status: RESUME_SEGMENT_STATUS_COMPLETED.to_string(),
            attempt_count: 1,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn stored_segments_must_have_the_planned_bounds() {
        let bounds = vec![(0.0, 600.0), (600.0, 600.0), (1200.0, 610.0)];
        let matching = vec![
            stored_segment(0, 0.0, 600.0),
            stored_segment(1, 600.0, 600.0),
        ];
        assert!(stored_segments_match_bounds(&matching, &bounds));
        assert!(stored_segments_match_bounds(&[], &bounds));
        // Planned from the container: same count of full segments, but the
        // last one is shorter and a fourth one follows.
        let old_plan = vec![
            stored_segment(0, 0.0, 600.0),
            stored_segment(1, 600.0, 600.0),
            stored_segment(2, 1200.0, 600.0),
            stored_segment(3, 1800.0, 10.0),
        ];
        assert!(!stored_segments_match_bounds(&old_plan, &bounds));
        assert!(!stored_segments_match_bounds(&old_plan[3..], &bounds));
        // Another segment length.
        let short = vec![stored_segment(0, 0.0, 120.0)];
        assert!(!stored_segments_match_bounds(&short, &bounds));
    }

    #[tokio::test]
    async fn resume_session_drops_segment_rows_planned_differently() -> anyhow::Result<()> {
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_resume_rows_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        let db_path = temp_root.join("test.db");
        let input = temp_root.join("source.mkv");
        let output = temp_root.join("output.mkv");
        std::fs::write(&input, b"not really a video")?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
        // Rows left by an older version: no session row, bounds that no plan
        // here produces, and more of them than the plan has segments.
        for segment_index in 0..40 {
            db.upsert_resume_segment(&crate::db::UpsertJobResumeSegmentInput {
                job_id: job.id,
                segment_index,
                start_secs: segment_index as f64 * 0.75,
                duration_secs: 0.75,
                temp_path: temp_root
                    .join(format!("segment-{segment_index:05}.mkv"))
                    .display()
                    .to_string(),
                status: RESUME_SEGMENT_STATUS_COMPLETED.to_string(),
                attempt_count: 1,
            })
            .await?;
        }

        let pipeline = test_pipeline(db.clone(), true);
        let (plan, fixture) = replace_check_fixture();
        let metadata = MediaMetadata {
            path: input.clone(),
            duration_secs: 30.0,
            video_end_secs: Some(20.0),
            video_stream_index: Some(0),
            ..fixture
        };
        let (_session, segments) = pipeline
            .prepare_resume_session(&job, &plan, &metadata, &output)
            .await?
            .ok_or_else(|| anyhow::anyhow!("resume session not created"))?;

        let rows = db.list_resume_segments(job.id).await?;
        assert_eq!(rows.len(), segments.len(), "{rows:?}");
        for (row, segment) in rows.iter().zip(&segments) {
            assert_eq!(row.segment_index, segment.segment_index);
            assert_eq!(row.start_secs, segment.start_secs);
            assert_eq!(row.duration_secs, segment.duration_secs);
            assert_eq!(row.status, RESUME_SEGMENT_STATUS_PENDING);
            assert!(row.start_secs < 20.0, "{row:?}");
        }

        let _ = pipeline.purge_resume_session_state(job.id).await;
        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    /// Writes an MKV with `video_secs` of video, `audio_secs` of audio and,
    /// when given, the SRT text as a subtitle track.
    fn generate_av_input(
        path: &Path,
        video_secs: u32,
        audio_secs: u32,
        srt: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut command = Command::new("ffmpeg");
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ]);
        command.arg(format!("testsrc=s=64x64:r=24:d={video_secs}"));
        command.args(["-f", "lavfi", "-i"]);
        command.arg(format!("sine=frequency=440:duration={audio_secs}"));
        let srt_path = path.with_extension("srt");
        if let Some(srt) = srt {
            std::fs::write(&srt_path, srt)?;
            command.arg("-i").arg(&srt_path);
        }
        command.args(["-map", "0", "-map", "1"]);
        if srt.is_some() {
            command.args(["-map", "2", "-c:s", "srt"]);
        }
        command.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ]);
        let status = command.arg(path).status()?;
        if !status.success() {
            anyhow::bail!("ffmpeg failed to create {}", path.display());
        }
        Ok(())
    }

    /// 20 s of video and audio, and a subtitle cue from 19 s to 30 s.
    const SUBTITLE_TAIL_SRT: &str = "1\n00:00:19,000 --> 00:00:30,000\nlong tail\n";

    #[tokio::test]
    async fn a_subtitle_tail_gets_no_resume_segment_without_video() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_sub_tail_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        let input = temp_root.join("subtitle-tail.mkv");
        generate_av_input(&input, 20, 20, Some(SUBTITLE_TAIL_SRT))?;

        let analysis = FfmpegAnalyzer.analyze(&input).await?;
        let metadata = &analysis.metadata;
        // The container runs to the end of the cue; the video does not.
        assert!((metadata.duration_secs - 30.0).abs() < 0.1, "{metadata:?}");
        let video_end = metadata
            .video_end_secs
            .ok_or_else(|| anyhow::anyhow!("video end not measured"))?;
        assert!((video_end - 20.0).abs() < 0.1, "video end {video_end}");

        let bounds = resume_plan_bounds(metadata, 4.0);
        assert!(
            bounds.iter().all(|(start, _)| *start < video_end - 1.0),
            "segment past the video: {bounds:?}"
        );
        assert_bounds_cover(&bounds, metadata.duration_secs);

        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    #[test]
    fn segment_mismatch_names_the_first_differing_segment_and_stream() {
        let sig = |audio: &str| {
            vec![
                "video av1 1920x1080".to_string(),
                format!("audio opus {audio} 48000Hz header MD5:aa"),
            ]
        };
        assert_eq!(first_segment_mismatch(&[]), None);
        assert_eq!(first_segment_mismatch(&[sig("8ch")]), None);
        assert_eq!(
            first_segment_mismatch(&[sig("8ch"), sig("8ch"), sig("8ch")]),
            None
        );
        assert_eq!(
            first_segment_mismatch(&[sig("8ch"), sig("8ch"), sig("6ch"), sig("2ch")]),
            Some(SegmentMismatch {
                segment: 2,
                expected: "audio opus 8ch 48000Hz header MD5:aa".to_string(),
                found: "audio opus 6ch 48000Hz header MD5:aa".to_string(),
            })
        );
        // A missing stream is reported with both full lists.
        let mismatch =
            first_segment_mismatch(&[sig("8ch"), vec!["video av1 1920x1080".to_string()]]);
        assert_eq!(mismatch.map(|m| m.segment), Some(1));
    }

    #[tokio::test]
    async fn sweep_removes_dead_resume_state_and_keeps_live_jobs() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!("alchemist-sweep-{}", rand::random::<u64>()));
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch)?;
        let db = crate::db::Db::new(root.join("test.db").to_string_lossy().as_ref()).await?;

        // Four jobs: completed, failed, cancelled (beside-output folder) and queued.
        let mut ids = Vec::new();
        for name in ["done", "failed", "cancelled", "queued"] {
            let input = root.join(format!("{name}.mkv"));
            db.enqueue_job(
                &input,
                &root.join(format!("{name}-out.mkv")),
                std::time::SystemTime::now(),
            )
            .await?;
            let job = db
                .get_job_by_input_path(&input.to_string_lossy())
                .await?
                .ok_or_else(|| anyhow::anyhow!("job {name} missing"))?;
            ids.push(job.id);
        }
        db.update_job_status(ids[0], crate::db::JobState::Completed)
            .await?;
        db.update_job_status(ids[1], crate::db::JobState::Failed)
            .await?;
        db.update_job_status(ids[2], crate::db::JobState::Cancelled)
            .await?;

        let mut dirs = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let dir = if index == 2 {
                root.join(format!(".cancelled-out.mkv.alchemist.resume-{id}"))
            } else {
                scratch.join(format!("alchemist-resume-{id}"))
            };
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("segment-00000.mkv"), vec![0u8; 1000])?;
            db.upsert_resume_session(&crate::db::UpsertJobResumeSessionInput {
                job_id: *id,
                strategy: RESUME_STRATEGY_SEGMENT_V1.to_string(),
                plan_hash: "p".to_string(),
                mtime_hash: "m".to_string(),
                temp_dir: dir.display().to_string(),
                concat_manifest_path: dir.join("m.ffconcat").display().to_string(),
                segment_length_secs: 600,
                status: RESUME_SESSION_STATUS_ACTIVE.to_string(),
            })
            .await?;
            dirs.push(dir);
        }
        // Left behind by an older version: no session row, no job.
        let orphan = scratch.join("alchemist-resume-999999");
        std::fs::create_dir_all(&orphan)?;
        std::fs::write(orphan.join("segment-00000.mkv"), vec![0u8; 500])?;
        // Not ours: never touched.
        let unrelated = scratch.join("something-else");
        std::fs::create_dir_all(&unrelated)?;

        let (removed, bytes) =
            sweep_stale_resume_state(&db, Some(&scratch.to_string_lossy())).await?;
        assert_eq!(removed, 4, "completed, failed, cancelled and the orphan");
        assert_eq!(bytes, 3500);
        assert!(!dirs[0].exists() && !dirs[1].exists() && !dirs[2].exists());
        assert!(!orphan.exists());
        assert!(dirs[3].exists(), "the queued job keeps its segments");
        assert!(db.get_resume_session(ids[3]).await?.is_some());
        assert!(db.get_resume_session(ids[0]).await?.is_none());
        assert!(unrelated.exists());

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn only_alchemist_resume_folders_count_as_resume_dirs() {
        assert!(is_resume_dir_name(
            Path::new("/scratch/alchemist-resume-42"),
            42
        ));
        assert!(is_resume_dir_name(
            Path::new("/media/movies/Film/.Film-alchemist.mkv.alchemist.resume-42"),
            42
        ));
        assert!(!is_resume_dir_name(
            Path::new("/scratch/alchemist-resume-43"),
            42
        ));
        assert!(!is_resume_dir_name(Path::new("/media/movies/Film"), 42));
        assert!(!is_resume_dir_name(Path::new("/"), 42));
        assert!(!is_resume_dir_name(
            Path::new("/media/Film.alchemist.resume-42"),
            42
        ));
    }

    #[tokio::test]
    async fn segments_with_different_audio_layouts_are_detected() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let dir = std::env::temp_dir().join(format!("alchemist-sigtest-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir)?;
        let make = |name: &str, layout: &str| -> anyhow::Result<PathBuf> {
            let path = dir.join(name);
            let status = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
                .arg(format!(
                    "sine=d=1:sample_rate=48000,aformat=channel_layouts={layout}"
                ))
                .args(["-c:a", "libopus", "-b:a", "256k"])
                .arg(&path)
                .status()?;
            anyhow::ensure!(status.success(), "ffmpeg failed to make {name}");
            Ok(path)
        };
        let a = segment_stream_signature(&make("a.mkv", "7.1")?).await?;
        let b = segment_stream_signature(&make("b.mkv", "7.1")?).await?;
        let c = segment_stream_signature(&make("c.mkv", "5.1")?).await?;
        assert_eq!(a, b, "identical encodes must match");
        let mismatch = first_segment_mismatch(&[a, b, c]);
        assert_eq!(
            mismatch.as_ref().map(|m| m.segment),
            Some(2),
            "{mismatch:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn resume_segments_go_to_the_scratch_dir_when_it_exists() {
        let output = Path::new("/media/movies/Film (2000)/Film (2000)-alchemist.mkv");
        assert_eq!(
            resume_temp_dir_for(output, 7, None),
            PathBuf::from(
                "/media/movies/Film (2000)/.Film (2000)-alchemist.mkv.alchemist.resume-7"
            )
        );
        let scratch = std::env::temp_dir();
        let scratch_str = scratch.to_string_lossy().to_string();
        assert_eq!(
            resume_temp_dir_for(output, 7, Some(&scratch_str)),
            scratch.join("alchemist-resume-7")
        );
        // A missing scratch folder falls back to beside the output.
        assert!(
            resume_temp_dir_for(output, 7, Some("/nonexistent/alchemist-scratch"))
                .starts_with("/media/movies")
        );
    }

    #[test]
    fn cpu_lane_uses_its_preset_and_the_profile_crf() {
        let mut config = crate::config::Config::default();
        config.transcode.quality_profile = crate::config::QualityProfile::Quality;
        let (mut plan, _) = replace_check_fixture();
        plan.encoder = Some(Encoder::Av1Svt);
        plan.backend = Some(EncoderBackend::Cpu);
        let lane = apply_cpu_lane_settings(plan.clone(), &config);
        assert_eq!(lane.encoder_preset.as_deref(), Some("8"));
        assert_eq!(lane.rate_control, Some(RateControl::Crf { value: 20 }));

        config.hardware.cpu_lane_crf = Some(26);
        let lane = apply_cpu_lane_settings(plan.clone(), &config);
        assert_eq!(lane.rate_control, Some(RateControl::Crf { value: 26 }));

        // A hardware plan is left alone.
        plan.encoder = Some(Encoder::Av1Vaapi);
        plan.rate_control = Some(RateControl::Cq { value: 22 });
        let untouched = apply_cpu_lane_settings(plan, &config);
        assert_eq!(untouched.rate_control, Some(RateControl::Cq { value: 22 }));
    }

    #[test]
    fn replace_check_accepts_a_complete_output() {
        let (plan, metadata) = replace_check_fixture();
        let actual = crate::media::analyzer::StreamCounts {
            video: 1,
            audio: 8,
            subtitle: 7,
            duration_secs: Some(7202.1),
        };
        assert_eq!(
            output_replaces_source_problem(&plan, &metadata, &actual),
            None
        );
    }

    #[test]
    fn replace_check_refuses_missing_tracks_or_wrong_length() {
        let (plan, metadata) = replace_check_fixture();
        let complete = crate::media::analyzer::StreamCounts {
            video: 1,
            audio: 8,
            subtitle: 7,
            duration_secs: Some(7200.0),
        };
        let missing_audio = crate::media::analyzer::StreamCounts {
            audio: 1,
            ..complete
        };
        let missing_subs = crate::media::analyzer::StreamCounts {
            subtitle: 1,
            ..complete
        };
        let truncated = crate::media::analyzer::StreamCounts {
            duration_secs: Some(3600.0),
            ..complete
        };
        let no_video = crate::media::analyzer::StreamCounts {
            video: 0,
            ..complete
        };
        for actual in [missing_audio, missing_subs, truncated, no_video] {
            assert!(
                output_replaces_source_problem(&plan, &metadata, &actual).is_some(),
                "should refuse {actual:?}"
            );
        }
    }

    #[test]
    fn replace_check_follows_the_planned_audio_selection() {
        let (mut plan, metadata) = replace_check_fixture();
        plan.audio_stream_indices = Some(vec![0, 3]);
        plan.subtitles = SubtitleStreamPlan::Drop;
        let actual = crate::media::analyzer::StreamCounts {
            video: 1,
            audio: 2,
            subtitle: 0,
            duration_secs: Some(7200.0),
        };
        assert_eq!(
            output_replaces_source_problem(&plan, &metadata, &actual),
            None
        );
    }

    #[test]
    fn replace_check_expects_the_tracks_extract_mode_keeps() {
        let (mut plan, metadata) = replace_check_fixture();
        plan.subtitles = SubtitleStreamPlan::Extract {
            outputs: vec![SidecarOutputPlan {
                stream_index: 0,
                codec: "srt".to_string(),
                final_path: PathBuf::from("/tmp/out.eng.srt"),
                temp_path: PathBuf::from("/tmp/out.eng.srt.alchemist-part"),
            }],
            keep_indices: vec![1, 2],
        };
        let kept = crate::media::analyzer::StreamCounts {
            video: 1,
            audio: 8,
            subtitle: 2,
            duration_secs: Some(7200.0),
        };
        assert_eq!(
            output_replaces_source_problem(&plan, &metadata, &kept),
            None
        );
        let dropped = crate::media::analyzer::StreamCounts {
            subtitle: 0,
            ..kept
        };
        assert!(output_replaces_source_problem(&plan, &metadata, &dropped).is_some());
    }

    fn lenient_planner() -> BasicPlanner {
        let mut config = crate::config::Config::default();
        config.transcode.min_file_size_mb = 0;
        config.transcode.size_reduction_threshold = 0.0;
        config.transcode.min_bpp_threshold = 0.0;
        BasicPlanner::new(
            Arc::new(config),
            Some(HardwareInfo {
                vendor: Vendor::Cpu,
                device_path: None,
                supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
                backends: Vec::new(),
                detection_notes: Vec::new(),
                selection_reason: String::new(),
                probe_summary: crate::system::hardware::ProbeSummary::default(),
            }),
        )
    }

    #[tokio::test]
    async fn a_subtitle_cue_past_the_video_does_not_skip_the_file() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_sub_gap_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        // The cue ends 10 s after the video, and in the second file about an
        // hour after it, so the tail windows start far past the media.
        let cases = [
            ("cue-to-30s.mkv", SUBTITLE_TAIL_SRT, 30.0),
            (
                "cue-to-1h.mkv",
                "1\n00:00:19,000 --> 01:00:00,000\nlong tail\n",
                3600.0,
            ),
        ];
        for (name, srt, container_secs) in cases {
            let input = temp_root.join(name);
            generate_av_input(&input, 20, 20, Some(srt))?;
            let analysis = FfmpegAnalyzer.analyze(&input).await?;
            let metadata = &analysis.metadata;
            assert!(
                (metadata.duration_secs - container_secs).abs() < 0.1,
                "{name}: {metadata:?}"
            );
            let gap = metadata
                .video_end_gap_secs
                .ok_or_else(|| anyhow::anyhow!("{name}: gap not measured"))?;
            assert!(gap <= 0.1, "{name}: gap {gap}");
            let video_end = metadata.video_end_secs.unwrap_or_default();
            assert!(
                (video_end - 20.0).abs() < 0.1,
                "{name}: video end {video_end}"
            );
            assert!(
                resume_plan_bounds(metadata, 4.0)
                    .iter()
                    .all(|(start, _)| *start < video_end - 1.0),
                "{name}: segment past the video"
            );

            let plan = lenient_planner()
                .plan(&analysis, &temp_root.join(format!("out-{name}")), None)
                .await?;
            match &plan.decision {
                TranscodeDecision::Transcode { .. } => {}
                // A runner whose FFmpeg has no usable encoder plans a skip
                // for that; it is not what this test is about.
                TranscodeDecision::Skip { reason } if reason.contains("encoder") => {}
                other => panic!("{name}: unexpected decision {other:?}"),
            }
        }
        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    #[tokio::test]
    async fn video_that_stops_before_the_audio_is_still_skipped() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_video_gap_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        let input = temp_root.join("truncated-video.mkv");
        generate_av_input(&input, 10, 20, None)?;

        let analysis = FfmpegAnalyzer.analyze(&input).await?;
        let gap = analysis
            .metadata
            .video_end_gap_secs
            .ok_or_else(|| anyhow::anyhow!("gap not measured"))?;
        assert!((gap - 10.0).abs() < 0.1, "gap {gap}");

        let plan = lenient_planner()
            .plan(&analysis, &temp_root.join("out.mkv"), None)
            .await?;
        let TranscodeDecision::Skip { reason } = &plan.decision else {
            panic!("expected a skip, got {:?}", plan.decision);
        };
        assert!(reason.starts_with("video_ends_early|"), "{reason}");
        assert_eq!(
            crate::explanations::decision_from_legacy("skip", reason).code,
            "video_ends_early"
        );
        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    #[tokio::test]
    async fn a_subtitle_tail_encodes_through_the_resume_path() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_sub_tail_e2e_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        let input = temp_root.join("subtitle-tail.mkv");
        generate_av_input(&input, 20, 20, Some(SUBTITLE_TAIL_SRT))?;
        let analysis = FfmpegAnalyzer.analyze(&input).await?;
        let db = Arc::new(Db::new(temp_root.join("test.db").to_string_lossy().as_ref()).await?);
        let pipeline = test_pipeline(db.clone(), false);

        for (label, subtitles, expected_subtitles, expected_secs, source_deletable) in [
            ("kept", SubtitleStreamPlan::CopyAllCompatible, 1, 30.0, true),
            ("dropped", SubtitleStreamPlan::Drop, 0, 20.0, false),
        ] {
            let job_input = temp_root.join(format!("source-{label}.mkv"));
            std::fs::copy(&input, &job_input)?;
            let output = temp_root.join(format!("output-{label}.mkv"));
            let _ = db
                .enqueue_job(&job_input, &output, SystemTime::UNIX_EPOCH)
                .await?;
            let job = db
                .get_job_by_input_path(job_input.to_string_lossy().as_ref())
                .await?
                .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
            let temp_output = temp_output_path_for(&output, job.id);
            let plan = TranscodePlan {
                decision: TranscodeDecision::Transcode {
                    reason: "subtitle-tail".to_string(),
                },
                is_remux: false,
                copy_video: false,
                output_path: Some(temp_output.clone()),
                container: "mkv".to_string(),
                requested_codec: crate::config::OutputCodec::H264,
                output_codec: Some(crate::config::OutputCodec::H264),
                encoder: Some(Encoder::H264X264),
                backend: Some(EncoderBackend::Cpu),
                rate_control: Some(RateControl::Crf { value: 30 }),
                encoder_preset: Some("ultrafast".to_string()),
                threads: 0,
                audio: AudioStreamPlan::Copy,
                audio_stream_indices: None,
                subtitles,
                filters: Vec::new(),
                allow_fallback: true,
                fallback: None,
            };

            let result = pipeline
                .execute_resumable_transcode(&job, &plan, &analysis.metadata, &temp_output)
                .await?;
            assert!(result.is_some(), "{label}: resume path not taken");
            let actual =
                crate::media::analyzer::Analyzer::probe_stream_counts(&temp_output).await?;
            assert_eq!(actual.video, 1, "{label}: {actual:?}");
            assert_eq!(actual.audio, 1, "{label}: {actual:?}");
            assert_eq!(actual.subtitle, expected_subtitles, "{label}: {actual:?}");
            let duration = actual.duration_secs.unwrap_or_default();
            assert!(
                (duration - expected_secs).abs() < 0.5,
                "{label}: output is {duration} s"
            );
            // With the subtitle tail dropped, the output is shorter than the
            // source's container: `delete_source` keeps the source.
            assert_eq!(
                output_replaces_source_problem(&plan, &analysis.metadata, &actual).is_none(),
                source_deletable,
                "{label}"
            );
            let _ = pipeline.purge_resume_session_state(job.id).await;
        }
        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    fn set_test_resume_segment_length(value: Option<i64>) {
        RESUME_SEGMENT_LENGTH_OVERRIDE.with(|cell| cell.set(value));
    }

    #[test]
    fn chapter_preservation_warning_only_when_output_loses_chapters() {
        assert_eq!(
            chapter_preservation_warning(3, 1),
            Some("Output has fewer chapters than the source (source: 3, output: 1).".to_string())
        );
        assert_eq!(chapter_preservation_warning(3, 3), None);
        assert_eq!(chapter_preservation_warning(0, 0), None);
    }

    fn test_pipeline(db: Arc<Db>, dry_run: bool) -> Pipeline {
        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });

        Pipeline::new(
            db,
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            dry_run,
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_utf8_path_is_recorded_skipped_and_restart_never_encodes_it()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        // P2-63: the watcher path records the file as skipped, and a restart
        // of that row cannot encode anything under its lossy display path.
        use std::os::unix::ffi::OsStrExt;
        if !ffmpeg_ready() {
            return Ok(());
        }
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_non_utf8_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;
        let staged = temp_root.join("staged.mkv");
        let status = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=24:d=1"])
            .args(["-c:v", "mpeg4"])
            .arg(&staged)
            .status()?;
        assert!(status.success(), "failed to build test source");
        let source = temp_root.join(std::ffi::OsStr::from_bytes(b"caf\xe9.mkv"));
        if std::fs::rename(&staged, &source).is_err() {
            // The filesystem refuses non-UTF-8 names (APFS on macOS does).
            let _ = std::fs::remove_dir_all(&temp_root);
            return Ok(());
        }
        let source_len = std::fs::metadata(&source)?.len();

        let db_path = temp_root.join("jobs.db");
        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let changed = enqueue_discovered_with_db(
            &db,
            DiscoveredMedia {
                path: source.clone(),
                mtime: std::fs::metadata(&source)?.modified()?,
                source_root: None,
            },
        )
        .await?;
        assert!(changed);

        let lossy = source.to_string_lossy();
        let job = db
            .get_job_by_input_path(lossy.as_ref())
            .await?
            .ok_or("skipped row missing")?;
        assert_eq!(job.status, crate::db::JobState::Skipped);
        let explanation = db
            .get_job_decision_explanation(job.id)
            .await?
            .ok_or("decision missing")?;
        assert_eq!(explanation.code, PATH_NOT_UTF8_REASON);

        assert_eq!(db.batch_restart_jobs(&[job.id]).await?, 1);
        let job = db.get_job_by_id(job.id).await?.ok_or("job missing")?;
        let pipeline = test_pipeline(db.clone(), false);
        assert!(pipeline.process_job(job.clone()).await.is_err());
        let job = db.get_job_by_id(job.id).await?.ok_or("job missing")?;
        assert_eq!(job.status, crate::db::JobState::Failed);

        // Nothing was written next to the source, and the source is intact.
        assert_eq!(std::fs::metadata(&source)?.len(), source_len);
        let media_files: Vec<_> = std::fs::read_dir(&temp_root)?
            .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
            .filter(|name| !name.to_string_lossy().starts_with("jobs.db"))
            .collect();
        assert_eq!(media_files, vec![source.file_name().ok_or("no name")?]);

        drop(pipeline);
        drop(db);
        let _ = std::fs::remove_dir_all(&temp_root);
        Ok(())
    }

    #[test]
    fn generated_output_pattern_matches_default_suffix() {
        let settings = default_file_settings();
        assert!(matches_generated_output_pattern(
            Path::new("/media/movie-alchemist.mkv"),
            &settings,
        ));
        assert!(!matches_generated_output_pattern(
            Path::new("/media/movie.mkv"),
            &settings,
        ));
    }

    #[test]
    fn map_failure_classifies_crash_resource_and_bad_input_failures() {
        assert!(matches!(
            map_failure(&crate::error::AlchemistError::FFmpeg(
                "FFmpeg failed with status 1".to_string()
            )),
            JobFailure::Transient
        ));
        assert!(matches!(
            map_failure(&crate::error::AlchemistError::Unknown(
                "No space left on device".to_string()
            )),
            JobFailure::Transient
        ));
        assert!(matches!(
            map_failure(&crate::error::AlchemistError::Analyzer(
                "Invalid data found when processing input".to_string()
            )),
            JobFailure::MediaCorrupt
        ));
        assert!(matches!(
            map_failure(&crate::error::AlchemistError::EncoderUnavailable(
                "h264_videotoolbox".to_string()
            )),
            JobFailure::EncoderUnavailable
        ));
        // A hardware encoder-open failure must NOT be treated as transient.
        assert!(matches!(
            map_failure(&crate::error::AlchemistError::FFmpeg(
                "[hevc_videotoolbox] Could not open encoder before EOF\nInvalid argument"
                    .to_string()
            )),
            JobFailure::EncoderUnavailable
        ));
    }

    #[test]
    fn encoder_cpu_equivalent_and_is_hardware() {
        assert!(Encoder::HevcVideotoolbox.is_hardware());
        assert!(!Encoder::HevcX265.is_hardware());
        assert_eq!(
            Encoder::HevcVideotoolbox.cpu_equivalent(),
            Some(Encoder::HevcX265)
        );
        assert_eq!(Encoder::Av1Nvenc.cpu_equivalent(), Some(Encoder::Av1Svt));
        assert_eq!(Encoder::H264Qsv.cpu_equivalent(), Some(Encoder::H264X264));
        // A CPU encoder has no further CPU fallback.
        assert_eq!(Encoder::HevcX265.cpu_equivalent(), None);
    }

    #[test]
    fn crash_maps_to_non_retryable_failure() {
        let crash = crate::error::AlchemistError::FFmpeg(
            "FFmpeg failed (signal: 11 (SIGSEGV) (core dumped)). Last output:\nx".to_string(),
        );
        assert!(matches!(map_failure(&crash), JobFailure::EncoderCrashed));
        let ordinary = crate::error::AlchemistError::FFmpeg(
            "FFmpeg failed (exit status: 1). Last output:\nx".to_string(),
        );
        assert!(matches!(map_failure(&ordinary), JobFailure::Transient));
    }

    #[test]
    fn cpu_fallback_plan_drops_gpu_upload_filters() {
        let config = crate::config::Config::default();
        let (mut plan, _) = replace_check_fixture();
        plan.filters = vec![
            FilterStep::Format {
                pixel_format: "nv12".to_string(),
            },
            FilterStep::HwUpload,
        ];
        let cpu_plan = cpu_fallback_plan(&plan, &config)
            .unwrap_or_else(|| panic!("expected a CPU fallback plan"));
        assert!(
            cpu_plan.filters.is_empty(),
            "filters left: {:?}",
            cpu_plan.filters
        );
        assert_eq!(cpu_plan.backend, Some(EncoderBackend::Cpu));
        assert_eq!(cpu_plan.encoder, Some(Encoder::Av1Svt));
    }

    #[test]
    fn cpu_fallback_plan_swaps_hardware_encoder_for_cpu_crf() {
        let config = crate::config::Config::default();
        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: None,
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::Hevc,
            output_codec: Some(crate::config::OutputCodec::Hevc),
            encoder: Some(Encoder::HevcVideotoolbox),
            backend: Some(EncoderBackend::Videotoolbox),
            rate_control: Some(RateControl::Cq { value: 28 }),
            encoder_preset: None,
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::CopyAllCompatible,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };

        let Some(fallback) = cpu_fallback_plan(&plan, &config) else {
            panic!("hardware plan should fall back to CPU");
        };
        assert_eq!(fallback.encoder, Some(Encoder::HevcX265));
        assert!(matches!(
            fallback.rate_control,
            Some(RateControl::Crf { .. })
        ));
        assert!(fallback.encoder_preset.is_some());
        assert!(matches!(
            fallback.fallback,
            Some(PlannedFallback {
                kind: FallbackKind::Cpu,
                ..
            })
        ));

        // A plan that is already CPU has no fallback.
        let cpu_plan = TranscodePlan {
            encoder: Some(Encoder::HevcX265),
            ..plan
        };
        assert!(cpu_fallback_plan(&cpu_plan, &config).is_none());
    }

    #[tokio::test]
    async fn enqueue_discovered_rejects_known_output_paths()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut db_path = std::env::temp_dir();
        db_path.push(format!(
            "alchemist_output_filter_{}.db",
            rand::random::<u64>()
        ));
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        db.update_file_settings(false, "mkv", "", "keep", None)
            .await?;

        let input = Path::new("/library/movie.mkv");
        let output = Path::new("/library/movie-alchemist.mkv");
        let _ = db
            .enqueue_job(input, output, SystemTime::UNIX_EPOCH)
            .await?;

        let changed = enqueue_discovered_with_db(
            &db,
            DiscoveredMedia {
                path: output.to_path_buf(),
                mtime: SystemTime::UNIX_EPOCH,
                source_root: None,
            },
        )
        .await?;
        assert!(!changed);

        drop(db);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn cleanup_temp_subtitle_output_removes_sidecar_temp() -> anyhow::Result<()> {
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_sidecar_cleanup_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;
        let temp_sidecar = temp_root.join("movie.subs.mks.alchemist-part");
        std::fs::write(&temp_sidecar, b"sidecar")?;

        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: None,
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("medium".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Extract {
                outputs: vec![SidecarOutputPlan {
                    stream_index: 0,
                    codec: "srt".to_string(),
                    final_path: temp_root.join("movie.eng.srt"),
                    temp_path: temp_sidecar.clone(),
                }],
                keep_indices: Vec::new(),
            },
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };

        cleanup_temp_subtitle_output(1, &plan).await;
        assert!(!temp_sidecar.exists());

        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }

    #[tokio::test]
    async fn finalize_failure_marks_job_failed_and_cleans_temp_output() -> anyhow::Result<()> {
        let db_path = std::env::temp_dir().join(format!(
            "alchemist_finalize_failure_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_finalize_failure_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let input = temp_root.join("movie.mkv");
        let output = temp_root.join("movie-alchemist.mkv");
        std::fs::write(&input, b"source")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
        db.update_job_status(job.id, crate::db::JobState::Encoding)
            .await?;

        let temp_output = temp_output_path_for(&output, job.id);
        std::fs::write(&temp_output, b"partial")?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config.clone(),
            hardware_state,
            event_channels,
            true,
        );

        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output.clone()),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("medium".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };
        let metadata = MediaMetadata {
            path: input.clone(),
            duration_secs: 12.0,
            codec_name: "h264".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 2_000,
            video_bitrate_bps: Some(5_000_000),
            container_bitrate_bps: Some(5_500_000),
            fps: 24.0,
            container: "mkv".to_string(),
            audio_codec: Some("aac".to_string()),
            audio_bitrate_bps: Some(192_000),
            audio_channels: Some(2),
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: DynamicRange::Sdr,
            chapter_count: 0,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        };

        pipeline
            .handle_finalize_failure(
                job.id,
                FinalizeFailureContext {
                    plan: &plan,
                    metadata: &metadata,
                    start_time: std::time::Instant::now(),
                    encode_started_at: chrono::Utc::now(),
                    attempt_number: 1,
                    temp_output_path: &temp_output,
                },
                &crate::error::AlchemistError::Unknown("disk full".to_string()),
            )
            .await;

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Failed);
        assert!(!temp_output.exists());

        let logs = db.get_logs(10, 0).await?;
        assert!(
            logs.iter()
                .any(|entry| entry.message.contains("Finalization failed"))
        );

        let failure = db
            .get_job_failure_explanation(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failure explanation"))?;
        assert_eq!(failure.code, "finalize_failed");

        let attempts = db.get_encode_attempts_by_job(job.id).await?;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, "failed");
        assert_eq!(attempts[0].failure_code.as_deref(), Some("finalize_failed"));
        assert!(
            attempts[0]
                .failure_summary
                .as_deref()
                .is_some_and(|summary| summary.contains("Finalization failed"))
        );

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn process_job_skips_even_when_decision_persistence_fails() -> anyhow::Result<()> {
        let db_path = std::env::temp_dir().join(format!(
            "alchemist_decision_persistence_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_decision_persistence_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        db.update_file_settings(false, "mkv", "-alchemist", "keep", None)
            .await?;

        let input = temp_root.join("movie.mkv");
        let output = temp_root.join("movie-alchemist.mkv");
        std::fs::write(&input, b"source")?;
        std::fs::write(&output, b"existing-output")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        sqlx::query(
            "CREATE TRIGGER decisions_fail_insert
             BEFORE INSERT ON decisions
             BEGIN
                 SELECT RAISE(FAIL, 'forced decision failure');
             END;",
        )
        .execute(&db.pool)
        .await?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        pipeline
            .process_job(job.clone())
            .await
            .map_err(|err| anyhow::anyhow!("process_job failed: {err:?}"))?;
        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing skipped job"))?;
        assert_eq!(updated.status, crate::db::JobState::Skipped);

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn process_job_marks_unreadable_media_failed_without_encoding() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }

        let db_path = std::env::temp_dir().join(format!(
            "alchemist_bad_input_failure_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_bad_input_failure_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let input = temp_root.join("not-media.mkv");
        let output = temp_root.join("not-media-alchemist.mkv");
        std::fs::write(&input, b"this is not a media file")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        let pipeline = test_pipeline(db.clone(), false);
        let result = pipeline.process_job(job.clone()).await;
        assert!(matches!(result, Err(JobFailure::MediaCorrupt)));

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Failed);
        assert_eq!(updated.attempt_count, 1);
        assert!(!temp_output_path_for(&output, job.id).exists());

        let failure = db
            .get_job_failure_explanation(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failure explanation"))?;
        assert_eq!(failure.code, "corrupt_or_unreadable_media");

        let attempts = db.get_encode_attempts_by_job(job.id).await?;
        assert!(attempts.is_empty());

        let logs = db.get_logs_for_job(job.id, 10).await?;
        assert!(
            logs.iter()
                .any(|entry| entry.message.contains("Probing failed"))
        );

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn analyze_job_only_marks_job_failed_without_decision_on_profile_lookup_failure()
    -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }

        let db_path = std::env::temp_dir().join(format!(
            "alchemist_analyze_profile_failure_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_analyze_profile_failure_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let input = temp_root.join("movie.mkv");
        let output = temp_root.join("movie-alchemist.mkv");
        let ffmpeg_status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&input)
            .status()?;
        if !ffmpeg_status.success() {
            return Err(anyhow::anyhow!(
                "ffmpeg failed to create analyze-only test input"
            ));
        }

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
        sqlx::query("DROP TABLE watch_dirs")
            .execute(&db.pool)
            .await?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        pipeline.analyze_job_only(job.clone()).await?;

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Failed);
        assert!(db.get_job_decision(job.id).await?.is_none());
        assert!(db.get_job_failure_explanation(job.id).await?.is_some());

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    /// A job whose analysis fails must leave the auto-analysis selection set.
    ///
    /// `get_jobs_for_analysis_batch` selects `status IN ('queued', 'failed') AND
    /// NOT EXISTS (decisions)`, and `_run_analysis_pass` re-queries it at offset 0
    /// until it comes back empty. Marking the job `failed` without writing a
    /// decision row left it permanently selected: the pass never terminated, the
    /// boot pass never cleared `analyzing_boot`, and the engine claim loop never
    /// started a single job — one unreadable file froze the whole queue.
    #[tokio::test]
    async fn analysis_failure_leaves_the_auto_analysis_selection_set() -> anyhow::Result<()> {
        let db_path = std::env::temp_dir().join(format!(
            "alchemist_analysis_failure_exit_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_analysis_failure_exit_{}",
            rand::random::<u64>()
        ));

        // Deliberately never created on disk: probing must fail.
        let input = temp_root.join("missing.mkv");
        let output = temp_root.join("missing-alchemist.mkv");

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        let selected_before = db.get_jobs_for_analysis_batch(0, 100).await?;
        assert!(
            selected_before
                .iter()
                .any(|candidate| candidate.id == job.id)
        );

        let pipeline = test_pipeline(db.clone(), false);
        pipeline.analyze_job_only(job.clone()).await?;

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Failed);
        assert!(db.get_job_failure_explanation(job.id).await?.is_some());
        assert!(
            db.get_job_decision(job.id).await?.is_some(),
            "a failed analysis must record a decision so the job stops being re-selected"
        );

        let selected_after = db.get_jobs_for_analysis_batch(0, 100).await?;
        assert!(
            !selected_after
                .iter()
                .any(|candidate| candidate.id == job.id),
            "job is still selected for analysis after failing — the pass would spin forever"
        );

        drop(pipeline);
        drop(db);
        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn finalize_job_succeeds_when_encode_attempt_persistence_fails() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }

        let db_path = std::env::temp_dir().join(format!(
            "alchemist_attempt_persistence_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_attempt_persistence_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let input = temp_root.join("movie.mkv");
        let output = temp_root.join("movie-alchemist.mkv");
        std::fs::write(&input, b"source")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        let temp_output = temp_output_path_for(&output, job.id);
        let ffmpeg_status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "matroska",
            ])
            .arg(&temp_output)
            .status()?;
        if !ffmpeg_status.success() {
            return Err(anyhow::anyhow!(
                "ffmpeg failed to generate finalize fixture"
            ));
        }

        sqlx::query("DROP TABLE encode_attempts")
            .execute(&db.pool)
            .await?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output.clone()),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("medium".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Drop,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };
        let metadata = MediaMetadata {
            path: input.clone(),
            duration_secs: 1.0,
            codec_name: "h264".to_string(),
            width: 16,
            height: 16,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 6,
            video_bitrate_bps: Some(10_000),
            container_bitrate_bps: Some(10_000),
            fps: 1.0,
            container: "mkv".to_string(),
            audio_codec: None,
            audio_bitrate_bps: None,
            audio_channels: None,
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: DynamicRange::Sdr,
            chapter_count: 0,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        };
        let result = ExecutionResult {
            requested_codec: crate::config::OutputCodec::H264,
            planned_output_codec: crate::config::OutputCodec::H264,
            requested_encoder: Some(Encoder::H264X264),
            used_encoder: Some(Encoder::H264X264),
            used_backend: Some(EncoderBackend::Cpu),
            fallback: None,
            fallback_occurred: false,
            actual_output_codec: Some(crate::config::OutputCodec::H264),
            actual_encoder_name: Some("libx264".to_string()),
        };

        pipeline
            .finalize_job(
                job.clone(),
                &input,
                FinalizeJobContext {
                    execution_result: &result,
                    output_path: &output,
                    temp_output_path: &temp_output,
                    plan: &plan,
                    bypass_quality_gates: true,
                    start_time: std::time::Instant::now(),
                    encode_started_at: chrono::Utc::now(),
                    attempt_number: 1,
                    metadata: &metadata,
                },
            )
            .await?;

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing completed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Completed);

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn finalize_failure_marks_failed_when_log_persistence_fails() -> anyhow::Result<()> {
        let db_path = std::env::temp_dir().join(format!(
            "alchemist_log_persistence_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_log_persistence_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let input = temp_root.join("movie.mkv");
        let output = temp_root.join("movie-alchemist.mkv");
        std::fs::write(&input, b"source")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
        db.update_job_status(job.id, crate::db::JobState::Encoding)
            .await?;

        let temp_output = temp_output_path_for(&output, job.id);
        std::fs::write(&temp_output, b"partial")?;
        sqlx::query("DROP TABLE logs").execute(&db.pool).await?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output.clone()),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("medium".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Drop,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };
        let metadata = MediaMetadata {
            path: input.clone(),
            duration_secs: 12.0,
            codec_name: "h264".to_string(),
            width: 16,
            height: 16,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 6,
            video_bitrate_bps: Some(10_000),
            container_bitrate_bps: Some(10_000),
            fps: 1.0,
            container: "mkv".to_string(),
            audio_codec: None,
            audio_bitrate_bps: None,
            audio_channels: None,
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: DynamicRange::Sdr,
            chapter_count: 0,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        };

        pipeline
            .handle_finalize_failure(
                job.id,
                FinalizeFailureContext {
                    plan: &plan,
                    metadata: &metadata,
                    start_time: std::time::Instant::now(),
                    encode_started_at: chrono::Utc::now(),
                    attempt_number: 1,
                    temp_output_path: &temp_output,
                },
                &crate::error::AlchemistError::Unknown("disk full".to_string()),
            )
            .await;

        let updated = db
            .get_job_by_id(job.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing failed job"))?;
        assert_eq!(updated.status, crate::db::JobState::Failed);

        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    /// Finalizes a generated one-second output that has no chapters, for a
    /// source with `source_chapters`. Returns the saved stats and the job log.
    async fn finalize_generated_output(
        source_chapters: u32,
    ) -> anyhow::Result<(crate::db::DetailedEncodeStats, Vec<crate::db::LogEntry>)> {
        let db_path = std::env::temp_dir().join(format!(
            "alchemist_finalize_duration_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_finalize_duration_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let input = temp_root.join("source.mkv");
        let output = temp_root.join("source-alchemist.mkv");
        std::fs::write(&input, b"source-bytes")?;

        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;
        let job_id = job.id;
        db.update_job_status(job.id, crate::db::JobState::Encoding)
            .await?;

        let temp_output = temp_output_path_for(&output, job.id);
        let ffmpeg_status = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "matroska",
            ])
            .arg(&temp_output)
            .status()?;
        if !ffmpeg_status.success() {
            return Err(anyhow::anyhow!("ffmpeg failed to generate test output"));
        }

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            true,
        );

        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output.clone()),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("medium".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };
        let metadata = MediaMetadata {
            path: input.clone(),
            duration_secs: 0.0,
            codec_name: "unknown".to_string(),
            width: 16,
            height: 16,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 12,
            video_bitrate_bps: None,
            container_bitrate_bps: None,
            fps: 24.0,
            container: "mkv".to_string(),
            audio_codec: None,
            audio_bitrate_bps: None,
            audio_channels: None,
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: DynamicRange::Sdr,
            chapter_count: source_chapters,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        };
        let result = ExecutionResult {
            requested_codec: crate::config::OutputCodec::H264,
            planned_output_codec: crate::config::OutputCodec::H264,
            requested_encoder: Some(Encoder::H264X264),
            used_encoder: Some(Encoder::H264X264),
            used_backend: Some(EncoderBackend::Cpu),
            fallback: None,
            fallback_occurred: false,
            actual_output_codec: Some(crate::config::OutputCodec::H264),
            actual_encoder_name: Some("libx264".to_string()),
        };

        pipeline
            .finalize_job(
                job,
                &input,
                FinalizeJobContext {
                    execution_result: &result,
                    output_path: &output,
                    temp_output_path: &temp_output,
                    plan: &plan,
                    bypass_quality_gates: true,
                    start_time: std::time::Instant::now(),
                    encode_started_at: chrono::Utc::now(),
                    attempt_number: 1,
                    metadata: &metadata,
                },
            )
            .await?;

        let stats = db.get_encode_stats_by_job_id(job_id).await?;
        let logs = db.get_logs_for_job(job_id, 200).await?;
        assert!(output.exists());
        assert!(!temp_output.exists());

        db.pool.close().await;
        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        Ok((stats, logs))
    }

    #[tokio::test]
    async fn finalize_job_reprobes_encoded_output_duration_for_stats() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let (stats, logs) = finalize_generated_output(0).await?;
        assert!(stats.encode_speed > 0.0);
        assert!(stats.avg_bitrate_kbps > 0.0);
        // Nothing to lose: the output is not probed for chapters.
        assert_eq!(stats.source_chapter_count, Some(0));
        assert_eq!(stats.output_chapter_count, None);
        assert!(!logs.iter().any(|entry| entry.message.contains("chapters")));
        Ok(())
    }

    #[tokio::test]
    async fn finalize_job_records_lost_chapters() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        let (stats, logs) = finalize_generated_output(12).await?;
        assert_eq!(stats.source_chapter_count, Some(12));
        assert_eq!(stats.output_chapter_count, Some(0));
        assert!(
            logs.iter()
                .any(|entry| entry.level == "warn" && entry.message.contains("fewer chapters"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn resumable_transcode_skips_completed_segments_on_retry() -> anyhow::Result<()> {
        if !ffmpeg_ready() {
            return Ok(());
        }
        set_test_resume_segment_length(Some(1));

        let db_path = std::env::temp_dir().join(format!(
            "alchemist_resume_retry_{}.db",
            rand::random::<u64>()
        ));
        let temp_root =
            std::env::temp_dir().join(format!("alchemist_resume_retry_{}", rand::random::<u64>()));
        std::fs::create_dir_all(&temp_root)?;

        let input = temp_root.join("resume-source.mkv");
        let output = temp_root.join("resume-output.mkv");
        let ffmpeg_status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=3",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&input)
            .status()?;
        if !ffmpeg_status.success() {
            return Err(anyhow::anyhow!("ffmpeg failed to create resume test input"));
        }

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        let analyzer = FfmpegAnalyzer;
        let analysis = analyzer.analyze(&input).await?;
        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "resume-test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output_path_for(&output, job.id)),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("ultrafast".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Drop,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };

        let (_session, segments) = pipeline
            .prepare_resume_session(&job, &plan, &analysis.metadata, &output)
            .await?
            .ok_or_else(|| anyhow::anyhow!("resume session not created"))?;
        pipeline
            .encode_resume_segment(&job, &plan, &analysis.metadata, &segments[0])
            .await?;
        let first_segment_mtime = std::fs::metadata(&segments[0].temp_path)?.modified()?;

        let temp_output = temp_output_path_for(&output, job.id);
        let result = pipeline
            .execute_resumable_transcode(&job, &plan, &analysis.metadata, &temp_output)
            .await?;
        assert!(result.is_some());
        assert!(temp_output.exists());
        assert_eq!(
            std::fs::metadata(&segments[0].temp_path)?.modified()?,
            first_segment_mtime
        );

        let segments = db.list_resume_segments(job.id).await?;
        assert_eq!(segments.len(), 3);
        assert!(segments.iter().all(|segment| segment.status == "completed"));

        let _ = pipeline.purge_resume_session_state(job.id).await;
        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        set_test_resume_segment_length(None);
        Ok(())
    }

    #[tokio::test]
    async fn resumable_transcode_invalidates_stale_session_when_input_changes() -> anyhow::Result<()>
    {
        if !ffmpeg_ready() {
            return Ok(());
        }
        set_test_resume_segment_length(Some(1));

        let db_path = std::env::temp_dir().join(format!(
            "alchemist_resume_invalidate_{}.db",
            rand::random::<u64>()
        ));
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_resume_invalidate_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;

        let input = temp_root.join("invalidate-source.mkv");
        let output = temp_root.join("invalidate-output.mkv");
        let ffmpeg_status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=16x16:r=1:d=3",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&input)
            .status()?;
        if !ffmpeg_status.success() {
            return Err(anyhow::anyhow!(
                "ffmpeg failed to create invalidation test input"
            ));
        }

        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let _ = db
            .enqueue_job(&input, &output, SystemTime::UNIX_EPOCH)
            .await?;
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing queued job"))?;

        let config = Arc::new(RwLock::new(crate::config::Config::default()));
        let hardware_state = HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }));
        let (jobs_tx, _) = tokio::sync::broadcast::channel(100);
        let (config_tx, _) = tokio::sync::broadcast::channel(10);
        let (system_tx, _) = tokio::sync::broadcast::channel(10);
        let event_channels = Arc::new(crate::db::EventChannels {
            jobs: jobs_tx,
            config: config_tx,
            system: system_tx,
        });
        let pipeline = Pipeline::new(
            db.clone(),
            Arc::new(Transcoder::new()),
            config,
            hardware_state,
            event_channels,
            false,
        );

        let analyzer = FfmpegAnalyzer;
        let analysis = analyzer.analyze(&input).await?;
        let plan = TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "resume-invalidate".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: Some(temp_output_path_for(&output, job.id)),
            container: "mkv".to_string(),
            requested_codec: crate::config::OutputCodec::H264,
            output_codec: Some(crate::config::OutputCodec::H264),
            encoder: Some(Encoder::H264X264),
            backend: Some(EncoderBackend::Cpu),
            rate_control: Some(RateControl::Crf { value: 21 }),
            encoder_preset: Some("ultrafast".to_string()),
            threads: 0,
            audio: AudioStreamPlan::Drop,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::Drop,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        };

        let (session, _segments) = pipeline
            .prepare_resume_session(&job, &plan, &analysis.metadata, &output)
            .await?
            .ok_or_else(|| anyhow::anyhow!("resume session not created"))?;
        let sentinel = PathBuf::from(&session.temp_dir).join("stale.txt");
        std::fs::write(&sentinel, b"stale")?;

        std::thread::sleep(std::time::Duration::from_millis(1100));
        let bytes = std::fs::read(&input)?;
        std::fs::write(&input, &bytes)?;

        let (_new_session, segments) = pipeline
            .prepare_resume_session(&job, &plan, &analysis.metadata, &output)
            .await?
            .ok_or_else(|| anyhow::anyhow!("resume session not recreated"))?;

        assert!(!sentinel.exists());
        assert!(segments.iter().all(|segment| segment.status == "pending"));

        let _ = pipeline.purge_resume_session_state(job.id).await;
        let _ = std::fs::remove_dir_all(temp_root);
        let _ = std::fs::remove_file(db_path);
        set_test_resume_segment_length(None);
        Ok(())
    }

    #[tokio::test]
    async fn test_concat_resume_segments_behavior() -> anyhow::Result<()> {
        let temp_root = std::env::temp_dir().join(format!(
            "alchemist_pipeline_test_concat_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&temp_root)?;
        let db_path = temp_root.join("test.db");
        let db_path_str = db_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid db path"))?;
        let pipeline = Pipeline::new(
            Arc::new(crate::db::Db::new(db_path_str).await?),
            Arc::new(crate::orchestrator::Transcoder::new()),
            Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
            crate::system::hardware::HardwareState::default(),
            Arc::new(crate::db::EventChannels::default()),
            false,
        );

        let temp_dir = temp_root.join("resume_temp");
        std::fs::create_dir_all(&temp_dir)?;
        let manifest_path = temp_dir.join("segments.ffconcat");
        let temp_output = temp_root.join("output.mkv");

        let temp_dir_str = temp_dir
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid temp dir path"))?
            .to_string();
        let manifest_path_str = manifest_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid manifest path"))?
            .to_string();

        let session = crate::db::JobResumeSession {
            id: 1,
            job_id: 1,
            strategy: "segment".to_string(),
            plan_hash: "hash".to_string(),
            mtime_hash: "mtime".to_string(),
            temp_dir: temp_dir_str,
            concat_manifest_path: manifest_path_str,
            segment_length_secs: 10,
            status: "active".to_string(),
            created_at: chrono::Utc::now().to_string(),
            updated_at: chrono::Utc::now().to_string(),
        };

        let segment_path = temp_dir.join("00000.mkv");
        std::fs::write(&segment_path, b"dummy")?;

        let segments = vec![ResumeSegment {
            segment_index: 0,
            start_secs: 0.0,
            duration_secs: 10.0,
            temp_path: segment_path,
            status: "complete".to_string(),
            attempt_count: 1,
        }];

        // This will fail because FFmpeg isn't actually running and the segment is a dummy,
        // but we can verify the manifest content before it tries to run.
        let result = pipeline
            .concat_resume_segments(1, &session, &segments, None, &temp_output, "mkv")
            .await;
        assert!(result.is_err()); // Expected failure since dummy segment isn't a real MKV

        let manifest_content = std::fs::read_to_string(&manifest_path)?;
        assert!(manifest_content.contains("ffconcat version 1.0"));
        assert!(manifest_content.contains("file '"));

        // Test path escaping
        let path_with_quotes = temp_dir.join("it's a file.mkv");
        let escaped = escape_ffconcat_path(&path_with_quotes);
        assert!(escaped.contains("'\\''"));

        let _ = std::fs::remove_dir_all(temp_root);
        Ok(())
    }
}

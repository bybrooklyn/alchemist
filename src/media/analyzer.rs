use crate::error::{AlchemistError, Result};
use crate::media::pipeline::{
    AnalysisConfidence, AnalysisWarning, Analyzer as AnalyzerTrait, AnalyzerLabel, AnalyzerMetrics,
    AnalyzerReport, AudioStreamMetadata, DynamicRange, MediaAnalysis, MediaMetadata,
    SubtitleStreamMetadata, TranscodeDecision,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::UNIX_EPOCH;
use tokio::process::Command;
use tokio::sync::OnceCell;

const FFPROBE_TIMEOUT_SECS: u64 = 30;
const FFPROBE_ANALYZE_ARGS: &[&str] = &[
    "-v",
    "quiet",
    "-analyzeduration",
    "1M",
    "-probesize",
    "1M",
    "-print_format",
    "json",
    "-show_entries",
    "format=duration,size,bit_rate,format_name,format_long_name:stream=codec_type,codec_name,profile,pix_fmt,width,height,coded_width,coded_height,bit_rate,bits_per_raw_sample,channel_layout,channels,avg_frame_rate,r_frame_rate,nb_frames,duration,color_primaries,color_transfer,color_space,color_range,field_order:stream_disposition=default,forced,attached_pic:stream_side_data=side_data_type:stream_tags=language,title:chapter=id",
];
// v2: streams carry `profile` (needed to tell DTS-HD MA from DTS core).
// v3: metadata carries `video_end_gap_secs` (tail probe).
// v4: the gap is measured against the audio, not the container duration, and
//     metadata carries `video_end_secs` (P2-72).
// v5: metadata carries `video_stream_index`, the video stream the encode maps
//     (P2-57). Older entries would decode without it.
// v6: the dispositions are read, and a cover is never taken for the film (#20).
const ANALYZER_REPORT_CACHE_SCHEMA: &str = "analysis_report_v6";
static FFPROBE_VERSION_MARKER: OnceCell<String> = OnceCell::const_new();

async fn run_ffprobe(args: &[&str], path: &Path) -> Result<std::process::Output> {
    // kill_on_drop: dropping the `output()` future on timeout must take the
    // hung child with it, or every slow-mount hang leaks a process holding
    // the input file open (RG-22).
    match tokio::time::timeout(
        std::time::Duration::from_secs(FFPROBE_TIMEOUT_SECS),
        Command::new("ffprobe")
            .kill_on_drop(true)
            .args(args)
            .arg(path)
            .output(),
    )
    .await
    {
        Ok(Ok(output)) => {
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(AlchemistError::Analyzer(format!("ffprobe failed: {}", err)));
            }
            Ok(output)
        }
        Ok(Err(e)) => Err(AlchemistError::Analyzer(format!(
            "Failed to run ffprobe: {}",
            e
        ))),
        Err(_) => Err(AlchemistError::Analyzer(format!(
            "ffprobe timed out after {}s: {}",
            FFPROBE_TIMEOUT_SECS,
            path.display()
        ))),
    }
}

/// Tail windows (seconds before the container end) searched for the last
/// video packet, in order. Healthy files answer on the first one; only damaged
/// files pay for the wider reads.
const TAIL_PROBE_WINDOWS_SECS: &[f64] = &[120.0, 600.0, 1800.0];

#[derive(Debug, Clone, PartialEq)]
enum TailProbe {
    /// End of the last selected packet (seconds, container timeline) and the
    /// container start_time.
    Found { last_end: f64, start_time: f64 },
    /// The window held no packets of the selected streams.
    Empty,
}

/// Parse `ffprobe -show_entries packet=pts_time,dts_time,duration_time:format=start_time`
/// JSON. Returns `None` when the output is unusable.
fn parse_tail_probe(json: &[u8]) -> Option<TailProbe> {
    #[derive(Deserialize)]
    struct Probe {
        #[serde(default)]
        packets: Vec<Packet>,
        #[serde(default)]
        format: Option<Format>,
    }
    #[derive(Deserialize)]
    struct Packet {
        pts_time: Option<String>,
        dts_time: Option<String>,
        duration_time: Option<String>,
    }
    #[derive(Deserialize)]
    struct Format {
        start_time: Option<String>,
    }
    let probe: Probe = serde_json::from_slice(json).ok()?;
    let start_time = probe
        .format
        .and_then(|format| format.start_time)
        .and_then(|value| parse_f64(&value))
        .unwrap_or(0.0);
    let last_end = probe
        .packets
        .iter()
        .filter_map(|packet| {
            let ts = packet
                .pts_time
                .as_deref()
                .and_then(parse_f64)
                .or_else(|| packet.dts_time.as_deref().and_then(parse_f64))?;
            let duration = packet
                .duration_time
                .as_deref()
                .and_then(parse_f64)
                .filter(|value| *value > 0.0)
                .unwrap_or(0.0);
            Some(ts + duration)
        })
        .fold(None, |acc: Option<f64>, end| {
            Some(acc.map_or(end, |current| current.max(end)))
        });
    Some(match last_end {
        Some(last_end) => TailProbe::Found {
            last_end,
            start_time,
        },
        None => TailProbe::Empty,
    })
}

/// Seconds by which the audio runs past the end of the video. Never negative.
fn video_end_gap(audio_end: f64, video_end: f64) -> f64 {
    (audio_end - video_end).max(0.0)
}

/// What the tail probe learned about the end of the video stream. Both
/// fields are `None` when the probe failed or was inconclusive.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct VideoEnd {
    /// Seconds by which the audio runs past the last video packet; 0 when
    /// the video ends last or there is no audio.
    gap_secs: Option<f64>,
    /// End of the last video packet, in seconds from the start of the file.
    end_secs: Option<f64>,
}

/// Combines the last video packet's end (container timeline) with the audio
/// probe read from that point on. `audio` is `None` when that probe failed:
/// the gap is then unknown, and an unknown gap never skips.
fn video_end_from_probes(video_end: f64, start_time: f64, audio: Option<TailProbe>) -> VideoEnd {
    let gap_secs = match audio {
        Some(TailProbe::Found { last_end, .. }) => Some(video_end_gap(last_end, video_end)),
        // No audio packet from the last video packet on: the audio ended
        // first, or there is none.
        Some(TailProbe::Empty) => Some(0.0),
        None => None,
    };
    VideoEnd {
        gap_secs,
        end_secs: Some(video_end - start_time),
    }
}

/// Reads the packets of `streams` (an ffprobe stream specifier) from
/// `from_secs` on the container timeline to the end of the file.
async fn tail_probe_window(
    path: &Path,
    streams: &str,
    from_secs: f64,
) -> Result<Option<TailProbe>> {
    let interval = format!("{from_secs:.3}%");
    let output = run_ffprobe(
        &[
            "-v",
            "error",
            "-select_streams",
            streams,
            "-read_intervals",
            &interval,
            "-print_format",
            "json",
            "-show_entries",
            "packet=pts_time,dts_time,duration_time:format=start_time",
        ],
        path,
    )
    .await?;
    Ok(parse_tail_probe(&output.stdout))
}

/// Measure where the video stream ends and how far the audio runs past it.
///
/// The container duration is not the reference: in Matroska it covers every
/// track, so a subtitle cue that outlasts the video (or one with a bogus
/// 2^32 ms duration) made healthy files look truncated (P2-72). The case this
/// check exists for is video that stops while the audio carries on.
///
/// Reads only the tail of the file: the video in widening windows before the
/// container end (`V`, which leaves out cover art), then the audio from the
/// last video packet on, which for a healthy file is at most one GOP. Any
/// failure yields unknown values (never a skip).
async fn probe_video_end(path: &Path, container_duration: f64) -> VideoEnd {
    let mut last_video = None;
    for &window in TAIL_PROBE_WINDOWS_SECS {
        let from = (container_duration - window).max(0.0);
        match tail_probe_window(path, "V", from).await {
            Ok(Some(TailProbe::Found {
                last_end,
                start_time,
            })) => {
                last_video = Some((last_end, start_time));
                break;
            }
            Ok(Some(TailProbe::Empty)) => {
                if from <= 0.0 {
                    // Whole file scanned: the video stream has no packets.
                    return VideoEnd {
                        gap_secs: Some(container_duration),
                        end_secs: None,
                    };
                }
            }
            Ok(None) | Err(_) => {
                tracing::warn!(
                    path = %path.display(),
                    "Tail probe failed; video end gap unknown"
                );
                return VideoEnd::default();
            }
        }
    }
    let Some((video_end, start_time)) = last_video else {
        // No video within the widest window: cannot tell a damaged file from
        // a seek that landed nowhere, so treat as unknown.
        tracing::warn!(
            path = %path.display(),
            "No video packets in the widest tail window; video end gap unknown"
        );
        return VideoEnd::default();
    };
    let audio = match tail_probe_window(path, "a", video_end).await {
        Ok(Some(probe)) => Some(probe),
        Ok(None) | Err(_) => {
            tracing::warn!(
                path = %path.display(),
                "Audio tail probe failed; video end gap unknown"
            );
            None
        }
    };
    video_end_from_probes(video_end, start_time, audio)
}

#[derive(Debug, Clone)]
struct ProbeCacheKey {
    input_path: String,
    mtime_ns: i64,
    size_bytes: i64,
    probe_version: String,
    file_id: Option<String>,
}

async fn ffprobe_version_marker() -> String {
    FFPROBE_VERSION_MARKER
        .get_or_init(|| async {
            match Command::new("ffprobe").arg("-version").output().await {
                Ok(output) if output.status.success() => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    stdout
                        .lines()
                        .next()
                        .map(|line| line.trim().to_string())
                        .filter(|line| !line.is_empty())
                        .map(|line| format!("{line}|{ANALYZER_REPORT_CACHE_SCHEMA}"))
                        .unwrap_or_else(|| {
                            format!("ffprobe:unknown|{ANALYZER_REPORT_CACHE_SCHEMA}")
                        })
                }
                _ => format!("ffprobe:unknown|{ANALYZER_REPORT_CACHE_SCHEMA}"),
            }
        })
        .await
        .clone()
}

fn file_mtime_ns(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .and_then(|duration| i64::try_from(duration.as_nanos()).ok())
        .unwrap_or(0)
}

fn file_size_i64(metadata: &std::fs::Metadata) -> i64 {
    i64::try_from(metadata.len()).unwrap_or(i64::MAX)
}

/// Resolve the container size for `MediaMetadata`: the probe value when it
/// parses, otherwise the filesystem size (ffprobe reports `"N/A"` for
/// inputs it cannot size — mapping that to 0 bytes skipped files as "too
/// small", P2-55). Falls back to 0 only when both are unavailable.
fn probe_size_or_fs_size(probe_size: &str, fs_size_bytes: Option<i64>) -> u64 {
    probe_size
        .parse()
        .ok()
        .or_else(|| fs_size_bytes.and_then(|size| u64::try_from(size).ok()))
        .unwrap_or(0)
}

/// Optional secondary identity hint for the probe cache (PERF-3).
/// Unix: device + inode (`MetadataExt::dev()` + `ino()`) — the inode number
/// alone is only unique within a single filesystem, so a mount/snapshot swap
/// could reuse it; pairing it with the device id gives the full POSIX file
/// identity. Windows: not exposed by stdlib without extra ffi work, so we
/// return `None` and rely on (path, size, mtime) alone. Returning `None`
/// always degrades gracefully.
fn file_id_marker(metadata: &std::fs::Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("dev:{}:ino:{}", metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FfprobeMetadata {
    pub streams: Vec<Stream>,
    pub format: Format,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Chapter {
    pub id: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Stream {
    /// ffprobe omits this entirely for streams it cannot name a codec for —
    /// the common case is a font/attachment stream embedded in an MKV
    /// (codec_type "attachment", e.g. a `font.ttf` with mimetype
    /// "application/x-truetype-font"). Treat `None` as an unknown codec:
    /// deterministically not lossless, not burnable, not heavy.
    pub codec_name: Option<String>,
    pub codec_type: String,
    #[serde(default)]
    pub profile: Option<String>,
    pub pix_fmt: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub coded_width: Option<u32>,
    pub coded_height: Option<u32>,
    pub bit_rate: Option<String>,
    pub bits_per_raw_sample: Option<String>,
    pub channel_layout: Option<String>,
    pub channels: Option<u32>,
    pub avg_frame_rate: Option<String>,
    pub r_frame_rate: Option<String>,
    pub nb_frames: Option<String>,
    pub duration: Option<String>,
    pub disposition: Option<Disposition>,
    pub tags: Option<Tags>,
    pub color_primaries: Option<String>,
    pub color_transfer: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub field_order: Option<String>,
    #[serde(default)]
    pub side_data_list: Vec<SideData>,
}

impl Stream {
    /// The stream's codec name, or `"unknown"` when ffprobe omitted it.
    /// `"unknown"` never matches a recognized codec name, so every
    /// codec-name comparison downstream treats it as safe/inert by
    /// construction (not lossless, not burnable, not heavy).
    fn codec_name_or_unknown(&self) -> &str {
        self.codec_name.as_deref().unwrap_or("unknown")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SideData {
    pub side_data_type: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Disposition {
    pub default: Option<i32>,
    pub forced: Option<i32>,
    /// Cover art embedded as a video stream (P2-57). Must never be selected
    /// as the feature video: it would pass the "No video stream found" gate
    /// for audio files and poison BPP/resolution verdicts.
    pub attached_pic: Option<i32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Tags {
    pub language: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Format {
    /// Probe-shape gaps degrade to warnings downstream, never to a
    /// whole-document deserialization failure (P2-56): ffprobe omits these
    /// fields for inputs it cannot fully describe, and every consumer
    /// already handles the missing case (`Missing*` warnings, fs-size
    /// fallback, `parse().is_err()` checks).
    #[serde(default)]
    pub format_name: String,
    pub format_long_name: Option<String>,
    #[serde(default)]
    pub duration: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub bit_rate: String,
}

pub struct FfmpegAnalyzer;

impl AnalyzerTrait for FfmpegAnalyzer {
    async fn analyze(&self, path: &Path) -> Result<MediaAnalysis> {
        let path = path.to_path_buf();

        let output = run_ffprobe(FFPROBE_ANALYZE_ARGS, &path).await?;

        // Truncated-video detection needs the container duration, which the
        // main probe already holds.
        let video_end = match serde_json::from_slice::<FfprobeMetadata>(&output.stdout)
            .ok()
            .and_then(|probe| parse_f64(&probe.format.duration))
        {
            Some(duration) if duration > 0.0 => probe_video_end(&path, duration).await,
            _ => VideoEnd::default(),
        };

        // Filesystem size as a fallback for the probe's `size` field, which
        // ffprobe reports as "N/A" for inputs it cannot size (P2-55). The
        // probe value stays authoritative when parseable.
        let fs_size_bytes = tokio::fs::metadata(&path)
            .await
            .ok()
            .map(|metadata| file_size_i64(&metadata));

        tokio::task::spawn_blocking(move || {
            let metadata: FfprobeMetadata =
                serde_json::from_slice(&output.stdout).map_err(|e| {
                    AlchemistError::Analyzer(format!("Failed to parse ffprobe JSON: {}", e))
                })?;

            let (video_stream_index, video_stream) = select_video_stream(&metadata.streams)
                .ok_or_else(|| AlchemistError::Analyzer("No video stream found".to_string()))?;

            let audio_stream = metadata.streams.iter().find(|s| s.codec_type == "audio");
            let audio_bitrate_bps = audio_stream
                .and_then(|stream| stream.bit_rate.as_deref())
                .and_then(parse_u64);
            let audio_is_heavy = audio_stream
                .map(Analyzer::should_transcode_audio)
                .unwrap_or(false);
            let subtitle_streams = metadata
                .streams
                .iter()
                .filter(|s| s.codec_type == "subtitle")
                .enumerate()
                .map(|(stream_index, stream)| SubtitleStreamMetadata {
                    stream_index,
                    codec_name: stream.codec_name_or_unknown().to_string(),
                    language: stream.tags.as_ref().and_then(|tags| tags.language.clone()),
                    title: stream.tags.as_ref().and_then(|tags| tags.title.clone()),
                    default: stream
                        .disposition
                        .as_ref()
                        .and_then(|disposition| disposition.default)
                        .unwrap_or(0)
                        == 1,
                    forced: stream
                        .disposition
                        .as_ref()
                        .and_then(|disposition| disposition.forced)
                        .unwrap_or(0)
                        == 1,
                    burnable: subtitle_codec_is_burnable(stream.codec_name_or_unknown()),
                })
                .collect::<Vec<_>>();
            let audio_streams = metadata
                .streams
                .iter()
                .filter(|s| s.codec_type == "audio")
                .enumerate()
                .map(|(stream_index, stream)| AudioStreamMetadata {
                    stream_index,
                    codec_name: stream.codec_name_or_unknown().to_string(),
                    profile: stream.profile.clone(),
                    channel_layout: stream.channel_layout.clone(),
                    language: stream.tags.as_ref().and_then(|tags| tags.language.clone()),
                    title: stream.tags.as_ref().and_then(|tags| tags.title.clone()),
                    channels: stream.channels,
                    default: stream
                        .disposition
                        .as_ref()
                        .and_then(|disposition| disposition.default)
                        .unwrap_or(0)
                        == 1,
                    forced: stream
                        .disposition
                        .as_ref()
                        .and_then(|disposition| disposition.forced)
                        .unwrap_or(0)
                        == 1,
                })
                .collect::<Vec<_>>();

            let color_transfer = video_stream.color_transfer.clone();
            let color_primaries = video_stream.color_primaries.clone();
            let dynamic_range =
                detect_dynamic_range(color_transfer.as_deref(), color_primaries.as_deref());

            let mut warnings = Vec::new();

            let fps_from_average_rate = video_stream
                .avg_frame_rate
                .as_deref()
                .and_then(Analyzer::parse_fps);
            let fps_from_frame_count =
                fps_from_frame_count(video_stream, parse_f64(&metadata.format.duration));
            let fps = selected_metadata_fps(video_stream, fps_from_frame_count);

            let duration_secs = parse_f64(&metadata.format.duration)
                .or_else(|| video_stream.duration.as_deref().and_then(parse_f64))
                .or_else(|| {
                    let frames = video_stream.nb_frames.as_deref().and_then(parse_f64)?;
                    if fps > 0.0 { Some(frames / fps) } else { None }
                })
                .unwrap_or(0.0);

            if video_stream.bit_rate.is_none() {
                warnings.push(AnalysisWarning::MissingVideoBitrate);
            }
            if metadata.format.bit_rate.parse::<u64>().is_err() {
                warnings.push(AnalysisWarning::MissingContainerBitrate);
            }
            if fps <= 0.0 {
                warnings.push(AnalysisWarning::MissingFps);
            }
            if duration_secs <= 0.0 {
                warnings.push(AnalysisWarning::MissingDuration);
            }
            if infer_bit_depth(video_stream).is_none() {
                warnings.push(AnalysisWarning::MissingBitDepth);
            }
            if video_stream
                .pix_fmt
                .as_deref()
                .is_some_and(|pix_fmt| bit_depth_from_pix_fmt(pix_fmt).is_none())
            {
                warnings.push(AnalysisWarning::UnrecognizedPixelFormat);
            }

            let confidence = if warnings.is_empty() {
                AnalysisConfidence::High
            } else if warnings.len() >= 3 {
                AnalysisConfidence::Low
            } else {
                AnalysisConfidence::Medium
            };

            let media_metadata = MediaMetadata {
                path: path.clone(),
                duration_secs,
                codec_name: video_stream.codec_name_or_unknown().to_string(),
                width: video_stream.width.or(video_stream.coded_width).unwrap_or(0),
                height: video_stream
                    .height
                    .or(video_stream.coded_height)
                    .unwrap_or(0),
                bit_depth: infer_bit_depth(video_stream),
                color_primaries,
                color_transfer,
                color_space: video_stream.color_space.clone(),
                color_range: video_stream.color_range.clone(),
                dynamic_range,
                size_bytes: probe_size_or_fs_size(&metadata.format.size, fs_size_bytes),
                video_bitrate_bps: video_stream.bit_rate.as_deref().and_then(parse_u64),
                container_bitrate_bps: parse_u64(&metadata.format.bit_rate),
                fps,
                container: metadata.format.format_name.clone(),
                audio_codec: audio_stream.map(|s| s.codec_name_or_unknown().to_string()),
                audio_bitrate_bps,
                audio_channels: audio_stream.and_then(|s| s.channels),
                audio_is_heavy,
                subtitle_streams,
                audio_streams,
                chapter_count: u32::try_from(metadata.chapters.len()).unwrap_or(u32::MAX),
                original_language: None,
                video_end_gap_secs: video_end.gap_secs,
                video_end_secs: video_end.end_secs,
                video_stream_index: Some(video_stream_index),
            };

            let analysis_report = build_analyzer_report(
                &media_metadata,
                &warnings,
                &metadata.streams,
                video_stream,
                fps_from_average_rate,
                fps_from_frame_count,
            );

            Ok(MediaAnalysis {
                metadata: media_metadata,
                warnings,
                confidence,
                analysis_report,
            })
        })
        .await
        .map_err(|e| AlchemistError::Analyzer(format!("spawn_blocking failed: {}", e)))?
    }
}

impl FfmpegAnalyzer {
    async fn probe_cache_key_for_path(path: &Path) -> Result<ProbeCacheKey> {
        let fs_metadata = tokio::fs::metadata(path).await.map_err(|err| {
            AlchemistError::Analyzer(format!(
                "Failed to stat input for probe cache key ({}): {}",
                path.display(),
                err
            ))
        })?;
        let probe_version = ffprobe_version_marker().await;
        Ok(ProbeCacheKey {
            input_path: path.to_string_lossy().to_string(),
            mtime_ns: file_mtime_ns(&fs_metadata),
            size_bytes: file_size_i64(&fs_metadata),
            probe_version,
            file_id: file_id_marker(&fs_metadata),
        })
    }

    pub async fn analyze_with_cache(
        &self,
        db: &crate::db::Db,
        path: &Path,
    ) -> Result<MediaAnalysis> {
        let cache_key = Self::probe_cache_key_for_path(path).await?;
        let cached_json = match db
            .get_media_probe_cache_with_file_id(
                &cache_key.input_path,
                cache_key.mtime_ns,
                cache_key.size_bytes,
                &cache_key.probe_version,
                cache_key.file_id.as_deref(),
            )
            .await
        {
            Ok(value) => value,
            Err(err) => {
                tracing::warn!(
                    input_path = %cache_key.input_path,
                    "Media probe cache lookup failed; reprobe fallback: {err}"
                );
                None
            }
        };

        if let Some(json) = cached_json {
            match serde_json::from_str::<MediaAnalysis>(&json) {
                Ok(analysis) => {
                    tracing::debug!(input_path = %cache_key.input_path, "Media probe cache hit");
                    return Ok(analysis);
                }
                Err(err) => {
                    tracing::warn!(
                        input_path = %cache_key.input_path,
                        "Media probe cache decode failed; reprobe fallback: {err}"
                    );
                }
            }
        }

        let analysis = self.analyze(path).await?;

        match serde_json::to_string(&analysis) {
            Ok(serialized) => {
                if let Err(err) = db
                    .upsert_media_probe_cache_with_file_id(
                        &cache_key.input_path,
                        cache_key.mtime_ns,
                        cache_key.size_bytes,
                        &cache_key.probe_version,
                        &serialized,
                        cache_key.file_id.as_deref(),
                    )
                    .await
                {
                    tracing::warn!(
                        input_path = %cache_key.input_path,
                        "Media probe cache write failed: {err}"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    input_path = %cache_key.input_path,
                    "Media probe cache serialization failed: {err}"
                );
            }
        }

        Ok(analysis)
    }
}

pub struct Analyzer;

/// Stream counts and duration of a media file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamCounts {
    pub video: usize,
    pub audio: usize,
    pub subtitle: usize,
    pub duration_secs: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputProbe {
    pub codec_name: String,
    pub stream_encoder_tag: Option<String>,
    pub format_encoder_tag: Option<String>,
}

impl Analyzer {
    /// Async version of probe that doesn't block the runtime
    pub async fn probe_async(path: &Path) -> Result<FfprobeMetadata> {
        let output = run_ffprobe(
            &[
                "-v",
                "error",
                "-analyzeduration",
                "1M",
                "-probesize",
                "1M",
                "-print_format",
                "json",
                "-show_entries",
                "format=duration,size,bit_rate,format_name,format_long_name:stream=codec_type,codec_name,pix_fmt,width,height,coded_width,coded_height,bit_rate,bits_per_raw_sample,channel_layout,channels,avg_frame_rate,r_frame_rate,nb_frames,duration,color_primaries,color_transfer,color_space,color_range,field_order:stream_disposition=default,forced,attached_pic:stream_side_data=side_data_type:stream_tags=language,title:chapter=id",
            ],
            path,
        )
        .await?;

        let metadata: FfprobeMetadata = serde_json::from_slice(&output.stdout).map_err(|e| {
            AlchemistError::Analyzer(format!("Failed to parse ffprobe JSON: {}", e))
        })?;

        Ok(metadata)
    }

    /// Counts the video, audio and subtitle streams in a file and reads its
    /// container duration. Used to check a finished output before its source
    /// is deleted.
    pub async fn probe_stream_counts(path: &Path) -> Result<StreamCounts> {
        #[derive(Deserialize)]
        struct CountProbe {
            #[serde(default)]
            streams: Vec<CountStream>,
            #[serde(default)]
            format: Option<CountFormat>,
        }
        #[derive(Deserialize)]
        struct CountStream {
            #[serde(default)]
            codec_type: Option<String>,
        }
        #[derive(Deserialize)]
        struct CountFormat {
            #[serde(default)]
            duration: Option<String>,
        }

        let output = run_ffprobe(
            &[
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_entries",
                "stream=codec_type:format=duration",
            ],
            path,
        )
        .await?;
        let parsed: CountProbe = serde_json::from_slice(&output.stdout).map_err(|e| {
            AlchemistError::Analyzer(format!("Failed to parse ffprobe JSON: {}", e))
        })?;
        let count = |kind: &str| {
            parsed
                .streams
                .iter()
                .filter(|stream| stream.codec_type.as_deref() == Some(kind))
                .count()
        };
        Ok(StreamCounts {
            video: count("video"),
            audio: count("audio"),
            subtitle: count("subtitle"),
            duration_secs: parsed
                .format
                .and_then(|format| format.duration)
                .and_then(|value| value.parse::<f64>().ok()),
        })
    }

    pub async fn probe_chapter_count(path: &Path) -> Result<u32> {
        #[derive(Deserialize)]
        struct ChapterProbe {
            #[serde(default)]
            chapters: Vec<Chapter>,
        }

        let output = run_ffprobe(
            &[
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_entries",
                "chapter=id",
            ],
            path,
        )
        .await?;

        let parsed: ChapterProbe = serde_json::from_slice(&output.stdout).map_err(|e| {
            AlchemistError::Analyzer(format!("Failed to parse ffprobe JSON: {}", e))
        })?;

        Ok(u32::try_from(parsed.chapters.len()).unwrap_or(u32::MAX))
    }

    pub async fn probe_video_codec(path: &Path) -> Result<String> {
        let output = run_ffprobe(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "default=nokey=1:noprint_wrappers=1",
            ],
            path,
        )
        .await?;

        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub async fn probe_output_details(path: &Path) -> Result<OutputProbe> {
        #[derive(Debug, Deserialize)]
        struct ProbeData {
            streams: Vec<ProbeStream>,
            #[serde(default)]
            format: ProbeFormat,
        }

        #[derive(Debug, Deserialize)]
        struct ProbeStream {
            codec_name: Option<String>,
            #[serde(default)]
            tags: ProbeTags,
        }

        #[derive(Debug, Default, Deserialize)]
        struct ProbeFormat {
            #[serde(default)]
            tags: ProbeTags,
        }

        #[derive(Debug, Default, Deserialize)]
        struct ProbeTags {
            encoder: Option<String>,
        }

        let output = run_ffprobe(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-print_format",
                "json",
                "-show_entries",
                "stream=codec_name:stream_tags=encoder:format_tags=encoder",
            ],
            path,
        )
        .await?;

        let parsed: ProbeData = serde_json::from_slice(&output.stdout).map_err(|e| {
            AlchemistError::Analyzer(format!("Failed to parse ffprobe JSON: {}", e))
        })?;
        let codec_name = parsed
            .streams
            .first()
            .and_then(|s| s.codec_name.clone())
            .unwrap_or_default();
        Ok(OutputProbe {
            codec_name,
            stream_encoder_tag: parsed.streams.first().and_then(|s| s.tags.encoder.clone()),
            format_encoder_tag: parsed.format.tags.encoder,
        })
    }

    // ... should_transcode adapted below ...

    pub fn should_transcode(
        _path: &Path,
        metadata: &MediaMetadata,
        config: &crate::config::Config,
    ) -> TranscodeDecision {
        // 1. Codec Check (skip if already AV1 + 10-bit)
        if metadata.codec_name == "av1" && metadata.bit_depth == Some(10) {
            return TranscodeDecision::Skip {
                reason: "Already AV1 10-bit".to_string(),
            };
        }

        // 2. Efficiency Rules (BPP)
        let bitrate = metadata.video_bitrate_bps;
        let width = metadata.width as f64;
        let height = metadata.height as f64;
        let fps = metadata.fps;

        let bitrate = match bitrate {
            Some(bitrate) if bitrate > 0 => bitrate as f64,
            _ => {
                return TranscodeDecision::Skip {
                    reason: "Incomplete metadata (bitrate/resolution)".to_string(),
                };
            }
        };

        if width == 0.0 || height == 0.0 || fps <= 0.0 {
            return TranscodeDecision::Skip {
                reason: "Incomplete metadata (bitrate/resolution)".to_string(),
            };
        }

        let bpp = bitrate / (width * height * fps);

        // Normalize BPP based on resolution (4K needs less BPP than 1080p for same quality)
        let res_correction = if width >= 3840.0 {
            0.6 // 4K
        } else if width >= 1920.0 {
            0.8 // 1080p
        } else {
            1.0 // 720p and below
        };
        let normalized_bpp = bpp * res_correction;

        // Heuristic: If BPP is already very low, don't murder it further.
        if normalized_bpp < config.transcode.min_bpp_threshold {
            return TranscodeDecision::Skip {
                reason: format!(
                    "BPP too low ({:.4} normalized < {:.2}), avoiding quality murder",
                    normalized_bpp, config.transcode.min_bpp_threshold
                ),
            };
        }

        // 4. Projected Size Logic
        let size_bytes = metadata.size_bytes;
        let min_size_bytes = config.transcode.min_file_size_mb * 1024 * 1024;
        if size_bytes < min_size_bytes {
            return TranscodeDecision::Skip {
                reason: format!(
                    "File too small ({}MB < {}MB) to justify transcode overhead",
                    size_bytes / 1024 / 1024,
                    config.transcode.min_file_size_mb
                ),
            };
        }

        TranscodeDecision::Transcode {
            reason: format!(
                "Ready for AV1 transcode (Current codec: {}, BPP: {:.4})",
                metadata.codec_name, bpp
            ),
        }
    }

    fn parse_fps(s: &str) -> Option<f64> {
        if s.contains('/') {
            let parts: Vec<&str> = s.split('/').collect();
            if parts.len() == 2 {
                let num: f64 = parts[0].parse().ok()?;
                let den: f64 = parts[1].parse().ok()?;
                if den == 0.0 {
                    return None;
                }
                return Some(num / den);
            }
        }
        s.parse().ok()
    }

    pub fn should_transcode_audio(stream: &Stream) -> bool {
        if stream.codec_type != "audio" {
            return false;
        }

        // Only transcode lossless or exotic heavy codecs.
        // Standard compressed codecs (eac3, ac3, dts) copy
        // fine into MKV regardless of bitrate — eac3 Atmos
        // at 768 kbps is normal and should not be transcoded.
        crate::media::pipeline::is_lossless_audio(
            stream.codec_name_or_unknown(),
            stream.profile.as_deref(),
        )
    }
}

fn parse_f64(s: &str) -> Option<f64> {
    s.parse().ok()
}

fn parse_u64(s: &str) -> Option<u64> {
    s.parse().ok()
}

fn subtitle_codec_is_burnable(codec_name: &str) -> bool {
    matches!(
        codec_name.to_ascii_lowercase().as_str(),
        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "text" | "mov_text" | "tx3g"
    )
}

fn infer_bit_depth(stream: &Stream) -> Option<u8> {
    if let Some(ref pix_fmt) = stream.pix_fmt
        && let Some(depth) = bit_depth_from_pix_fmt(pix_fmt)
    {
        return Some(depth);
    }

    stream
        .bits_per_raw_sample
        .as_deref()
        .and_then(|s| s.parse().ok())
}

fn bit_depth_from_pix_fmt(pix_fmt: &str) -> Option<u8> {
    let fmt = pix_fmt.to_ascii_lowercase();
    let depth_candidates: [(u8, &[&str]); 6] = [
        (
            16u8,
            &[
                "p16", "p016", "16le", "16be", "48le", "48be", "64le", "64be",
            ],
        ),
        (14u8, &["p14", "p014", "14le", "14be"]),
        (12u8, &["p12", "p012", "12le", "12be"]),
        (10u8, &["p10", "p010", "10le", "10be"]),
        (9u8, &["p09", "p9", "9le", "9be"]),
        (8u8, &["p08", "p8", "8le", "8be"]),
    ];

    for (depth, patterns) in depth_candidates.iter() {
        if patterns.iter().any(|pattern| fmt.contains(pattern)) {
            return Some(*depth);
        }
    }

    // Base 8-bit families carry no numeric depth designator (P2-54).
    // Exact match only: substring matching here would misread e.g.
    // `rgb48le` (16-bit) via a stray `8le`.
    const EIGHT_BIT_FAMILIES: &[&str] = &[
        "yuv420p", "yuvj420p", "yuv422p", "yuvj422p", "yuv444p", "yuvj444p", "yuv410p", "yuv411p",
        "yuv440p", "nv12", "nv21", "nv16", "nv24", "gray", "gray8", "pal8", "rgb24", "bgr24",
    ];
    if EIGHT_BIT_FAMILIES.contains(&fmt.as_str()) {
        return Some(8);
    }

    None
}

fn detect_dynamic_range(
    color_transfer: Option<&str>,
    color_primaries: Option<&str>,
) -> DynamicRange {
    match color_transfer {
        Some("smpte2084") => DynamicRange::Hdr10,
        Some("arib-std-b67") => DynamicRange::Hlg,
        Some(_) => DynamicRange::Sdr,
        None => {
            if matches!(color_primaries, Some("bt2020")) {
                DynamicRange::Unknown
            } else {
                DynamicRange::Sdr
            }
        }
    }
}

// Density labels are factual buckets for later UI/intelligence evidence.
// They are intentionally not transcode/skip policy thresholds.
const HIGH_NORMALIZED_BPP_THRESHOLD: f64 = 0.12;
const LOW_NORMALIZED_BPP_THRESHOLD: f64 = 0.03;
// Container bitrate within 8% of video bitrate usually means little mux overhead.
const REMUX_LIKE_CONTAINER_OVERHEAD_RATIO: f64 = 1.08;

fn build_analyzer_report(
    metadata: &MediaMetadata,
    warnings: &[AnalysisWarning],
    streams: &[Stream],
    video_stream: &Stream,
    fps_from_average_rate: Option<f64>,
    fps_from_frame_count: Option<f64>,
) -> AnalyzerReport {
    let mut labels = Vec::new();
    let estimated_container_bitrate_bps = estimated_container_bitrate_bps(metadata);
    let raw_bpp = bpp(
        metadata.video_bitrate_bps,
        metadata.width,
        metadata.height,
        metadata.fps,
    );
    let normalized_bpp = raw_bpp.map(|value| normalize_bpp(value, metadata.width));
    let report_audio_bitrate_bps = total_audio_bitrate_bps(streams).or(metadata.audio_bitrate_bps);
    let audio_bitrate_share = match (report_audio_bitrate_bps, estimated_container_bitrate_bps) {
        (Some(audio), Some(total)) if total > 0 => {
            Some((audio as f64 / total as f64).clamp(0.0, 1.0))
        }
        _ => None,
    };

    if normalized_bpp.is_some_and(|value| value >= HIGH_NORMALIZED_BPP_THRESHOLD) {
        push_label(&mut labels, AnalyzerLabel::HighBppDensity);
    }
    if normalized_bpp.is_some_and(|value| value <= LOW_NORMALIZED_BPP_THRESHOLD) {
        push_label(&mut labels, AnalyzerLabel::LowBppDensity);
    }
    if remux_like_density(metadata.video_bitrate_bps, estimated_container_bitrate_bps) {
        push_label(&mut labels, AnalyzerLabel::RemuxLikeDensity);
    }
    if metadata.audio_is_heavy
        || streams
            .iter()
            .filter(|stream| stream.codec_type == "audio")
            .any(Analyzer::should_transcode_audio)
    {
        push_label(&mut labels, AnalyzerLabel::HeavyAudio);
    }
    if metadata
        .audio_codec
        .as_deref()
        .is_some_and(audio_codec_is_lossless)
        || streams
            .iter()
            .filter(|stream| stream.codec_type == "audio")
            .any(|stream| audio_codec_is_lossless(stream.codec_name_or_unknown()))
    {
        push_label(&mut labels, AnalyzerLabel::LosslessAudio);
    }

    let image_subtitle_count = metadata
        .subtitle_streams
        .iter()
        .filter(|stream| subtitle_codec_is_image(&stream.codec_name))
        .count() as u32;
    let text_subtitle_count = metadata
        .subtitle_streams
        .iter()
        .filter(|stream| subtitle_codec_is_text(&stream.codec_name))
        .count() as u32;
    if image_subtitle_count > 0 {
        push_label(&mut labels, AnalyzerLabel::ImageSubtitle);
    }
    if metadata
        .subtitle_streams
        .iter()
        .any(|stream| subtitle_codec_is_styled(&stream.codec_name))
    {
        push_label(&mut labels, AnalyzerLabel::StyledSubtitle);
    }

    let hdr_metadata_present = metadata.dynamic_range.is_hdr();
    let has_bt2020_metadata = metadata
        .color_primaries
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("bt2020"));
    let has_missing_color_transfer = metadata.color_transfer.is_none();
    if hdr_metadata_present {
        push_label(&mut labels, AnalyzerLabel::HdrMetadata);
    }
    if has_bt2020_metadata && has_missing_color_transfer {
        push_label(&mut labels, AnalyzerLabel::Bt2020WithoutTransfer);
    }
    if has_dolby_vision_metadata(video_stream) {
        push_label(&mut labels, AnalyzerLabel::DolbyVisionMetadata);
    }
    if video_stream
        .field_order
        .as_deref()
        .is_some_and(field_order_is_interlaced)
    {
        push_label(&mut labels, AnalyzerLabel::InterlacedMetadata);
    }
    if variable_frame_rate_hint(fps_from_average_rate, fps_from_frame_count) {
        push_label(&mut labels, AnalyzerLabel::VariableFrameRateHint);
    }

    for warning in warnings {
        push_label(&mut labels, warning_label(warning));
    }

    AnalyzerReport {
        labels,
        metrics: AnalyzerMetrics {
            raw_bpp,
            normalized_bpp,
            estimated_container_bitrate_bps,
            audio_bitrate_share,
            video_stream_count: Some(
                streams.iter().filter(|s| s.codec_type == "video").count() as u32
            ),
            audio_stream_count: Some(
                streams.iter().filter(|s| s.codec_type == "audio").count() as u32
            ),
            subtitle_stream_count: Some(metadata.subtitle_streams.len() as u32),
            image_subtitle_count: Some(image_subtitle_count),
            text_subtitle_count: Some(text_subtitle_count),
            hdr_metadata_present: Some(hdr_metadata_present),
            has_bt2020_metadata: Some(has_bt2020_metadata),
            has_missing_color_transfer: Some(has_missing_color_transfer),
            fps_from_average_rate,
            fps_from_frame_count,
        },
    }
}

fn push_label(labels: &mut Vec<AnalyzerLabel>, label: AnalyzerLabel) {
    if !labels.contains(&label) {
        labels.push(label);
    }
}

fn estimated_container_bitrate_bps(metadata: &MediaMetadata) -> Option<u64> {
    metadata.container_bitrate_bps.or_else(|| {
        if metadata.duration_secs > 0.0 && metadata.size_bytes > 0 {
            Some(((metadata.size_bytes as f64 * 8.0) / metadata.duration_secs).round() as u64)
        } else {
            None
        }
    })
}

fn selected_metadata_fps(video_stream: &Stream, fps_from_frame_count: Option<f64>) -> f64 {
    video_stream
        .avg_frame_rate
        .as_deref()
        .or(video_stream.r_frame_rate.as_deref())
        .and_then(Analyzer::parse_fps)
        .or(fps_from_frame_count)
        .unwrap_or(0.0)
}

fn fps_from_frame_count(video_stream: &Stream, format_duration: Option<f64>) -> Option<f64> {
    let stream_duration = video_stream.duration.as_deref().and_then(parse_f64);
    let duration = stream_duration.or(format_duration);
    let frames = video_stream.nb_frames.as_deref().and_then(parse_f64);
    match (frames, duration) {
        (Some(frames), Some(duration)) if duration > 0.0 => Some(frames / duration),
        _ => None,
    }
}

fn bpp(video_bitrate_bps: Option<u64>, width: u32, height: u32, fps: f64) -> Option<f64> {
    let bitrate = video_bitrate_bps?;
    if bitrate == 0 || width == 0 || height == 0 || fps <= 0.0 {
        return None;
    }
    Some(bitrate as f64 / (width as f64 * height as f64 * fps))
}

fn total_audio_bitrate_bps(streams: &[Stream]) -> Option<u64> {
    let total = streams
        .iter()
        .filter(|stream| stream.codec_type == "audio")
        .filter_map(|stream| stream.bit_rate.as_deref().and_then(parse_u64))
        .sum::<u64>();
    (total > 0).then_some(total)
}

fn normalize_bpp(raw_bpp: f64, width: u32) -> f64 {
    let correction = if width >= 3840 {
        0.6
    } else if width >= 1920 {
        0.8
    } else {
        1.0
    };
    raw_bpp * correction
}

fn remux_like_density(video_bitrate_bps: Option<u64>, container_bitrate_bps: Option<u64>) -> bool {
    match (video_bitrate_bps, container_bitrate_bps) {
        (Some(video), Some(container)) if video > 0 && container >= video => {
            (container as f64 / video as f64) <= REMUX_LIKE_CONTAINER_OVERHEAD_RATIO
        }
        _ => false,
    }
}

fn audio_codec_is_lossless(codec_name: &str) -> bool {
    matches!(
        codec_name.to_ascii_lowercase().as_str(),
        "truehd" | "mlp" | "flac" | "alac" | "pcm_s24le" | "pcm_s16le" | "pcm_s32le" | "pcm_f32le"
    )
}

fn subtitle_codec_is_image(codec_name: &str) -> bool {
    matches!(
        codec_name.to_ascii_lowercase().as_str(),
        "hdmv_pgs_subtitle" | "pgs" | "dvd_subtitle" | "dvb_subtitle" | "xsub"
    )
}

fn subtitle_codec_is_text(codec_name: &str) -> bool {
    subtitle_codec_is_burnable(codec_name)
}

fn subtitle_codec_is_styled(codec_name: &str) -> bool {
    matches!(codec_name.to_ascii_lowercase().as_str(), "ass" | "ssa")
}

fn has_dolby_vision_metadata(stream: &Stream) -> bool {
    stream.side_data_list.iter().any(|side_data| {
        side_data.side_data_type.as_deref().is_some_and(|value| {
            value.to_ascii_lowercase().contains("dovi")
                || value.to_ascii_lowercase().contains("dolby vision")
        })
    })
}

fn field_order_is_interlaced(field_order: &str) -> bool {
    matches!(
        field_order.to_ascii_lowercase().as_str(),
        "tt" | "bb" | "tb" | "bt" | "interlaced" | "tff" | "bff"
    )
}

fn variable_frame_rate_hint(
    fps_from_average_rate: Option<f64>,
    fps_from_frame_count: Option<f64>,
) -> bool {
    match (fps_from_average_rate, fps_from_frame_count) {
        (Some(avg), Some(counted)) if avg > 0.0 && counted > 0.0 => {
            ((avg - counted).abs() / avg.max(counted)) > 0.01
        }
        _ => false,
    }
}

fn warning_label(warning: &AnalysisWarning) -> AnalyzerLabel {
    match warning {
        AnalysisWarning::MissingVideoBitrate => AnalyzerLabel::MissingVideoBitrate,
        AnalysisWarning::MissingContainerBitrate => AnalyzerLabel::MissingContainerBitrate,
        AnalysisWarning::MissingDuration => AnalyzerLabel::MissingDuration,
        AnalysisWarning::MissingFps => AnalyzerLabel::MissingFps,
        AnalysisWarning::MissingBitDepth => AnalyzerLabel::MissingBitDepth,
        AnalysisWarning::UnrecognizedPixelFormat => AnalyzerLabel::UnrecognizedPixelFormat,
    }
}

/// Codecs that covers are stored in. Motion JPEG is a video too, for example
/// from a camera, so a track like this is the film when there is no other.
fn is_picture_codec(codec: &str) -> bool {
    matches!(codec, "mjpeg" | "png" | "webp" | "bmp" | "gif" | "tiff")
}

/// Picks the feature video: default-flagged first, then the largest picture,
/// never cover art. Returns it with its position among the file's video
/// streams, cover art included, which is the `N` of FFmpeg's `0:v:N`. The
/// encode maps that stream, so it transcodes the stream analyzed here (P2-57).
fn select_video_stream(streams: &[Stream]) -> Option<(usize, &Stream)> {
    let mut best: Option<(usize, &Stream)> = None;
    let mut best_rank = (false, false, 0u64);

    for (video_index, stream) in streams
        .iter()
        .filter(|s| s.codec_type == "video")
        .enumerate()
    {
        // Embedded cover art is a video stream but never the feature (P2-57).
        if stream
            .disposition
            .as_ref()
            .and_then(|d| d.attached_pic)
            .unwrap_or(0)
            == 1
        {
            continue;
        }
        let is_default = stream
            .disposition
            .as_ref()
            .and_then(|d| d.default)
            .unwrap_or(0)
            == 1;
        let width = stream.width.or(stream.coded_width).unwrap_or(0) as u64;
        let height = stream.height.or(stream.coded_height).unwrap_or(0) as u64;
        let pixels = width.saturating_mul(height);

        // A cover can also be an ordinary track that is not marked as one, and
        // even the default one. So anything else goes before a picture.
        let is_film = !is_picture_codec(stream.codec_name.as_deref().unwrap_or_default());
        let rank = (is_film, is_default, pixels);

        if best.is_none() || rank > best_rank {
            best = Some((video_index, stream));
            best_rank = rank;
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn stream(codec_type: &str, codec_name: &str) -> Stream {
        Stream {
            codec_name: Some(codec_name.to_string()),
            codec_type: codec_type.to_string(),
            profile: None,
            pix_fmt: None,
            width: None,
            height: None,
            coded_width: None,
            coded_height: None,
            bit_rate: None,
            bits_per_raw_sample: None,
            channel_layout: None,
            channels: None,
            avg_frame_rate: None,
            r_frame_rate: None,
            nb_frames: None,
            duration: None,
            disposition: None,
            tags: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            field_order: None,
            side_data_list: Vec::new(),
        }
    }

    fn metadata() -> MediaMetadata {
        MediaMetadata {
            path: PathBuf::from("/media/test.mkv"),
            duration_secs: 100.0,
            codec_name: "h264".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: Some(8),
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            size_bytes: 100_000_000,
            video_bitrate_bps: Some(8_000_000),
            container_bitrate_bps: Some(8_400_000),
            fps: 24.0,
            container: "matroska".to_string(),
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
        }
    }

    #[test]
    fn tail_probe_parses_last_video_packet_end() {
        let json = br#"{"packets":[
            {"pts_time":"1670.0","dts_time":"1669.9","duration_time":"0.041"},
            {"pts_time":"1672.700","dts_time":"1672.6","duration_time":"0.041"},
            {"pts_time":"1672.6","dts_time":"1672.5","duration_time":"0.041"}],
            "format":{"start_time":"0.000000"}}"#;
        let parsed = parse_tail_probe(json);
        let Some(TailProbe::Found {
            last_end,
            start_time,
        }) = parsed
        else {
            panic!("expected Found, got {parsed:?}");
        };
        assert!((last_end - 1672.741).abs() < 1e-9);
        assert_eq!(start_time, 0.0);
        // Audio carrying on to 1810.8 s: the truncated-video case.
        let gap = video_end_gap(1810.8, last_end);
        assert!((gap - 138.059).abs() < 1e-6);
    }

    #[test]
    fn tail_probe_empty_window_is_empty() {
        let json = br#"{"packets":[],"format":{"start_time":"0.0"}}"#;
        assert_eq!(parse_tail_probe(json), Some(TailProbe::Empty));
        assert_eq!(parse_tail_probe(b"{}"), Some(TailProbe::Empty));
    }

    #[test]
    fn tail_probe_garbage_is_unknown() {
        assert_eq!(parse_tail_probe(b"not json"), None);
    }

    #[test]
    fn tail_probe_handles_missing_fields_and_start_offset() {
        let json = br#"{"packets":[{"dts_time":"101.5"},{"pts_time":"N/A","dts_time":"N/A"}],
            "format":{"start_time":"1.4"}}"#;
        let Some(TailProbe::Found {
            last_end,
            start_time,
        }) = parse_tail_probe(json)
        else {
            panic!("expected Found");
        };
        assert_eq!(last_end, 101.5);
        assert_eq!(start_time, 1.4);
        // Healthy ts file: the audio ends with the video. The video end is
        // reported from the start of the file.
        let end = video_end_from_probes(
            last_end,
            start_time,
            Some(TailProbe::Found {
                last_end: 101.5,
                start_time,
            }),
        );
        assert_eq!(end.gap_secs, Some(0.0));
        let end_secs = end.end_secs.unwrap_or_default();
        assert!((end_secs - 100.1).abs() < 1e-9, "{end:?}");
        // Never negative.
        assert_eq!(video_end_gap(50.0, 101.5), 0.0);
    }

    #[test]
    fn video_end_gap_is_measured_against_the_audio() {
        // Video and audio end together; whatever stretches the container (a
        // subtitle cue, a 2^32 ms DVD subtitle duration) is not looked at.
        let audio_with_video = Some(TailProbe::Found {
            last_end: 20.0,
            start_time: 0.0,
        });
        assert_eq!(
            video_end_from_probes(20.0, 0.0, audio_with_video),
            VideoEnd {
                gap_secs: Some(0.0),
                end_secs: Some(20.0),
            }
        );
        // Audio a little past the video, within the limit.
        let end = video_end_from_probes(
            20.0,
            0.0,
            Some(TailProbe::Found {
                last_end: 21.5,
                start_time: 0.0,
            }),
        );
        assert_eq!(end.gap_secs, Some(1.5));
        // Video stops at 10 s, audio carries on to 20 s.
        let end = video_end_from_probes(
            10.0,
            0.0,
            Some(TailProbe::Found {
                last_end: 20.0,
                start_time: 0.0,
            }),
        );
        assert_eq!(end.gap_secs, Some(10.0));
        assert_eq!(end.end_secs, Some(10.0));
        // No audio after the last video packet (audio ended first, or there
        // is none): no gap.
        assert_eq!(
            video_end_from_probes(20.0, 0.0, Some(TailProbe::Empty)).gap_secs,
            Some(0.0)
        );
        // The audio probe failed: the gap is unknown, the video end is not.
        assert_eq!(
            video_end_from_probes(20.0, 0.0, None),
            VideoEnd {
                gap_secs: None,
                end_secs: Some(20.0),
            }
        );
    }

    #[test]
    fn legacy_metadata_without_gap_deserializes() -> serde_json::Result<()> {
        let mut value = serde_json::to_value(metadata())?;
        if let Some(object) = value.as_object_mut() {
            object.remove("video_end_gap_secs");
            object.remove("video_end_secs");
            object.remove("video_stream_index");
        }
        let parsed: MediaMetadata = serde_json::from_value(value)?;
        assert_eq!(parsed.video_end_gap_secs, None);
        assert_eq!(parsed.video_end_secs, None);
        assert_eq!(parsed.video_stream_index, None);
        Ok(())
    }

    #[test]
    fn test_parse_fps() {
        assert_eq!(Analyzer::parse_fps("24/1"), Some(24.0));
        assert_eq!(Analyzer::parse_fps("23.976"), Some(23.976));
        assert_eq!(Analyzer::parse_fps("60000/1001"), Some(60000.0 / 1001.0));
        assert_eq!(Analyzer::parse_fps("invalid"), None);
        assert_eq!(Analyzer::parse_fps("24/0"), None);
    }

    #[test]
    fn test_should_transcode_audio() {
        let heavy = Stream {
            codec_name: Some("truehd".into()),
            codec_type: "audio".into(),
            profile: None,
            pix_fmt: None,
            width: None,
            height: None,
            coded_width: None,
            coded_height: None,
            bit_rate: None,
            bits_per_raw_sample: None,
            channel_layout: None,
            channels: None,
            avg_frame_rate: None,
            r_frame_rate: None,
            nb_frames: None,
            duration: None,
            disposition: None,
            tags: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            field_order: None,
            side_data_list: Vec::new(),
        };
        assert!(Analyzer::should_transcode_audio(&heavy));

        let standard = Stream {
            codec_name: Some("ac3".into()),
            codec_type: "audio".into(),
            profile: None,
            pix_fmt: None,
            width: None,
            height: None,
            coded_width: None,
            coded_height: None,
            bit_rate: Some("384000".into()),
            bits_per_raw_sample: None,
            channel_layout: None,
            channels: None,
            avg_frame_rate: None,
            r_frame_rate: None,
            nb_frames: None,
            duration: None,
            disposition: None,
            tags: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            field_order: None,
            side_data_list: Vec::new(),
        };
        assert!(!Analyzer::should_transcode_audio(&standard));

        let atmos_eac3 = Stream {
            codec_name: Some("eac3".into()),
            codec_type: "audio".into(),
            profile: None,
            pix_fmt: None,
            width: None,
            height: None,
            coded_width: None,
            coded_height: None,
            bit_rate: Some("768000".into()),
            bits_per_raw_sample: None,
            channel_layout: None,
            channels: None,
            avg_frame_rate: None,
            r_frame_rate: None,
            nb_frames: None,
            duration: None,
            disposition: None,
            tags: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            field_order: None,
            side_data_list: Vec::new(),
        };
        assert!(!Analyzer::should_transcode_audio(&atmos_eac3));

        let lossless_pcm = Stream {
            codec_name: Some("pcm_s32le".into()),
            codec_type: "audio".into(),
            profile: None,
            pix_fmt: None,
            width: None,
            height: None,
            coded_width: None,
            coded_height: None,
            bit_rate: Some("2000000".into()),
            bits_per_raw_sample: None,
            channel_layout: None,
            channels: None,
            avg_frame_rate: None,
            r_frame_rate: None,
            nb_frames: None,
            duration: None,
            disposition: None,
            tags: None,
            color_primaries: None,
            color_transfer: None,
            color_space: None,
            color_range: None,
            field_order: None,
            side_data_list: Vec::new(),
        };
        assert!(Analyzer::should_transcode_audio(&lossless_pcm));
    }

    #[test]
    fn analyzer_report_labels_high_bpp_and_bitrate_fallback() {
        let mut metadata = metadata();
        metadata.container_bitrate_bps = None;
        metadata.video_bitrate_bps = Some(20_000_000);
        let streams = vec![stream("video", "h264")];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert!(report.labels.contains(&AnalyzerLabel::HighBppDensity));
        assert_eq!(
            report.metrics.estimated_container_bitrate_bps,
            Some(8_000_000)
        );
        assert!(report.metrics.normalized_bpp.is_some());
    }

    #[test]
    fn analyzer_report_labels_low_bpp_and_remux_like_density() {
        let mut metadata = metadata();
        metadata.video_bitrate_bps = Some(1_000_000);
        metadata.container_bitrate_bps = Some(1_050_000);
        let streams = vec![stream("video", "h264")];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert!(report.labels.contains(&AnalyzerLabel::LowBppDensity));
        assert!(report.labels.contains(&AnalyzerLabel::RemuxLikeDensity));
    }

    #[test]
    fn analyzer_report_omits_density_labels_without_video_bitrate() {
        let mut metadata = metadata();
        metadata.video_bitrate_bps = None;
        metadata.container_bitrate_bps = None;
        let streams = vec![stream("video", "h264")];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert_eq!(
            report.metrics.estimated_container_bitrate_bps,
            Some(8_000_000)
        );
        assert!(report.metrics.raw_bpp.is_none());
        assert!(!report.labels.contains(&AnalyzerLabel::HighBppDensity));
        assert!(!report.labels.contains(&AnalyzerLabel::LowBppDensity));
    }

    #[test]
    fn metadata_fps_preserves_legacy_rate_selection() {
        let mut video = stream("video", "h264");
        video.avg_frame_rate = Some("0/0".to_string());
        video.r_frame_rate = Some("24/1".to_string());
        video.nb_frames = Some("240".to_string());
        video.duration = Some("10".to_string());

        assert_eq!(fps_from_frame_count(&video, None), Some(24.0));
        assert_eq!(selected_metadata_fps(&video, Some(24.0)), 24.0);
        assert_eq!(selected_metadata_fps(&video, None), 0.0);
    }

    #[test]
    fn analyzer_report_labels_audio_and_subtitle_facts() {
        let mut metadata = metadata();
        metadata.audio_codec = Some("flac".to_string());
        metadata.audio_is_heavy = true;
        metadata.subtitle_streams = vec![
            SubtitleStreamMetadata {
                stream_index: 2,
                codec_name: "hdmv_pgs_subtitle".to_string(),
                language: Some("eng".to_string()),
                title: None,
                default: false,
                forced: false,
                burnable: false,
            },
            SubtitleStreamMetadata {
                stream_index: 3,
                codec_name: "ass".to_string(),
                language: Some("eng".to_string()),
                title: Some("Signs".to_string()),
                default: false,
                forced: true,
                burnable: true,
            },
        ];
        let streams = vec![stream("video", "h264")];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert!(report.labels.contains(&AnalyzerLabel::HeavyAudio));
        assert!(report.labels.contains(&AnalyzerLabel::LosslessAudio));
        assert!(report.labels.contains(&AnalyzerLabel::ImageSubtitle));
        assert!(report.labels.contains(&AnalyzerLabel::StyledSubtitle));
        assert_eq!(report.metrics.image_subtitle_count, Some(1));
        assert_eq!(report.metrics.text_subtitle_count, Some(1));
    }

    #[test]
    fn analyzer_report_labels_hdr_structure_and_warning_facts() {
        let mut metadata = metadata();
        metadata.dynamic_range = DynamicRange::Hdr10;
        metadata.color_primaries = Some("bt2020".to_string());
        metadata.color_transfer = None;
        let mut video = stream("video", "hevc");
        video.field_order = Some("tt".to_string());
        video.side_data_list = vec![SideData {
            side_data_type: Some("DOVI configuration record".to_string()),
        }];
        let warnings = vec![
            AnalysisWarning::MissingVideoBitrate,
            AnalysisWarning::MissingContainerBitrate,
            AnalysisWarning::MissingDuration,
            AnalysisWarning::MissingFps,
            AnalysisWarning::MissingBitDepth,
            AnalysisWarning::UnrecognizedPixelFormat,
        ];
        let streams = vec![video];
        let report = build_analyzer_report(
            &metadata,
            &warnings,
            &streams,
            &streams[0],
            Some(24.0),
            Some(23.0),
        );

        assert!(report.labels.contains(&AnalyzerLabel::HdrMetadata));
        assert!(report.labels.contains(&AnalyzerLabel::DolbyVisionMetadata));
        assert!(report.labels.contains(&AnalyzerLabel::InterlacedMetadata));
        assert!(
            report
                .labels
                .contains(&AnalyzerLabel::Bt2020WithoutTransfer)
        );
        assert!(
            report
                .labels
                .contains(&AnalyzerLabel::VariableFrameRateHint)
        );
        assert!(report.labels.contains(&AnalyzerLabel::MissingVideoBitrate));
        assert!(
            report
                .labels
                .contains(&AnalyzerLabel::MissingContainerBitrate)
        );
        assert!(report.labels.contains(&AnalyzerLabel::MissingDuration));
        assert!(report.labels.contains(&AnalyzerLabel::MissingFps));
        assert!(report.labels.contains(&AnalyzerLabel::MissingBitDepth));
        assert!(
            report
                .labels
                .contains(&AnalyzerLabel::UnrecognizedPixelFormat)
        );
    }

    #[test]
    fn analyzer_report_metrics_count_streams_and_audio_share() {
        let mut metadata = metadata();
        metadata.container_bitrate_bps = Some(10_000_000);
        metadata.audio_bitrate_bps = Some(192_000);
        metadata.subtitle_streams = vec![SubtitleStreamMetadata {
            stream_index: 2,
            codec_name: "subrip".to_string(),
            language: Some("eng".to_string()),
            title: None,
            default: true,
            forced: false,
            burnable: true,
        }];
        let mut first_audio = stream("audio", "aac");
        first_audio.bit_rate = Some("2000000".to_string());
        let mut second_audio = stream("audio", "ac3");
        second_audio.bit_rate = Some("1000000".to_string());
        let streams = vec![
            stream("video", "h264"),
            first_audio,
            second_audio,
            stream("subtitle", "subrip"),
        ];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert_eq!(report.metrics.video_stream_count, Some(1));
        assert_eq!(report.metrics.audio_stream_count, Some(2));
        assert_eq!(report.metrics.subtitle_stream_count, Some(1));
        assert_eq!(report.metrics.audio_bitrate_share, Some(0.3));
    }

    #[test]
    fn analyzer_report_labels_secondary_heavy_and_lossless_audio() {
        let mut metadata = metadata();
        metadata.audio_codec = Some("aac".to_string());
        metadata.audio_is_heavy = false;
        let mut lossless_audio = stream("audio", "truehd");
        lossless_audio.channel_layout = Some("7.1".to_string());
        let streams = vec![
            stream("video", "h264"),
            stream("audio", "aac"),
            lossless_audio,
        ];
        let report = build_analyzer_report(
            &metadata,
            &[],
            &streams,
            &streams[0],
            Some(24.0),
            Some(24.0),
        );

        assert!(report.labels.contains(&AnalyzerLabel::HeavyAudio));
        assert!(report.labels.contains(&AnalyzerLabel::LosslessAudio));
    }

    #[test]
    fn legacy_media_analysis_json_defaults_report() {
        let json = r#"{
            "metadata": {
                "path": "/media/test.mkv",
                "duration_secs": 60.0,
                "codec_name": "h264",
                "width": 1920,
                "height": 1080,
                "bit_depth": 8,
                "color_primaries": null,
                "color_transfer": null,
                "color_space": null,
                "color_range": null,
                "size_bytes": 1000000,
                "video_bitrate_bps": 4000000,
                "container_bitrate_bps": 4200000,
                "fps": 24.0,
                "container": "matroska",
                "audio_codec": null,
                "audio_bitrate_bps": null,
                "audio_channels": null,
                "audio_is_heavy": false,
                "subtitle_streams": [],
                "audio_streams": [],
                "dynamic_range": "sdr"
            },
            "warnings": [],
            "confidence": "high"
        }"#;

        let analysis: MediaAnalysis = match serde_json::from_str(json) {
            Ok(analysis) => analysis,
            Err(err) => panic!("legacy analysis json failed to decode: {err}"),
        };
        assert!(analysis.analysis_report.labels.is_empty());
        assert_eq!(analysis.analysis_report.metrics, AnalyzerMetrics::default());
        assert_eq!(analysis.metadata.chapter_count, 0);
    }

    #[test]
    fn ffprobe_metadata_counts_chapters_when_present() {
        let json = r#"{
            "streams": [],
            "format": {
                "format_name": "matroska",
                "format_long_name": "Matroska",
                "duration": "60.0",
                "size": "1000",
                "bit_rate": "1000"
            },
            "chapters": [{ "id": 0 }, { "id": 1 }]
        }"#;

        let metadata: FfprobeMetadata = match serde_json::from_str(json) {
            Ok(metadata) => metadata,
            Err(err) => panic!("ffprobe metadata json failed to decode: {err}"),
        };
        assert_eq!(metadata.chapters.len(), 2);
    }

    #[test]
    fn ffprobe_metadata_parses_stream_with_missing_codec_name() {
        // ffprobe omits codec_name entirely for streams it cannot name a
        // codec for — the common real-world case is a font attachment
        // embedded in an MKV. Before Stream::codec_name became
        // Option<String>, this whole probe document was rejected with
        // "missing field codec_name", excluding the file from the library.
        let json = r#"{
            "streams": [
                {
                    "codec_type": "video",
                    "codec_name": "h264",
                    "width": 1920,
                    "height": 1080
                },
                {
                    "codec_type": "audio",
                    "codec_name": "aac",
                    "channels": 2
                },
                {
                    "codec_type": "attachment",
                    "tags": {
                        "filename": "font.ttf",
                        "mimetype": "application/x-truetype-font"
                    }
                }
            ],
            "format": {
                "format_name": "matroska,webm",
                "duration": "60.0",
                "size": "1000000",
                "bit_rate": "1000000"
            }
        }"#;

        let metadata: FfprobeMetadata = match serde_json::from_str(json) {
            Ok(metadata) => metadata,
            Err(err) => panic!("ffprobe metadata with attachment stream failed to decode: {err}"),
        };

        assert_eq!(metadata.streams.len(), 3);
        let attachment = &metadata.streams[2];
        assert_eq!(attachment.codec_type, "attachment");
        assert_eq!(attachment.codec_name, None);

        // A missing codec name must behave as a safe, deterministic unknown
        // codec rather than panicking anywhere downstream.
        assert_eq!(attachment.codec_name_or_unknown(), "unknown");
        assert!(!Analyzer::should_transcode_audio(attachment));
        assert!(!audio_codec_is_lossless(attachment.codec_name_or_unknown()));
        assert!(!subtitle_codec_is_burnable(
            attachment.codec_name_or_unknown()
        ));

        let video_stream = match select_video_stream(&metadata.streams) {
            Some((_, stream)) => stream,
            None => panic!("video stream should still be selected"),
        };
        assert_eq!(video_stream.codec_name.as_deref(), Some("h264"));
    }

    #[test]
    fn partial_analysis_report_json_defaults_nested_fields() {
        let report: AnalyzerReport = match serde_json::from_str(r#"{"labels":["heavy_audio"]}"#) {
            Ok(report) => report,
            Err(err) => panic!("partial analyzer report json failed to decode: {err}"),
        };
        assert_eq!(report.labels, vec![AnalyzerLabel::HeavyAudio]);
        assert_eq!(report.metrics, AnalyzerMetrics::default());

        let serialized = match serde_json::to_string(&AnalyzerReport::default()) {
            Ok(value) => value,
            Err(err) => panic!("default analyzer report failed to encode: {err}"),
        };
        assert_eq!(serialized, "{}");
    }

    #[test]
    fn bit_depth_recognizes_base_8_bit_families() {
        // P2-54: the most common pixel formats carry no numeric depth
        // marker and must still resolve to 8 rather than unknown.
        for pix_fmt in [
            "yuv420p", "yuvj420p", "yuv422p", "yuv444p", "yuv410p", "nv12", "nv21", "gray",
            "rgb24", "bgr24", "YUV420P",
        ] {
            assert_eq!(
                bit_depth_from_pix_fmt(pix_fmt),
                Some(8),
                "{pix_fmt} must resolve to 8-bit"
            );
        }
        assert_eq!(bit_depth_from_pix_fmt("yuv420p10le"), Some(10));
        assert_eq!(bit_depth_from_pix_fmt("yuv444p12le"), Some(12));
        // rgb48le is 16-bit per channel: the 48-bit markers must win over
        // the stray "8le" (P2-54 secondary misclassification).
        assert_eq!(bit_depth_from_pix_fmt("rgb48le"), Some(16));
        assert_eq!(bit_depth_from_pix_fmt("not-a-format"), None);
    }

    #[test]
    fn probe_size_falls_back_to_filesystem_size() {
        // P2-55: ffprobe "N/A" must not become a 0-byte verdict.
        assert_eq!(probe_size_or_fs_size("1000000", Some(999)), 1_000_000);
        assert_eq!(probe_size_or_fs_size("N/A", Some(12345)), 12345);
        assert_eq!(probe_size_or_fs_size("", None), 0);
    }

    /// The stream list has to come from ffprobe itself: it left out the
    /// dispositions, and a poster larger than the film was taken for it.
    #[tokio::test]
    async fn a_poster_larger_than_the_film_is_not_the_film() -> anyhow::Result<()> {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            return Ok(());
        }
        let file = std::env::temp_dir().join(format!("poster_{}.mp4", rand::random::<u64>()));
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=24:duration=2",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=red:size=400x600:rate=1:duration=1",
            ])
            .args(["-map", "0:v", "-map", "1:v"])
            .args(["-c:v:0", "libx264", "-c:v:1", "mjpeg"])
            .args(["-disposition:v:0", "default"])
            .args(["-disposition:v:1", "attached_pic"])
            .arg(&file)
            .status()?;
        assert!(status.success());
        let metadata = FfmpegAnalyzer.analyze(&file).await?.metadata;
        assert_eq!(metadata.codec_name, "h264");
        assert_eq!(metadata.video_stream_index, Some(0));

        let streams = Analyzer::probe_async(&file).await?.streams;
        let posters = streams
            .iter()
            .filter_map(|stream| stream.disposition.as_ref())
            .filter(|disposition| disposition.attached_pic == Some(1))
            .count();
        assert_eq!(posters, 1);
        let _ = std::fs::remove_file(file);
        Ok(())
    }

    #[test]
    fn select_video_stream_ignores_attached_pictures() {
        // P2-57: an mjpeg cover must not pass the video gate for an
        // otherwise audio-only file, nor shadow a real video stream.
        let mut cover = stream("video", "mjpeg");
        cover.width = Some(500);
        cover.height = Some(500);
        cover.disposition = Some(Disposition {
            default: Some(1),
            forced: None,
            attached_pic: Some(1),
        });
        let mut feature = stream("video", "h264");
        feature.width = Some(1920);
        feature.height = Some(1080);

        let streams = vec![cover, feature];
        let selected = select_video_stream(&streams);
        // Index 1: the cover still counts as video stream 0 for `0:v:N`.
        assert_eq!(
            selected.map(|(index, s)| (index, s.codec_name.as_deref())),
            Some((1, Some("h264")))
        );

        let audio_only = vec![stream("audio", "mp3")];
        assert!(select_video_stream(&audio_only).is_none());
    }

    /// Some films hold their cover as an ordinary video track, without the mark
    /// for covers and sometimes as the default one.
    #[test]
    fn a_cover_stored_as_a_video_track_is_not_the_film() {
        let track = |codec: &str, width, height, default| {
            let mut track = stream("video", codec);
            track.width = Some(width);
            track.height = Some(height);
            track.disposition = Some(Disposition {
                default: Some(default),
                forced: None,
                attached_pic: Some(0),
            });
            track
        };
        let chosen = |streams: &[Stream]| select_video_stream(streams).map(|(index, _)| index);
        for picture in ["mjpeg", "png", "webp", "bmp"] {
            let cover = || track(picture, 3000, 3000, 1);
            let film = || track("hevc", 1920, 1080, 0);
            assert_eq!(chosen(&[cover(), film()]), Some(1), "{picture}");
            assert_eq!(chosen(&[film(), cover()]), Some(0), "{picture}");
        }
        // A camera that records Motion JPEG is still a video.
        assert_eq!(chosen(&[track("mjpeg", 640, 480, 0)]), Some(0));
    }

    #[test]
    fn ffprobe_format_tolerates_missing_fields() {
        // P2-56: shape gaps degrade, they must not fail the whole document.
        let metadata: FfprobeMetadata = match serde_json::from_str(
            r#"{
                "streams": [{"codec_type": "video", "codec_name": "h264"}],
                "format": {"format_name": "matroska,webm"}
            }"#,
        ) {
            Ok(metadata) => metadata,
            Err(err) => panic!("sparse probe document failed to decode: {err}"),
        };
        assert_eq!(metadata.format.duration, "");
        assert_eq!(metadata.format.size, "");
        assert_eq!(metadata.format.bit_rate, "");
    }
}

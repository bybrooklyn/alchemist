//! Dry-run planning: what Alchemist would do with each file, track by track,
//! without queueing or encoding anything. Shared by `alchemist plan` and the
//! MCP plan tool.

use crate::config::Config;
use crate::db::Db;
use crate::error::{AlchemistError, Result};
use crate::media::analyzer::FfmpegAnalyzer;
use crate::media::pipeline::{
    AudioCodec, AudioStreamMetadata, AudioStreamPlan, AudioTrackAction, FilterStep, MediaMetadata,
    Planner, RateControl, SubtitleStreamMetadata, SubtitleStreamPlan, TranscodeDecision,
    TranscodePlan,
};
use crate::media::planner::BasicPlanner;
use crate::system::hardware::HardwareInfo;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;

/// The planned outcome for one file. The first ten fields are the long-standing
/// `alchemist plan --json` shape; the track lists are filled for files that
/// would be transcoded or remuxed.
#[derive(Debug, Clone, Serialize)]
pub struct PlanPreview {
    pub input_path: String,
    pub output_path: Option<String>,
    pub profile: Option<String>,
    /// `transcode`, `remux`, `skip` or `error`.
    pub decision: String,
    pub reason: String,
    pub encoder: Option<String>,
    pub backend: Option<String>,
    pub rate_control: Option<String>,
    pub fallback: Option<String>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<TrackPreview>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtitle_tracks: Vec<TrackPreview>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<FilterStep>,
}

/// What happens to one source track.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TrackPreview {
    /// Index among the source's tracks of this kind (`0:a:N`, `0:s:N`).
    pub index: usize,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    /// `copy`, `drop`, `transcode:<codec>:<kbps>k`, `convert:srt`, `burn`, or
    /// `sidecar:<path>`.
    pub action: String,
}

/// Files found under the requested paths and the previews for (at most
/// `max_files` of) them.
#[derive(Debug, Clone, Serialize)]
pub struct PlanPreviewSet {
    pub files_found: usize,
    pub truncated: bool,
    pub items: Vec<PlanPreview>,
}

impl PlanPreview {
    fn without_plan(input_path: String, output_path: Option<String>) -> Self {
        Self {
            input_path,
            output_path,
            profile: None,
            decision: "skip".to_string(),
            reason: String::new(),
            encoder: None,
            backend: None,
            rate_control: None,
            fallback: None,
            error: None,
            audio_tracks: Vec::new(),
            subtitle_tracks: Vec::new(),
            filters: Vec::new(),
        }
    }

    fn failed(
        input_path: String,
        output_path: Option<String>,
        profile: Option<String>,
        reason: &str,
        error: String,
    ) -> Self {
        Self {
            profile,
            decision: "error".to_string(),
            reason: reason.to_string(),
            error: Some(error),
            ..Self::without_plan(input_path, output_path)
        }
    }
}

/// Plans every media file under `paths` (files or folders) the way the queue
/// would, without enqueueing. `max_files` caps how many are analyzed.
pub async fn preview_paths(
    db: &Db,
    config: Arc<Config>,
    hw_info: Option<HardwareInfo>,
    paths: Vec<PathBuf>,
    max_files: Option<usize>,
) -> Result<PlanPreviewSet> {
    let mut files =
        tokio::task::spawn_blocking(move || crate::media::scanner::Scanner::new().scan(paths))
            .await
            .map_err(|err| AlchemistError::Unknown(format!("scan task failed: {err}")))?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let files_found = files.len();
    let truncated = max_files.is_some_and(|max| files_found > max);
    if let Some(max) = max_files {
        files.truncate(max);
    }

    let file_settings = match db.get_file_settings().await {
        Ok(settings) => settings,
        Err(err) => {
            tracing::error!("Failed to fetch file settings, using defaults: {}", err);
            crate::media::pipeline::default_file_settings()
        }
    };
    let planner = BasicPlanner::new(config, hw_info);
    let analyzer = FfmpegAnalyzer;

    let mut items = Vec::with_capacity(files.len());
    for discovered in files {
        let input_path = discovered.path.clone();
        let input = input_path.display().to_string();

        if let Some(reason) =
            crate::media::pipeline::skip_reason_for_discovered_path(db, &input_path, &file_settings)
                .await?
        {
            items.push(PlanPreview {
                reason: reason.to_string(),
                ..PlanPreview::without_plan(input, None)
            });
            continue;
        }

        let output_path =
            file_settings.output_path_for_source(&input_path, discovered.source_root.as_deref());
        let output = Some(output_path.display().to_string());
        if output_path.exists() && !file_settings.should_replace_existing_output() {
            items.push(PlanPreview {
                reason: "output exists and replace strategy is keep".to_string(),
                ..PlanPreview::without_plan(input, output)
            });
            continue;
        }

        let analysis = match analyzer.analyze_with_cache(db, &input_path).await {
            Ok(analysis) => analysis,
            Err(err) => {
                items.push(PlanPreview::failed(
                    input,
                    output,
                    None,
                    "analysis failed",
                    err.to_string(),
                ));
                continue;
            }
        };

        let profile = match db.get_profile_for_path(&input_path.to_string_lossy()).await {
            Ok(profile) => profile,
            Err(err) => {
                items.push(PlanPreview::failed(
                    input,
                    output,
                    None,
                    "profile resolution failed",
                    err.to_string(),
                ));
                continue;
            }
        };
        let profile_name = profile.as_ref().map(|profile| profile.name.clone());

        let plan = match planner
            .plan(&analysis, &output_path, profile.as_ref())
            .await
        {
            Ok(plan) => plan,
            Err(err) => {
                items.push(PlanPreview::failed(
                    input,
                    output,
                    profile_name,
                    "planning failed",
                    err.to_string(),
                ));
                continue;
            }
        };

        items.push(preview_from_plan(
            input,
            output,
            profile_name,
            &analysis.metadata,
            &plan,
        ));
    }

    Ok(PlanPreviewSet {
        files_found,
        truncated,
        items,
    })
}

fn preview_from_plan(
    input_path: String,
    output_path: Option<String>,
    profile: Option<String>,
    metadata: &MediaMetadata,
    plan: &TranscodePlan,
) -> PlanPreview {
    let (decision, reason, planned) = match &plan.decision {
        TranscodeDecision::Skip { reason } => ("skip", reason.clone(), false),
        TranscodeDecision::Remux { reason } => ("remux", reason.clone(), true),
        TranscodeDecision::Transcode { reason } => ("transcode", reason.clone(), true),
    };
    PlanPreview {
        input_path,
        output_path,
        profile,
        decision: decision.to_string(),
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
        audio_tracks: if planned {
            audio_track_previews(&metadata.audio_streams, plan)
        } else {
            Vec::new()
        },
        subtitle_tracks: if planned {
            subtitle_track_previews(&metadata.subtitle_streams, plan)
        } else {
            Vec::new()
        },
        filters: if planned {
            plan.filters.clone()
        } else {
            Vec::new()
        },
    }
}

pub fn format_rate_control(rate_control: &RateControl) -> String {
    match rate_control {
        RateControl::Crf { value } => format!("crf:{value}"),
        RateControl::Cq { value } => format!("cq:{value}"),
        RateControl::QsvQuality { value } => format!("qsv_quality:{value}"),
        RateControl::Bitrate { kbps } => format!("bitrate:{kbps}k"),
    }
}

fn audio_codec_name(codec: AudioCodec) -> &'static str {
    match codec {
        AudioCodec::Aac => "aac",
        AudioCodec::Opus => "opus",
        AudioCodec::Mp3 => "mp3",
    }
}

fn audio_track_previews(
    streams: &[AudioStreamMetadata],
    plan: &TranscodePlan,
) -> Vec<TrackPreview> {
    streams
        .iter()
        .map(|stream| {
            let action = match &plan.audio {
                AudioStreamPlan::Drop => "drop".to_string(),
                AudioStreamPlan::PerTrack { tracks } => tracks
                    .iter()
                    .find(|track| track.source_index == stream.stream_index)
                    .map_or_else(
                        || "drop".to_string(),
                        |track| match &track.action {
                            AudioTrackAction::Copy => "copy".to_string(),
                            AudioTrackAction::Transcode {
                                codec,
                                bitrate_kbps,
                            } => format!("transcode:{}:{bitrate_kbps}k", audio_codec_name(*codec)),
                        },
                    ),
                AudioStreamPlan::Copy | AudioStreamPlan::Transcode { .. } => {
                    let kept = plan
                        .audio_stream_indices
                        .as_ref()
                        .is_none_or(|indices| indices.contains(&stream.stream_index));
                    match (&plan.audio, kept) {
                        (_, false) => "drop".to_string(),
                        (
                            AudioStreamPlan::Transcode {
                                codec,
                                bitrate_kbps,
                                ..
                            },
                            true,
                        ) => format!("transcode:{}:{bitrate_kbps}k", audio_codec_name(*codec)),
                        _ => "copy".to_string(),
                    }
                }
            };
            TrackPreview {
                index: stream.stream_index,
                codec: stream.codec_name.clone(),
                language: stream.language.clone(),
                title: stream.title.clone(),
                action,
            }
        })
        .collect()
}

fn subtitle_track_previews(
    streams: &[SubtitleStreamMetadata],
    plan: &TranscodePlan,
) -> Vec<TrackPreview> {
    let quicktime_output = matches!(
        plan.container.to_ascii_lowercase().as_str(),
        "mp4" | "m4v" | "mov"
    );
    let copy_action = |stream: &SubtitleStreamMetadata| {
        let mov_text = matches!(
            stream.codec_name.to_ascii_lowercase().as_str(),
            "mov_text" | "tx3g"
        );
        if mov_text && !quicktime_output {
            "convert:srt".to_string()
        } else {
            "copy".to_string()
        }
    };
    streams
        .iter()
        .map(|stream| {
            let index = stream.stream_index;
            let action = match &plan.subtitles {
                SubtitleStreamPlan::CopyAllCompatible => copy_action(stream),
                SubtitleStreamPlan::CopySelected { indices } if indices.contains(&index) => {
                    copy_action(stream)
                }
                SubtitleStreamPlan::Burn { stream_index } if *stream_index == index => {
                    "burn".to_string()
                }
                SubtitleStreamPlan::Extract {
                    outputs,
                    keep_indices,
                } => match outputs.iter().find(|output| output.stream_index == index) {
                    Some(output) => format!("sidecar:{}", output.final_path.display()),
                    None if keep_indices.contains(&index) => copy_action(stream),
                    None => "drop".to_string(),
                },
                SubtitleStreamPlan::CopySelected { .. }
                | SubtitleStreamPlan::Burn { .. }
                | SubtitleStreamPlan::Drop => "drop".to_string(),
            };
            TrackPreview {
                index,
                codec: stream.codec_name.clone(),
                language: stream.language.clone(),
                title: stream.title.clone(),
                action,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::pipeline::{AudioTrackPlan, SidecarOutputPlan};

    fn subtitle(index: usize, codec: &str) -> SubtitleStreamMetadata {
        SubtitleStreamMetadata {
            stream_index: index,
            codec_name: codec.to_string(),
            language: Some("eng".to_string()),
            title: None,
            default: false,
            forced: false,
            burnable: false,
        }
    }

    fn audio(index: usize, codec: &str) -> AudioStreamMetadata {
        AudioStreamMetadata {
            stream_index: index,
            codec_name: codec.to_string(),
            profile: None,
            channel_layout: None,
            language: Some("eng".to_string()),
            title: None,
            channels: Some(6),
            default: index == 0,
            forced: false,
        }
    }

    fn actions(previews: &[TrackPreview]) -> Vec<&str> {
        previews
            .iter()
            .map(|preview| preview.action.as_str())
            .collect()
    }

    fn plan_with(subtitles: SubtitleStreamPlan, container: &str) -> TranscodePlan {
        TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: None,
            container: container.to_string(),
            requested_codec: crate::config::OutputCodec::Av1,
            output_codec: Some(crate::config::OutputCodec::Av1),
            encoder: None,
            backend: None,
            rate_control: None,
            encoder_preset: None,
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles,
            filters: Vec::new(),
            allow_fallback: true,
            fallback: None,
        }
    }

    #[test]
    fn subtitle_actions_follow_each_plan_shape() {
        let streams = vec![
            subtitle(0, "subrip"),
            subtitle(1, "dvd_subtitle"),
            subtitle(2, "mov_text"),
        ];
        let copy_all = plan_with(SubtitleStreamPlan::CopyAllCompatible, "mkv");
        assert_eq!(
            actions(&subtitle_track_previews(&streams, &copy_all)),
            ["copy", "copy", "convert:srt"]
        );

        let selected = plan_with(SubtitleStreamPlan::CopySelected { indices: vec![1] }, "mkv");
        assert_eq!(
            actions(&subtitle_track_previews(&streams, &selected)),
            ["drop", "copy", "drop"]
        );

        let extract = plan_with(
            SubtitleStreamPlan::Extract {
                outputs: vec![SidecarOutputPlan {
                    stream_index: 0,
                    codec: "srt".to_string(),
                    final_path: PathBuf::from("/out/movie.eng.srt"),
                    temp_path: PathBuf::from("/out/movie.eng.srt.alchemist-part"),
                }],
                keep_indices: vec![1, 2],
            },
            "mkv",
        );
        assert_eq!(
            actions(&subtitle_track_previews(&streams, &extract)),
            ["sidecar:/out/movie.eng.srt", "copy", "convert:srt"]
        );

        let burn = plan_with(SubtitleStreamPlan::Burn { stream_index: 0 }, "mkv");
        assert_eq!(
            actions(&subtitle_track_previews(&streams, &burn)),
            ["burn", "drop", "drop"]
        );

        let mp4 = plan_with(SubtitleStreamPlan::CopyAllCompatible, "mp4");
        assert_eq!(
            actions(&subtitle_track_previews(&streams[2..], &mp4)),
            ["copy"]
        );
    }

    #[test]
    fn audio_actions_cover_selection_and_per_track_plans() {
        let streams = vec![audio(0, "truehd"), audio(1, "ac3"), audio(2, "aac")];

        let mut plan = plan_with(SubtitleStreamPlan::Drop, "mkv");
        plan.audio = AudioStreamPlan::PerTrack {
            tracks: vec![
                AudioTrackPlan {
                    source_index: 0,
                    action: AudioTrackAction::Transcode {
                        codec: AudioCodec::Opus,
                        bitrate_kbps: 256,
                    },
                },
                AudioTrackPlan {
                    source_index: 1,
                    action: AudioTrackAction::Copy,
                },
            ],
        };
        assert_eq!(
            actions(&audio_track_previews(&streams, &plan)),
            ["transcode:opus:256k", "copy", "drop"]
        );

        plan.audio = AudioStreamPlan::Copy;
        plan.audio_stream_indices = Some(vec![2]);
        assert_eq!(
            actions(&audio_track_previews(&streams, &plan)),
            ["drop", "drop", "copy"]
        );

        plan.audio = AudioStreamPlan::Drop;
        assert_eq!(
            actions(&audio_track_previews(&streams, &plan)),
            ["drop", "drop", "drop"]
        );
    }
}

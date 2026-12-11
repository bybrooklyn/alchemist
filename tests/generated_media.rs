use alchemist::config::{Config, HdrMode, OutputCodec, SubtitleMode};
use alchemist::db::{Db, JobState};
use alchemist::media::analyzer::FfmpegAnalyzer;
use alchemist::media::pipeline::{Analyzer as _, Pipeline};
use alchemist::orchestrator::Transcoder;
use alchemist::system::hardware::{HardwareInfo, HardwareState, Vendor};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::{RwLock, broadcast};

#[derive(Clone)]
struct SubtitleInputSpec {
    text: String,
    language: &'static str,
    default: bool,
    forced: bool,
}

fn ffmpeg_ready() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
        && Command::new("ffprobe")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
}

fn ffmpeg_filter_available(filter_name: &str) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-filters"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).contains(filter_name))
        .unwrap_or(false)
}

fn temp_root(prefix: &str) -> Result<PathBuf> {
    let mut path = std::env::temp_dir();
    path.push(format!("{prefix}_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

fn cleanup_root(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

fn run_cmd(program: &str, args: &[String]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("failed to run {program}"))?;
    if !output.status.success() {
        bail!(
            "{} failed: {}",
            program,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn write_srt(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, format!("1\n00:00:00,000 --> 00:00:01,500\n{text}\n"))?;
    Ok(())
}

fn generate_subtitled_input(output: &Path, subtitles: &[SubtitleInputSpec]) -> Result<()> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "color=c=black:s=160x90:d=2".to_string(),
    ];

    for (index, subtitle) in subtitles.iter().enumerate() {
        let subtitle_path = output
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(format!("subtitle-{index}.srt"));
        write_srt(&subtitle_path, &subtitle.text)?;
        args.push("-i".to_string());
        args.push(subtitle_path.display().to_string());
    }

    args.extend([
        "-map".to_string(),
        "0:v:0".to_string(),
        "-c:v".to_string(),
        "mpeg4".to_string(),
        "-t".to_string(),
        "2".to_string(),
    ]);

    for (index, subtitle) in subtitles.iter().enumerate() {
        args.push("-map".to_string());
        args.push(format!("{}:0", index + 1));
        args.push(format!("-metadata:s:{index}"));
        args.push(format!("language={}", subtitle.language));

        let disposition = match (subtitle.default, subtitle.forced) {
            (true, true) => Some("default+forced"),
            (true, false) => Some("default"),
            (false, true) => Some("forced"),
            (false, false) => None,
        };
        if let Some(disposition) = disposition {
            args.push(format!("-disposition:s:{index}"));
            args.push(disposition.to_string());
        }
    }

    if !subtitles.is_empty() {
        args.extend(["-c:s".to_string(), "srt".to_string()]);
    }

    args.push(output.display().to_string());
    run_cmd("ffmpeg", &args)
}

fn generate_hdr_input(output: &Path) -> Result<()> {
    let args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "testsrc2=size=160x90:rate=24:d=2".to_string(),
        "-vf".to_string(),
        "format=yuv420p10le".to_string(),
        "-c:v".to_string(),
        "libx265".to_string(),
        "-x265-params".to_string(),
        "log-level=error".to_string(),
        "-color_primaries".to_string(),
        "bt2020".to_string(),
        "-color_trc".to_string(),
        "smpte2084".to_string(),
        "-colorspace".to_string(),
        "bt2020nc".to_string(),
        "-t".to_string(),
        "2".to_string(),
        output.display().to_string(),
    ];
    run_cmd("ffmpeg", &args)
}

fn generate_heavy_audio_input(output: &Path) -> Result<()> {
    let args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "color=c=black:s=160x90:d=2".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        "sine=frequency=1000:sample_rate=48000:duration=2".to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "1:a:0".to_string(),
        "-c:v".to_string(),
        "mpeg4".to_string(),
        "-c:a".to_string(),
        "flac".to_string(),
        "-shortest".to_string(),
        output.display().to_string(),
    ];
    run_cmd("ffmpeg", &args)
}

/// Cover art muxed as a still-image video track ahead of the feature: a
/// one-frame 64x64 PNG as video stream 0 (not default), then the 160x90 MPEG-4
/// feature (default) and audio.
fn generate_cover_first_input(output: &Path) -> Result<()> {
    let cover = output.with_extension("cover.png");
    run_cmd(
        "ffmpeg",
        &[
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "color=c=red:s=64x64:d=1".to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
            cover.display().to_string(),
        ],
    )?;
    run_cmd(
        "ffmpeg",
        &[
            "-hide_banner".to_string(),
            "-loglevel".to_string(),
            "error".to_string(),
            "-i".to_string(),
            cover.display().to_string(),
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "testsrc2=size=160x90:rate=24:d=2".to_string(),
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "sine=frequency=1000:sample_rate=48000:duration=2".to_string(),
            "-map".to_string(),
            "0:v".to_string(),
            "-map".to_string(),
            "1:v".to_string(),
            "-map".to_string(),
            "2:a".to_string(),
            "-c:v:0".to_string(),
            "png".to_string(),
            "-c:v:1".to_string(),
            "mpeg4".to_string(),
            "-c:a".to_string(),
            "aac".to_string(),
            "-disposition:v:0".to_string(),
            "0".to_string(),
            "-disposition:v:1".to_string(),
            "default".to_string(),
            output.display().to_string(),
        ],
    )
}

fn video_streams(path: &Path) -> Result<Vec<serde_json::Value>> {
    let json = ffprobe_json(path)?;
    Ok(json["streams"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter(|stream| stream["codec_type"].as_str() == Some("video"))
        .cloned()
        .collect())
}

fn frame_hash(path: &Path) -> Result<String> {
    let output = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            path.to_string_lossy().as_ref(),
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .output()
        .context("extract frame")?;
    if !output.status.success() {
        bail!(
            "ffmpeg frame hash failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let digest = Sha256::digest(output.stdout);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn ffprobe_json(path: &Path) -> Result<serde_json::Value> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
            path.to_string_lossy().as_ref(),
        ])
        .output()
        .context("ffprobe json")?;
    if !output.status.success() {
        bail!(
            "ffprobe failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    serde_json::from_slice(&output.stdout).context("parse ffprobe json")
}

fn subtitle_stream_count(path: &Path) -> Result<usize> {
    let json = ffprobe_json(path)?;
    Ok(json["streams"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter(|stream| stream["codec_type"].as_str() == Some("subtitle"))
        .count())
}

fn audio_codec(path: &Path) -> Result<Option<String>> {
    let json = ffprobe_json(path)?;
    Ok(json["streams"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .find(|stream| stream["codec_type"].as_str() == Some("audio"))
        .and_then(|stream| stream["codec_name"].as_str().map(str::to_string)))
}

fn color_tags(path: &Path) -> Result<(Option<String>, Option<String>, Option<String>)> {
    let json = ffprobe_json(path)?;
    let empty = Vec::new();
    let streams = json["streams"].as_array().unwrap_or(&empty);
    let video = streams
        .iter()
        .find(|stream| stream["codec_type"].as_str() == Some("video"));
    Ok((
        video.and_then(|stream| stream["color_primaries"].as_str().map(str::to_string)),
        video.and_then(|stream| stream["color_transfer"].as_str().map(str::to_string)),
        video.and_then(|stream| stream["color_space"].as_str().map(str::to_string)),
    ))
}

async fn build_pipeline<F>(configure: F) -> Result<(Arc<Db>, Pipeline, PathBuf)>
where
    F: FnOnce(&mut Config),
{
    let db_path = {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "alchemist_generated_media_{}.db",
            rand::random::<u64>()
        ));
        path
    };
    let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
    let mut config = Config::default();
    config.transcode.output_codec = OutputCodec::H264;
    config.transcode.min_file_size_mb = 0;
    config.transcode.min_bpp_threshold = 0.0;
    config.transcode.size_reduction_threshold = -1.0;
    config.quality.enable_vmaf = false;
    config.hardware.allow_cpu_encoding = true;
    config.hardware.allow_cpu_fallback = true;
    configure(&mut config);

    // Create event channels for the pipeline
    let (jobs_tx, _) = broadcast::channel(100);
    let (config_tx, _) = broadcast::channel(10);
    let (system_tx, _) = broadcast::channel(10);
    let event_channels = Arc::new(alchemist::db::EventChannels {
        jobs: jobs_tx,
        config: config_tx,
        system: system_tx,
    });

    let pipeline = Pipeline::new(
        db.clone(),
        Arc::new(Transcoder::new()),
        Arc::new(RwLock::new(config)),
        HardwareState::new(Some(HardwareInfo {
            vendor: Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: alchemist::system::hardware::ProbeSummary::default(),
        })),
        event_channels,
        false,
    );

    Ok((db, pipeline, db_path))
}

async fn enqueue_and_process(
    db: &Db,
    pipeline: &Pipeline,
    input: &Path,
    output: &Path,
) -> Result<JobState> {
    db.enqueue_job(input, output, SystemTime::UNIX_EPOCH)
        .await?;
    let job = db
        .get_job_by_input_path(input.to_string_lossy().as_ref())
        .await?
        .context("job missing")?;
    if let Err(failure) = pipeline.process_job(job.clone()).await {
        let logs = db.get_logs(50, 0).await.unwrap_or_default();
        let details = logs
            .into_iter()
            .filter(|entry| entry.job_id == Some(job.id))
            .map(|entry| entry.message)
            .collect::<Vec<_>>()
            .join("\n");
        bail!("job failed with {:?}\n{}", failure, details);
    }
    Ok(db
        .get_job_by_id(job.id)
        .await?
        .context("updated job missing")?
        .status)
}

#[tokio::test]
async fn burn_subtitles_changes_video_frame_for_mkv_and_mp4() -> Result<()> {
    if !ffmpeg_ready() || !ffmpeg_filter_available(" subtitles ") {
        return Ok(());
    }

    let root = temp_root("alchemist_burn_subtitles")?;
    let input = root.join("input.mkv");
    generate_subtitled_input(
        &input,
        &[SubtitleInputSpec {
            text: "ALCHEMIST".to_string(),
            language: "eng",
            default: true,
            forced: false,
        }],
    )?;

    for extension in ["mkv", "mp4"] {
        let baseline_output = root.join(format!("baseline.{extension}"));
        let burn_output = root.join(format!("burn.{extension}"));

        let (baseline_db, baseline_pipeline, baseline_db_path) = build_pipeline(|config| {
            config.transcode.subtitle_mode = SubtitleMode::None;
        })
        .await?;
        let baseline_state = enqueue_and_process(
            baseline_db.as_ref(),
            &baseline_pipeline,
            &input,
            &baseline_output,
        )
        .await?;
        assert_eq!(baseline_state, JobState::Completed);

        let (burn_db, burn_pipeline, burn_db_path) = build_pipeline(|config| {
            config.transcode.subtitle_mode = SubtitleMode::Burn;
        })
        .await?;
        let burn_state =
            enqueue_and_process(burn_db.as_ref(), &burn_pipeline, &input, &burn_output).await?;
        assert_eq!(burn_state, JobState::Completed);
        assert_eq!(subtitle_stream_count(&burn_output)?, 0);
        assert_ne!(frame_hash(&baseline_output)?, frame_hash(&burn_output)?);

        let _ = std::fs::remove_file(baseline_db_path);
        let _ = std::fs::remove_file(burn_db_path);
    }

    cleanup_root(&root);
    Ok(())
}

#[tokio::test]
async fn extract_subtitles_writes_sidecar_and_strips_main_output() -> Result<()> {
    if !ffmpeg_ready() {
        return Ok(());
    }

    let root = temp_root("alchemist_extract_subtitles")?;
    let input = root.join("input.mkv");
    let output = root.join("output.mkv");
    generate_subtitled_input(
        &input,
        &[
            SubtitleInputSpec {
                text: "English".to_string(),
                language: "eng",
                default: true,
                forced: false,
            },
            SubtitleInputSpec {
                text: "Spanish".to_string(),
                language: "spa",
                default: false,
                forced: false,
            },
        ],
    )?;

    let (db, pipeline, db_path) = build_pipeline(|config| {
        config.transcode.subtitle_mode = SubtitleMode::Extract;
    })
    .await?;
    let state = enqueue_and_process(db.as_ref(), &pipeline, &input, &output).await?;
    assert_eq!(state, JobState::Completed);
    assert_eq!(subtitle_stream_count(&output)?, 0);
    let sidecars = std::fs::read_dir(&root)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("output.")
                        && name.ends_with(".srt")
                        && !name.ends_with(".alchemist-part")
                })
        })
        .collect::<Vec<_>>();
    assert_eq!(sidecars.len(), 2);
    for sidecar in &sidecars {
        assert_eq!(subtitle_stream_count(sidecar)?, 1);
        assert!(!sidecar.with_extension("srt.alchemist-part").exists());
    }

    let _ = std::fs::remove_file(db_path);
    cleanup_root(&root);
    Ok(())
}

#[tokio::test]
async fn tonemap_outputs_bt709_color_tags() -> Result<()> {
    if !ffmpeg_ready() {
        return Ok(());
    }

    let root = temp_root("alchemist_tonemap")?;
    let input = root.join("hdr-input.mkv");
    let output = root.join("tonemapped.mkv");
    generate_hdr_input(&input)?;

    let (db, pipeline, db_path) = build_pipeline(|config| {
        config.transcode.hdr_mode = HdrMode::Tonemap;
        config.transcode.output_codec = OutputCodec::H264;
    })
    .await?;
    let state = enqueue_and_process(db.as_ref(), &pipeline, &input, &output).await?;
    assert_eq!(state, JobState::Completed);
    let (primaries, transfer, space) = color_tags(&output)?;
    assert_ne!(primaries.as_deref(), Some("bt2020"));
    assert_ne!(transfer.as_deref(), Some("smpte2084"));
    if let Some(primaries) = primaries.as_deref() {
        assert_eq!(primaries, "bt709");
    }
    if let Some(transfer) = transfer.as_deref() {
        assert_eq!(transfer, "bt709");
    }
    let _ = space;

    let _ = std::fs::remove_file(db_path);
    cleanup_root(&root);
    Ok(())
}

#[tokio::test]
async fn heavy_audio_inputs_are_transcoded() -> Result<()> {
    if !ffmpeg_ready() {
        return Ok(());
    }

    let root = temp_root("alchemist_heavy_audio")?;
    let input = root.join("input.mkv");
    let output = root.join("output.mkv");
    generate_heavy_audio_input(&input)?;

    let (db, pipeline, db_path) = build_pipeline(|config| {
        config.transcode.subtitle_mode = SubtitleMode::None;
    })
    .await?;
    let state = enqueue_and_process(db.as_ref(), &pipeline, &input, &output).await?;
    assert_eq!(state, JobState::Completed);
    assert_eq!(audio_codec(&output)?.as_deref(), Some("opus"));

    let _ = std::fs::remove_file(db_path);
    cleanup_root(&root);
    Ok(())
}

#[tokio::test]
async fn fallback_disabled_skips_without_spawning_transcode() -> Result<()> {
    if !ffmpeg_ready() {
        return Ok(());
    }

    let root = temp_root("alchemist_fallback_disabled")?;
    let input = root.join("input.mkv");
    let output = root.join("output.mkv");
    generate_heavy_audio_input(&input)?;

    let (db, pipeline, db_path) = build_pipeline(|config| {
        config.transcode.output_codec = OutputCodec::Av1;
        config.transcode.allow_fallback = false;
        config.hardware.allow_cpu_encoding = false;
        config.hardware.allow_cpu_fallback = false;
    })
    .await?;
    let state = enqueue_and_process(db.as_ref(), &pipeline, &input, &output).await?;
    assert_eq!(state, JobState::Skipped);
    assert!(!output.exists());

    let _ = std::fs::remove_file(db_path);
    cleanup_root(&root);
    Ok(())
}

#[tokio::test]
async fn cover_art_ahead_of_the_feature_is_not_encoded() -> Result<()> {
    if !ffmpeg_ready() {
        return Ok(());
    }

    let root = temp_root("alchemist_cover_first")?;
    let input = root.join("input.mkv");
    let output = root.join("output.mkv");
    generate_cover_first_input(&input)?;

    // The fixture must really put the cover first, or this proves nothing.
    let source_video = video_streams(&input)?;
    assert_eq!(source_video.len(), 2, "{source_video:?}");
    assert_eq!(source_video[0]["codec_name"].as_str(), Some("png"));
    assert_eq!(source_video[0]["width"].as_u64(), Some(64));
    assert_eq!(source_video[1]["codec_name"].as_str(), Some("mpeg4"));
    assert_eq!(source_video[1]["width"].as_u64(), Some(160));

    let analysis = FfmpegAnalyzer.analyze(&input).await?;
    assert_eq!(analysis.metadata.video_stream_index, Some(1));
    assert_eq!(analysis.metadata.codec_name, "mpeg4");
    assert_eq!(
        (analysis.metadata.width, analysis.metadata.height),
        (160, 90)
    );

    // VMAF, when this FFmpeg has it, must compare against the feature too:
    // fed the 64x64 cover it fails and no score is recorded. It must also not
    // leave a log file in the working directory: `log_path=-` used to make
    // libvmaf write one literally named `-` (the crate root under
    // `cargo test`, the container's working directory in production).
    let vmaf = ffmpeg_filter_available("libvmaf");
    let vmaf_log = Path::new("-");
    let vmaf_log_existed = vmaf_log.exists();
    let (db, pipeline, db_path) = build_pipeline(|config| {
        config.transcode.subtitle_mode = SubtitleMode::None;
        config.quality.enable_vmaf = vmaf;
        config.quality.revert_on_low_quality = false;
        config.transcode.vmaf_min_score = None;
    })
    .await?;
    let state = enqueue_and_process(db.as_ref(), &pipeline, &input, &output).await;
    let stray_vmaf_log = !vmaf_log_existed && vmaf_log.exists();
    if stray_vmaf_log {
        let _ = std::fs::remove_file(vmaf_log);
    }
    assert_eq!(state?, JobState::Completed);
    assert!(
        !stray_vmaf_log,
        "VMAF left a log file named `-` in the working directory"
    );

    let encoded_video = video_streams(&output)?;
    assert_eq!(encoded_video.len(), 1, "{encoded_video:?}");
    assert_eq!(encoded_video[0]["codec_name"].as_str(), Some("h264"));
    assert_eq!(encoded_video[0]["width"].as_u64(), Some(160));
    assert_eq!(encoded_video[0]["height"].as_u64(), Some(90));

    if vmaf {
        let job = db
            .get_job_by_input_path(input.to_string_lossy().as_ref())
            .await?
            .context("job missing")?;
        assert!(job.vmaf_score.is_some(), "VMAF did not score the feature");
    }

    let _ = std::fs::remove_file(db_path);
    cleanup_root(&root);
    Ok(())
}

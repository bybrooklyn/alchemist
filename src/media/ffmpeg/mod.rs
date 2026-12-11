//! FFmpeg wrapper module for Alchemist.
//! Provides typed command generation, capability detection, and progress parsing.

use crate::error::{AlchemistError, Result};
use crate::media::pipeline::{
    AudioCodec, AudioStreamPlan, Encoder, FilterStep, RateControl, SubtitleStreamPlan,
    TranscodePlan,
};
use crate::system::hardware::{CommandRunner, HardwareInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use tracing::{debug, info, warn};

mod amf;
mod cpu;
mod nvenc;
mod qsv;
mod vaapi;
mod videotoolbox;

#[derive(Debug, Clone, Default)]
pub struct HardwareAccelerators {
    pub available: HashSet<String>,
}

impl HardwareAccelerators {
    pub fn detect() -> Result<Self> {
        // The listing itself is instant, but FFmpeg builds that initialise GPU
        // libraries at launch can take several seconds to start while the GPU
        // is busy (seen at container start with encodes and hardware probes
        // running). The 8 s hardware-probe timeout was too short for that.
        struct PatientRunner;
        impl CommandRunner for PatientRunner {
            fn output(
                &self,
                program: &str,
                args: &[String],
            ) -> std::io::Result<std::process::Output> {
                crate::system::hardware::run_command_with_timeout(
                    program,
                    args,
                    std::time::Duration::from_secs(45),
                )
            }
        }
        let first = Self::detect_with_runner(&PatientRunner);
        match first {
            Ok(caps) => Ok(caps),
            Err(err) => {
                tracing::warn!("Encoder scan failed ({err}); retrying once");
                Self::detect_with_runner(&PatientRunner)
            }
        }
    }

    pub fn detect_with_runner<R: CommandRunner + ?Sized>(runner: &R) -> Result<Self> {
        let args = vec!["-hide_banner".to_string(), "-hwaccels".to_string()];
        let output = runner.output("ffmpeg", &args).map_err(|e| {
            AlchemistError::FFmpeg(format!("Failed to run ffmpeg -hwaccels: {}", e))
        })?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut available = HashSet::new();
        for line in stdout.lines().skip(1) {
            let accel = line.trim();
            if !accel.is_empty() {
                available.insert(accel.to_string());
            }
        }

        info!("Detected hardware accelerators: {:?}", available);
        Ok(Self { available })
    }
}

#[derive(Debug, Clone, Default)]
pub struct EncoderCapabilities {
    pub video_encoders: HashSet<String>,
    pub audio_encoders: HashSet<String>,
}

impl EncoderCapabilities {
    pub fn detect() -> Result<Self> {
        // The listing itself is instant, but FFmpeg builds that initialise GPU
        // libraries at launch can take several seconds to start while the GPU
        // is busy (seen at container start with encodes and hardware probes
        // running). The 8 s hardware-probe timeout was too short for that.
        struct PatientRunner;
        impl CommandRunner for PatientRunner {
            fn output(
                &self,
                program: &str,
                args: &[String],
            ) -> std::io::Result<std::process::Output> {
                crate::system::hardware::run_command_with_timeout(
                    program,
                    args,
                    std::time::Duration::from_secs(45),
                )
            }
        }
        let first = Self::detect_with_runner(&PatientRunner);
        match first {
            Ok(caps) => Ok(caps),
            Err(err) => {
                tracing::warn!("Encoder scan failed ({err}); retrying once");
                Self::detect_with_runner(&PatientRunner)
            }
        }
    }

    pub fn detect_with_runner<R: CommandRunner + ?Sized>(runner: &R) -> Result<Self> {
        let args = vec!["-hide_banner".to_string(), "-encoders".to_string()];
        let output = runner.output("ffmpeg", &args).map_err(|e| {
            AlchemistError::FFmpeg(format!("Failed to run ffmpeg -encoders: {}", e))
        })?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut video_encoders = HashSet::new();
        let mut audio_encoders = HashSet::new();

        for line in stdout.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.starts_with("Encoders:") {
                continue;
            }

            let mut parts = trimmed.split_whitespace();
            let flags = match parts.next() {
                Some(flags) if flags.len() == 6 => flags,
                _ => continue,
            };
            let encoder_name = match parts.next() {
                Some(name) => name,
                None => continue,
            };

            if flags.starts_with('V') {
                video_encoders.insert(encoder_name.to_string());
            } else if flags.starts_with('A') {
                audio_encoders.insert(encoder_name.to_string());
            }
        }

        debug!(
            "Detected {} video encoders, {} audio encoders",
            video_encoders.len(),
            audio_encoders.len()
        );

        Ok(Self {
            video_encoders,
            audio_encoders,
        })
    }

    pub fn has_video_encoder(&self, name: &str) -> bool {
        self.video_encoders.contains(name)
    }

    pub fn has_libsvtav1(&self) -> bool {
        self.has_video_encoder("libsvtav1")
    }

    pub fn has_libx265(&self) -> bool {
        self.has_video_encoder("libx265")
    }

    pub fn has_libx264(&self) -> bool {
        self.has_video_encoder("libx264")
    }

    pub fn has_libopus(&self) -> bool {
        self.audio_encoders.contains("libopus")
    }
}

pub struct FFmpegCommandBuilder<'a> {
    input: &'a Path,
    output: &'a Path,
    metadata: &'a crate::media::pipeline::MediaMetadata,
    plan: &'a TranscodePlan,
    hw_info: Option<&'a HardwareInfo>,
    clip_start_seconds: Option<f64>,
    clip_duration_seconds: Option<f64>,
}

/// Seconds of pre-roll decoded between the input seek and the clip start.
const CLIP_SEEK_PREROLL_SECS: f64 = 10.0;

/// Splits a clip start into (input seek, output seek). See `build_args`.
fn split_clip_seek(clip_start_seconds: Option<f64>) -> (Option<f64>, Option<f64>) {
    match clip_start_seconds {
        Some(start) if start > CLIP_SEEK_PREROLL_SECS => (
            Some(start - CLIP_SEEK_PREROLL_SECS),
            Some(CLIP_SEEK_PREROLL_SECS),
        ),
        Some(start) => (None, Some(start)),
        None => (None, None),
    }
}

impl<'a> FFmpegCommandBuilder<'a> {
    pub fn new(
        input: &'a Path,
        output: &'a Path,
        metadata: &'a crate::media::pipeline::MediaMetadata,
        plan: &'a TranscodePlan,
    ) -> Self {
        Self {
            input,
            output,
            metadata,
            plan,
            hw_info: None,
            clip_start_seconds: None,
            clip_duration_seconds: None,
        }
    }

    pub fn with_hardware(mut self, hw_info: Option<&'a HardwareInfo>) -> Self {
        self.hw_info = hw_info;
        self
    }

    pub fn with_clip(
        mut self,
        clip_start_seconds: Option<f64>,
        clip_duration_seconds: Option<f64>,
    ) -> Self {
        self.clip_start_seconds = clip_start_seconds;
        self.clip_duration_seconds = clip_duration_seconds;
        self
    }

    pub fn build(self) -> Result<tokio::process::Command> {
        // build_args() renders every operand as a lossy String (kept for the
        // flag-ordering unit tests). For the spawned process, substitute the
        // real OsStr for the two path operands — the token immediately after
        // "-i" (input) and the final token (output) — so non-UTF-8 filenames
        // survive on Linux instead of being mangled by lossy conversion.
        let args = self.build_args()?;
        let mut cmd = tokio::process::Command::new("ffmpeg");
        let last = args.len().saturating_sub(1);
        let mut expect_input = false;
        for (i, arg) in args.iter().enumerate() {
            if i == last {
                cmd.arg(self.output.as_os_str());
            } else if expect_input {
                cmd.arg(self.input.as_os_str());
                expect_input = false;
            } else {
                if arg == "-i" {
                    expect_input = true;
                }
                cmd.arg(arg);
            }
        }
        // Reap the ffmpeg child if the future driving it is dropped, so a
        // cancelled/panicked task never leaves an orphaned encoder running.
        cmd.kill_on_drop(true);
        Ok(cmd)
    }

    pub fn build_args(&self) -> Result<Vec<String>> {
        if self.plan.is_remux {
            return Ok(vec![
                "-v".to_string(),
                "error".to_string(),
                "-i".to_string(),
                self.input.display().to_string(),
                "-c".to_string(),
                "copy".to_string(),
                "-map".to_string(),
                "0".to_string(),
                "-y".to_string(),
                self.output.display().to_string(),
            ]);
        }

        let rate_control = self.plan.rate_control.clone();
        let tag_hevc_as_hvc1 = uses_quicktime_container(&self.plan.container);
        let mut args = vec![
            "-hide_banner".to_string(),
            "-y".to_string(),
            "-nostats".to_string(),
            "-progress".to_string(),
            "pipe:2".to_string(),
        ];

        // Two-stage seek. An input `-ss` jumps straight to a keyframe a little
        // before the clip start, then an output `-ss` trims the remaining
        // pre-roll to the exact start. Output seeking alone decodes the whole
        // file up to the start point (quadratic over resume segments); input
        // seeking alone starts stream-copied audio at that earlier keyframe,
        // which duplicates audio and freezes video at every segment join.
        // Decode on the GPU when the only filters are the VAAPI upload chain.
        // A CPU filter (tonemap, subtitle burn, scale) needs software frames.
        // Codecs the GPU cannot decode fall back to software decoding inside
        // FFmpeg, and the "|vaapi" format step uploads those frames.
        if self.plan.backend == Some(crate::media::pipeline::EncoderBackend::Vaapi)
            && !self.plan.copy_video
            && self
                .plan
                .filters
                .iter()
                .all(|step| matches!(step, FilterStep::Format { .. } | FilterStep::HwUpload))
            && let Some(device) = self.hw_info.and_then(|hw| hw.device_path.as_deref())
        {
            args.extend([
                "-hwaccel".to_string(),
                "vaapi".to_string(),
                "-hwaccel_device".to_string(),
                device.to_string(),
                "-hwaccel_output_format".to_string(),
                "vaapi".to_string(),
            ]);
        }
        let (input_seek, output_seek) = split_clip_seek(self.clip_start_seconds);
        if let Some(seconds) = input_seek {
            args.push("-ss".to_string());
            args.push(format!("{seconds:.3}"));
        }
        args.push("-i".to_string());
        args.push(self.input.display().to_string());
        if let Some(seconds) = output_seek {
            args.push("-ss".to_string());
            args.push(format!("{seconds:.3}"));
        }
        if let Some(clip_duration_seconds) = self.clip_duration_seconds {
            args.push("-t".to_string());
            args.push(format!("{clip_duration_seconds:.3}"));
        }
        args.push("-map_metadata".to_string());
        args.push("0".to_string());
        args.push("-map".to_string());
        args.push(format!(
            "0:{}",
            source_video_stream_spec(self.metadata.video_stream_index)
        ));

        if let AudioStreamPlan::PerTrack { tracks } = &self.plan.audio {
            for track in tracks {
                args.push("-map".to_string());
                args.push(format!("0:a:{}", track.source_index));
            }
        } else if !matches!(self.plan.audio, AudioStreamPlan::Drop) {
            match &self.plan.audio_stream_indices {
                None => {
                    args.push("-map".to_string());
                    args.push("0:a?".to_string());
                }
                Some(indices) => {
                    for &index in indices {
                        args.push("-map".to_string());
                        args.push(format!("0:a:{index}"));
                    }
                }
            }
        }
        match &self.plan.subtitles {
            SubtitleStreamPlan::CopyAllCompatible => {
                args.push("-map".to_string());
                args.push("0:s?".to_string());
            }
            SubtitleStreamPlan::CopySelected { indices }
            | SubtitleStreamPlan::Extract {
                keep_indices: indices,
                ..
            } => {
                for index in indices {
                    args.push("-map".to_string());
                    args.push(format!("0:s:{index}"));
                }
            }
            SubtitleStreamPlan::Drop | SubtitleStreamPlan::Burn { .. } => {}
        }

        if self.plan.copy_video {
            args.extend(["-c:v".to_string(), "copy".to_string()]);
        } else {
            let encoder = self
                .plan
                .encoder
                .ok_or_else(|| AlchemistError::Config("Transcode plan missing encoder".into()))?;
            match encoder {
                Encoder::Av1Qsv | Encoder::HevcQsv | Encoder::H264Qsv => {
                    qsv::append_args(
                        &mut args,
                        encoder,
                        self.hw_info,
                        rate_control.clone(),
                        default_quality(&self.plan.rate_control, 23),
                    );
                }
                Encoder::Av1Nvenc | Encoder::HevcNvenc | Encoder::H264Nvenc => {
                    nvenc::append_args(
                        &mut args,
                        encoder,
                        rate_control.clone(),
                        self.plan.encoder_preset.as_deref(),
                    );
                }
                Encoder::Av1Vaapi | Encoder::HevcVaapi | Encoder::H264Vaapi => {
                    vaapi::append_args(&mut args, encoder, self.hw_info, rate_control.as_ref());
                }
                Encoder::Av1Amf | Encoder::HevcAmf | Encoder::H264Amf => {
                    amf::append_args(&mut args, encoder, rate_control.as_ref());
                }
                Encoder::Av1Videotoolbox
                | Encoder::HevcVideotoolbox
                | Encoder::H264Videotoolbox => {
                    videotoolbox::append_args(
                        &mut args,
                        encoder,
                        tag_hevc_as_hvc1,
                        rate_control.as_ref(),
                    );
                }
                Encoder::Av1Svt | Encoder::Av1Aom | Encoder::HevcX265 | Encoder::H264X264 => {
                    cpu::append_args(
                        &mut args,
                        encoder,
                        rate_control.clone(),
                        self.plan.encoder_preset.as_deref(),
                        tag_hevc_as_hvc1,
                    );
                }
            }
        }

        // Set maximum keyframe interval (~10s GOP) for all non-copy encodes.
        // Improves seeking reliability; hardware encoders respect this upper bound.
        if !self.plan.copy_video {
            args.extend(["-g".to_string(), "250".to_string()]);
        }

        if let Some(RateControl::Bitrate { kbps }) = rate_control {
            args.extend(["-b:v".to_string(), format!("{kbps}k")]);
        }

        if let Some(filtergraph) = render_filtergraph(self.input, &self.plan.filters) {
            args.push("-vf".to_string());
            args.push(filtergraph);
        }

        if self.plan.threads > 0 {
            args.push("-threads".to_string());
            args.push(self.plan.threads.to_string());
        }

        apply_audio_plan(&mut args, &self.plan.audio, &self.metadata.audio_streams);
        apply_subtitle_plan(
            &mut args,
            &self.plan.subtitles,
            &self.metadata.subtitle_streams,
            uses_quicktime_container(&self.plan.container),
        );
        apply_color_metadata(&mut args, self.metadata, &self.plan.filters);

        if uses_quicktime_container(&self.plan.container) {
            args.push("-movflags".to_string());
            args.push("+faststart".to_string());
        }

        args.push("-f".to_string());
        args.push(output_format_name(&self.plan.container).to_string());
        args.push(self.output.display().to_string());
        Ok(args)
    }

    pub fn build_subtitle_extract_args(&self) -> Result<Option<Vec<String>>> {
        let SubtitleStreamPlan::Extract { outputs, .. } = &self.plan.subtitles else {
            return Ok(None);
        };
        if outputs.is_empty() {
            return Ok(None);
        }

        let mut args = vec![
            "-hide_banner".to_string(),
            "-y".to_string(),
            "-nostats".to_string(),
            "-i".to_string(),
            self.input.display().to_string(),
        ];

        for sidecar_output in outputs {
            args.push("-map".to_string());
            args.push(format!("0:s:{}", sidecar_output.stream_index));
            args.push("-c:s".to_string());
            args.push(sidecar_output.codec.clone());
            args.push("-f".to_string());
            args.push(sidecar_output.codec.clone());
            args.push(sidecar_output.temp_path.display().to_string());
        }

        Ok(Some(args))
    }

    /// Builds the subtitle-extract Command with real OsStr path operands so
    /// non-UTF-8 input/sidecar filenames survive. Mirrors the operand order of
    /// [`Self::build_subtitle_extract_args`], which is retained for unit tests.
    pub fn build_subtitle_extract(&self) -> Result<Option<tokio::process::Command>> {
        let SubtitleStreamPlan::Extract { outputs, .. } = &self.plan.subtitles else {
            return Ok(None);
        };
        if outputs.is_empty() {
            return Ok(None);
        }

        let mut cmd = tokio::process::Command::new("ffmpeg");
        cmd.arg("-hide_banner")
            .arg("-y")
            .arg("-nostats")
            .arg("-i")
            .arg(self.input.as_os_str());

        for sidecar_output in outputs {
            cmd.arg("-map")
                .arg(format!("0:s:{}", sidecar_output.stream_index))
                .arg("-c:s")
                .arg(&sidecar_output.codec)
                .arg("-f")
                .arg(&sidecar_output.codec)
                .arg(sidecar_output.temp_path.as_os_str());
        }

        cmd.kill_on_drop(true);
        Ok(Some(cmd))
    }
}

/// Stream specifier (without the file index) for the source video stream the
/// analyzer chose: `v:N`, counting every video stream including cover art.
/// Without a recorded index (metadata stored before it existed), `V:0`: the
/// first video stream that is not an attached picture. Never a bare `v:0`,
/// which picks cover art stored ahead of the feature (P2-57).
pub(crate) fn source_video_stream_spec(video_stream_index: Option<usize>) -> String {
    match video_stream_index {
        Some(index) => format!("v:{index}"),
        None => "V:0".to_string(),
    }
}

fn default_quality(rate_control: &Option<RateControl>, fallback: u8) -> u8 {
    match rate_control {
        Some(RateControl::Cq { value }) => *value,
        Some(RateControl::QsvQuality { value }) => *value,
        Some(RateControl::Crf { value }) => *value,
        Some(RateControl::Bitrate { .. }) => fallback,
        None => fallback,
    }
}

fn apply_audio_plan(
    args: &mut Vec<String>,
    plan: &AudioStreamPlan,
    audio_streams: &[crate::media::pipeline::AudioStreamMetadata],
) {
    match plan {
        AudioStreamPlan::Copy => {
            args.extend(["-c:a".to_string(), "copy".to_string()]);
        }
        AudioStreamPlan::Transcode {
            codec,
            bitrate_kbps,
            channels,
        } => {
            args.extend([
                "-c:a".to_string(),
                codec.ffmpeg_name().to_string(),
                "-b:a".to_string(),
                format!("{bitrate_kbps}k"),
            ]);
            if let Some(channels) = channels {
                args.extend(["-ac".to_string(), channels.to_string()]);
            }
            if matches!(codec, AudioCodec::Aac) {
                args.extend(["-profile:a".to_string(), "aac_low".to_string()]);
            }
        }
        AudioStreamPlan::Drop => {
            args.push("-an".to_string());
        }
        AudioStreamPlan::PerTrack { tracks } => {
            if tracks.is_empty() {
                args.push("-an".to_string());
                return;
            }
            args.extend(["-c:a".to_string(), "copy".to_string()]);
            for (output_index, track) in tracks.iter().enumerate() {
                if let crate::media::pipeline::AudioTrackAction::Transcode {
                    codec,
                    bitrate_kbps,
                } = track.action
                {
                    args.extend([
                        format!("-c:a:{output_index}"),
                        codec.ffmpeg_name().to_string(),
                        format!("-b:a:{output_index}"),
                        format!("{bitrate_kbps}k"),
                    ]);
                    // Pin the channel count to the source track's. Resume
                    // segments are encoded separately and joined with
                    // `-c copy`, which keeps only the first segment's codec
                    // header. TrueHD/Atmos can decode as 5.1 when decoding
                    // starts mid-film, so without this a later segment could be
                    // encoded with a different Opus stream layout than the
                    // header describes, and every packet after the join fails
                    // to decode.
                    if let Some(channels) = audio_streams
                        .iter()
                        .find(|stream| stream.stream_index == track.source_index)
                        .and_then(|stream| stream.channels)
                        .filter(|channels| *channels > 0)
                    {
                        args.extend([format!("-ac:a:{output_index}"), channels.to_string()]);
                    }
                    if matches!(codec, AudioCodec::Opus) {
                        // Feed libopus whole 20 ms frames. TrueHD decodes in
                        // tiny frames, and libopus has been seen to fail at the
                        // end of a segment when its queue runs short.
                        args.extend([
                            format!("-filter:a:{output_index}"),
                            "asetnsamples=n=960:p=0".to_string(),
                        ]);
                    }
                    if matches!(codec, AudioCodec::Aac) {
                        args.extend([format!("-profile:a:{output_index}"), "aac_low".to_string()]);
                    }
                }
            }
        }
    }
}

fn apply_subtitle_plan(
    args: &mut Vec<String>,
    plan: &SubtitleStreamPlan,
    streams: &[crate::media::pipeline::SubtitleStreamMetadata],
    quicktime_output: bool,
) {
    // Matroska cannot hold mov_text/tx3g: the muxer refuses the header and
    // FFmpeg dies (and, with av1_vaapi, crashes while tearing down). Those
    // tracks are converted to SRT; every other codec is copied.
    let convert = |args: &mut Vec<String>, mapped: &mut dyn Iterator<Item = usize>| {
        if quicktime_output {
            return;
        }
        for (output_index, source_index) in mapped.enumerate() {
            let is_mov_text = streams
                .iter()
                .find(|stream| stream.stream_index == source_index)
                .is_some_and(|stream| {
                    matches!(
                        stream.codec_name.to_ascii_lowercase().as_str(),
                        "mov_text" | "tx3g"
                    )
                });
            if is_mov_text {
                args.extend([format!("-c:s:{output_index}"), "srt".to_string()]);
            }
        }
    };
    match plan {
        SubtitleStreamPlan::CopyAllCompatible => {
            args.extend(["-c:s".to_string(), "copy".to_string()]);
            convert(args, &mut streams.iter().map(|stream| stream.stream_index));
        }
        SubtitleStreamPlan::CopySelected { indices }
        | SubtitleStreamPlan::Extract {
            keep_indices: indices,
            ..
        } => {
            if indices.is_empty() {
                args.push("-sn".to_string());
            } else {
                args.extend(["-c:s".to_string(), "copy".to_string()]);
                convert(args, &mut indices.iter().copied());
            }
        }
        SubtitleStreamPlan::Drop | SubtitleStreamPlan::Burn { .. } => {
            args.push("-sn".to_string());
        }
    }
}

fn apply_color_metadata(
    args: &mut Vec<String>,
    metadata: &crate::media::pipeline::MediaMetadata,
    filters: &[FilterStep],
) {
    let tonemapped = filters
        .iter()
        .any(|step| matches!(step, FilterStep::Tonemap { .. }));
    let strip_hdr_metadata = filters
        .iter()
        .any(|step| matches!(step, FilterStep::StripHdrMetadata));

    if tonemapped {
        args.extend([
            "-color_primaries".to_string(),
            "bt709".to_string(),
            "-color_trc".to_string(),
            "bt709".to_string(),
            "-colorspace".to_string(),
            "bt709".to_string(),
            "-color_range".to_string(),
            "tv".to_string(),
        ]);
        return;
    }

    if strip_hdr_metadata {
        args.extend([
            "-color_primaries".to_string(),
            "bt709".to_string(),
            "-color_trc".to_string(),
            "bt709".to_string(),
            "-colorspace".to_string(),
            "bt709".to_string(),
            "-color_range".to_string(),
            "tv".to_string(),
        ]);
        return;
    }

    if let Some(ref primaries) = metadata.color_primaries {
        args.extend(["-color_primaries".to_string(), primaries.clone()]);
    }
    if let Some(ref transfer) = metadata.color_transfer {
        args.extend(["-color_trc".to_string(), transfer.clone()]);
    }
    if let Some(ref space) = metadata.color_space {
        args.extend(["-colorspace".to_string(), space.clone()]);
    }
    if let Some(ref range) = metadata.color_range {
        args.extend(["-color_range".to_string(), range.clone()]);
    }
}

fn render_filtergraph(input: &Path, filters: &[FilterStep]) -> Option<String> {
    if filters.is_empty() {
        return None;
    }

    let graph = filters
        .iter()
        .map(|step| match step {
            FilterStep::Tonemap {
                algorithm,
                peak,
                desat,
            } => format!(
                "zscale=t=linear:npl={peak},tonemap=tonemap={}:desat={desat},zscale=p=bt709:t=bt709:m=bt709:r=tv,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv",
                algorithm.as_str()
            ),
            FilterStep::Format { pixel_format } => format!("format={pixel_format}"),
            FilterStep::SubtitleBurn { stream_index } => format!(
                "subtitles=filename='{}':si={stream_index}",
                escape_filter_path(input)
            ),
            FilterStep::HwUpload => "hwupload".to_string(),
            FilterStep::Scale { width, height } => {
                format!("scale=w={width}:h={height}:force_original_aspect_ratio=decrease")
            }
            FilterStep::StripHdrMetadata => {
                "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv"
                    .to_string()
            }
            FilterStep::Custom { filter } => filter.clone(),
        })
        .collect::<Vec<_>>()
        .join(",");

    Some(graph)
}

fn escape_filter_path(path: &Path) -> String {
    // The path is embedded inside a single-quoted filtergraph token
    // (subtitles=filename='...'). A literal ' must close the quote, emit an
    // escaped quote, then reopen: ' -> '\''. Backslashes and colons are
    // escaped for the filtergraph parser. Order matters: escape backslashes
    // first so the backslash introduced by the quote rule is not doubled.
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace(':', "\\:")
        .replace('\'', "'\\''")
}

fn output_format_name(container: &str) -> &str {
    match container {
        "mkv" => "matroska",
        "m4v" => "mp4",
        other => other,
    }
}

fn uses_quicktime_container(container: &str) -> bool {
    matches!(container, "mp4" | "m4v" | "mov")
}

#[derive(Debug, Clone, Default)]
pub struct FFmpegProgress {
    pub frame: u64,
    pub fps: f64,
    pub bitrate: String,
    pub total_size: u64,
    pub time: String,
    pub time_seconds: f64,
    pub speed: String,
}

impl FFmpegProgress {
    pub fn parse_line(line: &str) -> Option<Self> {
        if !line.contains("time=") && !line.contains("out_time=") {
            return None;
        }

        let mut progress = Self::default();
        let line = line.replace('=', "= ");
        let parts: Vec<&str> = line.split_whitespace().collect();

        for i in 0..parts.len() {
            match parts[i] {
                "frame=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.frame = val.parse().unwrap_or(0);
                    }
                }
                "fps=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.fps = val.parse().unwrap_or(0.0);
                    }
                }
                "bitrate=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.bitrate = val.to_string();
                    }
                }
                "total_size=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.total_size = val.parse().unwrap_or(0);
                    }
                }
                "time=" | "out_time=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.time = val.to_string();
                        progress.time_seconds = Self::parse_time(val);
                    }
                }
                "speed=" => {
                    if let Some(val) = parts.get(i + 1) {
                        progress.speed = val.to_string();
                    }
                }
                _ => {}
            }
        }

        if progress.time_seconds > 0.0 || progress.frame > 0 {
            Some(progress)
        } else {
            None
        }
    }

    fn parse_time(s: &str) -> f64 {
        let parts: Vec<&str> = s.split(':').collect();
        let mut total_seconds = 0.0;
        let mut multiplier = 1.0;
        for part in parts.into_iter().rev() {
            total_seconds += part.parse::<f64>().unwrap_or(0.0) * multiplier;
            multiplier *= 60.0;
        }
        total_seconds
    }

    pub fn percentage(&self, total_duration: f64) -> f64 {
        if total_duration <= 0.0 {
            return 0.0;
        }
        (self.time_seconds / total_duration * 100.0).min(100.0)
    }
}

/// True for a raw `-progress pipe:2` field line: a single `key=value` token
/// with no spaces (`frame=`, `fps=`, `out_time_ms=`, `progress=`, ...).
/// `FFmpegProgressState` already turns a full tick of these into one
/// `FFmpegProgress` event, so callers that log raw ffmpeg stderr should skip
/// them rather than persisting/broadcasting one log entry per field.
pub fn is_progress_fragment(line: &str) -> bool {
    !line.contains(' ') && line.contains('=')
}

#[derive(Debug, Default)]
pub struct FFmpegProgressState {
    current: FFmpegProgress,
}

impl FFmpegProgressState {
    pub fn ingest_line(&mut self, line: &str) -> Option<FFmpegProgress> {
        if is_progress_fragment(line)
            && let Some((key, value)) = line.split_once('=')
        {
            match key {
                "frame" => self.current.frame = value.parse().unwrap_or(0),
                "fps" => self.current.fps = value.parse().unwrap_or(0.0),
                "bitrate" => self.current.bitrate = value.to_string(),
                "total_size" => self.current.total_size = value.parse().unwrap_or(0),
                "out_time" => {
                    self.current.time = value.to_string();
                    self.current.time_seconds = FFmpegProgress::parse_time(value);
                }
                "out_time_ms" => {
                    let micros: f64 = value.parse().unwrap_or(0.0);
                    if self.current.time_seconds == 0.0 && micros > 0.0 {
                        self.current.time_seconds = micros / 1_000_000.0;
                    }
                }
                "speed" => self.current.speed = value.to_string(),
                "progress"
                    if matches!(value, "continue" | "end")
                        && (self.current.time_seconds > 0.0 || self.current.frame > 0) =>
                {
                    return Some(self.current.clone());
                }
                _ => {}
            }

            return None;
        }

        if let Some(progress) = FFmpegProgress::parse_line(line) {
            self.current = progress.clone();
            return Some(progress);
        }

        None
    }
}

/// Detected FFmpeg encoders. Only a successful, non-empty scan is cached: a
/// scan that fails (seen once at container start under load) used to be
/// cached as "no encoders" for the life of the process, which silently turned
/// off every software audio encoder, libopus included.
fn encoder_caps() -> EncoderCapabilities {
    static CAPS: OnceLock<std::sync::RwLock<Option<EncoderCapabilities>>> = OnceLock::new();
    let cell = CAPS.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(cached) = cell.read()
        && let Some(caps) = cached.as_ref()
    {
        return caps.clone();
    }
    match EncoderCapabilities::detect() {
        Ok(caps) if !caps.video_encoders.is_empty() || !caps.audio_encoders.is_empty() => {
            if let Ok(mut cached) = cell.write() {
                *cached = Some(caps.clone());
            }
            caps
        }
        Ok(_) => {
            tracing::warn!("ffmpeg -encoders listed no encoders; will scan again on next use");
            EncoderCapabilities::default()
        }
        Err(err) => {
            tracing::warn!("Encoder scan failed ({err}); will scan again on next use");
            EncoderCapabilities::default()
        }
    }
}

pub fn encoder_caps_clone() -> EncoderCapabilities {
    encoder_caps()
}

pub fn warm_encoder_cache() {
    let caps = encoder_caps();
    info!(
        "Encoder capabilities cached: video_encoders={}, audio_encoders={}",
        caps.video_encoders.len(),
        caps.audio_encoders.len()
    );
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityScore {
    pub vmaf: Option<f64>,
    pub psnr: Option<f64>,
    pub ssim: Option<f64>,
}

/// libvmaf graph comparing the encode (input 0, which holds only the encoded
/// video) against the source video stream that was encoded (input 1). With
/// unlabeled pads FFmpeg feeds the source's first video stream, which can be
/// cover art (P2-57).
fn vmaf_filtergraph(source_video_stream_index: Option<usize>) -> String {
    format!(
        "[0:v:0][1:{}]libvmaf=log_fmt=json:log_path=-",
        source_video_stream_spec(source_video_stream_index)
    )
}

impl QualityScore {
    /// `source_video_stream_index` is the analyzed stream the encode mapped
    /// (`MediaMetadata::video_stream_index`).
    pub fn compute(
        original: &Path,
        encoded: &Path,
        source_video_stream_index: Option<usize>,
    ) -> Result<Self> {
        info!("Computing quality metrics for {:?}", encoded);

        let output = Command::new("ffmpeg")
            .arg("-hide_banner")
            .arg("-i")
            .arg(encoded)
            .arg("-i")
            .arg(original)
            .arg("-lavfi")
            .arg(vmaf_filtergraph(source_video_stream_index))
            .arg("-f")
            .arg("null")
            .arg("-")
            .output()
            .map_err(|e| AlchemistError::FFmpeg(format!("Failed to run VMAF: {}", e)))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AlchemistError::QualityCheckFailed(format!(
                "VMAF check failed: {}",
                stderr
            )));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let vmaf = Self::extract_vmaf_score_json(&stdout)
            .or_else(|| Self::extract_vmaf_score_text(&stdout))
            .or_else(|| Self::extract_vmaf_score_text(&stderr))
            .or_else(|| Self::extract_vmaf_score_json(&stderr));

        if vmaf.is_none() {
            warn!("Could not extract VMAF score from output");
        }

        Ok(Self {
            vmaf,
            psnr: None,
            ssim: None,
        })
    }

    fn extract_vmaf_score_text(output: &str) -> Option<f64> {
        for line in output.lines() {
            if line.contains("VMAF score:") {
                let parts: Vec<&str> = line.split(':').collect();
                if parts.len() >= 2 {
                    return parts[1].trim().parse().ok();
                }
            }
        }
        None
    }

    fn extract_vmaf_score_json(output: &str) -> Option<f64> {
        let trimmed = output.trim();
        let json_str = if trimmed.starts_with('{') && trimmed.ends_with('}') {
            trimmed
        } else {
            let start = trimmed.find('{')?;
            let end = trimmed.rfind('}')?;
            if end <= start {
                return None;
            }
            &trimmed[start..=end]
        };

        let value: Value = serde_json::from_str(json_str).ok()?;
        let pooled = value.get("pooled_metrics")?;
        let vmaf = pooled.get("vmaf")?;
        vmaf.get("mean")
            .and_then(|v| v.as_f64())
            .or_else(|| vmaf.get("harmonic_mean").and_then(|v| v.as_f64()))
    }

    pub fn is_acceptable(&self, min_vmaf: f64) -> bool {
        self.vmaf.map(|v| v >= min_vmaf).unwrap_or(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncodeStats {
    pub input_size_bytes: u64,
    pub output_size_bytes: u64,
    pub compression_ratio: f64,
    pub encode_time_seconds: f64,
    pub encode_speed: f64,
    pub avg_bitrate_kbps: f64,
    pub quality_score: Option<QualityScore>,
}

impl EncodeStats {
    pub fn new(
        input_size_bytes: u64,
        output_size_bytes: u64,
        encode_time_seconds: f64,
        duration_seconds: f64,
    ) -> Self {
        let compression_ratio = if input_size_bytes > 0 {
            1.0 - (output_size_bytes as f64 / input_size_bytes as f64)
        } else {
            0.0
        };

        let encode_speed = if encode_time_seconds > 0.0 {
            duration_seconds / encode_time_seconds
        } else {
            0.0
        };

        let avg_bitrate_kbps = if duration_seconds > 0.0 {
            (output_size_bytes as f64 * 8.0) / (duration_seconds * 1000.0)
        } else {
            0.0
        };

        Self {
            input_size_bytes,
            output_size_bytes,
            compression_ratio,
            encode_time_seconds,
            encode_speed,
            avg_bitrate_kbps,
            quality_score: None,
        }
    }

    pub fn with_quality(mut self, score: QualityScore) -> Self {
        self.quality_score = Some(score);
        self
    }
}

pub fn verify_ffmpeg() -> Result<String> {
    let output = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map_err(|e| AlchemistError::FFmpeg(format!("FFmpeg not found: {}", e)))?;

    if !output.status.success() {
        return Err(AlchemistError::FFmpeg("FFmpeg returned error".into()));
    }

    let version = String::from_utf8_lossy(&output.stdout);
    let first_line = version.lines().next().unwrap_or("unknown");

    info!("FFmpeg version: {}", first_line);
    Ok(first_line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OutputCodec;
    use crate::media::pipeline::{
        DynamicRange, MediaMetadata, RateControl, SidecarOutputPlan, SubtitleStreamMetadata,
        TranscodeDecision,
    };
    use crate::system::hardware::CommandRunner;
    use std::process::Output;

    fn metadata() -> MediaMetadata {
        MediaMetadata {
            path: "/tmp/input.mkv".into(),
            duration_secs: 120.0,
            codec_name: "hevc".to_string(),
            width: 1920,
            height: 1080,
            bit_depth: Some(10),
            color_primaries: Some("bt2020".to_string()),
            color_transfer: Some("smpte2084".to_string()),
            color_space: Some("bt2020nc".to_string()),
            color_range: Some("tv".to_string()),
            size_bytes: 500 * 1024 * 1024,
            video_bitrate_bps: Some(8_000_000),
            container_bitrate_bps: Some(8_500_000),
            fps: 24.0,
            container: "matroska".to_string(),
            audio_codec: Some("aac".to_string()),
            audio_bitrate_bps: Some(192_000),
            audio_channels: Some(2),
            audio_is_heavy: false,
            subtitle_streams: Vec::new(),
            audio_streams: Vec::new(),
            dynamic_range: DynamicRange::Hdr10,
            chapter_count: 0,
            original_language: None,
            video_end_gap_secs: None,
            video_end_secs: None,
            video_stream_index: Some(0),
        }
    }

    fn plan_for(encoder: Encoder) -> TranscodePlan {
        let mut filters = vec![FilterStep::Tonemap {
            algorithm: crate::config::TonemapAlgorithm::Hable,
            peak: 100.0,
            desat: 0.2,
        }];
        if encoder.backend() == crate::media::pipeline::EncoderBackend::Vaapi {
            filters.push(FilterStep::Format {
                pixel_format: "nv12".to_string(),
            });
            filters.push(FilterStep::HwUpload);
        }

        TranscodePlan {
            decision: TranscodeDecision::Transcode {
                reason: "test".to_string(),
            },
            is_remux: false,
            copy_video: false,
            output_path: None,
            container: "mkv".to_string(),
            requested_codec: encoder.output_codec(),
            output_codec: Some(encoder.output_codec()),
            encoder: Some(encoder),
            backend: Some(encoder.backend()),
            rate_control: Some(match encoder {
                Encoder::Av1Qsv | Encoder::HevcQsv | Encoder::H264Qsv => {
                    RateControl::QsvQuality { value: 23 }
                }
                Encoder::Av1Svt | Encoder::Av1Aom | Encoder::HevcX265 | Encoder::H264X264 => {
                    RateControl::Crf { value: 21 }
                }
                _ => RateControl::Cq { value: 25 },
            }),
            encoder_preset: Some(match encoder {
                Encoder::Av1Nvenc | Encoder::HevcNvenc | Encoder::H264Nvenc => "p4".to_string(),
                Encoder::Av1Svt => "8".to_string(),
                Encoder::Av1Aom => "6".to_string(),
                Encoder::HevcX265 | Encoder::H264X264 => "medium".to_string(),
                _ => "".to_string(),
            }),
            threads: 0,
            audio: AudioStreamPlan::Copy,
            audio_stream_indices: None,
            subtitles: SubtitleStreamPlan::CopyAllCompatible,
            filters,
            allow_fallback: true,
            fallback: None,
        }
    }

    fn hw_info(path: &str) -> HardwareInfo {
        HardwareInfo {
            vendor: crate::system::hardware::Vendor::Intel,
            device_path: Some(path.to_string()),
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: vec![crate::system::hardware::BackendCapability {
                kind: crate::system::hardware::HardwareBackend::Qsv,
                codec: "av1".to_string(),
                encoder: "av1_qsv".to_string(),
                device_path: Some(path.to_string()),
            }],
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }
    }

    struct FakeRunner {
        stdout: Vec<u8>,
    }

    impl CommandRunner for FakeRunner {
        fn output(&self, _program: &str, _args: &[String]) -> std::io::Result<Output> {
            Ok(Output {
                status: exit_status(true),
                stdout: self.stdout.clone(),
                stderr: Vec::new(),
            })
        }
    }

    fn exit_status(success: bool) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(if success { 0 } else { 1 } << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(if success { 0 } else { 1 })
        }
    }

    #[test]
    fn test_progress_parsing() {
        let line =
            "frame=  100 fps=25.0 bitrate=1500kbps total_size=1000000 time=00:00:04.00 speed=1.5x";
        let progress =
            FFmpegProgress::parse_line(line).unwrap_or_else(|| panic!("expected progress parse"));

        assert_eq!(progress.frame, 100);
        assert_eq!(progress.fps, 25.0);
        assert_eq!(progress.time, "00:00:04.00");
        assert!((progress.time_seconds - 4.0).abs() < 0.01);
    }

    #[test]
    fn structured_progress_parsing_emits_on_progress_marker() {
        let mut state = FFmpegProgressState::default();
        assert!(state.ingest_line("frame=42").is_none());
        assert!(state.ingest_line("out_time=00:00:01.50").is_none());
        let progress = state
            .ingest_line("progress=continue")
            .unwrap_or_else(|| panic!("expected structured progress"));
        assert_eq!(progress.frame, 42);
        assert!((progress.time_seconds - 1.5).abs() < 0.01);
    }

    #[test]
    fn progress_fragment_lines_are_filtered_from_raw_logging() {
        for line in [
            "frame=42",
            "fps=25.0",
            "bitrate=1500kbps",
            "total_size=1000000",
            "out_time=00:00:04.00",
            "out_time_ms=4000000",
            "dup_frames=0",
            "drop_frames=0",
            "speed=1.5x",
            "progress=continue",
            "progress=end",
        ] {
            assert!(
                is_progress_fragment(line),
                "expected {line:?} to be recognized as a progress fragment"
            );
        }
    }

    #[test]
    fn non_progress_lines_are_not_filtered() {
        for line in [
            "frame=  100 fps=25.0 bitrate=1500kbps total_size=1000000 time=00:00:04.00 speed=1.5x",
            "Stream mapping:",
            "[libx264 @ 0x7f8a] using cpu capabilities: ARM NEON",
            "Conversion failed!",
        ] {
            assert!(
                !is_progress_fragment(line),
                "expected {line:?} to NOT be treated as a progress fragment"
            );
        }
    }

    #[test]
    fn command_args_cover_cpu_backend() {
        let metadata = metadata();
        let plan = plan_for(Encoder::H264X264);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build cpu args: {err}"));
        assert!(args.contains(&"libx264".to_string()));
        assert!(args.contains(&"-progress".to_string()));
    }

    #[test]
    fn command_args_cover_nvenc_backend() {
        let metadata = metadata();
        let plan = plan_for(Encoder::HevcNvenc);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build nvenc args: {err}"));
        assert!(args.contains(&"hevc_nvenc".to_string()));
        assert!(args.contains(&"p4".to_string()));
    }

    #[test]
    fn command_args_cover_qsv_backend() {
        let metadata = metadata();
        let plan = plan_for(Encoder::Av1Qsv);
        let hw_info = hw_info("/dev/dri/renderD129");
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_hardware(Some(&hw_info));
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build qsv args: {err}"));
        assert!(args.contains(&"av1_qsv".to_string()));
        assert!(args.contains(&"-init_hw_device".to_string()));
    }

    #[test]
    fn command_args_cover_vaapi_backend() {
        let metadata = metadata();
        let mut info = hw_info("/dev/dri/renderD128");
        info.vendor = crate::system::hardware::Vendor::Amd;
        info.backends = vec![crate::system::hardware::BackendCapability {
            kind: crate::system::hardware::HardwareBackend::Vaapi,
            codec: "hevc".to_string(),
            encoder: "hevc_vaapi".to_string(),
            device_path: Some("/dev/dri/renderD128".to_string()),
        }];
        let plan = plan_for(Encoder::HevcVaapi);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_hardware(Some(&info));
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build vaapi args: {err}"));
        assert!(args.contains(&"hevc_vaapi".to_string()));
        assert!(args.iter().any(|arg| arg.contains("format=nv12,hwupload")));
    }

    #[test]
    fn vaapi_cq_mode_passes_quality_through_uninverted() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::HevcVaapi);
        plan.rate_control = Some(RateControl::Cq { value: 23 });
        let mut info = hw_info("/dev/dri/renderD128");
        info.vendor = crate::system::hardware::Vendor::Amd;
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_hardware(Some(&info));
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build vaapi cq args: {err}"));
        let quality_index = args
            .iter()
            .position(|arg| arg == "-global_quality:v")
            .unwrap_or_else(|| panic!("missing -global_quality:v"));
        assert_eq!(args.get(quality_index + 1).map(String::as_str), Some("23"));
    }

    #[test]
    fn vaapi_quality_is_clamped_to_driver_range() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::Av1Vaapi);
        plan.rate_control = Some(RateControl::Cq { value: 90 });
        let info = hw_info("/dev/dri/renderD129");
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_hardware(Some(&info));
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build vaapi args: {err}"));
        let quality_index = args
            .iter()
            .position(|arg| arg == "-global_quality:v")
            .unwrap_or_else(|| panic!("missing -global_quality:v"));
        assert_eq!(args.get(quality_index + 1).map(String::as_str), Some("51"));
    }

    #[test]
    fn command_args_cover_videotoolbox_backend() {
        let metadata = metadata();
        let plan = plan_for(Encoder::HevcVideotoolbox);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build videotoolbox args: {err}"));
        assert!(args.contains(&"hevc_videotoolbox".to_string()));
        assert!(!args.contains(&"hvc1".to_string()));
        assert!(args.contains(&"-q:v".to_string())); // P1-2 fix: Cq maps to -q:v
        assert!(!args.contains(&"-b:v".to_string()));
    }

    #[test]
    fn hevc_videotoolbox_mp4_adds_hvc1_tag() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::HevcVideotoolbox);
        plan.container = "mp4".to_string();
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mp4"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build mp4 videotoolbox args: {err}"));
        assert!(args.contains(&"hevc_videotoolbox".to_string()));
        assert!(args.contains(&"hvc1".to_string()));
        assert!(args.contains(&"-q:v".to_string())); // P1-2 fix: Cq maps to -q:v
    }

    #[test]
    fn hevc_videotoolbox_bitrate_mode_uses_generic_bitrate_flag() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::HevcVideotoolbox);
        plan.rate_control = Some(RateControl::Bitrate { kbps: 2500 });
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build bitrate videotoolbox args: {err}"));
        assert!(args.contains(&"hevc_videotoolbox".to_string()));
        assert!(args.contains(&"-b:v".to_string()));
        assert!(args.contains(&"2500k".to_string()));
        assert!(!args.contains(&"-q:v".to_string()));
    }

    #[test]
    fn hevc_x265_mkv_does_not_add_hvc1_tag() {
        let metadata = metadata();
        let plan = plan_for(Encoder::HevcX265);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build mkv x265 args: {err}"));
        assert!(args.contains(&"libx265".to_string()));
        assert!(!args.contains(&"hvc1".to_string()));
    }

    #[test]
    fn hevc_x265_mp4_adds_hvc1_tag() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::HevcX265);
        plan.container = "mp4".to_string();
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mp4"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build mp4 x265 args: {err}"));
        assert!(args.contains(&"libx265".to_string()));
        assert!(args.contains(&"hvc1".to_string()));
    }

    #[test]
    fn command_args_cover_amf_backend() {
        let metadata = metadata();
        let plan = plan_for(Encoder::HevcAmf);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build amf args: {err}"));
        assert!(args.contains(&"hevc_amf".to_string()));
    }

    #[test]
    fn amf_cq_mode_sets_cqp_flags() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::HevcAmf);
        plan.rate_control = Some(RateControl::Cq { value: 19 });
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build amf cq args: {err}"));
        assert!(args.windows(2).any(|window| window == ["-rc", "cqp"]));
        assert!(args.windows(2).any(|window| window == ["-qp_i", "19"]));
        assert!(args.windows(2).any(|window| window == ["-qp_p", "19"]));
    }

    #[test]
    fn clip_window_adds_trim_arguments() {
        let metadata = metadata();
        let plan = plan_for(Encoder::H264X264);
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_clip(Some(12.5), Some(8.0))
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build clipped args: {err}"));
        // 12.5s = 2.5s input seek + 10s exact output trim.
        let input = args.iter().position(|arg| arg == "-i");
        let seeks: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "-ss")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(seeks.len(), 2, "expected input and output seeks: {args:?}");
        assert!(Some(seeks[0]) < input && Some(seeks[1]) > input);
        assert_eq!(args.get(seeks[0] + 1).map(String::as_str), Some("2.500"));
        assert_eq!(args.get(seeks[1] + 1).map(String::as_str), Some("10.000"));
        assert!(args.windows(2).any(|window| window == ["-t", "8.000"]));
    }

    #[test]
    fn per_track_audio_maps_each_track_and_converts_only_lossless() {
        use crate::media::pipeline::{AudioTrackAction, AudioTrackPlan};
        let metadata = metadata();
        let mut plan = plan_for(Encoder::Av1Vaapi);
        plan.audio = AudioStreamPlan::PerTrack {
            tracks: vec![
                AudioTrackPlan {
                    source_index: 0,
                    action: AudioTrackAction::Transcode {
                        codec: AudioCodec::Opus,
                        bitrate_kbps: 384,
                    },
                },
                AudioTrackPlan {
                    source_index: 2,
                    action: AudioTrackAction::Copy,
                },
            ],
        };
        plan.subtitles = SubtitleStreamPlan::CopySelected {
            indices: vec![0, 3],
        };
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        let has = |pair: [&str; 2]| args.windows(2).any(|window| window == pair);
        assert!(has(["-map", "0:a:0"]) && has(["-map", "0:a:2"]));
        assert!(
            !args.iter().any(|arg| arg == "0:a?"),
            "no blanket audio map: {args:?}"
        );
        assert!(has(["-map", "0:s:0"]) && has(["-map", "0:s:3"]));
        assert!(
            !args.iter().any(|arg| arg == "0:s?"),
            "no blanket subtitle map: {args:?}"
        );
        assert!(has(["-c:a", "copy"]));
        assert!(has(["-c:a:0", "libopus"]) && has(["-b:a:0", "384k"]));
        assert!(
            !args.iter().any(|arg| arg == "-c:a:1"),
            "copied track gets no codec: {args:?}"
        );
        assert!(has(["-c:s", "copy"]));
    }

    #[test]
    fn encode_maps_the_analyzed_video_stream() {
        // P2-57: the analyzer's pick, not whatever video stream comes first
        // (cover art can).
        let plan = plan_for(Encoder::H264X264);
        let video_maps = |video_stream_index: Option<usize>| {
            let mut metadata = metadata();
            metadata.video_stream_index = video_stream_index;
            let args = FFmpegCommandBuilder::new(
                Path::new("/tmp/in.mkv"),
                Path::new("/tmp/out.mkv"),
                &metadata,
                &plan,
            )
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build args: {err}"));
            args.windows(2)
                .filter(|window| window[0] == "-map")
                .map(|window| window[1].clone())
                .filter(|map| map.starts_with("0:v") || map.starts_with("0:V"))
                .collect::<Vec<_>>()
        };
        assert_eq!(video_maps(Some(2)), vec!["0:v:2"]);
        assert_eq!(video_maps(Some(0)), vec!["0:v:0"]);
        // Metadata stored before the index existed: never cover art.
        assert_eq!(video_maps(None), vec!["0:V:0"]);
    }

    #[test]
    fn vmaf_compares_against_the_analyzed_video_stream() {
        assert_eq!(
            vmaf_filtergraph(Some(1)),
            "[0:v:0][1:v:1]libvmaf=log_fmt=json:log_path=-"
        );
        assert_eq!(
            vmaf_filtergraph(None),
            "[0:v:0][1:V:0]libvmaf=log_fmt=json:log_path=-"
        );
    }

    #[test]
    fn transcoded_tracks_pin_the_source_channel_count() {
        use crate::media::pipeline::{AudioStreamMetadata, AudioTrackAction, AudioTrackPlan};
        let stream =
            |stream_index: usize, codec: &str, channels: Option<u32>| AudioStreamMetadata {
                stream_index,
                codec_name: codec.to_string(),
                profile: None,
                channel_layout: None,
                language: None,
                title: None,
                channels,
                default: stream_index == 0,
                forced: false,
            };
        let mut metadata = metadata();
        metadata.audio_streams = vec![
            stream(0, "truehd", Some(8)),
            stream(1, "ac3", Some(6)),
            stream(2, "flac", None),
        ];
        let mut plan = plan_for(Encoder::Av1Vaapi);
        let opus = AudioTrackAction::Transcode {
            codec: AudioCodec::Opus,
            bitrate_kbps: 512,
        };
        plan.audio = AudioStreamPlan::PerTrack {
            tracks: vec![
                AudioTrackPlan {
                    source_index: 0,
                    action: opus.clone(),
                },
                AudioTrackPlan {
                    source_index: 1,
                    action: AudioTrackAction::Copy,
                },
                AudioTrackPlan {
                    source_index: 2,
                    action: opus,
                },
            ],
        };
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        let has = |pair: [&str; 2]| args.windows(2).any(|window| window == pair);
        // The 7.1 TrueHD track is pinned to 8 channels so every resume
        // segment gets the same Opus stream layout.
        assert!(has(["-ac:a:0", "8"]), "{args:?}");
        // Copied tracks and tracks with an unknown channel count are left alone.
        assert!(!args.iter().any(|arg| arg == "-ac:a:1"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-ac:a:2"), "{args:?}");
    }

    #[test]
    fn vaapi_decodes_on_the_gpu_unless_a_cpu_filter_is_planned() {
        let metadata = metadata();
        let info = hw_info("/dev/dri/renderD129");
        let mut plan = plan_for(Encoder::Av1Vaapi);
        plan.filters = vec![
            FilterStep::Format {
                pixel_format: "p010|vaapi".to_string(),
            },
            FilterStep::HwUpload,
        ];
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .with_hardware(Some(&info))
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        let hwaccel = args.iter().position(|arg| arg == "-hwaccel");
        let input = args.iter().position(|arg| arg == "-i");
        assert!(
            hwaccel.is_some() && hwaccel < input,
            "GPU decode before -i: {args:?}"
        );
        assert!(
            args.iter()
                .any(|arg| arg.contains("format=p010|vaapi,hwupload"))
        );

        // plan_for() starts with a tonemap step: CPU frames needed, no GPU decode.
        let tonemapped = plan_for(Encoder::Av1Vaapi);
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &tonemapped,
        )
        .with_hardware(Some(&info))
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        assert!(!args.iter().any(|arg| arg == "-hwaccel"), "{args:?}");
    }

    #[test]
    fn hardware_quality_applies_to_video_only() {
        // An unqualified -global_quality also reaches audio encoders, and
        // libopus refuses it ("Quality-based encoding not supported").
        let metadata = metadata();
        for encoder in [Encoder::Av1Vaapi, Encoder::Av1Qsv] {
            let mut plan = plan_for(encoder);
            plan.rate_control = Some(match encoder {
                Encoder::Av1Qsv => RateControl::QsvQuality { value: 22 },
                _ => RateControl::Cq { value: 22 },
            });
            let info = hw_info("/dev/dri/renderD129");
            let args = FFmpegCommandBuilder::new(
                Path::new("/tmp/in.mkv"),
                Path::new("/tmp/out.mkv"),
                &metadata,
                &plan,
            )
            .with_hardware(Some(&info))
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build args: {err}"));
            assert!(!args.iter().any(|arg| arg == "-global_quality"), "{args:?}");
            assert!(
                args.iter().any(|arg| arg == "-global_quality:v"),
                "{args:?}"
            );
        }
    }

    #[test]
    fn clip_seek_splits_into_input_and_output_parts() {
        assert_eq!(split_clip_seek(None), (None, None));
        assert_eq!(split_clip_seek(Some(4.0)), (None, Some(4.0)));
        assert_eq!(split_clip_seek(Some(130.0)), (Some(120.0), Some(10.0)));
    }

    #[test]
    fn mp4_audio_transcode_uses_aac_profile() {
        let mut plan = plan_for(Encoder::H264X264);
        plan.container = "mp4".to_string();
        plan.audio = AudioStreamPlan::Transcode {
            codec: AudioCodec::Aac,
            bitrate_kbps: 192,
            channels: None,
        };
        plan.requested_codec = OutputCodec::H264;
        let metadata = metadata();
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mp4"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build mp4 args: {err}"));
        assert!(args.contains(&"aac".to_string()));
        assert!(args.contains(&"aac_low".to_string()));
        assert!(args.contains(&"+faststart".to_string()));
    }

    #[test]
    fn mov_text_subtitles_become_srt_in_matroska() {
        let mut metadata = metadata();
        metadata.subtitle_streams = vec![
            crate::media::pipeline::SubtitleStreamMetadata {
                stream_index: 0,
                codec_name: "subrip".to_string(),
                language: None,
                title: None,
                default: false,
                forced: false,
                burnable: true,
            },
            crate::media::pipeline::SubtitleStreamMetadata {
                stream_index: 1,
                codec_name: "mov_text".to_string(),
                language: None,
                title: None,
                default: false,
                forced: false,
                burnable: true,
            },
        ];
        let plan = plan_for(Encoder::Av1Svt);
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mp4"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        let has = |pair: [&str; 2]| args.windows(2).any(|window| window == pair);
        assert!(has(["-c:s", "copy"]), "{args:?}");
        assert!(has(["-c:s:1", "srt"]), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-c:s:0"), "{args:?}");
    }

    #[test]
    fn extract_plan_copies_kept_image_tracks_into_the_output() {
        let mut metadata = metadata();
        metadata.subtitle_streams = vec![
            SubtitleStreamMetadata {
                stream_index: 0,
                codec_name: "subrip".to_string(),
                language: Some("eng".to_string()),
                title: None,
                default: true,
                forced: false,
                burnable: true,
            },
            SubtitleStreamMetadata {
                stream_index: 1,
                codec_name: "dvd_subtitle".to_string(),
                language: Some("eng".to_string()),
                title: None,
                default: false,
                forced: false,
                burnable: false,
            },
        ];
        let mut plan = plan_for(Encoder::Av1Svt);
        plan.subtitles = SubtitleStreamPlan::Extract {
            outputs: vec![SidecarOutputPlan {
                stream_index: 0,
                codec: "srt".to_string(),
                final_path: Path::new("/tmp/out.eng.srt").to_path_buf(),
                temp_path: Path::new("/tmp/out.eng.srt.alchemist-part").to_path_buf(),
            }],
            keep_indices: vec![1],
        };
        let args = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        )
        .build_args()
        .unwrap_or_else(|err| panic!("failed to build args: {err}"));
        let has = |pair: [&str; 2]| args.windows(2).any(|window| window == pair);
        assert!(has(["-map", "0:s:1"]), "{args:?}");
        assert!(!has(["-map", "0:s:0"]), "{args:?}");
        assert!(has(["-c:s", "copy"]), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-sn"), "{args:?}");
    }

    #[test]
    fn subtitle_extract_command_maps_all_selected_streams() {
        let mut metadata = metadata();
        metadata.subtitle_streams = vec![
            SubtitleStreamMetadata {
                stream_index: 0,
                codec_name: "subrip".to_string(),
                language: Some("eng".to_string()),
                title: None,
                default: true,
                forced: false,
                burnable: true,
            },
            SubtitleStreamMetadata {
                stream_index: 1,
                codec_name: "hdmv_pgs_subtitle".to_string(),
                language: Some("jpn".to_string()),
                title: None,
                default: false,
                forced: false,
                burnable: false,
            },
        ];
        let mut plan = plan_for(Encoder::H264X264);
        plan.subtitles = SubtitleStreamPlan::Extract {
            outputs: vec![
                SidecarOutputPlan {
                    stream_index: 0,
                    codec: "srt".to_string(),
                    final_path: Path::new("/tmp/out.eng.srt").to_path_buf(),
                    temp_path: Path::new("/tmp/out.eng.srt.alchemist-part").to_path_buf(),
                },
                SidecarOutputPlan {
                    stream_index: 1,
                    codec: "ass".to_string(),
                    final_path: Path::new("/tmp/out.jpn.ass").to_path_buf(),
                    temp_path: Path::new("/tmp/out.jpn.ass.alchemist-part").to_path_buf(),
                },
            ],
            keep_indices: Vec::new(),
        };
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_subtitle_extract_args()
            .unwrap_or_else(|err| panic!("failed to build subtitle extract args: {err}"))
            .unwrap_or_else(|| panic!("expected subtitle extract args"));
        assert!(args.contains(&"0:s:0".to_string()));
        assert!(args.contains(&"0:s:1".to_string()));
        assert!(args.contains(&"srt".to_string()));
        assert!(args.contains(&"ass".to_string()));
        assert!(args.contains(&"/tmp/out.eng.srt.alchemist-part".to_string()));
        assert!(args.contains(&"/tmp/out.jpn.ass.alchemist-part".to_string()));
    }

    #[test]
    fn remux_command_uses_stream_copy_without_encoder_args() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::H264X264);
        plan.is_remux = true;
        plan.encoder = None;
        plan.backend = None;
        plan.rate_control = None;
        plan.encoder_preset = None;
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mp4"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build remux args: {err}"));
        assert_eq!(
            args,
            vec![
                "-v".to_string(),
                "error".to_string(),
                "-i".to_string(),
                "/tmp/in.mp4".to_string(),
                "-c".to_string(),
                "copy".to_string(),
                "-map".to_string(),
                "0".to_string(),
                "-y".to_string(),
                "/tmp/out.mkv".to_string(),
            ]
        );
    }

    #[test]
    fn selected_audio_streams_map_only_requested_indices() {
        let metadata = metadata();
        let mut plan = plan_for(Encoder::H264X264);
        plan.audio_stream_indices = Some(vec![0, 2]);
        let builder = FFmpegCommandBuilder::new(
            Path::new("/tmp/in.mkv"),
            Path::new("/tmp/out.mkv"),
            &metadata,
            &plan,
        );
        let args = builder
            .build_args()
            .unwrap_or_else(|err| panic!("failed to build selected audio args: {err}"));
        assert!(args.contains(&"0:a:0".to_string()));
        assert!(args.contains(&"0:a:2".to_string()));
        assert!(!args.contains(&"0:a?".to_string()));
    }

    #[test]
    fn encoder_capabilities_detect_with_runner_parses_video_and_audio_encoders() {
        let runner = FakeRunner {
            stdout: b"Encoders:\n V..... libx264 H.264\n A..... aac AAC\n V..... av1_qsv AV1\n"
                .to_vec(),
        };
        let capabilities = EncoderCapabilities::detect_with_runner(&runner)
            .unwrap_or_else(|err| panic!("failed to detect capabilities: {err}"));
        assert!(capabilities.has_video_encoder("libx264"));
        assert!(capabilities.has_video_encoder("av1_qsv"));
        assert!(capabilities.audio_encoders.contains("aac"));
    }

    #[test]
    fn hardware_accelerators_detect_with_runner_parses_hwaccels() {
        let runner = FakeRunner {
            stdout: b"Hardware acceleration methods:\nvaapi\nqsv\n".to_vec(),
        };
        let accelerators = HardwareAccelerators::detect_with_runner(&runner)
            .unwrap_or_else(|err| panic!("failed to detect accelerators: {err}"));
        assert!(accelerators.available.contains("vaapi"));
        assert!(accelerators.available.contains("qsv"));
    }

    #[test]
    fn test_vmaf_score_text_parse() {
        let stderr = "Some log\nVMAF score: 93.2\nMore log";
        let vmaf = QualityScore::extract_vmaf_score_text(stderr)
            .unwrap_or_else(|| panic!("expected vmaf score from text output"));
        assert!((vmaf - 93.2).abs() < 0.01);
    }

    #[test]
    fn test_vmaf_score_json_parse() {
        let json = r#"{
            "pooled_metrics": {
                "vmaf": {
                    "mean": 87.65,
                    "harmonic_mean": 86.0
                }
            }
        }"#;
        let vmaf = QualityScore::extract_vmaf_score_json(json)
            .unwrap_or_else(|| panic!("expected vmaf score from json output"));
        assert!((vmaf - 87.65).abs() < 0.01);
    }
}

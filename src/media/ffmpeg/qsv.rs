use crate::media::pipeline::{Encoder, RateControl};
use crate::system::hardware::HardwareInfo;

pub fn append_args(
    args: &mut Vec<String>,
    encoder: Encoder,
    hw_info: Option<&HardwareInfo>,
    rate_control: Option<RateControl>,
    default_quality: u8,
) {
    if let Some(hw) = hw_info
        && let Some(ref device_path) = hw.device_path
    {
        args.extend([
            "-init_hw_device".to_string(),
            format!("qsv=qsv:{device_path}"),
            "-filter_hw_device".to_string(),
            "qsv".to_string(),
        ]);
    }

    let quality = match rate_control {
        Some(RateControl::QsvQuality { value }) => value,
        _ => default_quality,
    };

    match encoder {
        Encoder::Av1Qsv => {
            // av1_qsv does not expose the -look_ahead option; setting it errors
            // out. Omit lookahead flags entirely for this encoder.
            args.extend([
                "-c:v".to_string(),
                "av1_qsv".to_string(),
                "-global_quality:v".to_string(),
                quality.to_string(),
            ]);
        }
        Encoder::HevcQsv => {
            args.extend([
                "-c:v".to_string(),
                "hevc_qsv".to_string(),
                "-global_quality:v".to_string(),
                quality.to_string(),
                // -look_ahead is a boolean toggle; the window size is set with
                // -look_ahead_depth.
                "-look_ahead".to_string(),
                "1".to_string(),
                "-look_ahead_depth".to_string(),
                "20".to_string(),
            ]);
        }
        Encoder::H264Qsv => {
            args.extend([
                "-c:v".to_string(),
                "h264_qsv".to_string(),
                "-global_quality:v".to_string(),
                quality.to_string(),
                // -look_ahead is a boolean toggle; the window size is set with
                // -look_ahead_depth.
                "-look_ahead".to_string(),
                "1".to_string(),
                "-look_ahead_depth".to_string(),
                "20".to_string(),
            ]);
        }
        _ => {}
    }
}

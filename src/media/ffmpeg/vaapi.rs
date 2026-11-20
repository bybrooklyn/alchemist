use crate::media::pipeline::{Encoder, RateControl};
use crate::system::hardware::HardwareInfo;

pub fn append_args(
    args: &mut Vec<String>,
    encoder: Encoder,
    hw_info: Option<&HardwareInfo>,
    rate_control: Option<&RateControl>,
) {
    if let Some(hw) = hw_info
        && let Some(ref device_path) = hw.device_path
    {
        args.extend(["-vaapi_device".to_string(), device_path.to_string()]);
    }

    match encoder {
        Encoder::Av1Vaapi => {
            args.extend(["-c:v".to_string(), "av1_vaapi".to_string()]);
        }
        Encoder::HevcVaapi => {
            args.extend(["-c:v".to_string(), "hevc_vaapi".to_string()]);
        }
        Encoder::H264Vaapi => {
            args.extend(["-c:v".to_string(), "h264_vaapi".to_string()]);
        }
        _ => {}
    }

    // VAAPI quality goes through -global_quality. FFmpeg hands it to the driver as
    // the ICQ quality (Intel iHD) or the constant QP (Mesa/AMD); both use the
    // same direction as CRF: lower = better, valid band 1-51. Values above 51 are
    // clamped by the driver to its worst quality, so never invert or exceed it.
    if let Some(RateControl::Cq { value }) = rate_control {
        let global_quality = (*value).clamp(1, 51);
        args.extend(["-global_quality:v".to_string(), global_quality.to_string()]);
    }
}

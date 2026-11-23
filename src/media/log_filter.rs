//! Classification of raw ffmpeg stderr lines for persistence.
//!
//! ffmpeg prints a long banner (stream listings, metadata, chapters, encoder
//! settings) at the start of every invocation. Persisting each line as a `logs`
//! row produced millions of useless rows, so only warnings and errors are
//! stored. The live SSE stream and the in-memory "Last output" ring buffer are
//! unaffected.

/// True when `line` is ffmpeg banner / metadata chatter with no diagnostic value.
pub fn is_banner_noise(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }

    const PREFIXES: &[&str] = &[
        "Stream #",
        "Metadata:",
        "Chapters:",
        "Chapter #",
        "Input #",
        "Output #",
        "Stream mapping:",
        "Press [q]",
        "Duration:",
        "Side data:",
        "Program ",
        "ffmpeg version",
        "built with",
        "configuration:",
        "libavutil",
        "libavcodec",
        "libavformat",
        "libavdevice",
        "libavfilter",
        "libswscale",
        "libswresample",
        "libpostproc",
        "_STATISTICS_",
        "Svt[info]",
        "Consider increasing the value for the",
        "Last message repeated",
    ];
    if PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
        return true;
    }
    // ffmpeg prefixes some messages with `[demuxer @ 0x...] `.
    if trimmed.contains("Consider increasing the value for the 'analyzeduration'") {
        return true;
    }

    // Indented `key : value` metadata (title, encoder, BPS, DURATION, ...).
    let indent = line.len() - line.trim_start().len();
    if indent >= 4
        && let Some((key, _)) = trimmed.split_once(':')
    {
        let key = key.trim();
        let looks_like_key = !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '));
        if looks_like_key && !contains_problem_word(trimmed) {
            return true;
        }
    }
    false
}

fn contains_problem_word(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    ["error", "fail", "fatal", "warn", "invalid"]
        .iter()
        .any(|w| lower.contains(w))
}

/// Level to persist `line` at, or `None` when it must not hit the database.
/// Only warnings and errors are persisted.
pub fn persist_level(line: &str) -> Option<&'static str> {
    if is_banner_noise(line) {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    if [
        "error",
        "failed",
        "fatal",
        "no such file",
        "invalid data",
        "permission denied",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        Some("error")
    } else if [
        "warning",
        "warn]",
        "deprecated",
        "non-monotonic",
        "svt[warn]",
    ]
    .iter()
    .any(|w| lower.contains(w))
    {
        Some("warn")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_lines_are_noise() {
        for line in [
            "      Metadata:",
            "  Metadata:",
            "    Stream #0:0(eng): Video: h264 (High), yuv420p, 1920x1080",
            "  Chapters:",
            "    Chapter #0:0: start 0.000000, end 300.0",
            "Input #0, matroska,webm, from '/m/a.mkv':",
            "Output #0, matroska, to '/m/b.mkv':",
            "Stream mapping:",
            "Press [q] to stop, [?] for help",
            "      _STATISTICS_TAGS-eng: BPS DURATION",
            "      title           : Some Title",
            "    encoder         : Lavc61.3.100 libsvtav1",
            "  Duration: 01:32:11.04, start: 0.000000, bitrate: 9000 kb/s",
            "Svt[info]: SVT [version]: SVT-AV1 Encoder Lib v2.3.0",
            "[matroska,webm @ 0x1] Consider increasing the value for the 'analyzeduration' and 'probesize' options",
            "",
        ] {
            assert!(is_banner_noise(line), "should be noise: {line:?}");
            assert_eq!(persist_level(line), None);
        }
    }

    #[test]
    fn diagnostics_are_kept() {
        assert_eq!(
            persist_level("Error opening input: No such file"),
            Some("error")
        );
        assert_eq!(
            persist_level("[libx264 @ 0x1] Conversion failed!"),
            Some("error")
        );
        assert_eq!(persist_level("Svt[warn]: something odd"), Some("warn"));
        assert_eq!(
            persist_level("[vist#0:0 @ 0x1] Non-monotonic DTS"),
            Some("warn")
        );
        assert!(!is_banner_noise("    key : Invalid data found"));
    }

    #[test]
    fn plain_chatter_is_not_persisted() {
        assert_eq!(
            persist_level("[libx264 @ 0x1] profile High, level 4.0"),
            None
        );
    }
}

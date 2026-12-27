use crate::explanations::Explanation;
use serde::{Deserialize, Serialize};

use super::types::JobState;

// Typed event channels for separating high-volume vs low-volume events
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum JobEvent {
    StateChanged {
        job_id: i64,
        status: JobState,
    },
    Progress {
        job_id: i64,
        percentage: f64,
        time: String,
    },
    Decision {
        job_id: i64,
        action: String,
        reason: String,
        explanation: Option<Explanation>,
    },
    Log {
        level: String,
        job_id: Option<i64>,
        message: String,
    },
    /// An encode attempt is about to start on `encoder` (the FFmpeg name, e.g.
    /// `hevc_nvenc`). Sent again when a job falls back to a CPU encoder.
    /// Internal: counted by the metrics subscriber, not forwarded over SSE.
    EncoderSelected {
        job_id: i64,
        encoder: String,
        backend: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ConfigEvent {
    Updated(Box<crate::config::Config>),
    WatchFolderAdded(String),
    WatchFolderRemoved(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum SystemEvent {
    ScanStarted,
    ScanCompleted,
    EngineIdle,
    EngineStatusChanged,
    HardwareStateChanged,
    /// AUTO-3: the disk-space guardrail engaged — the engine is holding jobs
    /// because the next job's output filesystem is below the free-space minimum.
    /// Carries the human-readable reason for the notification path.
    DiskSpaceLow {
        reason: String,
    },
}

pub struct EventChannels {
    pub jobs: tokio::sync::broadcast::Sender<JobEvent>, // 1000 capacity - high volume
    pub config: tokio::sync::broadcast::Sender<ConfigEvent>, // 50 capacity - rare
    pub system: tokio::sync::broadcast::Sender<SystemEvent>, // 100 capacity - medium
}

impl Default for EventChannels {
    fn default() -> Self {
        let (jobs, _) = tokio::sync::broadcast::channel(1000);
        let (config, _) = tokio::sync::broadcast::channel(50);
        let (system, _) = tokio::sync::broadcast::channel(100);
        Self {
            jobs,
            config,
            system,
        }
    }
}

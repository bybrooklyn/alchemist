#![deny(clippy::expect_used, clippy::unwrap_used)]

pub mod config;
pub mod conversion;
pub mod db;
pub mod error;
pub mod explanations;
pub mod integrations;
pub mod mcp;
pub mod media;
pub mod notifications;
pub mod orchestrator;
pub mod redact;
pub mod runtime;
pub mod scheduler;
pub mod server;
pub mod settings;
pub mod system;
pub mod telemetry;
pub mod update;
pub mod version;
pub mod wizard;

pub use config::QualityProfile;
pub use media::ffmpeg::{EncodeStats, EncoderCapabilities, HardwareAccelerators};
pub use media::processor::Agent;
pub use orchestrator::Transcoder;
pub use system::watcher::FileWatcher;

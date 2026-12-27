//! Server-sent events (SSE) streaming.

use crate::db::{ConfigEvent, JobEvent, SystemEvent};
use axum::{
    Extension,
    extract::State,
    response::{
        IntoResponse,
        sse::{Event as AxumEvent, Sse},
    },
};
use futures::stream::{self, Stream, StreamExt};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tracing::{debug, warn};

use super::AppState;
use super::middleware::AuthCredential;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseMessage {
    pub(crate) event_name: &'static str,
    pub(crate) data: String,
}

impl From<SseMessage> for AxumEvent {
    fn from(message: SseMessage) -> Self {
        AxumEvent::default()
            .event(message.event_name)
            .data(message.data)
    }
}

/// The SSE message for a job event, or `None` for events that stay inside the
/// server.
pub(crate) fn sse_message_for_job_event(event: &JobEvent) -> Option<SseMessage> {
    Some(match event {
        JobEvent::Log {
            level,
            job_id,
            message,
        } => SseMessage {
            event_name: "log",
            data: serde_json::json!({
                "level": level,
                "job_id": job_id,
                "message": message
            })
            .to_string(),
        },
        JobEvent::Progress {
            job_id,
            percentage,
            time,
        } => SseMessage {
            event_name: "progress",
            data: serde_json::json!({
                "job_id": job_id,
                "percentage": percentage,
                "time": time
            })
            .to_string(),
        },
        JobEvent::StateChanged { job_id, status } => SseMessage {
            event_name: "status",
            data: serde_json::json!({
                "job_id": job_id,
                "status": status
            })
            .to_string(),
        },
        JobEvent::Decision {
            job_id,
            action,
            reason,
            explanation,
        } => SseMessage {
            event_name: "decision",
            data: serde_json::json!({
                "job_id": job_id,
                "action": action,
                "reason": reason,
                "explanation": explanation
            })
            .to_string(),
        },
        // Internal to the metrics subscriber; the UI has no use for it.
        JobEvent::EncoderSelected { .. } => return None,
    })
}

pub(crate) fn sse_message_for_config_event(event: &ConfigEvent) -> SseMessage {
    match event {
        ConfigEvent::Updated(config) => {
            // The event stream is subscribable with read-only tokens, so it
            // must never carry outbound secrets even though the settings
            // GETs (full-access only) echo a masked sentinel. Serialize a
            // redacted clone: same shape, secrets stripped (SEC-4).
            let mut redacted = config.clone();
            crate::settings::mask_config_secrets(&mut redacted);
            SseMessage {
                event_name: "config_updated",
                data: serde_json::to_string(&redacted).unwrap_or_else(|_| "{}".to_string()),
            }
        }
        ConfigEvent::WatchFolderAdded(path) => SseMessage {
            event_name: "watch_folder_added",
            data: serde_json::json!({ "path": path }).to_string(),
        },
        ConfigEvent::WatchFolderRemoved(path) => SseMessage {
            event_name: "watch_folder_removed",
            data: serde_json::json!({ "path": path }).to_string(),
        },
    }
}

pub(crate) fn sse_message_for_system_event(event: &SystemEvent) -> SseMessage {
    match event {
        SystemEvent::ScanStarted => SseMessage {
            event_name: "scan_started",
            data: "{}".to_string(),
        },
        SystemEvent::ScanCompleted => SseMessage {
            event_name: "scan_completed",
            data: "{}".to_string(),
        },
        SystemEvent::EngineIdle => SseMessage {
            event_name: "engine_idle",
            data: "{}".to_string(),
        },
        SystemEvent::EngineStatusChanged => SseMessage {
            event_name: "engine_status_changed",
            data: "{}".to_string(),
        },
        SystemEvent::HardwareStateChanged => SseMessage {
            event_name: "hardware_state_changed",
            data: "{}".to_string(),
        },
        SystemEvent::DiskSpaceLow { reason } => SseMessage {
            event_name: "disk_space_low",
            data: serde_json::json!({ "reason": reason }).to_string(),
        },
    }
}

pub(crate) fn sse_lagged_message(skipped: u64) -> SseMessage {
    SseMessage {
        event_name: "lagged",
        data: serde_json::json!({ "skipped": skipped }).to_string(),
    }
}

pub(crate) fn sse_unified_stream(
    job_rx: broadcast::Receiver<JobEvent>,
    config_rx: broadcast::Receiver<ConfigEvent>,
    system_rx: broadcast::Receiver<SystemEvent>,
) -> impl Stream<Item = std::result::Result<SseMessage, Infallible>> {
    // Create individual streams for each event type
    let job_stream = stream::unfold(job_rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(event) => {
                    if let Some(message) = sse_message_for_job_event(&event) {
                        return Some((Ok(message), rx));
                    }
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!("SSE subscriber lagged on job events; skipped {skipped} events");
                    return Some((Ok(sse_lagged_message(skipped)), rx));
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    let config_stream = stream::unfold(config_rx, |mut rx| async move {
        match rx.recv().await {
            Ok(event) => Some((Ok(sse_message_for_config_event(&event)), rx)),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                warn!("SSE subscriber lagged on config events; skipped {skipped} events");
                Some((Ok(sse_lagged_message(skipped)), rx))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    });

    let system_stream = stream::unfold(system_rx, |mut rx| async move {
        match rx.recv().await {
            Ok(event) => Some((Ok(sse_message_for_system_event(&event)), rx)),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                warn!("SSE subscriber lagged on system events; skipped {skipped} events");
                Some((Ok(sse_lagged_message(skipped)), rx))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    });

    // Merge all streams - this will interleave events from all channels
    futures::stream::select_all([
        job_stream.boxed(),
        config_stream.boxed(),
        system_stream.boxed(),
    ])
}

/// Maximum concurrent SSE connections to prevent resource exhaustion.
const MAX_SSE_CONNECTIONS: usize = 50;

/// How often an open event stream re-checks the credential it was opened
/// with. A logout or token revocation is noticed at once (see
/// [`recheck_open_event_streams`]); this bounds everything else, such as a
/// session expiring. One small indexed query per stream per interval, never
/// per event.
const CREDENTIAL_RECHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Failed checks in a row (database errors) after which a stream ends
/// because its credential can no longer be confirmed. One transient
/// `database is locked` does not drop every open stream.
const MAX_CREDENTIAL_CHECK_FAILURES: u32 = 3;

/// Tell open event streams to re-check their credential now. Called after a
/// logout deleted a session and after an API token was revoked.
pub(crate) fn recheck_open_event_streams(state: &AppState) {
    state
        .credential_changes
        .send_modify(|generation| *generation = generation.wrapping_add(1));
}

/// Resolves once `credential` stops being valid (P2-64): it is checked every
/// `interval`, and at once when `changes` moves. Also resolves after
/// [`MAX_CREDENTIAL_CHECK_FAILURES`] failed checks in a row, or when the
/// server drops the change channel on shutdown. An event stream ends when
/// this resolves; clients reconnect through the normal auth check.
pub(crate) async fn credential_ended(
    db: Arc<crate::db::Db>,
    credential: AuthCredential,
    mut changes: watch::Receiver<u64>,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failures = 0u32;
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
        match credential.is_valid(&db).await {
            Ok(true) => failures = 0,
            Ok(false) => {
                debug!(
                    ?credential,
                    "Credential no longer valid; ending event stream"
                );
                return;
            }
            Err(err) => {
                failures += 1;
                warn!(
                    ?credential,
                    failures, "Could not re-check an event stream's credential: {err}"
                );
                if failures >= MAX_CREDENTIAL_CHECK_FAILURES {
                    return;
                }
            }
        }
    }
}

/// RAII guard that decrements the SSE connection counter on drop.
struct SseConnectionGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for SseConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(crate) async fn sse_handler(
    State(state): State<Arc<AppState>>,
    Extension(credential): Extension<AuthCredential>,
) -> impl IntoResponse {
    use crate::server::api_error_response;
    use std::sync::atomic::Ordering;

    // Enforce connection limit
    let current = state.sse_connections.fetch_add(1, Ordering::SeqCst);
    if current >= MAX_SSE_CONNECTIONS {
        state.sse_connections.fetch_sub(1, Ordering::SeqCst);
        warn!(
            "SSE connection limit reached ({}/{}). Rejecting new connection.",
            current, MAX_SSE_CONNECTIONS
        );
        return api_error_response(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "SSE_CONNECTION_LIMIT_REACHED",
            "Too many concurrent SSE connections",
        );
    }

    // RAII guard to decrement the counter when the stream is dropped
    let guard = Arc::new(SseConnectionGuard(state.sse_connections.clone()));

    // Subscribe to all channels
    let job_rx = state.event_channels.jobs.subscribe();
    let config_rx = state.event_channels.config.subscribe();
    let system_rx = state.event_channels.system.subscribe();

    // Create unified stream from new typed channels
    let unified_stream = sse_unified_stream(job_rx, config_rx, system_rx);

    // End the stream once the credential it was opened with stops being
    // valid, instead of streaming for as long as the connection lives.
    let credential_ended = credential_ended(
        state.db.clone(),
        credential,
        state.credential_changes.subscribe(),
        CREDENTIAL_RECHECK_INTERVAL,
    );

    let stream = unified_stream
        .map(move |message| {
            let _guard = guard.clone(); // keep the guard alive as long as the stream lives
            match message {
                Ok(message) => Ok::<AxumEvent, Infallible>(message.into()),
                Err(never) => match never {},
            }
        })
        .take_until(credential_ended);

    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

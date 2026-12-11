use crate::config::Config;
use crate::db::{Db, EventChannels, JobEvent, NotificationTarget, SystemEvent};
use crate::explanations::Explanation;
use chrono::Timelike;
use lettre::message::{Mailbox, Message, SinglePart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use reqwest::{Client, Url, redirect::Policy};
use serde::Deserialize;
use serde_json::json;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::lookup_host;
use tokio::sync::{Mutex, RwLock};
use tracing::{error, warn};

type NotificationResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const DAILY_SUMMARY_LAST_SUCCESS_KEY: &str = "notifications.daily_summary.last_success_date";

#[derive(Clone)]
pub struct NotificationManager {
    db: Db,
    config: Arc<RwLock<Config>>,
    daily_summary_last_sent: Arc<Mutex<Option<String>>>,
    /// Test-only answers for host lookups, keyed by lowercase host name, so
    /// a test can give a name the address set it needs (public and private
    /// addresses mixed, or a loopback listener behind a name that does not
    /// resolve anywhere else).
    #[cfg(test)]
    dns_overrides: std::collections::HashMap<String, Vec<IpAddr>>,
}

#[derive(Debug, Deserialize)]
struct DiscordWebhookConfig {
    webhook_url: String,
}

#[derive(Debug, Deserialize)]
struct DiscordBotConfig {
    bot_token: String,
    channel_id: String,
}

#[derive(Debug, Deserialize)]
struct GotifyConfig {
    server_url: String,
    app_token: String,
}

#[derive(Debug, Deserialize)]
struct NtfyConfig {
    server_url: String,
    topic: String,
    #[serde(default)]
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WebhookConfig {
    url: String,
    auth_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TelegramConfig {
    bot_token: String,
    chat_id: String,
}

#[derive(Debug, Deserialize)]
struct EmailConfig {
    smtp_host: String,
    smtp_port: u16,
    username: Option<String>,
    password: Option<String>,
    from_address: String,
    to_addresses: Vec<String>,
    security: Option<String>,
}

/// Drop the request URL from an HTTP error. reqwest's `Display` appends
/// `for url (...)`, and a target's URL can be its secret (a Discord webhook)
/// or carry one (a Telegram bot token in the path), so it must not reach
/// logs or the test endpoint's response (P2-68).
fn strip_request_url(
    err: Box<dyn std::error::Error + Send + Sync>,
) -> Box<dyn std::error::Error + Send + Sync> {
    match err.downcast::<reqwest::Error>() {
        Ok(http_err) => Box::new(http_err.without_url()),
        Err(other) => other,
    }
}

fn parse_target_config<T: for<'de> Deserialize<'de>>(
    target: &NotificationTarget,
) -> NotificationResult<T> {
    Ok(serde_json::from_str(&target.config_json)?)
}

fn endpoint_url_for_target(target: &NotificationTarget) -> NotificationResult<Option<String>> {
    match target.target_type.as_str() {
        "discord_webhook" => Ok(Some(
            parse_target_config::<DiscordWebhookConfig>(target)?.webhook_url,
        )),
        "gotify" => Ok(Some(
            parse_target_config::<GotifyConfig>(target)?.server_url,
        )),
        "ntfy" => Ok(Some(parse_target_config::<NtfyConfig>(target)?.server_url)),
        "webhook" => Ok(Some(parse_target_config::<WebhookConfig>(target)?.url)),
        "discord_bot" => Ok(Some("https://discord.com".to_string())),
        "telegram" => Ok(Some("https://api.telegram.org".to_string())),
        "email" => Ok(None),
        _ => Ok(None),
    }
}

/// Internal event type that unifies the events the notification system cares about.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", content = "data")]
enum NotifiableEvent {
    JobStateChanged {
        job_id: i64,
        status: crate::db::JobState,
    },
    ScanCompleted,
    EngineIdle,
    DiskSpaceLow {
        reason: String,
    },
}

fn event_key(event: &NotifiableEvent) -> Option<&'static str> {
    match event {
        NotifiableEvent::JobStateChanged { status, .. } => match status {
            crate::db::JobState::Queued => Some(crate::config::NOTIFICATION_EVENT_ENCODE_QUEUED),
            crate::db::JobState::Encoding | crate::db::JobState::Remuxing => {
                Some(crate::config::NOTIFICATION_EVENT_ENCODE_STARTED)
            }
            crate::db::JobState::Completed => {
                Some(crate::config::NOTIFICATION_EVENT_ENCODE_COMPLETED)
            }
            crate::db::JobState::Failed => Some(crate::config::NOTIFICATION_EVENT_ENCODE_FAILED),
            _ => None,
        },
        NotifiableEvent::ScanCompleted => Some(crate::config::NOTIFICATION_EVENT_SCAN_COMPLETED),
        NotifiableEvent::EngineIdle => Some(crate::config::NOTIFICATION_EVENT_ENGINE_IDLE),
        NotifiableEvent::DiskSpaceLow { .. } => {
            Some(crate::config::NOTIFICATION_EVENT_DISK_SPACE_LOW)
        }
    }
}

fn minutes_since_midnight(time_value: &str) -> Option<u32> {
    let mut parts = time_value.trim().split(':');
    let hour = parts.next()?.parse::<u32>().ok()?;
    let minute = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 {
        return None;
    }
    Some(hour * 60 + minute)
}

fn quiet_hours_active(
    notifications: &crate::config::NotificationsConfig,
    now: chrono::DateTime<chrono::Local>,
) -> bool {
    if !notifications.quiet_hours_enabled {
        return false;
    }

    let Some(start) = minutes_since_midnight(&notifications.quiet_hours_start_local) else {
        return false;
    };
    let Some(end) = minutes_since_midnight(&notifications.quiet_hours_end_local) else {
        return false;
    };
    if start == end {
        return false;
    }

    let current = now.hour() * 60 + now.minute();
    if start < end {
        current >= start && current < end
    } else {
        current >= start || current < end
    }
}

fn quiet_hours_suppress_event(event_key: &str) -> bool {
    event_key != crate::config::NOTIFICATION_EVENT_ENCODE_FAILED
}

impl NotificationManager {
    pub fn new(db: Db, config: Arc<RwLock<Config>>) -> Self {
        Self {
            db,
            config,
            daily_summary_last_sent: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            dns_overrides: std::collections::HashMap::new(),
        }
    }

    #[cfg(test)]
    fn with_dns_override(mut self, host: &str, ips: Vec<IpAddr>) -> Self {
        self.dns_overrides.insert(host.to_ascii_lowercase(), ips);
        self
    }

    /// Resolve `host:port` to its addresses, within 3 seconds.
    async fn lookup_host_ips(&self, host: &str, port: u16) -> NotificationResult<Vec<IpAddr>> {
        #[cfg(test)]
        if let Some(ips) = self.dns_overrides.get(&host.to_ascii_lowercase()) {
            return Ok(ips.clone());
        }
        let addr = format!("{}:{}", host, port);
        let addrs = tokio::time::timeout(Duration::from_secs(3), lookup_host(&addr)).await??;
        Ok(addrs.map(|addr| addr.ip()).collect())
    }

    /// Resolve `host:port` once and return the addresses that may be
    /// contacted under the current `allow_local_notifications` setting. This
    /// is the SSRF guard: `localhost` is refused before resolution, and a
    /// host with any loopback/private/link-local/metadata address is refused
    /// (see [`check_resolved_ips`]) unless local notifications are allowed.
    /// Callers must connect only to the returned addresses, never resolve
    /// the host again: a second lookup can return other addresses (P2-67).
    /// Shared by the HTTP client builder and the SMTP email path so every
    /// outbound target is validated the same way.
    async fn resolve_allowed_ips(&self, host: &str, port: u16) -> NotificationResult<Vec<IpAddr>> {
        let allow_local = self
            .config
            .read()
            .await
            .notifications
            .allow_local_notifications;

        if !allow_local && host.eq_ignore_ascii_case("localhost") {
            return Err("localhost is not allowed as a notification endpoint".into());
        }

        check_resolved_ips(self.lookup_host_ips(host, port).await?, allow_local)
    }

    /// Build an HTTP client with SSRF protections: DNS resolution timeout,
    /// private-IP blocking (unless allow_local_notifications), no redirects,
    /// and a 10-second request timeout.
    async fn build_safe_client(&self, target: &NotificationTarget) -> NotificationResult<Client> {
        if let Some(endpoint_url) = endpoint_url_for_target(target)? {
            let url = Url::parse(&endpoint_url)?;
            let host = url
                .host_str()
                .ok_or("notification endpoint host is missing")?;
            let port = url.port_or_known_default().ok_or("invalid port")?;

            let target_addrs = self
                .resolve_allowed_ips(host, port)
                .await?
                .into_iter()
                .map(|ip| std::net::SocketAddr::new(ip, port))
                .collect::<Vec<_>>();

            Ok(Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(Policy::none())
                .resolve_to_addrs(host, &target_addrs)
                .build()?)
        } else {
            Ok(Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(Policy::none())
                .build()?)
        }
    }

    pub fn start_listener(&self, event_channels: &EventChannels) {
        let manager_clone = self.clone();
        let summary_manager = self.clone();

        // Listen for job events (state changes are the only ones we notify on)
        let mut jobs_rx = event_channels.jobs.subscribe();
        let job_manager = self.clone();
        tokio::spawn(async move {
            loop {
                match jobs_rx.recv().await {
                    Ok(JobEvent::StateChanged { job_id, status }) => {
                        let event = NotifiableEvent::JobStateChanged { job_id, status };
                        if let Err(e) = job_manager.handle_event(event).await {
                            error!(
                                "Notification error: {}",
                                crate::redact::redact_secrets(&e.to_string())
                            );
                        }
                    }
                    Ok(_) => {} // Ignore Progress, Decision, Log
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        warn!("Notification job listener lagged")
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // Listen for system events (scan completed, engine idle)
        let mut system_rx = event_channels.system.subscribe();
        tokio::spawn(async move {
            loop {
                match system_rx.recv().await {
                    Ok(SystemEvent::ScanCompleted) => {
                        if let Err(e) = manager_clone
                            .handle_event(NotifiableEvent::ScanCompleted)
                            .await
                        {
                            error!(
                                "Notification error: {}",
                                crate::redact::redact_secrets(&e.to_string())
                            );
                        }
                    }
                    Ok(SystemEvent::EngineIdle) => {
                        if let Err(e) = manager_clone
                            .handle_event(NotifiableEvent::EngineIdle)
                            .await
                        {
                            error!(
                                "Notification error: {}",
                                crate::redact::redact_secrets(&e.to_string())
                            );
                        }
                    }
                    Ok(SystemEvent::DiskSpaceLow { reason }) => {
                        if let Err(e) = manager_clone
                            .handle_event(NotifiableEvent::DiskSpaceLow { reason })
                            .await
                        {
                            error!(
                                "Notification error: {}",
                                crate::redact::redact_secrets(&e.to_string())
                            );
                        }
                    }
                    Ok(_) => {} // Ignore ScanStarted, EngineStatusChanged, HardwareStateChanged
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        warn!("Notification system listener lagged")
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        tokio::spawn(async move {
            let start = tokio::time::Instant::now()
                + delay_until_next_minute_boundary(chrono::Local::now());
            let mut interval = tokio::time::interval_at(start, Duration::from_secs(60));
            loop {
                interval.tick().await;
                if let Err(err) = summary_manager
                    .maybe_send_daily_summary_at(chrono::Local::now())
                    .await
                {
                    error!(
                        "Daily summary notification error: {}",
                        crate::redact::redact_secrets(&err.to_string())
                    );
                }
            }
        });
    }

    pub async fn send_test(&self, target: &NotificationTarget) -> NotificationResult<()> {
        let event = NotifiableEvent::JobStateChanged {
            job_id: 0,
            status: crate::db::JobState::Completed,
        };
        self.send(target, &event).await
    }

    async fn handle_event(&self, event: NotifiableEvent) -> NotificationResult<()> {
        let targets = match self.db.get_notification_targets().await {
            Ok(t) => t,
            Err(e) => {
                error!("Failed to fetch notification targets: {}", e);
                return Ok(());
            }
        };

        if targets.is_empty() {
            return Ok(());
        }

        let event_key = match event_key(&event) {
            Some(event_key) => event_key,
            None => return Ok(()),
        };

        let suppress_for_quiet_hours = {
            let config = self.config.read().await.clone();
            quiet_hours_active(&config.notifications, chrono::Local::now())
                && quiet_hours_suppress_event(event_key)
        };
        if suppress_for_quiet_hours {
            return Ok(());
        }

        for target in targets {
            if !target.enabled {
                continue;
            }
            let allowed: Vec<String> = match serde_json::from_str(&target.events) {
                Ok(v) => v,
                Err(e) => {
                    warn!(
                        "Failed to parse events for notification target '{}': {}",
                        target.name, e
                    );
                    Vec::new()
                }
            };

            let normalized_allowed = crate::config::normalize_notification_events(&allowed);
            if normalized_allowed
                .iter()
                .any(|candidate| candidate == event_key)
            {
                let manager = self.clone();
                let event_clone = event.clone();
                tokio::spawn(async move {
                    if let Err(e) = manager.send(&target, &event_clone).await {
                        error!(
                            "Failed to send notification to target '{}': {}",
                            target.name,
                            crate::redact::redact_secrets(&e.to_string())
                        );
                    }
                });
            }
        }
        Ok(())
    }

    async fn maybe_send_daily_summary_at(
        &self,
        now: chrono::DateTime<chrono::Local>,
    ) -> NotificationResult<()> {
        let config = self.config.read().await.clone();
        let parts = config
            .notifications
            .daily_summary_time_local
            .split(':')
            .collect::<Vec<_>>();
        if parts.len() != 2 {
            return Ok(());
        }
        let hour = parts[0].parse::<u32>().unwrap_or(9);
        let minute = parts[1].parse::<u32>().unwrap_or(0);
        let Some(scheduled_at) = now
            .with_hour(hour)
            .and_then(|value| value.with_minute(minute))
            .and_then(|value| value.with_second(0))
            .and_then(|value| value.with_nanosecond(0))
        else {
            return Ok(());
        };
        if now < scheduled_at {
            return Ok(());
        }

        let summary_key = now.format("%Y-%m-%d").to_string();
        if self.daily_summary_already_sent(&summary_key).await? {
            return Ok(());
        }

        let targets = self.db.get_notification_targets().await?;
        let mut eligible_targets = Vec::new();
        for target in targets {
            if !target.enabled {
                continue;
            }
            let allowed: Vec<String> = match serde_json::from_str(&target.events) {
                Ok(events) => events,
                Err(err) => {
                    warn!(
                        "Failed to parse events for notification target '{}': {}",
                        target.name, err
                    );
                    Vec::new()
                }
            };
            let normalized_allowed = crate::config::normalize_notification_events(&allowed);
            if normalized_allowed
                .iter()
                .any(|event| event == crate::config::NOTIFICATION_EVENT_DAILY_SUMMARY)
            {
                eligible_targets.push(target);
            }
        }

        if eligible_targets.is_empty() {
            self.mark_daily_summary_sent(&summary_key).await?;
            return Ok(());
        }

        let summary = self.db.get_daily_summary_stats().await?;
        let mut delivered = 0usize;
        for target in eligible_targets {
            if let Err(err) = self.send_daily_summary_target(&target, &summary).await {
                error!(
                    "Failed to send daily summary to target '{}': {}",
                    target.name,
                    crate::redact::redact_secrets(&err.to_string())
                );
                continue;
            }
            delivered += 1;
        }

        if delivered > 0 {
            self.mark_daily_summary_sent(&summary_key).await?;
        }

        Ok(())
    }

    async fn daily_summary_already_sent(&self, summary_key: &str) -> NotificationResult<bool> {
        {
            let last_sent = self.daily_summary_last_sent.lock().await;
            if last_sent.as_deref() == Some(summary_key) {
                return Ok(true);
            }
        }

        let persisted = self
            .db
            .get_preference(DAILY_SUMMARY_LAST_SUCCESS_KEY)
            .await?;
        if persisted.as_deref() == Some(summary_key) {
            let mut last_sent = self.daily_summary_last_sent.lock().await;
            *last_sent = Some(summary_key.to_string());
            return Ok(true);
        }

        Ok(false)
    }

    async fn mark_daily_summary_sent(&self, summary_key: &str) -> NotificationResult<()> {
        self.db
            .set_preference(DAILY_SUMMARY_LAST_SUCCESS_KEY, summary_key)
            .await?;
        let mut last_sent = self.daily_summary_last_sent.lock().await;
        *last_sent = Some(summary_key.to_string());
        Ok(())
    }

    async fn send(
        &self,
        target: &NotificationTarget,
        event: &NotifiableEvent,
    ) -> NotificationResult<()> {
        self.send_unstripped(target, event)
            .await
            .map_err(strip_request_url)
    }

    async fn send_unstripped(
        &self,
        target: &NotificationTarget,
        event: &NotifiableEvent,
    ) -> NotificationResult<()> {
        let event_key = event_key(event).unwrap_or("unknown");
        let client = self.build_safe_client(target).await?;

        let (decision_explanation, failure_explanation) = match event {
            NotifiableEvent::JobStateChanged { job_id, status } => {
                let decision_explanation = self
                    .db
                    .get_job_decision_explanation(*job_id)
                    .await
                    .ok()
                    .flatten();
                let failure_explanation = if *status == crate::db::JobState::Failed {
                    self.db
                        .get_job_failure_explanation(*job_id)
                        .await
                        .ok()
                        .flatten()
                } else {
                    None
                };
                (decision_explanation, failure_explanation)
            }
            _ => (None, None),
        };

        match target.target_type.as_str() {
            "discord_webhook" => {
                self.send_discord_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "discord_bot" => {
                self.send_discord_bot_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "gotify" => {
                self.send_gotify_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "ntfy" => {
                self.send_ntfy_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "webhook" => {
                self.send_webhook_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "telegram" => {
                self.send_telegram_with_client(
                    &client,
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            "email" => {
                self.send_email(
                    target,
                    event,
                    event_key,
                    decision_explanation.as_ref(),
                    failure_explanation.as_ref(),
                )
                .await
            }
            _ => Ok(()),
        }
    }

    fn notification_message(
        &self,
        job_id: i64,
        status: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> String {
        let explanation = failure_explanation.or(decision_explanation);
        if let Some(explanation) = explanation {
            let mut message = format!("Job #{} {} — {}", job_id, status, explanation.summary);
            if !explanation.detail.is_empty() {
                message.push_str(&format!("\n{}", explanation.detail));
            }
            if let Some(guidance) = &explanation.operator_guidance {
                message.push_str(&format!("\nNext step: {}", guidance));
            }
            return message;
        }

        format!("Job #{} is now {}", job_id, status)
    }

    fn message_for_event(
        &self,
        event: &NotifiableEvent,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> String {
        match event {
            NotifiableEvent::JobStateChanged { job_id, status } => self.notification_message(
                *job_id,
                status.as_ref(),
                decision_explanation,
                failure_explanation,
            ),
            NotifiableEvent::ScanCompleted => {
                "Library scan completed. Review the queue for newly discovered work.".to_string()
            }
            NotifiableEvent::EngineIdle => {
                "The engine is idle. There are no active jobs and no queued work ready to run."
                    .to_string()
            }
            NotifiableEvent::DiskSpaceLow { reason } => {
                format!(
                    "Low disk space — the engine is holding jobs until space is reclaimed. {reason}"
                )
            }
        }
    }

    fn daily_summary_message(&self, summary: &crate::db::DailySummaryStats) -> String {
        let mut lines = vec![
            "Daily summary".to_string(),
            format!("Completed: {}", summary.completed),
            format!("Failed: {}", summary.failed),
            format!("Skipped: {}", summary.skipped),
            format!("Bytes saved: {}", summary.bytes_saved),
        ];
        if !summary.top_failure_reasons.is_empty() {
            lines.push(format!(
                "Top failure reasons: {}",
                summary.top_failure_reasons.join(", ")
            ));
        }
        if !summary.top_skip_reasons.is_empty() {
            lines.push(format!(
                "Top skip reasons: {}",
                summary.top_skip_reasons.join(", ")
            ));
        }
        lines.join("\n")
    }

    async fn send_discord_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<DiscordWebhookConfig>(target)?;
        let color = match event_key {
            "encode.completed" => 0x00FF00,
            "encode.failed" => 0xFF0000,
            "encode.queued" => 0xF1C40F,
            "encode.started" => 0x3498DB,
            "daily.summary" => 0x9B59B6,
            _ => 0x95A5A6,
        };

        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        let body = json!({
            "embeds": [{
                "title": "Alchemist Notification",
                "description": message,
                "color": color,
                "timestamp": chrono::Utc::now().to_rfc3339()
            }]
        });

        client
            .post(&config.webhook_url)
            .json(&body)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn send_discord_bot_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        _event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<DiscordBotConfig>(target)?;
        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        client
            .post(format!(
                "https://discord.com/api/v10/channels/{}/messages",
                config.channel_id
            ))
            .header("Authorization", format!("Bot {}", config.bot_token))
            .json(&json!({ "content": message }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn send_gotify_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<GotifyConfig>(target)?;
        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        let priority = match event_key {
            "encode.failed" => 8,
            "encode.completed" => 5,
            _ => 2,
        };

        let req = client
            .post(format!(
                "{}/message",
                config.server_url.trim_end_matches('/')
            ))
            .json(&json!({
                "title": "Alchemist",
                "message": message,
                "priority": priority,
                "extras": {
                    "client::display": {
                        "contentType": "text/plain"
                    }
                }
            }));
        req.header("X-Gotify-Key", config.app_token)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn send_ntfy_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<NtfyConfig>(target)?;
        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        let priority = match event_key {
            "encode.failed" => "5",
            "daily.summary" => "4",
            "encode.completed" | "scan.completed" | "engine.idle" => "3",
            _ => "3",
        };

        let url = format!(
            "{}/{}",
            config.server_url.trim_end_matches('/'),
            config.topic.trim_matches('/')
        );
        let mut req = client
            .post(url)
            .header("Content-Type", "text/plain; charset=utf-8")
            .header("Title", "Alchemist")
            .header("Priority", priority)
            .body(message);
        if let Some(token) = &config.access_token {
            req = req.bearer_auth(token);
        }
        req.send().await?.error_for_status()?;
        Ok(())
    }

    async fn send_webhook_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<WebhookConfig>(target)?;
        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        let body = json!({
            "event": event_key,
            "message": message,
            "data": event,
            "decision_explanation": decision_explanation,
            "failure_explanation": failure_explanation,
            "timestamp": chrono::Utc::now().to_rfc3339()
        });

        let mut req = client.post(&config.url).json(&body);
        if let Some(token) = &config.auth_token {
            req = req.bearer_auth(token);
        }

        req.send().await?.error_for_status()?;
        Ok(())
    }

    async fn send_telegram_with_client(
        &self,
        client: &Client,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        _event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<TelegramConfig>(target)?;
        let message = self.message_for_event(event, decision_explanation, failure_explanation);

        client
            .post(format!(
                "https://api.telegram.org/bot{}/sendMessage",
                config.bot_token
            ))
            .json(&json!({
                "chat_id": config.chat_id,
                "text": message
            }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn send_email(
        &self,
        target: &NotificationTarget,
        event: &NotifiableEvent,
        _event_key: &str,
        decision_explanation: Option<&Explanation>,
        failure_explanation: Option<&Explanation>,
    ) -> NotificationResult<()> {
        let message_text = self.message_for_event(event, decision_explanation, failure_explanation);
        self.send_email_message(target, "Alchemist Notification", message_text)
            .await
    }

    /// Send a plain-text email to an email target. SMTP targets bypass
    /// `build_safe_client`, so this applies the same SSRF / allow_local
    /// guard to smtp_host:smtp_port and connects only to an address that
    /// passed it. Shared by event notifications and the daily summary.
    async fn send_email_message(
        &self,
        target: &NotificationTarget,
        subject: &str,
        body: String,
    ) -> NotificationResult<()> {
        let config = parse_target_config::<EmailConfig>(target)?;

        let checked_ips = self
            .resolve_allowed_ips(&config.smtp_host, config.smtp_port)
            .await?;
        // Every address passed the guard. Connect to the first one, the
        // resolver's preferred address; lettre is given the IP, so it does
        // not resolve the host again.
        let ip = *checked_ips
            .first()
            .ok_or("no IP address found for notification endpoint")?;

        let from: Mailbox = config.from_address.parse()?;
        let mut builder = Message::builder().from(from).subject(subject);
        for address in &config.to_addresses {
            builder = builder.to(address.parse::<Mailbox>()?);
        }
        let email = builder.singlepart(
            SinglePart::builder()
                .header(ContentType::TEXT_PLAIN)
                .body(body),
        )?;

        smtp_transport(&config, ip)?.send(email).await?;
        Ok(())
    }

    async fn send_daily_summary_target(
        &self,
        target: &NotificationTarget,
        summary: &crate::db::DailySummaryStats,
    ) -> NotificationResult<()> {
        self.send_daily_summary_target_unstripped(target, summary)
            .await
            .map_err(strip_request_url)
    }

    async fn send_daily_summary_target_unstripped(
        &self,
        target: &NotificationTarget,
        summary: &crate::db::DailySummaryStats,
    ) -> NotificationResult<()> {
        let message = self.daily_summary_message(summary);
        let client = self.build_safe_client(target).await?;
        match target.target_type.as_str() {
            "discord_webhook" => {
                let config = parse_target_config::<DiscordWebhookConfig>(target)?;
                client
                    .post(config.webhook_url)
                    .json(&json!({
                        "embeds": [{
                            "title": "Alchemist Daily Summary",
                            "description": message,
                            "color": 0x9B59B6,
                            "timestamp": chrono::Utc::now().to_rfc3339()
                        }]
                    }))
                    .send()
                    .await?
                    .error_for_status()?;
            }
            "discord_bot" => {
                let config = parse_target_config::<DiscordBotConfig>(target)?;
                client
                    .post(format!(
                        "https://discord.com/api/v10/channels/{}/messages",
                        config.channel_id
                    ))
                    .header("Authorization", format!("Bot {}", config.bot_token))
                    .json(&json!({ "content": message }))
                    .send()
                    .await?
                    .error_for_status()?;
            }
            "gotify" => {
                let config = parse_target_config::<GotifyConfig>(target)?;
                let url = format!("{}/message", config.server_url.trim_end_matches('/'));
                client
                    .post(url)
                    .header("X-Gotify-Key", config.app_token)
                    .json(&json!({
                        "title": "Alchemist Daily Summary",
                        "message": message,
                        "priority": 4
                    }))
                    .send()
                    .await?
                    .error_for_status()?;
            }
            "ntfy" => {
                let config = parse_target_config::<NtfyConfig>(target)?;
                let url = format!(
                    "{}/{}",
                    config.server_url.trim_end_matches('/'),
                    config.topic.trim_matches('/')
                );
                let mut req = client
                    .post(url)
                    .header("Content-Type", "text/plain; charset=utf-8")
                    .header("Title", "Alchemist Daily Summary")
                    .header("Priority", "4")
                    .body(message);
                if let Some(token) = config.access_token {
                    req = req.bearer_auth(token);
                }
                req.send().await?.error_for_status()?;
            }
            "webhook" => {
                let config = parse_target_config::<WebhookConfig>(target)?;
                let mut req = client.post(config.url).json(&json!({
                    "event": crate::config::NOTIFICATION_EVENT_DAILY_SUMMARY,
                    "summary": summary,
                    "message": message,
                    "timestamp": chrono::Utc::now().to_rfc3339()
                }));
                if let Some(token) = config.auth_token {
                    req = req.bearer_auth(token);
                }
                req.send().await?.error_for_status()?;
            }
            "telegram" => {
                let config = parse_target_config::<TelegramConfig>(target)?;
                client
                    .post(format!(
                        "https://api.telegram.org/bot{}/sendMessage",
                        config.bot_token
                    ))
                    .json(&json!({
                        "chat_id": config.chat_id,
                        "text": message
                    }))
                    .send()
                    .await?
                    .error_for_status()?;
            }
            "email" => {
                self.send_email_message(target, "Alchemist Daily Summary", message)
                    .await?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn delay_until_next_minute_boundary(now: chrono::DateTime<chrono::Local>) -> Duration {
    let remaining_seconds = 60_u64.saturating_sub(now.second() as u64).max(1);
    let mut delay = Duration::from_secs(remaining_seconds);
    if now.nanosecond() > 0 {
        delay = delay
            .checked_sub(Duration::from_nanos(now.nanosecond() as u64))
            .unwrap_or_else(|| Duration::from_millis(1));
    }
    delay
}

/// Check every address a notification host resolved to. With `allow_local`
/// off, the host is refused if any of its addresses is private or local, as
/// `validate_notification_url` does when a target is saved: a host with one
/// public and one internal record must not get through on the public one
/// (P2-67). The returned addresses are the only ones a sender may use.
fn check_resolved_ips(ips: Vec<IpAddr>, allow_local: bool) -> NotificationResult<Vec<IpAddr>> {
    if ips.is_empty() {
        return Err("no IP address found for notification endpoint".into());
    }
    if !allow_local && ips.iter().any(|ip| is_private_ip(*ip)) {
        return Err(
            "notification endpoint resolves to a private or local address \
                    (enable allow_local_notifications to send to it)"
                .into(),
        );
    }
    Ok(ips)
}

/// The SMTP transport for an email target, connecting to `ip` (an address
/// that passed [`check_resolved_ips`]) instead of resolving `smtp_host`
/// again. TLS still names and verifies `smtp_host`: the certificate must be
/// valid for the host name, exactly as with lettre's `relay` (implicit TLS)
/// and `starttls_relay` (STARTTLS required, never opportunistic) builders.
fn smtp_transport(
    config: &EmailConfig,
    ip: IpAddr,
) -> NotificationResult<AsyncSmtpTransport<Tokio1Executor>> {
    let security = config
        .security
        .as_deref()
        .unwrap_or("starttls")
        .to_ascii_lowercase();
    let tls = match security.as_str() {
        "tls" | "smtps" => Tls::Wrapper(TlsParameters::new(config.smtp_host.clone())?),
        "none" => Tls::None,
        _ => Tls::Required(TlsParameters::new(config.smtp_host.clone())?),
    };
    let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(ip.to_string())
        .port(config.smtp_port)
        .tls(tls);
    if let (Some(username), Some(password)) = (config.username.clone(), config.password.clone()) {
        builder = builder.credentials(Credentials::new(username, password));
    }
    Ok(builder.build())
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            // An IPv4-mapped IPv6 address (`::ffff:a.b.c.d`) routes to the
            // embedded IPv4 destination, so classify it as that IPv4 address —
            // otherwise `::ffff:169.254.169.254`, `::ffff:127.0.0.1`, etc.
            // sail past the IPv6 predicates and defeat the SSRF guard.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6.is_unspecified()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::JobState;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn scheduled_test_time(hour: u32, minute: u32) -> chrono::DateTime<chrono::Local> {
        chrono::Local::now()
            .with_hour(hour)
            .and_then(|value| value.with_minute(minute))
            .and_then(|value| value.with_second(0))
            .and_then(|value| value.with_nanosecond(0))
            .unwrap_or_else(chrono::Local::now)
    }

    async fn add_daily_summary_webhook_target(
        db: &Db,
        addr: std::net::SocketAddr,
    ) -> NotificationResult<()> {
        let config_json = serde_json::json!({ "url": format!("http://{}", addr) }).to_string();
        db.add_notification_target(
            "daily-summary",
            "webhook",
            &config_json,
            "[\"daily.summary\"]",
            true,
        )
        .await?;
        Ok(())
    }

    /// A manager over a fresh temporary database. The caller removes the
    /// returned path.
    async fn test_manager(
        allow_local: bool,
    ) -> NotificationResult<(NotificationManager, std::path::PathBuf)> {
        let mut db_path = std::env::temp_dir();
        db_path.push(format!(
            "alchemist_notifications_test_{}.db",
            rand::random::<u64>()
        ));
        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let mut config = crate::config::Config::default();
        config.notifications.allow_local_notifications = allow_local;
        Ok((
            NotificationManager::new(db, Arc::new(RwLock::new(config))),
            db_path,
        ))
    }

    fn email_target(smtp_host: &str, smtp_port: u16, security: &str) -> NotificationTarget {
        NotificationTarget {
            id: 0,
            name: "email".to_string(),
            target_type: "email".to_string(),
            config_json: serde_json::json!({
                "smtp_host": smtp_host,
                "smtp_port": smtp_port,
                "from_address": "alchemist@example.com",
                "to_addresses": ["ops@example.com"],
                "security": security
            })
            .to_string(),
            events: "[]".to_string(),
            enabled: true,
            created_at: chrono::Utc::now(),
        }
    }

    #[derive(Clone, Copy)]
    enum SmtpRecorderMode {
        /// Speak plain SMTP and accept the message.
        Plain,
        /// Offer STARTTLS, then record the TLS ClientHello that follows.
        StartTls,
        /// Record the TLS ClientHello sent straight after connecting.
        ImplicitTls,
    }

    /// A loopback SMTP server for a single connection. It returns every byte
    /// it read: the SMTP lines, then, in the TLS modes, the raw ClientHello
    /// record (after which it hangs up, so the client's handshake fails).
    /// If nothing connects within 5 seconds it returns what it has. `None`
    /// where the sandbox denies loopback sockets (the caller skips its test).
    async fn spawn_smtp_recorder(
        mode: SmtpRecorderMode,
    ) -> NotificationResult<Option<(std::net::SocketAddr, tokio::task::JoinHandle<Vec<u8>>)>> {
        use tokio::io::AsyncBufReadExt;

        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            let Ok(Ok((socket, _))) =
                tokio::time::timeout(Duration::from_secs(5), listener.accept()).await
            else {
                return seen;
            };
            let mut socket = tokio::io::BufReader::new(socket);

            async fn read_tls_record(
                socket: &mut tokio::io::BufReader<tokio::net::TcpStream>,
                seen: &mut Vec<u8>,
            ) {
                let mut header = [0u8; 5];
                if socket.read_exact(&mut header).await.is_err() {
                    return;
                }
                seen.extend_from_slice(&header);
                let mut body = vec![0u8; usize::from(u16::from_be_bytes([header[3], header[4]]))];
                if socket.read_exact(&mut body).await.is_ok() {
                    seen.extend_from_slice(&body);
                }
            }

            if matches!(mode, SmtpRecorderMode::ImplicitTls) {
                read_tls_record(&mut socket, &mut seen).await;
                return seen;
            }

            if socket
                .get_mut()
                .write_all(b"220 mail.invalid ESMTP\r\n")
                .await
                .is_err()
            {
                return seen;
            }
            let mut in_data = false;
            loop {
                let mut line = String::new();
                match socket.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                seen.extend_from_slice(line.as_bytes());
                let reply: &[u8] = if in_data {
                    if line != ".\r\n" {
                        continue;
                    }
                    in_data = false;
                    b"250 queued\r\n"
                } else {
                    let command = line.to_ascii_uppercase();
                    if command.starts_with("EHLO") {
                        if matches!(mode, SmtpRecorderMode::StartTls) {
                            b"250-mail.invalid\r\n250 STARTTLS\r\n"
                        } else {
                            b"250 mail.invalid\r\n"
                        }
                    } else if command.starts_with("STARTTLS") {
                        if socket.get_mut().write_all(b"220 ready\r\n").await.is_ok() {
                            read_tls_record(&mut socket, &mut seen).await;
                        }
                        return seen;
                    } else if command.starts_with("DATA") {
                        in_data = true;
                        b"354 go ahead\r\n"
                    } else if command.starts_with("QUIT") {
                        let _ = socket.get_mut().write_all(b"221 bye\r\n").await;
                        break;
                    } else {
                        b"250 ok\r\n"
                    }
                };
                if socket.get_mut().write_all(reply).await.is_err() {
                    break;
                }
            }
            seen
        });
        Ok(Some((addr, handle)))
    }

    fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[tokio::test]
    async fn email_connects_to_the_checked_address_not_a_new_lookup() -> NotificationResult<()> {
        // P2-67: lettre used to resolve smtp_host again and try every
        // address it got. `mail.invalid` resolves only through the guard's
        // lookup here, so the message arrives only if the connection goes to
        // the address the guard checked.
        let Some((addr, recorder)) = spawn_smtp_recorder(SmtpRecorderMode::Plain).await? else {
            return Ok(());
        };
        let (manager, db_path) = test_manager(true).await?;
        let manager = manager.with_dns_override("mail.invalid", vec![addr.ip()]);

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.send_test(&email_target("mail.invalid", addr.port(), "none")),
        )
        .await?;
        let transcript = String::from_utf8_lossy(&recorder.await?).to_string();

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        if let Err(err) = result {
            panic!("email send failed: {err}; server saw: {transcript}");
        }
        assert!(transcript.contains("MAIL FROM:<alchemist@example.com>"));
        assert!(transcript.contains("RCPT TO:<ops@example.com>"));
        assert!(transcript.contains("Alchemist Notification"));
        Ok(())
    }

    #[tokio::test]
    async fn email_to_a_host_with_any_private_address_is_refused_before_connecting()
    -> NotificationResult<()> {
        // P2-67: one public and one internal record used to pass the guard
        // on the public address, and lettre then fell through to the
        // internal one.
        let Some((addr, recorder)) = spawn_smtp_recorder(SmtpRecorderMode::Plain).await? else {
            return Ok(());
        };
        let (manager, db_path) = test_manager(false).await?;
        let public: IpAddr = "203.0.113.5".parse()?;
        let manager = manager.with_dns_override("mixed.invalid", vec![public, addr.ip()]);

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.send_test(&email_target("mixed.invalid", addr.port(), "none")),
        )
        .await?;
        let transcript = recorder.await?;

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        let Err(err) = result else {
            panic!("an SMTP host with a private address must be refused");
        };
        assert!(
            err.to_string().contains("private or local address"),
            "unexpected error: {err}"
        );
        assert!(
            transcript.is_empty(),
            "nothing may connect to the private address"
        );
        Ok(())
    }

    #[tokio::test]
    async fn email_over_implicit_tls_verifies_the_host_name_not_the_ip() -> NotificationResult<()> {
        // The connection goes to the checked IP, but TLS must still name
        // and verify smtp_host: its SNI carries the host name.
        let Some((addr, recorder)) = spawn_smtp_recorder(SmtpRecorderMode::ImplicitTls).await?
        else {
            return Ok(());
        };
        let (manager, db_path) = test_manager(true).await?;
        let manager = manager.with_dns_override("mail.invalid", vec![addr.ip()]);

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.send_test(&email_target("mail.invalid", addr.port(), "tls")),
        )
        .await?;
        let client_hello = recorder.await?;

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        assert!(result.is_err(), "the recorder never completes a handshake");
        assert_eq!(
            client_hello.first(),
            Some(&0x16),
            "expected a TLS handshake"
        );
        assert!(
            contains_bytes(&client_hello, b"mail.invalid"),
            "the ClientHello must name smtp_host"
        );
        Ok(())
    }

    #[tokio::test]
    async fn email_over_starttls_verifies_the_host_name_not_the_ip() -> NotificationResult<()> {
        let Some((addr, recorder)) = spawn_smtp_recorder(SmtpRecorderMode::StartTls).await? else {
            return Ok(());
        };
        let (manager, db_path) = test_manager(true).await?;
        let manager = manager.with_dns_override("mail.invalid", vec![addr.ip()]);

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.send_test(&email_target("mail.invalid", addr.port(), "starttls")),
        )
        .await?;
        let seen = recorder.await?;

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        assert!(result.is_err(), "the recorder never completes a handshake");
        let Some(start) = seen
            .windows(b"STARTTLS\r\n".len())
            .position(|window| window == b"STARTTLS\r\n")
        else {
            panic!(
                "the client never asked for STARTTLS: {}",
                String::from_utf8_lossy(&seen)
            );
        };
        let client_hello = &seen[start + b"STARTTLS\r\n".len()..];
        assert_eq!(
            client_hello.first(),
            Some(&0x16),
            "expected a TLS handshake"
        );
        assert!(
            contains_bytes(client_hello, b"mail.invalid"),
            "the ClientHello must name smtp_host"
        );
        Ok(())
    }

    #[test]
    fn quiet_hours_detect_overnight_window() {
        let mut config = crate::config::Config::default();
        config.notifications.quiet_hours_enabled = true;
        config.notifications.quiet_hours_start_local = "22:00".to_string();
        config.notifications.quiet_hours_end_local = "08:00".to_string();

        assert!(quiet_hours_active(
            &config.notifications,
            scheduled_test_time(23, 30)
        ));
        assert!(quiet_hours_active(
            &config.notifications,
            scheduled_test_time(7, 45)
        ));
        assert!(!quiet_hours_active(
            &config.notifications,
            scheduled_test_time(12, 0)
        ));
    }

    #[test]
    fn quiet_hours_do_not_suppress_failures() {
        assert!(!quiet_hours_suppress_event(
            crate::config::NOTIFICATION_EVENT_ENCODE_FAILED
        ));
        assert!(quiet_hours_suppress_event(
            crate::config::NOTIFICATION_EVENT_ENCODE_COMPLETED
        ));
    }

    #[test]
    fn ipv4_mapped_ipv6_internal_addresses_classify_as_private()
    -> std::result::Result<(), std::net::AddrParseError> {
        // IPv4-mapped IPv6 must be resolved to the embedded IPv4 address so
        // the SSRF guard cannot be bypassed via `::ffff:a.b.c.d` literals.
        for raw in [
            "::ffff:169.254.169.254", // cloud metadata
            "::ffff:127.0.0.1",       // loopback
            "::ffff:10.0.0.1",        // RFC1918
            "::ffff:192.168.1.1",     // RFC1918
        ] {
            let ip: IpAddr = raw.parse()?;
            assert!(is_private_ip(ip), "{raw} must classify as private");
        }
        // A mapped public address must still be allowed.
        let public: IpAddr = "::ffff:8.8.8.8".parse()?;
        assert!(!is_private_ip(public), "mapped public IP must stay public");
        Ok(())
    }

    #[test]
    fn resolved_address_check_refuses_a_host_with_any_private_address()
    -> std::result::Result<(), std::net::AddrParseError> {
        let public: IpAddr = "203.0.113.5".parse()?;
        let public_v6: IpAddr = "2001:db8::5".parse()?;
        for private in ["127.0.0.1", "10.0.0.1", "169.254.169.254", "::1", "fd00::1"] {
            let private: IpAddr = private.parse()?;
            for set in [vec![public, private], vec![private, public]] {
                assert!(
                    check_resolved_ips(set.clone(), false).is_err(),
                    "{set:?} must be refused without allow_local_notifications"
                );
                assert_eq!(
                    check_resolved_ips(set.clone(), true).ok(),
                    Some(set),
                    "allow_local_notifications keeps every address"
                );
            }
        }
        assert_eq!(
            check_resolved_ips(vec![public, public_v6], false).ok(),
            Some(vec![public, public_v6])
        );
        assert!(check_resolved_ips(Vec::new(), true).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn test_webhook_errors_on_non_success()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_notifications_test_{}.db", token));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let mut test_config = crate::config::Config::default();
        test_config.notifications.allow_local_notifications = true;
        let config = Arc::new(RwLock::new(test_config));
        let manager = NotificationManager::new(db, config);

        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                // Some CI/sandbox environments deny opening loopback sockets.
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        let addr = listener.local_addr()?;

        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let response = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let target = NotificationTarget {
            id: 0,
            name: "test".to_string(),
            target_type: "webhook".to_string(),
            config_json: serde_json::json!({ "url": format!("http://{}", addr) }).to_string(),
            events: "[]".to_string(),
            enabled: true,
            created_at: chrono::Utc::now(),
        };
        let event = NotifiableEvent::JobStateChanged {
            job_id: 1,
            status: crate::db::JobState::Failed,
        };

        let result = manager.send(&target, &event).await;
        assert!(result.is_err());

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn webhook_payload_includes_structured_explanations()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_notifications_payload_test_{}.db", token));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let _ = db
            .enqueue_job(
                std::path::Path::new("notify-input.mkv"),
                std::path::Path::new("notify-output.mkv"),
                std::time::SystemTime::UNIX_EPOCH,
            )
            .await?;
        let job = db
            .get_job_by_input_path("notify-input.mkv")
            .await?
            .ok_or("missing job")?;
        db.update_job_status(job.id, JobState::Failed).await?;
        db.add_decision(job.id, "skip", "planning_failed|error=boom")
            .await?;
        db.upsert_job_failure_explanation(
            job.id,
            &crate::explanations::failure_from_summary("Unknown encoder 'missing_encoder'"),
        )
        .await?;

        let mut test_config = crate::config::Config::default();
        test_config.notifications.allow_local_notifications = true;
        let config = Arc::new(RwLock::new(test_config));
        let manager = NotificationManager::new(db, config);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let body_task = tokio::spawn(async move {
            let (mut socket, _) = match listener.accept().await {
                Ok(socket) => socket,
                Err(err) => return Err::<String, std::io::Error>(err),
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await?;
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
                if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let response = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
            socket.write_all(response.as_bytes()).await?;
            Ok(String::from_utf8_lossy(&buf).to_string())
        });

        let target = NotificationTarget {
            id: 0,
            name: "test".to_string(),
            target_type: "webhook".to_string(),
            config_json: serde_json::json!({ "url": format!("http://{}", addr) }).to_string(),
            events: "[\"failed\"]".to_string(),
            enabled: true,
            created_at: chrono::Utc::now(),
        };
        let event = NotifiableEvent::JobStateChanged {
            job_id: job.id,
            status: JobState::Failed,
        };

        manager.send(&target, &event).await?;
        let request = body_task.await??;
        let body = request
            .split("\r\n\r\n")
            .nth(1)
            .ok_or("missing request body")?;
        let payload: serde_json::Value = serde_json::from_str(body)?;
        assert_eq!(
            payload["failure_explanation"]["code"].as_str(),
            Some("encoder_unavailable")
        );
        assert_eq!(
            payload["decision_explanation"]["code"].as_str(),
            Some("planning_failed")
        );

        drop(manager);
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn daily_summary_retries_after_failed_delivery_and_marks_success()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!("alchemist_notifications_daily_retry_{}.db", token));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let mut test_config = crate::config::Config::default();
        test_config.notifications.allow_local_notifications = true;
        test_config.notifications.daily_summary_time_local = "09:00".to_string();
        let config = Arc::new(RwLock::new(test_config));
        let manager = NotificationManager::new(db.clone(), config);

        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        let addr = listener.local_addr()?;
        add_daily_summary_webhook_target(&db, addr).await?;

        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_task = request_count.clone();
        let listener_task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let index = request_count_task.fetch_add(1, Ordering::SeqCst);
                let response = if index == 0 {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
                };
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let first_now = scheduled_test_time(9, 5);
        manager.maybe_send_daily_summary_at(first_now).await?;
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            db.get_preference(DAILY_SUMMARY_LAST_SUCCESS_KEY).await?,
            None
        );

        manager
            .maybe_send_daily_summary_at(first_now + chrono::Duration::minutes(1))
            .await?;
        assert_eq!(request_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            db.get_preference(DAILY_SUMMARY_LAST_SUCCESS_KEY).await?,
            Some(first_now.format("%Y-%m-%d").to_string())
        );

        listener_task.abort();
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn daily_summary_is_restart_safe_after_successful_delivery()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!(
            "alchemist_notifications_daily_restart_{}.db",
            token
        ));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let mut test_config = crate::config::Config::default();
        test_config.notifications.allow_local_notifications = true;
        test_config.notifications.daily_summary_time_local = "09:00".to_string();
        let config = Arc::new(RwLock::new(test_config));

        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        let addr = listener.local_addr()?;
        add_daily_summary_webhook_target(&db, addr).await?;

        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_task = request_count.clone();
        let listener_task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                request_count_task.fetch_add(1, Ordering::SeqCst);
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        let first_now = scheduled_test_time(9, 2);
        let manager = NotificationManager::new(db.clone(), config.clone());
        manager.maybe_send_daily_summary_at(first_now).await?;
        assert_eq!(request_count.load(Ordering::SeqCst), 1);

        let restarted_manager = NotificationManager::new(db.clone(), config.clone());
        restarted_manager
            .maybe_send_daily_summary_at(first_now + chrono::Duration::minutes(10))
            .await?;
        assert_eq!(request_count.load(Ordering::SeqCst), 1);

        listener_task.abort();
        let _ = std::fs::remove_file(db_path);
        Ok(())
    }

    #[tokio::test]
    async fn daily_summary_marks_day_sent_when_no_targets_are_eligible()
    -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut db_path = std::env::temp_dir();
        let token: u64 = rand::random();
        db_path.push(format!(
            "alchemist_notifications_daily_no_targets_{}.db",
            token
        ));

        let db = Db::new(db_path.to_string_lossy().as_ref()).await?;
        let mut test_config = crate::config::Config::default();
        test_config.notifications.daily_summary_time_local = "09:00".to_string();
        let config = Arc::new(RwLock::new(test_config));
        let manager = NotificationManager::new(db.clone(), config);

        let now = scheduled_test_time(9, 1);
        manager.maybe_send_daily_summary_at(now).await?;
        assert_eq!(
            db.get_preference(DAILY_SUMMARY_LAST_SUCCESS_KEY).await?,
            Some(now.format("%Y-%m-%d").to_string())
        );

        let _ = std::fs::remove_file(db_path);
        Ok(())
    }
}

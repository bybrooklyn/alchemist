use crate::config::{Config, NotificationTargetConfig};
use crate::db::Db;
use crate::error::{AlchemistError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsBundleResponse {
    pub settings: Config,
    pub source_of_truth: String,
    pub projection_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsConfigResponse {
    pub raw_toml: String,
    pub normalized: Config,
    pub source_of_truth: String,
    pub projection_status: String,
}

pub async fn project_config_to_db(db: &Db, config: &Config) -> Result<()> {
    // Single transaction across every projection table (RG-21): callers
    // report one error and the database still matches either the old or
    // the new config, never a mix.
    db.replace_config_projection(config).await
}

pub async fn save_config_and_project(db: &Db, config_path: &Path, config: &Config) -> Result<()> {
    config
        .save(config_path)
        .map_err(|err| AlchemistError::Config(err.to_string()))?;
    project_config_to_db(db, config).await
}

pub async fn load_and_project(db: &Db, config_path: &Path) -> Result<Config> {
    let config =
        Config::load(config_path).map_err(|err| AlchemistError::Config(err.to_string()))?;
    project_config_to_db(db, &config).await?;
    Ok(config)
}

pub fn load_raw_config(config_path: &Path) -> Result<String> {
    if !config_path.exists() {
        let default = Config::default();
        return toml::to_string_pretty(&default)
            .map_err(|err| AlchemistError::Config(err.to_string()));
    }

    std::fs::read_to_string(config_path).map_err(AlchemistError::Io)
}

pub fn parse_raw_config(raw_toml: &str) -> Result<Config> {
    let mut config = deserialize_raw_config(raw_toml)?;
    finish_raw_config(&mut config)?;
    Ok(config)
}

/// First half of [`parse_raw_config`]: deserialize and fold legacy
/// notification fields into targets. Write paths restore masked secrets
/// between this and [`finish_raw_config`].
pub fn deserialize_raw_config(raw_toml: &str) -> Result<Config> {
    let mut config: Config =
        toml::from_str(raw_toml).map_err(|err| AlchemistError::Config(err.to_string()))?;
    config.migrate_legacy_notifications();
    Ok(config)
}

/// Second half of [`parse_raw_config`]: environment overrides and validation.
pub fn finish_raw_config(config: &mut Config) -> Result<()> {
    config.apply_env_overrides();
    config
        .validate()
        .map_err(|err| AlchemistError::Config(err.to_string()))
}

pub async fn apply_raw_config(db: &Db, config_path: &Path, raw_toml: &str) -> Result<Config> {
    let config = parse_raw_config(raw_toml)?;
    save_config_and_project(db, config_path, &config).await?;
    Ok(config)
}

pub fn bundle_response(config: Config) -> SettingsBundleResponse {
    let mut settings = config;
    settings.canonicalize_for_save();
    mask_config_secrets(&mut settings);
    SettingsBundleResponse {
        settings,
        source_of_truth: "toml".to_string(),
        projection_status: "synced".to_string(),
    }
}

/// Sentinel returned on reads in place of a stored outbound secret
/// (webhook URLs, tokens, passwords). Write paths treat this value as
/// "unchanged" and restore the stored secret instead of persisting the
/// mask (SEC-4).
pub const MASKED_SECRET: &str = "********";

/// `config_json` keys whose values are outbound secrets and must never be
/// echoed back on a read. `webhook_url` is included deliberately: a Discord
/// webhook URL embeds the token, so the URL itself is the secret.
/// `access_token` is the ntfy credential.
const SECRET_KEYS: &[&str] = &[
    "access_token",
    "app_token",
    "auth_token",
    "bot_token",
    "password",
    "smtp_password",
    "webhook_url",
];

/// `config_json` keys that decide where a target's secret is sent. A masked
/// secret is only restored when every one of these is unchanged, so a write
/// cannot point a stored secret at a new endpoint (P2-68). Discord webhooks
/// have none: the webhook URL is both the endpoint and the secret.
fn notification_endpoint_keys(target_type: &str) -> &'static [&'static str] {
    match target_type {
        "discord_webhook" | "discord" => &[],
        "discord_bot" => &["channel_id"],
        "gotify" => &["server_url"],
        "ntfy" => &["server_url", "topic"],
        "webhook" => &["url"],
        "telegram" => &["chat_id"],
        "email" => &["smtp_host", "smtp_port", "security", "username"],
        _ => &[
            "server_url",
            "url",
            "smtp_host",
            "smtp_port",
            "security",
            "topic",
            "chat_id",
            "channel_id",
        ],
    }
}

/// A masked secret that a write path refused to restore. The request must
/// carry the real secret instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskedSecretError {
    code: &'static str,
    message: String,
}

impl MaskedSecretError {
    fn notification(message: String) -> Self {
        Self {
            code: "NOTIFICATION_SECRET_REQUIRED",
            message,
        }
    }

    fn integration(message: String) -> Self {
        Self {
            code: "INTEGRATION_SECRET_REQUIRED",
            message,
        }
    }

    /// API error code for the response.
    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for MaskedSecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MaskedSecretError {}

/// Replace every secret-bearing value in a notification target's
/// `config_json` (plus the legacy top-level credential fields) with
/// [`MASKED_SECRET`]. Only non-empty strings are masked so absent or empty
/// values keep their shape.
pub fn mask_notification_target_secrets(target: &mut NotificationTargetConfig) {
    mask_notification_config_json(&mut target.config_json);
    if target
        .auth_token
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        target.auth_token = Some(MASKED_SECRET.into());
    }
    if target
        .endpoint_url
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        target.endpoint_url = Some(MASKED_SECRET.into());
    }
}

/// Mask secret-bearing keys inside a raw notification `config_json` value.
/// Used by response paths that echo the stored JSON blob directly.
pub fn mask_notification_config_json(config_json: &mut JsonValue) {
    if let Some(config_map) = config_json.as_object_mut() {
        for key in SECRET_KEYS {
            let masked = config_map
                .get(*key)
                .and_then(JsonValue::as_str)
                .is_some_and(|value| !value.is_empty());
            if masked {
                config_map.insert((*key).to_string(), JsonValue::String(MASKED_SECRET.into()));
            }
        }
    }
}

/// Whether any secret-bearing field of `target` holds [`MASKED_SECRET`].
fn notification_target_has_mask(target: &NotificationTargetConfig) -> bool {
    target.auth_token.as_deref() == Some(MASKED_SECRET)
        || target.endpoint_url.as_deref() == Some(MASKED_SECRET)
        || target.config_json.as_object().is_some_and(|map| {
            SECRET_KEYS
                .iter()
                .any(|key| map.get(*key).and_then(JsonValue::as_str) == Some(MASKED_SECRET))
        })
}

/// A `config_json` value as compared for "endpoint unchanged": trimmed
/// strings, numbers as text, and a missing key equal to an empty string.
fn endpoint_value(config_json: &JsonValue, key: &str) -> String {
    match config_json.get(key) {
        Some(JsonValue::String(value)) => value.trim().to_string(),
        Some(JsonValue::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Restore secrets masked by [`mask_notification_target_secrets`] from the
/// previously stored target. Any field still holding [`MASKED_SECRET`] takes
/// back the stored value; every other field is left untouched, so a client
/// can rotate a secret by sending a new value.
///
/// A masked secret is only restored when the fields that decide where it is
/// sent (see [`notification_endpoint_keys`]) are unchanged; otherwise the
/// write is refused, so a request cannot send a stored secret to an endpoint
/// of its choosing (P2-68).
pub fn restore_masked_notification_target(
    target: &mut NotificationTargetConfig,
    stored: &NotificationTargetConfig,
) -> std::result::Result<(), MaskedSecretError> {
    if !notification_target_has_mask(target) {
        return Ok(());
    }
    if let Some(key) = changed_endpoint_key(target, stored) {
        return Err(endpoint_changed_error(&target.name, key));
    }

    if target.auth_token.as_deref() == Some(MASKED_SECRET) {
        target.auth_token.clone_from(&stored.auth_token);
    }
    if target.endpoint_url.as_deref() == Some(MASKED_SECRET) {
        target.endpoint_url.clone_from(&stored.endpoint_url);
    }
    if let Some(config_map) = target.config_json.as_object_mut() {
        let stored_map = stored.config_json.as_object();
        for key in SECRET_KEYS {
            if config_map.get(*key).and_then(JsonValue::as_str) != Some(MASKED_SECRET) {
                continue;
            }
            match stored_map.and_then(|map| map.get(*key)) {
                Some(prior) => {
                    config_map.insert((*key).to_string(), prior.clone());
                }
                None => {
                    config_map.remove(*key);
                }
            }
        }
    }
    Ok(())
}

/// The first endpoint key whose value differs between `target` and `stored`.
fn changed_endpoint_key(
    target: &NotificationTargetConfig,
    stored: &NotificationTargetConfig,
) -> Option<&'static str> {
    notification_endpoint_keys(&target.target_type)
        .iter()
        .copied()
        .find(|key| {
            endpoint_value(&target.config_json, key) != endpoint_value(&stored.config_json, key)
        })
}

fn endpoint_changed_error(target_name: &str, key: &str) -> MaskedSecretError {
    MaskedSecretError::notification(format!(
        "Notification target '{target_name}': {key} changed, so the saved secret is not \
         sent to it. Re-enter the secret when changing the endpoint."
    ))
}

/// Restore the masked secrets of `target` from a stored target with the same
/// name and type. Among several such targets (names need not be unique) the
/// first one not already `claimed` whose endpoint matches is used, and is
/// marked claimed, so duplicates each get their own secret back. A masked
/// secret with no matching stored target (a changed endpoint, or a new or
/// renamed target) is refused rather than saved or sent as the literal mask.
fn claim_and_restore_notification_target(
    target: &mut NotificationTargetConfig,
    stored_targets: &[NotificationTargetConfig],
    claimed: &mut [bool],
) -> std::result::Result<(), MaskedSecretError> {
    let same_target = |candidate: &NotificationTargetConfig| {
        candidate.name == target.name && candidate.target_type == target.target_type
    };
    let matching = stored_targets
        .iter()
        .enumerate()
        .find(|(index, candidate)| {
            !claimed.get(*index).copied().unwrap_or(true)
                && same_target(candidate)
                && changed_endpoint_key(target, candidate).is_none()
        });
    if let Some((index, prior)) = matching {
        if let Some(slot) = claimed.get_mut(index) {
            *slot = true;
        }
        return restore_masked_notification_target(target, prior);
    }
    if !notification_target_has_mask(target) {
        return Ok(());
    }
    match stored_targets
        .iter()
        .find(|candidate| same_target(candidate))
    {
        Some(prior) => Err(endpoint_changed_error(
            &target.name,
            changed_endpoint_key(target, prior).unwrap_or("the endpoint"),
        )),
        None => Err(MaskedSecretError::notification(format!(
            "Notification target '{}' has a masked secret ({MASKED_SECRET}) but no \
             saved secret to restore. Enter the secret.",
            target.name
        ))),
    }
}

/// Restore the masked secrets of a single `target` (the test endpoint) from
/// the stored target with the same name, type and endpoint. See
/// [`claim_and_restore_notification_target`].
pub fn restore_notification_target_from(
    target: &mut NotificationTargetConfig,
    stored_targets: &[NotificationTargetConfig],
) -> std::result::Result<(), MaskedSecretError> {
    let mut claimed = vec![false; stored_targets.len()];
    claim_and_restore_notification_target(target, stored_targets, &mut claimed)
}

/// Mask secrets on every notification target in a config.
fn mask_config_notification_targets(config: &mut Config) {
    for target in &mut config.notifications.targets {
        mask_notification_target_secrets(target);
    }
}

fn mask_string(value: &mut String) {
    if !value.is_empty() {
        *value = MASKED_SECRET.to_string();
    }
}

/// Mask every outbound secret in a config: notification target secrets, the
/// legacy `notifications.discord_webhook`, and the Radarr/Sonarr API keys.
/// Used by every path that returns a config (settings bundle, raw config
/// editor, the `config_updated` SSE event).
pub fn mask_config_secrets(config: &mut Config) {
    mask_config_notification_targets(config);
    if let Some(discord_webhook) = config.notifications.discord_webhook.as_mut() {
        mask_string(discord_webhook);
    }
    for connection in [
        config.integrations.radarr.as_mut(),
        config.integrations.sonarr.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        mask_string(&mut connection.api_key);
    }
}

/// Restore a masked Radarr/Sonarr API key from the stored connection when its
/// URL is unchanged.
fn restore_arr_api_key(
    name: &str,
    connection: Option<&mut crate::config::ArrConnection>,
    stored: Option<&crate::config::ArrConnection>,
) -> std::result::Result<(), MaskedSecretError> {
    let Some(connection) = connection else {
        return Ok(());
    };
    if connection.api_key != MASKED_SECRET {
        return Ok(());
    }
    match stored {
        Some(prior) if prior.url.trim() == connection.url.trim() => {
            connection.api_key.clone_from(&prior.api_key);
            Ok(())
        }
        Some(_) => Err(MaskedSecretError::integration(format!(
            "integrations.{name}.url changed, so the saved API key is not sent to it. \
             Re-enter the API key when changing the URL."
        ))),
        None => Err(MaskedSecretError::integration(format!(
            "integrations.{name}.api_key is masked ({MASKED_SECRET}) but there is no \
             saved API key to restore. Enter the API key."
        ))),
    }
}

/// Restore every masked secret in `payload` from `stored`, the config that is
/// live now. Used by every write path that accepts a whole config after the
/// client read a masked one (settings bundle PUT, raw config PUT, setup
/// completion), so a GET → PUT round-trip keeps the real secrets, and a
/// mask can never be saved over one. Fails when a mask cannot be restored
/// safely; the caller must then discard `payload`, which may be partly
/// restored.
pub fn restore_masked_config_secrets(
    payload: &mut Config,
    stored: &Config,
) -> std::result::Result<(), MaskedSecretError> {
    let mut claimed = vec![false; stored.notifications.targets.len()];
    for target in &mut payload.notifications.targets {
        claim_and_restore_notification_target(target, &stored.notifications.targets, &mut claimed)?;
    }
    if payload.notifications.discord_webhook.as_deref() == Some(MASKED_SECRET) {
        // The legacy Discord webhook URL is both endpoint and secret, so a
        // mask can only mean "unchanged".
        payload
            .notifications
            .discord_webhook
            .clone_from(&stored.notifications.discord_webhook);
    }
    restore_arr_api_key(
        "radarr",
        payload.integrations.radarr.as_mut(),
        stored.integrations.radarr.as_ref(),
    )?;
    restore_arr_api_key(
        "sonarr",
        payload.integrations.sonarr.as_mut(),
        stored.integrations.sonarr.as_ref(),
    )?;
    Ok(())
}

/// Replace a non-empty string value under `key` with [`MASKED_SECRET`].
/// Returns whether anything changed.
fn mask_toml_string(table: &mut toml::Table, key: &str) -> bool {
    match table.get_mut(key) {
        Some(toml::Value::String(value)) if !value.is_empty() && value != MASKED_SECRET => {
            *value = MASKED_SECRET.to_string();
            true
        }
        _ => false,
    }
}

/// Mask the outbound secrets in raw config TOML for the config editor: the
/// same fields [`mask_config_secrets`] masks, found in the file's own
/// layout. A file without secrets is returned verbatim; one with secrets is
/// re-serialized with key order kept (comments are lost, as they are on any
/// save). TOML that does not parse is an error: the text is never returned
/// unmasked.
pub fn mask_raw_config_secrets(raw_toml: &str) -> Result<String> {
    let mut table: toml::Table = toml::from_str(raw_toml)
        .map_err(|err| AlchemistError::Config(format!("config file is not valid TOML: {err}")))?;
    let mut changed = false;

    if let Some(notifications) = table
        .get_mut("notifications")
        .and_then(toml::Value::as_table_mut)
    {
        changed |= mask_toml_string(notifications, "discord_webhook");
        if let Some(targets) = notifications
            .get_mut("targets")
            .and_then(toml::Value::as_array_mut)
        {
            for target in targets.iter_mut().filter_map(toml::Value::as_table_mut) {
                changed |= mask_toml_string(target, "auth_token");
                changed |= mask_toml_string(target, "endpoint_url");
                if let Some(config_json) = target
                    .get_mut("config_json")
                    .and_then(toml::Value::as_table_mut)
                {
                    for key in SECRET_KEYS {
                        changed |= mask_toml_string(config_json, key);
                    }
                }
            }
        }
    }
    if let Some(integrations) = table
        .get_mut("integrations")
        .and_then(toml::Value::as_table_mut)
    {
        for name in ["radarr", "sonarr"] {
            if let Some(connection) = integrations
                .get_mut(name)
                .and_then(toml::Value::as_table_mut)
            {
                changed |= mask_toml_string(connection, "api_key");
            }
        }
    }

    if !changed {
        return Ok(raw_toml.to_string());
    }
    toml::to_string_pretty(&table).map_err(|err| AlchemistError::Config(err.to_string()))
}

/// Response for the raw config editor. `raw_toml` must already be masked
/// with [`mask_raw_config_secrets`]; `normalized` is masked here.
pub fn config_response(raw_toml: String, normalized: Config) -> SettingsConfigResponse {
    let mut normalized = normalized;
    normalized.canonicalize_for_save();
    mask_config_secrets(&mut normalized);
    SettingsConfigResponse {
        raw_toml,
        normalized,
        source_of_truth: "toml".to_string(),
        projection_status: "synced".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ArrConnection;

    fn target(name: &str, target_type: &str, config_json: JsonValue) -> NotificationTargetConfig {
        NotificationTargetConfig {
            name: name.to_string(),
            target_type: target_type.to_string(),
            config_json,
            endpoint_url: None,
            auth_token: None,
            events: vec!["encode.completed".to_string()],
            enabled: true,
        }
    }

    fn arr(url: &str, api_key: &str) -> ArrConnection {
        ArrConnection {
            url: url.to_string(),
            api_key: api_key.to_string(),
            remote_root: None,
            local_root: None,
        }
    }

    #[test]
    fn ntfy_access_token_is_masked() {
        let ntfy_json = serde_json::json!({
            "server_url": "https://ntfy.example.com",
            "topic": "alchemist",
            "access_token": "tk_NTFYSECRET"
        });
        let mut ntfy = target("ntfy", "ntfy", ntfy_json.clone());
        mask_notification_target_secrets(&mut ntfy);
        assert_eq!(ntfy.config_json["access_token"], MASKED_SECRET);
        assert_eq!(ntfy.config_json["server_url"], "https://ntfy.example.com");

        let mut config = Config::default();
        config.notifications.targets = vec![target("ntfy", "ntfy", ntfy_json)];
        let bundle = serde_json::to_string(&bundle_response(config).settings).unwrap_or_default();
        assert!(!bundle.contains("NTFYSECRET"), "{bundle}");
    }

    #[test]
    fn masked_secret_is_restored_only_when_the_endpoint_is_unchanged() {
        let stored = target(
            "Gotify",
            "gotify",
            serde_json::json!({
                "server_url": "https://gotify.example.com",
                "app_token": "GOTIFYSECRET"
            }),
        );

        let mut unchanged = target(
            "Gotify",
            "gotify",
            serde_json::json!({
                "server_url": " https://gotify.example.com ",
                "app_token": MASKED_SECRET
            }),
        );
        assert_eq!(
            restore_masked_notification_target(&mut unchanged, &stored),
            Ok(())
        );
        assert_eq!(unchanged.config_json["app_token"], "GOTIFYSECRET");

        let mut redirected = target(
            "Gotify",
            "gotify",
            serde_json::json!({
                "server_url": "https://attacker.example",
                "app_token": MASKED_SECRET
            }),
        );
        let Err(err) = restore_masked_notification_target(&mut redirected, &stored) else {
            panic!("a masked secret must not follow a changed server_url");
        };
        assert_eq!(err.code(), "NOTIFICATION_SECRET_REQUIRED");
        assert_eq!(redirected.config_json["app_token"], MASKED_SECRET);

        // A new secret with a new endpoint is an ordinary edit.
        let mut rotated = target(
            "Gotify",
            "gotify",
            serde_json::json!({
                "server_url": "https://gotify2.example.com",
                "app_token": "NEWTOKEN"
            }),
        );
        assert_eq!(
            restore_masked_notification_target(&mut rotated, &stored),
            Ok(())
        );
        assert_eq!(rotated.config_json["app_token"], "NEWTOKEN");
    }

    #[test]
    fn email_password_does_not_follow_a_changed_smtp_host_port_or_security() {
        let stored = target(
            "Mail",
            "email",
            serde_json::json!({
                "smtp_host": "smtp.example.com",
                "smtp_port": 587,
                "username": "me",
                "password": "SMTPSECRET",
                "from_address": "a@example.com",
                "to_addresses": ["b@example.com"],
                "security": "starttls"
            }),
        );
        for (key, value) in [
            ("smtp_host", serde_json::json!("smtp.attacker.example")),
            ("smtp_port", serde_json::json!(2525)),
            ("security", serde_json::json!("none")),
        ] {
            let mut changed = stored.clone();
            changed.config_json["password"] = serde_json::json!(MASKED_SECRET);
            changed.config_json[key] = value;
            assert!(
                restore_masked_notification_target(&mut changed, &stored).is_err(),
                "changing {key} must require the password again"
            );
        }
    }

    #[test]
    fn masked_secret_without_a_stored_target_is_refused() {
        let stored = vec![target(
            "Discord",
            "discord_webhook",
            serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/1/SECRET" }),
        )];
        let mut renamed = target(
            "Discord (renamed)",
            "discord_webhook",
            serde_json::json!({ "webhook_url": MASKED_SECRET }),
        );
        assert!(restore_notification_target_from(&mut renamed, &stored).is_err());

        let mut fresh = target(
            "New",
            "discord_webhook",
            serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/2/NEW" }),
        );
        assert_eq!(
            restore_notification_target_from(&mut fresh, &stored),
            Ok(())
        );
    }

    #[test]
    fn duplicate_target_names_each_get_their_own_secret_back() {
        // Target names need not be unique: two Gotify servers both called
        // "Gotify", and two Discord webhooks both called "Discord".
        let mut stored = Config::default();
        stored.notifications.targets = vec![
            target(
                "Gotify",
                "gotify",
                serde_json::json!({ "server_url": "https://a.example", "app_token": "TOKEN_A" }),
            ),
            target(
                "Gotify",
                "gotify",
                serde_json::json!({ "server_url": "https://b.example", "app_token": "TOKEN_B" }),
            ),
            target(
                "Discord",
                "discord_webhook",
                serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/1/HOOK_1" }),
            ),
            target(
                "Discord",
                "discord_webhook",
                serde_json::json!({ "webhook_url": "https://discord.com/api/webhooks/2/HOOK_2" }),
            ),
        ];

        let mut round_trip = stored.clone();
        mask_config_secrets(&mut round_trip);
        assert_eq!(
            restore_masked_config_secrets(&mut round_trip, &stored),
            Ok(())
        );
        let secrets: Vec<String> = round_trip
            .notifications
            .targets
            .iter()
            .map(|t| {
                t.config_json
                    .get("app_token")
                    .or_else(|| t.config_json.get("webhook_url"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(
            secrets,
            vec![
                "TOKEN_A",
                "TOKEN_B",
                "https://discord.com/api/webhooks/1/HOOK_1",
                "https://discord.com/api/webhooks/2/HOOK_2"
            ]
        );

        // The test endpoint picks the duplicate whose endpoint matches.
        let mut test_b = target(
            "Gotify",
            "gotify",
            serde_json::json!({ "server_url": "https://b.example", "app_token": MASKED_SECRET }),
        );
        assert_eq!(
            restore_notification_target_from(&mut test_b, &stored.notifications.targets),
            Ok(())
        );
        assert_eq!(test_b.config_json["app_token"], "TOKEN_B");
    }

    #[test]
    fn arr_api_keys_are_masked_and_restored_only_for_the_same_url() {
        let mut stored = Config::default();
        stored.integrations.radarr = Some(arr("http://radarr:7878", "RADARRKEY"));
        stored.integrations.sonarr = Some(arr("http://sonarr:8989", "SONARRKEY"));

        let mut masked = stored.clone();
        mask_config_secrets(&mut masked);
        let text = serde_json::to_string(&masked).unwrap_or_default();
        assert!(!text.contains("RADARRKEY") && !text.contains("SONARRKEY"));

        let mut round_trip = masked.clone();
        assert_eq!(
            restore_masked_config_secrets(&mut round_trip, &stored),
            Ok(())
        );
        assert_eq!(
            round_trip.integrations.radarr.map(|c| c.api_key).as_deref(),
            Some("RADARRKEY")
        );

        let mut redirected = masked;
        if let Some(radarr) = redirected.integrations.radarr.as_mut() {
            radarr.url = "http://attacker.example".to_string();
        }
        let Err(err) = restore_masked_config_secrets(&mut redirected, &stored) else {
            panic!("a masked API key must not follow a changed URL");
        };
        assert_eq!(err.code(), "INTEGRATION_SECRET_REQUIRED");
    }

    #[test]
    fn raw_config_secrets_are_masked_in_place() {
        let raw = r#"
# hand-written comment
[system]
metrics_enabled = true

[[notifications.targets]]
name = "Telegram"
target_type = "telegram"
events = ["encode.completed"]
config_json = { bot_token = "123:TELEGRAMSECRET", chat_id = "42" }

[integrations.radarr]
url = "http://radarr:7878"
api_key = "RADARRKEY"
"#;
        let masked = match mask_raw_config_secrets(raw) {
            Ok(masked) => masked,
            Err(err) => panic!("valid TOML must mask: {err}"),
        };
        assert!(!masked.contains("TELEGRAMSECRET"), "{masked}");
        assert!(!masked.contains("RADARRKEY"), "{masked}");
        assert!(masked.contains("chat_id = \"42\""), "{masked}");
        assert!(masked.contains("http://radarr:7878"), "{masked}");
        // Document order is kept.
        let system = masked.find("[system]").unwrap_or(usize::MAX);
        let radarr = masked.find("radarr").unwrap_or(0);
        assert!(system < radarr, "{masked}");

        // Nothing to mask: the file comes back verbatim, comments included.
        let plain = "# keep me\n[system]\nmetrics_enabled = true\n";
        assert_eq!(mask_raw_config_secrets(plain).ok().as_deref(), Some(plain));

        // Unparseable text is an error, never echoed back.
        assert!(mask_raw_config_secrets("api_key = \"RADARRKEY\"\n[[[").is_err());
    }
}

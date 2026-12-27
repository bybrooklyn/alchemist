//! Secret redaction for anything that gets persisted to the log store or
//! emitted to operators. Heuristic and conservative: it targets known
//! token-bearing keys and webhook URL shapes rather than trying to catch
//! everything. Dependency-free (no regex) and length-preserving on ASCII so
//! byte offsets stay aligned with the lowercased scan copy.

/// Keys whose value is treated as a secret in `key=value` / `key: value` form
/// (query params, cookies, headers, config dumps). Lower-case; matched
/// case-insensitively at a word boundary.
const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "alchemist_session",
    "access_token",
    "refresh_token",
    "client_secret",
    "webhook_token",
    "x-api-key",
    "api_key",
    "apikey",
    "api-key",
    "password",
    "passwd",
    "secret",
    "token",
    "bearer",
];

const MASK: &str = "***";

/// Redact likely secrets from a string.
pub fn redact_secrets(input: &str) -> String {
    redact_webhook_urls(&redact_key_values(input))
}

fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_value_delimiter(b: u8, mask_through_spaces: bool) -> bool {
    // `authorization`/`bearer` values are a whole credential ("Bearer <token>")
    // and must be masked through internal spaces, stopping only at a real
    // boundary, so the token itself never leaks.
    let space = matches!(b, b' ' | b'\t');
    if space && mask_through_spaces {
        return false;
    }
    matches!(
        b,
        b' ' | b'\t'
            | b'\n'
            | b'\r'
            | b'&'
            | b','
            | b';'
            | b'"'
            | b'\''
            | b')'
            | b']'
            | b'}'
            | b'\\'
    )
}

/// Offset after the quote at `at`, which may be escaped (`\"`), or `at` itself
/// when there is no quote.
fn skip_quote(bytes: &[u8], at: usize) -> usize {
    match (bytes.get(at), bytes.get(at + 1)) {
        (Some(b'"' | b'\''), _) => at + 1,
        (Some(b'\\'), Some(b'"' | b'\'')) => at + 2,
        _ => at,
    }
}

fn utf8_len(first: u8) -> usize {
    match first {
        b if b < 0x80 => 1,
        b if b >= 0xF0 => 4,
        b if b >= 0xE0 => 3,
        b if b >= 0xC0 => 2,
        _ => 1,
    }
}

/// Masks the value following any `SENSITIVE_KEYS` entry joined by `=` or `:`.
fn redact_key_values(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let bytes = input.as_bytes();
    let mut result = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !is_key_char(bytes[i - 1]);
        if boundary
            && let Some(key) = SENSITIVE_KEYS
                .iter()
                .find(|key| lower_bytes[i..].starts_with(key.as_bytes()))
        {
            let after_key = i + key.len();
            // The match must end at a word boundary so `token` does not match
            // inside `tokenizer`.
            let ends_cleanly = after_key >= bytes.len() || !is_key_char(bytes[after_key]);
            if ends_cleanly {
                let mask_through_spaces = matches!(*key, "authorization" | "bearer");
                // A JSON key is followed by its closing quote, which is escaped
                // when the JSON is itself inside a string.
                let after_quote = skip_quote(bytes, after_key);
                let json_key = after_quote > after_key;
                let mut j = after_quote;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                    j += 1;
                    let mut quoted_value = false;
                    while j < bytes.len() {
                        let next = skip_quote(bytes, j);
                        if next > j {
                            quoted_value = true;
                            j = next;
                        } else if bytes[j] == b' ' {
                            j += 1;
                        } else {
                            break;
                        }
                    }
                    let value_start = j;
                    // `"token":null` and `"token":7` hold no secret, and a bare
                    // `***` there would leave invalid JSON behind.
                    if json_key && !quoted_value {
                        result.push_str(&input[i..value_start]);
                        i = value_start;
                        continue;
                    }
                    while j < bytes.len() && !is_value_delimiter(bytes[j], mask_through_spaces) {
                        j += 1;
                    }
                    if j > value_start {
                        result.push_str(&input[i..value_start]);
                        result.push_str(MASK);
                        i = j;
                        continue;
                    }
                }
            }
        }

        let len = utf8_len(bytes[i]);
        result.push_str(&input[i..(i + len).min(bytes.len())]);
        i += len;
    }

    result
}

/// Masks the token segment of well-known webhook URLs whose secret is carried in
/// the path (Discord, Slack, Telegram), which the key/value pass cannot see.
fn redact_webhook_urls(input: &str) -> String {
    input
        .split_inclusive(char::is_whitespace)
        .map(|chunk| {
            let trimmed = chunk.trim_end();
            let trailing = &chunk[trimmed.len()..];
            match mask_webhook_token(trimmed) {
                Some(masked) => format!("{masked}{trailing}"),
                None => chunk.to_string(),
            }
        })
        .collect()
}

/// Returns the URL with its embedded secret masked, or `None` if it is not a
/// recognised token-bearing URL. ASCII lowercasing is length-preserving so byte
/// offsets found in the lowercased copy line up with the original.
fn mask_webhook_token(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();

    // Discord webhooks carry the token in `/api/webhooks/{id}/{token}`. The
    // token may be followed by `/slack`, `/github`, or a `?` query string, so
    // anchor the mask to the prefix and stop at the next `/` or `?` instead of
    // masking only the final path segment (which would leave the token exposed
    // for the `/slack` and `/github` variants).
    for marker in ["discord.com/api/webhooks/", "discordapp.com/api/webhooks/"] {
        if let Some(pos) = lower.find(marker) {
            let id_start = pos + marker.len();
            // Skip past the webhook id segment to the token.
            if let Some(rel_slash) = url.get(id_start..)?.find('/') {
                let token_start = id_start + rel_slash + 1;
                let token_end = token_end_from(url, token_start);
                if token_end > token_start {
                    return Some(format!(
                        "{}{}{}",
                        &url[..token_start],
                        MASK,
                        &url[token_end..]
                    ));
                }
            }
            return None;
        }
    }

    // Telegram Bot API carries the token in `api.telegram.org/bot{token}/...`.
    const TELEGRAM_MARKER: &str = "api.telegram.org/bot";
    if let Some(pos) = lower.find(TELEGRAM_MARKER) {
        let token_start = pos + TELEGRAM_MARKER.len();
        let token_end = token_end_from(url, token_start);
        if token_end > token_start {
            return Some(format!(
                "{}{}{}",
                &url[..token_start],
                MASK,
                &url[token_end..]
            ));
        }
        return None;
    }

    // Slack incoming webhooks carry the secret as the final path segment.
    const SLACK_MARKER: &str = "hooks.slack.com/services/";
    if let Some(pos) = lower.find(SLACK_MARKER) {
        let path_start = pos + SLACK_MARKER.len();
        let path_end = path_start
            + url[path_start..]
                .find(ends_url)
                .unwrap_or(url.len() - path_start);
        let secret_start = url[..path_end].rfind('/').map_or(path_start, |idx| idx + 1);
        return Some(format!(
            "{}{}{}",
            &url[..secret_start],
            MASK,
            &url[path_end..]
        ));
    }

    None
}

/// Characters that end a URL inside surrounding text, such as the closing quote
/// of the JSON string that holds it.
fn ends_url(c: char) -> bool {
    matches!(c, '"' | '\'' | '\\' | ')' | '<' | '>')
}

/// End offset of the token that starts at `start`: the next `/` or `?`, the end
/// of the URL, or the end of the string.
fn token_end_from(url: &str, start: usize) -> usize {
    url.get(start..)
        .and_then(|rest| rest.find(|c| matches!(c, '/' | '?') || ends_url(c)))
        .map(|i| start + i)
        .unwrap_or(url.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_key_value_secrets() {
        assert_eq!(
            redact_secrets("GET /events?token=abc123&limit=5"),
            "GET /events?token=***&limit=5"
        );
        // The whole credential after `Authorization:` is masked, scheme included,
        // so the token never leaks.
        assert_eq!(
            redact_secrets("Authorization: Bearer sk-deadbeef"),
            "Authorization: ***"
        );
        assert_eq!(
            redact_secrets("Cookie: alchemist_session=ey.JWT.sig done"),
            "Cookie: alchemist_session=*** done"
        );
        assert_eq!(redact_secrets("password = hunter2"), "password = ***");
    }

    #[test]
    fn does_not_mask_lookalike_keys_or_empty_values() {
        assert_eq!(redact_secrets("tokenizer=fast"), "tokenizer=fast");
        assert_eq!(redact_secrets("a_token_count is 5"), "a_token_count is 5");
        // No value to mask.
        assert_eq!(redact_secrets("token="), "token=");
    }

    #[test]
    fn masks_path_embedded_webhook_tokens() {
        assert_eq!(
            redact_secrets("posting to https://discord.com/api/webhooks/12345/SECRETTOKEN now"),
            "posting to https://discord.com/api/webhooks/12345/*** now"
        );
        assert_eq!(
            redact_secrets("https://hooks.slack.com/services/T0/B0/XXXXYYYY"),
            "https://hooks.slack.com/services/T0/B0/***"
        );
    }

    #[test]
    fn masks_discord_slack_github_and_query_variants() {
        // `/slack` and `/github` compatibility routes must not leave the token
        // in cleartext just because a route segment follows it.
        assert_eq!(
            redact_secrets("https://discord.com/api/webhooks/12345/SECRETTOKEN/slack"),
            "https://discord.com/api/webhooks/12345/***/slack"
        );
        assert_eq!(
            redact_secrets("https://discordapp.com/api/webhooks/12345/SECRETTOKEN/github"),
            "https://discordapp.com/api/webhooks/12345/***/github"
        );
        // A query string terminates the token too.
        assert_eq!(
            redact_secrets("https://discord.com/api/webhooks/12345/SECRETTOKEN?wait=true"),
            "https://discord.com/api/webhooks/12345/***?wait=true"
        );
    }

    #[test]
    fn masks_telegram_bot_token() {
        assert_eq!(
            redact_secrets("POST https://api.telegram.org/bot123456:AA-Secret/sendMessage now"),
            "POST https://api.telegram.org/bot***/sendMessage now"
        );
    }

    /// JSON log lines are redacted after they are serialized, so masking must
    /// stop at the string it is in and leave the line parseable.
    #[test]
    fn json_log_lines_stay_valid_json() -> Result<(), serde_json::Error> {
        for (message, secret) in [
            (
                "https://discord.com/api/webhooks/1/SECRETTOKEN",
                "SECRETTOKEN",
            ),
            (
                "https://hooks.slack.com/services/T0/B0/SECRETTOKEN",
                "SECRETTOKEN",
            ),
            (
                "failed for url (https://discord.com/api/webhooks/1/SECRETTOKEN)",
                "SECRETTOKEN",
            ),
            ("https://api.telegram.org/bot123:SECRETTOKEN", "SECRETTOKEN"),
            ("password=\"hunter2\" rejected", "hunter2"),
            ("body was {\"token\":\"hunter2\",\"ok\":true}", "hunter2"),
            ("Authorization: Bearer hunter2", "hunter2"),
        ] {
            let line = serde_json::json!({
                "message": message,
                "target": "alchemist::notifications",
            })
            .to_string();
            let redacted = redact_secrets(&line);
            assert!(!redacted.contains(secret), "leaked in {redacted}");
            let parsed: serde_json::Value = serde_json::from_str(&redacted)?;
            assert_eq!(parsed["target"], "alchemist::notifications", "{redacted}");
        }
        Ok(())
    }

    #[test]
    fn masks_json_fields_named_after_secrets() -> Result<(), serde_json::Error> {
        let line = r#"{"token":"abc123","api_key":null,"password":7,"job_id":12}"#;
        let redacted = redact_secrets(line);
        let parsed: serde_json::Value = serde_json::from_str(&redacted)?;
        assert_eq!(parsed["token"], "***");
        // Only strings can hold a secret; masking a bare value would break the line.
        assert!(parsed["api_key"].is_null());
        assert_eq!(parsed["job_id"], 12);
        Ok(())
    }

    #[test]
    fn leaves_plain_text_untouched() {
        let msg = "Job 12 encoding /media/Movie (2021)/movie.mkv at 42%";
        assert_eq!(redact_secrets(msg), msg);
    }
}

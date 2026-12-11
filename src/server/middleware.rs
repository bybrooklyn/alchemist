//! Authentication, rate limiting, and security middleware.

use super::{API_REQUEST_CONTEXT, ApiRequestContext, AppState, api_error_response};
use crate::db::ApiTokenAccessLevel;
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::Response,
};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::time::Duration;
use uuid::Uuid;

/// Who an authenticated `/api` request comes from. `auth_middleware` puts it
/// in the request extensions for handlers that check each action themselves
/// (the MCP endpoint applies the REST route rules per tool).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AuthPrincipal {
    pub(crate) kind: PrincipalKind,
    /// The credential came from the session cookie, which browsers attach on
    /// their own, rather than from an `Authorization` header.
    pub(crate) via_cookie: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrincipalKind {
    Session,
    ApiToken(ApiTokenAccessLevel),
}

/// The credential that authenticated an `/api` request. `auth_middleware`
/// puts it in the request extensions so long-lived responses (the event
/// stream) can check it again and end once it stops being valid: a logout,
/// a revoked token or an expired session (P2-64).
#[derive(Clone)]
pub(crate) enum AuthCredential {
    /// The raw session token (cookie or bearer).
    Session(String),
    /// The id of an API token.
    ApiToken(i64),
}

impl std::fmt::Debug for AuthCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Session(_) => f.write_str("Session(..)"),
            Self::ApiToken(id) => f.debug_tuple("ApiToken").field(id).finish(),
        }
    }
}

impl AuthCredential {
    /// Whether the credential is still valid: the session exists and has
    /// not expired, or the token has not been revoked.
    pub(crate) async fn is_valid(&self, db: &crate::db::Db) -> crate::error::Result<bool> {
        match self {
            Self::Session(token) => Ok(db.get_session(token).await?.is_some()),
            Self::ApiToken(id) => db.api_token_is_active(*id).await,
        }
    }
}

/// Whether `principal` may make `method path` under the same rules
/// `auth_middleware` applies to REST requests.
pub(crate) fn principal_allows(principal: &AuthPrincipal, method: &Method, path: &str) -> bool {
    match principal.kind {
        PrincipalKind::Session | PrincipalKind::ApiToken(ApiTokenAccessLevel::FullAccess) => true,
        PrincipalKind::ApiToken(ApiTokenAccessLevel::ReadOnly) => {
            read_only_api_token_allows(method, path)
        }
        PrincipalKind::ApiToken(ApiTokenAccessLevel::ArrWebhook) => {
            arr_webhook_api_token_allows(method, path)
        }
        PrincipalKind::ApiToken(ApiTokenAccessLevel::Jellyfin) => {
            jellyfin_api_token_allows(method, path)
        }
    }
}

pub(crate) struct RateLimitEntry {
    pub(crate) tokens: f64,
    pub(crate) last_refill: Instant,
}

pub(crate) const LOGIN_RATE_LIMIT_CAPACITY: f64 = 10.0;
pub(crate) const LOGIN_RATE_LIMIT_REFILL_PER_SEC: f64 = 1.0;
pub(crate) const GLOBAL_RATE_LIMIT_CAPACITY: f64 = 120.0;
pub(crate) const GLOBAL_RATE_LIMIT_REFILL_PER_SEC: f64 = 60.0;

/// HSTS value sent when `system.https_only` is on: one year, without
/// `includeSubDomains`, because homelab hosts often share a parent domain
/// with services that only speak plain HTTP.
const HSTS_HEADER_VALUE: &str = "max-age=31536000";

/// Middleware to add security headers to all responses.
pub(crate) async fn security_headers_middleware(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    // Read per request so a saved settings change applies at once.
    let https_only = state.config.read().await.system.https_only;
    let mut response = next.run(request).await;
    let headers = response.headers_mut();

    // HSTS only when the operator says Alchemist is served over HTTPS
    // (P2-70). A browser that sees it over HTTPS refuses plain HTTP to this
    // host until it expires, so it stays off by default; browsers ignore it
    // on plain-HTTP responses.
    if https_only {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static(HSTS_HEADER_VALUE),
        );
    }

    // Prevent clickjacking
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));

    // Prevent MIME type sniffing
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );

    // XSS protection (legacy but still useful)
    headers.insert(
        HeaderName::from_static("x-xss-protection"),
        HeaderValue::from_static("1; mode=block"),
    );

    // Content Security Policy. script-src deliberately omits 'unsafe-inline':
    // the only first-paint script (theme bootstrap) is served as a classic
    // script from 'self' (web/public/theme-init.js), and every other script
    // Astro emits is a bundled file. Astro also injects src-less inline
    // scripts (island hydration runtime) into dist HTML; those are covered
    // per-response by a fresh nonce in `static_handler`
    // (`inject_csp_nonce`), which sets its own CSP header. This static
    // header therefore only applies where no handler set one — leave any
    // existing CSP value (e.g. the nonce-bearing page value) untouched.
    // style-src keeps 'unsafe-inline' for React inline styles.
    // scripts/check_csp_baseline.py enforces this (SEC-3).
    if !headers.contains_key(header::CONTENT_SECURITY_POLICY) {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'",
            ),
        );
    }

    // Referrer policy
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );

    // Permissions policy (restrict browser features)
    headers.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
    );

    response
}

pub(crate) async fn request_context_middleware(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| valid_request_id(value))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let context = ApiRequestContext {
        request_id: request_id.clone(),
        path,
    };

    let mut response = API_REQUEST_CONTEXT.scope(context, next.run(request)).await;
    if !response.headers().contains_key("x-request-id")
        && let Ok(value) = HeaderValue::from_str(&request_id)
    {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

fn valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
}

pub(crate) async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let normalized_path = normalize_api_path(&path);

    if state.setup_required.load(Ordering::Relaxed)
        && normalized_path != "/api/health"
        && normalized_path != "/api/ready"
    {
        let gate = if let Some(expected_token) = &state.setup_token {
            // Token mode: require `?token=<value>` regardless of client IP.
            // Percent-decode the raw query value first (browsers/clients may
            // URL-encode it) and compare in constant time so the comparison
            // cannot leak the token via response timing.
            let token_ok = req
                .uri()
                .query()
                .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("token=")))
                .map(|t| constant_time_str_eq(&percent_decode(t), expected_token.as_str()))
                .unwrap_or(false);
            if token_ok {
                LanGate::Allowed
            } else {
                LanGate::Refused
            }
        } else {
            lan_gate(&req, &state)
        };

        match gate {
            LanGate::Allowed => {}
            LanGate::Refused => {
                return api_error_response(
                    StatusCode::FORBIDDEN,
                    "SETUP_ACCESS_FORBIDDEN",
                    "Alchemist setup is only available from the local network",
                );
            }
            LanGate::RefusedUnlistedProxy => {
                return api_error_response(
                    StatusCode::FORBIDDEN,
                    "SETUP_ACCESS_FORBIDDEN",
                    "Alchemist setup is only available from the local network. This \
                     request came through a reverse proxy that is not listed in \
                     system.trusted_proxies, so the real client is unknown. Add the \
                     proxy's IP to system.trusted_proxies, or set \
                     ALCHEMIST_SETUP_TOKEN and open /setup?token=<value>, or connect \
                     to Alchemist directly from the local network.",
                );
            }
        }
    }

    // Prometheus `/metrics` is intentionally unauthenticated to match standard
    // scrape conventions, but it must only respond to local-network callers.
    // Operators behind a reverse proxy can list the proxy in `trusted_proxies`
    // so the resolved client IP is used for the LAN check.
    if normalized_path == "/metrics" {
        return match lan_gate(&req, &state) {
            LanGate::Allowed => next.run(req).await,
            LanGate::Refused => api_error_response(
                StatusCode::FORBIDDEN,
                "METRICS_LAN_ONLY",
                "Metrics are only available from the local network",
            ),
            LanGate::RefusedUnlistedProxy => api_error_response(
                StatusCode::FORBIDDEN,
                "METRICS_LAN_ONLY",
                "Metrics are only available from the local network. This request \
                 came through a reverse proxy that is not listed in \
                 system.trusted_proxies, so the real client is unknown. Add the \
                 proxy's IP to system.trusted_proxies, or scrape Alchemist directly.",
            ),
        };
    }

    // 1. API Protection: Only lock down /api routes
    if path.starts_with("/api") {
        // Public API endpoints
        if normalized_path.starts_with("/api/setup")
            || normalized_path.starts_with("/api/auth/login")
            || normalized_path.starts_with("/api/auth/logout")
            || normalized_path == "/api/health"
            || normalized_path == "/api/ready"
        {
            return next.run(req).await;
        }

        if state.setup_required.load(Ordering::Relaxed) && normalized_path == "/api/system/hardware"
        {
            return next.run(req).await;
        }
        if state.setup_required.load(Ordering::Relaxed) && normalized_path.starts_with("/api/fs/") {
            return next.run(req).await;
        }
        if state.setup_required.load(Ordering::Relaxed) && normalized_path == "/api/settings/bundle"
        {
            return next.run(req).await;
        }

        // Protected API endpoints -> Require Token
        let mut token = req
            .headers()
            .get("Authorization")
            .and_then(|h| h.to_str().ok())
            .and_then(|auth_str| auth_str.strip_prefix("Bearer ").map(str::to_string));

        let via_cookie = token.is_none();
        if token.is_none() {
            token = get_cookie_value(req.headers(), "alchemist_session");
        }

        if let Some(t) = token {
            match state.db.get_session(&t).await {
                Ok(Some(_session)) => {
                    req.extensions_mut().insert(AuthPrincipal {
                        kind: PrincipalKind::Session,
                        via_cookie,
                    });
                    req.extensions_mut().insert(AuthCredential::Session(t));
                    return next.run(req).await;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(error = %err, "session lookup failed");
                    return api_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "AUTH_BACKEND_UNAVAILABLE",
                        "Authentication backend unavailable",
                    );
                }
            }

            match state.db.get_active_api_token(&t).await {
                Ok(Some(api_token)) => {
                    let _ = state.db.update_api_token_last_used(api_token.id).await;
                    req.extensions_mut().insert(AuthPrincipal {
                        kind: PrincipalKind::ApiToken(api_token.access_level),
                        via_cookie,
                    });
                    req.extensions_mut()
                        .insert(AuthCredential::ApiToken(api_token.id));
                    match api_token.access_level {
                        ApiTokenAccessLevel::FullAccess => return next.run(req).await,
                        ApiTokenAccessLevel::ReadOnly => {
                            if read_only_api_token_allows(&method, normalized_path.as_str()) {
                                return next.run(req).await;
                            }
                            return api_error_response(
                                StatusCode::FORBIDDEN,
                                "API_TOKEN_FORBIDDEN",
                                "Forbidden",
                            );
                        }
                        ApiTokenAccessLevel::ArrWebhook => {
                            if arr_webhook_api_token_allows(&method, normalized_path.as_str()) {
                                return next.run(req).await;
                            }
                            return api_error_response(
                                StatusCode::FORBIDDEN,
                                "API_TOKEN_FORBIDDEN",
                                "Forbidden",
                            );
                        }
                        ApiTokenAccessLevel::Jellyfin => {
                            if jellyfin_api_token_allows(&method, normalized_path.as_str()) {
                                return next.run(req).await;
                            }
                            return api_error_response(
                                StatusCode::FORBIDDEN,
                                "API_TOKEN_FORBIDDEN",
                                "Forbidden",
                            );
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(error = %err, "api token lookup failed");
                    return api_error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "AUTH_BACKEND_UNAVAILABLE",
                        "Authentication backend unavailable",
                    );
                }
            }
        }

        return api_error_response(StatusCode::UNAUTHORIZED, "AUTH_REQUIRED", "Unauthorized");
    }

    // 2. Static Assets / Frontend Pages
    // Allow everything else. The frontend app (Layout.astro) handles client-side redirects
    // if the user isn't authenticated, and the backend API protects the actual data.
    next.run(req).await
}

fn normalize_api_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("/api/v1") {
        if rest.is_empty() {
            return "/api".to_string();
        }
        return format!("/api{rest}");
    }
    path.to_string()
}

/// Outcome of the LAN-only checks (setup while it is pending, `/metrics`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanGate {
    Allowed,
    Refused,
    /// Refused because the request came through a proxy that is not in
    /// `trusted_proxies`, so the real client is unknown.
    RefusedUnlistedProxy,
}

fn lan_gate(req: &Request, state: &AppState) -> LanGate {
    // A request that carries forwarding headers from a peer that is not a
    // trusted proxy evidently came through a proxy, and the real client
    // behind it is unknown. The peer's own address (typically the proxy's
    // private Docker or loopback address) says nothing about the client, so
    // it must not count as LAN. A client that adds these headers itself can
    // only lock itself out, never in.
    if let Some(peer) = ignored_forwarding_peer(req, &state.trusted_proxies) {
        warn_ignored_forwarding_once(state, peer);
        return LanGate::RefusedUnlistedProxy;
    }
    if request_is_lan(req, &state.trusted_proxies) {
        LanGate::Allowed
    } else {
        LanGate::Refused
    }
}

fn request_is_lan(req: &Request, trusted_proxies: &[IpAddr]) -> bool {
    let direct_peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| normalize_ip(info.0.ip()));
    let resolved = request_ip(req, trusted_proxies);

    // If resolved IP differs from direct peer, forwarded headers were used.
    // Warn operators so misconfigured proxies surface in logs.
    if let (Some(peer), Some(resolved_ip)) = (direct_peer, resolved)
        && peer != resolved_ip
        && is_lan_ip(resolved_ip)
    {
        tracing::warn!(
            peer_ip = %peer,
            resolved_ip = %resolved_ip,
            "Setup gate: access permitted via forwarded headers. \
             Verify your reverse proxy is forwarding client IPs correctly \
             (X-Forwarded-For / X-Real-IP). Misconfigured proxies may \
             expose setup to public traffic."
        );
    }

    resolved.is_some_and(is_lan_ip)
}

fn read_only_api_token_allows(method: &Method, path: &str) -> bool {
    // The MCP endpoint takes JSON-RPC over POST and checks each tool against
    // these same rules (see `principal_allows`). GET only answers 405 (no event
    // stream), which MCP clients probe for.
    if path == "/api/mcp" && matches!(*method, Method::POST | Method::GET | Method::HEAD) {
        return true;
    }
    if *method != Method::GET && *method != Method::HEAD {
        return false;
    }

    if path == "/api/health"
        || path == "/api/ready"
        || path == "/api/events"
        || path == "/api/stats"
        || path == "/api/stats/aggregated"
        || path == "/api/stats/queue-eta"
        || path == "/api/stats/daily"
        || path == "/api/stats/detailed"
        || path == "/api/stats/savings"
        || path == "/api/jobs"
        || path == "/api/jobs/table"
        || path == "/api/logs/history"
        || path == "/api/engine/status"
        || path == "/api/engine/mode"
        || path == "/api/system/resources"
        || path == "/api/system/info"
        || path == "/api/system/update"
        || path == "/api/system/hardware"
        || path == "/api/system/hardware/probe-log"
        || path == "/api/library/intelligence"
        || path == "/api/library/health"
        || path == "/api/library/health/issues"
        || path.starts_with("/api/jobs/") && path.ends_with("/details")
    {
        return true;
    }

    false
}

fn arr_webhook_api_token_allows(method: &Method, path: &str) -> bool {
    *method == Method::POST && path == "/api/webhooks/arr"
}

fn jellyfin_api_token_allows(method: &Method, path: &str) -> bool {
    if *method == Method::POST && path == "/api/jobs/enqueue" {
        return true;
    }

    if *method != Method::GET && *method != Method::HEAD {
        return false;
    }

    path == "/api/system/info"
        || path == "/api/ready"
        || path == "/api/events"
        || path.starts_with("/api/jobs/") && path.ends_with("/details")
}

pub(crate) async fn rate_limit_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }

    if let Some(peer) = ignored_forwarding_peer(&req, &state.trusted_proxies) {
        warn_ignored_forwarding_once(&state, peer);
    }
    let ip = request_ip(&req, &state.trusted_proxies).unwrap_or(IpAddr::from([0, 0, 0, 0]));
    if !allow_global_request(&state, ip).await {
        return api_error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMIT_EXCEEDED",
            "Too many requests",
        );
    }
    next.run(req).await
}

pub(crate) async fn allow_login_attempt(state: &AppState, ip: IpAddr) -> bool {
    let mut limiter = state.login_rate_limiter.lock().await;
    let now = Instant::now();
    let cleanup_after = Duration::from_secs(60 * 60);
    limiter.retain(|_, entry| now.duration_since(entry.last_refill) <= cleanup_after);

    let entry = limiter.entry(normalize_ip(ip)).or_insert(RateLimitEntry {
        tokens: LOGIN_RATE_LIMIT_CAPACITY,
        last_refill: now,
    });

    let elapsed = now.duration_since(entry.last_refill).as_secs_f64();
    if elapsed > 0.0 {
        let refill = elapsed * LOGIN_RATE_LIMIT_REFILL_PER_SEC;
        entry.tokens = (entry.tokens + refill).min(LOGIN_RATE_LIMIT_CAPACITY);
        entry.last_refill = now;
    }

    if entry.tokens >= 1.0 {
        entry.tokens -= 1.0;
        true
    } else {
        false
    }
}

async fn allow_global_request(state: &AppState, ip: IpAddr) -> bool {
    let mut limiter = state.global_rate_limiter.lock().await;
    let now = Instant::now();
    let cleanup_after = Duration::from_secs(60 * 60);
    limiter.retain(|_, entry| now.duration_since(entry.last_refill) <= cleanup_after);
    let entry = limiter.entry(normalize_ip(ip)).or_insert(RateLimitEntry {
        tokens: GLOBAL_RATE_LIMIT_CAPACITY,
        last_refill: now,
    });

    let elapsed = now.duration_since(entry.last_refill).as_secs_f64();
    if elapsed > 0.0 {
        let refill = elapsed * GLOBAL_RATE_LIMIT_REFILL_PER_SEC;
        entry.tokens = (entry.tokens + refill).min(GLOBAL_RATE_LIMIT_CAPACITY);
        entry.last_refill = now;
    }

    if entry.tokens >= 1.0 {
        entry.tokens -= 1.0;
        true
    } else {
        false
    }
}

/// Percent-decode an RFC-3986 query value (`%XX` escapes only). Invalid or
/// truncated escapes are left verbatim. `+` is intentionally NOT treated as a
/// space so tokens containing literal `+` (e.g. base64) survive round-tripping.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(hi) = (bytes[i + 1] as char).to_digit(16)
            && let Some(lo) = (bytes[i + 2] as char).to_digit(16)
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Compare two strings without leaking length or content via timing. Both
/// sides are reduced to their SHA-256 digest first; comparing fixed-size
/// digests removes any early-exit dependence on the secret, matching the
/// hashing approach used for session and API tokens.
fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let digest_a = Sha256::digest(a.as_bytes());
    let digest_b = Sha256::digest(b.as_bytes());
    digest_a == digest_b
}

pub(crate) fn get_cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie_header.split(';') {
        let mut iter = part.trim().splitn(2, '=');
        let key = iter.next()?.trim();
        let value = iter.next()?.trim();
        if key == name {
            return Some(value.to_string());
        }
    }
    None
}

/// Log, once per process, that forwarding headers arrived from a peer that is
/// not a trusted proxy and were ignored. Returns whether this call logged.
pub(crate) fn warn_ignored_forwarding_once(state: &AppState, peer: IpAddr) -> bool {
    if state
        .ignored_forwarding_warned
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    tracing::warn!(
        peer_ip = %peer,
        "A request from {peer} carries X-Forwarded-For / X-Real-IP / Forwarded \
         headers, but {peer} is not listed in system.trusted_proxies, so Alchemist \
         ignores them and treats {peer} as the client. If {peer} is your reverse \
         proxy: every client behind it shares one rate-limit bucket, and the setup \
         page and /metrics refuse requests that come through it. Add the proxy's IP \
         to system.trusted_proxies to fix both. This warning is logged once."
    );
    true
}

/// Headers a reverse proxy adds to name the client it forwards for.
const FORWARDING_HEADERS: [&str; 3] = ["X-Forwarded-For", "X-Real-IP", "Forwarded"];

/// The TCP peer of a request that carries forwarding headers which were not
/// honoured because the peer is not a trusted proxy. `None` when there are no
/// such headers or when the peer is a trusted proxy.
fn ignored_forwarding_peer(req: &Request, trusted_proxies: &[IpAddr]) -> Option<IpAddr> {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| normalize_ip(info.0.ip()))?;
    let forwarded = FORWARDING_HEADERS
        .iter()
        .any(|name| req.headers().contains_key(*name));
    (forwarded && !forwarding_trusted(peer, trusted_proxies)).then_some(peer)
}

pub(crate) fn request_ip(req: &Request, trusted_proxies: &[IpAddr]) -> Option<IpAddr> {
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());

    resolved_client_ip(peer_ip, req.headers(), trusted_proxies)
}

pub(crate) fn resolved_client_ip(
    peer_ip: Option<IpAddr>,
    headers: &HeaderMap,
    trusted_proxies: &[IpAddr],
) -> Option<IpAddr> {
    // Forwarded headers are only honoured when the direct TCP peer is a
    // configured trusted proxy. With no trusted proxies configured they are
    // ignored completely: any client (including hosts on the LAN) can spoof
    // `X-Forwarded-For` / `X-Real-IP` to impersonate an arbitrary source, so
    // the direct TCP peer is the client. This closes both the setup-gate LAN
    // bypass and the per-IP rate-limit bypass.
    let peer = peer_ip.map(normalize_ip)?;
    if !forwarding_trusted(peer, trusted_proxies) {
        return Some(peer);
    }

    // Walk the `X-Forwarded-For` chain RIGHT-TO-LEFT, skipping hops that are
    // themselves trusted proxies. The first (rightmost) address that is NOT a
    // trusted proxy is the real client; everything further left is
    // attacker-controlled and must never be trusted. A hop that fails to parse
    // breaks the chain of trust, so we stop walking there.
    if let Some(ip) = rightmost_untrusted_forwarded_for(headers, trusted_proxies) {
        return Some(ip);
    }

    // No usable XFF entry: fall back to a single `X-Real-IP` value set by the
    // trusted proxy, then to the peer address. With more than one line there
    // is no telling which one the proxy wrote (a proxy that appends its own
    // line leaves the client's first), so none of them is used.
    let mut real_ip_lines = headers.get_all("X-Real-IP").iter();
    if let (Some(xri), None) = (real_ip_lines.next(), real_ip_lines.next())
        && let Ok(xri_str) = xri.to_str()
        && let Ok(ip) = xri_str.trim().parse()
    {
        return Some(normalize_ip(ip));
    }

    Some(peer)
}

/// The rightmost `X-Forwarded-For` hop that is not a trusted proxy, across
/// every header line. Repeated lines form one ordered list (RFC 9110 §5.3),
/// and proxies such as HAProxy (`option forwardfor`) append their own line
/// instead of merging into the client's, so the real client is at the end
/// of the LAST line. Walking stops at the first hop that cannot be read or
/// parsed, because nothing to its left can be trusted.
fn rightmost_untrusted_forwarded_for(
    headers: &HeaderMap,
    trusted_proxies: &[IpAddr],
) -> Option<IpAddr> {
    let lines: Vec<&HeaderValue> = headers.get_all("X-Forwarded-For").iter().collect();
    for line in lines.into_iter().rev() {
        let Ok(line) = line.to_str() else {
            return None;
        };
        for candidate in line.rsplit(',') {
            let Ok(ip) = candidate.trim().parse::<IpAddr>() else {
                return None;
            };
            let ip = normalize_ip(ip);
            if is_trusted_peer(ip, trusted_proxies) {
                continue;
            }
            return Some(ip);
        }
    }
    None
}

/// Whether forwarding headers from `peer` are honoured: only when at least
/// one trusted proxy is configured and `peer` is one of them (or loopback).
/// With an empty list nothing is trusted, not even loopback.
fn forwarding_trusted(peer: IpAddr, trusted_proxies: &[IpAddr]) -> bool {
    !trusted_proxies.is_empty() && is_trusted_peer(peer, trusted_proxies)
}

/// Whether `ip` is a trusted proxy hop: loopback or one of the configured
/// `trusted_proxies`. Only consulted once `forwarding_trusted` has confirmed
/// that the list is non-empty.
fn is_trusted_peer(ip: IpAddr, trusted_proxies: &[IpAddr]) -> bool {
    let ip = normalize_ip(ip);
    let is_loopback = match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    };
    is_loopback
        || trusted_proxies
            .iter()
            .copied()
            .map(normalize_ip)
            .any(|trusted| trusted == ip)
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn spoofed_forwarding_headers_are_ignored_for_untrusted_peers() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Forwarded-For", HeaderValue::from_static("192.168.1.25"));

        let peer = IpAddr::from([203, 0, 113, 10]);
        assert_eq!(resolved_client_ip(Some(peer), &headers, &[]), Some(peer));
    }

    #[test]
    fn trusted_proxy_forwarding_uses_and_normalizes_the_first_client_ip() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("::ffff:203.0.113.20, 10.0.0.2"),
        );

        let Ok(peer) = "::ffff:10.0.0.2".parse::<IpAddr>() else {
            panic!("mapped proxy IP should parse");
        };
        let trusted_proxy = IpAddr::from([10, 0, 0, 2]);

        assert_eq!(
            resolved_client_ip(Some(peer), &headers, &[trusted_proxy]),
            Some(IpAddr::from([203, 0, 113, 20]))
        );
    }

    #[test]
    fn percent_decode_handles_encoded_and_literal_values() {
        assert_eq!(percent_decode("abc123"), "abc123");
        assert_eq!(percent_decode("a%2Bb%2Fc%3D"), "a+b/c=");
        // Truncated / invalid escapes are preserved verbatim.
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("a%zz"), "a%zz");
    }

    #[test]
    fn constant_time_str_eq_matches_only_identical_strings() {
        assert!(constant_time_str_eq("s3cr3t-token", "s3cr3t-token"));
        assert!(!constant_time_str_eq("s3cr3t-token", "s3cr3t-toke"));
        assert!(!constant_time_str_eq("s3cr3t-token", "wrong"));
        assert!(!constant_time_str_eq("", "x"));
    }

    #[test]
    fn xff_chain_is_walked_right_to_left_ignoring_attacker_injected_hops() {
        // An attacker prepends a spoofed hop (6.6.6.6). The real client
        // (203.0.113.20) is followed by the trusted proxy (10.0.0.2), which is
        // the direct peer. Walking right-to-left must skip the trusted proxy
        // and return the real client, never the attacker-controlled leftmost.
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("6.6.6.6, 203.0.113.20, 10.0.0.2"),
        );

        let peer = IpAddr::from([10, 0, 0, 2]);
        let trusted_proxy = IpAddr::from([10, 0, 0, 2]);

        assert_eq!(
            resolved_client_ip(Some(peer), &headers, &[trusted_proxy]),
            Some(IpAddr::from([203, 0, 113, 20]))
        );
    }

    #[test]
    fn xff_chain_spans_every_header_line_and_the_last_line_wins() {
        // HAProxy's `option forwardfor` (and any proxy that adds its own
        // header line instead of merging) leaves the client's line first and
        // appends the real address as a second line. The real client is the
        // rightmost entry of the LAST line, not of the first one.
        let mut headers = HeaderMap::new();
        headers.append("X-Forwarded-For", HeaderValue::from_static("192.168.1.50"));
        headers.append(
            "X-Forwarded-For",
            HeaderValue::from_static("6.6.6.6, 203.0.113.9"),
        );

        let peer = IpAddr::from([10, 0, 0, 2]);
        let trusted_proxy = IpAddr::from([10, 0, 0, 2]);

        assert_eq!(
            resolved_client_ip(Some(peer), &headers, &[trusted_proxy]),
            Some(IpAddr::from([203, 0, 113, 9]))
        );
    }

    #[test]
    fn xff_walk_stops_at_a_header_line_that_is_not_text() {
        // An unreadable line breaks the chain of trust like an unparseable
        // hop. Skipping it would let the client's own line on the far side
        // of it become the "rightmost" entry.
        let mut headers = HeaderMap::new();
        headers.append("X-Forwarded-For", HeaderValue::from_static("192.168.1.50"));
        let Ok(binary) = HeaderValue::from_bytes(b"\xff\xfe") else {
            panic!("opaque header bytes should be accepted");
        };
        headers.append("X-Forwarded-For", binary);

        let peer = IpAddr::from([10, 0, 0, 2]);
        assert_eq!(
            resolved_client_ip(Some(peer), &headers, &[peer]),
            Some(peer)
        );
    }

    #[test]
    fn repeated_x_real_ip_lines_are_ignored() {
        // A proxy that appends its own `X-Real-IP` line leaves the client's
        // line first; with more than one line there is no telling which is
        // real, so fall back to the peer.
        let mut headers = HeaderMap::new();
        headers.append("X-Real-IP", HeaderValue::from_static("192.168.1.50"));
        headers.append("X-Real-IP", HeaderValue::from_static("203.0.113.9"));

        let peer = IpAddr::from([10, 0, 0, 2]);
        assert_eq!(
            resolved_client_ip(Some(peer), &headers, &[peer]),
            Some(peer)
        );

        let mut single = HeaderMap::new();
        single.insert("X-Real-IP", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(
            resolved_client_ip(Some(peer), &single, &[peer]),
            Some(IpAddr::from([203, 0, 113, 9]))
        );
    }

    #[test]
    fn forwarded_headers_ignored_when_no_trusted_proxies_configured() {
        // Even a LAN peer must not be able to spoof the resolved client IP when
        // no trusted proxies are configured.
        let mut headers = HeaderMap::new();
        headers.insert("X-Forwarded-For", HeaderValue::from_static("8.8.8.8"));
        headers.insert("X-Real-IP", HeaderValue::from_static("8.8.8.8"));

        let peer = IpAddr::from([192, 168, 1, 50]);
        assert_eq!(resolved_client_ip(Some(peer), &headers, &[]), Some(peer));
    }

    #[test]
    fn mapped_ipv6_addresses_are_normalized_for_lan_and_proxy_checks() {
        let Ok(mapped_loopback) = "::ffff:127.0.0.1".parse::<IpAddr>() else {
            panic!("mapped loopback should parse");
        };
        let Ok(mapped_lan) = "::ffff:192.168.1.25".parse::<IpAddr>() else {
            panic!("mapped LAN address should parse");
        };
        let Ok(mapped_public) = "::ffff:203.0.113.10".parse::<IpAddr>() else {
            panic!("mapped public address should parse");
        };

        assert!(is_lan_ip(mapped_loopback));
        assert!(is_lan_ip(mapped_lan));
        assert!(!is_lan_ip(mapped_public));
        assert!(is_trusted_peer(
            mapped_public,
            &[IpAddr::from([203, 0, 113, 10])]
        ));
    }
}

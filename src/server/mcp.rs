//! MCP over HTTP at `POST /api/mcp`, served by the running server so tools act
//! on the real engine, queue and settings.
//!
//! Transport: MCP Streamable HTTP with plain JSON responses (no SSE stream, no
//! sessions). Each tool calls the same handler as the matching REST route and
//! is held to that route's access rules for the caller's token. Tools that
//! change state are offered only with `[mcp] allow_writes = true`, and only to
//! full-access tokens.
//!
//! Only `Authorization: Bearer` credentials are accepted (browsers attach the
//! session cookie by themselves), and a request with an `Origin` header must
//! come from the server's own origin (DNS-rebinding protection the MCP spec
//! requires).

use super::middleware::{AuthPrincipal, PrincipalKind, principal_allows};
use super::{AppState, api_error_response};
use crate::db::ApiTokenAccessLevel;
use crate::mcp::{
    ToolEffect, ToolHost, ToolOutcome, no_arguments, parse_bounded, plan_file_tool,
    plan_file_tool_definition, tool_definition, tool_names,
};
use axum::{
    Json,
    body::to_bytes,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_HANDLER_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Job detail responses carry the job's whole log; tools return the tail.
const JOB_DETAIL_LOG_LINES: usize = 50;

pub(crate) async fn mcp_post_handler(State(state): State<Arc<AppState>>, req: Request) -> Response {
    if !origin_is_same_host(req.headers()) {
        return api_error_response(
            StatusCode::FORBIDDEN,
            "MCP_ORIGIN_FORBIDDEN",
            "MCP requests from another site's page are refused",
        );
    }
    let principal = match req.extensions().get::<AuthPrincipal>().copied() {
        Some(principal) if !principal.via_cookie => principal,
        _ => {
            return api_error_response(
                StatusCode::UNAUTHORIZED,
                "MCP_TOKEN_REQUIRED",
                "MCP needs an API token in an `Authorization: Bearer` header",
            );
        }
    };
    if matches!(
        principal.kind,
        PrincipalKind::ApiToken(ApiTokenAccessLevel::ArrWebhook | ApiTokenAccessLevel::Jellyfin)
    ) {
        return api_error_response(
            StatusCode::FORBIDDEN,
            "API_TOKEN_FORBIDDEN",
            "This token is scoped to an integration and cannot use MCP",
        );
    }
    let is_json = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        });
    if !is_json {
        return api_error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "MCP_JSON_REQUIRED",
            "MCP requests must be sent as application/json",
        );
    }
    let body = match to_bytes(req.into_body(), MAX_REQUEST_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return api_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "MCP_REQUEST_TOO_LARGE",
                "MCP request body is too large",
            );
        }
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(crate::mcp::parse_error_response()),
            )
                .into_response();
        }
    };
    if message.is_array() {
        return (
            StatusCode::BAD_REQUEST,
            Json(crate::mcp::error_response(
                crate::mcp::INVALID_REQUEST,
                "Batch requests are not supported",
                Value::Null,
            )),
        )
            .into_response();
    }

    let host = ServerTools { state, principal };
    match crate::mcp::handle_value(&host, message).await {
        Some(response) => Json(response).into_response(),
        // Notifications and client responses: accepted, nothing to return.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// No server-to-client SSE stream is offered.
pub(crate) async fn mcp_get_handler() -> Response {
    let mut response = api_error_response(
        StatusCode::METHOD_NOT_ALLOWED,
        "MCP_METHOD_NOT_ALLOWED",
        "This MCP endpoint takes JSON-RPC over POST and offers no event stream",
    );
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    response
}

/// A request without `Origin` (any non-browser client) passes. With one, its
/// host must be the `Host` the request was sent to.
fn origin_is_same_host(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some((_, origin_host)) = origin.split_once("://") else {
        return false;
    };
    let origin_host = origin_host.trim_end_matches('/');
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| host.eq_ignore_ascii_case(origin_host))
}

/// The route whose access rules a tool follows.
enum Access {
    Route(Method, &'static str),
    /// No REST route reads files by arbitrary path, so only full access.
    FullAccessOnly,
}

struct ToolSpec {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
    effect: ToolEffect,
    access: Access,
}

fn id_schema(extra: Value) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "id": { "type": "integer", "minimum": 1, "description": "Job id." }
        },
        "required": ["id"],
        "additionalProperties": false
    });
    if let (Some(properties), Some(extra)) = (
        schema.get_mut("properties").and_then(Value::as_object_mut),
        extra.as_object(),
    ) {
        for (key, value) in extra {
            properties.insert(key.clone(), value.clone());
        }
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        for key in extra
            .as_object()
            .map(|map| map.keys())
            .into_iter()
            .flatten()
        {
            required.push(json!(key));
        }
    }
    schema
}

fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "alchemist_engine_status",
            title: "Engine Status",
            description: "Read whether the engine is running, paused or draining, its mode, and how many jobs it runs at once.",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/engine/status"),
        },
        ToolSpec {
            name: "alchemist_job_summary",
            title: "Job Summary",
            description: "Read job counts by state (queued, encoding, completed, failed, ...).",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/stats"),
        },
        ToolSpec {
            name: "alchemist_list_jobs",
            title: "List Jobs",
            description: "List jobs, newest activity first, optionally filtered by state or a search of the file path.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "status": {
                            "type": "string",
                            "description": "Comma-separated states: queued, analyzing, encoding, remuxing, resuming, completed, skipped, failed, cancelled."
                        },
                        "search": { "type": "string", "description": "Text to look for in the input path." },
                        "archived": { "type": "boolean", "default": false },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                        "page": { "type": "integer", "minimum": 1, "default": 1 }
                    },
                    "additionalProperties": false
                })
            },
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/jobs/table"),
        },
        ToolSpec {
            name: "alchemist_job_detail",
            title: "Job Detail",
            description: "Read one job: its state, the source's media facts, the decision and failure explanations, encode stats and attempts, and the last 50 log lines.",
            schema: || id_schema(json!({})),
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/jobs/0/details"),
        },
        ToolSpec {
            name: "alchemist_savings_summary",
            title: "Savings Summary",
            description: "Read how much storage Alchemist has saved, overall and by codec.",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/stats/savings"),
        },
        ToolSpec {
            name: "alchemist_scan_status",
            title: "Scan Status",
            description: "Read whether a library scan is running and how far it has got.",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/scan/status"),
        },
        ToolSpec {
            name: "alchemist_transcode_settings",
            title: "Transcode Settings",
            description: "Read the transcode settings: codec, quality profile, size thresholds, HDR handling, subtitle mode and stream rules.",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/settings/transcode"),
        },
        ToolSpec {
            name: "alchemist_system_health",
            title: "System Health",
            description: "Read the Alchemist version, whether MCP write tools are on, and which tools this token can use.",
            schema: no_arguments,
            effect: ToolEffect::Read,
            access: Access::Route(Method::GET, "/api/system/info"),
        },
        ToolSpec {
            name: "alchemist_plan_file",
            title: "Plan File (dry run)",
            description: "",
            schema: || Value::Null,
            effect: ToolEffect::Read,
            access: Access::FullAccessOnly,
        },
        ToolSpec {
            name: "alchemist_enqueue_file",
            title: "Queue File",
            description: "Add one media file to the queue. Alchemist analyzes it and decides whether to transcode, remux or skip it; check with alchemist_plan_file first. After a successful encode the source is kept, replaced or deleted according to the server's file settings.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Absolute path of the media file on the Alchemist host." }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                })
            },
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/jobs/enqueue"),
        },
        ToolSpec {
            name: "alchemist_cancel_job",
            title: "Cancel Job",
            description: "Cancel a queued or running job. A running encode is stopped and its partial output discarded; the source file is untouched.",
            schema: || id_schema(json!({})),
            effect: ToolEffect::Destructive,
            access: Access::Route(Method::POST, "/api/jobs/0/cancel"),
        },
        ToolSpec {
            name: "alchemist_restart_job",
            title: "Retry Job",
            description: "Queue a finished, failed, skipped or cancelled job again.",
            schema: || id_schema(json!({})),
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/jobs/0/restart"),
        },
        ToolSpec {
            name: "alchemist_retry_failed_jobs",
            title: "Retry Failed Jobs",
            description: "Queue every failed and cancelled job again.",
            schema: no_arguments,
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/jobs/restart-failed"),
        },
        ToolSpec {
            name: "alchemist_set_job_priority",
            title: "Set Job Priority",
            description: "Change a queued job's priority. Higher numbers run first.",
            schema: || {
                id_schema(json!({
                    "priority": { "type": "integer", "description": "New priority; higher runs first." }
                }))
            },
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/jobs/0/priority"),
        },
        ToolSpec {
            name: "alchemist_engine_control",
            title: "Engine Control",
            description: "Pause the engine (running encodes are suspended), resume it, drain it (finish running jobs, start no new ones), or stop draining.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["pause", "resume", "drain", "stop_drain"] }
                    },
                    "required": ["action"],
                    "additionalProperties": false
                })
            },
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/engine/pause"),
        },
        ToolSpec {
            name: "alchemist_start_scan",
            title: "Start Library Scan",
            description: "Scan the watch folders for new or changed files and queue them.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "full": { "type": "boolean", "default": false, "description": "Ignore cached probe results and re-check every folder." }
                    },
                    "additionalProperties": false
                })
            },
            effect: ToolEffect::Write,
            access: Access::Route(Method::POST, "/api/scan/start"),
        },
        ToolSpec {
            name: "alchemist_update_transcode_settings",
            title: "Update Transcode Settings",
            description: "Change transcode settings. Pass only the fields to change, with the names alchemist_transcode_settings returns (stream_rules may be partial too); everything else is kept. Returns the settings after saving.",
            schema: || {
                json!({
                    "type": "object",
                    "properties": {
                        "changes": {
                            "type": "object",
                            "description": "Fields to change, e.g. {\"subtitle_mode\": \"copy\"} or {\"stream_rules\": {\"keep_subtitle_languages\": [\"eng\"]}}."
                        }
                    },
                    "required": ["changes"],
                    "additionalProperties": false
                })
            },
            effect: ToolEffect::Destructive,
            access: Access::Route(Method::POST, "/api/settings/transcode"),
        },
    ]
}

struct ServerTools {
    state: Arc<AppState>,
    principal: AuthPrincipal,
}

enum Refusal {
    WritesOff,
    NotPermitted,
}

impl ServerTools {
    async fn writes_enabled(&self) -> bool {
        self.state.config.read().await.mcp.allow_writes
    }

    fn may_use(&self, access: &Access) -> bool {
        match access {
            Access::Route(method, path) => principal_allows(&self.principal, method, path),
            Access::FullAccessOnly => matches!(
                self.principal.kind,
                PrincipalKind::Session | PrincipalKind::ApiToken(ApiTokenAccessLevel::FullAccess)
            ),
        }
    }

    async fn refusal(&self, spec: &ToolSpec) -> Option<Refusal> {
        if spec.effect != ToolEffect::Read && !self.writes_enabled().await {
            return Some(Refusal::WritesOff);
        }
        if !self.may_use(&spec.access) {
            return Some(Refusal::NotPermitted);
        }
        None
    }

    async fn available_specs(&self) -> Vec<ToolSpec> {
        let mut specs = Vec::new();
        for spec in tool_specs() {
            if self.refusal(&spec).await.is_none() {
                specs.push(spec);
            }
        }
        specs
    }

    async fn run(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        use super::{jobs, scan, settings, stats};
        let state = || State(self.state.clone());
        match name {
            "alchemist_engine_status" => {
                handler_json(jobs::engine_status_handler(state()).await).await
            }
            "alchemist_job_summary" => handler_json(stats::stats_handler(state()).await).await,
            "alchemist_list_jobs" => {
                let limit = parse_bounded(arguments, "limit", 20, 50)?;
                let page = parse_bounded(arguments, "page", 1, 1_000_000)?;
                let archived = arguments
                    .get("archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let params = from_json(json!({
                    "limit": limit,
                    "page": page,
                    "status": optional_string(arguments, "status")?,
                    "search": optional_string(arguments, "search")?,
                    "sort_by": "updated_at",
                    "sort_desc": true,
                    "archived": archived.to_string(),
                }))?;
                handler_json(jobs::jobs_table_handler(state(), Query(params)).await).await
            }
            "alchemist_job_detail" => {
                let id = job_id(arguments)?;
                let mut detail =
                    handler_json(jobs::get_job_detail_handler(state(), Path(id)).await).await?;
                if let Some(logs) = detail.get_mut("job_logs").and_then(Value::as_array_mut)
                    && logs.len() > JOB_DETAIL_LOG_LINES
                {
                    let dropped = logs.len() - JOB_DETAIL_LOG_LINES;
                    logs.drain(..dropped);
                    detail["job_logs_omitted"] = json!(dropped);
                }
                Ok(detail)
            }
            "alchemist_savings_summary" => {
                handler_json(stats::savings_summary_handler(state()).await).await
            }
            "alchemist_scan_status" => {
                handler_json(scan::get_scan_status_handler(state()).await).await
            }
            "alchemist_transcode_settings" => {
                handler_json(settings::get_transcode_settings_handler(state()).await).await
            }
            "alchemist_system_health" => {
                let tools = self.tools().await;
                Ok(json!({
                    "version": crate::version::current(),
                    "database_ready": self.state.db.get_stats().await.is_ok(),
                    "transport": "http",
                    "writes_enabled": self.writes_enabled().await,
                    "protocol_version": crate::mcp::MCP_PROTOCOL_VERSION,
                    "tools": tool_names(&tools),
                }))
            }
            "alchemist_plan_file" => {
                plan_file_tool(
                    &self.state.db,
                    &self.state.config,
                    &self.state.hardware_state,
                    arguments,
                )
                .await
            }
            "alchemist_enqueue_file" => {
                let path = required_string(arguments, "path")?;
                let payload = from_json(json!({ "path": path }))?;
                handler_json(jobs::enqueue_job_handler(state(), Json(payload)).await).await
            }
            "alchemist_cancel_job" => {
                let id = job_id(arguments)?;
                handler_json(jobs::cancel_job_handler(state(), Path(id)).await).await?;
                self.job_state(id).await
            }
            "alchemist_restart_job" => {
                let id = job_id(arguments)?;
                handler_json(jobs::restart_job_handler(state(), Path(id)).await).await?;
                self.job_state(id).await
            }
            "alchemist_retry_failed_jobs" => {
                handler_json(jobs::restart_failed_handler(state()).await).await
            }
            "alchemist_set_job_priority" => {
                let id = job_id(arguments)?;
                let priority = arguments
                    .get("priority")
                    .and_then(Value::as_i64)
                    .and_then(|value| i32::try_from(value).ok())
                    .ok_or_else(|| "priority must be an integer".to_string())?;
                let payload = from_json(json!({ "priority": priority }))?;
                handler_json(
                    jobs::update_job_priority_handler(state(), Path(id), Json(payload)).await,
                )
                .await
            }
            "alchemist_engine_control" => {
                let action = required_string(arguments, "action")?;
                let response = match action.as_str() {
                    "pause" => jobs::pause_engine_handler(state()).await.into_response(),
                    "resume" => jobs::resume_engine_handler(state()).await.into_response(),
                    "drain" => jobs::drain_engine_handler(state()).await.into_response(),
                    "stop_drain" => jobs::stop_drain_handler(state()).await.into_response(),
                    other => {
                        return Err(format!(
                            "unknown action {other:?}; use pause, resume, drain or stop_drain"
                        ));
                    }
                };
                handler_json(response).await?;
                handler_json(jobs::engine_status_handler(state()).await).await
            }
            "alchemist_start_scan" => {
                let full = arguments
                    .get("full")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let params = from_json(json!({ "full": full }))?;
                handler_json(scan::start_scan_handler(state(), Query(params)).await).await?;
                handler_json(scan::get_scan_status_handler(state()).await).await
            }
            "alchemist_update_transcode_settings" => {
                let changes = arguments
                    .get("changes")
                    .and_then(Value::as_object)
                    .filter(|changes| !changes.is_empty())
                    .ok_or_else(|| {
                        "changes must be an object with at least one field".to_string()
                    })?;
                let mut current =
                    handler_json(settings::get_transcode_settings_handler(state()).await).await?;
                merge_settings(&mut current, changes)?;
                let payload = from_json(current)?;
                handler_json(
                    settings::update_transcode_settings_handler(state(), Json(payload)).await,
                )
                .await?;
                handler_json(settings::get_transcode_settings_handler(state()).await).await
            }
            _ => Err(format!("Unknown tool: {name}")),
        }
    }

    /// The job as stored after an action, so a caller sees what happened
    /// rather than an acknowledgement.
    async fn job_state(&self, id: i64) -> Result<Value, String> {
        match self.state.db.get_job_by_id(id).await {
            Ok(Some(job)) => Ok(json!({
                "id": job.id,
                "status": job.status,
                "progress": job.progress,
                "priority": job.priority,
                "attempt_count": job.attempt_count,
                "input_path": job.input_path,
            })),
            Ok(None) => Err(format!("job {id} not found")),
            Err(err) => Err(err.to_string()),
        }
    }
}

impl ToolHost for ServerTools {
    async fn instructions(&self) -> String {
        let writes = if self.writes_enabled().await {
            "Write tools are on: with a full-access token you can queue files, cancel or retry jobs, change job priority, pause, resume or drain the engine, start a scan, and change transcode settings."
        } else {
            "Write tools are off (set allow_writes = true under [mcp] in config.toml to turn them on), so these tools only read."
        };
        format!(
            "Alchemist media transcoding server. Tools read engine, queue, job, scan, savings and settings state, and alchemist_plan_file shows what would happen to each audio and subtitle track of a file before it is queued. {writes} Reading and planning never touch media files. A queued file is encoded under the server's file settings, which may replace or delete the source after a successful encode."
        )
    }

    async fn tools(&self) -> Vec<Value> {
        self.available_specs()
            .await
            .into_iter()
            .map(|spec| {
                if spec.name == "alchemist_plan_file" {
                    plan_file_tool_definition()
                } else {
                    tool_definition(
                        spec.name,
                        spec.title,
                        spec.description,
                        (spec.schema)(),
                        spec.effect,
                    )
                }
            })
            .collect()
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> ToolOutcome {
        let Some(spec) = tool_specs().into_iter().find(|spec| spec.name == name) else {
            return ToolOutcome::Unknown;
        };
        match self.refusal(&spec).await {
            Some(Refusal::WritesOff) => {
                return ToolOutcome::Err(format!(
                    "{name} changes state, and MCP write tools are turned off. Set allow_writes = true under [mcp] in config.toml to allow them."
                ));
            }
            Some(Refusal::NotPermitted) => {
                return ToolOutcome::Err(format!(
                    "This API token cannot use {name}; it needs a full-access token."
                ));
            }
            None => {}
        }
        match self.run(name, &arguments).await {
            Ok(value) => ToolOutcome::Ok(value),
            Err(message) => ToolOutcome::Err(message),
        }
    }
}

/// The JSON a handler answered with, or its error message.
async fn handler_json(response: impl IntoResponse) -> Result<Value, String> {
    let response = response.into_response();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), MAX_HANDLER_RESPONSE_BYTES)
        .await
        .map_err(|err| format!("could not read the response: {err}"))?;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    if status.is_success() {
        return Ok(value);
    }
    Err(value
        .pointer("/error/message")
        .or_else(|| value.get("message"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("request failed with status {status}")))
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|err| format!("invalid arguments: {err}"))
}

fn job_id(arguments: &Value) -> Result<i64, String> {
    arguments
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| "id must be a positive integer".to_string())
}

fn required_string(arguments: &Value, key: &str) -> Result<String, String> {
    optional_string(arguments, key)?.ok_or_else(|| format!("{key} is required"))
}

fn optional_string(arguments: &Value, key: &str) -> Result<Option<String>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let value = value.trim();
            Ok((!value.is_empty()).then(|| value.to_string()))
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

/// Applies `changes` over the current settings. Every key must already exist,
/// so a misspelt field is an error rather than silently ignored. Objects
/// (`stream_rules`) merge one level deep.
fn merge_settings(
    current: &mut Value,
    changes: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let current = current
        .as_object_mut()
        .ok_or_else(|| "settings are not an object".to_string())?;
    for (key, value) in changes {
        let Some(existing) = current.get_mut(key) else {
            return Err(format!("unknown setting {key:?}"));
        };
        match (existing.as_object_mut(), value.as_object()) {
            (Some(existing), Some(nested)) => {
                for (nested_key, nested_value) in nested {
                    if !existing.contains_key(nested_key) {
                        return Err(format!("unknown setting {key}.{nested_key}"));
                    }
                    existing.insert(nested_key.clone(), nested_value.clone());
                }
            }
            _ => *existing = value.clone(),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            if let Ok(value) = HeaderValue::from_str(value) {
                map.insert(*name, value);
            }
        }
        map
    }

    #[test]
    fn origin_must_match_host_when_present() {
        assert!(origin_is_same_host(&headers(&[("host", "nas:3000")])));
        assert!(origin_is_same_host(&headers(&[
            ("host", "nas:3000"),
            ("origin", "http://nas:3000")
        ])));
        assert!(!origin_is_same_host(&headers(&[
            ("host", "nas:3000"),
            ("origin", "http://evil.example")
        ])));
        assert!(!origin_is_same_host(&headers(&[
            ("host", "nas:3000"),
            ("origin", "null")
        ])));
        assert!(!origin_is_same_host(&headers(&[(
            "origin",
            "http://nas:3000"
        )])));
    }

    #[test]
    fn settings_merge_keeps_unchanged_fields_and_rejects_unknown_ones() {
        let mut current = json!({
            "subtitle_mode": "extract",
            "output_codec": "av1",
            "stream_rules": { "keep_subtitle_languages": [], "keep_forced_subtitles": true }
        });
        let changes = json!({
            "subtitle_mode": "copy",
            "stream_rules": { "keep_subtitle_languages": ["eng"] }
        });
        let changes = changes.as_object().cloned().unwrap_or_default();
        assert!(merge_settings(&mut current, &changes).is_ok());
        assert_eq!(current["subtitle_mode"], json!("copy"));
        assert_eq!(current["output_codec"], json!("av1"));
        assert_eq!(
            current["stream_rules"]["keep_subtitle_languages"],
            json!(["eng"])
        );
        assert_eq!(
            current["stream_rules"]["keep_forced_subtitles"],
            json!(true)
        );

        for bad in [
            json!({ "subtitle_mod": "copy" }),
            json!({ "stream_rules": { "nope": 1 } }),
        ] {
            let bad = bad.as_object().cloned().unwrap_or_default();
            assert!(merge_settings(&mut current, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn id_schema_adds_required_fields() {
        let schema = id_schema(json!({ "priority": { "type": "integer" } }));
        assert_eq!(schema["required"], json!(["id", "priority"]));
        assert!(schema["properties"]["priority"].is_object());
    }
}

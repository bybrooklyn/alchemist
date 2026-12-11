//! Model Context Protocol (MCP) support.
//!
//! The JSON-RPC handling here is shared by two transports:
//!
//! - **stdio** (`alchemist --mcp`): a separate process that reads the shared
//!   database. It is read-only and cannot see the running server's engine or
//!   scanner, so it offers only tools that read the database or plan files.
//! - **HTTP** (`POST /api/mcp`, see `server::mcp`): served by the running
//!   server, so tools act on the real engine and queue. Tools that change
//!   state are offered only with `[mcp] allow_writes = true`.

use crate::config::Config;
use crate::db::Db;
use crate::error::Result;
use crate::system::hardware::{HardwareInfo, HardwareState};
use serde::Serialize;
use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::RwLock;
use tracing::{error, info};

const JSONRPC_VERSION: &str = "2.0";
pub(crate) const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

pub(crate) const PARSE_ERROR: i32 = -32700;
pub(crate) const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

#[derive(Debug, Serialize)]
pub(crate) struct McpResponse {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<McpError>,
    id: Value,
}

#[derive(Debug, Serialize)]
struct McpError {
    code: i32,
    message: String,
}

/// The result of calling a tool by name.
pub(crate) enum ToolOutcome {
    Ok(Value),
    /// The tool ran (or was refused) and the caller should see why.
    Err(String),
    /// No tool has this name.
    Unknown,
}

/// A set of tools behind the shared JSON-RPC handling.
pub(crate) trait ToolHost: Sync {
    fn instructions(&self) -> impl Future<Output = String> + Send;
    fn tools(&self) -> impl Future<Output = Vec<Value>> + Send;
    fn call_tool(&self, name: &str, arguments: Value) -> impl Future<Output = ToolOutcome> + Send;
}

/// Handles one JSON-RPC message. `None` means no response is due (a
/// notification).
pub(crate) async fn handle_value<H: ToolHost>(host: &H, value: Value) -> Option<McpResponse> {
    let id = value.get("id").cloned();
    let response_id = id.clone().unwrap_or(Value::Null);

    if value
        .get("jsonrpc")
        .and_then(Value::as_str)
        .is_some_and(|version| version != JSONRPC_VERSION)
    {
        return Some(error_response(
            INVALID_REQUEST,
            "Invalid JSON-RPC version",
            response_id,
        ));
    }

    let Some(method) = value.get("method").and_then(Value::as_str) else {
        // A response or error from the client (we never send requests), or
        // a malformed message.
        if id.is_some() && (value.get("result").is_some() || value.get("error").is_some()) {
            return None;
        }
        return Some(error_response(
            INVALID_REQUEST,
            "Request is missing method",
            response_id,
        ));
    };

    if id.is_none() {
        return match method {
            _ if method.starts_with("notifications/") => None,
            _ => Some(error_response(
                INVALID_REQUEST,
                "Requests must include an id",
                Value::Null,
            )),
        };
    }

    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let response = match method {
        "initialize" => ok_response(initialize_result(host.instructions().await), response_id),
        "ping" => ok_response(json!({}), response_id),
        "tools/list" => ok_response(json!({ "tools": host.tools().await }), response_id),
        "tools/call" => handle_tool_call(host, params, response_id).await,
        _ => error_response(METHOD_NOT_FOUND, "Method not found", response_id),
    };
    Some(response)
}

pub(crate) async fn handle_json_line<H: ToolHost>(host: &H, line: &str) -> Option<McpResponse> {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => {
            error!("Failed to parse MCP request: {err}");
            return Some(parse_error_response());
        }
    };
    handle_value(host, value).await
}

pub(crate) fn parse_error_response() -> McpResponse {
    error_response(PARSE_ERROR, "Parse error", Value::Null)
}

async fn handle_tool_call<H: ToolHost>(host: &H, params: Value, id: Value) -> McpResponse {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(INVALID_PARAMS, "tools/call requires params.name", id);
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .filter(|arguments| !arguments.is_null())
        .unwrap_or_else(|| json!({}));
    match host.call_tool(name, arguments).await {
        ToolOutcome::Ok(value) => ok_response(tool_result(value), id),
        ToolOutcome::Err(message) => ok_response(tool_error_result(message), id),
        ToolOutcome::Unknown => error_response(INVALID_PARAMS, format!("Unknown tool: {name}"), id),
    }
}

/// The stdio MCP server (`alchemist --mcp`). Read-only.
pub struct McpServer {
    db: Arc<Db>,
    config: Arc<RwLock<Config>>,
    hardware_state: HardwareState,
}

impl McpServer {
    pub fn new(db: Arc<Db>, config: Arc<RwLock<Config>>, hardware_state: HardwareState) -> Self {
        Self {
            db,
            config,
            hardware_state,
        }
    }

    pub async fn run(&self) -> Result<()> {
        info!("Starting MCP server over stdio");
        let stdin = tokio::io::stdin();
        let mut reader = BufReader::new(stdin).lines();
        let mut stdout = tokio::io::stdout();

        while let Some(line) = reader
            .next_line()
            .await
            .map_err(crate::error::AlchemistError::Io)?
        {
            if line.trim().is_empty() {
                continue;
            }
            let Some(response) = handle_json_line(self, &line).await else {
                continue;
            };
            let response_json = match serde_json::to_string(&response) {
                Ok(json) => json,
                Err(err) => {
                    error!("Failed to serialize MCP response: {err}");
                    continue;
                }
            };
            stdout
                .write_all(response_json.as_bytes())
                .await
                .map_err(crate::error::AlchemistError::Io)?;
            stdout
                .write_all(b"\n")
                .await
                .map_err(crate::error::AlchemistError::Io)?;
            stdout
                .flush()
                .await
                .map_err(crate::error::AlchemistError::Io)?;
        }

        Ok(())
    }

    #[cfg(test)]
    async fn handle_value(&self, value: Value) -> Option<McpResponse> {
        handle_value(self, value).await
    }

    #[cfg(test)]
    async fn handle_json_line(&self, line: &str) -> Option<McpResponse> {
        handle_json_line(self, line).await
    }

    async fn tool_job_summary(&self) -> std::result::Result<Value, String> {
        let stats = self
            .db
            .get_job_stats()
            .await
            .map_err(|err| err.to_string())?;
        Ok(json!(stats))
    }

    async fn tool_recent_jobs(&self, arguments: &Value) -> std::result::Result<Value, String> {
        let limit = parse_bounded(arguments, "limit", 10, 50)?;
        // Bounded in SQL. This used to load every non-archived job — each with two
        // correlated subqueries — and then `take(limit)` in Rust, so asking for 10
        // recent jobs materialized the entire jobs table on a large library.
        let jobs = self
            .db
            .get_jobs_filtered(crate::db::JobFilterQuery {
                limit: limit as i64,
                offset: 0,
                statuses: None,
                search: None,
                sort_by: Some("updated_at".to_string()),
                sort_desc: true,
                archived: Some(false),
                reason_code: None,
                failure_code: None,
            })
            .await
            .map_err(|err| err.to_string())?;
        let jobs: Vec<Value> = jobs
            .into_iter()
            .map(|job| {
                json!({
                    "id": job.id,
                    "input_path": job.input_path,
                    "output_path": job.output_path,
                    "status": job.status,
                    "priority": job.priority,
                    "progress": job.progress,
                    "attempt_count": job.attempt_count,
                    "decision_reason": job.decision_reason,
                    "updated_at": job.updated_at,
                })
            })
            .collect();
        Ok(json!({
            "limit": limit,
            "jobs": jobs
        }))
    }

    async fn tool_savings_summary(&self) -> std::result::Result<Value, String> {
        let summary = self
            .db
            .get_savings_summary()
            .await
            .map_err(|err| err.to_string())?;
        Ok(json!(summary))
    }

    async fn tool_system_health(&self) -> std::result::Result<Value, String> {
        let db_ready = self.db.get_stats().await.is_ok();
        Ok(json!({
            "version": crate::version::current(),
            "database_ready": db_ready,
            "transport": "stdio",
            "mcp_mode": "read_only",
            "protocol_version": MCP_PROTOCOL_VERSION,
            "tools": tool_names(&stdio_tool_definitions()),
        }))
    }
}

impl ToolHost for McpServer {
    async fn instructions(&self) -> String {
        "Read-only Alchemist access over stdio, from a separate process that reads Alchemist's database. Tools read job counts, recent jobs, savings and health, and plan files (a dry run). They cannot see or control the running server's engine or scanner; for that, and for actions such as queueing files, connect to the server's HTTP endpoint at /api/mcp with an API token.".to_string()
    }

    async fn tools(&self) -> Vec<Value> {
        stdio_tool_definitions()
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> ToolOutcome {
        let result = match name {
            "alchemist_job_summary" => self.tool_job_summary().await,
            "alchemist_recent_jobs" => self.tool_recent_jobs(&arguments).await,
            "alchemist_savings_summary" => self.tool_savings_summary().await,
            "alchemist_system_health" => self.tool_system_health().await,
            "alchemist_plan_file" => {
                plan_file_tool(&self.db, &self.config, &self.hardware_state, &arguments).await
            }
            _ => return ToolOutcome::Unknown,
        };
        match result {
            Ok(value) => ToolOutcome::Ok(value),
            Err(message) => ToolOutcome::Err(message),
        }
    }
}

/// How long a plan waits for hardware detection that is still running (the
/// stdio process probes in the background) before planning without it.
const PLAN_HARDWARE_WAIT: Duration = Duration::from_secs(15);

async fn hardware_for_planning(state: &HardwareState) -> Option<HardwareInfo> {
    let deadline = tokio::time::Instant::now() + PLAN_HARDWARE_WAIT;
    loop {
        if let Some(info) = state.snapshot().await {
            return Some(info);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// `alchemist_plan_file`: what Alchemist would do with a file (or each file in
/// a folder), track by track, without queueing or encoding anything.
pub(crate) async fn plan_file_tool(
    db: &Db,
    config: &RwLock<Config>,
    hardware_state: &HardwareState,
    arguments: &Value,
) -> std::result::Result<Value, String> {
    let raw_path = arguments
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "path is required".to_string())?;
    let path = PathBuf::from(raw_path);
    if !path.is_absolute() {
        return Err(format!("path must be absolute: {raw_path}"));
    }
    match tokio::fs::try_exists(&path).await {
        Ok(true) => {}
        Ok(false) => return Err(format!("{raw_path} does not exist")),
        Err(err) => return Err(format!("cannot read {raw_path}: {err}")),
    }
    let max_files = parse_bounded(arguments, "max_files", 10, 50)?;
    let hardware = hardware_for_planning(hardware_state).await;
    let config = Arc::new(config.read().await.clone());
    let set = crate::media::plan_preview::preview_paths(
        db,
        config,
        hardware.clone(),
        vec![path],
        Some(max_files),
    )
    .await
    .map_err(|err| err.to_string())?;
    Ok(json!({
        "hardware": hardware.map(|info| info.vendor.to_string()),
        "files_found": set.files_found,
        "truncated": set.truncated,
        "items": set.items,
    }))
}

/// Whether a tool only reads, or changes state (and how).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolEffect {
    Read,
    Write,
    /// Changes state in a way that discards work or overwrites settings.
    Destructive,
}

pub(crate) fn tool_definition(
    name: &str,
    title: &str,
    description: &str,
    input_schema: Value,
    effect: ToolEffect,
) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": effect == ToolEffect::Read,
            "destructiveHint": effect == ToolEffect::Destructive,
            "openWorldHint": false
        }
    })
}

pub(crate) fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

pub(crate) fn tool_names(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|tool| tool.get("name").cloned())
        .collect()
}

pub(crate) fn plan_file_tool_definition() -> Value {
    tool_definition(
        "alchemist_plan_file",
        "Plan File (dry run)",
        "Show what Alchemist would do with a media file, or with each media file in a folder, without queueing or encoding anything: the decision (transcode, remux or skip) and why, the encoder, and per track whether each audio and subtitle track is copied, converted, written as a sidecar, burned in or dropped. Use it before queueing to check nothing will be lost.",
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Absolute path of a media file or folder on the Alchemist host."
                },
                "max_files": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 50,
                    "default": 10,
                    "description": "For a folder, how many files to plan (in path order)."
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }),
        ToolEffect::Read,
    )
}

fn stdio_tool_definitions() -> Vec<Value> {
    vec![
        tool_definition(
            "alchemist_job_summary",
            "Job Summary",
            "Read aggregate counts for active, queued, completed, and failed jobs.",
            no_arguments(),
            ToolEffect::Read,
        ),
        tool_definition(
            "alchemist_recent_jobs",
            "Recent Jobs",
            "Read recently updated jobs without changing the queue.",
            json!({
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "default": 10
                    }
                },
                "additionalProperties": false
            }),
            ToolEffect::Read,
        ),
        tool_definition(
            "alchemist_savings_summary",
            "Savings Summary",
            "Read storage savings and codec savings metrics.",
            no_arguments(),
            ToolEffect::Read,
        ),
        tool_definition(
            "alchemist_system_health",
            "System Health",
            "Read Alchemist version, MCP mode, and database readiness.",
            no_arguments(),
            ToolEffect::Read,
        ),
        plan_file_tool_definition(),
    ]
}

fn initialize_result(instructions: String) -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {
            "tools": {
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": "alchemist",
            "title": "Alchemist MCP Server",
            "version": crate::version::current()
        },
        "instructions": instructions
    })
}

pub(crate) fn parse_bounded(
    arguments: &Value,
    key: &str,
    default: usize,
    max: usize,
) -> std::result::Result<usize, String> {
    let value = match arguments.get(key) {
        None | Some(Value::Null) => return Ok(default),
        Some(value) => value
            .as_u64()
            .ok_or_else(|| format!("{key} must be a positive integer"))?,
    };
    if value == 0 || value > max as u64 {
        return Err(format!("{key} must be between 1 and {max}"));
    }
    usize::try_from(value).map_err(|err| err.to_string())
}

fn tool_result(structured: Value) -> Value {
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|err| {
        format!(
            "{{\"error\":\"failed to serialize structured content\",\"message\":\"{}\"}}",
            err
        )
    });
    // MCP requires structuredContent to be an object.
    let structured = if structured.is_object() {
        structured
    } else {
        json!({ "result": structured })
    };
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "structuredContent": structured,
        "isError": false
    })
}

fn tool_error_result(message: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

fn ok_response(result: Value, id: Value) -> McpResponse {
    McpResponse {
        jsonrpc: JSONRPC_VERSION,
        result: Some(result),
        error: None,
        id,
    }
}

pub(crate) fn error_response(code: i32, message: impl Into<String>, id: Value) -> McpResponse {
    McpResponse {
        jsonrpc: JSONRPC_VERSION,
        result: None,
        error: Some(McpError {
            code,
            message: message.into(),
        }),
        id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Job, JobState};
    use chrono::Utc;
    use std::sync::OnceLock;
    use tokio::sync::{Mutex, OwnedMutexGuard};

    static TEST_DB_LOCK: OnceLock<Arc<Mutex<()>>> = OnceLock::new();

    struct TestFixture {
        server: McpServer,
        path: PathBuf,
        _guard: OwnedMutexGuard<()>,
    }

    impl TestFixture {
        fn cleanup(self) {
            let TestFixture {
                server,
                path,
                _guard,
            } = self;
            drop(server);
            cleanup_db(&path);
            drop(_guard);
        }
    }

    async fn test_server() -> Result<TestFixture> {
        let guard = TEST_DB_LOCK
            .get_or_init(|| Arc::new(Mutex::new(())))
            .clone()
            .lock_owned()
            .await;
        let db_path = temp_db_path();
        let db = Arc::new(Db::new(db_path.to_string_lossy().as_ref()).await?);
        let config = Arc::new(RwLock::new(Config::default()));
        Ok(TestFixture {
            server: McpServer::new(db, config, HardwareState::new(Some(cpu_hardware()))),
            path: db_path,
            _guard: guard,
        })
    }

    fn cpu_hardware() -> crate::system::hardware::HardwareInfo {
        crate::system::hardware::HardwareInfo {
            vendor: crate::system::hardware::Vendor::Cpu,
            device_path: None,
            supported_codecs: vec!["av1".to_string(), "hevc".to_string(), "h264".to_string()],
            backends: Vec::new(),
            detection_notes: Vec::new(),
            selection_reason: String::new(),
            probe_summary: crate::system::hardware::ProbeSummary::default(),
        }
    }

    fn tool_call(id: i64, name: &str, arguments: Value) -> Value {
        request(
            "tools/call",
            id,
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn structured(response: &McpResponse) -> Option<&Value> {
        response
            .result
            .as_ref()
            .and_then(|result| result.get("structuredContent"))
    }

    fn is_error(response: &McpResponse) -> bool {
        response
            .result
            .as_ref()
            .and_then(|result| result.get("isError"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn plan_file_rejects_relative_and_missing_paths() -> Result<()> {
        let fixture = test_server().await?;
        for path in ["relative/movie.mkv", "/definitely/not/here/movie.mkv", ""] {
            let response = handle(
                &fixture.server,
                tool_call(7, "alchemist_plan_file", json!({ "path": path })),
            )
            .await;
            assert!(is_error(&response), "{path:?} should be refused");
        }
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn plan_file_reports_tracks_for_a_real_file() -> Result<()> {
        let ffprobe_ready = std::process::Command::new("ffprobe")
            .arg("-version")
            .output()
            .is_ok_and(|output| output.status.success());
        if !ffprobe_ready {
            return Ok(());
        }
        let fixture = test_server().await?;
        {
            let mut config = fixture.server.config.write().await;
            config.transcode.min_file_size_mb = 0;
            config.transcode.size_reduction_threshold = 0.0;
            config.transcode.min_bpp_threshold = 0.0;
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/test_h264_with_subtitles.mkv");
        let response = handle(
            &fixture.server,
            tool_call(
                8,
                "alchemist_plan_file",
                json!({ "path": path.display().to_string() }),
            ),
        )
        .await;
        assert!(!is_error(&response), "{response:?}");
        let content = structured(&response).cloned().unwrap_or(Value::Null);
        assert_eq!(content["files_found"], json!(1));
        let item = &content["items"][0];
        assert_eq!(item["input_path"], json!(path.display().to_string()));
        // A runner whose FFmpeg has no usable encoder plans a skip; the
        // track view is only filled for planned work.
        if item["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("encoder"))
        {
            fixture.cleanup();
            return Ok(());
        }
        assert!(
            item["decision"] == json!("transcode"),
            "unexpected plan: {item}"
        );
        assert!(
            item["subtitle_tracks"]
                .as_array()
                .is_some_and(|tracks| !tracks.is_empty()),
            "subtitle tracks missing: {item}"
        );
        fixture.cleanup();
        Ok(())
    }

    fn temp_db_path() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "alchemist_mcp_test_{}_{}.db",
            std::process::id(),
            nanos
        ))
    }

    fn cleanup_db(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
    }

    fn request(method: &str, id: i64, params: Value) -> Value {
        json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": id,
            "method": method,
            "params": params
        })
    }

    async fn handle(server: &McpServer, value: Value) -> McpResponse {
        match server.handle_value(value).await {
            Some(response) => response,
            None => panic!("test expected a response"),
        }
    }

    #[tokio::test]
    async fn malformed_json_returns_parse_error() -> Result<()> {
        let fixture = test_server().await?;
        let response = match fixture.server.handle_json_line("{not json").await {
            Some(response) => response,
            None => panic!("missing response"),
        };
        assert_eq!(response.id, Value::Null);
        assert_eq!(
            response.error.as_ref().map(|error| error.code),
            Some(PARSE_ERROR)
        );
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn initialize_and_ping_return_protocol_results() -> Result<()> {
        let fixture = test_server().await?;
        let init = handle(&fixture.server, request("initialize", 1, json!({}))).await;
        assert_eq!(
            init.result
                .as_ref()
                .and_then(|value| value.get("protocolVersion")),
            Some(&json!(MCP_PROTOCOL_VERSION))
        );
        let ping = handle(&fixture.server, request("ping", 2, json!({}))).await;
        assert_eq!(ping.result, Some(json!({})));
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn initialized_notification_has_no_response() -> Result<()> {
        let fixture = test_server().await?;
        let response = fixture
            .server
            .handle_value(json!({
                "jsonrpc": JSONRPC_VERSION,
                "method": "notifications/initialized"
            }))
            .await;
        assert!(response.is_none());
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn tools_list_is_read_only_and_excludes_mutations() -> Result<()> {
        let fixture = test_server().await?;
        let response = handle(&fixture.server, request("tools/list", 3, json!({}))).await;
        let tools = response
            .result
            .as_ref()
            .and_then(|result| result.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let names: Vec<String> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert!(names.contains(&"alchemist_job_summary".to_string()));
        assert!(names.contains(&"alchemist_plan_file".to_string()));
        // The stdio process cannot see the server's engine or scanner.
        assert!(!names.iter().any(|name| name.contains("engine")));
        assert!(!names.iter().any(|name| name.contains("scan")));
        assert!(!names.iter().any(|name| name.contains("enqueue")));
        assert!(
            tools
                .iter()
                .all(|tool| { tool.pointer("/annotations/readOnlyHint") == Some(&json!(true)) })
        );
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn unknown_tool_returns_invalid_params_error() -> Result<()> {
        let fixture = test_server().await?;
        let response = handle(
            &fixture.server,
            request("tools/call", 4, json!({ "name": "alchemist_enqueue" })),
        )
        .await;
        assert_eq!(
            response.error.as_ref().map(|error| error.code),
            Some(INVALID_PARAMS)
        );
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn read_only_tools_return_structured_content() -> Result<()> {
        let fixture = test_server().await?;
        let response = handle(
            &fixture.server,
            request(
                "tools/call",
                5,
                json!({
                    "name": "alchemist_system_health",
                    "arguments": {}
                }),
            ),
        )
        .await;
        assert_eq!(
            response
                .result
                .as_ref()
                .and_then(|result| result.get("isError")),
            Some(&json!(false))
        );
        assert!(
            response
                .result
                .as_ref()
                .and_then(|result| result.get("structuredContent"))
                .and_then(|content| content.get("transport"))
                == Some(&json!("stdio"))
        );
        fixture.cleanup();
        Ok(())
    }

    #[tokio::test]
    async fn recent_jobs_respects_limit() -> Result<()> {
        let fixture = test_server().await?;
        fixture
            .server
            .db
            .add_job(Job {
                id: 1,
                input_path: "/tmp/input.mkv".to_string(),
                output_path: "/tmp/output.mkv".to_string(),
                status: JobState::Queued,
                decision_reason: None,
                priority: 0,
                progress: 0.0,
                attempt_count: 0,
                vmaf_score: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                input_metadata_json: None,
                source_device: None,
            })
            .await?;
        let response = handle(
            &fixture.server,
            request(
                "tools/call",
                6,
                json!({
                    "name": "alchemist_recent_jobs",
                    "arguments": { "limit": 1 }
                }),
            ),
        )
        .await;
        let jobs_len = response
            .result
            .as_ref()
            .and_then(|result| result.get("structuredContent"))
            .and_then(|content| content.get("jobs"))
            .and_then(Value::as_array)
            .map(Vec::len);
        assert_eq!(jobs_len, Some(1));
        fixture.cleanup();
        Ok(())
    }
}

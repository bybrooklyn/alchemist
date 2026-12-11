---
title: MCP Server
description: Connect AI agents to Alchemist with the Model Context Protocol, over HTTP from the running server or over stdio.
---

Alchemist speaks the Model Context Protocol (MCP), so an AI agent can check on
the queue, look at jobs, plan files before they are encoded and, if you allow
it, queue files and control the engine.

There are two ways to connect:

| | HTTP (`/api/mcp`) | stdio (`alchemist --mcp`) |
|---|---|---|
| Runs in | The running Alchemist server | A separate process on the same machine |
| Sees the live engine and scanner | Yes | No (it only reads the database) |
| Can change things | Yes, if you turn it on | Never |
| Authentication | API token | Whoever can run the binary |

Use HTTP unless you specifically want a local process that can only read.

## HTTP

The server answers MCP at `POST /api/mcp` (also `/api/v1/mcp`), using the
Streamable HTTP transport with plain JSON responses.

1. In **Settings → API tokens**, create a token. A **read-only** token gets the
   read tools; a **full-access** token is needed for planning files and for
   any tool that changes something.
2. Point your MCP client at the endpoint, sending the token as a bearer token.
   For Claude Code:

   ```bash
   claude mcp add --transport http alchemist http://your-server:3000/api/mcp \
     --header "Authorization: Bearer YOUR_TOKEN"
   ```

   Other clients take the same two things: the URL and an
   `Authorization: Bearer YOUR_TOKEN` header.

Requests are refused when:

- the credential is the browser session cookie rather than an
  `Authorization` header (so a web page you visit cannot use your login);
- the request carries an `Origin` header from a different site than the
  server (DNS-rebinding protection);
- the body is not `application/json`, or is a JSON-RPC batch.

### Allowing changes

Tools that change state are off by default. To offer them to full-access
tokens, add this to `config.toml` (it takes effect without a restart):

```toml
[mcp]
allow_writes = true
```

Agents cannot turn this on themselves: no MCP tool edits it.

Each tool follows the same access rules as the REST route it stands for, so a
read-only token sees only the tools its REST permissions allow, and
`tools/list` only lists tools the caller can use.

### Tools

Read tools:

| Tool | What it does | Token |
|------|--------------|-------|
| `alchemist_engine_status` | Whether the engine is running, paused or draining, its mode and job limit | read-only |
| `alchemist_job_summary` | Job counts by state | read-only |
| `alchemist_list_jobs` | Jobs, newest activity first; filter by `status`, `search`, `archived`; `limit` up to 50 | read-only |
| `alchemist_job_detail` | One job: state, media facts, decision and failure explanations, encode stats, last 50 log lines | read-only |
| `alchemist_savings_summary` | Storage saved, overall and by codec | read-only |
| `alchemist_system_health` | Version, whether write tools are on, the tools this token can use | read-only |
| `alchemist_scan_status` | Whether a library scan is running and its progress | full access |
| `alchemist_transcode_settings` | Codec, quality, thresholds, HDR, subtitle mode, stream rules | full access |
| `alchemist_plan_file` | Dry run for a file or folder (see below) | full access |

Write tools (only with `allow_writes = true`, full-access tokens only):

| Tool | What it does |
|------|--------------|
| `alchemist_enqueue_file` | Queue one media file |
| `alchemist_cancel_job` | Cancel a queued or running job (the source file is untouched) |
| `alchemist_restart_job` | Queue a finished, failed, skipped or cancelled job again |
| `alchemist_retry_failed_jobs` | Queue every failed and cancelled job again |
| `alchemist_set_job_priority` | Change a queued job's priority (higher runs first) |
| `alchemist_engine_control` | `pause`, `resume`, `drain` or `stop_drain` the engine |
| `alchemist_start_scan` | Scan the watch folders (`full: true` ignores cached probes) |
| `alchemist_update_transcode_settings` | Change transcode settings; pass only the fields to change in `changes` |

Write tools return the state after the action (the job's new status, the
engine status, the saved settings) rather than a bare acknowledgement.

There are deliberately no tools that delete jobs, clear history or logs,
change notification or integration settings, or manage tokens.

## Planning a file: `alchemist_plan_file`

`alchemist_plan_file` runs the same analysis and planning the queue would, on
a file or on up to 50 files of a folder, without queueing or encoding
anything. For each file it returns the decision (`transcode`, `remux`, `skip`
or `error`) and the reason, the encoder, and what happens to every track:

| Action | Meaning |
|--------|---------|
| `copy` | Kept as it is |
| `drop` | Removed from the output |
| `transcode:opus:256k` | Re-encoded (audio) |
| `convert:srt` | Converted (MP4 text subtitles going into MKV) |
| `sidecar:/path/movie.eng.srt` | Written as a separate subtitle file |
| `burn` | Drawn onto the video |

Ask an agent to plan a file before queueing it to check that nothing you care
about will be dropped. `alchemist plan <dir>` shows the same per-track view
on the command line, and `alchemist plan --json <dir>` gives it as JSON.

## stdio

```bash
alchemist --mcp
```

This starts a separate process that reads the same config and database as the
server (set `ALCHEMIST_CONFIG_PATH` and `ALCHEMIST_DB_PATH` if yours are not
in the default place). It only writes MCP messages to stdout; logs go to
stderr. It cannot see the running server's engine or scanner, and it never
changes anything.

| Tool | What it does |
|------|--------------|
| `alchemist_job_summary` | Job counts by state |
| `alchemist_recent_jobs` | Recently updated jobs, `limit` 1 to 50 |
| `alchemist_savings_summary` | Storage saved, overall and by codec |
| `alchemist_system_health` | Version, transport, database readiness, tool names |
| `alchemist_plan_file` | Dry run for a file or folder, as above |

Client configuration:

```json
{
  "command": "/usr/local/bin/alchemist",
  "args": ["--mcp"]
}
```

For a source checkout, use `target/release/alchemist` as the command.

## Protocol

- JSON-RPC `2.0`, protocol version `2025-06-18`
- Methods: `initialize`, `ping`, `tools/list`, `tools/call`; notifications are
  accepted (HTTP answers them with `202`)
- HTTP: `POST` only; `GET` answers `405` because there is no server-to-client
  event stream, and there are no sessions
- Read tools are marked `readOnlyHint: true`; cancelling a job and changing
  settings are marked `destructiveHint: true`

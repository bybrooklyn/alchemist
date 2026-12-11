# Audit Findings

Last updated: 2026-12-11

> 2026-12-11: the Jellyfin plugin was discontinued for 1.0 and its source removed.
> Findings that refer to `integrations/jellyfin` are history; `jellyfin` API tokens
> from earlier versions are now refused (`API_TOKEN_DISCONTINUED`).
>
> 2026-12-11, 1.0.0-rc.2 smoke: UX-21. The sidebar, header and dashboard islands sometimes failed
> hydration (React error #418) when another island's fetch landed first. Present since at
> least 0.3.5; not P1/P2. Resolved on `fix/hydration-store-race`.
>
> 2026-12-11, 1.0.0 blocker: P1-18. Upgrading from 0.2.x deleted the notification
> targets, schedule windows, watch folders and theme that 0.2.x kept only in the
> database, and reset its file settings. Verified with the published 1.0.0-rc.1
> binary; resolved on `fix/legacy-settings-upgrade`.
>
> 2026-12-10, release prep: RG-26, RG-27, UX-19, UX-20, TD-29 and TD-30 recorded from the
> 1.0 P2 work (none is P1/P2); every P1/P2 entry is resolved.
>
> 2026-12-10, separately: P2-72 (`video_ends_early` false positives from subtitle tracks), found while testing the extract-mode subtitle fix.
>
> 2026-12-10 round: focused networking sweep covering inbound HTTP (`server/mod.rs`,
> `auth.rs`, `middleware.rs`, `sse.rs`, `webhooks.rs`, `metrics.rs`, `wizard.rs`, the
> settings/test-notification handlers), outbound HTTP (`notifications.rs`,
> `integrations.rs`, `update.rs`) and the frontend clients (`web/src/lib/api.ts`, the
> EventSource consumers). 13 new findings: eight P2 (P2-64..71), two RG (RG-24, RG-25),
> two TD (TD-27, TD-28) and one UX (UX-18). Dropped nine candidates that did not verify
> or did not reproduce: a `config_updated` SSE key leak (`ConfigEvent` is never emitted),
> the 120 s update-download timeout (archives are about 8 MB), the `per_page=50` stable
> lookup (the latest stable is at position 22), a login dummy-hash timing oracle (the
> hash parses; both verifications take 13 ms), HTTP/1.1 six-connection SSE exhaustion
> (needs six SSE tabs), the setup-complete race (those callers already have setup
> trust), Arr season-pack payload coverage (can't be checked offline), IPv6
> rate-limiter map growth (hardening only), and `/metrics` refusing Tailscale CGNAT
> addresses (by design).
>
> 2026-09-28 round: focused sweep of file detection (`media/scanner.rs`,
> `system/watcher.rs`), probing (`media/analyzer.rs`, `db/probe_cache.rs`,
> probe failure paths), and the jobs screen (frontend `jobs/` + `server/jobs.rs`).
> 17 new findings (ten P2, two RG, four UX, one TD); dropped four candidates
> whose mechanisms did not verify (fps fallback, transient-skip starvation,
> output-probe success-gating, watcher mtime churn).

---

## P1 Issues

---

### [P1-1] Cancel during analysis can be overwritten by the pipeline

**Status: RESOLVED**

---

### [P1-2] VideoToolbox quality controls are effectively ignored

**Status: RESOLVED**

---

### [P1-3] Notification target migration rewrites the live table instead of evolving it additively

**Status: RESOLVED**

---

### [P1-4] Deleting one duplicate settings row could delete all matching rows

**Status: RESOLVED**

---

### [P1-5] Conversion expiry cleanup can delete active transcodes and their artifacts

**Status: RESOLVED**

---

### [P1-6] Manual conversion jobs silently fall back to library planning on conversion-row lookup failure

**Status: RESOLVED**

---

### [P1-7] Conversion start can queue an unlinked transcode that runs with library defaults

**Status: RESOLVED**

---

### [P1-8] Cancel and delete requests can poison future job runs with leaked cancel markers

**Status: RESOLVED**

---

### [P1-9] Race condition in job cancellation can lead to stuck "active" state

**Status: RESOLVED**

---

### [P1-10] Arbitrary file read via manual enqueue API

**Status: RESOLVED**

---

### [P1-11] `/api/jobs/clear-history` with unrecognised status deletes every job

**Status: RESOLVED**

**Files:**
- `src/db/jobs.rs:752–777` — `purge_jobs_by_filter` skips the `status IN (...)` clause when the supplied list is *empty*, not just when it is `None`.
- `src/server/jobs.rs:1074–1102` — `clear_history_handler` builds the list with `filter_map(|part| part.parse::<JobState>().ok())`, which silently drops unparsable tokens and can produce `Some(Vec::new())`.

**Severity:** P1

**Problem:**

`POST /api/jobs/clear-history?status=invalid` (or any combination where no token parses) results in `statuses = Some(vec![])`. `purge_jobs_by_filter` then does:

```rust
if let Some(st) = statuses {
    if !st.is_empty() { /* add status IN (...) */ }
    // empty -> no status filter added at all
}
```

The resulting SQL is `DELETE FROM jobs WHERE 1=1` (plus the optional `archived` filter). A single mistyped query parameter silently wipes the entire jobs table — including completed, queued, and active rows. Violates the binding "no data loss on failure" rule in DESIGN_PHILOSOPHY.md.

**Fix:**

1. In `src/db/jobs.rs::purge_jobs_by_filter`, treat empty `Some(vec)` as "match nothing":
   ```rust
   if let Some(st) = statuses {
       if st.is_empty() {
           return Ok(0); // caller asked for a status filter but supplied none
       }
       qb.push(" AND status IN (");
       /* bind each */
       qb.push(")");
   }
   ```
2. Tighten `clear_history_handler` to reject a `status` parameter that supplied at least one token but none parsed:
   ```rust
   let statuses = match params.status {
       Some(raw) => {
           let parsed: Vec<_> = raw.split(',')
               .filter_map(|part| part.parse::<JobState>().ok())
               .collect();
           if !raw.trim().is_empty() && parsed.is_empty() {
               return api_error_response(StatusCode::BAD_REQUEST,
                   "INVALID_STATUS_FILTER", "status filter contained no recognised values");
           }
           Some(parsed)
       }
       None => None,
   };
   ```
3. Add a regression test in `src/db/jobs.rs` mod tests that calls `purge_jobs_by_filter(Some(vec![]), None)` on a populated DB and asserts `0` rows affected and the jobs survive.

---

### [P1-12] Native mac app: SSE is dead in production — `AsyncBytes.lines` never yields the blank-line frame delimiter

**Status: RESOLVED** — SSE byte→line framing now lives in `AlchemistSSEParser`
(`consume(byte:)`/`consume(data:)`) so it survives `.lines` dropping the blank-line
delimiters; a defensive flush handles servers that omit them. `streamEvents` iterates
raw bytes, yields a synthetic `.connected` marker on a live 2xx response, and maps a 401
to `.unauthorized`. Check `sseParserSplitsFramesFromRawBytes` drives two complete frames
through the real byte path.

**Files:**
- `native/mac/Sources/AlchemistMacCore/API/AlchemistAPIClient.swift:377` — `for try await line in stream.lines` feeds the parser
- `native/mac/Sources/AlchemistMacCore/Models/AlchemistModels.swift:1301–1335` — `AlchemistSSEParser.parse(line:)` only flushes an event on an empty line
- `native/mac/Sources/AlchemistMacChecks/main.swift:60–76` — check passes by feeding `parse(line: "")` manually

**Severity:** P1

**Problem:**

SSE frames end with a blank line, and `AlchemistSSEParser` flushes the pending event only when `line.isEmpty`. But `URLSession.AsyncBytes.lines` (Foundation `AsyncLineSequence`) silently skips empty lines — verified empirically: piping `event: progress\n\ndata: x\n\nlast\n` through `FileHandle.bytes.lines` yields exactly 3 lines, no empties. In production the parser never sees the delimiter, so `eventName` is overwritten by each new `event:` line and `dataLines` accumulates JSON from multiple events (joined with `\n` → undecodable). Net effect: no progress, status, decision, log, engine, or config events ever reach the native UI. Combined with P2-38, the app's entire live-update layer is non-functional; `AlchemistMacChecks` passes because it bypasses the byte path.

**Fix:**

1. In `AlchemistAPIClient.streamEvents()`, stop using `.lines`. Iterate raw bytes and split manually, preserving empty lines:
   ```swift
   var parser = AlchemistSSEParser()
   var buffer: [UInt8] = []
   for try await byte in stream {
       if byte == UInt8(ascii: "\n") {
           var line = String(decoding: buffer, as: UTF8.self)
           if line.hasSuffix("\r") { line.removeLast() }
           buffer.removeAll(keepingCapacity: true)
           if let event = parser.parse(line: line) {
               continuation.yield(event)
           }
       } else {
           buffer.append(byte)
       }
   }
   ```
   Keep the existing `parser.finish()` at stream end.
2. Defensively, also flush the pending frame in `AlchemistSSEParser.parse` when a new `event:` line arrives while `eventName != nil || !dataLines.isEmpty` — return the flushed event before recording the new name.
3. Update `AlchemistMacChecks.sseParserUsesBackendEventNames` to drive a `Data` fixture of two complete frames through the real byte-splitting path, not hand-fed lines.
4. Verify with `just mac-run-bundled`: start an encode and confirm progress bars move without pressing Refresh.

---

### [P1-13] Native mac app: bundled daemon stdout/stderr pipes are never drained — daemon freezes once the 64 KB pipe buffer fills

**Status: RESOLVED** — stdout+stderr now stream to
`~/Library/Application Support/Alchemist/daemon.log` (`FileHandle`, no undrained
`Pipe()`), so the daemon can't block once the buffer fills. `recentLogLines()` exposes
the tail (surfaced on start/crash failures) and the log path is shown in SystemView's
Host Paths card.

**Files:**
- `native/mac/Sources/AlchemistMacCore/Daemon/DaemonController.swift:52–53` — `process.standardOutput = Pipe(); process.standardError = Pipe()` with no reader

**Severity:** P1

**Problem:**

Two `Pipe()`s are attached and never read. Once alchemistd (running with `RUST_LOG=info`) has written ~64 KB of log output, its next `write(2)` to stdout blocks forever — a library scan or a few encodes is enough. The daemon then hangs mid-operation (jobs stuck in `encoding`, API unresponsive) and the app shows no error. This is a guaranteed-eventual hang, not a race.

**Fix:**

1. In `startBundledDaemon`, drain both pipes. Simplest robust option — stream to a log file under Application Support:
   ```swift
   let logURL = AlchemistSupportPaths.root.appendingPathComponent("daemon.log")
   FileManager.default.createFile(atPath: logURL.path, contents: nil)
   let handle = try FileHandle(forWritingTo: logURL)
   process.standardOutput = handle
   process.standardError = handle
   ```
   Or keep `Pipe()` and attach `readabilityHandler`s appending to a ring buffer surfaced in SystemView (better diagnostics; prefer this if cheap).
2. Expose the last N stderr lines via `DaemonController` so bind failures (see P2-40) become visible.
3. Add the log path to SystemView's "Host Paths" card.

---

### [P1-14] VideoToolbox is reported "available" by a probe that allows software fallback, but the real encode forbids it and requests an unsupported `-q:v` mode — every hardware encode fails on session-less hosts, then retries forever

**Status: RESOLVED (2026-06-22).** Probe honesty: `probe_args_for_backend` no longer
passes `-allow_sw 1`, so detection matches the real (hardware-only) command and VT is not
selected when no hardware session can open (`hardware.rs`, test
`videotoolbox_probe_is_hardware_only_and_matches_real_command`). One-time runtime CPU
fallback: on an encoder-open FFmpeg failure the pipeline re-plans onto the CPU encoder
(`cpu_fallback_plan`) and re-runs once before failing (`pipeline.rs`, tests
`cpu_fallback_plan_swaps_hardware_encoder_for_cpu_crf`,
`encoder_cpu_equivalent_and_is_hardware`). Reclassification: `map_failure` now maps
encoder-open failures to `EncoderUnavailable` (not `Transient`) via
`explanations::is_encoder_open_failure` (new `encoder_open_failed` stderr signature), so
they stop retrying and surface a coded, docs-linked explanation. The misleading `-q:v`
clamp comment was corrected.

**Files:**
- `src/system/hardware.rs:407–417` — the capability probe adds `-vf format=yuv420p`, **`-allow_sw 1`**, and no rate-control flag, then encodes one frame.
- `src/media/ffmpeg/videotoolbox.rs:3–47` — `append_args` emits `-c:v hevc_videotoolbox` + `-q:v <n>` (constant quality) and **never emits `-allow_sw`**.
- `src/media/pipeline.rs:2552–2558` — `map_failure` maps any `AlchemistError::FFmpeg(_)` to `JobFailure::Transient` (catch-all `_ =>`).

**Severity:** P1

**Problem:**

Reproduced on this host (Apple M4, arm64) and matches the user's daemon log (`hevc_videotoolbox … Could not open encoder before EOF … error code: -22 (Invalid argument)`, job retried as `Transient`). Three compounding defects:

1. **Detection/runtime mismatch.** The probe validates VideoToolbox *with software fallback enabled* (`-allow_sw 1`) and no rate control, so it succeeds even in a context that cannot create a hardware VT session (LaunchDaemon / SSH / headless / sandboxed). The real encode command (`videotoolbox.rs`) **omits `-allow_sw`**, so it requires a hardware session. On any host where the daemon runs without GUI/WindowServer access, detection reports "VideoToolbox available", the planner selects `hevc_videotoolbox`, and **every** encode then dies with `-22`. Verified directly:
   ```
   probe   : ffmpeg … -c:v hevc_videotoolbox -allow_sw 1 -frames:v 1 -f null -   → exit 0 (PASS)
   encode  : ffmpeg … -c:v hevc_videotoolbox -q:v 28 -f null -                   → "Conversion failed!"
   ```
2. **Unsupported constant-quality mode.** Even with `-allow_sw 1`, the software VideoToolbox encoder rejects `-q:v` (constant quality): `-allow_sw 1 -q:v 28` fails, while `-allow_sw 1 -b:v 1500k` succeeds (25 frames). The CQ path introduced by the P1-2 fix produces a command this build/encoder cannot open; bitrate mode is the working path. The code comment ("VideoToolbox -q:v: 1 (best) to 100 (worst)") is also inaccurate.
3. **Misclassified as Transient → infinite retry, no CPU fallback.** A VideoToolbox "Could not open encoder / Invalid argument" is deterministic — the identical command fails identically on every attempt. `map_failure`'s catch-all marks it `Transient`, so the job is re-queued and re-run forever instead of either falling back to CPU (the project's stated "hardware acceleration … with CPU fallback") or being marked a permanent encoder failure.

Net user-visible effect: on an affected host the entire library "encodes" but produces nothing, the queue churns failed→queued→failed, and the logs fill with `-22`. This breaks the core transcode promise and contradicts the "deterministic behavior / explicit error handling over implicit fallbacks" design rule.

**Fix:**

1. Make detection represent the real command. Either drop `-allow_sw 1` from `probe_args_for_backend` (so the probe fails exactly when the production encoder would and the planner correctly falls back to CPU), **or** add `-allow_sw 1` to the real `videotoolbox.rs` command so software VT is a legal fallback. Recommend the former for hardware-accel hosts and exposing the latter as an explicit "allow software VideoToolbox" setting — but the two must agree.
2. In `src/media/ffmpeg/videotoolbox.rs::append_args`, stop emitting constant-quality `-q:v` for VideoToolbox unless validated on the target. Default to bitrate-based rate control (`-b:v`/`-maxrate`/`-bufsize`, already implemented in the `RateControl::Bitrate` arm) derived from the CRF target, and only keep `-q:v` behind a capability check that actually opened a CQ session during probing. Fix the misleading scale comment.
3. In `src/media/pipeline.rs`, detect encoder-open failures from FFmpeg stderr ("Could not open encoder", "Error while opening encoder", "Invalid argument" at session create) and route them to a non-Transient outcome: trigger the planned CPU fallback if `allow_fallback`, else classify `JobFailure::EncoderUnavailable` so the job stops retrying and the UI surfaces an actionable reason.
4. Add a probe-time CQ validation: when constant-quality is requested for VideoToolbox, run a one-frame `-q:v` probe and cache whether it opened; only emit `-q:v` when it did.
5. Tests: a unit test asserting probe args and real-encode args use the same `-allow_sw` policy; a `map_failure`/stderr-classifier test that an encoder-open failure is not `Transient`.

---

### [P1-15] One unreadable file freezes the entire encode queue — the auto-analysis pass never terminates

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/media/processor.rs` — `_run_analysis_pass` re-queries at offset 0 until the batch is empty.
- `src/media/pipeline.rs` — `analyze_job_only`'s failure paths set `Failed` without recording a decision.
- `src/db/jobs.rs` — `get_jobs_for_analysis_batch` selection predicate.

**Severity:** P1

**Problem:**

`get_jobs_for_analysis_batch` selects `status IN ('queued', 'failed') AND NOT EXISTS
(SELECT 1 FROM decisions WHERE job_id = j.id)`. `_run_analysis_pass` loops on that query
at offset 0 and relies on analyzed jobs dropping out of the set:

```rust
loop {
    let batch = self.db.get_jobs_for_analysis_batch(0, batch_size).await?;
    if batch.is_empty() { break; }
    for job in batch { pipeline.analyze_job_only(job).await; }
}
```

`analyze_job_only`'s three failure paths — `analysis_failed`, `profile_lookup_failed`,
`planning_failed` — write a `logs` row and a `job_failure_explanations` row and set the
job to `Failed`. None writes a `decisions` row, and `failed` is **inside** the selection
set. The job is therefore re-selected on the next iteration, forever.

Consequences, from a single unreadable, missing, permission-denied, or unsupported file:

1. `analyze_pending_jobs_boot` never returns, so `set_boot_analyzing(false)` never runs.
   `run_loop` blocks on `if self.is_paused() || self.is_boot_analyzing()`, so the engine
   claim loop **never starts a single job** — the whole queue is dead for the life of the
   process.
2. The stuck pass holds the `analysis_semaphore` permit forever, so every later
   watcher-triggered pass `try_acquire`s and silently skips.
3. ffprobe is respawned on the bad file continuously, and each iteration inserts another
   `logs` row — the same unbounded-DB-growth class as the P1 log flood.

`analyze_with_cache` does not cache negative results, and `probe_cache_key_for_path`
fails before ffprobe even runs when the file is missing, so nothing short-circuits it.

**Fix (applied):**

1. `analyze_job_only` now records a decision (`record_job_decision(job_id, "skip", &reason)`)
   on the `analysis_failed` and `planning_failed` paths, so the job leaves the selection
   set. `explanations::decision_from_legacy` already had dedicated `analysis_failed` and
   `planning_failed` **Decision** arms, confirming this was the intended shape.
2. `profile_lookup_failed` deliberately still records **no** decision: it is a transient
   database error, not a property of the file, so the job stays eligible for the next pass.
3. `_run_analysis_pass` tracks the job ids it has already attempted in this pass and stops
   when a batch contains none that are new, logging a warning. This guarantees termination
   for the transient case above and for any future predicate drift.
4. Regression test: `media::pipeline::tests::analysis_failure_leaves_the_auto_analysis_selection_set`
   asserts the failed job is gone from `get_jobs_for_analysis_batch` afterwards. Its sibling
   `analyze_job_only_marks_job_failed_without_decision_on_profile_lookup_failure` still
   asserts the opposite for the transient path, pinning both halves.

---

### [P1-16] Disabling the last schedule window strands the engine paused, and the UI cannot recover it

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/scheduler.rs` — `check_schedule`'s `enabled_windows.is_empty()` early return.
- `src/media/processor.rs` — `Agent::resume` / `Agent::is_paused`.

**Severity:** P1

**Problem:**

`check_schedule` returned early when no enabled windows exist, with the comment "No
schedule active -> Do nothing, leave current state alone". `set_scheduler_paused(false)`
was reachable *only* from the `in_window` branch below it, so the early return could never
clear an already-set pause.

Reproduction: configure an off-peak window (say 01:00–06:00). At midday the scheduler sets
`scheduler_paused = true`. Now disable or delete that window — `settings.rs` calls
`state.scheduler.trigger()`, `check_schedule` runs, finds no enabled windows, and returns
without clearing the flag.

The engine is now permanently paused. `Agent::resume()` only clears the *manual* `paused`
flag and `is_paused()` is `paused || scheduler_paused`, so the UI's Resume button reports
success and changes nothing. Only restarting the process recovers it, because
`scheduler_paused` is constructed `false`.

**Fix (applied):**

`check_schedule` now clears the scheduler pause before returning when no enabled window
remains — "no schedule" means "no restriction", matching the semantics used everywhere
else. Regression test:
`scheduler::tests::no_enabled_windows_clears_an_existing_scheduler_pause` (verified to
fail against the pre-fix code).

---

### [P1-17] A stalled FFmpeg process is reported as a user cancellation

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/orchestrator.rs` — `run_ffmpeg_command`'s 120 s stall watchdog and its `killed` flag.
- `src/media/pipeline.rs` — the `AlchemistError::Cancelled` arm of `process_job`.

**Severity:** P1

**Problem:**

`run_ffmpeg_command` sets one `killed` flag for two very different events — the user's
cancel channel firing, and the watchdog killing a process that produced no stderr for 120
seconds — then returns `Err(AlchemistError::Cancelled)` for both.

A hung encoder therefore looked exactly like someone pressing Cancel:

- the job was written as `Cancelled`, not `Failed`;
- no failure explanation was recorded, so the UI showed no reason;
- `map_failure` was never consulted, so the transient retry never ran;
- telemetry logged `failure_reason: "cancelled"`.

A hardware encoder that wedges — the most common cause — produced a queue full of jobs
the user never cancelled, with no diagnostic anywhere.

**Fix (applied):**

A separate `stalled` flag distinguishes the watchdog kill. It now returns
`AlchemistError::FFmpeg("FFmpeg produced no output for 120s and was killed as stalled.
Last output:\n…")`, which `map_failure` classifies as `JobFailure::Transient` — so the job
is marked `Failed`, gets a real explanation, and is retried with backoff. The user's
cancel channel still returns `Cancelled`.

---

### [P1-18] Upgrading from 0.2.x deletes notification targets, schedule windows, watch folders and the theme on first start

**Status: RESOLVED (2026-12-11).**

**Files:**
- `src/main.rs:514–528` — startup called `project_config_to_db` right after opening the database; now calls `settings::adopt_and_project`.
- `src/main.rs:135–190` — `apply_reloaded_config`, the config-file reload, which projected the same way, including the defaults a missing file loads as.
- `src/db/config.rs:885–920` — `replace_config_projection` replaces `watch_dirs`, `notification_targets`, `schedule_windows`, `file_settings` and the `active_theme_id` preference with config.toml.
- `src/db/config.rs:33–58` — `flag_legacy_settings_database` (fix), called from `Db::new` before migrations (`src/db/mod.rs:117`).
- `src/db/config.rs:955–1067` — the marker accessors and `get_database_settings` (fix).
- `src/settings.rs:115–466` — `adopt_and_project`, `merge_database_settings`, `notification_target_from_row`, `save_adopted_config` (fix).
- `src/wizard.rs:148–186` — the CLI wizard (`alchemist --wizard`) wrote empty sections (fix).

**Severity:** P1

**Problem:**

Alchemist 0.2.x kept extra watch folders, notification targets, schedule windows, file
settings and the theme only in the database: `git show v0.2.9:src/config.rs` has no such
sections and there is no projection. 0.3.0 made config.toml their source of truth, and
every start since runs `project_config_to_db`, which replaces those tables with what
config.toml says. A 0.2.x config.toml says nothing about them, so the first start after
upgrading deleted every notification target, schedule window, database-managed watch
folder and the theme, and reset file settings to `mkv` / `-alchemist` / `keep`. Media and
job history survived. Reproduced with the published 1.0.0-rc.1 binary on
`tests/fixtures/db_v0_2_5.sqlite`: after one start those rows were gone and file settings
went from `mp4|-legacy|replace` to `mkv|-alchemist|keep`. A lost config file did the same
to any install, since the missing file loads as `Config::default()`, which is then
projected. `tests/integration_db_upgrade.rs` checked the migrated database but never ran
the startup projection, so it missed this.

```rust
let db = Arc::new(db::Db::new(db_path.to_string_lossy().as_ref()).await?);
alchemist::settings::project_config_to_db(db.as_ref(), &config).await?; // replaces the tables
```

**Fix (applied):**

1. `Db::new` reads `schema_info.schema_version` before migrating. At 2 or lower (what
   0.2.x leaves; 3 comes from `20260320090000_jobs_archived`, which shipped with the
   projection in 0.3.0, and the projection commit is its ancestor), or when it does not
   parse, it inserts `legacy_settings_adoption = pending`. This runs before migrations
   because each migration commits on its own, so an interrupted run would hide the old
   version. A fresh database has no `schema_info` yet and is not marked.
2. Startup and the config reload call `settings::adopt_and_project`. The database's
   settings are adopted when config.toml is missing (it is then the only copy) or the
   marker is `pending`. Lists are merged: watch folders by path, targets by type and
   settings, windows by value, anything the config already has is skipped. File settings
   and the theme are taken only while the config still has the defaults.
3. With an existing config, the adopted config is checked to serialize and load back.
   The old file is copied to `config.toml.before-db-settings.bak`, config.toml is saved,
   then projected, and the marker becomes `done`. So adoption runs once, and a later
   removal from config.toml stays removed. If `ALCHEMIST_CONFIG_MUTABLE=false` or the
   save fails, the adopted settings are used for that run and kept in the database, the
   marker stays `pending`, and the next start tries again.
4. With no config file, the config is rebuilt from the database in memory. Nothing is
   written and the marker is untouched, so setup mode appears exactly as before. The
   setup wizard starts from the settings bundle, which now carries those settings with
   secrets masked. Its save restores the secrets from the running config and writes
   everything to config.toml.
5. A database that never belonged to 0.2.x gets no marker, so its rows are still
   replaced by config.toml, as before.
6. CLI overrides are applied after the adoption save, so `--append` and
   `--output-directory` never reach config.toml.
7. 0.2.x shapes are mapped. Notification targets are read through their v2 columns,
   which migration `20260407110000` fills from `target_type` / `endpoint_url` /
   `auth_token`. The JSON null that a missing token becomes is dropped: TOML cannot hold
   it, and the save failed with `unsupported unit type`. 0.2.x event names
   (`completed`, `failed`, `queued`) are normalized. Schedule days are parsed from JSON,
   and watch folders keep `recursive`. Secrets go into config.toml as the database
   stored them.
8. Rows that cannot be represented are logged by name and reason, with no secret, and
   are not carried over:
   - a target that cannot send: a Gotify target without a token, or an empty URL;
   - a schedule window that fails validation;
   - file settings with a path separator.

   Two kinds of row are kept in a changed form:
   - a target with no event Alchemist sends is kept but disabled;
   - a target with no name gets its type's name.

   The `extensions` column and rows with `enabled = 0` are reported but not carried
   over. config.toml has no field for either, and no release ever wrote them.
9. `alchemist --wizard` starts the sections it does not ask about from the database, so
   recreating a lost config no longer empties them. After writing, it marks a pending
   database `done`.
10. A config reload refuses a missing config.toml and keeps the running config.
    Renaming the file away sends `Modify(Name(From))` for its path, which reloads, and
    `Config::load` then returned the defaults, which the projection wrote over the
    database. This path predates 1.0.0-rc.1.

Tests:

- `tests/integration_db_upgrade.rs` runs `adopt_and_project` on the v0.2.5 fixture, with
  extra Gotify and webhook rows (one with no token), a non-recursive folder and a
  disabled window. The database is reopened for each start. The tests cover:
  - a 0.2.x-style config.toml (`v0_2_5_upgrade_with_legacy_config_keeps_database_settings`);
  - no config file, then the wizard's bundle round trip (`v0_2_5_upgrade_without_config_file_keeps_database_settings`);
  - deletion after adoption, of one target and then of every section (`settings_removed_from_config_after_adoption_stay_removed`);
  - a read-only config (`read_only_config_keeps_database_settings_until_saved`);
  - CLI overrides (`cli_overrides_are_not_saved_by_adoption`);
  - a non-0.2.x database whose stray rows are still replaced (`current_install_database_rows_missing_from_config_are_replaced`).
- With `adopt_and_project` reduced to the old projection-only behaviour, all five 0.2.x
  tests fail: the database comes back empty with `mkv|-alchemist|keep`.
- Unit tests in `src/settings.rs` cover the row mapping, and
  `db::config::tests::legacy_settings_flag_follows_the_pre_migration_schema_version`
  covers the marker.
- `tests::config_reload_of_a_missing_file_keeps_settings` in `src/main.rs` covers the
  reload. It fails without the guard.
- Checked live with the built binary on fixture copies:
  - a 0.2.x config, over two starts;
  - no config, then a real `POST /api/setup/complete` with the bundle: config.toml got
    the real webhook URL and every row survived;
  - `alchemist --wizard` under a pseudo-terminal.

---

## P2 Issues

---

### [P2-1] Convert does not reuse subtitle/container compatibility checks

**Status: RESOLVED**

---

### [P2-2] Completed job metadata omitted at the API layer

**Status: RESOLVED**

---

### [P2-3] LAN-only setup exposed to reverse proxy misconfig

**Status: RESOLVED**

---

### [P2-4] N+1 DB update in batch cancel

**Status: RESOLVED**

---

### [P2-5] Missing archived filter in health and stats queries

**Status: RESOLVED**

---

### [P2-6] Daily summary notifications bypass SSRF protections

**Status: RESOLVED**

---

### [P2-7] Silent reprobe failure corrupts saved encode stats

**Status: RESOLVED**

---

### [P2-8] Finalization reprobes the input file instead of the encoded output

**Status: RESOLVED**

---

### [P2-9] Job detail handler turns database failures into empty sections and still returns 200

**Status: RESOLVED**

---

### [P2-10] `%` and `_` in watch folder paths can assign the wrong library profile

**Status: RESOLVED**

---

### [P2-11] Login collapses database errors into “invalid credentials”

**Status: RESOLVED**

---

### [P2-12] Job SSE reconciliation leaves filtered tables and the detail modal stale

**Status: RESOLVED**

---

### [P2-13] Conversion upload buffers the entire video into memory

**Status: RESOLVED**

---

### [P2-14] Conversion preview can return 200 even when the saved settings were not persisted

**Status: RESOLVED**

---

### [P2-15] Engine mode requests can fail persistently but still change the live runtime

**Status: RESOLVED**

---

### [P2-16] Auth middleware turns session and API-token database failures into fake 401s

**Status: RESOLVED**

---

### [P2-17] Bulk watch-dir sync can persist a broken config even when the request returns an error

**Status: RESOLVED**

---

### [P2-18] Profile lookup failures still produce authoritative decisions and intelligence recommendations

**Status: RESOLVED**

---

### [P2-19] Deleting a conversion can report success even when the linked job was never archived

**Status: RESOLVED**

---

### [P2-20] Library intelligence endpoint performs unbounded N+1 planning work on every request

**Status: RESOLVED**

---

### [P2-21] Browser-side backup download defeats the backend’s streaming snapshot path

**Status: RESOLVED**

---

### [P2-23] Library reanalyze handler performs unbounded row loading

**Status: RESOLVED**

---

### [P2-24] Library health scan flag plumbed but never consulted (regression of RG-5)

**Status: RESOLVED**

**Files:**
- `src/server/scan.rs:218–231` — `start_library_health_scan_handler` spawns an unguarded task.
- `src/server/mod.rs:172`, `:202`, `:295`, `:375` — `library_health_scan_in_progress: Arc<AtomicBool>` is allocated and threaded into `AppState` but never `.load()`-ed or `.store()`-ed anywhere except in test setup.
- `src/main.rs:997` — created and seeded `false`, never written.

**Severity:** P2

**Problem:**

RG-5 (resolved 2026-04-30) was "Library health scan endpoint allows overlapping full-library runs". The fix introduced `library_health_scan_in_progress: AtomicBool` and threaded it through `AppState`, but `start_library_health_scan_handler` does not consult it. The atomic is plumbed but inert. Two simultaneous `POST /api/library/health/scan` calls each spawn a `run_library_health_scan` task; both call `db.create_health_scan_run()` and then crawl every health-eligible file concurrently. Disk I/O contention can starve the encode pipeline, and double-counted health rows are written.

```rust
pub(crate) async fn start_library_health_scan_handler(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let db = state.db.clone();
    tokio::spawn(async move {
        run_library_health_scan(db).await;
    });
    (StatusCode::ACCEPTED, axum::Json(serde_json::json!({ "status": "accepted" })))
        .into_response()
}
```

No `compare_exchange`, no early-return path.

**Fix:**

1. In `src/server/scan.rs::start_library_health_scan_handler`, guard with the atomic:
   ```rust
   if state.library_health_scan_in_progress
       .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
       .is_err()
   {
       return api_error_response(StatusCode::CONFLICT,
           "HEALTH_SCAN_IN_PROGRESS",
           "A library health scan is already running");
   }
   let db = state.db.clone();
   let flag = state.library_health_scan_in_progress.clone();
   tokio::spawn(async move {
       run_library_health_scan(db).await;
       flag.store(false, Ordering::SeqCst);
   });
   ```
2. Use a small RAII guard so the flag clears even if the task panics. The existing `run_library_health_scan` already wraps its body in `AssertUnwindSafe.catch_unwind()`, but the wrapper that clears the flag must run regardless of panic.
3. Add an integration test in `src/server/tests.rs` that fires two POSTs and asserts the second returns 409 with `HEALTH_SCAN_IN_PROGRESS`.

---

### [P2-25] `get_stats` returns counts that include archived jobs

**Status: RESOLVED**

**Files:**
- `src/db/stats.rs:29–47` — `get_stats` queries `FROM jobs GROUP BY status` with no `WHERE archived = 0` clause.
- `src/server/stats.rs:22–63` — `get_stats_data` / `stats_handler` consume the result as `total`/`active`/`failed`/`completed`.
- `src/db/stats.rs:368–435` — `get_daily_summary_stats` shares the same omission for its `CASE WHEN` aggregation.

**Severity:** P2

**Problem:**

P2-5 (resolved) explicitly added `archived = 0` filters to health and other stats queries. The base `get_stats` query was missed:

```rust
let stats = sqlx::query("SELECT status, count(*) as count FROM jobs GROUP BY status")
```

The dashboard "Total Jobs", "Completed", "Failed" cards include rows the user cleared via *Clear completed* (which archives rather than deletes). After running the queue for a few weeks the displayed total drifts arbitrarily upward and never matches the table the user can actually see, which is filtered to `archived = 0` by `jobs_table_handler`. The same omission in `get_daily_summary_stats` makes daily notification emails over-count.

**Fix:**

1. In `src/db/stats.rs::get_stats`, mirror `get_job_stats`:
   ```rust
   let stats = sqlx::query(
       "SELECT status, count(*) as count FROM jobs WHERE archived = 0 GROUP BY status",
   )
   ```
2. In `src/db/stats.rs::get_daily_summary_stats`, add the same `WHERE archived = 0` to the outer aggregation over `FROM jobs`.
3. Extend the existing `get_aggregated_stats_excludes_archived_jobs` test in `src/db/stats.rs` so it also asserts `get_stats` drops archived rows from its map.

---

### [P2-26] Concurrent install_system_update can race two update helpers

**Status: RESOLVED**

**Files:**
- `src/server/system.rs:645–764` — `install_system_update_handler` has no mutex protecting the stage/spawn/exit sequence.
- `src/update.rs:269–302` — `spawn_update_helper` forks a shell script and exits the parent 750ms later.

**Severity:** P2

**Problem:**

Two simultaneous `POST /api/system/update/install` calls from the same operator (impatient click, retry after spinner timeout) each call `stage_update_asset`, `create_update_backup`, and `spawn_update_helper`. Both spawn shell helpers that wait for *this* process to exit and then `mv` the staged binary into place. The second helper races the first: it can move the in-flight `.failed-update` rollback back over the freshly written binary, or both fight for the same `current` path.

`tokio::spawn(async { sleep(750ms); exit(0); })` is racy on its own — the second call still proceeds for ~750 ms before `process::exit(0)` fires.

**Fix:**

1. Add `update_install_in_progress: Arc<AtomicBool>` to `AppState` (mirror `library_health_scan_in_progress`).
2. Gate `install_system_update_handler`:
   ```rust
   if state.update_install_in_progress
       .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
       .is_err()
   {
       return api_error_response(StatusCode::CONFLICT,
           "UPDATE_INSTALL_IN_PROGRESS",
           "An update install is already in progress");
   }
   ```
3. Clear the flag on every early-return path (drain pending, asset/version unavailable, stage failure, helper spawn failure). A small RAII guard struct that clears on `Drop` is the cleanest implementation.

---

### [P2-27] reanalyze_library_root_handler silently swallows per-root DB errors

**Status: RESOLVED**

---

### [P2-28] PERF-3 probe cache stores `file_id` but never verifies it on read

**Status: RESOLVED** — `get_media_probe_cache_with_file_id` now compares the stored hint; `analyze_with_cache` passes the current `file_id`. Half-known identity is treated as a miss. Tests `file_id_mismatch_is_treated_as_cache_miss` and `legacy_rows_without_file_id_still_hit` added. Follow-up from codex review: the Unix `file_id` now encodes `dev:<dev>:ino:<ino>` (full POSIX file identity) rather than `ino` alone, since inode numbers are only unique within one filesystem.

**Files:**
- `src/media/analyzer.rs:345–361` — `probe_cache_key_for_path` computes the inode/volume hint into `ProbeCacheKey.file_id`.
- `src/media/analyzer.rs:363–433` — `analyze_with_cache` writes `file_id` on miss (line 414) but the lookup at line 369–386 only passes `(input_path, mtime_ns, size_bytes, probe_version)`.
- `src/db/probe_cache.rs:6–46` — `get_media_probe_cache` SQL `WHERE input_path = ? AND mtime_ns = ? AND size_bytes = ? AND probe_version = ?` — no `file_id` clause.
- `migrations/20260513120100_watch_dirs_last_scanned_and_probe_cache_file_id.sql:8–12` — adds the column the lookup never consults.

**Severity:** P2

**Problem:**

CHANGELOG.md for 0.3.2-rc.3 advertises PERF-3 as: "re-analysis is skipped when path, size, mtime, and inode/volume index all match." In code, the inode/volume part is write-only — the analyzer computes `file_id` and stores it on cache miss, but neither the cache key nor the read path ever compares it against the stored value. The behavior is identical to the pre-PERF-3 design.

```rust
// analyze_with_cache, src/media/analyzer.rs
db.get_media_probe_cache(
    &cache_key.input_path,
    cache_key.mtime_ns,
    cache_key.size_bytes,
    &cache_key.probe_version,
)
// ↑ no file_id passed; cache_key.file_id is only used for the write below.
```

```sql
-- get_media_probe_cache
SELECT analysis_json
  FROM media_probe_cache
 WHERE input_path = ? AND mtime_ns = ? AND size_bytes = ? AND probe_version = ?
```

The doc comment on `upsert_media_probe_cache_with_file_id` (probe_cache.rs:67–71) explicitly states: *"callers can verify that path+size+mtime really match the same on-disk object instead of a replaced inode that happens to share metadata."* The only caller (`analyze_with_cache`) never performs that verification.

Failure mode this leaves on the table: when a file is replaced atomically (rsync `--inplace`, snapshot restore, hardlink swap) and the new content happens to share path + size + mtime second-precision with the prior file, the analyzer returns the stale analysis instead of re-probing — which is the exact scenario PERF-3 documented as the reason for storing the file_id.

**Fix:**

1. Extend `get_media_probe_cache` to accept and verify the optional `file_id`. Treat `(stored=None, supplied=Some)` and `(stored=Some, supplied=None)` as cache misses, because we can't prove identity matches with only one half:
   ```rust
   pub async fn get_media_probe_cache_with_file_id(
       &self,
       input_path: &str,
       mtime_ns: i64,
       size_bytes: i64,
       probe_version: &str,
       file_id: Option<&str>,
   ) -> Result<Option<String>> {
       let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
           "SELECT analysis_json, file_id
              FROM media_probe_cache
             WHERE input_path = ? AND mtime_ns = ? AND size_bytes = ? AND probe_version = ?",
       )
       .bind(input_path).bind(mtime_ns).bind(size_bytes).bind(probe_version)
       .fetch_optional(&self.pool)
       .await?;
       let Some((json, stored_fid)) = row else { return Ok(None) };
       match (stored_fid.as_deref(), file_id) {
           (Some(a), Some(b)) if a != b => Ok(None),       // identity changed
           (Some(_), None) | (None, Some(_)) => Ok(None),  // half-known → don't trust
           _ => Ok(json),                                  // both None or both matching
       }
       // touch last_accessed_at as before
   }
   ```
2. In `analyze_with_cache`, call the new function and pass `cache_key.file_id.as_deref()`. Keep `get_media_probe_cache` as a thin shim that calls the new one with `file_id = None` for callers that genuinely don't have one.
3. Add a `probe_cache.rs` unit test: insert a row with `file_id = Some("ino:1")`, query with `file_id = Some("ino:2")`, assert `None`; query with `Some("ino:1")` asserts `Some(json)`.

---

### [P2-29] `clear_media_probe_cache_under` triggers undefined LIKE behavior on Windows paths

**Status: RESOLVED** — the prefix is now `\`/`%`/`_`-escaped before binding, mirroring `db/jobs.rs` search escaping. Test `clear_under_prefix_handles_windows_and_wildcard_paths` covers Windows backslash prefixes and literal underscores.

**Files:**
- `src/db/probe_cache.rs:110–133` — `clear_media_probe_cache_under` binds raw Windows paths into a LIKE pattern with `ESCAPE '\'`.
- `src/system/scanner.rs:103–121` — `start_scan_with_options(force_full = true)` is the production caller; every Windows force-full scan exercises this path.

**Severity:** P2

**Problem:**

```rust
let mut like_pattern = normalized.clone();
like_pattern.push('%');

let result = sqlx::query(
    "DELETE FROM media_probe_cache
     WHERE input_path = ? OR input_path LIKE ? ESCAPE '\\'",
)
.bind(path_prefix)
.bind(like_pattern)
```

The escape character is `\`. The `like_pattern` is the path itself with no pre-escaping. On Windows the path is `C:\Users\me\library\%`. SQLite docs state: *"If the escape character is followed by any other character, the result of the LIKE function is undefined."* That is exactly what happens here — every `\` in the path is followed by an arbitrary alphanumeric.

SQLite's current implementation tolerantly treats `\X` (X not in `_`/`%`/`\`) as literal `X`, so the pattern silently becomes the literal string `C:Usersmelibrary` followed by a literal `%` (because the final `\%` strips the wildcard meaning). That string matches no real cached row, so on Windows the force-full scan's "wipe probe cache under this prefix" step is a no-op. Result: force-full scans on Windows do not refresh probe data, defeating the only documented purpose of the button.

`src/db/jobs.rs:572–580` already shows the correct pattern (manual pre-escape of `\`, `%`, `_` before binding with `ESCAPE '\\'`). The cache wipe was missed.

**Fix:**

1. Mirror the search-query escaping in `clear_media_probe_cache_under`:
   ```rust
   pub async fn clear_media_probe_cache_under(&self, path_prefix: &str) -> Result<u64> {
       let normalized = /* unchanged */;
       let escaped = normalized
           .replace('\\', "\\\\")
           .replace('%', "\\%")
           .replace('_', "\\_");
       let like_pattern = format!("{}%", escaped);
       let result = sqlx::query(
           "DELETE FROM media_probe_cache
            WHERE input_path = ? OR input_path LIKE ? ESCAPE '\\'",
       )
       .bind(path_prefix)
       .bind(like_pattern)
       .execute(&self.pool)
       .await?;
       Ok(result.rows_affected())
   }
   ```
2. Add a unit test that inserts cache rows under `C:\\Users\\me\\movies\\a.mkv` and `C:\\Users\\me\\music\\b.mp3`, calls `clear_media_probe_cache_under("C:\\Users\\me\\movies")`, and asserts the movies row was deleted while the music row survived.
3. Add a second test using an Unix prefix containing a literal `_` (e.g. `/media/season_01/`) to lock the behavior that `_` in the prefix is no longer treated as a single-character wildcard.

---

### [P2-30] `/api/v1/library/preview` runs up to 2000 ffprobe + N+1 DB queries per request, unbounded by rate limit

**Status: RESOLVED** — added a single-flight `library_preview_in_progress` atomic (concurrent previews now return `429 PREVIEW_BUSY`), lowered the cap from 2000 to 200 (default 60), and now reject paths outside configured library/watch roots with `403 PREVIEW_PATH_FORBIDDEN`. Test `library_preview_rejects_paths_outside_configured_roots` added. The bounded-parallelism / profile-batch optimisation (fix steps 3–4) was left out as a non-correctness optimisation — single-flight + 200-cap already bounds load.

**Files:**
- `src/server/scan.rs:139–301` — `preview_library_path_handler` walks the supplied directory, serially calls `analyze_with_cache` and `get_profile_for_path` per file up to `max_files` (clamped 1–2000).
- `src/server/mod.rs:879` — route registration; auth-gated but no per-route rate cap.
- `web/src/components/WatchFolders.tsx:209–227` — UI invokes the endpoint on every Eye-icon click.

**Severity:** P2

**Problem:**

The preview handler does its work synchronously inside the request:

```rust
for discovered in &to_process {
    // skip_reason_for_discovered_path → DB query
    // analyzer.analyze_with_cache → ffprobe subprocess (cold) or DB read
    // db.get_profile_for_path → DB query
    // planner.plan → CPU work
}
```

On the first preview of a 2000-file directory every ffprobe is a cache miss. Per-file probe cost is 50 ms – 1 s; total wall time 100 s – 2000 s. The request hangs that long, the browser sees a stalled response, and one authenticated client can pin a worker indefinitely by spamming the endpoint. There is no shared lock, no rate limit on the handler, and no cap on concurrent in-flight previews.

The N+1 profile query and skip-reason query inside the loop compound the SQLite pool contention; the rest of the app's handlers slow down measurably while a preview is in flight.

Additionally, `preview_root` is validated only with `exists()` + `is_dir()` — there is no check that the supplied path lies inside a configured watch root or library directory. The host already exposes `fs_browse`, so this isn't a new disclosure surface, but it does mean an attacker with a stolen UI session can scan `/` and force the host to ffprobe every video on the filesystem.

**Fix:**

1. Cap concurrent previews with an `Arc<tokio::sync::Semaphore>` in `AppState` (size 1 is fine — this is an interactive feature, not a throughput one). Return `429 Too Many Requests` with code `PREVIEW_BUSY` when the semaphore is full.
2. Lower `PREVIEW_DEFAULT_MAX_FILES` to something realistic (e.g. 60) and clamp the max to 200, not 2000. The samples list is already capped at 20 — 200 plan executions is plenty to give the user a representative summary.
3. Run probes concurrently with bounded parallelism using `futures::stream::iter(files).for_each_concurrent(4, ...)`. Cold previews of small folders then complete in seconds instead of minutes.
4. Batch the profile lookup: call `state.db.get_profiles_for_paths(&paths)` once (new method) and look up per-file in a `HashMap`. Eliminates the N+1.
5. Validate that `preview_root` canonicalizes inside one of `config.scanner.directories ∪ db.get_watch_dirs()` before doing any work, returning `403 FORBIDDEN` with code `PREVIEW_PATH_FORBIDDEN` otherwise. Mirrors the rule `enqueue_job_from_submitted_path` already enforces (jobs.rs:145–178).
6. Add an integration test that calls the endpoint twice concurrently and asserts the second receives 429.

---

### [P2-31] Decisions and failure-explanation trends don't filter archived jobs

**Status: RESOLVED** — every `decisions`/`job_failure_explanations` reason query in `db/stats.rs` (counts, windowed counts, both trend queries, and the two `get_daily_summary_stats` subqueries) now `JOIN jobs … WHERE archived = 0`. Test `reason_trends_exclude_archived_jobs` added.

**Files:**
- `src/db/stats.rs:440–464` — `get_skip_reason_counts` queries `decisions` with no join to `jobs`.
- `src/db/stats.rs:468–500` — `get_skip_reason_counts_windowed` ditto.
- `src/db/stats.rs:505–533` — `get_failure_code_counts` queries `job_failure_explanations` directly.
- `src/db/stats.rs:541–565` — `get_skip_reason_trend`, same omission.
- `src/db/stats.rs:567–590` — `get_failure_code_trend`, same omission.
- `src/db/stats.rs:397–426` — `get_daily_summary_stats` top-failure and top-skip subqueries.

**Severity:** P2

**Problem:**

P2-25 (resolved 2026-05-12) added `WHERE archived = 0` to `get_stats` and the main `get_daily_summary_stats` aggregation so cleared rows don't keep inflating the "Total Jobs / Completed / Failed" cards. The fix did not extend to the **reason-code** family of queries. After the user clicks *Clear completed* (which archives the rows), the Statistics page's "Top Skip Reasons" and "Top Failure Reasons" tables, plus the sparkline trends behind them, still count the archived rows because both `decisions` and `job_failure_explanations` are queried without a `jobs.archived = 0` filter:

```sql
-- get_failure_code_counts
SELECT code, COUNT(*) AS count, MAX(updated_at) AS last_seen
FROM job_failure_explanations
WHERE updated_at >= datetime('now', ?)
GROUP BY code
ORDER BY count DESC, code ASC
LIMIT 20
```

```sql
-- get_skip_reason_counts (today's bucket)
SELECT COALESCE(reason_code, action) AS code, COUNT(*) AS count
FROM decisions
WHERE action = 'skip' AND created_at >= datetime('now', 'start of day', 'localtime')
GROUP BY COALESCE(reason_code, action)
ORDER BY count DESC, code ASC
LIMIT 20
```

The daily summary notification suffers the same inconsistency: the outer counts respect archived, but the embedded "Top failure reasons" / "Top skip reasons" lists do not.

User-visible effect: after clearing history, the dashboard tiles drop to the right values but the reason tables/sparklines stay at their pre-clear numbers. That's the regression P2-25 was meant to remove.

**Fix:**

1. Add `INNER JOIN jobs j ON j.id = decisions.job_id AND j.archived = 0` (or `EXISTS` equivalent) to every `decisions`-based query in `src/db/stats.rs`. Specifically:
   ```sql
   SELECT COALESCE(d.reason_code, d.action) AS code, COUNT(*) AS count
   FROM decisions d
   JOIN jobs j ON j.id = d.job_id
   WHERE d.action = 'skip'
     AND d.created_at >= datetime('now', ?)
     AND j.archived = 0
   GROUP BY COALESCE(d.reason_code, d.action)
   ```
2. Do the same for `get_failure_code_counts` and `get_failure_code_trend` against `job_failure_explanations`. Note: `job_failure_explanations.job_id` is unique per job (ON CONFLICT upsert), so a normal INNER JOIN is correct and won't double-count.
3. Apply the join inside the two embedded subqueries of `get_daily_summary_stats` (lines 397–406 and 412–422). The outer aggregation already filters archived rows; the subqueries must too.
4. Watch the indexes: the existing `idx_decisions_created_at_action` and `idx_failure_explanations_updated_at` already help the WHERE clauses; the join adds a single index seek on `jobs(id)` (primary key) per row. No new index needed.
5. Extend the existing `get_aggregated_stats_excludes_archived_jobs` test in `src/db/stats.rs` (or add a sibling test) that creates a skip + failure for an archived job and asserts both `get_skip_reason_counts_windowed` and `get_failure_code_counts` exclude it.

---

### [P2-32] Notification SSRF guard misses IPv4-mapped IPv6 addresses

**Status: RESOLVED** — `is_private_ip` now normalizes IPv4-mapped IPv6 via `to_ipv4_mapped()` and recurses into the IPv4 classifier. Test `ipv4_mapped_ipv6_internal_addresses_classify_as_private` covers metadata/loopback/RFC1918 mapped addresses plus a mapped public address.

**Files:**
- `src/notifications.rs:1092–1110` — `is_private_ip` checks `IpAddr::V6` against `is_loopback`/`is_unique_local`/`is_unicast_link_local`/`is_multicast`/`is_unspecified` but never normalizes IPv4-mapped IPv6 (`::ffff:a.b.c.d`).
- `src/notifications.rs:181–226` — `build_safe_client` resolves the endpoint host, picks the first IP for which `!is_private_ip`, and pins it with `.resolve(...)`.

**Severity:** P2

**Problem:**

P2-6 (resolved 2026-04-30) added SSRF protection to notification delivery: resolve the host, reject private IPs, pin the resolved address to defeat DNS rebinding. The IPv6 branch of `is_private_ip` does not account for IPv4-mapped IPv6 addresses:

```rust
IpAddr::V6(v6) => {
    v6.is_loopback()
        || v6.is_unique_local()
        || v6.is_unicast_link_local()
        || v6.is_multicast()
        || v6.is_unspecified()
}
```

`::ffff:169.254.169.254` (the cloud metadata endpoint expressed as an IPv4-mapped IPv6 address) returns `false` from every one of these predicates — `is_unicast_link_local()` only matches `fe80::/10`, not the mapped form. So a notification webhook URL of `http://[::ffff:169.254.169.254]/latest/meta-data/...`, or a hostname whose AAAA record a malicious DNS server points at a mapped internal address, passes the "public IP" filter. The address is then pinned with `.resolve()` and the OS routes `::ffff:x` straight to the IPv4 destination — reaching link-local, loopback, or RFC1918 services the guard was meant to block.

The same gap affects `::ffff:127.0.0.1`, `::ffff:10.x`, `::ffff:192.168.x`, etc.

**Fix:**

1. Normalize IPv4-mapped IPv6 to IPv4 before classifying:
   ```rust
   fn is_private_ip(ip: IpAddr) -> bool {
       match ip {
           IpAddr::V4(v4) => {
               v4.is_private() || v4.is_loopback() || v4.is_link_local()
                   || v4.is_multicast() || v4.is_unspecified() || v4.is_broadcast()
           }
           IpAddr::V6(v6) => {
               if let Some(v4) = v6.to_ipv4_mapped() {
                   return is_private_ip(IpAddr::V4(v4));
               }
               v6.is_loopback() || v6.is_unique_local()
                   || v6.is_unicast_link_local() || v6.is_multicast()
                   || v6.is_unspecified()
           }
       }
   }
   ```
   Note: prefer `to_ipv4_mapped()` over `to_ipv4()` — the latter also converts deprecated IPv4-compatible addresses and `::1`, which is acceptable here but `to_ipv4_mapped()` is the precise check.
2. Add a unit test covering `::ffff:169.254.169.254`, `::ffff:127.0.0.1`, and `::ffff:10.0.0.1` all classifying as private, and a normal mapped public address (`::ffff:8.8.8.8`) classifying as public.
3. Audit any other consumer of `is_private_ip` (currently only `build_safe_client`) for the same assumption.

---

### [P2-33] Rate Limiting DOS via Reverse Proxy IP in Login Handler

**Status: RESOLVED in 0.3.4-rc.2.** Login and global rate limiting now use the
shared trusted-proxy-aware client-IP resolver, with regression coverage for
spoofed headers and independent proxied-client login buckets.

**Files:**
- `src/server/auth.rs:26–37` — `login_handler` fetches client IP using `ConnectInfo(addr)`.
- `src/server/middleware.rs:346–370` — `allow_login_attempt` uses the direct socket peer IP.

**Severity:** P2

**Problem:**

`login_handler` relies on Axum's `ConnectInfo<SocketAddr>` to extract the client IP for rate limiting via `addr.ip()`. However, if Alchemist is deployed behind a TLS-terminating reverse proxy (e.g., Nginx, Caddy, or Traefik), `addr.ip()` will always resolve to the proxy's IP (e.g., `127.0.0.1` or the Docker gateway). If an attacker spams invalid login attempts, the proxy's IP gets rate-limited, locking out *all* legitimate users from logging in (Denial of Service).

```rust
pub(crate) async fn login_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    axum::Json(payload): axum::Json<LoginPayload>,
) -> impl IntoResponse {
    if !allow_login_attempt(&state, addr.ip()).await {
        return api_error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "AUTH_RATE_LIMITED",
            "Too many requests",
        );
    }
```

**Fix:**

1. In `src/server/auth.rs`, modify `login_handler` to accept `axum::http::HeaderMap` and extract the resolved client IP using `is_trusted_peer` validation:
   ```rust
   pub(crate) async fn login_handler(
       State(state): State<Arc<AppState>>,
       ConnectInfo(addr): ConnectInfo<SocketAddr>,
       headers: axum::http::HeaderMap,
       axum::Json(payload): axum::Json<LoginPayload>,
   ) -> impl IntoResponse {
       let mut client_ip = addr.ip();
       if super::middleware::is_trusted_peer(client_ip, &state.trusted_proxies) {
           if let Some(xff) = headers.get("X-Forwarded-For") {
               if let Ok(xff_str) = xff.to_str() {
                   if let Some(ip_str) = xff_str.split(',').next() {
                       if let Ok(ip) = ip_str.trim().parse() {
                           client_ip = ip;
                       }
                   }
               }
           } else if let Some(xri) = headers.get("X-Real-IP") {
               if let Ok(xri_str) = xri.to_str() {
                   if let Ok(ip) = xri_str.trim().parse() {
                       client_ip = ip;
                   }
               }
           }
       }

       if !allow_login_attempt(&state, client_ip).await {
           return api_error_response(
               StatusCode::TOO_MANY_REQUESTS,
               "AUTH_RATE_LIMITED",
               "Too many requests",
           );
       }
   ```
2. In `src/server/tests.rs`, add an integration test that fires request scenarios with proxy headers to confirm client IP separation works correctly.

---

### [P2-34] Batch delete/restart half-applies the mutation, then returns 409 — leaking resume sessions and silently requeuing jobs

**Status: RESOLVED** — `batch_jobs_handler` now de-duplicates the requested ids and rejects the batch with `409 BATCH_ACTION_CONFLICT` *before* any DB mutation when the eligible-row fetch (`get_jobs_by_ids`, which already filters `archived = 0`) returns fewer rows than the deduped id set. The resume-session purge runs over the deduped set on the delete path. `batch_delete_jobs`/`batch_restart_jobs` additionally gained `archived = 0 AND status NOT IN ('analyzing','encoding','remuxing','resuming')` guards. Test `test_batch_mutation_safety_predicates` added.

**Files:**
- `src/server/jobs.rs:491–503` — `batch_jobs_handler` delete/restart arm returns `409 BATCH_ACTION_CONFLICT` when `count as usize != payload.ids.len()` *after* the DB mutation has already committed, and before `purge_resume_sessions_for_jobs`.
- `src/db/jobs.rs:677–711` — `batch_delete_jobs` / `batch_restart_jobs` now skip rows where `archived = 1` or status is active, so `count` is legitimately smaller than `ids.len()` for stale ids.
- `src/server/jobs.rs:393–397` — `BatchActionPayload.ids: Vec<i64>` is never de-duplicated.

**Severity:** P2

**Problem:**

The new safety predicates on `batch_delete_jobs`/`batch_restart_jobs` (added in this change) make `count` (rows affected) smaller than `payload.ids.len()` whenever the request contains ids that are already-archived, nonexistent, or duplicated. The handler treats *any* such shortfall as a hard conflict:

```rust
match result {
    Ok(count) => {
        if count as usize != payload.ids.len() {
            return api_error_response(StatusCode::CONFLICT, "BATCH_ACTION_CONFLICT",
                "Some jobs could not be modified because they are active, archived, or do not exist.");
        }
        if payload.action == "delete" {
            purge_resume_sessions_for_jobs(state.as_ref(), &payload.ids).await;
        }
        // ...
```

But the `UPDATE … WHERE …` already committed — the eligible rows are archived (delete) or requeued (restart). The early `return` then:

1. **Leaks resume sessions** — for delete, `purge_resume_sessions_for_jobs` never runs, so the resume-session DB rows and on-disk temp dirs for the jobs that *were* archived are orphaned (defeats the RG-1/RG-6 cleanup intent).
2. **Silently requeues** — for restart, the eligible jobs are now `status='queued', progress=0, attempt_count=0` and will be picked up by the processor, even though the client received a 409 implying nothing happened.
3. **False conflict on duplicates** — `ids = [5, 5]` archives one row (`count = 1`), `1 != 2` → 409, although the job was deleted.

Realistic trigger: the user multi-selects from a stale jobs table where retention cleanup or another tab already archived some rows, clicks *Delete* → 409 plus orphaned resume artifacts for the rows that were deleted.

**Fix:**

1. De-duplicate the ids before comparing counts (and before the DB call) so duplicates can't manufacture a false conflict:
   ```rust
   let mut ids = payload.ids.clone();
   ids.sort_unstable();
   ids.dedup();
   ```
2. Always purge resume sessions for the rows that were actually deleted, *before* deciding whether to report a partial result — move the purge above the conflict check on the delete path:
   ```rust
   Ok(count) => {
       if payload.action == "delete" {
           purge_resume_sessions_for_jobs(state.as_ref(), &ids).await;
       }
       if count as usize != ids.len() {
           return api_error_response(StatusCode::CONFLICT, "BATCH_ACTION_CONFLICT", /* ... */);
       }
       axum::Json(serde_json::json!({ "count": count })).into_response()
   }
   ```
   (`purge_resume_sessions_for_jobs` already no-ops for ids without a session, so purging the full deduped set is safe.)
3. Prefer reporting partial success over a flat 409: return `200` with `{ "count": count, "requested": ids.len() }` so the UI can show "3 of 5 modified" instead of treating a partial apply as total failure. If all-or-nothing UX is required, do an eligibility pre-check (`get_jobs_by_ids` + filter on `is_active()`/`archived`) *before* mutating and reject atomically without touching the DB.
4. Add a regression test in `src/server/tests.rs`: enqueue two jobs, archive one, POST `/api/jobs/batch` `{action:"delete", ids:[a, b]}`, and assert the resume session for the successfully-deleted job is purged regardless of the 409/partial response.

---

### [P2-35] `/api/system/selftest` spawns an ffmpeg encode and a full migration run per request with no single-flight or cap

**Status: RESOLVED** — `system_selftest_handler` now takes `State<Arc<AppState>>` and single-flights on a new `selftest_in_progress: Arc<AtomicBool>`, returning `429 SELFTEST_BUSY` when one is already running; an RAII guard clears the flag on drop so it resets even on panic. The self-test pipeline was extracted to `src/system/selftest.rs` and is also exposed as the `alchemist selftest` CLI subcommand. (The optional single-shared-in-memory-DB optimisation from fix step 3 was left out as a non-correctness change now that the endpoint is single-flighted.)

**Files:**
- `src/server/system.rs:1237–1241` — `system_selftest_handler` calls `run_selftest().await` directly; takes no `State`, has no in-progress guard.
- `src/system/selftest.rs:35–268` — `run_selftest` runs ffprobe + a real ffmpeg encode (Execute stage) and builds a throwaway `Db::new(":memory:")` (full migration suite) on every call.
- `src/server/mod.rs:659`, `:891` — route registered at `/api/system/selftest` and `/api/v1/system/selftest` (auth-gated, but only the global 120-token bucket limits it).

**Severity:** P2

**Problem:**

The handler does all of its work synchronously inside the request, and each invocation spawns a real ffmpeg child process (the Execute stage) plus runs the entire SQLite migration suite against a fresh in-memory database:

```rust
pub(crate) async fn system_selftest_handler() -> impl IntoResponse {
    let response = crate::system::selftest::run_selftest().await;
    axum::Json(response)
}
```

There is no single-flight guard and no per-route rate cap. The codebase already established the single-flight pattern for exactly this class of endpoint — P2-24 (health scan), P2-26 (update install), and P2-30 (library preview) all gate expensive work behind an `AtomicBool`/`Semaphore` and return `409`/`429` when busy. The self-test endpoint reintroduces the un-gated pattern: a retry storm or a malicious authed client can stack concurrent ffmpeg encodes that contend with the real transcode pipeline, and re-runs every migration per call (wasted CPU/IO). "Spawning subprocesses in response to HTTP requests without rate limiting" is the same defect class as P2-30.

**Fix:**

1. Add `selftest_in_progress: Arc<AtomicBool>` to `AppState` (mirror `library_health_scan_in_progress`) and gate the handler with `compare_exchange`, returning `429 SELFTEST_BUSY` when already running. Clear the flag via an RAII guard so it resets even on panic.
2. Change `system_selftest_handler` to take `State<Arc<AppState>>` (it currently takes no arguments) so it can consult the flag.
3. Avoid the per-call full migration run: build the in-memory self-test DB once (e.g. a `OnceCell`/`tokio::sync::OnceCell`) and reuse it — safe once the endpoint is single-flighted, since the fake `Job { id: 1, .. }` insert can no longer collide across concurrent calls. Do **not** reuse `state.db` for the Execute stage; it would write a fake job row into the production database.
4. Add an integration test that fires two concurrent `POST /api/system/selftest` calls and asserts the second returns 429.

---

### [P2-36] Native mac app: bundled daemon is orphaned on app quit and never monitored for crashes

**Status: RESOLVED** — an `NSApplicationDelegateAdaptor`'s `applicationShouldTerminate`
calls `stopBundledDaemon(waitForExit:)` (SIGTERM, bounded wait, SIGKILL fallback) so the
daemon isn't orphaned. `process.terminationHandler` reports crashes (`Stopped (exit N)`
+ log tail). A pre-spawn `/api/ready` probe adopts an already-running daemon instead of
spawning a doomed duplicate. Version-strict adoption is deferred (no auth-free version
endpoint); the private port 41737 carries the anti-collision weight.

**Files:**
- `native/mac/Sources/AlchemistMac/AlchemistMac.swift:4–127` — no app-termination hook; `stopBundledDaemon()` has zero callers
- `native/mac/Sources/AlchemistMacCore/Daemon/DaemonController.swift:39–68` — no `terminationHandler`; status string set optimistically

**Severity:** P2

**Problem:**

Nothing calls `stopBundledDaemon()` — quitting the app leaves `alchemistd` (and any in-flight FFmpeg children) running forever. On next launch `process` is nil, so a second daemon is spawned; it fails to bind :3000 and dies, while `status` still reports "Running on 127.0.0.1:3000" and the app silently talks to the stale orphan — which after an app update is an older daemon version. There is also no `terminationHandler`, so a crashed daemon leaves status frozen at "Running".

**Fix:**

1. Add an `NSApplicationDelegateAdaptor` in `AlchemistMac.swift` whose `applicationShouldTerminate` calls `daemon.stopBundledDaemon()` and waits briefly (`waitUntilExit` with timeout) before allowing termination. `Process.terminate()` sends SIGTERM, which the daemon already handles cleanly.
2. Set `process.terminationHandler` in `startBundledDaemon` to hop to MainActor, set `status = "Stopped (exit \(code))"` / `lastError`, and surface `AlchemistUIError.daemonFailed`.
3. On startup, before spawning, probe `GET /api/v1/system/info`; if something is already serving, compare `version` — adopt it if it matches the staged daemon version, otherwise report the conflict instead of spawning a doomed duplicate.

---

### [P2-37] Native mac app: cold-launch race deletes the keychain session token and can skip the setup wizard

**Status: RESOLVED** — a single `AppModel.bootstrap()` (readiness poll →
setup-status → session restore → refresh) replaces the 700 ms guess.
`restoreSessionIfAvailable` deletes the keychain token only on a real
`AlchemistAPIError.unauthorized`; transient connection failures keep it.
`refreshSetupStatus` distinguishes "daemon not ready" from "setup not required" instead
of defaulting a fresh install to login. (Shared bootstrap routine is [TD-13].)

**Files:**
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:37–49` — `init` starts the daemon then immediately probes, no readiness wait
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:266–283` — `restoreSessionIfAvailable` deletes the token in a blanket `catch`
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:165–179` — `startBundledDaemon` papers over the race with a 700 ms sleep
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:235–250` — `refreshSetupStatus` swallows all errors

**Severity:** P2

**Problem:**

`AppModel.init` spawns the daemon and immediately (no delay on this path) calls `refreshSetupStatus` → error swallowed (`setupRequired` stays false — a fresh install lands on Login instead of the wizard) → `restoreSessionIfAvailable` → `fetchEngineStatus` gets connection-refused because the daemon hasn't bound yet → the `catch` treats any error as auth failure: `clearSessionToken()` + `KeychainHelper.deleteSessionToken()`. The persisted session is destroyed on effectively every cold launch; users must re-login each start. The public `startBundledDaemon()` path "fixes" the same race with `Task.sleep(700ms)` — a guess that loses on slow disks or first-run migrations.

**Fix:**

1. In `restoreSessionIfAvailable`, only clear/delete the token when the error is `AlchemistAPIError.unauthorized`. On any other error keep the token and set `connection.lastError = .connectionFailed(...)`.
2. Replace the 700 ms sleep with a readiness poll: retry `fetchSetupStatus()` with short backoff for up to ~15 s before declaring the daemon unreachable; share one bootstrap routine across `init`, `startBundledDaemon`, and `reconnect` (see TD-13).
3. In `refreshSetupStatus`, distinguish "daemon not ready" from "setup not required" instead of silently defaulting to the login flow.

---

### [P2-38] Native mac app: SSE reconnect backoff is dead code; connection state machine lies and loops forever on 401

**Status: RESOLVED** — `startEventStream` no longer flips to `.connected`/resets the
attempt counter at the top of the loop; it reports `.connecting`/`.reconnecting(attempt:)`
before each request and flips to `.connected` only on the synthetic `.connected` event
(yielded by `streamEvents` on a real 2xx). On `.unauthorized` it sets
`lastError = .authenticationRequired`, calls `stopAll()`, and returns instead of
hammering every ~2 s. Backoff now actually grows.

**Files:**
- `native/mac/Sources/AlchemistMacCore/State/ConnectionState.swift:47–79` — `startEventStream` loop

**Severity:** P2

**Problem:**

The top of every `while` iteration runs `self.sseState = .connected; self.reconnectAttempt = 0` before the request is even made. Consequences: (a) the exponential backoff `1 << min(attempt, 5)` can never exceed attempt 1 — the app retries every ~2 s forever and the banner always says "attempt 1"; (b) `sseState` claims connected while connecting or while the server is down (`.connecting` is unreachable after the first iteration); (c) on `.unauthorized` it sets `lastError` but keeps hammering the dead session every 2 s indefinitely instead of stopping and presenting login.

**Fix:**

1. Set `sseState = .connecting` before the request; flip to `.connected` and reset `reconnectAttempt` only after the stream is established (HTTP 200 / first event) — e.g. yield a synthetic connected marker from `streamEvents` or pass an `onConnected` callback.
2. On `.unauthorized`: `stopAll()`, set `lastError = .authenticationRequired`, and return — RootView's `onChange(of: connection.lastError)` already presents login.
3. Keep the increment/sleep as-is; the backoff works once the premature reset is removed.

---

### [P2-39] Native mac app: jobs tab, sort, and page changes never refetch — the table silently shows the previous filter's rows

**Status: RESOLVED** — `JobsWorkspaceView` adds `.onChange` refetches for `activeTab`,
`sortField`, `sortDescending`, and `page` (search keeps its 350 ms debounce). Page size
is centralized in `JobState.pageSize` (used by both `canGoToNextPage` and the
`fetchJobs` default), so it can't drift.

**Files:**
- `native/mac/Sources/AlchemistMacCore/State/JobState.swift:80–105` — `setTab` / `setSortField` / `toggleSortDirection` / `movePage` mutate state only
- `native/mac/Sources/AlchemistMacCore/Views/Jobs/JobsWorkspaceView.swift:47–65` — refresh wired only to `.task`, the search debounce, and the manual button
- `native/mac/Sources/AlchemistMacCore/Views/Jobs/JobsComponents.swift` — `JobTabButton` calls `setTab` only

**Severity:** P2

**Problem:**

Clicking the "Failed" tab, changing sort, or paging updates `activeTab`/`sortField`/`page` but nothing calls `refresh`. The fetched rows only change on the next refresh trigger — which, with SSE dead (P1-12), is the manual Refresh button. To the user, tabs/sort/pagination are broken; worse, the next unrelated refresh suddenly applies the pending filter, which reads as data loss.

**Fix:**

1. In `JobsWorkspaceView`, add `.onChange(of: model.jobs.activeTab)`, `.onChange(of: model.jobs.sortField)`, `.onChange(of: model.jobs.sortDescending)`, and `.onChange(of: model.jobs.page)` → `Task { await model.jobs.refresh(apiClient: model.connection.apiClient) }`. Keep the 350 ms debounce for search only.
2. While here: `canGoToNextPage` (`jobs.count == 50`) hardcodes the page size — extract `static let pageSize = 50` and use it in both the `fetchJobs(limit:)` default and the computed property.

---

### [P2-40] Native mac app: hardcoded port 3000 — bind failure is undetectable and the app trusts whatever is already listening

**Status: RESOLVED** — bundled mode binds the private port 41737
(`DaemonController.bundledPort`/`bundledBaseURLString`, consumed by `ConnectionState`).
After spawn, a `/api/ready` readiness poll confirms the daemon actually bound before
status reads Running; otherwise status flips to Unavailable with the daemon log tail.
Check `bundledModeUsesPrivatePort` locks the port. Version-strict matching on adopt is
deferred (no auth-free version endpoint).

**Files:**
- `native/mac/Sources/AlchemistMacCore/Daemon/DaemonController.swift:39` — `startBundledDaemon(port: Int = 3000)`
- `native/mac/Sources/AlchemistMacCore/State/ConnectionState.swift:14` — `baseURLString = "http://127.0.0.1:3000"`

**Severity:** P2

**Problem:**

Port 3000 is the single most common dev-server port. `try process.run()` succeeding only means the binary launched; if the bind fails the daemon exits (silently — see P1-13/P2-36) while status reports "Running on 127.0.0.1:3000", and every API call — including login with admin credentials — goes to whatever foreign process owns the port. The setup flow would even POST the new admin password there.

**Fix:**

1. Default bundled mode to an uncommon fixed port (e.g. 41737); keep 3000 only as the remote-mode suggestion.
2. After spawn, health-check `GET /api/v1/system/info` and require `version` to match the staged daemon's version before marking status Running (pairs with P2-36 step 3).
3. Surface daemon exit + stderr (P1-13) so a bind failure is visible within a second of launch.

---

### [P2-41] Setup wizard can deadlock waiting for hardware because it subscribes to an authenticated SSE stream during setup

**Status: RESOLVED** — setup no longer depends on authenticated SSE during first-run
hardware detection. `SetupWizard` polls `/api/system/hardware` directly while the
hardware state is unresolved, treats `503 HARDWARE_STATE_UNAVAILABLE` as pending, and
unlocks Review once a real payload arrives. Setup preview failures are also now surfaced
and block progression, so the completion path is deterministic. Covered by the new
`setup polls hardware until the review step can complete` and
`setup surfaces preview failures inline and blocks leaving the library step` Playwright
cases.

**Files:**
- `web/src/components/SetupWizard.tsx:67–106` — initial hardware bootstrap tolerates `503 HARDWARE_STATE_UNAVAILABLE` by setting `hardware = null`, then relies on `new EventSource("/api/events")` to hear `hardware_state_changed`.
- `web/src/components/SetupWizard.tsx:209–211` — `canComplete` blocks final submission until `hardware !== null`.
- `web/src/components/setup/SetupFrame.tsx:96–104` — the final "Complete Setup" button is disabled when `!canComplete`.
- `src/server/middleware.rs:151–184` — `/api/events` is not in the setup-mode allowlist, so it still requires a session/API token after the LAN/token gate.

**Severity:** P2

**Validation:** Code inspection. Current setup E2E covers the ready-hardware path and
does not exercise the `503 HARDWARE_STATE_UNAVAILABLE` -> wait-for-update flow.

**Problem:**

On first boot, `/api/system/hardware` is allowed during setup but can legitimately return `503 HARDWARE_STATE_UNAVAILABLE` until probing finishes. The new setup flow treats that as "pending", disables completion, and waits for a `hardware_state_changed` event:

```ts
const eventSource = new EventSource("/api/events");
const canComplete = step !== 5 || hardware !== null;
```

But setup users are not authenticated yet, and `/api/events` is still protected by `auth_middleware`. On any machine where hardware probing is slower than the first page load, the Review step can become a permanent spinner with a disabled "Complete Setup" button. If `ALCHEMIST_SETUP_TOKEN` is set, the SSE URL also omits `?token=...`, so token-gated setup deadlocks the same way.

**Fix:**

1. Do not depend on authenticated SSE for first-run setup. Preferred fix: replace the setup-time `EventSource("/api/events")` with bounded polling of `/api/system/hardware` every few hundred milliseconds while `hardware === null`, and stop polling once a real payload arrives.
2. If you keep SSE, explicitly allow `/api/events` during setup in `auth_middleware` and append the setup token query parameter when `ALCHEMIST_SETUP_TOKEN` mode is active.
3. Add an end-to-end test that makes the first `/api/system/hardware` call return `503`, later returns a valid payload, and asserts the Review step eventually enables "Complete Setup" without a page reload.

---

### [P2-42] Convert tool uploads are aborted after 30 s by the shared `apiFetch` timeout — any realistically sized file fails mid-transfer

**Status: RESOLVED (2026-06-22).** `apiFetch` takes a per-call `timeoutMs` (default 30 s,
`null` disables the abort timer). `ConversionTool` now uploads via a dedicated XHR
(`uploadConversionFile`) with no client timeout and a real upload-progress bar, and
distinguishes timeout/abort from other failures.

**Files:**
- `web/src/lib/api.ts:101–104` — `apiFetch` unconditionally arms `controller.abort()` after `timeoutMs = 30000`.
- `web/src/lib/api.ts:134–139` — the timeout fires regardless of how the call is used; there is no per-call opt-out.
- `web/src/components/ConversionTool.tsx:253–286` — `uploadFile` POSTs a `FormData` video body through `apiFetch` with no signal/override.

**Severity:** P2

**Problem:**

The Convert feature uploads a whole source video to `/api/conversion/uploads`. It goes through `apiFetch`, which aborts every request after a hardcoded 30 seconds:

```ts
const timeoutMs = 30000; // 30s timeout: hardware detection and large scans can take time
const timeoutId = setTimeout(() => controller.abort(), timeoutMs);
```

The abort kills the entire request, including the in-flight upload body. A 30 s ceiling covers only a small file on a fast link — e.g. ~2 GB at 50 MB/s already needs ~40 s, and any multi-GB file over a normal home uplink needs minutes. So uploading a typical movie aborts partway through and surfaces as a generic "Upload failed" (the `catch` falls back to `"Upload failed"` because an `AbortError` has no useful `.message`). The backend already streams the upload to disk (P2-13 resolved), so the only thing stopping large uploads is this client timeout. Convert is effectively unusable for real media.

**Fix:**

1. Give `apiFetch` a per-call timeout override instead of a fixed 30 s. Add an option (e.g. `apiFetchOptions.timeoutMs?: number | null`) and skip arming the timer when it is `null`:
   ```ts
   export async function apiFetch(url: string, options: RequestInit & { timeoutMs?: number | null } = {}) {
       const timeoutMs = options.timeoutMs === undefined ? 30000 : options.timeoutMs;
       const timeoutId = timeoutMs == null ? null : setTimeout(() => controller.abort(), timeoutMs);
       // …clearTimeout(timeoutId) guarded by `if (timeoutId !== null)`
   }
   ```
2. In `ConversionTool.uploadFile`, pass `{ timeoutMs: null }` (rely on the browser/server for upload duration) or a generous bound, and prefer `XMLHttpRequest`/`fetch` with an upload-progress indicator so the user sees movement instead of a frozen "Uploading…".
3. Distinguish abort/timeout from other failures in the `catch` so the user sees "Upload timed out" rather than a bare "Upload failed".
4. Add a client unit/e2e test that a request whose body outlasts the default window is not aborted when `timeoutMs: null` is passed.

---

### [P2-43] Setup filesystem preview recursively scans arbitrary selected roots without bounds

**Status: RESOLVED (2026-08-08)**

**Files:**
- `src/server/middleware.rs:167–173` — setup-mode `/api/fs/*` routes are allowed after the LAN check without normal authentication.
- `src/server/system.rs:1238–1245` — the preview handler accepts the client-supplied directory list and delegates directly to the scanner.
- `src/system/fs_browser.rs:58–60, 101–104, 260–323` — preview canonicalizes and denylist-checks paths, then recursively scans each readable directory with no file, directory, time, or concurrency bound.
- `src/media/scanner.rs:54–116` — recursive `WalkDir` traversal collects every matching media file before returning.

**Severity:** P2

**Validation:** Bounded scanner and setup-preview tests now cover file/entry limits,
expired deadlines, partial-count warnings, excessive directory lists, overlapping
requests, and guard release. The complete browser gate passes 98/98.

**Problem:**

The setup wizard needs a server-side folder preview, but the endpoint accepts arbitrary non-empty paths and runs a full recursive scan for each one. There is no maximum number of directories, maximum files or entries, traversal timeout, or single-flight guard. `/` and other non-denylisted roots remain reachable because the path policy is explicitly a denylist rather than a confinement boundary. A LAN client during first-run setup, or a user selecting a large mounted/NAS root, can therefore tie up blocking workers and Rayon threads with repeated scans before authentication is configured.

**Resolution:**

1. Both preview paths now use a bounded walker with directory,
   entry, media-file, and best-effort time limits; ordinary library scans remain
   unchanged.
2. Setup and authenticated library previews share one RAII single-flight guard,
   returning `429 PREVIEW_BUSY` for overlap and releasing the guard on every exit.
3. Setup-selected roots retain the sensitive-path denylist and return explicit,
   non-blocking partial-count warnings when a safety limit is reached.

---

### [P2-44] Save View crashes on plain-HTTP deployments — `crypto.randomUUID()` requires a secure context

**Status: RESOLVED (2026-09-04, b02e3e39; shipped in 0.3.5).** Saved-view ids come from
`web/src/lib/uniqueId.ts` (`crypto.getRandomValues`, which plain HTTP has), and
`handleSaveViewSubmit` catches unexpected failures. Regression test (2026-12-10):
`web-e2e/tests/job-tabs.spec.ts` "save view works on a plain-HTTP LAN address" saves a view
from a real insecure context (`http://alchemist.lan`, `isSecureContext === false`), first
against a `500` and then successfully. It fails if the id is built with `crypto.randomUUID()`.

**Files:**
- `web/src/components/JobManager.tsx:229–236` — `saveCurrentView` builds `id: \`custom-${crypto.randomUUID()}\`` outside any try block.
- `web/src/components/JobManager.tsx:276–287` — `handleSaveViewSubmit` awaits `saveCurrentView` with no catch, so the rejection is unhandled.

**Severity:** P2

**Problem:**

`crypto.randomUUID()` is only available in secure contexts (HTTPS or localhost). Alchemist explicitly supports plain-HTTP LAN operation (session cookies are non-`Secure` by default for exactly this reason), so on `http://192.168.x.x:3000` the call throws `TypeError: crypto.randomUUID is not a function`. Because the ID generation happens *before* the optimistic state update and outside the `try`, the exception propagates out of `saveCurrentView`, `handleSaveViewSubmit`'s `finally` resets the spinner but nothing catches the error, and the user sees a stuck-open dialog with no toast. The same API is also used by nothing else in the codebase — this is the only call site.

**Fix:**

1. In `JobManager.tsx`, replace the UUID with an insecure-context-safe generator:
   ```ts
   // before
   id: `custom-${crypto.randomUUID()}`,
   // after
   id: `custom-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
   ```
   The ID only needs local uniqueness within one browser's saved-views list; it is persisted as an opaque string.
2. Wrap the body of `handleSaveViewSubmit`'s await in try/catch (or make `saveCurrentView` itself never throw) so unexpected failures always surface the existing "Failed to save view" toast instead of an unhandled rejection.

---

### [P2-45] Modal focus/inert management re-runs on every parent render — focus is stolen mid-interaction and restored to stale elements

**Status: RESOLVED (2026-09-04, b02e3e39; shipped in 0.3.5).** `Modal` keeps `onClose` and
`disableClose` in refs and keys its focus/inert effect on `[open, manageFocus]`;
`useJobDetailController` keys its effect on a derived `detailOpen` boolean. Regression tests
(2026-12-10) in `web-e2e/tests/jobs-modal-focus.spec.ts` park focus on a dialog's Cancel
button (Add file) and on "Cancel job" (job details), stream an SSE progress event that
re-renders the page or replaces the focused job, and assert focus did not move. Each test
fails when its effect gets the old dependencies back. A third test checks this does not
fight framer-motion 15, which marks an exiting `AnimatePresence` child `inert` itself: a
dialog closed and reopened inside its 200 ms exit animation is not left inert, holds focus,
and the app shell is released on the final close.

**Files:**
- `web/src/components/ui/Modal.tsx:67–128` — the focus-trap effect keys on `[open, manageFocus, disableClose, onClose]`; every caller passes an inline arrow, so `onClose` is a new identity each render.
- `web/src/components/jobs/useJobDetailController.tsx:50–116` — the equivalent effect keys on `[focusedJob]`, whose object identity changes on every SSE-driven refresh of the focused job.
- `web/src/components/JobManager.tsx:979, 1025` — examples of inline `onClose` arrows passed to `Modal`/`ConfirmDialog`.

**Severity:** P2

**Problem:**

Each effect teardown calls `setAppShellInert(false)` + `lastFocusedRef.current?.focus()`, then setup re-runs `setAppShellInert(true)` + focuses the panel's first focusable. With unstable deps, that cycle runs on **every parent render while the modal is open** — and the Jobs page re-renders constantly (SSE progress ticks, the 30 s `tick` interval, controlled-input typing). Two concrete failures:

1. While a dialog with a text input is open (Enqueue/SaveView via ConfirmDialog's Modal), any parent re-render can bounce focus away from the input mid-typing.
2. In `useJobDetailController`, setup records `detailLastFocusedRef.current = document.activeElement` — after an SSE refresh re-runs the effect, that is an element *inside* the open modal. On close, cleanup focuses the unmounting element instead of the table row that opened the modal, dropping keyboard focus to `<body>`.

**Fix:**

1. In `Modal.tsx`, hold the latest callback in a ref so identity churn doesn't re-run the lifecycle:
   ```ts
   const onCloseRef = useRef(onClose);
   useEffect(() => { onCloseRef.current = onClose; });
   // key the trap effect on [open, manageFocus] only; call onCloseRef.current()
   ```
   Same treatment for `disableClose` if callers toggle it while open.
2. In `useJobDetailController.tsx`, split the effect: capture `detailLastFocusedRef` and set inert once when `focusedJob` transitions `null → non-null` (key on `focusedJob !== null`, or a separate `isOpen` boolean), and keep the Tab/Escape handler in its own listener registered once; read the current focused job from a ref inside the handler instead of closing over it.
3. Verify manually: open Save View, type continuously while jobs poll — caret must never jump; open a job detail during an active encode, let progress events fire, press Escape — focus must return to the originating row.

---

### [P2-46] Jobs list fetch has no ordering guard — a slow older response overwrites the newer view state

**Status: RESOLVED (2026-09-04, b02e3e39; shipped in 0.3.5).** `fetchJobs` takes a sequence
number from `fetchSeqRef` and drops any response (or error) that a newer fetch has superseded;
the refresh spinner is only cleared by the fetch that set it. Regression test (2026-12-10):
`web-e2e/tests/jobs-stability.spec.ts` "a slow response for an earlier tab never replaces the
current tab's rows" holds the Queued response, switches to Failed, then releases it, and uses a
`MutationObserver` so the 5 s poll cannot hide a stale render. It fails without the sequence
check.

A remaining path was fixed on 2026-12-10: the refresh after a job action (`onRefresh` from
`useJobDetailController`, used by row-menu and detail-modal priority changes) called the
`fetchJobs` closure from when the action started. Switching tab while the action's request was
in flight made that refresh the newest request for the old view, so it passed the guard and
replaced the new tab's rows until the next poll. `onRefresh` now goes through
`latestFetchJobsRef`. Test: "a priority change that finishes after a tab switch refreshes the
tab now showing" in the same spec. Batch actions, clear-completed and enqueue still call
`fetchJobs` directly: they wait for their request while a `ConfirmDialog` or the Add file
dialog keeps the page inert, so the user cannot change the view underneath them. The view can
still change without user input in that window, through a search debounce that fires late or
the empty-page step-back after a poll; neither path was reproduced or changed.

**Files:**
- `web/src/components/JobManager.tsx:368–411` — `fetchJobs` closes over tab/sort/page/search at call time and unconditionally `setJobs(data)`; there is no sequence token or AbortController.
- `web/src/components/JobManager.tsx:421–438` — the 5 s poll plus SSE-triggered throttled refreshes multiply concurrent in-flight requests across filter changes.

**Severity:** P2

**Problem:**

Changing tab/sort/page/search fires a new `fetchJobs` immediately (the `useEffect` on `[fetchJobs]`), but the previous request keeps running. Responses resolve out of order whenever the older query is slower (large library, cold SQLite page cache): e.g. switch Queued → Failed, the Failed response lands first, then the stale Queued payload arrives and `setJobs` renders queued rows under the Failed tab with `Page 1` semantics of a dead filter. The same race applies to the debounced search path. Unlike UX-4 (fixed for the detail modal), the list fetch was never guarded.

**Fix:**

1. Add a monotonically increasing request token:
   ```ts
   const fetchSeq = useRef(0);
   const fetchJobs = useCallback(async (silent = false) => {
       const seq = ++fetchSeq.current;
       // …
       const data = await apiJson<Job[]>(`/api/jobs/table?${params}`);
       if (seq !== fetchSeq.current) return; // superseded
       setJobs(data);
   }, [/* … */]);
   ```
   An AbortController per fetch aborted when a newer one starts is a stricter alternative; the token is sufficient because responses are cheap to discard.
2. Apply the same guard where the poll and SSE callbacks funnel through `fetchJobsRef` (they already reuse `fetchJobs`, so the single guard covers all entry points).

---

### [P2-47] Row selection is keyboard-dead and leaks across filter changes — batch actions can target rows the user cannot see

**Status: RESOLVED (2026-09-04, b02e3e39; shipped in 0.3.5).** Selection is cleared by an effect
keyed on the query shape (tab, sort, page, search, reason/failure code); row checkboxes toggle
in `onChange` (`onClick` only records Shift for range selection) and every checkbox has an
`aria-label`. Regression tests (2026-12-10) in `web-e2e/tests/jobs-success.spec.ts`: "row
selection works from the keyboard and never carries over to another tab" toggles rows and
select-all with Space, switches to Failed while that tab's rows are still loading and asserts
the selection is already gone, then checks a batch delete sends only the visible row's id. It
fails without the clear effect, even with the later P2-59 prune in place. "shift-click selects a
range of rows" guards the Shift capture. Correction to defect 1: the keyboard half did not
reproduce. Keyboard activation of a native checkbox fires `click`, so the old
`onClick` toggle already worked with Space (the test passes with the old handlers in Chromium).
What keyboard and screen-reader users actually lacked was an accessible name on each checkbox,
which the fix added.

**Files:**
- `web/src/components/jobs/JobsTable.tsx:115–123` — checkbox toggles in `onClick` with `onChange={() => {}}`.
- `web/src/components/jobs/JobsTable.tsx:64–69` — header select-all `checked={jobs.every(j => selected.has(j.id))}` counts cross-page selections.
- `web/src/components/JobManager.tsx:604–611, 619–646` — selection is never cleared on tab/page/sort/search change; `handleBatch` submits whatever ids remain in the Set.

**Severity:** P2

**Problem:**

Three compounding defects:

1. **Keyboard:** a native checkbox toggles on Space via `change`, but `onChange` is a noop and the real handler sits in `onClick` (which does not fire on keyboard activation). Keyboard users cannot select rows at all.
2. **Leak:** selecting rows on the "All" tab, then switching to "Queued", keeps the invisible ids selected. The batch bar still advertises "N jobs selected" and Delete/Cancel will act on rows matching neither the visible tab nor page. Combined with the server-side eligibility checks from P2-34 this no longer corrupts data, but it silently deletes/requeues history the operator believes they cancelled out of.
3. **Header state:** with 3 of 50 visible rows plus 40 stale ids from another page selected, `selected.size === jobs.length` misfires and `every()` reports a false positive/negative for indeterminate state.

**Fix:**

1. Move the toggle into `onChange={(e) => toggleSelect(job.id, e.nativeEvent.shiftKey)}` and drop the onClick/noop pair (keep `e.stopPropagation()`).
2. Clear selection when the query shape changes — add `setSelected(new Set()); setSelectionAnchor(null);` inside the existing effect that refetches on `[activeTab, sortBy, sortDesc, page, debouncedSearch, reasonCode, failureCode]` changes (a dedicated effect keyed identically is cleaner than touching `fetchJobs`).
3. Header select-all should reflect only loaded rows: `checked={jobs.length > 0 && jobs.every(...)}` stays, but since (2) guarantees `selected ⊆ current page`, both `every()` and the size comparison become truthful again.

---

### [P2-48] Unbounded `IN (...)` bind lists — a library-wide reanalyze is impossible past ~32k jobs

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/db/jobs.rs` — `batch_cancel_jobs`, `batch_delete_jobs`, `batch_restart_jobs`, `batch_reanalyze_jobs`, `get_jobs_by_ids`, `get_resume_sessions_by_job_ids`, `get_job_decision_explanations`, `get_job_failure_explanations`.
- `src/server/scan.rs` — `reanalyze_library_root_handler` collects every non-active job under a watch folder.

**Severity:** P2

**Problem:**

Every one of these built a single `IN (...)` clause with one bound variable per id.
SQLite's `SQLITE_MAX_VARIABLE_NUMBER` defaults to 32766, and exceeding it fails the whole
statement with "too many SQL variables".

This is reachable in ordinary use, not only under abuse. `reanalyze_library_root_handler`
does:

```rust
let jobs = state.db.get_jobs_under_root_path(&watch_dir.path).await?;
let ids: Vec<i64> = jobs.into_iter().filter(|j| !j.is_active()).map(|j| j.id).collect();
state.db.batch_reanalyze_jobs(&ids).await
```

— i.e. every job under the folder, and `batch_reanalyze_jobs` then binds that list four
separate times. Any library past roughly 32k files could never be re-analyzed; the
endpoint returned a 500 with an opaque SQL error. `POST /api/jobs/batch` has the same
shape from the client side (axum's 2 MB default body limit still allows ~250k ids).

**Fix (applied):**

A shared `ID_CHUNK = 500` in `src/db/jobs.rs`; every id-list query now iterates
`ids.chunks(ID_CHUNK)`, accumulating `rows_affected` / extending the result collection.
`batch_reanalyze_jobs` and `batch_restart_jobs` do all their chunks inside one
transaction, so the batch stays all-or-nothing. `get_jobs_by_ids` re-sorts once across
chunks to preserve its newest-first contract. Regression test:
`db::jobs::tests::batch_updates_apply_across_id_chunks`.

---

### [P2-49] Restart and reanalyze leave the previous run's failure explanation attached

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/db/jobs.rs` — `batch_restart_jobs`, `batch_reanalyze_jobs`, `reanalyze_jobs_under_path`.

**Severity:** P2

**Problem:**

`batch_reanalyze_jobs` deleted the job's `decisions`, `job_resume_sessions` and
`encode_stats` rows, and `batch_restart_jobs` reset status/progress/attempt_count — but
neither touched `job_failure_explanations`, and neither did `reanalyze_jobs_under_path`.

`jobs_table_handler` attaches `get_job_failure_explanations(&job_ids)` to every row, so a
job that had been restarted or re-analyzed kept rendering its old failure banner in the
jobs table and the detail modal while sitting healthy in the queue — and kept it even
after the retry completed successfully.

**Fix (applied):**

All three paths now delete the job's `job_failure_explanations` row. `batch_restart_jobs`
scopes its delete with a subquery matching the same eligibility predicate as its `UPDATE`
(`archived = 0 AND status NOT IN ('analyzing','encoding','remuxing','resuming')`), so an
ineligible id never loses its explanation without also being restarted. Regression test:
`db::jobs::tests::restart_and_reanalyze_clear_stale_failure_explanations`.

---

### [P2-50] FFmpeg failure diagnostics are 20 lines of `-progress` fields instead of the error

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/orchestrator.rs` — the `last_lines` ring buffer in `run_ffmpeg_command`.

**Severity:** P2

**Problem:**

`last_lines` keeps the final 20 stderr lines and they become the `"FFmpeg failed (…). Last
output:\n…"` message stored as the job's failure summary. With `-progress pipe:2`, ffmpeg
emits ~11 `key=value` field lines per ~0.5 s tick, so by the time a failure surfaces the
buffer holds about two ticks of `frame=`/`fps=`/`out_time_ms=` and nothing else. The
actual error had already been pushed out.

This is the same root cause as the `-progress` log flood fixed earlier; that fix filtered
the *logging* path but the diagnostics buffer was still unfiltered.

**Fix (applied):**

`last_lines` now skips lines matching `is_progress_fragment`, so it retains 20 lines of
real diagnostic output. The stall-watchdog message added in P1-17 reuses the same buffer.

---

### [P2-51] Telemetry is awaited inline in the encode pipeline, holding the worker permit

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/media/pipeline.rs` — `emit_telemetry_event`.
- `src/telemetry.rs` — `send_event`'s retry/backoff schedule.

**Severity:** P2

**Problem:**

`emit_telemetry_event` ended in `let _ = crate::telemetry::send_event(event).await;`, and
`send_event` makes up to three HTTP attempts with a 4 s client timeout each plus 200 ms
and 800 ms backoff — about 13 seconds when the ingest endpoint is unreachable or slow.

It is called on `job_started` and `job_finished`, both inside `process_job`, which runs
holding the agent's concurrency permit. With telemetry enabled and the endpoint down,
every job paid roughly 26 seconds of dead time during which its worker slot was
unavailable to any other job. On a `concurrent_jobs = 1` host that is pure throughput
loss.

**Fix (applied):**

`tokio::spawn(crate::telemetry::send_event(event))`. Telemetry is best-effort by
definition and must never gate the pipeline. All four call sites route through the single
`emit_telemetry_event` choke point, so this is one change.

---

### [P2-52] MCP `recent_jobs` materializes the entire jobs table to return ten rows

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/mcp.rs` — `tool_recent_jobs`.
- `src/db/jobs.rs` — `get_all_jobs` (removed).

**Severity:** P2

**Problem:**

```rust
let limit = parse_limit(arguments, 10, 50)?;
let jobs = self.db.get_all_jobs().await?;
let jobs: Vec<Value> = jobs.into_iter().take(limit)...
```

`get_all_jobs` has no `LIMIT` and runs two correlated subqueries per row (latest decision
reason, VMAF score). Asking for ten recent jobs loaded and decorated every non-archived
row in the database first.

**Fix (applied):**

`tool_recent_jobs` now uses the existing paginated `get_jobs_filtered` with
`limit`/`offset: 0`/`sort_by: "updated_at"`/`sort_desc: true`, which bounds the work in
SQL and preserves the ordering. `get_all_jobs` had no other caller and was deleted.

---

### [P2-53] Watcher stability sweep blocks a runtime worker, unbounded, once per second

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/system/watcher.rs` — the `interval.tick()` arm of the pending-file loop.

**Severity:** P2

**Problem:**

Every second the loop ran `pending.retain(|key, state| state.poll(&key.path))`, and
`PendingState::poll` calls `std::fs::metadata` — blocking I/O executed directly on the
tokio worker driving the task. The ready branch then did another `path.exists()` plus
`std::fs::metadata` per file.

`pending` is unbounded: a bulk import puts every arriving media file in it, so the sweep
could stat thousands of paths synchronously, every tick, and each stat can be slow on a
network mount.

**Fix (applied):**

The whole sweep moved into a single `tokio::task::spawn_blocking` per tick (the map is
moved in with `std::mem::take` and handed back), so the cost is one handoff regardless of
how many files are pending. The per-ready-file stat now uses `tokio::fs::metadata`, which
also removes the redundant `exists()` + `metadata` double-stat.

---

### [P2-54] Every standard 8-bit file is misreported as unknown bit depth

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: marker loop plus exact-match 8-bit families (48/64-bit markers added for rgb48-style formats). Tests cover base/10/12-bit, rgb48le, and garbage.

**Files:**
- `src/media/analyzer.rs:755-772` — `bit_depth_from_pix_fmt` matches depth markers only.
- `src/media/analyzer.rs:312-321` — `MissingBitDepth` + `UnrecognizedPixelFormat` warnings.
- `src/media/planner.rs:343-349` — confidence-scaled BPP threshold (1.3× / 1.8×).

**Severity:** P2

**Problem:**

`bit_depth_from_pix_fmt` only recognizes explicit depth markers (`p10`, `10le`, …).
`yuv420p`, `yuvj420p`, `nv12`, and the other base 8-bit families carry no marker, so
`infer_bit_depth` returns `None` for the most common pixel formats in existence and
every normal 8-bit file collects both warnings. Two warnings drop confidence to
Medium (three to Low), which multiplies the BPP skip threshold by 1.3 (1.8 on Low) —
so borderline files are wrongly skipped as `bpp_below_threshold` for no real reason.
(Secondary: `rgb48le` *does* match `8le` and is misread as 8-bit.)

**Fix:**

1. In `bit_depth_from_pix_fmt`, keep the marker loop, then fall back to an exact-match
   list of known 8-bit-only families (`yuv420p`, `yuvj420p`, `yuv422p`, `yuvj422p`,
   `yuv444p`, `yuvj444p`, `yuv410p`, `yuv411p`, `nv12`, `nv21`, `gray`, `rgb24`,
   `bgr24`). Exact match, not `contains`, so `rgb48le`-style false hits stay `None`.
2. Add unit tests: `yuv420p`/`nv12` → 8, `yuv420p10le` → 10, `rgb48le` → not 8,
   garbage → `None`.

---

### [P2-55] Unparseable probe size becomes 0 bytes and skips as "too small"

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: probe size falls back to the filesystem size (`probe_size_or_fs_size`); 0 only when both are unavailable. No enum ripple.

**Files:**
- `src/media/analyzer.rs:346` — `size_bytes: metadata.format.size.parse().unwrap_or(0)`.
- `src/media/planner.rs:366-374` — `below_min_file_size` gate against `min_file_size_mb`.

**Severity:** P2

**Problem:**

ffprobe reports `"size": "N/A"` for inputs it cannot size. `parse().unwrap_or(0)` maps
that probe gap to a 0-byte file, and the planner then skips it as
`below_min_file_size` with a confident-sounding "size_mb=0" reason — a verdict about
the file drawn from the absence of data. Same failure class as the `codec_name` gap
fixed for #9.

**Fix:**

1. Parse the size to `Option<i64>`; on failure record a `MissingContainerSize`-style
   warning and leave the size unknown instead of 0.
2. In the planner, skip the size gate (fail open) when the size is unknown, mirroring
   the disk-guardrail philosophy; the confidence penalty from the warning already
   biases borderline calls toward skipping.
3. Test: `"N/A"` size analyzes without a `below_min_file_size` decision.

---

### [P2-56] Required ffprobe `format` fields turn shape gaps into terminal skips

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: `Format` string fields are `#[serde(default)]`; sparse probe documents parse with `Missing*` warnings instead of terminal skips.

**Files:**
- `src/media/analyzer.rs:124-130` — `Format { format_name/duration/size/bit_rate: String }` with no `#[serde(default)]`.
- `src/media/pipeline.rs:1468-1494` — any `analyze_with_cache` error records a terminal `skip` + `Failed`.

**Severity:** P2

**Problem:**

Unlike `Stream.codec_name` (fixed for #9), every `Format` string field is required, so
a probe document missing any one of them fails whole-document deserialization and the
file is terminally skipped as failed — unrecoverable without manual intervention.
Narrow `-show_entries` output and unusual inputs omit these fields in practice.

**Fix:**

1. Give `Format`'s string fields `#[serde(default)]` (and audit `Stream`'s remaining
   required fields the same way), degrading gaps to warnings via the existing
   `Missing*` machinery instead of hard errors.
2. Test: a probe document with `size`/`bit_rate` omitted parses and warns instead of
   erroring.

---

### [P2-57] Cover art passes the video gate; analysis and encode can pick different streams

**Status: RESOLVED (2026-12-10).** 2026-09-28: attached_pic streams excluded
from selection (with test). 2026-12-10: `select_video_stream` returns the chosen
stream's position among all video streams (cover art counted, as FFmpeg's `v:N`
counts it); `MediaMetadata::video_stream_index` (`#[serde(default)]`) carries it,
and `build_args` maps `0:v:<index>` (`0:V:0` when absent, never a bare `0:v:0`).
VMAF labels its pads (`[0:v:0][1:v:<index>]`), since unlabeled pads fed the
source's first video stream. Probe cache schema bumped to v5 so cached analyses
gain the index. `plan_hash_for_resume` hashes the index unless it is 0, so
resume sessions that mapped the wrong stream are discarded and all others keep
resuming. Tests: `cover_art_ahead_of_the_feature_is_not_encoded`
(`tests/generated_media.rs`: real MKV with a 64x64 PNG still as video stream 0
and the 160x90 feature as stream 1; asserts the analysis picks index 1, the
output's only video stream is 160x90 H.264, and VMAF scores it; fails with
`0:v:0` or with unlabeled VMAF pads), `encode_maps_the_analyzed_video_stream`,
`vmaf_compares_against_the_analyzed_video_stream`,
`resume_hash_changes_only_when_the_video_map_does`. FFmpeg writes attached
pictures after the tracks in MKV and MP4, so the real-file fixture uses a
plain still-image track; the attached_pic case is the unit test above.

**Files:**
- `src/media/analyzer.rs:181-217` — `select_video_stream` filters on `codec_type` only.
- `src/media/ffmpeg/mod.rs:242-243` — encode hard-codes `-map 0:v:0` (file order).

**Severity:** P2

**Problem:**

Two related gaps. First, nothing excludes `attached_pic` streams, so an `mjpeg` cover
in an audiobook passes the "No video stream found" gate and the file is planned as
video. Second, analysis selects default-flag-first then largest-area while the encode
maps file-order-first, so for multi-video files the BPP/resolution/codec verdict is
computed on a different stream than the one transcoded.

**Fix:**

1. Exclude `attached_pic` streams in `select_video_stream` (check `stream.disposition`
   for an attached-pic marker the same way `default` is read; fall back to excluding
   `mjpeg`/`png` single-frame video streams only if the disposition is absent).
2. Record the analyzed video stream's file-order index in `MediaMetadata` and map
   `0:v:<index>` at encode time instead of `0:v:0`.
3. Tests: audiobook-with-cover selects no video stream; dual-video fixture analyzes
   and maps the same index.

---

### [P2-58] Symlinked media is invisible to library scans

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: symlink-to-file entries enqueue by link path with canonical-identity dedupe; symlinked dirs still never descended. Unix-gated test.

**Files:**
- `src/media/scanner.rs:211-227` — `entry.file_type().is_file()` with default `WalkDir` settings.
- `src/media/scanner.rs:87-125` — same pattern in `scan_directory_bounded`.

**Severity:** P2

**Problem:**

`WalkDir` does not follow symlinks unless asked, and `file_type().is_file()` is false
for a symlink itself — so symlinked files are skipped and symlinked directories are
never descended, in both the full and the bounded scan. Symlink layouts are common in
self-hosted setups (seedbox imports, split volumes), and the files are silently absent:
no job, no warning, no error.

**Fix:**

1. Track visited `(device, inode)` pairs and enable symlink following, *or* (smaller,
   no cycle risk) enqueue symlink-to-file entries by their link path while never
   descending symlinked directories; document the dir limitation.
2. Dedupe: if both a link and its target are in the tree, canonicalize and keep one.
3. Test: symlinked file discovered once; symlink loop cannot hang the scan.

---

### [P2-59] Selection is never pruned on refresh, so batches fail with 409

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: `fetchJobs` intersects `selected` with visible IDs on every successful fetch.

**Files:**
- `web/src/components/JobManager.tsx:127,415-445` — `selected` set; `fetchJobs` never intersects it.
- `web/src/components/JobManager.tsx:626-653` — `handleBatch` sends `Array.from(selected)` verbatim.
- `src/server/jobs.rs:507-513` — `jobs.len() != ids.len()` rejects the whole batch.

**Severity:** P2

**Problem:**

`selected` is cleared on query-shape change but not when the rows themselves go away.
After a single delete, clear-completed, or an external archive, the next batch sends
dead IDs and the backend's all-or-nothing guard rejects the *entire* batch with
`409 BATCH_ACTION_CONFLICT` — a confusing failure for an action the UI presented as
valid (the visible rows are all eligible).

**Fix:**

1. In `fetchJobs`'s success path, intersect `selected` with the returned page's IDs
   (`setSelected(prev => new Set([...prev].filter(id => visibleIds.has(id))))`).
2. E2E: select two rows, delete one via row menu, batch-delete the rest — no 409.

---

### [P2-60] Searching never resets the page, stranding users on empty results

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: both toolbar search inputs reset to page 1 on change.

**Files:**
- `web/src/components/jobs/JobsToolbar.tsx:99-106,171-178` — both search inputs call only `setSearchInput`.
- `web/src/components/JobManager.tsx:368-381` — `fetchJobs` keeps the current `page`.

**Severity:** P2

**Problem:**

Tabs, sort, and sort direction all call `setPage(1)`, but neither search input does.
Searching from page 3 with fewer than a page of hits renders the empty state until
the user manually pages back — the results exist, the UI just doesn't go to them.

**Fix:**

1. Reset to page 1 wherever `setSearchInput` is called with a changed query (both
   toolbar inputs; the saved-view apply path at `JobManager.tsx:220` already does).
2. E2E: go to page 3, search a one-hit term, assert the row is visible without paging.

---

### [P2-61] Priority actions are ungated and the backend allows them anywhere

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: `set_job_priority` returns applied/ineligible (archived/active guarded, missing still errors) with 409; buttons gated.

**Files:**
- `web/src/components/jobs/JobsTable.tsx:254-256,275-283`, `JobDetailModal.tsx:477-493` — Boost/Lower/Reset render unconditionally.
- `src/db/jobs.rs:544-551` — bare `UPDATE jobs SET priority … WHERE id = ?`.
- `src/server/jobs.rs:701-707` — success JSON regardless of eligibility.

**Severity:** P2

**Problem:**

Delete/Retry/Cancel are status-gated, but Boost/Lower/Reset are not, and unlike
restart/delete the priority write has no `archived = 0` / not-active guard. Priority
can be mutated mid-encode or on an archived row: success toast, zero visible effect —
a silent no-op presented as success (and a potential ordering surprise if the row is
ever requeued).

**Fix:**

1. Add `AND archived = 0 AND status NOT IN ('analyzing','encoding','remuxing','resuming')`
   to `set_job_priority` (missing id must still error, as today).
2. Gate the three buttons on the same eligibility the backend enforces.
3. Tests: priority write on an active/archived row is rejected; buttons hidden there.

---

### [P2-62] Job-detail modal has no open-sequence guard, so rapid clicks show the wrong job

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: `detailSeqRef` guards `openJobDetails`, mirroring `fetchSeqRef`.

**Files:**
- `web/src/components/jobs/useJobDetailController.tsx:129-140` — `openJobDetails` fires bare fetches.
- `web/src/components/JobManager.tsx:362` — `fetchJobs` already sequence-guards via `fetchSeqRef`.

**Severity:** P2

**Problem:**

Clicking row A then row B quickly lets the slower A response overwrite `focusedJob`
with A's detail, attempts, and logs while B stays selected — the modal confidently
shows one job's data under another job's identity, including failure explanations.

**Fix:**

1. Add a `detailSeqRef` (or AbortController) mirroring `fetchSeqRef`: stamp each
   `openJobDetails` call, ignore responses whose stamp is stale.
2. E2E: open A, immediately open B, assert B's path is shown and A's never flashes.

---

### [P2-63] Non-UTF-8 paths can never become jobs

**Status: RESOLVED (2026-12-10)** by making such files visible; lossless
storage (fix item 1) is deferred, see below. Such files are no longer silently
absent: `resolve_discovered_for_enqueue` (shared by the library scan, the
processor scan, the watcher and the enqueue API) turns a non-UTF-8 input or
output path into a `PreparedEnqueue` with `skip_reason = path_not_utf8` under
its lossy display path and real mtime. `enqueue_jobs_batch` inserts it as a
`skipped` job with a `path_not_utf8` decision (`explanations.rs`,
`JobExplanations.ts`, `docs/docs/errors.md#path_not_utf8`) using
`ON CONFLICT DO NOTHING`, so a lossy path equal to a real file's row never
touches that row or fails the batch, and rescans neither duplicate nor requeue
it. The row is inert: a restart fails at the probe (nothing exists at the lossy
path) and never writes next to the source. No schema change. Tests:
`non_utf8_file_names_are_listed_as_skipped_not_dropped` (real scan; valid
sibling still queued; second scan), `non_utf8_path_is_recorded_skipped_and_restart_never_encodes_it`
(watcher path; restart fails, no output), and
`skipped_path_rows_never_touch_existing_jobs_or_fail_the_batch`. Item 2 (probe
cache key) needs no change today: on Unix the lookup also requires the stored
`(dev, inode)` to match, so two names sharing a lossy path cannot share an
entry. **Deferred:** fix item 1, lossless path storage so these files can be
processed. Every `job.input_path`/`output_path` reader (about 60 call sites,
the API, the UI, temp/resume/ffconcat path helpers) would need a lossless
form; judged too risky for 1.0. Library previews still count such a file as
it would plan, though enqueueing records it as skipped.

**Files:**
- `src/media/pipeline.rs:1237-1245` — `discovered.path.to_str()` → `Err("Invalid input path")`.
- `src/db/types.rs:22-26` — `mtime_hash_string` falls back to `"0.0"`.

**Severity:** P2

**Problem:**

`resolve_discovered_for_enqueue` rejects any path that is not valid UTF-8, so such
files are silently absent from the library — even though the encoder builder already
handles real `OsStr` paths. Legal on Linux/macOS filenames, invisible in the UI, no
warning anywhere. (Related: the probe-cache key uses `to_string_lossy`, so two
distinct non-UTF-8 paths could theoretically share a cache entry.)

**Fix:**

1. Carry `OsString`/lossless representation through enqueue (store the path as
   lossless bytes or escaped form; keep `mtime_hash` on real mtime).
2. Make the probe-cache key collision-free for non-UTF-8 paths.
3. Test: non-UTF-8 fixture enqueues and analyzes.

---

### [P2-64] Revoked API tokens and logged-out sessions keep their live event stream

**Status: RESOLVED (2026-12-10).** `auth_middleware` adds an `AuthCredential`
extension (session token or API token id) next to PR #22's `AuthPrincipal`, which
is unchanged. `sse_handler` wraps the stream in `take_until(credential_ended(..))`:
the credential is re-checked every 30 s (`CREDENTIAL_RECHECK_INTERVAL`; one indexed
query per stream per interval, none per event) and at once when
`AppState::credential_changes` (a `watch` channel) moves. `logout_handler` bumps it
only when a session row was actually deleted (`delete_session` now returns whether
it did), and `revoke_api_token_handler` on success. A failed check is retried;
three in a row end the stream. Tests: `revoking_a_token_ends_its_open_event_stream`,
`logging_out_ends_only_that_sessions_event_stream` (another session's stream stays
open), `credential_watch_ends_once_the_session_is_gone` (periodic path, stays
pending across several checks first),
`credential_watch_survives_one_failed_check_but_not_repeated_ones`.

**Files:**
- `src/server/sse.rs:207–248` — `sse_handler` returns an endless `Sse` stream with a 15 s keep-alive and never checks the credential again.
- `src/server/middleware.rs:190–264` — `auth_middleware` validates the session or API token once, when the request starts.
- `src/db/system.rs:315–330` — `revoke_api_token` only sets `revoked_at`. `src/server/auth.rs:115–136`: `logout_handler` only deletes the session row.

**Severity:** P2

**Validation:** Code inspection. Nothing in `src/` closes an open SSE stream or checks its credential again. `sse_connections` is only a counter, and neither revoke nor logout touches the event channels.

**Problem:**

`/api/events` is the only long-lived authenticated route. Read-only and `jellyfin` tokens may open it (`middleware.rs:316`, `:359`), and the Jellyfin plugin keeps it open permanently by design. Authentication happens only at connect. When an operator revokes a leaked token, or a user logs out or their session expires, an already-open stream keeps delivering every `log`, `status`, `decision`, `progress` and `disk_space_low` event for as long as the TCP connection lives. That includes file paths and ffmpeg diagnostics. The 15 s keep-alive comment stops an idle proxy from ever timing the stream out. Revocation, the control an operator reaches for after a leak, has no effect on the client most likely to be holding the stream.

Scenario: a read-only dashboard token leaks. The holder runs `curl -N -H 'Authorization: Bearer …' http://host:3000/api/v1/events`. The operator revokes the token under Settings → API tokens, and the curl keeps receiving events indefinitely.

**Fix:**

1. In `auth_middleware`, record what authenticated the request as a request extension, e.g. `AuthPrincipal::Session { token_hash }` or `AuthPrincipal::ApiToken { id }`.
2. In `sse_handler`, take `Extension<AuthPrincipal>` and end the stream when the credential stops being valid. Wrap it with `futures::StreamExt::take_until(revoked)`, where `revoked` is a future that loops on a 30 s `tokio::time::interval`, re-checks the session row or `revoked_at IS NULL`, and resolves on the first failure.
3. Optionally have `revoke_api_token_handler` and `logout_handler` publish on a small `tokio::sync::broadcast` channel, so that matching streams end immediately rather than within the check interval.
4. Test in `src/server/tests.rs`: open `/api/events` with a read-only token, revoke the token, and assert the body stream ends within the check interval.

---

### [P2-65] Behind HAProxy, the client IP comes from an attacker-supplied `X-Forwarded-For` line

**Status: RESOLVED (2026-12-10).** `resolved_client_ip` walks every `X-Forwarded-For`
line, last line first, and stops at a line that is not text or a hop that does not
parse. `X-Real-IP` is used only when exactly one line is present. Unit tests:
`xff_chain_spans_every_header_line_and_the_last_line_wins`,
`xff_walk_stops_at_a_header_line_that_is_not_text`,
`repeated_x_real_ip_lines_are_ignored`.

**Files:**
- `src/server/middleware.rs:518–531` — `resolved_client_ip` reads `headers.get("X-Forwarded-For")`, which returns only the **first** header line.
- `src/server/middleware.rs:535–540` — the same applies to `X-Real-IP`.
- Consumers: `middleware.rs:372` (global rate-limit key), `src/server/auth.rs:32–34` (login rate-limit key), `middleware.rs:155–164` (`/metrics` LAN gate), `middleware.rs:124–149` (setup LAN gate).

**Severity:** P2

**Validation:**
- **Scratch crate:** it holds a verbatim copy of `resolved_client_ip` and `http 1.4.2`. With two appended XFF lines (`192.168.1.50` from the client, then `203.0.113.9` from the proxy) and the trusted proxy `10.0.0.2` as peer, it resolves to `192.168.1.50` with `is_lan_ip = true`.
- **`http` crate:** `HeaderMap::get` is documented as "If there are multiple values associated with the key, then the first one is returned".
- **HAProxy 2.8 docs:** `option forwardfor` in `doc/configuration.txt` says: "this header is always appended at the end of the existing header list, the server must be configured to always use the last occurrence of this header only … it is really possible that the client has already brought one."

**Problem:**

The right-to-left walk added for P2-33 is correct for proxies that merge everything into one comma-separated value, such as nginx's `$proxy_add_x_forwarded_for`. However, it only walks the first `X-Forwarded-For` line. HAProxy's `option forwardfor`, and any proxy that adds its own header line instead of merging, leaves the client's line first and appends the real address as a second line. Repeated header lines form one ordered list (RFC 9110 §5.3). The real client is therefore the rightmost element of the *last* line, which Alchemist never reads.

When HAProxy is listed in `trusted_proxies`, a remote client that sends its own `X-Forwarded-For` header chooses its own identity:

- **Rate limits:** a fresh value per request gives a fresh login bucket per attempt. Neither the login limiter (10 burst, 1 per second, `auth.rs:34`) nor the global limiter ever engages, so password guessing is unlimited.
- **LAN gates:** `X-Forwarded-For: 192.168.1.50` passes the `/metrics` LAN gate when metrics are enabled, and the setup gate while setup is pending.

Preconditions: a proxy that appends a separate header line, listed in `trusted_proxies`, which is the documented way to run behind a proxy. Same class and severity as P2-33 and RG-10.

**Fix:**

1. Build the chain from every line, not just the first:
   ```rust
   let chain: Vec<&str> = headers
       .get_all("X-Forwarded-For")
       .iter()
       .filter_map(|value| value.to_str().ok())
       .flat_map(|value| value.split(','))
       .collect();
   for candidate in chain.iter().rev() {
       let Ok(ip) = candidate.trim().parse::<IpAddr>() else { break };
       // unchanged: skip trusted hops, return the first untrusted one
   }
   ```
2. Ignore `X-Real-IP` when more than one line is present (`headers.get_all("X-Real-IP").iter().count() != 1`) and fall back to the peer.
3. Add a unit test next to `xff_chain_is_walked_right_to_left_ignoring_attacker_injected_hops`. It should `append` two XFF lines (spoofed first, real second) and assert that the real address wins.

---

### [P2-66] Empty `trusted_proxies` is still documented as trusting private-range proxies, but forwarded headers have been ignored since 0.3.5-rc.3 (regression of P2-3 / P2-33)

**Status: RESOLVED (2026-12-10).** Fixes 1–5 applied. The safer code behaviour is
kept and the config comment, `AppState` comment and configuration reference now say
that an empty list ignores forwarding headers. The setup and `/metrics` LAN gates
refuse a request that carries `X-Forwarded-For`, `X-Real-IP` or `Forwarded` from a
peer that is not a trusted proxy (loopback included while the list is empty), with
a 403 message that names `trusted_proxies`, `ALCHEMIST_SETUP_TOKEN` and a direct
connection. A warning naming the peer is logged once per process (flag in
`AppState`), from the rate-limit middleware as well as the gates. The unreachable
private-range branch in `is_trusted_peer` is gone. The shared rate-limit bucket is
not changed in code: separating clients behind an unlisted proxy would mean
trusting a header any client can forge, so the warning and docs point operators to
`trusted_proxies`. Tests: `setup_gate_refuses_requests_forwarded_by_an_unlisted_proxy`,
`metrics_gate_refuses_requests_forwarded_by_an_unlisted_proxy`,
`logged_in_requests_through_an_unlisted_proxy_still_work`,
`listed_proxy_forwards_the_real_client_to_the_setup_gate`,
`ignored_forwarding_headers_are_warned_about_once`.

**Files:**
- `src/server/middleware.rs:502–504` — `if trusted_proxies.is_empty() { return peer_ip; }`.
- `src/server/middleware.rs:559–564` — `is_trusted_peer`'s "Legacy: trust all private ranges when no explicit list is configured" branch, which `resolved_client_ip` can no longer reach.
- `src/server/middleware.rs:290–304` — the "access permitted via forwarded headers" warning fires only when the resolved IP differs from the peer, which never happens with an empty list.
- `src/config.rs:882–888`, `src/server/mod.rs:196`, `docs/docs/configuration-reference.md:151` — these say "Leave empty to preserve the previous behaviour (trust all RFC-1918 private addresses)", "Empty = trust all private ranges" and "Empty preserves private-range proxy compatibility".
- `CHANGELOG.md:403–406` — 0.3.5-rc.3 made the resolver ignore forwarded headers unless the peer is a *configured* trusted proxy.

**Severity:** P2

**Validation:** `git log -S'if trusted_proxies.is_empty() {'` points to commit `3f59d977` ("resolve client IP from right of XFF chain"), first tagged `0.3.5-rc.3`. The existing unit test `forwarded_headers_ignored_when_no_trusted_proxies_configured` pins the code behaviour. In the scratch crate, peer `172.18.0.2` with `X-Forwarded-For: 203.0.113.9` and an empty list resolves to `172.18.0.2`, with `is_lan_ip = true`.

**Problem:**

P2-3 was closed on "Empty = previous behavior preserved", meaning private-range proxies are trusted. P2-33 was closed on per-client rate-limit buckets behind a proxy. The 0.3.5-rc.3 hardening reversed the empty-list case but left three docs unchanged: the config comment, the `AppState` comment and the configuration reference. All three still tell operators that a proxy on a private address needs no configuration.

Take an operator who follows them: Alchemist runs in Docker behind a Traefik, nginx or Caddy container on a bridge network, with `trusted_proxies = []`. Every request resolves to the proxy's `172.x` address, with two consequences:

- **Every remote client counts as LAN.** `/metrics` answers the internet when `metrics_enabled` is set. A pending first-run setup, or one reopened with `--reset-auth`, is reachable from the internet. Nothing warns, because the only warning compares the resolved IP with the peer.
- **All users share one login bucket and one global bucket again.** One client hammering `/api/auth/login` locks everyone out of login, and one busy dashboard can push every user into `429 RATE_LIMIT_EXCEEDED`. This is the P2-33 outage, in the default configuration.

**Fix:**

1. Keep the safer code behaviour and correct all three docs to: "Empty: forwarded headers are ignored and the TCP peer is treated as the client. Behind a reverse proxy, list the proxy's IP here."
2. Fail closed when a proxy is evidently in front. If the peer is untrusted and the request carries `X-Forwarded-For`, `X-Real-IP` or `Forwarded`, make `request_is_lan` return `false` for the setup and `/metrics` gates. A client that adds those headers itself can only lock itself out, never in.
3. Log a `warn!` once per process (`std::sync::Once`) when forwarded headers arrive from an untrusted peer. Name the peer IP and `system.trusted_proxies` in the message.
4. Delete the unreachable legacy branch in `is_trusted_peer` (loopback or listed only), so the code stops implying the old behaviour.
5. Tests: a proxied request with an empty list gets `403` from the setup gate and the metrics gate, and the warning is logged exactly once.

---

### [P2-67] Email notifications re-resolve the SMTP host, so a single DNS record set bypasses the SSRF guard

**Status: RESOLVED (2026-12-10).** `resolve_allowed_ips` resolves once and passes
the whole set through `check_resolved_ips`, which refuses the host when any
address is private or local and `allow_local_notifications` is off. Both email
paths (event and daily summary) share `send_email_message`, which hands lettre the
first checked IP through `smtp_transport`: `builder_dangerous(ip)` with
`Tls::Wrapper` (`tls`/`smtps`) or `Tls::Required` (default) built from
`TlsParameters::new(smtp_host)`, so SNI and certificate checks still use the host
name, and `Tls::None` only for `none`. HTTP targets pin every checked address with
`resolve_to_addrs`. SMTP connects to one address, so lettre's fallback to a host's
other records is gone; HTTP still falls back, across checked addresses only. Tests (a test-only lookup override gives
`mail.invalid` a loopback recorder's address):
`email_connects_to_the_checked_address_not_a_new_lookup`,
`email_to_a_host_with_any_private_address_is_refused_before_connecting`,
`email_over_implicit_tls_verifies_the_host_name_not_the_ip`,
`email_over_starttls_verifies_the_host_name_not_the_ip` (all four failed before
the fix: lettre resolved the name itself), and
`resolved_address_check_refuses_a_host_with_any_private_address`.

**Files:**
- `src/notifications.rs:190–216` — `resolve_allowed_ip` succeeds when **any** resolved address is public (`.find(|ip| !is_private_ip(*ip))`).
- `src/notifications.rs:914–918` and `:1059–1062` — the returned IP is discarded (`.await?;`).
- `src/notifications.rs:942–947` and `:1081–1090` — `AsyncSmtpTransport::relay` / `starttls_relay` / `builder_dangerous(&config.smtp_host)` connect by hostname.
- `lettre-0.11.22/src/transport/smtp/client/async_net.rs:146–185` — `connect_tokio1` calls `lookup_host(server)` itself and tries every returned address in order until one connects.

**Severity:** P2

**Validation:** I read the locked lettre 0.11.22 source in `~/.cargo/registry`. HTTP targets are not affected, because `build_safe_client` pins the checked IP with `.resolve(host, …)` (`notifications.rs:231–235`).

**Problem:**

The 0.3.5-rc.3 changelog says SMTP targets now follow the SSRF and `allow_local_notifications` policy. They get the *check* but not the *pin*. Scenario, with `allow_local_notifications = false`:

1. Set `smtp_host = mail.attacker.example`, whose A records are `203.0.113.5` and `127.0.0.1` (or `169.254.169.254`, or an RFC 1918 host).
2. The guard sees the public address and passes.
3. lettre resolves the name again and walks the list. If the public address refuses the connection, lettre moves on to the private one and talks SMTP to an internal service, sending any configured credentials.

No timing race or DNS rebinding is needed; a static mixed record set is enough. The test-notification endpoint also returns the connect or greeting error text, which turns it into a port scanner for internal hosts. A full-access caller is needed to set the target, the same precondition as P2-6 and P2-32.

**Fix:**

1. Make `resolve_allowed_ip` return the whole list of checked addresses. When `allow_local` is false, reject the target if any address is private, matching `validate_notification_url` (`server/mod.rs:1241–1245`).
2. Connect to the checked IP and use the hostname only for TLS. With lettre 0.11, use `AsyncSmtpTransport::builder_dangerous(ip.to_string())` with `.tls(Tls::Required(TlsParameters::new(config.smtp_host.clone())?))`, or `Tls::Wrapper(..)` for implicit TLS. The TCP destination is then the checked IP, and certificate verification still uses `smtp_host`.
3. Move the email path into one helper shared by `send_email` and `send_daily_summary_target`; it is duplicated today.
4. Test: a host that resolves to a public address and `127.0.0.1` is rejected when `allow_local_notifications = false`.

---

### [P2-68] The test endpoint and bundle PUT hand a stored notification secret to whatever endpoint the caller supplies

**Status: RESOLVED (2026-12-10).** `restore_masked_notification_target` now returns a
`Result` and restores a sentinel only when the target type's endpoint keys
(`server_url`, `url`, `topic`, `chat_id`, `channel_id`, `smtp_host`, `smtp_port`,
`security`, `username`) are unchanged; otherwise `400 NOTIFICATION_SECRET_REQUIRED`.
A sentinel with no stored target of the same name and type is refused the same
way. Target names need not be unique, so among same-named targets the first
unclaimed one whose endpoint matches supplies the secret, and each stored target
is claimed once per save. The test endpoint, bundle PUT, raw config PUT and setup completion share the
rule (`restore_masked_config_secrets`, which also covers the Radarr/Sonarr keys).
Notification errors drop the request URL (`reqwest::Error::without_url`) and the
test endpoint's message goes through `redact_secrets`. Tests:
`notification_test_refuses_a_masked_secret_for_a_changed_endpoint`,
`notification_test_with_an_unchanged_masked_target_uses_the_stored_secret`,
`notification_test_failure_does_not_echo_a_secret_url`,
`notification_test_failure_message_redacts_a_telegram_token`, and the
`settings::tests` restore tests.

**Files:**
- `src/server/settings.rs:941–983` — `test_notification_handler` restores masked secrets by matching name and type, sends the test, and returns `format!("Test notification failed: {e}")` without redaction.
- `src/settings.rs:143–170` — `restore_masked_notification_target` restores every `********` field without checking that the non-secret fields (`server_url`, `url`, `smtp_host`, `chat_id`) are unchanged.
- `src/settings.rs:183–191`, `src/server/settings.rs:329–341` — the bundle PUT does the same, then saves the result.
- `src/notifications.rs:889–893` — Telegram carries the bot token in the URL path.
- `reqwest-0.13.4/src/error.rs:279–281` — `Display` appends `" for url ({url})"`.

**Severity:** P2

**Validation:** Code inspection plus the reqwest `Display` impl. Telegram answers an unknown `chat_id` with HTTP 400, which `error_for_status()` turns into a `reqwest::Error` that carries the URL.

**Problem:**

SEC-4 made outbound secrets write-only, so that "a live admin session cannot harvest integration secrets in one GET". The restore path undoes that in two ways:

1. **Error echo.** POST `/api/settings/notifications/test` with a saved Telegram target's `name` and `target_type`, `bot_token: "********"` and `chat_id: "0"`. The handler restores the real token, Telegram returns 400, and the response body reads: `Test notification failed: HTTP status client error (400 Bad Request) for url (https://api.telegram.org/bot<REAL_TOKEN>/sendMessage)`. Discord webhook targets leak their whole secret URL the same way on any non-2xx reply.
2. **Redirected endpoint.** Send the same request for a Gotify target with `server_url: "https://attacker.example"` and `app_token: "********"`. The real token is restored and sent to the attacker as `X-Gotify-Key`. Generic webhooks (`url` + `auth_token`) and email (`smtp_host` + `password`) work the same way. Through the bundle PUT the change is saved, so every later event delivers the secret to the attacker.

Preconditions: a full-access session or token, which is the SEC-4 threat model. During setup mode the bundle PUT needs no session (`middleware.rs:185–188`). After `--reset-auth`, any LAN client can therefore point a stored target at itself.

**Fix:**

1. Restore a sentinel only when the target's endpoint fields match the stored target's. Compare the non-secret keys for each type (`server_url`, `url`, `smtp_host`, `smtp_port`, `topic`, `chat_id`, `channel_id`) before restoring. On a mismatch, reject with `400 NOTIFICATION_SECRET_REQUIRED` ("re-enter the secret when changing the endpoint"). Put this rule in `restore_masked_notification_target`, so the test, bundle and any future path share it.
2. Never return raw transport errors. Strip URLs in the senders with `reqwest::Error::without_url()` (available in 0.13.4), and pass the test-endpoint message through `crate::redact::redact_secrets`.
3. Tests: a test-endpoint call with a changed `server_url` and a masked `app_token` returns 400 and sends nothing. A Telegram 400 response body contains no token.

---

### [P2-69] "Write-only" outbound secrets are still readable: raw config GET, ntfy `access_token`, and Radarr/Sonarr API keys

**Status: RESOLVED (2026-12-10).** `access_token` is in `SECRET_KEYS`.
`mask_config_secrets` masks notification targets, the legacy
`notifications.discord_webhook` and `integrations.{radarr,sonarr}.api_key`, and is
used by the bundle, the raw config response (`normalized`) and the `config_updated`
event. `mask_raw_config_secrets` masks the same fields in the raw TOML through a
`toml::Table` round trip (the `preserve_order` feature keeps key order; a file
without secrets comes back verbatim; unparseable TOML is an error, never echoed).
The raw config PUT restores sentinels between deserializing and validating
(`deserialize_raw_config` / `finish_raw_config`) and echoes masked text. Setup
completion, which posts the masked bundle back, restores too. The config editor
explains the sentinel. Tests: `raw_config_get_masks_secrets_and_put_round_trip_keeps_them`,
`raw_config_put_refuses_a_masked_key_for_a_changed_url`,
`settings_bundle_masks_arr_keys_and_refuses_renamed_masked_targets`,
`setup_complete_restores_secrets_masked_by_the_bundle`, and `settings::tests`.

**Files:**
- `src/server/settings.rs:504–513` — `get_settings_config_handler` returns `raw_toml` (the config file verbatim) and the unmasked `normalized` config.
- `src/settings.rs:193–202` — `config_response` masks nothing.
- `src/settings.rs:91–98` — `SECRET_KEYS` omits `access_token`, the ntfy credential (`src/notifications.rs:45–51`, `web/src/components/NotificationSettings.tsx:125,479`).
- `src/settings.rs:71–80` — `bundle_response` masks notification targets only, so `integrations.radarr` and `integrations.sonarr` `api_key` (`src/config.rs:451–462`) go out in plaintext.
- `src/server/middleware.rs:185–188` and `src/main.rs:671–691` — in setup mode (after `--reset-auth`, or with a fresh DB next to an existing config), `GET /api/settings/bundle` needs no session.

**Severity:** P2

**Validation:** Code inspection. `CHANGELOG.md:179–185` (SEC-4) lists the targets GET, the bundle and the SSE event as masked. `/api/settings/config` feeds the Config Editor (`web/src/components/ConfigEditorSettings.tsx:40`).

**Problem:**

SEC-4 claims "Outbound notification secrets are now write-only", but three read paths still return them:

1. **Raw config.** `GET /api/settings/config` returns the whole TOML file, both as `raw_toml` and as `normalized`. That includes every Discord webhook URL, bot token, Gotify app token, SMTP password, ntfy token, and Radarr/Sonarr API key. One GET harvests them all, which is exactly what SEC-4 set out to prevent.
2. **ntfy token.** ntfy's `access_token` is not in `SECRET_KEYS`, so even the masked paths (targets GET, bundle) return it in plaintext.
3. **Radarr/Sonarr keys.** Their `api_key`, which gives full admin over those apps, is never masked. After `alchemist --reset-auth` (password recovery), the config stays loaded and the server is in setup mode. Until setup finishes, any LAN client can read both keys with an unauthenticated `GET /api/settings/bundle`. Setup mode already trusts LAN callers, but this read leaves no trace, whereas taking over setup is visible.

**Fix:**

1. Add `"access_token"` to `SECRET_KEYS`, with a regression test that runs an ntfy target through `bundle_response` and `notification_target_response`.
2. Mask `integrations.radarr` and `integrations.sonarr` `api_key` with `MASKED_SECRET` in `bundle_response` and `config_response`. Restore it on the bundle PUT and the raw-config PUT when the incoming value is the sentinel and `url` is unchanged (the same rule as P2-68).
3. For the raw editor, replace secret values with the sentinel before returning `raw_toml`: the targets' secret keys, `auth_token`, `endpoint_url` and `integrations.*.api_key`. Use `toml_edit` to keep comments and layout, or a `toml::Table` round trip if losing them is acceptable. On `PUT /api/settings/config`, restore sentinels from the stored config before `parse_raw_config`. Mask `normalized` with the same helpers.
4. Test: GET `/api/settings/config` with a configured Telegram target and Radarr key contains neither secret, and a GET → PUT round trip keeps both.

---

### [P2-70] `system.https_only` is documented to add HSTS, but nothing reads it

**Status: RESOLVED (2026-12-10).** `security_headers_middleware` takes `AppState`
(`from_fn_with_state`), reads `config.system.https_only` per request, and when it
is true inserts `Strict-Transport-Security: max-age=31536000` (no
`includeSubDomains`). Off by default. Fix step 2 (making `https_only` also set
`Secure` on the session cookie) was not done: whether one setting should drive
both is a product decision, and `Secure` cookies broke plain-HTTP/LAN login once
before (see the changelog entry that made them opt-in). The config comment and
configuration reference now say the setting does not touch the cookie and point
to `ALCHEMIST_COOKIE_SECURE`. The security-headers layer sits inside the auth and
rate-limit layers, so a request they refuse (401, 429) gets none of the security
headers, HSTS included, as before; pages, assets, API answers and 404s carry it.
Test: `hsts_header_is_sent_only_when_https_only_is_enabled` (default off, on at
startup, and toggled at runtime; failed before the fix).

**Files:**
- `src/config.rs:879–881` — `/// Enable HSTS header (only enable if running behind HTTPS)` / `pub https_only: bool`.
- `docs/docs/configuration-reference.md:150` — "Add HSTS when Alchemist is served behind HTTPS."
- `src/server/middleware.rs:30–82` — `security_headers_middleware` never sets `Strict-Transport-Security`.

**Severity:** P2

**Validation:** `grep -rn https_only src` matches only the field and its two defaults. No `STRICT_TRANSPORT_SECURITY` or `strict-transport-security` appears anywhere in `src/`.

**Problem:**

An operator serving Alchemist over HTTPS who sets `https_only = true` gets no HSTS header. A first visit, or a typed `http://` URL, can be SSL-stripped by an active network attacker. The session cookie is not `Secure` unless `ALCHEMIST_COOKIE_SECURE` is also set (`auth.rs:158–172`), so it then travels in clear. The setting appears to work but does nothing.

**Fix:**

1. Give `security_headers_middleware` access to config (`from_fn_with_state`). When `config.system.https_only` is true, insert `Strict-Transport-Security: max-age=31536000`. Leave out `includeSubDomains` by default, because homelab hosts often share a parent domain with plain-HTTP services.
2. Have `https_only = true` also add `Secure` to the session cookie, so the two TLS settings cannot disagree. Document the interaction.
3. Test: with `https_only = true` every response carries the header, and with the default no response does.

---

### [P2-71] A failed or slow self-update silently pauses the engine, and the UI aborts installs after 30 s

**Status: RESOLVED (2026-12-10).** The backup → stage → helper tail moved into
`apply_update_install`, which runs in a `tokio::spawn` task the handler awaits, so
a client disconnect no longer cancels it. Instead of `drain()` it takes an
`EngineUpdateHold`: it snapshots `is_manual_paused()`, pauses, and on drop (every
error return, a panic, a cancelled task) resumes unless the user had paused; it is
released only once the helper has started. Pausing directly leaves the run loop no
drain to convert. `apiJson`/`apiAction` take `ApiFetchOptions`, and the About
dialog's install passes a 15-minute `timeoutMs` and explains a timeout. The
`active_jobs > 0` branch still drains on purpose (the "draining" reply), as before.
Tests: `failed_update_install_leaves_a_running_engine_running` (fails against the
old `drain()` call), `failed_update_install_keeps_a_user_pause`,
`dropped_update_hold_resumes_the_engine`.

**Files:**
- `src/server/system.rs:982–1012` — `install_system_update_handler` calls `state.agent.drain()`, then `create_update_backup` (`VACUUM INTO`, `src/db/system.rs:445–453`), `stage_update_asset` and `spawn_update_helper`. Every error return after `drain()` leaves it set.
- `src/media/processor.rs:626–641` — with no jobs in flight, the run loop turns a drain into `stop_drain()` + `pause()` within about 2 s.
- `web/src/components/AboutDialog.tsx:86–106` — `installUpdate` goes through `apiJson`, so `apiFetch`'s 30 s default abort applies (`web/src/lib/api.ts:135, 152`).
- `web/src/lib/api.ts:198, 206` — `apiJson` and `apiAction` take plain `RequestInit`, so no caller can pass `timeoutMs`.

**Severity:** P2

**Validation:** I built a scratch axum 0.8.9 server whose handler sleeps 3 s. `curl --max-time 1` gave up after 1 s, and the handler future was dropped at its await: its drop guard fired at stage 1, and the completion line never printed. Browsers close the HTTP/1.1 connection when a fetch is aborted, so the same happens here. The error returns that skip `stop_drain` come from reading the code.

**Problem:**

The handler only reaches `drain()` when no job is active (the `active_jobs > 0` branch returns early). Within about 2 s the run loop therefore sees "draining with nothing in flight", logs "Engine drain complete … Returning to paused state.", and pauses the engine. That is harmless when the install succeeds and the process exits.

Every failure after that point leaves a running engine **paused**: backup failed, GitHub download or hash mismatch (`UPDATE_STAGE_FAILED`), or helper spawn failed. The error toast doesn't mention it, and no queued work runs until someone notices and presses Start/Resume (`jobs.rs:964`).

The UI makes this more likely. When the install takes longer than 30 s (a large-database `VACUUM INTO` on a spinning disk, or a slow download), the browser aborts the request. The UI then shows the generic "Failed to install update.", because an `AbortError` isn't an `ApiError`. axum drops the handler at its current await, so the update is never applied and the engine is left paused. An abort that lands after the backup also leaves a full pre-update snapshot behind on each try.

**Fix:**

1. Record the engine state before `drain()` (`is_paused()`). On every error return after it, call `state.agent.stop_drain()`, and call `state.agent.resume()` if the engine was not paused before. A small guard struct that does this on `Drop`, disarmed just before `spawn_update_helper`, covers handler cancellation too.
2. Make the install independent of the request. Validate, return `202 {"install_state":"staging"}`, and run backup, stage and spawn in a `tokio::spawn` task that owns `install_guard`; client disconnects don't cancel spawned tasks. Report progress through the update status, or as a new `SystemEvent` on the existing system channel.
3. Let `apiJson` and `apiAction` accept `ApiFetchOptions`, so long calls (install, self-test) can pass `timeoutMs`.
4. Test: with the engine running, make `stage_update_asset` fail, run one loop tick, and assert `!agent.is_paused() && !agent.is_draining()`.

---

### [P2-72] `video_ends_early` measures against the container duration, which subtitle tracks can stretch

**Status: RESOLVED** (2026-12-10). Fixed 2026-12-10: the gap is measured from the last video packet to the end of the audio (a second tail-only ffprobe reads `-select_streams a` from the last video packet on; a failed probe leaves the gap unknown, never a skip). Resume segments are planned up to the video end, with the last one running to the container end; sessions whose segment rows were planned differently are discarded, and discarding a session now deletes its segment rows. Probe cache schema v4. Left as it was: with `delete_source` on, the check before deleting the source still compares the output with the container duration, so a subtitle-tail file whose subtitles are dropped or filtered keeps its source. Relaxing that check for files with subtitle tracks would also pass a file cut off (or still being copied) that has subtitle tracks.

**Files:**
- `src/media/analyzer.rs:133–135` — `video_end_gap` subtracts the last video packet's end from the container duration
- `src/media/analyzer.rs:160–190` — `probe_video_end_gap` is called with `format.duration`
- `src/media/planner.rs:249`, `:306–312` — any gap over `MAX_VIDEO_END_GAP_SECS` (2 s) skips the file

**Severity:** P2

**Problem:**

The unreleased `video_ends_early` skip compares the end of the video stream with the container duration. In Matroska, the container duration is the end of the longest track, subtitle tracks included. A file whose last caption runs more than 2 s past the end of the video, which is common when an external SRT was muxed in or a credits subtitle lingers, is skipped as "video ends early" although its video and audio are complete.

Seen in practice: a test MKV whose DVD subtitle packets had the "until next" duration FFmpeg gives PGS→dvdsub conversions (2³² ms) planned as `video_ends_early|gap_secs=4294959.3`; the same file with 2 s captions planned normally. The resume planner divides the same container duration into segments, so the protection the skip gives (no zero-video tail segment) is real, but it also catches healthy files.

**Fix:**

1. Measure the gap against the end of the audio streams (the case the check exists for: video truncated while audio carries on), or against the longest non-subtitle stream, instead of `format.duration`. The tail probe can read `-select_streams a` packets the same way it reads video.
2. Plan resume segments from the video stream's end rather than the container duration, so a subtitle tail never produces a segment without video, independent of the skip.
3. Bump the probe cache schema so cached gaps are re-measured.
4. Test: an MKV with video and audio of 20 s and a subtitle cue from 19 s to 30 s plans as `transcode`; an MKV whose video stops at 10 s while audio runs to 20 s still skips.

---

## Technical Debt

---

### [TD-1] `db.rs` is a 3481-line monolith

**Status: RESOLVED**

---

### [TD-2] `AlchemistEvent` legacy bridge is dead weight

**Status: RESOLVED**

---

### [TD-3] `pipeline.rs` legacy `AlchemistEvent::Progress` stub

**Status: RESOLVED**

---

### [TD-4] Silent `.ok()` on pipeline decision and attempt DB writes

**Status: RESOLVED**

---

### [TD-5] Correlated subquery for sort-by-size in job listing

**Status: RESOLVED**

---

### [TD-6] Blocking synchronous calls in async handlers

**Status: RESOLVED**

---

### [TD-7] Blocking Argon2 hashing in setup wizard

**Status: RESOLVED**

---

### [TD-8] Blocking Argon2 verification in auth

**Status: RESOLVED**

---

### [TD-9] Blocking `std::fs::canonicalize` in enqueue hot path

**Status: RESOLVED**

**Files:**
- `src/server/jobs.rs:161–169` — async handler loops over allowed roots calling synchronous `std::fs::canonicalize` per entry.

**Severity:** TD

**Problem:**

`enqueue_job_from_submitted_path` is an async handler. Line 116 correctly uses `tokio::fs::canonicalize(&requested_path).await`. Line 163 does the opposite for every allowed root:

```rust
for root in allowed_roots {
    if let Ok(canonical_root) = std::fs::canonicalize(&root) {
```

Each iteration blocks the async worker on a `stat`/`readlink` chain. With a dozen watch folders on a slow NFS mount, the worker is parked for tens of milliseconds, starving other handlers. The function is reached from both `enqueue_job_handler` and the ARR webhook ingress, so a misconfigured Sonarr can amplify the cost.

**Fix:**

1. Replace the loop body with `tokio::fs::canonicalize(&root).await`:
   ```rust
   for root in allowed_roots {
       if let Ok(canonical_root) = tokio::fs::canonicalize(&root).await {
           if canonical_path.starts_with(&canonical_root) {
               is_allowed = true;
               break;
           }
       }
   }
   ```
2. Optionally cache canonicalised allowed roots on `AppState` and invalidate on watch-dir / config change. Larger refactor; not required for the TD fix.

---

### [TD-10] `update::stage_update_asset` blocks the runtime on tar + version probe

**Status: RESOLVED**

**Files:**
- `src/update.rs:234–267` — `stage_update_asset` is async but calls blocking `extract_archive` and `verify_staged_binary_version`.
- `src/update.rs:578–620` — both helpers use `std::process::Command::new(...).output()` directly.

**Severity:** TD

**Problem:**

`stage_update_asset` is `async fn` and is called from the `install_system_update_handler` async path. After `tokio::fs::write(&archive_path, bytes).await?`, it calls:

```rust
let staged_binary_path = extract_archive(&archive_path, &staging_dir)?;
verify_staged_binary_version(&staged_binary_path, version)?;
```

Both functions use synchronous `std::process::Command::output()` which blocks the calling worker for the entire `tar -xzf` plus `alchemist --version` runtime. On large releases (web assets baked in, ~80–120 MB), this can be multiple seconds — long enough to starve other tokio tasks on the same worker, including the SSE event loop.

**Fix:**

1. Wrap both helpers in `tokio::task::spawn_blocking`:
   ```rust
   let staged_binary_path = tokio::task::spawn_blocking({
       let archive = archive_path.clone();
       let dir = staging_dir.clone();
       move || extract_archive(&archive, &dir)
   })
   .await
   .map_err(|err| anyhow!("extract worker failed: {err}"))??;
   ```
2. Same treatment for `verify_staged_binary_version`. Keeps the helpers unit-testable from sync contexts and confines the blocking work to the blocking pool.

---

### [TD-11] `device_id_for` blocks the async runtime on every enqueue

**Status: RESOLVED** — added `device_id_for_async` (wraps the sync resolver in `spawn_blocking`); `enqueue_job` now awaits it. The sync `device_id_for` is retained for the blocking-pool closure and unit tests.

**Files:**
- `src/system/device_id.rs:13–23` — `device_id_for` calls `std::fs::canonicalize` and `std::fs::metadata` (blocking syscalls).
- `src/db/jobs.rs:29–75` — `enqueue_job` is `async fn` and invokes `device_id_for(input_path)` synchronously on line 53.
- `src/media/pipeline.rs:1043–1072` — `enqueue_discovered_with_db` is the scanner's hot path; it calls `enqueue_job` once per discovered file.

**Severity:** TD

**Problem:**

PERF-2 introduced per-job source-device resolution. The resolver is a synchronous helper that does two blocking syscalls (canonicalize + metadata) and is invoked from an async path:

```rust
// src/db/jobs.rs
pub async fn enqueue_job(...) -> Result<bool> {
    ...
    let source_device = crate::system::device_id::device_id_for(input_path);
    // ↑ std::fs::canonicalize + std::fs::metadata, both blocking
    let result = sqlx::query("INSERT INTO jobs ...").bind(...).await?;
```

Library scans enqueue files in a tight loop (`for file in all_scanned { enqueue_discovered_with_db(&db, file).await }` in `src/system/scanner.rs`), so a 5000-file scan parks the tokio worker on 10000 blocking syscalls back-to-back. ARR webhook ingress hits the same path. On fast local FS this is microseconds and survives; on a slow NFS mount the worker can be parked for tens of seconds, starving the SSE event loop and other handlers.

The same pattern was the basis for TD-9 (`std::fs::canonicalize` in enqueue path validation, resolved 2026-05-12); the PERF-2 addition reintroduced it on a new line.

**Fix:**

1. Push the resolution onto the blocking pool:
   ```rust
   // src/system/device_id.rs
   pub async fn device_id_for_async(path: &Path) -> Option<String> {
       let path = path.to_path_buf();
       tokio::task::spawn_blocking(move || device_id_for(&path))
           .await
           .ok()
           .flatten()
   }
   ```
2. Update `enqueue_job` to `.await` the async variant:
   ```rust
   let source_device = crate::system::device_id::device_id_for_async(input_path).await;
   ```
3. Keep the sync `device_id_for` exported for unit tests and any non-async callers; mark it `#[cfg(test)]`-only if there are no remaining sync callers in production.
4. Optionally cache resolved devices per watch-root canonical path to avoid repeating the canonicalize for every file under the same root. Out of scope for the TD fix; track separately if scan throughput is a real concern.

---

### [TD-12] Dead `_unused_ensure_public_endpoint` function in notifications.rs

**Status: RESOLVED** — the function was deleted; `build_safe_client` is the sole live SSRF guard.

**Files:**
- `src/notifications.rs:1055–1090` — `_unused_ensure_public_endpoint`, an `async fn` prefixed with `_unused_` and never called.

**Severity:** TD

**Problem:**

`_unused_ensure_public_endpoint` is ~36 lines of dead code carried since the SSRF work. The underscore prefix silences the dead-code lint instead of removing the function. Its logic is superseded by `build_safe_client` + `is_private_ip`. Dead code like this rots: a future reader may mistake it for the live SSRF guard and "fix" the wrong place (and indeed it shares the IPv4-mapped blind spot of P2-32).

**Fix:**

1. Delete `_unused_ensure_public_endpoint` outright. `build_safe_client` is the live guard.
2. Confirm nothing references it (`grep _unused_ensure_public_endpoint src/`) before removal — expected: zero hits outside the definition.
3. This is a good candidate for the next `/hygiene deadcode` pass if a broader sweep is preferred.

---

### [TD-13] Native mac app: three divergent bootstrap paths (init / startBundledDaemon / reconnect), one with a magic 700 ms sleep

**Status: RESOLVED** — `init`, `startBundledDaemon()`, and `reconnect()` all call a single
`AppModel.bootstrap()` (readiness poll → setup status → session restore → refresh). The
700 ms sleep is gone.

**Files:**
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:37–49, 165–179, 223–233` — three near-identical async bootstrap sequences

**Severity:** TD

**Problem:**

`init`, `startBundledDaemon()`, and `reconnect()` each hand-roll `refreshSetupStatus → restoreSessionIfAvailable → refreshAll` with subtle differences (only one sleeps 700 ms; init also requests notification permission). The divergence already produced P2-37; every future startup fix must be applied three times.

**Fix:**

1. Extract a single `private func bootstrap() async` containing the readiness poll (P2-37 step 2) + setup check + session restore + refresh; call it from all three entry points.

---

### [TD-14] Web E2E selectors still assert the pre-dialog and pre-menu semantics

**Status: RESOLVED (2026-08-08)**

**Files:**
- `web-e2e/tests/job-tabs.spec.ts:207–212` — saved-view coverage still listens for a native `window.dialog`.
- `web-e2e/tests/jobs-success.spec.ts:286, 306` — row-menu coverage still queries `role="button"` for actions that now expose `role="menuitem"`.
- `web/src/components/jobs/SaveViewDialog.tsx:66–79` and `web/src/components/jobs/JobsTable.tsx:213–227` — current implementations use the themed dialog and ARIA menu semantics.

**Severity:** TD

**Validation:** `just check-web` on 2026-08-08: 98 passed. Saved-view
coverage submits the in-app dialog and row-menu coverage queries the shipped
`menuitem` roles.

**Problem:**

The broader web gate remains red after the UX-9 dialog replacement and the jobs-menu accessibility change. The saved-view test waits for a browser prompt that no longer exists, while two row-menu tests look for buttons even though the actions intentionally have `menuitem` roles. This makes the release gate report failures for working flows and reduces confidence in any future frontend result.

**Resolution:** The stale native-dialog and button selectors were replaced with
the current themed-dialog and ARIA-menu contracts, retaining the existing
confirmation-dialog assertions.

---

### [TD-15] Byte/duration/time formatting duplicated five ways with divergent behavior

**Status: RESOLVED.** New `web/src/lib/format.ts` houses `formatBytes` (now
negative-safe, rendering `"-42 KB"` instead of collapsing legitimate negative
savings to `"0 B"`), `formatDurationClock`, `formatDurationHuman`, and
`formatRelativeTime`; every listed copy now delegates or imports from it.
`retryCountdown` gained a comment pointing at the `src/db/jobs.rs` backoff
query it mirrors. Sweeping for duplicates also turned up two the original
finding missed — `ConversionTool.tsx`'s own `formatDuration` (a third,
second-granular duration style, kept as `formatDurationPrecise` since
`formatDurationHuman` would misreport short source clips) and
`LibraryDoctor.tsx`'s `formatRelativeTime` (kept its distinct
"Never scanned" null-case text via a thin `formatLastScanTime` wrapper) —
both consolidated too.

**Files:**
- `web/src/components/jobs/types.ts:173–186` — canonical exported `formatBytes` (`toFixed(2)`) + `formatDuration` (HH:MM:SS).
- `web/src/components/Dashboard.tsx:67–73` — private `formatBytes` with `toFixed(1)`; `Dashboard.tsx:93–104` — private `formatDuration` with humanized "3h 20m" semantics.
- `web/src/components/WatchFolders.tsx:34`, `web/src/components/StatsCharts.tsx:130`, `web/src/components/ConversionTool.tsx:1162` — three more private `formatBytes` copies.
- `web/src/components/Dashboard.tsx:240–252` — private `formatRelativeTime` despite the shared `web/src/components/ui/TimeDisplay.tsx`.
- `web/src/components/jobs/types.ts:150–171` — `retryCountdown` hardcodes the server's 5/15/60/360-minute backoff schedule client-side.

**Severity:** TD

**Problem:**

The same conceptual helpers are re-implemented per component and have already drifted: the same byte value renders with one decimal on the Dashboard and two in job details; every copy separately mishandles negative/NaN input (`Math.log` → `"NaN undefined"`); relative-time rendering exists both as a shared component and as an inline function; and if the backend retry backoff ever changes, the Jobs table silently lies about "Retrying in 47m".

**Fix:**

1. Create `web/src/lib/format.ts` housing `formatBytes`, `formatDuration` (both variants named distinctly, e.g. `formatDurationClock` / `formatDurationHuman`), and `formatRelativeTime`; make all copies delegate or delete-and-import.
2. Guard `formatBytes` against non-finite/negative input (return `"0 B"` / `"-"`).
3. Leave `retryCountdown` as-is but add a comment tying the constants to the backend processor schedule, or derive from a settings field if one is exposed.

---

### [TD-16] Unused `devalue` dependency ships in package.json

**Status: RESOLVED.** The direct `dependencies` entry is removed; the
`overrides` pin for `devalue` stays, since that's pinning the version Astro
itself pulls in transitively — an unrelated, still-needed entry.

**Files:**
- `web/package.json` — `"devalue": "^5.8.2"` under dependencies; no import of `devalue` exists anywhere under `web/src`.

**Severity:** TD

**Problem:**

The dependency is dead weight — it inflates install time and audit surface for zero use.

**Fix:** Remove the line and run `bun install`.

---

### [TD-17] Hydration/bundle granularity: everything is `client:load` and SettingsPanel statically imports all eleven tabs

**Status: PARTIALLY RESOLVED — scoped down from the original fix, see below.**

Done: SettingsPanel's 11 tabs are now `React.lazy` + `Suspense`-loaded instead
of statically imported — measured, not assumed: the production build now
produces 11 separate per-tab chunks (~5-29KB each) that only fetch when a tab
opens, confirmed via `bun run build` chunk output before/after. `OfflineBanner`,
`SystemStatus`, `StatsChartsSafe`, and `SavingsOverviewSafe` moved from
`client:load` to `client:idle` — each is either non-interaction-critical
(offline detection, a sidebar widget) or the deferred-content example the
original finding named directly (`StatsCharts`). `client:load` was kept
exactly as instructed for JobManager, HeaderActions, AuthGuard, and
ToastRegion. The full `just test-e2e` suite (43/43) and `just check` pass
against these changes.

Deferred: the fix's other named examples — `ResourceMonitor` and the
`AppearanceSettings` preview — are **not** independent Astro islands today;
they're plain child components rendered inside the `Dashboard` and
`SettingsPanel` React trees. Giving them their own `client:idle` hydration
means extracting them into standalone islands mounted directly in
`index.astro`/inside the (now-lazy) `AppearanceSettings` tab, which changes
each parent's composition and layout, not just a directive. That's a real
restructuring with its own regression surface, and the fix note itself flags
"measure TTI/bundle hash deltas before/after rather than assuming" — this
session had no Lighthouse/real-browser-timing access to validate a change of
that shape safely (Playwright's own browser binary had to be installed
mid-session just to run the existing e2e suite; a manual visual pass hit a
sandboxed `sudo` prompt for Chrome). Recommend a dedicated follow-up with
real timing numbers before attempting the island extraction.

2026-09-27 decision: still deferred. `ResourceMonitor` is self-contained
(no props, own fetching) so extraction is feasible, but it sits inside
`Dashboard`'s grid — a standalone `client:idle` island would move it out
of the grid and change the dashboard layout, and the `AppearanceSettings`
preview already ships inside the lazy-loaded tab. No TTI timing access
exists to validate the win, so this stays a follow-up with numbers.

**Files:**
- `web/src/pages/*.astro` — all 18 islands hydrate via `client:load`/`client:only`; none use `client:idle`/`client:visible`.
- `web/src/components/SettingsPanel.tsx:4–14` — imports every settings tab eagerly into one island.
- framer-motion is imported by 13 components including small ones (`ToastRegion`, `HeaderActions`).

**Severity:** TD

**Problem:**

Every page pays for its island's full JavaScript at load, even below-the-fold or interaction-gated widgets. The settings island parses and includes ~5,000 lines of tab components the user may never open. This is the largest remaining lever on first-load JS after the lucide removal.

**Fix:**

1. Switch non-critical islands to `client:idle` (e.g. ResourceMonitor, StatsCharts, AppearanceSettings previews).
2. Lazy-load settings tabs with `React.lazy` + `Suspense` keyed off `activeTab`.
3. Measure TTI/bundle hash deltas before/after rather than assuming; keep `client:load` for JobManager, HeaderActions, AuthGuard, ToastRegion.

---

### [TD-18] `apiFetch`'s 401 path returns a never-resolving promise and discards the return URL

**Status: RESOLVED.** The 401 path now rejects with the real `ApiError` (via
`toApiError`) instead of `new Promise(() => {})`, so awaiting callers' catch
paths run deterministically. The redirect preserves the origin path as
`?next=`, and `login.astro` honors it post-login through a `safeNextPath()`
guard that rejects anything but a same-origin relative path and refuses to
send the user back into `/login` or `/setup` (both `next` being
attacker-influenceable query input and an open-redirect risk otherwise).

**Files:**
- `web/src/lib/api.ts:174–181` — on 401 outside auth pages it navigates to `/login` and returns `new Promise(() => {})`.

**Severity:** TD

**Problem:**

The never-settling promise means every awaiting caller leaks its continuation until page unload — harmless today because navigation destroys the context, but it makes `void fetch()` call sites impossible to reason about in tests and would hang a future SPA router. Additionally the original path is not preserved, so users re-authenticate straight to `/` instead of where they were.

**Fix:**

1. Reject with a typed error (or at minimum resolve with an unusable sentinel `Response`) instead of `new Promise(() => {})`, so callers' `catch` paths run deterministically.
2. Redirect to `/login?next=${encodeURIComponent(path + search)}` and honor it in `login.astro` post-login.

---

### [TD-19] Minor frontend correctness/a11y cluster

**Status: RESOLVED**, all four:
1. `ConfirmDialog` wraps `onConfirm()` in try/catch, keeps the dialog open,
   and toasts the error instead of an unhandled rejection.
2. `ToastRegion` dropped the redundant dedicated `aria-live` region and kept
   the per-toast `role="alert"`/`role="status"` — the option that preserves
   the urgency distinction between error and non-error toasts, which
   dropping the per-toast role in favor of the region would have flattened.
3. `JobsTable`'s context-menu `onContextMenu` now clamps `x`/`y` against
   `window.innerWidth/innerHeight` (minus the menu's known `w-44` width and a
   worst-case all-actions-visible height estimate) before setting position.
4. Verified this is a real WCAG failure, not just aesthetic clash: computed
   actual contrast ratios for the 8 light-background theme profiles
   (`ivory`, `cloud`, `mint`, `linen`, `sunlit`, `sage`, `sprout`, `glow`) —
   the shared dark-tuned `--status-*` colors measured as low as ~1.8:1
   against them (WCAG AA needs 4.5:1). Those 8 profiles now get darker
   overrides verified at 5.1–6.4:1; every other (dark-background) profile
   keeps the shared root values, which already clear AA comfortably, with a
   comment at each block cross-referencing the other.

**Files:**
- `web/src/components/ui/ConfirmDialog.tsx:62–70` — `await onConfirm()` without catch: a throwing confirm handler becomes an unhandled rejection and leaves the dialog open.
- `web/src/components/ui/ToastRegion.tsx:126, 131` — toasts render a dedicated `aria-live` region *and* `role="alert"`/`role="status"` on each toast, so screen readers announce most messages twice.
- `web/src/components/jobs/JobsTable.tsx:103–107, 226–230` — context-menu coordinates are used raw as `fixed` left/top; menus opened near the viewport edge overflow offscreen.
- `web/src/styles/global.css:15–28` — only the root profile defines `--status-success/warning/error`, so all 40+ themes share Helios' green/amber/red regardless of palette fit.

**Severity:** TD

**Problem:**

Four small, unrelated defects that don't warrant individual entries but are worth batching: unhandled rejection risk in the shared dialog; duplicate SR announcements; an offscreen context menu on edge clicks; and status colors that visually clash with deliberately-tuned palettes (e.g. neon cyan/magenta keeping Helios orange-era status hues).

**Fix:**

1. Wrap `onConfirm()` in try/catch inside ConfirmDialog; keep the dialog open and toast the error.
2. Drop the redundant per-toast `role` (keep the live region), or drop the live region and keep roles — not both.
3. Clamp menu position: `left: Math.min(x, window.innerWidth - menuWidth - 8)` (same for top) at render time.
4. Define per-profile `--status-*` overrides for themes where the defaults clash, or document the intentional sharing next to the token block.

---

### [TD-20] `process_job`'s failure exits repeated the same four-step block eight times

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/media/pipeline.rs` — `process_job`, `mark_job_failed`.

**Severity:** TD

**Problem:**

Eight separate failure exits in `process_job` each hand-wrote the same sequence: a
`tracing::error!`, a `record_job_log`, a `failure_from_summary` + `record_job_failure_explanation`,
and an `update_job_state(Failed)` with its own `if let Err` warning. About 90 lines of
copy-paste, already drifting (two variants of the warning message, one site ordering the
log before the explanation).

**Fix (applied):**

Extracted `Pipeline::mark_job_failed(job_id, message)`, which does all four steps. Each
call site keeps its own explicit `return Err(JobFailure::…)`, because the classification
is the part that genuinely differs. Net ~55 lines removed and the four steps can no longer
diverge between exits.

One trap worth recording: `process_job` binds `explanation` in an enclosing scope to the
job's *decision* explanation. Removing the local `let explanation = failure_from_summary(…)`
from the "Transcode failed" block made a later `explanation.code` silently resolve to that
outer decision code — it compiled clean. The block now computes an explicitly named
`failure_explanation` for the attempt row.

---

### [TD-21] Enqueue fetched watch dirs twice and swallowed the first fetch's error

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/server/jobs.rs` — `enqueue_job_from_submitted_path`.

**Severity:** TD

**Problem:**

`get_watch_dirs()` was called once to build the path allow-list — with the result
discarded on error via `if let Ok(...)` — and again later for source-root resolution,
where the same failure correctly returned a 500. So a database blip silently narrowed the
allow-list and rejected a legitimate path as `ENQUEUE_PATH_FORBIDDEN`, which is both wrong
and misleading to debug.

**Fix (applied):**

Loaded once, up front, returning `ENQUEUE_WATCH_DIRS_LOAD_FAILED` on error, and reused for
both purposes.

---

### [TD-22] `?page=` can overflow the jobs-table offset computation

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/server/jobs.rs` — `jobs_table_handler`.

**Severity:** TD

**Problem:**

`let offset = (page - 1) * limit;` with `page` clamped only at the bottom (`.max(1)`).
`?page=9223372036854775807` overflows `i64`: a panic in a debug build, a wrapped negative
`OFFSET` in a release one.

**Fix (applied):** `page.saturating_sub(1).saturating_mul(limit)`.

---

### [TD-23] `formatBytes` reads past the start of the unit table for sub-byte values

**Status: RESOLVED (2026-09-04).**

**Files:**
- `web/src/lib/format.ts` — `formatBytes`.

**Severity:** TD

**Problem:**

`Math.min(Math.floor(Math.log(abs) / Math.log(k)), BYTE_UNITS.length - 1)` is only clamped
at the top. For `0 < |bytes| < 1` the log is negative, so the index is negative and
`BYTE_UNITS[-1]` is `undefined` — rendering e.g. `"0.5 undefined"`. Same class as the
`"NaN undefined"` bug the consolidation into `format.ts` was written to fix.

**Fix (applied):** clamped at both ends with `Math.max(…, 0)`.

---

### [TD-24] Blocking `std::fs::metadata` in the conversion start handler

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/server/conversion.rs` — `start_conversion_handler`.

**Severity:** TD

**Problem:**

A `std::fs::metadata` call sat two lines below an awaited `tokio::fs::create_dir_all` in
the same async handler — blocking I/O on the runtime for no reason, and inconsistent with
its immediate neighbour.

**Fix (applied):** switched to `tokio::fs::metadata`.

---

### [TD-25] `set_concurrent_jobs` can over-reduce when the limit is lowered twice in a row

**Status: RESOLVED (2026-09-27).** The reduction branch no longer spawns a
detached task per call. The whole adjustment (delta computation plus
permit acquire/release) now runs under the `held_permits` mutex, so
consecutive reductions compose instead of racing; raises drain parked
permits first as before. Test
`consecutive_reductions_park_exactly_the_composed_delta` drives 4 → 3 → 2
with a permit held and asserts 2 usable slots plus release on raise.

**Files:**
- `src/media/processor.rs` — `set_concurrent_jobs`, the reduction branch.

**Severity:** TD

**Problem:**

Lowering the limit spawns a task that acquires `reduce_by` permits and parks them in
`held_permits`. It guards against a concurrent *raise* with
`if limit.load() > target_limit { … }`, but not against a second *lower*. Going 4 → 3 → 2
in quick succession spawns two tasks, targeting 3 and 2; the flag is already 2, so
neither task's guard trips, and both park their permits — 3 held against a semaphore of 4,
leaving 1 usable slot where 2 was requested.

Self-corrects on the next `set_concurrent_jobs` that raises the limit (it drains
`held_permits` first), and the window requires two mode changes inside the time it takes
to acquire a permit — i.e. while a long encode holds one. Low impact, but the
lock-free-atomics-plus-spawned-task design is the reason it is hard to reason about.

**Fix:**

1. Serialize the whole adjustment under the existing `held_permits` mutex instead of an
   atomic plus a detached task: take the lock, compute the delta against `held.len()`, and
   acquire/release inside it.
2. Or give each reduction a monotonically increasing generation number and have the task
   bail when `generation != current`.
   Option 1 is preferred — it removes the concurrency rather than sequencing it.
3. Test: drive 4 → 3 → 2 with a permit held, then assert `semaphore.available_permits() +
   in_flight == 2`.

---

### [TD-26] Jobs list over-fetches unrendered columns and duplicates the VMAF lookup

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: list select uses NULL metadata + the `es` join alone for VMAF (job_id is UNIQUE).

**Files:**
- `src/db/jobs.rs:631-642,728-742` — `get_jobs_filtered` selects `input_metadata_json` and joins `encode_stats` *and* a correlated VMAF subquery.
- `web/src/components/JobManager.tsx:433-445` — 5s visible poll plus SSE-triggered refetches.

**Severity:** TD

**Problem:**

Every table fetch selects the full `input_metadata_json` blob per row, which the table
never renders (only the detail modal uses it, via a separate endpoint), and resolves
the VMAF score twice per row (`LEFT JOIN es` plus a correlated `SELECT vmaf_score`).
The search path adds leading-`%` `LIKE`s with two `EXISTS … LIKE` subqueries — all
unindexable. Bounded (`limit.clamp(1,200)`) but executed on the 5s poll and every
SSE-triggered refetch, so large libraries pay it constantly during scans.

**Fix:**

1. Drop `input_metadata_json` from the list select (detail endpoint already serves it).
2. Keep one VMAF source (the join) and delete the correlated subquery.
3. Longer term: FTS5 or a trigram index for the search path; at minimum keep the
   200-row clamp and the fetch-sequence guard, which already bound the damage.

---

### [TD-27] Session expiry compares RFC 3339 text with `CURRENT_TIMESTAMP`, so sessions outlive `expires_at` by up to a day

**Files:**
- `src/db/system.rs:202–216` — `create_session` binds a `DateTime<Utc>`. sqlx-sqlite 0.8.6 stores it as `to_rfc3339_opts(AutoSi)` text, e.g. `2026-12-11T00:00:01.5+00:00` (`sqlx-sqlite-0.8.6/src/types/chrono.rs:64–71`).
- `src/db/system.rs:218–227` — `get_session` checks `expires_at > CURRENT_TIMESTAMP`, which yields text like `2026-12-11 00:39:40`.
- `src/db/system.rs:27–40` — both cleanup queries use `expires_at <= CURRENT_TIMESTAMP`.

**Severity:** TD

**Validation:** At 00:39 UTC, `sqlite3 :memory: "select CURRENT_TIMESTAMP, '2026-12-11T00:00:01.5+00:00' > CURRENT_TIMESTAMP, '2026-12-11T00:00:01.5+00:00' <= CURRENT_TIMESTAMP"` printed `2026-12-11 00:39:40|1|0`. The expired session is still accepted, and cleanup keeps it.

**Problem:**

The two values are compared as text. On the expiry date, character 10 is `T` (0x54) in the stored value but a space (0x20) in `CURRENT_TIMESTAMP`, so the stored value always compares greater. A session that expired at 00:00:01 UTC keeps authenticating until the date rolls over, up to about 24 h past its 30-day lifetime. The startup and maintenance cleanups (`main.rs:667`, `:864`) don't remove it either. The window is small, but authentication expiry should be exact.

**Fix:**

1. Bind the current time instead of using `CURRENT_TIMESTAMP`, so both sides use sqlx's format and the `idx_sessions_expires_at` index still applies:
   ```rust
   sqlx::query_as::<_, Session>("SELECT * FROM sessions WHERE token = ? AND expires_at > ?")
       .bind(&token_hash)
       .bind(Utc::now())
   ```
   Do the same in `cleanup_sessions` and `cleanup_expired_sessions` (`expires_at <= ?`). Every row was written by sqlx in the same `+00:00` form, so no migration is needed.
2. Test: create a session with `expires_at = Utc::now() - 1 s` and assert that `get_session` returns `None` and `cleanup_expired_sessions` removes it.

---

### [TD-28] The notification-URL validator kept its own `is_private_ip`, without the P2-32 IPv4-mapped fix

**Files:**
- `src/server/mod.rs:1255–1273` — the `is_private_ip` copy used by `validate_notification_url` (`:1202–1253`). Its IPv6 branch never calls `to_ipv4_mapped()`.
- `src/notifications.rs:1115–1140` — the delivery-time copy that P2-32 fixed.

**Severity:** TD

**Validation:** Code read. `Ipv6Addr::is_loopback` matches only `::1`, and neither `is_unique_local` nor `is_unicast_link_local` matches `::ffff:0:0/96`.

**Problem:**

Step 3 of the P2-32 fix asked for every other consumer to be audited, and this copy was missed. With `allow_local_notifications = false`, a target such as `http://[::ffff:127.0.0.1]:8080/hook`, or a host whose AAAA record is a mapped private address, passes validation on add. Every delivery then fails in `resolve_allowed_ip` with "no public IP address found". The saved target never delivers, though there is no SSRF, because delivery uses the fixed copy. Two SSRF classifiers drifting apart is how the next gap appears.

**Fix:**

1. Make `notifications::is_private_ip` `pub(crate)`, delete the `server/mod.rs` copy, and call the shared function from `validate_notification_url`.
2. Test: with `allow_local = false`, `validate_notification_url("http://[::ffff:127.0.0.1]/", false)` and `validate_notification_url("http://[::ffff:169.254.169.254]/", false)` both return `Err`.

---

### [TD-29] Security headers are missing from 401 and 429 responses

**Files:**
- `src/server/mod.rs` — `app_router` layer order: `security_headers_middleware` runs inside auth and rate limiting

**Severity:** TD

**Problem:**

Requests refused by the auth middleware (401) or the rate limiter (429) never reach the security-headers layer, so they carry no CSP, frame or HSTS headers. Pages, assets and API answers carry them, so browsers still learn HSTS.

**Fix:**

1. Move `security_headers_middleware` outside auth and rate limiting in the layer stack; test a 401 and a 429 for the headers.

---

### [TD-30] Notification target ids change on every save

**Files:**
- `src/db/config.rs` — targets are re-inserted on each projection

**Severity:** TD

**Problem:**

Each config save deletes and re-inserts the notification targets, so their ids change. Nothing depends on stable ids today, but any future per-target history or UI state keyed by id would break.

**Fix:**

1. Upsert by a stable key instead of delete-and-insert, or document ids as ephemeral.

---

## Reliability Gaps

---

### [RG-1] No encode resume after crash or restart

**Status: RESOLVED**

---

### [RG-2] AMD VAAPI/AMF hardware paths unvalidated

**Status: RESOLVED** (Added unit test coverage for command generation)

---

### [RG-3] Daily summary scheduling can miss a day, suppress retries, and duplicate after restart

**Status: RESOLVED**

---

### [RG-4] Library health scans still probe archived jobs

**Status: RESOLVED**

---

### [RG-5] Library health scan endpoint allows overlapping full-library runs

**Status: RESOLVED**
**Status: REGRESSED — see P2-24** (atomic flag plumbed but never read by the handler)
**Status: RESOLVED — re-fixed via P2-24** (handler now gates on the atomic with compare_exchange)

---

### [RG-6] Cancelled backup downloads leave full SQLite snapshots behind in the temp directory

**Status: RESOLVED**

---

### [RG-7] Performance bottleneck: Non-indexed date filters in stats queries

**Status: RESOLVED**

---

### [RG-8] Silent unwrap_or_default() on serde_json in MCP server

**Status: RESOLVED**

---

### [RG-9] Update archive is buffered entirely into memory before disk write

**Status: RESOLVED**

**Files:**
- `src/update.rs:241–256` — `stage_update_asset` calls `.bytes().await?` on the reqwest response and only then writes to disk.
- `src/update.rs:571–576` — `create_update_staging_dir` creates the directory but has no cleanup path on failure.

**Severity:** RG

**Problem:**

```rust
let bytes = client.get(&asset.url).send().await?.error_for_status()?.bytes().await?;
```

The full update archive lives in RAM before any verification or filesystem write. Today's payloads are 80–120 MB; nothing prevents future releases from being larger. On low-memory containers (Docker on a Pi 4, 1 GB RAM) the buffered download can OOM the process. Combined with the lack of staging cleanup on failure, each failed retry leaves another archive's worth of data in `temp_dir/update-*/`.

**Fix:**

1. Stream the download to disk, hashing on the fly:
   ```rust
   let mut response = client.get(&asset.url).send().await?.error_for_status()?;
   let mut file = tokio::fs::File::create(&archive_path).await?;
   let mut hasher = Sha256::new();
   while let Some(chunk) = response.chunk().await? {
       hasher.update(&chunk);
       tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
   }
   let actual_sha = format!("{:x}", hasher.finalize());
   if !actual_sha.eq_ignore_ascii_case(&asset.sha256) {
       tokio::fs::remove_file(&archive_path).await.ok();
       return Err(anyhow!("downloaded asset hash mismatch ..."));
   }
   ```
2. Wrap the staging dir in an RAII cleanup struct (mirror `SnapshotCleanup` in `src/server/system.rs:424–441`) so any error path between `create_update_staging_dir` and `Ok(StagedUpdate)` removes the directory.
3. Add a streaming test that fakes a 50 MB body via the same local listener pattern used in `notifications.rs` tests and asserts the staged file matches the source byte-for-byte and SHA-256.

---

### [RG-10] IPv4-Mapped IPv6 Addresses Bypass/Lockout in LAN and Trusted Proxy Checks

**Status: RESOLVED in 0.3.4-rc.2.** IPv4-mapped IPv6 addresses are normalized
before LAN classification, trusted-proxy comparison, forwarded-client
resolution, and rate-limit keying.

**Files:**
- `src/server/middleware.rs:468–473` — `is_lan_ip` matches on IPv4/IPv6 branches directly.
- `src/server/middleware.rs:449–466` — `is_trusted_peer` checks loopback and private lists directly.

**Severity:** RG

**Problem:**

On dual-stack systems connected to local or trusted clients, peer/proxy IPs are represented as IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`). In `is_lan_ip` and `is_trusted_peer`, matching branches for `IpAddr::V6` only look for loopback (`::1`), link-local, or unique local addresses and do not normalize mapped addresses. Consequently, connections from `::ffff:127.0.0.1` or `::ffff:192.168.1.1` fail to be recognized as LAN/trusted, locking operators out of the setup wizard or metrics scrapers under dual-stack configurations.

```rust
fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}
```

**Fix:**

1. In `src/server/middleware.rs`, update `is_lan_ip` to normalize IPv4-mapped IPv6 addresses to IPv4 using `to_ipv4_mapped()` before doing the classifications:
   ```rust
   fn is_lan_ip(ip: IpAddr) -> bool {
       match ip {
           IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
           IpAddr::V6(v6) => {
               if let Some(v4) = v6.to_ipv4_mapped() {
                   return is_lan_ip(IpAddr::V4(v4));
               }
               v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
           }
       }
   }
   ```
2. Mirror the same normalization in `is_trusted_peer`, normalizing both the checked `ip` and the configured `trusted_proxies` so mapped and standard forms compare cleanly:
   ```rust
   fn is_trusted_peer(ip: IpAddr, trusted_proxies: &[IpAddr]) -> bool {
       let normalized_ip = match ip {
           IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
           _ => ip,
       };

       let is_loopback = match normalized_ip {
           IpAddr::V4(v4) => v4.is_loopback(),
           IpAddr::V6(v6) => v6.is_loopback(),
       };
       if is_loopback {
           return true;
       }

       if trusted_proxies.is_empty() {
           match normalized_ip {
               IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
               IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
           }
       } else {
           trusted_proxies.iter().any(|&proxy| {
               let normalized_proxy = match proxy {
                   IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(proxy),
                   _ => proxy,
               };
               normalized_ip == normalized_proxy
           })
       }
   }
   ```
3. Add a unit test verifying `::ffff:127.0.0.1` and other mapped IPs are correctly classified in loopback/LAN/trusted functions.

---

### [RG-11] Self-test 'Write Temp' failure leaves the temp directory behind

**Status: RESOLVED** — the Write-Temp error path now calls `cleanup_temp_dir(&temp_dir)` before returning (`src/system/selftest.rs:72`), matching every other stage's failure path.

**Files:**
- `src/system/selftest.rs:46–78` — the 'Write Temp' stage `create_dir_all`s the temp dir, then on a write failure returns early without calling `cleanup_temp_dir`.

**Severity:** RG

**Problem:**

`run_selftest` creates `temp_dir` via `tokio::fs::create_dir_all(&temp_dir)` and then writes the fixture. If `create_dir_all` succeeds but `tokio::fs::write(&input_path, …)` fails (disk full, permissions, interrupted), the function returns the failure response immediately:

```rust
Err(e) => {
    stages.push(/* Write Temp failed */);
    return SelftestResponse { success: false, stages, error: Some(/* ... */) };
    // ← no cleanup_temp_dir(&temp_dir) call
}
```

Every other stage's failure path (Analyze/Plan/Execute) calls `cleanup_temp_dir` before returning; only the Write-Temp path skips it, orphaning the freshly created `alchemist-selftest-<uuid>` directory in the system temp dir. Each failed self-test under a persistently-failing condition leaves another empty dir behind. Mirrors the leftover-temp-artifact class already tracked in RG-6/RG-9.

**Fix:**

1. Call `cleanup_temp_dir(&temp_dir)` on the Write-Temp failure path before returning (it already no-ops when the path doesn't exist):
   ```rust
   Err(e) => {
       stages.push(/* ... */);
       let _ = cleanup_temp_dir(&temp_dir).await;
       return SelftestResponse { success: false, stages, error: Some(/* ... */) };
   }
   ```
2. Alternatively, refactor the pipeline body into a `Result`-returning inner async block and run a single trailing `cleanup_temp_dir` on every exit path. The single-cleanup form removes the per-arm duplication that caused the omission in the first place.

---

### [RG-12] Native mac app: shared URLSession cookie jar fights the manually managed session token

**Status: RESOLVED** — `AlchemistAPIClient` now builds a dedicated ephemeral session
(`httpShouldSetCookies = false`, `httpCookieAcceptPolicy = .never`) by default instead of
`URLSession.shared`; the injectable `session:` parameter is retained. Login still reads
`Set-Cookie` off the response.

**Files:**
- `native/mac/Sources/AlchemistMacCore/API/AlchemistAPIClient.swift:94–98` — uses `URLSession.shared`
- `native/mac/Sources/AlchemistMacCore/API/AlchemistAPIClient.swift:460–464` — sets the `Cookie` header manually

**Severity:** RG

**Problem:**

`URLSession.shared` has `httpShouldSetCookies = true` and a persistent cookie jar, so the backend's `Set-Cookie: alchemist_session=...` is stored and auto-attached by the session — and per URLSession documentation, cookie storage can override a manually set `Cookie` header. After logout/`clearSessionToken` or login as a different user, the jar can still inject the old cookie; which credential wins (jar cookie vs. manual cookie vs. `Bearer` header) is undefined from the app's perspective. Works today mostly by luck; violates the deterministic-behavior design rule.

**Fix:**

1. In `init`, build a dedicated session: `let config = URLSessionConfiguration.ephemeral; config.httpShouldSetCookies = false; config.httpCookieAcceptPolicy = .never; self.session = URLSession(configuration: config)` (keep the injectable `session:` parameter for checks).
2. Cookie extraction from the login response keeps working — `Set-Cookie` is still present on the response even when not stored.

---

### [RG-13] Native mac app: status-change handler for the focused job is an empty placeholder — open inspector goes stale

**Status: RESOLVED** — the empty `if` block in `JobState.handleStatusChange` is gone;
`AppModel.handleEvent`'s `.status` case now reloads `focusedDetail` via
`tasks.run("job-detail-refresh")` when the changed job is the open one, mirroring the
`.decision`/`.log` path.

**Files:**
- `native/mac/Sources/AlchemistMacCore/State/JobState.swift:368–375` — `handleStatusChange` contains `if focusedDetail?.job.id == jobID { … }` with an empty body
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:88–94` — the `.status` event path never reloads `focusedDetail`

**Severity:** RG

**Problem:**

When the job open in the inspector changes status (e.g. encoding → completed), the table row updates but `focusedDetail` keeps the stale status, encode stats, and logs; only a later `.decision`/`.log` event happens to trigger a detail reload. The dead `if` block documents the intent and does nothing.

**Fix:**

1. In `AppModel.handleEvent`'s `.status` case, mirror the `.decision`/`.log` path: if `jobs.focusedDetail?.job.id == jobID`, `tasks.run("job-detail-refresh") { await self.jobs.loadDetails(...) }`.
2. Delete the empty `if` block in `handleStatusChange` (keep the row update).

---

### [RG-14] Windows release smoke can fail after all assertions pass because `server.log` is still locked during temp-dir cleanup

**Status: RESOLVED** — `release_smoke.py` now uses an explicit temp-root lifecycle
(`mkdtemp` + `try/finally`) instead of `TemporaryDirectory` cleanup, writes logs outside
the auto-deleted temp root, and retries cleanup on Windows `PermissionError`s before
downgrading cleanup failure to a warning. Local validation:
`python3 scripts/release_smoke.py --binary ./target/debug/alchemist --expected-version 0.3.4-rc.2`
passed end to end on 2026-06-13.

**Files:**
- `scripts/release_smoke.py:75–83` — `stop()` terminates the server and waits, but the harness has no Windows-specific retry/release logic for the inherited log handle.
- `scripts/release_smoke.py:101–142` — the smoke runs two server launches inside one `TemporaryDirectory`, reuses `server.log`, and relies on context-manager cleanup to succeed after the final stop.

**Severity:** RG

**Validation:** Remote release evidence. Confirmed in GitHub Release run `27072707398`,
job `79905069761` (`smoke / native-windows`) on 2026-06-06.

**Problem:**

The latest published RC proves this path is still flaky. GitHub Actions release run `27072707398` (job `79905069761`, June 6, 2026) completed the native Windows version check, server boot, setup, and `alchemist selftest`, then failed only when Python tried to delete `server.log` from the temp directory:

```text
PermissionError: [WinError 32] The process cannot access the file because it is being used by another process: '...\\server.log'
```

That means the release gate can fail even when the artifact itself passes the smoke. The current `ignore_cleanup_errors=True` mitigation is demonstrably insufficient on the hosted Windows runner, so release promotion remains fragile.

**Fix:**

1. Stop relying on `TemporaryDirectory` cleanup for the Windows path. Create the temp root with `tempfile.mkdtemp()`, wrap the whole flow in `try/finally`, and perform explicit `shutil.rmtree(...)` cleanup after all assertions.
2. In the `finally` block, add a short retry loop on Windows (`PermissionError` with 50–250 ms backoff for a few seconds) before giving up on deletion. Cleanup failure after a successful smoke should log a warning, not fail the release.
3. Keep `server.log` outside the temp root, or rotate to a per-launch log file and close/flush it before teardown, so the temp-root delete is not coupled to Windows file-handle timing.
4. Add a regression step in CI that exercises the exact Windows smoke path after `stop(process)` and asserts the harness exits `0` even when log cleanup needs retries.

---

### [RG-15] Convert tool polls the conversion-status endpoint every 2 s forever — it never stops once the job reaches a terminal state

**Status: RESOLVED (2026-06-22).** The status-poll effect is now keyed on `status?.status`
and returns early once the state is terminal (`completed`/`failed`/`cancelled`); repeated
poll errors surface a warning toast instead of being silently swallowed.

**Files:**
- `web/src/components/ConversionTool.tsx:183–191` — the status-poll `useEffect` is keyed only on `conversionJobId`; the interval is cleared on id change/unmount but never when `status.status` becomes terminal.

**Severity:** RG

**Problem:**

```ts
useEffect(() => {
    if (!conversionJobId) return;
    const id = window.setInterval(() => {
        void apiJson<JobStatusResponse>(`/api/conversion/jobs/${conversionJobId}`)
            .then(setStatus).catch(() => undefined);
    }, 2000);
    return () => window.clearInterval(id);
}, [conversionJobId]);
```

Once a conversion job id is set, the component hits `/api/conversion/jobs/{id}` every 2 s for as long as the Convert page stays mounted — including after the job is `completed`, `failed`, or `cancelled`, when there is nothing left to learn. A user who converts a file and leaves the tab open generates an indefinite 0.5 req/s stream against the API (and each request runs a DB read). Errors are swallowed (`.catch(() => undefined)`), so a backend hiccup is invisible too. Not data loss, but needless sustained load that scales with idle Convert tabs.

**Fix:**

1. Stop polling when the status is terminal. Track terminal states and clear/skip:
   ```ts
   useEffect(() => {
       if (!conversionJobId) return;
       const terminal = new Set(["completed", "failed", "cancelled"]);
       if (status && terminal.has(status.status)) return;
       const id = window.setInterval(/* …poll… */, 2000);
       return () => window.clearInterval(id);
   }, [conversionJobId, status?.status]);
   ```
2. Optionally back the live status off the existing SSE stream instead of a fixed 2 s poll, matching how the Jobs page reconciles state.
3. Surface repeated poll failures (e.g. after N consecutive errors) instead of silently swallowing them.

---

### [RG-16] Dashboard one-shot fetches go stale: Queue ETA, weekly stats, and engine banner never refresh

**Status: RESOLVED.** New `web/src/lib/engineStatusStore.ts` mirrors
`statsStore.ts`'s singleton-polling pattern for `/api/engine/status` — one
shared 5s (15s hidden) poll now serves both `HeaderActions` and the Dashboard
banner via `useEngineStatus()`, so they can no longer disagree. The store
also self-accelerates to a 1s interval whenever status is `"draining"`,
which subsumed and replaced `HeaderActions`' own local fast-poll effect (see
RG-18). `applyEngineActionStatus()` lets a Start/Stop action push its result
to every subscriber immediately rather than waiting for the next tick.
`weekStats` (a 7-day rolling aggregate) is deliberately left as a one-shot
fetch per the fix's own scope — it doesn't meaningfully change tick to tick,
so polling it would be pure waste. Queue ETA now refreshes on every other
jobs-poll tick (~10s).

**Files:**
- `web/src/components/Dashboard.tsx:215–238` — `fetchWeekStats`/`fetchQueueEta` run once on mount; the Queue ETA panel keeps its initial estimate until reload.
- `web/src/components/Dashboard.tsx:196–198, 258–267` — engine status fetched once for the paused banner while `HeaderActions.tsx:130–132` polls it every 5 s — two islands can disagree about the same engine.

**Severity:** RG

**Problem:**

The dashboard is the landing page for long-running sessions. After a queue drains (or the user starts the engine from the header), "About X left" and "ENGINE PAUSED" remain on screen indefinitely. The infrastructure to fix this already exists — `web/src/lib/statsStore.ts` is a shared visibility-aware polling singleton used by Dashboard/HeaderActions for stat cards — but ETA and engine status bypass it.

**Fix:**

1. Extend the `statsStore` singleton pattern with an engine-status slice (or a second tiny store) that HeaderActions writes to after every poll/action and the dashboard banner reads; one fetch per 5 s serves both.
2. Refresh `queue-eta` alongside the existing jobs poll (`Dashboard.tsx:200–207`) at a lower cadence (e.g. every other tick or 15 s), keeping the non-critical error swallowing.

---

### [RG-17] Convert status poll has no backoff or stop on persistent failure

**Status: RESOLVED.** The poll now stops after 5 consecutive errors instead
of looping forever, and `ConversionTool` renders an inline "Lost contact with
this conversion" banner with a Retry button (resets the error count and
restarts polling) rather than silently going quiet after the one-time toast
at error #3.

**Files:**
- `web/src/components/ConversionTool.tsx:243–265` — the 2 s interval keeps firing as long as the status is non-terminal; consecutive errors only toast once at three strikes.

**Severity:** RG

**Problem:**

RG-15's fix correctly stops polling on terminal states, but if the job id becomes permanently invalid (server restart cleared the row, retention expiry deleted it) the effect polls a guaranteed-404 every 2 s forever, surfacing one warning toast at error #3 and then silently looping. An idle background tab thus generates load proportional to how long the page stays open.

**Fix:**

1. Track consecutive errors; stop the interval after N (e.g. 5) and render an inline "Lost contact with this conversion" state with a Retry button.
2. Optionally switch to exponential intervals (2s → 4s → 8s capped at 30s) instead of stopping outright.

---

### [RG-18] Drain fast-poll fires unhandled rejections and ignores cancellation

**Status: RESOLVED**, twice over. First fixed in place (try/catch + a
`cancelled` guard mirroring the sibling `load`/`pollStatus` effects). Then,
as part of RG-16's engine-status consolidation, the entire local fast-poll
effect was deleted — the shared `engineStatusStore` now self-accelerates its
own polling to 1s while draining, so there's no longer a second poll loop in
`HeaderActions` to leak a rejection or outlive its intent.

**Files:**
- `web/src/components/HeaderActions.tsx:82–86` — `refreshEngineStatus` throws on any non-OK response.
- `web/src/components/HeaderActions.tsx:140–149` — the 1 s draining poll invokes it via `void refreshEngineStatus()` with no catch and no `cancelled` flag.

**Severity:** RG

**Problem:**

During a drain (which by definition happens when shutting down for updates), each failed status request produces an unhandled promise rejection in the console; the interval also outlives the component's intent because the fast-poll effect lacks the `cancelled` guard its sibling effects use. Cosmetic today, but it pollutes logs during exactly the shutdown windows where diagnostics matter.

**Fix:** Mirror the `load`/`pollStatus` pattern already in the same file: wrap the fast poll body in try/catch and check a `cancelled` boolean from the effect cleanup before `setEngineStatus`.

---

### [RG-19] Free-space guardrail enumerates every mount synchronously on the async runtime

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/system/disk_space.rs` — `available_bytes_for_path`.
- `src/media/processor.rs` — `disk_guardrail_should_hold`, called from `run_loop`.

**Severity:** RG

**Problem:**

`available_bytes_for_path` calls `Disks::new_with_refreshed_list()`, which enumerates and
`statvfs`-refreshes every mounted filesystem. It is a plain synchronous function called
directly from the async `disk_guardrail_should_hold`, which `run_loop` invokes on every
iteration — at least every 5 s while idle, and before each job claim.

Fine on a laptop; on a host with a stale NFS/SMB mount, `statvfs` can block for seconds,
and it blocks the tokio worker thread driving the engine loop for that whole time.

**Fix (applied):**

The probe now runs inside `tokio::task::spawn_blocking`; a `JoinError` fails open (returns
"do not hold"), matching the guardrail's documented fail-open contract.

---

### [RG-20] Library-health issues store unbounded ffmpeg stderr

**Status: RESOLVED (2026-09-04).**

**Files:**
- `src/media/health.rs` — `categorize_health_output`.

**Severity:** RG

**Problem:**

`HealthIssueReport.raw_output` was the full trimmed stderr, persisted per health issue.
`summary` is capped at 200 characters but `raw_output` had no bound, and a badly damaged
file makes ffmpeg emit thousands of decode-error lines even under `-v error`. One corrupt
file could write megabytes into the health-issues table.

**Fix (applied):**

Capped at `MAX_RAW_OUTPUT_CHARS = 4096` with a `\n[output clipped]` marker. The marker
deliberately avoids the word "truncated", because the categorizer matches that string to
detect a truncated *media file* — using it would have misclassified every oversized error
dump as `TruncatedFile`. Regression test:
`media::health::tests::oversized_output_is_clipped_without_forcing_truncated_category`
asserts both the cap and the category.

---

### [RG-21] Config → database projection is not atomic

**Status: RESOLVED (2026-09-27).** The four `replace_*` bodies moved into
`_tx` variants taking the caller's transaction (existing pool-based
functions are thin wrappers), and `project_config_to_db` now goes through
`Db::replace_config_projection`, which commits watch dirs, notification
targets, schedule windows, file settings, and the theme preference in one
transaction. Test `config_projection_is_atomic_across_tables` drops
`schedule_windows` mid-projection and asserts the watch-dir write rolls
back.

**Files:**
- `src/settings.rs` — `project_config_to_db`.
- `src/db/config.rs` — `replace_watch_dirs`, `replace_notification_targets`, `replace_schedule_windows`, `replace_file_settings_projection`.

**Severity:** RG

**Problem:**

```rust
db.replace_watch_dirs(...).await?;
db.replace_notification_targets(...).await?;
db.replace_schedule_windows(...).await?;
db.replace_file_settings_projection(...).await?;
```

Four independent `replace_*` calls, each its own transaction, with `?` between them. A
failure on the second leaves watch dirs replaced from the new config while notification
targets, schedule windows and file settings still reflect the old one — and the caller
reports an error, so the operator has no reason to expect a partial write.

Impact is bounded: the TOML file remains the declared source of truth (`source_of_truth:
"toml"`), and the next successful save or the next `load_and_project` on startup repairs
the projection. But between those points, the scheduler and watcher read a DB state that
matches neither the old nor the new config.

**Not fixed here deliberately.** The fix needs all four `replace_*` functions to take a
`&mut Transaction` instead of borrowing the pool, which changes signatures across
`src/db/config.rs` and every other caller. That is the config write path — the highest
data-safety-risk surface in the app — and it deserves its own change with its own
verification rather than being folded into an audit sweep.

**Fix:**

1. Add `replace_*_tx(&mut Transaction<'_, Sqlite>, …)` variants holding the current
   bodies; keep the existing pool-based functions as thin wrappers that open a transaction
   and delegate, so no other caller changes.
2. Rewrite `project_config_to_db` to open one transaction, call the four `_tx` variants
   and the `active_theme_id` preference write inside it, and commit once.
3. Test: inject a failure in the third call (e.g. drop `schedule_windows`) and assert the
   watch-dir table is unchanged afterwards.

---

### [RG-22] Timed-out ffprobe processes are never reaped

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: `kill_on_drop(true)` on the ffprobe command.

**Files:**
- `src/media/analyzer.rs:31-52` — `run_ffprobe` wraps `Command::output()` in a 30s timeout with no `kill_on_drop(true)`.

**Severity:** RG

**Problem:**

When the timeout fires, the `Err(_)` arm returns while the hung `ffprobe` child is
still alive: dropping the `output()` future does not kill the child without
`kill_on_drop(true)`, and the `Child` handle is dropped un-awaited, leaking a
zombie/process entry per hang. On a slow/stuck NAS mount this accumulates processes
and FDs exactly when the system is already struggling, and every leaked child holds
its input file handle open.

**Fix:**

1. Build the command with `.kill_on_drop(true)` before `.output()` so a timeout (or
   any early drop) terminates the child.
2. Test: run a hanging stub `ffprobe` (e.g. `sleep`-masquerading script earlier on
   `PATH`), assert `run_ffprobe` errors *and* no child survives past the timeout.

---

### [RG-23] One bad watch directory fails the entire watcher refresh

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: per-directory errors collected; watchable dirs installed; combined error names bad paths. Test covers partial refresh.

**Files:**
- `src/system/watcher.rs:280-288` — `watch()` returns `Err` on the first unwatched dir.
- `src/server/mod.rs:960-973` — `refresh_file_watcher` only logs the error.

**Severity:** RG

**Problem:**

If any single directory in a refresh cannot be watched (deleted path, lost mount,
permissions), `watch()` aborts the loop with `Err` — and since `*inner` is only
assigned on success, the *previous* watch set keeps running unchanged. The operator
gets one log line while the watcher silently keeps watching removed directories and
never picks up the legitimate ones from the same refresh.

**Fix:**

1. Collect per-directory errors, install the watcher for every watchable dir, and
   return a combined error naming the failed paths so the UI/log can surface them.
2. Test: refresh with one missing dir + one good dir — good dir watched, error names
   the missing one.

---

### [RG-24] An unreachable Radarr/Sonarr stalls planning of every file by up to 20 s per service, boot analysis included

**Files:**
- `src/integrations.rs:85–124` — `titles()` caches only successes. Any failure returns `None`, and the next file fetches again.
- `src/integrations.rs:18`, `:66–71` — a 20 s total timeout, a new client per call, and no connect timeout.
- `src/integrations.rs:86–93`, `:139–145` — the cache lock is released during the fetch, so concurrent planners all fetch at once.
- `src/media/planner.rs:173–181` — the lookup runs for every plan when `keep_original_language` is on. The analyzer never fills `metadata.original_language` (`analyzer.rs:542`, `:1422`), so in practice it runs for every file.
- `src/media/processor.rs:495`, `:606` — the boot analysis pass plans every pending job, and the claim loop waits for that pass to finish.

**Severity:** RG

**Validation:** Code inspection. `reqwest-0.13.4/src/async_impl/client.rs:1438–1447` confirms that `ClientBuilder::timeout` covers the whole request, from connect until the body is finished.

**Problem:**

The integrations are meant to be best effort, but the cost of a failure is paid once per file. Suppose Radarr's host doesn't answer: a powered-off VM on another subnet, an offline Tailscale peer, or a firewall that silently drops packets. Each lookup waits the full 20 s. If Sonarr is also configured and unreachable, it then waits another 20 s. Because failures aren't cached, the next file repeats both waits.

With `keep_original_language = true`, the boot analysis of 1,000 queued files therefore takes about 5.5 to 11 hours, and the engine starts no encodes until it ends. When Radarr is up but slow on a large library, concurrent planners each download the whole `/api/v3/movie` list at the same time. Each failure also logs a warning for every file.

**Fix:**

1. Cache failures for about 60 s per (kind, url): store `CacheEntry { fetched, titles: None }` and return `None` straight away while it is fresh. Include `connection.url` in the cache key, so that changing the URL takes effect immediately.
2. Fetch once per service at a time: hold a per-kind `tokio::sync::Mutex` across the fetch, so concurrent callers wait for the one request in flight instead of starting their own.
3. Build one shared `reqwest::Client` in a `OnceLock`, with `connect_timeout(Duration::from_secs(3))` alongside the total timeout.
4. Test: point the connection at a TCP listener that accepts connections and never responds. A second `original_language_for` call inside the failure TTL must return immediately.

---

### [RG-25] One valueless cookie on the same host makes the session cookie invisible

**Files:**
- `src/server/middleware.rs:467–478` — `get_cookie_value` uses `iter.next()?` for the value, so one cookie pair without `=` makes the whole function return `None`.
- Callers: `middleware.rs:197–199` (API auth) and `src/server/auth.rs:124` (logout).

**Severity:** RG

**Validation:** Scratch crate with a verbatim copy of the function. `Cookie: dismissed; alchemist_session=abc123` returns `None`; the same two pairs in the opposite order return `Some("abc123")`.

**Problem:**

Browsers scope cookies by host, not by port. On a homelab box that serves several apps on different ports, any of those apps can set a nameless cookie (`document.cookie = "dismissed"`). The browser then sends a bare `dismissed` pair, usually ahead of `alchemist_session`, because older cookies are listed first. The parser stops at that pair without looking further, so every API call returns 401 and `apiFetch` sends the user back to `/login`. Login succeeds and sets the cookie, but the next call is 401 again: a loop with no diagnostic. The trigger is rare, but it locks the user out completely.

**Fix:**

1. Skip malformed pairs instead of returning:
   ```rust
   for part in cookie_header.split(';') {
       let Some((key, value)) = part.trim().split_once('=') else { continue };
       if key.trim() == name {
           return Some(value.trim().to_string());
       }
   }
   None
   ```
2. Unit tests: a valueless pair before and after the session cookie, and an empty pair (`a=b;;alchemist_session=x`).

---

### [RG-26] A config save writes `config.toml` before the database projection, so a projection failure can block the next start

**Files:**
- `src/server/settings.rs` — `save_config_or_response` / `save_config_and_project` write the file, then project to SQLite

**Severity:** RG

**Problem:**

Settings saves write `config.toml` first and project it into the database second. When the projection fails (as ntfy and email targets did before 1.0.0-rc.1), the file already holds the new config, and startup projects the same file and fails the same way, so Alchemist will not start until the file is fixed by hand. The ntfy/email cause is fixed; the ordering is not.

**Fix:**

1. Project into the database inside a transaction first, then write the file, and roll back the transaction if the write fails; or validate the projection before writing.
2. Test: inject a projection error and assert `config.toml` is unchanged and the server still starts.

---

### [RG-27] Intermittent React hydration error (#418) on the Jobs page

**Files:**
- `web/src/pages/jobs.astro`, `web/src/components/JobManager.tsx` — server-rendered markup vs. first client render

**Severity:** RG

**Problem:**

React error #418 (hydration mismatch) appears now and then when the Jobs page loads (seen once in ten runs of one e2e test during the 1.0 P2 work). The page recovers, but the mismatch means something in the first render differs between server and client (likely a time- or locale-dependent value).

**Fix:**

1. Reproduce with the dev build (full error text), find the differing node, and render that value only after mount.

---

## UX Gaps

---

### [UX-1] Queued jobs show no position or estimated wait time

**Status: RESOLVED**

---

### [UX-2] No way to add a single file to the queue via the UI

**Status: RESOLVED**

---

### [UX-3] Workers-blocked reason not surfaced for queued jobs

**Status: RESOLVED**

---

### [UX-4] Job detail modal can jump back to an older job after out-of-order fetches

**Status: RESOLVED**

---

### [UX-5] Theme first-paint script lives in `<body>`, not `<head>`, so the cached profile still flashes briefly

**Status: RESOLVED** — the `<script is:inline>` was moved into `<head>` (before `<ClientRouter />`) so the cached profile is applied before the browser's first paint.

**Files:**
- `web/src/layouts/Layout.astro:25–53` — `<script is:inline>` placed at the end of `<body>` after `<slot />`, `ToastRegion`, `AuthGuard`, `ThemeBootstrap`.

**Severity:** UX

**Problem:**

0.3.2-rc.3 added a localStorage-backed first-paint script so cross-page navigation doesn't snap back to Helios Orange. The script does the right thing, but it's placed at the *end* of `<body>`:

```astro
<body>
    <slot />
    <ToastRegion client:load />
    <AuthGuard client:load />
    <ThemeBootstrap client:load />
    <script is:inline>
        function initTheme() {
            try {
                const cached = localStorage.getItem("theme");
                document.documentElement.setAttribute("data-color-profile", cached || "helios-orange");
            } catch { ... }
        }
        initTheme();
        document.addEventListener("astro:after-swap", initTheme);
    </script>
</body>
```

The browser parses `<html>` (no `data-color-profile`) → `<head>` → starts `<body>` rendering → only **after** all the body content is parsed does the inline script run. Between those steps the page paints with the CSS default (Helios Orange). On a heavy island like `JobManager`, the visible flash lasts long enough to be the exact UX regression the fix targeted.

The `astro:after-swap` re-run does prevent a *second* flash on ClientRouter navigation, but the initial cold paint remains affected.

The standard dark-mode-flash mitigation is to place the inline script in `<head>` before any `<body>` content. Astro supports this directly.

**Fix:**

1. Move the `<script is:inline>` from the end of `<body>` to inside `<head>` (after `<title>`, before `<ClientRouter />`):
   ```astro
   <head>
       <meta charset="UTF-8" />
       <meta name="description" content="Alchemist Media Transcoder" />
       <meta name="viewport" content="width=device-width" />
       <meta name="generator" content={Astro.generator} />
       <title>{title}</title>
       <script is:inline>
           function initTheme() { /* unchanged */ }
           initTheme();
           document.addEventListener("astro:after-swap", initTheme);
       </script>
       <ClientRouter />
   </head>
   ```
2. Confirm with the Playwright `e2e/dashboard-ui.spec.ts` mock setup that the data attribute is present before the body renders — a simple `await expect(page.locator("html")).toHaveAttribute("data-color-profile", "aurora-violet")` immediately after navigation, with `localStorage.theme = "aurora-violet"` pre-set, will catch a regression.
3. Optional: pre-render `data-color-profile` server-side from a signed cookie so the very first authenticated visit also avoids the flash. Larger scope — track separately.

---

### [UX-6] Native mac app: ⌘Space "Start Queue" shortcut belongs to Spotlight — it can never fire

**Status: RESOLVED** — Start/Pause Queue are rebound to ⌘⌥S / ⌘⌥P, off the
Spotlight-owned ⌘Space / ⌘⇧Space.

**Files:**
- `native/mac/Sources/AlchemistMac/AlchemistMac.swift:91–99` — `.keyboardShortcut(.space, modifiers: [.command])` and `[.command, .shift]`

**Severity:** UX

**Problem:**

⌘Space is reserved system-wide by Spotlight (and ⌘⇧Space is commonly bound too); macOS swallows it before the app sees it. The menu items work by click only, and the displayed shortcut is a lie.

**Fix:**

1. Rebind Start/Pause Queue to free combos, e.g. `.keyboardShortcut("s", modifiers: [.command, .option])` for Start and `.keyboardShortcut("p", modifiers: [.command, .option])` for Pause.

---

### [UX-7] Native mac app: cancelled jobs notify "Encode failed"; notifications miss jobs outside the loaded page

**Status: RESOLVED** — `postStatusNotification` gives `cancelled` its own "Encode
cancelled" copy (distinct from `failed`) and falls back to "Job #\(id)" when the job
isn't in the loaded page, so notifications are no longer filter-dependent.

**Files:**
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:295–305` — `postStatusNotification`

**Severity:** UX

**Problem:**

`"cancelled"` (a user action) posts the title "Encode failed" — alarming and wrong. And the `jobs.jobs.first(where:)` guard means any job not in the currently loaded 50-row page produces no notification at all, so completion notifications are filter-dependent.

**Fix:**

1. Give `cancelled` its own copy ("Encode cancelled") or skip notifying for user-initiated cancels.
2. When the job isn't in the loaded page, fetch its name (`fetchJobDetails`) or fall back to "Job #\(id)" instead of dropping the notification.

---

### [UX-8] Setup library preview failures are swallowed, so invalid folders look accepted until the final submit fails

**Status: RESOLVED** — preview failures are now kept in setup state, shown inline on the
Library step, and treated as validation failures before the wizard can leave the Library
step or complete setup. Review also shows explicit preview-state messaging instead of a
silent `--`. Covered by the same new Playwright cases that validate the setup
completion gate.

**Files:**
- `web/src/components/setup/LibraryStep.tsx:53–79` — `fetchPreview()` throws a detailed error, but the debounce effect immediately drops it with `.catch(() => undefined)`.
- `web/src/components/SetupWizard.tsx:213–220` — Review shows previewed-media count as `--`, but there is no inline explanation and the user can continue.

**Severity:** UX

**Validation:** Code inspection. Current setup E2E does not inject a failing
`/api/fs/preview` response for this path.

**Problem:**

The Library step does perform a server-side preview, but when that preview fails the user sees no feedback at all:

```ts
const handle = window.setTimeout(() => {
    void fetchPreview().catch(() => undefined);
}, 350);
```

So a mistyped or unreadable folder can sit in the selected list looking valid, the Review step just shows `Previewed media files: --`, and the first explicit error may not appear until `POST /api/setup/complete` rejects the config. This makes the setup flow feel arbitrary, especially for Docker/NAS users already struggling with path semantics.

**Fix:**

1. Keep the preview failure in component state and render it inline under the directory list, next to the existing `directoriesError`.
2. Treat "preview failed" as a step-level warning or validation failure for Next/Complete until the user fixes or removes the offending path.
3. In Review, replace the bare `--` with an explicit warning such as "Preview failed; verify server path access" so the missing preview is legible.
4. Add an e2e test where `/api/fs/preview` returns a path-access error and assert the Library step surfaces that message without waiting for final submit.

---

### [UX-9] "Save View" uses a native `window.prompt`, bypassing the app's dialog system — no validation, no styling, blockable by the browser

**Status: RESOLVED (2026-06-22).** Replaced with a themed, focus-trapped `SaveViewDialog`
(modeled on `EnqueuePathDialog`): Esc/Enter handling, inline required + duplicate-name
validation, and consistent styling. No native `window.prompt` remains.

**Files:**
- `web/src/components/JobManager.tsx:750–758` — the Save View button calls `window.prompt("View name")`.

**Severity:** UX

**Problem:**

Every other interactive flow in the app uses the in-app primitives — `ConfirmDialog`, portal modals, and toasts (the Jobs page alone wires up `ConfirmDialog`, `EnqueuePathDialog`, and a shortcuts modal). Saving a job view is the one exception: it pops a native `window.prompt`. That dialog ignores the Helios theme, can be suppressed entirely by the browser ("prevent this page from creating additional dialogs"), offers no inline validation (empty/duplicate names are only caught after the fact by a toast in `saveCurrentView`), and is jarring next to the rest of the polished UI. On the convert/jobs surface this is the only place a user meets a raw browser dialog.

**Fix:**

1. Replace `window.prompt` with a small in-app input dialog (reuse the `EnqueuePathDialog` pattern or a generic prompt modal) bound to component state, with the existing trim/duplicate validation shown inline before submit.
2. Keep the keyboard affordances the rest of the app has (Esc to cancel, Enter to confirm, focus trap) for consistency.
3. Optional: prevent saving a view whose (tab, sort, search) signature already matches an existing saved view, surfacing it inline rather than creating a duplicate.

---

### [UX-10] Mobile dashboard still shows the secondary Total Processed stat card

**Status: RESOLVED (2026-08-08)**

**Files:**
- `web/src/components/Dashboard.tsx:327–332` — all four stat cards render in the mobile two-column grid; `Total Processed` has no mobile visibility rule.
- `web-e2e/tests/dashboard-ui.spec.ts:88–113` — the mobile-priority test requires `Total Processed` to be hidden at 390px wide.

**Severity:** UX

**Validation:** The focused dashboard test and full `just check-web` gate pass;
the latter is 98/98 on 2026-08-08.

**Problem:**

The dashboard’s mobile contract prioritizes active work, but the fourth summary card remains visible. On a 390px viewport this consumes space needed by the active-job surface and directly contradicts the existing regression test. This is a real product behavior failure, not merely a stale selector.

**Resolution:** `Total Processed` is wrapped in `hidden md:block`, preserving
the desktop summary while the existing 390px regression test proves it is
absent on mobile.

---

### [UX-11] No `prefers-reduced-motion` support anywhere in the frontend

**Status: RESOLVED.** `global.css` gained a
`@media (prefers-reduced-motion: reduce)` block collapsing animation/
transition durations to near-zero and forcing `scroll-behavior: auto`
(covers Tailwind's `animate-pulse` skeletons too, with no per-instance
changes needed). Every island root that uses framer-motion (directly or via
descendants) is now wrapped in `<MotionConfig reducedMotion="user">`: the
`withErrorBoundary` HOC wraps it once for the 8 islands that go through it
(Dashboard, JobManager, ConversionTool, LogViewer, LibraryIntelligence,
SettingsPanel, SavingsOverview, StatsCharts), plus direct wraps in
`HeaderActions`, `ToastRegion`, `SystemStatus`, and `SetupWizard` (which
covers all its step descendants). `OfflineBanner`/`AuthGuard`/`ThemeBootstrap`
were checked and use no framer-motion, so were left alone.

**Files:**
- `web/src/styles/global.css` — 548 lines, zero `prefers-reduced-motion` rules; `body { scroll-behavior: smooth }` is unconditional (line 473).
- 13 components import framer-motion (`Modal`, `ToastRegion`, `JobsTable`, all setup steps) with no `MotionConfig reducedMotion="user"` or `useReducedMotion` gating.
- Tailwind `animate-pulse` used on loading skeletons throughout.

**Severity:** UX

**Problem:**

Users with the OS reduce-motion setting still get every zoom/slide/parallax animation, animated smooth scrolling, and pulsing elements. This is a WCAG 2.3.3 (Animation from Interactions) gap and a common accessibility-audit finding for self-hosted software.

**Fix:**

1. Wrap hydrated React roots (or the Layout's island tree) in `<MotionConfig reducedMotion="user">` from framer-motion — one line per entry point disables transform/layout animations while keeping opacity.
2. Add to global.css:
   ```css
   @media (prefers-reduced-motion: reduce) {
       html { scroll-behavior: auto; }
       *, *::before, *::after { animation-duration: 0.01ms !important; transition-duration: 0.01ms !important; }
   }
   ```

---

### [UX-12] Mobile sidebar drawer leaks its scroll lock across view transitions and lacks Escape/focus semantics

**Status: RESOLVED.** `initSidebar` (which already re-runs on
`astro:after-swap`) now unconditionally resets `document.body.style.overflow`
on every run, so a drawer left open can't survive into the next page as an
unscrollable body. Escape now closes the drawer (listener added on open,
removed on close), opening it focuses the first nav link, and nav anchors
get `aria-current="page"` when active.

**Files:**
- `web/src/components/Sidebar.astro:111–121` — `openSidebar()` sets `document.body.style.overflow = "hidden"`; nothing resets it on navigation.
- `web/src/components/Sidebar.astro:102–131` — `initSidebar` re-binds on `astro:after-swap` but never restores overflow, traps focus, or handles Escape; active links lack `aria-current="page"`.

**Severity:** UX

**Problem:**

On mobile, opening the drawer then tapping a nav link triggers an Astro view-transition swap that rebuilds the DOM — the new page renders with `body.overflow` still `hidden`, leaving the app unscrollable until a reload. The drawer also can't be dismissed with Escape (hardware keyboards on tablets) and doesn't move focus, so screen-reader users get no announcement when it opens.

**Fix:**

1. In the existing script, add `document.addEventListener("astro:before-swap", closeSidebar)` (or unconditionally reset `document.body.style.overflow = ""` inside the `after-swap` handler).
2. On open: focus the first nav link; add a keydown listener mapping Escape → `closeSidebar()`.
3. Render `aria-current={isActive ? "page" : undefined}` on nav anchors.

---

### [UX-13] Jobs counters and pagination present current-page data as queue-wide truth

**Status: RESOLVED**, via the fix's honest-labeling path rather than wiring
in real counts: `/api/jobs/table` has no total-count field, and the global
`/api/stats` totals aren't scoped to the current tab/filter, so reusing them
here would trade one kind of misleading number for another. The header strip
now reads "N active on this page" etc. with a tooltip spelling out the
scope, the `50` limit is a single `JOBS_PAGE_LIMIT` constant shared by the
fetch and the footer text, and the empty-last-page Next-button edge case is
called out in a comment at the constant's definition.

**Files:**
- `web/src/components/JobManager.tsx:615–617, 708–721` — active/failed/completed header counts are computed from the ≤50 loaded rows but displayed as if global ("N active").
- `web/src/components/JobManager.tsx:897` — "Showing N jobs (Limit 50)" hardcodes the limit that also lives in `fetchJobs`.
- `web/src/components/JobManager.tsx:909` — Next enables at exactly 50 rows even when page 2 is empty.

**Severity:** UX

**Problem:**

With a 400-job queue filtered to Completed, the strip reads "0 active / 12 failed / 50 completed" — numbers that contradict the dashboard on the same screen. Operators triaging failures by these counts draw wrong conclusions. The off-by-one Next button yields a blank page.

**Fix:**

1. Either label honestly ("on this page") or fetch real counts — the backend already returns totals for stats endpoints; a single lightweight `/api/stats/summary`-style call refreshed with the poll keeps them truthful.
2. Extract the limit into one constant shared by `fetchJobs` and the footer text.
3. Track `total_count` from the API response if available, else keep the `jobs.length < LIMIT` heuristic but accept the empty-last-page edge case explicitly in a comment.

---

### [UX-14] SSE status patch leaves the row in the wrong tab until refetch

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: SSE status handler drops rows via a tab-membership predicate (ref-kept, no reconnect).

**Files:**
- `web/src/components/jobs/useJobSSE.ts:35-41,72-74,87` — `status` events `map` over the current page.
- `web/src/components/jobs/JobsTable.tsx:257,266,275` — row actions already reflect the new status.

**Severity:** UX

**Problem:**

A `status` event patches the row in place without checking the tab filter, so e.g. a
`queued`-tab row that flips to `encoding` stays visible there — while its context menu
already offers new-status actions. The 300ms throttled `fetchJobs` corrects it, but in
the interim the tab contradicts itself.

**Fix:**

1. In the SSE status handler, drop rows whose new status no longer matches the active
   tab filter (same predicate the fetch uses), or trigger an immediate silent refetch
   on tab-membership change instead of waiting for the throttle.

---

### [UX-15] Cancel reports success when it cancelled nothing

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: batch cancel toasts the real count; single cancel on ineligible jobs is 409.

**Files:**
- `src/server/jobs.rs:242-284` — `request_job_cancel` returns `Ok(false)` for ineligible states.
- `src/server/jobs.rs:429-486,546-552` — both cancel handlers map any `Ok(_)` to success.
- `web/src/components/JobManager.tsx:847-861` — batch Cancel toasts success unconditionally and is never disabled.

**Severity:** UX

**Problem:**

Cancelling completed/failed selections returns 200 with `count: 0` and a success
toast. The operator believes something was cancelled; nothing was.

**Fix:**

1. Return the actually-cancelled count from the backend and have the frontend toast
   `"Cancelled N job(s)"` — or `"Nothing to cancel"` when 0 — instead of unconditional
   success. Consider disabling batch Cancel when no selected job is cancellable,
   mirroring Restart/Delete.

---

### [UX-16] Search misses output paths, IDs, and statuses

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: search covers output_path (indexed), status, and numeric id; test extended.

**Files:**
- `src/db/jobs.rs:664-704` — search `WHERE` only covers `input_path` plus decision/failure text.
- `web/src/components/jobs/types.ts:30-45`, `JobsToolbar.tsx:102,173` — "Search files or explanations…".

**Severity:** UX

**Problem:**

`Job.output_path`, the numeric job ID, `status`, and encoder are never matched, so
pasting an output filename from the detail view or a job ID yields "No jobs found"
despite the promise of the placeholder.

**Fix:**

1. Extend the search predicate to `output_path LIKE` (indexed), exact numeric ID
   match when the term parses as an integer, and `status LIKE`.
2. E2E: search by output filename and by ID both land on the row.

---

### [UX-17] Mutations strand the pager on a now-empty page

**Status: RESOLVED (2026-09-28).** Fixed 2026-09-28: empty page steps back; enqueue jumps to page 1.

**Files:**
- `web/src/components/JobManager.tsx:688-704,626-653,907-920` — post-mutation `fetchJobs()` with no page clamp.
- `src/server/jobs.rs:318-322` — backend only does `page.max(1)` with no total count.

**Severity:** UX

**Problem:**

Enqueue, batch restart/delete, and clear-completed refetch on the current page. A
user on page 2 whose page empties sees "Showing 0 jobs" with Next disabled and must
page back manually; a fresh enqueue on page N is invisible because new rows land on
page 1.

**Fix:**

1. After a mutation, if the page comes back empty and `page > 1`, step back one page
   and refetch (bounded loop, terminates at page 1); after enqueue, jump to page 1.

---

### [UX-18] The Logs page never notices its session ended; it shows "Reconnecting…" forever

**Files:**
- `web/src/components/LogViewer.tsx:157–171` — `onerror` closes the EventSource and reconnects with backoff (capped at 30 s), showing "Log stream unavailable. Reconnecting…".
- `web/src/components/HardwareSettings.tsx:72–79` — that EventSource has no `onerror` at all.
- `web/src/lib/api.ts:174–185` — the 401 → `/login?next=` redirect exists only inside `apiFetch`, and `EventSource` never goes through it.

**Severity:** UX

**Validation:** Code inspection. `EventSource` exposes no HTTP status, so a 401 surfaces only as `onerror`. The Jobs page recovers only because its 5 s visible poll (`JobManager.tsx:410–423`) calls `apiFetch`. The Logs page makes no periodic `apiFetch` call: `fetchHistory` runs only on mount and on `lagged`.

**Problem:**

Suppose the session ends while the Logs page is open, through logout in another tab, a revoked session, the 30-day expiry, or `--reset-auth`. Every reconnect to `/api/events` returns `401`. LogViewer treats that like a network blip and retries about every 30 s indefinitely. The banner says the stream is reconnecting, but it never can, and the user is never sent to `/login`. The page looks alive but receives nothing until it is reloaded by hand.

**Fix:**

1. In `LogViewer`'s `onerror`, before scheduling the reconnect, make one cheap authenticated call through `apiFetch` (for example `GET /api/engine/status`). On a 401, `apiFetch` already redirects to `/login?next=…`; on any other failure, keep the current backoff.
2. Give `HardwareSettings`' EventSource the same `onerror`, plus a reconnect, so it doesn't silently close for good after a non-200 reconnect.
3. Better: move all three consumers (`useJobSSE`, `LogViewer`, `HardwareSettings`) onto one shared `lib/eventStream.ts` that owns the backoff, the 401 probe and listener cleanup.

---

### [UX-19] Closing a dialog stacked on job details removes `inert` from the page behind both

**Files:**
- `web/src/components/ui/Modal.tsx` — each open dialog toggles one shared `inert` attribute on the page

**Severity:** UX

**Problem:**

With job details open, opening and closing a confirm dialog (Cancel job, then Keep running) clears `inert` on the page while the details dialog is still open, so screen readers can reach the content behind it. Tab trapping and the backdrop still work. The attribute is set and cleared per dialog without counting how many are open.

**Fix:**

1. Keep a count (or stack) of open modals and clear `inert` only when the last one closes.
2. e2e: open details, open and close a confirm dialog, assert the page is still `inert`.

---

### [UX-20] Batch actions, clear-completed and enqueue refresh the view captured when they started

**Files:**
- `web/src/components/JobManager.tsx` — post-action refreshes other than the row-menu path fixed in 1.0.0-rc.1

**Severity:** UX

**Problem:**

The row-menu actions now refresh the current view after they return. Batch actions, clear-completed and enqueue still call the fetch captured when the action started; the user can't change tab while those requests run, but a late search debounce or the empty-page step-back could still swap in the old view's rows until the next poll. Not reproduced.

**Fix:**

1. Route those refreshes through `latestFetchJobsRef` like the row actions.

---

### [UX-21] Status islands sometimes fail hydration (React error #418)

**Status:** Resolved on `fix/hydration-store-race`.

**Files:**
- `web/src/lib/engineStatusStore.ts`, `web/src/lib/statsStore.ts` — `useEngineStatus` and `useSharedStats` seeded `useState` from the shared module snapshot.
- `web/src/lib/pollingStore.ts` — the unused `usePollingSnapshot` had the same pattern.

**Severity:** UX

**Validation:** Found by the 1.0.0-rc.2 smoke browser check: a headless Chromium session logged `Minified React error #418` (HTML or text mismatch) on `/` and `/jobs`, intermittently. Same code since at least 0.3.5. Measured with a script that logs in and loads `/`, `/jobs`, `/stats`, `/`, `/jobs` per round:
- Published rc.2 binary: 6 errors in 20 page loads; 0 in 20 when every `/api` response was delayed 1.5 s, so the mismatch needs data to arrive before hydration.
- Same debug server, master frontend: 12 errors in 30 loads; with the fix: 0 in 30, twice.

**Problem:**

Astro prerenders each island with the stores' initial snapshot (engine status `null`, so the header reads "Paused"). The sidebar's `SystemStatus`, `HeaderActions`, `Dashboard` and `JobManager` hydrate one by one and share the stores. When an island that hydrated first has already fetched engine status or stats, the next island's first client render starts from the filled snapshot, which no longer matches its server HTML. React throws #418, discards that island's server HTML and renders it again on the client. Nothing breaks, but the page logs an error and the island repaints.

**Fix:**

1. Both hooks use `useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot)`, with the initial snapshot as the server snapshot: hydration renders what the HTML was built from, then React moves to the live snapshot.
2. Removed the unused `usePollingSnapshot`.

---

## Feature Gaps

---

### [FG-4] Intelligence page content not actionable

**Status: RESOLVED**

---

### [FG-5] Duplicate intelligence misses same-title files when the container or extension differs

**Status: RESOLVED**

---

### [FG-6] Native mac app: remote connection mode is half-wired — picker does nothing, local paths sent to remote servers

**Status: RESOLVED** — remote mode is fully wired. `AppModel.setConnectionMode` stops the
bundled daemon and reconnects when switching to remote, and restarts it when switching
back. `ConnectionState.isRemote` guards `enqueueFiles`/`addWatchFolders` (clear error
instead of sending Mac-local paths), and `SettingsView`/`ConvertView` disable local-path
import + drop-to-enqueue in remote mode while keeping upload-based Convert.

**Files:**
- `native/mac/Sources/AlchemistMacCore/Views/Settings/SettingsView.swift` — Mode picker only sets `connectionMode`
- `native/mac/Sources/AlchemistMacCore/AppModel.swift:193–219` — `enqueueFiles`/`addWatchFolders` send Mac-local paths
- `native/mac/Sources/AlchemistMacCore/Views/Convert/ConvertView.swift` — drag-drop and pickers likewise

**Severity:** FG

**Problem:**

The README scopes remote mode as "later", but the UI already exposes the picker and it changes nothing (the bundled daemon keeps running; base-URL edits work regardless of mode). In remote mode, Enqueue / Watch Folder / drop send Mac-local filesystem paths to a server that can't see them — guaranteed confusing failures. Only Convert (upload) is remote-safe.

**Fix:**

1. Until remote mode is real: hide the Mode picker or mark Remote as disabled/experimental.
2. When wiring it: switching to remote should `stopBundledDaemon()` + reconnect; in remote mode disable local-path features (Enqueue Files, Watch Folder, drop-to-enqueue) and keep upload-based Convert; switching back to bundled should restart the daemon.

---

## What To Fix First

**The 2026-05-14 round (four P2s, one TD, one UX) is fully addressed.** P2-28 file_id verification, P2-29 Windows LIKE escaping, P2-30 preview single-flight + cap + path bound, P2-31 archived-job filter on reason trends, TD-11 `device_id_for` off the runtime, and UX-5 theme-flash are all resolved with regression tests; `just check-rust` and the full lib suite (247 tests) pass.

**The 2026-05-15 sweep (one P2, one TD):**

1. **[P2-32] Notification SSRF guard misses IPv4-mapped IPv6** — **RESOLVED.** `is_private_ip` now normalizes `::ffff:a.b.c.d` via `to_ipv4_mapped()` so mapped internal addresses can no longer slip past `build_safe_client`.
2. **[TD-12] Dead `_unused_ensure_public_endpoint`** — **RESOLVED.** The ~36-line dead function was deleted.

**The entire 2026-05-15 sweep is now closed.** `just check-rust` and the full lib suite (248 tests) pass.

**The 2026-05-19 sweep (one P2, one RG):**

1. **[P2-33] Rate Limiting DOS via Reverse Proxy IP in Login Handler** — **RESOLVED.** Login and global rate limiting now use the same trusted-proxy-aware resolved client IP.
2. **[RG-10] IPv4-Mapped IPv6 Addresses Bypass/Lockout in LAN and Trusted Proxy Checks** — **RESOLVED.** IPv4-mapped IPv6 addresses are normalized across client resolution, LAN checks, proxy checks, and limiter keys.

**The entire 2026-05-19 sweep is now closed in 0.3.4-rc.2.**

**The 2026-05-29 sweep (review of the system self-test branch — two P2, one RG): all three RESOLVED and shipped in 0.3.3.**

1. **[P2-34] Batch delete/restart half-applies then returns 409** — **RESOLVED.** Handler de-dupes ids and pre-checks eligibility (`get_jobs_by_ids`) before any mutation, so the batch is rejected atomically instead of half-committing; resume-session purge runs on the deduped set; DB-layer guards block active/archived rows. Test `test_batch_mutation_safety_predicates` added.
2. **[P2-35] `/api/system/selftest` un-gated subprocess + per-call migrations** — **RESOLVED.** Single-flighted on a new `selftest_in_progress` atomic (`429 SELFTEST_BUSY` when busy) with an RAII guard; pipeline extracted to `src/system/selftest.rs` and exposed as the `alchemist selftest` CLI.
3. **[RG-11] Self-test 'Write Temp' failure leaks the temp directory** — **RESOLVED.** The Write-Temp error path now calls `cleanup_temp_dir` before returning.

**Carried into 0.3.3 as known-open and resolved in 0.3.4-rc.2:**

1. **[P2-33] Rate Limiting DOS via Reverse Proxy IP in Login Handler** — **RESOLVED.** Trusted proxy forwarding now produces per-client login limiter keys without accepting spoofed headers from untrusted peers.
2. **[RG-10] IPv4-Mapped IPv6 Addresses Bypass/Lockout in LAN and Trusted Proxy Checks** — **RESOLVED.** `::ffff:a.b.c.d` is normalized before all relevant classification and keying.

*Note: the stricter `400` on unknown `/api/jobs/table?status=` tokens (introduced in the same branch) was reviewed and deliberately **not** logged — it matches the convention P1-11's fix established for invalid status filters, and the current frontend only sends valid `JobState`s.*

**The 2026-06-11 sweep (native mac app, `native/mac` — two P1, five P2, two RG, two UX, one TD, one FG): all RESOLVED.**

The entire native-mac sweep is closed. `just mac-check` (the `AlchemistMacChecks`
harness — including the new `sseParserSplitsFramesFromRawBytes` and
`bundledModeUsesPrivatePort` checks — then `swift build`) passes.

1. **[P1-12] SSE framing** — **RESOLVED.** Byte→line framing moved into
   `AlchemistSSEParser`; `streamEvents` iterates raw bytes, yields a synthetic
   `.connected` marker, and maps 401→`.unauthorized`.
2. **[P1-13] Undrained daemon pipes** — **RESOLVED.** stdout/stderr stream to
   `daemon.log`; `recentLogLines()` surfaced in SystemView.
3. **[P2-37] + [TD-13]** — **RESOLVED.** One `bootstrap()` with a readiness poll; keychain
   token dropped only on real `.unauthorized`.
4. **[P2-36] + [P2-40]** — **RESOLVED.** Quit-time daemon termination, crash
   `terminationHandler`, private port 41737, `/api/ready` adopt/readiness probe.
5. **[P2-38] + [P2-39]** — **RESOLVED.** Honest reconnect state machine (stops on 401,
   real backoff) and tab/sort/page `.onChange` refetch.
6. **[RG-12], [RG-13], [UX-6], [UX-7], [FG-6]** — **RESOLVED.** Cookie-free session, live
   inspector refresh, ⌘⌥S/P shortcuts, cancelled-notification copy, and fully wired
   remote mode.

*Deferred follow-up (not blocking): strict daemon version-matching on adopt needs an
auth-free version field on `/api/ready`; until then the private port 41737 carries the
anti-collision weight.*

**Current release gate status, 2026-06-13:** local `just release-verify` passes with the
installed toolchain (`~/.bun/bin/bun`, `/usr/local/share/dotnet/dotnet`,
`/opt/homebrew/bin/{just,gh,ffmpeg,ffprobe,actionlint}`). `docs` is cleared outright; the
remaining `web` `esbuild` advisories are temporarily ignored in `run_bun_audit.py`
because the current compatible Astro/Vite line still pins `esbuild ^0.27.x` and the
broader build-chain migration is deferred.

**The 2026-06-13 readiness sweep (one P2, one RG, one UX): all RESOLVED in the current
worktree.**

1. **[P2-41] Setup wizard hardware wait can deadlock** — **RESOLVED.** Setup now polls
   `/api/system/hardware` directly and the pending hardware path is covered by Playwright.
2. **[RG-14] Windows release smoke cleanup is still flaky** — **RESOLVED.** The smoke
   harness no longer depends on context-manager temp cleanup and local smoke passes end to
   end after the rewrite.
3. **[UX-8] Library preview errors are swallowed** — **RESOLVED.** Preview failures are
   shown inline and block progression until fixed.

**The 2026-06-22 sweep (frontend audit + live VideoToolbox failure log — one P1, one P2,
one RG, one UX): all RESOLVED.**

1. **[P1-14] VideoToolbox probe/runtime mismatch + unsupported `-q:v` + Transient retry** —
   **RESOLVED.** Probe is now hardware-only (matches the real command), a one-time CPU
   fallback recovers encoder-open failures, and `map_failure` reclassifies them as
   `EncoderUnavailable` (not Transient). New tests cover the probe, the CPU fallback plan,
   and the classifier.
2. **[P2-42] Convert uploads aborted at 30 s by `apiFetch`** — **RESOLVED.** Per-call
   `timeoutMs` on `apiFetch`; `ConversionTool` uploads via XHR with no timeout + progress.
3. **[RG-15] Convert status polls every 2 s forever** — **RESOLVED.** Poll stops on
   terminal status; persistent errors surface a toast.
4. **[UX-9] Save View uses `window.prompt`** — **RESOLVED.** Replaced with `SaveViewDialog`.

**Beyond the four findings, this round also delivered the user's error-handling and logging
overhaul (not previously tracked as audit entries):**

- **Central error-code catalog + docs links.** Every `Explanation` and `AlchemistError`
  now carries a stable code and a `docs_url` (`{base}/errors#<code>`), surfaced in API
  problem+json (`code`/`docs_url`), `ApiError`, and a "Learn more" link in the job-detail
  failure panel. New docs page `docs/docs/errors.md` documents every code.
- **Logging:** daily-rotating file via `tracing-appender` (`runtime::log_dir()`), per-job
  `info_span!("job", job_id)` so logs are traceable end-to-end, a secret-redaction pass on
  the log store (`src/redact.rs`, applied in `db.add_log`), and a "Download logs" button +
  `/api/logs/download` endpoint.
- **Errors:** bounded transient retry with capped backoff in the processor (deterministic
  failures fail fast via `AlchemistError::is_retryable`), and the opaque
  "Unknown error: Transient" log replaced with a coded message.

**The three items found by the 2026-07-28 stability audit are resolved in the
0.3.5-rc.4 preparation:**

1. **[UX-10]** The secondary `Total Processed` card is hidden on mobile.
2. **[P2-43]** Setup filesystem previews are bounded, partial-result aware, and single-flight.
3. **[TD-14]** Browser contracts follow the current dialog and menu semantics.

The full web gate now passes 98/98. The complete local release gate and isolated
release-binary smoke also pass for `0.3.5-rc.4`. Stable promotion still requires
external platform and hardware qualification, published-artifact smoke checks,
and the required RC soak.

**The 2026-08-22 deep frontend sweep (four P2, three RG, three UX, five TD):**

Fix in this order:

1. **[P2-44] Save View broken on plain HTTP** — **RESOLVED.** `crypto.randomUUID()` (secure-context-only) replaced with a plain timestamp+random id; the save path now catches and surfaces failures instead of leaving the dialog silently stuck.
2. **[P2-45] Modal focus churn** — **RESOLVED.** `Modal`'s focus/inert effect is keyed on `[open, manageFocus]` instead of re-running on every parent render; `useJobDetailController` keys its effect on a derived `detailOpen` boolean instead of job identity.
3. **[P2-46] Jobs fetch race + [P2-47] selection leak** — **RESOLVED.** `JobManager.tsx` sequence-guards fetches/refreshes so a stale response can't overwrite newer state or clear a newer spinner; row selection clears whenever the query shape changes, and the checkbox is keyboard-operable (`onClick` captures the shift modifier, `onChange` toggles) with `aria-label`s added for screen readers.
4. **[RG-16..18]** staleness/polling gaps — **RESOLVED** in the 2026-08-25 sweep below.
5. **[UX-11..13], [TD-15..19]** — **RESOLVED** (TD-17 partially) in the 2026-08-25 sweep below.

`lucide-react` was removed this round in favor of a vendored `web/src/components/icons`
module — **reverted in the 2026-08-25 re-evaluation below.** The "bundle-delta numbers"
this entry originally pointed to in the changelog never existed; see that sweep for the
actual measured number and why it didn't justify keeping the vendored copy.

**The 2026-08-25 re-evaluation sweep (one P1, one reversed dependency decision):**

Triggered by a request to look at deployment-readiness from a fresh angle and to
re-examine the still-uncommitted lucide-react removal above before it landed.

1. **[P1-15] Unthrottled FFmpeg progress-line logging floods the `logs` table and every
   SSE subscriber** — **RESOLVED.** `orchestrator.rs` called `observer.on_log()` for
   *every* raw ffmpeg stderr line, including the ~11 machine-readable `-progress pipe:2`
   fields (`frame=`, `fps=`, `bitrate=`, `total_size=`, `out_time*=`, `dup_frames=`,
   `drop_frames=`, `speed=`, `progress=`) emitted on every ~0.5s tick — each one a
   separate `INSERT INTO logs` plus an SSE broadcast, unlike the progress-bar path
   (`on_progress`), which was already correctly throttled. A single 2-hour 1080p encode
   produced on the order of 150,000 unthrottled inserts/broadcasts; a real library
   churning through a normal workload would grow the `logs` table far faster than the
   daily retention prune could keep up, with no operator-visible signal until the DB was
   already large. Fixed by factoring the existing single-token `key=value`-no-spaces
   heuristic `FFmpegProgressState::ingest_line` already used to recognize progress
   fields out into `is_progress_fragment()`, and skipping `on_log` for any line that
   matches it. `-nostats` is already passed, so this is the only progress-format ffmpeg
   emits to stderr in this codebase; genuine diagnostic/warning/error lines are
   unaffected since they contain spaces or no `=`.
2. **lucide-react removal — reverted.** The stated rationale ("install/audit surface is
   gone") was true but never the actual cost driver: `bun audit`'s ignore list
   (`scripts/run_bun_audit.py`) has never once contained a lucide-react advisory, so
   nothing was actually flagging it. The claimed "bundle-delta numbers" cited by this
   file and the changelog were never produced anywhere in the repo. A real isolated-build
   measurement (baseline worktree at 9a4f94d9 vs. the vendored-icon working tree) put the
   true production savings at **~6.9KB gzip of JS** (~7.9KB across the full `dist/`) —
   real, but for a self-hosted app that isn't shipped over the wire repeatedly, not worth
   trading for a 666-line hand-maintained SVG file with no generator, no build-time check
   against upstream, a silently-wrong-on-typo failure mode, and copied ISC-licensed path
   data that was never added to `LICENSES.md`. All 74 vendored icons were independently
   verified byte-identical to upstream lucide-react 1.27.0 before the revert, so nothing
   was lost by reverting other than the module itself. `lucide-react` is restored as a
   direct dependency; the four P2-44..47 fixes above are unaffected and remain in place.
   The `web/src/vendor/{eventemitter3,prop-types,react-transition-group,tiny-invariant}`
   files were checked as part of this sweep and are clean-room reimplementations with no
   copied code or license headers, not third-party source — no `LICENSES.md` entry is
   needed for them.

**Later the same day: the remaining 2026-08-22 backlog — [RG-16..18], [UX-11..13],
[TD-15..19] — all resolved** (TD-17 partially; see its own entry above for what was
deferred and why). See each finding's own **Status** line above for implementation
detail; summary: `web/src/lib/format.ts` and `web/src/lib/engineStatusStore.ts` are new
shared modules (byte/duration/relative-time formatting, and a `statsStore`-pattern
singleton for `/api/engine/status`); `SettingsPanel`'s 11 tabs are `React.lazy` +
`Suspense`; `MotionConfig reducedMotion="user"` now wraps every framer-motion-using
island; the 8 light-background theme profiles got contrast-verified `--status-*`
overrides instead of inheriting Helios' dark-tuned colors.

Verification: `cargo test` (full suite), `cargo clippy --all-targets --all-features -- -D
warnings -D clippy::unwrap_used -D clippy::expect_used`, `just check` (fmt, clippy,
frontend typecheck+build, native mac check) all pass. `just test-e2e` — the full
Playwright suite, 43/43 — passes against the changed frontend (its browser binary needed
a fresh `playwright install`; the first run's 43/43 *failures* were that missing binary,
not a regression, confirmed by rerunning after installing it and getting 43/43 passes).
A manual in-browser pass was attempted for the parts e2e covers less directly (reduced
motion, the context-menu clamp, the light-theme status colors) but the sandboxed
Playwright-MCP browser required a `sudo`-gated Chrome install this session couldn't
complete non-interactively — code-level verification (contrast math, chunk-split output,
line-level diffs) stands in for it here.

---

**The 2026-09-04 sweep (three P1, six P2, one RG, four TD resolved; two documented open).**

This round deliberately targeted the subsystems earlier sweeps had never covered —
`processor.rs`, `scheduler.rs`, `watcher.rs`, `mcp.rs`, `health.rs`, `disk_space.rs`,
`telemetry.rs`, `metrics.rs`, `webhooks.rs`, `settings.rs`, `db/events.rs` had zero
mentions in this file — plus a re-read of the orchestrator and the batch DB layer. That is
where all of the new findings came from; the frontend and auth/middleware paths were
re-swept and produced only [TD-23].

**Fix these first, in this order:**

1. **[P1-15] Auto-analysis pass never terminates.** Highest impact by a distance: one
   unreadable file in the library leaves the engine claim loop permanently blocked, so
   *nothing* encodes until the process is restarted — and it recurs on the next restart
   because the file is still there.
2. **[P1-16] Scheduler pause is unrecoverable.** Reachable by a normal settings action
   (disabling the last off-peak window), and the UI's own Resume button cannot undo it.
3. **[P1-17] Stalled FFmpeg reported as cancelled.** Silently mislabels the failure mode
   operators most need to see, and suppresses the retry.
4. **[P2-48] Unbounded `IN (...)` binds**, then **[P2-51] inline telemetry**, then the
   rest of the P2s.

Still open and deliberately deferred, each with a fix recipe in its own entry:
**[RG-21]** config→DB projection atomicity (needs a transaction-threading change through
`src/db/config.rs`; the config write path deserves its own change and verification) and
**[TD-25]** `set_concurrent_jobs` double-reduction race (low impact, self-correcting).

Verification: `just check-rust` (fmt, clippy with `-D clippy::unwrap_used -D
clippy::expect_used`, `cargo check --all-targets`), `just test` (356 tests across the lib
and all integration suites), and `just check-web` (typecheck, production build, and the
full Playwright suite at 98/98) all exit 0.

`just check` as a whole does **not** pass on this machine, for an environment reason
unrelated to these changes: its `mac-check` leg fails with `external macro implementation
type 'SwiftUIMacros.StateMacro' could not be found; plugin for module 'SwiftUIMacros' not
found` on every `@State` in the SwiftUI sources. `xcode-select -p` points at
`/Library/Developer/CommandLineTools`, there is no full Xcode installed, and
`/Library/Developer/CommandLineTools/usr/lib/swift/host/plugins/` contains only
`libObservationMacros.dylib` and `libSwiftMacros.dylib` — the SwiftUI macro plugin ships
with Xcode, not the Command Line Tools. This sweep touched no Swift file (`git status
native/` is clean) and the same failure reproduces on the unmodified tree. The mac target
still needs to be checked on a machine with full Xcode before release.
`web-e2e` also needed `bunx playwright install chromium` first — without the browser
binary all 98 tests fail in 0 ms, which is a missing dependency, not a regression (the
same trap is recorded in the 2026-08-22 entry).

Five regression
tests were added — `analysis_failure_leaves_the_auto_analysis_selection_set`,
`no_enabled_windows_clears_an_existing_scheduler_pause`,
`batch_updates_apply_across_id_chunks`,
`restart_and_reanalyze_clear_stale_failure_explanations`, and
`oversized_output_is_clipped_without_forcing_truncated_category`. The scheduler test was
confirmed to fail against the pre-fix code before the fix was restored; the P1-15 test is
pinned against its sibling `analyze_job_only_marks_job_failed_without_decision_on_profile_lookup_failure`,
which still asserts the opposite for the transient path. P1-17 has no automated test — the
watchdog's 120 s timeout is not configurable, and making it so to test a three-line flag
change was not worth the surface.

**The 2026-12-11 1.0.0 blocker (one P1): RESOLVED.**

1. **[P1-18] 0.2.x upgrade wipes database-held settings.** Before the projection,
   startup adopts what a 0.2.x database holds into config.toml, once. With a missing
   config file it rebuilds the config from the database without writing it. A reload
   that finds config.toml missing keeps the running config. Five integration tests run
   the real startup path on the v0.2.5 fixture, and all five fail against the old
   projection-only behaviour. `cargo fmt`, clippy with
   `-D clippy::unwrap_used -D clippy::expect_used`, and the full `cargo test` pass.

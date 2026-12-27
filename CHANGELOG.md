# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- `/metrics` counts which encoder each encode attempt runs on
  (`alchemist_encoder_selections_total`, by FFmpeg encoder and backend). A job
  that falls back from the GPU to the CPU counts once for each, so hardware
  acceleration that quietly stops working shows up in Grafana.
- The job detail window warns when an encode lost chapters, such as "The source
  had 12 chapters and the output has none." The check existed before, but its
  result only went to the job log, and the window shows the first 200 log lines,
  so it was easy to miss. The counts are also in the job detail API as
  `encode_stats.source_chapter_count` and `encode_stats.output_chapter_count`.

### Fixed

- `alchemist_jobs_total` in `/metrics` reports every job status, with 0 for a
  status without jobs. A status used to drop out of the scrape when its last
  job left it, so an empty queue looked like missing data.
- JSON logs (`log_format = "json"`) carry `job_id` on the lines logged while a
  job is worked on, as the observability docs already described. Almost none of
  them had it, so filtering by `job_id` missed most of an encode.
- Masking a webhook URL at the end of a JSON log message no longer cuts off the
  rest of the line, which left JSON that log tools could not parse.
- The FFprobe cache survives a reboot or remount. It also compared the device
  number of the volume, which btrfs, ZFS, NFS, SMB and overlay file systems can
  change each time they are mounted, and then every file was probed again.
- The FFprobe cache no longer grows without end. A new probe of a file replaces
  its older rows, and rows unused for 90 days are deleted when their file no
  longer has a job.

### Security

- Secret masking in logs also covers values in JSON form (`"token":"…"`) and
  quoted values inside JSON log lines (`password=\"…\"`). Both were written
  unmasked.

## [1.0.0] - 2026-12-11

Alchemist 1.0. These are all the changes since 0.3.5, tested as
1.0.0-rc.1, 1.0.0-rc.2 and 1.0.0-rc.3.

### Highlights

- **Upgrades from 0.2.x keep every setting.** Notification targets,
  schedule windows, extra watch folders, file settings and the theme, which
  0.2.x kept only in the database, are copied into config.toml on the first
  start instead of being erased.
- **MCP for AI agents.** The running server answers the Model Context
  Protocol at `/api/mcp` with an API token: engine, queue, job, scan, savings
  and settings tools, and `alchemist_plan_file`, a dry run that shows what
  happens to every audio and subtitle track before a file is queued. Tools that
  change state (queue, cancel, retry, engine control, scans, transcode
  settings) are off unless `[mcp] allow_writes = true`.
- **No more lost subtitles in extract mode.** DVD and PGS image subtitles stay
  in the output instead of being dropped; the subtitle language filter is in
  Settings.
- **Sturdier encodes.** Hung encodes are killed, resume segments are checked
  before joining and planned over the video, encodes interrupted by a restart
  are queued again, cover art is never encoded in place of the film, and
  healthy files are no longer skipped as "video ends early" because of
  subtitle tracks.
- **Security.** Fixes from a networking audit (client IP behind proxies, LAN
  gates behind unlisted proxies, write-only secrets bound to their endpoint,
  event streams that end on logout or revocation, SMTP DNS re-resolution,
  HSTS for `https_only`), bundled SQLite 3.54.1 and rustls 0.23.48.
- **FFmpeg 8.1 in Docker** (jellyfin-ffmpeg 8.1.3-2), validated with VAAPI
  AV1 and HEVC encodes on Intel Arc.
- **Dependencies:** minimum Rust 1.100.1; sqlx 0.9, sysinfo 0.40, notify 9,
  argon2 0.6, walkdir 3, dirs 7, framer-motion 15, TypeScript 7 for the
  typecheck.

### Upgrade notes

- Upgrading from 0.2.x, the first start writes the settings 0.2.x kept
  only in the database into config.toml and keeps the previous file as
  `config.toml.before-db-settings.bak`.
- The Jellyfin plugin is discontinued. API tokens with the `jellyfin`
  access level are refused; revoke them under Settings → API Tokens.
- Behind a reverse proxy that is not listed in `system.trusted_proxies`,
  first-run setup and `/metrics` through the proxy now answer `403`. List the
  proxy's IP, set `ALCHEMIST_SETUP_TOKEN`, or connect directly.
- Outbound secrets (notification tokens and passwords, Radarr/Sonarr API keys)
  read back as `********` everywhere, including the raw config editor.
  Changing a notification or Radarr/Sonarr URL now requires re-entering its
  secret.
- With `allow_local_notifications` off, a notification host with any private
  address is refused when sending.
- `alchemist --mcp` (stdio) no longer offers engine or scan status; use the
  HTTP endpoint for live state.
- Every file is probed again once (probe cache v5). Part-done jobs whose film
  is not the first video stream restart their resume segments.
- Building from source needs Rust 1.100.1 or later.


### Changed (build)

- Minimum supported Rust version raised from 1.88 to 1.100.1 (the current
  stable), so dependencies can move to releases that need newer Rust.
- walkdir 3: library scans open each directory relative to its parent's
  handle, so a folder renamed or swapped for a symlink mid-scan can no longer
  make the scan fail or follow the link. Symlink handling is unchanged (a
  symlinked library root is followed, symlinked folders inside it are not).
- dirs 7 (its only change is Windows `preference_dir`, which Alchemist does
  not use; default config and data paths are unchanged).
- argon2 0.6. Existing password hashes keep working (a test verifies a hash
  made by 0.5), and new hashes use the same argon2id parameters.
- notify 9 for the folder watcher (Linux inotify gets rename and large
  recursive-watch fixes; the events Alchemist reacts to are unchanged).
- sysinfo 0.40 for the CPU, memory and free-space readings. Startup now
  reports an error instead of failing later on a platform sysinfo cannot read;
  the free-space check treats that case as "unknown", as it already does for
  other failures.
- sqlx 0.9. Existing databases keep working: databases whose migrations were
  recorded by sqlx 0.8 open and migrate without checksum errors. Database
  backups now pass the target path to SQLite as a bound parameter instead of
  splicing it into the statement.
- framer-motion 15 for UI animations (exiting dialogs are now `inert` while
  they animate out; layout and drag code loads on demand).
- The frontend typecheck runs on TypeScript 7 (the native compiler).
  TypeScript 6 stays installed for `astro check`, which does not support 7 yet.

### Security

- css-what, used by svgo while the web UI is built, is forced to 8.1 (from
  7.0) to pick up fixes for three selector-parsing advisories
  (GHSA-4x64-245j-54h4, GHSA-2xp8-p559-r942, GHSA-9j36-46c5-8qff). svgo 4.1
  still asks for css-what 7; its style inlining works unchanged on 8.1.
- The bundled SQLite is now 3.54.1 (libsqlite3-sys 0.39.1). Earlier versions
  could return uninitialised memory when opening a database together with a
  crafted `-wal` file of a different page size (CVE-2026-119375,
  RUSTSEC-2026-0459). Existing databases open and migrate unchanged.
- Rust dependencies updated within their semver ranges (204 crates). This
  includes rustls 0.23.48, which fixes four advisories: TLS master secrets and
  resumption PSKs exposed by `Debug` formatting, unbounded Brotli certificate
  decompression, a poisoned key-exchange record from an unauthenticated
  ServerHello, and ECH-rejection data exposure.
- Behind a proxy that adds its own `X-Forwarded-For` header line instead of
  merging into the client's (HAProxy's `option forwardfor`), the client chose
  its own IP: only the first line was read, and that line is the one the
  client sent. All lines are now read as one list and the real client is taken
  from the end of the last line, so a client can no longer get a fresh login
  rate-limit bucket per request or pass the `/metrics` and setup LAN checks by
  sending the header itself. `X-Real-IP` is ignored when it appears more than
  once.
- With the default empty `trusted_proxies`, Alchemist behind a reverse proxy
  (Traefik, Caddy or nginx in Docker, or on the same host) let the whole
  internet through the setup page and `/metrics`: forwarding headers are
  ignored, so every request appeared to come from the proxy's private
  address, which counts as LAN. Requests that carry `X-Forwarded-For`,
  `X-Real-IP` or `Forwarded` from a peer not listed in `trusted_proxies` are
  now refused by those two LAN checks (`403`, with a message naming the fix).
  Logged-in use through the proxy is unchanged. To run setup through a proxy,
  list the proxy's IP in `[system] trusted_proxies`, set
  `ALCHEMIST_SETUP_TOKEN`, or open setup directly on the LAN address. A
  warning naming the proxy's IP is logged once when this happens. Listing the
  proxy also gives each client its own login and request rate limit; until
  then all clients behind it share one. The config comment and configuration
  reference no longer claim that an empty list trusts private-range proxies,
  which has not been true since 0.3.5-rc.3.
- Outbound secrets are now write-only everywhere, not only in the
  notification target list. The raw config editor (`GET /api/settings/config`)
  returned the config file verbatim and the unmasked config, so one request
  read every webhook URL, bot token, app token, SMTP password and Radarr/Sonarr
  API key; the ntfy `access_token` and the Radarr/Sonarr `api_key` were not
  masked anywhere. All of them now read back as `********`, in the raw editor
  text (comments are dropped from the displayed text when it contains a
  secret; they were already dropped on save), the settings bundle and the
  `config_updated` event. Saving the editor text, the settings bundle or the
  setup wizard puts the stored secret back where `********` was sent. Before,
  the setup wizard after `--reset-auth` saved the mask over the real
  notification secrets.
- A stored secret is no longer sent to an endpoint chosen by the request.
  The notification test endpoint and the settings bundle restored a masked
  secret by target name and type even when the URL, host, port, topic or chat
  changed, so a caller could send a saved Gotify, webhook, ntfy or SMTP
  credential to their own server (and the bundle saved that). A masked secret
  is now only restored when the endpoint is unchanged; otherwise the request
  fails with `400 NOTIFICATION_SECRET_REQUIRED` (or
  `INTEGRATION_SECRET_REQUIRED` for a Radarr/Sonarr URL) and asks for the
  secret. A masked secret with no saved counterpart, such as a target renamed
  in the same save, is refused the same way instead of saving `********` as
  the secret.
- A failed notification test no longer echoes the secret in its error. HTTP
  errors ended in `for url (...)`, which carried a Telegram bot token or a
  whole Discord webhook URL; request URLs are now dropped from notification
  errors and the message is redacted.
- Revoking an API token or logging out now also ends an event stream
  (`/api/events`) that credential already has open. The credential was only
  checked when the stream connected, so a revoked token (for example a leaked
  read-only dashboard token) kept receiving every log, file path and progress
  event for as long as the connection lived. Logout and revocation end the
  matching streams at once; every open stream also re-checks its credential
  every 30 seconds, which catches expired sessions. A stream whose credential
  cannot be checked three times in a row (database errors) ends too. Clients
  reconnect and authenticate again, as the web UI already does.
- Email notifications now connect only to an SMTP address that passed the
  private-network check. The SMTP host was checked, but the mail library then
  looked the name up again and tried every address it got, so a host with
  one public and one internal record (for example `127.0.0.1` or
  `169.254.169.254`) passed the check on the public one and could then reach
  the internal one, with the SMTP login. The host is now looked up once, and
  with `allow_local_notifications` off it is refused if any of its addresses
  is private or local (as saving an HTTP target already did). The mail is
  sent to the first address, the one the system resolver prefers; TLS still
  checks the certificate against the host name. HTTP targets
  already connected only to a checked address; at send time they now get the
  same any-private-address rule.
- `[system] https_only = true` now sends the HSTS header it was documented to
  send (`Strict-Transport-Security: max-age=31536000`, without
  `includeSubDomains`). Nothing read the setting before, so a site served over
  HTTPS with it on got no HSTS, and a first visit or a typed `http://` address
  could be downgraded. It is still off by default: once a browser has seen the
  header over HTTPS it refuses plain HTTP to that host name for a year. A saved
  change applies from the next request. The setting does not mark the session
  cookie `Secure`; `ALCHEMIST_COOKIE_SECURE=true` still does that.

### Changed (Docker)

- The Docker image ships jellyfin-ffmpeg 8.1.3-2 (FFmpeg 8.1) instead of
  7.1.4-3, still pinned and checksum-verified. The build now fails if the
  installed `ffmpeg` or `ffprobe` does not run.

### Fixed (analysis)

- Files whose video stream ends well before the audio (truncated video,
  audio carrying on) are now skipped with `video_ends_early`. Resume segments
  planned from the container duration ended up with no video, and
  jellyfin-ffmpeg segfaulted flushing a VAAPI encoder with zero frames, so the
  job failed after every retry. A cheap tail-only ffprobe (last 2 minutes,
  widening to 10 and 30) measures the gap; gaps over 2 s skip, and a failed
  probe never skips. The probe cache schema is bumped to v3.
- Resume segments are planned over the video stream instead of the container
  duration. Matroska's duration covers every track, so a subtitle cue running
  past the last video frame stretched it, and segments planned from it could
  start after the video had ended, with no frame to encode (the crash above).
  The last segment still runs to the container end, so nothing after the video
  is dropped. A part-done job whose segments now fall differently starts them
  again instead of joining old and new ones.
- `video_ends_early` no longer skips healthy files whose subtitles outlast the
  video. The gap was measured against the container duration, which in
  Matroska covers every track, so a last subtitle cue ending more than 2 s
  after the video skipped the file (a DVD subtitle track with a 2^32 ms cue
  duration gave `gap_secs=4294959.3`). It is now measured from the last video
  packet to the end of the audio: a second tail-only ffprobe reads the audio
  from the last video packet on, which on a healthy file is only its last few
  seconds. If that probe fails, the gap is unknown and the file is not skipped.
  With `delete_source` on, a subtitle-tail file whose subtitles are dropped or
  filtered out keeps its source, because the output is shorter than the
  container. Files cut off before the duration in their header, where video
  and audio stop together, are not skipped either; they encode as far as their
  data goes (with `delete_source` on, their source is kept, for the same
  reason). The probe cache schema is bumped to v4, so
  cached gaps are measured again; jobs already skipped with `video_ends_early`
  stay skipped until they are re-analyzed or the file changes.
- Files whose first video stream is not the film, such as cover art stored as
  a still-image video track ahead of it, now encode the film. Analysis picked
  the right stream (default first, then the largest picture, never an
  attached picture), but the encode always took the first video stream
  (`0:v:0`), so the output held the cover instead of the film, and the VMAF
  check compared the encode against the cover and failed. The analyzed
  stream's position is now recorded, and the encode and VMAF both use it
  (`0:v:N`). The probe cache schema is bumped to v5, so files are probed again
  once. A part-done job whose film is not the first video stream starts its
  resume segments again instead of joining them with the old ones; other
  part-done jobs resume as before.

### Fixed

- ntfy and email notification targets can be saved again. Adding one, or
  saving settings that contain one, failed with `500 CONFIG_SAVE_FAILED`
  ("NOT NULL constraint failed: notification_targets.endpoint_url"): the
  database table still has the columns of the first notification schema,
  which require an endpoint URL and allow only `gotify`, `discord` or
  `webhook` as the type, and neither target filled them in. The config file
  had already been written by then, so the next restart refused to start
  with the same error. Both now fill the old columns with allowed values
  (the real type and settings are stored alongside, as for every other
  target, and are what Alchemist reads). Existing rows and older databases
  are unchanged; no migration is needed. Discord, Gotify, webhook and
  Telegram targets were not affected.
- VMAF checks no longer leave a log file named `-` in Alchemist's working
  directory. The libvmaf option meant to send the log to standard output wrote
  a file with that name on every run; the score is read from FFmpeg's output,
  so the option is gone.
- A failed self-update no longer leaves the engine paused. The install drained
  the engine before its backup and download; with nothing running, that drain
  became a pause within about 2 seconds, and a failed backup, download, hash
  check or helper start never undid it, so queued work stopped until someone
  pressed Resume. The install now holds the engine only while it runs and puts
  it back as it was on any failure (a pause you set yourself stays). The
  backup, download and hand-off also run on the server whatever the browser
  does, and the About dialog waits up to 15 minutes for the answer instead of
  giving up after 30 seconds while the install carried on.
- `alchemist --mcp` no longer writes its startup logs to stdout. The MCP stdio
  transport allows only protocol messages there, and the banner and startup
  lines (about 37 of them, with colour codes) came before the first reply.
  Terminal logs go to stderr in `--mcp` and `plan --json` modes, so
  `plan --json` output is clean JSON too, and the "Press Enter to exit" prompt
  after an error only appears in an interactive terminal.
- Subtitle mode `extract` no longer drops subtitle tracks it cannot turn into
  sidecar files. Image subtitles (DVD, PGS) and other codecs with no sidecar
  format were silently removed (a file with 8 DVD subtitle tracks came out
  with none); they are now kept inside the output file, and only text tracks
  (SRT, ASS, VTT) are written as sidecars. Output verification expects the kept
  tracks. An MP4 output, which cannot hold them, is skipped instead of losing
  them.
- A hung encode is now killed after its progress stands still for 10 minutes.
  The watchdog only caught FFmpeg going silent (no output for 120 s); a wedged
  VAAPI encoder kept FFmpeg printing the same progress tick, so one job sat at
  86% for five and a half days holding a worker slot.
- Files a few milliseconds longer than a whole number of resume segments (a
  600.032 s episode with 600 s segments) no longer get a final segment with no
  complete frame in it. av1_vaapi segfaulted flushing it, and the job failed
  on every retry; tails under 5 s are now folded into the previous segment.
- Re-encoded audio tracks are pinned to the source track's channel count
  (`-ac:a:N`). TrueHD/Atmos can decode as 5.1 when decoding starts mid-film, so
  the last resume segment could get a 5.1 Opus layout while the joined file's
  header said 7.1; everything after that join failed to decode, and because
  the track count and duration still matched, the source was deleted.
- Resume segments are checked before they are joined: every segment's audio
  codec, channel count, sample rate and codec header, and video codec and
  size, must match the first segment's. On a mismatch the job fails, the
  original is kept, and the segments are discarded so a retry starts clean.
- Resume segments no longer pile up. They are removed when a job is cancelled
  (queued or running) or fails without a further automatic retry, and at
  startup a background sweep removes the segments of finished, cancelled,
  failed and deleted jobs, plus `alchemist-resume-<id>` folders in the scratch
  dir that no session owns. Only folders named the way Alchemist names resume
  folders are ever deleted; queued and running jobs keep theirs.
- Discarding a resume session now deletes its segment rows too. They were
  left behind, and the next session for the same job picked them up; when the
  old plan had more segments (for example after the source was replaced by a
  shorter file), the join listed segment files that no longer existed and
  failed on every retry.
- Restarting Alchemist no longer cancels running encodes. Shutdown kills every
  FFmpeg process, and that was recorded exactly like a user pressing Cancel,
  so the jobs ended up `cancelled` and never resumed. Encodes interrupted by
  shutdown are now queued again with their resume segments kept.
- Cancelling a running encode sticks. A cancel surfaced as a transient
  failure, and the retry path put the job back in the queue a few seconds
  later.
- The `logs` table no longer fills with raw ffmpeg stderr. Banner and metadata
  lines (stream listings, `Metadata:`, `Chapters:`, `_STATISTICS_*`, svt info,
  `analyzeduration` hints) were stored one row per line for every resume
  segment, reaching millions of rows and causing slow queries and
  `database is locked` errors. Only warnings and errors are persisted now; live
  log streaming and the "Last output" shown on failures are unchanged.
- Log pruning deletes in small batches, and logs are also capped at 200,000
  rows in addition to `log_retention_days`. At startup, existing ffmpeg banner
  rows are removed in the background (safe to repeat; no schema change).
- Files whose path is not valid UTF-8 (on Linux, typically a name in an older
  encoding such as Latin-1, like `caf\xe9.mkv`) no longer go missing from the
  library without a trace. Scans and the folder watcher failed to add them
  (the library scan's log line, "Invalid input path", did not even name the
  file), and nothing showed in the UI. They now appear in the job list as skipped with
  the reason `path_not_utf8` ("File name is not valid UTF-8"), under the path
  with the unreadable bytes shown as `�`, and a note to rename the file. They
  still cannot be transcoded: job paths are stored as text, and storing such
  paths losslessly would change every place a job path is read. The file is
  never touched; restarting the entry fails because nothing exists at the path
  shown. A rescan does not add it twice or queue it.
- On the Jobs page, raising, lowering or resetting a job's priority and then
  switching tab (or changing sort, page or search) before the request
  returned no longer fills the new tab with the old tab's jobs. The refresh
  after a job action used the view from when the action started, and being
  the newest request it got past the out-of-order guard added in 0.3.5; the
  wrong rows stayed until the next 5-second refresh. It now loads the view
  showing when the action finishes.

### Changed

- The stdio MCP server (`alchemist --mcp`) no longer offers
  `alchemist_engine_status` or `alchemist_scan_status`. It runs as its own
  process, so they described that process's idle engine and scanner, not the
  server's. Use the HTTP endpoint for live engine and scan state.

### Removed

- Opt-in anonymous usage reporting is gone: the setting, the setup-wizard
  option, the preview endpoint, and all reporting code. Existing configs that
  still contain the old key keep loading; it is ignored.

### Changed (docs)

- The documentation is now rendered by Alchemist itself at `/docs/`, from the
  markdown in `docs/docs`, using the same frontend build (Docusaurus and the
  external docs site are gone). Error-code links in the UI and API (`docs_url`)
  are relative `/docs/errors#<code>` paths.

### Added

- MCP over HTTP: the running server answers the Model Context Protocol at
  `POST /api/mcp` (and `/api/v1/mcp`), so agents see the live engine, queue and
  scanner. API tokens only (`Authorization: Bearer`; the session cookie and
  cross-site `Origin`s are refused), and each tool follows the access rules of
  the REST route it stands for. Read tools: engine status, job summary, job
  list, job detail (last 50 log lines), savings, scan status, transcode
  settings, system health and the plan dry run. With `[mcp] allow_writes =
  true` (off by default, read live), full-access tokens also get tools to queue
  a file, cancel, retry or reprioritise jobs, retry all failed jobs, pause,
  resume or drain the engine, start a scan, and change transcode settings
  (partial changes merged into the saved settings; unknown fields refused).
  Write tools answer with the state after the action. There are no tools that
  delete jobs, clear history or logs, or touch tokens, notifications or
  integrations.
- MCP tool `alchemist_plan_file`: a dry run of what Alchemist would do with a
  file or folder (decision and reason, encoder, and for every audio and
  subtitle track whether it is copied, converted, written as a sidecar, burned
  in or dropped), without queueing anything. `alchemist plan` uses the same
  code and now prints the per-track outcome too; `plan --json` gains
  `audio_tracks`, `subtitle_tracks` and `filters` fields.
- Settings → Transcode now shows the subtitle language filter (`keep_subtitle_languages`)
  and the "always keep forced subtitles" switch (`keep_forced_subtitles`) when
  subtitles are copied; both were config-only. The setup wizard explains what
  each subtitle mode does to the tracks.
- `files.scratch_dir`: resume segments are written there (e.g. a local SSD)
  instead of beside the output, so a busy library hard drive only sees the
  source read and the final write.

- CPU lane: `hardware.cpu_lane_jobs` runs that many extra jobs in software
  (SVT-AV1 at `cpu_lane_preset`, default 8, and `cpu_lane_crf`, default from
  the quality profile) alongside the GPU's jobs, so an idle CPU adds
  throughput. Off by default.
- Hardware AV1/HEVC on VAAPI decodes on the GPU and keeps 10-bit sources
  10-bit; SVT-AV1 now encodes 10-bit. Resume segments are 10 minutes.

- Per-track audio for MKV output: lossless tracks (TrueHD, DTS-HD MA/HRA,
  FLAC, ALAC, PCM) are re-encoded to Opus at the same channel count (384 kbit/s
  for 5.1, 512 for 7.1); every other track is copied. Before, one decision
  based on the first track applied to all of them. `transcode.lossless_audio`
  ("opus" or "copy") controls it.
- Language rules: `stream_rules.keep_original_language` keeps the title's
  original language next to `keep_audio_languages`, using Radarr/Sonarr's
  original language. When it is unknown, every audio language is kept.
  `keep_subtitle_languages` / `keep_forced_subtitles` filter subtitles the same
  way. Untagged tracks are always kept and audio is never dropped to zero.
- `[integrations.radarr]` / `[integrations.sonarr]` (url, api_key, optional
  remote_root/local_root): original-language lookups, and a rescan request to
  the owning Radarr/Sonarr title after each finished job.
- `transcode.max_source_height`: skip sources taller than this (e.g. 1200 to
  leave 4K alone), with its own skip explanation.

### Fixed (encoding)

- An FFmpeg crash (SIGSEGV, SIGBUS, SIGILL, SIGABRT) is no longer retried on
  the same encoder. Before, a deterministic hardware-encoder segfault was
  rerun for the segment and then for each of three job attempts (six crashes
  per job). Now a hardware job gets one CPU fallback attempt where fallback is
  allowed; otherwise, or if that crashes too, the job fails at once with the
  new `encoder_crashed` explanation. Ordinary failures still retry as before.

- MP4 sources with `mov_text` subtitles failed every encode into MKV: the
  muxer rejects that codec ("Subtitle codec 94213 is not supported", exit 218),
  and with `av1_vaapi` FFmpeg then segfaulted while tearing down. These tracks
  are now converted to SRT; other subtitle codecs are still copied.
- DTS-HD MA was never recognised as lossless: the list had "dts-hd", but
  ffprobe reports codec `dts` with the "DTS-HD MA" profile, which was not
  probed. The profile is now probed (probe cache schema bumped to v2).
- An audio encoder failing to open no longer counts as the video encoder
  failing, so it no longer triggers the CPU video fallback.
- The CPU fallback plan kept the GPU upload filters and backend, so it could
  never run. It now drops them.
- Resumable encodes no longer pause at segment joins. A subtitle cue near a
  cut ran past the end of its segment, the segment then reported a longer
  duration, and the concat step left a 0.3-3.5 s gap (frozen video, silent
  audio) at those joins. The concat manifest now gives each segment its
  planned duration, and chapters come from a header-only probe of the source.
- `-global_quality` is applied to the video encoder only (VAAPI/QSV). Unqualified,
  it reached libopus, which rejects it, so every job converting lossless audio
  to Opus failed on its first segment.
- Probe commands drain their output while running. Reading it only after exit
  deadlocked once Linux shrank the pipe under load, so the startup encoder scan
  hung and Alchemist believed libopus was missing.
- A failed encoder scan is no longer cached for the life of the process.
- A failed resume segment is retried once before the job fails (seen under
  heavy GPU load).

### Fixed

- "Delete source after success" now checks the finished file before removing
  the original. The output must have a video stream, every audio track the
  plan kept, every subtitle track (for MKV output), and the source's length
  within 1 s + 0.1%. Otherwise the original is kept and the job log says why.
  Before, the only check was that the output was not empty.
- Resumable encodes no longer lose audio tracks, subtitle tracks and
  chapters. Joining the resume segments ran `ffmpeg -f concat ... -c copy`
  without `-map 0`, so FFmpeg's default stream selection kept one video, one
  audio and one subtitle stream and dropped the rest: a remux with a
  commentary track or a second language came out with only the first one.
  The concat demuxer also drops chapters, so they are now copied from the
  source file. (Attachments such as embedded fonts are still not carried.)
- Resume segments no longer decode the whole film up to their start point.
  Each segment seeked with an output-side `-ss`, which decodes and discards
  everything before it, so the total decode work grew with the square of the
  film's length. Segments now seek on the input to 10 seconds before the
  start and trim the rest on the output, which keeps the exact same frames and
  audio packets. A 5.5-minute, three-segment remux excerpt went from 45 s to
  30 s; the saving grows with length.
- VAAPI encodes (Intel Arc and other Intel GPUs, AMD on Linux) no longer come
  out at the driver's worst quality. The quality value was inverted
  (`100 - 26 = 74`) before going to `-global_quality`, but iHD's ICQ mode and
  Mesa's CQP mode both read it as lower-is-better on a 1-51 scale, so HEVC
  encodes were clamped to 51: a 1080p remux came out near 0.2 Mbit/s. The
  value now passes through unchanged, clamped to 1-51, and follows the
  quality profile (Quality 22, Balanced 26, Speed 30). Measured on an Arc
  A380 for both `hevc_vaapi` and `av1_vaapi`: quality is monotonic across
  1-51; AV1 values above 51 wrap around unpredictably.
- Clippy `needless_bool` on the default-audio stream rule (Rust 1.100).

### Fixed (upgrades)

- Upgrading from 0.2.x no longer deletes settings on the first start. 0.2.x
  kept notification targets, schedule windows, extra watch folders, file
  settings (output extension, suffix, replace strategy, delete source) and
  the theme only in the database. Since 0.3.0 every start replaced those
  with config.toml, which held none of them.
  - The first start now copies them into config.toml, keeping the old file
    as `config.toml.before-db-settings.bak`, and keeps them in the database.
  - This happens once, so removing one from config.toml later stays removed.
  - With `ALCHEMIST_CONFIG_MUTABLE=false` they are used and kept in the
    database but not written. A warning on each start says so until
    config.toml holds them.
  - A few rows cannot be carried over, for example a Gotify target saved
    without a token, which could never send. Each one is named in the log.
- A missing config.toml no longer erases those settings from the database.
  Startup rebuilds them from the database for that run. Setup mode starts as
  before, with the setup wizard prefilled with them, and finishing setup saves
  them. `alchemist --wizard` keeps them as well.
- Renaming config.toml away (or an editor briefly replacing it) while
  Alchemist runs no longer reloads the defaults and erases those settings
  from the database. The running configuration is kept until the file is
  back.

### Fixed (web)

- The sidebar status, header, dashboard and jobs list no longer sometimes log
  React error #418 and repaint as a page loads. Each started from data
  another part of the page had already fetched instead of what the page was
  built with (UX-21).

### Removed (Jellyfin plugin)

- The Jellyfin plugin is discontinued. It is no longer built, tested or
  published, and releases no longer attach its zip and checksums. API tokens
  with the `jellyfin` access level made by earlier versions are refused
  (`403 API_TOKEN_DISCONTINUED`) and can no longer be created; they still
  appear under Settings → API Tokens so they can be revoked.

## [1.0.0-rc.3] - 2026-12-11

Third release candidate for Alchemist 1.0. The Jellyfin plugin is
discontinued, and a page-load glitch found while smoke-testing 1.0.0-rc.2
is fixed. Everything in the 1.0.0-rc.2 and 1.0.0-rc.1 notes below also
applies.

### Fixed

- The sidebar status, header, dashboard and jobs list no longer sometimes log
  React error #418 and repaint as a page loads. Each started from data
  another part of the page had already fetched instead of what the page was
  built with (UX-21).

### Removed

- The Jellyfin plugin is discontinued. It is no longer built, tested or
  published, and releases no longer attach its zip and checksums. API tokens
  with the `jellyfin` access level made by earlier versions are refused
  (`403 API_TOKEN_DISCONTINUED`) and can no longer be created; they still
  appear under Settings → API Tokens so they can be revoked.

## [1.0.0-rc.2] - 2026-12-11

Second release candidate for Alchemist 1.0. It fixes the problems found
while smoke-testing 1.0.0-rc.1, most importantly settings lost when upgrading
from 0.2.x. Everything in the 1.0.0-rc.1 notes below also applies.

### Fixed

- **The Docker image now ships jellyfin-ffmpeg 8.1.3.** Release images are
  built from `Dockerfile.runtime`, which still pinned 7.1.4, so the 1.0.0-rc.1
  image ran FFmpeg 7.1.4 despite its notes. Both Dockerfiles now pin 8.1.3-2,
  and a release check fails if they ever pin different versions.
- Upgrading from 0.2.x no longer deletes settings on the first start. 0.2.x
  kept notification targets, schedule windows, extra watch folders, file
  settings (output extension, suffix, replace strategy, delete source) and
  the theme only in the database. Since 0.3.0 every start replaced those
  with config.toml, which held none of them.
  - The first start now copies them into config.toml, keeping the old file
    as `config.toml.before-db-settings.bak`, and keeps them in the database.
  - This happens once, so removing one from config.toml later stays removed.
  - With `ALCHEMIST_CONFIG_MUTABLE=false` they are used and kept in the
    database but not written. A warning on each start says so until
    config.toml holds them.
  - A few rows cannot be carried over, for example a Gotify target saved
    without a token, which could never send. Each one is named in the log.
- A missing config.toml no longer erases those settings from the database.
  Startup rebuilds them from the database for that run. Setup mode starts as
  before, with the setup wizard prefilled with them, and finishing setup saves
  them. `alchemist --wizard` keeps them as well.
- Renaming config.toml away (or an editor briefly replacing it) while
  Alchemist runs no longer reloads the defaults and erases those settings
  from the database. The running configuration is kept until the file is
  back.

## [1.0.0-rc.1] - 2026-12-11

First release candidate for Alchemist 1.0.

### Highlights

- **MCP for AI agents.** The running server answers the Model Context
  Protocol at `/api/mcp` with an API token: engine, queue, job, scan, savings
  and settings tools, and `alchemist_plan_file`, a dry run that shows what
  happens to every audio and subtitle track before a file is queued. Tools that
  change state (queue, cancel, retry, engine control, scans, transcode
  settings) are off unless `[mcp] allow_writes = true`.
- **No more lost subtitles in extract mode.** DVD and PGS image subtitles stay
  in the output instead of being dropped; the subtitle language filter is in
  Settings.
- **Sturdier encodes.** Hung encodes are killed, resume segments are checked
  before joining and planned over the video, encodes interrupted by a restart
  are queued again, cover art is never encoded in place of the film, and
  healthy files are no longer skipped as "video ends early" because of
  subtitle tracks.
- **Security.** Fixes from a networking audit (client IP behind proxies, LAN
  gates behind unlisted proxies, write-only secrets bound to their endpoint,
  event streams that end on logout or revocation, SMTP DNS re-resolution,
  HSTS for `https_only`), bundled SQLite 3.54.1 and rustls 0.23.48.
- **FFmpeg 8.1 in Docker** (jellyfin-ffmpeg 8.1.3-2), validated with VAAPI
  AV1 and HEVC encodes on Intel Arc.
- **Dependencies:** minimum Rust 1.100.1; sqlx 0.9, sysinfo 0.40, notify 9,
  argon2 0.6, walkdir 3, dirs 7, framer-motion 15, TypeScript 7 for the
  typecheck.

### Upgrade notes

- Behind a reverse proxy that is not listed in `system.trusted_proxies`,
  first-run setup and `/metrics` through the proxy now answer `403`. List the
  proxy's IP, set `ALCHEMIST_SETUP_TOKEN`, or connect directly.
- Outbound secrets (notification tokens and passwords, Radarr/Sonarr API keys)
  read back as `********` everywhere, including the raw config editor.
  Changing a notification or Radarr/Sonarr URL now requires re-entering its
  secret.
- With `allow_local_notifications` off, a notification host with any private
  address is refused when sending.
- `alchemist --mcp` (stdio) no longer offers engine or scan status; use the
  HTTP endpoint for live state.
- Every file is probed again once (probe cache v5). Part-done jobs whose film
  is not the first video stream restart their resume segments.
- Building from source needs Rust 1.100.1 or later.


### Changed (build)

- Minimum supported Rust version raised from 1.88 to 1.100.1 (the current
  stable), so dependencies can move to releases that need newer Rust.
- walkdir 3: library scans open each directory relative to its parent's
  handle, so a folder renamed or swapped for a symlink mid-scan can no longer
  make the scan fail or follow the link. Symlink handling is unchanged (a
  symlinked library root is followed, symlinked folders inside it are not).
- dirs 7 (its only change is Windows `preference_dir`, which Alchemist does
  not use; default config and data paths are unchanged).
- argon2 0.6. Existing password hashes keep working (a test verifies a hash
  made by 0.5), and new hashes use the same argon2id parameters.
- notify 9 for the folder watcher (Linux inotify gets rename and large
  recursive-watch fixes; the events Alchemist reacts to are unchanged).
- sysinfo 0.40 for the CPU, memory and free-space readings. Startup now
  reports an error instead of failing later on a platform sysinfo cannot read;
  the free-space check treats that case as "unknown", as it already does for
  other failures.
- sqlx 0.9. Existing databases keep working: databases whose migrations were
  recorded by sqlx 0.8 open and migrate without checksum errors. Database
  backups now pass the target path to SQLite as a bound parameter instead of
  splicing it into the statement.
- framer-motion 15 for UI animations (exiting dialogs are now `inert` while
  they animate out; layout and drag code loads on demand).
- The frontend typecheck runs on TypeScript 7 (the native compiler).
  TypeScript 6 stays installed for `astro check`, which does not support 7 yet.

### Security

- css-what, used by svgo while the web UI is built, is forced to 8.1 (from
  7.0) to pick up fixes for three selector-parsing advisories
  (GHSA-4x64-245j-54h4, GHSA-2xp8-p559-r942, GHSA-9j36-46c5-8qff). svgo 4.1
  still asks for css-what 7; its style inlining works unchanged on 8.1.
- The bundled SQLite is now 3.54.1 (libsqlite3-sys 0.39.1). Earlier versions
  could return uninitialised memory when opening a database together with a
  crafted `-wal` file of a different page size (CVE-2026-119375,
  RUSTSEC-2026-0459). Existing databases open and migrate unchanged.
- Rust dependencies updated within their semver ranges (204 crates). This
  includes rustls 0.23.48, which fixes four advisories: TLS master secrets and
  resumption PSKs exposed by `Debug` formatting, unbounded Brotli certificate
  decompression, a poisoned key-exchange record from an unauthenticated
  ServerHello, and ECH-rejection data exposure.
- Behind a proxy that adds its own `X-Forwarded-For` header line instead of
  merging into the client's (HAProxy's `option forwardfor`), the client chose
  its own IP: only the first line was read, and that line is the one the
  client sent. All lines are now read as one list and the real client is taken
  from the end of the last line, so a client can no longer get a fresh login
  rate-limit bucket per request or pass the `/metrics` and setup LAN checks by
  sending the header itself. `X-Real-IP` is ignored when it appears more than
  once.
- With the default empty `trusted_proxies`, Alchemist behind a reverse proxy
  (Traefik, Caddy or nginx in Docker, or on the same host) let the whole
  internet through the setup page and `/metrics`: forwarding headers are
  ignored, so every request appeared to come from the proxy's private
  address, which counts as LAN. Requests that carry `X-Forwarded-For`,
  `X-Real-IP` or `Forwarded` from a peer not listed in `trusted_proxies` are
  now refused by those two LAN checks (`403`, with a message naming the fix).
  Logged-in use through the proxy is unchanged. To run setup through a proxy,
  list the proxy's IP in `[system] trusted_proxies`, set
  `ALCHEMIST_SETUP_TOKEN`, or open setup directly on the LAN address. A
  warning naming the proxy's IP is logged once when this happens. Listing the
  proxy also gives each client its own login and request rate limit; until
  then all clients behind it share one. The config comment and configuration
  reference no longer claim that an empty list trusts private-range proxies,
  which has not been true since 0.3.5-rc.3.
- Outbound secrets are now write-only everywhere, not only in the
  notification target list. The raw config editor (`GET /api/settings/config`)
  returned the config file verbatim and the unmasked config, so one request
  read every webhook URL, bot token, app token, SMTP password and Radarr/Sonarr
  API key; the ntfy `access_token` and the Radarr/Sonarr `api_key` were not
  masked anywhere. All of them now read back as `********`, in the raw editor
  text (comments are dropped from the displayed text when it contains a
  secret; they were already dropped on save), the settings bundle and the
  `config_updated` event. Saving the editor text, the settings bundle or the
  setup wizard puts the stored secret back where `********` was sent. Before,
  the setup wizard after `--reset-auth` saved the mask over the real
  notification secrets.
- A stored secret is no longer sent to an endpoint chosen by the request.
  The notification test endpoint and the settings bundle restored a masked
  secret by target name and type even when the URL, host, port, topic or chat
  changed, so a caller could send a saved Gotify, webhook, ntfy or SMTP
  credential to their own server (and the bundle saved that). A masked secret
  is now only restored when the endpoint is unchanged; otherwise the request
  fails with `400 NOTIFICATION_SECRET_REQUIRED` (or
  `INTEGRATION_SECRET_REQUIRED` for a Radarr/Sonarr URL) and asks for the
  secret. A masked secret with no saved counterpart, such as a target renamed
  in the same save, is refused the same way instead of saving `********` as
  the secret.
- A failed notification test no longer echoes the secret in its error. HTTP
  errors ended in `for url (...)`, which carried a Telegram bot token or a
  whole Discord webhook URL; request URLs are now dropped from notification
  errors and the message is redacted.
- Revoking an API token or logging out now also ends an event stream
  (`/api/events`) that credential already has open. The credential was only
  checked when the stream connected, so a revoked token (for example a leaked
  read-only dashboard token) kept receiving every log, file path and progress
  event for as long as the connection lived. Logout and revocation end the
  matching streams at once; every open stream also re-checks its credential
  every 30 seconds, which catches expired sessions. A stream whose credential
  cannot be checked three times in a row (database errors) ends too. Clients
  reconnect and authenticate again, as the web UI already does.
- Email notifications now connect only to an SMTP address that passed the
  private-network check. The SMTP host was checked, but the mail library then
  looked the name up again and tried every address it got, so a host with
  one public and one internal record (for example `127.0.0.1` or
  `169.254.169.254`) passed the check on the public one and could then reach
  the internal one, with the SMTP login. The host is now looked up once, and
  with `allow_local_notifications` off it is refused if any of its addresses
  is private or local (as saving an HTTP target already did). The mail is
  sent to the first address, the one the system resolver prefers; TLS still
  checks the certificate against the host name. HTTP targets
  already connected only to a checked address; at send time they now get the
  same any-private-address rule.
- `[system] https_only = true` now sends the HSTS header it was documented to
  send (`Strict-Transport-Security: max-age=31536000`, without
  `includeSubDomains`). Nothing read the setting before, so a site served over
  HTTPS with it on got no HSTS, and a first visit or a typed `http://` address
  could be downgraded. It is still off by default: once a browser has seen the
  header over HTTPS it refuses plain HTTP to that host name for a year. A saved
  change applies from the next request. The setting does not mark the session
  cookie `Secure`; `ALCHEMIST_COOKIE_SECURE=true` still does that.

### Changed (Docker)

- The Docker image ships jellyfin-ffmpeg 8.1.3-2 (FFmpeg 8.1) instead of
  7.1.4-3, still pinned and checksum-verified. The build now fails if the
  installed `ffmpeg` or `ffprobe` does not run.

### Fixed (analysis)

- Files whose video stream ends well before the audio (truncated video,
  audio carrying on) are now skipped with `video_ends_early`. Resume segments
  planned from the container duration ended up with no video, and
  jellyfin-ffmpeg segfaulted flushing a VAAPI encoder with zero frames, so the
  job failed after every retry. A cheap tail-only ffprobe (last 2 minutes,
  widening to 10 and 30) measures the gap; gaps over 2 s skip, and a failed
  probe never skips. The probe cache schema is bumped to v3.
- Resume segments are planned over the video stream instead of the container
  duration. Matroska's duration covers every track, so a subtitle cue running
  past the last video frame stretched it, and segments planned from it could
  start after the video had ended, with no frame to encode (the crash above).
  The last segment still runs to the container end, so nothing after the video
  is dropped. A part-done job whose segments now fall differently starts them
  again instead of joining old and new ones.
- `video_ends_early` no longer skips healthy files whose subtitles outlast the
  video. The gap was measured against the container duration, which in
  Matroska covers every track, so a last subtitle cue ending more than 2 s
  after the video skipped the file (a DVD subtitle track with a 2^32 ms cue
  duration gave `gap_secs=4294959.3`). It is now measured from the last video
  packet to the end of the audio: a second tail-only ffprobe reads the audio
  from the last video packet on, which on a healthy file is only its last few
  seconds. If that probe fails, the gap is unknown and the file is not skipped.
  With `delete_source` on, a subtitle-tail file whose subtitles are dropped or
  filtered out keeps its source, because the output is shorter than the
  container. Files cut off before the duration in their header, where video
  and audio stop together, are not skipped either; they encode as far as their
  data goes (with `delete_source` on, their source is kept, for the same
  reason). The probe cache schema is bumped to v4, so
  cached gaps are measured again; jobs already skipped with `video_ends_early`
  stay skipped until they are re-analyzed or the file changes.
- Files whose first video stream is not the film, such as cover art stored as
  a still-image video track ahead of it, now encode the film. Analysis picked
  the right stream (default first, then the largest picture, never an
  attached picture), but the encode always took the first video stream
  (`0:v:0`), so the output held the cover instead of the film, and the VMAF
  check compared the encode against the cover and failed. The analyzed
  stream's position is now recorded, and the encode and VMAF both use it
  (`0:v:N`). The probe cache schema is bumped to v5, so files are probed again
  once. A part-done job whose film is not the first video stream starts its
  resume segments again instead of joining them with the old ones; other
  part-done jobs resume as before.

### Fixed

- ntfy and email notification targets can be saved again. Adding one, or
  saving settings that contain one, failed with `500 CONFIG_SAVE_FAILED`
  ("NOT NULL constraint failed: notification_targets.endpoint_url"): the
  database table still has the columns of the first notification schema,
  which require an endpoint URL and allow only `gotify`, `discord` or
  `webhook` as the type, and neither target filled them in. The config file
  had already been written by then, so the next restart refused to start
  with the same error. Both now fill the old columns with allowed values
  (the real type and settings are stored alongside, as for every other
  target, and are what Alchemist reads). Existing rows and older databases
  are unchanged; no migration is needed. Discord, Gotify, webhook and
  Telegram targets were not affected.
- VMAF checks no longer leave a log file named `-` in Alchemist's working
  directory. The libvmaf option meant to send the log to standard output wrote
  a file with that name on every run; the score is read from FFmpeg's output,
  so the option is gone.
- A failed self-update no longer leaves the engine paused. The install drained
  the engine before its backup and download; with nothing running, that drain
  became a pause within about 2 seconds, and a failed backup, download, hash
  check or helper start never undid it, so queued work stopped until someone
  pressed Resume. The install now holds the engine only while it runs and puts
  it back as it was on any failure (a pause you set yourself stays). The
  backup, download and hand-off also run on the server whatever the browser
  does, and the About dialog waits up to 15 minutes for the answer instead of
  giving up after 30 seconds while the install carried on.
- `alchemist --mcp` no longer writes its startup logs to stdout. The MCP stdio
  transport allows only protocol messages there, and the banner and startup
  lines (about 37 of them, with colour codes) came before the first reply.
  Terminal logs go to stderr in `--mcp` and `plan --json` modes, so
  `plan --json` output is clean JSON too, and the "Press Enter to exit" prompt
  after an error only appears in an interactive terminal.
- Subtitle mode `extract` no longer drops subtitle tracks it cannot turn into
  sidecar files. Image subtitles (DVD, PGS) and other codecs with no sidecar
  format were silently removed (a file with 8 DVD subtitle tracks came out
  with none); they are now kept inside the output file, and only text tracks
  (SRT, ASS, VTT) are written as sidecars. Output verification expects the kept
  tracks. An MP4 output, which cannot hold them, is skipped instead of losing
  them.
- A hung encode is now killed after its progress stands still for 10 minutes.
  The watchdog only caught FFmpeg going silent (no output for 120 s); a wedged
  VAAPI encoder kept FFmpeg printing the same progress tick, so one job sat at
  86% for five and a half days holding a worker slot.
- Files a few milliseconds longer than a whole number of resume segments (a
  600.032 s episode with 600 s segments) no longer get a final segment with no
  complete frame in it. av1_vaapi segfaulted flushing it, and the job failed
  on every retry; tails under 5 s are now folded into the previous segment.
- Re-encoded audio tracks are pinned to the source track's channel count
  (`-ac:a:N`). TrueHD/Atmos can decode as 5.1 when decoding starts mid-film, so
  the last resume segment could get a 5.1 Opus layout while the joined file's
  header said 7.1; everything after that join failed to decode, and because
  the track count and duration still matched, the source was deleted.
- Resume segments are checked before they are joined: every segment's audio
  codec, channel count, sample rate and codec header, and video codec and
  size, must match the first segment's. On a mismatch the job fails, the
  original is kept, and the segments are discarded so a retry starts clean.
- Resume segments no longer pile up. They are removed when a job is cancelled
  (queued or running) or fails without a further automatic retry, and at
  startup a background sweep removes the segments of finished, cancelled,
  failed and deleted jobs, plus `alchemist-resume-<id>` folders in the scratch
  dir that no session owns. Only folders named the way Alchemist names resume
  folders are ever deleted; queued and running jobs keep theirs.
- Discarding a resume session now deletes its segment rows too. They were
  left behind, and the next session for the same job picked them up; when the
  old plan had more segments (for example after the source was replaced by a
  shorter file), the join listed segment files that no longer existed and
  failed on every retry.
- Restarting Alchemist no longer cancels running encodes. Shutdown kills every
  FFmpeg process, and that was recorded exactly like a user pressing Cancel,
  so the jobs ended up `cancelled` and never resumed. Encodes interrupted by
  shutdown are now queued again with their resume segments kept.
- Cancelling a running encode sticks. A cancel surfaced as a transient
  failure, and the retry path put the job back in the queue a few seconds
  later.
- The `logs` table no longer fills with raw ffmpeg stderr. Banner and metadata
  lines (stream listings, `Metadata:`, `Chapters:`, `_STATISTICS_*`, svt info,
  `analyzeduration` hints) were stored one row per line for every resume
  segment, reaching millions of rows and causing slow queries and
  `database is locked` errors. Only warnings and errors are persisted now; live
  log streaming and the "Last output" shown on failures are unchanged.
- Log pruning deletes in small batches, and logs are also capped at 200,000
  rows in addition to `log_retention_days`. At startup, existing ffmpeg banner
  rows are removed in the background (safe to repeat; no schema change).
- Files whose path is not valid UTF-8 (on Linux, typically a name in an older
  encoding such as Latin-1, like `caf\xe9.mkv`) no longer go missing from the
  library without a trace. Scans and the folder watcher failed to add them
  (the library scan's log line, "Invalid input path", did not even name the
  file), and nothing showed in the UI. They now appear in the job list as skipped with
  the reason `path_not_utf8` ("File name is not valid UTF-8"), under the path
  with the unreadable bytes shown as `�`, and a note to rename the file. They
  still cannot be transcoded: job paths are stored as text, and storing such
  paths losslessly would change every place a job path is read. The file is
  never touched; restarting the entry fails because nothing exists at the path
  shown. A rescan does not add it twice or queue it.
- On the Jobs page, raising, lowering or resetting a job's priority and then
  switching tab (or changing sort, page or search) before the request
  returned no longer fills the new tab with the old tab's jobs. The refresh
  after a job action used the view from when the action started, and being
  the newest request it got past the out-of-order guard added in 0.3.5; the
  wrong rows stayed until the next 5-second refresh. It now loads the view
  showing when the action finishes.

### Changed

- The stdio MCP server (`alchemist --mcp`) no longer offers
  `alchemist_engine_status` or `alchemist_scan_status`. It runs as its own
  process, so they described that process's idle engine and scanner, not the
  server's. Use the HTTP endpoint for live engine and scan state.

### Removed

- Opt-in anonymous usage reporting is gone: the setting, the setup-wizard
  option, the preview endpoint, and all reporting code. Existing configs that
  still contain the old key keep loading; it is ignored.

### Changed (docs)

- The documentation is now rendered by Alchemist itself at `/docs/`, from the
  markdown in `docs/docs`, using the same frontend build (Docusaurus and the
  external docs site are gone). Error-code links in the UI and API (`docs_url`)
  are relative `/docs/errors#<code>` paths.

### Added

- MCP over HTTP: the running server answers the Model Context Protocol at
  `POST /api/mcp` (and `/api/v1/mcp`), so agents see the live engine, queue and
  scanner. API tokens only (`Authorization: Bearer`; the session cookie and
  cross-site `Origin`s are refused), and each tool follows the access rules of
  the REST route it stands for. Read tools: engine status, job summary, job
  list, job detail (last 50 log lines), savings, scan status, transcode
  settings, system health and the plan dry run. With `[mcp] allow_writes =
  true` (off by default, read live), full-access tokens also get tools to queue
  a file, cancel, retry or reprioritise jobs, retry all failed jobs, pause,
  resume or drain the engine, start a scan, and change transcode settings
  (partial changes merged into the saved settings; unknown fields refused).
  Write tools answer with the state after the action. There are no tools that
  delete jobs, clear history or logs, or touch tokens, notifications or
  integrations.
- MCP tool `alchemist_plan_file`: a dry run of what Alchemist would do with a
  file or folder (decision and reason, encoder, and for every audio and
  subtitle track whether it is copied, converted, written as a sidecar, burned
  in or dropped), without queueing anything. `alchemist plan` uses the same
  code and now prints the per-track outcome too; `plan --json` gains
  `audio_tracks`, `subtitle_tracks` and `filters` fields.
- Settings → Transcode now shows the subtitle language filter (`keep_subtitle_languages`)
  and the "always keep forced subtitles" switch (`keep_forced_subtitles`) when
  subtitles are copied; both were config-only. The setup wizard explains what
  each subtitle mode does to the tracks.
- `files.scratch_dir`: resume segments are written there (e.g. a local SSD)
  instead of beside the output, so a busy library hard drive only sees the
  source read and the final write.

- CPU lane: `hardware.cpu_lane_jobs` runs that many extra jobs in software
  (SVT-AV1 at `cpu_lane_preset`, default 8, and `cpu_lane_crf`, default from
  the quality profile) alongside the GPU's jobs, so an idle CPU adds
  throughput. Off by default.
- Hardware AV1/HEVC on VAAPI decodes on the GPU and keeps 10-bit sources
  10-bit; SVT-AV1 now encodes 10-bit. Resume segments are 10 minutes.

- Per-track audio for MKV output: lossless tracks (TrueHD, DTS-HD MA/HRA,
  FLAC, ALAC, PCM) are re-encoded to Opus at the same channel count (384 kbit/s
  for 5.1, 512 for 7.1); every other track is copied. Before, one decision
  based on the first track applied to all of them. `transcode.lossless_audio`
  ("opus" or "copy") controls it.
- Language rules: `stream_rules.keep_original_language` keeps the title's
  original language next to `keep_audio_languages`, using Radarr/Sonarr's
  original language. When it is unknown, every audio language is kept.
  `keep_subtitle_languages` / `keep_forced_subtitles` filter subtitles the same
  way. Untagged tracks are always kept and audio is never dropped to zero.
- `[integrations.radarr]` / `[integrations.sonarr]` (url, api_key, optional
  remote_root/local_root): original-language lookups, and a rescan request to
  the owning Radarr/Sonarr title after each finished job.
- `transcode.max_source_height`: skip sources taller than this (e.g. 1200 to
  leave 4K alone), with its own skip explanation.

### Fixed (encoding)

- An FFmpeg crash (SIGSEGV, SIGBUS, SIGILL, SIGABRT) is no longer retried on
  the same encoder. Before, a deterministic hardware-encoder segfault was
  rerun for the segment and then for each of three job attempts (six crashes
  per job). Now a hardware job gets one CPU fallback attempt where fallback is
  allowed; otherwise, or if that crashes too, the job fails at once with the
  new `encoder_crashed` explanation. Ordinary failures still retry as before.

- MP4 sources with `mov_text` subtitles failed every encode into MKV: the
  muxer rejects that codec ("Subtitle codec 94213 is not supported", exit 218),
  and with `av1_vaapi` FFmpeg then segfaulted while tearing down. These tracks
  are now converted to SRT; other subtitle codecs are still copied.
- DTS-HD MA was never recognised as lossless: the list had "dts-hd", but
  ffprobe reports codec `dts` with the "DTS-HD MA" profile, which was not
  probed. The profile is now probed (probe cache schema bumped to v2).
- An audio encoder failing to open no longer counts as the video encoder
  failing, so it no longer triggers the CPU video fallback.
- The CPU fallback plan kept the GPU upload filters and backend, so it could
  never run. It now drops them.
- Resumable encodes no longer pause at segment joins. A subtitle cue near a
  cut ran past the end of its segment, the segment then reported a longer
  duration, and the concat step left a 0.3-3.5 s gap (frozen video, silent
  audio) at those joins. The concat manifest now gives each segment its
  planned duration, and chapters come from a header-only probe of the source.
- `-global_quality` is applied to the video encoder only (VAAPI/QSV). Unqualified,
  it reached libopus, which rejects it, so every job converting lossless audio
  to Opus failed on its first segment.
- Probe commands drain their output while running. Reading it only after exit
  deadlocked once Linux shrank the pipe under load, so the startup encoder scan
  hung and Alchemist believed libopus was missing.
- A failed encoder scan is no longer cached for the life of the process.
- A failed resume segment is retried once before the job fails (seen under
  heavy GPU load).

### Fixed

- "Delete source after success" now checks the finished file before removing
  the original. The output must have a video stream, every audio track the
  plan kept, every subtitle track (for MKV output), and the source's length
  within 1 s + 0.1%. Otherwise the original is kept and the job log says why.
  Before, the only check was that the output was not empty.
- Resumable encodes no longer lose audio tracks, subtitle tracks and
  chapters. Joining the resume segments ran `ffmpeg -f concat ... -c copy`
  without `-map 0`, so FFmpeg's default stream selection kept one video, one
  audio and one subtitle stream and dropped the rest: a remux with a
  commentary track or a second language came out with only the first one.
  The concat demuxer also drops chapters, so they are now copied from the
  source file. (Attachments such as embedded fonts are still not carried.)
- Resume segments no longer decode the whole film up to their start point.
  Each segment seeked with an output-side `-ss`, which decodes and discards
  everything before it, so the total decode work grew with the square of the
  film's length. Segments now seek on the input to 10 seconds before the
  start and trim the rest on the output, which keeps the exact same frames and
  audio packets. A 5.5-minute, three-segment remux excerpt went from 45 s to
  30 s; the saving grows with length.
- VAAPI encodes (Intel Arc and other Intel GPUs, AMD on Linux) no longer come
  out at the driver's worst quality. The quality value was inverted
  (`100 - 26 = 74`) before going to `-global_quality`, but iHD's ICQ mode and
  Mesa's CQP mode both read it as lower-is-better on a 1-51 scale, so HEVC
  encodes were clamped to 51: a 1080p remux came out near 0.2 Mbit/s. The
  value now passes through unchanged, clamped to 1-51, and follows the
  quality profile (Quality 22, Balanced 26, Speed 30). Measured on an Arc
  A380 for both `hevc_vaapi` and `av1_vaapi`: quality is monotonic across
  1-51; AV1 values above 51 wrap around unpredictably.
- Clippy `needless_bool` on the default-audio stream rule (Rust 1.100).

## [0.3.5] - 2026-09-27

### Security hardening

- The Content-Security-Policy no longer allows `script-src 'unsafe-inline'`.
  The first-paint theme bootstrap moved from an inline script to the
  externally served `web/public/theme-init.js`, and `base-uri 'self'` /
  `form-action 'self'` were added. Astro's build-injected island scripts
  are covered by a fresh per-response nonce injected at serve time, so the
  policy stays strict without a hash registry. `scripts/check_csp_baseline.py`,
  now part of `just check` and `just release-verify`, guards the static
  policy, the nonce injector, and the absence of DOM-XSS sinks (SEC-3).
- Outbound notification secrets are now write-only. Reads (notification
  targets GET, settings bundle, and the `config_updated` SSE event, which
  read-only tokens may subscribe to) echo a `********` sentinel instead of
  webhook URLs, tokens, and passwords; the test endpoint and bundle PUT
  resolve the sentinel against storage so round-trips preserve secrets
  (SEC-4).
- Closed the remaining open audit items: `set_concurrent_jobs` reductions
  are serialized under the `held_permits` mutex so rapid limit changes
  cannot over-park permits (TD-25), and the config-to-database projection
  commits watch dirs, notification targets, schedule windows, file
  settings, and the theme preference in a single transaction (RG-21).

### Engine and analysis fixes

- FFprobe streams without a `codec_name` (typically font attachments in
  Matroska files) no longer reject the entire probe document. The field is
  optional and falls back to the inert value `"unknown"`, which matches no
  lossless, burnable, or heavy codec (#9).
- The server engine can now start unpaused by configuration. The new
  `system.start_paused` option defaults to `true`, preserving existing
  behavior; set it to `false` to process queued work immediately after a
  restart or unattended upgrade. Setup mode always starts paused (#10).
- The auto-analysis pass now pages by keyset instead of re-fetching offset
  zero, so a full batch of jobs that fail without recording a decision can
  no longer starve the rest of the library or spin the pass forever (#11).
- Balanced-mode device exclusion ignores archived rows, interrupted jobs
  are reset even when archived (without unarchiving them), and
  `update_job_status` refuses to move an archived row into an active state
  — so a stale archived active row can no longer block its whole device
  (#12).

### Queue and engine correctness

- A single unreadable file in the library no longer freezes the entire encode
  queue. The auto-analysis pass selects jobs by "queued or failed, and has no
  decision recorded" and loops until that set is empty — but a job whose
  analysis failed was marked `failed` without a decision row, so it stayed
  selected forever. The boot pass never returned, which left the engine's claim
  loop permanently blocked: nothing encoded until the process was restarted, and
  the same file re-triggered it on the next start. Failed analyses now record
  their decision, and the pass additionally stops if a batch contains only jobs
  it has already attempted (`audit.md` P1-15).
- Disabling or deleting the last off-peak schedule window no longer strands the
  engine paused. The scheduler skipped its "clear the pause" branch when no
  windows were enabled, and because `Resume` only clears the *manual* pause, the
  UI could not recover the engine — only restarting the process could (P1-16).
- An FFmpeg process killed by the 120-second stall watchdog is now reported as a
  failure instead of a cancellation. It previously returned the same error as a
  user cancel, so a hung encoder produced a job marked `cancelled` with no
  failure explanation, no retry, and telemetry recording the reason as
  "cancelled" (P1-17).
- Restarting or re-analyzing a job now clears the previous run's failure
  explanation, so a requeued job stops rendering a stale failure banner while it
  sits healthy in the queue (P2-49).

### Performance and scale

- Job id lists are chunked before being bound into SQL. Every batch query built
  one `IN (...)` clause with a variable per id, and SQLite's limit is 32766 — so
  re-analyzing a watch folder, which passes *every* job under it, failed
  outright on libraries past roughly 32k files (P2-48).
- Telemetry is no longer awaited inside the encode pipeline. With telemetry
  enabled and the ingest endpoint unreachable, each job's start and finish events
  blocked for about 13 seconds apiece while holding the worker's concurrency
  permit (P2-51).
- The filesystem watcher's per-second stability sweep now runs on the blocking
  pool. It stat-ed every pending file synchronously on a tokio worker, and the
  pending set is unbounded during a bulk import (P2-53). The disk-space guardrail
  probe, which enumerates and refreshes every mount on each engine-loop
  iteration, moved off the runtime for the same reason (RG-19).
- The MCP `recent_jobs` tool no longer loads the whole jobs table — with two
  correlated subqueries per row — to return at most 50 rows (P2-52).

### Diagnostics

- An FFmpeg failure's "Last output" is real diagnostic output again. The
  20-line context buffer was unfiltered, so with `-progress` emitting ~11 field
  lines per tick it contained nothing but two ticks of `frame=`/`fps=` by the
  time a failure surfaced, with the actual error already pushed out (P2-50).
- Library-health issues cap the stored ffmpeg stderr at 4KB. A badly damaged
  file could emit thousands of decode-error lines and write all of them to the
  database (RG-20).

### Internal

- Upgraded Astro to 7.3.3 and refreshed the audited frontend overrides for
  `baseline-browser-mapping`, `browserslist`, `devalue`, `fast-uri`,
  `js-yaml`, `sharp`, `smol-toml`, and `svgo` to patched releases.
- Updated transitive `rustls` to 0.23.45 to fix RUSTSEC-2026-0285, including
  its compatible `aws-lc` and `rustls-webpki` lockfile dependencies.
- Removed the unused direct `tokio-stream` Rust dependency and the unused
  `playwright` frontend dependency. SQLx continues to supply `tokio-stream`
  transitively, while browser tests remain owned by `web-e2e` through
  `@playwright/test`.
- `process_job`'s eight failure exits shared one `mark_job_failed` helper
  instead of each hand-writing the same log/explanation/state-transition
  sequence (TD-20). Enqueue loads watch folders once instead of twice, and no
  longer silently narrows the path allow-list when that load fails (TD-21).
  Also fixed: an `i64` overflow on an absurd `?page=` value (TD-22), a negative
  array index in `formatBytes` for sub-byte values (TD-23), and a blocking
  `std::fs::metadata` in the conversion start handler (TD-24).

### Frontend reliability and accessibility

- Fixed four frontend defects surfaced by the deep frontend audit (see
  `audit.md` P2-44 through P2-47): Save View no longer crashes on plain-HTTP
  deployments (`crypto.randomUUID` required a secure context); modal focus and
  inert management no longer churn on every parent render, which stole focus
  mid-typing and broke focus restore around live SSE updates; jobs list fetches
  are sequence-guarded so slow older responses can no longer overwrite newer
  filter/tab/page state; and job row selection is keyboard-operable and clears
  when the query changes so batch actions can never target invisible rows.
- Byte/duration/relative-time formatting, previously reimplemented seven
  different ways across the frontend with drifting behavior (mismatched
  decimal precision, negative values silently collapsing to `"0 B"` instead
  of displaying, `Math.log` producing `"NaN undefined"` on bad input), is now
  centralized in `web/src/lib/format.ts`.
- The Dashboard's engine-paused banner and the header's engine controls now
  share a single polling store (`web/src/lib/engineStatusStore.ts`) instead
  of independently fetching `/api/engine/status` — they could previously
  disagree about the same engine, and the dashboard's queue-ETA/banner never
  refreshed after the initial load. A Start/Stop action now updates both
  instantly instead of waiting for the next poll tick.
- The Convert tool's status poll now stops after 5 consecutive failures and
  shows a "Lost contact with this conversion" banner with a Retry button,
  instead of polling a dead job indefinitely with only a one-time toast.
- Settings' 11 tabs are now lazy-loaded (`React.lazy`/`Suspense`) instead of
  all being eagerly bundled into one island — previously the largest chunk
  in the app. Every framer-motion animation in the frontend now honors the
  OS `prefers-reduced-motion` setting (WCAG 2.3.3), and CSS transitions/
  animations/smooth-scroll are disabled under it too.
- The 8 light-background theme profiles (ivory, cloud, mint, linen, sunlit,
  sage, sprout, glow) no longer inherit status colors tuned for a dark
  background — contrast against those palettes measured as low as ~1.8:1
  (WCAG AA needs 4.5:1); they now get their own verified-contrast overrides.
- The mobile sidebar drawer no longer leaves the page unscrollable after a
  nav-triggered view transition, closes on Escape, and moves focus to the
  first nav link when opened.
- A session expiring mid-request no longer hangs the calling code forever
  (`apiFetch`'s 401 handler returned a promise that never resolved); it now
  rejects immediately and round-trips the page you were on via `?next=` so
  re-login returns you there instead of the dashboard.
- `ConfirmDialog` no longer produces a silent unhandled rejection and a
  stuck-open dialog when its confirm handler throws; the error is toasted
  and the dialog stays open. The jobs-table right-click context menu no
  longer renders partially offscreen near a viewport edge. Toasts announce
  once to screen readers instead of twice (a dedicated live region and each
  toast's own `role="alert"`/`"status"` were both firing).
- Removed the unused direct `devalue` dependency from `web/package.json`
  (an unrelated transitive-version `overrides` pin for the same package,
  used by Astro itself, is unaffected).

### Reliability

- FFmpeg's raw `-progress` field lines (`frame=`, `fps=`, `out_time_ms=`, ...)
  are no longer persisted to the `logs` table or broadcast over SSE. They were
  previously logged unfiltered on every ~0.5s tick (~11 lines per tick), which
  could silently grow the database by hundreds of thousands of rows over a
  single long encode. The progress-bar path was already correctly throttled;
  this brings the raw-log path in line with it.

### Documentation

- `audit.md`'s 2026-08-22 deep frontend sweep (four P2, three RG, three UX,
  five TD) is now fully resolved, including the RG/UX/TD backlog that
  originally shipped as "batch opportunistically." A 2026-08-25
  re-evaluation reverted the `lucide-react` removal (kept as `lucide-react`;
  the measured production bundle savings from vendoring were real but
  marginal — about 7KB gzip — and not worth owning a hand-maintained,
  unlicensed-for-attribution copy of the icon SVG data with no update path),
  and added a new P1 for the log-flood fix above.

## [0.3.5-rc.4] - 2026-08-08

### Dependency maintenance

- Upgraded the Alchemist Rust dependency set, including `sysinfo` 0.38,
  `ed25519-dalek` 3, `base64` 0.23, and the current compatible transitive
  security and runtime dependencies.
- Upgraded the Astro frontend to Astro 7 with the React integration 6, current
  React, Tailwind, PostCSS, Playwright, chart, font, and icon packages, and
  pinned TypeScript 6.0.3 as the newest version supported by Astro's checker.
- Added audited frontend overrides for patched `fast-uri`, `js-yaml`, `nanoid`,
  `sharp`, and `svgo` releases; the Bun audit is clean after the upgrade.
- Updated the transitive `event-listener` dependency to 5.4.2, which fixes
  RUSTSEC-2026-0221 while remaining compatible with the current SQLx release.
- Refreshed the WhyTho workspace and standalone codec/fuzz lockfiles and
  upgraded its codec, scene-change, parser, and developer-tool dependencies.

### Compatibility fixes

- Updated WhyTho's `av-scenechange` integration for its 0.15 API, which removed
  the obsolete runtime CPU-feature argument.
- Corrected standalone WhyTho fuzz manifests to identify their renamed local
  packages explicitly, keeping fuzz targets resolvable under current Cargo.
- Updated CI and package metadata to use Bun 1.3.14 consistently with the
  regenerated lockfiles.

### UI reliability

- Engine header controls now keep a successful Start or Stop action visible when
  a transient network failure interrupts the follow-up status request.
- Mobile dashboards now omit the secondary Total Processed card so active work
  remains the priority on narrow screens.

### Setup safety

- Setup filesystem previews now share a single-flight guard with authenticated
  library previews and enforce fixed directory, entry, media-file, and time
  budgets. Large roots return explicit partial counts instead of walking the
  host filesystem without bounds.

### Test and developer workflow

- Full browser coverage now follows the current saved-view dialog and ARIA menu
  contracts instead of waiting for removed native-dialog and button semantics.
- Repository agent guidance is consolidated in `AGENTS.md`; `CLAUDE.md` and
  `GEMINI.md` are compatibility symlinks to the canonical file.

## [0.3.5-rc.3] - 2026-07-05

### Security and network hardening

- Login rate limiting now ignores spoofable forwarded headers unless the direct
  peer is a configured trusted proxy, then resolves the real client from the
  right side of the `X-Forwarded-For` chain. This blocks attacker-injected
  forwarding hops from sharing or bypassing rate-limit buckets.
- Setup-token comparison now percent-decodes query tokens and compares them in
  constant time.
- Unauthenticated login failures no longer expose raw database errors.
- Notification delivery now applies the existing SSRF and local-address policy
  to SMTP targets, not only webhooks.
- Notification and log redaction now covers more Discord, Slack, GitHub,
  Telegram, query-string, and path-embedded secret forms before they reach
  persisted logs or error output.

### Transcoding and data safety

- Output promotion is now safer on Windows by using a backup-rename-restore
  flow, reducing the chance of losing either the existing destination or the new
  encode if replacement fails.
- Per-job temporary output filenames now match orphaned-temp cleanup and remain
  unique across colliding output paths.
- Scan buffering now deduplicates colliding output paths before enqueueing.
- Jobs that are canceled while finalization is racing now keep a consistent job
  state.
- Zero-byte encoded outputs are always rejected, including configurations that
  bypass quality gates.
- VMAF checks now snapshot configuration before running so they do not hold
  shared config readers during long analysis work.
- FFmpeg subprocesses are killed on drop, and orchestrator cancel bookkeeping
  no longer has the cancel-channel/pending-cancel lock-order deadlock.
- FFmpeg stderr truncation now respects character boundaries, avoiding a panic
  on non-ASCII stderr.

### FFmpeg and hardware behavior

- FFmpeg input and output paths are now passed as `OsStr`, preserving non-UTF-8
  paths on supported platforms.
- Subtitle filtergraph paths now escape single quotes correctly.
- NVENC constant-quality encodes now include `-b:v 0`, preventing an unintended
  bitrate cap.
- QSV lookahead depth now uses `-look_ahead_depth`, and AV1 QSV configuration is
  guarded by detected support.

### Database, filesystem, and settings

- Added indexes for `jobs.output_path` and `logs.job_id`, improving
  scan-collision checks and per-job log retrieval.
- SQLite `VACUUM INTO` backup paths now escape single quotes correctly.
- Daily stats now use the correct SQLite modifier order for local-day
  boundaries.
- Runtime settings writes now serialize config read-modify-write operations to
  prevent lost updates.
- Schedule validation now rejects equal start and end times.
- Windows device-id and disk-space handling now normalizes verbatim and UNC
  paths so drive grouping and free-space checks do not fail open.
- Filesystem browsing now bounds media-hint directory walks and extends the
  sensitive-path denylist for dotfiles, `.ssh`, and system paths such as `/var`.

### Release verification

- Release tests now align with the hardened trusted-proxy behavior and schema
  version 18 so the full local gates pass against the current migrations.

## [0.3.5-rc.2] - 2026-07-04

### Docker GPU diagnostics and permissions

- Docker images now include `vainfo`, matching the Intel/AMD troubleshooting
  docs and making VAAPI validation possible inside the container. This fixes
  the reported `vainfo: command not found` failure when debugging Intel GPU
  passthrough in the published container. (#6)
- `PUID`/`PGID` startup now preserves Docker `group_add` supplemental groups
  when dropping privileges, so unprivileged containers keep access to
  `/dev/dri` render nodes. This supports the common self-hosted pattern of
  running as a media user while adding the host's numeric render GID.
- Docker runtime validation is now enforced in CI and release smoke checks:
  Docker PR builds watch `Dockerfile.runtime`, `entrypoint.sh`, and the runtime
  contract script, then smoke test `vainfo`, `setpriv`, and VAAPI/QSV/NVENC
  encoder presence in the built image.
- `just docker-runtime-contract` now runs the same local runtime-image smoke
  with a temporary build context, including `PUID`/`PGID` supplemental-group
  preservation, so Docker image drift can be caught before release.
- Docker quick-start docs now explain the container-native `/app/config` and
  `/app/data` paths first, then show how `host_path:container_path` bind mounts
  persist those directories on the host. Examples such as
  `/data/alchemist/config:/app/config` now explicitly mean "host storage at
  `/data/alchemist/config`, visible inside the container at `/app/config`."

### Startup safety

- Existing but invalid `config.toml` files now fail startup instead of falling
  back to defaults. This prevents a malformed config from being silently
  replaced by default settings the next time the UI saves configuration.
- Missing configs still enter setup mode in server mode, so first-run Docker and
  binary installs continue to work normally.

### Security and dependencies

- `cargo audit` is now part of `just release-verify`, and the lockfile updates
  `quinn-proto` to the fixed stream-reassembly release, `time` to the fixed
  stack-exhaustion release, and `anyhow` past its downcast warning.
- `sqlx` now disables default features and enables only the SQLite stack
  Alchemist actually uses, so the MySQL backend is never compiled and
  `cargo tree -i rsa` reports the crate is absent from the build graph.
- The one remaining advisory, RUSTSEC-2023-0071 (Marvin timing sidechannel in
  `rsa`), has no fixed release. `rsa` is only an optional dependency of the
  unused `sqlx-mysql` backend and stays in `Cargo.lock` purely because Cargo
  records optional dependencies of graph members even when their feature gate is
  off. It is never compiled or reached, so it is documented and ignored in
  `.cargo/audit.toml` with that rationale rather than left as a false alarm.
- The Rust MSRV is now 1.88 because the fixed `time` release requires it.

### Release process

- Release workflow tag validation now normalizes an optional leading `v` before
  comparing against `VERSION`, so both `v0.3.5-rc.2` and `0.3.5-rc.2` match the
  same release version.
- The release workflow now triggers on numeric version tags as well as `v*`
  tags.
- `scripts/bump_version.sh` now updates only git-tracked `package.json` files,
  so ignored local tool state such as `.mimocode/package.json` cannot interrupt
  a version bump after only some files have been changed.

### Transcoding and fallback behavior

- Hardware encoder open failures that self-heal by retrying on CPU now record
  the failed hardware attempt in the job attempt history. Users can see that a
  GPU path was tried and why the final encode ran on CPU.
- Encoder selection now prefers preserving the requested codec on CPU before
  downgrading to a different GPU codec. For example, an HEVC request on a host
  with only H.264 hardware encode support now uses `libx265` when CPU fallback
  is available instead of silently producing H.264.
- If CPU fallback is unavailable, codec-downgrade GPU fallback remains
  available, preserving the existing escape hatch for hardware-only setups.

### UI and self-hosted reliability

- Optional saved preferences, such as saved job views before any views exist,
  now return an empty value instead of a 404. This removes noisy browser errors
  during normal first-use states.
- The setup wizard now validates manually typed library paths with the server
  before adding them, surfacing missing or unreadable folders immediately
  instead of letting the first scan find nothing.
- The offline banner now checks `/api/health` to determine whether the
  Alchemist server is reachable, rather than relying on browser WAN connectivity
  state. This avoids false "offline" banners on LAN/self-hosted deployments.
- Web fonts are now self-hosted through `@fontsource`, matching the app's
  self-hosted CSP and keeping the UI functional without Google Fonts access.
- Completed job details now round average bitrate display values to whole kbps
  for cleaner presentation.

### Developer workflow

- `just clean` now removes more generated artifacts across docs, web builds,
  web e2e runtime output, native macOS artifacts, Jellyfin plugin build output,
  and conditional WhyTho build targets without tracking the WhyTho workspace.
- Resolved new `clippy` lints (`collapsible_if`, `manual_is_multiple_of`) that
  the current stable toolchain enforces, keeping the `-D warnings` CI gate green
  without changing runtime behavior.

## [0.3.5-rc.1] - 2026-06-24

### Reliability: hardware encoder failures now self-heal

- **VideoToolbox (and any hardware encoder) that fails to open its session now falls back
  to CPU instead of failing the job.** On macOS, a daemon running without a logged-in GUI
  session (LaunchDaemon, SSH, sandbox) cannot create a VideoToolbox session, so every
  encode died with `Could not open encoder … -22` and the job was marked failed as an
  opaque "Transient" error with no recovery. Three fixes: (1) the hardware probe is now
  hardware-only — it no longer passes `-allow_sw 1`, so detection matches the real encode
  command and VideoToolbox is not selected when no hardware session can open; (2) on an
  encoder-open failure the pipeline re-plans onto the CPU encoder (libx265/libx264/SVT-AV1)
  and runs once more before giving up; (3) encoder-open failures are classified as
  permanent (`EncoderUnavailable`), not transient, so they stop retrying and surface an
  actionable, documented reason.

### Error codes and a public error reference

- **Every error now carries a stable code and a docs link.** Job failures, decisions, and
  the typed `AlchemistError` family resolve to a documented code, surfaced in API
  `application/problem+json` responses (`code` + `docs_url`), in the job-detail failure
  panel as a "Learn more" link, and in the logs. A new
  [Error reference](/docs/errors) documents the cause and fix for
  every code.
- Bounded automatic retry with capped backoff for genuinely transient failures (transient
  IO, a full disk that may clear); deterministic failures (corrupt media, encoder-open,
  planner faults) fail fast instead of looping. The opaque "Unknown error: Transient" log
  line is gone.

### Logging

- **Logs are now written to a daily-rotating file** (`~/.config/alchemist/logs/alchemist.log`,
  overridable via `ALCHEMIST_LOG_DIR`) alongside stdout, so they survive restarts and are
  downloadable from the Logs page (and `GET /api/logs/download`).
- Every job log line carries its `job_id` via a tracing span, so a failure is traceable
  end-to-end across analyze → plan → encode → finalize.
- **Secrets are redacted before logs are stored** — API tokens, `Authorization` headers,
  session cookies, and Discord/Slack webhook tokens are masked.

### Auto-updater robustness

- **The self-updater now takes a complete pre-update backup** — both an online database
  snapshot and a copy of `config.toml` — and prunes to the five most recent backup sets so
  the directory does not grow unbounded.
- **Pre-flight checks fail fast**: the updater verifies there is enough free disk space for
  the download and extracted binary and that the install directory is writable *before*
  draining jobs, taking a backup, or downloading anything (`409`/`507` with a clear
  message).
- **The binary swap is now an atomic, same-filesystem rename with a co-located rollback.**
  The new binary is staged beside the current one (the download lives in a temp dir that
  may be on another filesystem) and swapped with `mv -f`; a rollback copy is kept next to
  the binary so an on-disk restore is also atomic. If the updated binary exits during
  startup, the helper restores the previous one and relaunches.

### Convert and UI polish

- **Large Convert uploads no longer abort at 30 seconds.** Uploads stream via a dedicated
  request with no client timeout and a real progress bar; `apiFetch` gained a per-call
  `timeoutMs` override. The Convert status poll now stops once a job reaches a terminal
  state instead of polling forever.
- "Save view" on the Jobs page uses a themed, focus-trapped dialog with inline validation
  instead of a native browser prompt.
- **Page sections survive component errors.** Convert, Settings, Logs, Statistics, and
  Intelligence are wrapped in error boundaries, so a single failing island shows an inline
  error with a reload action instead of a blank page. An offline banner appears when the
  browser loses connectivity.
- **Accessibility and toast polish.** Settings navigation is keyboard-operable (arrow keys
  with a roving tabindex and a real tablist), dialogs trap focus and mark the rest of the
  app inert, and toasts pause auto-dismiss while hovered or focused.

### macOS app

- **Manage API tokens and notification targets natively.** The macOS app can create and
  revoke API tokens and add, test, and remove notification targets (Discord, Gotify, ntfy,
  webhook, Telegram) without leaving the app, and routes Settings to the standard macOS
  Settings window.

## [0.3.4] - 2026-06-22

### Docker & hardware acceleration

- **Intel, AMD, and NVIDIA hardware encoding now works in the Docker image.** The bundled
  FFmpeg was a generic static build compiled without `--enable-vaapi` / `--enable-libvpl` /
  `--enable-nvenc`, so every GPU probe failed with `Unknown encoder` and silently fell back to
  CPU — even when the host's `vainfo` reported a healthy driver. The image now ships
  **jellyfin-ffmpeg**, which bundles the Intel (VAAPI + QSV via oneVPL), AMD (VAAPI), and
  NVIDIA (NVENC) encoders plus the matching runtime. Passing `/dev/dri` (or the NVIDIA
  Container Toolkit) into the container is now enough. (#4)
- Hardware detection now distinguishes "no GPU" from "GPU found but this FFmpeg build can't use
  it." When a render node is discovered but every probe fails with a missing-encoder error, the
  startup logs and **Settings → Hardware** say so explicitly and point at the fix, instead of a
  bare "NO GPU DETECTED."
- Corrected the GPU-passthrough docs. The old examples told everyone to add
  `group_add: [video, render]`, which crashes the container on start (`unable to find group
  render` — that group name doesn't exist inside it) and is unnecessary for the default root
  user. The docs now explain device permissions: the default root container needs only the
  device passed in, and unprivileged (`PUID`/`PGID`) runs use the host's **numeric** render GID.

### Licensing

- Relicensed from GPL-3.0 to **AGPL-3.0-or-later**. Alchemist's web UI, API, and
  daemon are network-facing, so AGPL section 13 now requires anyone running a
  modified Alchemist as a network service to offer that modified source to its
  users — closing the hosted-fork gap GPL-3.0 left open. Nothing changes for
  self-hosters: still free, no paid tier, no license key, no phone-home. The
  `LICENSE` file, `Cargo.toml`, Docker/Homebrew packaging metadata, web and macOS
  About screens, and all documentation were updated to AGPLv3.

### Native macOS app

Closes the 2026-06-11 `native/mac` audit sweep (two P1, five P2, two RG, two UX, one
TD, one FG). The whole sweep is verified by `just mac-check`.

- Live updates work again. SSE frame parsing moved off `URLSession.AsyncBytes.lines`
  (which silently drops the blank-line frame delimiters) onto raw-byte framing inside
  `AlchemistSSEParser`, so progress, status, decision, log, engine, and config events
  reach the UI without a manual refresh. (P1-12)
- The bundled daemon no longer freezes. Its stdout/stderr stream to
  `~/Library/Application Support/Alchemist/daemon.log` instead of undrained pipes that
  blocked the daemon once the 64 KB buffer filled; the log path appears in System and
  its tail surfaces on start/crash failures. (P1-13)
- Daemon lifecycle is supervised: it is terminated when the app quits (no more orphans),
  a `terminationHandler` reports crashes, and bundled mode binds the private port 41737
  with a `/api/ready` probe that adopts an already-running daemon and confirms a real
  bind before reporting Running — instead of trusting whatever owns port 3000. (P2-36,
  P2-40)
- Sessions persist across launches. A single readiness-polling bootstrap routine
  replaces three divergent startup paths and a 700 ms guess; the keychain session token
  is dropped only on a real authentication rejection, not on a cold-launch connection
  race. (P2-37, TD-13)
- The SSE reconnect state machine reports honest state, backs off correctly, and stops
  retrying a dead session (presenting login) instead of hammering every ~2 seconds.
  Jobs tab, sort, direction, and page changes now refetch immediately. (P2-38, P2-39)
- Smaller fixes: a dedicated cookie-free `URLSession` (RG-12), the open job inspector
  refreshes on status change (RG-13), queue shortcuts rebound to ⌘⌥S/⌘⌥P off
  Spotlight-owned ⌘Space (UX-6), and cancelled jobs notify "Encode cancelled" with a
  "Job #id" fallback for off-page jobs (UX-7).
- Remote connection mode is fully wired: switching modes manages the bundled daemon,
  and in remote mode local-path import and drop-to-enqueue are disabled (only
  upload-based Convert reaches the server). (FG-6)

## [0.3.4-rc.2] - 2026-06-06

Begins the focused 0.3.4 trust and adoption cycle. Stable promotion requires a
seven-day RC soak without a new P1/P2 issue.

### Reliability & Safety

- Login and global rate limiting, LAN checks, and trusted-proxy checks now share
  one normalized client-IP resolver. Forwarded headers remain accepted only
  from trusted peers, proxied clients receive independent login buckets, and
  IPv4-mapped IPv6 addresses are normalized consistently. (P2-33, RG-10)
- Large library scans no longer stall the UI. The SQLite pool previously used a
  single shared connection, which serialized every request — including the
  per-request auth session lookup — behind the scan's writes; the pool now
  allows several connections. The scan also writes jobs in chunked transactions
  and reads file settings once per scan instead of once per file, and the jobs
  view coalesces SSE-driven refreshes into a throttled refetch.

### Engine

- Disk-space guardrail: before starting a job, the engine checks free space on
  that job's output filesystem and holds queued jobs (they stay queued and
  retry) when it is below `system.min_free_space_gb` (default 10 GiB; set `0`
  to disable). The hold and reason show in the engine status badge, and an
  optional `disk.space_low` notification fires when the guardrail engages. The
  check fails open when free space cannot be determined. (AUTO-3)

### Distribution

- GitHub releases now populate their body from the matching changelog section.
- A post-publication Release Smoke workflow verifies version output, `selftest`,
  isolated server readiness, published Docker images, and Jellyfin plugin
  loading across available native runners.
- The recommended Docker quick start now uses the stable `latest` image.

### Jellyfin

- The plugin now targets Jellyfin `10.11.10` and is versioned `0.3.4.0`.
- The canonical package and Jellyfin plugin identifier is
  `dev.bybrooklyn.alchemist`.
- RC and stable releases attach `dev.bybrooklyn.alchemist_0.3.4.0.zip`, MD5, and
  SHA-256 assets. Stable releases additionally update the dedicated Jellyfin
  repository feed; RC releases leave the stable feed unchanged.
- Plugin tests now cover scoped connection checks, dry-run enqueue behavior,
  real enqueue requests, event-stream access, path translation, completion
  event parsing, and containing-directory selection.

### Docs

- Corrected the AV1 hardware-encode support matrix across the documentation.
  AV1 *encode* requires NVIDIA RTX 40 (Ada), AMD RDNA 3, or Intel Arc / Meteor
  Lake; no Apple Silicon has an AV1 hardware encoder, so macOS encodes AV1 on
  the CPU (SVT-AV1). HEVC and H.264 support were already accurate and unchanged.

## [0.3.3] - 2026-06-03

Promotes 0.3.3-rc.4 to stable.

### Reliability & Safety

- Batch delete/restart now de-duplicates the requested ids and verifies every id is eligible (not active, archived, or missing) before mutating, so a partially-applicable batch can no longer half-commit — preventing orphaned resume sessions on delete and silent requeues on restart. (P2-34)
- The system self-test now runs a real ffprobe → plan → encode pipeline, exposed both as `POST /api/system/selftest` and the new `alchemist selftest` CLI subcommand; the HTTP path is single-flighted and returns `429 SELFTEST_BUSY` while one is already in progress. (P2-35)
- The self-test "Write Temp" failure path now cleans up its temporary directory instead of leaking it. (RG-11)
- Auth middleware now returns `500 AUTH_BACKEND_UNAVAILABLE` when a session or API-token lookup fails at the database layer, instead of masking a backend outage as a `401`.
- The jobs table endpoint rejects unknown `status` filter tokens with `400 INVALID_JOB_STATUS_FILTER` rather than silently ignoring them.
- Gotify daily-summary delivery now posts to `<server>/message`.

### Docs

- Force the patched `qs` 6.15.2 transitive resolution used by Docusaurus' `webpack-dev-server` tooling, keeping the release audit clean.

### Known Issues

- Login rate limiting keys on the direct socket peer IP. Behind a TLS-terminating reverse proxy this can rate-limit all clients together; configure `trusted_proxies` accordingly. Tracked as P2-33 in `audit.md`; fix planned for the next release.
- IPv4-mapped IPv6 peers (`::ffff:a.b.c.d`) are not normalized in LAN / trusted-proxy classification, which can affect dual-stack hosts. Tracked as RG-10 in `audit.md`.

## [0.3.3-rc.4] - 2026-05-19

### Performance & Reliability

- Stats top-reason trends now use dedicated indexes on `decisions(created_at, action)` and `job_failure_explanations(updated_at)` (schema 16), preventing full table scans on the Statistics page that could leave it loading indefinitely on large libraries.
- The Statistics page now uses `Promise.allSettled` so a slow or failed endpoint never freezes the whole view; partial results render alongside a visible error state.
- The media analyzer now emits a typed factual report with deterministic labels and optional metrics for BPP density, remux-like density, heavy/lossless audio, image/styled subtitles, HDR/color metadata, Dolby Vision side data, interlacing, VFR hints, and missing metadata warnings. This analyzer-only evidence is cached with a new probe-cache schema marker and does not change planner decisions.
- Analyzer metadata now records source chapter counts, and finalization logs a non-fatal job warning if the promoted output has fewer chapters than the source.

### Frontend Platform

- Frontend dependencies were refreshed for Astro 6, React 19, Tailwind CSS 4, TypeScript 6, Framer Motion 12, Lucide React 1, Recharts 3, and Tailwind Merge 3. Tailwind now uses the official Vite plugin, Vite is no longer pinned below Astro 6's required major version, and chart tooltip typings were updated for Recharts 3.
- Docs dependencies now force the patched `ws` 8.20.1 transitive resolution used by Docusaurus' webpack tooling, keeping the release audit clean.

### UX & UI

- Selected color profile persists across all pages and survives navigation. A first-paint script reads a localStorage cache, and a global `ThemeBootstrap` island syncs the server preference and writes it back to the cache.
- About dialog motion now matches the System modal (duration 0.18, easing `[0.22, 1, 0.36, 1]`, smaller travel) and animates out of the About button position when triggered from the header.
- `AboutDialog` `titleCase` now tolerates missing channel/install-type/verification fields instead of crashing on undefined.
- Jobs now support first-pass keyboard shortcuts: `/` focuses job search, `?` opens the shortcut reference, and `Esc` closes it without intercepting text-entry fields.
- Jobs search now matches decision and failure explanation text in addition to file paths, making skip/failure reasons discoverable from the table search box.
- The mobile Dashboard now prioritizes an Active Now panel with active job progress and hides the desktop stats strip on narrow screens.
- The Dashboard now includes a queue-wide ETA panel backed by recent completed encode samples and the current concurrency limit.
- Statistics now includes a Storage reclaimed panel that keeps the raw saved bytes visible and adds an approximate 4 GB movie equivalent.
- Dense job timestamps now use a shared relative-time display with exact local and UTC timestamps available on hover/focus.
- Job rows now expose the existing action menu on right-click, including a Copy input path action for power-user workflows.
- File Settings now shows a conservative Impact panel that summarizes staged output naming, output root, replace-policy, and delete-source changes before save.
- Failure explanations now use a reusable FFmpeg stderr classifier for common disk-full, NVENC resource, pixel-format, corrupt-input, and encoder-parameter signatures.

### Operations

- Schema migration coverage now asserts schema 16 and verifies the new trend indexes against the v0.2.5 upgrade fixture.
- Dashboard e2e brought back into sync with the refreshed About dialog (full update payload shape, hardened version selectors).
- Database backup restore planning now has a dry-run validation endpoint that inspects uploaded `.db.gz` snapshots without mutating the live database.
- Direct binary users can run `--install` or `--install-directory <PATH>` to copy the current executable into a target install directory.
- The raw config editor now has a no-persistence validation endpoint and UI preview with redacted summary counts and high-risk warnings.
- Watch Folders plan preview is covered end-to-end and exposes an accessible preview action per folder.

### Source-Device Engine Mode

- Source-device tracking (PERF-2, schema 14) now drives the Balanced engine mode: a second concurrent job is never claimed from the same physical disk while one is in flight.

### Incremental Scan

- Incremental scan (PERF-3, schema 15) records `watch_dirs.last_scanned_at` and a `media_probe_cache.file_id` identity hint so unchanged files skip re-analysis when path, size, mtime, and inode/volume index all match.

### Data Safety

- `POST /api/jobs/clear-history?status=…` now rejects (or refuses to delete) when the filter parses to no recognised values; previously a single mistyped query parameter could wipe the entire jobs table.

## [0.3.2-rc.2] - 2026-04-29

### Integrations & Automation

- Jellyfin plugin support now has a dedicated `jellyfin` token scope, event-stream access, completed-job detail lookup, reverse path translation, and containing-directory refresh requests.
- Native update checks now support stable, RC, and nightly channels with signed release manifests, direct-binary install eligibility, drain-before-install behavior, and package-manager guidance for Docker/Homebrew/AUR/Windows/source installs.

### Performance & Startup

- Hardware detection cache: successful hardware probes are persisted by OS, architecture, FFmpeg/FFprobe versions, hardware settings, and cache schema version so repeat boots can reuse a valid detection result immediately.
- Hardware detection now refreshes runtime state and the probe log after background detection completes, avoiding a blocking startup path while still updating the UI when hardware changes.
- Database migration coverage now verifies schema version 13, including the `hardware_detection_cache` table, ARR token scope storage, and the `media_probe_cache` table against the v0.2.5 upgrade fixture.

### Conversion & Jobs

- Convert preview now returns a structured source/output/estimate summary alongside the generated FFmpeg command so the UI can explain the planned operation before queueing it.
- Job queue stress coverage now verifies a large queued set can be claimed without duplicate IDs or skipped rows.
- Failure coverage now checks FFmpeg process crashes surface as job failures with logs and no leftover output artifact.

### API & Documentation

- Additional settings, schedule, metrics, readiness, SSE, and ARR webhook failure paths now use the structured `{ error: { code, message } }` API envelope.
- Documentation was refreshed for the current 0.3.2 state: hardware caching, schema version 13, notification quiet hours, ARR ingress, Convert preview summaries, runtime backup, and engine lifecycle semantics.
- Comparison and open-source docs now make the GPLv3/no-paid-tier/no-license-key positioning explicit and contrast it with official competitor pricing, license, server/node, worker, and flow/plugin documentation.

## [0.3.2-rc.1] - 2026-04-24

### Integrations & Automation

- ARR webhook ingress: Sonarr/Radarr Download webhooks can now enqueue imported media through `POST /api/webhooks/arr`.
- ARR-only API tokens: new `arr_webhook` token scope limits webhook credentials to the ARR ingress route.
- ARR path translations: optional `system.arr_path_translations` maps container paths to Alchemist-visible host paths before enqueue.
- Quiet hours for notifications: notification settings now expose local start/end quiet-hour controls and suppress non-failure events during the window.

### Performance & Reliability

- FFprobe result cache: analyzer results are cached by input path, mtime, size, and ffprobe version to avoid repeated probes for unchanged media.
- Database migration coverage now verifies schema version 12, ARR token scope storage, and the `media_probe_cache` table against the v0.2.5 upgrade fixture.

### API & Security

- API error schema v1: high-traffic auth, middleware, settings, system, jobs, and ARR webhook paths now return structured `{ error: { code, message } }` responses.
- API-token docs and OpenAPI now include the `arr_webhook` access level.

### UX & Documentation

- Setup sidebar now shows the full disabled app navigation during first-run setup, including Intelligence and Convert.
- Astro content collections now back the first help-content surface, with Quality settings linking to a VMAF quality-gate help page.
- Configuration, database schema, web-interface, and API docs were updated for ARR webhooks, quiet hours, and probe caching.

## [0.3.1] - 2026-04-21

Consolidates the 0.3.1-rc.1 through 0.3.1-rc.5 release candidates and the
post-rc.5 audit remediation work.

### Reliability & Stability

- Segment-based encode resume: interrupted jobs persist resume sessions and completed segments so restart continues without discarding work.
- Notification target reads/writes preserve the additive migration path, tolerate legacy shapes, and avoid duplicate-delete projection bugs.
- Daily summary delivery retries safely after transient failures and avoids duplicate sends across restart by persisting the last successful day.
- Completed-job detail fails closed on database errors instead of returning partial `200 OK`; encode stat duration fallback uses encoded output, not source.
- Login now returns server errors for real database failures; duplicate notification/schedule rows no longer disappear together from a single delete.

### Jobs & UX

- Manual enqueue: the jobs UI supports enqueueing a single absolute file path through the same backend dedupe and output rules as library scans.
- Queued-job visibility: job detail exposes queue position and processor blocked reasons.
- Attempt-history surfacing: job detail shows encode attempt history with outcome, timing, and captured failure summary.
- `JobManager` refactor ships with dedicated controller/dialog helpers and tighter SSE reconciliation so filtered tables and open modals stay aligned with backend truth.
- Intelligence actions: remux recommendations and duplicate candidates are actionable directly from the Intelligence page.

### Conversion Workflow

- Single-file upload/convert workflow with configurable upload size cap (`conversion_upload_limit_gb`, default 8 GB).
- Converted-download retention is configurable (`conversion_download_retention_hours`, default 1, range 1-24).

### Security & Audit Remediation

- Backend database layer split from a single `db.rs` into the `src/db/` submodule (config, conversion, events, jobs, mod, stats, system, types) to reduce the blast radius of schema or query changes.
- Additional audit findings addressed across `src/server/` handlers — see `audit.md` for item-by-item remediation notes.
- Satisfy newer GitHub clippy lints and CI clippy strictness (`-D clippy::unwrap_used`, `-D clippy::expect_used`).

### Documentation

- Full docs SEO overhaul: frontmatter (title/description/keywords), JSON-LD SoftwareApplication schema, sitemap, robots.txt, and OG social card.
- New pages: Alchemist for Jellyfin, Open Source, AV1 transcoding, Migrating from Tdarr, and alternatives hub with Alchemist vs Tdarr / Alchemist vs FileFlows comparisons.
- New troubleshooting subpages: NVENC not detected, VAAPI not detected, Jellyfin direct-play failing.
- Updated configuration-reference, database-schema, architecture, and web-interface docs to match the current codebase.

### Internal

- `CLAUDE.md` updated for the `db/` module split.

## [0.3.1-rc.5] - 2026-04-16

### Reliability & Stability

- **Segment-based encode resume** — interrupted encode jobs now persist resume sessions and completed segments so restart and recovery flows can continue without discarding all completed work.
- **Notification target compatibility hardening** — notification target reads/writes now preserve the additive migration path, tolerate legacy shapes, and avoid duplicate-delete projection bugs in settings management.
- **Daily summary reliability** — summary delivery now retries safely after transient failures and avoids duplicate sends across restart boundaries by persisting the last successful day.
- **Job-detail correctness** — completed-job detail loading now fails closed on database errors instead of returning partial `200 OK` payloads, and encode stat duration fallback uses the encoded output rather than the source file.
- **Auth and settings safety** — login now returns server errors for real database failures, and duplicate notification/schedule rows no longer disappear together from a single delete action.

### Jobs & UX

- **Manual enqueue flow** — the jobs UI now supports enqueueing a single absolute file path through the same backend dedupe and output rules used by library scans.
- **Queued-job visibility** — job detail now exposes queue position and processor blocked reasons so operators can see why a queued job is not starting.
- **Attempt-history surfacing** — job detail now shows encode attempt history directly in the modal, including outcome, timing, and captured failure summary.
- **Jobs UI follow-through** — the `JobManager` refactor now ships with dedicated controller/dialog helpers and tighter SSE reconciliation so filtered tables and open detail modals stay aligned with backend truth.
- **Intelligence actions** — remux recommendations and duplicate candidates are now actionable directly from the Intelligence page.

## [0.3.1-rc.3] - 2026-04-12

### New Features

#### Job Management Refactor
- **Componentized Job Manager** — extracted monolithic `JobManager.tsx` into a modular suite under `web/src/components/jobs/`, including dedicated components for the toolbar, table, and detail modal.
- **Enhanced Job Detail Modal** — rebuilt the job detail view with better loading states, smoother transitions, and improved information hierarchy for analysis, decisions, and failure reasons.
- **Job SSE Hook** — unified job-related Server-Sent Events logic into a custom `useJobSSE` hook for better state management and reduced re-renders.

#### Themes & UX
- **Midnight OLED+** — enhanced the `midnight` theme with true-black surfaces and suppressed decorative gradients to maximize OLED power savings.
- **Improved Toasts** — toast notifications now feature a high-quality backdrop blur and refined border styling for better visibility against busy backgrounds.

#### Reliability & Observability
- **Engine Lifecycle Specs** — added a comprehensive Playwright suite for validating engine transitions (Running -> Draining -> Paused -> Stopped).
- **Planner & Lifecycle Docs** — added detailed technical documentation for the transcoding planner logic and engine state machine.
- **Encode Attempt Tracking** — added a database migration to track individual encode attempts, laying the groundwork for more granular retry statistics.

#### Hardware & Performance
- **Concurrency & Speed Optimizations** — internal refinements to the executor and processor to improve hardware utilization and address reported speed issues on certain platforms.
- **Backlog Grooming** — updated `TODO.md` with a focus on validating AMF and VAAPI AV1 hardware encoders.

## [0.3.1-rc.1] - 2026-04-08

### New Features

#### Conversion & Library Workflows
- **Experimental Conversion / Remux page** — upload a single file, inspect streams, preview the generated FFmpeg command, run a remux/transcode job through Alchemist, and download the result when complete.
- **Expanded Library Intelligence** — duplicate detection now sits alongside storage-focused recommendation sections for remux-only opportunities, wasteful audio layouts, and commentary/descriptive-track cleanup candidates.

#### Authentication & Automation
- **Named API tokens** — create bearer tokens from Settings with `read_only` or `full_access` access classes. Tokens are only shown once at creation time and stored server-side as hashes.
- **OpenAPI contract** — hand-maintained OpenAPI spec added alongside expanded human API docs for auth, token management, and update-check behavior.

#### Notifications
- **Provider-specific notification targets** — notification settings now use provider-specific configuration payloads instead of the old shared endpoint/token shape.
- **Provider expansion** — Discord webhook, Discord bot, Gotify, generic webhook, Telegram, and SMTP email targets are supported.
- **Richer event model** — notification events now distinguish queue/start/completion/failure plus scan completion, engine idle, and daily summary delivery.
- **Daily summary scheduling** — notifications include a global `daily_summary_time_local` setting and per-target opt-in for digest delivery.

#### Deployment & Distribution
- **Windows update check** — the About dialog now checks GitHub Releases for the latest stable version and links directly to the release download page when an update is available.
- **Distribution metadata generation** — in-repo Homebrew and AUR packaging templates plus workflow rendering were added as the foundation for package-manager distribution.

### Documentation
- **Config path clarity** — docs now consistently describe `~/.config/alchemist/config.toml` as the default host-side config location on Linux/macOS, while Docker examples still use `/app/config/config.toml` inside the container.
- **Backlog realignment** — the backlog was rewritten around current repo reality, marking large newly implemented surfaces as “Implemented / In Progress” and keeping the roadmap automation-first.

## [0.3.0] - 2026-04-06

### Security
- Fixed a critical bug where a config parse failure on a configured instance would re-enable unauthenticated setup endpoints (filesystem browse, settings bundle) for any network client.
- Session cookies are no longer marked `Secure` by default, which was breaking login over plain HTTP/LAN. Opt in with `ALCHEMIST_COOKIE_SECURE=true` for reverse-proxy deployments.
- `/api/fs/*` filesystem browsing is now restricted to loopback connections only during the initial setup flow.
- Proxy header handling hardened with explicit trust configuration for reverse-proxy deployments.

### New Features

#### Library & Encoding
- **Per-library profiles** — each watch folder gets its own transcoding profile. Four built-in presets (Space Saver, Quality First, Balanced, Streaming) are ready to use or customize.
- **Container remuxing** — files already in the target codec but wrapped in MP4/MOV are remuxed to MKV losslessly, skipping a full re-encode.
- **Subtitle sidecar extraction** — text-based subtitle tracks (SRT, ASS, VTT) can be extracted as separate files alongside the output rather than muxed in.
- **Stream rules** — strip audio tracks by title keyword (e.g. commentary tracks), filter by language code, or keep only the default audio track.
- **VMAF quality gating** — encodes scoring below a configurable threshold are rejected and the source is preserved.
- **Library Intelligence** — duplicate detection surfaces files with matching stems across the library.
- **Library Doctor** — health scanning detects corrupt or broken files directly from System Settings.
- **Mirrored output root** — write transcoded files to a separate directory tree that mirrors the source structure, rather than alongside the source.

#### Job Management
- **Skipped tab** — dedicated tab for skipped jobs with structured skip reasons.
- **Archived tab** — cleared completed jobs are preserved in an Archived tab rather than disappearing permanently.
- **Sort controls** — sort the job list by last updated, date added, file name, or file size.
- **Per-job priority** — promote individual jobs up the queue from the job detail panel.
- **Retry countdown** — failed jobs waiting to retry show "Retrying in 47m", updated live every 30 seconds.
- **Structured skip and failure explanations** — skip reasons and failure summaries are stored as structured payloads with a code, plain-English summary, measured values, and operator guidance; surfaced in the job detail panel before the raw FFmpeg log.

#### Engine Control
- **Engine runtime modes** — Background (1 job), Balanced (half CPU count, capped at 4), and Throughput (half CPU count, uncapped). Manual concurrency and thread overrides available in the Advanced panel.
- **Drain mode** — stop accepting new jobs while letting active encodes finish cleanly.
- **Boot auto-analysis** — ffprobe runs on all queued jobs at startup so skip/transcode decisions are pre-computed before the engine starts.

### UI Redesign
- Removed page `h1` headers; replaced the old header block with a thin engine control strip showing the status dot, Start/Pause/Stop, mode pills, About, and Logout in one row.
- Dashboard restructured around a compact stat row, savings summary card, and a larger Recent Activity panel.
- Log viewer groups entries by job into collapsible sections; system-level log lines render inline between groups.
- Setup wizard rebuilt inside the main app shell with a grayed sidebar, 2px solar progress line, and a welcome step (logo + tagline + Get Started) before the admin account form.
- Library selection redesigned around a flat recommendation list with Add buttons, selected-folder chips, and a Browse/manual path option; the old preview panel was removed.
- Statistics page uses recharts `AreaChart` for savings over time and `BarChart` for codec breakdown, replacing custom CSS bars.
- Hardware settings merged into the Transcoding tab. Notifications and Automation merged into one tab.
- Mobile layout: hamburger sidebar overlay, jobs table collapses date/priority columns below `md` breakpoint, stat cards use a 2×2 grid on small screens.
- Font updated from Space Grotesk to DM Sans; sidebar active state uses a left accent bar; border radius scale tightened throughout.
- Design system token compliance pass across all settings components: toggle switches, form labels, and text-on-color elements now use helios tokens exclusively.
- Analyzing job rows show an indeterminate shimmer instead of a static 0.0% label.
- Poll-based job state updates no longer overwrite terminal states that arrived via SSE.

### Reliability & Stability
- Exponential retry backoff for failed jobs: 5 / 15 / 60 / 360 minute delays by attempt count.
- Orphaned temp file cleanup on startup: interrupted encodes and subtitle sidecar temp files no longer accumulate on disk.
- Fixed infinite analysis loop: jobs with an existing decision row are excluded from analysis batches, preventing transcodable jobs from being re-analyzed on every pass.
- Boot analysis processes jobs in batches of 100 from offset 0, fixing a pagination bug where transcodable jobs shifted out of later pages after earlier jobs were decided.
- Engine no longer auto-pauses when the queue empties; it stays Running and picks up new files as the watcher delivers them.
- Analysis semaphore serializes all analysis passes; watcher-triggered passes are dropped (not queued) when a pass is already running.
- Job stall detection added to surface encodes that stop making progress.
- Ctrl+C / SIGTERM exits cleanly after graceful shutdown. Background tasks no longer prevent process exit.
- Log table pruning: configurable retention period (default 30 days) prevents unbounded log growth.
- Auth session cleanup: expired sessions pruned on startup and every 24 hours.
- Resource endpoint caching: `/api/system/resources` cached 500ms to prevent redundant OS probes from multiple open tabs.
- `Drop` guard added to `in_flight_jobs` counter so it decrements correctly even on panic.
- Completed job detail no longer re-runs ffprobe on the source file; `encode_stats` is the authoritative source for post-encode metadata.

### Hardware & Encoding
- **Apple VideoToolbox** — encode commands now include `-allow_sw 1` (software fallback) and `format=yuv420p` (required pixel format), fixing all VideoToolbox encodes on macOS. HEVC output tagged as `hvc1` for Apple device compatibility.
- **Intel Arc** — VAAPI-first detection with `i915`/`xe` driver; QSV retained as last-resort fallback only.
- **Audio planning** — lossless codecs (TrueHD, MLP, DTS-HD, FLAC, PCM) trigger transcoding; standard Atmos/EAC3 at any bitrate now copies through without re-encoding.
- **libopus fallback** — audio transcoding for MKV now checks for `libopus` availability at runtime and falls back to AAC when it is absent (common on macOS FFmpeg builds).
- FFmpeg encode failures write the full error (last 20 lines of stderr) to the job log; failure explanations in the UI include VideoToolbox-specific patterns (`vt_compression`, `mediaserverd`, `no capable devices`).

### Backend Architecture
- Upgraded from Rust 2021 to **Rust 2024 edition**, MSRV set to 1.85.
- `sqlx` upgraded to 0.8 with `runtime-tokio-rustls`; `rand` upgraded to 0.9.
- Removed `async-trait`; all traits use native `async fn`. `trait-variant` added for object-safe `Arc<dyn ExecutionObserver>`.
- `server.rs` split into focused submodules: `auth`, `jobs`, `scan`, `settings`, `stats`, `system`, `sse`, `middleware`, `wizard`.
- `ffprobe` execution moved to `tokio::process::Command` with a 120-second timeout.
- Typed broadcast channels separate high-volume events (progress, logs) from low-volume system events (config, status).
- Poisoned cancellation lock recovery added to the orchestrator; oversized FFmpeg stderr lines truncated before logging.
- Invalid notification event JSON and invalid schedule day JSON now log a warning rather than silently disabling the target or treating it as empty.
- Database connection pool capped; OOM protection added to analysis batch queries via `LIMIT`/`OFFSET` pagination.

### Database
- `decisions` table extended with `reason_code` and `reason_payload_json` for structured skip reason storage.
- `job_failure_explanations` table added for structured failure explanations, with `legacy_summary` fallback for pre-0.3 rows.
- Index on `decisions(reason_code)` and `job_failure_explanations(code)` for fast filtering.
- All databases from v0.2.5 onwards upgrade automatically; no manual migration required.

### CI/CD & Tooling
- Nightly workflow: runs on every push to `master` after checks pass, builds all platforms, publishes `ghcr.io/bybrooklyn/alchemist:nightly` with `{VERSION}-nightly+{short-sha}` versioning.
- Shared reusable `build.yml` workflow so nightly and release builds use identical pipelines.
- `actionlint` added to `just release-check`.
- E2E reliability suite (`just test-e2e`) runs in CI after the frontend check passes.
- Windows contributor workflow documented and validated: `just install-w`, `just dev`, `just check`.
- `just release-check` covers fmt, clippy (`-D warnings -D clippy::unwrap_used -D clippy::expect_used`), tests, actionlint, web verify, docs build, E2E, and backend build in sequence.
- Release binaries ship as `.tar.gz` (Linux/macOS) and `.exe` (Windows), each with a SHA256 checksum. Multi-arch Docker images published for `linux/amd64` and `linux/arm64`.

## [v0.2.9] - 2026-03-06
- Runtime reliability pass: watcher/scanner hardening, resilient event consumers, config reload improvements, and live hardware refresh.
- Admin UX refresh across dashboard, settings, setup, logs, jobs, charts, and system status with stronger error handling and feedback.
- Frontend workflow standardized on Bun, Playwright reliability coverage added under `web-e2e`, and deploy/docs/container updates shipped together.

## [v0.2.8] - 2026-01-12
- Setup wizard auth fixes, scheduler time validation, and watcher reliability improvements.
- DB stability pass (WAL, FK enforcement, indexes, session cleanup, legacy watch_dirs compatibility).
- Build pipeline updates (rustls for reqwest, cross-platform build script, WiX workflow fix).
- Documentation and design philosophy updates.
- More themes!!

## [v0.2.5] - 2026-01-11

###  Fixes
- **Dashboard Crash**: Fixed a critical bug where the dashboard would render as a blank screen if GPU utilization was `null`. Added strict null checks before `toFixed()` calls in `ResourceMonitor.tsx`.
- **Animation Glitch**: Resolved an issue where the "Engine Status" button would fly in from the top-left corner on page navigation. Implemented unique `layoutId` generation using `useId()` to maintain the morph animation while preventing cross-page artifacts.
- **Migration Checksum**: Fixed a startup error caused by a modified migration file. Reverted the original migration to restore checksum integrity and created a new migration for the version bump.

###  Improvements
- **Resource Monitor Layout**: Repositioned the GPU Usage section to appear between "Active Jobs" and "Uptime" for better logical flow.
- **Animation Timing**: Adjusted staggered animation delays in the Resource Monitor to match the new layout order.

###  Documentation
- **Codebase Overview**: Added `codebase_overview.md` explaining the monolith architecture (Rust + API + Frontend) and directory structure.
- **Migration Policy**: Updated `MIGRATIONS.md` to explicitly forbid modifying existing migration files to prevent checksum errors.
- **Walkthrough**: Updated `walkthrough.md` with detailed debugging logs and verification steps for all recent changes.

###  Infrastructure
- **Version Bump**: Updated project version to `0.2.5` in `Cargo.toml`, `web/package.json`, and `VERSION`.
- **Database**: Established `0.2.5` as the new minimum compatible version schema baseline.

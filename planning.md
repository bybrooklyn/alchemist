# Planning

Last updated: 2026-12-11

This file tracks current coordination notes only. Detailed historical execution logs belong in git history, `CHANGELOG.md`, and release notes.

## 1.0.0 Release Evidence (2026-12-11)

Promoted from 1.0.0-rc.3, whose published artifacts passed:

- GitHub `Release Smoke`: Linux, macOS, Windows (native) and Docker.
- Docker image: FFmpeg 8.1.3 (jellyfin-ffmpeg 8.1.3-2); fresh install, setup,
  login, dashboard, one encode, one skip, one intentional failure, one
  notification test send (12/12); five pages load with no console errors.
- Linux x86_64 binary (SHA-256 matches the signed update manifest): the same
  12/12.
- 0.2.x upgrade (v0.2.5 fixture plus a 0.2.9-style config.toml, also without
  config.toml and with `ALCHEMIST_CONFIG_MUTABLE=false`): 71/71, every
  database-held setting kept.
- No React hydration errors over 30 page loads per install (UX-21); legacy
  `jellyfin` API tokens refused, listed and revocable.

Not run: the manual Windows contributor check from `RELEASING.md` (`just
install-w`, `just dev`, `just check` on real Windows). The owner chose to
promote without it; the only Windows evidence is CI's native Windows smoke.
The Jellyfin plugin was discontinued in 1.0.0-rc.3, so its manual install
check no longer applies.

## Current Baseline

- Stable version: `1.0.0`
- Active version: `1.0.0`
- Release line: 1.0.0 (promoted from 1.0.0-rc.3)
- Required orientation files: `AGENTS.md`, `CHANGELOG.md`, `VERSION`
- Living planning sources:
  - `backlog.md` for active and future product work
  - `audit.md` for verified bugs/security/correctness findings
  - `ideas.md` for optional future ideas
  - `native/mac/Docs/swift.md` for the native macOS client specification

## 0.3.5 Stable Cut

Status: cutting `0.3.5` stable directly (2026-09-27) with an explicit soak
waiver — no RC soaked. Contributor issues #9–#12 were merged directly
(2026-09-27, issues closed as fixed); #11 was reconciled with the P1-15
attempted-set guard (keyset cursor + attempted set retained as backstops).

Release focus:

- Bound setup and authenticated library previews so very large or slow roots
  return explicit partial results instead of monopolizing blocking workers.
- Restore the complete browser contract after the saved-view dialog, row-menu
  semantics, and mobile dashboard behavior changed.
- Clear current Rust and frontend dependency advisories without weakening the
  audit policy or raising the supported toolchain floor unnecessarily.
- Keep release metadata, changelogs, canonical agent guidance, and package
  versions synchronized for `0.3.5`.
 - Qualify the built artifacts and integrations before any stable claim.

Release gates:

- `just release-check` must pass before the stable tag.
- Await the contributor PR for #9–#12, review it (notably the #11 keyset
  paging vs the P1-15 attempted-set guard in `analyze_pending_jobs_boot`),
  and merge it to `master` before tagging.
- GitHub CI, Nightly, Release, and Release Smoke must be green for the exact
  commit and published artifacts.
- Fresh-install and upgrade smoke plus install-from-feed Jellyfin validation
  remain required against the final artifacts.
- Windows, Docker, notification, encode/skip/failure, and real-hardware claims
  remain evidence-gated until those environments have been exercised.
- The stable Jellyfin feed must continue to reference stable releases only.

Latest local validation (2026-09-27):

- New fixes since the 0.3.5 stable-prep: SEC-3 (CSP drops `script-src
  'unsafe-inline'`, theme bootstrap externalized, `check_csp_baseline.py`
  added to `just check` / `just release-verify`), SEC-4 (notification
  secrets write-only with sentinel restore on test/bundle paths, SSE
  payload redacted), TD-25 (serialized concurrency adjustment), RG-21
  (atomic config projection). Each ships a regression test.
- `cargo fmt --check`, strict Clippy, `cargo check`, 361 Rust/integration
  tests, `cargo audit` (only the two standing allowed yanked-transitive
  warnings), API + CSP + Docker runtime contracts, web typecheck and
  production build: all green. `just mac-check` remains environment-blocked
  (CommandLineTools lacks the SwiftUI macro plugin; no Swift files touched).
- E2E: the release `test:reliability` set passes 43/43 on the final tree.
  A first attempt failed 40/43 because the strict CSP blocked Astro's
  build-injected island scripts (blank React islands on every page); fixed
  with per-response nonces injected at serve time, covered by new unit and
  handler tests plus the extended `check_csp_baseline.py`.

Previous local validation (2026-09-18):

- `just release-check` - passed Rust fmt, strict Clippy, locked all-target
  check, and 356 Rust/integration tests; Rust and Bun vulnerability audits;
  actionlint; API, Docker runtime, and documentation contracts; frontend
  typecheck and production build; 43 Playwright reliability tests; and the
  Jellyfin build plus 10 tests.
- The release gate initially exposed RUSTSEC-2026-0285 and current frontend
  advisories. The final lockfiles use `rustls` 0.23.45, Astro 7.3.3, and
  patched frontend overrides; the final Rust and Bun audits report no
  vulnerabilities. Rust audit retains two allowed yanked-transitive warnings
  for `chacha20` 0.10.1 and `spin` 0.9.8.

Previous local validation (2026-08-08):

- `just check-web` - passed all 98 Playwright tests after web typecheck and build.
- `just release-check` - passed Rust fmt/clippy/check and 349 tests, Rust and Bun
  audits, actionlint, API and Docker runtime contracts, web/docs verification,
  43 E2E reliability tests, and the Jellyfin build plus 10 tests.
- `just build` - built the production frontend, optimized Rust binary, and
  native macOS package.
- `python3 scripts/release_smoke.py --binary ./target/release/alchemist
  --expected-version 0.3.5-rc.4` - passed isolated version, startup, migration,
  self-test transcode, and output verification.

## Package Refresh / Release Check Pass

Status: dependency refresh validated on 2026-05-19. Rust packages are updated to the latest versions resolvable under the repository `rust-version = "1.85"` floor; web, docs, e2e, and Jellyfin package manifests/locks have been refreshed.

Breaking-change fixes landed in this pass:

- Axum route parameters now use the 0.8 `{id}` / `{*file}` syntax, and the API-contract checker accepts the canonical v1 job-delete path.
- Reqwest 0.13 uses the `rustls` and `query` features instead of the removed `rustls-tls` feature.
- Rand 0.10 imports and OS RNG usage were updated for the new traits/types.
- SHA-2 0.11 digest output is hex-encoded explicitly where lower-hex formatting was removed.
- Docs TypeScript 6 config suppresses the known `baseUrl` deprecation, matching the web config.
- Bun audit overrides were raised for `devalue` and `webpack-dev-server`.
- Docs now force transitive `ws` resolution to `8.20.1` so both Docusaurus' webpack-dev-server and bundle-analyzer paths clear the current audit advisory.

Latest validation:

- `cargo upgrade --incompatible allow --recursive true --dry-run` - no further manifest changes.
- `bun outdated` in `web`, `docs`, and `web-e2e` - no outdated packages reported.
- `dotnet list ... package --outdated` for both Jellyfin projects - no updates reported from NuGet.
- `bunx playwright install chromium` refreshed the browser cache for `@playwright/test` 1.60.0.
- `just release-check` - passed on 2026-05-19 after the docs `ws` override, covering Rust fmt/clippy/check/tests, actionlint, API contract, web verify/audit, docs build/audit, E2E reliability, and Jellyfin build/tests.

### Dependency Refresh Follow-up (2026-07-26)

- Root Rust dependencies and lockfile were refreshed, including `sysinfo` 0.38,
  `ed25519-dalek` 3, and `base64` 0.23; root check, strict clippy, and the
  complete Rust test suite passed before the final disk-pressure rerun.
- Web and E2E packages were refreshed to Astro 7 / React integration 6 and
  Playwright 1.62. TypeScript remains pinned to 6.0.3 because TypeScript 7
  currently breaks Astro's checker; web typecheck, Astro check/build, and Bun
  audit pass.
- WhyTho dependencies and standalone lockfiles were refreshed. Workspace
  default-feature checks and all non-benchmark workspace tests pass; the
  optional `libdav1d-sys` all-features check still requires host `meson` and
  `ninja`, and the existing Opus benchmark has an invariant panic.
- `just release-check` reached the Rust/web/docs/API gates, but its final rerun
  was stopped by local `ENOSPC` failures in temp-file tests after rebuilding
  the root target alongside Playwright browser assets. Generated targets were
  cleaned afterward; no source test assertion failure was observed in that
  rerun.

## Roadmap Execution Pass

Status: in progress from the broad referenced-docs plan. Work should land as small vertical slices with docs and targeted tests before moving to the next item.

Completed in this pass:

- `F-2` library plan preview follow-through: Watch Folders has an accessible dry-run Preview action backed by `/api/v1/library/preview`, with e2e coverage and roadmap docs updated from future to shipped first cut.
- `UX-2` jobs keyboard shortcuts first cut: `/` focuses jobs search, `?` opens the jobs-page shortcut reference, and `Esc` closes it. The handler ignores text-entry fields so normal typing is not intercepted.
- `UX-3` jobs explanation search first cut: the existing jobs table search now matches file paths, decision explanations, reason codes, and failure explanations.
- `UX-6` mobile dashboard first cut: narrow screens now show an Active Now panel with active job progress and hide the desktop stats strip.
- `UX-9` file-settings impact first cut: File Settings now summarizes staged output naming, output root, replace-policy, delete-source, and future-job effects before save.
- `UX-10` storage reclaimed first cut: Statistics now shows the raw saved storage plus an approximate 4 GB movie equivalent.
- `UX-12` aggregate queue ETA first cut: Dashboard now shows remaining queue work and a recent-throughput ETA from `/api/v1/stats/queue-eta`.
- `POL-6` timestamp first cut: shared `TimeDisplay` now renders relative dense timestamps with exact local and UTC values on hover/focus in the jobs table and attempt history.
- `POL-7` FFmpeg stderr explanation first cut: a table-driven classifier now recognizes common disk-full, NVENC resource, pixel-format, corrupt-input, and encoder-parameter signatures.
- `POL-2` jobs context-menu first cut: right-click opens the row action menu at the cursor and supports Copy input path.
- `OP-3` restore validation first cut: `/api/v1/system/backup/validate-restore` checks uploaded `.db.gz` snapshots and returns schema/job metadata without touching the live database.
- `OP-4` self-install first cut: `--install` and `--install-directory <PATH>` copy the current executable into a target binary directory, with focused CLI coverage.
- `OP-6` config validation first cut: `/api/v1/settings/config/validate` parses candidate TOML without persistence and the Config editor shows a redacted validation preview.
- `ENC-2` chapter preservation first cut: analyzer metadata records source chapter counts, and finalization logs a non-fatal job warning when an output loses chapters.

Latest validation:

- `cd web && bun run typecheck` - passed.
- `cargo test get_jobs_filtered_search_matches_paths_decisions_and_failures --lib` - passed.
- `cd web-e2e && bunx playwright test tests/job-tabs.spec.ts` - 6 passed.
- `cd web-e2e && bunx playwright test tests/job-tabs.spec.ts tests/jobs-success.spec.ts` - 16 passed.
- `cd web-e2e && bunx playwright test tests/dashboard-ui.spec.ts` - 6 passed.
- `cd web-e2e && bunx playwright test tests/savings-overview.spec.ts` - 2 passed.
- `cd web-e2e && bunx playwright test tests/jobs-success.spec.ts` - 11 passed.
- `cargo test queue_eta_uses_recent_encode_samples_and_concurrency --lib` - passed.
- `python3 scripts/check_api_contract.py` - passed, 88 v1 routes documented.
- `cd web-e2e && bunx playwright test tests/dashboard-ui.spec.ts` - 7 passed.
- `cargo test restore_validation --lib` - 2 passed.
- `python3 scripts/check_api_contract.py` - passed, 89 v1 routes documented.
- `cd docs && bun run build` - passed.
- `cd web && bun run typecheck` - passed.
- `cd web-e2e && bunx playwright test tests/settings-success.spec.ts` - 6 passed.
- `cargo test --lib media::analyzer --quiet` - 13 passed.
- `cargo test chapter_preservation_warning_only_when_output_loses_chapters --lib` - passed.
- `cd docs && bun run build` - passed.
- `cargo test explanations --lib` - 7 passed.
- `cd web && bun run typecheck` - passed.
- `cd docs && bun run build` - passed.
- `cargo test install_binary_copies_current_executable_to_custom_directory --bin alchemist` - passed.
- `cd docs && bun run build` - passed.
- `cargo test raw_config_validate_returns_summary_without_persisting --lib` - passed.
- `python3 scripts/check_api_contract.py` - passed, 90 v1 routes documented.
- `cd web && bun run typecheck` - passed.
- `cd web-e2e && bunx playwright test tests/settings-success.spec.ts` - 7 passed.
- `cd docs && bun run build` - passed.
- `cd web && bun run typecheck` - passed.
- `cd web-e2e && bunx playwright test tests/library-intake.spec.ts` - 5 passed.
- `cd docs && bun run build` - passed.
- `just check-rust` - passed fmt, strict clippy, and cargo check.
- `just check-web` - passed web install/typecheck/build and 92 Playwright tests.
- `cd docs && bun run build` - passed.
- `just check-web` - passed web typecheck/build and 88 Playwright tests.

## Analyzer Metadata Improvement Pass

Status: analyzer-only implementation validated locally. Serialization compatibility, label/metric coverage, probe-cache behavior, and strict Rust checks are green. Library Intelligence/UI consumption remains intentionally deferred because current job persistence stores `MediaMetadata`, not full `MediaAnalysis.analysis_report`.

Scope accepted on 2026-05-16:

- Quiet internal improvement only. Do not introduce a branded "Smart Detection" product surface or rename existing Analyzer / Planner / Library Intelligence concepts.
- Keep the first pass analyzer-only: improve FFprobe-derived facts, deterministic factual labels, warnings, and metrics that later planner or intelligence work can consume.
- Store the first pass in `MediaAnalysis` and its serialized cache footprint only. No new database table, migration, endpoint, or UI surface for this slice.
- Preserve current planner behavior. Do not change skip/remux/transcode decisions, enqueue behavior, execution, finalization, replacement policy, or Library Intelligence UI in this pass.
- Defer sampled/expensive probes: cropdetect, complexity/grain probes, VMAF pre-flight, decode spot checks, OCR, and Jellyfin/client prediction.

Implementation shape:

- Add a typed analyzer report to `MediaAnalysis`:
  - `analysis_report: AnalyzerReport` with `#[serde(default)]`.
  - `AnalyzerReport { labels: Vec<AnalyzerLabel>, metrics: AnalyzerMetrics }`.
  - `AnalyzerReport`, `AnalyzerMetrics`, and all new fields must implement `Default`.
- Define `AnalyzerLabel` as a `snake_case` enum of factual classifications only:
  - Density and container facts: `high_bpp_density`, `low_bpp_density`, `remux_like_density`.
  - Audio facts: `heavy_audio`, `lossless_audio`.
  - Subtitle facts: `image_subtitle`, `styled_subtitle`.
  - HDR/color facts: `hdr_metadata`, `bt2020_without_transfer`, `dolby_vision_metadata`.
  - Structure/playback metadata facts: `interlaced_metadata`, `variable_frame_rate_hint`.
  - Existing warning mirrors: `missing_video_bitrate`, `missing_container_bitrate`, `missing_duration`, `missing_fps`, `missing_bit_depth`, `unrecognized_pixel_format`.
- Keep product-policy conclusions out of analyzer labels:
  - Do not add `manual_review`, `not_worth_processing`, `direct_play_friendly`, `browser_audio_incompatible`, `storage_win`, or numeric risk/waste/compatibility scores in this pass.
  - Those decisions belong in a later planner or Library Intelligence pass after the analyzer facts are stable.
- Define `AnalyzerMetrics` with optional measured fields:
  - `raw_bpp`, `normalized_bpp`, `estimated_container_bitrate_bps`, `audio_bitrate_share`.
  - `video_stream_count`, `audio_stream_count`, `subtitle_stream_count`, `image_subtitle_count`, `text_subtitle_count`.
  - `hdr_metadata_present`, `has_bt2020_metadata`, `has_missing_color_transfer`.
  - `fps_from_average_rate`, `fps_from_frame_count`.
- Populate the report in `FfmpegAnalyzer::analyze` after `MediaMetadata`, `warnings`, and `confidence` are known.
- Use pure helper functions for report construction so tests can cover labels and metrics without spawning FFprobe.
- Extend the existing FFprobe `-show_entries` list only for cheap metadata needed by this report. If a field is not available from the normal probe path, leave the label or metric absent rather than spawning a new subprocess.
- Keep all labels explainable from measured metadata. A future UI should be able to show "why this label exists" without reverse-engineering planner logic.

Validation targets:

- Unit tests for pure classification helpers:
  - high and low BPP density
  - remux-like density
  - estimated container bitrate fallback, including the no-video-bitrate case where density labels stay absent
  - heavy and lossless audio labels across all audio streams
  - image, text, and styled subtitle counts
  - stream counts and aggregate audio bitrate share
  - HDR and BT.2020 metadata labels
  - Dolby Vision side-data label using `stream_side_data`
  - legacy-compatible FPS selection so planner behavior does not drift
  - missing metadata labels mirrored from every `AnalysisWarning`
  - legacy `MediaAnalysis` JSON without `analysis_report`
  - partial `AnalyzerReport` JSON with missing nested fields
- Targeted Rust checks after implementation: analyzer tests, probe-cache tests, and `just check-rust`.
- No migration test is required unless the scope changes to add schema.

Latest validation in this resumed pass, 2026-05-18:

- `cargo test --lib media::analyzer --quiet` - 12 passed
- `cargo test --lib probe_cache --quiet` - 4 passed
- `cargo test --lib --quiet` - 258 passed
- `cargo clippy --all-targets --all-features -- -D warnings -D clippy::unwrap_used -D clippy::expect_used` - passed
- `cargo test --test integration_ffmpeg_minimal --quiet` - 7 passed
- `just check-rust` - passed fmt, strict clippy, and cargo check

## Current Cleanup / Integration Pass

Scope accepted on 2026-05-12:

- Remove approved local/generated junk and ignore it going forward.
- Remove the existing placeholder browser icon file and every reference to it.
- Keep MCP read-only and protocol-correct for v1.
- Turn the Jellyfin skeleton into a compileable plugin with a library-event hook and completed-job refresh path.
- Consolidate root markdown without disrupting the clean native/mac separation in `native/mac/Docs/swift.md`.

Validation targets:

- The placeholder icon asset/reference grep returns no matches.
- `cargo test mcp --lib` passes.
- `dotnet build integrations/jellyfin/Alchemist.Jellyfin/Alchemist.Jellyfin.csproj` passes.
- `dotnet test integrations/jellyfin/Alchemist.Jellyfin.Tests/Alchemist.Jellyfin.Tests.csproj` passes.
- Broader Rust/web checks should run before release handoff because this checkout already contains large unrelated WIP.

Latest validation in this cleanup/integration pass, 2026-05-18:

- Placeholder icon/reference grep returned no matches.
- `cargo test mcp --lib --quiet` - 7 passed
- `dotnet build integrations/jellyfin/Alchemist.Jellyfin/Alchemist.Jellyfin.csproj` - passed with 0 warnings and 0 errors
- `dotnet test integrations/jellyfin/Alchemist.Jellyfin.Tests/Alchemist.Jellyfin.Tests.csproj` - 6 passed
- `just check-web` - passed typecheck, Astro build, and 85 Playwright tests
- `just check` - passed Rust fmt/clippy/check, API contract, frontend typecheck/build, and native macOS checks

## Recently Shipped Queue Snapshot

These items are implemented and should be treated as product surface needing maintenance, tests, and docs sync rather than future planning:

- `MIG-3`: v1 structured API error envelope across high-traffic server paths.
- `INT-3`: ntfy notification target support.
- `AUTO-2`: notification quiet hours v1.
- `IMPR-1`: Astro content collection foundation.
- `PERF-1`: ffprobe result cache foundation.
- `INT-1`: Sonarr/Radarr ARR webhook ingress with scoped token and path translations.

## Near-Term Candidates

- Complete the `0.3.4-rc.2` soak and capture real install/configuration feedback.
- Validate the stable Jellyfin feed against `jellyfin/jellyfin:10.11.10` before
  promoting `0.3.4`.
- Keep setup and Settings research open; do not redesign either surface from
  assumptions alone.
- If feedback does not reveal a higher-priority problem, implement `AUTO-3`
  disk-space guardrails after 0.3.4.

---
title: Observability
description: Prometheus metrics and structured logging for Alchemist.
---

Alchemist exposes operational data in two complementary forms:

- A **Prometheus `/metrics` endpoint** for scraping into Grafana, VictoriaMetrics, or any Prometheus-compatible TSDB.
- **Structured JSON logs** for ingestion into Loki, Elasticsearch, or Datadog.

Both are off by default — a default install behaves exactly as it always has.

## Prometheus `/metrics`

Enable scraping by setting `metrics_enabled = true` under `[system]` in your `config.toml`:

```toml
[system]
metrics_enabled = true
```

The endpoint then responds on the main Alchemist HTTP port (`3000` by default):

```bash
curl http://localhost:3000/metrics
```

### LAN-only access

`/metrics` is **not** authenticated, by design — Prometheus scrape configurations
expect either an unauthenticated endpoint or bearer auth, and the simpler option
matches typical homelab deployments. To compensate, Alchemist refuses requests
from anything outside the local network with `403 METRICS_LAN_ONLY`.

If Prometheus runs behind a reverse proxy, list the proxy IP in
`[system].trusted_proxies` so the resolved `X-Forwarded-For` address — not the
proxy itself — is what the LAN check evaluates. Until the proxy is listed,
requests that arrive with forwarding headers (`X-Forwarded-For`, `X-Real-IP`,
`Forwarded`) from an unlisted peer get `403 METRICS_LAN_ONLY`, because the real
client behind the proxy is unknown. A scraper that connects to Alchemist
directly is unaffected.

### Exposed metrics

| Metric | Type | Labels | Description |
|--------|------|--------|-------------|
| `alchemist_jobs_total` | Gauge | `status` | Non-archived jobs grouped by status (`queued`, `analyzing`, `encoding`, `remuxing`, `resuming`, `completed`, `skipped`, `failed`, `cancelled`). Every status is always present, with 0 when it has no jobs. |
| `alchemist_completed_jobs_total` | Gauge | — | Snapshot of completed, non-archived jobs. |
| `alchemist_bytes_saved_total` | Gauge | — | Bytes saved across completed, non-archived encodes. Clearing completed jobs lowers it. |
| `alchemist_encodes_completed_total` | Counter | `codec` | Successful encodes since process start, broken down by output codec. |
| `alchemist_encode_duration_seconds` | Histogram | `codec` | Encode wall-time distribution. Buckets: 10s → 4h. |
| `alchemist_pipeline_errors_total` | Counter | `code` | Job failures since process start, labelled by structured failure code. |
| `alchemist_encoder_selections_total` | Counter | `encoder`, `backend` | Encode attempts started since process start, by FFmpeg encoder (`hevc_nvenc`, `libsvtav1`, …) and backend (`nvenc`, `qsv`, `vaapi`, `amf`, `videotoolbox`, `cpu`). Remuxes are not counted. |

Counters and histograms reset on restart; gauges reflect the live database
state.

A job that falls back from a hardware encoder to the CPU counts once for each,
so this query shows hardware acceleration quietly failing:

```promql
sum by (backend) (increase(alchemist_encoder_selections_total[1h]))
```

### Example `scrape_configs`

```yaml
scrape_configs:
  - job_name: alchemist
    metrics_path: /metrics
    scrape_interval: 30s
    static_configs:
      - targets: ['alchemist.lan:3000']
```

## Structured JSON logging

For log ingestion pipelines, run Alchemist with one structured log line per
event:

```bash
ALCHEMIST_LOG_FORMAT=json alchemist
```

Each line is a self-contained JSON object — `timestamp`, `level`, `message`,
`target`, and any spans / fields attached via `tracing` — making it safe to
pipe directly into Loki, Vector, Filebeat, or Fluent Bit.

Alternatively, set it permanently in your `config.toml`:

```toml
[system]
log_format = "json"
```

The environment variable wins when both are set.

### Sample Loki query

To filter for failures:

```logql
{job="alchemist"} | json | level="ERROR"
```

To watch a specific job:

```logql
{job="alchemist"} | json | job_id="1234"
```

Lines logged while a job is being worked on carry its `job_id` at the top level
(via a `tracing` span), so a single encode is traceable end-to-end across
analyze → plan → encode → finalize. Encodes on the separate CPU lane also carry
`lane: "cpu"`.

## Log file

In addition to stdout, Alchemist writes a **daily-rotating log file** so logs
survive a restart:

```
~/.config/alchemist/logs/alchemist.log        # rotates to alchemist.log.YYYY-MM-DD
```

- Override the directory with `ALCHEMIST_LOG_DIR` (it otherwise follows
  `ALCHEMIST_DATA_DIR`, beside the database).
- Download the current log from the web UI (**Logs → Download**) or
  `GET /api/logs/download`.
- **Secrets are redacted** before logs are stored: API tokens, `Authorization`
  headers, session cookies, and Discord/Slack webhook tokens are masked as `***`.

## Updating safely

The self-updater takes a complete pre-update backup before applying anything — an
online database snapshot **and** a copy of `config.toml` — under
`~/.config/alchemist/temp/updates/` (the five most recent sets are retained). It
also pre-flights free disk space and install-directory writability, and swaps the
binary with an atomic same-filesystem rename plus a co-located rollback that is
restored automatically if the new binary fails to start.

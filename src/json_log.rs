//! JSON log lines that carry their span's fields.
//!
//! `tracing-subscriber` writes one JSON object per event, but the fields of the
//! surrounding spans go into a nested `span` object (or are left out). The
//! per-job span is what holds `job_id`, so [`SpanFieldsJson`] copies span fields
//! to the top level of each line, where log tools can filter on them directly.

use serde_json::{Map, Value};
use std::fmt;
use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::{
    FmtContext, FormatEvent, FormatFields, FormattedFields,
    format::{JsonFields, Writer},
};
use tracing_subscriber::registry::LookupSpan;

/// Wraps the JSON event format and adds the fields of every enclosing span to
/// the top level of the line. The event's own fields win over a span's, and an
/// inner span wins over an outer one.
pub struct SpanFieldsJson<E> {
    inner: E,
}

impl<E> SpanFieldsJson<E> {
    pub fn new(inner: E) -> Self {
        Self { inner }
    }
}

impl<S, E> FormatEvent<S, JsonFields> for SpanFieldsJson<E>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    E: FormatEvent<S, JsonFields>,
    JsonFields: for<'a> FormatFields<'a>,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, JsonFields>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut line = String::new();
        self.inner
            .format_event(ctx, Writer::new(&mut line), event)?;

        let mut span_fields = Vec::new();
        if let Some(scope) = ctx.event_scope() {
            for span in scope {
                if let Some(fields) = span.extensions().get::<FormattedFields<JsonFields>>()
                    && let Ok(fields) = serde_json::from_str::<Map<String, Value>>(&fields.fields)
                {
                    span_fields.push(fields);
                }
            }
        }

        writer.write_str(&with_span_fields(line, span_fields))
    }
}

/// Appends the span fields that `line` does not already have. The line itself is
/// kept as written, so its field order does not change.
fn with_span_fields(line: String, span_fields: Vec<Map<String, Value>>) -> String {
    if span_fields.iter().all(Map::is_empty) {
        return line;
    }
    let Ok(mut present) = serde_json::from_str::<Map<String, Value>>(&line) else {
        return line;
    };
    let Some(body) = line.trim_end().strip_suffix('}') else {
        return line;
    };

    let mut out = body.to_string();
    for (key, value) in span_fields.into_iter().flatten() {
        if present.contains_key(&key) {
            continue;
        }
        if !present.is_empty() {
            out.push(',');
        }
        out.push_str(&format!("{}:{value}", Value::from(key.as_str())));
        present.insert(key, value);
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex, PoisonError};
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture(log: impl FnOnce()) -> Result<Vec<Map<String, Value>>, serde_json::Error> {
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_writer(move || writer.clone())
                .json()
                .flatten_event(true)
                .with_current_span(false)
                .with_span_list(false)
                .map_event_format(SpanFieldsJson::new),
        );
        tracing::subscriber::with_default(subscriber, log);
        let bytes = buffer
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(serde_json::from_str)
            .collect()
    }

    #[test]
    fn events_inside_a_job_span_carry_its_fields() -> Result<(), serde_json::Error> {
        let lines = capture(|| {
            let outer = tracing::info_span!("job", job_id = 1234_i64, lane = "cpu");
            let _outer = outer.enter();
            tracing::info!("encoding");
            let inner = tracing::info_span!("step", lane = "gpu", note = "a \"quoted\" note");
            let _inner = inner.enter();
            tracing::warn!(attempt = 2, "retrying");
        })?;

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["message"], "encoding");
        assert_eq!(lines[0]["level"], "INFO");
        assert_eq!(lines[0]["job_id"], 1234);
        assert_eq!(lines[0]["lane"], "cpu");
        assert_eq!(lines[1]["job_id"], 1234);
        assert_eq!(lines[1]["lane"], "gpu", "the inner span wins");
        assert_eq!(lines[1]["note"], "a \"quoted\" note");
        assert_eq!(lines[1]["attempt"], 2);
        Ok(())
    }

    #[test]
    fn event_fields_win_and_lines_outside_spans_are_unchanged() -> Result<(), serde_json::Error> {
        let lines = capture(|| {
            tracing::info!("no span");
            let span = tracing::info_span!("job", job_id = 1_i64);
            let _span = span.enter();
            tracing::info!(job_id = 2_i64, "about another job");
        })?;

        assert!(!lines[0].contains_key("job_id"));
        assert_eq!(lines[0]["message"], "no span");
        assert_eq!(lines[1]["job_id"], 2);
        Ok(())
    }
}

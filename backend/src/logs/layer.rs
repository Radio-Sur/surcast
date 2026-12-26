//! Turns `tracing` events into log entries.

use std::fmt::Debug;
use std::sync::Arc;

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Layer;

use super::entry::{Entry, Level, Source, STATION_FIELD};
use super::store::{LogStore, OWN_TARGET};

pub struct PanelLayer(pub Arc<LogStore>);

#[derive(Default)]
struct Fields {
    message: String,
    /// The real one of messages that came through the `log` crate.
    target: Option<String>,
    values: Map<String, Value>,
}

impl Fields {
    fn insert(&mut self, field: &Field, value: Value) {
        self.values.insert(field.name().to_owned(), value);
    }
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.record_str(field, &format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => value.clone_into(&mut self.message),
            "log.target" => self.target = Some(value.into()),
            name if name.starts_with("log.") => {}
            // Background tasks log an `Option`.
            STATION_FIELD => match value.strip_prefix("Some(").map_or(value, |value| value.trim_end_matches(')')) {
                "None" => {}
                station => self.insert(field, station.into()),
            },
            _ => self.insert(field, value.into()),
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if !field.name().starts_with("log.") {
            self.insert(field, value.into());
        }
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.insert(field, value.into());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, value.into());
    }
}

/// The fields of a span, for the events within it.
struct SpanFields(Map<String, Value>);

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for PanelLayer {
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, context: Context<'_, S>) {
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        if let Some(span) = context.span(id) {
            span.extensions_mut().insert(SpanFields(fields.values));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, context: Context<'_, S>) {
        let mut fields = Fields::default();
        values.record(&mut fields);
        if let Some(span) = context.span(id) {
            if let Some(SpanFields(known)) = span.extensions_mut().get_mut() {
                known.extend(fields.values);
            }
        }
    }

    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target() == OWN_TARGET {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        // The event itself knows best, then the innermost span.
        for span in context.event_scope(event).into_iter().flatten() {
            if let Some(SpanFields(outer)) = span.extensions().get() {
                for (name, value) in outer {
                    if !fields.values.contains_key(name) {
                        fields.values.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        let level = match *metadata.level() {
            tracing::Level::ERROR => Level::Error,
            tracing::Level::WARN => Level::Warn,
            tracing::Level::INFO => Level::Info,
            tracing::Level::DEBUG => Level::Debug,
            tracing::Level::TRACE => Level::Trace,
        };
        let target = fields.target.unwrap_or_else(|| metadata.target().to_owned());
        self.0.record(Source::App, Entry::new(level, target, fields.message, fields.values));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use serde_json::json;
    use tracing_subscriber::layer::SubscriberExt;
    use uuid::Uuid;

    use super::*;
    use crate::logs::entry::Filter;

    /// What the log contains after `work`, oldest first.
    fn logged(store: &Arc<LogStore>, work: impl FnOnce()) -> Vec<Entry> {
        let subscriber = tracing_subscriber::registry().with(PanelLayer(store.clone()));
        tracing::subscriber::with_default(subscriber, work);
        store.flush();
        let page = store.search(Source::App, &Filter::default(), None, 100, &AtomicBool::new(false));
        page.entries.into_iter().rev().collect()
    }

    #[test]
    fn events_keep_their_fields_and_learn_the_station_from_spans() {
        let dir = tempfile::tempdir().unwrap();
        let store = LogStore::open(dir.path());
        let (station, inner) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let entries = logged(&store, || {
            let _span = tracing::info_span!("station", station_id = %station, uri = "/api/x?token=hunter2").entered();
            tracing::warn!(target: "surcast_backend::test", attempts = 3, late = true, "connecting to {}", "http://a:hunter2@b/");
            tracing::error!(station_id = ?Some(inner), "failed");
            tracing::info!(station_id = ?None::<Uuid>, "done");
        });
        let [warning, error, info] = entries.as_slice() else {
            panic!("three entries: {entries:?}");
        };
        assert_eq!((warning.level, warning.target.as_str()), (Level::Warn, "surcast_backend::test"));
        assert_eq!(warning.message, "connecting to http://***@b/");
        assert_eq!(
            Value::from(warning.fields.clone()),
            json!({ "attempts": 3, "late": true, "station_id": station.to_string(), "uri": "/api/x?token=***" })
        );
        assert_eq!(error.fields["station_id"], inner.to_string());
        assert_eq!(info.fields["station_id"], station.to_string());

        // The same in the files.
        for file in store.files(Source::App).unwrap() {
            assert!(!std::fs::read_to_string(file.path).unwrap().contains("hunter2"));
        }
    }

    #[test]
    fn the_log_does_not_feed_on_itself() {
        let dir = tempfile::tempdir().unwrap();
        let store = LogStore::open(dir.path());
        let entries = logged(&store, || {
            tracing::warn!(target: OWN_TARGET, "cannot write");
            tracing::info!("something else");
        });
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "something else");
    }
}

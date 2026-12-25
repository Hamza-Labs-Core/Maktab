//! The log of servers and native apps: a file for each day.

use crate::layer::{event_line, is_wanted, span_fields};
use crate::{InitError, TelemetryConfig};
use serde_json::{Map, Value};
use std::io::Write;
use tracing::{
    span::{Attributes, Id},
    Event,
};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{layer::Context, Layer, Registry};

pub(crate) struct JsonLayer {
    file: std::sync::Mutex<RollingFileAppender>,
}

/// What a span said about itself.
struct SpanFields(Map<String, Value>);

impl JsonLayer {
    pub(crate) fn new(config: TelemetryConfig) -> Result<Self, InitError> {
        let file = RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix("maktab")
            .filename_suffix("json")
            .build(config.log_dir)?;
        Ok(Self {
            file: std::sync::Mutex::new(file),
        })
    }

    fn write(&self, line: &str) {
        let mut file = self.file.lock().unwrap_or_else(|err| err.into_inner());
        if writeln!(file, "{line}").is_err() {
            let _ = writeln!(std::io::stderr(), "maktab telemetry write failed");
        }
    }
}

impl Layer<Registry> for JsonLayer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, Registry>) {
        if let Some(span) = ctx.span(id) {
            span.extensions_mut()
                .insert(SpanFields(span_fields::<true>(attrs)));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, Registry>) {
        if !is_wanted(event.metadata()) {
            return;
        }
        let mut scope = Vec::new();
        for span in ctx.event_scope(event).into_iter().flatten() {
            let fields = span.extensions().get::<SpanFields>().map(|f| f.0.clone());
            scope.push((span.name(), fields.unwrap_or_default()));
        }
        scope.reverse();
        self.write(&event_line::<true>(event, &scope));
    }
}

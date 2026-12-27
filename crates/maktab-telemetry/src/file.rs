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

pub(crate) struct JsonLayer<W = RollingFileAppender> {
    file: std::sync::Mutex<W>,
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
}

impl<W: Write> JsonLayer<W> {
    fn write(&self, line: &str) {
        let mut file = self.file.lock().unwrap_or_else(|err| err.into_inner());
        let mut bytes = line.as_bytes().to_vec();
        bytes.push(b'\n');
        if file.write_all(&bytes).is_err() {
            let _ = writeln!(std::io::stderr(), "maktab telemetry write failed");
        }
    }
}

impl<W: Write + 'static> Layer<Registry> for JsonLayer<W> {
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

/// One private directory per application. A full queue drops diagnostics,
/// never edits. Keep the returned guard alive until all producers stop.
pub fn init_desktop(
    config: TelemetryConfig,
) -> Result<tracing_appender::non_blocking::WorkerGuard, InitError> {
    use tracing_subscriber::layer::SubscriberExt;
    let sink = Daily::open(config.log_dir, day())?;
    let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .buffered_lines_limit(1024)
        .lossy(true)
        .finish(sink);
    let layer = JsonLayer {
        file: std::sync::Mutex::new(writer),
    };
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))?;
    Ok(guard)
}
fn day() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
        / 86400
}
struct Daily {
    dir: std::path::PathBuf,
    day: u64,
    file: std::fs::File,
    remaining: u64,
}
impl Daily {
    fn open(dir: std::path::PathBuf, day: u64) -> std::io::Result<Self> {
        use std::fs;
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("hub-{day}.json"));
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let remaining = (8_u64 * 1024 * 1024).saturating_sub(file.metadata()?.len());
        let mut logs = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if let Some(n) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix("hub-"))
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                if n != day
                    && entry.file_type()?.is_file()
                    && entry.file_name().to_str() == Some(format!("hub-{n}.json").as_str())
                {
                    logs.push((n, entry.path()));
                }
            }
        }
        logs.sort_unstable();
        for (_, path) in logs.into_iter().rev().skip(6) {
            fs::remove_file(path)?;
        }
        Ok(Self {
            dir,
            day,
            file,
            remaining,
        })
    }
}
impl Write for Daily {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let today = day();
        if today != self.day {
            *self = Self::open(self.dir.clone(), today)?;
        }
        if bytes.len() as u64 <= self.remaining {
            self.file.write_all(bytes)?;
            self.remaining -= bytes.len() as u64;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retention_and_whole_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        for n in 1..10 {
            Daily::open(path.clone(), n).unwrap();
        }
        let mut sink = Daily::open(path.clone(), day()).unwrap();
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 7);
        sink.remaining = 2;
        sink.write_all(b"canary\n").unwrap();
        assert_eq!(sink.file.metadata().unwrap().len(), 0);
        assert!(Daily::open(path.join(format!("hub-{}.json", day())), day()).is_err());
    }
}

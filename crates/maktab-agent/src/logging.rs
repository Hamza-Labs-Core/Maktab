//! The log file of the local agent program: three files of 5 MiB each.
//!
//! It keeps ids, tool names, outcome codes and times. Anything else an event carries is left
//! out, so document text, file names and keys can't get in. Nothing goes to standard output,
//! because that carries the MCP messages.
use maktab_protocol::agents::{AgentErrorCode, AgentGrantMode, AgentTool};
use serde_json::{Map, Value};
use std::{
    fmt,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::UNIX_EPOCH,
};
use tracing::{
    field::{Field, Visit},
    Event,
};
use tracing_subscriber::{
    layer::{Context, SubscriberExt},
    Layer, Registry,
};
use uuid::Uuid;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const EVENTS: [&str; 7] = [
    "agent.export",
    "agent.grant.create",
    "agent.grant.revoke",
    "agent.mcp.call",
    "agent.cli.call",
    "agent.undo",
    "agent.loop.pause",
];
const ENGINES: [&str; 5] = ["nosos", "jadawel", "shara2e7", "rosoom", "wathaeq"];

/// Where the log of a folder is, unless the person chose another place.
pub fn default_path(root: &Path) -> PathBuf {
    root.join(".maktab-logs").join("maktab-agent.log")
}

/// Send the events of this program to a log file.
pub fn init(path: &Path) -> io::Result<()> {
    let log = tracing_subscriber::registry().with(LogFile::open(path)?);
    tracing::subscriber::set_global_default(log).map_err(io::Error::other)
}

/// Writes one JSON line for each known event.
pub struct LogFile(Mutex<Rotating>);

impl LogFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        Rotating::open(path, MAX_LOG_BYTES).map(|file| Self(Mutex::new(file)))
    }
}

impl Layer<Registry> for LogFile {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, Registry>) {
        let name = event.metadata().name();
        if !EVENTS.contains(&name) {
            return;
        }
        let mut known = Known(Map::new());
        event.record(&mut known);
        let at = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64;
        let level = event.metadata().level().as_str();
        known.0.insert("at".into(), at.into());
        known.0.insert("event".into(), name.into());
        known.0.insert("level".into(), level.into());
        let line = format!("{}\n", Value::Object(known.0));
        let mut file = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if file.write_line(line.as_bytes()).is_err() {
            let _ = writeln!(io::stderr(), "maktab-agent: the log can't be written");
        }
    }
}

/// The parts of an event that may be written.
struct Known(Map<String, Value>);

impl Visit for Known {
    /// Messages and everything without a rule below.
    fn record_debug(&mut self, _: &Field, _: &dyn fmt::Debug) {}

    fn record_u128(&mut self, field: &Field, value: u128) {
        if matches!(field.name(), "agent_id" | "actor_id" | "doc_id") {
            let id = Uuid::from_u128(value).to_string();
            self.0.insert(field.name().into(), id.into());
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if matches!(field.name(), "duration_ms" | "agents" | "undone" | "kept") {
            self.0.insert(field.name().into(), value.into());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        let is_code = match field.name() {
            "format" => maktab_protocol::web::LocalFormat::ALL
                .iter()
                .any(|format| format.as_str() == value),
            "tool" => value == "unknown" || AgentTool::from_code(value).is_some(),
            "engine" => ENGINES.contains(&value),
            "outcome" => value == "ok" || AgentErrorCode::from_code(value).is_some(),
            "mode" => AgentGrantMode::from_code(value).is_some(),
            _ => false,
        };
        if is_code {
            self.0.insert(field.name().into(), value.into());
        }
    }
}

/// A log file, with the two before it as `.1` and `.2`.
struct Rotating {
    path: PathBuf,
    file: File,
    limit: u64,
}

fn append(path: &Path) -> io::Result<File> {
    File::options().create(true).append(true).open(path)
}

impl Rotating {
    fn open(path: &Path, limit: u64) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        Ok(Self {
            path: path.to_owned(),
            file: append(path)?,
            limit,
        })
    }

    fn is_full(&self, more: usize) -> io::Result<bool> {
        let size = self.file.metadata()?.len();
        Ok(size > 0 && size + more as u64 > self.limit)
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        if self.is_full(line.len())? {
            // Another program with the same log may have started a new file already.
            self.file = append(&self.path)?;
            if self.is_full(line.len())? {
                self.start_new()?;
            }
        }
        self.file.write_all(line)
    }

    fn start_new(&mut self) -> io::Result<()> {
        let older = |number: u8| {
            let mut name = self.path.clone().into_os_string();
            name.push(format!(".{number}"));
            PathBuf::from(name)
        };
        let (first, second) = (older(1), older(2));
        if first.exists() {
            fs::rename(&first, &second)?;
        }
        fs::rename(&self.path, &first)?;
        self.file = append(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_files_hold_the_newest_whole_lines() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("logs").join("agent.log");
        let mut log = Rotating::open(&path, 30).unwrap();
        // Two programs share the log.
        let mut other = Rotating::open(&path, 30).unwrap();
        for number in 0..40 {
            let writer = if number % 2 == 0 {
                &mut log
            } else {
                &mut other
            };
            writer
                .write_line(format!("line {number:04}\n").as_bytes())
                .unwrap();
        }
        let files = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 3);
        let text = |ending: &str| {
            let name = format!("agent.log{ending}");
            fs::read_to_string(path.with_file_name(name)).unwrap()
        };
        let all = [text(".2"), text(".1"), text("")].concat();
        let lines: Vec<&str> = all.lines().collect();
        assert_eq!(lines.last(), Some(&"line 0039"));
        assert!(lines.len() >= 7);
        assert!(lines.windows(2).all(|pair| pair[0] < pair[1]));
        assert!([".2", ".1", ""].iter().all(|e| text(e).len() <= 30));
    }
}

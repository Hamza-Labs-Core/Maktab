#![deny(unsafe_code)]
pub use maktab_desktop::ipc::{read_frame, Recent, Scope};
use maktab_desktop::ipc::{write_frame, PendingStatus, RecentRequest, Rejected};
use maktab_protocol::AppType;
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const APPS: [AppType; 5] = [
    AppType::Jadawel,
    AppType::Wathaeq,
    AppType::Nosos,
    AppType::Shara2e7,
    AppType::Rosoom,
];
pub fn name(app: AppType) -> &'static str {
    match app {
        AppType::Jadawel => "jadawel",
        AppType::Wathaeq => "wathaeq",
        AppType::Nosos => "nosos",
        AppType::Shara2e7 => "shara2e7",
        AppType::Rosoom => "rosoom",
    }
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_secs())
}
#[derive(Clone, Copy)]
pub enum Intent {
    Status,
    Retry,
    Open(usize),
}
pub struct Request {
    pub target: AppType,
    pub frame: Vec<u8>,
    pub pending: PendingStatus,
}
pub trait ScopeRequest {
    fn request(&self, host: AppType, intent: Intent, now: u64) -> Result<Request, Rejected>;
}
impl ScopeRequest for Scope {
    fn request(&self, host: AppType, intent: Intent, now: u64) -> Result<Request, Rejected> {
        if !self.valid(now) {
            return Err(Rejected);
        }
        let id = Uuid::new_v4();
        let expires = self.expires.min(now.saturating_add(30));
        let mut body =
            serde_json::json!({"v":1,"request_id":id,"expires":expires,"scope_handle":self.handle});
        let (target, kind) = match intent {
            Intent::Status => (host, "Status"),
            Intent::Retry => {
                body["change_seq"] = self.sequence.into();
                (host, "Wake")
            }
            Intent::Open(i) => {
                let row = self.shared.get(i).ok_or(Rejected)?;
                body["reference"] = format!(
                    "maktab://open/{}/{}/{}",
                    self.region.as_str(),
                    self.workspace,
                    row.doc
                )
                .into();
                (row.app, "OpenRef")
            }
        };
        body["target_app"] = serde_json::json!(target);
        body["kind"] = kind.into();
        Ok(Request {
            target,
            frame: frame(&body)?,
            pending: PendingStatus::new(id, self.handle, expires)?,
        })
    }
}
fn frame(body: &impl serde::Serialize) -> Result<Vec<u8>, Rejected> {
    let mut out = Vec::new();
    write_frame(&mut out, body)?;
    Ok(out)
}

/// Installer-owned paths only. Never search PATH, the working directory or
/// caller-provided paths. Sandboxed packages without grants fail closed.
fn command(app: AppType) -> Command {
    let bin = name(app);
    #[cfg(windows)]
    let path = format!(r"C:\Program Files\Maktab\{bin}\{bin}.exe");
    #[cfg(target_os = "macos")]
    let path = format!("/Applications/{bin}.app/Contents/MacOS/{bin}");
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = format!("/opt/maktab/{bin}/bin/{bin}");
    let mut cmd = Command::new(path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}
pub fn launch(app: AppType) -> Result<(), Rejected> {
    let mut child = command(app).spawn().map_err(|_| Rejected)?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
fn exchange(app: AppType, mode: &'static str, input: &[u8]) -> Result<Vec<u8>, Rejected> {
    let limit = std::time::Duration::from_secs(if mode == "--hub-select" { 180 } else { 30 });
    exchange_with(command(app), app, mode, input, limit)
}

#[cfg(test)]
pub fn test_exchange(
    cmd: Command,
    app: AppType,
    mode: &str,
    input: &[u8],
    limit: std::time::Duration,
) -> Result<Vec<u8>, Rejected> {
    exchange_with(cmd, app, mode, input, limit)
}

fn exchange_with(
    mut cmd: Command,
    app: AppType,
    mode: &str,
    input: &[u8],
    limit: std::time::Duration,
) -> Result<Vec<u8>, Rejected> {
    let start = Instant::now();
    let mut child = cmd
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| Rejected)?;
    let mut writer = child.stdin.take().ok_or(Rejected)?;
    let reader = child.stdout.take().ok_or(Rejected)?;
    let data = input.to_vec();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = writer.write_all(&data).map_err(|_| Rejected);
        drop(writer);
        let _ = tx.send(result.and_then(|()| read_frame(reader)));
    });
    let result = rx
        .recv_timeout(limit.saturating_sub(start.elapsed()))
        .unwrap_or(Err(Rejected));
    if result.is_err() {
        let _ = child.kill();
    }
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    tracing::info!(name:"hub.dispatch",host=name(app),accepted=success&&result.is_ok(),duration_ms=start.elapsed().as_millis() as u64);
    if !success {
        return Err(Rejected);
    }
    result
}
pub fn select(app: AppType) -> Result<Scope, Rejected> {
    let bytes = exchange(app, "--hub-select", &[])?;
    let scope: Scope = serde_json::from_slice(&bytes[4..]).map_err(|_| Rejected)?;
    if !scope.valid(now()) || scope.local.iter().any(|r| r.app != app) {
        return Err(Rejected);
    }
    Ok(scope)
}
pub fn dispatch(scope: &Scope, app: AppType, intent: Intent) -> Result<Option<u32>, Rejected> {
    let req = scope.request(app, intent, now())?;
    let response = exchange(req.target, "--hub-request", &req.frame)?;
    if matches!(intent, Intent::Open(_)) {
        req.pending.accepted(scope.handle, now(), &response)
    } else {
        req.pending
            .complete(scope.handle, now(), &response)
            .map(Some)
    }
}
pub fn local(scope: &Scope, app: AppType, index: usize) -> Result<(), Rejected> {
    let row = scope.local.get(index).ok_or(Rejected)?;
    if !scope.valid(now()) || row.app != app {
        return Err(Rejected);
    }
    let id = Uuid::new_v4();
    let expires = scope.expires.min(now().saturating_add(30));
    let request = frame(&RecentRequest {
        v: 1,
        request_id: id,
        expires,
        scope_handle: scope.handle,
        bookmark: row.doc,
    })?;
    let bytes = exchange(app, "--hub-recent", &request)?;
    PendingStatus::new(id, scope.handle, expires)?
        .accepted(scope.handle, now(), &bytes)
        .map(|_| ())
}

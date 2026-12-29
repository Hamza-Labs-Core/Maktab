#![deny(unsafe_code)]
use maktab_desktop::ipc::{PendingStatus, Rejected};
use maktab_protocol::{AppType, HomeRegion};
use serde::Deserialize;
use std::{
    io::{Read, Write},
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
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Recent {
    pub doc: Uuid,
    pub title: String,
    pub app: AppType,
}
/// Read only over the selected app's inherited private output pipe. Local
/// entries carry opaque host bookmarks. No credentials, file paths or URLs.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub handle: Uuid,
    pub workspace: Uuid,
    pub region: HomeRegion,
    pub expires: u64,
    pub sequence: u64,
    pub account: String,
    pub shared: Vec<Recent>,
    pub local: Vec<Recent>,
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
fn label(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 512
        && !s.chars().any(|c| {
            c.is_control() || matches!(c,'/'|'\\'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}
impl Scope {
    pub fn valid(&self, now: u64) -> bool {
        self.expires > now
            && self.region != HomeRegion::Ae
            && !self.handle.is_nil()
            && !self.workspace.is_nil()
            && label(&self.account)
            && self.shared.len() + self.local.len() <= 100
            && self.shared.iter().chain(&self.local).all(|r| {
                !r.doc.is_nil()
                    && label(&r.title)
                    && r.title
                        .rsplit_once('.')
                        .and_then(|(_, ext)| maktab_slint::document_app(ext, None))
                        .is_none_or(|app| app == r.app)
            })
    }
    pub fn request(&self, host: AppType, intent: Intent, now: u64) -> Result<Request, Rejected> {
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
fn frame(body: &serde_json::Value) -> Result<Vec<u8>, Rejected> {
    let bytes = serde_json::to_vec(body).map_err(|_| Rejected)?;
    if bytes.len() > 65536 {
        return Err(Rejected);
    }
    let mut out = (bytes.len() as u32).to_be_bytes().to_vec();
    out.extend(bytes);
    Ok(out)
}
pub fn read_frame(mut input: impl Read) -> Result<Vec<u8>, Rejected> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix).map_err(|_| Rejected)?;
    let size = u32::from_be_bytes(prefix) as usize;
    if size > 65536 {
        return Err(Rejected);
    }
    let mut out = vec![0; size + 4];
    out[..4].copy_from_slice(&prefix);
    input.read_exact(&mut out[4..]).map_err(|_| Rejected)?;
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
    let start = Instant::now();
    let mut child = command(app)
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
    let limit = std::time::Duration::from_secs(if mode == "--hub-select" { 180 } else { 30 });
    let result = rx.recv_timeout(limit).unwrap_or(Err(Rejected));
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
    let request = frame(
        &serde_json::json!({"v":1,"request_id":id,"expires":expires,"scope_handle":scope.handle,"bookmark":row.doc}),
    )?;
    let bytes = exchange(app, "--hub-recent", &request)?;
    PendingStatus::new(id, scope.handle, expires)?
        .accepted(scope.handle, now(), &bytes)
        .map(|_| ())
}

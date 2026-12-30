//! A harness-free executable so libtest cannot write banners into the private pipe.
#![forbid(unsafe_code)]
// Compile only the private transport here. The helper supplies its own
// command without adding a command override to the public launcher.
#[path = "../src/launcher/pipe.rs"]
mod pipe;
use maktab_desktop::ipc::{
    reply, run_child_mode, Action, HubHost, HubMode, Outcome, Rejected, ReplayStore, Router,
};
use maktab_desktop_hub::launcher::{name, now, Intent, Scope, ScopeRequest, APPS};
use maktab_protocol::AppType;
use serde_json::{json, Value};
use std::{
    io::{self, Write},
    path::Path,
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

const HANDLE: Uuid = Uuid::from_u128(1);
const BOOK: Uuid = Uuid::from_u128(2);
const SELECT: &str = "--hub-select";
const REQUEST: &str = "--hub-request";
const RECENT: &str = "--hub-recent";

fn frame(body: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(body).unwrap();
    let mut bytes = (body.len() as u32).to_be_bytes().to_vec();
    bytes.extend(body);
    bytes
}

struct Ledger;
impl ReplayStore for Ledger {
    fn reserve(&mut self, id: Uuid, expires: u64, _now: u64) -> Result<(), Rejected> {
        // Tests run in fresh per-suite directories. Each process reserves
        // one unique file atomically for the lifetime of that directory.
        let mut file = std::fs::File::create_new(id.to_string()).map_err(|_| Rejected)?;
        file.write_all(&expires.to_be_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| Rejected)
    }
}
struct Host {
    app: AppType,
    router: Router,
}
impl HubHost for Host {
    fn authenticate_parent(&mut self) -> Result<AppType, Rejected> {
        Ok(self.app)
    }
    fn select_scope(&mut self) -> Result<Scope, Rejected> {
        let region = match std::env::var("PIPE_CASE").as_deref() {
            Ok("denied") => return Err(Rejected),
            Ok("ae") => "ae",
            _ => "eu",
        };
        serde_json::from_value(json!({"handle":HANDLE,"workspace":BOOK,"region":region,
            "expires":now()+60,"sequence":4,"account":"canary-account","shared":[],
            "local":[{"doc":BOOK,"app":self.app,"title":"canary-title"}]}))
        .map_err(|_| Rejected)
    }
    fn router(&mut self) -> Result<&mut Router, Rejected> {
        Ok(&mut self.router)
    }
    fn accept_request(&mut self, action: Action) -> (Outcome, Option<u32>) {
        assert!(matches!(action, Action::Status));
        (Outcome::Accepted, Some(7))
    }
    fn accept_recent(&mut self, bookmark: Uuid) -> Outcome {
        if bookmark == BOOK {
            Outcome::Accepted
        } else {
            Outcome::Rejected
        }
    }
}

fn child(app: AppType) -> ExitCode {
    let mode = HubMode::parse(&std::env::args_os().skip(1).collect::<Vec<_>>()).unwrap();
    let mut host = Host {
        app,
        router: Router::scoped(app, HANDLE)
            .unwrap()
            .with_replay_store(Ledger),
    };
    let result = run_child_mode(mode, &mut host, io::stdin().lock(), io::stdout().lock());
    match std::env::var("PIPE_CASE").as_deref() {
        Ok("hang") => std::thread::sleep(Duration::from_secs(20)),
        Ok("exit") => return ExitCode::FAILURE,
        Ok("trail") => io::stdout().write_all(b"x").unwrap(),
        _ => {}
    }
    result
}

fn launcher_failures() {
    let app = AppType::Rosoom;
    for case in ["denied", "ae"] {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg(SELECT)
            .env("PIPE_APP", name(app))
            .env("PIPE_CASE", case)
            .stdin(Stdio::piped())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    for case in ["hang", "exit", "trail"] {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.env("PIPE_APP", name(app))
            .env("PIPE_CASE", case)
            .stderr(Stdio::null());
        let start = Instant::now();
        let limit = if case == "hang" {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(10)
        };
        assert!(pipe::exchange(cmd, name(app), SELECT, &[], limit).is_err());
        assert!(start.elapsed() < Duration::from_secs(15));
    }
}

fn send(dir: &Path, app: AppType, mode: &str, input: &[u8]) -> Option<Vec<u8>> {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.env("PIPE_APP", name(app))
        .env_remove("PIPE_CASE")
        .current_dir(dir)
        .stderr(Stdio::null());
    pipe::exchange(cmd, name(app), mode, input, Duration::from_secs(10)).ok()
}

fn suite(app: AppType) {
    let state = tempfile::tempdir().unwrap();
    let send = |mode, input: &[u8]| send(state.path(), app, mode, input);
    let bytes = send(SELECT, &[]).unwrap();
    let scope: Scope = serde_json::from_slice(&bytes[4..]).unwrap();
    assert!(scope.valid(now()));
    assert_eq!(scope.local[0].app, app);
    let status = scope.request(app, Intent::Status, now()).unwrap();
    let response = send(REQUEST, &status.frame).unwrap();
    assert_eq!(
        status.pending.complete(HANDLE, now(), &response).unwrap(),
        7
    );
    assert!(send(REQUEST, &status.frame).is_none());

    let id = Uuid::new_v4();
    let recent =
        json!({"v":1,"request_id":id,"expires":now()+30,"scope_handle":HANDLE,"bookmark":BOOK});
    let response = send(RECENT, &frame(&recent)).unwrap();
    assert_eq!(response, reply(id, Outcome::Accepted, None).unwrap());
    assert!(send(RECENT, &frame(&recent)).is_none());
    let duplicate = json!({"v":1,"request_id":id,"expires":now()+30,"scope_handle":HANDLE,
        "target_app":app,"kind":"Status"});
    assert!(send(REQUEST, &frame(&duplicate)).is_none());
}

fn invalid() {
    let state = tempfile::tempdir().unwrap();
    let send = |mode, input: &[u8]| send(state.path(), AppType::Rosoom, mode, input);
    let request = json!({"v":1,"request_id":Uuid::new_v4(),"expires":now()+30,
        "scope_handle":HANDLE,"target_app":"rosoom","kind":"Status"});
    let bytes = frame(&request);
    for bad in [
        vec![0, 0],
        bytes[..bytes.len() - 1].to_vec(),
        65537u32.to_be_bytes().to_vec(),
        vec![0, 0, 0, 1, 0xff],
        [bytes.clone(), vec![1]].concat(),
    ] {
        assert!(send(REQUEST, &bad).is_none());
    }
    for (key, value) in [
        ("v", json!(2)),
        ("target_app", json!("nosos")),
        ("expires", json!(now() + 120)),
        ("expires", json!(now())),
        ("request_id", json!(Uuid::nil())),
        ("scope_handle", json!(BOOK)),
        ("token", json!("canary-secret")),
    ] {
        let mut bad = request.clone();
        bad[key] = value;
        assert!(send(REQUEST, &frame(&bad)).is_none());
    }
    let recent = json!({"v":1,"request_id":Uuid::new_v4(),"expires":now()+30,"scope_handle":HANDLE,"bookmark":BOOK});
    for (key, value) in [
        ("bookmark", json!(Uuid::nil())),
        ("expires", json!(now() + 120)),
        ("expires", json!(0)),
        ("request_id", json!(Uuid::nil())),
        ("scope_handle", json!(BOOK)),
        ("path", json!("canary")),
    ] {
        let mut bad = recent.clone();
        bad[key] = value;
        assert!(send(RECENT, &frame(&bad)).is_none());
    }
    assert!(send(SELECT, &bytes).is_none());
    // A legal full-size write can exceed the OS pipe buffer. The launcher
    // must finish writing, close stdin and read the reply before its deadline.
    let mut full = 65536u32.to_be_bytes().to_vec();
    full.extend_from_slice(&bytes[4..]);
    full.resize(65536 + 4, b' ');
    assert!(send(REQUEST, &full).is_some());
}

fn main() -> ExitCode {
    if let Ok(key) = std::env::var("PIPE_APP") {
        let app = APPS.into_iter().find(|a| name(*a) == key).unwrap();
        return child(app);
    }
    launcher_failures();
    invalid();
    for app in APPS {
        suite(app);
    }
    ExitCode::SUCCESS
}

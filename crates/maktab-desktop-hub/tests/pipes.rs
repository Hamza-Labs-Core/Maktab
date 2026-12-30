//! A harness-free executable so libtest cannot write banners into the private pipe.
#![forbid(unsafe_code)]
use maktab_desktop::ipc::{reply, Outcome, Router};
use maktab_desktop_hub::launcher::{name, now, read_frame, Intent, Scope, APPS};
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

fn child(app: AppType, mode: &str) -> ExitCode {
    let output = match mode {
        SELECT => frame(&json!({"handle":HANDLE,"workspace":BOOK,"region":"eu",
            "expires":now()+60,"sequence":4,"account":"canary-account","shared":[],
            "local":[{"doc":BOOK,"app":app,"title":"canary-title"}]})),
        REQUEST | RECENT => {
            let mut router = Router::scoped(app, HANDLE).unwrap();
            let Ok(input) = read_frame(io::stdin()) else {
                return ExitCode::FAILURE;
            };
            let Ok((id, _)) = router.accept(&input, now()) else {
                return ExitCode::FAILURE;
            };
            reply(id, Outcome::Accepted, Some(7)).unwrap()
        }
        _ => return ExitCode::FAILURE,
    };
    io::stdout().write_all(&output).unwrap();
    ExitCode::SUCCESS
}

fn send(dir: &Path, app: AppType, mode: &str, input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg(mode)
        .env("PIPE_APP", name(app))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let data = input.to_vec();
    let writing = std::thread::spawn(move || {
        let _ = writer.write_all(&data);
    });
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child did not exit");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    writing.join().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.stderr.is_empty());
    if !out.status.success() {
        assert!(out.stdout.is_empty());
        return None;
    }
    Some(read_frame(out.stdout.as_slice()).unwrap())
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
    assert!(send(REQUEST, &bytes).is_some());
}

fn main() -> ExitCode {
    if let Ok(key) = std::env::var("PIPE_APP") {
        let app = APPS.into_iter().find(|a| name(*a) == key).unwrap();
        return child(app, &std::env::args().nth(1).unwrap());
    }
    invalid();
    for app in APPS {
        suite(app);
    }
    ExitCode::SUCCESS
}

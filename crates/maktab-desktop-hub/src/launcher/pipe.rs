//! One process per exchange. Only the launcher chooses the installed executable.
use maktab_desktop::ipc::{read_frame, Rejected};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn exchange(
    mut cmd: Command,
    host: &'static str,
    mode: &str,
    input: &[u8],
    limit: Duration,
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
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    tracing::info!(
        name: "hub.dispatch",
        host,
        accepted = success && result.is_ok(),
        duration_ms = start.elapsed().as_millis() as u64
    );
    if !success {
        return Err(Rejected);
    }
    result
}

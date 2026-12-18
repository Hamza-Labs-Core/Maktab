#![forbid(unsafe_code)]

use cranl_ops_spike::{connect_collab_ws, run_ws_probe_on_stream, WsProbeConfig};
use std::env;
use std::process::ExitCode;
use std::time::Duration;

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let Some(url) = parse_arg(&args, "--url") else {
        eprintln!(
            "Usage: cranl-ops-spike --url wss://<host>/ws [--idle-cycles 60] [--ping-secs 10] [--burst-frames 1000] [--max-in-flight 32]"
        );
        return ExitCode::FAILURE;
    };

    let idle_cycles = parse_arg(&args, "--idle-cycles")
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let ping_secs = parse_arg(&args, "--ping-secs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let burst_frames = parse_arg(&args, "--burst-frames")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000);
    let max_in_flight = parse_arg(&args, "--max-in-flight")
        .and_then(|s| s.parse().ok())
        .unwrap_or(32);

    let cfg = WsProbeConfig {
        idle_cycles,
        ping_interval: Duration::from_secs(ping_secs),
        burst_frames,
        max_in_flight,
        ..WsProbeConfig::default()
    };

    let ws = match connect_collab_ws(&url, cfg.connect_timeout).await {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!("failed to connect to WebSocket endpoint: {err}");
            return ExitCode::FAILURE;
        }
    };

    match run_ws_probe_on_stream(ws, &cfg).await {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            if report.dropped_frames == 0 && report.pongs_received == report.pings_sent {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!("WebSocket probe failed: {err}");
            ExitCode::FAILURE
        }
    }
}

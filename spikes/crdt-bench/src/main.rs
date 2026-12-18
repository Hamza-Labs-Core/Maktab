#![forbid(unsafe_code)]

use std::env;
use std::process::ExitCode;

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let engine = parse_arg(&args, "--engine").unwrap_or_else(|| "loro".to_string());
    let rows: usize = parse_arg(&args, "--rows")
        .and_then(|s| s.parse().ok())
        .unwrap_or(5_000);
    let cols: usize = parse_arg(&args, "--cols")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let concurrent_ops: usize = parse_arg(&args, "--concurrent-ops")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000);

    let result = match engine.as_str() {
        #[cfg(feature = "loro-engine")]
        "loro" => crdt_bench::loro_bench::run_benchmark(rows, cols, concurrent_ops),
        #[cfg(feature = "yrs-engine")]
        "yrs" => crdt_bench::yrs_bench::run_benchmark(rows, cols, concurrent_ops),
        other => Err(format!("unsupported or disabled engine: {other}")),
    };

    match result {
        Ok(report) => {
            if !report.converged {
                eprintln!("CRDT convergence check FAILED for {}", report.engine);
                return ExitCode::FAILURE;
            }
            if report.loaded_rows != report.rows || report.loaded_cells != report.total_cells {
                eprintln!(
                    "Cold load count mismatch for {}: got {} rows / {} cells",
                    report.engine, report.loaded_rows, report.loaded_cells
                );
                return ExitCode::FAILURE;
            }
            match serde_json::to_string_pretty(&report) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("failed to serialize benchmark report: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(err) => {
            eprintln!("benchmark failed: {err}");
            ExitCode::FAILURE
        }
    }
}

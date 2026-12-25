//! The Maktab server program.
//!
//! * `maktab-server serve` answers requests. It uses the restricted logins, through the
//!   pooled address.
//! * `maktab-server migrate` prepares the database, on purpose and by hand. It uses the
//!   database owner, through the direct address, and never runs as part of `serve`.
//!
//! Every setting comes from the environment ([`settings`]). A missing or invalid one stops
//! the program with exit code 2 and a message that names it and never shows its value.

#[cfg(not(target_arch = "wasm32"))]
mod database;
#[cfg(not(target_arch = "wasm32"))]
mod routes;
#[cfg(not(target_arch = "wasm32"))]
mod settings;

/// The library also builds for wasm32; the program does not run there.
#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    program::main()
}

#[cfg(not(target_arch = "wasm32"))]
mod program {
    use crate::{database, routes, settings};
    use std::future::IntoFuture;
    use std::net::Ipv4Addr;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    /// How long open requests may take to finish after a stop signal. Shorter than the
    /// time hosts wait before they kill a program (5 seconds or more).
    const DRAIN: Duration = Duration::from_secs(4);

    const USAGE: &str = "usage: maktab-server serve | maktab-server migrate";

    pub fn main() -> ExitCode {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let get =
            |name: &str| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
        let result = match arguments.as_slice() {
            [command] if command == "serve" => match settings::serve(&get) {
                Ok(settings) => serve(settings),
                Err(problems) => return refuse(&problems),
            },
            [command] if command == "migrate" => match settings::migrate(&get) {
                Ok(settings) => database::migrate(settings),
                Err(problems) => return refuse(&problems),
            },
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("maktab-server: {message}");
                ExitCode::FAILURE
            }
        }
    }

    fn refuse(problems: &[settings::Problem]) -> ExitCode {
        eprintln!("maktab-server did not start. Fix these settings:");
        for problem in problems {
            eprintln!("  {problem}");
        }
        ExitCode::from(2)
    }

    fn serve(settings: settings::Serve) -> Result<(), String> {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("could not start: {error}"))?
            .block_on(run(settings))
    }

    async fn run(settings: settings::Serve) -> Result<(), String> {
        let stop = stop_signal().map_err(|error| format!("could not start: {error}"))?;
        let app = routes::router(settings.site, database::Readiness::new(settings.logins)?);
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, settings.port))
            .await
            .map_err(|error| format!("could not listen on port {}: {error}", settings.port))?;
        println!("listening on port {}; sharing is off", settings.port);

        let stopping = Arc::new(Notify::new());
        let announce = Arc::clone(&stopping);
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            stop.await;
            announce.notify_one();
        });
        tokio::select! {
            result = server.into_future() => {
                result.map_err(|error| format!("stopped on an error: {error}"))?;
            }
            () = async {
                stopping.notified().await;
                tokio::time::sleep(DRAIN).await;
            } => println!("some connections were still open and were closed"),
        }
        println!("stopped");
        Ok(())
    }

    /// Resolves at the first SIGTERM or SIGINT. The handlers are in place when this
    /// function returns, so a signal during startup is not lost.
    #[cfg(unix)]
    fn stop_signal() -> std::io::Result<impl std::future::Future<Output = ()> + Send + 'static> {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        Ok(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        })
    }

    #[cfg(not(unix))]
    fn stop_signal() -> std::io::Result<impl std::future::Future<Output = ()> + Send + 'static> {
        let mut interrupt = tokio::signal::windows::ctrl_c()?;
        Ok(async move {
            interrupt.recv().await;
        })
    }
}

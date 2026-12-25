//! Stop signals.

use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio_postgres_rustls::MakeRustlsConnect;

/// How long `migrate` may take to undo its open transaction. Shorter than the 10 seconds
/// after which Docker kills a container.
const UNDO: Duration = Duration::from_secs(8);

/// Resolves at the first SIGTERM or SIGINT. The handlers are in place when this function
/// returns, so a signal during startup is not lost. Call it inside a Tokio runtime.
#[cfg(unix)]
pub fn signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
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
pub fn signal() -> io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}

/// Lets a stop signal end `migrate`. Ending only the program is not enough: the database
/// would finish the statements it already has. So the signal also cancels them there, which
/// undoes the open transaction.
#[derive(Default)]
pub struct Stop {
    asked: AtomicBool,
    connection: OnceLock<(postgres::CancelToken, MakeRustlsConnect)>,
}

impl Stop {
    /// Waits for the signal on a thread of its own: `migrate` blocks the main one.
    pub fn watch() -> io::Result<Arc<Self>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let signal = {
            let _inside = runtime.enter();
            signal()?
        };
        let stop = Arc::new(Self::default());
        let watched = Arc::clone(&stop);
        std::thread::spawn(move || {
            runtime.block_on(signal);
            watched.end();
        });
        Ok(stop)
    }

    pub fn connected(&self, cancel: postgres::CancelToken, tls: MakeRustlsConnect) {
        // `migrate` connects once, so nothing is there yet.
        let _ = self.connection.set((cancel, tls));
    }

    pub fn asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Cancels until the main thread has ended the program. More than once, because a
    /// cancel that arrives between two statements does nothing.
    fn end(&self) {
        self.asked.store(true, Ordering::SeqCst);
        let since = Instant::now();
        while let Some((cancel, tls)) = self.connection.get() {
            if since.elapsed() >= UNDO {
                break;
            }
            let _ = cancel.cancel_query(tls.clone());
            std::thread::sleep(Duration::from_millis(500));
        }
        eprintln!("maktab-server: stopped by a signal; run `migrate` again to continue");
        std::process::exit(1);
    }
}

//! One instance per signed-in session. Submit only on explicit sign-in/resume.
//! Await blocking store calls with spawn_blocking inside each command.
use std::{
    future::Future,
    pin::Pin,
    sync::OnceLock,
    thread::{self, JoinHandle},
};
use tokio::{runtime::Builder, sync::mpsc};

pub type Command = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
struct Worker {
    tx: mpsc::Sender<Command>,
    join: JoinHandle<()>,
}

#[derive(Default)]
pub struct CloudRuntime {
    worker: OnceLock<Option<Worker>>,
}

impl Worker {
    fn start() -> Option<Self> {
        let runtime = Builder::new_current_thread().enable_all().build().ok()?;
        let (tx, mut rx) = mpsc::channel::<Command>(64);
        let join = thread::Builder::new()
            .name("maktab-cloud".into())
            .spawn(move || {
                tracing::info!(name:"desktop.runtime.start",workers=1);
                runtime.block_on(async move {
                    while let Some(command) = rx.recv().await {
                        command.await;
                    }
                });
            })
            .ok()?;
        Some(Self { tx, join })
    }
}
impl CloudRuntime {
    pub fn started(&self) -> bool {
        matches!(self.worker.get(), Some(Some(_)))
    }
    /// Returns ownership on saturation or startup failure. Pause editing until retried.
    pub fn try_submit(
        &self,
        command: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), Command> {
        let command: Command = Box::pin(command);
        match self.worker.get_or_init(Worker::start) {
            Some(worker) => worker.tx.try_send(command).map_err(|e| e.into_inner()),
            None => Err(command),
        }
    }
    /// Drain accepted commands, including awaited local commits. Call off the UI thread.
    /// Commands must await their work and bound network waits before returning.
    pub fn shutdown(mut self) -> thread::Result<()> {
        self.drain()
    }
    fn drain(&mut self) -> thread::Result<()> {
        if let Some(Some(Worker { tx, join })) = self.worker.take() {
            drop(tx);
            if join.thread().id() != thread::current().id() {
                return join.join();
            }
        }
        Ok(())
    }
}
impl Drop for CloudRuntime {
    fn drop(&mut self) {
        let _ = self.drain();
    }
}

use crate::mirror::{Batch, Error, Fence, Mirror};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A clone shares the same serialized blocking lane. No lock spans transport I/O.
#[derive(Clone)]
pub struct StoreLane(Arc<tokio::sync::Mutex<Mirror>>);

pub enum Delivery {
    Accepted,
    Transient,
    Unauthorized,
    Rejected,
}

pub(crate) fn now() -> Result<i64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Stale)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Stale)
}

impl StoreLane {
    pub async fn open(
        open: impl FnOnce() -> Result<Mirror, Error> + Send + 'static,
    ) -> Result<Self, Error> {
        let db = tokio::task::spawn_blocking(open)
            .await
            .map_err(|_| Error::Storage)??;
        Ok(Self(Arc::new(tokio::sync::Mutex::new(db))))
    }

    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Mirror) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut guard = self.0.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || work(&mut guard))
            .await
            .map_err(|_| Error::Storage)?
    }

    /// The scoped transport must check current ACLs and deduplicate by operation ID.
    /// Send one ready batch. Renew during slow requests and stop on lost ownership.
    pub async fn replay_one<F: Future<Output = Delivery>>(
        &self,
        f: Fence,
        send: impl FnOnce(Batch) -> F,
    ) -> Result<bool, Error> {
        let Some(batch) = self.run(move |db| db.claim(f, now()?)).await? else {
            return Ok(false);
        };
        let op = batch.op;
        let mut request =
            std::pin::pin!(tokio::time::timeout(Duration::from_secs(60), send(batch)));
        let outcome = loop {
            match tokio::time::timeout(Duration::from_secs(5), request.as_mut()).await {
                Ok(outcome) => break outcome.unwrap_or(Delivery::Transient),
                Err(_) => self.run(move |db| db.renew(f, now()?)).await?,
            }
        };
        self.run(move |db| {
            let time = now()?;
            match outcome {
                Delivery::Accepted => db.ack(f, op, time)?,
                Delivery::Transient => {
                    db.retry(f, op, time)?;
                }
                Delivery::Unauthorized => {
                    db.release(f, time)?;
                    return Err(Error::Locked);
                }
                Delivery::Rejected => db.reject(f, op, time)?,
            }
            Ok(true)
        })
        .await
    }
}

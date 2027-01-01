//! The database side of the program: TLS, readiness and the `migrate` command.
//!
//! Written for a managed PostgreSQL such as Neon: the owner is not a superuser, pooled
//! connections keep nothing between transactions, only TLS is accepted, and the database
//! may be asleep when the first connection arrives.

use crate::settings::{Login, Migrate};
use crate::stop::Stop;
use maktab_server::db::{
    RolePosture, DRIVE_APP_SERVICE_ROLE, PIN_SEARCH_PATH_SQL, RUNTIME_ROLE_POSTURE_SQL,
    SET_DRIVE_APP_ROLE_SQL,
};
use maktab_server::drive::pg::{apply_migration, prepare_migration_record};
use rustls::{ClientConfig, RootCertStore};
use std::error::Error as _;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_postgres::error::SqlState;
use tokio_postgres::Config;
use tokio_postgres_rustls::MakeRustlsConnect;

/// One readiness check of every login, a sleeping database's wake-up included.
const CHECK_LIMIT: Duration = Duration::from_secs(20);
/// Answers within this time repeat the last check, so callers cannot load the database.
const CHECK_KEPT: Duration = Duration::from_secs(5);
/// Held by `migrate` until it ends ("maktab" in ASCII). `scripts/db/migrate.sh` takes the
/// same lock.
const MIGRATE_LOCK: i64 = 0x6d61_6b74_6162;

/// TLS that always checks the certificate, against the machine's trusted roots, and the
/// host name. `SSL_CERT_FILE` names another set of roots.
pub fn tls() -> Result<MakeRustlsConnect, String> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        return Err(String::from(
            "no trusted root certificates found on this machine",
        ));
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("TLS is not available: {error}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

/// A fixed code, safe to show to anyone.
type Reason = &'static str;

type Answer = Result<(), Reason>;

/// Whether the database can serve requests, checked when asked and never in the
/// background: a regular check would keep a database that sleeps when idle awake.
pub struct Readiness {
    logins: Arc<Logins>,
    last: Arc<LastAnswer>,
}

impl Readiness {
    pub fn new(logins: Vec<(Login, Config)>, sharing: bool) -> Result<Self, String> {
        Ok(Self {
            logins: Arc::new(Logins {
                logins,
                sharing,
                tls: tls()?,
            }),
            last: Arc::default(),
        })
    }

    pub async fn check(&self) -> Answer {
        let logins = Arc::clone(&self.logins);
        Arc::clone(&self.last)
            .get_or(async move {
                tokio::time::timeout(CHECK_LIMIT, logins.check())
                    .await
                    .unwrap_or(Err("database_timeout"))
            })
            .await
    }
}

#[derive(Default)]
struct LastAnswer(Mutex<Option<(Instant, Answer)>>);

impl LastAnswer {
    /// The kept answer, or a new one from `check`. Callers that arrive during a check wait
    /// for its answer. This is a task of its own: a caller that disconnects does not end
    /// the check, so the next caller does not have to start another one.
    async fn get_or(
        self: Arc<Self>,
        check: impl Future<Output = Answer> + Send + 'static,
    ) -> Answer {
        let task = tokio::spawn(async move {
            let mut last = self.0.lock().await;
            if let Some((at, answer)) = *last {
                if at.elapsed() < CHECK_KEPT {
                    return answer;
                }
            }
            let answer = check.await;
            *last = Some((Instant::now(), answer));
            answer
        });
        task.await.unwrap_or(Err("check_failed"))
    }
}

struct Logins {
    sharing: bool,
    logins: Vec<(Login, Config)>,
    tls: MakeRustlsConnect,
}

impl Logins {
    async fn check(&self) -> Answer {
        for (login, config) in &self.logins {
            self.check_login(login, config).await?;
        }
        Ok(())
    }

    /// Connects as `login`, refuses it if it can do more than it should, and reads the
    /// sharing switch. When enabled, verify that the live schema is present too.
    async fn check_login(&self, login: &Login, config: &Config) -> Answer {
        let (mut client, connection) = config
            .connect(self.tls.clone())
            .await
            .map_err(|error| reason(&error))?;
        // Ends when `client` is dropped, also when the time limit cancels this check.
        tokio::spawn(connection);
        let row = client
            .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&login.role])
            .await
            .map_err(|error| reason(&error))?;
        RolePosture::from_row(&row)
            .verify(login.role)
            .map_err(|_| "login_not_restricted")?;
        if login.role != DRIVE_APP_SERVICE_ROLE {
            return Ok(());
        }
        let enabled = sharing_enabled(&mut client, self.sharing)
            .await
            .map_err(|error| reason(&error))?;
        match (self.sharing, enabled) {
            (false, true) => Err("sharing_enabled_in_database"),
            (true, false) => Err("sharing_disabled_in_database"),
            _ => Ok(()),
        }
    }
}

async fn sharing_enabled(
    client: &mut tokio_postgres::Client,
    sharing: bool,
) -> Result<bool, tokio_postgres::Error> {
    let tx = client.transaction().await?;
    tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).await?;
    tx.batch_execute(PIN_SEARCH_PATH_SQL).await?;
    let row = tx
        .query_one("SELECT enabled FROM public.sharing_settings", &[])
        .await?;
    let enabled: bool = row.get(0);
    if sharing && enabled {
        tx.query(
            "SELECT doc_id,history FROM public.live_documents LIMIT 0",
            &[],
        )
        .await?;
        tx.query("SELECT tenure FROM public.workspace_members LIMIT 0", &[])
            .await?;
    }
    tx.commit().await?;
    Ok(enabled)
}

fn reason(error: &tokio_postgres::Error) -> Reason {
    match error.code() {
        Some(code)
            if *code == SqlState::INVALID_PASSWORD
                || *code == SqlState::INVALID_AUTHORIZATION_SPECIFICATION =>
        {
            "login_refused"
        }
        Some(code) if *code == SqlState::UNDEFINED_TABLE || *code == SqlState::UNDEFINED_COLUMN => {
            "database_not_migrated"
        }
        _ => "database_unreachable",
    }
}

/// What failed and the driver's own message. The driver never puts a password in one.
fn failed(step: &str) -> impl Fn(postgres::Error) -> String + '_ {
    move |error| match error.source() {
        Some(source) => format!("{step}: {error}: {source}"),
        None => format!("{step}: {error}"),
    }
}

/// Applies the migrations that are not in the database yet, then creates the server's
/// logins or sets their passwords. Running it again changes nothing else, also after a run
/// that was stopped or cut off.
pub fn migrate(settings: Migrate, stop: &Stop) -> Result<(), String> {
    let tls = tls()?;
    let mut client = postgres::Config::from(settings.owner)
        .connect(tls.clone())
        .map_err(failed("could not connect as the owner"))?;
    stop.connected(client.cancel_token(), tls);
    prepare(&mut client, &settings.logins, stop).map_err(|error| {
        if stop.asked() {
            format!("stopped by a signal; run `migrate` again to continue. {error}")
        } else {
            error
        }
    })
}

fn prepare(
    client: &mut postgres::Client,
    logins: &[(Login, Config)],
    stop: &Stop,
) -> Result<(), String> {
    let owner = client
        .query_one(
            "SELECT r.rolsuper OR (r.rolcreaterole AND r.rolbypassrls), \
                    pg_catalog.pg_has_role(d.datdba, 'USAGE') \
               FROM pg_catalog.pg_roles r, pg_catalog.pg_database d \
              WHERE r.rolname = current_user AND d.datname = pg_catalog.current_database()",
            &[],
        )
        .map_err(failed("could not check the owner"))?;
    if !owner.get::<_, bool>(0) {
        return Err(String::from(
            "nothing was changed: the owner login lacks CREATEROLE or BYPASSRLS",
        ));
    }
    if !owner.get::<_, bool>(1) {
        return Err(String::from(
            "nothing was changed: the login does not own this database",
        ));
    }
    let locked: bool = client
        .query_one(
            "SELECT pg_catalog.pg_try_advisory_lock($1)",
            &[&MIGRATE_LOCK],
        )
        .map_err(failed("could not take the migration lock"))?
        .get(0);
    if !locked {
        return Err(String::from(
            "nothing was changed: another migration is running",
        ));
    }

    prepare_migration_record(client).map_err(|error| error.to_string())?;
    for migration in maktab_server::MIGRATIONS {
        if stop.asked() {
            return Err(format!("migration {} was not started", migration.id));
        }
        apply_migration(client, migration).map_err(|error| error.to_string())?;
    }
    println!(
        "migrations: all {} are in the database",
        maktab_server::MIGRATIONS.len()
    );
    for (login, config) in logins {
        // Only the code: this statement holds the password.
        provision(client, login, config).map_err(|error| {
            format!(
                "could not prepare {}: SQLSTATE {} (XX000 on Neon: the password is too weak)",
                login.name,
                error.code().map_or("none", SqlState::code)
            )
        })?;
        println!("login: {} is ready", login.name);
    }
    Ok(())
}

/// Create `login`, or set its password, and let it become its one service role.
fn provision(
    client: &mut postgres::Client,
    login: &Login,
    config: &Config,
) -> Result<(), postgres::Error> {
    let Login { name, role, .. } = *login;
    let password = String::from_utf8_lossy(config.get_password().unwrap_or_default()).into_owned();
    let mut tx = client.transaction()?;
    let exists: bool = tx
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname::text = $1)",
            &[&name],
        )?
        .get(0);
    if !exists {
        tx.batch_execute(&format!(
            "CREATE ROLE {name} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE \
             NOCREATEDB NOREPLICATION"
        ))?;
    }
    // ALTER ROLE takes no parameters, so the server quotes the password itself. A
    // non-superuser may not mention SUPERUSER or REPLICATION here.
    let alter: String = tx
        .query_one(
            "SELECT pg_catalog.format('ALTER ROLE %I LOGIN NOINHERIT NOBYPASSRLS NOCREATEROLE \
             NOCREATEDB PASSWORD %L', $1::text, $2::text)",
            &[&name, &password],
        )?
        .get(0);
    tx.batch_execute(&alter)?;
    tx.batch_execute(&format!(
        "GRANT {role} TO {name} WITH INHERIT FALSE, SET TRUE"
    ))?;
    let connect: String = tx
        .query_one(
            "SELECT pg_catalog.format('GRANT CONNECT ON DATABASE %I TO %I', \
             pg_catalog.current_database(), $1::text)",
            &[&name],
        )?
        .get(0);
    tx.batch_execute(&connect)?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn callers_that_disconnect_do_not_each_start_a_check() {
        let last = Arc::new(LastAnswer::default());
        let started = Arc::new(AtomicUsize::new(0));
        let database = Arc::new(Notify::new());
        let ask = || {
            let (started, database) = (Arc::clone(&started), Arc::clone(&database));
            Arc::clone(&last).get_or(async move {
                started.fetch_add(1, Ordering::SeqCst);
                database.notified().await;
                Ok(())
            })
        };
        for _ in 0..5 {
            let disconnected = tokio::time::timeout(Duration::from_millis(20), ask()).await;
            assert!(disconnected.is_err());
        }
        database.notify_one();
        assert_eq!(ask().await, Ok(()));
        assert_eq!(started.load(Ordering::SeqCst), 1);
    }
}

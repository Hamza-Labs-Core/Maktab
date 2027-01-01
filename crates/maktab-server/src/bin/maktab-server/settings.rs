//! Settings, read from the environment once at startup.
//!
//! All problems are reported together. A [`Problem`] holds the setting's name and a fixed
//! text, so a value (most of them hold a password) cannot reach a message.

use core::fmt;
use maktab_protocol::auth::AuthEnvironment;
use maktab_protocol::HomeRegion;
use maktab_server::db;
use maktab_server::http::origin::RegionalSite;
use std::time::Duration;
use tokio_postgres::config::{Config, Host, SslMode};

pub const OWNER_URL: &str = "MAKTAB_OWNER_DATABASE_URL";
const SHARING: &str = "MAKTAB_SHARING";
const WEB_DIR: &str = "MAKTAB_WEB_DIR";
const DEFAULT_PORT: u16 = 8080;
/// Per address, for the TCP connection only.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// One restricted database login of the server and the only service role it may become.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Login {
    pub setting: &'static str,
    pub name: &'static str,
    pub role: &'static str,
}

/// The logins that answer requests. The background workers' logins are not here: this
/// program does not run them.
pub const LOGINS: [Login; 4] = [
    Login {
        setting: "MAKTAB_APP_DATABASE_URL",
        name: "maktab_login_app",
        role: db::APP_SERVICE_ROLE,
    },
    Login {
        setting: "MAKTAB_DRIVE_APP_DATABASE_URL",
        name: "maktab_login_drive_app",
        role: db::DRIVE_APP_SERVICE_ROLE,
    },
    Login {
        setting: "MAKTAB_DRIVE_LOCATOR_DATABASE_URL",
        name: "maktab_login_drive_locator",
        role: db::DRIVE_LOCATOR_SERVICE_ROLE,
    },
    Login {
        setting: "MAKTAB_COLLAB_DATABASE_URL",
        name: "maktab_login_collab",
        role: db::COLLAB_SERVICE_ROLE,
    },
];

/// Reads the audit log for the administrators. Without it there is none to read.
pub const AUDIT_LOGIN: Login = Login {
    setting: "MAKTAB_AUDIT_SIGNER_DATABASE_URL",
    name: "maktab_login_audit_signer",
    role: db::AUDIT_SIGNER_SERVICE_ROLE,
};

/// Brings the sign-in up to its ledger as the server starts. Only a server that shares
/// documents has a ledger, and that one needs it.
pub const RESTORE_LOGIN: Login = Login {
    setting: "MAKTAB_IDENTITY_RESTORE_DATABASE_URL",
    name: "maktab_login_identity_restore",
    role: db::IDENTITY_RESTORE_SERVICE_ROLE,
};

#[derive(Debug, Eq, PartialEq)]
pub struct Problem {
    setting: &'static str,
    why: &'static str,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.setting, self.why)
    }
}

pub struct Serve {
    pub live: Option<crate::live::Config>,
    pub web: Option<crate::web::Pages>,
    pub site: RegionalSite,
    pub mobile_port: Option<u16>,
    pub port: u16,
    pub logins: Vec<(Login, Config)>,
}

pub struct Migrate {
    pub owner: Config,
    pub logins: Vec<(Login, Config)>,
}

/// Reads one setting by name.
type Get<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Reader<'a> {
    get: Get<'a>,
    problems: Vec<Problem>,
}

impl Reader<'_> {
    fn problem(&mut self, setting: &'static str, why: &'static str) {
        self.problems.push(Problem { setting, why });
    }

    /// An empty setting counts as missing.
    fn optional(&self, setting: &str) -> Option<String> {
        (self.get)(setting).filter(|value| !value.is_empty())
    }

    fn required(&mut self, setting: &'static str) -> Option<String> {
        let value = self.optional(setting);
        if value.is_none() {
            self.problem(setting, "is missing");
        }
        value
    }

    fn address(&mut self, setting: &'static str, login: Option<&str>) -> Option<Config> {
        let value = self.required(setting)?;
        match parse_address(&value, login) {
            Ok(config) => Some(config),
            Err(why) => {
                self.problem(setting, why);
                None
            }
        }
    }

    fn parsed<T>(
        &mut self,
        name: &'static str,
        parse: impl FnOnce(String) -> Option<T>,
    ) -> Option<T> {
        let raw = self.required(name)?;
        let result = parse(raw);
        if result.is_none() {
            self.problem(name, "is invalid");
        }
        result
    }
    fn live(&mut self, site: RegionalSite) -> Option<crate::live::Config> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        use maktab_crypto::{blob::WorkspaceBlobKeys, RegionalKeyring, SecretBytes, SecretString};
        use maktab_protocol::{auth::ClientId, drive::DriveScope, KeyId, TenantId, WorkspaceId};
        use std::{path::PathBuf, sync::Arc};
        let id = |s: String| uuid::Uuid::parse_str(&s).ok().filter(|id| !id.is_nil());
        let bytes = |s: String| <[u8; 32]>::try_from(STANDARD.decode(s).ok()?).ok();
        let origin = self.parsed("MAKTAB_LIVE_ORIGIN", |s| (s == site.origin()).then_some(()));
        let client = self.parsed("MAKTAB_OIDC_CLIENT_ID", |s| {
            ClientId::registered(site.environment(), site.region())
                .filter(|client| client.as_str() == s)
        });
        let secret = self.parsed("MAKTAB_OIDC_CLIENT_SECRET", |s| {
            (!s.trim().is_empty()).then(|| SecretString::new(s))
        });
        // Whoever runs the service, and the secret of an organization's own provider. Most
        // deployments have neither.
        let operators = match self.optional("MAKTAB_LIVE_OPERATORS") {
            None => Vec::new(),
            Some(list) => serde_json::from_str::<Vec<String>>(&list).unwrap_or_else(|_| {
                self.problem(
                    "MAKTAB_LIVE_OPERATORS",
                    "must be a JSON list of account IDs",
                );
                Vec::new()
            }),
        };
        let organization_secret = self
            .optional("MAKTAB_ORGANIZATION_SECRET")
            .map(SecretString::new);
        let root = self.parsed("MAKTAB_CHECKPOINT_DIR", |s| {
            let dir = PathBuf::from(s);
            (dir.is_absolute() && dir.is_dir()).then_some(dir)
        });
        // Read with the other logins. Here it only must not be missing.
        let restore = self.required(RESTORE_LOGIN.setting);
        let tenant = self.parsed("MAKTAB_LIVE_TENANT", id);
        let workspace = self.parsed("MAKTAB_LIVE_WORKSPACE", id);
        let key_id = self.parsed("MAKTAB_LIVE_KEY_ID", id);
        let dek = self.parsed("MAKTAB_LIVE_KEY", bytes);
        let keys = self.parsed("MAKTAB_SESSION_KEY", |s| {
            let root = bytes(s)?;
            if Some(root) == dek {
                return None;
            }
            let root = SecretBytes::from_slice(&root);
            let keys = RegionalKeyring::from_root(site.region(), &root).ok()?;
            Some((keys, root))
        });
        origin?;
        restore?;
        let (keys, session_root) = keys?;
        let (tenant_id, workspace_id) = (TenantId(tenant?), WorkspaceId(workspace?));
        let outbox = WorkspaceBlobKeys::derive_from_regional_root(
            site.region(),
            tenant_id,
            workspace_id,
            &session_root,
        )
        .ok()?;
        Some(crate::live::Config {
            site,
            scope: DriveScope {
                tenant_id,
                workspace_id,
                region: site.region(),
            },
            key: maktab_server::collab::RoomCipherKey::new(site.region(), KeyId(key_id?), dek?),
            root: root?,
            client: client?,
            secret: secret?,
            keys: Arc::new(keys),
            outbox: Arc::new(outbox),
            operators,
            organization_secret,
            now: std::time::Instant::now,
        })
    }

    /// The web editor of this host. Without the setting there is none.
    fn web(&mut self, site: RegionalSite) -> Option<crate::web::Pages> {
        let dir = std::path::PathBuf::from(self.optional(WEB_DIR)?);
        if !dir.is_absolute() {
            self.problem(WEB_DIR, "must be an absolute path");
            return None;
        }
        match crate::web::Pages::load(&dir, site.host()) {
            Ok(pages) => Some(pages),
            Err(why) => {
                self.problem(WEB_DIR, why);
                None
            }
        }
    }

    fn logins(&mut self) -> Vec<(Login, Config)> {
        let more = [AUDIT_LOGIN, RESTORE_LOGIN].into_iter();
        let given: Vec<Login> = more
            .filter(|login| self.optional(login.setting).is_some())
            .collect();
        LOGINS
            .into_iter()
            .chain(given)
            .filter_map(|login| Some((login, self.address(login.setting, Some(login.name))?)))
            .collect()
    }
}

/// `login` is `None` for the owner, whose name differs per database.
fn parse_address(value: &str, login: Option<&str>) -> Result<Config, &'static str> {
    // The driver only knows `require`. This program always does what `verify-full` asks:
    // it checks the certificate and the host name, whichever of the three is written.
    let value = value
        .replace("sslmode=verify-full", "sslmode=require")
        .replace("sslmode=verify-ca", "sslmode=require");
    let mut config: Config = value
        .parse()
        .map_err(|_| "is not a valid PostgreSQL address")?;
    let [Host::Tcp(host)] = config.get_hosts() else {
        return Err("must name exactly one host");
    };
    let pooled = host
        .split('.')
        .next()
        .is_some_and(|label| label.ends_with("-pooler"));
    if login.is_none() && pooled {
        return Err("must be the direct address, not the pooled one (-pooler)");
    }
    if login.is_some() && !pooled && host.ends_with(".neon.tech") {
        return Err("must be the pooled address (-pooler)");
    }
    if config.get_ssl_mode() == SslMode::Disable {
        return Err("must not turn off TLS");
    }
    if config.get_dbname().is_none_or(str::is_empty) {
        return Err("does not name a database");
    }
    if config.get_password().is_none_or(<[u8]>::is_empty) {
        return Err("has no password");
    }
    match (login, config.get_user()) {
        (Some(login), Some(user)) if user != login => {
            return Err("must use its own restricted login (see the server README)")
        }
        (_, None) => return Err("does not name a login"),
        _ => {}
    }
    config
        .ssl_mode(SslMode::Require)
        .application_name("maktab-server")
        .connect_timeout(CONNECT_TIMEOUT);
    Ok(config)
}

/// The host in lower case and without `-pooler`, which is how the direct and the pooled
/// address of one Neon server differ. Other hosts must follow the same rule.
fn server(config: &Config) -> Option<String> {
    let [Host::Tcp(host)] = config.get_hosts() else {
        return None;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let (label, domain) = host.split_once('.').unwrap_or((host.as_str(), ""));
    let label = label.strip_suffix("-pooler").unwrap_or(label);
    Some(format!("{label}.{domain}"))
}

pub fn serve(get: Get<'_>) -> Result<Serve, Vec<Problem>> {
    let mut read = Reader {
        get,
        problems: Vec::new(),
    };
    let environment = read.required("MAKTAB_ENVIRONMENT").and_then(|value| {
        let known = AuthEnvironment::ALL
            .into_iter()
            .find(|environment| environment.as_str() == value);
        if known.is_none() {
            read.problem("MAKTAB_ENVIRONMENT", "must be production, stage or qa");
        }
        known
    });
    let region = read
        .required("MAKTAB_REGION")
        .and_then(|value| match value.as_str() {
            "eu" => Some(HomeRegion::Eu),
            "us" => Some(HomeRegion::Us),
            _ => {
                // Saudi workspaces must stay in the Kingdom, and no database there has
                // been checked yet.
                read.problem("MAKTAB_REGION", "must be eu or us");
                None
            }
        });
    let port = match read.optional("PORT").map(|value| value.parse::<u16>()) {
        None => DEFAULT_PORT,
        Some(Ok(port)) if port != 0 => port,
        Some(_) => {
            read.problem("PORT", "must be a number from 1 to 65535");
            DEFAULT_PORT
        }
    };
    let sharing = match get(SHARING).as_deref() {
        None | Some("off") => false,
        Some("on") => true,
        _ => {
            read.problem(SHARING, "must be off or on");
            false
        }
    };
    if read.optional(OWNER_URL).is_some() {
        read.problem(
            OWNER_URL,
            "must not be given to the server; only `migrate` uses the owner",
        );
    }
    let logins = read.logins();
    let mobile_port = read
        .optional("MAKTAB_MOBILE_SERVICE_PORT")
        .and_then(|value| {
            let selected = value.parse::<u16>().ok().filter(|p| *p != 0 && *p != port);
            if selected.is_none() {
                read.problem(
                    "MAKTAB_MOBILE_SERVICE_PORT",
                    "must be a separate loopback port",
                );
            }
            selected
        });
    let site = environment
        .zip(region)
        .and_then(|(environment, region)| RegionalSite::new(environment, region));
    let live = site.filter(|_| sharing).and_then(|site| read.live(site));
    // Its Share button needs the live routes, so it opens and closes with them.
    let web = site.filter(|_| sharing).and_then(|site| read.web(site));
    match site {
        Some(site) if read.problems.is_empty() => Ok(Serve {
            site,
            live,
            web,
            port,
            logins,
            mobile_port,
        }),
        _ => Err(read.problems),
    }
}

pub fn migrate(get: Get<'_>) -> Result<Migrate, Vec<Problem>> {
    let mut read = Reader {
        get,
        problems: Vec::new(),
    };
    let owner = read.address(OWNER_URL, None);
    let logins = read.logins();
    if let Some(owner) = &owner {
        for (login, config) in &logins {
            if config.get_dbname() != owner.get_dbname() {
                read.problem(login.setting, "names another database than the owner's");
            }
            if server(config) != server(owner) {
                read.problem(login.setting, "names another server than the owner's");
            }
        }
    }
    match owner {
        Some(owner) if read.problems.is_empty() => Ok(Migrate { owner, logins }),
        _ => Err(read.problems),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SECRET: &str = "canary-password";

    fn good() -> HashMap<&'static str, String> {
        let mut all = HashMap::from([
            ("MAKTAB_ENVIRONMENT", String::from("qa")),
            ("MAKTAB_REGION", String::from("eu")),
        ]);
        for login in LOGINS {
            all.insert(login.setting, url(login.name, "db-pooler.example", ""));
        }
        all
    }

    fn url(login: &str, host: &str, query: &str) -> String {
        format!("postgresql://{login}:{SECRET}@{host}/maktab{query}")
    }

    fn problems(all: &HashMap<&'static str, String>) -> Vec<String> {
        shown(serve(&|name| all.get(name).cloned()).err())
    }

    fn shown(problems: Option<Vec<Problem>>) -> Vec<String> {
        let shown: Vec<String> = problems
            .unwrap_or_default()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(!shown.concat().contains("canary"), "{shown:?}");
        shown
    }

    #[test]
    fn complete_settings_are_accepted_and_always_require_tls() {
        let all = good();
        let settings = serve(&|name| all.get(name).cloned()).ok().unwrap();
        assert_eq!(settings.port, 8080);
        assert_eq!(settings.site.host(), "eu.maktab.qa.hamzalabs.dev");
        assert_eq!(settings.logins.len(), LOGINS.len());
        for (_, config) in &settings.logins {
            assert_eq!(config.get_ssl_mode(), SslMode::Require);
        }
    }

    /// Without them everything else works, so they are not missing. With one its login is
    /// checked like the others, and `migrate` makes it.
    #[test]
    fn the_logins_of_the_audit_log_and_the_restore_are_optional() {
        for login in [AUDIT_LOGIN, RESTORE_LOGIN] {
            let mut all = good();
            all.insert(login.setting, url(login.name, "db-pooler.example", ""));
            let settings = serve(&|name| all.get(name).cloned()).ok().unwrap();
            assert_eq!(settings.logins.len(), LOGINS.len() + 1);
            assert_eq!(settings.logins[LOGINS.len()].0, login);
            all.insert(OWNER_URL, url("owner", "db.example", ""));
            let settings = migrate(&|name| all.get(name).cloned()).ok().unwrap();
            assert_eq!(settings.logins.len(), LOGINS.len() + 1);
            all.remove(OWNER_URL);
            all.insert(login.setting, url("canary", "db-pooler.example", ""));
            let found = problems(&all);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].starts_with(login.setting), "{found:?}");
        }
    }

    #[test]
    fn sharing_needs_a_regional_origin_and_independent_keys() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let mut all = good();
        all.insert(SHARING, "on".into());
        let missing = problems(&all);
        assert_eq!(missing.len(), 10);
        // Whoever shares has to be able to put the sign-in right after a restore.
        let restore = format!("{} is missing", RESTORE_LOGIN.setting);
        assert!(missing.contains(&restore), "{missing:?}");
        let dir = tempfile::tempdir().unwrap();
        all.extend([
            (
                RESTORE_LOGIN.setting,
                url(RESTORE_LOGIN.name, "db-pooler.example", ""),
            ),
            (
                "MAKTAB_LIVE_ORIGIN",
                "https://eu.maktab.qa.hamzalabs.dev".into(),
            ),
            (
                "MAKTAB_OIDC_CLIENT_ID",
                "f1f371d7-6894-41f8-b7b9-5e37d1eaa26a".into(),
            ),
            ("MAKTAB_OIDC_CLIENT_SECRET", SECRET.into()),
            ("MAKTAB_CHECKPOINT_DIR", dir.path().display().to_string()),
            ("MAKTAB_LIVE_TENANT", uuid::Uuid::from_u128(1).to_string()),
            (
                "MAKTAB_LIVE_WORKSPACE",
                uuid::Uuid::from_u128(2).to_string(),
            ),
            ("MAKTAB_LIVE_KEY_ID", uuid::Uuid::from_u128(3).to_string()),
            ("MAKTAB_LIVE_KEY", STANDARD.encode([4; 32])),
            ("MAKTAB_SESSION_KEY", STANDARD.encode([5; 32])),
        ]);
        let live = serve(&|name| all.get(name).cloned())
            .ok()
            .unwrap()
            .live
            .unwrap();
        assert!(live.operators.is_empty() && live.organization_secret.is_none());
        for wrong in [
            "81e568ad-d675-4afd-8a12-6662e0eab529", // US QA
            "1251401b-717a-4bd3-82fb-20552e874fa3", // EU production
            "d5f3e0f8-96bf-5421-8aa3-dfea26d18df1", // retired shared QA client
        ] {
            let mut other = all.clone();
            other.insert("MAKTAB_OIDC_CLIENT_ID", wrong.into());
            assert_eq!(problems(&other), ["MAKTAB_OIDC_CLIENT_ID is invalid"]);
        }
        all.insert("MAKTAB_LIVE_OPERATORS", r#"["user-1"]"#.into());
        all.insert("MAKTAB_ORGANIZATION_SECRET", SECRET.into());
        let live = serve(&|name| all.get(name).cloned())
            .ok()
            .unwrap()
            .live
            .unwrap();
        assert_eq!(live.operators, ["user-1"]);
        assert!(live.organization_secret.is_some());

        // The web editor: only when asked for, only a whole one for this host.
        let run = |all: &HashMap<&'static str, String>| serve(&|name| all.get(name).cloned());
        assert!(run(&all).ok().unwrap().web.is_none());
        let pack = tempfile::tempdir().unwrap();
        all.insert(WEB_DIR, pack.path().display().to_string());
        assert_eq!(
            problems(&all),
            ["MAKTAB_WEB_DIR has no readable manifest.json"]
        );
        crate::web::tests::pack(pack.path(), |_| {});
        assert!(run(&all).ok().unwrap().web.is_some());
        let region = all.insert("MAKTAB_REGION", "us".into());
        assert!(problems(&all).contains(
            &"MAKTAB_WEB_DIR holds a web editor that was staged for another host".into()
        ));
        all.extend(region.map(|region| ("MAKTAB_REGION", region)));
        all.insert(SHARING, "off".into());
        let closed = run(&all).ok().unwrap();
        assert!(closed.web.is_none() && closed.live.is_none());
        all.insert(SHARING, "on".into());
        all.insert(WEB_DIR, "canary".into());
        assert_eq!(problems(&all), ["MAKTAB_WEB_DIR must be an absolute path"]);
        all.remove(WEB_DIR);
        all.insert("MAKTAB_LIVE_OPERATORS", SECRET.into());
        assert_eq!(
            problems(&all),
            ["MAKTAB_LIVE_OPERATORS must be a JSON list of account IDs"]
        );
        all.remove("MAKTAB_LIVE_OPERATORS");
        all.insert(
            "MAKTAB_LIVE_ORIGIN",
            "https://us.maktab.qa.hamzalabs.dev".into(),
        );
        all.insert("MAKTAB_SESSION_KEY", STANDARD.encode([4; 32]));
        assert_eq!(
            problems(&all),
            [
                "MAKTAB_LIVE_ORIGIN is invalid",
                "MAKTAB_SESSION_KEY is invalid"
            ]
        );
    }

    #[test]
    fn every_missing_setting_is_named_at_once() {
        let missing = problems(&HashMap::new());
        let mut expected = vec![
            String::from("MAKTAB_ENVIRONMENT is missing"),
            String::from("MAKTAB_REGION is missing"),
        ];
        expected.extend(LOGINS.map(|login| format!("{} is missing", login.setting)));
        assert_eq!(missing, expected);
    }

    #[test]
    fn an_invalid_setting_is_named_and_its_value_is_not_shown() {
        let app = "MAKTAB_APP_DATABASE_URL";
        let login = "maktab_login_app";
        for (setting, value) in [
            ("MAKTAB_ENVIRONMENT", String::from("canary")),
            ("MAKTAB_REGION", String::from("me-ksa")),
            ("PORT", String::from("0")),
            ("PORT", String::from("canary")),
            (SHARING, String::from("invalid")),
            (OWNER_URL, url("owner", "db.example", "")),
            (app, String::new()),
            (app, String::from("canary")),
            (app, url("neondb_owner", "db-pooler.example", "")),
            (app, url(login, "db-pooler.example", "?sslmode=disable")),
            (app, url(login, "db-pooler.example", "?canary=1")),
            (app, url(login, "ep-a-1.eu-central-1.aws.neon.tech", "")),
            (app, url(login, "a-pooler.example,b-pooler.example", "")),
            (
                app,
                format!("postgresql://{login}@db-pooler.example/maktab"),
            ),
            (
                app,
                format!("postgresql://{login}:{SECRET}@db-pooler.example"),
            ),
        ] {
            let mut all = good();
            all.insert(setting, value.clone());
            let found = problems(&all);
            assert_eq!(found.len(), 1, "{setting}={value}: {found:?}");
            assert!(found[0].starts_with(setting), "{found:?}");
        }
    }

    #[test]
    fn neon_addresses_are_accepted_as_neon_prints_them() {
        let host = "ep-a-1-pooler.eu-central-1.aws.neon.tech";
        for query in [
            "?sslmode=require&channel_binding=require",
            "?sslmode=verify-full&channel_binding=require",
        ] {
            assert!(parse_address(&url("a", host, query), Some("a")).is_ok());
        }
    }

    #[test]
    fn migrate_needs_the_direct_owner_address_and_one_database() {
        let mut all = good();
        let run = |all: &HashMap<&'static str, String>| {
            shown(migrate(&|name| all.get(name).cloned()).err())
        };
        assert_eq!(run(&all), [format!("{OWNER_URL} is missing")]);
        all.insert(OWNER_URL, url("owner", "db-pooler.example", ""));
        assert_eq!(run(&all).len(), 1);
        all.insert(OWNER_URL, url("owner", "db.example", ""));
        assert!(run(&all).is_empty());
        all.insert(
            OWNER_URL,
            format!("postgresql://owner:{SECRET}@db.example/other"),
        );
        assert_eq!(run(&all).len(), LOGINS.len());
    }

    #[test]
    fn migrate_needs_the_owner_and_every_login_on_one_server() {
        const APP: &str = "MAKTAB_APP_DATABASE_URL";
        let domain = "eu-central-1.aws.neon.tech";
        let mut all = good();
        for login in LOGINS {
            let host = format!("ep-a-1-pooler.{domain}");
            all.insert(login.setting, url(login.name, &host, ""));
        }
        let run = |all: &HashMap<&'static str, String>| {
            shown(migrate(&|name| all.get(name).cloned()).err())
        };
        all.insert(OWNER_URL, url("owner", &format!("EP-a-1.{domain}"), ""));
        assert!(run(&all).is_empty());
        for other in [
            format!("ep-b-2-pooler.{domain}"),
            String::from("ep-a-1-pooler.us-east-1.aws.neon.tech"),
            String::from("ep-a-1-pooler"),
        ] {
            all.insert(APP, url("maktab_login_app", &other, ""));
            let expected = format!("{APP} names another server than the owner's");
            assert_eq!(run(&all), [expected], "{other}");
        }
    }
}

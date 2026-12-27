//! The Hub owns no documents. Kit owns scheduling, verification and peer coordination.
use crate::{Hub, HubSettings, Tokens, UpdatePhase};
use maktab_kit::update::{
    self, peers, Connection, InstallMode, Lang, UpdateConfig, UpdateController, UpdateHost,
    UpdatePhase as Phase, UpdateView,
};
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

const APP: &str = env!("CARGO_PKG_NAME");
const VERSION: &str = env!("CARGO_PKG_VERSION");

// MSIX, Sparkle and Flatpak are not Kit installers. Only opt in a managed
// distribution with a dedicated signed JSON feed and a matching executable.
fn managed_config() -> Option<UpdateConfig> {
    let key = update::verifying_key_from_hex(option_env!("MAKTAB_HUB_UPDATE_KEY_HEX")?).ok()?;
    let config = if let Some(feed) = option_env!("MAKTAB_HUB_UPDATE_FEED") {
        update::validate_feed_url(feed, false).ok()?;
        UpdateConfig::new(APP, "مكتب", VERSION, feed, key.to_bytes()).ok()?
    } else {
        UpdateConfig::for_github_repo(
            APP,
            "مكتب",
            VERSION,
            "Hamza-Labs-Core/Maktab",
            key.to_bytes(),
        )
        .ok()?
    };
    let exe = config
        .install_dir
        .join(format!("{APP}{}", std::env::consts::EXE_SUFFIX));
    if config.target == "unsupported"
        || !(config.install_dir.join(update::INSTALL_MARKER).is_file()
            || config.install_dir.join(update::INSTALL_MANIFEST).is_file())
        || fs::canonicalize(exe).ok()? != fs::canonicalize(std::env::current_exe().ok()?).ok()?
    {
        return None;
    }
    Some(config)
}

fn automatic(path: &Path) -> bool {
    match fs::read_to_string(path) {
        Ok(value) => value == "true",
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

struct Host {
    ui: slint::Weak<Hub>,
    settings: RefCell<slint::Weak<HubSettings>>,
    preference: PathBuf,
    enabled: Cell<bool>,
    manual: Cell<bool>,
    network: std::sync::Arc<std::sync::Mutex<Connection>>,
    #[cfg(test)]
    checks: Cell<usize>,
}

impl Host {
    fn new(ui: &Hub, preference: PathBuf, network: Connection) -> Self {
        Self {
            ui: ui.as_weak(),
            settings: RefCell::default(),
            enabled: Cell::new(automatic(&preference)),
            preference,
            manual: Cell::default(),
            network: std::sync::Arc::new(std::sync::Mutex::new(network)),
            #[cfg(test)]
            checks: Cell::default(),
        }
    }

    fn connection(&self) -> Connection {
        #[cfg(test)]
        self.checks.set(self.checks.get() + 1);
        let manual = self.manual.get();
        if !manual
            && (!self.enabled.get() || !self.ui.upgrade().is_some_and(|ui| ui.get_connected()))
        {
            return Connection::Offline;
        }
        let connection = *self.network.lock().unwrap();
        tracing::info!(manual, ?connection, "hub update check");
        connection
    }

    fn render(&self, view: UpdateView) {
        let phase = match view.phase {
            Phase::Idle => UpdatePhase::Idle,
            Phase::Checking => UpdatePhase::Checking,
            Phase::Downloading => UpdatePhase::Downloading,
            Phase::Latest => UpdatePhase::Latest,
            Phase::Available => UpdatePhase::Available,
            Phase::Paused => UpdatePhase::Paused,
            Phase::Blocked => UpdatePhase::Blocked,
            Phase::Waiting => UpdatePhase::Waiting,
            Phase::Closing => UpdatePhase::Closing,
            Phase::RelaunchFailed => UpdatePhase::RelaunchFailed,
            Phase::Failed => UpdatePhase::Failed,
        };
        if let Some(ui) = self.ui.upgrade() {
            if ui.get_update_phase() != phase {
                tracing::info!(phase = ?view.phase, "hub update status");
            }
            ui.set_update_phase(phase);
            ui.set_update_message(view.message.as_str().into());
            ui.set_update_version(view.version.as_str().into());
            ui.set_update_busy(view.busy);
            ui.set_installing(view.installing);
        }
        if let Some(settings) = self.settings.borrow().upgrade() {
            settings.set_update_phase(phase);
            settings.set_update_message(view.message.into());
            settings.set_available_version(view.version.into());
            settings.set_update_busy(view.busy);
        }
    }
}

struct Adapter(Rc<Host>);
impl UpdateHost for Adapter {
    fn language(&self) -> Lang {
        Lang::from_rtl(self.0.ui.upgrade().is_some_and(|ui| ui.get_arabic()))
    }
    fn dark(&self) -> bool {
        self.0
            .ui
            .upgrade()
            .is_some_and(|ui| ui.global::<Tokens>().get_dark())
    }
    fn render(&self, view: UpdateView) {
        self.0.render(view);
    }
    fn connection(&self) -> Connection {
        self.0.connection()
    }
    fn prepare(&self, answer: peers::Answer) {
        if self.0.ui.upgrade().is_some_and(|ui| !ui.get_busy()) {
            answer.ready(None);
        } else {
            answer.refuse();
        }
    }
    fn exit(&self) {
        tracing::info!("hub update handoff");
        let _ = slint::quit_event_loop();
    }
}

pub struct Updates {
    host: Rc<Host>,
    controller: Option<Rc<UpdateController>>,
    _timer: Option<slint::Timer>,
}

impl Updates {
    fn new(host: Rc<Host>, config: Option<UpdateConfig>) -> Rc<Self> {
        let controller = config.and_then(|config| {
            let _ = update::reopen::startup(&config, false);
            UpdateController::new(
                config,
                true,
                InstallMode::Platform(APP.into()),
                Adapter(host.clone()),
            )
            .map_err(|_| tracing::warn!("hub update initialization failed"))
            .ok()
        });
        let updates = Rc::new(Self {
            _timer: controller.as_ref().map(UpdateController::start_slint),
            controller,
            host,
        });
        let ui = updates.host.ui.unwrap();
        let weak = Rc::downgrade(&updates);
        ui.on_check_for_updates(move || {
            if let Some(this) = weak.upgrade() {
                if let Some(c) = &this.controller {
                    this.host.manual.set(true);
                    c.check();
                    this.host.manual.set(false);
                }
            }
        });
        let weak = Rc::downgrade(&updates);
        ui.on_install_update(move || {
            if let Some(this) = weak.upgrade() {
                if let Some(c) = &this.controller {
                    c.install();
                }
            }
        });
        let weak = Rc::downgrade(&updates);
        ui.on_dismiss_update(move || {
            if let Some(this) = weak.upgrade() {
                if let Some(c) = &this.controller {
                    c.dismiss();
                }
            }
        });
        updates
    }

    fn refresh(&self) {
        if let Some(c) = &self.controller {
            c.refresh();
        } else if let Some(settings) = self.host.settings.borrow().upgrade() {
            settings.set_update_busy(true);
            settings.set_update_message(
                if self.host.ui.unwrap().get_arabic() {
                    "استخدم مصدر التثبيت لتحديث مكتب."
                } else {
                    "Use your installation source to update Maktab Hub."
                }
                .into(),
            );
        }
    }

    fn bind_settings(self: &Rc<Self>, settings: &HubSettings) {
        self.host.settings.replace(settings.as_weak());
        settings.set_version(VERSION.into());
        settings.set_managed(self.controller.is_some());
        settings.set_automatic_updates(self.controller.is_some() && self.host.enabled.get());
        let weak = self.host.ui.clone();
        settings.on_check_updates(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_check_for_updates();
            }
        });
        let weak = self.host.ui.clone();
        settings.on_install_update(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_install_update();
            }
        });
        let weak = Rc::downgrade(self);
        settings.on_toggle_automatic_updates(move |enabled| {
            let Some(this) = weak.upgrade() else { return };
            let Some(c) = &this.controller else { return };
            let host = &this.host;
            let Some(settings) = host.settings.borrow().upgrade() else {
                return;
            };
            let saved = fs::create_dir_all(host.preference.parent().unwrap())
                .and_then(|()| fs::write(&host.preference, enabled.to_string()))
                .is_ok();
            settings.set_save_failed(!saved);
            tracing::info!(enabled, saved, "hub automatic update preference");
            if saved {
                host.enabled.set(enabled);
                settings.set_automatic_updates(enabled);
                if !enabled {
                    cancel_background(c);
                }
            }
        });
        self.refresh();
    }
}

fn cancel_background(c: &UpdateController) {
    let view = c.view();
    if !view.busy && view.can_cancel {
        c.dismiss();
    }
}

pub fn install(ui: &Hub) -> Rc<Updates> {
    let config = managed_config();
    let path = config
        .as_ref()
        .map(|c| c.install_dir.with_file_name("hub-automatic-updates"))
        .unwrap_or_default();
    let host = Rc::new(Host::new(ui, path, Connection::Metered));
    if config.is_some() {
        let network = std::sync::Arc::downgrade(&host.network);
        std::thread::spawn(move || {
            while let Some(state) = network.upgrade() {
                let value = network_cost().unwrap_or(Connection::Metered);
                *state.lock().unwrap() = value;
                drop(state);
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        });
    }
    let updates = Updates::new(host, config);
    let applied = Rc::downgrade(&updates);
    let opened = Rc::downgrade(&updates);
    maktab_kit::install_settings! {
        ui: ui, app: maktab_kit::App::Maktab, types: crate, window: HubSettings,
        applied: |ui: &Hub, look: &maktab_kit::settings::Look| {
            ui.invoke_configure(look.rtl, 1.);
            if let Some(this) = applied.upgrade() { this.refresh(); }
        },
        opened: |settings: &HubSettings| {
            if let Some(this) = opened.upgrade() { this.bind_settings(settings); }
        },
    }
    ui.on_language_requested(|| {
        maktab_kit::settings::toggle_language();
    });
    let weak = Rc::downgrade(&updates);
    ui.on_disconnected(move || {
        if let Some(this) = weak.upgrade() {
            if let Some(c) = &this.controller {
                cancel_background(c);
            }
        }
    });
    updates
}

// Query only the cost classification, never interface names or addresses.
// Unknown cost still allows feed checks and explicit downloads.
fn network_cost() -> Option<Connection> {
    #[cfg(windows)]
    let output = {
        use std::os::windows::process::CommandExt;
        let shell = PathBuf::from(std::env::var_os("SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        std::process::Command::new(shell)
            .creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$p = [Windows.Networking.Connectivity.NetworkInformation, Windows.Networking.Connectivity, ContentType=WindowsRuntime]::GetInternetConnectionProfile(); if ($null -eq $p) { 'offline' } else { $p.GetConnectionCost().NetworkCostType.ToString() }"])
            .output().ok()?
    };
    #[cfg(target_os = "linux")]
    let output = std::process::Command::new("/usr/bin/nmcli")
        .env("LC_ALL", "C")
        .args(["-g", "GENERAL.METERED", "device", "show"])
        .output()
        .ok()?;
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
    #[cfg(any(windows, target_os = "linux"))]
    {
        if !output.status.success() {
            return None;
        }
        let cost = std::str::from_utf8(&output.stdout).ok()?.trim();
        if cost == "offline" {
            return Some(Connection::Offline);
        }
        if !cost.is_empty()
            && cost
                .lines()
                .all(|s| matches!(s.trim(), "Unrestricted" | "no" | "no (guessed)"))
        {
            Some(Connection::Online)
        } else {
            Some(Connection::Metered)
        }
    }
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;

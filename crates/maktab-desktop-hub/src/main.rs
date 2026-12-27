#![deny(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]
use maktab_desktop_hub::{launcher::*, Hub};
use maktab_protocol::AppType;
use maktab_slint::bridge::rows;
use slint::ComponentHandle;
use std::{cell::RefCell, rc::Rc, sync::mpsc, time::Duration};

enum Job {
    Select(AppType),
    Refresh(Intent),
    Local(usize),
    Clear,
}
enum Update {
    Selected(AppType, Scope, Option<u32>),
    Count(u32),
    Opened,
    Failed,
}
#[derive(Default)]
struct State {
    active: Option<(AppType, Scope)>,
    generation: u64,
}
fn clear(ui: &Hub, state: &mut State) {
    ui.invoke_disconnected();
    state.active = None;
    state.generation += 1;
    ui.set_account(Default::default());
    ui.set_connected(false);
    ui.set_shared(Default::default());
    ui.set_local_files(Default::default());
    ui.set_pending(-1);
    ui.set_failed(false);
    ui.set_busy(false);
}
fn render(ui: &Hub, state: &mut State, update: Update) {
    ui.set_busy(false);
    match update {
        Update::Selected(app, scope, count) if scope.valid(now()) => {
            ui.set_account(format!("{} · {}", scope.account, scope.region.as_str()).into());
            ui.set_shared(rows(
                scope
                    .shared
                    .iter()
                    .map(|r| r.title.as_str().into())
                    .collect(),
            ));
            ui.set_local_files(rows(
                scope
                    .local
                    .iter()
                    .map(|r| r.title.as_str().into())
                    .collect(),
            ));
            ui.set_pending(count.and_then(|n| n.try_into().ok()).unwrap_or(-1));
            ui.set_connected(true);
            state.active = Some((app, scope));
        }
        Update::Count(n) => ui.set_pending(n.try_into().unwrap_or(-1)),
        Update::Opened => {}
        _ => {
            ui.set_failed(true);
            ui.set_pending(-1);
        }
    }
}
fn main() -> Result<(), slint::PlatformError> {
    let _guard = maktab_telemetry::TelemetryConfig::from_env()
        .ok()
        .and_then(|config| maktab_telemetry::init_desktop(config).ok());
    let ui = Hub::new()?;
    let _updates = maktab_desktop_hub::update::install(&ui);
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if weak.upgrade().is_some_and(|ui| ui.get_installing()) {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
    let state = Rc::new(RefCell::new(State::default()));
    let (tx, rx) = mpsc::channel();
    let weak = ui.as_weak();
    let request = Rc::new({
        let state = state.clone();
        move |job: Job| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_installing() {
                return;
            }
            let mut state = state.borrow_mut();
            if matches!(job, Job::Clear) {
                clear(&ui, &mut state);
                return;
            }
            if ui.get_busy() {
                return;
            }
            if !matches!(job, Job::Select(_)) && state.active.is_none() {
                return;
            }
            if matches!(job, Job::Select(_)) {
                clear(&ui, &mut state);
            }
            state.generation += 1;
            let generation = state.generation;
            let active = state.active.clone();
            ui.set_failed(false);
            ui.set_busy(true);
            let tx = tx.clone();
            std::thread::spawn(move || {
                let update = match (job, active) {
                    (Job::Select(app), _) => select(app).map(|s| {
                        let count = dispatch(&s, app, Intent::Status).ok().flatten();
                        Update::Selected(app, s, count)
                    }),
                    (Job::Refresh(Intent::Open(index)), Some((app, s))) => {
                        dispatch(&s, app, Intent::Open(index)).map(|_| Update::Opened)
                    }
                    (Job::Refresh(intent), Some((app, s))) => dispatch(&s, app, intent)
                        .map(|count| count.map_or(Update::Failed, Update::Count)),
                    (Job::Local(index), Some((app, s))) => {
                        local(&s, app, index).map(|_| Update::Opened)
                    }
                    _ => return,
                };
                let _ = tx.send((generation, update.unwrap_or(Update::Failed)));
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_launch(move |index| {
        if let (Some(ui), Some(&app)) = (weak.upgrade(), APPS.get(index as usize)) {
            if !ui.get_installing() {
                ui.set_failed(launch(app).is_err());
            }
        }
    });
    let submit = request.clone();
    ui.on_choose(move |index| {
        if let Some(&app) = APPS.get(index as usize) {
            submit(Job::Select(app))
        }
    });
    let submit = request.clone();
    ui.on_clear_account(move || submit(Job::Clear));
    let submit = request.clone();
    ui.on_refresh(move |retry| {
        submit(Job::Refresh(if retry {
            Intent::Retry
        } else {
            Intent::Status
        }))
    });
    ui.on_open_recent(move |index, local| {
        request(if local {
            Job::Local(index as usize)
        } else {
            Job::Refresh(Intent::Open(index as usize))
        })
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = state.borrow_mut();
            if state.active.as_ref().is_some_and(|(_, s)| !s.valid(now())) {
                clear(&ui, &mut state);
                ui.set_failed(true);
            }
            while let Ok((generation, update)) = rx.try_recv() {
                if generation == state.generation {
                    render(&ui, &mut state, update)
                }
            }
        },
    );
    ui.run()
}

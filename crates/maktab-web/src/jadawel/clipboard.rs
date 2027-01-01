//! One clipboard gesture at a time. Reserve the browser write synchronously,
//! then ask the worker for the full selection in the sheet's input order.

use super::formula_bar::FormulaBarState;
use super::grid::JadawelGridState;
use super::local_civil_date;
use super::queue::{SheetEffect, SheetInput};
use crate::locale::LocaleStrings;
use crate::nosos::Reserved;
use crate::worker_host::EngineHost;
use js_sys::{Array, Date, Promise};
use leptos::prelude::*;
use maktab_protocol::web::sheet::SheetRange;
use std::time::Duration;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;

type Version = ([u8; 16], u32, u32);

const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const MOVE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq)]
struct Selection {
    source: SheetRange,
    epoch: u32,
    seq: u64,
    before: [u8; 32],
}

struct Pending {
    id: u32,
    cut: bool,
    place: Option<Reserved>,
    deadline: f64,
    version: Version,
    selection: Option<Selection>,
    text: Option<String>,
}

struct Ready {
    id: u32,
    deadline: f64,
    version: Version,
    text: String,
    cut: Option<Selection>,
}

#[derive(Default)]
struct State {
    next: u32,
    pending: Option<Pending>,
    ready: Option<Ready>,
}

pub(crate) struct GridClipboard {
    state: StoredValue<State, LocalStorage>,
    host: StoredValue<EngineHost, LocalStorage>,
    grid: RwSignal<JadawelGridState>,
    formula: RwSignal<FormulaBarState>,
    strings: Memo<LocaleStrings>,
    announce: &'static (dyn Fn(String, bool) + Send + Sync),
}

impl GridClipboard {
    pub fn new(
        host: StoredValue<EngineHost, LocalStorage>,
        grid: RwSignal<JadawelGridState>,
        formula: RwSignal<FormulaBarState>,
        strings: Memo<LocaleStrings>,
        announce: &'static (dyn Fn(String, bool) + Send + Sync),
    ) -> Self {
        Self {
            state: StoredValue::new_local(State::default()),
            host,
            grid,
            formula,
            strings,
            announce,
        }
    }

    fn failed(&self) {
        (self.announce)(
            self.strings
                .with_untracked(|s| s.sheet_clipboard_failed.clone()),
            true,
        );
    }

    fn selection(&self) -> Option<Selection> {
        if self.formula.with_untracked(|f| f.editing || f.composing) {
            return None;
        }
        self.grid.with_untracked(|g| {
            Some(Selection {
                source: g.clipboard_source()?,
                epoch: g.nav_epoch,
                seq: g.nav_seq,
                before: g.patch.as_ref()?.fingerprint,
            })
        })
    }

    /// Called directly inside keydown or the browser copy/cut event.
    pub fn begin(&'static self, cut: bool) -> Option<SheetInput> {
        if self.state.with_value(|s| s.pending.is_some()) {
            return None;
        }
        self.reset();
        let Some(version) = self.host.get_value().sheet_version() else {
            self.failed();
            return None;
        };
        let deadline = Date::now() + WRITE_TIMEOUT.as_millis() as f64;
        let Some(place) = Reserved::new() else {
            self.failed();
            return None;
        };
        // Observe rejection immediately, including while the worker is busy.
        let timeout = Promise::new(&mut |_, reject| {
            set_timeout(
                move || {
                    let _ = reject.call0(&JsValue::NULL);
                },
                WRITE_TIMEOUT,
            );
        });
        let written = Promise::race(&Array::of2(&place.written(), &timeout));
        let id = self.state.try_update_value(|s| {
            s.pending = Some(Pending {
                id: s.next,
                cut,
                deadline,
                place: Some(place),
                version,
                selection: None,
                text: None,
            });
            s.next
        })?;
        leptos::task::spawn_local(async move {
            self.finish(id, JsFuture::from(written).await.is_ok());
        });
        Some(SheetInput::Copy(id))
    }

    /// The queue reached the gesture. Earlier edits may have advanced the
    /// revision, but this must still be the original workbook and worker.
    pub fn read(&'static self, id: u32) {
        let host = self.host.get_value();
        let ask = self
            .state
            .try_update_value(|s| {
                let pending = s.pending.as_mut().filter(|p| p.id == id)?;
                let version = host.sheet_version()?;
                if (version.0, version.1) != (pending.version.0, pending.version.1) {
                    return None;
                }
                let selection = self.selection()?;
                pending.selection = Some(selection);
                pending.version = version;
                Some((selection.source, pending.cut))
            })
            .flatten();
        if !ask.is_some_and(|(source, cut)| host.sheet_clipboard(id, source, cut)) {
            self.finish(id, false);
        }
    }

    fn current(&self, pending: &Pending) -> bool {
        // A background tab can delay the timeout callback. Navigation after
        // the read was requested does not change the values being copied.
        Date::now() < pending.deadline
            && pending.selection.is_some()
            && self.host.get_value().sheet_version() == Some(pending.version)
    }

    pub fn answer(&'static self, id: u32, text: Option<String>) {
        let sent = self
            .state
            .try_update_value(|s| {
                let p = s.pending.as_mut().filter(|p| p.id == id)?;
                if !self.current(p) {
                    return None;
                }
                let text = text?;
                let _ = p.place.take()?.fill(&text);
                p.text = Some(text);
                Some(())
            })
            .flatten();
        if sent.is_none() {
            self.finish(id, false);
        }
    }

    fn finish(&'static self, id: u32, ok: bool) {
        let pending = self
            .state
            .try_update_value(|s| {
                if s.pending.as_ref()?.id != id {
                    return None;
                }
                s.pending.take()
            })
            .flatten();
        let Some(mut p) = pending else { return };
        if let Some(place) = p.place.take() {
            place.cancel();
            self.grid.update(|g| g.cancel_copy(id));
        }
        let Some(text) = p.text.take() else {
            return self.failed();
        };
        if !ok {
            return self.failed();
        }
        // The OS has already accepted the values. A stale cut is now only a copy.
        let cut = if p.cut && self.current(&p) && self.selection() == p.selection {
            p.selection
        } else {
            None
        };
        self.state.update_value(|s| {
            s.ready = Some(Ready {
                id,
                deadline: Date::now() + MOVE_TIMEOUT.as_millis() as f64,
                version: p.version,
                text,
                cut,
            })
        });
        if p.cut {
            (self.announce)(
                self.strings.with_untracked(|s| {
                    if cut.is_some() {
                        s.sheet_cut_ready.clone()
                    } else {
                        s.sheet_cut_copied.clone()
                    }
                }),
                false,
            );
        }
        set_timeout(
            move || {
                let _ = self.state.try_update_value(|s| {
                    if s.ready.as_ref().is_some_and(|r| r.id == id) {
                        s.ready = None;
                    }
                });
            },
            MOVE_TIMEOUT,
        );
    }

    pub fn reset(&self) {
        let pending = self
            .state
            .try_update_value(|s| {
                s.next = s.next.wrapping_add(1);
                s.ready = None;
                s.pending.take()
            })
            .flatten();
        if let Some(p) = pending {
            if let Some(place) = p.place {
                place.cancel();
            }
            self.grid.update(|g| g.cancel_copy(p.id));
        }
    }

    // A newer gesture, a reset, or a changed workbook must never revive
    // an old cut after a modal dialog.
    fn cut_current(&self, ready: &Ready) -> bool {
        Date::now() < ready.deadline
            && self.host.get_value().sheet_version() == Some(ready.version)
            && self.state.with_value(|s| s.next == ready.id)
    }

    /// Clipboard text is not proof of provenance. Only an explicit confirmation
    /// can turn a matching plain-text paste into a move of the original cells.
    pub fn paste(&self, text: &str) -> Option<Vec<SheetEffect>> {
        if self.state.with_value(|s| s.pending.is_some())
            || self.grid.with_untracked(JadawelGridState::moving)
        {
            (self.announce)(
                self.strings
                    .with_untracked(|s| s.sheet_clipboard_wait.clone()),
                true,
            );
            return Some(Vec::new());
        }
        let ready = self.state.try_update_value(|s| s.ready.take()).flatten()?;
        if text != ready.text && text.replace("\r\n", "\n") != ready.text.replace("\r\n", "\n") {
            return None;
        }
        let Some(selected) = ready.cut else {
            // Keep the original embedded line endings if the OS translated them.
            if text.starts_with('"') || super::queue::is_cell_block(text) {
                return Some(super::views::sheet_step(self.grid, self.formula, |g, f| {
                    g.input(f, SheetInput::Paste(ready.text), local_civil_date())
                }));
            }
            return None;
        };
        let effects = self.confirm_move(&ready, selected);
        if effects.is_empty() && self.cut_current(&ready) {
            // Nothing was sent. Allow a retry within the original time limit.
            self.state.update_value(|s| s.ready = Some(ready));
        }
        Some(effects)
    }

    fn confirm_move(&self, ready: &Ready, selected: Selection) -> Vec<SheetEffect> {
        if !self.cut_current(ready) {
            self.failed();
            return Vec::new();
        }
        let Some(dest) = self.selection() else {
            (self.announce)(self.strings.with_untracked(|s| s.sheet_busy.clone()), true);
            return Vec::new();
        };
        let ask = self
            .strings
            .with_untracked(|s| s.sheet_move_confirm.clone());
        if window().confirm_with_message(&ask).ok() != Some(true) {
            return Vec::new();
        }
        if !self.cut_current(ready) || self.selection() != Some(dest) {
            self.failed();
            return Vec::new();
        }
        let effects = self
            .grid
            .try_update(|g| g.move_cut(selected.source, selected.before, local_civil_date()))
            .unwrap_or_default();
        if effects.is_empty() {
            self.failed();
        } else {
            self.formula.update(|f| f.loaded = false);
        }
        effects
    }
}

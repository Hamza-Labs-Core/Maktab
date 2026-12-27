//! The host closes the bridge before replacing an account or destroying a window.
use crate::reducer::{Effect, State, UiEvent};
use slint::{ComponentHandle, Weak};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};

struct Queue {
    state: State,
    pending: VecDeque<UiEvent>,
    scheduled: bool,
    closed: bool,
}
pub struct Bridge<W: ComponentHandle + 'static> {
    window: Weak<W>,
    queue: Arc<Mutex<Queue>>,
    render: fn(&W, &State, Effect),
}
#[derive(Debug)]
pub struct Closed;
impl<W: ComponentHandle + 'static> Bridge<W> {
    /// Render receives an immutable snapshot on the UI thread. On Refresh, request a fresh model.
    pub fn new(window: Weak<W>, state: State, render: fn(&W, &State, Effect)) -> Self {
        Self {
            window,
            queue: Arc::new(Mutex::new(Queue {
                state,
                pending: VecDeque::new(),
                scheduled: false,
                closed: false,
            })),
            render,
        }
    }
    pub fn dispose(&self) {
        let mut q = self.queue.lock().unwrap();
        q.closed = true;
        q.pending.clear();
        q.state.dispose();
    }
    /// Recheck the live model at dispatch time, including after an account swap.
    pub fn submit(
        &self,
        intent: crate::reducer::CloudIntent,
        port: &impl crate::reducer::UiPort,
    ) -> Result<(), crate::reducer::UnsentIntent> {
        let state = self.queue.lock().unwrap().state.clone();
        state.submit(intent, port)
    }
    pub fn push(&self, event: UiEvent) -> Result<(), Closed> {
        let mut q = self.queue.lock().unwrap();
        if q.closed {
            return Err(Closed);
        }
        // A saturated window must be reattached with a fresh snapshot. Never
        // silently drop an ACL update while leaving the old controls authorized.
        if q.pending.len() >= 128 {
            drop(q);
            self.dispose();
            return Err(Closed);
        }
        q.pending.push_back(event);
        if q.scheduled {
            return Ok(());
        }
        q.scheduled = true;
        drop(q);
        let queue = self.queue.clone();
        let render = self.render;
        let drain = move |window: W| {
            let start = Instant::now();
            let mut q = queue.lock().unwrap();
            let depth = q.pending.len();
            while let Some(event) = q.pending.pop_front() {
                let effect = q.state.apply(event);
                if effect != Effect::Ignored {
                    let state = q.state.clone();
                    drop(q);
                    let action = if effect == Effect::Refresh {
                        "refresh"
                    } else {
                        "render"
                    };
                    tracing::info!(name: "ui.transition", action);
                    render(&window, &state, effect);
                    q = queue.lock().unwrap();
                }
            }
            q.scheduled = false;
            drop(q);
            let duration_ms = start.elapsed().as_millis() as u64;
            tracing::info!(name: "ui.drain", depth = depth as u64, duration_ms);
        };
        self.window.upgrade_in_event_loop(drain).map_err(|_| {
            self.dispose();
            Closed
        })
    }
}
/// Construct models only from the UI-thread render callback.
pub fn rows<T: Clone + 'static>(values: Vec<T>) -> slint::ModelRc<T> {
    std::rc::Rc::new(slint::VecModel::from(values)).into()
}

//! The log of a browser page or worker. It runs on one thread, and writes the same lines as
//! `file.rs` with much less code than `tracing-subscriber` brings: every visitor loads it
//! before anything shows.
//!
//! `tracing::Span::current()` does not work with it: this subscriber does not say which span is
//! entered, so what comes back is a span that is nowhere. Keep the span itself where one is
//! needed later. An event or a span without a named parent does find the one it is in.

use crate::layer::{event_line, is_wanted, span_fields};
use serde_json::{Map, Value};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tracing::{
    span::{Attributes, Id, Record},
    Event, Metadata, Subscriber,
};

/// Keeps the spans that are open, and gives each line to `write`.
pub(crate) struct PageSubscriber<W> {
    spans: Mutex<Spans>,
    write: W,
}

#[derive(Default)]
struct Spans {
    /// A span has the number of its place here, counted from one. The place of a closed one
    /// is used again.
    open: Vec<Option<Span>>,
    /// The ones that are entered, and whether each was entered already.
    entered: Vec<(u64, bool)>,
}

struct Span {
    name: &'static str,
    fields: Map<String, Value>,
    parent: Option<u64>,
    /// How many hold it: handles, and the spans inside it.
    refs: usize,
}

impl Spans {
    fn get(&mut self, id: u64) -> Option<&mut Span> {
        self.open.get_mut(id as usize - 1)?.as_mut()
    }

    /// The span that something new is in when it does not name one.
    fn current(&self) -> Option<u64> {
        let mut entered = self.entered.iter().rev();
        entered.find(|(_, again)| !again).map(|(id, _)| *id)
    }

    fn hold(&mut self, id: u64) {
        if let Some(span) = self.get(id) {
            span.refs += 1;
        }
    }

    /// True when `id` was held by nothing else. It is closed then, and so is each span
    /// around it that only that one held.
    fn let_go(&mut self, id: u64) -> bool {
        let mut closed = false;
        let mut next = Some(id);
        while let Some(id) = next {
            let Some(span) = self.get(id) else { break };
            span.refs -= 1;
            if span.refs > 0 {
                break;
            }
            next = span.parent;
            self.open[id as usize - 1] = None;
            closed = true;
        }
        closed
    }
}

impl<W> PageSubscriber<W> {
    pub(crate) fn new(write: W) -> Self {
        Self {
            spans: Mutex::default(),
            write,
        }
    }

    fn spans(&self) -> MutexGuard<'_, Spans> {
        self.spans.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<W: Fn(&str) + 'static> Subscriber for PageSubscriber<W> {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let fields = span_fields::<false>(attrs);
        let mut spans = self.spans();
        let parent = if attrs.is_contextual() {
            spans.current()
        } else {
            attrs.parent().map(Id::into_u64)
        };
        if let Some(parent) = parent {
            spans.hold(parent);
        }
        let span = Some(Span {
            name: attrs.metadata().name(),
            fields,
            parent,
            refs: 1,
        });
        let free = spans.open.iter().position(Option::is_none);
        let at = free.unwrap_or(spans.open.len());
        if free.is_some() {
            spans.open[at] = span;
        } else {
            spans.open.push(span);
        }
        Id::from_u64(at as u64 + 1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if !is_wanted(event.metadata()) {
            return;
        }
        let mut scope = Vec::new();
        {
            let mut spans = self.spans();
            let mut next = if event.is_contextual() {
                spans.current()
            } else {
                event.parent().map(Id::into_u64)
            };
            while let Some(id) = next {
                let Some(span) = spans.get(id) else { break };
                scope.push((span.name, span.fields.clone()));
                next = span.parent;
            }
        }
        scope.reverse();
        (self.write)(&event_line::<false>(event, &scope));
    }

    fn enter(&self, id: &Id) {
        let id = id.into_u64();
        let mut spans = self.spans();
        let again = spans.entered.iter().any(|(other, _)| *other == id);
        spans.entered.push((id, again));
    }

    fn exit(&self, id: &Id) {
        let id = id.into_u64();
        let mut spans = self.spans();
        if let Some(at) = spans.entered.iter().rposition(|(other, _)| *other == id) {
            spans.entered.remove(at);
        }
    }

    fn clone_span(&self, id: &Id) -> Id {
        self.spans().hold(id.into_u64());
        id.clone()
    }

    fn try_close(&self, id: Id) -> bool {
        self.spans().let_go(id.into_u64())
    }
}

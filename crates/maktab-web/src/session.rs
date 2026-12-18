//! Shell state machine, `SessionPort` boundary, multi-file queuing, stale-save guards,
//! worker crash recovery, and redacted local-shell telemetry.

use crate::a11y::{FocusRestoration, FocusTarget, LiveAnnouncement, LivePoliteness};
use crate::commands::CommandContext;
use crate::files::{
    check_overwrite_guard, commit_to_writable, sanitize_download_name, LocalSource, OverwriteGuard,
    PickerMode, SaveDestination, SaveIntent, SaveOutcome, WritableSink,
};
use crate::locale::{resolve_locale, Locale, LocaleStrings};
use maktab_protocol::web::{SizeBucket, WebEngine, WebErrorCode};
use maktab_protocol::{OperationId, RequestId};
use maktab_telemetry::LocalWebContext;
use std::collections::VecDeque;
use uuid::Uuid;

/// Top-level shell route. No document identifiers appear in URLs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Home,
    Local(WebEngine),
    RegionChoice,
}

/// Lifecycle phase of the active local document session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Empty,
    Picking,
    Starting,
    Opening,
    Ready,
    Saving,
    Recovering,
    ReadOnly,
    Closed,
}

/// Core shell state tracked across locale changes, edits, saves, and worker recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShellState {
    pub locale: Locale,
    pub route: Route,
    pub session: [u8; 16],
    pub generation: u32,
    pub rev: u32,
    pub saved: u32,
    pub phase: Phase,
}

impl ShellState {
    pub const fn is_dirty(self) -> bool {
        self.rev != self.saved
    }

    pub const fn active_engine(self) -> Option<WebEngine> {
        match self.route {
            Route::Local(engine) => Some(engine),
            Route::Home | Route::RegionChoice => None,
        }
    }
}

/// Engine worker port implemented against a test double until S01-02 connects WASM workers.
pub trait SessionPort {
    fn open(&mut self, engine: WebEngine, source: &LocalSource) -> Result<(), WebErrorCode>;
    fn export(&mut self, intent: &SaveIntent, draft: &[u8]) -> Result<Vec<u8>, WebErrorCode>;
    fn restart(&mut self) -> Result<(), WebErrorCode>;
}

/// Default in-memory test-double port used by S01-01 before S01-02 attaches real workers.
#[derive(Clone, Debug, Default)]
pub struct InMemorySessionPort {
    pub open_count: u32,
    pub export_count: u32,
    pub restart_count: u32,
}

impl SessionPort for InMemorySessionPort {
    fn open(&mut self, _engine: WebEngine, _source: &LocalSource) -> Result<(), WebErrorCode> {
        self.open_count = self.open_count.saturating_add(1);
        Ok(())
    }

    fn export(&mut self, _intent: &SaveIntent, draft: &[u8]) -> Result<Vec<u8>, WebErrorCode> {
        self.export_count = self.export_count.saturating_add(1);
        Ok(draft.to_vec())
    }

    fn restart(&mut self) -> Result<(), WebErrorCode> {
        self.restart_count = self.restart_count.saturating_add(1);
        Ok(())
    }
}

/// Ticket binding an asynchronous save operation to a specific session, generation, and revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SaveTicket {
    pub session: [u8; 16],
    pub generation: u32,
    pub intent: SaveIntent,
}

/// Result of starting a save before or during sink writing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreparedSave {
    ReadyToWrite {
        ticket: SaveTicket,
        bytes: Vec<u8>,
    },
    DownloadOffered {
        ticket: SaveTicket,
        filename: String,
        mime_type: &'static str,
        bytes: Vec<u8>,
    },
    Outcome(SaveOutcome),
}

/// Main-thread supervisor coordinating local files, queued activations, save lifecycle,
/// crash recovery, focus restoration, and redacted telemetry.
pub struct SessionSupervisor<P: SessionPort> {
    port: P,
    state: ShellState,
    active_source: Option<LocalSource>,
    draft_bytes: Vec<u8>,
    queued_activations: VecDeque<LocalSource>,
    pending_replace: Option<LocalSource>,
    in_flight_save: Option<SaveTicket>,
    automatic_restarts_in_episode: u8,
    focus: FocusRestoration,
    last_announcement: Option<LiveAnnouncement>,
    ephemeral_counter: u128,
}

impl<P: SessionPort> SessionSupervisor<P> {
    /// Mount the shell with explicit/browser/Arabic locale precedence and emit `shell.mount`.
    pub fn mount<S: AsRef<str>>(port: P, explicit: Option<Locale>, browser_prefs: &[S]) -> Self {
        let locale = resolve_locale(explicit, browser_prefs);
        let mut supervisor = Self {
            port,
            state: ShellState {
                locale,
                route: Route::Home,
                session: [0u8; 16],
                generation: 0,
                rev: 0,
                saved: 0,
                phase: Phase::Empty,
            },
            active_source: None,
            draft_bytes: Vec::new(),
            queued_activations: VecDeque::new(),
            pending_replace: None,
            in_flight_save: None,
            automatic_restarts_in_episode: 0,
            focus: FocusRestoration::new(FocusTarget::OpenFileButton),
            last_announcement: None,
            ephemeral_counter: 1,
        };

        let ctx = supervisor.next_web_context();
        let _guard = ctx.span().entered();
        tracing::info!(
            name: "shell.mount",
            engine = "none",
            locale = locale.as_str(),
            picker_mode = PickerMode::None.as_str(),
            size_bucket = SizeBucket::Empty.as_str(),
            outcome = "ok",
            "mounted web shell"
        );

        supervisor
    }

    pub fn state(&self) -> ShellState {
        self.state
    }

    pub fn port(&self) -> &P {
        &self.port
    }

    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }

    pub fn active_source(&self) -> Option<&LocalSource> {
        self.active_source.as_ref()
    }

    pub fn draft_bytes(&self) -> &[u8] {
        &self.draft_bytes
    }

    pub fn pending_replace(&self) -> Option<&LocalSource> {
        self.pending_replace.as_ref()
    }

    pub fn queued_len(&self) -> usize {
        self.queued_activations.len()
    }

    pub fn focus(&self) -> FocusRestoration {
        self.focus
    }

    pub fn last_announcement(&self) -> Option<&LiveAnnouncement> {
        self.last_announcement.as_ref()
    }

    pub fn command_context(&self, is_composing: bool) -> CommandContext {
        CommandContext {
            has_document: self.active_source.is_some(),
            is_dirty: self.state.is_dirty(),
            is_saving: self.state.phase == Phase::Saving,
            is_recovering: self.state.phase == Phase::Recovering,
            is_composing,
            modal_open: self.pending_replace.is_some(),
        }
    }

    /// Change UI locale without resetting session identity, dirty edits, or active document.
    pub fn set_locale(&mut self, locale: Locale) {
        if self.state.locale == locale {
            return;
        }
        self.state.locale = locale;
        let engine = self.engine_label();
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();
        tracing::info!(
            name: "locale.change",
            engine,
            locale = locale.as_str(),
            picker_mode = PickerMode::None.as_str(),
            size_bucket = SizeBucket::Empty.as_str(),
            outcome = "ok",
            "changed shell locale"
        );
    }

    /// Begin picking a file. Cancellation via `cancel_pick()` restores the prior phase.
    pub fn begin_pick(&mut self) -> Phase {
        let prev = self.state.phase;
        self.state.phase = Phase::Picking;
        prev
    }

    /// Handle picker cancellation without mutating the active document or dirty state.
    pub fn cancel_pick(&mut self, previous_phase: Phase, mode: PickerMode) {
        self.state.phase = previous_phase;
        let engine = self.engine_label();
        let locale = self.state.locale.as_str();
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();
        tracing::info!(
            name: "file.pick",
            engine,
            locale,
            picker_mode = mode.as_str(),
            size_bucket = SizeBucket::Empty.as_str(),
            outcome = "cancelled",
            code = WebErrorCode::Cancelled.as_str(),
            "picker cancelled"
        );
    }

    /// Queue one or more independently dropped or picked files.
    ///
    /// Extra files are queued as independent activations and never interpreted as a save
    /// destination. If the active session has unsaved edits, prompts before replacing work.
    pub fn enqueue_sources(
        &mut self,
        sources: impl IntoIterator<Item = LocalSource>,
    ) -> Result<(), WebErrorCode> {
        for source in sources {
            self.queued_activations.push_back(source);
        }
        self.advance_activation_queue()
    }

    /// Open a blank local document for one of the five engines (or prompt if dirty).
    pub fn launch_engine(
        &mut self,
        engine: WebEngine,
        display_name: &str,
    ) -> Result<(), WebErrorCode> {
        let blank = LocalSource::blank(engine, display_name);
        self.enqueue_sources([blank])
    }

    /// User confirmed replacing dirty edits with the next queued file.
    pub fn confirm_replace_dirty(&mut self) -> Result<(), WebErrorCode> {
        let Some(next) = self.pending_replace.take() else {
            return Ok(());
        };
        let _ = self.focus.exit_modal();
        self.open_source_immediately(next)
    }

    /// User cancelled replacing dirty edits; restore focus and keep current session intact.
    pub fn cancel_replace_dirty(&mut self) {
        self.pending_replace = None;
        self.queued_activations.clear();
        let _ = self.focus.exit_modal();
    }

    fn advance_activation_queue(&mut self) -> Result<(), WebErrorCode> {
        if self.pending_replace.is_some() {
            return Ok(());
        }
        let Some(next) = self.queued_activations.pop_front() else {
            return Ok(());
        };
        if self.state.is_dirty() && self.active_source.is_some() {
            self.pending_replace = Some(next);
            self.focus.enter_modal(FocusTarget::DirtyPromptCancelButton);
            return Ok(());
        }
        self.open_source_immediately(next)
    }

    fn open_source_immediately(&mut self, source: LocalSource) -> Result<(), WebErrorCode> {
        let engine = source.engine;
        let mode = source.picker_mode;
        let bucket = source.size_bucket();
        let locale = self.state.locale.as_str();

        self.state.phase = Phase::Opening;
        let open_result = self.port.open(engine, &source);
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();

        match open_result {
            Ok(()) => {
                let session_id = self.next_session_id();
                self.state.session = session_id;
                self.state.generation = self.state.generation.wrapping_add(1).max(1);
                self.state.route = Route::Local(engine);
                self.state.rev = 0;
                self.state.saved = 0;
                self.state.phase = Phase::Ready;
                self.draft_bytes = source.original_bytes.clone();
                self.active_source = Some(source);
                self.in_flight_save = None;
                self.automatic_restarts_in_episode = 0;
                self.focus.set_active(FocusTarget::EditorSurface);

                let strings = LocaleStrings::load(self.state.locale);
                self.announce(LivePoliteness::Polite, strings.toast_opened);

                tracing::info!(
                    name: "file.pick",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "ok",
                    "opened local file"
                );
                Ok(())
            }
            Err(code) => {
                self.state.phase = if self.active_source.is_some() {
                    Phase::Ready
                } else {
                    Phase::Empty
                };
                tracing::warn!(
                    name: "file.pick",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    "local file open failed"
                );
                Err(code)
            }
        }
    }

    /// Record a committed local edit in tab memory while keeping `original_bytes` immutable.
    pub fn record_edit(&mut self, new_draft: Vec<u8>) -> Result<u32, WebErrorCode> {
        if self.active_source.is_none() || self.state.phase == Phase::Recovering {
            return Err(WebErrorCode::Conflict);
        }
        let next_rev = self.state.rev.checked_add(1).ok_or(WebErrorCode::Limit)?;
        self.state.rev = next_rev;
        self.draft_bytes = new_draft;
        Ok(next_rev)
    }

    /// Prepare a revision-bound export for a user-selected save destination.
    ///
    /// - Enforces overwrite permission and original stamp/digest match before exporting.
    /// - Preserves unchanged original bytes byte-for-byte when `rev == 0`.
    /// - Blocks unsafe lossy exports when preservation flags forbid it.
    /// - On worker `Trap`, suspends writes (zero writable stream), retains dirty revision,
    ///   triggers at most one automatic restart, ignores stale replies, and moves keyboard
    ///   focus to recovery actions.
    pub fn prepare_save(&mut self, destination: SaveDestination) -> PreparedSave {
        let Some(source) = self.active_source.as_ref() else {
            return PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Conflict));
        };
        if self.state.phase == Phase::Recovering {
            return PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap));
        }

        let engine = source.engine;
        let format = source.format;
        let locale = self.state.locale.as_str();
        let bucket = source.size_bucket();
        let mode = match destination {
            SaveDestination::DownloadFallback => PickerMode::Download,
            SaveDestination::SaveCopy | SaveDestination::OverwriteOriginal { .. } => {
                PickerMode::Fsa
            }
        };

        // 1. Check overwrite permission and disk stamp/digest before any export or write.
        match check_overwrite_guard(destination) {
            OverwriteGuard::Proceed => {}
            OverwriteGuard::RedirectToCopy => {
                let strings = LocaleStrings::load(self.state.locale);
                self.announce(LivePoliteness::Polite, strings.toast_redirected_copy);
                let ctx = self.next_web_context();
                let _guard = ctx.span().entered();
                tracing::warn!(
                    name: "file.save",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "redirected_to_copy",
                    code = WebErrorCode::Conflict.as_str(),
                    "original changed on disk"
                );
                return PreparedSave::Outcome(SaveOutcome::RedirectedToCopy);
            }
            OverwriteGuard::Deny(code) => {
                let ctx = self.next_web_context();
                let _guard = ctx.span().entered();
                tracing::warn!(
                    name: "file.save",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    "save permission denied"
                );
                return PreparedSave::Outcome(SaveOutcome::Failed(code));
            }
        }

        // 2. If edited, verify preservation flags before exporting.
        let is_unchanged_original = self.state.rev == 0;
        if !is_unchanged_original {
            if let Err(code) = source.preservation.check_edited_export() {
                let ctx = self.next_web_context();
                let _guard = ctx.span().entered();
                tracing::warn!(
                    name: "file.save",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    "unsafe export blocked"
                );
                return PreparedSave::Outcome(SaveOutcome::Failed(code));
            }
        }

        let intent = SaveIntent {
            session: self.state.session,
            rev: self.state.rev,
            format,
            destination,
        };
        let ticket = SaveTicket {
            session: self.state.session,
            generation: self.state.generation,
            intent,
        };
        self.state.phase = Phase::Saving;
        self.in_flight_save = Some(ticket);

        // 3. Unchanged export returns the immutable original bytes directly without lossy export.
        let exported = if is_unchanged_original {
            Ok(source.original_bytes.clone())
        } else {
            self.port.export(&intent, &self.draft_bytes)
        };

        match exported {
            Ok(bytes) => {
                if destination == SaveDestination::DownloadFallback {
                    let filename = sanitize_download_name(&source.display_name, format);
                    PreparedSave::DownloadOffered {
                        ticket,
                        filename,
                        mime_type: format.mime_type(),
                        bytes,
                    }
                } else {
                    PreparedSave::ReadyToWrite { ticket, bytes }
                }
            }
            Err(WebErrorCode::Trap) => {
                self.handle_worker_trap(engine, bucket);
                PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
            }
            Err(code) => {
                self.state.phase = Phase::Ready;
                self.in_flight_save = None;
                let ctx = self.next_web_context();
                let _guard = ctx.span().entered();
                tracing::warn!(
                    name: "file.save",
                    engine = engine.as_str(),
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    "export failed"
                );
                PreparedSave::Outcome(SaveOutcome::Failed(code))
            }
        }
    }

    /// Execute a prepared write through a `WritableSink` (calling `abort` on write/close failure)
    /// and reconcile the save completion with the active revision.
    pub fn finish_writable_save<S: WritableSink>(
        &mut self,
        ticket: SaveTicket,
        bytes: &[u8],
        sink: &mut S,
    ) -> SaveOutcome {
        if !self.is_ticket_current(ticket) {
            return SaveOutcome::Cancelled;
        }
        let outcome = commit_to_writable(sink, bytes);
        self.complete_save(ticket, outcome.clone());
        outcome
    }

    /// Reconcile an asynchronous save completion against the current session, generation,
    /// and revision.
    ///
    /// - Stale session/generation replies are ignored.
    /// - If a newer edit arrived (`self.state.rev > ticket.intent.rev`), writing only marks
    ///   `ticket.intent.rev` as saved so newer edits remain dirty.
    /// - Download fallback announces `"Download offered"` / `"التنزيل متاح"` without marking
    ///   disk persistence confirmed.
    pub fn complete_save(&mut self, ticket: SaveTicket, outcome: SaveOutcome) -> bool {
        if !self.is_ticket_current(ticket) {
            return false;
        }
        self.in_flight_save = None;
        if self.state.phase == Phase::Saving {
            self.state.phase = Phase::Ready;
        }

        let engine = self.engine_label();
        let locale = self.state.locale.as_str();
        let bucket = self
            .active_source
            .as_ref()
            .map_or(SizeBucket::Empty, LocalSource::size_bucket);
        let mode = match ticket.intent.destination {
            SaveDestination::DownloadFallback => PickerMode::Download,
            SaveDestination::SaveCopy | SaveDestination::OverwriteOriginal { .. } => {
                PickerMode::Fsa
            }
        };

        let strings = LocaleStrings::load(self.state.locale);
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();

        match outcome {
            SaveOutcome::Written(stamp) => {
                if ticket.intent.rev <= self.state.rev && ticket.intent.rev > self.state.saved {
                    self.state.saved = ticket.intent.rev;
                }
                if let Some(source) = self.active_source.as_mut() {
                    if matches!(
                        ticket.intent.destination,
                        SaveDestination::OverwriteOriginal { .. }
                    ) && ticket.intent.rev == self.state.rev
                    {
                        source.stamp = stamp;
                    }
                }
                self.announce(LivePoliteness::Polite, strings.toast_saved);
                tracing::info!(
                    name: "file.save",
                    engine,
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "written",
                    "local save written"
                );
            }
            SaveOutcome::DownloadOffered { .. } => {
                // Retain unconfirmed dirty work: do not advance `self.state.saved`.
                self.announce(LivePoliteness::Polite, strings.toast_download_offered);
                tracing::info!(
                    name: "file.save",
                    engine,
                    locale,
                    picker_mode = PickerMode::Download.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "download_offered",
                    "download offered"
                );
            }
            SaveOutcome::Cancelled => {
                tracing::info!(
                    name: "file.save",
                    engine,
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "cancelled",
                    code = WebErrorCode::Cancelled.as_str(),
                    "save cancelled"
                );
            }
            SaveOutcome::RedirectedToCopy => {
                self.announce(LivePoliteness::Polite, strings.toast_redirected_copy);
                tracing::warn!(
                    name: "file.save",
                    engine,
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "redirected_to_copy",
                    code = WebErrorCode::Conflict.as_str(),
                    "redirected to copy"
                );
            }
            SaveOutcome::Failed(code) => {
                tracing::warn!(
                    name: "file.save",
                    engine,
                    locale,
                    picker_mode = mode.as_str(),
                    size_bucket = bucket.as_str(),
                    outcome = "failed",
                    code = code.as_str(),
                    "save failed"
                );
            }
        }
        true
    }

    /// Complete recovery after the restarted worker verifies replayed edits.
    pub fn mark_session_recovered(&mut self, generation: u32) -> bool {
        if self.state.phase != Phase::Recovering || generation != self.state.generation {
            return false;
        }
        self.state.phase = Phase::Ready;
        self.automatic_restarts_in_episode = 0;
        let _ = self.focus.exit_modal();
        let strings = LocaleStrings::load(self.state.locale);
        self.announce(LivePoliteness::Polite, strings.status_recovered);

        let engine = self.engine_label();
        let locale = self.state.locale.as_str();
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();
        tracing::info!(
            name: "session.recover",
            engine,
            locale,
            picker_mode = PickerMode::None.as_str(),
            size_bucket = SizeBucket::Empty.as_str(),
            outcome = "recovered",
            "session recovered"
        );
        true
    }

    /// Close the active document, dropping all local buffers and handles after confirmation.
    pub fn close_document(&mut self, allow_discard_dirty: bool) -> Result<(), WebErrorCode> {
        if self.state.is_dirty() && !allow_discard_dirty {
            return Err(WebErrorCode::Conflict);
        }
        self.active_source = None;
        self.draft_bytes.clear();
        self.queued_activations.clear();
        self.pending_replace = None;
        self.in_flight_save = None;
        self.state.route = Route::Home;
        self.state.rev = 0;
        self.state.saved = 0;
        self.state.phase = Phase::Closed;
        self.focus.set_active(FocusTarget::OpenFileButton);
        Ok(())
    }

    fn handle_worker_trap(&mut self, engine: WebEngine, bucket: SizeBucket) {
        // Invalidate the current worker generation so any late replies from it are ignored.
        self.state.generation = self.state.generation.wrapping_add(1).max(1);
        self.in_flight_save = None;
        self.state.phase = Phase::Recovering;
        self.focus.focus_recovery();

        let strings = LocaleStrings::load(self.state.locale);
        self.announce(LivePoliteness::Assertive, strings.toast_recovering);

        let locale = self.state.locale.as_str();
        let ctx = self.next_web_context();
        let _guard = ctx.span().entered();

        if self.automatic_restarts_in_episode == 0 {
            self.automatic_restarts_in_episode = 1;
            match self.port.restart() {
                Ok(()) => {
                    tracing::warn!(
                        name: "session.recover",
                        engine = engine.as_str(),
                        locale,
                        picker_mode = PickerMode::None.as_str(),
                        size_bucket = bucket.as_str(),
                        outcome = "restarted",
                        code = WebErrorCode::Trap.as_str(),
                        "worker trapped; requested single automatic restart"
                    );
                }
                Err(code) => {
                    tracing::error!(
                        name: "session.recover",
                        engine = engine.as_str(),
                        locale,
                        picker_mode = PickerMode::None.as_str(),
                        size_bucket = bucket.as_str(),
                        outcome = "quarantined",
                        code = code.as_str(),
                        "worker restart failed"
                    );
                }
            }
        } else {
            tracing::error!(
                name: "session.recover",
                engine = engine.as_str(),
                locale,
                picker_mode = PickerMode::None.as_str(),
                size_bucket = bucket.as_str(),
                outcome = "quarantined",
                code = WebErrorCode::Trap.as_str(),
                "repeated worker fault; halted automatic retries"
            );
        }
    }

    fn is_ticket_current(&self, ticket: SaveTicket) -> bool {
        self.in_flight_save == Some(ticket)
            && ticket.session == self.state.session
            && ticket.generation == self.state.generation
    }

    fn announce(&mut self, politeness: LivePoliteness, message: String) {
        self.last_announcement = Some(LiveAnnouncement {
            politeness,
            message,
        });
    }

    fn engine_label(&self) -> &'static str {
        self.state.active_engine().map_or("none", WebEngine::as_str)
    }

    fn next_web_context(&mut self) -> LocalWebContext {
        let req = self.next_ephemeral_u128();
        let op = self.next_ephemeral_u128();
        LocalWebContext {
            request_id: RequestId(Uuid::from_u128(req)),
            op_id: OperationId(Uuid::from_u128(op)),
        }
    }

    fn next_session_id(&mut self) -> [u8; 16] {
        self.next_ephemeral_u128().to_be_bytes()
    }

    fn next_ephemeral_u128(&mut self) -> u128 {
        let value = self.ephemeral_counter;
        self.ephemeral_counter = self.ephemeral_counter.wrapping_add(1).max(1);
        value
    }
}

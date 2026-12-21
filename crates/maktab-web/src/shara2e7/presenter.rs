//! Sans-I/O Shara2e7 presenter mode state machine (`S01-06`).
//!
//! Matches PowerPoint presenter behaviour:
//! - Visible slide sequence skipping hidden slides, rejecting empty sequences.
//! - Monotonic elapsed timing with pause/resume.
//! - Document-level keyboard and presentation clicker bindings outside IME:
//!   `Space`/`PageDown`/`ArrowRight`/`ArrowDown`/`N` (next),
//!   `Backspace`/`PageUp`/`ArrowLeft`/`ArrowUp`/`P` (previous),
//!   `Home`/`End` (first/last slide), digits + `Enter` (jump to 1-based slide),
//!   `B`/`.` (black screen), `W`/`,` (white screen), `K` (pause timer), `Escape` (end).
//! - Inline audience-only fallback with private DOM removed when no window can open.
//! - Distinct `PopupClosed` vs `WorkerTrap` recovery requiring explicit Resume. A paused,
//!   blanked or stopped show stays that way when the audience window reloads.

use crate::locale::{format_localized_count, Locale};
use crate::shara2e7::slides::visible_slide_sequence;
use maktab_protocol::web::scene::{
    AudienceEvent, AudienceNavIntent, DeckSummary, PresentState, SceneFallbackReason,
};
use maktab_protocol::web::{WebEngine, WebErrorCode};

/// Snapshot of presenter state matching the S01-06 specification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Presenter {
    pub state: PresentState,
    pub current: u64,
    pub elapsed_ms: u64,
    pub rev: u32,
}

/// Active audience blanking screen mode (PowerPoint `B` black / `W` white).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BlankMode {
    #[default]
    None,
    Black,
    White,
}

impl BlankMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Black => "black",
            Self::White => "white",
        }
    }
}

/// Action triggered by a keyboard or presentation clicker event outside IME.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentKeyAction {
    Next,
    Prev,
    First,
    Last,
    /// Jump to 1-based visible slide number (`number` + `Enter`).
    Jump(u32),
    ToggleBlank,
    ToggleWhite,
    TogglePause,
    End,
}

impl PresentKeyAction {
    pub const fn from_nav_intent(intent: AudienceNavIntent) -> Self {
        match intent {
            AudienceNavIntent::Next => Self::Next,
            AudienceNavIntent::Prev => Self::Prev,
            AudienceNavIntent::First => Self::First,
            AudienceNavIntent::Last => Self::Last,
            AudienceNavIntent::Jump(n) => Self::Jump(n),
            AudienceNavIntent::ToggleBlack => Self::ToggleBlank,
            AudienceNavIntent::ToggleWhite => Self::ToggleWhite,
            AudienceNavIntent::End => Self::End,
        }
    }

    pub const fn to_nav_intent(self) -> Option<AudienceNavIntent> {
        match self {
            Self::Next => Some(AudienceNavIntent::Next),
            Self::Prev => Some(AudienceNavIntent::Prev),
            Self::First => Some(AudienceNavIntent::First),
            Self::Last => Some(AudienceNavIntent::Last),
            Self::Jump(n) => Some(AudienceNavIntent::Jump(n)),
            Self::ToggleBlank => Some(AudienceNavIntent::ToggleBlack),
            Self::ToggleWhite => Some(AudienceNavIntent::ToggleWhite),
            Self::End => Some(AudienceNavIntent::End),
            Self::TogglePause => None,
        }
    }
}

/// Stateful keyboard decoder supporting PowerPoint `number + Enter` slide jumps alongside
/// single-key clicker/presenter shortcuts outside IME composition.
#[derive(Clone, Debug, Default)]
pub struct PresentKeyDecoder {
    digits: String,
}

impl PresentKeyDecoder {
    pub fn clear(&mut self) {
        self.digits.clear();
    }

    pub fn pending_digits(&self) -> &str {
        &self.digits
    }

    /// Process one `KeyboardEvent.key` value. Returns `Some(action)` when a shortcut fires.
    pub fn on_key(&mut self, key: &str, is_composing: bool) -> Option<PresentKeyAction> {
        if is_composing {
            return None;
        }
        if key.len() == 1 {
            let ch = key.chars().next()?;
            if ch.is_ascii_digit() {
                if self.digits.len() < 4 {
                    self.digits.push(ch);
                }
                return None;
            }
        }
        if key == "Enter" {
            if !self.digits.is_empty() {
                let parsed = self.digits.parse::<u32>().ok();
                self.digits.clear();
                if let Some(n) = parsed.filter(|&n| n > 0) {
                    return Some(PresentKeyAction::Jump(n));
                }
                return None;
            }
            return Some(PresentKeyAction::Next);
        }
        self.digits.clear();
        handle_present_key(key, false)
    }

    /// True when a focused button takes `key` itself: Space always, and Enter unless
    /// a slide number was typed first.
    pub fn leaves_to_button(&self, key: &str) -> bool {
        key == " " || (key == "Enter" && self.digits.is_empty())
    }
}

/// Presenter session controller owned strictly by the presenter window.
#[derive(Clone, Debug, Default)]
pub struct PresenterController {
    state: PresentState,
    sequence: Vec<u64>,
    position: usize,
    rev: u32,
    elapsed_ms: u64,
    timer_anchor_ms: Option<u64>,
    blank_mode: BlankMode,
    inline_fallback: bool,
    fallback_reason: SceneFallbackReason,
    at_end_card: bool,
    /// Resume was pressed and waits for the audience window it opened.
    resume_on_connect: bool,
    pub key_decoder: PresentKeyDecoder,
}

impl PresenterController {
    pub fn snapshot(&self) -> Presenter {
        Presenter {
            state: self.state,
            current: self.current_slide_id().unwrap_or(0),
            elapsed_ms: self.elapsed_ms,
            rev: self.rev,
        }
    }

    pub fn state(&self) -> PresentState {
        self.state
    }

    pub fn rev(&self) -> u32 {
        self.rev
    }

    pub fn sequence(&self) -> &[u64] {
        &self.sequence
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn current_slide_id(&self) -> Option<u64> {
        self.sequence.get(self.position).copied()
    }

    pub fn next_slide_id(&self) -> Option<u64> {
        if self.at_end_card {
            None
        } else {
            self.sequence.get(self.position + 1).copied()
        }
    }

    pub fn is_at_last_slide(&self) -> bool {
        !self.sequence.is_empty() && self.position + 1 == self.sequence.len()
    }

    pub fn is_at_end_card(&self) -> bool {
        self.at_end_card
    }

    pub fn blank_mode(&self) -> BlankMode {
        self.blank_mode
    }

    pub fn is_blanked(&self) -> bool {
        self.blank_mode != BlankMode::None
    }

    pub fn is_inline_fallback(&self) -> bool {
        self.inline_fallback
    }

    pub fn fallback_reason(&self) -> SceneFallbackReason {
        self.fallback_reason
    }

    pub fn is_presenting(&self) -> bool {
        matches!(
            self.state,
            PresentState::Starting
                | PresentState::Live
                | PresentState::Paused
                | PresentState::Recovering
        )
    }

    /// Edits are paused while live presentation or recovery is active.
    pub fn is_editing_locked(&self) -> bool {
        self.is_presenting()
    }

    pub fn elapsed_ms(&self, now_ms: u64) -> u64 {
        match (self.state, self.timer_anchor_ms) {
            (PresentState::Live, Some(anchor)) => self
                .elapsed_ms
                .saturating_add(now_ms.saturating_sub(anchor)),
            _ => self.elapsed_ms,
        }
    }

    /// Start presentation from a user gesture at a committed revision.
    ///
    /// Resolves visible slides (skipping hidden slides) and refuses an empty visible sequence.
    /// Remains in [`PresentState::Starting`] until either the audience handshake completes
    /// (`mark_live`) or inline fallback is entered (`enter_inline_fallback`).
    pub fn start(
        &mut self,
        summary: &DeckSummary,
        requested_start: Option<u64>,
        now_ms: u64,
    ) -> Result<u64, WebErrorCode> {
        let visible = visible_slide_sequence(summary);
        if visible.is_empty() {
            self.fallback_reason = SceneFallbackReason::EmptySequence;
            self.emit_telemetry(
                "present_start",
                SceneFallbackReason::EmptySequence,
                "failed",
            );
            return Err(WebErrorCode::Conflict);
        }
        let pos = requested_start
            .and_then(|id| visible.iter().position(|&v| v == id))
            .unwrap_or(0);
        self.sequence = visible;
        self.position = pos;
        self.rev = summary.rev;
        self.elapsed_ms = 0;
        self.timer_anchor_ms = Some(now_ms);
        self.blank_mode = BlankMode::None;
        self.inline_fallback = false;
        self.fallback_reason = SceneFallbackReason::None;
        self.at_end_card = false;
        self.resume_on_connect = false;
        self.key_decoder.clear();
        self.state = PresentState::Starting;
        self.emit_telemetry("present_start", SceneFallbackReason::None, "ok");
        Ok(self.sequence[self.position])
    }

    /// The audience window finished its handshake. A show that is starting, or whose
    /// Resume opened this window, goes live. Any other state is kept with its timer
    /// and blank screen, because the window may only have been reloaded.
    pub fn audience_connected(&mut self, now_ms: u64) {
        let resumed =
            self.state == PresentState::Recovering && std::mem::take(&mut self.resume_on_connect);
        if self.state == PresentState::Starting || resumed {
            if resumed {
                self.at_end_card = false;
            }
            self.state = PresentState::Live;
            self.blank_mode = BlankMode::None;
            self.fallback_reason = SceneFallbackReason::None;
            self.timer_anchor_ms = Some(now_ms);
            self.emit_telemetry("present_resume", self.fallback_reason, "ok");
        }
    }

    /// The presenter pressed Resume and a new audience window is opening.
    pub fn resume_when_connected(&mut self) {
        self.resume_on_connect = self.state == PresentState::Recovering;
    }

    /// Edits sent just before the show are acknowledged while it runs. Editing is
    /// locked meanwhile, so the newer revision is still the presenter's own deck.
    pub fn on_revision(&mut self, rev: u32) {
        if self.is_presenting() {
            self.rev = rev;
        }
    }

    /// Switch to the inline audience-only view when no audience window can open.
    pub fn enter_inline_fallback(&mut self, reason: SceneFallbackReason, now_ms: u64) {
        self.inline_fallback = true;
        self.fallback_reason = reason;
        self.resume_on_connect = false;
        if matches!(
            self.state,
            PresentState::Starting | PresentState::Recovering
        ) {
            self.blank_mode = BlankMode::None;
            self.state = PresentState::Live;
            self.timer_anchor_ms = Some(now_ms);
        }
        self.emit_telemetry("present_start", reason, "ok");
    }

    /// True on the end-of-show card, where one more Next leaves the show.
    pub fn next_ends_show(&self) -> bool {
        self.at_end_card && self.can_navigate()
    }

    /// Slides and the blank screen answer only while the show runs. After a fault
    /// they wait for Resume.
    pub fn can_navigate(&self) -> bool {
        matches!(
            self.state,
            PresentState::Live | PresentState::Paused | PresentState::Starting
        )
    }

    /// Advance to the next visible slide. Past the last slide enters the end-of-show blank card.
    pub fn next_slide(&mut self) -> Option<u64> {
        if !self.can_navigate() {
            return None;
        }
        if self.position + 1 < self.sequence.len() {
            self.position += 1;
            self.at_end_card = false;
            self.blank_mode = BlankMode::None;
            self.emit_telemetry("present_next", SceneFallbackReason::None, "ok");
            self.current_slide_id()
        } else {
            self.at_end_card = true;
            self.blank_mode = BlankMode::Black;
            self.emit_telemetry("present_next", SceneFallbackReason::None, "ok");
            None
        }
    }

    /// Go back to the previous visible slide (or leave the end card back to the last slide).
    pub fn prev_slide(&mut self) -> Option<u64> {
        if !self.can_navigate() {
            return None;
        }
        if self.at_end_card {
            self.at_end_card = false;
            self.blank_mode = BlankMode::None;
            self.emit_telemetry("present_prev", SceneFallbackReason::None, "ok");
            return self.current_slide_id();
        }
        if self.position > 0 {
            self.position -= 1;
            self.blank_mode = BlankMode::None;
            self.emit_telemetry("present_prev", SceneFallbackReason::None, "ok");
            self.current_slide_id()
        } else {
            None
        }
    }

    /// Jump to the first visible slide (`Home`).
    pub fn first_slide(&mut self) -> Option<u64> {
        if !self.can_navigate() || self.sequence.is_empty() {
            return None;
        }
        self.position = 0;
        self.at_end_card = false;
        self.blank_mode = BlankMode::None;
        self.emit_telemetry("present_prev", SceneFallbackReason::None, "ok");
        self.current_slide_id()
    }

    /// Jump to the last visible slide (`End`).
    pub fn last_slide(&mut self) -> Option<u64> {
        if !self.can_navigate() || self.sequence.is_empty() {
            return None;
        }
        self.position = self.sequence.len() - 1;
        self.at_end_card = false;
        self.blank_mode = BlankMode::None;
        self.emit_telemetry("present_next", SceneFallbackReason::None, "ok");
        self.current_slide_id()
    }

    /// Jump to a 1-based visible slide number (`number + Enter`, clamped to valid sequence bounds).
    pub fn jump_to_slide_number(&mut self, one_based: u32) -> Option<u64> {
        if !self.can_navigate() || self.sequence.is_empty() || one_based == 0 {
            return None;
        }
        let target_idx = ((one_based - 1) as usize).min(self.sequence.len() - 1);
        self.position = target_idx;
        self.at_end_card = false;
        self.blank_mode = BlankMode::None;
        self.emit_telemetry("present_next", SceneFallbackReason::None, "ok");
        self.current_slide_id()
    }

    pub fn pause(&mut self, now_ms: u64) {
        if self.state == PresentState::Live {
            self.elapsed_ms = self.elapsed_ms(now_ms);
            self.timer_anchor_ms = None;
            self.state = PresentState::Paused;
            self.emit_telemetry("present_pause", SceneFallbackReason::None, "ok");
        }
    }

    pub fn resume(&mut self, now_ms: u64) {
        if self.state == PresentState::Paused {
            self.timer_anchor_ms = Some(now_ms);
            self.state = PresentState::Live;
            self.emit_telemetry("present_resume", SceneFallbackReason::None, "ok");
        }
    }

    pub fn toggle_pause(&mut self, now_ms: u64) {
        match self.state {
            PresentState::Live => self.pause(now_ms),
            PresentState::Paused => self.resume(now_ms),
            _ => {}
        }
    }

    /// Toggle black screen (`B` / `.`). Returns `Some(AudienceEvent::Blank)` when entering black,
    /// or `None` when returning to the active slide.
    pub fn toggle_blank(&mut self) -> Option<AudienceEvent> {
        if !self.can_navigate() {
            return None;
        }
        self.blank_mode = if self.blank_mode == BlankMode::Black {
            BlankMode::None
        } else {
            BlankMode::Black
        };
        self.emit_telemetry("present_blank", SceneFallbackReason::None, "ok");
        (self.blank_mode == BlankMode::Black).then_some(AudienceEvent::Blank)
    }

    /// Toggle white screen (`W` / `,`). Returns `Some(AudienceEvent::White)` when entering white,
    /// or `None` when returning to the active slide.
    pub fn toggle_white(&mut self) -> Option<AudienceEvent> {
        if !self.can_navigate() {
            return None;
        }
        self.blank_mode = if self.blank_mode == BlankMode::White {
            BlankMode::None
        } else {
            BlankMode::White
        };
        self.emit_telemetry("present_blank", SceneFallbackReason::None, "ok");
        (self.blank_mode == BlankMode::White).then_some(AudienceEvent::White)
    }

    /// Freeze/blank the audience and pause timing on worker trap. Never automatically resumes.
    pub fn on_worker_fault(&mut self, now_ms: u64) -> AudienceEvent {
        if self.is_presenting() {
            self.elapsed_ms = self.elapsed_ms(now_ms);
            self.timer_anchor_ms = None;
            self.blank_mode = BlankMode::Black;
            self.state = PresentState::Recovering;
            self.resume_on_connect = false;
            self.fallback_reason = SceneFallbackReason::WorkerTrap;
            self.emit_telemetry("present_recover", SceneFallbackReason::WorkerTrap, "ok");
        }
        AudienceEvent::Blank
    }

    /// Pause timing and record `PopupClosed` (distinct from `WorkerTrap`) when the user closes
    /// the dedicated `/#audience` popup window. Never automatically reopens.
    pub fn on_popup_closed(&mut self, now_ms: u64) {
        if self.is_presenting() && !self.inline_fallback {
            self.elapsed_ms = self.elapsed_ms(now_ms);
            self.timer_anchor_ms = None;
            self.blank_mode = BlankMode::Black;
            self.state = PresentState::Recovering;
            self.resume_on_connect = false;
            self.fallback_reason = SceneFallbackReason::PopupClosed;
            self.emit_telemetry("present_recover", SceneFallbackReason::PopupClosed, "ok");
        }
    }

    /// Explicit user-triggered Resume after worker recovery and revision verification.
    pub fn resume_after_recovery(
        &mut self,
        summary: &DeckSummary,
        now_ms: u64,
    ) -> Result<u64, WebErrorCode> {
        if self.state != PresentState::Recovering {
            return Err(WebErrorCode::Conflict);
        }
        if summary.rev != self.rev {
            return Err(WebErrorCode::Conflict);
        }
        let visible = visible_slide_sequence(summary);
        if visible.is_empty() {
            return Err(WebErrorCode::Conflict);
        }
        let prev_slide = self.current_slide_id();
        self.sequence = visible;
        self.position = prev_slide
            .and_then(|id| self.sequence.iter().position(|&v| v == id))
            .unwrap_or(0);
        self.blank_mode = BlankMode::None;
        self.at_end_card = false;
        self.resume_on_connect = false;
        self.timer_anchor_ms = Some(now_ms);
        self.state = PresentState::Live;
        self.fallback_reason = SceneFallbackReason::None;
        self.emit_telemetry("present_resume", SceneFallbackReason::None, "ok");
        Ok(self.sequence[self.position])
    }

    /// Exit presentation cleanly without losing edits.
    pub fn end(&mut self, now_ms: u64) -> AudienceEvent {
        self.elapsed_ms = self.elapsed_ms(now_ms);
        self.timer_anchor_ms = None;
        self.blank_mode = BlankMode::None;
        self.inline_fallback = false;
        self.fallback_reason = SceneFallbackReason::None;
        self.at_end_card = false;
        self.resume_on_connect = false;
        self.key_decoder.clear();
        self.state = PresentState::Ended;
        self.emit_telemetry("present_end", SceneFallbackReason::None, "ok");
        self.state = PresentState::Editing;
        AudienceEvent::End
    }

    fn emit_telemetry(&self, action: &str, reason: SceneFallbackReason, outcome: &str) {
        tracing::info!(
            name: "present.state",
            engine = WebEngine::Shara2e7.as_str(),
            action,
            present_state = self.state.as_str(),
            fallback_reason = reason.as_str(),
            outcome,
            "presenter state transition"
        );
    }
}

/// Map stateless presenter keyboard and clicker keys outside IME composition.
pub fn handle_present_key(key: &str, is_composing: bool) -> Option<PresentKeyAction> {
    if is_composing {
        return None;
    }
    match key {
        " " | "PageDown" | "ArrowRight" | "ArrowDown" | "Enter" | "n" | "N" => {
            Some(PresentKeyAction::Next)
        }
        "PageUp" | "ArrowLeft" | "ArrowUp" | "Backspace" | "p" | "P" => {
            Some(PresentKeyAction::Prev)
        }
        "Home" => Some(PresentKeyAction::First),
        "End" => Some(PresentKeyAction::Last),
        "b" | "B" | "." => Some(PresentKeyAction::ToggleBlank),
        "w" | "W" | "," => Some(PresentKeyAction::ToggleWhite),
        "k" | "K" => Some(PresentKeyAction::TogglePause),
        "Escape" => Some(PresentKeyAction::End),
        _ => None,
    }
}

/// Format monotonic elapsed presenter time (`MM:SS`) with localized digits.
pub fn format_elapsed_timer(locale: Locale, elapsed_ms: u64) -> String {
    let total_secs = (elapsed_ms / 1000) as usize;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    let mm = format!("{mins:02}");
    let ss = format!("{secs:02}");
    match locale {
        Locale::En => format!("{mm}:{ss}"),
        Locale::Ar => {
            let m_loc = if mins < 10 {
                format!(
                    "{}{}",
                    format_localized_count(Locale::Ar, 0),
                    format_localized_count(Locale::Ar, mins)
                )
            } else {
                format_localized_count(Locale::Ar, mins)
            };
            let s_loc = if secs < 10 {
                format!(
                    "{}{}",
                    format_localized_count(Locale::Ar, 0),
                    format_localized_count(Locale::Ar, secs)
                )
            } else {
                format_localized_count(Locale::Ar, secs)
            };
            format!("{m_loc}:{s_loc}")
        }
    }
}

//! Isolated same-origin audience window handshake and event receiver (`S01-06`).
//!
//! Enforces:
//! - Fixed `/#audience` fragment with zero document identifiers in URLs.
//! - Exact origin, exact window source, and one-use cryptographic nonce verification
//!   before transferring the dedicated `MessageChannel` port (both on initial connect
//!   and on popup reload reconnect).
//! - Nonce-bound port transfer so an attacker cannot inject an unverified port.
//! - Strict [`AudienceEvent`] decoding so no speaker notes, source bytes, exception text,
//!   URLs, or edit capabilities can ever cross into the audience window.

use crate::shara2e7::presenter::BlankMode;
use maktab_protocol::web::frame::FrameMeta;
use maktab_protocol::web::scene::{AudienceEvent, SceneFallbackReason};
use maktab_protocol::web::{WebEngine, WebErrorCode};

/// Fixed fragment identifying the audience-only window.
pub const AUDIENCE_FRAGMENT: &str = "#audience";

/// One-use handshake verifier owned by the presenter window before handing over a `MessageChannel` port.
#[derive(Clone, Debug)]
pub struct AudienceHandshake {
    expected_origin: String,
    nonce_hex: String,
    consumed: bool,
}

impl AudienceHandshake {
    pub fn new(expected_origin: impl Into<String>, nonce: [u8; 16]) -> Self {
        Self {
            expected_origin: expected_origin.into(),
            nonce_hex: to_hex(&nonce),
            consumed: false,
        }
    }

    pub fn expected_origin(&self) -> &str {
        &self.expected_origin
    }

    /// One-use nonce passed through same-origin `postMessage` handshake (never logged!).
    pub fn nonce_hex(&self) -> &str {
        &self.nonce_hex
    }

    pub fn is_consumed(&self) -> bool {
        self.consumed
    }

    /// Verify exact origin, source identity, and one-use nonce before transferring the port.
    /// Rejects cross-origin origins, wrong sources, bad nonces, and replayed handshakes.
    pub fn verify(
        &mut self,
        actual_origin: &str,
        source_matches: bool,
        received_nonce: &str,
    ) -> Result<(), SceneFallbackReason> {
        if !source_matches || actual_origin != self.expected_origin || actual_origin.is_empty() {
            tracing::warn!(
                name: "present.state",
                engine = WebEngine::Shara2e7.as_str(),
                action = "present_start",
                fallback_reason = SceneFallbackReason::OriginMismatch.as_str(),
                outcome = "rejected",
                "audience handshake rejected on origin or source mismatch"
            );
            return Err(SceneFallbackReason::OriginMismatch);
        }
        if self.consumed || !constant_time_eq(received_nonce.as_bytes(), self.nonce_hex.as_bytes())
        {
            tracing::warn!(
                name: "present.state",
                engine = WebEngine::Shara2e7.as_str(),
                action = "present_start",
                fallback_reason = SceneFallbackReason::NonceMismatch.as_str(),
                outcome = "rejected",
                "audience handshake rejected on nonce mismatch or replay"
            );
            return Err(SceneFallbackReason::NonceMismatch);
        }
        self.consumed = true;
        Ok(())
    }
}

/// Minimal state held inside the `/#audience` window or inline audience-only view.
/// Contains NO notes, NO source bytes, NO journal, and NO edit state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AudienceReceiver {
    pub connected: bool,
    pub blanked: bool,
    pub blank_mode: BlankMode,
    pub ended: bool,
    pub last_frame: Option<FrameMeta>,
    pub frames_received: u64,
}

impl AudienceReceiver {
    pub fn on_connected(&mut self) {
        self.connected = true;
        self.ended = false;
    }

    pub fn on_bytes(&mut self, bytes: &[u8]) -> Result<AudienceEvent, WebErrorCode> {
        let event = AudienceEvent::decode(bytes)?;
        self.apply(event);
        Ok(event)
    }

    pub fn apply(&mut self, event: AudienceEvent) {
        match event {
            AudienceEvent::Frame(meta) => {
                self.blanked = false;
                self.blank_mode = BlankMode::None;
                self.ended = false;
                self.last_frame = Some(meta);
                self.frames_received = self.frames_received.saturating_add(1);
            }
            AudienceEvent::Blank => {
                self.blanked = true;
                self.blank_mode = BlankMode::Black;
                self.last_frame = None;
            }
            AudienceEvent::White => {
                self.blanked = true;
                self.blank_mode = BlankMode::White;
                self.last_frame = None;
            }
            AudienceEvent::End => {
                self.connected = false;
                self.blanked = true;
                self.blank_mode = BlankMode::Black;
                self.ended = true;
                self.last_frame = None;
            }
        }
    }
}

/// Verify an audience-side port-transfer message nonce matches the expected pending nonce.
pub fn verify_port_nonce(expected: &str, received: &str) -> bool {
    expected.len() == 32 && constant_time_eq(expected.as_bytes(), received.as_bytes())
}

/// Return true if `hash` is the exact fixed `/#audience` fragment.
pub fn is_audience_fragment(hash: &str) -> bool {
    hash == AUDIENCE_FRAGMENT
}

fn to_hex(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

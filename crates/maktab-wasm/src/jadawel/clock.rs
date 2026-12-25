//! Browser worker calculation clock adapter for Jadawel.
//!
//! Uses `performance.now()` for monotonic elapsed deadlines and local calendar
//! components of JS `Date` (`getFullYear`, `getMonth + 1`, `getDate`) for the civil
//! day, never deriving local midnight by truncating UTC time.

use crate::fonts::sha256;
use jadawel_core::clock::{CalcClock, CivilDate as CoreCivilDate, ClockError};
use maktab_protocol::web::sheet::{CivilDate as WireCivilDate, ClockFaultKind};
use maktab_protocol::web::WebErrorCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Map a core [`ClockError`] into an allowlisted telemetry fault kind.
pub const fn clock_fault_kind(err: ClockError) -> ClockFaultKind {
    match err {
        ClockError::InvalidMonotonic => ClockFaultKind::NonFinite,
        ClockError::MonotonicRegressed => ClockFaultKind::Regressed,
        ClockError::InvalidDate => ClockFaultKind::InvalidDate,
        ClockError::Unavailable => ClockFaultKind::Unavailable,
    }
}

/// Emit the allowlisted `clock.invalid` tracing event without leaking dates or readings.
pub fn emit_clock_invalid(err: ClockError) {
    let fault = clock_fault_kind(err);
    tracing::warn!(
        name: "clock.invalid",
        engine = "jadawel",
        clock_fault = fault.as_str(),
        outcome = "failed",
        "rejected invalid calculation clock reading"
    );
}

/// Convert a wire [`WireCivilDate`] into a validated core [`CoreCivilDate`].
pub fn to_core_date(date: WireCivilDate) -> Result<CoreCivilDate, WebErrorCode> {
    CoreCivilDate::new(date.year, date.month, date.day).map_err(|err| {
        emit_clock_invalid(err);
        WebErrorCode::BadFrame
    })
}

/// Convert a validated core [`CoreCivilDate`] into a wire [`WireCivilDate`].
pub fn from_core_date(date: CoreCivilDate) -> Result<WireCivilDate, WebErrorCode> {
    WireCivilDate::new(date.year, date.month, date.day)
}

/// Browser-worker calculation clock backed by `performance.now()` and local JS `Date`.
/// On native targets (tests), delegates to `jadawel_core::clock::SystemClock`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerCalcClock;

impl CalcClock for WorkerCalcClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        #[cfg(target_arch = "wasm32")]
        {
            use wasm_bindgen::JsCast;
            let scope = js_sys::global()
                .dyn_into::<web_sys::WorkerGlobalScope>()
                .map_err(|_| ClockError::Unavailable)?;
            let perf = scope.performance().ok_or(ClockError::Unavailable)?;
            let now = perf.now();
            if !now.is_finite() || now < 0.0 {
                return Err(ClockError::InvalidMonotonic);
            }
            Ok(now)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            jadawel_core::clock::SystemClock.monotonic_ms()
        }
    }

    fn local_date(&self) -> Result<CoreCivilDate, ClockError> {
        #[cfg(target_arch = "wasm32")]
        {
            // Sample local calendar components directly; never truncate UTC epoch time.
            let dt = js_sys::Date::new_0();
            let year = dt.get_full_year();
            let month = dt.get_month() + 1;
            let day = dt.get_date();
            let (Ok(year), Ok(month), Ok(day)) =
                (i32::try_from(year), u8::try_from(month), u8::try_from(day))
            else {
                return Err(ClockError::InvalidDate);
            };
            CoreCivilDate::new(year, month, day)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            jadawel_core::clock::SystemClock.local_date()
        }
    }
}

/// The clock of the session, with random numbers that come out the same when an edit is
/// repeated. After a crash the recorded edits run again in a new worker, and every value must be
/// the one from before.
pub struct EditClock {
    clock: Arc<dyn CalcClock>,
    seed: AtomicU64,
}

impl EditClock {
    pub fn new(clock: Arc<dyn CalcClock>) -> Arc<Self> {
        Arc::new(Self {
            clock,
            seed: AtomicU64::new(0),
        })
    }

    /// Everything until the next call belongs to the edit with this identifier. It is recorded
    /// with the edit, and no two edits of a session have the same.
    pub fn begin(&self, id: &[u8; 16]) {
        let [a, b, c, d, e, f, g, h, ..] = sha256(id);
        let seed = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        self.seed.store(seed, Ordering::Relaxed);
    }
}

impl CalcClock for EditClock {
    fn monotonic_ms(&self) -> Result<f64, ClockError> {
        self.clock.monotonic_ms()
    }

    fn local_date(&self) -> Result<CoreCivilDate, ClockError> {
        self.clock.local_date()
    }

    fn random_seed(&self) -> Option<u64> {
        Some(self.seed.load(Ordering::Relaxed))
    }
}

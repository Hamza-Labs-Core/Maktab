//! The process memory governor. Every large allocation of this crate holds a [`Permit`], so
//! the sum of what is alive can never pass the ceiling of the active profile.

use crate::error::{lock, MobileError};
use maktab_protocol::mobile::{MemoryPool, MemoryProfile, MIB};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
struct State {
    profile: MemoryProfile,
    used: [u64; MemoryPool::ALL.len()],
    peak: u64,
}

impl State {
    /// What counts against the ceiling: the fixed share of the system and everything lent.
    fn committed(&self) -> u64 {
        self.profile.pool_bytes(MemoryPool::Runtime) + self.used.iter().sum::<u64>()
    }
}

const fn slot(pool: MemoryPool) -> usize {
    match pool {
        MemoryPool::Runtime => 0,
        MemoryPool::Model => 1,
        MemoryPool::Tiles => 2,
        MemoryPool::Surfaces => 3,
        MemoryPool::Scratch => 4,
        MemoryPool::Io => 5,
        MemoryPool::Headroom => 6,
    }
}

/// Hands out bytes of the active [`MemoryProfile`].
#[derive(Debug)]
pub struct MemoryGovernor {
    state: Mutex<State>,
}

impl MemoryGovernor {
    pub fn new(profile: MemoryProfile) -> Arc<Self> {
        let state = State {
            profile,
            used: [0; MemoryPool::ALL.len()],
            peak: profile.pool_bytes(MemoryPool::Runtime),
        };
        Arc::new(Self {
            state: Mutex::new(state),
        })
    }

    pub fn profile(&self) -> MemoryProfile {
        lock(&self.state).profile
    }

    /// Lend `bytes` of `pool`, or refuse before anything is allocated.
    pub fn reserve(self: &Arc<Self>, pool: MemoryPool, bytes: u64) -> Result<Permit, MobileError> {
        let mut state = lock(&self.state);
        let limit = match pool {
            // The system's share and the safety margin are never lent.
            MemoryPool::Runtime | MemoryPool::Headroom => 0,
            pool => state.profile.pool_bytes(pool),
        };
        let wanted = state.used[slot(pool)]
            .checked_add(bytes)
            .filter(|total| *total <= limit);
        let Some(wanted) = wanted else {
            tracing::info!(
                name: "budget.reserve",
                pool = pool.as_str(),
                profile = state.profile.as_str(),
                bytes,
                outcome = "refused",
            );
            return Err(MobileError::BudgetExceeded);
        };
        state.used[slot(pool)] = wanted;
        state.peak = state.peak.max(state.committed());
        Ok(Permit {
            governor: Arc::clone(self),
            pool,
            bytes,
        })
    }

    /// Bytes of `pool` that could be lent now.
    pub fn free(&self, pool: MemoryPool) -> u64 {
        let state = lock(&self.state);
        match pool {
            MemoryPool::Runtime | MemoryPool::Headroom => 0,
            pool => state
                .profile
                .pool_bytes(pool)
                .saturating_sub(state.used[slot(pool)]),
        }
    }

    /// Change profile. Refused while anything is held that the next profile has no room for,
    /// so two profiles are never added up.
    pub fn switch(&self, profile: MemoryProfile) -> Result<(), MobileError> {
        let mut state = lock(&self.state);
        let fits = MemoryPool::ALL
            .iter()
            .all(|pool| state.used[slot(*pool)] <= profile.pool_bytes(*pool));
        tracing::info!(
            name: "budget.profile",
            profile = profile.as_str(),
            outcome = if fits { "switched" } else { "refused" },
        );
        if !fits {
            return Err(MobileError::BudgetExceeded);
        }
        state.profile = profile;
        Ok(())
    }

    pub fn used(&self, pool: MemoryPool) -> u64 {
        lock(&self.state).used[slot(pool)]
    }

    pub fn report(&self) -> BudgetReport {
        let state = lock(&self.state);
        let of = |pool: MemoryPool| state.used[slot(pool)];
        BudgetReport {
            ceiling_mib: (state.profile.ceiling_bytes() / MIB) as u32,
            committed_bytes: state.committed(),
            peak_bytes: state.peak,
            model_bytes: of(MemoryPool::Model),
            tile_bytes: of(MemoryPool::Tiles),
            tile_limit_bytes: state.profile.pool_bytes(MemoryPool::Tiles),
            surface_bytes: of(MemoryPool::Surfaces),
            scratch_bytes: of(MemoryPool::Scratch),
            scanner: state.profile == MemoryProfile::Scanner,
        }
    }
}

/// Bytes on loan. Dropping it gives them back.
#[derive(Debug)]
pub struct Permit {
    governor: Arc<MemoryGovernor>,
    pool: MemoryPool,
    bytes: u64,
}

impl Permit {
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = lock(&self.governor.state);
        let used = &mut state.used[slot(self.pool)];
        *used = used.saturating_sub(self.bytes);
    }
}

/// Numbers only, for the diagnostics screen and the tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Record)]
pub struct BudgetReport {
    pub ceiling_mib: u32,
    pub committed_bytes: u64,
    pub peak_bytes: u64,
    pub model_bytes: u64,
    pub tile_bytes: u64,
    pub tile_limit_bytes: u64,
    pub surface_bytes: u64,
    pub scratch_bytes: u64,
    pub scanner: bool,
}

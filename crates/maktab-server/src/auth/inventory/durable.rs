//! The provider owns persistence and independent administration. Nothing in
//! the writer can insert, reset, expire or repair an authority record.
use super::{
    Clock, CurrentInventory, HistoryInventory, HistoryKind, InventoryFile, InventoryScope,
    InventoryStore, InventoryUpdate, StoreError, TrustedInventories,
};
use maktab_protocol::auth::registered_client;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

const UNAVAILABLE: StoreError = StoreError::Unavailable;

/// One independently retained record per deployment and history kind.
/// Persist the whole value, including both sides of an outstanding write.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct InventoryState(Phase);

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Phase {
    Authorized(InventoryScope, Uuid),
    Pending {
        previous: Option<HistoryInventory>,
        next: HistoryInventory,
    },
    Published(HistoryInventory),
}

/// Supply authenticated, linearizable reads and crash-durable atomic swaps
/// outside all restore domains. Missing, corrupt or uncertain state is an
/// error. Never initialize on a miss. Release provider locks before returning
/// and never enter a ledger or SQL transaction from either operation.
pub trait AtomicInventoryStorage: Send + Sync {
    fn read(&self, scope: InventoryScope) -> Result<InventoryState, StoreError>;

    /// Fail unless the existing record equals the entire expected value.
    /// Report success only after the replacement is durable.
    fn compare_exchange(
        &self,
        scope: InventoryScope,
        expected: &InventoryState,
        replacement: &InventoryState,
    ) -> Result<(), StoreError>;
}

fn validate_scope(scope: InventoryScope, id: Uuid) -> Result<(), StoreError> {
    if scope.tenant.0.is_nil()
        || id.is_nil()
        || registered_client(scope.environment, scope.region).is_none()
        || matches!(scope.kind, HistoryKind::DriveMembership(workspace) if workspace.0.is_nil())
    {
        return Err(UNAVAILABLE);
    }
    Ok(())
}

impl HistoryInventory {
    pub(crate) fn validate(&self) -> Result<(), StoreError> {
        validate_scope(self.scope, self.history_id)?;
        for (index, &file) in self.files.keys().enumerate() {
            match (self.scope.kind, file) {
                (HistoryKind::Identity, InventoryFile::Binding(id))
                    if !id.is_nil() && !self.files.contains_key(&InventoryFile::Regional(id)) => {}
                (HistoryKind::Identity, InventoryFile::Regional(id)) if !id.is_nil() => {}
                (HistoryKind::DriveMembership(_), InventoryFile::DriveMembership(n))
                    if n == index as u64 + 1 => {}
                _ => return Err(UNAVAILABLE),
            }
        }
        Ok(())
    }
}

impl InventoryState {
    /// For a separate administrator to install exactly once before provisioning.
    /// This creates a value only. There is no insertion API on the store.
    pub fn authorized(scope: InventoryScope, history_id: Uuid) -> Result<Self, StoreError> {
        validate_scope(scope, history_id)?;
        Ok(Self(Phase::Authorized(scope, history_id)))
    }
}

impl InventoryUpdate<'_> {
    fn predecessor(&self) -> Result<InventoryState, StoreError> {
        let next = self.next;
        next.validate()?;
        let Some(prior) = self.previous else {
            if !next.files.is_empty() {
                return Err(UNAVAILABLE);
            }
            return InventoryState::authorized(next.scope, next.history_id);
        };
        // Validate both sides. A gapped Drive prefix cannot be repaired by
        // inserting an earlier number, even if the result looks contiguous.
        prior.validate()?;
        if prior.scope != next.scope
            || prior.history_id != next.history_id
            || prior.manifest_sha256 != next.manifest_sha256
            || next.files.len() != prior.files.len() + 1
            || prior
                .files
                .iter()
                .any(|(k, v)| next.files.get(k) != Some(v))
        {
            return Err(UNAVAILABLE);
        }
        Ok(InventoryState(Phase::Published(prior.clone())))
    }

    fn pending(&self) -> InventoryState {
        InventoryState(Phase::Pending {
            previous: self.previous.cloned(),
            next: self.next.clone(),
        })
    }
}

/// No local cache or pending timeout. Freshness bounds apply only to the
/// answer returned by a successful authoritative read.
pub struct DurableInventories<S> {
    storage: S,
    clock: Arc<dyn Clock>,
    validity_seconds: u64,
}

impl<S: AtomicInventoryStorage> DurableInventories<S> {
    pub fn new(storage: S, clock: Arc<dyn Clock>, validity_seconds: u64) -> Self {
        Self {
            storage,
            clock,
            validity_seconds,
        }
    }
}

impl<S: AtomicInventoryStorage> TrustedInventories for DurableInventories<S> {
    fn current(&self, scope: InventoryScope) -> Result<Option<CurrentInventory>, StoreError> {
        let valid_from = self.clock.now();
        let expires_at = valid_from.plus(self.validity_seconds);
        let state = self.storage.read(scope).map_err(|_| UNAVAILABLE)?;
        match state.0 {
            Phase::Authorized(key, id) if key == scope => {
                validate_scope(scope, id)?;
                Ok(None)
            }
            Phase::Pending { previous, next } if next.scope == scope => {
                InventoryUpdate {
                    previous: previous.as_ref(),
                    next: &next,
                }
                .predecessor()?;
                Ok(None)
            }
            Phase::Published(inventory) if inventory.scope == scope => {
                inventory.validate()?;
                let now = self.clock.now();
                if now < valid_from || now >= expires_at {
                    return Err(UNAVAILABLE);
                }
                Ok(Some(CurrentInventory {
                    inventory,
                    valid_from,
                    expires_at,
                }))
            }
            _ => Err(UNAVAILABLE),
        }
    }
}

impl<S: AtomicInventoryStorage> InventoryStore for DurableInventories<S> {
    fn reserve(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        self.storage
            .compare_exchange(update.next.scope, &update.predecessor()?, &update.pending())
            .map_err(|_| UNAVAILABLE)
    }

    fn publish(&self, update: &InventoryUpdate<'_>) -> Result<(), StoreError> {
        update.predecessor()?;
        self.storage
            .compare_exchange(
                update.next.scope,
                &update.pending(),
                &InventoryState(Phase::Published(update.next.clone())),
            )
            .map_err(|_| UNAVAILABLE)
    }
}

// JSON object keys cannot represent these tagged names. Preserve the
// canonical map order and refuse duplicate keys instead of collapsing them.
pub(super) mod files {
    use super::InventoryFile;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::collections::BTreeMap;

    type Files = BTreeMap<InventoryFile, [u8; 32]>;

    pub fn serialize<S: Serializer>(files: &Files, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(files.iter())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Files, D::Error> {
        let entries = Vec::<(InventoryFile, [u8; 32])>::deserialize(deserializer)?;
        if entries.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return Err(serde::de::Error::custom("invalid inventory order"));
        }
        Ok(entries.into_iter().collect())
    }
}

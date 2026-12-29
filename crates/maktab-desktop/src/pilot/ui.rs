//! Construct a complete UI snapshot from the bound window and mirror result.
//! Use Bridge::push for delivery and Bridge::submit for all controlled actions.
#![deny(unsafe_code)]
use super::{Access, Preview, Session};
use maktab_sdk::mirror::{Error, SyncState};
use maktab_slint::reducer::{Model, Phase, Role, UiEvent, UiPatch};

pub fn snapshot(
    session: &Session,
    seq: u64,
    mut model: Model,
    state: Result<SyncState, Error>,
    preview: Option<&Preview>,
) -> UiEvent {
    let binding = session.binding();
    model.dirty = !session.can_close();
    model.locked |= !matches!(session.access(), Access::Editable | Access::ReadOnly);
    if session.access() != Access::Editable {
        model.role = Role::Viewer;
        model.can_share = false;
        model.can_request = false;
    }
    model.phase = match state {
        Ok(SyncState::Locked) | Err(Error::Locked) => Phase::Locked,
        Ok(SyncState::Recovery) | Err(_) => Phase::Recovery,
        _ if model.locked => Phase::Locked,
        _ if model.dirty => Phase::Dirty,
        Ok(SyncState::OnDevice(n)) => {
            model.pending = n.try_into().ok();
            Phase::Saved
        }
        Ok(SyncState::Syncing) => Phase::Syncing,
        Ok(SyncState::Synced) => {
            model.pending = Some(0);
            Phase::Synced
        }
    };
    model.locked |= matches!(model.phase, Phase::Locked | Phase::Recovery);
    if model.locked {
        model.peers.clear();
        model.threads.clear();
        model.candidates.clear();
        model.versions.clear();
        model.can_share = false;
    }
    model.frozen_version = preview
        .filter(|p| session.current_preview(p) && model.phase == Phase::Synced)
        .map(|p| p.reviewed().generation);
    model.can_request &= model.frozen_version.is_some();
    UiEvent {
        account_gen: binding.account_gen,
        instance: binding.instance,
        seq,
        patch: UiPatch::Snapshot(Box::new(model)),
    }
}

//! Serialized client-side collaboration document ownership, synchronization state machine,
//! and shallow-epoch recovery (`S05-01` & `S05-02`).

pub mod document;
pub mod recovery;
pub mod sync;

pub use document::{
    DocumentActor, InMemoryJournalStore, JournalEntry, JournalRecord, JournalStore, PersistedPeer,
    RemoteChange, WireOfferPair,
};
pub use recovery::{
    build_recovery_branch_record, build_recovery_diff, create_and_store_recovery_branch,
    export_recovery_copy, guard_no_prefloor_import, reconcile_recovery_branch,
    select_intents_for_replay, ReceiptLookup, ReceiptMap, ReceiptReconciler, RecoveryCopy,
    RecoveryDiff, ReplayCandidate,
};
pub use sync::{reconnect_backoff_ms, ClientAction, SaveStatus, SyncClient};

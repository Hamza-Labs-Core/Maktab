//! Serialized client-side collaboration document ownership (`S05-01`).

pub mod document;

pub use document::{
    DocumentActor, InMemoryJournalStore, JournalEntry, JournalRecord, JournalStore, PersistedPeer,
    RemoteChange, WireOfferPair,
};

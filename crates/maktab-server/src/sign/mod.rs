//! Regional Maktab Sign services (S08-02): verification report caching, B-LTA archive
//! renewal and the issuance kill switch. PKI parsing and verification live in
//! `maktab-sign-pki`; signing keys stay with the external HSM/CSC custodian.

pub mod archive;
pub mod automation;
#[cfg(not(target_arch = "wasm32"))]
pub mod automation_pg;
pub mod guest;
pub mod integrations;
pub mod providers;
pub use maktab_sign_service as envelopes;

pub use archive::{
    ArchiveBackend, ArchiveRecord, CacheLookup, CacheMiss, CachedReport, IssuanceGate,
    IssuanceSuspended, ProofCheck, RenewalError, RenewalOutcome, RenewalReceipt, RenewalScheduler,
    ReportCache,
};

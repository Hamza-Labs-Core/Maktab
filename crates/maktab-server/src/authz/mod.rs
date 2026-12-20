//! Authorization precedes every data operation (S04-04).
//!
//! [`policy`] is the only module that can construct a storage capability.

pub mod policy;

pub use policy::{
    AclGrant, Authorizer, AuthzError, CreateGrant, Decision, JobAuthorization, KeyAdmin, LinkToken,
    QuarantineTicket, QuarantineWrite, RequestScope, StandardPublish, StandardRead, VaultPublish,
    VaultRead, WriteGrant,
};

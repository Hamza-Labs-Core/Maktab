#![deny(unsafe_code)]
use maktab_sdk::mirror::{Error, Fence, Mirror};
/// Store-lane only. Discard the lease on any failed tick. The SDK checks
/// owner, grant, fence and expiry again at every claim and ACK.
pub struct Lease {
    fence: Fence,
    next: i64,
}
impl Lease {
    pub fn acquire(db: &mut Mirror, now: i64) -> Result<Self, Error> {
        let fence = db.acquire(now)?;
        tracing::info!(name:"lease.handoff",outcome="acquired");
        Ok(Self {
            fence,
            next: now.saturating_add(5000),
        })
    }
    pub fn tick(&mut self, db: &mut Mirror, now: i64) -> Result<Fence, Error> {
        if now >= self.next {
            db.renew(self.fence, now)?;
            self.next = now.saturating_add(5000);
        }
        Ok(self.fence)
    }
    pub fn release(self, db: &mut Mirror, now: i64) -> Result<(), Error> {
        let result = db.release(self.fence, now);
        tracing::info!(name:"lease.handoff",released=result.is_ok());
        result
    }
}

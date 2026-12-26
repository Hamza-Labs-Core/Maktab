//! UI-owned switch state. Workers get only an attempt-specific cancellation
//! signal. Return pending results to the UI before updating credentials.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Default)]
pub struct Switcher {
    current: Option<Arc<AtomicBool>>,
}
pub struct Ticket(Arc<AtomicBool>);
impl Ticket {
    pub fn cancelled(&self) -> &AtomicBool {
        &self.0
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Logout {
    Revoked,
    RevocationUnavailable,
}
#[derive(Debug, PartialEq, Eq)]
pub enum LogoutError {
    Unsynced,
    LocalCleanup,
}
impl Switcher {
    pub fn begin(&mut self) -> Ticket {
        self.cancel();
        let signal = Arc::new(AtomicBool::new(false));
        self.current = Some(signal.clone());
        tracing::info!(name:"account.transition",action="begin");
        Ticket(signal)
    }
    pub fn cancel(&mut self) {
        if let Some(signal) = self.current.take() {
            signal.store(true, Ordering::Release);
            tracing::info!(name:"account.transition",action="cancel");
        }
    }
    pub fn complete<T>(&mut self, ticket: Ticket, commit: impl FnOnce() -> T) -> Option<T> {
        if !self
            .current
            .as_ref()
            .is_some_and(|signal| Arc::ptr_eq(signal, &ticket.0))
            || ticket.0.load(Ordering::Acquire)
        {
            return None;
        }
        self.current = None;
        tracing::info!(name:"account.transition",action="complete");
        Some(commit())
    }
    /// Resolve edits first. Always clear local grants, proof keys and in-memory
    /// sessions, even if the revocation endpoint is offline.
    pub fn logout(
        &mut self,
        resolve: impl FnOnce() -> bool,
        revoke: impl FnOnce() -> bool,
        clear: impl FnOnce() -> bool,
    ) -> Result<Logout, LogoutError> {
        if !resolve() {
            return Err(LogoutError::Unsynced);
        }
        self.cancel();
        let revoked = revoke();
        if !clear() {
            return Err(LogoutError::LocalCleanup);
        }
        tracing::info!(name:"account.transition",action="logout",revoked);
        Ok(if revoked {
            Logout::Revoked
        } else {
            Logout::RevocationUnavailable
        })
    }
}
impl Drop for Switcher {
    fn drop(&mut self) {
        self.cancel()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_results_never_commit() {
        let mut ui = Switcher::default();
        let old = ui.begin();
        let current = ui.begin();
        assert!(old.cancelled().load(Ordering::Acquire));
        assert!(ui.complete(old, || panic!()).is_none());
        assert_eq!(
            ui.logout(|| false, || panic!(), || panic!()),
            Err(LogoutError::Unsynced)
        );
        assert_eq!(
            ui.logout(|| true, || false, || true),
            Ok(Logout::RevocationUnavailable)
        );
        assert!(ui.complete(current, || panic!()).is_none());
    }
}

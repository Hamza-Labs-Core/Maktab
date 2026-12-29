//! The only failures that cross the bridge, and the guard that keeps a panic inside Rust.

use maktab_protocol::mobile::MobileErrorCode;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// A failure a host can act on. It never carries a message: a parser message can quote the
/// document it failed on.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error, uniffi::Error)]
pub enum MobileError {
    /// The file, the operation or the argument is not one this version handles.
    #[error("unsupported")]
    Unsupported,
    /// The system took back access to the file.
    #[error("permission_lost")]
    PermissionLost,
    /// It would not fit the memory or work this device may use.
    #[error("budget_exceeded")]
    BudgetExceeded,
    /// Something was left out, so the result must not be relied upon as complete.
    #[error("partial")]
    Partial,
    /// The document or the view moved on since the request was made.
    #[error("stale")]
    Stale,
    #[error("cancelled")]
    Cancelled,
    /// The device key is not available, or the file needs a password.
    #[error("key_locked")]
    KeyLocked,
    #[error("offline")]
    Offline,
    /// A defect. The session it happened in is closed.
    #[error("internal")]
    Internal,
}

impl MobileError {
    pub const fn code(self) -> MobileErrorCode {
        match self {
            Self::Unsupported => MobileErrorCode::Unsupported,
            Self::PermissionLost => MobileErrorCode::PermissionLost,
            Self::BudgetExceeded => MobileErrorCode::BudgetExceeded,
            Self::Partial => MobileErrorCode::Partial,
            Self::Stale => MobileErrorCode::Stale,
            Self::Cancelled => MobileErrorCode::Cancelled,
            Self::KeyLocked => MobileErrorCode::KeyLocked,
            Self::Offline => MobileErrorCode::Offline,
            Self::Internal => MobileErrorCode::Internal,
        }
    }

    pub const fn as_str(self) -> &'static str {
        self.code().as_str()
    }

    /// Read and write errors without their text, which names files.
    pub(crate) fn from_io(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::PermissionDenied | ErrorKind::NotFound => Self::PermissionLost,
            ErrorKind::StorageFull | ErrorKind::OutOfMemory | ErrorKind::FileTooLarge => {
                Self::BudgetExceeded
            }
            _ => Self::Internal,
        }
    }
}

/// A failure inside an event, where a thrown error is not possible.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum FailureCode {
    Unsupported,
    PermissionLost,
    BudgetExceeded,
    Partial,
    Stale,
    Cancelled,
    KeyLocked,
    Offline,
    Internal,
}

impl From<MobileError> for FailureCode {
    fn from(error: MobileError) -> Self {
        match error {
            MobileError::Unsupported => Self::Unsupported,
            MobileError::PermissionLost => Self::PermissionLost,
            MobileError::BudgetExceeded => Self::BudgetExceeded,
            MobileError::Partial => Self::Partial,
            MobileError::Stale => Self::Stale,
            MobileError::Cancelled => Self::Cancelled,
            MobileError::KeyLocked => Self::KeyLocked,
            MobileError::Offline => Self::Offline,
            MobileError::Internal => Self::Internal,
        }
    }
}

/// Run one entry point. A panic becomes [`MobileError::Internal`] and never unwinds into
/// Swift, Kotlin or the JVM.
pub(crate) fn guard<T>(
    boundary: &'static str,
    run: impl FnOnce() -> Result<T, MobileError>,
) -> Result<T, MobileError> {
    match contain(boundary, run) {
        Some(result) => result,
        None => Err(MobileError::Internal),
    }
}

/// The value, or `None` after a panic. The payload is dropped unread.
pub(crate) fn contain<T>(boundary: &'static str, run: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(value) => Some(value),
        Err(_payload) => {
            tracing::error!(name: "ffi.panic", boundary, "contained");
            None
        }
    }
}

/// Lock that survives a panic of another thread: every critical section in this crate leaves
/// its state consistent before it can panic.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_internal_and_never_unwinds() {
        let result: Result<(), _> = guard("test", || panic!("secret"));
        assert_eq!(result, Err(MobileError::Internal));
        assert_eq!(guard("test", || Ok(3)), Ok(3));
        assert_eq!(contain("test", || 4), Some(4));
    }

    #[test]
    fn the_message_of_an_error_is_its_code() {
        assert_eq!(MobileError::KeyLocked.to_string(), "key_locked");
        assert_eq!(
            MobileError::from_io(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
            MobileError::PermissionLost
        );
    }
}

//! Immutable verified Origin Private File System (OPFS) object layer for web offline
//! journals (`S05-02`).
//!
//! Encrypted payload objects are written to OPFS and verified by read-back length + SHA-256
//! BEFORE any IndexedDB metadata transaction references them. Interrupted writes that leave
//! unreferenced OPFS files are reclaimed cleanly on recovery.

use crate::journal::JournalError;
use maktab_protocol::collab::Digest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Verified reference stored inside IndexedDB pointing to an immutable encrypted OPFS object.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpfsObjectRef {
    pub path: String,
    pub sha256: Digest,
    pub byte_len: u64,
}

/// Abstract OPFS filesystem backend (implemented by browser FileSystemSyncAccessHandle on
/// wasm32 and by [`InMemoryOpfs`] for native + chaos tests).
pub trait OpfsBackend {
    fn write_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), JournalError>;
    fn read_file(&self, path: &str) -> Result<Option<Vec<u8>>, JournalError>;
    fn delete_file(&mut self, path: &str) -> Result<(), JournalError>;
    fn list_files(&self) -> Result<Vec<String>, JournalError>;
    fn total_bytes(&self) -> u64;
}

/// Write an immutable encrypted object to OPFS and verify read-back length + SHA-256 before
/// returning its [`OpfsObjectRef`].
pub fn write_immutable_verified<B: OpfsBackend>(
    backend: &mut B,
    path: String,
    encrypted_bytes: &[u8],
) -> Result<OpfsObjectRef, JournalError> {
    let expected_sha = Digest(maktab_crypto::sha256(encrypted_bytes));
    backend.write_file(&path, encrypted_bytes)?;
    let readback = backend
        .read_file(&path)?
        .ok_or(JournalError::CorruptStorage)?;
    if readback.len() != encrypted_bytes.len()
        || Digest(maktab_crypto::sha256(&readback)) != expected_sha
    {
        let _ = backend.delete_file(&path);
        return Err(JournalError::CorruptStorage);
    }
    Ok(OpfsObjectRef {
        path,
        sha256: expected_sha,
        byte_len: encrypted_bytes.len() as u64,
    })
}

/// Read an OPFS object referenced by IndexedDB and verify exact length + SHA-256.
/// Missing or corrupted objects fail closed with `JournalError::CorruptStorage`.
pub fn read_verified<B: OpfsBackend>(
    backend: &B,
    obj_ref: &OpfsObjectRef,
) -> Result<Vec<u8>, JournalError> {
    let bytes = backend
        .read_file(&obj_ref.path)?
        .ok_or(JournalError::CorruptStorage)?;
    if bytes.len() as u64 != obj_ref.byte_len
        || Digest(maktab_crypto::sha256(&bytes)) != obj_ref.sha256
    {
        return Err(JournalError::CorruptStorage);
    }
    Ok(bytes)
}

/// Garbage-collect unreferenced OPFS files left behind after an interrupted write or crash.
pub fn gc_unreferenced_opfs<B: OpfsBackend>(
    backend: &mut B,
    referenced_paths: &BTreeSet<String>,
) -> Result<usize, JournalError> {
    let all = backend.list_files()?;
    let mut removed = 0usize;
    for path in all {
        if !referenced_paths.contains(&path) {
            backend.delete_file(&path)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// In-memory OPFS test double with quota enforcement and fault/corruption injection.
#[derive(Clone, Debug, Default)]
pub struct InMemoryOpfs {
    files: BTreeMap<String, Vec<u8>>,
    pub quota_bytes: Option<u64>,
    pub fail_next_write: bool,
    pub corrupt_next_write: bool,
}

impl InMemoryOpfs {
    pub fn new(quota_bytes: Option<u64>) -> Self {
        Self {
            files: BTreeMap::new(),
            quota_bytes,
            fail_next_write: false,
            corrupt_next_write: false,
        }
    }

    pub fn corrupt_file(&mut self, path: &str) {
        if let Some(bytes) = self.files.get_mut(path) {
            if let Some(last) = bytes.last_mut() {
                *last ^= 0xff;
            }
        }
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Return concatenation of all stored bytes to assert zero plaintext leakage.
    pub fn all_raw_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for v in self.files.values() {
            out.extend_from_slice(v);
        }
        out
    }
}

impl OpfsBackend for InMemoryOpfs {
    fn write_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), JournalError> {
        if self.fail_next_write {
            self.fail_next_write = false;
            return Err(JournalError::IoFailed);
        }
        let existing_len = self.files.get(path).map_or(0, Vec::len) as u64;
        let new_total = self
            .total_bytes()
            .saturating_sub(existing_len)
            .saturating_add(bytes.len() as u64);
        if let Some(limit) = self.quota_bytes {
            if new_total > limit {
                return Err(JournalError::QuotaExhausted);
            }
        }
        let mut stored = bytes.to_vec();
        if self.corrupt_next_write {
            self.corrupt_next_write = false;
            if let Some(first) = stored.first_mut() {
                *first ^= 0xff;
            }
        }
        self.files.insert(path.to_owned(), stored);
        Ok(())
    }

    fn read_file(&self, path: &str) -> Result<Option<Vec<u8>>, JournalError> {
        Ok(self.files.get(path).cloned())
    }

    fn delete_file(&mut self, path: &str) -> Result<(), JournalError> {
        self.files.remove(path);
        Ok(())
    }

    fn list_files(&self) -> Result<Vec<String>, JournalError> {
        Ok(self.files.keys().cloned().collect())
    }

    fn total_bytes(&self) -> u64 {
        self.files.values().map(|v| v.len() as u64).sum()
    }
}

/// Shared handle to an [`InMemoryOpfs`] backing store so reopening a new
/// `IndexedDbOpfsJournal` instance on the same OPFS storage preserves every file across
/// simulated worker termination or tab reload.
#[derive(Clone, Debug, Default)]
pub struct SharedOpfs {
    inner: std::sync::Arc<std::sync::Mutex<InMemoryOpfs>>,
}

impl SharedOpfs {
    pub fn new(quota_bytes: Option<u64>) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(InMemoryOpfs::new(quota_bytes))),
        }
    }

    pub fn set_quota_bytes(&self, quota: Option<u64>) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .quota_bytes = quota;
    }

    pub fn set_fail_next_write(&self, fail: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fail_next_write = fail;
    }

    pub fn corrupt_file(&self, path: &str) {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .corrupt_file(path);
    }

    pub fn file_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .file_count()
    }

    pub fn all_raw_bytes(&self) -> Vec<u8> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .all_raw_bytes()
    }
}

impl OpfsBackend for SharedOpfs {
    fn write_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), JournalError> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .write_file(path, bytes)
    }

    fn read_file(&self, path: &str) -> Result<Option<Vec<u8>>, JournalError> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .read_file(path)
    }

    fn delete_file(&mut self, path: &str) -> Result<(), JournalError> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .delete_file(path)
    }

    fn list_files(&self) -> Result<Vec<String>, JournalError> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .list_files()
    }

    fn total_bytes(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .total_bytes()
    }
}

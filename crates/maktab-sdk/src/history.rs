//! Review navigation uses a single ordered page across both display modes.
use maktab_protocol::history::{Hunk, Kind, Mode, Page};
use uuid::Uuid;
pub struct Review {
    page: Option<Page>,
    pub mode: Mode,
    selected: Option<Uuid>,
    filter: Option<Kind>,
}
impl Review {
    pub fn new(page: Page) -> Self {
        let selected = page.hunks.first().map(|h| h.id);
        Self {
            page: Some(page),
            selected,
            mode: Mode::SideBySide,
            filter: None,
        }
    }
    /// Called on expiry, revocation, or any failed refresh. Never show a stale page.
    pub fn invalidate(&mut self) {
        self.page = None;
        self.selected = None
    }
    pub fn visible(&self) -> impl DoubleEndedIterator<Item = &Hunk> {
        self.page
            .iter()
            .flat_map(|p| p.hunks.iter())
            .filter(|h| self.filter.is_none_or(|kind| kind == h.kind))
    }
    pub fn filter(&mut self, kind: Option<Kind>) {
        self.filter = kind;
        let selected = self.visible().next().map(|h| h.id);
        self.selected = selected
    }
    pub fn selected(&self) -> Option<&Hunk> {
        self.visible().find(|h| Some(h.id) == self.selected)
    }
    pub fn navigate(&mut self, forward: bool) {
        let mut ids: Vec<_> = self.visible().map(|h| h.id).collect();
        if !forward {
            ids.reverse()
        }
        if let Some(i) = ids.iter().position(|id| Some(*id) == self.selected) {
            if let Some(id) = ids.get(i + 1) {
                self.selected = Some(*id)
            }
        }
    }
    pub fn summary(&self, arabic: bool) -> String {
        match &self.page {
            None => if arabic {
                "المقارنة غير متاحة"
            } else {
                "Comparison unavailable"
            }
            .into(),
            Some(p) if p.incomplete => if arabic {
                "المقارنة غير مكتملة"
            } else {
                "Incomplete comparison"
            }
            .into(),
            Some(p) if p.total == 0 => if arabic {
                "لا تغييرات"
            } else {
                "No changes"
            }
            .into(),
            Some(p) => {
                if arabic {
                    format!("عدد التغييرات {}", p.total)
                } else {
                    format!("Changes {}", p.total)
                }
            }
        }
    }
}

/// Apply an authenticated owner download under the local editor's exclusive
/// save lock. Preserve the previous file before publishing the restored bytes.
/// Recovery journals are deliberately independent of both filesystem paths.
#[cfg(not(target_arch = "wasm32"))]
pub fn update_owner_copy(
    item: maktab_protocol::drive::ItemId,
    head: &maktab_protocol::history::Head,
    download: &maktab_protocol::shared_document::Download,
    path: &std::path::Path,
    backup: &std::path::Path,
    expected_local: [u8; 32],
) -> Result<(), maktab_protocol::shared_document::SharingError> {
    use maktab_crypto::sha256;
    use maktab_protocol::shared_document::SharingError as Error;
    use std::{fs, io::Write};
    if head.restored_from.is_none()
        || download.seal.item != item
        || download.seal.version != head.head
        || download.seal.revision != head.revision.0
    {
        return Err(Error::Changed);
    }
    if sha256(&download.bytes) != download.seal.digest {
        return Err(Error::Corrupt);
    }
    let io = |_| Error::Save;
    let dir = path.parent().ok_or(Error::Save)?;
    if backup.parent() != Some(dir)
        || path == backup
        || !fs::symlink_metadata(path).map_err(io)?.is_file()
    {
        return Err(Error::Save);
    }
    let current = fs::read(path).map_err(io)?;
    if sha256(&current) != expected_local {
        return Err(Error::Changed);
    }
    let stage = |contents: &[u8]| -> std::io::Result<tempfile::NamedTempFile> {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(contents)?;
        tmp.as_file().sync_all()?;
        Ok(tmp)
    };
    let next = stage(&download.bytes).map_err(io)?;
    stage(&current)
        .map_err(io)?
        .persist_noclobber(backup)
        .map_err(|_| Error::Save)?;
    #[cfg(unix)]
    fs::File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
    if sha256(&fs::read(path).map_err(io)?) != expected_local {
        return Err(Error::Changed);
    }
    next.persist(path).map_err(|_| Error::Save)?;
    #[cfg(unix)]
    fs::File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
    Ok(())
}

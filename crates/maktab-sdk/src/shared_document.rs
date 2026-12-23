//! Save an owner copy before retiring a shared document.
use maktab_crypto::sha256;
use maktab_protocol::{
    drive::ItemId,
    shared_document::{SharingError as Error, StopSharing},
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

/// The destination must be new. A lost response may mean sharing already
/// stopped, so never remove the published copy, even on an error.
pub fn stop_sharing(server: &mut impl StopSharing, item: ItemId, path: &Path) -> Result<(), Error> {
    save_and_stop(server, item, path, |_| Ok(()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Downloaded,
    Writing,
    Synced,
    Published,
    Verified,
    Stopped,
}

fn save_and_stop(
    server: &mut impl StopSharing,
    item: ItemId,
    path: &Path,
    mut step: impl FnMut(Step) -> std::io::Result<()>,
) -> Result<(), Error> {
    let download = server.latest(item)?;
    let saved = download.seal;
    if saved.item != item || sha256(&download.bytes) != saved.digest {
        return Err(Error::Corrupt);
    }
    let io = |_| Error::Save;
    step(Step::Downloaded).map_err(io)?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    step(Step::Writing).map_err(io)?;
    tmp.write_all(&download.bytes).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    step(Step::Synced).map_err(io)?;
    let file = tmp.persist_noclobber(path).map_err(|_| Error::Save)?;
    file.sync_all().map_err(io)?;
    #[cfg(unix)]
    File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
    step(Step::Published).map_err(io)?;

    let mut bytes = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(download.bytes.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if sha256(&bytes) != saved.digest {
        return Err(Error::Corrupt);
    }
    step(Step::Verified).map_err(io)?;
    server.stop(saved)?;
    step(Step::Stopped).map_err(|_| Error::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_protocol::{
        drive::VersionId,
        shared_document::{Download, Seal},
    };
    use uuid::Uuid;
    const ITEM: ItemId = ItemId(Uuid::nil());
    const CONTENT: &[u8] = b"latest sealed document";
    #[derive(Default)]
    struct Server {
        stopped: bool,
        disconnect: u8,
    }
    impl StopSharing for Server {
        fn latest(&mut self, item: ItemId) -> Result<Download, Error> {
            if self.disconnect == 1 {
                return Err(Error::Unavailable);
            }
            Ok(Download {
                seal: Seal {
                    room: None,
                    item,
                    version: VersionId(Uuid::nil()),
                    digest: sha256(CONTENT),
                    revision: 2,
                },
                bytes: CONTENT.to_vec(),
            })
        }
        fn stop(&mut self, saved: Seal) -> Result<(), Error> {
            assert_eq!(saved.digest, sha256(CONTENT));
            if self.disconnect == 2 {
                return Err(Error::Unavailable);
            }
            self.stopped = true;
            if self.disconnect == 3 {
                return Err(Error::Unavailable);
            }
            Ok(())
        }
    }
    #[test]
    fn every_interruption_keeps_at_least_one_copy() {
        for crash in [
            Step::Downloaded,
            Step::Writing,
            Step::Synced,
            Step::Published,
            Step::Verified,
            Step::Stopped,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("copy");
            let mut server = Server::default();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                save_and_stop(&mut server, ITEM, &path, |step| {
                    if crash == step {
                        panic!("interrupted")
                    }
                    Ok(())
                })
            }));
            assert!(result.is_err());
            assert_eq!(server.stopped, crash == Step::Stopped);
            if server.stopped {
                assert_eq!(std::fs::read(path).unwrap(), CONTENT)
            }
        }
        for disconnect in 0..=3 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("copy");
            let mut server = Server {
                disconnect,
                stopped: false,
            };
            assert_eq!(
                stop_sharing(&mut server, ITEM, &path).is_ok(),
                disconnect == 0
            );
            assert_eq!(server.stopped, disconnect == 0 || disconnect == 3);
            if server.stopped {
                assert_eq!(std::fs::read(path).unwrap(), CONTENT)
            }
        }
    }

    #[test]
    fn full_disk_corruption_and_existing_file_keep_sharing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy");
        let mut server = Server::default();
        assert_eq!(
            save_and_stop(&mut server, ITEM, &path, |step| if step == Step::Writing {
                Err(std::io::ErrorKind::StorageFull.into())
            } else {
                Ok(())
            }),
            Err(Error::Save)
        );
        assert!(!path.exists());
        assert_eq!(
            save_and_stop(&mut server, ITEM, &path, |step| {
                if step == Step::Published {
                    std::fs::write(&path, b"bad")?
                }
                Ok(())
            }),
            Err(Error::Corrupt)
        );
        assert_eq!(stop_sharing(&mut server, ITEM, &path), Err(Error::Save));
        assert_eq!(std::fs::read(path).unwrap(), b"bad");
        assert!(!server.stopped);
    }

    #[test]
    fn messages_in_both_languages() {
        for error in [
            Error::Disabled,
            Error::Denied,
            Error::Unavailable,
            Error::Changed,
            Error::Unpublished,
            Error::Save,
            Error::Corrupt,
            Error::Documents(13),
            Error::FileBytes(17),
        ] {
            let (en, ar) = error.messages();
            assert!(en.is_ascii() && !en.is_empty() && !ar.is_ascii());
            if let Error::Documents(n) | Error::FileBytes(n) = error {
                assert!(en.contains(&n.to_string()) && ar.contains(&n.to_string()))
            }
        }
    }
}

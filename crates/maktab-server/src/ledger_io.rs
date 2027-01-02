//! Physical, bounded, write-once regional ledger files on a trusted mount.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

pub(crate) const MAX_BYTES: u64 = 4096;

pub(crate) fn directory(path: &Path) -> Result<File, io::Error> {
    // Require absolute physical paths, including all ancestors. Operators
    // must prevent concurrent path replacement and mount changes.
    if path.canonicalize()? != path || !path.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    File::open(path)
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>, io::Error> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    File::open(path).and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))?;
    if bytes.len() as u64 != meta.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub(crate) fn write_once(root: &Path, name: &str, bytes: &[u8]) -> Result<(), io::Error> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(name))?;
    // Never clean up an ambiguous result. A torn file blocks the next scan.
    file.write_all(bytes).and_then(|()| file.sync_all())?;
    directory(root)?.sync_all()
}

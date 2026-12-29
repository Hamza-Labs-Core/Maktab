use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process,
};

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    Invalid,
    Unavailable,
    TooLarge,
}

pub struct FileGrant(PathBuf);
impl std::fmt::Debug for FileGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileGrant(..)")
    }
}
impl FileGrant {
    fn new(path: &OsStr) -> Result<Self, OpenError> {
        let bytes = path.as_encoded_bytes();
        if path.is_empty()
            || bytes.contains(&0)
            || ["maktab:", "dev.hamzalabs.maktab:", "https:", "http:"]
                .iter()
                .any(|prefix| {
                    bytes
                        .get(..prefix.len())
                        .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
                })
        {
            return Err(OpenError::Invalid);
        }
        Ok(Self(path.into()))
    }
    /// Resolve a grant locally. The path never crosses the launcher IPC boundary.
    pub fn format(&self) -> Option<maktab_protocol::web::LocalFormat> {
        let format =
            maktab_protocol::web::LocalFormat::from_extension(self.0.extension()?.to_str()?)?;
        tracing::debug!(name:"desktop.open_format", format=format.as_str());
        Some(format)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn read(&self, max: u64) -> Result<Vec<u8>, OpenError> {
        let file = File::open(&self.0).map_err(|_| OpenError::Unavailable)?;
        let meta = file.metadata().map_err(|_| OpenError::Unavailable)?;
        if !meta.is_file() {
            return Err(OpenError::Invalid);
        }
        if meta.len() > max {
            return Err(OpenError::TooLarge);
        }
        let mut bytes = Vec::new();
        file.take(max.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| OpenError::Unavailable)?;
        if bytes.len() as u64 > max {
            return Err(OpenError::TooLarge);
        }
        Ok(bytes)
    }
    pub fn launch(&self, trusted_executable: &Path) -> Result<process::Child, OpenError> {
        if !trusted_executable.is_absolute() {
            return Err(OpenError::Invalid);
        }
        #[cfg(windows)]
        if !trusted_executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(OsStr::new("exe")))
        {
            return Err(OpenError::Invalid);
        }
        process::Command::new(trusted_executable)
            .arg("--open-one")
            .arg(&self.0)
            .spawn()
            .map_err(|_| OpenError::Unavailable)
    }
}
/// Finder, shell or document portal items. Never interpret them as CLI commands.
pub fn selection(items: impl IntoIterator<Item = OsString>) -> Result<Vec<FileGrant>, OpenError> {
    let result: Result<Vec<_>, _> = items
        .into_iter()
        .map(|item| FileGrant::new(&item))
        .collect();
    tracing::info!(name: "activation.route",origin="selection",accepted=result.is_ok());
    tracing::info!(name:"installer.activation",origin="selection",accepted=result.is_ok());
    result
}
#[derive(Debug)]
pub enum Command {
    Default,
    OpenOne(FileGrant),
    Snapshot(Snapshot),
}
pub struct Snapshot {
    pub input: FileGrant,
    output: PathBuf,
    pub dark: bool,
}
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Snapshot(..)")
    }
}
impl Snapshot {
    /// Pass this handle directly to the encoder. Never reopen by name.
    pub fn create_output(&self) -> Result<File, OpenError> {
        File::create_new(&self.output).map_err(|_| OpenError::Unavailable)
    }
}
/// Explicit CLI only, without argv[0]. No filesystem access during parsing.
pub fn parse(args: &[OsString]) -> Result<Command, OpenError> {
    let result = match args {
        [] => Ok(Command::Default),
        [flag, path] if flag == "--open-one" => FileGrant::new(path).map(Command::OpenOne),
        [path] if path != "snapshot" && !path.as_encoded_bytes().starts_with(b"-") => {
            FileGrant::new(path).map(Command::OpenOne)
        }
        [cmd, i, input, o, output, rest @ ..]
            if cmd == "snapshot"
                && i == "--input"
                && o == "--output"
                && (rest.is_empty() || matches!(rest,[flag] if flag=="--dark"))
                && Path::new(output)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(OsStr::new("png"))) =>
        {
            Ok(Command::Snapshot(Snapshot {
                input: FileGrant::new(input)?,
                output: PathBuf::from(output.as_os_str()),
                dark: !rest.is_empty(),
            }))
        }
        _ => Err(OpenError::Invalid),
    };
    tracing::info!(name:"activation.route",origin="cli",accepted=result.is_ok());
    result
}

/// Handle only the dedicated protocol desktop entry, before local CLI parsing.
/// The receiving host must authorize the reference against its live account.
#[cfg(feature = "cloud")]
pub fn protocol(args: &[OsString]) -> Result<crate::ipc::RegionalRef, OpenError> {
    let result = match args {
        [flag, url] if flag == "--open-ref" => url
            .to_str()
            .and_then(|s| crate::ipc::RegionalRef::parse(s).ok())
            .ok_or(OpenError::Invalid),
        _ => Err(OpenError::Invalid),
    };
    tracing::info!(name:"installer.activation",origin="protocol",accepted=result.is_ok());
    result
}

/// Evidence supplied by the signed installer after quiescing the worker.
/// A failed gate leaves the existing sealed store untouched.
pub struct Upgrade {
    pub verified_identity: bool,
    pub verified_manifest: bool,
    pub readable_schema: std::ops::RangeInclusive<u32>,
    pub worker_stopped: bool,
    pub backup_verified: bool,
    pub recovery_tested: bool,
}
impl Upgrade {
    pub fn compatible(&self, schema: u32) -> bool {
        let allowed = self.verified_identity
            && self.verified_manifest
            && self.readable_schema.contains(&schema)
            && self.worker_stopped
            && self.backup_verified
            && self.recovery_tested;
        tracing::info!(name:"update.result",package=env!("CARGO_PKG_VERSION"),outcome=if allowed{"compatible"}else{"blocked"});
        allowed
    }
}

#[test]
fn open_format_grants_keep_the_original_media_type() {
    let grant = FileGrant::new(OsStr::new("example.ODS")).unwrap();
    assert_eq!(
        grant.format().unwrap().mime_type(),
        "application/vnd.oasis.opendocument.spreadsheet"
    );
}

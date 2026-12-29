//! The folder an agent may work in, and what it may do there.
//!
//! Only document files below the folder can be reached. Links that lead out of it, hidden
//! files and everything that isn't a document stay out of reach.
use crate::{
    engines::{
        invalid, locked, missing, sha256, too_large, FormatDispatcher, Reply, MAX_FILE_BYTES,
    },
    sidecar,
};
use maktab_crypto::{random_array, OsRandom};
use maktab_protocol::{
    agents::{
        app_code, created, execute, file_extension, hex, revision_of, AgentCall, AgentContext,
        AgentError, AgentErrorCode, AgentGrantMode, AgentReply, AgentRuntime, AgentTool,
        ChangeResult, Commit, CreateDocument, DocumentSummary, OpenDocument, ReviewState,
        TargetPath, UntrustedContent, MAX_AGENT_ITEMS, MAX_GRANT_SECS,
    },
    auth::UnixTime,
    ActorId, AppType, DocumentId,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::{self, File, TryLockError},
    io::{Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

/// The person at this computer. Local files have no accounts.
pub const LOCAL_PERSON: ActorId =
    ActorId(Uuid::from_u128(0x6d61_6b74_6162_8000_8000_0000_0000_0001));

const APPS: [AppType; 5] = [
    AppType::Nosos,
    AppType::Jadawel,
    AppType::Shara2e7,
    AppType::Rosoom,
    AppType::Wathaeq,
];
/// Files and folders looked at in one workspace.
const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 32;
/// An empty file that keeps two agents from writing in one folder at the same moment.
const LOCK_FILE: &str = ".maktab-agent.lock";

/// An id that is always the same for the same words.
pub(crate) fn fixed_id(kind: &str, name: &str) -> Uuid {
    let digest = sha256(format!("maktab/{kind}/{name}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// What a person allows one agent to do in one folder.
#[derive(Clone)]
pub struct LocalGrant {
    pub agent_id: ActorId,
    pub agent_name: String,
    pub person_id: ActorId,
    pub mode: AgentGrantMode,
    /// Also needs `edit` and the whole folder.
    pub allow_create: bool,
    pub created_at: UnixTime,
    /// Never later than 90 days after `created_at`.
    pub expires_at: UnixTime,
    pub revoked_at: Option<UnixTime>,
    /// Only these documents, or every document in the folder.
    pub documents: Option<BTreeSet<DocumentId>>,
}

impl LocalGrant {
    /// A grant that starts now: suggestions only, in the whole folder, for 90 days. An agent
    /// with the same name keeps the same id, so it can still undo its earlier work.
    pub fn new(agent_name: &str) -> Reply<Self> {
        let name = agent_name.trim();
        if !(1..=80).contains(&name.chars().count()) || name.chars().any(char::is_control) {
            return Err(invalid("an agent's name has 1 to 80 characters"));
        }
        let now = Host.now();
        Ok(Self {
            agent_id: ActorId(fixed_id("agent", name)),
            agent_name: name.to_owned(),
            person_id: LOCAL_PERSON,
            mode: AgentGrantMode::default(),
            allow_create: false,
            created_at: now,
            expires_at: now.plus(MAX_GRANT_SECS),
            revoked_at: None,
            documents: None,
        })
    }

    fn check(&self, now: UnixTime) -> Reply<()> {
        let end = self.expires_at.min(self.created_at.plus(MAX_GRANT_SECS));
        if self.revoked_at.is_some() {
            Err(AgentErrorCode::GrantRevoked.into())
        } else if now >= end {
            Err(AgentErrorCode::GrantExpired.into())
        } else {
            Ok(())
        }
    }

    fn covers(&self, id: DocumentId) -> bool {
        self.documents
            .as_ref()
            .is_none_or(|some| some.contains(&id))
    }
}

/// The clock and the random numbers of this computer.
struct Host;

impl AgentRuntime for Host {
    fn now(&self) -> UnixTime {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        UnixTime(since.unwrap_or_default().as_secs())
    }

    fn new_id(&self) -> Reply<Uuid> {
        let bytes = random_array::<16>(&OsRandom).map_err(|_| AgentErrorCode::Internal)?;
        Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
    }

    fn sha256(&self, bytes: &[u8]) -> [u8; 32] {
        sha256(bytes)
    }
}

/// How a request reached the workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Mcp,
    Cli,
}

/// A document file in the folder.
struct Found {
    id: DocumentId,
    app: AppType,
    path: PathBuf,
    /// The path below the folder, with `/`.
    name: String,
}

struct Loaded {
    bytes: Vec<u8>,
    state: ReviewState,
}

/// What a request was about, for the log.
#[derive(Default)]
struct Seen {
    document: Option<DocumentId>,
    app: Option<AppType>,
}

/// One folder with one agent's grant.
pub struct Workspace {
    root: PathBuf,
    grant: LocalGrant,
    // A text document created by this workspace is explicit. A neighboring text
    // file (or an untrusted sidecar beside it) never widens a folder grant.
    created_text: Mutex<BTreeSet<(ActorId, DocumentId)>>,
}

impl Workspace {
    pub fn open(root: &Path, grant: LocalGrant) -> Reply<Self> {
        match fs::canonicalize(root) {
            Ok(root) if root.is_dir() => Ok(Self {
                root,
                grant,
                created_text: Mutex::default(),
            }),
            _ => Err(missing("the folder can't be opened")),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub const fn grant(&self) -> &LocalGrant {
        &self.grant
    }

    /// Change what the agent may do. The next request already follows it.
    pub const fn grant_mut(&mut self) -> &mut LocalGrant {
        &mut self.grant
    }

    /// Answer one request: a tool name with its arguments.
    pub fn request(&self, via: Surface, tool: &str, arguments: Value) -> Reply<AgentReply> {
        let start = Instant::now();
        let tool = AgentTool::from_code(tool);
        let mut seen = Seen::default();
        // A damaged file must not end the program.
        let answer = catch_unwind(AssertUnwindSafe(|| -> Reply<AgentReply> {
            let tool = tool.ok_or(AgentErrorCode::UnknownTool)?;
            let call = tool
                .read_call(arguments)
                .map_err(|_| invalid("the arguments don't match the tool's schema"))?;
            self.run(&call, &mut seen)
        }));
        let answer = answer.unwrap_or_else(|_| Err(AgentErrorCode::Internal.into()));
        self.trace(via, tool, &seen, &answer, start.elapsed());
        answer
    }

    fn trace(
        &self,
        via: Surface,
        tool: Option<AgentTool>,
        seen: &Seen,
        answer: &Reply<AgentReply>,
        took: Duration,
    ) {
        let agent_id = self.grant.agent_id.0.as_u128();
        let doc_id = seen.document.map(|id| id.0.as_u128());
        let tool = tool.map_or("unknown", AgentTool::as_str);
        let engine = seen.app.map(app_code);
        let outcome = match answer {
            Ok(_) => "ok",
            Err(error) => error.code.as_str(),
        };
        let duration_ms = took.as_millis() as u64;
        macro_rules! event {
            ($name:literal) => {
                tracing::info!(
                    name: $name,
                    agent_id,
                    doc_id,
                    tool,
                    engine,
                    outcome,
                    duration_ms,
                    "agent request"
                )
            };
        }
        match via {
            Surface::Mcp => event!("agent.mcp.call"),
            Surface::Cli => event!("agent.cli.call"),
        }
    }

    fn run(&self, call: &AgentCall, seen: &mut Seen) -> Reply<AgentReply> {
        self.grant.check(Host.now())?;
        if self.grant.mode < call.tool().required_mode() {
            return Err(AgentErrorCode::Forbidden.into());
        }
        let mentions = call.mentions().iter();
        if mentions
            .map(|m| m.recipient_id)
            .any(|id| id != self.grant.person_id)
        {
            return Err(invalid("nobody else can be mentioned in a local file"));
        }
        let id = match call {
            AgentCall::ListDocuments(call) => return self.list(call.app),
            AgentCall::CreateDocument(call) => {
                seen.app = Some(call.seed.app());
                return self.create(call, seen);
            }
            _ => call.document().ok_or(AgentErrorCode::InvalidRequest)?,
        };
        seen.document = Some(id);
        let found = self.found(id)?;
        seen.app = Some(found.app);
        if !call.tool().writes() {
            return self.answer(&found, &load(&found.path)?, call).0;
        }
        let _held = hold(found.path.parent().unwrap_or(&self.root))?;
        for _ in 0..3 {
            let now = load(&found.path)?;
            let (reply, commit) = self.answer(&found, &now, call);
            let reply = reply?;
            if commit.is_empty() || store(&found.path, now, commit)? {
                return Ok(reply);
            }
        }
        Err(locked("another program keeps changing this file"))
    }

    fn answer(&self, found: &Found, now: &Loaded, call: &AgentCall) -> (Reply<AgentReply>, Commit) {
        let document = OpenDocument {
            id: found.id,
            app: found.app,
            bytes: &now.bytes,
            state: &now.state,
        };
        let ext = found
            .path
            .extension()
            .and_then(|s| s.to_str())
            .and_then(|s| file_extension(found.app, s))
            .unwrap_or_default();
        execute(
            &FormatDispatcher(ext),
            &Host,
            &self.context(),
            &document,
            call,
        )
    }

    fn context(&self) -> AgentContext<'_> {
        AgentContext {
            agent_id: self.grant.agent_id,
            agent_name: &self.grant.agent_name,
            person_id: self.grant.person_id,
            mode: self.grant.mode,
            history: true,
            track_units: true,
        }
    }

    fn list(&self, app: Option<AppType>) -> Reply<AgentReply> {
        let mut list = Vec::new();
        for found in self.documents()? {
            if list.len() == MAX_AGENT_ITEMS {
                break;
            }
            if app.is_some_and(|app| app != found.app) {
                continue;
            }
            // No tool could open this one, so it isn't offered.
            let Ok(now) = load(&found.path) else {
                continue;
            };
            list.push(DocumentSummary {
                document_id: found.id,
                app: found.app,
                title: found.name,
                revision: revision_of(&Host, &now.bytes, &now.state),
                mode: self.grant.mode,
            });
        }
        // Names of files are people's words too.
        let names = list.iter().map(|d| d.revision.as_str());
        let digest = hex(&sha256(names.collect::<Vec<_>>().join("\n").as_bytes()));
        Ok(AgentReply::Documents(UntrustedContent::new(digest, list)))
    }

    fn create(&self, call: &CreateDocument, seen: &mut Seen) -> Reply<AgentReply> {
        if !self.grant.allow_create || self.grant.documents.is_some() {
            return Err(AgentErrorCode::Forbidden.into());
        }
        let extension = call.extension()?;
        let name = format!("{}.{}", file_title(&call.title)?, extension);
        let path = self.root.join(&name);
        let review_path = sidecar::path_of(&path);
        let _held = hold(&self.root)?;
        if [&path, &review_path]
            .iter()
            .any(|p| p.symlink_metadata().is_ok())
        {
            return Err(invalid("a file with this name already exists"));
        }
        let (bytes, state) = created(
            &FormatDispatcher(extension),
            &Host,
            &self.context(),
            &call.seed,
        )?;
        let document = prepare(&path, &bytes)?;
        let review = prepare(&review_path, &sidecar::encode(&state)?)?;
        document
            .persist_noclobber(&path)
            .map_err(|_| locked("the file can't be written"))?;
        if review.persist_noclobber(&review_path).is_err() {
            // The new file is ours, so nothing of anyone's is lost here.
            let _ = fs::remove_file(&path);
            return Err(locked("the review file can't be written"));
        }
        let id = DocumentId(fixed_id("document", &name));
        if extension == "txt" {
            self.created_text
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((self.grant.agent_id, id));
        }
        seen.document = Some(id);
        let first = state.journal.first().ok_or(AgentErrorCode::Internal)?;
        Ok(AgentReply::Changed(ChangeResult {
            document_id: id,
            revision: revision_of(&Host, &bytes, &state),
            action_group: first.action_group,
            changed: vec![TargetPath::ROOT],
            before_style: None,
            paused: false,
        }))
    }

    /// The document with this id, or with this path below the folder.
    pub fn find(&self, name: &str) -> Reply<DocumentId> {
        if let Ok(id) = Uuid::parse_str(name) {
            return Ok(DocumentId(id));
        }
        // Resolving links first shows where the file really is.
        let path = [self.root.join(name), PathBuf::from(name)]
            .iter()
            .find_map(|path| fs::canonicalize(path).ok())
            .ok_or_else(no_document)?;
        let inside = path.strip_prefix(&self.root).map_err(|_| no_document())?;
        let mut parts = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(part) => parts.push(part.to_str().ok_or_else(no_document)?),
                _ => return Err(no_document()),
            }
        }
        let id = DocumentId(fixed_id("document", &parts.join("/")));
        self.found(id).map(|found| found.id)
    }

    /// Let paused agents work on a document again. Only a person may ask for this.
    pub fn resume_agents(&self, id: DocumentId) -> Reply<()> {
        let found = self.found(id)?;
        let _held = hold(found.path.parent().unwrap_or(&self.root))?;
        let mut state = sidecar::load(&found.path)?;
        state.resume();
        let review = sidecar::path_of(&found.path);
        prepare(&found.path, &sidecar::encode(&state)?)?
            .persist(review)
            .map_err(|_| locked("the review file can't be written"))?;
        Ok(())
    }

    fn found(&self, id: DocumentId) -> Reply<Found> {
        let mut all = self.documents()?.into_iter();
        all.find(|found| found.id == id).ok_or_else(no_document)
    }

    fn allowed_app(&self, path: &Path, id: DocumentId) -> Option<AppType> {
        if !self.grant.covers(id) {
            return None;
        }
        if self.grant.documents.is_some() {
            return app_of(path);
        }
        if is_plain_text(path)
            && self
                .created_text
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&(self.grant.agent_id, id))
        {
            return Some(AppType::Nosos);
        }
        discovered_app_of(path)
    }

    /// Every document the grant covers, by name.
    fn documents(&self) -> Reply<Vec<Found>> {
        let mut found = Vec::new();
        let mut folders = vec![(self.root.clone(), String::new(), 0)];
        let mut looked_at = 0;
        while let Some((folder, inside, depth)) = folders.pop() {
            let Ok(entries) = fs::read_dir(&folder) else {
                if depth == 0 {
                    return Err(missing("the folder can't be opened"));
                }
                continue;
            };
            for entry in entries.flatten() {
                looked_at += 1;
                if looked_at > MAX_ENTRIES {
                    return Err(AgentError::hinted(
                        AgentErrorCode::TooLarge,
                        "this folder has too many files, choose a smaller one",
                    ));
                }
                // The kind is that of the entry itself, so links are neither.
                let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string())
                else {
                    continue;
                };
                // Hidden files, Office lock files and system folders.
                if name.starts_with(['.', '~', '$']) {
                    continue;
                }
                let path = entry.path();
                let name = format!("{inside}{name}");
                if kind.is_dir() && depth < MAX_DEPTH {
                    folders.push((path, format!("{name}/"), depth + 1));
                } else if kind.is_file() {
                    let id = DocumentId(fixed_id("document", &name));
                    if let Some(app) = self.allowed_app(&path, id) {
                        found.push(Found {
                            id,
                            app,
                            path,
                            name,
                        });
                    }
                }
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }
}

fn no_document() -> AgentError {
    missing("there is no such document in this folder")
}

fn is_plain_text(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

fn discovered_app_of(path: &Path) -> Option<AppType> {
    if is_plain_text(path) {
        return None;
    }
    app_of(path)
}

/// Resolve a format for an explicit document grant or an allowed discovery.
fn app_of(path: &Path) -> Option<AppType> {
    let ending = path.extension()?.to_str()?;
    let mut apps = APPS.into_iter();
    apps.find(|app| file_extension(*app, ending).is_some())
}

/// Check that a title can be a file name on every system.
fn file_title(title: &str) -> Reply<&str> {
    let title = title.trim();
    let stem = title.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    let is_device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|port| {
            let number = upper.strip_prefix(port);
            number.is_some_and(|n| n.chars().count() == 1 && n.chars().all(char::is_numeric))
        });
    let is_refused = |c: char| {
        c.is_control()
            || r#"<>:"/\|?*"#.contains(c)
            // Marks that make a name look like another one.
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}')
    };
    let is_fine = (1..=180).contains(&title.len())
        && !title.starts_with(['.', '~', '$'])
        && !title.ends_with('.')
        && !is_device
        && !title.contains(is_refused);
    if is_fine {
        Ok(title)
    } else {
        Err(invalid("this title can't be a file name"))
    }
}

/// Read a normal file that isn't too large.
pub(crate) fn read_file(path: &Path, limit: usize) -> Reply<Vec<u8>> {
    let closed = |_| locked("the file can't be opened");
    if !fs::symlink_metadata(path).map_err(closed)?.is_file() {
        return Err(locked("this is not a normal file"));
    }
    let file = File::open(path).map_err(closed)?;
    let mut bytes = Vec::new();
    let mut part = file.take(limit as u64 + 1);
    part.read_to_end(&mut bytes).map_err(closed)?;
    if bytes.len() > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn load(path: &Path) -> Reply<Loaded> {
    Ok(Loaded {
        bytes: read_file(path, MAX_FILE_BYTES)?,
        state: sidecar::load(path)?,
    })
}

/// Let one writer at a time into a folder. Dropping the file ends it.
fn hold(folder: &Path) -> Reply<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(LOCK_FILE))
        .map_err(|_| locked("the folder can't be written"))?;
    for _ in 0..200 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(50)),
            Err(TryLockError::Error(_)) => break,
        }
    }
    Err(locked("another agent is writing in this folder"))
}

/// Write a file beside `like`, ready to take a place there in one step. It is as private as
/// `like`, if that exists.
fn prepare(like: &Path, bytes: &[u8]) -> Reply<NamedTempFile> {
    let failed = |_| locked("the folder can't be written");
    let mut builder = tempfile::Builder::new();
    builder.prefix(".maktab-");
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::PermissionsExt;
        // What a new file gets from any other program.
        builder.permissions(fs::Permissions::from_mode(0o666))
    };
    let mut file = builder
        .tempfile_in(like.parent().unwrap_or_else(|| Path::new(".")))
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    if let Ok(old) = fs::metadata(like) {
        if old.permissions().readonly() {
            return Err(locked("the file is read-only"));
        }
        #[cfg(unix)]
        file.as_file()
            .set_permissions(old.permissions())
            .map_err(failed)?;
    }
    file.as_file().sync_all().map_err(failed)?;
    Ok(file)
}

/// Store a commit. Returns `false`, and writes nothing, when the document changed meanwhile.
fn store(path: &Path, now: Loaded, mut commit: Commit) -> Reply<bool> {
    let Loaded { bytes, mut state } = now;
    let new_bytes = commit.bytes.take();
    commit.apply_to(&mut state);
    let review = prepare(path, &sidecar::encode(&state)?)?;
    let document = new_bytes.map(|new| prepare(path, &new)).transpose()?;
    if read_file(path, MAX_FILE_BYTES)? != bytes {
        return Ok(false);
    }
    let has_new = document.is_some();
    if let Some(document) = document {
        document
            .persist(path)
            .map_err(|_| locked("the file is open in another program"))?;
    }
    if review.persist(sidecar::path_of(path)).is_err() {
        // Both or neither: a change without its record couldn't be undone.
        if has_new {
            if let Ok(old) = prepare(path, &bytes) {
                let _ = old.persist(path);
            }
        }
        return Err(locked("the review file can't be written"));
    }
    Ok(true)
}

#[test]
fn open_document_endings_and_app_boundaries() {
    for (ext, app) in [
        ("odt", AppType::Nosos),
        ("MD", AppType::Nosos),
        ("txt", AppType::Nosos),
        ("csv", AppType::Jadawel),
        ("tsv", AppType::Jadawel),
        ("ods", AppType::Jadawel),
        ("odp", AppType::Shara2e7),
        ("odg", AppType::Rosoom),
        ("svg", AppType::Rosoom),
    ] {
        assert_eq!(app_of(Path::new(&format!("a.{ext}"))), Some(app));
    }
    assert_eq!(app_of(Path::new("a.odt.exe")), None);
}

#[test]
fn folder_discovery_skips_unstructured_text_but_includes_drawing_and_annotation_files() {
    for name in ["notes.txt", "requirements.txt", "CMakeLists.TXT"] {
        assert_eq!(discovered_app_of(Path::new(name)), None);
    }
    for (name, app) in [
        ("notes.md", AppType::Nosos),
        ("drawing.FODG", AppType::Rosoom),
        ("marks.xfdf", AppType::Wathaeq),
    ] {
        assert_eq!(discovered_app_of(Path::new(name)), Some(app));
    }
}

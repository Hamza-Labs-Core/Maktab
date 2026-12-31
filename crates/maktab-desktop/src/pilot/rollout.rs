//! Shared editor binding. Audience owns only shara2e7::Audience, never this adapter.
#![deny(unsafe_code)]
use super::{Access, Binding, CommittedEdit, Host, Preview, Session, SignPermit};
use maktab_sdk::mirror::{
    folder::{Folder, Remote, RemoteError, Report, Status},
    Error, Mirror,
};
use maktab_slint::geometry::{
    AnchorGeometry, Follow, FollowResult, GeometryPort, GhostBudget, StableAnchor, Stop, Ticket,
    Viewport,
};

pub trait Controller: GeometryPort {
    type Selection;
    fn host(&self) -> Host;
    fn anchor(&self, selection: Self::Selection) -> Option<StableAnchor>;
    fn viewport(&self) -> Viewport;
}
pub struct CloudDocumentAdapter<C> {
    session: Session,
    controller: C,
    follow: Follow,
    ghosts: GhostBudget,
    presenting: bool,
}
impl<C: Controller> CloudDocumentAdapter<C> {
    pub fn bind(session: Session, controller: C) -> Result<Self, Error> {
        if session.binding().host != controller.host()
            || !matches!(session.access(), Access::Editable | Access::ReadOnly)
        {
            return Err(Error::Locked);
        }
        Ok(Self {
            session,
            controller,
            follow: Follow::default(),
            ghosts: GhostBudget::default(),
            presenting: false,
        })
    }
    pub fn session(&mut self) -> &mut Session {
        &mut self.session
    }
    pub fn capabilities(&self) -> Access {
        self.session.access()
    }
    fn visible(&self) -> bool {
        matches!(self.capabilities(), Access::Editable | Access::ReadOnly)
    }
    pub fn capture(&mut self, edit: CommittedEdit) -> Result<(), Error> {
        self.stop(Stop::Edit);
        self.session.capture(edit)
    }
    pub fn apply_remote(&mut self, binding: Binding, sequence: u64, projection: Vec<u8>) -> bool {
        !projection.is_empty() && self.session.apply_remote(binding, sequence, projection)
    }
    pub fn anchor(&self, selection: C::Selection) -> Option<StableAnchor> {
        if !self.visible() {
            return None;
        }
        self.controller.anchor(selection)
    }
    pub fn project(&self, anchor: StableAnchor) -> AnchorGeometry {
        if !self.visible() {
            return AnchorGeometry::Orphaned;
        }
        self.controller.project(anchor)
    }
    pub fn viewport(&self) -> Option<Viewport> {
        self.visible().then(|| self.controller.viewport())
    }
    pub fn presenting(&mut self, active: bool) {
        if self.controller.host() == Host::Shara2e7 {
            self.presenting = active;
            self.stop(Stop::Permission)
        }
    }
    pub fn start(&mut self, peer: u64, deadline: u64) -> Option<Ticket> {
        (self.visible() && !self.presenting && peer != 0 && peer != self.session.binding().peer)
            .then(|| self.follow.start(peer, deadline))
    }
    pub fn follow(&mut self, ticket: Ticket, now: u64, view: Viewport) -> FollowResult {
        if !self.visible() || self.presenting {
            self.stop(Stop::Permission);
            return FollowResult::Ignored;
        }
        self.follow
            .navigate(ticket, now, view, &mut self.controller)
    }
    pub fn stop(&mut self, reason: Stop) {
        self.follow.stop(reason)
    }
    pub fn ghost(&mut self, now: u64) -> bool {
        self.visible()
            && !self.presenting
            && matches!(self.controller.host(), Host::Rosoom | Host::Shara2e7)
            && self.ghosts.sample(now)
    }
    pub fn freeze(
        &self,
        db: &Mirror,
        now: i64,
        permit: SignPermit,
        pdf: Vec<u8>,
    ) -> Result<Preview, Error> {
        self.session.freeze(db, now, permit, pdf)
    }
}

/// The folder of Drive on this computer, for one account. It belongs on the storage lane of
/// the host, because a pass blocks. Another connection can ask [`Folder::status`] meanwhile.
pub struct FolderHost<R> {
    db: Mirror,
    folder: Folder,
    remote: R,
    failures: u32,
}
impl<R: Remote> FolderHost<R> {
    pub fn new(db: Mirror, folder: Folder, remote: R) -> Self {
        Self {
            db,
            folder,
            remote,
            failures: 0,
        }
    }
    /// One pass, with the lease held for as long as it takes. `Error::Busy`: another
    /// process is doing it.
    pub fn run(
        &mut self,
        clock: &dyn Fn() -> i64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Report, Error> {
        let fence = self.db.acquire(clock())?;
        let result = self
            .folder
            .pass(&mut self.db, fence, &mut self.remote, clock, stop);
        // A lease that was lost is not ours to give back.
        let _ = self.db.release(fence, clock());
        self.failures = match &result {
            Ok(Report {
                stopped: None | Some(RemoteError::Stopped),
                ..
            }) => 0,
            _ => self.failures.saturating_add(1),
        };
        result
    }
    /// How long to wait when nobody asks for a pass before: half a minute, and after
    /// failures twice as long each time, up to a quarter of an hour.
    pub fn wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs((30_u64 << self.failures.min(5)).min(900))
    }
    /// Leave a folder alone on both sides. The empty path is everything.
    pub fn pause(&mut self, path: &str, now: i64) -> Result<(), Error> {
        let fence = self.db.acquire(now)?;
        let result = self.folder.pause(&mut self.db, fence, path, now);
        self.db.release(fence, now)?;
        result
    }
    pub fn resume(&mut self, path: &str, now: i64) -> Result<(), Error> {
        let fence = self.db.acquire(now)?;
        let result = self.folder.resume(&mut self.db, fence, path, now);
        self.db.release(fence, now)?;
        result
    }
    pub fn status(&self, now: i64) -> Result<Status, Error> {
        self.folder.status(&self.db, now)
    }
}

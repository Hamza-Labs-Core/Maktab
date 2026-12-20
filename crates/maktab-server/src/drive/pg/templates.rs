//! Template documents through upload quarantine, on PostgreSQL.
//!
//! [`TemplateService`] creates a document and later commits its version, each in one
//! transaction as the application role. In between, the original goes into the intake of
//! [`PgIntake`] like any upload, and a scanner worker, on its own login, scans and publishes
//! it. The application can ask how far that is, and nothing else: no call here, and no
//! function it may run in the database, gives an unscanned original to a version.
//!
//! Every call goes as far as it can and returns. Calling again with the same
//! `Idempotency-Key` continues, so no state is kept between calls.

use super::{PgDriveTx, VerifiedLogin};
use crate::drive::acl::Actor;
use crate::drive::blobs::ByteStream;
use crate::drive::templates::{
    CloneEdition, TemplateIntake, TemplateService, TemplateStep, CURATED_TEMPLATES,
};
use crate::drive::{DriveError, ScopedTx};
use crate::upload::pg::{NewIntake, PgIntake};
use maktab_protocol::drive::{DriveErrorCode, DriveScope, ItemId};
use maktab_protocol::search::{
    InstantiateTemplateResponse, TemplateEditionSummary, TemplateLocale,
};
use maktab_protocol::upload::{Engine, Intake, UploadId};
use postgres::Client;

/// How far a template document got.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TemplateProgress<T> {
    /// The document has its first version.
    Ready(T),
    /// The original waits for the scanner worker. Ask again with the same key.
    Pending { item_id: ItemId, upload: UploadId },
}

/// The Templates Gallery of one workspace, with the intake its documents pass.
pub struct PgTemplates<'a> {
    pub templates: &'a TemplateService,
    pub intake: &'a PgIntake<'a>,
}

impl PgTemplates<'_> {
    /// `POST W/templates/{id}/editions/{n}/instantiate`: 201 when ready, 202 while the copy
    /// waits for its scan. A copy that was turned down, or ran out of time, leaves nothing
    /// but an empty document in Trash.
    pub fn instantiate(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        cmd: &CloneEdition,
    ) -> Result<TemplateProgress<InstantiateTemplateResponse>, DriveError> {
        let result = self.advance_clone(client, verified, scope, cmd);
        match &result {
            // Only a refusal that will stay one gives the document up.
            Err(error) if !is_passing(error.code) => {
                in_tx(client, verified, scope, |tx| {
                    self.templates.abandon_clone(tx, cmd)
                })?;
            }
            _ => {}
        }
        result
    }

    fn advance_clone(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        cmd: &CloneEdition,
    ) -> Result<TemplateProgress<InstantiateTemplateResponse>, DriveError> {
        let step = in_tx(client, verified, scope, |tx| {
            self.templates.begin_clone(tx, cmd)
        })?;
        let intake = match step {
            TemplateStep::Done(response) => return Ok(TemplateProgress::Ready(response)),
            TemplateStep::Intake(intake) => intake,
        };
        match self.quarantine(client, verified, scope, &intake)? {
            Passed::Yes => in_tx(client, verified, scope, |tx| {
                self.templates.finish_clone(tx, cmd)
            })
            .map(TemplateProgress::Ready),
            Passed::Waiting(upload) => Ok(TemplateProgress::Pending {
                item_id: intake.lease.item_id,
                upload,
            }),
            Passed::No(code) => {
                self.templates.report_rejected();
                Err(DriveError::new(code))
            }
        }
    }

    /// Seed the curated bilingual templates into `folder`, as its owner. They have no
    /// exemption: each original is scanned like an upload. Returns one entry per template,
    /// in the order of [`CURATED_TEMPLATES`]; call again until every one is ready.
    pub fn seed_curated(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        owner: &Actor,
        folder: ItemId,
        locale: TemplateLocale,
    ) -> Result<Vec<TemplateProgress<TemplateEditionSummary>>, DriveError> {
        CURATED_TEMPLATES
            .iter()
            .map(|seed| {
                let step = in_tx(client, verified, scope, |tx| {
                    self.templates
                        .begin_curated(tx, owner, folder, seed, locale)
                })?;
                let intake = match step {
                    TemplateStep::Done(edition) => return Ok(TemplateProgress::Ready(edition)),
                    TemplateStep::Intake(intake) => intake,
                };
                match self.quarantine(client, verified, scope, &intake)? {
                    Passed::Yes => in_tx(client, verified, scope, |tx| {
                        self.templates
                            .finish_curated(tx, owner, folder, seed, locale)
                    })
                    .map(TemplateProgress::Ready),
                    Passed::Waiting(upload) => Ok(TemplateProgress::Pending {
                        item_id: intake.lease.item_id,
                        upload,
                    }),
                    Passed::No(code) => Err(DriveError::new(code)),
                }
            })
            .collect()
    }

    /// Hand the original to the intake once, and see how far its scan is.
    fn quarantine(
        &self,
        client: &mut Client,
        verified: &VerifiedLogin,
        scope: DriveScope,
        document: &TemplateIntake,
    ) -> Result<Passed, DriveError> {
        let engine = Engine::from_code(document.app.as_str())
            .ok_or_else(|| DriveError::new(DriveErrorCode::InvalidInput))?;
        let lease = &document.lease;
        let upload = self.intake.reserve(
            client,
            verified,
            scope,
            &NewIntake {
                actor: lease.actor_id,
                op_id: lease.op_id,
                item_id: lease.item_id,
                engine,
                declared_bytes: document.original.len() as u64,
                key_digest: document.key_digest,
                request_digest: document.request_digest,
                request_id: lease.op_id.0,
            },
        )?;
        let status = self
            .intake
            .status(client, verified, scope, lease.actor_id, upload)?;
        Ok(match status.state {
            Intake::Published => Passed::Yes,
            Intake::Rejected => Passed::No(DriveErrorCode::InvalidInput),
            Intake::Expired => Passed::No(DriveErrorCode::UploadExpired),
            Intake::Reserved => {
                let bytes = ByteStream::from_bytes(document.original.clone());
                let received = self
                    .intake
                    .receive(client, verified, scope, upload, lease, bytes);
                match received {
                    // Another request with the same key sent the bytes first.
                    Err(error) if error.code != DriveErrorCode::Conflict => {
                        return Err(DriveError::new(DriveErrorCode::Unavailable));
                    }
                    _ => Passed::Waiting(upload),
                }
            }
            _ => Passed::Waiting(upload),
        })
    }
}

enum Passed {
    Yes,
    Waiting(UploadId),
    No(DriveErrorCode),
}

/// Errors that say nothing about the request itself: it may well succeed later.
fn is_passing(code: DriveErrorCode) -> bool {
    matches!(
        code,
        DriveErrorCode::Unavailable | DriveErrorCode::RateLimited | DriveErrorCode::Conflict
    )
}

fn in_tx<T>(
    client: &mut Client,
    verified: &VerifiedLogin,
    scope: DriveScope,
    step: impl FnOnce(&mut ScopedTx<'_>) -> Result<T, DriveError>,
) -> Result<T, DriveError> {
    let mut tx = PgDriveTx::begin(client, verified, scope, true)?;
    match step(&mut tx.scoped()) {
        Ok(value) => {
            tx.commit()?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback()?;
            Err(error)
        }
    }
}

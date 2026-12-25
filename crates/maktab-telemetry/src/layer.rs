use crate::{InitError, TelemetryConfig};
use serde_json::{Map, Value};
use tracing::{
    field::{Field, Visit},
    span::{Attributes, Id},
    Event,
};
use tracing_subscriber::{layer::Context, Layer, Registry};
use uuid::Uuid;

#[cfg(not(target_arch = "wasm32"))]
use tracing_appender::rolling::{RollingFileAppender, Rotation};

/// Never format arbitrary Debug/Display values, including the implicit message.
/// Only typed correlation data and fixed diagnostic categories cross this boundary.
/// Subsystem code allowlists are enabled only while recording matching subsystem events.
#[derive(Default)]
struct SafeFields {
    fields: Map<String, Value>,
    allow_native: bool,
    allow_drive: bool,
    allow_storage: bool,
    allow_upload: bool,
    /// Set only while recording a `pack.verify` event, the one place the public
    /// release manifest digest is accepted.
    allow_manifest: bool,
    allow_collab: bool,
    /// Set only while recording an S06-02 sharing event.
    allow_share: bool,
    allow_drive_gateway: bool,
    /// Set only while recording one of the S01-03 text events.
    allow_text: bool,
    /// Set only while recording exact S01-04 Wathaeq PDF events (`pdf.open`,
    /// `pdf.preflight`, `pdf.tile`, `pdf.organize`, `pdf.save`).
    allow_pdf: bool,
    /// Set only while recording exact S01-05 Jadawel spreadsheet events (`grid.open`,
    /// `grid.paint`, `formula.recalc`, `clock.invalid`, `sheet.export`).
    allow_sheet: bool,
    /// Set only while recording exact S06-03 search and templates events (`index.publish`,
    /// `search.authorize`, `search.rank`, `template.clone`).
    allow_search_templates: bool,
    /// Set only while recording exact S01-06 Rosoom/Shara2e7 events (`scene.open`,
    /// `scene.commit`, `scene.partial`, `present.state`, `scene.export`).
    allow_scene: bool,
}

impl Visit for SafeFields {
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}

    fn record_u128(&mut self, field: &Field, value: u128) {
        if matches!(
            field.name(),
            "request_id" | "tenant_id" | "workspace_id" | "doc_id" | "actor_id" | "op_id"
        ) || (self.allow_drive_gateway && field.name() == "decision_id")
        {
            self.fields.insert(
                field.name().into(),
                Uuid::from_u128(value).to_string().into(),
            );
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        // S08-02 sign diagnostics carry revision indexes and trust/policy versions only.
        // S06-01 Drive diagnostics carry tree `depth` only.
        // S03-01 Drive blob gateway diagnostics carry opaque counters only when gated.
        if matches!(
            field.name(),
            "duration_ms"
                | "attempts"
                | "revision"
                | "policy_version"
                | "trust_version"
                | "depth"
                // S01-02 worker events carry bounded counters and public pack sizes only.
                | "generation"
                | "byte_len"
                | "replay_count"
        ) || (self.allow_collab && collab_u64(field.name()))
            || (self.allow_drive_gateway && matches!(field.name(), "epoch" | "chunks" | "bytes"))
            || (self.allow_pdf && matches!(field.name(), "tile_w" | "tile_h" | "page_count"))
            || (self.allow_sheet
                && matches!(
                    field.name(),
                    "sheet_count"
                        | "cell_count"
                        | "visible_cells"
                        | "evaluated_cells"
                        | "circular_cells"
                        | "unsupported_cells"
                        | "steps_used"
                        | "row_count"
                        | "col_count"
                ))
        {
            self.fields.insert(field.name().into(), value.into());
        }
        // S06-02 sharing diagnostics add the ACL `epoch`. The link `generation` is the
        // bounded counter already allowed above.
        if self.allow_share && field.name() == "epoch" {
            self.fields.insert(field.name().into(), value.into());
        }
        // S06-03 search/template diagnostics add `index_revision` and `returned_count`.
        if self.allow_search_templates
            && matches!(field.name(), "index_revision" | "returned_count")
        {
            self.fields.insert(field.name().into(), value.into());
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        // S06-01 Drive diagnostics allow only the `dedup` flag.
        if field.name() == "dedup" {
            self.fields.insert(field.name().into(), value.into());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if matches!(
            (field.name(), value),
            ("region", "me-ksa" | "eu" | "us" | "ae")
                | ("environment", "production" | "stage" | "qa")
                // S04-01 `auth.start`, `oidc.keys`, `auth.callback` and `session.end`.
                | (
                    "outcome",
                    "started"
                        | "rejected"
                        | "established"
                        | "accepted"
                        | "refreshed"
                        | "not_modified"
                        | "unavailable"
                        | "unknown_kid"
                        | "rate_limited"
                        | "denied"
                        | "ambiguous"
                        | "revoked"
                        | "expired"
                        | "rotated"
                )
                | (
                    "reason",
                    "invalid_transaction"
                        | "invalid_issuer"
                        | "invalid_claims"
                        | "step_up"
                        | "unavailable"
                        | "logout"
                        | "idle_timeout"
                        | "absolute_timeout"
                        | "binding_changed"
                        | "membership_changed"
                        | "privilege_change"
                        | "org_change"
                        | "upstream_inactive"
                        | "upstream_logout"
                        | "fixation"
                )
                | ("upstream", "revoked" | "failed" | "unsupported" | "none")
                | ("service", "storage" | "backup" | "telemetry")
                | (
                    "engine",
                    "nosos" | "wathaeq" | "jadawel" | "shara2e7" | "rosoom" | "none"
                )
                | ("locale", "ar" | "en")
                | (
                    "picker_mode",
                    "fsa" | "input" | "drop" | "download" | "none"
                )
                | (
                    "size_bucket",
                    "empty" | "le_64k" | "le_1m" | "le_16m" | "le_64m" | "over_limit"
                )
                | (
                    "outcome",
                    "ok" | "written"
                        | "download_offered"
                        | "cancelled"
                        | "failed"
                        | "restarted"
                        | "recovered"
                        | "quarantined"
                        | "redirected_to_copy"
                )
                | (
                    "code",
                    "bad_version"
                        | "bad_frame"
                        | "corrupt_pack"
                        | "missing_font"
                        | "unsupported"
                        | "limit"
                        | "permission"
                        | "conflict"
                        | "unsafe_export"
                        | "merge_size"
                        | "unchanged"
                        | "trap"
                        | "timed_out"
                        | "cancelled"
                )
        ) || worker_code(field.name(), value, self.allow_manifest)
            || (self.allow_text && text_code(field.name(), value))
            || sign_code(field.name(), value)
            || (self.allow_drive && drive_code(field.name(), value, self.allow_drive_gateway))
            || (self.allow_storage && storage_code(field.name(), value))
            || (self.allow_upload && upload_code(field.name(), value))
            || (self.allow_share && share_code(field.name(), value))
            || (self.allow_native && native_code(field.name(), value))
            || (self.allow_collab && collab_code(field.name(), value))
            || (self.allow_pdf && pdf_code(field.name(), value))
            || (self.allow_sheet && sheet_code(field.name(), value))
            || (self.allow_search_templates && search_template_code(field.name(), value))
            || (self.allow_scene && scene_code(field.name(), value))
        {
            self.fields.insert(field.name().into(), value.into());
        }
    }
}

/// S01-02 worker events (`worker.start`, `pack.verify`, `render.frame`, `worker.trap`
/// and `worker.replay`) may carry only fixed public identifiers. Document fingerprints,
/// font names from a document and JS stack text never match and are dropped.
fn worker_code(name: &str, value: &str, pack_verify: bool) -> bool {
    match name {
        "pack_id" => maktab_protocol::web::pack::PackId::parse(value).is_some(),
        "source" => matches!(value, "cache" | "network" | "memory"),
        "mode" => matches!(value, "bitmap" | "straight_rgba8"),
        "duration_bucket" => {
            matches!(value, "lt_16ms" | "lt_100ms" | "lt_1s" | "lt_5s" | "ge_5s")
        }
        "fault" => matches!(
            value,
            "worker_error" | "message_error" | "bootstrap" | "decode" | "watchdog" | "transfer"
        ),
        "outcome" => matches!(value, "evicted" | "diverged" | "stopped"),
        // Only the public release manifest digest, which is the same for every visitor,
        // and only on the event that reports a pack check. Anywhere else a 64-digit
        // value could be a document or key digest.
        "manifest_sha256" => {
            pack_verify
                && value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        _ => false,
    }
}

/// S01-03 text events (`nosos.open`, `nosos.layout`, `nosos.export`, `ime.commit` and
/// `ime.conflict`) name the paragraph direction and the kind of operation, with the
/// values those events emit today. On any other event the two fields are dropped.
fn text_code(name: &str, value: &str) -> bool {
    match name {
        "direction" => matches!(value, "rtl" | "ltr"),
        "op_kind" => matches!(value, "open" | "layout" | "export" | "replace"),
        _ => false,
    }
}

/// S08-02 Maktab Sign events (`pki.attrs`, `tsa.check`, `dss.merge`, `verify.revision`,
/// `verify.path` and `archive.renew`) may carry only typed protocol codes. Names, serial
/// numbers, digests and document bytes never match a code and are dropped.
fn sign_code(name: &str, value: &str) -> bool {
    use maktab_protocol::sign::{
        EvidenceAgeBucket, PadesProfile, SignOutcome, SignatureKind, VerificationReason,
        VerificationStatus,
    };
    match name {
        "kind" => SignatureKind::from_code(value).is_some(),
        "profile" => PadesProfile::from_code(value).is_some(),
        "evidence_age_bucket" => EvidenceAgeBucket::from_code(value).is_some(),
        "reason" => value == "none" || VerificationReason::from_code(value).is_some(),
        "outcome" => {
            VerificationStatus::from_code(value).is_some()
                || SignOutcome::from_code(value).is_some()
        }
        _ => false,
    }
}

/// S06-01 Drive events (`tree.move`, `quota.reserve`, `blob.finalize`, `trash.purge`)
/// allow only typed `byte_bucket`, `hold_result`, `outcome` and `reason` codes in
/// addition to shared correlation fields, `depth` and `dedup`.
/// S03-01 Drive blob gateway events (`drive.blob_*`) additionally allow typed
/// `method`, `representation`, gateway `reason`, and gateway `outcome` codes when
/// `allow_gateway` is enabled by event name.
fn drive_code(name: &str, value: &str, allow_gateway: bool) -> bool {
    use maktab_protocol::drive::{ByteBucket, DriveErrorCode, DriveOutcome, HoldResult};
    use maktab_protocol::drive_gateway::{BlobDenyReason, BlobMethod, BlobRepresentation};
    match name {
        "byte_bucket" => ByteBucket::from_code(value).is_some(),
        "hold_result" => HoldResult::from_code(value).is_some(),
        "outcome" => {
            DriveOutcome::from_code(value).is_some()
                || (allow_gateway
                    && matches!(
                        value,
                        "granted" | "allowed" | "denied" | "finalized" | "revoked" | "reconciled"
                    ))
        }
        "reason" => {
            DriveErrorCode::from_code(value).is_some()
                || (allow_gateway && BlobDenyReason::from_code(value).is_some())
        }
        "method" if allow_gateway => BlobMethod::from_code(value).is_some(),
        "representation" if allow_gateway => BlobRepresentation::from_code(value).is_some(),
        _ => false,
    }
}

/// S04-04 storage events (`storage.authorize`, `kms.unwrap`, `envelope.open`,
/// `envelope.seal`, `storage.blob` and `rotation.commit`) may carry only typed protocol
/// codes. Keys, salts, blob names and key references never match a code and are dropped.
fn storage_code(name: &str, value: &str) -> bool {
    use maktab_protocol::objects::{StorageOutcome, StorageReason};
    match name {
        "outcome" => StorageOutcome::from_code(value).is_some(),
        "reason" => StorageReason::from_code(value).is_some(),
        _ => false,
    }
}

/// S04-05 upload, quota and audit events (`upload.reserve`, `upload.receive`,
/// `upload.scan`, `upload.promote`, `quota.charge` and `audit.checkpoint`) may carry only
/// typed protocol codes. File names, digests, source addresses and scanner output never
/// match a code and are dropped.
fn upload_code(name: &str, value: &str) -> bool {
    use maktab_protocol::upload::{UploadOutcome, UploadReason};
    match name {
        "outcome" => UploadOutcome::from_code(value).is_some(),
        "reason" => UploadReason::from_code(value).is_some(),
        _ => false,
    }
}

/// S06-02 sharing events (`acl.resolve`, `invite.accept`, `link.redeem` and
/// `gateway.check`) allow only a typed `decision` code and a typed `channel` code in
/// addition to shared correlation fields, `epoch` and `generation`. Tokens, mailbox
/// addresses, passcodes, one-time codes and principal names never match a code and are
/// dropped.
fn share_code(name: &str, value: &str) -> bool {
    use maktab_protocol::sharing::{ShareChannel, ShareDecision};
    match name {
        "decision" => ShareDecision::from_code(value).is_some(),
        "channel" => ShareChannel::from_code(value).is_some(),
        _ => false,
    }
}

fn is_drive_gateway_event(name: &str) -> bool {
    matches!(
        name,
        "drive.blob_grant"
            | "drive.blob_authorize"
            | "drive.blob_commit"
            | "drive.blob_finalize"
            | "drive.blob_revoke"
            | "drive.blob_reconcile"
    )
}

/// S01-04 Wathaeq PDF events (`pdf.open`, `pdf.preflight`, `pdf.tile`, `pdf.organize`
/// and `pdf.save`) carry only fixed allowlisted enums. Page text, labels, queries,
/// document coordinates, links, signature identities and passwords are dropped.
fn pdf_code(name: &str, value: &str) -> bool {
    use maktab_protocol::web::pdf::{
        PartialReason, PdfCacheOutcome, PdfOpKind, PdfReadOnlyReason, PdfSaveMode,
    };
    match name {
        "cache_outcome" => PdfCacheOutcome::from_code(value).is_some(),
        "partial_reason" => PartialReason::from_code(value).is_some(),
        "op_kind" => PdfOpKind::from_code(value).is_some(),
        "elapsed_bucket" => {
            matches!(value, "lt_16ms" | "lt_100ms" | "lt_1s" | "lt_5s" | "ge_5s")
        }
        "save_mode" => PdfSaveMode::from_code(value).is_some(),
        "read_only_reason" => PdfReadOnlyReason::from_code(value).is_some(),
        _ => false,
    }
}

/// S01-05 Jadawel spreadsheet events (`grid.open`, `grid.paint`, `formula.recalc`,
/// `clock.invalid` and `sheet.export`) carry only fixed allowlisted enums and bounded
/// counters. Sheet names, raw inputs, formulas, cell addresses, dates and workbook
/// names are dropped.
fn sheet_code(name: &str, value: &str) -> bool {
    use maktab_protocol::web::sheet::{
        ClockFaultKind, DeadlineOutcome, SheetCacheState, SheetExportMode,
    };
    match name {
        "cache_state" => SheetCacheState::from_code(value).is_some(),
        "deadline_outcome" => DeadlineOutcome::from_code(value).is_some(),
        "export_mode" => SheetExportMode::from_code(value).is_some(),
        "clock_fault" => ClockFaultKind::from_code(value).is_some(),
        "direction" => matches!(value, "rtl" | "ltr"),
        _ => false,
    }
}

/// S06-03 search and template events (`index.publish`, `search.authorize`, `search.rank`,
/// `template.clone`) allow only `elapsed_bucket`, `clone_outcome` and `outcome` codes in
/// addition to shared correlation fields, `index_revision` and `returned_count`.
/// Queries, filenames, document bodies, snippets, template titles and cursors are dropped.
fn search_template_code(name: &str, value: &str) -> bool {
    use maktab_protocol::search::{
        SearchElapsedBucket, SearchTelemetryOutcome, TemplateCloneOutcome,
    };
    match name {
        "elapsed_bucket" => SearchElapsedBucket::from_code(value).is_some(),
        "clone_outcome" => TemplateCloneOutcome::from_code(value).is_some(),
        "outcome" => SearchTelemetryOutcome::from_code(value).is_some(),
        _ => false,
    }
}

/// S01-06 Rosoom/Shara2e7 events (`scene.open`, `scene.commit`, `scene.partial`,
/// `present.state`, `scene.export`) allow only fixed enum values. Labels, SVG/XML,
/// notes, media, raw pointers, windows, port nonces and audience messages are dropped.
fn scene_code(name: &str, value: &str) -> bool {
    use maktab_protocol::web::scene::{is_valid_scene_action, SceneFallbackReason};
    match name {
        "action" => is_valid_scene_action(value),
        "frame_mode" => matches!(value, "bitmap" | "straight_rgba8" | "none"),
        "present_state" => matches!(
            value,
            "editing" | "starting" | "live" | "paused" | "recovering" | "ended"
        ),
        "fallback_reason" => SceneFallbackReason::from_code(value).is_some(),
        _ => false,
    }
}

/// S04-02 native auth events (`native.start`, `native.exchange`, `native.device`,
/// `native.poll`, `native.refresh`, `native.proof`, `native.revoke`, `native.callback`,
/// `native.keyring`) carry fixed outcome and OAuth error codes only.
fn native_code(name: &str, value: &str) -> bool {
    use maktab_protocol::native::{NativeError, NativeOutcome};
    match name {
        "outcome" => NativeOutcome::from_code(value).is_some(),
        "reason" => value == "none" || NativeError::from_code(value).is_some(),
        _ => false,
    }
}

/// Exact S05-01 and S05-02 collaboration event/span names permitted to emit collab allowlist fields.
fn is_collab_event(name: &str) -> bool {
    matches!(
        name,
        "collab.genesis"
            | "engine.commit"
            | "engine.import"
            | "engine.undo"
            | "preservation.verify"
            | "ws.negotiate"
            | "room.validate"
            | "wal.commit"
            | "journal.flush"
            | "snapshot.verify"
            | "epoch.reset"
            | "recovery.branch"
    )
}

/// S05-01 & S05-02 collaboration numeric fields (`schema`, `epoch`, `pending_count`,
/// `changed_parts`, `fence`, `lsn`, `byte_count`, `pending_age_ms`, `queue_depth`).
fn collab_u64(name: &str) -> bool {
    matches!(
        name,
        "schema"
            | "epoch"
            | "pending_count"
            | "changed_parts"
            | "fence"
            | "lsn"
            | "byte_count"
            | "pending_age_ms"
            | "queue_depth"
    )
}

/// S05-01 & S05-02 collaboration events allow only typed opaque protocol codes.
/// Native file paths, document text, credentials, URLs, tokens, Vault keys, and raw updates
/// never match and are dropped.
fn collab_code(name: &str, value: &str) -> bool {
    use maktab_protocol::collab::{
        Codec, CollabErrorCode, CollabOutcome, ExportRoute, FrameKind, RetryReason, WireErrorCode,
    };
    match name {
        "codec" => Codec::from_code(value).is_some(),
        "export_route" => ExportRoute::from_code(value).is_some(),
        "outcome" => CollabOutcome::from_code(value).is_some(),
        "reason" => {
            CollabErrorCode::from_code(value).is_some() || WireErrorCode::from_code(value).is_some()
        }
        "frame_kind" => FrameKind::from_code(value).is_some(),
        "retry_reason" => RetryReason::from_code(value).is_some(),
        _ => false,
    }
}

pub(crate) struct JsonLayer {
    #[cfg(not(target_arch = "wasm32"))]
    file: std::sync::Mutex<RollingFileAppender>,
}

impl JsonLayer {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn new(config: TelemetryConfig) -> Result<Self, InitError> {
        let file = RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix("maktab")
            .filename_suffix("json")
            .build(config.log_dir)?;
        Ok(Self {
            file: std::sync::Mutex::new(file),
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn new(_: TelemetryConfig) -> Result<Self, InitError> {
        Ok(Self {})
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write(&self, line: &str) {
        use std::io::Write;
        let mut file = self.file.lock().unwrap_or_else(|err| err.into_inner());
        if writeln!(file, "{line}").is_err() {
            let _ = writeln!(std::io::stderr(), "maktab telemetry write failed");
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn write(&self, line: &str) {
        web_sys::console::log_1(&line.into());
    }
}

fn timestamp_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as u64
    }
}

fn is_valid_event_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_'))
}

fn is_engine_internal_target(target: &str) -> bool {
    target == "wathaeq_core"
        || target.starts_with("wathaeq_core::")
        || target == "wathaeq_render"
        || target.starts_with("wathaeq_render::")
        || target == "jadawel_core"
        || target.starts_with("jadawel_core::")
        || target == "jadawel_render"
        || target.starts_with("jadawel_render::")
        || target == "nosos_text"
        || target.starts_with("nosos_text::")
        || target == "hayro"
        || target.starts_with("hayro::")
        || target.starts_with("hayro_")
        || target == "rosoom_core"
        || target.starts_with("rosoom_core::")
        || target == "rosoom_render"
        || target.starts_with("rosoom_render::")
        || target == "shara2e7_core"
        || target.starts_with("shara2e7_core::")
        || target == "shara2e7_render"
        || target.starts_with("shara2e7_render::")
        || target == "usvg"
        || target.starts_with("usvg::")
        || target == "resvg"
        || target.starts_with("resvg::")
}

impl Layer<Registry> for JsonLayer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, Registry>) {
        if is_engine_internal_target(attrs.metadata().target()) {
            return;
        }
        let span_name = attrs.metadata().name();
        let mut fields = SafeFields {
            allow_drive_gateway: is_drive_gateway_event(span_name),
            allow_collab: is_collab_event(span_name),
            ..SafeFields::default()
        };
        attrs.record(&mut fields);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(fields);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, Registry>) {
        let meta = event.metadata();
        let event_name = meta.name();
        // Drop unnamed tracing events (e.g. default `"event /path/to/file.rs:line"` names)
        // and engine-internal diagnostics from upstream PDF/render crates so build paths
        // and third-party tracing never enter Maktab's structured telemetry stream.
        if !is_valid_event_name(event_name) || is_engine_internal_target(meta.target()) {
            return;
        }
        let mut fields = SafeFields::default();
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope.from_root() {
                if span.name() != "maktab.request" {
                    if let Some(parent) = span.extensions().get::<SafeFields>() {
                        fields.fields.extend(parent.fields.clone());
                    }
                }
            }
        }
        let allow_drive_gateway = is_drive_gateway_event(event_name);
        let mut own = SafeFields {
            fields: Map::new(),
            allow_native: event_name.starts_with("native."),
            allow_drive: allow_drive_gateway
                || event_name.starts_with("drive.")
                || matches!(
                    event_name,
                    "tree.move" | "quota.reserve" | "blob.finalize" | "trash.purge"
                ),
            allow_storage: matches!(
                event_name,
                "storage.authorize"
                    | "kms.unwrap"
                    | "envelope.open"
                    | "envelope.seal"
                    | "storage.blob"
                    | "rotation.commit"
            ),
            allow_upload: matches!(
                event_name,
                "upload.reserve"
                    | "upload.receive"
                    | "upload.scan"
                    | "upload.promote"
                    | "quota.charge"
                    | "audit.checkpoint"
            ),
            allow_manifest: event_name == "pack.verify",
            allow_collab: is_collab_event(event_name),
            allow_share: matches!(
                event_name,
                "acl.resolve" | "invite.accept" | "link.redeem" | "gateway.check"
            ),
            allow_drive_gateway,
            allow_text: matches!(
                event_name,
                "nosos.open" | "nosos.layout" | "nosos.export" | "ime.commit" | "ime.conflict"
            ),
            allow_pdf: matches!(
                event_name,
                "pdf.open" | "pdf.preflight" | "pdf.tile" | "pdf.organize" | "pdf.save"
            ),
            allow_sheet: matches!(
                event_name,
                "grid.open" | "grid.paint" | "formula.recalc" | "clock.invalid" | "sheet.export"
            ),
            allow_search_templates: matches!(
                event_name,
                "index.publish" | "search.authorize" | "search.rank" | "template.clone"
            ),
            allow_scene: matches!(
                event_name,
                "scene.open" | "scene.commit" | "scene.partial" | "present.state" | "scene.export"
            ),
        };
        event.record(&mut own);
        fields.fields.extend(own.fields);
        // The nearest enclosing `maktab.request` span is authoritative over outer spans,
        // child spans, and event fields.
        if let Some(scope) = ctx.event_scope(event) {
            if let Some(request_span) = scope.into_iter().find(|s| s.name() == "maktab.request") {
                if let Some(request_fields) = request_span.extensions().get::<SafeFields>() {
                    fields.fields.extend(request_fields.fields.clone());
                }
            }
        }
        fields
            .fields
            .insert("timestamp_ms".into(), timestamp_ms().into());
        fields
            .fields
            .insert("level".into(), meta.level().as_str().into());
        fields.fields.insert("event".into(), event_name.into());
        self.write(&Value::Object(fields.fields).to_string());
    }
}

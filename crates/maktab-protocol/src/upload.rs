//! Upload quarantine wire types, engine budgets and rate-limit dimensions (S04-05).
//!
//! An untrusted Standard upload stays private until a complete validation under the
//! service budget and the stricter pinned engine limits says it is clean. Vault objects
//! never enter this pipeline.

use crate::objects::coded;
use crate::ObjectId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MIB: u64 = 1024 * 1024;

/// Unprocessed staging expires after this long, subject to hold policy.
pub const STAGING_TTL_SECS: u64 = 24 * 60 * 60;
/// A scanner outage or interrupted job is retried at most this many times.
pub const MAX_INFRASTRUCTURE_RETRIES: u32 = 2;
/// A parse job lease that is not released expires after the wall budget plus slack.
pub const JOB_LEASE_SECS: u64 = 60;
/// Sandbox process ceiling per job.
pub const MAX_JOB_PROCESSES: u32 = 16;
/// Sandbox scratch space per job.
pub const MAX_JOB_SCRATCH_BYTES: u64 = 64 * MIB;
/// Largest accepted upload-creation body.
pub const MAX_UPLOAD_REQUEST_BYTES: usize = 1024;

coded! {
    /// Intake state machine. `Published`, `Rejected` and `Expired` are terminal.
    Intake {
        Reserved = "reserved",
        Receiving = "receiving",
        Quarantined = "quarantined",
        Scanning = "scanning",
        Clean = "clean",
        Published = "published",
        Rejected = "rejected",
        Expired = "expired",
    }
}

impl Intake {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Published | Self::Rejected | Self::Expired)
    }

    /// Legal compare-and-swap transitions. Nothing leaves a terminal state, and nothing
    /// reaches `Published` except through `Clean`.
    pub const fn may_become(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Reserved, Self::Receiving | Self::Expired)
                | (Self::Receiving, Self::Quarantined | Self::Rejected | Self::Expired)
                // A job is leased, or the staging lifetime passed.
                | (Self::Quarantined, Self::Scanning | Self::Expired)
                // Verdict, or back to private waiting after an infrastructure failure.
                | (
                    Self::Scanning,
                    Self::Clean | Self::Rejected | Self::Quarantined | Self::Expired
                )
                // Promotion, a failed final recheck, or the staging lifetime passed.
                | (Self::Clean, Self::Published | Self::Rejected | Self::Expired)
        )
    }

    /// What `GET /uploads/{id}` may reveal: a failed upload never says why in detail.
    pub const fn public_status(self) -> &'static str {
        match self {
            Self::Reserved | Self::Receiving => "receiving",
            Self::Quarantined | Self::Scanning | Self::Clean => "processing",
            Self::Published => "published",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
        }
    }
}

coded! {
    /// The five document engines.
    Engine {
        Wathaeq = "wathaeq",
        Nosos = "nosos",
        Jadawel = "jadawel",
        Shara2e7 = "shara2e7",
        Rosoom = "rosoom",
    }
}

coded! {
    /// Result of one sandboxed validation.
    Verdict {
        /// Scan and full format validation both completed with nothing unsafe.
        Complete = "complete",
        /// Malware, active content, external references or an unsafe structure.
        Unsafe = "unsafe",
        /// A service or engine limit was exceeded.
        LimitExceeded = "limit_exceeded",
        /// Truncated, partial or interrupted analysis. Never treated as clean.
        Incomplete = "incomplete",
        /// Scanner or sandbox infrastructure was unavailable.
        Unavailable = "unavailable",
    }
}

impl Verdict {
    /// Only infrastructure problems are retried. Unsafe or over-budget content is not.
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::Incomplete | Self::Unavailable)
    }
}

/// Service budget of one validation job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub input_bytes: u64,
    pub expanded_bytes: u64,
    pub cpu_ms: u32,
    pub wall_ms: u32,
    pub rss_bytes: u64,
    pub output_bytes: u64,
}

/// Resources one job actually used, measured by the supervisor and the sandbox.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_bytes: u64,
    pub expanded_bytes: u64,
    pub cpu_ms: u64,
    pub wall_ms: u64,
    pub rss_bytes: u64,
    pub output_bytes: u64,
    pub processes: u64,
    pub scratch_bytes: u64,
    /// Package entries or PDF objects.
    pub entries: u64,
    /// Largest single entry, part or stream after expansion.
    pub entry_bytes: u64,
    /// Largest expansion ratio of one entry.
    pub ratio: u64,
    /// Largest XML part.
    pub xml_bytes: u64,
    /// Most XML nodes in one part.
    pub xml_nodes: u64,
    /// Deepest nesting.
    pub depth: u64,
    /// Pages, sheets or slides.
    pub units: u64,
    /// Most operations, cells, glyphs or shapes in one unit (or materialized cells).
    pub items: u64,
    /// Decoded image pixels, cumulative.
    pub pixels: u64,
    /// Largest rendered surface in pixels.
    pub render_pixels: u64,
    /// Most path points in one unit.
    pub points: u64,
    /// Bytes materialized in memory by the engine.
    pub materialized_bytes: u64,
}

/// Pinned engine limits. A field of [`UNLIMITED`] means the engine has no such limit;
/// the service budget still applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineLimits {
    /// Pinned engine source revision these limits were read from.
    pub pinned_rev: &'static str,
    pub input_bytes: u64,
    pub entries: u64,
    pub entry_bytes: u64,
    pub expanded_bytes: u64,
    pub ratio: u64,
    pub xml_bytes: u64,
    pub xml_nodes: u64,
    pub depth: u64,
    pub units: u64,
    pub items: u64,
    pub pixels: u64,
    pub render_pixels: u64,
    pub points: u64,
    pub materialized_bytes: u64,
    /// Entries smaller than this are exempt from the ratio limit. The adapter reports
    /// `Usage::ratio` over the remaining entries only.
    pub ratio_floor_bytes: u64,
}

pub const UNLIMITED: u64 = u64::MAX;

/// 512 MiB RSS, 10 s CPU, 20 s wall and 32 MiB output for every job.
const fn service_budget(input_bytes: u64, expanded_bytes: u64) -> Budget {
    Budget {
        input_bytes,
        expanded_bytes,
        cpu_ms: 10_000,
        wall_ms: 20_000,
        rss_bytes: 512 * MIB,
        output_bytes: 32 * MIB,
    }
}

impl Engine {
    /// The pinned limits of this engine (S00-01 pins).
    pub const fn limits(self) -> EngineLimits {
        match self {
            // wathaeq-core/src/limits.rs, `Limits::attachment()`.
            Self::Wathaeq => EngineLimits {
                pinned_rev: "8c2936d",
                input_bytes: 64 * MIB,
                entries: 250_000,
                entry_bytes: 32 * MIB,
                expanded_bytes: 128 * MIB,
                ratio: 100,
                xml_bytes: UNLIMITED,
                xml_nodes: UNLIMITED,
                depth: 64,
                units: 1_000,
                items: 250_000,
                pixels: 40_000_000,
                materialized_bytes: UNLIMITED,
                render_pixels: 16_000_000,
                points: UNLIMITED,
                ratio_floor_bytes: 0,
            },
            // nosos-core/src/package.rs.
            Self::Nosos => EngineLimits {
                pinned_rev: "c478dc8",
                input_bytes: 32 * MIB,
                entries: 1_024,
                entry_bytes: 8 * MIB,
                expanded_bytes: 32 * MIB,
                ratio: 200,
                xml_bytes: UNLIMITED,
                xml_nodes: 300_000,
                depth: UNLIMITED,
                units: UNLIMITED,
                items: UNLIMITED,
                pixels: UNLIMITED,
                materialized_bytes: UNLIMITED,
                render_pixels: UNLIMITED,
                points: UNLIMITED,
                ratio_floor_bytes: 0,
            },
            // crates/jadawel-core/src/security.rs, `SecurityLimits::default()`.
            Self::Jadawel => EngineLimits {
                pinned_rev: "12c0e94",
                input_bytes: 64 * MIB,
                entries: 4_096,
                entry_bytes: 32 * MIB,
                expanded_bytes: 128 * MIB,
                ratio: 100,
                xml_bytes: UNLIMITED,
                xml_nodes: 2_000_000,
                depth: 128,
                units: 256,
                items: 500_000,
                pixels: UNLIMITED,
                materialized_bytes: 64 * MIB,
                render_pixels: UNLIMITED,
                points: UNLIMITED,
                ratio_floor_bytes: 64 * 1024,
            },
            // core/src/lib.rs.
            Self::Shara2e7 => EngineLimits {
                pinned_rev: "2053a6d",
                input_bytes: 32 * MIB,
                entries: 4_096,
                entry_bytes: 16 * MIB,
                expanded_bytes: 64 * MIB,
                ratio: 250,
                xml_bytes: 6 * MIB,
                xml_nodes: 100_000,
                depth: UNLIMITED,
                units: UNLIMITED,
                items: 32_768,
                pixels: UNLIMITED,
                materialized_bytes: UNLIMITED,
                render_pixels: UNLIMITED,
                points: 16_384,
                ratio_floor_bytes: 0,
            },
            // rosoom-core/src/formats/{mod,drawio,office}.rs.
            Self::Rosoom => EngineLimits {
                pinned_rev: "85cd614",
                input_bytes: 8 * MIB,
                entries: 512,
                entry_bytes: UNLIMITED,
                expanded_bytes: 8 * MIB,
                ratio: UNLIMITED,
                xml_bytes: 2 * MIB,
                xml_nodes: 30_000,
                depth: 64,
                units: 64,
                items: 5_000,
                pixels: UNLIMITED,
                materialized_bytes: UNLIMITED,
                render_pixels: UNLIMITED,
                points: UNLIMITED,
                ratio_floor_bytes: 0,
            },
        }
    }

    /// Service budget for this engine: the engine input and expansion caps under the
    /// common memory, time and output ceilings.
    pub const fn budget(self) -> Budget {
        let limits = self.limits();
        service_budget(limits.input_bytes, limits.expanded_bytes)
    }

    /// The limit `usage` exceeds first, if any. The stricter of the service budget and
    /// the engine limit applies to every dimension.
    pub const fn exceeded(self, usage: &Usage) -> Option<LimitKind> {
        let limits = self.limits();
        let budget = self.budget();
        if usage.input_bytes > budget.input_bytes {
            Some(LimitKind::Input)
        } else if usage.expanded_bytes > budget.expanded_bytes {
            Some(LimitKind::Expanded)
        } else if usage.cpu_ms > budget.cpu_ms as u64 {
            Some(LimitKind::Cpu)
        } else if usage.wall_ms > budget.wall_ms as u64 {
            Some(LimitKind::Wall)
        } else if usage.rss_bytes > budget.rss_bytes {
            Some(LimitKind::Memory)
        } else if usage.output_bytes > budget.output_bytes {
            Some(LimitKind::Output)
        } else if usage.processes > MAX_JOB_PROCESSES as u64 {
            Some(LimitKind::Processes)
        } else if usage.scratch_bytes > MAX_JOB_SCRATCH_BYTES {
            Some(LimitKind::Scratch)
        } else if usage.entries > limits.entries {
            Some(LimitKind::Entries)
        } else if usage.entry_bytes > limits.entry_bytes {
            Some(LimitKind::EntryBytes)
        } else if usage.ratio > limits.ratio {
            Some(LimitKind::Ratio)
        } else if usage.xml_bytes > limits.xml_bytes {
            Some(LimitKind::XmlBytes)
        } else if usage.xml_nodes > limits.xml_nodes {
            Some(LimitKind::XmlNodes)
        } else if usage.depth > limits.depth {
            Some(LimitKind::Depth)
        } else if usage.units > limits.units {
            Some(LimitKind::Units)
        } else if usage.items > limits.items {
            Some(LimitKind::Items)
        } else if usage.pixels > limits.pixels {
            Some(LimitKind::Pixels)
        } else if usage.render_pixels > limits.render_pixels {
            Some(LimitKind::RenderPixels)
        } else if usage.points > limits.points {
            Some(LimitKind::Points)
        } else if usage.materialized_bytes > limits.materialized_bytes {
            Some(LimitKind::Materialized)
        } else {
            None
        }
    }
}

coded! {
    /// Which ceiling a job exceeded. Diagnostic only; never shown to the uploader.
    LimitKind {
        Input = "input",
        Expanded = "expanded",
        Cpu = "cpu",
        Wall = "wall",
        Memory = "memory",
        Output = "output",
        Processes = "processes",
        Scratch = "scratch",
        Entries = "entries",
        EntryBytes = "entry_bytes",
        Ratio = "ratio",
        XmlBytes = "xml_bytes",
        XmlNodes = "xml_nodes",
        Depth = "depth",
        Units = "units",
        Items = "items",
        Pixels = "pixels",
        RenderPixels = "render_pixels",
        Points = "points",
        Materialized = "materialized",
    }
}

/// `POST /workspaces/{id}/uploads` body. The engine, length and version are explicit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUploadRequest {
    pub object_id: ObjectId,
    pub engine: Engine,
    /// Exact number of bytes that will be sent. A stream that deviates is rejected.
    pub expected_bytes: u64,
    /// The version this upload will become: the current head plus one.
    pub version: u64,
}

/// Opaque upload identifier. It carries no authority.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UploadId(pub Uuid);

/// Sanitized upload status. It never carries names, digests, sizes or scan detail.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadStatus {
    pub upload_id: UploadId,
    pub status: UploadPublicStatus,
}

coded! {
    UploadPublicStatus {
        Receiving = "receiving",
        Processing = "processing",
        Published = "published",
        Rejected = "rejected",
        Expired = "expired",
    }
}

impl From<Intake> for UploadPublicStatus {
    fn from(state: Intake) -> Self {
        match state {
            Intake::Reserved | Intake::Receiving => Self::Receiving,
            Intake::Quarantined | Intake::Scanning | Intake::Clean => Self::Processing,
            Intake::Published => Self::Published,
            Intake::Rejected => Self::Rejected,
            Intake::Expired => Self::Expired,
        }
    }
}

coded! {
    /// Upload and quota API failures.
    UploadErrorCode {
        InvalidRequest = "invalid_request",
        NotFound = "not_found",
        Forbidden = "forbidden",
        ModeMismatch = "mode_mismatch",
        Conflict = "conflict",
        StaleHead = "stale_head",
        TooLarge = "too_large",
        UnsupportedType = "unsupported_type",
        ValidationFailed = "validation_failed",
        RateLimited = "rate_limited",
        Unavailable = "unavailable",
    }
}

impl UploadErrorCode {
    pub const fn http_status(self) -> u16 {
        match self {
            Self::InvalidRequest => 400,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::ModeMismatch | Self::Conflict => 409,
            Self::StaleHead => 412,
            Self::TooLarge => 413,
            Self::UnsupportedType => 415,
            Self::ValidationFailed => 422,
            Self::RateLimited => 429,
            Self::Unavailable => 503,
        }
    }

    /// Generic English text. Never carries identifiers, names or scan detail.
    pub const fn message_en(self) -> &'static str {
        match self {
            Self::InvalidRequest => "The request is not valid.",
            Self::NotFound => "This item was not found.",
            Self::Forbidden => "You do not have permission to do this.",
            Self::ModeMismatch => "This item does not accept uploads of this kind.",
            Self::Conflict => "This upload was already used or completed.",
            Self::StaleHead => "The item changed. Reload it and try again.",
            Self::TooLarge => "The file is too large.",
            Self::UnsupportedType => "This file type is not supported.",
            Self::ValidationFailed => "The file could not be accepted.",
            Self::RateLimited => "Too many requests. Try again shortly.",
            Self::Unavailable => "The service is temporarily unavailable. Try again shortly.",
        }
    }

    /// Generic Arabic text with the same meaning as [`Self::message_en`].
    pub const fn message_ar(self) -> &'static str {
        match self {
            Self::InvalidRequest => "الطلب غير صالح.",
            Self::NotFound => "لم يتم العثور على هذا العنصر.",
            Self::Forbidden => "ليست لديك صلاحية لتنفيذ هذا الإجراء.",
            Self::ModeMismatch => "هذا العنصر لا يقبل رفع ملفات من هذا النوع.",
            Self::Conflict => "سبق استخدام عملية الرفع هذه أو إكمالها.",
            Self::StaleHead => "تغيّر العنصر. أعد تحميله ثم حاول مرة أخرى.",
            Self::TooLarge => "حجم الملف كبير جدًا.",
            Self::UnsupportedType => "نوع الملف غير مدعوم.",
            Self::ValidationFailed => "تعذّر قبول الملف.",
            Self::RateLimited => "طلبات كثيرة جدًا. حاول مرة أخرى بعد قليل.",
            Self::Unavailable => "الخدمة غير متاحة مؤقتًا. حاول مرة أخرى بعد قليل.",
        }
    }
}

coded! {
    /// Rate-limit dimensions. Every applicable one is charged before expensive work.
    LimitDimension {
        LoginStartSource = "login_start_source",
        LoginStartOrg = "login_start_org",
        ChallengeFailureTransaction = "challenge_failure_transaction",
        ChallengeFailureSubject = "challenge_failure_subject",
        RefreshDevice = "refresh_device",
        ApiActor = "api_actor",
        ApiTenant = "api_tenant",
        UploadStartActor = "upload_start_actor",
        UploadBytesActor = "upload_bytes_actor",
        UploadBytesTenant = "upload_bytes_tenant",
    }
}

impl LimitDimension {
    /// Tokens refilled per minute. A bucket starts full and holds one minute of refill.
    pub const fn per_minute(self) -> u64 {
        match self {
            Self::LoginStartSource => 10,
            Self::LoginStartOrg => 60,
            Self::ChallengeFailureTransaction | Self::ChallengeFailureSubject => 5,
            Self::RefreshDevice => 12,
            Self::ApiActor => 300,
            Self::ApiTenant => 3_000,
            Self::UploadStartActor => 10,
            Self::UploadBytesActor => 128 * MIB,
            Self::UploadBytesTenant => 512 * MIB,
        }
    }

    /// Share of the bucket only logout and revocation may spend.
    pub const fn reserved(self) -> u64 {
        match self {
            Self::ApiActor | Self::ApiTenant => self.per_minute() / 10,
            _ => 0,
        }
    }
}

/// Active parse jobs per tenant.
pub const MAX_ACTIVE_JOBS_PER_TENANT: usize = 2;
/// Queued parse jobs per tenant.
pub const MAX_QUEUED_JOBS_PER_TENANT: usize = 32;

coded! {
    /// Allowlisted `outcome` values of `upload.reserve`, `upload.receive`, `upload.scan`,
    /// `upload.promote`, `quota.charge` and `audit.checkpoint`.
    UploadOutcome {
        Reserved = "reserved",
        Quarantined = "quarantined",
        Leased = "leased",
        Clean = "clean",
        Published = "published",
        Rejected = "rejected",
        Retry = "retry",
        Expired = "expired",
        Charged = "charged",
        Throttled = "throttled",
        Anchored = "anchored",
        Frozen = "frozen",
        Denied = "denied",
        Unavailable = "unavailable",
    }
}

coded! {
    /// Allowlisted `reason` values of the upload, quota and audit events. No free text.
    UploadReason {
        None = "none",
        Hidden = "hidden",
        Mode = "mode",
        StaleHead = "stale_head",
        StaleGrant = "stale_grant",
        Length = "length",
        Digest = "digest",
        Type = "type",
        Unsafe = "unsafe",
        Limit = "limit",
        Incomplete = "incomplete",
        Scanner = "scanner",
        Sandbox = "sandbox",
        Lease = "lease",
        Queue = "queue",
        Quota = "quota",
        Store = "store",
        Key = "key",
        Blob = "blob",
        Changed = "changed",
        Retries = "retries",
        Gap = "gap",
        Stale = "stale",
        Signature = "signature",
        Heartbeat = "heartbeat",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clean_uploads_can_be_published() {
        for from in Intake::all() {
            for to in Intake::all() {
                let allowed = from.may_become(*to);
                if from.is_terminal() {
                    assert!(!allowed, "{from:?} is terminal");
                }
                if *to == Intake::Published {
                    assert_eq!(allowed, *from == Intake::Clean);
                }
                if *to == Intake::Clean {
                    assert_eq!(allowed, *from == Intake::Scanning);
                }
                if *to == Intake::Reserved {
                    assert!(!allowed);
                }
            }
        }
        assert!(Intake::Scanning.may_become(Intake::Quarantined));
        assert!(!Intake::Quarantined.may_become(Intake::Clean));
        assert!(!Intake::Receiving.may_become(Intake::Published));
        assert_eq!(Intake::Scanning.public_status(), "processing");
        assert_eq!(
            UploadPublicStatus::from(Intake::Clean).as_str(),
            "processing"
        );
    }

    #[test]
    fn engine_budgets_match_the_pinned_table() {
        let caps: alloc::vec::Vec<(Engine, u64, &str)> = Engine::all()
            .iter()
            .map(|engine| {
                let limits = engine.limits();
                (*engine, limits.input_bytes / MIB, limits.pinned_rev)
            })
            .collect();
        assert_eq!(
            caps,
            [
                (Engine::Wathaeq, 64, "8c2936d"),
                (Engine::Nosos, 32, "c478dc8"),
                (Engine::Jadawel, 64, "12c0e94"),
                (Engine::Shara2e7, 32, "2053a6d"),
                (Engine::Rosoom, 8, "85cd614"),
            ]
        );
        for engine in Engine::all() {
            let budget = engine.budget();
            assert_eq!(budget.rss_bytes, 512 * MIB);
            assert_eq!((budget.cpu_ms, budget.wall_ms), (10_000, 20_000));
            assert_eq!(budget.output_bytes, 32 * MIB);
            assert_eq!(budget.input_bytes, engine.limits().input_bytes);
        }
        assert_eq!(Engine::Nosos.limits().entries, 1_024);
        assert_eq!(Engine::Jadawel.limits().items, 500_000);
        assert_eq!(Engine::Shara2e7.limits().xml_bytes, 6 * MIB);
        assert_eq!(Engine::Rosoom.limits().units, 64);
        assert_eq!(Engine::Wathaeq.limits().units, 1_000);
        assert_eq!(Engine::Wathaeq.limits().render_pixels, 16_000_000);
        assert_eq!(Engine::Shara2e7.limits().points, 16_384);
        assert_eq!(Engine::Jadawel.limits().ratio_floor_bytes, 64 * 1024);
    }

    #[test]
    fn usage_at_a_ceiling_passes_and_one_over_fails() {
        for engine in Engine::all() {
            let limits = engine.limits();
            let budget = engine.budget();
            let at = Usage {
                input_bytes: budget.input_bytes,
                expanded_bytes: budget.expanded_bytes,
                cpu_ms: 10_000,
                wall_ms: 20_000,
                rss_bytes: budget.rss_bytes,
                output_bytes: budget.output_bytes,
                processes: 16,
                scratch_bytes: MAX_JOB_SCRATCH_BYTES,
                entries: limits.entries,
                entry_bytes: limits.entry_bytes,
                ratio: limits.ratio,
                xml_bytes: limits.xml_bytes,
                xml_nodes: limits.xml_nodes,
                depth: limits.depth,
                units: limits.units,
                items: limits.items,
                pixels: limits.pixels,
                render_pixels: limits.render_pixels,
                points: limits.points,
                materialized_bytes: limits.materialized_bytes,
            };
            assert_eq!(engine.exceeded(&at), None, "{engine:?}");
            let over = |mutate: fn(&mut Usage)| {
                let mut usage = at;
                mutate(&mut usage);
                engine.exceeded(&usage)
            };
            assert_eq!(over(|u| u.input_bytes += 1), Some(LimitKind::Input));
            assert_eq!(over(|u| u.expanded_bytes += 1), Some(LimitKind::Expanded));
            assert_eq!(over(|u| u.cpu_ms += 1), Some(LimitKind::Cpu));
            assert_eq!(over(|u| u.wall_ms += 1), Some(LimitKind::Wall));
            assert_eq!(over(|u| u.rss_bytes += 1), Some(LimitKind::Memory));
            assert_eq!(over(|u| u.output_bytes += 1), Some(LimitKind::Output));
            assert_eq!(over(|u| u.processes += 1), Some(LimitKind::Processes));
            assert_eq!(over(|u| u.scratch_bytes += 1), Some(LimitKind::Scratch));
            if limits.entries != UNLIMITED {
                assert_eq!(over(|u| u.entries += 1), Some(LimitKind::Entries));
            }
            if limits.entry_bytes != UNLIMITED {
                assert_eq!(over(|u| u.entry_bytes += 1), Some(LimitKind::EntryBytes));
            }
            if limits.ratio != UNLIMITED {
                assert_eq!(over(|u| u.ratio += 1), Some(LimitKind::Ratio));
            }
            if limits.xml_bytes != UNLIMITED {
                assert_eq!(over(|u| u.xml_bytes += 1), Some(LimitKind::XmlBytes));
            }
            if limits.xml_nodes != UNLIMITED {
                assert_eq!(over(|u| u.xml_nodes += 1), Some(LimitKind::XmlNodes));
            }
            if limits.depth != UNLIMITED {
                assert_eq!(over(|u| u.depth += 1), Some(LimitKind::Depth));
            }
            if limits.units != UNLIMITED {
                assert_eq!(over(|u| u.units += 1), Some(LimitKind::Units));
            }
            if limits.items != UNLIMITED {
                assert_eq!(over(|u| u.items += 1), Some(LimitKind::Items));
            }
            if limits.pixels != UNLIMITED {
                assert_eq!(over(|u| u.pixels += 1), Some(LimitKind::Pixels));
            }
            if limits.render_pixels != UNLIMITED {
                assert_eq!(
                    over(|u| u.render_pixels += 1),
                    Some(LimitKind::RenderPixels)
                );
            }
            if limits.points != UNLIMITED {
                assert_eq!(over(|u| u.points += 1), Some(LimitKind::Points));
            }
            if limits.materialized_bytes != UNLIMITED {
                assert_eq!(
                    over(|u| u.materialized_bytes += 1),
                    Some(LimitKind::Materialized)
                );
            }
        }
    }

    #[test]
    fn errors_and_limits_are_typed_and_bilingual() {
        assert_eq!(UploadErrorCode::TooLarge.http_status(), 413);
        assert_eq!(UploadErrorCode::UnsupportedType.http_status(), 415);
        assert_eq!(UploadErrorCode::ValidationFailed.http_status(), 422);
        assert_eq!(UploadErrorCode::RateLimited.http_status(), 429);
        for code in UploadErrorCode::all() {
            assert!(code.message_en().is_ascii());
            assert!(code
                .message_ar()
                .chars()
                .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c)));
        }
        assert_eq!(LimitDimension::ApiActor.per_minute(), 300);
        assert_eq!(LimitDimension::ApiTenant.per_minute(), 3_000);
        assert_eq!(LimitDimension::ApiActor.reserved(), 30);
        assert_eq!(LimitDimension::UploadBytesTenant.per_minute(), 512 * MIB);
        assert_eq!(LimitDimension::LoginStartSource.reserved(), 0);
        assert!(Verdict::Unavailable.is_retryable() && Verdict::Incomplete.is_retryable());
        assert!(!Verdict::Unsafe.is_retryable() && !Verdict::LimitExceeded.is_retryable());
        assert!(!Verdict::Complete.is_retryable());
    }
}

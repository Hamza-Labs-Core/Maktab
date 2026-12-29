//! Sandbox policy, engine signatures and the verdict of one validation job.
//!
//! Every job runs an offline malware scanner and the engine's full validation in a
//! disposable, unprivileged, network-free sandbox with a read-only runtime, restricted
//! system calls and cgroup memory, CPU and process ceilings. The whole job is killed on
//! any violation. The scanner and the sandbox are injected through [`Scanner`] and
//! [`Sandbox`]; both must run in the object's home region, so no file is ever sent to a
//! foreign scanner. Their text output, child stderr and dumps are dropped: only the typed
//! result and the measured [`Usage`] come back.
//!
//! The verdict applies the service budget and the pinned engine limits together. Only a
//! complete scan and a complete validation inside every limit is clean. Truncation,
//! omitted pages, partial rendering, a crashed child and an incomplete scan are never
//! clean.

use maktab_protocol::upload::{
    Budget, Engine, UploadReason, Usage, Verdict, MAX_JOB_PROCESSES, MAX_JOB_SCRATCH_BYTES,
};
use maktab_protocol::HomeRegion;

/// Version of the validation profile recorded with every job.
pub const PROFILE_VER: u32 = 1;

/// What one sandboxed job may do. Everything not listed is denied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SandboxPolicy {
    pub engine: Engine,
    pub budget: Budget,
    pub max_processes: u32,
    pub scratch_bytes: u64,
    pub network: bool,
    pub credentials: bool,
    pub inherited_sockets: bool,
    pub writable_persistent_mounts: bool,
    pub privilege_changes: bool,
    pub shell: bool,
    pub read_only_runtime: bool,
    pub restricted_syscalls: bool,
    /// No formula evaluation, script execution or remote fetch inside the engine.
    pub active_content: bool,
}

impl SandboxPolicy {
    /// The only policy validation jobs run under.
    pub const fn for_engine(engine: Engine) -> Self {
        Self {
            engine,
            budget: engine.budget(),
            max_processes: MAX_JOB_PROCESSES,
            scratch_bytes: MAX_JOB_SCRATCH_BYTES,
            network: false,
            credentials: false,
            inherited_sockets: false,
            writable_persistent_mounts: false,
            privilege_changes: false,
            shell: false,
            read_only_runtime: true,
            restricted_syscalls: true,
            active_content: false,
        }
    }

    /// Whether the policy grants nothing beyond bounded local computation.
    pub const fn is_isolated(&self) -> bool {
        !self.network
            && !self.credentials
            && !self.inherited_sockets
            && !self.writable_persistent_mounts
            && !self.privilege_changes
            && !self.shell
            && !self.active_content
            && self.read_only_runtime
            && self.restricted_syscalls
    }
}

/// Result of the offline malware scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanResult {
    Clean,
    Infected,
    /// The scan stopped before covering the whole input.
    Incomplete,
    /// The scanner could not run.
    Unavailable,
}

/// How the sandboxed engine validation ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SandboxExit {
    /// Every page, sheet, slide and part was inspected.
    Completed,
    /// Active content, external references, unsafe paths or another refused structure.
    Unsafe,
    /// The supervisor killed the job on a resource or policy violation.
    Killed,
    /// The child exited unexpectedly.
    Crashed,
    /// Partial result: truncated input, omitted pages or lazy content left uninspected.
    Truncated,
    /// The sandbox could not start.
    Unavailable,
}

/// Typed result of one sandboxed validation. Nothing textual crosses this boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SandboxReport {
    pub exit: SandboxExit,
    pub usage: Usage,
}

/// Offline regional malware scanner.
pub trait Scanner: Send + Sync {
    fn region(&self) -> HomeRegion;
    fn scan(&self, bytes: &[u8]) -> ScanResult;
}

/// Disposable sandbox running one engine's validation.
pub trait Sandbox: Send + Sync {
    fn region(&self) -> HomeRegion;
    fn validate(&self, policy: &SandboxPolicy, bytes: &[u8]) -> SandboxReport;
}

const ZIP_LOCAL_FILE: &[u8] = b"PK\x03\x04";
const PDF_HEADER: &[u8] = b"%PDF-";

fn is_xml_diagram(bytes: &[u8]) -> bool {
    let rest = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    // A document type declaration is never accepted.
    (rest.starts_with(b"<mxfile")
        || rest.starts_with(b"<mxGraphModel")
        || rest.starts_with(b"<svg ")
        || rest.starts_with(b"<office:document")
        || rest.starts_with(b"<?xml"))
        && !bytes.windows(9).any(|window| window == b"<!DOCTYPE")
}

/// Whether `bytes` start with the allowlisted container signature of `engine`. The type
/// is never inferred from a file name or a client media type, and an ambiguous format is
/// refused.
pub fn accepts_signature(engine: Engine, bytes: &[u8]) -> bool {
    let zip = bytes.starts_with(ZIP_LOCAL_FILE);
    let pdf = bytes.starts_with(PDF_HEADER);
    if let Some(format) = maktab_protocol::web::odf_format(bytes) {
        use maktab_protocol::web::WebEngine;
        return matches!(
            (engine, format.engine()),
            (Engine::Nosos, WebEngine::Nosos)
                | (Engine::Jadawel, WebEngine::Jadawel)
                | (Engine::Shara2e7, WebEngine::Shara2e7)
                | (Engine::Rosoom, WebEngine::Rosoom)
        );
    }
    let plain = || {
        !pdf && !zip
            && !bytes.is_empty()
            && !bytes.starts_with(b"#!")
            && !bytes.starts_with(b"MZ")
            && !bytes.trim_ascii_start().starts_with(b"<")
            && !bytes.contains(&0)
            && std::str::from_utf8(bytes).is_ok()
    };
    match engine {
        Engine::Wathaeq => pdf,
        Engine::Nosos => zip || plain(),
        Engine::Jadawel => {
            zip || (plain() && bytes.iter().any(|b| matches!(*b, b',' | b';' | b'\t')))
        }
        Engine::Shara2e7 => zip,
        Engine::Rosoom => zip || (!pdf && is_xml_diagram(bytes)),
    }
}

/// Verdict of one job. `input_bytes` is the authenticated length measured by the
/// supervisor; it replaces whatever the child reported.
pub fn judge(
    engine: Engine,
    input_bytes: u64,
    scan: ScanResult,
    report: Option<&SandboxReport>,
) -> (Verdict, UploadReason) {
    match scan {
        ScanResult::Infected => return (Verdict::Unsafe, UploadReason::Unsafe),
        ScanResult::Incomplete => return (Verdict::Incomplete, UploadReason::Incomplete),
        ScanResult::Unavailable => return (Verdict::Unavailable, UploadReason::Scanner),
        ScanResult::Clean => {}
    }
    let Some(report) = report else {
        return (Verdict::Unavailable, UploadReason::Sandbox);
    };
    let usage = Usage {
        input_bytes,
        ..report.usage
    };
    // A measured violation wins over whatever the child claims about itself.
    if engine.exceeded(&usage).is_some() {
        return (Verdict::LimitExceeded, UploadReason::Limit);
    }
    match report.exit {
        SandboxExit::Completed => (Verdict::Complete, UploadReason::None),
        SandboxExit::Unsafe => (Verdict::Unsafe, UploadReason::Unsafe),
        SandboxExit::Killed => (Verdict::LimitExceeded, UploadReason::Limit),
        SandboxExit::Crashed => (Verdict::Incomplete, UploadReason::Sandbox),
        SandboxExit::Truncated => (Verdict::Incomplete, UploadReason::Incomplete),
        SandboxExit::Unavailable => (Verdict::Unavailable, UploadReason::Sandbox),
    }
}

#[test]
fn open_container_signatures() {
    assert!(accepts_signature(Engine::Jadawel, b"x\ty\n1\t2"));
    assert!(accepts_signature(Engine::Nosos, b"# Heading\n"));
    assert!(accepts_signature(
        Engine::Rosoom,
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
    ));
    assert!(!accepts_signature(Engine::Nosos, b"#!/bin/sh\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sandbox_policy_denies_everything_but_bounded_computation() {
        for engine in Engine::all() {
            let policy = SandboxPolicy::for_engine(*engine);
            assert!(policy.is_isolated());
            assert_eq!(policy.max_processes, 16);
            assert_eq!(policy.scratch_bytes, 64 * 1024 * 1024);
            assert_eq!(policy.budget, engine.budget());
            let loosenings: [fn(&mut SandboxPolicy); 9] = [
                |policy| policy.network = true,
                |policy| policy.credentials = true,
                |policy| policy.inherited_sockets = true,
                |policy| policy.writable_persistent_mounts = true,
                |policy| policy.privilege_changes = true,
                |policy| policy.shell = true,
                |policy| policy.active_content = true,
                |policy| policy.read_only_runtime = false,
                |policy| policy.restricted_syscalls = false,
            ];
            for loosen in loosenings {
                let mut loose = policy;
                loosen(&mut loose);
                assert!(!loose.is_isolated());
            }
        }
    }

    #[test]
    fn signatures_are_allowlisted_per_engine() {
        let pdf = b"%PDF-1.7\n".as_slice();
        let zip = b"PK\x03\x04rest".as_slice();
        let drawio = b"  <mxfile host=\"x\"></mxfile>".as_slice();
        let xml = b"\xef\xbb\xbf<?xml version=\"1.0\"?><mxfile/>".as_slice();
        let dtd = b"<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY a \"b\">]><mxfile/>".as_slice();
        assert!(accepts_signature(Engine::Wathaeq, pdf));
        assert!(!accepts_signature(Engine::Wathaeq, zip));
        for engine in [Engine::Nosos, Engine::Jadawel, Engine::Shara2e7] {
            assert!(accepts_signature(engine, zip));
            assert!(!accepts_signature(engine, pdf));
            assert!(!accepts_signature(engine, drawio));
        }
        assert!(accepts_signature(Engine::Rosoom, zip));
        assert!(accepts_signature(Engine::Rosoom, drawio));
        assert!(accepts_signature(Engine::Rosoom, xml));
        assert!(!accepts_signature(Engine::Rosoom, dtd));
        assert!(!accepts_signature(Engine::Rosoom, pdf));
        for engine in Engine::all() {
            assert!(!accepts_signature(*engine, b""));
            assert!(!accepts_signature(*engine, b"MZ\x90\x00"));
            assert!(!accepts_signature(*engine, b"#!/bin/sh\n"));
        }
    }

    #[test]
    fn only_a_complete_scan_and_validation_inside_every_limit_is_clean() {
        let engine = Engine::Nosos;
        let ok = SandboxReport {
            exit: SandboxExit::Completed,
            usage: Usage::default(),
        };
        let verdict = |scan, report: Option<&SandboxReport>| judge(engine, 1_000, scan, report).0;
        assert_eq!(verdict(ScanResult::Clean, Some(&ok)), Verdict::Complete);
        assert_eq!(verdict(ScanResult::Infected, Some(&ok)), Verdict::Unsafe);
        assert_eq!(
            verdict(ScanResult::Incomplete, Some(&ok)),
            Verdict::Incomplete
        );
        assert_eq!(
            verdict(ScanResult::Unavailable, Some(&ok)),
            Verdict::Unavailable
        );
        assert_eq!(verdict(ScanResult::Clean, None), Verdict::Unavailable);
        for (exit, expected) in [
            (SandboxExit::Unsafe, Verdict::Unsafe),
            (SandboxExit::Killed, Verdict::LimitExceeded),
            (SandboxExit::Crashed, Verdict::Incomplete),
            (SandboxExit::Truncated, Verdict::Incomplete),
            (SandboxExit::Unavailable, Verdict::Unavailable),
        ] {
            let report = SandboxReport { exit, ..ok };
            assert_eq!(verdict(ScanResult::Clean, Some(&report)), expected);
        }
        // A child that claims success while over a limit is still over the limit.
        let over = SandboxReport {
            usage: Usage {
                entries: engine.limits().entries + 1,
                ..Usage::default()
            },
            ..ok
        };
        assert_eq!(
            judge(engine, 1_000, ScanResult::Clean, Some(&over)),
            (Verdict::LimitExceeded, UploadReason::Limit)
        );
        // The supervisor's own byte count replaces the child's.
        assert_eq!(
            judge(
                engine,
                engine.limits().input_bytes + 1,
                ScanResult::Clean,
                Some(&ok)
            )
            .0,
            Verdict::LimitExceeded
        );
    }
}

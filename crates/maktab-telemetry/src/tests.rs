use super::*;

#[test]
fn secrets_are_redacted_in_every_output_format() {
    for raw in ["", "secret", "سري\n\"🚫"] {
        let secret = SecretString::new(raw);
        assert_eq!(secret.expose_secret(), raw);
        assert_eq!(format!("{secret}"), "[REDACTED]");
        assert_eq!(format!("{secret:#?}"), "[REDACTED]");
        assert_eq!(serde_json::to_string(&secret).unwrap(), r#""[REDACTED]""#);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn startup_reports_the_failed_service_without_logging_the_url() {
        let dir = tempfile::tempdir().unwrap();
        let subscriber = subscriber(TelemetryConfig {
            log_dir: dir.path().into(),
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            let result = maktab_protocol::RegionConfig::new(
                HomeRegion::MeKsa,
                "https://me.maktab.hamzalabs.dev/storage".into(),
                "https://sensitive.example?capability=SECRET".into(),
                "https://me.maktab.hamzalabs.dev/telemetry".into(),
            );
            assert!(result.is_err());
        });
        let entry = fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains("sensitive.example"));
        assert!(!output.contains("SECRET"));
        let log: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(log["event"], "region.residency_rejected");
        assert_eq!(log["service"], "backup");
        assert_eq!(log["region"], "me-ksa");
        assert!(log["timestamp_ms"].is_u64());
    }

    #[test]
    fn rejects_unwritable_log_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"existing").unwrap();
        assert!(subscriber(TelemetryConfig {
            log_dir: file.clone()
        })
        .is_err());
        assert_eq!(fs::read(file).unwrap(), b"existing");
    }

    #[test]
    fn daily_json_preserves_request_scope_without_recording_private_fields() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("logs");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        let context = RequestContext {
            request_id: RequestId(Uuid::from_u128(1)),
            region: HomeRegion::MeKsa,
            tenant_id: TenantId(Uuid::from_u128(2)),
            workspace_id: WorkspaceId(Uuid::from_u128(3)),
            doc_id: DocumentId(Uuid::from_u128(4)),
            actor_id: ActorId(Uuid::from_u128(5)),
            op_id: OperationId(Uuid::from_u128(6)),
        };
        tracing::subscriber::with_default(subscriber, || {
            let raw = "NEVER_LOG_THIS";
            let secret = SecretString::new(raw);
            let _request = context.span().entered();
            let _child = tracing::info_span!("open", password = raw, cookie = raw, tenant_id = raw)
                .entered();
            tracing::warn!(name: "document.open", { token = raw, otp = 123456, share_capability = raw,
                vault_key = ?secret, plaintext = raw, other = %raw, actor_id = raw }, "private {raw}");
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let filename = entry.file_name().into_string().unwrap();
        assert!(filename.starts_with("maktab."));
        assert_eq!(filename.len(), "maktab.YYYY-MM-DD.json".len());
        assert!(filename.ends_with(".json"));
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains("NEVER_LOG_THIS"));
        assert!(!output.contains("otp"));
        assert!(!output.contains("private"));
        let log: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(log["level"], "WARN");
        assert_eq!(log["event"], "document.open");
        assert_eq!(log["region"], "me-ksa");
        for (index, key) in [
            "request_id",
            "tenant_id",
            "workspace_id",
            "doc_id",
            "actor_id",
            "op_id",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(log[key], Uuid::from_u128(index as u128 + 1).to_string());
        }
    }

    #[test]
    fn nearest_request_span_wins_over_outer_and_inner_spans() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("nested");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        let outer = RequestContext {
            request_id: RequestId(Uuid::from_u128(101)),
            region: HomeRegion::Eu,
            tenant_id: TenantId(Uuid::from_u128(102)),
            workspace_id: WorkspaceId(Uuid::from_u128(103)),
            doc_id: DocumentId(Uuid::from_u128(104)),
            actor_id: ActorId(Uuid::from_u128(105)),
            op_id: OperationId(Uuid::from_u128(106)),
        };
        let inner = RequestContext {
            request_id: RequestId(Uuid::from_u128(1)),
            region: HomeRegion::MeKsa,
            tenant_id: TenantId(Uuid::from_u128(2)),
            workspace_id: WorkspaceId(Uuid::from_u128(3)),
            doc_id: DocumentId(Uuid::from_u128(4)),
            actor_id: ActorId(Uuid::from_u128(5)),
            op_id: OperationId(Uuid::from_u128(6)),
        };
        tracing::subscriber::with_default(subscriber, || {
            let _outer_req = outer.span().entered();
            let _outer_misc = tracing::info_span!("outer.misc", region = "eu").entered();
            let _inner_req = inner.span().entered();
            let _child =
                tracing::info_span!("child.op", region = "us", actor_id = 999u128).entered();
            tracing::info!(
                name: "document.save",
                region = "ae",
                service = "storage",
                "saved"
            );
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        let log: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(log["event"], "document.save");
        assert_eq!(log["region"], "me-ksa");
        assert_eq!(log["service"], "storage");
        assert_eq!(log["request_id"], Uuid::from_u128(1).to_string());
        assert_eq!(log["tenant_id"], Uuid::from_u128(2).to_string());
        assert_eq!(log["actor_id"], Uuid::from_u128(5).to_string());
    }

    #[test]
    fn local_web_context_emits_only_ephemeral_ids_and_allowlisted_web_enums() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("web");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        let ctx = LocalWebContext {
            request_id: RequestId(Uuid::from_u128(42)),
            op_id: OperationId(Uuid::from_u128(99)),
        };
        tracing::subscriber::with_default(subscriber, || {
            let _guard = ctx.span().entered();
            tracing::info!(
                name: "file.pick",
                engine = "nosos",
                locale = "ar",
                picker_mode = "fsa",
                size_bucket = "le_64k",
                outcome = "ok",
                filename = "SECRET_FILENAME_تَقْرِير.docx",
                browser_error = "DOMException: SECRET_PATH",
                navigation_url = "https://me.maktab.hamzalabs.dev/?leak=1",
                "picked local file"
            );
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        for sentinel in [
            "SECRET_FILENAME",
            "تَقْرِير",
            "SECRET_PATH",
            "DOMException",
            "leak=1",
            "picked local file",
        ] {
            assert!(!output.contains(sentinel), "leaked sentinel: {sentinel}");
        }
        let log: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(log["event"], "file.pick");
        assert_eq!(log["request_id"], Uuid::from_u128(42).to_string());
        assert_eq!(log["op_id"], Uuid::from_u128(99).to_string());
        assert_eq!(log["engine"], "nosos");
        assert_eq!(log["locale"], "ar");
        assert_eq!(log["picker_mode"], "fsa");
        assert_eq!(log["size_bucket"], "le_64k");
        assert_eq!(log["outcome"], "ok");
        for absent in ["region", "tenant_id", "workspace_id", "doc_id", "actor_id"] {
            assert!(log.get(absent).is_none(), "{absent} should be absent");
        }
    }

    #[test]
    fn the_manifest_digest_is_kept_only_on_pack_verification_events() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("packs");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        let digest = "ab".repeat(32);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                name: "pack.verify",
                pack_id = "base",
                source = "network",
                manifest_sha256 = digest.as_str(),
                outcome = "ok",
                "pack verified"
            );
            // The same 64 hex digits on another event could be a document digest.
            tracing::info!(
                name: "render.frame",
                manifest_sha256 = digest.as_str(),
                outcome = "ok",
                "frame"
            );
            tracing::info!(
                name: "pack.verify",
                pack_id = "base",
                manifest_sha256 = "not-a-digest",
                "pack verified"
            );
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["manifest_sha256"], digest);
        assert_eq!(lines[0]["pack_id"], "base");
        assert_eq!(lines[1]["event"], "render.frame");
        assert!(lines[1].get("manifest_sha256").is_none());
        assert!(lines[2].get("manifest_sha256").is_none());
    }

    #[test]
    fn auth_events_keep_allowlisted_codes_and_drop_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("auth");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                name: "auth.callback",
                outcome = "rejected",
                reason = "invalid_claims",
                environment = "qa",
                region = "eu",
                duration_ms = 12u64,
                attempts = 2u64,
                code = "CANARY_CODE",
                id_token = "eyJCANARY.eyJCANARY.CANARY",
                cookie = "__Host-maktab_session=CANARY",
                authorization = "Basic CANARY",
                email = "canary@example.com",
                upstream = "CANARY_UPSTREAM",
                "callback rejected for CANARY"
            );
            tracing::info!(
                name: "session.end",
                outcome = "CANARY_OUTCOME",
                reason = "CANARY_REASON",
                upstream = "failed",
                otp = 123_456u64
            );
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains("CANARY"), "{output}");
        assert!(!output.contains("canary@example.com"));
        assert!(!output.contains("\"otp\""));
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "auth.callback");
        assert_eq!(lines[0]["outcome"], "rejected");
        assert_eq!(lines[0]["reason"], "invalid_claims");
        assert_eq!(lines[0]["environment"], "qa");
        assert_eq!(lines[0]["region"], "eu");
        assert_eq!(lines[0]["duration_ms"], 12);
        assert_eq!(lines[0]["attempts"], 2);
        assert!(lines[0].get("upstream").is_none());
        assert_eq!(lines[1]["event"], "session.end");
        assert_eq!(lines[1]["upstream"], "failed");
        for absent in ["outcome", "reason", "otp"] {
            assert!(lines[1].get(absent).is_none(), "{absent} should be absent");
        }
    }

    #[test]
    fn drive_gateway_fields_are_gated_by_event_name_and_drop_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("drive-gw");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        let decision_id = Uuid::from_u128(0xdead_beef);
        tracing::subscriber::with_default(subscriber, || {
            // Allowed on `drive.blob_authorize`, dropping secret fields.
            tracing::info!(
                name: "drive.blob_authorize",
                decision_id = decision_id.as_u128(),
                region = "eu",
                outcome = "allowed",
                reason = "allowed",
                method = "get",
                representation = "ciphertext_chunk",
                generation = 2u64,
                epoch = 1u64,
                chunks = 1u64,
                bytes = 4096u64,
                grant_token = "SECRET_GRANT",
                storage_key = "SECRET_KEY",
                "authorized"
            );
            // Non-gateway event must NOT record gateway-only fields.
            tracing::info!(
                name: "document.open",
                decision_id = decision_id.as_u128(),
                method = "get",
                representation = "ciphertext_chunk",
                generation = 2u64,
                epoch = 1u64,
                chunks = 1u64,
                bytes = 4096u64,
            );
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains("SECRET_GRANT"));
        assert!(!output.contains("SECRET_KEY"));
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "drive.blob_authorize");
        assert_eq!(lines[0]["decision_id"], decision_id.to_string());
        assert_eq!(lines[0]["method"], "get");
        assert_eq!(lines[0]["representation"], "ciphertext_chunk");
        assert_eq!(lines[0]["generation"], 2);
        assert_eq!(lines[0]["epoch"], 1);
        assert_eq!(lines[0]["chunks"], 1);
        assert_eq!(lines[0]["bytes"], 4096);
        assert_eq!(lines[1]["event"], "document.open");
        for absent in [
            "decision_id",
            "method",
            "representation",
            "epoch",
            "chunks",
            "bytes",
        ] {
            assert!(lines[1].get(absent).is_none(), "{absent} should be gated");
        }
    }

    #[test]
    fn drops_unnamed_dependency_events_and_source_paths() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("unnamed");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                detail = "internal_dependency_message",
                "unnamed upstream event"
            );
            tracing::info!(
                name: "wathaeq.security_scan",
                target: "wathaeq_core::security",
                "engine internal event"
            );
            tracing::info!(name: "pdf.open", engine = "wathaeq", outcome = "ok", "named");
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains(".rs:"), "{output}");
        assert!(!output.contains("internal_dependency_message"), "{output}");
        assert!(!output.contains("wathaeq.security_scan"), "{output}");
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["event"], "pdf.open");
    }

    /// Everything the two subscribers have to agree about: spans in and beside each other, an
    /// event that names its span or that is in none, places that are used again, and what
    /// is not for the log.
    fn events_of_all_kinds() {
        let request = |id: u128| LocalWebContext {
            request_id: RequestId(Uuid::from_u128(id)),
            op_id: OperationId(Uuid::from_u128(id + 100)),
        };
        tracing::info!(name: "shell.mount", locale = "ar", outcome = "ok", "outside");
        for id in 1..4 {
            let outer = request(id).span();
            let again = outer.clone();
            let _outer = outer.entered();
            let _twice = again.enter();
            let beside = tracing::info_span!("open", engine = "rosoom", attempts = 7u64);
            tracing::info!(name: "worker.start", generation = 1u64, "in the request");
            {
                let _inner = request(id + 10).span().entered();
                let _engine =
                    tracing::info_span!(target: "rosoom_core::edit", "edit", engine = "rosoom")
                        .entered();
                tracing::warn!(name: "file.save", outcome = "cancelled", op_id = 5u128, "nested");
                tracing::info!(name: "scene.commit", parent: &beside, outcome = "ok");
                tracing::info!(name: "pdf.tile", parent: None::<tracing::span::Id>, outcome = "evicted");
            }
            // The span lives on in the one inside it.
            let inside = tracing::info_span!(parent: &beside, "inside", locale = "en");
            drop(beside);
            tracing::error!(name: "present.state", parent: &inside, outcome = "rejected");
            tracing::info!(name: "render.frame", target: "resvg::render", outcome = "ok");
            tracing::info!(outcome = "ok", "no name");
            tracing::info!(name: "ws.negotiate", outcome = "imported", reason = "none");
        }
        tracing::info!(name: "locale.change", locale = "SECRET", outcome = "ok", "after all");
    }

    #[test]
    fn a_page_logs_the_same_lines_as_a_file() {
        let read = |lines: Vec<String>| -> Vec<serde_json::Value> {
            let mut out = Vec::new();
            for line in lines {
                let mut line: serde_json::Value = serde_json::from_str(&line).unwrap();
                let at = line.as_object_mut().unwrap().remove("timestamp_ms");
                assert!(at.is_some_and(|at| at.is_u64()));
                out.push(line);
            }
            out
        };
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("both");
        let file = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        tracing::subscriber::with_default(file, events_of_all_kinds);
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        let file = read(output.lines().map(str::to_owned).collect());

        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let lines = told.clone();
        let page = page::PageSubscriber::new(move |line: &str| {
            lines.lock().unwrap().push(line.to_owned());
        });
        tracing::subscriber::with_default(page, events_of_all_kinds);
        let page = read(std::mem::take(&mut *told.lock().unwrap()));

        assert_eq!(page, file);
        assert_eq!(page.len(), 2 + 3 * 6);
        // They are not only alike, but right.
        let id = |id: u128| Uuid::from_u128(id).to_string();
        assert_eq!(page[2]["event"], "file.save");
        assert_eq!(page[2]["request_id"], id(11));
        assert_eq!(page[2]["op_id"], id(111));
        assert!(page[2].get("engine").is_none());
        assert_eq!(page[3]["request_id"], id(1));
        assert_eq!(page[3]["engine"], "rosoom");
        assert_eq!(page[3]["attempts"], 7);
        assert!(page[4].get("request_id").is_none());
        assert_eq!(page[5]["locale"], "en");
        assert_eq!(page[5]["request_id"], id(1));
        assert_eq!(page[6]["reason"], "none");
        let last = page.last().unwrap();
        assert!(last.get("request_id").is_none() && last.get("locale").is_none());
    }

    #[test]
    fn agent_events_keep_ids_and_codes_only() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("agents");
        let subscriber = subscriber(TelemetryConfig {
            log_dir: log_dir.clone(),
        })
        .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(name: "agent.mcp.call", agent_id = 7u128, doc_id = 8u128,
                tool = "apply_change", engine = "nosos", outcome = "revision_conflict",
                duration_ms = 3u64, "agent request");
            tracing::info!(name: "outside.file.merge", doc_id = 8u128, outcome = "mostly_removed",
                kept = 2u64);
            // A name, a key and words in place of a code, and agent codes on another event.
            tracing::info!(name: "agent.rest.call", tool = "SECRET", outcome = "mka_SECRET",
                agent_id = "SECRET", title = "SECRET");
            tracing::info!(name: "document.open", agent_id = 7u128, tool = "apply_change",
                outcome = "revision_conflict", kept = 2u64);
        });
        let entry = fs::read_dir(log_dir).unwrap().next().unwrap().unwrap();
        let output = fs::read_to_string(entry.path()).unwrap();
        assert!(!output.contains("SECRET"));
        let lines: Vec<serde_json::Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["agent_id"], Uuid::from_u128(7).to_string());
        assert_eq!(lines[0]["doc_id"], Uuid::from_u128(8).to_string());
        assert_eq!(lines[0]["tool"], "apply_change");
        assert_eq!(lines[0]["engine"], "nosos");
        assert_eq!(lines[0]["outcome"], "revision_conflict");
        assert_eq!(lines[0]["duration_ms"], 3);
        assert_eq!(lines[1]["outcome"], "mostly_removed");
        assert_eq!(lines[1]["kept"], 2);
        for line in &lines[2..] {
            for field in ["agent_id", "tool", "outcome", "title", "kept"] {
                assert!(line.get(field).is_none(), "{line}");
            }
        }
    }

    #[test]
    fn grid_event_keeps_scalar_types_key_order_and_redaction() {
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let lines = told.clone();
        let page = page::PageSubscriber::new(move |line: &str| {
            lines.lock().unwrap().push(line.to_owned());
        });
        tracing::subscriber::with_default(page, || {
            let _span = tracing::info_span!("open", engine = "none", dedup = false).entered();
            tracing::warn!(
                name: "grid.open",
                engine = "jadawel",
                cell_count = u64::MAX,
                code = "table_header",
                formula = "SECRET",
                "private message"
            );
        });
        let lines = told.lock().unwrap();
        assert_eq!(lines.len(), 1);
        let line: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        let time = line["timestamp_ms"].as_u64().unwrap();
        // Compare bytes with the previous JSON object encoding. A duplicate
        // key from the enclosing span would be invisible after parsing.
        let expected = serde_json::json!({
            "cell_count": u64::MAX,
            "code": "table_header",
            "dedup": false,
            "engine": "jadawel",
            "event": "grid.open",
            "level": "WARN",
            "timestamp_ms": time,
        });
        assert_eq!(lines[0], expected.to_string());
    }

    /// What the page and the workers send is all there without the codes of servers, and those
    /// are not.
    #[test]
    fn a_page_keeps_its_own_codes_without_those_of_servers() {
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let lines = told.clone();
        let page = page::PageSubscriber::new(move |line: &str| {
            lines.lock().unwrap().push(line.to_owned());
        });
        let mut wanted: Vec<Vec<(&str, &str)>> = Vec::new();
        macro_rules! sends {
            ($event:literal: $($field:ident = $value:literal),+) => {
                tracing::info!(name: $event, $($field = $value),+);
                wanted.push(vec![("event", $event), $((stringify!($field), $value)),+]);
            };
        }
        tracing::subscriber::with_default(page, || {
            sends!("file.pick": outcome = "cancelled", picker_mode = "input", size_bucket = "le_1m");
            sends!("file.save": outcome = "written", engine = "nosos");
            sends!("file.save": outcome = "download_offered");
            sends!("file.save": outcome = "redirected_to_copy");
            sends!("session.recover": outcome = "restarted");
            sends!("session.recover": outcome = "recovered");
            sends!("session.recover": outcome = "quarantined");
            sends!("locale.change": outcome = "ok", locale = "en");
            sends!("worker.trap": outcome = "stopped", fault = "watchdog", code = "timed_out");
            sends!("worker.replay": outcome = "diverged");
            sends!("pack.verify": outcome = "failed", pack_id = "base", source = "cache");
            sends!("ime.commit": outcome = "ok", op_kind = "replace", direction = "rtl");
            sends!("ime.conflict": outcome = "failed", code = "conflict");
            sends!("pdf.tile": outcome = "evicted");
            sends!("pdf.open": outcome = "denied", engine = "wathaeq");
            sends!("present.state": outcome = "rejected", present_state = "live");
            sends!("ws.negotiate": outcome = "imported", reason = "none");
            tracing::info!(name: "auth.callback", outcome = "rate_limited", reason = "step_up");
            tracing::info!(name: "acl.resolve", decision = "allowed", epoch = 3u64);
        });
        let told: Vec<serde_json::Value> = told
            .lock()
            .unwrap()
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(told.len(), wanted.len() + 2);
        for (line, wanted) in told.iter().zip(&wanted) {
            for (field, value) in wanted {
                assert_eq!(line[*field], *value, "{line}");
            }
        }
        for (line, event) in told[wanted.len()..]
            .iter()
            .zip(["auth.callback", "acl.resolve"])
        {
            assert_eq!(line["event"], event);
            for field in ["outcome", "reason", "decision", "epoch"] {
                assert!(line.get(field).is_none(), "{line}");
            }
        }
    }
}

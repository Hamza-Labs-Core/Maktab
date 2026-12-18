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
}

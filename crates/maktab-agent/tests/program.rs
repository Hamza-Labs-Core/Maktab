//! MCP over standard input and output, the command line and the log file (`S09-08`).
#![cfg(not(target_arch = "wasm32"))]
mod support;

use maktab_agent::{
    mcp,
    workspace::{LocalGrant, Workspace},
};
use maktab_protocol::{
    agents::{AgentGrantMode, AgentTool, FORBIDDEN_AGENT_TOOLS},
    AppType,
};
use serde_json::{from_str, json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use support::seed;

fn talk(workspace: &Workspace, lines: &str) -> Vec<Value> {
    let mut output = Vec::new();
    mcp::serve(workspace, &mut lines.as_bytes(), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    output.lines().map(|line| from_str(line).unwrap()).collect()
}

fn call(id: u32, tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments, "_meta": { "progressToken": 1 } }
    })
}

/// The JSON in the text of a tool result.
fn result(answer: &Value) -> Value {
    let content = &answer["result"]["content"][0];
    assert_eq!(content["type"], "text");
    from_str(content["text"].as_str().unwrap()).unwrap()
}

fn editor(folder: &Path) -> Workspace {
    let mut grant = LocalGrant::new("Tester").unwrap();
    grant.mode = AgentGrantMode::Edit;
    grant.allow_create = true;
    Workspace::open(folder, grant).unwrap()
}

#[test]
fn an_mcp_client_can_connect_and_work() {
    let folder = tempfile::tempdir().unwrap();
    let workspace = editor(folder.path());
    let hello = json!({
        "jsonrpc": "2.0", "id": "a", "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" }
        }
    });
    let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let ping = json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" });
    let tools = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" });
    let create = json!({ "title": "Notes", "seed": seed(AppType::Nosos) });
    let create = call(4, "create_document", &create);
    let answers = talk(
        &workspace,
        &format!("{hello}\n{ready}\n\n{ping}\r\n{tools}\n{create}\n"),
    );
    // The notification and the empty line have no answer.
    assert_eq!(answers.len(), 4);
    assert_eq!(answers[0]["id"], "a");
    assert_eq!(answers[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "maktab-agent");
    assert_eq!(answers[1]["result"], json!({}));

    let tools = answers[2]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let all: Vec<&str> = AgentTool::ALL.iter().map(|tool| tool.as_str()).collect();
    assert_eq!(names, all);
    assert!(FORBIDDEN_AGENT_TOOLS.iter().all(|no| !names.contains(no)));
    assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));

    assert_eq!(answers[3]["result"]["isError"], false);
    let made = result(&answers[3]);
    assert!(folder.path().join("Notes.docx").is_file());

    // Arguments may be left out where a tool needs none.
    let list = json!({
        "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "list_documents" }
    });
    let read = json!({
        "document_id": made["document_id"],
        "part": { "kind": "blocks", "start_block": 0, "end_block": 9 }
    });
    let batch = json!([list, ready, call(6, "read_part", &read)]);
    let answers = talk(&workspace, &format!("{batch}\n"));
    assert_eq!(answers.len(), 1);
    let answers = answers[0].as_array().unwrap();
    assert_eq!(answers.len(), 2);
    assert_eq!(result(&answers[0])["data"][0]["title"], "Notes.docx");
    let part = result(&answers[1]);
    assert_eq!(part["untrusted_document_content"], true);
    assert_eq!(part["data"][2]["text"], "Revenue grew by 12 percent.");
}

#[test]
fn an_older_client_gets_its_version() {
    let folder = tempfile::tempdir().unwrap();
    let workspace = editor(folder.path());
    for (asked, given) in [
        (json!("2024-11-05"), "2024-11-05"),
        (json!("1999-01-01"), "2025-03-26"),
        (Value::Null, "2025-03-26"),
    ] {
        let hello = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": asked }
        });
        let answers = talk(&workspace, &hello.to_string());
        assert_eq!(answers[0]["result"]["protocolVersion"], given);
    }
}

#[test]
fn bad_messages_get_an_error_and_the_server_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    let workspace = editor(folder.path());
    let long: Vec<Value> = (0..21)
        .map(|id| json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }))
        .collect();
    for (message, code) in [
        ("{ not json".to_owned(), -32_700),
        ("[]".to_owned(), -32_600),
        ("7".to_owned(), -32_600),
        (json!({ "id": 1, "method": "ping" }).to_string(), -32_600),
        (json!(long).to_string(), -32_600),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }).to_string(),
            -32_601,
        ),
    ] {
        let ping = json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" });
        let answers = talk(&workspace, &format!("{message}\n{ping}\n"));
        assert_eq!(answers.len(), 2, "{message}");
        assert_eq!(answers[0]["error"]["code"], code, "{message}");
        assert_eq!(answers[1]["id"], 9);
    }
    // A refused tool call is a result, so the model sees why.
    for (tool, arguments, code) in [
        ("share", json!({}), "unknown_tool"),
        ("read_outline", json!({ "file": "a" }), "invalid_request"),
        ("read_outline", json!([1]), "invalid_request"),
        (
            "read_outline",
            json!({ "document_id": "00000000-0000-0000-0000-000000000007" }),
            "not_found",
        ),
    ] {
        let answers = talk(&workspace, &call(1, tool, &arguments).to_string());
        assert_eq!(answers[0]["result"]["isError"], true, "{tool}");
        let error = result(&answers[0]);
        assert_eq!(error["code"], code);
        assert!(!error["message_ar"].as_str().unwrap().is_empty());
    }
    // A tool never runs without an id to answer.
    let mut silent = call(
        1,
        "create_document",
        &json!({ "title": "A", "seed": seed(AppType::Nosos) }),
    );
    silent.as_object_mut().unwrap().remove("id");
    assert!(talk(&workspace, &silent.to_string()).is_empty());
    assert!(!folder.path().join("A.docx").exists());
}

#[test]
fn a_very_long_line_does_not_stop_the_server() {
    let folder = tempfile::tempdir().unwrap();
    let workspace = editor(folder.path());
    let ping = json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" });
    let long = "x".repeat(17 * 1024 * 1024);
    let answers = talk(&workspace, &format!("{long}\n{ping}\n"));
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["error"]["code"], -32_600);
    assert_eq!(answers[1]["id"], 9);
}

fn program(arguments: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_maktab-agent"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end without reading its input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn the_program_works_from_a_script_and_its_log_tells_no_secrets() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let edit = ["--root", root, "--mode", "edit", "--allow-create"];
    let run = |arguments: &[&str], input: &str| -> Value {
        let done = program(&[arguments, &edit[..]].concat(), input);
        let error = String::from_utf8(done.stderr).unwrap();
        assert!(done.status.success(), "{arguments:?}: {error}");
        from_str(&String::from_utf8(done.stdout).unwrap()).unwrap()
    };
    let secret = "CANARY-7f3a";
    let seed = json!({ "engine": "nosos", "paragraphs": [{ "text": secret }, { "text": "b" }] });
    let title = format!("{secret}-file");
    run(
        &["create", "--title", title.as_str(), "--seed", "-"],
        &seed.to_string(),
    );
    let file = format!("{title}.docx");
    let file = file.as_str();

    let outline = run(&["outline", "--document", file], "");
    assert_eq!(outline["data"][0]["text"], secret);
    let revision = outline["revision"].as_str().unwrap();
    let change = json!({
        "engine": "nosos", "op": "replace_paragraph_text",
        "block_index": 1, "new_text": format!("{secret} again")
    });
    let change_file = folder.path().join("change.json");
    fs::write(&change_file, change.to_string()).unwrap();
    let change = format!("@{}", change_file.to_str().unwrap());
    let change = change.as_str();
    let update: [&str; 7] = [
        "update",
        "--document",
        file,
        "--revision",
        revision,
        "--change",
        change,
    ];
    run(&update, "");
    // The same revision again is old now. The reason goes to standard error.
    let old = program(&[&update[..], &edit[..]].concat(), "");
    assert_eq!(old.status.code(), Some(1));
    assert!(old.stdout.is_empty());
    let error: Value = from_str(&String::from_utf8(old.stderr).unwrap()).unwrap();
    assert_eq!(error["code"], "revision_conflict");

    let hits = run(
        &[
            "search",
            "--document",
            file,
            "--query",
            secret,
            "--limit",
            "1",
        ],
        "",
    );
    assert_eq!(hits["data"].as_array().unwrap().len(), 1);
    let target = r#"{"kind":"text","block_index":0,"start_char":0,"end_char":3}"#;
    run(
        &[
            "comment",
            "--document",
            file,
            "--target",
            target,
            "--body",
            secret,
        ],
        "",
    );
    let listed = run(&["comments", "--document", file], "");
    let thread = listed["data"][0]["thread_id"].as_str().unwrap();
    let at = listed["data"][0]["revision"].to_string();
    let resolve: [&str; 7] = [
        "resolve",
        "--document",
        file,
        "--thread",
        thread,
        "--thread-revision",
        at.as_str(),
    ];
    assert_eq!(run(&resolve, "")["data"]["resolved"], true);
    let undone = run(&["undo", "--document", file], "");
    assert_eq!(undone["undone_count"], 1);

    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let list = call(2, "list_documents", &json!({}));
    let served = program(
        &["mcp", "--root", root, "--agent-name", secret],
        &format!("{ping}\n{list}\n"),
    );
    assert!(served.status.success());
    let lines = String::from_utf8(served.stdout).unwrap();
    // Standard output carries nothing but the answers.
    assert_eq!(lines.lines().count(), 2);
    assert!(lines
        .lines()
        .all(|line| from_str::<Value>(line).unwrap()["jsonrpc"] == "2.0"));

    let log = folder.path().join(".maktab-logs").join("maktab-agent.log");
    let log = fs::read_to_string(log).unwrap();
    assert!(!log.contains("CANARY"), "{log}");
    assert!(!log.contains(root));
    let events: Vec<Value> = log.lines().map(|line| from_str(line).unwrap()).collect();
    let named = |name: &str| events.iter().filter(|e| e["event"] == name).count();
    assert!(named("agent.cli.call") >= 8);
    assert_eq!(named("agent.mcp.call"), 1);
    assert_eq!(named("agent.grant.create"), 1);
    assert_eq!(named("agent.undo"), 1);
    let is_update = |e: &&Value| e["tool"] == "apply_change";
    let updates: Vec<&Value> = events.iter().filter(is_update).collect();
    assert_eq!(updates[0]["outcome"], "ok");
    assert_eq!(updates[0]["engine"], "nosos");
    assert_eq!(updates[1]["outcome"], "revision_conflict");
    assert!(updates[0]["doc_id"].is_string() && updates[0]["agent_id"].is_string());
    assert!(updates[0]["duration_ms"].is_u64());
}

#[test]
fn the_log_can_be_somewhere_else() {
    let folder = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let log = logs.path().join("deep").join("agent.log");
    let root = folder.path().to_str().unwrap();
    let done = program(
        &["list", "--root", root, "--log-file", log.to_str().unwrap()],
        "",
    );
    assert!(done.status.success());
    assert!(fs::read_to_string(log).unwrap().contains("list_documents"));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn wrong_command_lines_say_what_is_wrong() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().to_str().unwrap();
    let wrong: [&[&str]; 11] = [
        &[],
        &["share", "--root", root],
        &["accept", "--root", root],
        &["list"],
        &["list", "--root", root, "--force", "yes"],
        &["list", "--root", root, "--root", root],
        &["list", "--root"],
        &["list", "--root", root, "--mode", "owner"],
        &["list", "--root", root, "--agent-id", "me"],
        &["outline", "--root", root, "--document", "--mode"],
        // Only a person at a terminal ends a pause.
        &["resume", "--root", root, "--document", "a.docx"],
    ];
    for arguments in wrong {
        let done = program(arguments, "");
        assert!(!done.status.success(), "{arguments:?}");
        assert!(done.stdout.is_empty(), "{arguments:?}");
        assert!(!done.stderr.is_empty(), "{arguments:?}");
    }
    let help = program(&["help"], "");
    let help = String::from_utf8(help.stdout).unwrap();
    for command in [
        "mcp",
        "list",
        "create",
        "outline",
        "read",
        "search",
        "update",
        "suggest",
        "suggestions",
        "style",
        "comments",
        "comment",
        "reply",
        "resolve",
        "history",
        "undo",
    ] {
        assert!(
            help.contains(&format!("maktab-agent {command} ")),
            "{command}"
        );
    }
}

//! One folder, one grant: what an agent can and can't do with local files (`S09-08`).
#![cfg(not(target_arch = "wasm32"))]
mod support;

use maktab_agent::{
    sidecar,
    workspace::{LocalGrant, Surface, Workspace},
    EngineDispatcher,
};
use maktab_protocol::{
    agents::{
        AgentError, AgentErrorCode, AgentGrantMode, ContentMutation, DocumentEngine,
        AGENT_LOOP_TURNS,
    },
    auth::UnixTime,
    ActorId, AppType, DocumentId,
};
use serde_json::{from_value, json, to_value, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use support::{id_of, main_part, seed, small_change, small_style, APPS};
use tempfile::TempDir;
use uuid::Uuid;

fn grant(name: &str, mode: AgentGrantMode) -> LocalGrant {
    LocalGrant {
        mode,
        allow_create: mode == AgentGrantMode::Edit,
        ..LocalGrant::new(name).unwrap()
    }
}

fn agent(folder: &Path, name: &str, mode: AgentGrantMode) -> Workspace {
    Workspace::open(folder, grant(name, mode)).unwrap()
}

fn ask(agent: &Workspace, tool: &str, arguments: Value) -> Result<Value, AgentError> {
    let reply = agent.request(Surface::Mcp, tool, arguments)?;
    Ok(to_value(reply).unwrap())
}

fn code(answer: Result<Value, AgentError>) -> AgentErrorCode {
    match answer {
        Ok(answer) => panic!("this was allowed: {answer}"),
        Err(error) => error.code,
    }
}

/// A folder with one sample document.
struct Desk {
    folder: TempDir,
    app: AppType,
    id: Value,
    path: PathBuf,
}

impl Desk {
    fn new(app: AppType) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let editor = agent(folder.path(), "Setup", AgentGrantMode::Edit);
        let made = json!({ "title": "Sample", "seed": seed(app) });
        let made = ask(&editor, "create_document", made).unwrap();
        let ending = maktab_protocol::agents::app_extension(app);
        let path = folder.path().join(format!("Sample.{ending}"));
        assert!(path.is_file());
        Self {
            id: made["document_id"].clone(),
            folder,
            app,
            path,
        }
    }

    fn agent(&self, name: &str, mode: AgentGrantMode) -> Workspace {
        agent(self.folder.path(), name, mode)
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(&self.path).unwrap()
    }

    /// A tool call about the document of this folder.
    fn ask(&self, agent: &Workspace, tool: &str, mut more: Value) -> Result<Value, AgentError> {
        more["document_id"] = self.id.clone();
        ask(agent, tool, more)
    }

    fn revision(&self, agent: &Workspace) -> Value {
        self.ask(agent, "read_outline", json!({})).unwrap()["revision"].clone()
    }

    fn change(&self, agent: &Workspace, change: Value) -> Result<Value, AgentError> {
        let more = json!({ "expected_revision": self.revision(agent), "change": change });
        self.ask(agent, "apply_change", more)
    }

    fn texts(&self, agent: &Workspace) -> Vec<String> {
        let part = json!({ "part": main_part(self.app) });
        let part = self.ask(agent, "read_part", part).unwrap();
        let items = part["data"].as_array().unwrap();
        let text = |item: &Value| item["text"].as_str().unwrap_or_default().to_owned();
        items.iter().map(text).collect()
    }

    /// A person changes the file with another program.
    fn person_changes(&self, change: Value) {
        let change: ContentMutation = from_value(change).unwrap();
        let edit = EngineDispatcher.change(self.app, &self.bytes(), &change);
        fs::write(&self.path, edit.ok().unwrap().bytes).unwrap();
    }

    fn history(&self, agent: &Workspace) -> Vec<Value> {
        let rows = self.ask(agent, "read_history", json!({})).unwrap();
        rows["data"].as_array().unwrap().clone()
    }
}

fn paragraph(at: u32, text: &str) -> Value {
    json!({
        "engine": "nosos", "op": "replace_paragraph_text",
        "block_index": at, "new_text": text
    })
}

#[test]
fn documents_are_created_listed_and_read_again() {
    for app in APPS {
        let desk = Desk::new(app);
        let reader = desk.agent("Reader", AgentGrantMode::Read);
        let list = ask(&reader, "list_documents", json!({})).unwrap();
        assert_eq!(list["untrusted_document_content"], true);
        assert!(!list["security_notice"].as_str().unwrap().is_empty());
        let documents = list["data"].as_array().unwrap();
        // The review file beside the document is not a document.
        assert_eq!(documents.len(), 1, "{app:?}");
        assert_eq!(documents[0]["document_id"], desk.id);
        assert_eq!(documents[0]["mode"], "read");
        assert_eq!(documents[0]["revision"], desk.revision(&reader));
        let name = desk.path.file_name().unwrap().to_str().unwrap();
        assert_eq!(documents[0]["title"], name);

        let hits = desk.ask(&reader, "search_document", json!({ "query": "تقرير" }));
        let hits = hits.unwrap();
        assert_eq!(hits["untrusted_document_content"], true);
        assert_eq!(hits["data"].as_array().unwrap().len(), 1, "{app:?}");

        let editor = desk.agent("Editor", AgentGrantMode::Edit);
        let (change, text) = small_change(app, &desk.bytes());
        let style = small_style(app, &desk.bytes()).0;
        let done = desk.change(&editor, change).unwrap();
        assert_eq!(done["revision"], desk.revision(&reader), "{app:?}");
        assert!(desk.texts(&reader).iter().any(|found| found == text));

        let style = json!({ "expected_revision": done["revision"], "style": style });
        let style = desk.ask(&editor, "apply_style", style).unwrap();
        assert!(style["before_style"]["target"].is_object(), "{app:?}");

        // Only the style goes back.
        let group = json!({ "action_group": style["action_group"] });
        let undone = desk.ask(&editor, "undo_agent_changes", group).unwrap();
        assert!(undone["undone_count"].as_u64().unwrap() >= 1, "{app:?}");
        assert!(desk.texts(&reader).iter().any(|found| found == text));
        let left = ask(&editor, "list_documents", json!({ "app": "nosos" })).unwrap();
        let is_nosos = app == AppType::Nosos;
        assert_eq!(left["data"].as_array().unwrap().is_empty(), !is_nosos);
    }
}

#[test]
fn creating_needs_edit_and_a_safe_new_name() {
    let folder = tempfile::tempdir().unwrap();
    let new = |title: &str| json!({ "title": title, "seed": { "engine": "nosos" } });
    let mut editor = agent(folder.path(), "Editor", AgentGrantMode::Edit);
    for title in [
        "",
        " ",
        ".",
        "..",
        "../out",
        "a/b",
        "a\\b",
        "C:x",
        ".hidden",
        "~$a",
        "NUL",
        "com1.x",
        "tab\there",
        "ends.",
        "x\u{202E}fdp",
    ] {
        let refused = code(ask(&editor, "create_document", new(title)));
        assert_eq!(refused, AgentErrorCode::InvalidRequest, "{title:?}");
    }
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    ask(&editor, "create_document", new("تقرير 2026")).unwrap();
    assert!(folder.path().join("تقرير 2026.docx").is_file());
    let before = fs::read(folder.path().join("تقرير 2026.docx")).unwrap();
    let again = code(ask(&editor, "create_document", new("تقرير 2026")));
    assert_eq!(again, AgentErrorCode::InvalidRequest);
    assert_eq!(
        fs::read(folder.path().join("تقرير 2026.docx")).unwrap(),
        before
    );

    editor.grant_mut().allow_create = false;
    let refused = code(ask(&editor, "create_document", new("Two")));
    assert_eq!(refused, AgentErrorCode::Forbidden);
    editor.grant_mut().allow_create = true;
    editor.grant_mut().mode = AgentGrantMode::Suggest;
    let refused = code(ask(&editor, "create_document", new("Two")));
    assert_eq!(refused, AgentErrorCode::Forbidden);
}

#[test]
fn an_old_revision_changes_nothing_and_returns_the_current_text() {
    let desk = Desk::new(AppType::Nosos);
    let editor = desk.agent("Editor", AgentGrantMode::Edit);
    let old = desk.revision(&editor);
    desk.person_changes(paragraph(2, "A person wrote this."));
    let before = desk.bytes();
    let (change, _) = small_change(desk.app, &before);
    let (style, _) = small_style(desk.app, &before);
    for (tool, more) in [
        (
            "apply_change",
            json!({ "expected_revision": old, "change": change }),
        ),
        (
            "suggest_change",
            json!({ "expected_revision": old, "change": change }),
        ),
        (
            "apply_style",
            json!({ "expected_revision": old, "style": style }),
        ),
        (
            "apply_change",
            json!({ "expected_revision": "", "change": change }),
        ),
    ] {
        let error = desk.ask(&editor, tool, more).unwrap_err();
        assert_eq!(error.code, AgentErrorCode::RevisionConflict, "{tool}");
        let current = error.current.unwrap();
        assert!(current.untrusted_document_content);
        assert!(current
            .data
            .iter()
            .any(|i| i.text == "A person wrote this."));
        // The new revision works right away.
        assert_eq!(json!(current.revision), desk.revision(&editor));
        assert_eq!(desk.bytes(), before);
    }
    // A comment doesn't make the text old.
    let revision = desk.revision(&editor);
    let target = json!({ "kind": "text", "block_index": 0, "start_char": 0, "end_char": 3 });
    let comment = json!({ "target": target, "body": "?" });
    desk.ask(&editor, "add_comment", comment).unwrap();
    let change = paragraph(2, "Fine.");
    let more = json!({ "expected_revision": revision, "change": change });
    desk.ask(&editor, "apply_change", more).unwrap();
}

#[test]
fn suggest_mode_only_suggests() {
    for app in APPS {
        let desk = Desk::new(app);
        let agent = desk.agent("Helper", AgentGrantMode::default());
        let before = desk.bytes();
        let (change, _) = small_change(app, &before);
        let (style, _) = small_style(app, &before);
        assert_eq!(
            code(desk.change(&agent, change.clone())),
            AgentErrorCode::Forbidden
        );
        let more = json!({ "expected_revision": desk.revision(&agent), "style": style });
        let refused = code(desk.ask(&agent, "apply_style", more.clone()));
        assert_eq!(refused, AgentErrorCode::Forbidden);

        desk.ask(&agent, "suggest_change", more).unwrap();
        let more = json!({
            "expected_revision": desk.revision(&agent),
            "change": change, "note": "The number was old."
        });
        let made = desk.ask(&agent, "suggest_change", more).unwrap();
        assert_eq!(made["data"]["state"], "pending");
        let list = desk.ask(&agent, "list_suggestions", json!({})).unwrap();
        let list = list["data"].as_array().unwrap();
        assert_eq!(list.len(), 2, "{app:?}");
        assert_eq!(list[1]["note"], "The number was old.");
        assert_eq!(list[1]["agent_name"], "Helper");
        assert_eq!(list[1]["outdated"], false);
        assert_eq!(desk.bytes(), before, "{app:?}");

        // Deciding is a person's job, so there is no tool for it.
        for tool in maktab_protocol::agents::FORBIDDEN_AGENT_TOOLS {
            let refused = code(desk.ask(&agent, tool, json!({})));
            assert_eq!(refused, AgentErrorCode::UnknownTool, "{tool}");
        }
        // Taking them back is allowed, and the file stays as it is.
        let undone = desk.ask(&agent, "undo_agent_changes", json!({})).unwrap();
        assert_eq!(undone["undone_count"], 2);
        let list = desk.ask(&agent, "list_suggestions", json!({})).unwrap();
        assert_eq!(list["data"][0]["state"], "withdrawn");
        assert_eq!(desk.bytes(), before);
    }
}

fn comment_places(desk: &Desk) -> Vec<Value> {
    let id = |text: &str| id_of(desk.app, &desk.bytes(), text);
    match desk.app {
        AppType::Nosos => vec![json!({
            "kind": "text", "block_index": 1, "start_char": 0, "end_char": 3
        })],
        AppType::Jadawel => vec![json!({
            "kind": "cells", "sheet": "المبيعات",
            "start_row": 1, "start_col": 0, "end_row": 2, "end_col": 1
        })],
        AppType::Shara2e7 => vec![json!({
            "kind": "shape", "slide_index": 1, "shape_id": id("Box")
        })],
        AppType::Rosoom => vec![
            json!({ "kind": "node", "page_index": 0, "node_id": id("Start") }),
            json!({ "kind": "edge", "page_index": 0, "edge_id": id("next") }),
        ],
        AppType::Wathaeq => vec![json!({
            "kind": "region", "page_index": 1, "bbox": [0.1, 0.1, 0.5, 0.2]
        })],
    }
}

#[test]
fn comments_attach_in_every_app_and_agents_close_only_their_own() {
    for app in APPS {
        let desk = Desk::new(app);
        let before = desk.bytes();
        let first = desk.agent("First", AgentGrantMode::Comment);
        let second = desk.agent("Second", AgentGrantMode::Suggest);
        for target in comment_places(&desk) {
            let more = json!({ "target": target, "body": "هل هذا صحيح؟" });
            let thread = desk.ask(&first, "add_comment", more).unwrap()["data"].clone();
            assert_eq!(thread["anchor_state"], "attached", "{app:?}");
            assert_eq!(thread["own"], true);
            let id = &thread["thread_id"];

            let more = json!({ "thread_id": id, "body": "Yes." });
            let thread = desk.ask(&second, "reply_comment", more).unwrap()["data"].clone();
            assert_eq!(thread["own"], false);
            assert_eq!(thread["comments"][0]["agent_name"], "First");
            assert_eq!(thread["comments"][1]["body"], "Yes.");

            let close = |agent: &Workspace, revision: &Value| {
                let more = json!({
                    "thread_id": id, "expected_thread_revision": revision, "resolved": true
                });
                desk.ask(agent, "resolve_comment", more)
            };
            let revision = &thread["revision"];
            assert_eq!(code(close(&second, revision)), AgentErrorCode::Forbidden);
            assert_eq!(
                code(close(&first, &json!(99))),
                AgentErrorCode::ThreadConflict
            );
            assert_eq!(close(&first, revision).unwrap()["data"]["resolved"], true);
        }
        let list = desk.ask(&second, "list_comments", json!({})).unwrap();
        let count = comment_places(&desk).len();
        assert_eq!(list["data"].as_array().unwrap().len(), count);
        // Comments live beside the file, not in it.
        assert_eq!(desk.bytes(), before);
        let reader = desk.agent("Reader", AgentGrantMode::Read);
        let more = json!({ "target": comment_places(&desk)[0], "body": "x" });
        let refused = code(desk.ask(&reader, "add_comment", more));
        assert_eq!(refused, AgentErrorCode::Forbidden);
    }
}

#[test]
fn nobody_else_can_be_mentioned_in_a_local_file() {
    let desk = Desk::new(AppType::Nosos);
    let agent = desk.agent("Helper", AgentGrantMode::Comment);
    let more = json!({
        "target": comment_places(&desk)[0], "body": "@Sara look",
        "mentions": [{ "recipient_id": Uuid::from_u128(9), "start": 0, "end": 5 }]
    });
    let refused = code(desk.ask(&agent, "add_comment", more));
    assert_eq!(refused, AgentErrorCode::InvalidRequest);
}

#[test]
fn undo_keeps_what_a_person_changed_later() {
    let desk = Desk::new(AppType::Nosos);
    let agent = desk.agent("Helper", AgentGrantMode::Edit);
    desk.change(&agent, paragraph(1, "Agent one.")).unwrap();
    desk.change(&agent, paragraph(2, "Agent two.")).unwrap();
    let new = json!({
        "engine": "nosos", "op": "insert_paragraph", "index": 0, "text": "Agent three."
    });
    desk.change(&agent, new).unwrap();
    // The person's place moved down by one.
    desk.person_changes(paragraph(3, "A person wrote this."));

    let undone = desk.ask(&agent, "undo_agent_changes", json!({})).unwrap();
    assert_eq!(undone["undone_count"], 2);
    let kept = undone["preserved_human_targets"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    let texts = desk.texts(&agent);
    assert_eq!(texts[0], "خطة العمل");
    assert_eq!(texts[1], "هذا تَقْرِير المبيعات للربع الأول");
    assert_eq!(texts[2], "A person wrote this.");
    assert_eq!(undone["new_revision"], desk.revision(&agent));
    assert!(undone["message_en"]
        .as_str()
        .unwrap()
        .contains("Kept 1 place"));
    assert!(!undone["message_ar"].as_str().unwrap().is_empty());

    let rows = desk.history(&agent);
    let by_person: Vec<&Value> = rows.iter().filter(|r| r["agent_id"].is_null()).collect();
    assert_eq!(by_person.len(), 1);
    let undos = rows.iter().filter(|row| row["kind"] == "undo").count();
    assert_eq!(undos, 2);
    // Nothing is left to undo.
    let again = desk.ask(&agent, "undo_agent_changes", json!({})).unwrap();
    assert_eq!(again["undone_count"], 0);
}

#[test]
fn undo_leaves_the_work_of_other_agents() {
    let desk = Desk::new(AppType::Jadawel);
    let set = |row: u32, text: &str| {
        json!({
            "engine": "jadawel", "op": "set_cells", "sheet": "المبيعات",
            "edits": [{ "row": row, "col": 0, "value": { "type": "text", "value": text } }]
        })
    };
    let first = desk.agent("First", AgentGrantMode::Edit);
    let second = desk.agent("Second", AgentGrantMode::Edit);
    desk.change(&first, set(1, "one")).unwrap();
    desk.change(&second, set(2, "two")).unwrap();
    let undone = desk.ask(&first, "undo_agent_changes", json!({})).unwrap();
    assert_eq!(undone["undone_count"], 1);
    let texts = desk.texts(&first);
    assert!(texts.contains(&"يناير".to_owned()));
    assert!(texts.contains(&"two".to_owned()));
}

#[test]
fn agents_that_answer_each_other_are_paused_until_a_person_decides() {
    let desk = Desk::new(AppType::Nosos);
    let agents = [
        desk.agent("Left", AgentGrantMode::Edit),
        desk.agent("Right", AgentGrantMode::Edit),
    ];
    let mut turn = 0;
    let paused = loop {
        let text = format!("Version {turn}.");
        let done = desk.change(&agents[turn % 2], paragraph(2, &text)).unwrap();
        turn += 1;
        if done["paused"] == true {
            break turn;
        }
        assert!(turn < 40, "nothing stopped them");
    };
    assert!((AGENT_LOOP_TURNS..=AGENT_LOOP_TURNS + 1).contains(&paused));
    let before = desk.bytes();
    for agent in &agents {
        let refused = code(desk.change(agent, paragraph(3, "Elsewhere.")));
        assert_eq!(refused, AgentErrorCode::AgentLoopPaused);
        // They may still read.
        assert!(!desk.texts(agent).is_empty());
    }
    assert_eq!(desk.bytes(), before);
    // Someone who wasn't part of it goes on.
    let third = desk.agent("Third", AgentGrantMode::Edit);
    desk.change(&third, paragraph(3, "Elsewhere.")).unwrap();

    let id = DocumentId(from_value(desk.id.clone()).unwrap());
    agents[0].resume_agents(id).unwrap();
    let done = desk.change(&agents[0], paragraph(2, "Agreed.")).unwrap();
    assert!(done["paused"].is_null());
}

#[test]
fn a_grant_ends_at_once() {
    let desk = Desk::new(AppType::Rosoom);
    let mut agent = desk.agent("Helper", AgentGrantMode::Edit);
    desk.revision(&agent);
    agent.grant_mut().revoked_at = Some(UnixTime(1));
    for tool in ["list_documents", "read_outline", "undo_agent_changes"] {
        let arguments = if tool == "list_documents" {
            json!({})
        } else {
            json!({ "document_id": desk.id })
        };
        assert_eq!(
            code(ask(&agent, tool, arguments)),
            AgentErrorCode::GrantRevoked
        );
    }
    agent.grant_mut().revoked_at = None;
    agent.grant_mut().expires_at = agent.grant().created_at;
    let expired = code(desk.ask(&agent, "read_outline", json!({})));
    assert_eq!(expired, AgentErrorCode::GrantExpired);
    // A grant can't be longer than 90 days, whatever it says.
    let long_ago = agent.grant().created_at.minus(91 * 24 * 60 * 60);
    agent.grant_mut().created_at = long_ago;
    agent.grant_mut().expires_at = UnixTime(u64::MAX);
    let expired = code(desk.ask(&agent, "read_outline", json!({})));
    assert_eq!(expired, AgentErrorCode::GrantExpired);
}

#[test]
fn a_grant_for_some_documents_hides_the_others() {
    let desk = Desk::new(AppType::Nosos);
    let mut agent = desk.agent("Helper", AgentGrantMode::Edit);
    let two = json!({ "title": "Two", "seed": { "engine": "nosos" } });
    let two = ask(&agent, "create_document", two).unwrap()["document_id"].clone();
    let id = DocumentId(from_value(desk.id.clone()).unwrap());
    agent.grant_mut().documents = Some(BTreeSet::from([id]));
    let list = ask(&agent, "list_documents", json!({})).unwrap();
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    for unknown in [two, json!(Uuid::from_u128(7))] {
        let hidden = code(ask(
            &agent,
            "read_outline",
            json!({ "document_id": unknown }),
        ));
        assert_eq!(hidden, AgentErrorCode::NotFound);
    }
    assert_eq!(
        code(agent.find("Two.docx").map(|_| json!(0))),
        AgentErrorCode::NotFound
    );
    let three = json!({ "title": "Three", "seed": { "engine": "nosos" } });
    let refused = code(ask(&agent, "create_document", three));
    assert_eq!(refused, AgentErrorCode::Forbidden);
}

#[test]
fn nothing_outside_the_folder_can_be_reached() {
    let outside = Desk::new(AppType::Nosos);
    let folder = tempfile::tempdir().unwrap();
    let agent = agent(folder.path(), "Helper", AgentGrantMode::Edit);
    let copy = |name: &str| {
        let path = folder.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(&outside.path, path).unwrap();
    };
    copy("in/deep/Plan.DOCX");
    copy(".git/secret.docx");
    copy(".hidden.docx");
    copy("~$Plan.docx");
    copy("id_rsa");
    copy("notes.txt");
    copy("requirements.txt");
    copy("CMakeLists.TXT");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside.path, folder.path().join("link.docx")).unwrap();
        symlink(outside.folder.path(), folder.path().join("linked")).unwrap();
    }
    let list = ask(&agent, "list_documents", json!({})).unwrap();
    let list = list["data"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["title"], "in/deep/Plan.DOCX");
    let found = agent.find("in/deep/Plan.DOCX").unwrap();
    assert_eq!(json!(found), list[0]["document_id"]);

    let up = format!(
        "../{}/Sample.docx",
        outside.folder.path().file_name().unwrap().to_str().unwrap()
    );
    let absolute = outside.path.to_str().unwrap();
    let names = [
        up.as_str(),
        absolute,
        "..",
        "",
        ".git/secret.docx",
        ".hidden.docx",
        "id_rsa",
        "notes.txt",
        "requirements.txt",
        "CMakeLists.TXT",
        "missing.docx",
        "link.docx",
        "linked/Sample.docx",
    ];
    for name in names {
        let refused = agent.find(name).map(|_| json!(0));
        assert_eq!(code(refused), AgentErrorCode::NotFound, "{name}");
    }
}

#[test]
fn a_damaged_review_file_is_left_alone() {
    let desk = Desk::new(AppType::Nosos);
    let agent = desk.agent("Helper", AgentGrantMode::Edit);
    let before = desk.bytes();
    let review = sidecar::path_of(&desk.path);
    assert!(review.ends_with("Sample.docx.maktab-review.json"));
    let revision = desk.revision(&agent);
    fs::write(&review, "{ half").unwrap();
    let more = json!({ "expected_revision": revision, "change": paragraph(2, "x") });
    let refused = code(desk.ask(&agent, "apply_change", more));
    assert_eq!(refused, AgentErrorCode::Locked);
    assert_eq!(fs::read_to_string(&review).unwrap(), "{ half");
    assert_eq!(desk.bytes(), before);
}

#[test]
fn a_read_only_file_stays_as_it_is() {
    let desk = Desk::new(AppType::Nosos);
    let agent = desk.agent("Helper", AgentGrantMode::Edit);
    let before = desk.bytes();
    let writable = fs::metadata(&desk.path).unwrap().permissions();
    let mut locked = writable.clone();
    locked.set_readonly(true);
    fs::set_permissions(&desk.path, locked).unwrap();
    let refused = code(desk.change(&agent, paragraph(2, "x")));
    fs::set_permissions(&desk.path, writable).unwrap();
    assert_eq!(refused, AgentErrorCode::Locked);
    assert_eq!(desk.bytes(), before);
}

#[test]
fn a_write_leaves_no_other_files_behind() {
    let desk = Desk::new(AppType::Nosos);
    let agent = desk.agent("Helper", AgentGrantMode::Edit);
    desk.change(&agent, paragraph(2, "New.")).unwrap();
    let mut names: Vec<String> = fs::read_dir(desk.folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ".maktab-agent.lock",
            "Sample.docx",
            "Sample.docx.maktab-review.json"
        ]
    );
}

#[test]
fn the_same_name_is_the_same_agent() {
    let id = |name: &str| LocalGrant::new(name).unwrap().agent_id;
    assert_eq!(id("Claude Code"), id(" Claude Code "));
    assert_ne!(id("Claude Code"), id("Codex"));
    assert_ne!(id("Codex"), ActorId(Uuid::nil()));
    for name in ["", "  ", "a\nb", &"x".repeat(81)] {
        assert!(LocalGrant::new(name).is_err(), "{name:?}");
    }
    assert_eq!(
        LocalGrant::new("Codex").unwrap().mode,
        AgentGrantMode::Suggest
    );
}

#[test]
fn text_requires_creation_or_an_explicit_document_grant() {
    let folder = tempfile::tempdir().unwrap();
    let editor = agent(folder.path(), "Writer", AgentGrantMode::Edit);
    let made = ask(
        &editor,
        "create_document",
        json!({
            "title": "Note", "format": "txt",
            "seed": { "engine": "nosos", "paragraphs": [{ "text": "canary" }] }
        }),
    )
    .unwrap();
    let id: DocumentId = from_value(made["document_id"].clone()).unwrap();
    assert_eq!(editor.find("Note.txt").unwrap(), id);
    let mut reader = agent(folder.path(), "Reader", AgentGrantMode::Read);
    assert_eq!(
        reader.find("Note.txt").unwrap_err().code,
        AgentErrorCode::NotFound
    );
    reader.grant_mut().documents = Some(BTreeSet::from([id]));
    assert_eq!(reader.find("Note.txt").unwrap(), id);
    let result = ask(
        &reader,
        "search_document",
        json!({ "document_id": id, "query": "canary" }),
    )
    .unwrap();
    assert_eq!(result["data"].as_array().unwrap().len(), 1);
}

#[test]
fn annotation_files_are_discovered_and_searched_as_marks() {
    let folder = tempfile::tempdir().unwrap();
    let editor = agent(folder.path(), "Writer", AgentGrantMode::Edit);
    let made = ask(
        &editor,
        "create_document",
        json!({
            "title": "Review", "format": "xfdf", "seed": seed(AppType::Wathaeq)
        }),
    )
    .unwrap();
    let bytes = fs::read(folder.path().join("Review.xfdf")).unwrap();
    assert!(bytes.windows(5).any(|w| w == b"<xfdf"));
    let reader = agent(folder.path(), "Reader", AgentGrantMode::Read);
    let id = reader.find("Review.xfdf").unwrap();
    assert_eq!(json!(id), made["document_id"]);
    let result = ask(
        &reader,
        "search_document",
        json!({ "document_id": id, "query": "تقرير" }),
    )
    .unwrap();
    assert_eq!(result["data"].as_array().unwrap().len(), 1);
}

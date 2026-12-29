//! What people read about their agents, in both languages and directions (`S09-08`).

use maktab_protocol::agents::AgentGrantMode;
use maktab_protocol::auth::UnixTime;
use maktab_web::drive::agents::{
    format_agent_approval_summary, format_agent_badge, format_agent_grant_row,
    format_agent_pause_banner, format_agent_undo_banner, format_mcp_config_snippet, AgentRequest,
    AgentState, AgentSummary, McpSetup,
};
use maktab_web::locale::{Direction, Locale};
use serde_json::{json, Value};

const NOW: UnixTime = UnixTime(1_800_000_000);
const DAY: u64 = 86_400;

fn has_arabic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

/// The text without its isolation marks, which must come in pairs.
fn plain(text: &str) -> String {
    let count = |mark: char| text.chars().filter(|c| *c == mark).count();
    assert_eq!(count('\u{2068}'), count('\u{2069}'), "{text:?}");
    text.replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
fn a_badge_names_the_agent_and_its_person() {
    let en = format_agent_badge("Claude", "سارة", Locale::En);
    assert_eq!(
        en,
        "\u{2068}Claude\u{2069} \u{00B7} for \u{2068}سارة\u{2069}"
    );
    let ar = format_agent_badge("Claude", "سارة", Locale::Ar);
    assert_eq!(
        ar,
        "\u{2068}Claude\u{2069} \u{00B7} نيابةً عن \u{2068}سارة\u{2069}"
    );
    // A name can't turn the rest of the line around.
    let tricky = format_agent_badge("Claude\u{202E}\u{2069}\n", "Omar", Locale::En);
    assert_eq!(plain(&tricky), "Claude \u{00B7} for Omar");
    assert!(!tricky.contains('\u{202E}'));
}

fn summary(state: AgentState, secs_left: u64) -> AgentSummary<'static> {
    AgentSummary {
        name: "مساعد Claude",
        mode: AgentGrantMode::Suggest,
        state,
        expires_at: NOW.plus(secs_left),
    }
}

#[test]
fn a_row_says_what_an_agent_may_do_and_until_when() {
    let row = |state, left, locale| format_agent_grant_row(&summary(state, left), NOW, locale);
    let en = row(AgentState::Active, 29 * DAY + 1, Locale::En);
    assert_eq!(en.direction, Direction::Ltr);
    assert_eq!(en.mode_label, "Suggest changes");
    assert_eq!(en.status, "Access ends in 30 days");
    assert!(!en.can_resume);
    assert_eq!(
        plain(&en.aria_label),
        "مساعد Claude \u{00B7} Suggest changes \u{00B7} Access ends in 30 days"
    );
    let ar = row(AgentState::Active, 29 * DAY + 1, Locale::Ar);
    assert_eq!(ar.direction, Direction::Rtl);
    assert_eq!(ar.mode_label, "اقتراح تغييرات");
    assert_eq!(ar.status, "الأيام المتبقية للوصول: 30");
    assert!(ar.aria_label.starts_with(&ar.isolated_name));

    let last_day = row(AgentState::Active, 60, Locale::En);
    assert_eq!(last_day.status, "Access ends in 1 day");

    for (state, left, en, can_resume) in [
        (AgentState::Active, 0, "Access ended", false),
        (AgentState::PausedByPerson, DAY, "You paused it", true),
        (
            AgentState::PausedInLoop,
            DAY,
            "Paused because it kept answering another agent",
            true,
        ),
        // There is nothing to resume when the access is over anyway.
        (AgentState::PausedInLoop, 0, "Access ended", false),
        (AgentState::Removed, DAY, "Removed", false),
        (AgentState::Removed, 0, "Removed", false),
    ] {
        let shown = row(state, left, Locale::En);
        assert_eq!((shown.status.as_str(), shown.can_resume), (en, can_resume));
        let shown = row(state, left, Locale::Ar);
        assert!(has_arabic(&shown.status));
        assert_eq!(shown.can_resume, can_resume);
    }
}

#[test]
fn the_approval_page_says_everything_in_plain_words() {
    let request = AgentRequest {
        name: "Claude",
        documents: &["Budget.xlsx", "خطة الربع"],
        mode: AgentGrantMode::Suggest,
        allow_create: false,
        days: 30,
    };
    let en = format_agent_approval_summary(&request, Locale::En);
    assert_eq!(en.direction, Direction::Ltr);
    assert_eq!(plain(&en.title), "Let Claude work in your documents?");
    let points: Vec<String> = en.points.iter().map(|point| plain(point)).collect();
    assert_eq!(
        points,
        [
            "Documents: Budget.xlsx, خطة الربع",
            "What it can do: Suggest changes",
            "Access lasts 30 days",
            "It can't share, delete, invite people or accept suggestions, and it never has more \
             access than you",
        ]
    );
    let ar = format_agent_approval_summary(&request, Locale::Ar);
    assert_eq!(ar.direction, Direction::Rtl);
    assert_eq!(plain(&ar.title), "هل تسمح لـ Claude بالعمل في مستنداتك؟");
    assert_eq!(plain(&ar.points[0]), "المستندات: Budget.xlsx، خطة الربع");
    assert_eq!(ar.points.len(), en.points.len());
    assert!(ar.points.iter().all(|point| has_arabic(point)));

    // New documents need both the permission and direct edits.
    for (mode, allow_create, expected) in [
        (AgentGrantMode::Edit, true, true),
        (AgentGrantMode::Edit, false, false),
        (AgentGrantMode::Suggest, true, false),
    ] {
        let request = AgentRequest {
            mode,
            allow_create,
            documents: &[],
            days: 1,
            ..request
        };
        let view = format_agent_approval_summary(&request, Locale::En);
        let says = |text: &str| view.points.iter().any(|point| point == text);
        assert_eq!(says("It can create documents that belong to you"), expected);
        assert!(says("Access lasts 1 day"));
        assert!(!view.points[0].starts_with("Documents"));
    }
}

#[test]
fn the_undo_banner_says_what_stayed() {
    let banner =
        |undone, kept, locale| plain(&format_agent_undo_banner("Claude", undone, kept, locale));
    assert_eq!(
        banner(497, 3, Locale::En),
        "Undid 497 changes by Claude. Kept 3 places that others edited since then."
    );
    assert_eq!(banner(1, 0, Locale::En), "Undid 1 change by Claude.");
    assert_eq!(
        banner(2, 1, Locale::En),
        "Undid 2 changes by Claude. Kept 1 place that others edited since then."
    );
    assert_eq!(
        banner(0, 0, Locale::En),
        "There is nothing by Claude to undo."
    );
    assert_eq!(
        banner(497, 3, Locale::Ar),
        "عدد تغييرات Claude التي تم التراجع عنها: 497. عدد المواضع المحفوظة لأن غيره حررها بعد \
         ذلك: 3."
    );
    assert_eq!(
        banner(0, 0, Locale::Ar),
        "لا توجد تغييرات من Claude للتراجع عنها."
    );
}

#[test]
fn the_pause_banner_names_every_agent() {
    let agents = ["Claude", "مساعد عمر"];
    assert_eq!(
        plain(&format_agent_pause_banner(&agents, Locale::En)),
        "Claude and مساعد عمر are paused here because they kept answering each other. They can \
         still read. Their people can let them go on."
    );
    let ar = plain(&format_agent_pause_banner(&agents, Locale::Ar));
    assert!(ar.contains("Claude و مساعد عمر"));
}

#[test]
fn setup_snippets_are_valid_json_for_any_folder() {
    let read =
        |setup| -> Value { serde_json::from_str(&format_mcp_config_snippet(setup)).unwrap() };
    let root = "C:\\Users\\سارة\\My \"files\"";
    let local = read(McpSetup::Local {
        root,
        mode: AgentGrantMode::Suggest,
    });
    assert_eq!(
        local["mcpServers"]["maktab"],
        json!({
            "command": "maktab-agent",
            "args": ["mcp", "--root", root, "--mode", "suggest"]
        })
    );
    let shared = read(McpSetup::Shared {
        host: "eu.maktab.hamzalabs.dev",
        key: "mka_example",
    });
    assert_eq!(
        shared["mcpServers"]["maktab"],
        json!({
            "type": "http",
            "url": "https://eu.maktab.hamzalabs.dev/mcp",
            "headers": { "Authorization": "Bearer mka_example" }
        })
    );
}

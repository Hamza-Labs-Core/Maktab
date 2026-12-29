//! What people read about the agents they connect, in both languages (S09-08): the badge beside
//! a change, the list of agents, the approval page, the undo and pause banners, and the setup
//! that a person copies into their assistant.

use crate::locale::{format_localized_count, isolate_bidi_text, Direction, Locale};
use maktab_protocol::agents::AgentGrantMode;
use maktab_protocol::auth::UnixTime;
use serde_json::json;

const DAY_SECS: u64 = 86_400;

/// Localized name of what an agent may do.
pub const fn agent_mode_label(mode: AgentGrantMode, locale: Locale) -> &'static str {
    match locale {
        Locale::Ar => mode.label_ar(),
        Locale::En => mode.label_en(),
    }
}

/// The mark beside everything an agent wrote: the agent and the person it works for.
pub fn format_agent_badge(agent: &str, person: &str, locale: Locale) -> String {
    let (agent, person) = (isolate_bidi_text(agent), isolate_bidi_text(person));
    match locale {
        Locale::Ar => format!("{agent} · نيابةً عن {person}"),
        Locale::En => format!("{agent} · for {person}"),
    }
}

/// How a connected agent is doing. Whether its time is over follows from its end date.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentState {
    Active,
    PausedByPerson,
    /// It and another agent kept answering each other.
    PausedInLoop,
    Removed,
}

/// One of a person's own agents.
#[derive(Clone, Copy, Debug)]
pub struct AgentSummary<'a> {
    pub name: &'a str,
    pub mode: AgentGrantMode,
    pub state: AgentState,
    pub expires_at: UnixTime,
}

/// One row of the list of agents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentGrantRowView {
    pub direction: Direction,
    pub isolated_name: String,
    pub mode_label: &'static str,
    pub status: String,
    /// Offer to let the agent go on.
    pub can_resume: bool,
    pub aria_label: String,
}

/// Build a bidi-safe, screen-reader-ready row for a person's agent.
pub fn format_agent_grant_row(
    agent: &AgentSummary<'_>,
    now: UnixTime,
    locale: Locale,
) -> AgentGrantRowView {
    let days = agent.expires_at.secs().saturating_sub(now.secs());
    let days = days.div_ceil(DAY_SECS);
    let say = |ar: &str, en: &str| match locale {
        Locale::Ar => ar.to_owned(),
        Locale::En => en.to_owned(),
    };
    let status = match agent.state {
        AgentState::Removed => say("تمت إزالته", "Removed"),
        _ if days == 0 => say("انتهى الوصول", "Access ended"),
        AgentState::PausedByPerson => say("أوقفته مؤقتًا", "You paused it"),
        AgentState::PausedInLoop => say(
            "متوقف مؤقتًا لأنه استمر في الرد على وكيل آخر",
            "Paused because it kept answering another agent",
        ),
        AgentState::Active => say(
            &format!("الأيام المتبقية للوصول: {}", count(days, locale)),
            &format!("Access ends in {}", days_en(days)),
        ),
    };
    let is_paused = matches!(
        agent.state,
        AgentState::PausedByPerson | AgentState::PausedInLoop
    );
    let isolated_name = isolate_bidi_text(agent.name);
    let mode_label = agent_mode_label(agent.mode, locale);
    AgentGrantRowView {
        direction: locale.dir(),
        aria_label: format!("{isolated_name} · {mode_label} · {status}"),
        isolated_name,
        mode_label,
        status,
        can_resume: is_paused && days > 0,
    }
}

fn count(value: u64, locale: Locale) -> String {
    format_localized_count(locale, usize::try_from(value).unwrap_or(usize::MAX))
}

fn days_en(days: u64) -> String {
    let unit = if days == 1 { "day" } else { "days" };
    format!("{} {unit}", count(days, Locale::En))
}

/// What a person is asked to allow.
#[derive(Clone, Copy, Debug)]
pub struct AgentRequest<'a> {
    pub name: &'a str,
    /// The title of every document. Empty when the agent only creates new ones.
    pub documents: &'a [&'a str],
    pub mode: AgentGrantMode,
    pub allow_create: bool,
    /// 1 to 90.
    pub days: u64,
}

/// The approval page: a question, and what a yes means.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentApprovalView {
    pub direction: Direction,
    pub title: String,
    pub points: Vec<String>,
}

/// Say which documents, what the agent can do there, until when, and what it can never do.
pub fn format_agent_approval_summary(
    request: &AgentRequest<'_>,
    locale: Locale,
) -> AgentApprovalView {
    let name = isolate_bidi_text(request.name);
    let titles = request
        .documents
        .iter()
        .map(|title| isolate_bidi_text(title));
    let titles: Vec<String> = titles.collect();
    let mode = agent_mode_label(request.mode, locale);
    // Creating a document is a direct edit.
    let creates = request.allow_create && request.mode == AgentGrantMode::Edit;
    let mut points = Vec::new();
    let title = match locale {
        Locale::Ar => {
            if !titles.is_empty() {
                points.push(format!("المستندات: {}", titles.join("، ")));
            }
            points.push(format!("ما يمكنه فعله: {mode}"));
            if creates {
                points.push("يمكنه إنشاء مستندات تكون ملكًا لك".to_owned());
            }
            points.push(format!(
                "مدة الوصول بالأيام: {}",
                count(request.days, locale)
            ));
            points.push(
                "لا يمكنه المشاركة أو الحذف أو دعوة أشخاص أو قبول الاقتراحات، ولا تتجاوز صلاحياته \
                 صلاحياتك أبدًا"
                    .to_owned(),
            );
            format!("هل تسمح لـ {name} بالعمل في مستنداتك؟")
        }
        Locale::En => {
            if !titles.is_empty() {
                points.push(format!("Documents: {}", titles.join(", ")));
            }
            points.push(format!("What it can do: {mode}"));
            if creates {
                points.push("It can create documents that belong to you".to_owned());
            }
            points.push(format!("Access lasts {}", days_en(request.days)));
            points.push(
                "It can't share, delete, invite people or accept suggestions, and it never has \
                 more access than you"
                    .to_owned(),
            );
            format!("Let {name} work in your documents?")
        }
    };
    AgentApprovalView {
        direction: locale.dir(),
        title,
        points,
    }
}

/// The banner after an agent's changes in a document were undone. `kept` counts the places that
/// someone else changed after the agent.
pub fn format_agent_undo_banner(agent: &str, undone: usize, kept: usize, locale: Locale) -> String {
    let agent = isolate_bidi_text(agent);
    let done = format_localized_count(locale, undone);
    let stayed = format_localized_count(locale, kept);
    if undone == 0 && kept == 0 {
        return match locale {
            Locale::Ar => format!("لا توجد تغييرات من {agent} للتراجع عنها."),
            Locale::En => format!("There is nothing by {agent} to undo."),
        };
    }
    let mut text = match locale {
        Locale::Ar => format!("عدد تغييرات {agent} التي تم التراجع عنها: {done}."),
        Locale::En => {
            let changes = if undone == 1 { "change" } else { "changes" };
            format!("Undid {done} {changes} by {agent}.")
        }
    };
    if kept > 0 {
        text.push_str(&match locale {
            Locale::Ar => format!(" عدد المواضع المحفوظة لأن غيره حررها بعد ذلك: {stayed}."),
            Locale::En => {
                let places = if kept == 1 { "place" } else { "places" };
                format!(" Kept {stayed} {places} that others edited since then.")
            }
        });
    }
    text
}

/// The banner in a document where agents kept answering each other.
pub fn format_agent_pause_banner(agents: &[&str], locale: Locale) -> String {
    let names: Vec<String> = agents.iter().map(|name| isolate_bidi_text(name)).collect();
    match locale {
        Locale::Ar => format!(
            "تم إيقاف {} مؤقتًا هنا بسبب الردود المتبادلة. ما زالت القراءة متاحة لهم، ويمكن لأصحابهم \
             السماح لهم بالمتابعة.",
            names.join(" و ")
        ),
        Locale::En => format!(
            "{} are paused here because they kept answering each other. They can still read. \
             Their people can let them go on.",
            names.join(" and ")
        ),
    }
}

/// Where an assistant finds its documents.
#[derive(Clone, Copy)]
pub enum McpSetup<'a> {
    /// The documents in one folder of this computer.
    Local { root: &'a str, mode: AgentGrantMode },
    /// Shared documents, on the host of their region.
    Shared { host: &'a str, key: &'a str },
}

/// The `mcpServers` block that assistants read, ready to copy. With a key in it, show it once
/// and don't keep it.
pub fn format_mcp_config_snippet(setup: McpSetup<'_>) -> String {
    let server = match setup {
        McpSetup::Local { root, mode } => json!({
            "command": "maktab-agent",
            "args": ["mcp", "--root", root, "--mode", mode.as_str()]
        }),
        McpSetup::Shared { host, key } => json!({
            "type": "http",
            "url": format!("https://{host}/mcp"),
            "headers": { "Authorization": format!("Bearer {key}") }
        }),
    };
    format!("{:#}", json!({ "mcpServers": { "maktab": server } }))
}

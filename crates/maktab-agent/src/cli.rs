//! The command line: `maktab-agent mcp` for agents that speak MCP, and one command for each
//! tool for scripts.
use crate::{
    logging, mcp,
    workspace::{LocalGrant, Surface, Workspace},
};
use maktab_protocol::{
    agents::{AgentError, AgentGrantMode, AgentTool},
    ActorId,
};
use serde_json::{Map, Number, Value};
use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};
use uuid::Uuid;

/// Largest value taken from a file or from standard input.
const MAX_VALUE_BYTES: u64 = 16 * 1024 * 1024;

/// How the value of an option becomes an argument of the tool.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Text,
    Number,
    /// JSON text, `@file`, or `-` for standard input.
    Json,
    /// An id, or a path below the folder.
    Document,
}

struct Field {
    option: &'static str,
    argument: &'static str,
    kind: Kind,
}

struct Command {
    name: &'static str,
    tool: AgentTool,
    fields: &'static [Field],
}

const fn field(option: &'static str, argument: &'static str, kind: Kind) -> Field {
    Field {
        option,
        argument,
        kind,
    }
}

const DOCUMENT: Field = field("document", "document_id", Kind::Document);
const REVISION: Field = field("revision", "expected_revision", Kind::Text);
const THREAD: Field = field("thread", "thread_id", Kind::Text);
const BODY: Field = field("body", "body", Kind::Text);
const LIMIT: Field = field("limit", "limit", Kind::Number);
const CHANGE: Field = field("change", "change", Kind::Json);
const STYLE: Field = field("style", "style", Kind::Json);

const COMMANDS: &[Command] = &[
    Command {
        name: "list",
        tool: AgentTool::ListDocuments,
        fields: &[field("app", "app", Kind::Text)],
    },
    Command {
        name: "create",
        tool: AgentTool::CreateDocument,
        fields: &[
            field("title", "title", Kind::Text),
            field("seed", "seed", Kind::Json),
            field("format", "format", Kind::Text),
        ],
    },
    Command {
        name: "outline",
        tool: AgentTool::ReadOutline,
        fields: &[DOCUMENT],
    },
    Command {
        name: "read",
        tool: AgentTool::ReadPart,
        fields: &[DOCUMENT, field("part", "part", Kind::Json)],
    },
    Command {
        name: "search",
        tool: AgentTool::SearchDocument,
        fields: &[DOCUMENT, field("query", "query", Kind::Text), LIMIT],
    },
    Command {
        name: "update",
        tool: AgentTool::ApplyChange,
        fields: &[DOCUMENT, REVISION, CHANGE],
    },
    Command {
        name: "suggest",
        tool: AgentTool::SuggestChange,
        fields: &[
            DOCUMENT,
            REVISION,
            CHANGE,
            STYLE,
            field("note", "note", Kind::Text),
        ],
    },
    Command {
        name: "suggestions",
        tool: AgentTool::ListSuggestions,
        fields: &[DOCUMENT],
    },
    Command {
        name: "style",
        tool: AgentTool::ApplyStyle,
        fields: &[DOCUMENT, REVISION, STYLE],
    },
    Command {
        name: "comments",
        tool: AgentTool::ListComments,
        fields: &[DOCUMENT],
    },
    Command {
        name: "comment",
        tool: AgentTool::AddComment,
        fields: &[DOCUMENT, field("target", "target", Kind::Json), BODY],
    },
    Command {
        name: "reply",
        tool: AgentTool::ReplyComment,
        fields: &[DOCUMENT, THREAD, BODY],
    },
    Command {
        name: "resolve",
        tool: AgentTool::ResolveComment,
        fields: &[
            DOCUMENT,
            THREAD,
            field("thread-revision", "expected_thread_revision", Kind::Number),
        ],
    },
    Command {
        name: "history",
        tool: AgentTool::ReadHistory,
        fields: &[DOCUMENT, LIMIT, field("before", "before_lsn", Kind::Number)],
    },
    Command {
        name: "undo",
        tool: AgentTool::UndoAgentChanges,
        fields: &[
            DOCUMENT,
            field("group", "action_group", Kind::Text),
            field("since", "since_lsn", Kind::Number),
        ],
    },
];

/// Options of every command.
const COMMON: [&str; 5] = ["root", "mode", "agent-id", "agent-name", "log-file"];
/// Options without a value.
const SWITCHES: [&str; 2] = ["allow-create", "reopen"];

/// Why a command ended without a result.
#[derive(Debug)]
pub enum Failure {
    /// The command line is wrong. The text says why.
    Usage(String),
    /// The workspace refused the request.
    Refused(AgentError),
    /// Input or output failed.
    Io(io::Error),
}

impl From<AgentError> for Failure {
    fn from(error: AgentError) -> Self {
        Self::Refused(error)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn usage(why: impl Into<String>) -> Failure {
    Failure::Usage(why.into())
}

/// How to use the program.
pub fn help() -> String {
    let mut text = String::from(
        "maktab-agent: agent tools for the documents in one folder\n\n\
         maktab-agent mcp --root <DIR> [options]\n    \
         Serve MCP on standard input and output.\n",
    );
    for command in COMMANDS {
        let _ = write!(text, "maktab-agent {} --root <DIR>", command.name);
        for field in command.fields {
            let value = match field.kind {
                Kind::Text => "TEXT",
                Kind::Number => "NUMBER",
                Kind::Json => "JSON|@FILE|-",
                Kind::Document => "ID|PATH",
            };
            let _ = write!(text, " --{} <{value}>", field.option);
        }
        if command.tool == AgentTool::ResolveComment {
            text.push_str(" [--reopen]");
        }
        let _ = write!(text, "\n    {}\n", command.tool.description_en());
    }
    text.push_str(
        "maktab-agent resume --root <DIR> --document <ID|PATH>\n    \
         For people, in a terminal: let paused agents work on a document again.\n\n\
         Options:\n  \
         --mode <read|comment|suggest|edit>  What the agent may do. Default: suggest.\n  \
         --allow-create                      Let it create documents. Also needs --mode edit.\n  \
         --agent-name <NAME>                 The name people see in the history.\n  \
         --agent-id <UUID>                   Default: always the same id for the same name.\n  \
         --log-file <PATH>                   Default: <DIR>/.maktab-logs/maktab-agent.log\n",
    );
    text
}

/// The options of a command line.
struct Options(BTreeMap<String, String>);

impl Options {
    fn read(args: &[String], allowed: &[&str]) -> Result<Self, Failure> {
        let mut found = BTreeMap::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let option = arg.strip_prefix("--").unwrap_or_default();
            if !allowed.contains(&option) {
                return Err(usage(format!("unknown option {arg}")));
            }
            let value = if SWITCHES.contains(&option) {
                String::new()
            } else {
                let value = args.next();
                value
                    .ok_or_else(|| usage(format!("--{option} needs a value")))?
                    .clone()
            };
            if found.insert(option.to_owned(), value).is_some() {
                return Err(usage(format!("--{option} is there twice")));
            }
        }
        Ok(Self(found))
    }

    fn get(&self, option: &str) -> Option<&str> {
        self.0.get(option).map(String::as_str)
    }

    fn has(&self, option: &str) -> bool {
        self.0.contains_key(option)
    }

    fn workspace(&self) -> Result<Workspace, Failure> {
        let root = self.get("root").ok_or_else(|| usage("--root is missing"))?;
        let mut grant = LocalGrant::new(self.get("agent-name").unwrap_or("Local agent"))?;
        if let Some(mode) = self.get("mode") {
            grant.mode = AgentGrantMode::from_code(mode)
                .ok_or_else(|| usage("--mode is read, comment, suggest or edit"))?;
        }
        if let Some(id) = self.get("agent-id") {
            let id = Uuid::parse_str(id).ok().filter(|id| !id.is_nil());
            grant.agent_id = ActorId(id.ok_or_else(|| usage("--agent-id is not a UUID"))?);
        }
        grant.allow_create = self.has("allow-create");
        Ok(Workspace::open(Path::new(root), grant)?)
    }

    fn log_path(&self, workspace: &Workspace) -> PathBuf {
        self.get("log-file")
            .map_or_else(|| logging::default_path(workspace.root()), PathBuf::from)
    }
}

/// The JSON in an option: the text itself, `@file`, or `-` for standard input.
fn json(value: &str, input: &mut dyn BufRead) -> Result<Value, Failure> {
    let mut text = String::new();
    if value == "-" {
        input.take(MAX_VALUE_BYTES).read_to_string(&mut text)?;
    } else if let Some(path) = value.strip_prefix('@') {
        let file = fs::File::open(path)?;
        file.take(MAX_VALUE_BYTES).read_to_string(&mut text)?;
    } else {
        value.clone_into(&mut text);
    }
    serde_json::from_str(&text).map_err(|_| usage("the value is not valid JSON"))
}

fn argument(
    kind: Kind,
    value: &str,
    workspace: &Workspace,
    input: &mut dyn BufRead,
) -> Result<Value, Failure> {
    Ok(match kind {
        Kind::Text => value.into(),
        Kind::Number => {
            let number = value.parse::<u64>();
            let number = number.map_err(|_| usage("a number is needed"))?;
            Value::Number(Number::from(number))
        }
        Kind::Json => json(value, input)?,
        Kind::Document => workspace.find(value)?.0.to_string().into(),
    })
}

/// Run one command line, without the name of the program.
pub fn run(
    args: &[String],
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<(), Failure> {
    let (name, args) = args.split_first().ok_or_else(|| usage("no command"))?;
    if matches!(name.as_str(), "help" | "--help" | "-h") {
        output.write_all(help().as_bytes())?;
        return Ok(());
    }
    let mut allowed = COMMON.to_vec();
    allowed.push("allow-create");
    if name == "mcp" {
        let options = Options::read(args, &allowed)?;
        let workspace = options.workspace()?;
        logging::init(&options.log_path(&workspace))?;
        tracing::info!(
            name: "agent.grant.create",
            agent_id = workspace.grant().agent_id.0.as_u128(),
            mode = workspace.grant().mode.as_str(),
            "agent allowed"
        );
        return Ok(mcp::serve(&workspace, input, output)?);
    }
    if name == "resume" {
        allowed.push("document");
        let options = Options::read(args, &allowed)?;
        // Agents start programs without a terminal, so they can't end their own pause.
        if !io::stdin().is_terminal() {
            return Err(usage("a person must run this in a terminal"));
        }
        let document = options.get("document");
        let document = document.ok_or_else(|| usage("--document is missing"))?;
        let workspace = options.workspace()?;
        workspace.resume_agents(workspace.find(document)?)?;
        return Ok(());
    }
    let command = COMMANDS
        .iter()
        .find(|command| command.name == name)
        .ok_or_else(|| usage(format!("unknown command {name}")))?;
    allowed.extend(command.fields.iter().map(|field| field.option));
    let is_resolve = command.tool == AgentTool::ResolveComment;
    if is_resolve {
        allowed.push("reopen");
    }
    let options = Options::read(args, &allowed)?;
    let workspace = options.workspace()?;
    logging::init(&options.log_path(&workspace))?;
    let mut arguments = Map::new();
    for field in command.fields {
        if let Some(value) = options.get(field.option) {
            let value = argument(field.kind, value, &workspace, input)?;
            arguments.insert(field.argument.to_owned(), value);
        }
    }
    if is_resolve {
        let resolved = !options.has("reopen");
        arguments.insert("resolved".to_owned(), resolved.into());
    }
    let tool = command.tool.as_str();
    let reply = workspace.request(Surface::Cli, tool, Value::Object(arguments))?;
    serde_json::to_writer_pretty(&mut *output, &reply).map_err(io::Error::from)?;
    output.write_all(b"\n")?;
    Ok(())
}

/// The program: results go to standard output, refusals to standard error.
pub fn main() -> ExitCode {
    // What an engine says when it fails may quote the document.
    std::panic::set_hook(Box::new(|_| {
        let _ = writeln!(
            io::stderr(),
            "maktab-agent: a document could not be processed"
        );
    }));
    let args: Option<Vec<String>> = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().ok())
        .collect();
    let done = args
        .ok_or_else(|| usage("the command line is not valid text"))
        .and_then(|args| run(&args, &mut io::stdin().lock(), &mut io::stdout().lock()));
    let mut errors = io::stderr();
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Refused(error)) => {
            let text = serde_json::to_string(&error).unwrap_or_default();
            let _ = writeln!(errors, "{text}");
            ExitCode::from(1)
        }
        Err(Failure::Io(_)) => {
            let _ = writeln!(errors, "maktab-agent: a file or the output can't be used");
            ExitCode::from(1)
        }
        Err(Failure::Usage(why)) => {
            let _ = writeln!(errors, "maktab-agent: {why}\nRun `maktab-agent help`.");
            ExitCode::from(2)
        }
    }
}

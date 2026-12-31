//! Unified command registry shared by menus, toolbar buttons, and keyboard shortcuts.
//!
//! Suppresses all shortcut dispatch while an IME composition session is active so Arabic
//! or CJK preedit never triggers Open, Save, or launcher shortcuts.

use maktab_protocol::web::WebEngine;
use std::collections::BTreeSet;

/// Enumerated shell commands routed through the command registry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CommandId {
    OpenFile,
    SaveCopy,
    KeepEditing,
    SwitchLanguage,
    BackToLauncher,
    LaunchEngine(WebEngine),
    RestartSession,
    SaveRecoveryCopy,
    OpenCommandPalette,
    ToggleTheme,
}

/// Keyboard shortcut descriptor (display label stays isolated LTR).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Shortcut {
    pub require_primary_mod: bool,
    pub key: &'static str,
    pub display_label: &'static str,
    pub allow_inside_editor: bool,
}

/// Normalized keyboard input passed into the command dispatcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyEventInput<'a> {
    pub key: &'a str,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    pub is_composing: bool,
    pub in_editor: bool,
}

/// Live shell context used to compute command enablement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommandContext {
    pub has_document: bool,
    pub can_export: bool,
    pub is_dirty: bool,
    pub is_saving: bool,
    pub is_recovering: bool,
    pub is_composing: bool,
    pub modal_open: bool,
}

/// Static shortcut binding table for the anonymous web shell.
pub const SHORTCUT_BINDINGS: [(CommandId, Shortcut); 10] = [
    (
        CommandId::OpenFile,
        Shortcut {
            require_primary_mod: true,
            key: "o",
            display_label: "Ctrl+O",
            allow_inside_editor: true,
        },
    ),
    (
        CommandId::SaveCopy,
        Shortcut {
            require_primary_mod: true,
            key: "s",
            display_label: "Ctrl+S",
            allow_inside_editor: true,
        },
    ),
    (
        CommandId::KeepEditing,
        Shortcut {
            require_primary_mod: true,
            key: "e",
            display_label: "Ctrl+E",
            allow_inside_editor: true,
        },
    ),
    (
        CommandId::SwitchLanguage,
        Shortcut {
            require_primary_mod: true,
            key: "l",
            display_label: "Ctrl+L",
            allow_inside_editor: true,
        },
    ),
    (
        CommandId::OpenCommandPalette,
        Shortcut {
            require_primary_mod: true,
            key: "k",
            display_label: "Ctrl+K",
            allow_inside_editor: true,
        },
    ),
    (
        CommandId::LaunchEngine(WebEngine::Wathaeq),
        Shortcut {
            require_primary_mod: false,
            key: "1",
            display_label: "1",
            allow_inside_editor: false,
        },
    ),
    (
        CommandId::LaunchEngine(WebEngine::Nosos),
        Shortcut {
            require_primary_mod: false,
            key: "2",
            display_label: "2",
            allow_inside_editor: false,
        },
    ),
    (
        CommandId::LaunchEngine(WebEngine::Jadawel),
        Shortcut {
            require_primary_mod: false,
            key: "3",
            display_label: "3",
            allow_inside_editor: false,
        },
    ),
    (
        CommandId::LaunchEngine(WebEngine::Shara2e7),
        Shortcut {
            require_primary_mod: false,
            key: "4",
            display_label: "4",
            allow_inside_editor: false,
        },
    ),
    (
        CommandId::LaunchEngine(WebEngine::Rosoom),
        Shortcut {
            require_primary_mod: false,
            key: "5",
            display_label: "5",
            allow_inside_editor: false,
        },
    ),
];

/// Return whether a command can execute in the current shell context.
pub const fn is_command_enabled(cmd: CommandId, ctx: CommandContext) -> bool {
    if ctx.is_composing {
        return false;
    }
    match cmd {
        CommandId::OpenFile => !ctx.is_saving && !ctx.modal_open,
        CommandId::SaveCopy => {
            ctx.has_document
                && ctx.can_export
                && !ctx.is_saving
                && !ctx.is_recovering
                && !ctx.modal_open
        }
        CommandId::KeepEditing => !ctx.is_saving && !ctx.modal_open,
        CommandId::SwitchLanguage | CommandId::ToggleTheme => true,
        CommandId::OpenCommandPalette => !ctx.modal_open,
        CommandId::BackToLauncher => ctx.has_document && !ctx.is_saving && !ctx.modal_open,
        CommandId::LaunchEngine(_) => !ctx.is_saving && !ctx.modal_open,
        CommandId::RestartSession | CommandId::SaveRecoveryCopy => {
            ctx.is_recovering && !ctx.modal_open
        }
    }
}

/// Why nothing can be saved at this moment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SaveBlock {
    /// A word is still being composed.
    UnfinishedWord,
    /// The text on screen could not be recorded.
    Unrecorded,
    /// The question about unsaved edits is open.
    Question,
    /// The session stopped. It is started again, or saved as a recovery copy.
    Recovering,
    /// A file is being opened or saved.
    Busy,
    /// The same, but a save asked for before waits already and goes on by itself.
    Waiting,
}

/// Why a save that is asked for now cannot start, if so. The shell holds text it could not
/// record back in the same way as a word being composed (`ctx.is_composing`). `word` says
/// whether there really is one, and `waits` whether an earlier save waits already.
pub const fn save_block(
    ctx: CommandContext,
    word: bool,
    busy: bool,
    waits: bool,
) -> Option<SaveBlock> {
    if ctx.is_composing {
        return Some(if word {
            SaveBlock::UnfinishedWord
        } else {
            SaveBlock::Unrecorded
        });
    }
    if ctx.modal_open {
        Some(SaveBlock::Question)
    } else if ctx.is_recovering {
        Some(SaveBlock::Recovering)
    } else if busy || ctx.is_saving {
        Some(if waits {
            SaveBlock::Waiting
        } else {
            SaveBlock::Busy
        })
    } else {
        None
    }
}

/// Dispatch a keyboard event to an enabled shell command, or `None` when ignored.
///
/// Strictly suppresses all command dispatch while `input.is_composing` or `ctx.is_composing`
/// is true (including Enter, Ctrl/Cmd+O, Ctrl/Cmd+S, and digit shortcuts).
pub fn dispatch_keyboard_shortcut(
    input: KeyEventInput<'_>,
    ctx: CommandContext,
) -> Option<CommandId> {
    if input.is_composing || ctx.is_composing || input.alt {
        return None;
    }
    let primary_mod = input.ctrl || input.meta;
    let normalized = input.key.to_ascii_lowercase();

    for (cmd, binding) in SHORTCUT_BINDINGS {
        if binding.require_primary_mod != primary_mod {
            continue;
        }
        // A plain key is text wherever a document is open or a field has the focus. It
        // starts an app only on the launcher itself.
        if !primary_mod
            && (input.shift
                || (input.in_editor || ctx.has_document) && !binding.allow_inside_editor)
        {
            continue;
        }
        if normalized == binding.key && is_command_enabled(cmd, ctx) {
            return Some(cmd);
        }
    }
    None
}

/// Verify that no two commands bind the same `(require_primary_mod, key)` shortcut.
pub fn verify_no_duplicate_shortcuts() -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (cmd, binding) in SHORTCUT_BINDINGS {
        let key = (binding.require_primary_mod, binding.key);
        if !seen.insert(key) {
            return Err(format!(
                "duplicate shortcut binding for {:?}: mod={} key={}",
                cmd, binding.require_primary_mod, binding.key
            ));
        }
    }
    Ok(())
}

/// The key a Ctrl or Cmd shortcut is matched on. A Latin layout gives its own letter,
/// so a French Ctrl+Z is still undo. Any other layout, such as Arabic, gives letters
/// no shortcut uses, so the physical key decides: Ctrl+B is bold under every layout.
pub fn shortcut_key<'a>(key: &'a str, code: &'a str) -> &'a str {
    if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
        return key;
    }
    code.strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
        .filter(|rest| rest.len() == 1)
        .unwrap_or(key)
}

/// A key that takes back the last step of a document, or makes it again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepKey {
    Undo,
    Redo,
}

/// Presses of Undo and Redo that came while an answer was on its way. Whether there is
/// another step is only known with that answer, so they are done after it, one by one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StepLine(Vec<StepKey>);

impl StepLine {
    /// A press of `key`. True to do it now. `on`: the document has such a step. `waits`: an
    /// answer it depends on is on its way. A key that is held down (`repeats`) does not
    /// get in line.
    pub fn asks(&mut self, key: StepKey, on: bool, waits: bool, repeats: bool) -> bool {
        if waits || !self.0.is_empty() {
            if !repeats {
                self.0.push(key);
            }
            return false;
        }
        on
    }

    pub fn first(&self) -> Option<StepKey> {
        self.0.first().copied()
    }

    /// The first press in line, now that its answer is there. If the document has no such
    /// step (`on`), it and the ones after it are forgotten.
    pub fn next(&mut self, on: bool) -> Option<StepKey> {
        if !on {
            self.clear();
        }
        (!self.0.is_empty()).then(|| self.0.remove(0))
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Ctrl+Z and Ctrl+Y or Ctrl+Shift+Z, on a Mac with Cmd. Cmd+Y is the browser's own there.
pub fn step_key(input: KeyEventInput<'_>, code: &str) -> Option<StepKey> {
    if input.is_composing || input.alt || input.ctrl == input.meta {
        return None;
    }
    match shortcut_key(input.key, code) {
        "z" | "Z" if input.shift => Some(StepKey::Redo),
        "z" | "Z" => Some(StepKey::Undo),
        "y" | "Y" if input.ctrl && !input.shift => Some(StepKey::Redo),
        _ => None,
    }
}

/// Display label of a command's keyboard shortcut, if it has one.
pub fn shortcut_label(cmd: CommandId) -> Option<&'static str> {
    SHORTCUT_BINDINGS
        .iter()
        .find(|(bound, _)| *bound == cmd)
        .map(|(_, binding)| binding.display_label)
}

/// Whether a command-palette entry matches the typed query (case-insensitive substring,
/// ignoring surrounding whitespace; an empty query matches everything).
pub fn palette_matches(label: &str, query: &str) -> bool {
    let query = query.trim();
    // Labels are Arabic, which has no capitals, or English.
    query.is_empty()
        || label
            .to_ascii_lowercase()
            .contains(&query.to_ascii_lowercase())
}

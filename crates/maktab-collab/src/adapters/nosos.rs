#![deny(unsafe_code)]
use super::Block;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Affinity {
    Leading,
    Trailing,
}
pub struct Endpoint {
    pub sticky: u64,
    pub affinity: Affinity,
}
impl Endpoint {
    /// Resolve an opaque native StickyIndex handle only after composition commits.
    pub fn resolve(
        &self,
        generation: u64,
        current: u64,
        composing: bool,
        lookup: impl FnOnce(u64) -> Option<usize>,
    ) -> Result<(usize, Affinity), Block> {
        if composing || generation != current {
            return Err(Block::Conflict);
        }
        lookup(self.sticky)
            .map(|offset| (offset, self.affinity))
            .ok_or(Block::Orphaned)
    }
}
#[derive(Clone, Copy)]
pub enum Role {
    Owner,
    Editor,
    Commenter,
    Viewer,
}
pub enum Mode {
    Editing,
    Suggesting,
    Viewing,
}
impl Role {
    pub fn permits(self, mode: Mode) -> bool {
        match mode {
            Mode::Editing => matches!(self, Self::Owner | Self::Editor),
            Mode::Suggesting => !matches!(self, Self::Viewer),
            Mode::Viewing => true,
        }
    }
}
pub enum Kind {
    Insert,
    Delete,
    Format,
}
pub struct Proposal {
    pub id: u64,
    pub thread: u64,
    pub author: u64,
    pub kind: Kind,
}
#[derive(Clone, Copy)]
pub enum Decision {
    Accept,
    Reject,
}
#[derive(Default)]
pub struct Suggestions(BTreeMap<u64, Proposal>);
impl Suggestions {
    pub fn propose(&mut self, role: Role, p: Proposal) -> Result<(), Block> {
        if !role.permits(Mode::Suggesting) {
            return Err(Block::Protected);
        }
        if [p.id, p.thread, p.author].contains(&0) || self.0.contains_key(&p.id) {
            return Err(Block::Invalid);
        }
        self.0.insert(p.id, p);
        Ok(())
    }
    /// Stage the returned decisions with the native edit in the same transaction.
    pub fn review(
        &mut self,
        role: Role,
        ids: &[u64],
        decision: Decision,
    ) -> Result<Vec<(Proposal, Decision)>, Block> {
        let allowed = role.permits(Mode::Editing);
        tracing::info!(name:"suggestion.guard",allowed,bulk=ids.len()>1);
        if !allowed {
            return Err(Block::Protected);
        }
        let mut seen = BTreeSet::new();
        if ids.is_empty()
            || ids
                .iter()
                .any(|id| !seen.insert(*id) || !self.0.contains_key(id))
        {
            return Err(Block::Conflict);
        }
        Ok(ids
            .iter()
            .map(|id| {
                (
                    self.0.remove(id).expect("validated unique proposal"),
                    decision,
                )
            })
            .collect())
    }
}
pub fn docx_guard(tracked: bool, arabic: bool) -> Result<(), &'static str> {
    if !tracked {
        return Ok(());
    }
    Err(if arabic {
        "تعذر حفظ التغييرات المتعقبة. احتفظ بالنسخة الأصلية واحفظ نسخة استرداد."
    } else {
        "Cannot preserve tracked changes. Keep the original and save a recovery copy."
    })
}

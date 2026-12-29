//! The ordered record of changes and the selective undo of one agent's changes.
//!
//! A target is a path of positions, such as `block/3/row/1/col/2`. Positions move when blocks,
//! rows or slides are added or removed, so every entry says how it moved its neighbours, and
//! undo follows an old target through all later entries to where it is now.
use super::{ContentMutation, StylePatch};
use crate::{auth::UnixTime, comments::CommentThread, ActorId};
use alloc::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! axes {
    ($($variant:ident => $code:literal),+ $(,)?) => {
        /// What a position counts.
        #[derive(
            Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
        )]
        pub enum Axis {
            $(#[serde(rename = $code)] $variant),+
        }

        impl Axis {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                match code {
                    $($code => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

axes! {
    Block => "block",
    Sheet => "sheet",
    Row => "row",
    Col => "col",
    Slide => "slide",
    Shape => "shape",
    Page => "page",
    Node => "node",
    Edge => "edge",
    Annotation => "annotation",
    Name => "name",
    Notes => "notes",
    Background => "background",
    Size => "size",
}

/// A place in one document. The empty path is the whole document.
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TargetPath(Vec<(Axis, u32)>);

/// A target that isn't a list of `axis/index` pairs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidTarget;

impl fmt::Display for InvalidTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid target")
    }
}

impl core::error::Error for InvalidTarget {}

impl TargetPath {
    pub const ROOT: Self = Self(Vec::new());

    pub fn new(axis: Axis, index: u32) -> Self {
        Self(alloc::vec![(axis, index)])
    }

    /// The place `index` along `axis` inside this one.
    #[must_use]
    pub fn at(&self, axis: Axis, index: u32) -> Self {
        let mut steps = self.0.clone();
        steps.push((axis, index));
        Self(steps)
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn steps(&self) -> &[(Axis, u32)] {
        &self.0
    }

    /// The first position along `axis`.
    pub fn index(&self, axis: Axis) -> Option<u32> {
        self.0.iter().find(|(a, _)| *a == axis).map(|(_, i)| *i)
    }

    pub fn last(&self) -> Option<(Axis, u32)> {
        self.0.last().copied()
    }

    pub fn parent(&self) -> Self {
        let mut steps = self.0.clone();
        steps.pop();
        Self(steps)
    }

    /// Where `axis` is counted below `parent`: a column of a sheet is reached through its row.
    fn step_below(&self, parent: &Self, axis: Axis) -> Option<usize> {
        if !self.0.starts_with(&parent.0) {
            return None;
        }
        self.0[parent.0.len()..]
            .iter()
            .position(|(a, _)| *a == axis)
            .map(|at| at + parent.0.len())
    }

    /// Whether `other` is in one of the `span` places that start here.
    pub fn contains(&self, span: u32, other: &Self) -> bool {
        let Some((axis, index)) = self.last() else {
            return true;
        };
        other
            .step_below(&self.parent(), axis)
            .is_some_and(|at| (index..index.saturating_add(span.max(1))).contains(&other.0[at].1))
    }

    /// Whether either place holds the other.
    pub fn overlaps(&self, span: u32, other: &Self, other_span: u32) -> bool {
        self.contains(span, other) || other.contains(other_span, self)
    }
}

impl fmt::Display for TargetPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, (axis, index)) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str("/")?;
            }
            write!(f, "{}/{index}", axis.as_str())?;
        }
        Ok(())
    }
}

impl From<TargetPath> for String {
    fn from(path: TargetPath) -> Self {
        path.to_string()
    }
}

impl TryFrom<String> for TargetPath {
    type Error = InvalidTarget;

    fn try_from(text: String) -> Result<Self, InvalidTarget> {
        text.as_str().parse()
    }
}

impl core::str::FromStr for TargetPath {
    type Err = InvalidTarget;

    fn from_str(text: &str) -> Result<Self, InvalidTarget> {
        let mut steps = Vec::new();
        if text.is_empty() {
            return Ok(Self(steps));
        }
        let mut parts = text.split('/');
        while let Some(axis) = parts.next() {
            let axis = Axis::from_code(axis).ok_or(InvalidTarget)?;
            let index = parts.next().ok_or(InvalidTarget)?;
            steps.push((axis, index.parse().map_err(|_| InvalidTarget)?));
            if steps.len() > 8 {
                return Err(InvalidTarget);
            }
        }
        Ok(Self(steps))
    }
}

/// How one entry moved the places along one axis.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shift {
    pub parent: TargetPath,
    pub axis: Axis,
    pub how: ShiftKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShiftKind {
    /// `removed` places at `at` made room for `inserted` new ones.
    Splice {
        at: u32,
        removed: u32,
        inserted: u32,
    },
    /// Place `i` now holds what was at `order[i]`.
    Order(Vec<u32>),
}

enum Moved {
    To(TargetPath),
    /// Removed, `offset` places after the start of the removed range.
    Removed {
        offset: u32,
        rest: Vec<(Axis, u32)>,
    },
}

impl Shift {
    pub fn splice(parent: TargetPath, axis: Axis, at: u32, removed: u32, inserted: u32) -> Self {
        Self {
            parent,
            axis,
            how: ShiftKind::Splice {
                at,
                removed,
                inserted,
            },
        }
    }

    pub fn order(parent: TargetPath, axis: Axis, order: Vec<u32>) -> Self {
        Self {
            parent,
            axis,
            how: ShiftKind::Order(order),
        }
    }

    fn same_axis(&self, other: &Self) -> bool {
        self.parent == other.parent && self.axis == other.axis
    }

    /// Follow a place. `gap` marks a path whose last step is the point between two places.
    fn follow(&self, path: &TargetPath, gap: bool) -> Moved {
        let Some(step) = path.step_below(&self.parent, self.axis) else {
            return Moved::To(path.clone());
        };
        let index = path.0[step].1;
        let is_gap = gap && step + 1 == path.0.len();
        let next = match &self.how {
            ShiftKind::Splice {
                at,
                removed,
                inserted,
            } => {
                let end = at.saturating_add(*removed);
                if index < *at || (is_gap && index == *at) {
                    index
                } else if index >= end {
                    index - removed + inserted
                } else if is_gap {
                    *at
                } else {
                    return Moved::Removed {
                        offset: index - at,
                        rest: path.0[step + 1..].to_vec(),
                    };
                }
            }
            ShiftKind::Order(order) => order
                .iter()
                .position(|old| *old == index)
                .map_or(index, |new| new as u32),
        };
        let mut moved = path.clone();
        moved.0[step].1 = next;
        Moved::To(moved)
    }

    /// Whether the shift cuts through the `span` places that start at `path`.
    fn splits(&self, path: &TargetPath, span: u32) -> bool {
        let Some((axis, index)) = path.last() else {
            return false;
        };
        if span < 2 || axis != self.axis || path.parent() != self.parent {
            return false;
        }
        match &self.how {
            ShiftKind::Splice { at, removed, .. } => {
                let end = index.saturating_add(span);
                let cut = at.saturating_add(*removed);
                let holds_all = *at <= index && cut >= end;
                let inside = *at > index && *at < end;
                let overlap = *removed > 0 && *at < end && cut > index;
                !holds_all && (inside || overlap)
            }
            ShiftKind::Order(_) => true,
        }
    }
}

/// The order that puts back what `order` moved.
pub fn inverse_order(order: &[u32]) -> Vec<u32> {
    let mut inverse = alloc::vec![0u32; order.len()];
    for (new, old) in order.iter().enumerate() {
        if let Some(slot) = inverse.get_mut(*old as usize) {
            *slot = new as u32;
        }
    }
    inverse
}

/// What kind of change an entry records.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    Content,
    Style,
    Suggestion,
    Comment,
    Undo,
}

impl ChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Content => "content",
            Self::Style => "style",
            Self::Suggestion => "suggestion",
            Self::Comment => "comment",
            Self::Undo => "undo",
        }
    }
}

/// What happened to the target itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeEffect {
    Changed,
    Created,
    /// The target is the place where it was.
    Removed,
    /// The places along the target's axis changed order.
    Reordered,
    /// Nothing in the document changed, as with comments and suggestions.
    Noted,
}

/// One change of one place.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub lsn: u64,
    pub action_group: Uuid,
    pub kind: ChangeKind,
    /// The person who made the change, or on whose behalf an agent did.
    pub actor_id: ActorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<ActorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub target: TargetPath,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub span: u32,
    pub effect: ChangeEffect,
    /// Other places this change depends on, such as the two ends of a connector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<TargetPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shifts: Vec<Shift>,
    /// What an engine needs to put the target back. Only that engine reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refers_to_lsn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_by_lsn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_by_agent_id: Option<ActorId>,
    pub at: UnixTime,
}

const fn one() -> u32 {
    1
}

fn is_one(span: &u32) -> bool {
    *span == 1
}

impl HistoryEntry {
    /// A person's change that was seen from outside, without a way to put it back.
    pub fn by_person(
        lsn: u64,
        action_group: Uuid,
        actor_id: ActorId,
        target: TargetPath,
        effect: ChangeEffect,
        at: UnixTime,
    ) -> Self {
        Self {
            lsn,
            action_group,
            kind: ChangeKind::Content,
            actor_id,
            agent_id: None,
            agent_name: None,
            target,
            span: 1,
            effect,
            also: Vec::new(),
            shifts: Vec::new(),
            before: None,
            refers_to_lsn: None,
            caused_by_lsn: None,
            caused_by_agent_id: None,
            at,
        }
    }
}

impl fmt::Debug for HistoryEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HistoryEntry")
            .field("lsn", &self.lsn)
            .field("kind", &self.kind)
            .field("agent_id", &self.agent_id)
            .field("target", &self.target)
            .field("effect", &self.effect)
            .finish_non_exhaustive()
    }
}

/// Which of an agent's changes to undo. Empty means all of them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UndoScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_group: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_lsn: Option<u64>,
}

impl UndoScope {
    pub fn covers(&self, entry: &HistoryEntry) -> bool {
        self.action_group
            .is_none_or(|group| group == entry.action_group)
            && self.since_lsn.is_none_or(|since| entry.lsn >= since)
    }
}

/// A place that undo left alone, and the later change that is kept there.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreservedHumanEdit {
    pub target_key: TargetPath,
    pub human_lsn: u64,
}

/// One step an engine carries out. Steps run in order, and each position counts the steps
/// before it.
#[derive(Clone, PartialEq)]
pub struct RevertStep {
    pub refers_to_lsn: u64,
    pub target: TargetPath,
    pub span: u32,
    /// What the original change did. The engine does the opposite.
    pub effect: ChangeEffect,
    pub before: Option<String>,
    pub shifts: Vec<Shift>,
}

impl fmt::Debug for RevertStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevertStep")
            .field("refers_to_lsn", &self.refers_to_lsn)
            .field("target", &self.target)
            .field("effect", &self.effect)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
pub struct UndoPlan {
    pub steps: Vec<RevertStep>,
    pub preserved: Vec<PreservedHumanEdit>,
}

/// Entries that a later undo entry already put back.
pub fn undone_lsns(journal: &[HistoryEntry]) -> BTreeSet<u64> {
    journal.iter().filter_map(|e| e.refers_to_lsn).collect()
}

enum Place {
    Live(TargetPath),
    Gone {
        by: u64,
        offset: u32,
        rest: Vec<(Axis, u32)>,
    },
}

/// One later change, as seen by a tracker.
struct Event<'a> {
    lsn: u64,
    target: &'a TargetPath,
    span: u32,
    effect: ChangeEffect,
    also: &'a [TargetPath],
    shifts: &'a [Shift],
    refers_to: Option<u64>,
    /// Someone else's change, which must be kept.
    foreign: bool,
}

/// Follows one target through later changes.
struct Tracker {
    place: Place,
    span: u32,
    /// The target is the point where something was removed.
    gap: bool,
    /// Later changes in the target must be kept.
    guarded: bool,
    /// The first later change that must be kept.
    kept: Option<u64>,
}

impl Tracker {
    fn new(entry: &HistoryEntry) -> Self {
        Self {
            place: Place::Live(entry.target.clone()),
            span: entry.span.max(1),
            gap: entry.effect == ChangeEffect::Removed,
            guarded: matches!(entry.effect, ChangeEffect::Changed | ChangeEffect::Created),
            kept: None,
        }
    }

    fn pass(&mut self, event: &Event<'_>) {
        let mut path = match &self.place {
            Place::Live(path) => path.clone(),
            Place::Gone { by, offset, rest } => {
                if event.refers_to == Some(*by) {
                    // The removed range is back, so the place inside it is back too.
                    let mut steps = event.target.0.clone();
                    if let Some(last) = steps.last_mut() {
                        last.1 = last.1.saturating_add(*offset);
                    }
                    steps.extend_from_slice(rest);
                    self.place = Place::Live(TargetPath(steps));
                }
                return;
            }
        };
        let watch = event.foreign && self.guarded;
        let mut kept = watch
            && event.effect == ChangeEffect::Changed
            && path.overlaps(self.span, event.target, event.span);
        for shift in event.shifts {
            kept |= watch && shift.splits(&path, self.span);
            match shift.follow(&path, self.gap) {
                Moved::To(next) => path = next,
                Moved::Removed { offset, rest } => {
                    self.place = Place::Gone {
                        by: event.lsn,
                        offset,
                        rest,
                    };
                    if kept {
                        self.kept.get_or_insert(event.lsn);
                    }
                    return;
                }
            }
        }
        if watch {
            kept |= event.effect == ChangeEffect::Created && path.contains(self.span, event.target);
            kept |= event
                .also
                .iter()
                .any(|place| path.contains(self.span, place));
        }
        self.place = Place::Live(path);
        if kept {
            self.kept.get_or_insert(event.lsn);
        }
    }

    fn follow_entry(&mut self, entry: &HistoryEntry, foreign: bool) {
        self.pass(&Event {
            lsn: entry.lsn,
            target: &entry.target,
            span: entry.span,
            effect: entry.effect,
            also: &entry.also,
            shifts: &entry.shifts,
            refers_to: entry.refers_to_lsn,
            foreign,
        });
    }
}

/// Where a target recorded at `lsn` is now, or `None` when it was removed.
pub fn current_place(
    journal: &[HistoryEntry],
    target: &TargetPath,
    lsn: u64,
) -> Option<TargetPath> {
    let mut tracker = Tracker {
        place: Place::Live(target.clone()),
        span: 1,
        gap: false,
        guarded: false,
        kept: None,
    };
    for entry in journal.iter().filter(|e| e.lsn > lsn) {
        tracker.follow_entry(entry, false);
    }
    match tracker.place {
        Place::Live(path) => Some(path),
        Place::Gone { .. } => None,
    }
}

/// Plan the undo of an agent's content and style changes, newest first.
///
/// A place that anyone else changed later stays as it is and is reported. So does a container
/// the agent made that now holds someone else's work.
pub fn plan_undo(journal: &[HistoryEntry], agent: ActorId, scope: &UndoScope) -> UndoPlan {
    let undone = undone_lsns(journal);
    let chosen: BTreeSet<u64> = journal
        .iter()
        .filter(|e| {
            e.agent_id == Some(agent)
                && matches!(e.kind, ChangeKind::Content | ChangeKind::Style)
                && e.effect != ChangeEffect::Noted
                && !undone.contains(&e.lsn)
                && scope.covers(e)
        })
        .map(|e| e.lsn)
        .collect();
    let foreign = |e: &HistoryEntry| {
        matches!(e.kind, ChangeKind::Content | ChangeKind::Style)
            && e.effect != ChangeEffect::Noted
            && !undone.contains(&e.lsn)
            && !chosen.contains(&e.lsn)
    };
    // Only these can move a place or claim it.
    let relevant: Vec<(&HistoryEntry, bool)> = journal
        .iter()
        .map(|e| (e, foreign(e)))
        .filter(|(e, foreign)| *foreign || !e.shifts.is_empty())
        .collect();

    let mut plan = UndoPlan::default();
    let mut moving_steps: Vec<usize> = Vec::new();
    let mut reverted = BTreeSet::new();
    for entry in journal.iter().rev().filter(|e| chosen.contains(&e.lsn)) {
        let mut tracker = Tracker::new(entry);
        let start = relevant.partition_point(|(e, _)| e.lsn <= entry.lsn);
        for (later, foreign) in &relevant[start..] {
            tracker.follow_entry(later, *foreign);
        }
        for at in &moving_steps {
            let step = &plan.steps[*at];
            tracker.pass(&Event {
                lsn: 0,
                target: &step.target,
                span: step.span,
                effect: ChangeEffect::Reordered,
                also: &[],
                shifts: &step.shifts,
                refers_to: Some(step.refers_to_lsn),
                foreign: false,
            });
        }
        if entry.effect == ChangeEffect::Reordered {
            // An order can only be put back while the same places exist.
            let blocked = relevant[start..].iter().find(|(later, _)| {
                !undone.contains(&later.lsn)
                    && !reverted.contains(&later.lsn)
                    && later.kind != ChangeKind::Undo
                    && later
                        .shifts
                        .iter()
                        .any(|s| entry.shifts.iter().any(|own| own.same_axis(s)))
            });
            if let Some((later, _)) = blocked {
                tracker.kept.get_or_insert(later.lsn);
            }
        }
        let target = match (tracker.place, tracker.kept) {
            (Place::Live(path), None) => path,
            (Place::Live(path), Some(human_lsn)) => {
                plan.preserved.push(PreservedHumanEdit {
                    target_key: path,
                    human_lsn,
                });
                continue;
            }
            (Place::Gone { by, .. }, kept) => {
                plan.preserved.push(PreservedHumanEdit {
                    target_key: entry.target.clone(),
                    human_lsn: kept.unwrap_or(by),
                });
                continue;
            }
        };
        let span = entry.span.max(1);
        let shifts = match entry.effect {
            ChangeEffect::Changed | ChangeEffect::Noted => Vec::new(),
            ChangeEffect::Reordered => entry
                .shifts
                .iter()
                .filter_map(|shift| match &shift.how {
                    ShiftKind::Order(order) => Some(Shift {
                        how: ShiftKind::Order(inverse_order(order)),
                        ..shift.clone()
                    }),
                    ShiftKind::Splice { .. } => None,
                })
                .collect(),
            ChangeEffect::Created | ChangeEffect::Removed => {
                target.last().map_or_else(Vec::new, |(axis, at)| {
                    let (removed, inserted) = if entry.effect == ChangeEffect::Created {
                        (span, 0)
                    } else {
                        (0, span)
                    };
                    alloc::vec![Shift::splice(target.parent(), axis, at, removed, inserted)]
                })
            }
        };
        if !shifts.is_empty() {
            moving_steps.push(plan.steps.len());
        }
        reverted.insert(entry.lsn);
        plan.steps.push(RevertStep {
            refers_to_lsn: entry.lsn,
            target,
            span,
            effect: entry.effect,
            before: entry.before.clone(),
            shifts,
        });
    }
    plan
}

/// How often agents answered each other on `target` since the last person's change there, and
/// who took part.
pub fn agent_turns(
    journal: &[HistoryEntry],
    target: &TargetPath,
    resumed_lsn: u64,
) -> (usize, BTreeSet<ActorId>) {
    let mut turns = 0;
    let mut agents = BTreeSet::new();
    let mut last = None;
    for entry in journal.iter().rev().take_while(|e| e.lsn > resumed_lsn) {
        if entry.kind == ChangeKind::Undo || !entry.target.overlaps(entry.span, target, 1) {
            continue;
        }
        let Some(agent) = entry.agent_id else {
            break;
        };
        if last.is_some_and(|other| other != agent) {
            turns += 1;
        }
        agents.insert(agent);
        last = Some(agent);
    }
    (turns, agents)
}

/// State of a suggestion. Only people accept or reject.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionState {
    Pending,
    Accepted,
    Rejected,
    /// Taken back by the agent that made it.
    Withdrawn,
}

/// A suggested content or style change. Exactly one of `change` and `style` is present.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionRecord {
    pub suggestion_id: Uuid,
    pub author_id: ActorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<ActorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub state: SuggestionState,
    /// The revision the suggestion was written for.
    pub base_revision: String,
    pub lsn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<ContentMutation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<StylePatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: UnixTime,
}

impl fmt::Debug for SuggestionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuggestionRecord")
            .field("suggestion_id", &self.suggestion_id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Which agent wrote one comment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentMark {
    pub comment_id: Uuid,
    pub agent_id: ActorId,
    pub agent_name: String,
}

/// A comment thread with its place and the agents that wrote in it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewThread {
    pub thread: CommentThread,
    pub target: TargetPath,
    pub lsn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by_agent: Option<ActorId>,
    #[serde(default)]
    pub agents: Vec<AgentMark>,
}

/// Two or more agents that were paused on a document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopPause {
    pub agents: Vec<ActorId>,
    pub target: TargetPath,
    pub at_lsn: u64,
}

/// A place and a digest of what is in it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UnitDigest {
    pub target: TargetPath,
    pub digest: String,
    /// Places this one depends on, such as the two ends of a connector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<TargetPath>,
}

/// What a file held after the last recorded change. `units` is empty when there were too many.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitIndex {
    pub digest: String,
    #[serde(default)]
    pub units: Vec<UnitDigest>,
    #[serde(default)]
    pub complete: bool,
}

/// One change to a document's record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalStep {
    pub entry: HistoryEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ReviewThread>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<SuggestionRecord>,
}

impl JournalStep {
    pub const fn plain(entry: HistoryEntry) -> Self {
        Self {
            entry,
            thread: None,
            suggestion: None,
        }
    }
}

/// History, comments and suggestions of one document. The local app keeps it beside the file,
/// and the server rebuilds it from its journal.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewState {
    #[serde(default)]
    pub journal: Vec<HistoryEntry>,
    #[serde(default)]
    pub threads: Vec<ReviewThread>,
    #[serde(default)]
    pub suggestions: Vec<SuggestionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause: Option<LoopPause>,
    /// Loop turns before this entry no longer count.
    #[serde(default)]
    pub resumed_lsn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<UnitIndex>,
}

impl ReviewState {
    /// The number of the newest entry.
    pub fn seq(&self) -> u64 {
        self.journal.last().map_or(0, |e| e.lsn)
    }

    pub fn absorb(&mut self, step: JournalStep) {
        if let Some(thread) = step.thread {
            let id = thread.thread.thread_id;
            match self.threads.iter_mut().find(|t| t.thread.thread_id == id) {
                Some(old) => *old = thread,
                None => self.threads.push(thread),
            }
        }
        if let Some(suggestion) = step.suggestion {
            let id = suggestion.suggestion_id;
            match self.suggestions.iter_mut().find(|s| s.suggestion_id == id) {
                Some(old) => *old = suggestion,
                None => self.suggestions.push(suggestion),
            }
        }
        self.journal.push(step.entry);
    }

    /// Let paused agents work on this document again.
    pub fn resume(&mut self) {
        self.resumed_lsn = self.seq();
        self.pause = None;
    }
}

/// A difference that was found between two states of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct OutsideChange {
    pub target: TargetPath,
    pub effect: ChangeEffect,
    pub also: Vec<TargetPath>,
    pub shifts: Vec<Shift>,
}

const MAX_OUTSIDE_CHANGES: usize = 1_000;
/// Longest side of a middle part that is matched place by place.
const MAX_MATCHED: usize = 1_500;

fn whole_document() -> Vec<OutsideChange> {
    alloc::vec![OutsideChange {
        target: TargetPath::ROOT,
        effect: ChangeEffect::Changed,
        also: Vec::new(),
        shifts: Vec::new(),
    }]
}

/// What someone changed outside the agent. When that isn't clear, the answer is the whole
/// document, so undo keeps everything it can't be sure about.
pub fn outside_changes(before: &UnitIndex, after: &UnitIndex) -> Vec<OutsideChange> {
    if before.digest == after.digest {
        return Vec::new();
    }
    if !before.complete || !after.complete {
        return whole_document();
    }
    let top = |index: &UnitIndex| -> Vec<UnitDigest> {
        let units = index.units.iter();
        units
            .filter(|u| u.target.steps().len() == 1)
            .cloned()
            .collect()
    };
    let (old, new) = (top(before), top(after));
    let Some((axis, _)) = old.first().or(new.first()).and_then(|u| u.target.last()) else {
        return whole_document();
    };
    let mut changes = Vec::new();
    sequence_changes(
        &TargetPath::ROOT,
        axis,
        &old,
        &new,
        &mut changes,
        &mut |was, is, changes| inner_changes(before, after, &was.target, &is.target, changes),
    );
    if changes.is_empty() || changes.len() > MAX_OUTSIDE_CHANGES {
        return whole_document();
    }
    changes
}

type Pair<'a> = dyn FnMut(&UnitDigest, &UnitDigest, &mut Vec<OutsideChange>) + 'a;

/// Match the places along one axis. Positions below `parent` are old ones, and later positions
/// come first, so each change still finds its place after the ones before it.
fn sequence_changes(
    parent: &TargetPath,
    axis: Axis,
    old: &[UnitDigest],
    new: &[UnitDigest],
    changes: &mut Vec<OutsideChange>,
    pair: &mut Pair<'_>,
) {
    let was: Vec<&str> = old.iter().map(|u| u.digest.as_str()).collect();
    let is: Vec<&str> = new.iter().map(|u| u.digest.as_str()).collect();
    for (from, removed, at, inserted) in splices(&was, &is).into_iter().rev() {
        let paired = removed.min(inserted);
        for extra in (paired..removed).rev() {
            let place = (from + extra) as u32;
            changes.push(OutsideChange {
                target: parent.at(axis, place),
                effect: ChangeEffect::Removed,
                also: Vec::new(),
                shifts: alloc::vec![Shift::splice(parent.clone(), axis, place, 1, 0)],
            });
        }
        for extra in paired..inserted {
            let place = (from + extra) as u32;
            let unit = &new[at + extra];
            changes.push(OutsideChange {
                target: parent.at(axis, place),
                effect: ChangeEffect::Created,
                also: rebase(&unit.also, &unit.target.parent(), parent),
                shifts: alloc::vec![Shift::splice(parent.clone(), axis, place, 0, 1)],
            });
        }
        for step in 0..paired {
            pair(&old[from + step], &new[at + step], changes);
        }
    }
}

/// The same places below another parent.
fn rebase(places: &[TargetPath], from: &TargetPath, to: &TargetPath) -> Vec<TargetPath> {
    places
        .iter()
        .map(|place| match place.0.strip_prefix(from.0.as_slice()) {
            Some(rest) => {
                let mut steps = to.0.clone();
                steps.extend_from_slice(rest);
                TargetPath(steps)
            }
            None => place.clone(),
        })
        .collect()
}

fn changed(target: TargetPath, also: Vec<TargetPath>) -> OutsideChange {
    OutsideChange {
        target,
        effect: ChangeEffect::Changed,
        also,
        shifts: Vec::new(),
    }
}

/// Changes inside one place. Targets are written at the old position.
fn inner_changes(
    before: &UnitIndex,
    after: &UnitIndex,
    old: &TargetPath,
    new: &TargetPath,
    changes: &mut Vec<OutsideChange>,
) {
    let below = |index: &UnitIndex, parent: &TargetPath| -> Vec<UnitDigest> {
        let units = index.units.iter();
        units
            .filter(|u| u.target.0.len() > 1 && u.target.0.starts_with(&parent.0))
            .cloned()
            .collect()
    };
    let (was, is) = (below(before, old), below(after, new));
    let start = changes.len();
    let depth = old.0.len();
    let sequence = |unit: &UnitDigest, axis: Axis| {
        unit.target.0.len() == depth + 1 && unit.target.0[depth].0 == axis
    };
    const LISTS: [Axis; 4] = [Axis::Shape, Axis::Node, Axis::Edge, Axis::Annotation];
    for axis in LISTS {
        let pick = |units: &[UnitDigest]| -> Vec<UnitDigest> {
            units
                .iter()
                .filter(|u| sequence(u, axis))
                .cloned()
                .collect()
        };
        sequence_changes(
            old,
            axis,
            &pick(&was),
            &pick(&is),
            changes,
            &mut |was, is, changes| {
                changes.push(changed(was.target.clone(), rebase(&is.also, new, old)));
            },
        );
    }
    // Everything else is found by its address: cells, notes, names and backgrounds.
    let addressed = |units: &[UnitDigest]| -> BTreeMap<Vec<(Axis, u32)>, String> {
        units
            .iter()
            .filter(|u| !LISTS.iter().any(|axis| sequence(u, *axis)))
            .map(|u| (u.target.0[depth..].to_vec(), u.digest.clone()))
            .collect()
    };
    let (was, is) = (addressed(&was), addressed(&is));
    let sheet = old.last().is_some_and(|(axis, _)| axis == Axis::Sheet);
    if !sheet && !was.keys().eq(is.keys()) {
        changes.truncate(start);
        changes.push(changed(old.clone(), Vec::new()));
        return;
    }
    for key in was.keys().chain(is.keys()).collect::<BTreeSet<_>>() {
        if was.get(key) != is.get(key) {
            let mut steps = old.0.clone();
            steps.extend_from_slice(key);
            changes.push(changed(TargetPath(steps), Vec::new()));
        }
    }
    if changes.len() == start {
        // The place differs in a way its parts don't show.
        changes.push(changed(old.clone(), Vec::new()));
    }
}

/// `(old start, removed, new start, inserted)` for each part that differs, in order.
fn splices(old: &[&str], new: &[&str]) -> Vec<(usize, usize, usize, usize)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    if a.is_empty() && b.is_empty() {
        return Vec::new();
    }
    if a.is_empty() || b.is_empty() || a.len() > MAX_MATCHED || b.len() > MAX_MATCHED {
        return alloc::vec![(head, a.len(), head, b.len())];
    }
    // Longest common subsequence of the middle.
    let width = b.len() + 1;
    let mut best = alloc::vec![0u16; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            best[i * width + j] = if a[i] == b[j] {
                best[(i + 1) * width + j + 1] + 1
            } else {
                best[(i + 1) * width + j].max(best[i * width + j + 1])
            };
        }
    }
    let mut parts = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut from, mut at) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            if i > from || j > at {
                parts.push((head + from, i - from, head + at, j - at));
            }
            i += 1;
            j += 1;
            (from, at) = (i, j);
        } else if best[(i + 1) * width + j] >= best[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    if from < a.len() || at < b.len() {
        parts.push((head + from, a.len() - from, head + at, b.len() - at));
    }
    parts
}

/// Short text of an entry for lists, such as `content block/3`.
pub fn entry_summary(entry: &HistoryEntry) -> String {
    if entry.target.is_root() {
        entry.kind.as_str().to_owned()
    } else {
        format!("{} {}", entry.kind.as_str(), entry.target)
    }
}

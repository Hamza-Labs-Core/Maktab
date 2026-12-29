//! Canonical, current-only output. No serialized engine, operations, metadata,
//! marks, original package, private view or orphan text crosses this boundary.
use super::Block;
use crate::semantic::SemanticDoc;
use maktab_protocol::collab::{EntityId, PresencePayload};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    Nosos,
    Jadawel,
    Shara2e7,
    Rosoom,
    Wathaeq,
}

impl Surface {
    pub const ALL: [Self; 5] = [
        Self::Nosos,
        Self::Jadawel,
        Self::Shara2e7,
        Self::Rosoom,
        Self::Wathaeq,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Nosos => "nosos",
            Self::Jadawel => "jadawel",
            Self::Shara2e7 => "shara2e7",
            Self::Rosoom => "rosoom",
            Self::Wathaeq => "wathaeq",
        }
    }
}

#[derive(Serialize)]
pub struct Visible {
    pub surface: Surface,
    pub target: EntityId,
    pub parent: Option<EntityId>,
    pub order: u32,
    pub text: String,
}

fn reachable(doc: &SemanticDoc, target: EntityId) -> bool {
    let mut cursor = Some(target);
    for _ in 0..=doc.nodes.len() {
        let Some(id) = cursor else { return true };
        let Some(n) = doc.nodes.get(&id) else {
            return false;
        };
        cursor = n.parent;
    }
    false
}

pub fn project(surface: Surface, doc: &SemanticDoc) -> Vec<Visible> {
    tracing::trace!(name:"collab.project", surface=surface.name(),"current document");
    doc.nodes
        .values()
        .filter(|node| reachable(doc, node.id))
        .map(|node| Visible {
            surface,
            target: node.id,
            parent: node.parent,
            order: node.order,
            text: doc.plain_text(node.id).unwrap_or_default(),
        })
        .collect()
}

/// Text is indexed by Unicode scalar. A cell, shape or page uses a collapsed
/// range on its stable entity. Reordering never changes the entity.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub surface: Surface,
    pub target: EntityId,
    pub start: u32,
    pub end: u32,
}

impl Anchor {
    pub fn resolve(&self, doc: &SemanticDoc) -> Result<(), Block> {
        if !reachable(doc, self.target) {
            return Err(Block::Orphaned);
        }
        let len = doc
            .plain_text(self.target)
            .unwrap_or_default()
            .chars()
            .count();
        if self.start > self.end || self.end as usize > len {
            return Err(Block::Invalid);
        }
        Ok(())
    }

    pub fn presence(
        self,
        doc: &SemanticDoc,
        session: Uuid,
        tick: u64,
    ) -> Result<PresencePayload, Block> {
        self.resolve(doc)?;
        Ok(PresencePayload {
            session,
            tick,
            focus: self.surface.name().into(),
            selection: Some(serde_json::to_vec(&self).map_err(|_| Block::Invalid)?),
            ghost: None,
            viewport: None,
            following: None,
        })
    }

    pub fn cursor(
        doc: &SemanticDoc,
        surface: Surface,
        payload: &PresencePayload,
    ) -> Result<Self, Block> {
        let bytes = payload
            .selection
            .as_deref()
            .filter(|b| b.len() <= 512)
            .ok_or(Block::Invalid)?;
        let anchor: Self = serde_json::from_slice(bytes).map_err(|_| Block::Invalid)?;
        if anchor.surface != surface || payload.focus != surface.name() {
            return Err(Block::Invalid);
        }
        anchor.resolve(doc)?;
        Ok(anchor)
    }
}

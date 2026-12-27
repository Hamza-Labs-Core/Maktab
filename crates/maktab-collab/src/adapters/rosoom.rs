#![deny(unsafe_code)]
use super::Block;
use std::collections::BTreeMap;
#[derive(Clone, Default)]
struct Page {
    nodes: BTreeMap<u64, [f32; 2]>,
    edges: BTreeMap<u64, (u64, u64)>,
}
#[derive(Default)]
pub struct Diagram(BTreeMap<u64, Page>);
#[derive(Clone, Copy)]
pub enum Edit {
    Node(u64, [f32; 2]),
    Edge(u64, u64, u64),
    RemoveNode(u64),
    RemoveEdge(u64),
}
impl Diagram {
    pub fn commit(&mut self, page: u64, edits: &[Edit]) -> Result<(), Block> {
        let start = std::time::Instant::now();
        let result = self.stage(page, edits);
        tracing::info!(name:"diagram.commit",accepted=result.is_ok(),duration_ms=start.elapsed().as_millis() as u64);
        self.0.insert(page, result?);
        Ok(())
    }
    fn stage(&self, page: u64, edits: &[Edit]) -> Result<Page, Block> {
        if page == 0 || edits.is_empty() || edits.len() > 4096 {
            return Err(Block::Invalid);
        }
        let mut draft = self.0.get(&page).cloned().unwrap_or_default();
        for &edit in edits {
            match edit {
                Edit::Node(id, p) if id != 0 && p.iter().all(|n| n.is_finite()) => {
                    draft.nodes.insert(id, p);
                }
                Edit::Edge(id, a, b)
                    if id != 0
                        && a != b
                        && draft.nodes.contains_key(&a)
                        && draft.nodes.contains_key(&b) =>
                {
                    draft.edges.insert(id, (a, b));
                }
                Edit::RemoveNode(id) if draft.nodes.remove(&id).is_some() => {
                    draft.edges.retain(|_, (a, b)| *a != id && *b != id);
                }
                Edit::RemoveEdge(id) if draft.edges.remove(&id).is_some() => {}
                _ => return Err(Block::Invalid),
            }
        }
        Ok(draft)
    }
    pub fn node(&self, page: u64, id: u64) -> Result<[f32; 2], Block> {
        self.0
            .get(&page)
            .and_then(|p| p.nodes.get(&id))
            .copied()
            .ok_or(Block::Orphaned)
    }
    pub fn route(&self, page: u64, id: u64) -> Result<[[f32; 2]; 2], Block> {
        let &(a, b) = self
            .0
            .get(&page)
            .and_then(|p| p.edges.get(&id))
            .ok_or(Block::Orphaned)?;
        Ok([self.node(page, a)?, self.node(page, b)?])
    }
}

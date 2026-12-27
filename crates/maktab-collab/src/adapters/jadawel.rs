//! Stable endpoints are shared by selections, merges, arrays, references and locks.
use super::Block;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;
pub type Id = u128;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Cell {
    pub sheet: Id,
    pub row: Id,
    pub col: Id,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Range(pub Cell, pub Cell);
#[derive(Default, Clone, PartialEq, Eq)]
pub struct View {
    pub hidden_rows: BTreeSet<Id>,
    pub hidden_cols: BTreeSet<Id>,
    pub sorted_rows: Vec<Id>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Location {
    Visible(usize, usize),
    Hidden,
    Orphaned,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Formula {
    pub peer: Id,
    pub expression: String,
    pub references: Vec<Range>,
}
#[derive(Default)]
pub struct Sheet {
    id: Id,
    rows: Vec<Id>,
    cols: Vec<Id>,
    retired_rows: BTreeSet<Id>,
    retired_cols: BTreeSet<Id>,
    retired_ops: BTreeSet<Id>,
    locks: Vec<Range>,
    generation: u64,
    formulas: BTreeMap<Cell, BTreeMap<Id, Formula>>,
    pub personal: View,
    pub named: BTreeMap<Id, View>,
    pub merges: Vec<Range>,
    pub arrays: Vec<Range>,
}
impl Sheet {
    pub fn new(id: Id, rows: Vec<Id>, cols: Vec<Id>, populated: usize) -> Result<Self, Block> {
        if populated > 500_000 {
            return Err(Block::Unsupported);
        }
        let mut sheet = Self {
            id,
            ..Self::default()
        };
        sheet.rebind(rows, cols)?;
        Ok(sheet)
    }
    /// Consume the canonical CRDT order, never delivery order. A removed
    /// identity cannot be recycled by a later insert at the same coordinate.
    pub fn rebind(&mut self, rows: Vec<Id>, cols: Vec<Id>) -> Result<(), Block> {
        let start = Instant::now();
        let r: BTreeSet<_> = rows.iter().copied().collect();
        let c: BTreeSet<_> = cols.iter().copied().collect();
        if rows.len() != r.len()
            || cols.len() != c.len()
            || !r.is_disjoint(&self.retired_rows)
            || !c.is_disjoint(&self.retired_cols)
        {
            return Err(Block::Invalid);
        }
        self.retired_rows
            .extend(self.rows.iter().copied().filter(|id| !r.contains(id)));
        self.retired_cols
            .extend(self.cols.iter().copied().filter(|id| !c.contains(id)));
        self.rows = rows;
        self.cols = cols;
        self.personal.sorted_rows.clear();
        tracing::info!(name:"sheet.rebind",engine="jadawel",operation_count=(r.len()+c.len()) as u64,duration_ms=start.elapsed().as_millis() as u64,outcome="ok");
        Ok(())
    }
    fn indices(&self, cell: Cell) -> Option<(usize, usize)> {
        if cell.sheet != self.id {
            return None;
        }
        Some((
            self.rows.iter().position(|r| *r == cell.row)?,
            self.cols.iter().position(|c| *c == cell.col)?,
        ))
    }
    fn order(&self) -> &[Id] {
        if self.personal.sorted_rows.is_empty() {
            &self.rows
        } else {
            &self.personal.sorted_rows
        }
    }
    pub fn anchor(&self, row: usize, col: usize) -> Option<Cell> {
        let cell = Cell {
            sheet: self.id,
            row: *self.order().get(row)?,
            col: *self.cols.get(col)?,
        };
        matches!(self.project(cell), Location::Visible(..)).then_some(cell)
    }
    pub fn project(&self, cell: Cell) -> Location {
        let Some((_, col)) = self.indices(cell) else {
            return Location::Orphaned;
        };
        if self.personal.hidden_rows.contains(&cell.row)
            || self.personal.hidden_cols.contains(&cell.col)
        {
            return Location::Hidden;
        }
        self.order()
            .iter()
            .position(|r| *r == cell.row)
            .map_or(Location::Hidden, |row| Location::Visible(row, col))
    }
    pub fn share_view(&mut self, name: Id) {
        self.named.insert(name, self.personal.clone());
    }
    pub fn protect(&mut self, generation: u64, locks: Vec<Range>) -> Result<(), Block> {
        if generation <= self.generation {
            return Err(Block::Recovery);
        }
        self.generation = generation;
        self.locks = locks;
        Ok(())
    }
    fn check(&self, cell: Cell, generation: u64) -> Result<(), Block> {
        if generation != self.generation {
            return Err(Block::Recovery);
        }
        let (r, c) = self.indices(cell).ok_or(Block::Orphaned)?;
        for Range(a, b) in &self.locks {
            let (top, left) = self.indices(*a).ok_or(Block::Recovery)?;
            let (bottom, right) = self.indices(*b).ok_or(Block::Recovery)?;
            if (top.min(bottom)..=top.max(bottom)).contains(&r)
                && (left.min(right)..=left.max(right)).contains(&c)
            {
                return Err(Block::Protected);
            }
        }
        Ok(())
    }
    pub fn alternatives(&self, cell: Cell) -> Option<&BTreeMap<Id, Formula>> {
        self.formulas.get(&cell)
    }
    /// Merge concurrent candidates keyed by operation ID, retaining peer provenance.
    pub fn candidate(
        &mut self,
        cell: Cell,
        generation: u64,
        op: Id,
        formula: Formula,
    ) -> Result<(), Block> {
        self.check(cell, generation)?;
        if self.retired_ops.contains(&op) {
            return Ok(());
        }
        let set = self.formulas.entry(cell).or_default();
        if let Some(old) = set.get(&op) {
            return if old == &formula {
                Ok(())
            } else {
                Err(Block::Conflict)
            };
        }
        set.insert(op, formula);
        if set.len() > 1 {
            tracing::info!(name:"formula.conflict",engine="jadawel",generation,operation_count=set.len() as u64,outcome="ok");
        }
        Ok(())
    }
    pub fn undo(&mut self, cell: Cell, generation: u64, peer: Id, op: Id) -> Result<(), Block> {
        self.check(cell, generation)?;
        let set = self.formulas.get_mut(&cell).ok_or(Block::Invalid)?;
        if set.get(&op).map(|f| f.peer) != Some(peer) {
            return Err(Block::Protected);
        }
        set.remove(&op);
        self.retired_ops.insert(op);
        Ok(())
    }
    /// Only invoke for an authorized resolution transaction covering every observed candidate.
    pub fn resolve(
        &mut self,
        cell: Cell,
        generation: u64,
        observed: &BTreeSet<Id>,
        op: Id,
        value: Formula,
    ) -> Result<(), Block> {
        self.check(cell, generation)?;
        let set = self.formulas.get_mut(&cell).ok_or(Block::Invalid)?;
        if self.retired_ops.contains(&op)
            || set.contains_key(&op)
            || !set.keys().eq(observed.iter())
        {
            return Err(Block::Conflict);
        }
        self.retired_ops.extend(observed);
        *set = BTreeMap::from([(op, value)]);
        Ok(())
    }
}

//! Native projections. Stable IDs come from the replicated document.
#![deny(unsafe_code)]
pub mod jadawel;
pub mod live;
pub mod nosos;
pub mod rosoom;
pub mod shara2e7;
pub mod wathaeq;

#[derive(Debug, PartialEq, Eq)]
pub enum Block {
    Invalid,
    Protected,
    Recovery,
    Unsupported,
    Conflict,
    Orphaned,
}
pub struct Original {
    bytes: Vec<u8>,
}
impl Original {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
    /// Modified files require the owning application's preservation-aware writer.
    pub fn unchanged(&self, modified: bool) -> Result<&[u8], Block> {
        if modified {
            Err(Block::Unsupported)
        } else {
            Ok(&self.bytes)
        }
    }
}

#![deny(unsafe_code)]
use super::Block;
pub struct SlideAnchor {
    pub slide: u64,
    pub shape: u64,
    pub point: [f32; 2],
}
impl SlideAnchor {
    pub fn new(slide: u64, shape: u64, point: [f32; 2]) -> Result<Self, Block> {
        if slide == 0 || shape == 0 || !point.iter().all(|v| (0.0..=1.).contains(v)) {
            return Err(Block::Invalid);
        }
        Ok(Self {
            slide,
            shape,
            point,
        })
    }
}
#[derive(Clone, Copy)]
pub enum Surface {
    Viewer,
    Preview,
}
/// Owned exclusively by the presentation window. No subscription, remote
/// navigation, overlays, editor state or accessibility tree enters this DTO.
pub struct Audience {
    surface: Surface,
    revision: u64,
    slide: u64,
}
impl Audience {
    pub fn new(surface: Surface, revision: u64, slide: u64) -> Self {
        Self {
            surface,
            revision,
            slide,
        }
    }
    pub fn present(&mut self, revision: u64, slide: u64) {
        self.revision = revision;
        self.local_slide(slide)
    }
    pub fn local_slide(&mut self, slide: u64) {
        self.slide = slide
    }
    pub fn render<T>(&self, clean_slide: impl FnOnce(u64, u64) -> T) -> T {
        tracing::debug!(name:"audience.frame_source",source="clean",origin=match self.surface{Surface::Viewer=>"viewer",Surface::Preview=>"preview"});
        clean_slide(self.revision, self.slide)
    }
}

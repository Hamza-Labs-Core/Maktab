//! Only the editor chrome mounts this layer. Rectangles are [left, top, right, bottom].
pub type Rect = [f32; 4];
pub type PeerId = u64;
pub enum MarkerKind {
    Caret,
    SheetRange,
    PdfSelection,
    SlideGhost,
    DiagramGhost,
}
pub struct StableAnchor {
    pub kind: MarkerKind,
    pub target: u64,
    pub bounds: Rect,
}
pub enum AnchorGeometry {
    Orphaned,
    Clipped,
    Visible(Rect),
}
pub struct Viewport {
    pub target: u64,
    pub zoom: f32,
    pub scroll: [f32; 2],
}
pub enum FollowResult {
    MovedRemotely,
    Missing,
    Ignored,
}
pub trait GeometryPort {
    fn project(&self, target: StableAnchor) -> AnchorGeometry;
    /// Apply with remote origin so normal local navigation listeners suppress echo.
    fn navigate(&mut self, view: Viewport, origin: PeerId) -> FollowResult;
}
pub struct Transform {
    pub size: [f32; 2],
    pub scroll: [f32; 2],
    pub zoom: f32,
    pub device_scale: f32,
    pub quarter_turns: u8,
    /// Sheet axis direction, independent of the chrome locale.
    pub reverse_axis: bool,
    pub clip: Rect,
    pub version: u64,
}
impl Transform {
    pub fn project(&self, [mut l, t, mut r, b]: Rect, version: u64) -> Option<Rect> {
        if version != self.version
            || ![l, t, r, b].iter().all(|x| (0.0..=1.).contains(x))
            || l > r
            || t > b
            || ![self.zoom, self.device_scale, self.size[0], self.size[1]]
                .iter()
                .all(|x| x.is_finite() && *x > 0.)
            || !self.clip.iter().chain(&self.scroll).all(|x| x.is_finite())
        {
            return None;
        }
        if self.reverse_axis {
            (l, r) = (1. - r, 1. - l)
        }
        let [w, h] = self.size;
        let [x, y, u, v] = match self.quarter_turns % 4 {
            0 => [l * w, t * h, r * w, b * h],
            1 => [(1. - b) * h, l * w, (1. - t) * h, r * w],
            2 => [(1. - r) * w, (1. - b) * h, (1. - l) * w, (1. - t) * h],
            _ => [t * h, (1. - r) * w, b * h, (1. - l) * w],
        };
        let scale = self.zoom / self.device_scale;
        let [dx, dy] = self.scroll;
        let [a, c, d, e] = self.clip;
        let x = x * scale - dx;
        let y = y * scale - dy;
        let right = (u * scale - dx).max(x + 1.).min(d);
        let bottom = (v * scale - dy).max(y + 1.).min(e);
        let left = x.max(a);
        let top = y.max(c);
        (left < right && top < bottom).then_some([left, top, right, bottom])
    }
}
/// One transform per frozen or scrolling pane. Pane clips must be disjoint
/// and expressed in logical window units. All use the full sheet extent.
pub fn project_panes(panes: &[Transform], bounds: Rect, version: u64) -> Vec<Rect> {
    panes
        .iter()
        .take(4)
        .filter_map(|pane| pane.project(bounds, version))
        .collect()
}
#[derive(Default)]
pub struct GhostBudget {
    next: u64,
    dropped: u64,
}
impl GhostBudget {
    pub fn sample(&mut self, now: u64) -> bool {
        if now < self.next {
            self.dropped += 1;
            return false;
        }
        if self.dropped >= 60 {
            tracing::info!(name:"overlay.drop",reason="budget",depth=self.dropped);
            self.dropped = 0
        }
        self.next = now.saturating_add(60);
        true
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    peer: PeerId,
    generation: u64,
}
#[derive(Default)]
pub struct Follow {
    generation: u64,
    current: Option<Ticket>,
    deadline: u64,
}
#[derive(Clone, Copy)]
pub enum Stop {
    Wheel,
    Pan,
    Zoom,
    Edit,
    Escape,
    Expired,
    Disconnected,
    Permission,
    Missing,
}
impl Follow {
    pub fn start(&mut self, peer: PeerId, deadline: u64) -> Ticket {
        self.generation += 1;
        let ticket = Ticket {
            peer,
            generation: self.generation,
        };
        self.current = Some(ticket);
        self.deadline = deadline;
        tracing::info!(name:"follow.start",component="overlay");
        ticket
    }
    pub fn stop(&mut self, reason: Stop) {
        if self.current.take().is_some() {
            self.generation += 1;
            let reason = match reason {
                Stop::Wheel => "wheel",
                Stop::Pan => "pan",
                Stop::Zoom => "zoom",
                Stop::Edit => "edit",
                Stop::Escape => "escape",
                Stop::Expired => "expired",
                Stop::Disconnected => "disconnected",
                Stop::Permission => "permission",
                Stop::Missing => "missing",
            };
            tracing::info!(name:"follow.stop",reason);
        }
    }
    pub fn accepts(&mut self, ticket: Ticket, now: u64) -> bool {
        if now >= self.deadline {
            self.stop(Stop::Expired)
        }
        self.current == Some(ticket)
    }
    pub fn heartbeat(&mut self, ticket: Ticket, now: u64, deadline: u64) {
        if self.accepts(ticket, now) {
            self.deadline = self.deadline.max(deadline)
        }
    }
    pub fn navigate(
        &mut self,
        ticket: Ticket,
        now: u64,
        view: Viewport,
        port: &mut impl GeometryPort,
    ) -> FollowResult {
        if !self.accepts(ticket, now) {
            return FollowResult::Ignored;
        }
        let result = port.navigate(view, ticket.peer);
        if matches!(result, FollowResult::Missing) {
            self.stop(Stop::Missing)
        }
        result
    }
}

use maktab_protocol::sign::{fields::*, geometry::Viewport};
use uuid::Uuid;
#[derive(Default)]
pub struct Studio {
    fields: Vec<Field>,
    undo: Vec<Vec<Field>>,
}
pub enum Edit {
    Add(Field),
    Move(i32, i32),
    Resize(i32, i32),
    Position(Rect),
    Drag(Viewport, [f64; 4]),
    Duplicate(Uuid, Rect),
    Delete,
}
impl Studio {
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }
    pub fn undo(&mut self) -> bool {
        if let Some(plan) = self.undo.pop() {
            self.fields = plan;
            true
        } else {
            false
        }
    }
    /// Arrow deltas and grid are in page millionths. Never reverse for RTL.
    pub fn edit(
        &mut self,
        id: Uuid,
        edit: Edit,
        pages: &[Uuid],
        roles: &[Uuid],
        grid: u32,
        advanced: bool,
    ) -> Result<(), Issue> {
        let mut plan = self.fields.clone();
        if let Edit::Add(f) = edit {
            plan.push(f)
        } else {
            let i = plan.iter().position(|f| f.id == id).ok_or(Issue::Invalid)?;
            let mut rect = plan[i].rect_ppm;
            let delta = |n: u32, d: i32| n.checked_add_signed(d).ok_or(Issue::Invalid);
            match edit {
                Edit::Move(x, y) => {
                    rect.0[0] = delta(rect.0[0], x)?;
                    rect.0[1] = delta(rect.0[1], y)?;
                }
                Edit::Resize(w, h) => {
                    rect.0[2] = delta(rect.0[2], w)?;
                    rect.0[3] = delta(rect.0[3], h)?;
                }
                Edit::Position(r) => rect = r,
                Edit::Drag(view, edges) => rect = view.place(edges).ok_or(Issue::Invalid)?,
                Edit::Delete => {
                    plan.remove(i);
                }
                Edit::Duplicate(new, r) => plan.push(Field {
                    id: new,
                    rect_ppm: r,
                    ..plan[i].clone()
                }),
                Edit::Add(_) => unreachable!(),
            }
            if !matches!(edit, Edit::Delete | Edit::Duplicate(..)) {
                if (2..=1000000).contains(&grid) {
                    for v in &mut rect.0 {
                        *v = v.checked_add(grid / 2).ok_or(Issue::Invalid)? / grid * grid;
                    }
                }
                plan[i].rect_ppm = rect;
            }
        }
        validate(&plan, pages, roles, advanced)?;
        if self.undo.len() == 64 {
            self.undo.remove(0);
        }
        self.undo.push(core::mem::replace(&mut self.fields, plan));
        Ok(())
    }
}

impl Studio {
    /// Map keyboard events from a focused widget. Leave IME and text edits alone.
    pub fn keyboard(key: &str, shift: bool, composing: bool, step: i32) -> Option<Edit> {
        if composing || step <= 0 {
            return None;
        }
        let (dx, dy) = match key {
            "ArrowLeft" => (-step, 0),
            "ArrowRight" => (step, 0),
            "ArrowUp" => (0, -step),
            "ArrowDown" => (0, step),
            "Delete" => return Some(Edit::Delete),
            _ => return None,
        };
        Some(if shift {
            Edit::Resize(dx, dy)
        } else {
            Edit::Move(dx, dy)
        })
    }
    /// Render physical page controls in the preview coordinate system.
    /// Direction is fixed even when the surrounding inspector is Arabic.
    pub fn page(
        &self,
        page: Uuid,
        view: Viewport,
        roles: &[Uuid],
        recipient: Option<Uuid>,
        arabic: bool,
    ) -> Result<String, Issue> {
        use std::fmt::Write;
        let mut html = String::from(r#"<section dir="ltr" style="position:relative">"#);
        let colors = ["#174b87", "#8f3144", "#006653", "#654394"];
        for (index, f) in self
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.page_slot == page && recipient.is_none_or(|r| f.role == r))
        {
            let role = roles
                .iter()
                .position(|r| *r == f.role)
                .ok_or(Issue::Forbidden)?;
            let [left, top, right, bottom] = view.project(f.rect_ppm).ok_or(Issue::Invalid)?;
            let label = if arabic {
                format!("المستلم {}، الحقل {}", role + 1, index + 1)
            } else {
                format!("Recipient {}, field {}", role + 1, index + 1)
            };
            let scale = view.device_scale;
            write!(html,r#"<button type="button" dir="auto" data-field="{}" draggable="{}" aria-keyshortcuts="ArrowLeft ArrowRight ArrowUp ArrowDown Delete" style="position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;border:2px solid {};background:white;color:{}">{label}</button>"#,f.id,recipient.is_none(),left/scale,top/scale,(right-left)/scale,(bottom-top)/scale,colors[role%colors.len()],colors[role%colors.len()]).unwrap();
        }
        html.push_str("</section>");
        Ok(html)
    }
}

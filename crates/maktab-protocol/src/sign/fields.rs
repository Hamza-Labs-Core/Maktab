//! Version 1. Dependencies must precede their consumer in the same role.
//! This gives both clients and the service a bounded, deterministic evaluation order.
use super::commands::Hash;
use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    vec::Vec,
};
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect(pub [u32; 4]);
impl Rect {
    pub fn edges(self) -> Option<[f64; 4]> {
        let [x, y, w, h] = self.0;
        let (r, b) = (x.checked_add(w)?, y.checked_add(h)?);
        (w > 0 && h > 0 && r <= 1000000 && b <= 1000000)
            .then(|| [x, y, r, b].map(|v| v as f64 / 1e6))
    }
    fn overlaps(self, other: Self) -> bool {
        let [x, y, w, h] = self.0;
        let [a, b, c, d] = other.0;
        x < a + c && a < x + w && y < b + d && b < y + h
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Signature,
    Initials,
    Stamp,
    DateSigned,
    FullName,
    Title,
    Text { limit: u16 },
    Checkbox,
    Dropdown(Vec<Uuid>),
    Radio(Vec<Uuid>),
    Amount,
    Sum(Uuid, Uuid),
    Attachment,
    Payment { minor: u64, currency: [u8; 3] },
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Value {
    Text(String),
    /// Cubic Bézier segments: start, two controls and end in local millionths.
    Ink(Vec<[u32; 8]>),
    Checked(bool),
    Choice(Uuid),
    Minor(i64),
    Verified(Hash),
    Date(u64),
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Condition(pub Uuid, pub Value);
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: Uuid,
    pub page_slot: Uuid,
    pub role: Uuid,
    pub rect_ppm: Rect,
    pub kind: Kind,
    pub required: bool,
    pub visible_if: Option<Condition>,
    pub required_if: Option<Condition>,
}
pub type Answers = BTreeMap<Uuid, Value>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Invalid,
    Overlap,
    Dependency,
    Forbidden,
    Overflow,
}
#[derive(Default)]
pub struct Review {
    pub values: Answers,
    pub visible: Vec<Uuid>,
    pub missing: Vec<Uuid>,
    pub required: BTreeSet<Uuid>,
}
impl Kind {
    pub fn advanced(&self) -> bool {
        matches!(
            self,
            Self::Attachment | Self::Payment { .. } | Self::Sum(..)
        )
    }
    pub fn managed(&self) -> bool {
        matches!(
            self,
            Self::DateSigned | Self::Attachment | Self::Payment { .. } | Self::Sum(..)
        )
    }
    pub fn accepts(&self, v: &Value) -> bool {
        match (self, v) {
            (Self::Dropdown(ids) | Self::Radio(ids), Value::Choice(id)) => ids.contains(id),
            (Self::Checkbox, Value::Checked(_))
            | (Self::Amount | Self::Sum(..), Value::Minor(_))
            | (Self::DateSigned, Value::Date(_)) => true,
            (Self::Attachment | Self::Payment { .. }, Value::Verified(h)) => *h != [0; 32],
            (Self::Signature | Self::Initials | Self::Stamp, Value::Ink(segments)) => {
                !segments.is_empty()
                    && segments.len() <= 4096
                    && segments.iter().flatten().all(|v| *v <= 1_000_000)
                    && segments.iter().any(|s| s[..2] != s[6..])
            }
            (k, Value::Text(s)) => {
                let limit = match k {
                    Self::Text { limit } => *limit as usize,
                    Self::Initials => 12,
                    Self::Signature | Self::Stamp | Self::FullName | Self::Title => 128,
                    _ => return false,
                };
                s.len() <= 16384
                    && !s.trim().is_empty()
                    && !s.chars().any(char::is_control)
                    && s.graphemes(true).count() <= limit
            }
            _ => false,
        }
    }
}
pub fn validate(
    plan: &[Field],
    pages: &[Uuid],
    roles: &[Uuid],
    advanced: bool,
) -> Result<(), Issue> {
    if plan.len() > 1024
        || pages.contains(&Uuid::nil())
        || pages.iter().collect::<BTreeSet<_>>().len() != pages.len()
    {
        return Err(Issue::Invalid);
    }
    let mut seen: BTreeMap<Uuid, (&Field, usize)> = BTreeMap::new();
    for (i, f) in plan.iter().enumerate() {
        if f.id.is_nil()
            || f.role.is_nil()
            || seen.contains_key(&f.id)
            || !pages.contains(&f.page_slot)
            || !roles.contains(&f.role)
            || f.rect_ppm.edges().is_none()
            || (!advanced && f.kind.advanced())
        {
            return Err(Issue::Invalid);
        }
        if plan[..i]
            .iter()
            .any(|p| p.page_slot == f.page_slot && p.rect_ppm.overlaps(f.rect_ppm))
        {
            return Err(Issue::Overlap);
        }
        let mut depth = 0;
        let mut source = |id: &Uuid| {
            let (p, d) = seen.get(id).ok_or(Issue::Dependency)?;
            if p.role != f.role || *d >= 32 {
                return Err(Issue::Dependency);
            }
            depth = depth.max(d + 1);
            Ok(*p)
        };
        if let (Some(Condition(a, x)), Some(Condition(b, y))) = (&f.visible_if, &f.required_if) {
            if a == b && x != y {
                return Err(Issue::Dependency);
            }
        }
        if f.required && f.required_if.is_some() {
            return Err(Issue::Dependency);
        }
        for Condition(id, v) in f.visible_if.iter().chain(&f.required_if) {
            let p = source(id)?;
            if p.kind.managed() || !p.kind.accepts(v) {
                return Err(Issue::Dependency);
            }
        }
        match &f.kind {
            Kind::Dropdown(ids) | Kind::Radio(ids)
                if ids.is_empty()
                    || ids.len() > 128
                    || ids.contains(&Uuid::nil())
                    || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() =>
            {
                return Err(Issue::Invalid)
            }
            Kind::Text { limit } if !(1..=2048).contains(limit) => return Err(Issue::Invalid),
            Kind::Payment { minor, currency }
                if *minor == 0 || !currency.iter().all(u8::is_ascii_uppercase) =>
            {
                return Err(Issue::Invalid)
            }
            Kind::Sum(a, b) => {
                for id in [a, b] {
                    if !matches!(source(id)?.kind, Kind::Amount | Kind::Sum(..)) {
                        return Err(Issue::Dependency);
                    }
                }
            }
            _ => {}
        }
        seen.insert(f.id, (f, depth));
    }
    Ok(())
}
/// Evaluate a validated plan. Only the regional adapter supplies managed values.
pub fn evaluate(
    plan: &[Field],
    role: Uuid,
    input: &Answers,
    managed: &Answers,
) -> Result<Review, Issue> {
    if input.keys().any(|id| {
        !plan
            .iter()
            .any(|f| f.role == role && f.id == *id && !f.kind.managed())
    }) {
        return Err(Issue::Forbidden);
    }
    let mut out = Review::default();
    for f in plan.iter().filter(|f| f.role == role) {
        let matches = |Condition(id, v): &Condition| out.values.get(id) == Some(v);
        if !f.visible_if.as_ref().is_none_or(&matches) {
            continue;
        }
        let required = f.required || f.required_if.as_ref().is_some_and(matches);
        out.visible.push(f.id);
        if required {
            out.required.insert(f.id);
        }
        let value = match &f.kind {
            Kind::Sum(a, b) => match (out.values.get(a), out.values.get(b)) {
                (Some(Value::Minor(x)), Some(Value::Minor(y))) => {
                    Some(Value::Minor(x.checked_add(*y).ok_or(Issue::Overflow)?))
                }
                _ => None,
            },
            k if k.managed() => managed.get(&f.id).cloned(),
            _ => input.get(&f.id).cloned(),
        };
        if let Some(v) = value {
            if !f.kind.accepts(&v) {
                return Err(Issue::Invalid);
            }
            if required && v == Value::Checked(false) {
                out.missing.push(f.id);
            }
            out.values.insert(f.id, v);
        } else if required {
            out.missing.push(f.id);
        }
    }
    Ok(out)
}

//! Selections between the native input surface and one window of engine text.
//!
//! The DOM reports UTF-16 offsets and a direction. The engine keeps an anchor and a
//! focus in UTF-8 bytes of a paragraph. Both ends are kept apart and in their order, a
//! collapsed caret snaps to a caret stop and a range grows outward to whole clusters.

use crate::graphemes::{GraphemeIndex, Snap};
use maktab_protocol::web::patch::{Affinity, Selection, TextPoint};
use maktab_protocol::web::text::{DomRange, TextWindow};
use maktab_protocol::web::WebErrorCode;

/// Converts selections for one frozen window of text.
pub trait InputBridge {
    /// A DOM selection as a logical selection. `start` and `end` are UTF-16 offsets
    /// into the window text with `start <= end`. `backward` puts the focus at `start`.
    // The name pairs with `to_dom`. It converts for a window and so takes `self`.
    #[allow(clippy::wrong_self_convention)]
    fn from_dom(&self, start: u32, end: u32, backward: bool) -> Result<Selection, WebErrorCode>;

    /// A logical selection as the DOM range that shows it.
    fn to_dom(&self, selection: Selection) -> Result<DomRange, WebErrorCode>;
}

impl InputBridge for TextWindow {
    fn from_dom(&self, start: u32, end: u32, backward: bool) -> Result<Selection, WebErrorCode> {
        let index = GraphemeIndex::of_window(self)?;
        if start > end || end > index.terminal().utf16 {
            return Err(WebErrorCode::Conflict);
        }
        let point = |utf8: u32, affinity| -> Result<TextPoint, WebErrorCode> {
            Ok(TextPoint {
                block: self.target.block(),
                byte: self
                    .start_byte
                    .checked_add(utf8)
                    .ok_or(WebErrorCode::Limit)?,
                affinity,
            })
        };
        if start == end {
            // A caret inside a cluster rests before it, so typing never lands between
            // a letter and its marks.
            let caret = point(
                index.snap_utf16(start, Snap::Back).utf8,
                Affinity::Downstream,
            )?;
            return Ok(Selection {
                anchor: caret,
                focus: caret,
            });
        }
        let first = point(
            index.snap_utf16(start, Snap::Back).utf8,
            Affinity::Downstream,
        )?;
        let last = point(
            index.snap_utf16(end, Snap::Forward).utf8,
            Affinity::Upstream,
        )?;
        Ok(if backward {
            Selection {
                anchor: last,
                focus: first,
            }
        } else {
            Selection {
                anchor: first,
                focus: last,
            }
        })
    }

    fn to_dom(&self, selection: Selection) -> Result<DomRange, WebErrorCode> {
        let index = GraphemeIndex::of_window(self)?;
        let block = self.target.block();
        let local = |point: TextPoint| -> Result<u32, WebErrorCode> {
            // A point of another paragraph, or outside this window, is stale geometry.
            if point.block != block {
                return Err(WebErrorCode::Conflict);
            }
            point
                .byte
                .checked_sub(self.start_byte)
                .filter(|byte| *byte <= index.terminal().utf8)
                .ok_or(WebErrorCode::Conflict)
        };
        let (anchor, focus) = (local(selection.anchor)?, local(selection.focus)?);
        if anchor == focus {
            let snap = match selection.focus.affinity {
                Affinity::Upstream => Snap::Back,
                Affinity::Downstream => Snap::Forward,
            };
            let caret = index.snap_utf8(focus, snap).utf16;
            return Ok(DomRange {
                start: caret,
                end: caret,
                backward: false,
            });
        }
        let (low, high) = (anchor.min(focus), anchor.max(focus));
        Ok(DomRange {
            start: index.snap_utf8(low, Snap::Back).utf16,
            end: index.snap_utf8(high, Snap::Forward).utf16,
            backward: focus < anchor,
        })
    }
}

//! What to call an object of a slide that has no text to be known by.

use maktab_protocol::web::scene::ObjectName;
use shara2e7_core::edit::{families, ElementKind, KeptKind, ShapeKind, SlideElement};

/// What `el` is, in English and Arabic. A ready shape has the name of the desktop app.
pub(crate) fn name_of(el: &SlideElement) -> ObjectName {
    let (en, ar) = match &el.kind {
        ElementKind::Chart(_) => ("Chart", "مخطط بياني"),
        ElementKind::SmartArt(_) => ("SmartArt", "SmartArt"),
        ElementKind::Shape { shape, .. } => shape_name(shape),
        ElementKind::Image { .. } => ("Picture", "صورة"),
        ElementKind::Table { .. } => ("Table", "جدول"),
        ElementKind::Kept { what, .. } => match what {
            KeptKind::Chart => ("Chart", "مخطط بياني"),
            KeptKind::Diagram => ("Diagram", "رسم تخطيطي"),
            KeptKind::Media => ("Media", "وسائط"),
            KeptKind::Connector => ("Connector", "موصل"),
            KeptKind::Picture => ("Picture", "صورة"),
            KeptKind::Group => ("Group", "مجموعة"),
            KeptKind::Ink => ("Ink", "حبر"),
            KeptKind::Ole => ("OLE object", "كائن OLE"),
            KeptKind::Model => ("3D model", "نموذج ثلاثي الأبعاد"),
            KeptKind::Outline => ("Shape outline", "محيط الشكل"),
            KeptKind::Effect => ("Visual effect", "تأثير مرئي"),
            KeptKind::Object => ("Object", "عنصر"),
        },
    };
    ObjectName {
        en: en.to_owned(),
        ar: ar.to_owned(),
    }
}

fn shape_name(shape: &ShapeKind) -> (&'static str, &'static str) {
    if shape == &ShapeKind::TextBox {
        return ("Text box", "مربع نص");
    }
    let Some(ready) = shape.ready() else {
        return ("Shape", "شكل");
    };
    let named = families()
        .iter()
        .flat_map(|family| &family.shapes)
        .find(|named| named.shape.id() == ready.id());
    match named {
        Some(named) => (named.en, named.ar),
        // The names to choose from have no lines.
        None if ready.is_line() => ("Line", "خط"),
        None => ("Shape", "شكل"),
    }
}

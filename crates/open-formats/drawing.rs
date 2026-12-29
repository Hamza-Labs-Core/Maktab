//! Portable drawing interchange for the editor, phone and agent.
use rosoom_core::edit::{DiagramSession, NodeKind};

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Keep the editable diagram alongside the standard ODF drawing in both encodings.
#[tracing::instrument(skip_all, name = "drawing.export", fields(format = if flat { "fodg" } else { "odg" }))]
pub fn odg(session: &DiagramSession, flat: bool) -> Option<Vec<u8>> {
    let bytes = if flat {
        rosoom_core::write::write_fodg(session)
            .ok()
            .map(String::into_bytes)
    } else {
        rosoom_core::write::write_odg(session).ok()
    };
    tracing::info!(outcome = if bytes.is_some() { "ok" } else { "refused" });
    bytes
}

/// Editable SVGs carry an exact rendering and the corresponding diagram. Ignore a
/// stale or unrelated model if another editor subsequently changed the picture.
pub fn svg(session: &DiagramSession) -> Option<Vec<u8>> {
    if session.pages().len() != 1 {
        return None;
    }
    let mut rendered = rosoom_core::write::write_svg(session, 0).ok()?;
    let end = rendered.rfind("</svg>")?;
    let diagram = rosoom_core::write::write_drawio(session).ok()?;
    rendered.insert_str(
        end,
        &format!(
            "<metadata id=\"maktab-diagram\">{}</metadata>",
            xml(&diagram)
        ),
    );
    Some(rendered.into_bytes())
}

pub fn editable_svg(bytes: &[u8], import_shapes: bool) -> Option<DiagramSession> {
    let source = std::str::from_utf8(bytes).ok()?;
    let tree = roxmltree::Document::parse(source).ok()?;
    let root = tree.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    if let Some(model) = root.children().find(|n| {
        n.is_element()
            && n.tag_name().name() == "metadata"
            && n.attribute("id") == Some("maktab-diagram")
    }) {
        let session = DiagramSession::from_drawio(model.text()?.as_bytes()).ok()?;
        return (svg(&session)?.as_slice() == bytes).then_some(session);
    }
    // Web Save must not replace an independent illustration with inferred geometry.
    if !import_shapes {
        return None;
    }
    // A small, explicitly supported subset. Rich SVGs use the native viewer.
    let mut session = DiagramSession::new_blank(1200., 800.).ok()?;
    for element in root.children().filter(|n| n.is_element()) {
        let kind = match element.tag_name().name() {
            "text" => NodeKind::TextBox,
            "rect" => NodeKind::Rectangle,
            _ => return None,
        };
        if element.children().any(|n| n.is_element())
            || element.attributes().any(|a| {
                !matches!(
                    a.name(),
                    "x" | "y" | "width" | "height" | "id" | "aria-label"
                )
            })
        {
            return None;
        }
        let num = |name, default| {
            element
                .attribute(name)
                .map_or(Some(default), |s| s.parse::<f32>().ok())
        };
        let area = rosoom_core::Box2 {
            x: num("x", 0.)?,
            y: num("y", 0.)?,
            w: num("width", 120.)?,
            h: num("height", 32.)?,
        };
        let label = element
            .text()
            .or_else(|| element.attribute("aria-label"))
            .unwrap_or_default();
        session.insert_node(0, 0, kind, area, label).ok()?;
    }
    Some(session)
}

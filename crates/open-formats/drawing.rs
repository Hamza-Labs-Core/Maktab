//! Portable drawing interchange for the editor, phone and agent.
use rosoom_core::edit::{DiagramSession, NodeKind};
use std::fmt::Write as _;

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Flat ODF or a stored ZIP. The media type must come before all other parts.
pub fn odg(session: &DiagramSession, flat: bool) -> Option<Vec<u8>> {
    let mime = "application/vnd.oasis.opendocument.graphics";
    let root = if flat { "document" } else { "document-content" };
    let mut body = format!(
        r#"<office:{root} xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3" office:mimetype="{mime}"><office:automatic-styles>"#
    );
    let color = |[r, g, b, _]: [u8; 4]| format!("#{r:02x}{g:02x}{b:02x}");
    for (i, page) in session.pages().iter().enumerate() {
        for n in &page.nodes {
            let fill = if let Some(value) = n.fill {
                format!(r#"draw:fill="solid" draw:fill-color="{}""#, color(value))
            } else {
                r#"draw:fill="none""#.to_owned()
            };
            write!(body,r#"<style:style style:name="s{i}_{}" style:family="graphic"><style:graphic-properties {fill} draw:stroke="solid" svg:stroke-color="{}" svg:stroke-width="{}pt"/><style:text-properties fo:font-size="{}pt" fo:color="{}" fo:font-family="{}"/></style:style>"#,n.id,color(n.stroke),n.stroke_width,n.font_size,color(n.text_color),xml(&n.font_family)).ok()?;
        }
    }
    body.push_str("</office:automatic-styles><office:body><office:drawing>");
    for (i, page) in session.pages().iter().enumerate() {
        write!(body, r#"<draw:page draw:name="{}">"#, xml(&page.name)).ok()?;
        for n in &page.nodes {
            if n.art.is_some() || n.group || n.rotation_deg != 0.0 {
                return None;
            }
            let tag = match n.kind {
                NodeKind::Ellipse => "ellipse",
                NodeKind::Rectangle | NodeKind::TextBox | NodeKind::RoundedRect => "rect",
                _ => return None,
            };
            let b = n.bounds;
            write!(body,r#"<draw:{tag} draw:id="n{i}_{0}" draw:style-name="s{i}_{0}" svg:x="{1}pt" svg:y="{2}pt" svg:width="{3}pt" svg:height="{4}pt"><text:p>{5}</text:p></draw:{tag}>"#,n.id,b.x,b.y,b.w,b.h,xml(&n.label)).ok()?;
        }
        for edge in &page.edges {
            let from = edge.from_node?.0;
            let to = edge.to_node?.0;
            write!(body,r#"<draw:connector draw:start-shape="n{i}_{from}" draw:end-shape="n{i}_{to}"><text:p>{}</text:p></draw:connector>"#,xml(&edge.label)).ok()?;
        }
        body.push_str("</draw:page>");
    }
    write!(body, "</office:drawing></office:body></office:{root}>").ok()?;
    if flat {
        return Some(body.into_bytes());
    }
    let manifest = format!(
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="{mime}"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#
    );
    // Fixed, ASCII member names and STORED data only. Keep the worker's existing
    // dependency set and borrow the XML until it is copied into the final buffer.
    let parts = [
        ("mimetype", mime),
        ("content.xml", body.as_str()),
        ("META-INF/manifest.xml", manifest.as_str()),
    ];
    let mut archive = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in parts {
        let offset = u32::try_from(archive.len()).ok()?;
        let size = u32::try_from(data.len()).ok()?;
        let mut crc = flate2::Crc::new();
        crc.update(data.as_bytes());
        // The local and directory records share version, flags, method, DOS time
        // and date (1980-01-01), CRC, sizes, name length and zero extra fields.
        archive.extend_from_slice(b"PK\x03\x04");
        directory.extend_from_slice(b"PK\x01\x02\x14\x00");
        for record in [&mut archive, &mut directory] {
            record.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 33, 0]);
            record.extend_from_slice(&crc.sum().to_le_bytes());
            record.extend_from_slice(&size.to_le_bytes());
            record.extend_from_slice(&size.to_le_bytes());
            record.extend_from_slice(&u16::try_from(name.len()).ok()?.to_le_bytes());
            record.extend_from_slice(&[0; 2]);
        }
        archive.extend_from_slice(name.as_bytes());
        archive.extend_from_slice(data.as_bytes());
        directory.extend_from_slice(&[0; 10]); // no comment, disk number or attributes
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let offset = u32::try_from(archive.len()).ok()?;
    let size = u32::try_from(directory.len()).ok()?;
    let count = u16::try_from(parts.len()).ok()?;
    archive.extend_from_slice(&directory);
    archive.extend_from_slice(b"PK\x05\x06");
    archive.extend_from_slice(&[0; 4]); // single disk
    archive.extend_from_slice(&count.to_le_bytes());
    archive.extend_from_slice(&count.to_le_bytes());
    archive.extend_from_slice(&size.to_le_bytes());
    archive.extend_from_slice(&offset.to_le_bytes());
    archive.extend_from_slice(&[0; 2]);
    Some(archive)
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

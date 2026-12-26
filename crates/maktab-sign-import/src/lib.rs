//! Offline importer. Run under the regional worker's process memory and CPU limits.
use jadawel_core::{
    security::{parse_xml_safe, SafeZip},
    CellValue, SecurityLimits, SourceFormat,
};
use maktab_protocol::sign::automation::{MaskedRow, RowError};
use std::{collections::HashMap, time::Instant};
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Xlsx,
}
#[derive(Debug)]
pub struct Rejected;
type Result<T> = std::result::Result<T, Rejected>;
pub struct Row {
    pub row: u32,
    pub email: String,
    pub phone: String,
    pub identifier: String,
    pub locale: String,
    pub error: Option<RowError>,
}
impl Row {
    pub fn masked(&self) -> MaskedRow {
        MaskedRow {
            row: self.row,
            target: "***@***".into(),
            error: self.error,
        }
    }
}
fn package(input: &[u8], limits: &SecurityLimits) -> Result<()> {
    // Strict single-disk, non-ZIP64 profile without archive comments.
    let end = input
        .get(input.len().checked_sub(22).ok_or(Rejected)?..)
        .ok_or(Rejected)?;
    if !end.starts_with(b"PK\x05\x06\0\0\0\0") || end[20..] != [0, 0] || end[8..10] != end[10..12] {
        return Err(Rejected);
    }
    let entries = u16::from_le_bytes([end[10], end[11]]) as usize;
    let mut zip = SafeZip::open(input, limits.clone()).map_err(|_| Rejected)?;
    if entries != zip.entry_names().len()
        || !zip.ignored_active_parts.is_empty()
        || ![
            "[Content_Types].xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml",
            "xl/_rels/workbook.xml.rels",
            "_rels/.rels",
        ]
        .iter()
        .all(|p| zip.contains(p))
    {
        return Err(Rejected);
    }
    let mut sheets = 0;
    let mut coordinates = std::collections::HashSet::new();
    for path in zip.entry_names() {
        if !matches!(
            path.as_str(),
            "[Content_Types].xml"
                | "_rels/.rels"
                | "xl/workbook.xml"
                | "xl/_rels/workbook.xml.rels"
                | "xl/worksheets/sheet1.xml"
                | "xl/styles.xml"
                | "xl/theme/theme1.xml"
                | "xl/sharedStrings.xml"
                | "docProps/app.xml"
                | "docProps/core.xml"
        ) {
            return Err(Rejected);
        }
        let xml = zip
            .read_utf8(&path)
            .map_err(|_| Rejected)?
            .ok_or(Rejected)?;
        let doc = parse_xml_safe(&path, &xml, limits).map_err(|_| Rejected)?;
        let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        for node in doc.descendants().filter(|n| n.is_element()) {
            let name = node.tag_name().name();
            if matches!(
                name,
                "f" | "formula"
                    | "formula1"
                    | "formula2"
                    | "definedName"
                    | "externalReference"
                    | "connection"
                    | "hyperlink"
                    | "oleObject"
                    | "mergeCell"
                    | "dataValidation"
                    | "AlternateContent"
            ) || node
                .attribute("hidden")
                .is_some_and(|v| v != "0" && v != "false")
                || node.attribute("state").is_some_and(|v| v != "visible")
            {
                return Err(Rejected);
            }
            if matches!(
                name,
                "sheet" | "worksheet" | "c" | "row" | "v" | "sst" | "si"
            ) && node.tag_name().namespace() != Some(ns)
            {
                return Err(Rejected);
            }
            if name == "sheet" {
                sheets += 1;
            }
            if name == "c"
                && !coordinates.insert(node.attribute("r").ok_or(Rejected)?.to_ascii_uppercase())
            {
                return Err(Rejected);
            }
            if name == "c" && !matches!(node.attribute("t"), Some("s" | "inlineStr")) {
                return Err(Rejected);
            }
            if name == "v" && node.parent_element().and_then(|p| p.attribute("t")) != Some("s") {
                return Err(Rejected);
            }
            for attr in node.attributes() {
                let v = attr.value().to_ascii_lowercase();
                if [
                    "macroenabled",
                    "vbaproject",
                    "externallink",
                    "connections",
                    "activex",
                ]
                .iter()
                .any(|x| v.contains(x))
                    || attr.name() == "TargetMode" && v != "internal"
                    || attr.name() == "Target"
                        && (v.contains([':', '\\', '%']) || v.contains("..") || v.starts_with("//"))
                {
                    return Err(Rejected);
                }
            }
        }
    }
    if sheets != 1 {
        return Err(Rejected);
    }
    Ok(())
}
fn phone(s: &str) -> bool {
    s.strip_prefix('+').is_some_and(|n| {
        (8..=15).contains(&n.len()) && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
    })
}
// The CSV library is deliberately forgiving of malformed quoting.
// Reject ambiguous input before handing it to either parser.
fn csv_syntax(text: &str) -> Result<()> {
    let mut quoted = false;
    let mut start = true;
    let mut closed = false;
    let mut bytes = text.bytes().peekable();
    while let Some(b) = bytes.next() {
        match b {
            b'"' if quoted && bytes.peek() == Some(&b'"') => {
                bytes.next();
            }
            b'"' if quoted => {
                quoted = false;
                closed = true;
            }
            b'"' if start => {
                quoted = true;
                start = false;
            }
            b'"' => return Err(Rejected),
            b'\r' if bytes.peek() != Some(&b'\n') => return Err(Rejected),
            b'\r' | b'\n' if quoted => return Err(Rejected),

            b'\r' => {}
            b',' | b'\n' if !quoted => {
                start = true;
                closed = false;
            }
            _ if closed => return Err(Rejected),
            _ => start = false,
        }
    }
    if quoted {
        return Err(Rejected);
    }
    Ok(())
}
fn rows(data: Vec<Vec<String>>) -> Result<Vec<Row>> {
    if !(2..=5001).contains(&data.len()) {
        return Err(Rejected);
    }
    let mut cols = HashMap::new();
    for (i, h) in data[0].iter().enumerate() {
        let key = match h.trim().to_ascii_lowercase().as_str() {
            "email" | "البريد الإلكتروني" => "email",
            "phone" | "الهاتف" => "phone",
            "locale" | "اللغة" => "locale",
            "id" | "المعرف" => "id",
            _ => return Err(Rejected),
        };
        if cols.insert(key, i).is_some() {
            return Err(Rejected);
        }
    }
    if !cols.contains_key("email") || !cols.contains_key("locale") {
        return Err(Rejected);
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Row> = Vec::new();
    for (i, r) in data.iter().enumerate().skip(1) {
        if r.len() != cols.len() {
            return Err(Rejected);
        }
        for (k, v) in r.iter().enumerate() {
            let control=v.chars().any(|c| c.is_control() || matches!(c,
                '\u{feff}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'));
            let prefix = v.trim_start().starts_with(['=', '-', '@', '+']);
            let international = cols.get("phone") == Some(&k) && phone(v);
            if v.len() > 512 || control || (prefix && !international) {
                return Err(Rejected);
            }
        }
        let get = |key: &str| cols.get(key).map_or("", |&k| r[k].trim());
        let email = get("email").to_ascii_lowercase();
        let error = if r.iter().any(|s| s.trim().is_empty()) {
            Some(RowError::Required)
        } else if !matches!(get("locale"), "en" | "ar") {
            Some(RowError::Locale)
        } else if !email
            .split_once('@')
            .is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.contains('@'))
            || email.chars().any(char::is_whitespace)
            || cols.contains_key("phone") && !phone(get("phone"))
        {
            Some(RowError::Contact)
        } else if let Some(first) = seen.insert(email.clone(), out.len()) {
            out[first].error = Some(RowError::Duplicate);
            Some(RowError::Duplicate)
        } else {
            None
        };
        out.push(Row {
            row: i as u32 + 1,
            email,
            phone: get("phone").into(),
            identifier: get("id").into(),
            locale: get("locale").into(),
            error,
        });
    }
    Ok(out)
}
pub fn preview(input: &[u8], format: Format) -> Result<Vec<Row>> {
    let start = Instant::now();
    tracing::info!(name:"bulk.preflight",xlsx=format==Format::Xlsx);
    if input.len() > 2_000_000 || input.starts_with(b"PK") == (format == Format::Csv) {
        return Err(Rejected);
    }
    let limits = SecurityLimits {
        max_input_bytes: 2_000_000,
        max_zip_entries: 16,
        max_entry_uncompressed_bytes: 4_000_000,
        max_total_uncompressed_bytes: 12_000_000,
        max_xml_nodes: 150000,
        max_xml_depth: 32,
        max_sheets: 1,
        max_shared_strings: 20004,
        max_materialized_cells: 20004,
        max_row_index: 5000,
        max_col_index: 3,
        ..Default::default()
    };
    let _quiet = tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
    let raw = match format {
        Format::Csv => {
            let text = std::str::from_utf8(input).map_err(|_| Rejected)?;
            if text.contains(['\t', '\0', ';', '|']) || text.lines().count() > 5001 {
                return Err(Rejected);
            }
            csv_syntax(text.trim_start_matches('\u{feff}'))?;
            let mut reader = csv::ReaderBuilder::new()
                .has_headers(false)
                .from_reader(input);
            let mut data = Vec::new();
            for record in reader.records() {
                let record = record.map_err(|_| Rejected)?;
                if record.len() > 4 {
                    return Err(Rejected);
                }
                data.push(record.iter().map(String::from).collect());
            }
            Some(rows(data)?)
        }
        Format::Xlsx => {
            package(input, &limits)?;
            None
        }
    };
    let hint = if raw.is_some() {
        "import.csv"
    } else {
        "import.xlsx"
    };
    let book = jadawel_core::parse_bytes(input, Some(hint), &limits).map_err(|_| Rejected)?;
    if !matches!(
        (format, book.source_format),
        (Format::Csv, SourceFormat::Csv) | (Format::Xlsx, SourceFormat::Xlsx)
    ) || book.sheets.len() != 1
        || !book.defined_names.is_empty()
        || start.elapsed().as_secs() >= 5
    {
        return Err(Rejected);
    }
    let sheet = &book.sheets[0];
    if sheet.truncated
        || sheet.cells.values().any(|c| {
            c.formula.is_some()
                || c.array_range.is_some()
                || c.spill.is_some()
                || c.hyperlink.is_some()
        })
    {
        return Err(Rejected);
    }
    if let Some(rows) = raw {
        return Ok(rows);
    }
    let mut data: Vec<Vec<String>> = Vec::new();
    for (&(r, c), cell) in &sheet.cells {
        if r > 5000 || c > 3 {
            return Err(Rejected);
        }
        let CellValue::Text(s) = &cell.value else {
            return Err(Rejected);
        };
        data.resize_with(data.len().max(r as usize + 1), Vec::new);
        let row = &mut data[r as usize];
        row.resize(c as usize + 1, String::new());
        row[c as usize] = s.to_string();
    }
    rows(data)
}

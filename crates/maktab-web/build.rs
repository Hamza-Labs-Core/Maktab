//! Writes the texts of each language without their keys, in the order of the fields of `Texts`
//! in `src/locale.rs`. A text that is missing, or that no field asks for, stops the build.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs};

/// The JSON key of each field, in order: `open_file` is `openFile`, unless it is renamed.
fn keys(source: &str) -> Vec<String> {
    let (_, fields) = source
        .split_once("pub struct Texts {")
        .expect("src/locale.rs declares Texts");
    let mut keys = Vec::new();
    let mut renamed = None;
    for line in fields
        .lines()
        .map(str::trim)
        .take_while(|&line| line != "}")
    {
        if let Some(rest) = line.strip_prefix("#[serde(rename = \"") {
            renamed = rest.split('"').next().map(str::to_owned);
        } else if let Some(rest) = line.strip_prefix("pub ") {
            let field = rest
                .strip_suffix(": String,")
                .expect("each field of Texts is a String");
            keys.push(renamed.take().unwrap_or_else(|| camel_case(field)));
        }
    }
    keys
}

fn camel_case(field: &str) -> String {
    let mut key = String::with_capacity(field.len());
    for part in field.split('_') {
        let first = usize::from(!key.is_empty()).min(part.len());
        key.push_str(&part[..first].to_ascii_uppercase());
        key.push_str(&part[first..]);
    }
    key
}

fn main() {
    println!("cargo::rerun-if-changed=src/locale.rs");
    let keys = keys(&fs::read_to_string("src/locale.rs").expect("src/locale.rs"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    for language in ["ar", "en"] {
        let path = format!("locales/{language}.json");
        println!("cargo::rerun-if-changed={path}");
        let json = fs::read_to_string(&path).expect("the texts of a language");
        let mut catalog: BTreeMap<String, String> =
            serde_json::from_str(&json).expect("a locale JSON must be text by key");
        let texts: Vec<String> = keys
            .iter()
            .map(|key| {
                let text = catalog.remove(key);
                text.unwrap_or_else(|| panic!("no text for {key} in {path}"))
            })
            .collect();
        assert!(catalog.is_empty(), "{path} has unknown keys: {catalog:?}");
        assert!(texts.iter().all(|text| !text.contains('\0')), "{path}");
        fs::write(out.join(format!("{language}.txt")), texts.join("\0")).expect("OUT_DIR");
    }
}

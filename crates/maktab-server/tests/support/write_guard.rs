//! Finds every function that writes a table a restore can give back, in `src` and in the
//! migrations, for the guards of `restore_access.rs` and `identity_restore.rs`.
//!
//! Each function is read whole: its lines are joined, so a statement split across lines
//! or string pieces is one statement. Matching ignores case and quotes (`"acl_entries"`,
//! `public."acl_entries"`, `'UPDATE ' || ...`). A write whose table is not written out
//! (`UPDATE {table}`, `format!`, `EXECUTE format('UPDATE %I ...')`, `|| quote_ident(...)`)
//! is dynamic: the guards refuse it unless it is listed. Callers are found by name, also
//! where a function is passed on or stored rather than called (`.map(Self::revoke)`).
//!
//! SQL comments (`--` and `/* */`, also between a keyword and its table) are removed
//! first, but never inside a string literal (`'--'`). A function body may be quoted with
//! any dollar tag (`$body$ ... $body$`), and `MERGE ... THEN UPDATE` or `THEN DELETE`
//! writes the merged table.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// One function (or the statements of a migration outside any function).
pub struct Body {
    /// `file::function`.
    pub at: String,
    /// The text with every string kept, lower case, quotes and punctuation as spaces.
    pub sql: String,
    /// The code with string contents blanked, for finding callers.
    pub code: String,
}

/// What a function writes.
#[derive(Default, Debug)]
pub struct Writes {
    /// Tables of the list given that it updates, deletes from or truncates, or upserts.
    pub tables: Vec<String>,
    /// It writes a table whose name is built at run time.
    pub dynamic: bool,
}

/// The kind of each byte of a Rust file: code, string contents, or comment.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    Str,
    Comment,
}

/// Classify every byte of Rust source. Handles `"..."` with escapes, raw strings
/// (`r"..."`, `r#"..."#`), byte strings, char literals (`'"'`, `'\''`) and comments.
fn classify(text: &[u8]) -> Vec<Kind> {
    let mut kinds = vec![Kind::Code; text.len()];
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        let next = text.get(i + 1).copied();
        if c == b'/' && next == Some(b'/') {
            while i < text.len() && text[i] != b'\n' {
                kinds[i] = Kind::Comment;
                i += 1;
            }
        } else if c == b'/' && next == Some(b'*') {
            let mut depth = 0;
            while i < text.len() {
                if text[i] == b'/' && text.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    kinds[i] = Kind::Comment;
                    kinds[i + 1] = Kind::Comment;
                    i += 2;
                    continue;
                }
                if text[i] == b'*' && text.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    kinds[i] = Kind::Comment;
                    kinds[i + 1] = Kind::Comment;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                kinds[i] = Kind::Comment;
                i += 1;
            }
        } else if c == b'r'
            && (next == Some(b'"') || next == Some(b'#'))
            && (i == 0 || !(text[i - 1].is_ascii_alphanumeric() || text[i - 1] == b'_'))
        {
            // A raw string: r"..." or r#"..."#.
            let mut j = i + 1;
            let mut hashes = 0;
            while text.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if text.get(j) != Some(&b'"') {
                i += 1;
                continue;
            }
            j += 1;
            let start = j;
            loop {
                if j >= text.len() {
                    break;
                }
                if text[j] == b'"'
                    && text[j + 1..].iter().take(hashes).all(|b| *b == b'#')
                    && text.len() >= j + 1 + hashes
                {
                    break;
                }
                j += 1;
            }
            for kind in &mut kinds[start..j.min(text.len())] {
                *kind = Kind::Str;
            }
            i = j + 1 + hashes;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < text.len() && text[j] != b'"' {
                if text[j] == b'\\' {
                    kinds[j] = Kind::Str;
                    j += 1;
                }
                if j < text.len() {
                    kinds[j] = Kind::Str;
                }
                j += 1;
            }
            i = j + 1;
        } else if c == b'\'' {
            // A char literal, not a lifetime: 'x', '\n', '\'', '\u{..}'.
            if next == Some(b'\\') {
                let mut j = i + 2;
                while j < text.len() && text[j] != b'\'' {
                    j += 1;
                }
                i = j + 1;
            } else if text.get(i + 2) == Some(&b'\'') {
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    kinds
}

/// SQL without its comments: `-- ...` to the end of the line and `/* ... */` (nested)
/// become a space. String literals (`'...'`, with `''` inside) and quoted names (`"..."`)
/// are kept whole, so `'--'` is not a comment. Dollar quotes are kept as they are: the
/// SQL inside a function body is read too.
pub fn strip_sql_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        if c == b'-' && next == Some(b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(b' ');
        } else if c == b'/' && next == Some(b'*') {
            let mut depth = 0;
            while i < bytes.len() {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            out.push(b' ');
        } else if c == b'\'' || c == b'"' {
            // A string literal or a quoted name, kept whole; a doubled quote stays inside.
            out.push(c);
            i += 1;
            while i < bytes.len() {
                out.push(bytes[i]);
                if bytes[i] == c {
                    if bytes.get(i + 1) == Some(&c) {
                        out.push(c);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8(out).expect("comments end at ASCII bytes")
}

/// Lower case, without comments and double quotes, with single quotes, backslashes and
/// punctuation that splits SQL across string pieces turned into spaces, and runs of space
/// folded.
pub fn normalize(text: &str) -> String {
    let spaced: String = strip_sql_comments(text)
        .chars()
        .map(|c| match c {
            '\'' | '\\' | '(' | ')' | ',' | ';' | '\n' | '\r' | '\t' => ' ',
            c => c.to_ascii_lowercase(),
        })
        // A quoted name is the name: `public."acl_entries"`.
        .filter(|c| *c != '"')
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The leading identifier of a word, without `public.` and `only`.
fn ident(word: &str) -> &str {
    let word = word.strip_prefix("public.").unwrap_or(word);
    let end = word
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(word.len());
    &word[..end]
}

/// Whether a word names a table built at run time.
fn is_dynamic(word: &str) -> bool {
    [
        "{",
        "%",
        "$",
        "&",
        "||",
        "+",
        "format",
        "quote_ident",
        "concat",
    ]
    .iter()
    .any(|marker| word.starts_with(marker))
}

/// The writes of one normalized body to `tables`.
pub fn writes(sql: &str, tables: &[&str]) -> Writes {
    let words: Vec<&str> = sql.split(' ').collect();
    let mut found = Writes::default();
    let mut inserting: Option<&str> = None;
    let mut merging: Option<&str> = None;
    let target = |found: &mut Writes, from: usize| {
        let mut at = from;
        while let Some(word) = words.get(at) {
            if *word == "only" || *word == "table" {
                at += 1;
                continue;
            }
            if is_dynamic(word) {
                found.dynamic = true;
            } else if tables.contains(&ident(word)) {
                found.tables.push(ident(word).to_owned());
            }
            return;
        }
    };
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or_default();
        let before = if i == 0 { "" } else { words[i - 1] };
        match *word {
            "insert" if next == "into" => {
                inserting = words.get(i + 2).map(|word| ident(word));
            }
            "merge" if next == "into" => {
                let at = if words.get(i + 2) == Some(&"only") {
                    i + 3
                } else {
                    i + 2
                };
                merging = words.get(at).map(|word| ident(word));
                if words.get(at).is_some_and(|word| is_dynamic(word)) {
                    found.dynamic = true;
                }
            }
            // MERGE ... WHEN MATCHED THEN UPDATE SET / THEN DELETE writes the merged table.
            // Narrowed so PL/pgSQL `IF ... THEN UPDATE <table>` / `THEN DELETE FROM <table>`
            // fall through to the direct UPDATE / DELETE arms below.
            "update" if before == "then" && next == "set" => {
                if let Some(table) = merging.filter(|table| tables.contains(table)) {
                    found.tables.push(table.to_owned());
                }
            }
            "delete" if before == "then" && next != "from" => {
                if let Some(table) = merging.filter(|table| tables.contains(table)) {
                    found.tables.push(table.to_owned());
                }
            }
            "update" if before == "do" => {
                if let Some(table) = inserting.filter(|table| tables.contains(table)) {
                    found.tables.push(table.to_owned());
                }
            }
            // SELECT ... FOR UPDATE, FOR NO KEY UPDATE: a lock, not a write.
            "update" if before == "for" || before == "key" => {}
            "update" => target(&mut found, i + 1),
            "delete" if next == "from" => target(&mut found, i + 2),
            "truncate" => target(&mut found, i + 1),
            _ => {}
        }
    }
    found.tables.sort();
    found.tables.dedup();
    found
}

/// Whether `code` mentions the function `name` other than by declaring it: a call, a
/// path, or a function passed on or stored.
pub fn references(code: &str, name: &str) -> bool {
    let bytes = code.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    code.match_indices(name).any(|(at, _)| {
        let end = at + name.len();
        let bounded =
            (at == 0 || !is_ident(bytes[at - 1])) && (end == bytes.len() || !is_ident(bytes[end]));
        bounded && !code[..at].trim_end().ends_with("fn")
    })
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source folder") {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The SQL of Rust source: the string contents only. Code between two strings that only
/// joins them (`concat!("UPDATE ", "t")`, line breaks, commas) disappears; any other code
/// there (`"UPDATE " + &table`) becomes `{code}`, a table name built at run time.
fn sql_of(bytes: &[u8], kinds: &[Kind]) -> String {
    let mut sql = String::with_capacity(bytes.len());
    let mut code = String::new();
    for (b, kind) in bytes.iter().zip(kinds) {
        match kind {
            Kind::Str => {
                if !code.is_empty() {
                    let joins = code
                        .trim()
                        .trim_start_matches(['"', ','])
                        .trim_end_matches(['"', ','])
                        .trim()
                        .is_empty();
                    // A line break between pieces: a `--` in one string ends with it.
                    sql += if joins { "\n" } else { "\n{code}\n" };
                    code.clear();
                }
                sql.push(*b as char);
            }
            Kind::Code => code.push(*b as char),
            Kind::Comment => {}
        }
    }
    // Code after the last string can still add to it.
    if !code.trim().trim_start_matches('"').trim().is_empty() {
        sql += "\n{code}\n";
    }
    sql
}

/// The normalized SQL of a piece of Rust source.
pub fn rust_sql(source: &str) -> String {
    let bytes = source.as_bytes();
    normalize(&sql_of(bytes, &classify(bytes)))
}

/// The part of a Rust file before its test module. The module must be the last thing in
/// the file: code after it would be hidden from the guards.
pub fn without_tests(text: &str) -> Result<&str, &'static str> {
    let Some((code, tests)) = text.split_once("#[cfg(test)]\nmod ") else {
        return Ok(text);
    };
    let (first, rest) = tests.split_once('\n').unwrap_or((tests, ""));
    let name = first.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    let after = match &first[name.len()..] {
        // The whole module is on this line.
        ";" | " {}" => Some(rest),
        // It ends at the first `}` that starts a line.
        " {" => tests.split_once("\n}").map(|(_, after)| after),
        _ => None,
    };
    if after.is_some_and(|after| after.trim().is_empty()) {
        Ok(code)
    } else {
        Err("the test module must be the last thing in the file, or the guards miss code")
    }
}

/// Every function of `src`, without tests, whole.
pub fn rust_functions() -> Vec<Body> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut bodies = Vec::new();
    for path in files {
        let file = path
            .strip_prefix(&src)
            .expect("inside src")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path)
            .expect("source file")
            .replace("\r\n", "\n");
        let text = without_tests(&text).unwrap_or_else(|why| panic!("{file}: {why}"));
        let bytes = text.as_bytes();
        let kinds = classify(bytes);
        let code: String = bytes
            .iter()
            .zip(&kinds)
            .map(|(b, kind)| if *kind == Kind::Code { *b as char } else { ' ' })
            .collect();
        // Function starts, found in code only.
        let mut starts = vec![(0, String::from("(module)"))];
        let code_bytes = code.as_bytes();
        for (at, _) in code.match_indices("fn ") {
            if at > 0 && (code_bytes[at - 1].is_ascii_alphanumeric() || code_bytes[at - 1] == b'_')
            {
                continue;
            }
            let name: String = code[at + 3..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                starts.push((at, name));
            }
        }
        for (index, (start, name)) in starts.iter().enumerate() {
            let end = starts.get(index + 1).map_or(text.len(), |(at, _)| *at);
            bodies.push(Body {
                at: format!("{file}::{name}"),
                sql: normalize(&sql_of(&bytes[*start..end], &kinds[*start..end])),
                code: code[*start..end].to_owned(),
            });
        }
    }
    bodies
}

/// Every function of the migrations whole, and the statements outside functions of each
/// migration together as `file::(statement)`.
pub fn sql_functions() -> Vec<Body> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut bodies = Vec::new();
    for entry in std::fs::read_dir(dir).expect("migrations") {
        let path = entry.expect("migration").path();
        let file = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let text = std::fs::read_to_string(&path).expect("migration text");
        bodies.extend(migration_functions(&file, &text));
    }
    bodies
}

/// The functions of one migration whole, and its other statements as `file::(statement)`.
pub fn migration_functions(file: &str, text: &str) -> Vec<Body> {
    let text = strip_sql_comments(text);
    let lower = text.to_ascii_lowercase();
    let mut bodies = Vec::new();
    let mut statements = String::new();
    let mut rest = 0;
    loop {
        let Some(found) = find_function(&lower[rest..]) else {
            statements += &text[rest..];
            break;
        };
        let (start, name) = (rest + found.0, found.1);
        statements += &text[rest..start];
        // The body is quoted with the first dollar tag after the name (`$$`, `$body$`);
        // the function ends where the same tag closes it.
        let end = dollar_tag(&lower[start..])
            .and_then(|(at, tag)| {
                let open = start + at + tag.len();
                lower[open..]
                    .find(&tag)
                    .map(|close| open + close + tag.len())
            })
            .unwrap_or(text.len());
        bodies.push(Body {
            at: format!("{file}::{name}"),
            sql: normalize(&text[start..end]),
            code: String::new(),
        });
        rest = end;
    }
    bodies.push(Body {
        at: format!("{file}::(statement)"),
        sql: normalize(&statements),
        code: String::new(),
    });
    bodies
}

/// The first dollar-quote tag (`$$`, `$body$`) in `lower`: where it starts, and the tag.
fn dollar_tag(lower: &str) -> Option<(usize, String)> {
    let bytes = lower.as_bytes();
    let mut from = 0;
    while let Some(at) = lower[from..].find('$') {
        let start = from + at;
        let mut end = start + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        // `$1` is a parameter, not a tag.
        let tag_is_name = end == start + 1 || !bytes[start + 1].is_ascii_digit();
        if bytes.get(end) == Some(&b'$') && tag_is_name {
            return Some((start, lower[start..=end].to_owned()));
        }
        from = start + 1;
    }
    None
}

/// The next `CREATE [OR REPLACE] FUNCTION name` in lower-case SQL: where it starts, and
/// the name.
fn find_function(lower: &str) -> Option<(usize, String)> {
    let mut from = 0;
    while let Some(at) = lower[from..].find("create") {
        let start = from + at;
        let words: Vec<&str> = lower[start..].split_whitespace().take(5).collect();
        let name = match words.as_slice() {
            ["create", "function", name, ..] => Some(*name),
            ["create", "or", "replace", "function", name] => Some(*name),
            _ => None,
        };
        if let Some(name) = name {
            let name: String = name
                .trim_start_matches("public.")
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            return Some((start, name));
        }
        from = start + "create".len();
    }
    None
}

#[cfg(test)]
mod tests {}

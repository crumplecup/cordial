//! A persisted query takes one key besides the database, and the key is a value the saved state holds.
//!
//! Given several arguments, salsa interns the tuple of them for the revision, and a saved state holds a memo named by that
//! interned value, which is not interned again in the revision of the run that restores it: reading the memo panics ("was not
//! interned in the latest revision"), after an edit, in a run that restores. One explicit interned key that does not expire
//! (`#[salsa::interned(persist, revisions = usize::MAX)]`) is what a saved state can hold.

use std::path::{Path, PathBuf};

fn sources(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// How many parameters the function that follows `lines[from]` has, and its name.
fn parameters_after(lines: &[&str], from: usize) -> Option<(String, usize)> {
    let mut signature = String::new();
    for line in &lines[from..] {
        let trimmed = line.trim_start();
        if signature.is_empty() && !(trimmed.contains("fn ") && !trimmed.starts_with("//")) {
            continue;
        }
        signature.push_str(trimmed);
        signature.push(' ');
        if trimmed.contains('{') || trimmed.ends_with(';') {
            break;
        }
    }
    let after_name = signature.split_once("fn ")?.1;
    let name: String = after_name.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    let open = after_name.find('(')?;
    let (mut depth, mut commas, mut any) = (0_i32, 0_usize, false);
    for c in after_name[open..].chars() {
        match c {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            ',' if depth == 1 => commas += 1,
            c if depth >= 1 && !c.is_whitespace() => any = true,
            _ => {}
        }
    }
    let trailing_comma = after_name[open..].split(')').next().is_some_and(|params| params.trim_end().ends_with(','));
    Some((name, if any { commas + 1 - usize::from(trailing_comma) } else { 0 }))
}

#[test]
fn every_persisted_query_of_cordial_takes_one_key_besides_the_database() {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let (mut seen, mut offenders) = (0_usize, Vec::new());
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !(trimmed.starts_with("#[salsa::tracked(") && trimmed.contains("persist")) {
                continue;
            }
            let Some((name, parameters)) = parameters_after(&lines, index + 1) else { continue };
            seen += 1;
            if parameters > 2 {
                offenders.push(format!("{}: `{name}` has {parameters} parameters", file.display()));
            }
        }
    }
    assert!(seen > 5, "persisted queries were found at all, or the check says nothing: {seen}");
    assert!(offenders.is_empty(), "persisted queries with more than one key: {offenders:#?}");
}

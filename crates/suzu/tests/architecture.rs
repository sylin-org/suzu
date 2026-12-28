//! Enforces the 5-context DDD monolith dependency DAG:
//!
//!   snapshot  -> (none)
//!   device    -> (none)
//!   sensor    -> snapshot
//!   composer  -> snapshot, device
//!   ingest    -> snapshot, device (+ config for atomic setup persistence)

use std::fs;
use std::path::Path;

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn assert_no_forbidden_imports(context: &str, forbidden: &[&str]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(context);
    let mut files = Vec::new();
    collect_rs_files(&root, &mut files);
    assert!(!files.is_empty(), "expected rust files under {context}/");

    for file in files {
        let content = fs::read_to_string(&file).expect("read source");
        for banned in forbidden {
            assert!(
                !imports(&content, banned),
                "DDD boundary violation in {}: {context} must not import {banned}",
                file.display()
            );
        }
    }
}

// Match lexical paths rather than lines. Skip prose in comments and string
// literals, preserving grouping punctuation and aliases across line breaks.
fn imports(source: &str, banned: &str) -> bool {
    let mut chars = source.chars().peekable();
    let mut words = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                chars.by_ref().take_while(|c| *c != '\n').for_each(drop);
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1;
                while let Some(x) = chars.next() {
                    if x == '/' && chars.peek() == Some(&'*') {
                        chars.next();
                        depth += 1;
                    } else if x == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
            }
            '\'' => {
                // A character literal can contain a double quote. Don't swallow lifetimes.
                let mut next = chars.clone();
                if next.next() == Some('\\') {
                    next.next();
                }
                if next.next() == Some('\'') {
                    chars = next;
                }
            }
            '"' => {
                while let Some(ch) = chars.next() {
                    if ch == '\\' {
                        chars.next();
                    } else if ch == '"' {
                        break;
                    }
                }
            }
            c if c.is_ascii_alphanumeric() || c == '_' => {
                let mut word = c.to_string();
                while let Some(ch) = chars.next_if(|v| v.is_ascii_alphanumeric() || *v == '_') {
                    word.push(ch);
                }
                if word == "r" && chars.peek() == Some(&'#') {
                    let mut next = chars.clone();
                    next.next();
                    if next.peek().is_some_and(|c| c.is_alphabetic() || *c == '_') {
                        chars = next;
                        continue;
                    }
                }
                words.push(word);
            }
            ':' if chars.peek() == Some(&':') => {
                chars.next();
                words.push("::".into());
            }
            c if !c.is_whitespace() => words.push(c.to_string()),
            _ => {}
        }
    }
    let mut roots = vec!["crate", "super", "suzu"];
    for w in words.windows(3) {
        if roots.contains(&w[0].as_str()) && w[1] == "as" {
            roots.push(&w[2]);
        }
    }
    for (pos, word) in words.iter().enumerate() {
        if !roots.contains(&word.as_str()) || words.get(pos + 1).map(String::as_str) != Some("::") {
            continue;
        }
        let tail = &words[pos + 2..];
        // Root globs defeat lexical checks. Module-local super::* remains useful in tests.
        let forbidden_name = |name: &str| name == banned || (name == "*" && word != "super");
        match tail.first().map(String::as_str) {
            Some("{") => {
                let mut depth = 0;
                for tok in &tail[1..] {
                    match tok.as_str() {
                        "{" => depth += 1,
                        "}" if depth == 0 => break,
                        "}" => depth -= 1,
                        name if depth == 0 && forbidden_name(name) => return true,
                        _ => {}
                    }
                }
            }
            Some(name) if forbidden_name(name) => return true,
            _ => {}
        }
    }
    false
}

#[test]
fn guarded_paths_include_grouped_and_relative_imports() {
    for bad in [
        "use crate::{a,\n sensor::{self as other}};",
        "use super::super::sensor as s;",
        "use crate as root; root::sensor::run()",
        "use crate :: sensor;",
        "use crate::r#sensor;",
        "const C:char='\"'; use crate::sensor;",
        "use crate::*; sensor::run();",
        "use crate::{device, *};",
    ] {
        assert!(imports(bad, "sensor"), "{bad}");
    }
    assert!(!imports(
        "// use crate::sensor;\n /* super::sensor */ let x = \"crate::sensor\"; use crate::device::sensor;",
        "sensor"
    ));
}

#[test]
fn five_context_dependency_dag_is_strictly_acyclic() {
    assert_no_forbidden_imports(
        "snapshot",
        &["sensor", "ingest", "device", "composer", "config"],
    );
    assert_no_forbidden_imports(
        "device",
        &["snapshot", "sensor", "ingest", "composer", "config"],
    );
    assert_no_forbidden_imports("sensor", &["ingest", "device", "composer"]);
    assert_no_forbidden_imports("composer", &["sensor", "ingest"]);
    assert_no_forbidden_imports("ingest", &["sensor", "composer"]);
}

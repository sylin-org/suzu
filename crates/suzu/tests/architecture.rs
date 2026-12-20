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
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            for banned in forbidden {
                let pat = format!("crate::{banned}");
                assert!(
                    !trimmed.contains(&pat),
                    "DDD boundary violation in {}:{} — `{context}` must not import `{pat}`",
                    file.display(),
                    idx + 1
                );
            }
        }
    }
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

//! Auto-discovers `devices/*/board.toml` and embedded firmware binaries at build time.
//!
//! Adding a new board folder under `devices/<board-id>/` (containing `board.toml`
//! and its firmware artifact) embeds both into `suzu` with zero Rust code edits.
//!
//! In a git checkout, `devices/` lives at the workspace root (`../../devices/`).
//! In a published crates.io `.crate` tarball, `tools/publish.py` stages it under
//! `.crate-assets/devices/` inside this crate directory.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn copy_asset(src: &Path, dst: &Path) {
    println!("cargo:rerun-if-changed={}", src.display());
    fs::copy(src, dst).unwrap_or_else(|err| {
        panic!(
            "failed to copy embedded asset {} -> {}: {err}",
            src.display(),
            dst.display()
        )
    });
}

fn parse_firmware_field(toml_text: &str, path: &Path) -> String {
    for raw_line in toml_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("firmware") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let val = val.trim();
                if let Some(stripped) = val.strip_prefix('"').and_then(|s| s.split('"').next())
                    && !stripped.is_empty()
                {
                    return stripped.to_string();
                }
            }
        }
    }
    panic!(
        "board manifest {} is missing a string `firmware = \"...\"` field",
        path.display()
    );
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    let crate_assets = manifest_dir.join(".crate-assets");
    let use_crate_assets = crate_assets.join("devices").is_dir();

    let mascot_src = if use_crate_assets {
        crate_assets.join("suzu-mascot.png")
    } else {
        manifest_dir.join("../../res/suzu-mascot.png")
    };
    copy_asset(&mascot_src, &out_dir.join("suzu-mascot.png"));

    let devices_root = if use_crate_assets {
        crate_assets.join("devices")
    } else {
        manifest_dir.join("../../devices")
    };
    println!("cargo:rerun-if-changed={}", devices_root.display());

    let mut board_dirs: Vec<PathBuf> = fs::read_dir(&devices_root)
        .unwrap_or_else(|err| {
            panic!(
                "failed to read devices directory {}: {err}",
                devices_root.display()
            )
        })
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir() && p.join("board.toml").is_file())
        .collect();
    board_dirs.sort();

    if board_dirs.is_empty() {
        panic!(
            "no devices/*/board.toml manifests found under {}",
            devices_root.display()
        );
    }

    let fw_out_dir = out_dir.join("fw");
    fs::create_dir_all(&fw_out_dir).expect("create OUT_DIR/fw");

    let mut combined_manifest = String::from("# Auto-generated from devices/*/board.toml\n");
    let mut embedded_firmwares: BTreeMap<String, String> = BTreeMap::new();

    for dir in &board_dirs {
        println!("cargo:rerun-if-changed={}", dir.display());
        let toml_path = dir.join("board.toml");
        println!("cargo:rerun-if-changed={}", toml_path.display());

        let raw = fs::read_to_string(&toml_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", toml_path.display()));
        let trimmed = raw.trim();
        if trimmed.starts_with("[[board]]") {
            combined_manifest.push('\n');
            combined_manifest.push_str(trimmed);
            combined_manifest.push('\n');
        } else {
            combined_manifest.push_str("\n[[board]]\n");
            combined_manifest.push_str(trimmed);
            combined_manifest.push('\n');
        }

        let fw_name = parse_firmware_field(&raw, &toml_path);
        let fw_src = dir.join(&fw_name);
        if fw_src.is_file() {
            copy_asset(&fw_src, &fw_out_dir.join(&fw_name));
            embedded_firmwares.insert(fw_name.clone(), fw_name);
        }
    }

    fs::write(out_dir.join("embedded_boards.toml"), combined_manifest)
        .expect("write OUT_DIR/embedded_boards.toml");

    let mut code = String::from(
        "/// Return compiled-in firmware bytes for embedded `devices/*/` artifacts.\n\
         pub fn embedded_firmware_bytes(filename: &str) -> Option<&'static [u8]> {\n\
         \x20   match filename {\n",
    );
    for fw_name in embedded_firmwares.keys() {
        let _ = writeln!(
            code,
            "        {fw_name:?} => Some(include_bytes!(concat!(env!(\"OUT_DIR\"), \"/fw/{fw_name}\"))),"
        );
    }
    code.push_str("        _ => None,\n    }\n}\n");

    fs::write(out_dir.join("embedded_firmwares.rs"), code)
        .expect("write OUT_DIR/embedded_firmwares.rs");
}

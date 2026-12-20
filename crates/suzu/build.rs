//! Stages `boards.toml` and embedded firmware images into `OUT_DIR`.
//!
//! In a git checkout, assets live at the workspace root (`../../boards.toml` and
//! `../../firmware/dist/`). In a published crates.io `.crate` tarball, the publish
//! script stages them under `.crate-assets/` inside this crate directory.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FIRMWARE_FILES: &[&str] = &[
    "esp8266-oled.bin",
    "rp2040-matrix.uf2",
    "esp32-tdisplay.bin",
];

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

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    let crate_assets = manifest_dir.join(".crate-assets");
    let use_crate_assets = crate_assets.join("boards.toml").is_file();

    let boards_src = if use_crate_assets {
        crate_assets.join("boards.toml")
    } else {
        manifest_dir.join("../../boards.toml")
    };
    copy_asset(&boards_src, &out_dir.join("boards.toml"));

    let mascot_src = if use_crate_assets {
        crate_assets.join("suzu-mascot.png")
    } else {
        manifest_dir.join("../../res/suzu-mascot.png")
    };
    copy_asset(&mascot_src, &out_dir.join("suzu-mascot.png"));

    let fw_dir = if use_crate_assets {
        crate_assets.join("firmware")
    } else {
        manifest_dir.join("../../firmware/dist")
    };
    for name in FIRMWARE_FILES {
        copy_asset(&fw_dir.join(name), &out_dir.join(name));
    }
}

//! Auto-discovers `devices/*/board.toml` and embedded firmware binaries at build time.
//!
//! Adding a new board folder under `devices/<board-id>/` (containing `board.toml`
//! and its firmware artifact) embeds both into `suzu` with zero Rust code edits.
//!
//! In a git checkout, `devices/` lives at the workspace root (`../../devices/`).
//! In a published crates.io `.crate` tarball, `tools/publish.py` stages it under
//! `.crate-assets/devices/` inside this crate directory.

use std::collections::BTreeSet;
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
    let mut embedded_firmwares = BTreeSet::new();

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

        // Keep the directory in the key. TOML is interpreted once by the host.
        let board = dir.file_name().unwrap().to_str().expect("UTF-8 board name");
        let dest = fw_out_dir.join(board);
        fs::create_dir_all(&dest).expect("embedded firmware folder");
        let mut found = false;
        for entry in fs::read_dir(dir).expect("read board folder") {
            let entry = entry.expect("read board file");
            let path = entry.path();
            if !entry.file_type().unwrap().is_file()
                || !matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("bin" | "uf2")
                )
            {
                continue;
            }
            let name = path
                .file_name()
                .unwrap()
                .to_str()
                .expect("UTF-8 firmware name");
            copy_asset(&path, &dest.join(name));
            assert!(embedded_firmwares.insert((board.to_owned(), name.to_owned())));
            found = true;
        }
        assert!(found, "missing firmware in {}", dir.display());
    }

    fs::write(out_dir.join("embedded_boards.toml"), combined_manifest)
        .expect("write OUT_DIR/embedded_boards.toml");

    let mut code = String::from(
        "pub(super) fn embedded_firmware_bytes(board:&str, filename:&str)->Option<&'static [u8]>{match (board,filename){\n",
    );
    for (board, name) in embedded_firmwares {
        let rel = format!("/fw/{board}/{name}");
        writeln!(
            code,
            "({board:?},{name:?})=>Some(include_bytes!(concat!(env!(\"OUT_DIR\"),{rel:?}))),"
        )
        .unwrap();
    }
    code.push_str("        _ => None,\n    }\n}\n");

    fs::write(out_dir.join("embedded_firmwares.rs"), code)
        .expect("write OUT_DIR/embedded_firmwares.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        embed_windows_resources(&manifest_dir, &out_dir, use_crate_assets);
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let kits_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(&kits_bin)
        .ok()?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.join(arch).join("rc.exe").is_file())
        .collect();
    versions.sort();
    versions.pop().map(|v| v.join(arch).join("rc.exe"))
}

fn embed_windows_resources(manifest_dir: &Path, out_dir: &Path, use_crate_assets: bool) {
    let Some(rc_exe) = find_rc_exe() else {
        println!(
            "cargo:warning=Windows SDK rc.exe not found; skipping PE VERSIONINFO/icon/manifest embedding"
        );
        return;
    };

    let ico_src = if use_crate_assets {
        manifest_dir.join(".crate-assets/suzu.ico")
    } else {
        manifest_dir.join("../../res/suzu.ico")
    };
    let has_ico = ico_src.is_file();
    if has_ico {
        copy_asset(&ico_src, &out_dir.join("suzu.ico"));
    }

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = pkg_ver
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u16>().ok());
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);

    let manifest_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="{major}.{minor}.{patch}.0" processorArchitecture="*" name="Sylin.Suzu" type="win32"/>
  <description>Suzu Presence Display Service</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
      <supportedOS Id="{{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    );
    let manifest_path = out_dir.join("suzu.manifest");
    fs::write(&manifest_path, manifest_xml).expect("write OUT_DIR/suzu.manifest");

    let icon_line = if has_ico { "1 ICON \"suzu.ico\"\n" } else { "" };
    let rc_text = format!(
        r#"{icon_line}1 24 "suzu.manifest"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x00040004L
FILETYPE 0x00000001L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Sylin\0"
      VALUE "FileDescription", "Suzu Presence Display Service\0"
      VALUE "FileVersion", "{pkg_ver}\0"
      VALUE "InternalName", "suzu\0"
      VALUE "LegalCopyright", "Copyright (c) 2026 Sylin. MIT License.\0"
      VALUE "OriginalFilename", "suzu.exe\0"
      VALUE "ProductName", "Suzu\0"
      VALUE "ProductVersion", "{pkg_ver}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );
    let rc_path = out_dir.join("suzu.rc");
    let res_path = out_dir.join("suzu.res");
    fs::write(&rc_path, rc_text).expect("write OUT_DIR/suzu.rc");

    let status = std::process::Command::new(&rc_exe)
        .current_dir(out_dir)
        .args(["/nologo", "/fo", "suzu.res", "suzu.rc"])
        .status()
        .unwrap_or_else(|err| panic!("failed to invoke {}: {err}", rc_exe.display()));
    assert!(
        status.success(),
        "rc.exe failed compiling suzu.rc (status: {status})"
    );
    println!("cargo:rustc-link-arg-bin=suzu={}", res_path.display());
}

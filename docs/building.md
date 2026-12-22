# Build, test, and package Suzu

Run these commands from the repository root with a current stable Rust toolchain and platform linker. Cargo embeds the [board packs](../devices/), mascot, and static web app. A normal host build needs neither PlatformIO nor Node.js.

```sh
cargo build --locked --release
cargo run --locked -- validate devices --firmware-src firmware
```

The release executable is `target/release/suzu` or `target\release\suzu.exe`. For interactive testing, run `cargo run --locked -- serve` in one terminal and `cargo run --locked -- pulse` (or open `http://127.0.0.1:7899/app/`) in another. Cargo may need to fetch dependencies the first time. Add `--offline` before the argument separator once the local cache is populated.

## Check a change without hardware

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo run --locked -- validate devices --firmware-src firmware
```

The Rust tests use simulated devices and local HTTP connections. For the C++ state machine, follow [desktop verification](../firmware/suzu_core/README.md#desktop-verification). To check UI syntax and the npm launcher with Node.js 18 or newer, run these commands.

```sh
node --check crates/suzu/ui/app.js
node --test packaging/npm/test/launcher.test.js
```

The [CI workflow](../.github/workflows/ci.yml) also checks Linux i686 musl compilation and builds all three board environments. To compile one board without flashing or replacing the packaged image, run `pio run -d firmware -e esp8266-oled`. See [board development](bring-your-own-device.md) for packaging and physical checks.

## Release builds

The release wrappers use Python 3.10+. Windows builds use MSVC. Linux releases use Docker by default. On Linux, `--native` selects the local toolchain instead.

### 1. Set up the dev environment

```powershell
# Windows (pass -WithFirmware to also install PlatformIO)
.\scripts\setup-dev.ps1
```

```sh
# Linux (pass --with-firmware for PlatformIO, --with-i686 for 32-bit cross deps)
./scripts/setup-dev.sh
```

### 2. Build release binaries & clean `target/`

The build scripts stage binaries, archives, and `SHA256SUMS.txt` in `dist/`. **They clean `target/` by default.** Pass `-KeepTarget` or `--keep-target` to retain it. For cleanup alone use `-CleanOnly` or `--clean-only`. Adding `-PurgeCaches` or `--purge-caches` also removes build caches.

```powershell
.\scripts\build.ps1                       # Windows x86_64 release & clean target/
.\scripts\build.ps1 -Target fleet         # windows-x86_64 + linux-x86_64 + linux-i686 + freebsd-x86_64
.\scripts\build.ps1 -Target all           # Adds linux-aarch64
```

```sh
./scripts/build.sh                        # Host Linux release & clean target/
./scripts/build.sh --target fleet         # linux-x86_64 + linux-i686 + freebsd-x86_64
./scripts/build.sh --target all           # Adds linux-aarch64
```

The Docker builds use static musl targets for Linux (x86-64, i686, and ARM64) with zero runtime glibc or libudev dependency, and a cached `clang` + `lld` + official FreeBSD 15.0 amd64 sysroot builder for `freebsd-x86_64`.

### 3. Publish a Release (GitHub, crates.io, npm, Homebrew)

`prepare-npm` writes a local package with checksums from the release binaries, runs launcher tests, and packs the tarball. The other commands default to plans or dry runs. They may contact registries to check prerequisites. Publication or a tap update requires `--execute`. Make matching GitHub assets available before publishing the npm launcher.

```powershell
.\scripts\build.ps1 -Target all
.\scripts\publish.ps1 prepare-npm         # Bake SHA-256 checksums, run launcher tests, npm pack
.\scripts\publish.ps1 crate               # Dry-run crates.io package & verify (--execute to publish)
.\scripts\publish.ps1 github              # Print GitHub Release plan (--execute to create draft)
.\scripts\publish.ps1 npm                 # Print npm plan (--execute to publish; checks GitHub Release first)
.\scripts\publish.ps1 homebrew            # Print Homebrew tap formula plan (--execute to update ../homebrew-tap)
```

[Back to Suzu](../README.md) · [Architecture](../DESIGN.md) · [Roadmap](../ROADMAP.md)

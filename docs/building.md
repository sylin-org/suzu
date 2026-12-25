# Build, test, and package Suzu

Run these commands from the repository root with a current stable Rust toolchain and platform linker. Cargo embeds the [board packs](../devices/), mascot, and static web app automatically, so a normal host build needs neither PlatformIO nor Node.js.

```sh
cargo build --locked --release
cargo run --locked -- validate devices --firmware-src firmware
```

The release executable lands at `target/release/suzu` or `target\release\suzu.exe`. For interactive testing, run `cargo run --locked -- serve` in one terminal and `cargo run --locked -- pulse` (or open `http://127.0.0.1:7899/app/`) in another. Cargo fetches dependencies on the first run; once your local cache is populated, you can pass `--offline` before the argument separator.

## Check a change without hardware

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo run --locked -- validate devices --firmware-src firmware
```

The Rust tests use simulated devices and local HTTP connections. For the C++ state machine, follow [desktop verification](../firmware/suzu_core/README.md#desktop-verification). With Node.js 18 or newer, you can also check UI syntax and the npm launcher:

```sh
node --check crates/suzu/ui/app.js
node --test packaging/npm/test/launcher.test.js
```

The [CI workflow](../.github/workflows/ci.yml) also checks Linux i686 musl compilation, runs the offline npm launcher tests and builds all three board environments. To compile a single board without flashing or overwriting the packaged image, run `pio run -d firmware -e esp8266-oled`. See [board development](bring-your-own-device.md) for packaging and physical checks.

## Release builds

The release wrappers require Python 3.10+. Windows builds use MSVC, while Linux releases use Docker by default (pass `--native` on Linux to use the local toolchain instead).

### 1. Set up the dev environment

```powershell
# Windows (pass -WithFirmware to also install PlatformIO)
.\scripts\setup-dev.ps1
```

```sh
# Linux (pass --with-firmware for PlatformIO, --with-i686 for 32-bit cross deps)
./scripts/setup-dev.sh
```

### 2. Build release binaries and clean `target/`

The examples below use the development branch. It adds `freebsd-x86_64` to both `fleet` and `all` through a cached Docker builder with `clang`, `lld`, and the official FreeBSD 15.0 amd64 sysroot. Cross-compilation runs on the build machine. The first build downloads `base.txz` from the FreeBSD archive and checks its pinned SHA-256 before extraction. Only the finished executable needs to reach the target. The tagged `v0.5.0` scripts build Windows and Linux targets only.

The build scripts stage binaries, archives, and `SHA256SUMS.txt` in `dist/`, and they clean `target/` by default. Pass `-KeepTarget` or `--keep-target` to keep it, `-CleanOnly` or `--clean-only` to only clean, and `-PurgeCaches` or `--purge-caches` to clear build caches too.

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

Docker builds produce static musl binaries for Linux (x86-64, i686, and ARM64) with no runtime glibc or libudev dependency. The manual release workflow builds Windows, Linux and FreeBSD targets. Build macOS from source with `cargo install suzu` or `cargo build --locked --release`.

Each static Linux archive includes a [Guix package and Shepherd service](operations.md#guix-system). The release builder fills in the workspace version and Guix architecture in `suzu.scm`. The recipe reuses the adjacent executable. Local `--native` builds omit it because they may depend on a host-specific dynamic loader.

### 3. Publish a release (GitHub, crates.io, npm, Homebrew)

`prepare-npm` writes a local package with checksums from the release binaries, runs the launcher tests, and packs the tarball. The other commands default to dry-run plans (though they may contact registries to verify prerequisites), so actual publication or a tap update requires `--execute`. Make sure the matching GitHub Release assets are up before publishing the npm launcher.

```powershell
.\scripts\build.ps1 -Target all
.\scripts\publish.ps1 prepare-npm         # Bake SHA-256 checksums, run launcher tests, npm pack
.\scripts\publish.ps1 crate               # Dry-run crates.io package & verify (--execute to publish)
.\scripts\publish.ps1 github              # Print GitHub Release plan (--execute to create draft)
.\scripts\publish.ps1 npm                 # Print npm plan (--execute to publish; checks GitHub Release first)
.\scripts\publish.ps1 homebrew            # Print Homebrew tap formula plan (--execute to update ../homebrew-tap)
```

[Back to Suzu](../README.md) · [Architecture](../DESIGN.md) · [Roadmap](../ROADMAP.md)

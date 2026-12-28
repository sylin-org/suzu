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

Both `fleet` and `all` include `freebsd-x86_64`. Docker runs `clang` and `lld` with the FreeBSD 15.1 amd64 sysroot. The builder tries the FreeBSD download site, the University of Waterloo mirror, then the FreeBSD archive. Each source must supply the same `base.txz`. Every build checks the pinned SHA-256, including on cache hits, and extracts a fresh sysroot. Only the finished executable needs to reach the target.

To update the pin, change `FREEBSD_RELEASE` and `FREEBSD_BASE_SHA256` together in [the builder](../tools/build_release.py) using the `base.txz` entry in the [amd64 MANIFEST](https://download.freebsd.org/releases/amd64/15.1-RELEASE/MANIFEST) for the chosen release. Run the [Release workflow](../.github/workflows/release.yml) on a branch to check the builds, the FreeBSD loader and archive, and the complete release inventory. Only matching version tags publish a GitHub release.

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

Use a clean checkout and keep repository release immutability enabled. Bump the workspace and lockfile, npm metadata and checksum version together. Merge into `main`, wait for its push CI, then tag that exact commit. Dispatching Release on a branch verifies the build without publishing. The weekly scheduled build skips the FreeBSD archive cache to catch unavailable mirrors.

```powershell
$tag = 'v' + (Get-Content packaging/npm/package.json -Raw | ConvertFrom-Json).version
git switch main
git pull --ff-only
gh workflow run release.yml --ref main
# Inspect the successful branch run before tagging.
git tag -a $tag -m "Suzu $tag"
git push origin $tag
gh workflow run release.yml --ref $tag
```

Check the tag run and public release before continuing. Only a matching tag on current main with successful main CI can publish. The job verifies all five executables and archives, generates the checksum manifest and checks the remote draft before publishing. A retry accepts identical assets or fills missing draft files. If a rebuilt file differs, recover the original artifacts from that run. Never replace public files. Use a new version to correct an existing release.

From a clean worktree at the exact tag, download the public files into a dedicated directory. All downstream publications use the public checksums. The commands below require authenticated GitHub, Cargo and npm CLIs and a local checkout of the tap. Omit `--execute` to preview a publishing step.

```powershell
git switch --detach $tag
$out = "dist/$tag"
python tools/publish.py --dist $out fetch
python tools/publish.py --dist $out prepare-npm --require-all-targets
python tools/publish.py crate --execute
python tools/publish.py --dist $out npm --execute
python tools/publish.py --dist $out homebrew --execute
git -C ../homebrew-tap diff -- Formula/suzu.rb
git -C ../homebrew-tap commit -m "Update Suzu to $tag" -- Formula/suzu.rb
git -C ../homebrew-tap push origin main
```

Complete any npm authentication prompt. Allow registry metadata to propagate, then check a fresh Cargo install, npm launcher and the tap. Compare installed versions with the tag before retrying any publication. On a Linux test host without an existing Suzu formula, run `sh tools/test_homebrew.sh VERSION RAW_BINARY_SHA256` with the corresponding Linux executable digest. It disables automatic cleanup and dependency removal, retains existing taps, and compares installed package versions after cleanup.

### 4. Upgrade an existing fleet

Keep the JSON inventory, credentials and a private state directory outside the repository. The inventory keys under `hosts` are SSH aliases with explicit users, pinned host files, host key aliases, private identities and strict host checking. Use `sudo` or `doas` for noninteractive elevation. For `external`, supply an `admin` command array that accepts the alias and a quoted remote shell command as two extra arguments. The adapter handles authentication and returns the remote exit code. Guix can specify a pinned `guix` executable matching the current system channels. Set `windows` to include the local managed Windows service.

```json
{
  "hosts": {
    "linux-alias": {"elevation": "sudo"},
    "bsd-alias": {"elevation": "doas"},
    "guix-alias": {"elevation": "external", "guix": "/path/to/pinned/guix"}
  },
  "admin": ["pwsh", "-NoProfile", "-File", "/path/to/local-adapter.ps1"],
  "windows": true
}
```

```powershell
$plan = @('--inventory', $inventory, '--state', $state, '--tag', $tag)
python tools/deploy.py @plan
python tools/deploy.py @plan --apply
```

The first command downloads and verifies the public release and reads existing services. Use `--host ALIAS` to limit a run. The tool expects managed native installations, the packaged Guix system and profile layout, or a versioned NixOS binary referenced from `/etc/nixos/suzu.nix`. It checks the default loopback API and preserves the existing configuration and automatic update policy. The local Windows installer requests elevation through UAC.

Use a fresh state directory per rollout. Rerun the same command after interruption to resume. Completed hosts are verified again. A failed activation restores the prior executable and declarative inputs and checks the original service. Host rollback never downgrades display firmware. If recovery cannot be verified, inspect the journal and service logs before retrying. Private rollback copies on each host and the local journal must remain available until verification is complete.

[Back to Suzu](../README.md) · [Architecture](../DESIGN.md) · [Roadmap](../ROADMAP.md)

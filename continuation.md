# Suzu — Agent Continuation & Handover Guide

> **Last updated:** 2026-12-21 · **Current release:** `v0.4.2`  
> **Repo:** `e:\repo\github\sylin-org\suzu` · **Default dev branch:** `dev` (`main` tracks releases)

This document is the operational handover for the next agent picking up Suzu. Read [AGENTS.md](AGENTS.md) and [DESIGN.md](DESIGN.md) first, then use this guide for current state, discipline, copy-paste runbooks, and hard-won lessons learned so nothing gets re-broken or re-discovered.

---

## 1. Current State Snapshot (`v0.4.2`)

### Git & Published Channels
- **`main`:** `865221c` (tagged `v0.4.2`), pushed to `origin`.
- **`dev`:** synced with `v0.4.2` (`88c29ea`) + this handover doc.
- **GitHub Release:** `https://github.com/sylin-org/suzu/releases/tag/v0.4.2` — live, 9 assets (`windows-x86_64`, `linux-x86_64`, `linux-i686`, `linux-aarch64` binaries + archives + `SHA256SUMS.txt`).
- **crates.io:** `suzu@0.4.2` published.
- **Homebrew tap:** `..\homebrew-tap\Formula\suzu.rb` updated to `0.4.2` (`8abd662`) and pushed.
- **npm (`@sylin-org/suzu@0.4.2`):** Tarball `dist/sylin-org-suzu-0.4.2.tgz` packed & launcher-tested; requires the user's interactive 2FA (`.\scripts\publish.ps1 npm --execute`).

### Embedded Board Packs & Firmware Versions
All three official board packs are auto-embedded into the Rust binary by `crates/suzu/build.rs` and verified via `suzu validate devices --firmware-src firmware`:

| Board ID | Target | Firmware | Visual features in current firmware |
| --- | --- | --- | --- |
| `esp8266-oled` | ESP8266 128×64 dual-color OLED (`slate`) | `0.1.4` | Yellow 16 px ribbon acts as XOR (`SSD1306_INVERSE`) progress bar (respecting all 4 rotations) alternating hostname ↔ label every 3.5 s; 4 telemetry rows in blue area; in-place blinking numbers when `sys.hot` triggers (default 90%). |
| `esp32-tdisplay` | LilyGO T-Display 240×135 TFT (`aurora`, `spark`, `focus`) | `0.1.6` | 24 px top header renders tinted progress fill (teal `running`, orange `waiting`), 2 px rail/comet, badge, and hostname ↔ label alternation; 4 metric cards turn black bg + vivid orange fg/border when hot; 2 physical buttons cycle face & rotation (persisted to `suzu.toml`). |
| `rp2040-matrix` | Waveshare RP2040-Matrix 5×5 RGB (`lake`) | `0.1.1` | Subscribes to `progress.`; renders cyan progress bar / Larson scanner / warm orange waiting pulse on bottom LED row. *(Compiled & validated; awaiting physical bench check when hardware is attached.)* |

### What Shipped Through `v0.4.2`
- **0.4 work-in-progress:** Expiring `Activity` model, `progress` verb across CLI/HTTP/stdin/MCP, transparent `suzu run` (preserving Unix signal exit codes `128 + sig`), Pulse & `/app/` virtual previews, native per-board header/ribbon progress. (Standalone synthetic `suzu demo` was intentionally adjourned and removed; Pulse + `/app/` + `examples/` cover zero-hardware use cleanly.)
- **Hot-metric blinking (`sys.hot`):** Immediate alert at default `90%` for CPU/RAM/Disk/GPU with `5%` hysteresis.
- **Sylin family web UI (`/app/`):** Zero-build static app in `crates/suzu/ui/` matching Ghostlight's visual language (top ribbon with status left / nav right ending in About with interactive holographic card, left-rail split panes, live device previews with XOR Slate ribbon).
- **Cross-OS installers (`suzu install` / `suzu doctor`):** Windows user install + Start Menu + auto-start, systemd Linux (including SELinux + OSTree/Bluefin), Alpine OpenRC, Void Linux `runit`, NixOS declarative module + udev check, FreeBSD `rc.d` + `sysctl` USB enrichment.
- **0.5 / 0.7 / 1.0 foundations:** Offline examples in `examples/`, `suzu validate [PATH] [--firmware-src DIR]`, pinned `firmware/platformio.ini` + CI firmware builds, `docs/compatibility.md` + `crates/suzu/tests/compatibility.rs`.
- **`v0.4.2` fixes:**
  1. Zero-config Bluefin / OSTree disk mount (`/run/ostree-booted` → `/var`, plus `is_readonly_image_fs` fallback in `select_disk_usage`).
  2. FreeBSD `uchcom` ESP SLIP fix (preserve opening `0xC0` on back-to-back `0xC0 0xC0` bytes + single idempotent `READ_REG` retry — verified live auto-updating `0.1.2 → 0.1.4` on FreeBSD 15.2!).
  3. `ESP8266_OTP_MAC3` corrected from `0x3FF0_0058` to `0x3FF0_005C` for accurate Espressif OUI reporting.
  4. `suzu doctor` treats `ModemManager` as mitigated (`[OK]`) when `60-suzu.rules` / NixOS udev rules include `ID_MM_DEVICE_IGNORE`.

### LAN Fleet Inventory (Reference Only — No Credentials)
- **Live on `0.4.2` (10 hosts):**
  - `leo-desktop-01` (Windows host, `COM20`, `esp8266-oled@0.1.4`, installed at `%LOCALAPPDATA%\Programs\Suzu\suzu.exe`).
  - `stone-platinum-brook` (`192.168.1.44`), `stone-granite-spring` (`192.168.1.55`), `stone-topaz-butte` (`192.168.1.111`), `stone-halcyon-savanna` (`192.168.1.112`), `stone-quartz-fen` (`192.168.1.168`), `stone-obsidian-summit` (`192.168.1.195`), `stone-ochre-alcove` (`192.168.1.214`, **32-bit `i686` Sony Vaio**) — user `stone`, passwordless sudo, key `%USERPROFILE%\.ssh\stone_claude_ed25519`, all `esp8266-oled@0.1.4`.
  - `test-cachyos` (Arch/CachyOS, default shell **`fish`**, passwordless sudo, `esp8266-oled@0.1.4`).
  - `test-ubuntu` (`192.168.1.96`, Ubuntu systemd, user `test`, no SSH key installed yet — installed live via `suzu install`).
- **Staged with `0.4.2`, awaiting user `sudo`/`doas` flip (6 hosts, all already on latest firmware `0.1.4`/`0.1.6`):**
  - `test-void` (`192.168.1.82`, Void Linux `runit`, `/tmp/suzu`, `esp8266-oled@0.1.4`).
  - `test-03` (`192.168.1.221`, Alpine OpenRC, `/tmp/suzu`, `esp32-tdisplay@0.1.6`).
  - `test-popos` (`192.168.1.201`, Pop!_OS systemd, `/tmp/suzu`, `esp8266-oled@0.1.4`).
  - `test-bluefin` (Bluefin OSTree systemd, `/tmp/suzu`, `esp32-tdisplay@0.1.6`, `/var/lib/suzu/test/suzu.toml` has `disk_mount = "/var"`).
  - `test-nixos` (`192.168.1.167`, NixOS, `/tmp/suzu.nix`, `esp8266-oled@0.1.4`).
  - `test-freebsd` (`192.168.1.242`, FreeBSD 15.2 `rc.d`, `/home/test/.cargo/bin/suzu` built at `0.4.2`, uses **`doas`**, `esp8266-oled@0.1.4`).
- **Offline during `0.4.2` push:** `stone-limpid-dune` (`192.168.1.97`).

---

## 2. Engineering Discipline & Non-Negotiable Practices

1. **Scope gate (`AGENTS.md` / `DESIGN.md`):** Before designing any change, ask: *"Does this change help Suzu communicate state, or does it give Suzu another job?"* Keep accounts, cloud calls, databases, schedulers, retries, credentials, and provider-specific logic outside Suzu.
2. **Strict 5-context acyclic DDD DAG:** Enforced automatically by `crates/suzu/tests/architecture.rs`.
   - `snapshot/` — pure sync RAM state (`watch<Arc<Snapshot>>`), zero I/O.
   - `sensor/` — host metrics → `snapshot`.
   - `ingest/` — loopback `/api/v1/*`, `/app/*`, CLI/stdin/MCP → `snapshot` + `device`.
   - `device/` — manifests, USB discovery, silicon-fingerprinted flashing, serial/SSE/Pulse handlers; **zero deps on other domains**.
   - `composer/` — watches `snapshot`, sends rate-quantized deltas to `device`.
3. **Zero-DB / offline / loopback invariants:**
   - Live metrics, activities, overlays, and the 50-event ring are RAM-only.
   - Only user preferences persist in optional `suzu.toml` (atomic temp-file + rename, `0600` on Unix).
   - Always bind `127.0.0.1:7899` before touching serial ports. All overlays and activities must auto-expire.
4. **Hardware & service safety:**
   - Normal automated tests must **never** enumerate, open, or write real serial ports (use in-memory streams / `FakeRom` / firmware transcripts).
   - **Never** stop running services or flash physical hardware without explicit user approval.
   - **Never** read or search `harvest/`, `backups/`, `captures/`, or `.ignore/` unless explicitly asked.
5. **Git & workspace hygiene:**
   - Do all feature/fix work on `dev` with focused conventional commits (`fix(...)`, `feat(...)`, `docs(...)`, `chore(release): ...`).
   - Merge `dev` → `main` with `--no-ff` only when cutting a release, tag `vX.Y.Z`, and switch back to `dev`.
   - Keep `e:\repo\github\sylin-org\suzu\target\` empty/clean! Always set `CARGO_TARGET_DIR` to a scratch path outside the repo for dev builds, and let `scripts/build.ps1` clean `target/` on release builds.

---

## 3. Copy-Paste How-To Runbooks

### A. Fast Local Verification (Windows + Linux Docker)
Use an external `CARGO_TARGET_DIR` so the workspace stays clean and builds are incremental:

```powershell
# 1) Rust fmt, clippy, and full test suite on Windows
$env:CARGO_TARGET_DIR = "$env:TEMP\suzu-dev-target"
cargo fmt --all -- --check &&
cargo clippy --all-targets -- -D warnings &&
cargo test --all-targets &&
cargo run --quiet -- validate devices --firmware-src firmware

# 2) Linux compilation & tests (catches #[cfg(target_os = "linux")] warnings!)
docker run --rm `
  -v "${PWD}:/work" `
  -v suzu-cargo-cache:/usr/local/cargo/registry `
  -v suzu-linux-target:/work/target `
  -w /work rust:1.88-bookworm `
  bash -c 'RUSTFLAGS="-D warnings" cargo test --all-targets'

# 3) Web UI syntax & npm launcher unit tests
node --check crates/suzu/ui/app.js
node --test packaging/npm/test/launcher.test.js
```

### B. Git Commits & Pushes on This Windows Host
Global git config / SSH keys can interfere with automated commits on this machine. Use this exact invocation:

```powershell
$env:GIT_CONFIG_GLOBAL = 'NUL'
$env:GIT_CONFIG_NOSYSTEM = '1'
git -c user.name="Leo Botinelly" -c user.email="leonardo.botinelly@gmail.com" commit -m "fix(scope): summary"
git -c credential.helper='!gh auth git-credential' push origin dev
```

For the sibling Homebrew tap repo (`..\homebrew-tap`), its default remote uses SSH, so push over HTTPS explicitly:
```powershell
git -C ..\homebrew-tap -c credential.helper='!gh auth git-credential' push https://github.com/sylin-org/homebrew-tap.git main
```

### C. Firmware Changes (`firmware/` → `devices/`)
1. Edit shared protocol/state logic in `firmware/suzu_core/` and board renderers in `firmware/<board>/`.
2. Run C++ desktop unit tests (`firmware/suzu_core/README.md#desktop-verification`).
3. Bump the `hi` beacon version in the board firmware **and** matching `firmware_version` in `devices/<board>/board.toml`.
4. Compile with PlatformIO (`pio run -d firmware -e <board>`) and copy the built binary (`.bin` or `.uf2`) into `devices/<board>/`.
5. Run `cargo run -- validate devices --firmware-src firmware` — it verifies manifest schema, firmware magic bytes, semver agreement with source, and runtime overlay loading.
6. Remember: `crates/suzu/build.rs` embeds `devices/` into the Rust binary at compile time, so existing boards auto-update automatically once a host upgrades to the new `suzu` binary.

### D. Cutting & Publishing a Release (`vX.Y.Z`)
1. Bump version in: `Cargo.toml`, `README.md`, `docs/compatibility.md`, `packaging/npm/package.json`.
2. Run full Windows + Linux Docker verification (also refreshes `Cargo.lock`).
3. Build all 4 release binaries into `dist/` (cleans `target/` automatically):
   ```powershell
   .\scripts\build.ps1 -Target all
   ```
4. Bake SHA-256 checksums into `packaging/npm/checksums.json`, test launcher, and pack npm tarball:
   ```powershell
   .\scripts\publish.ps1 prepare-npm
   ```
5. Commit release bump on `dev`, merge `--no-ff` to `main`, tag `vX.Y.Z`, switch back to `dev`, and push `dev main vX.Y.Z`.
6. Publish channels:
   ```powershell
   # GitHub Release (use single-quoted @' ... '@ for notes to avoid PowerShell backtick escapes!)
   .\scripts\publish.ps1 github --execute
   gh release edit vX.Y.Z --draft=false --title "Suzu vX.Y.Z" --notes $notes

   # crates.io
   .\scripts\publish.ps1 crate --execute

   # Homebrew tap: update version + linux-x86_64/aarch64 tar.gz sha256 from dist/SHA256SUMS.txt
   # in ..\homebrew-tap\Formula\suzu.rb, commit, and push via HTTPS.

   # npm: requires user's interactive 2FA — hand this command to the user:
   # .\scripts\publish.ps1 npm --execute
   ```

### E. LAN Fleet Rollout Patterns
- **Passwordless `stone-*` hosts:** Use `-i "$env:USERPROFILE\.ssh\stone_claude_ed25519"` with `stone@<ip>`, upload `dist\suzu-linux-i686` for `stone-ochre-alcove` (`192.168.1.214`) and `dist\suzu-linux-x86_64` for all other `stone-*` hosts via `scp`, then `sudo -n /tmp/suzu install --user stone --yes`. Always probe numeric IPs directly with `-n -o ConnectTimeout=4 -o BatchMode=yes` (never `.local` DNS, which stalls when a host is off).
- **Interactive sudo Linux hosts (`test-void`, `test-03`, `test-popos`, `test-bluefin`):** Stage binary at `/tmp/suzu` (`scp` works even when a host lacks outbound DNS like `test-void`; `curl -fsSL` from GitHub Release works cleanly on `test-bluefin` if `scp` drops). Then hand the user a clean `ssh -t <host> "sudo /tmp/suzu install --yes --user test"` block.
- **NixOS (`test-nixos`):** Update `/tmp/suzu.nix` with new version + `suzu-linux-x86_64` SHA-256 from `dist/SHA256SUMS.txt` (via stdin + `tr -d '\r' | sh`), then hand the user `ssh -t test-nixos "sudo cp /tmp/suzu.nix /etc/nixos/suzu.nix && sudo nixos-rebuild switch"`.
- **FreeBSD (`test-freebsd`):** After crates.io publishes, run `ssh -n -o BatchMode=yes test-freebsd 'cargo install suzu --version X.Y.Z --force'` (~4.5 min release compile), then hand the user `ssh -t test-freebsd "doas /home/test/.cargo/bin/suzu install --user test --yes"`.

---

## 4. Hard-Won Lessons Learned (Do Not Re-Introduce!)

1. **SLIP consecutive `0xC0` delimiters (`esp_slip.rs`):**
   - On FreeBSD `uchcom` (CH340), a late trailing `0xC0` from the ESP8266's 8-packet `SYNC` reply flood can precede the opening `0xC0` of the `READ_REG` reply (`... 0xC0 0xC0 <payload> 0xC0`).
   - `slip_decode()` **must** return `Slip::Garbage(i)` when `payload.is_empty()` and `buf[i] == 0xC0` (dropping only the first `0xC0` so the real frame keeps its opening delimiter). Returning `Slip::Frame([], i+1)` eats both delimiters and silently discards the entire reply!
   - `read_frames()` must loop past `Slip::Garbage` rather than breaking early with empty frames, and idempotent `read_reg()` retries once on silence.
2. **ESP8266 OTP MAC register map (`esp_slip.rs`):**
   - `ESP8266_OTP_MAC0 = 0x3FF0_0050`, `MAC1 = 0x3FF0_0054`, **`MAC3 = 0x3FF0_005C`** (`0x3FF0_0058` is `MAC2`, NOT `MAC3`!).
3. **Immutable Linux / OSTree root mounts (`config.rs`, `sensor/system.rs`):**
   - On Bluefin / Fedora Atomic, `/` is a tiny read-only `composefs` (`overlay`) with `0` bytes available (`100%` used), while `/var` is the real writable `btrfs` volume. Always check `/run/ostree-booted` and fall back off read-only image filesystems (`overlay`, `overlayfs`, `composefs`, `squashfs`, `erofs`, `iso9660`) when `avail == 0`.
4. **PowerShell → Windows `ssh.exe` quoting & CRLF traps:**
   - Never pass nested escaped double quotes (`\"`) inside single-quoted remote commands via PowerShell to `ssh.exe` — Windows `CreateProcess` strips them silently.
   - PowerShell here-strings (`@' ... '@`) emit CRLF (`\r\n`) when piped! Always pipe through `ssh host "tr -d '\r' | sh"` so Linux `sh` never sees stray `\r` characters.
   - PowerShell interprets backtick-`u` (`` `u ``) inside double-quoted strings as a Unicode escape (e.g. `` `uchcom` `` in release notes fails parsing). Always use single-quoted `@' ... '@` for markdown strings containing backticks!
5. **Host-specific quirks across the test lab:**
   - `test-cachyos` uses **`fish`** as login shell — POSIX `v=$(...)` fails unless wrapped in `sh -c '...'`.
   - `test-freebsd` has **`doas`**, not `sudo`; `rc.d/suzu` supervises via `daemon -f -P /var/run/suzu/suzu.pid -r` running as user `test`.
   - `test-void` may not resolve external DNS (`github.com`) — stage via `scp` from local `dist/`.
   - `stone-halcyon-savanna`, `stone-ochre-alcove`, and `stone-quartz-fen` do not have `curl` installed — use `/usr/local/bin/suzu list` / `suzu state` instead of `curl` to verify them.
   - `test-bluefin` runs `suzu@test.service` with `Restart=on-failure` and config at `/var/lib/suzu/test/suzu.toml` (owned by `test:test`).
6. **`tokio::io::split` in tests (`compatibility.rs`):**
   - Dropping `WriteHalf` alone does not trigger EOF while `ReadHalf` is still held; always send cancellation and drop both halves to avoid hanging tests.
7. **Sylin UI consistency (`crates/suzu/ui/`):**
   - Keep the UI zero-build (vanilla HTML/CSS/JS embedded via `include_bytes!`/`include_str!`), following Ghostlight's dark ribbon aesthetic and keeping device previews faithful to firmware rendering (including `mix-blend-mode: difference` for Slate's XOR ribbon).

---

## 5. Suggested Next Steps (Post-`v0.4.2` / Toward `1.0`)

1. **Physical bench verification for `rp2040-matrix` (`0.1.1`):** When an RP2040-Matrix board is connected, verify UF2 auto-detection, silicon/board safety gating, and the bottom-row cyan/orange progress LED bar live.
2. **Catch `stone-limpid-dune` (`192.168.1.97`):** Upgrade it to `v0.4.2` the next time it is powered on.
3. **Update `ROADMAP.md` & `1.0` readiness checklist:** Refresh the top status table from `0.4.0` to `0.4.2+` and record physical-board verification results against `docs/compatibility.md` before tagging `1.0.0`.
4. **macOS release packaging (optional / when hardware available):** Add `darwin-aarch64` / `darwin-x86_64` binaries to `dist/`, `packaging/npm/`, and `..\homebrew-tap\Formula\suzu.rb`.

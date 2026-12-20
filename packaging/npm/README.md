# @sylin-org/suzu

Tiny, plug-and-play USB presence display service — zero-dependency npm launcher that downloads the native `suzu` binary (with embedded web UI and board firmwares) from GitHub Releases and verifies it against the SHA-256 `checksums.json` pinned inside this package.

## Usage

```sh
npm install -g @sylin-org/suzu

suzu serve                 # Start loopback presence service (127.0.0.1:7899)
suzu launch                # Open the live web dashboard (/app/) in your browser
suzu setup                 # Safely fingerprint & flash a plugged-in USB display
suzu pulse                 # Full-screen terminal monitor (`suzu pulse <ssh-host>` for remote)
suzu doctor                # Check daemon health, PATH, board overlays, and serial access
suzu warn cpu.load 96      # Show a timed alert overlay on connected displays
```

Or run on demand without installing globally:

```sh
npx @sylin-org/suzu pulse
```

## Supported Platforms

- Windows `x64` (`suzu-windows-x86_64.exe`)
- Linux `x64` (`suzu-linux-x86_64`, glibc 2.36+)
- Linux `ia32` (`suzu-linux-i686`, glibc 2.36+)
- Linux `arm64` (`suzu-linux-aarch64`, glibc 2.36+)

Full documentation and source: https://github.com/sylin-org/suzu

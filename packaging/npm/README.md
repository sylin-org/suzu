# @sylin-org/suzu

Suzu shows live system metrics (CPU, memory, disk, optional GPU), active tasks, status badges, and timed alerts on a USB display, in a terminal, or in your browser.

## Install and monitor a host

The launcher requires Node.js 18 or later. Version 0.5.0 supports Windows x64 and Linux x64, ia32 (32-bit x86), and arm64. On FreeBSD, install Suzu 0.5.0 from source with `cargo install suzu --version 0.5.0`. The development launcher also recognizes FreeBSD x64 and requires a matching release binary.

```sh
npm install -g @sylin-org/suzu
suzu --version
suzu serve
```

Skip `serve` if Suzu is already running as a service. Open [the dashboard](http://127.0.0.1:7899/app/) (or run `suzu launch`), or run `suzu pulse` in a second terminal. Then run these commands one at a time in another terminal:

```sh
suzu badge lock
suzu progress backup 42% "Copying photos"
suzu progress backup done "Archive ready"
suzu badge lock off
suzu log
```

For optional host setup, inspect `suzu install --dry-run` before running `suzu install`. To monitor a remote machine over SSH, run `suzu pulse user@server` using your installed SSH client (with non-interactive login and `AllowTcpForwarding` enabled on the remote host) and a running Suzu service on that host.

## Downloads and offline use

During installation (or on first launch if the binary is missing), the package downloads the matching native executable from GitHub Releases. Published packages include SHA-256 checksums for the release binaries, and the launcher can fall back to the release checksum list if a pinned entry is missing.

After installation, Node.js only launches the local binary. The native service bundles the web app, flasher, and board firmware and runs offline. On a machine without Node.js or network access, copy over the matching [native release archive](https://github.com/sylin-org/suzu/releases) and run the extracted binary directly.

[Project documentation](https://github.com/sylin-org/suzu#readme) · [Hardware guide](https://github.com/sylin-org/suzu/blob/main/docs/hardware.md) · [Integration examples](https://github.com/sylin-org/suzu/tree/main/examples)

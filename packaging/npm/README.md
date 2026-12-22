# @sylin-org/suzu

Suzu shows system health, work in progress, and timed alerts on a USB display, in a terminal, or in your browser. Try the terminal demo without a display or a running service.

```sh
npx @sylin-org/suzu demo
```

Press `q` or Esc to exit. Use `npx @sylin-org/suzu demo --web` for the browser demo.

## Install and monitor a host

The launcher requires Node.js 18 or later. Choose Windows x64 or Linux x64, ia32 (32-bit x86), or arm64.

```sh
npm install -g @sylin-org/suzu
suzu --version
suzu serve
```

Skip `serve` if a Suzu service is already running. Open [the dashboard](http://127.0.0.1:7899/app/) or run `suzu pulse` in a second terminal. Try these commands one at a time.

```sh
suzu progress backup 42% "Copying photos"
suzu progress backup done "Archive ready"
suzu log
```

For optional host setup, inspect `suzu install --dry-run` before running `suzu install`. For SSH viewing, `suzu pulse user@server` uses the installed SSH client and a remote Suzu service.

## Downloads and offline use

The package downloads a matching native executable from GitHub Releases during installation or, if missing, on first launch. Published packages include SHA-256 checksums for the release binaries. The launcher can also use the release checksum list when a pinned entry is absent.

Once installed, the launcher uses Node.js to start the local executable. The native service includes the web app and board firmware and needs no internet connection. For a machine without Node.js or network access, transfer the matching [native release archive](https://github.com/sylin-org/suzu/releases) and run the extracted binary directly.

[Project documentation](https://github.com/sylin-org/suzu#readme) · [Integration examples](https://github.com/sylin-org/suzu/tree/main/examples)

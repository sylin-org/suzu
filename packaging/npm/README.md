# @sylin-org/suzu

Tiny, plug-and-play USB presence display service — npm shim that installs the verified native `suzu` binary (with embedded web UI and board firmwares) from GitHub Releases.

## Usage

```sh
npm install -g @sylin-org/suzu
suzu serve
```

Or run on demand without installing globally:

```sh
npx @sylin-org/suzu pulse
```

## Supported platforms

- Windows `x64` (`suzu-windows-x86_64.exe`)
- Linux `x64` (`suzu-linux-x86_64`, glibc 2.36+)
- Linux `ia32` (`suzu-linux-i686`, glibc 2.36+)
- Linux `arm64` (`suzu-linux-aarch64`, glibc 2.36+)

See the main repository for documentation: https://github.com/sylin-org/suzu

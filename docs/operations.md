# Operations, services, and security

This guide covers how Suzu runs as a background service, its security boundaries on loopback and USB, where logs go, and how to inspect or uninstall an installation.

## Service accounts, paths, and hardening

Run `suzu install --dry-run` on any supported OS to see the exact files, groups, and commands `suzu install` will touch before applying anything.

| Platform / init | Service name | Account & groups | Binary | Config path |
| --- | --- | --- | --- | --- |
| Linux systemd | `suzu@<user>.service` | `<user>`, `SupplementaryGroups=suzu-hw` (`dialout`/`uucp` added to `<user>`) | `/usr/local/bin/suzu` | `/var/lib/suzu/<user>/suzu.toml` |
| Linux OpenRC | `/etc/init.d/suzu` | `<user>:suzu-hw` (`dialout`/`uucp` added to `<user>`) | `/usr/local/bin/suzu` | `/var/lib/suzu/suzu.toml` |
| Linux runit | `/etc/sv/suzu` -> `/var/service/suzu` | `chpst -u <user>:suzu-hw[:dialout][:uucp]` | `/usr/local/bin/suzu` | `/var/lib/suzu/suzu.toml` |
| FreeBSD `rc.d` | `/usr/local/etc/rc.d/suzu` | `suzu_user` (`<user>`), member of `dialer` | `/usr/local/bin/suzu` | `/var/db/suzu/suzu.toml` |
| Windows Service (`--service`) | `Suzu` | `LocalSystem` (`NT AUTHORITY\SYSTEM`) | `%ProgramFiles%\Suzu\suzu.exe` | `C:\ProgramData\Suzu\suzu.toml` |
| Windows per-user (`--no-service`) | *(none)* | Current user | `%LOCALAPPDATA%\Programs\Suzu\suzu.exe` | `%APPDATA%\suzu\suzu.toml` |
| macOS LaunchAgent | `org.sylin.suzu` | Current user | Current executable path | `~/.config/suzu/suzu.toml` |

### Target user resolution and OS details

- Linux and FreeBSD `<user>`: resolved in order from `--user <USER>`, `DOAS_USER` (FreeBSD), `SUDO_USER`, `id -un`, `USER`, or `root`. Running `sudo suzu install` installs the service for your invoking non-root user.
- systemd hardening: `/etc/systemd/system/suzu@.service` runs with `StateDirectory=suzu/%i` (`0750`), `UMask=0077`, `KillSignal=SIGINT`, `StandardInput=null`, `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=full`, `ProtectHome=read-only`, `ProtectKernelTunables=true`, `ProtectKernelModules=true`, `ProtectControlGroups=true`, `RestrictSUIDSGID=true`, `LockPersonality=true`, and `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`.
- OSTree and SELinux: on immutable OSTree hosts (`/run/ostree-booted`), `/usr/local/bin` and `/var/lib/suzu/%i` are writable and `disk_mount` defaults to `/var`. When SELinux is enforcing and `restorecon` is installed, `suzu install` copies `/usr/local/bin/suzu` atomically and runs `restorecon -v /usr/local/bin/suzu`.
- NixOS: `suzu install` does not generate NixOS modules. Declare the service and udev rules in your NixOS configuration (`suzu doctor` recognizes `/etc/udev/rules.d/99-local.rules` containing `suzu-hw` or `1a86`).
- Windows Service recovery: the `Suzu` service uses `SERVICE_AUTO_START` and automatically restarts on failure after 5 s, 5 s, and 10 s (resetting the failure counter every 24 h). If `%APPDATA%\suzu\suzu.toml` exists and `C:\ProgramData\Suzu\suzu.toml` does not, `suzu install --service` copies it over automatically.

### `60-suzu.rules` on Linux

`suzu install` writes `/etc/udev/rules.d/60-suzu.rules` matching `SUBSYSTEM=="tty"` for the supported USB bridge VID:PIDs (`1a86:7523`, `1a86:55d4`, `10c4:ea60`, `2e8a:*`, `239a:*`), applying `GROUP="suzu-hw"`, `MODE="0660"` (never world-writable `0666`), `TAG+="uaccess"`, and `ENV{ID_MM_DEVICE_IGNORE}="1"`.

### `suzu install` vs. standalone scripts

`packaging/linux/install.sh` and `packaging/windows/install.ps1` are standalone bootstrap scripts that do not call `suzu install`:

- `packaging/linux/install.sh` downloads a release tarball (or uses `--binary PATH`), checks `SHA256SUMS.txt` when `sha256sum` is available, and installs for systemd or OpenRC (use `suzu install` for runit).
- `packaging/windows/install.ps1` is a zero-admin per-user installer that strictly verifies `SHA256SUMS.txt` via `Get-FileHash`, installs to `%LOCALAPPDATA%\Programs\Suzu`, and with `-AutoStart` registers a per-user logon Scheduled Task named `SuzuServe` (distinct from the native `LocalSystem` Windows Service `Suzu`).

## Passing runtime flags to installed services

Prefer `suzu.toml` whenever a setting exists there (`auto_update = false` instead of `--no-auto-update`, `devices_dir` instead of `--devices-dir`). CLI-only flags are `--no-ui`, `--firmware-dir`, and `--config`.

- systemd: `sudo systemctl edit suzu@<user>.service` and override `ExecStart=` (remembering to clear `ExecStart=` on the line before setting the new command).
- OpenRC: set `SUZU_BIN`, `SUZU_CONFIG`, `SUZU_USER`, `SUZU_GROUP`, or override `command_args` in `/etc/conf.d/suzu`.
- runit: edit `/etc/sv/suzu/run`.
- FreeBSD `rc.d`: set `suzu_user` and `suzu_config` via `sysrc`; for extra CLI flags like `--no-ui`, edit `command_args` in `/usr/local/etc/rc.d/suzu`.
- macOS LaunchAgent: add arguments to `ProgramArguments` in `~/Library/LaunchAgents/org.sylin.suzu.plist` and reload with `launchctl`.
- Windows Service: update the service `binPath` with `sc.exe config Suzu binPath= ...`, keeping `--service` in the command line.

## Security model

### Loopback HTTP and multi-user hosts

- `suzu serve` binds only to loopback (`127.0.0.1:7899` by default) and refuses non-loopback `listen` addresses at startup.
- All five `POST` routes (`/api/v1/cmd`, `/id`, `/identify`, `/config`, `/flash`) check the `Origin` header when present: only `http://127.0.0.1[:port]`, `http://localhost[:port]`, and `http://[::1][:port]` are accepted (`https://`, `null`, and other hosts return `403`). Requests with no `Origin` header are allowed so local scripts and CLIs work. `GET` routes do not enforce `Origin` and emit no CORS headers; the `Host` header is not checked.
- Local callers on loopback are unauthenticated across all routes, including `POST /api/v1/devices/{target}/flash` and `POST /api/v1/devices/{id}/config`, and there is no `--no-flash` flag. Callers cannot upload arbitrary firmware bytes over HTTP (only images from the embedded manifest, trusted runtime overlays, or `--firmware-dir` can be flashed, with silicon fingerprinting enforced). Treat Suzu as trusting local processes that can reach loopback, and keep overlay directories restricted to trusted owners.

### Runtime overlay trust boundary

`suzu serve` loads board overlays at startup in ascending precedence order:

1. Built-in embedded boards
2. `/etc/suzu/devices` (Unix)
3. `<exe_dir>/devices` (skipped on Unix when `<exe_dir>` is a shared binary directory such as `/usr/local/bin`; active for portable installs and Windows `C:\Program Files\Suzu\devices`)
4. User config dir (`$XDG_CONFIG_HOME/suzu/devices` or `~/.config/suzu/devices` on Unix, `%APPDATA%\suzu\devices` on Windows)
5. `devices_dir` in `suzu.toml`, then `--devices-dir` on the CLI

Note that under systemd `suzu@<user>.service`, `ProtectHome=read-only` still allows reading `<user>`'s `~/.config/suzu/devices`. Only place trusted packs in active overlay directories.

### Passive serial discovery safety (UPS, Zigbee, GPS hosts)

During passive discovery, `suzu serve`:

- Never opens ports whose USB VID:PID does not match a loaded board manifest, and never opens ports listed in `ignored_ports`.
- Opens non-ignored matching VID:PID ports (`1a86:7523`, `1a86:55d4`, `10c4:ea60`, `2e8a:*`, `239a:*`) at 115200 baud with DTR and RTS low (clearing RTS before DTR on Unix) and transmits zero bytes unless the device emits a valid `hi` line.

If your server has a non-Suzu serial device using one of those USB-serial chips (such as a Zigbee/Z-Wave stick, UPS, or GPS receiver), add its exact port name to `ignored_ports` in `suzu.toml` before starting `suzu serve` (and check whether `ID_MM_DEVICE_IGNORE` in `60-suzu.rules` affects it).

## Logging and diagnostics

Suzu writes minimal plain status and error lines directly to stderr (there is no `RUST_LOG` filter or `--verbose` flag).

| Service manager | Where stderr logs go |
| --- | --- |
| Linux systemd | `journalctl -u suzu@<user>.service` |
| Linux OpenRC | `/var/log/suzu/serve.log` and `/var/log/suzu/serve.err.log` |
| Linux runit | `/var/log/suzu/current` (via `svlogd -tt`) |
| FreeBSD `rc.d` | `/var/log/suzu.log` |
| macOS LaunchAgent | `~/Library/Logs/Suzu/suzu.log` and `~/Library/Logs/Suzu/suzu.err.log` |
| Windows Service (`Suzu`) | Not captured (no console or Event Log writer). Stop the service and run `suzu.exe serve --config "C:\ProgramData\Suzu\suzu.toml"` interactively to inspect startup or save errors. |

### `suzu doctor` and health checks

`suzu doctor` never enumerates, opens, or writes serial ports. It queries the running service over loopback HTTP and checks read-only OS metadata: binary path, `PATH`, `/api/v1/state`, `/app/`, `/api/v1/devices`, loaded boards, active overlay directories, serial group membership, udev rules, conflicting processes (`ModemManager`, `brltty`, `garden-firefly`), and Windows/FreeBSD service presence. Every issue is reported as `WARN` (so `suzu doctor` exits `0`).

For automated health checks, query `GET http://127.0.0.1:7899/api/v1/info` (returns `200 OK` JSON) or run `suzu state` (exits `0` if reachable, `1` if offline).

## Verifying release downloads

Download `SHA256SUMS.txt` alongside your release archive from [GitHub Releases](https://github.com/sylin-org/suzu/releases).

Linux / FreeBSD:

```sh
sha256sum -c --ignore-missing SHA256SUMS.txt
```

Windows (PowerShell):

```powershell
Get-FileHash .\suzu-windows-x86_64.zip -Algorithm SHA256
Select-String "suzu-windows-x86_64.zip" .\SHA256SUMS.txt
```

## Uninstalling (`suzu install --uninstall`)

`suzu install --uninstall` removes the installed binary, service unit/script, and udev rule, while preserving user configuration, logs, and group memberships:

- Linux: stops and removes the systemd/OpenRC/runit service, `/etc/udev/rules.d/60-suzu.rules`, and `/usr/local/bin/suzu`. Preserves `/var/lib/suzu/`, `~/.config/suzu/`, `/var/log/suzu/`, `/etc/suzu/devices/`, and `suzu-hw` group memberships.
- FreeBSD: stops `suzu`, removes `suzu_enable` via `sysrc -x`, deletes `/usr/local/etc/rc.d/suzu` and `/usr/local/bin/suzu`. Preserves `/var/db/suzu/suzu.toml`, `/var/log/suzu.log`, and `dialer` membership.
- Windows: stops and deletes the `Suzu` service (with UAC), removes PATH entries, Start menu `.url` shortcuts, and `suzu.exe` in `%ProgramFiles%\Suzu` / `%LOCALAPPDATA%\Programs\Suzu` (unless currently executing from that exact binary). Preserves `C:\ProgramData\Suzu\suzu.toml`, `%APPDATA%\suzu\suzu.toml`, non-empty `devices/` folders, and any `SuzuServe` Scheduled Task created by `packaging/windows/install.ps1`.
- macOS: unloads and deletes `~/Library/LaunchAgents/org.sylin.suzu.plist`. Preserves the `suzu` binary, `~/Library/Logs/Suzu/`, and `~/.config/suzu/suzu.toml`.

[Back to Suzu](../README.md) · [Configuration](configuration.md) · [Compatibility and upgrades](compatibility.md) · [Hardware guide](hardware.md)

# Operations, services, and security

This guide covers how Suzu runs as a background service, its security boundaries on loopback and USB, where logs go, and how to inspect or uninstall an installation.

## Service accounts, paths, and hardening

On platforms managed by `suzu install`, run `suzu install --dry-run` to see which files, groups, and commands it will use. Guix System uses a [declarative service](#guix-system).

| Platform / init | Service name | Account & groups | Binary | Config path |
| --- | --- | --- | --- | --- |
| Linux systemd | `suzu@<user>.service` | `<user>`, `SupplementaryGroups=suzu-hw` (`dialout`/`uucp` added to `<user>`) | `/usr/local/bin/suzu` | `/var/lib/suzu/<user>/suzu.toml` |
| Linux OpenRC | `/etc/init.d/suzu` | `<user>:suzu-hw` (`dialout`/`uucp` added to `<user>`) | `/usr/local/bin/suzu` | `/var/lib/suzu/suzu.toml` |
| Linux runit | `/etc/sv/suzu` -> `/var/service/suzu` | `chpst -u <user>:suzu-hw[:dialout][:uucp]` | `/usr/local/bin/suzu` | `/var/lib/suzu/suzu.toml` |
| Guix System (Shepherd) | `suzu` | Selected user, service group `suzu-hw` | `/run/current-system/profile/bin/suzu` | `~/.config/suzu/suzu.toml` |
| FreeBSD `rc.d` | `/usr/local/etc/rc.d/suzu` | `suzu_user` (`<user>`), member of `dialer` | `/usr/local/bin/suzu` | `/var/db/suzu/suzu.toml` |
| Windows Service (`--service`) | `Suzu` | `LocalSystem` (`NT AUTHORITY\SYSTEM`) | `%ProgramFiles%\Suzu\suzu.exe` | `C:\ProgramData\Suzu\suzu.toml` |
| Windows per-user (`--no-service`) | *(none)* | Current user | `%LOCALAPPDATA%\Programs\Suzu\suzu.exe` | `%APPDATA%\suzu\suzu.toml` |
| macOS LaunchAgent | `org.sylin.suzu` | Current user | Current executable path | `~/.config/suzu/suzu.toml` |

### Target user resolution and OS details

- Linux and FreeBSD `<user>`: resolved in order from `--user <USER>`, `DOAS_USER` (FreeBSD), `SUDO_USER`, `id -un`, `USER`, or `root`. Running `sudo suzu install` installs the service for your invoking non-root user.
- systemd hardening: `/etc/systemd/system/suzu@.service` runs with `StateDirectory=suzu/%i` (`0750`), `UMask=0077`, `KillSignal=SIGINT`, `StandardInput=null`, `NoNewPrivileges=true`, `PrivateTmp=true`, `ProtectSystem=full`, `ProtectHome=read-only`, `ProtectKernelTunables=true`, `ProtectKernelModules=true`, `ProtectControlGroups=true`, `RestrictSUIDSGID=true`, `LockPersonality=true`, and `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`.
- OSTree and SELinux: on immutable OSTree hosts (`/run/ostree-booted`), `/usr/local/bin` and `/var/lib/suzu/%i` are writable and `disk_mount` defaults to `/var`. When SELinux is enforcing and `restorecon` is installed, `suzu install` copies `/usr/local/bin/suzu` atomically and runs `restorecon -v /usr/local/bin/suzu`.
- Linux config migration. To start a new service with your existing preferences, use `suzu install --import-config "$HOME/.config/suzu/suzu.toml"` or pass the actual XDG file. Suzu validates the file before activation, preserves the original, and refuses to overwrite an existing service file. If the installer detects a user config and a missing service file it stops before activation and shows the import command. Run the installer as your regular user so it can check the XDG path before elevation. When invoked directly under `sudo` or `doas` for a new service, Suzu may be unable to determine the original XDG path. Pass `--import-config <path>` to preserve your settings or `--use-default-config` to explicitly start with defaults. A detected user file still requires import. `--no-service` leaves an installed service running. Check `suzu health` after installation.
- NixOS: `suzu install` does not generate NixOS modules. Declare the service and udev rules in your NixOS configuration (`suzu doctor` recognizes `/etc/udev/rules.d/99-local.rules` containing `suzu-hw` or `1a86`).
- Windows Service recovery: the `Suzu` service uses `SERVICE_AUTO_START` and automatically restarts on failure after 5 s, 5 s, and 10 s (resetting the failure counter every 24 h). If `%APPDATA%\suzu\suzu.toml` exists and `C:\ProgramData\Suzu\suzu.toml` does not, `suzu install --service` copies it over automatically.

### Guix System

Verify and extract the Linux archive for your architecture. Suzu 0.6 archives include `suzu.scm` beside the executable and USB rules. Guix packages the executable directly. It may download its own build tools and profile dependencies. Suzu needs no Rust toolchain or network access on the target.

**Per-user install.** From the extracted directory, run `guix package -f suzu.scm`, then `suzu serve`. This uses your existing USB permissions. Use `--no-serial` for a software-only session. Remove the package with `guix package -r suzu`.

**Start at boot.** The system service includes the CLI, so you can skip the per-user install. Stop any foreground Suzu first. Keep the three files together in a root-owned directory for future reconfigurations.

```sh
sudo install -d -m 755 /etc/suzu
sudo install -m 755 suzu /etc/suzu/
sudo install -m 644 suzu.scm 60-suzu.rules /etc/suzu/
```

Add `(include "/etc/suzu/suzu.scm")` above `(operating-system ...)` in your system configuration. Append `(suzu-services "alice")` to your existing services, replacing `alice` with your regular account. For example, a system using only `%desktop-services` would have this field.

```scheme
(services (append (suzu-services "alice") %desktop-services))
```

Keep your other services and imports. Review the plan before activating it.

```sh
guix system build --dry-run /etc/config.scm
sudo guix system reconfigure /etc/config.scm
sudo herd status suzu
suzu doctor
```

Shepherd uses the same firmware update policy as `suzu serve`. Confirmed ESP displays update by default. The USB rules give the service access through `suzu-hw` and tell ModemManager to ignore matching ports. Reconnect the display if permissions have not taken effect. To remove the service, remove the include and the `suzu-services` entry, then reconfigure again. Your preferences stay in your home directory.

### `60-suzu.rules` on Linux

`suzu install` writes `/etc/udev/rules.d/60-suzu.rules` matching `SUBSYSTEM=="tty"` for the supported USB bridge VID:PIDs (`1a86:7523`, `1a86:55d4`, `10c4:ea60`, `2e8a:*`, `239a:*`), applying `GROUP="suzu-hw"`, `MODE="0660"` (never world-writable `0666`), `TAG+="uaccess"`, and `ENV{ID_MM_DEVICE_IGNORE}="1"`.

### `suzu install` vs. standalone scripts

- The Linux bootstrap delegates installation and removal to `suzu install`. It requires `sha256sum` for downloads and verifies the archive before extraction. An adjacent executable or `--binary PATH` stays offline. The native installer handles systemd, OpenRC and runit.
- The Windows bootstrap verifies downloads with `Get-FileHash` and manages a per-user installation under `%LOCALAPPDATA%\Programs\Suzu`. Its optional `-AutoStart` logon task is separate from the native Windows service. Keep the receipt next to the executable. When upgrading a legacy installation without a receipt, pass `-PreviousBinary` with the original executable from its verified archive. The installer will only interrupt an isolated managed console. If the task has no signalable console or another process is using the executable, stop that instance gracefully and retry. Uninstall retains unrecognized files.

## Passing runtime flags to installed services

Use `suzu.toml` for persistent settings such as `auto_update` and `devices_dir`. Installed services follow the same defaults as `suzu serve`. CLI-only flags include `--no-ui`, `--no-serial` (0.6), `--firmware-dir` and `--config`.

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

### Shutdown and recovery in 0.6

On Unix use the native service manager or send `SIGTERM` or `SIGINT`. Suzu stops composition, gives each serial session a chance to send `bye` and bounds the HTTP drain. A disconnected display receives a fresh snapshot when it reconnects. Pulse retries a lost SSH forward at increasing intervals up to 30 seconds. Initial SSH setup errors still appear in the terminal.

For service installation on Linux and FreeBSD, choose an existing account with a name up to 64 ASCII characters. Letters, digits, underscores, dots and hyphens are allowed. Names cannot be all digits or start with a dot or hyphen.

### Try 0.6 alongside a running service

In an empty directory, create `trial.toml` with one line.

```toml
listen = "127.0.0.1:7900"
```

Start `suzu serve --config trial.toml --no-serial` using the 0.6 binary. Open [the trial dashboard](http://127.0.0.1:7900/app/) and use that same binary in a second terminal. Pass the trial address to every client command so the installed service keeps its own state.

```sh
suzu --host 127.0.0.1:7900 progress trial wait "Ready for review"
suzu --host 127.0.0.1:7900 renew trial
suzu --host 127.0.0.1:7900 progress trial done "Review complete"
```

Press Ctrl+C in the trial terminal when finished. The trial uses its own configuration and its live data disappears on exit.

### Passive serial discovery safety (UPS, Zigbee, GPS hosts)

For a software-only session in 0.6, run the standalone binary with `suzu serve --no-serial`. This instance skips serial enumeration and opening ports, disables automatic updates and refuses HTTP flash requests. The dashboard, Pulse and producer commands still work. This flag applies only to the running service. Separate `suzu setup` commands can still probe and flash hardware, and `suzu install` can change USB permissions. The older `--no-auto-update` flag alone keeps discovery and manual flashing available.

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
| Guix System (Shepherd) | `/var/log/suzu.log` |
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

Use the same Suzu build and account that installed the service. The installer checks managed files against their expected contents before removal. It reports a conflict and retains an unrecognized binary, service definition or shortcut. Review local changes before retrying. On Windows, run the command from a copy of the matching executable outside the installation directories. Windows cannot delete the running installer.

`suzu install --uninstall` removes the installed binary, service unit/script, and udev rule, while preserving user configuration, logs, and group memberships:

- Linux: stops and removes the systemd/OpenRC/runit service, `/etc/udev/rules.d/60-suzu.rules`, and `/usr/local/bin/suzu`. Preserves `/var/lib/suzu/`, `~/.config/suzu/`, `/var/log/suzu/`, `/etc/suzu/devices/`, and `suzu-hw` group memberships.
- FreeBSD: stops `suzu`, removes `suzu_enable` via `sysrc -x`, deletes `/usr/local/etc/rc.d/suzu` and `/usr/local/bin/suzu`. Preserves `/var/db/suzu/suzu.toml`, `/var/log/suzu.log`, and `dialer` membership.
- Windows: stops and deletes the `Suzu` service (with UAC), removes PATH entries, Start menu `.url` shortcuts, and `suzu.exe` in `%ProgramFiles%\Suzu` / `%LOCALAPPDATA%\Programs\Suzu`. Preserves `C:\ProgramData\Suzu\suzu.toml`, `%APPDATA%\suzu\suzu.toml`, non-empty `devices/` folders, and any `SuzuServe` Scheduled Task created by `packaging/windows/install.ps1`.
- macOS: unloads and deletes `~/Library/LaunchAgents/org.sylin.suzu.plist`. Preserves the `suzu` binary, `~/Library/Logs/Suzu/`, and `~/.config/suzu/suzu.toml`.

[Back to Suzu](../README.md) · [Configuration](configuration.md) · [Compatibility and upgrades](compatibility.md) · [Hardware guide](hardware.md)

## Upgrade and verification behavior

The Linux shell bootstrap verifies a downloaded archive with `sha256sum` before extraction, then calls the native installer as the invoking user. An explicit local binary stays offline. Service changes, import selection and elevation use the native install rules. Files-only mode excludes service stop and start. On a busy executable the operation may require a later retry. Windows service installation checks migration before stopping. Managed starts check the configured loopback endpoint for the expected version, config path, fresh start and update policy. A failed observation is an incomplete installation. Check manager status and logs before retrying. Shared Linux systemd files are retained when another instance is present.

During shutdown new updates are refused and the blocking writer retains exclusive ownership through finalization. The packaged systemd service waits for this drain without a forced ten-second cutoff. The installer upgrades recognized legacy systemd and OpenRC stop settings before the first stop. A conflicting systemd timeout blocks the upgrade. OpenRC, runit, Guix Shepherd, LaunchAgent and Windows installer waits allow five minutes for slow operations. Manager timeouts and forced OS shutdown can still interrupt a write. Verify the running version after an interruption.

Setup reserves the configured loopback endpoint for direct work after connection refusal. With an active service, serial writes use its approval and handoff path. A timeout, bad response or invalid inventory stops setup. Local pack overrides and active ROM probing require offline ownership. Point setup at the actual service endpoint. Another listener on a different port cannot be ruled out by a loopback reservation. Direct setup and the daemon claim the same BOOTSEL metadata file exclusively and verify its Board-ID before creating the UF2 file. A busy drive or unsupported lock stops the transfer. Automatic updates remain enabled by default for eligible confirmed ESPs. A newer matrix pack is visible without consuming an automatic attempt.

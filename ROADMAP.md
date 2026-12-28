# Suzu roadmap

Suzu shows what a computer is doing and when it needs attention. Each milestone follows the [design principles](DESIGN.md). The [protocol](docs/protocol.md) and [upgrade notes](docs/compatibility.md) describe the interfaces and differences between builds.

## Through 0.5

The native executable includes the dashboard, Pulse, board packs and firmware tools. It accepts local updates from the CLI, stdin, HTTP and stdio MCP. The three official board families show telemetry, expiring tasks, badges and timed alerts. [Recipes](examples/README.md) cover builds, backups and approval requests. Offline board validation, firmware builds in CI and shared core transcripts provide a starting point for contributors.

## 0.6 — Trust and first impressions

**Release candidate `0.6.0-rc.5`.** A first-time user should be able to try Suzu with a real task in five minutes, offline, without a USB display or changes to a running installation.

- [x] Preserve waiting states, labels and percentages across wrapper heartbeats. Exercise a 90-second wait, explicit resume, cancellation, expiry and completion.
- [x] Offer a software-only service that skips serial discovery and refuses firmware writes. Show its effective settings in the API and dashboard.
- [x] Withdraw the disk reading when an explicitly selected mount vanishes. Recover on remount and keep automatic selection useful on immutable systems.
- [x] Distinguish development builds from published releases. Make it easy to compare the client and the running service.
- [x] Lead the quick start with a real wrapped command. Explain how to select a mounted Matrix bootloader when serial boards are also present.
- [x] Separate dashboard and Pulse connections from serial composition. Handle Unix termination, stalled clients and display reconnects.
- [x] Validate device settings together, check service account names, withdraw missing GPU samples and give structured activity priority over legacy progress fields.
- [x] Publish one batch per sensor tick, share the event history across snapshots and send the SSE log only on connection or change.
- [x] Test both MCP tools, including read-only state, and recover after malformed requests. Test Pulse recovery after a simulated SSH tunnel failure.
- [x] Keep prompts and filenames out of the example status messages. Test shell and PowerShell recipes with long waits, multiline input and a missing service.
- [x] Check all five release archives, native binary hashes, the npm launcher and the [upgrade notes](docs/compatibility.md). Exercise software-only first runs with a fresh Windows profile directory and an isolated Linux container.
- [x] Verify staged upgrades, compare connected display identities and firmware versions across service restarts, and sample process resources.
- [ ] Show the same task on Slate, a T-Display and Lake with real photographs.
- [ ] Check full installation and removal on fresh Windows and Linux systems before tagging. Test on a physical Lake and run the Linux ARM64 build on native hardware.

## 0.7 — Everyday use

Completed in the source checkout. The installed candidate predates these changes.

- [x] Preserve hook labels at a UTF-8 cutoff and run the SSH reconnect regression on Windows and Unix.
- [x] Separate OS installer implementations while retaining shared prompts, account validation and package parity tests.
- [x] Add JSON inspection, `suzu health` and `suzu doctor --check` for scripts while preserving human-readable defaults.
- [x] Provide a looping `suzu pulse --demo` walkthrough without a running service, network connection, settings or USB access.
- [x] Let board authors inspect a simulated wire transcript and capability budgets with `suzu validate --simulate`.
- [ ] Improve Windows service diagnostics.
- [ ] Test Pulse over a real network interruption and try the hooks in independent producer workflows.
- [ ] Have an independent contributor follow the [board guide](docs/bring-your-own-device.md) to validate and load a pack for an existing transport without changing Rust. Verify the physical board separately.

Done when users can integrate a recurring task and diagnose common failures using the shipped documentation alone.

## 0.8–0.9 — Reliability and compatibility

- Qualify installation, service startup, upgrades, restarts, optional tools and removal on each supported release target. Record OS, architecture and results without host identifiers.
- Exercise disconnects, partial updates, older firmware and sustained use. Track resource consumption and verify bounded state and return to monitoring.
- Document compatibility and migration rules for the CLI, HTTP and serial protocols, board packs and `suzu.toml`.
- Run independent trials. Ask what people installed, what they still use after a week and what they would miss.

Done when upgrade and recovery behavior is predictable across the supported matrix. Keep everyday tests free of serial enumeration, opens and writes. Record separately approved bench checks for each official board.

## 1.0 — Stable local interfaces

Ship once a clean Windows or Linux host can use the native release offline, report real work and recover from interruptions with the documented interfaces. Require verification evidence for every supported release target and official board.

## What stays outside Suzu

Accounts, hosted relays, analytics, fleet administration, durable metric history, workflow engines and provider-specific plugins stay outside the service. A self-hosted producer can report its state through the same local interfaces as a shell script.

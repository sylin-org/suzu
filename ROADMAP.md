# Suzu roadmap

Suzu makes a computer's current state easy to check. The [design principles](DESIGN.md) set the boundaries for every milestone.

## Status in 0.5.0

Several features shipped ahead of their original milestone. The numbered sections below keep the original goals and completion criteria as planning milestones with no fixed dates. See the [current protocol](docs/protocol.md) and [upgrade notes](docs/compatibility.md) for shipped behavior.

| Goal | Available now | Remaining work |
| --- | --- | --- |
| Trustworthy displays | Mount selection safeguards, exact origin checks, save errors, brightness conversion, capacity limits, and live bench verification across all 3 board families | Continue tracking multi-OS edge cases before 1.0. |
| Work in progress | Expiring activities, command wrapper, Pulse, browser, and native header/ribbon progress on all 3 board families | Keep samples aligned with the command grammar. |
| Status badges | Eight expiring badges share one `badge.active` entry. The OLED and TFT show icons, the Matrix uses colored corners, and Pulse and the dashboard show names and lifetimes. | Keep the badge set small and let users decide what each icon means. |
| Integration recipes | [Backup, build, and approval examples](examples/README.md) in shell and PowerShell | Keep samples aligned with the command grammar. |
| Zero-hardware displays | `suzu pulse` (local or over SSH) and live previews of Slate, Aurora, Spark, and Focus in `/app/` | Use the sample scripts to exercise these views without adding a demo mode to the service. |
| Board contributions | [Offline validation](docs/bring-your-own-device.md), pinned board dependencies, and firmware builds in CI | Verify new packs on their intended hardware. |
| Stable interfaces | [Compatibility guide](docs/compatibility.md) and simulated integration tests | Gather release-target and physical-board evidence before declaring 1.0. |

## 0.3.x: Make the display trustworthy

Start with device selection and honest reporting of failed operations.

- Firmware targeting: associate the selected RP2040 with its bootloader volume. If identity is ambiguous, stop before writing and explain how to pick the intended volume. Cover pre-existing mounts and multiple matching devices in tests.
- Local HTTP: parse browser origins and compare the complete host against supported loopback addresses. Test every mutating route, including valid local clients without an `Origin` header.
- Saved preferences: report write failures to the caller, distinguish a change applied in RAM from one saved to disk, and use one conversion between UI brightness percentages and the 0 to 255 firmware scale.
- Display limits: budget for entry count and key/value lengths alongside line length. Reserve space for essential settings and host metrics before adding optional data, and apply the same selection rules to deltas and full snapshots.
- Accurate reporting: make the monitored filesystem explicit, document which metrics each face renders, align the identify route with the API, and reconcile host and firmware overlay timing.

Done when simulated ambiguous targets produce zero writes, failed saves are visible, and a Rust-generated snapshot replayed through the C++ core preserves essential readings even when the 16-entry table is oversubscribed. Also test brightness endpoints, timed recovery, and the documented HTTP routes.

## 0.4: Show work in progress

Build on the existing `progress.*` keys, `suzu run`, and timed events. Both ESP display families already have a progress area.

- Define how a producer reports a label, an optional percentage, and a short-lived state such as running or waiting for input, reusing existing commands where possible.
- Specify expiry, refresh, completion, and which activity wins when several compete for one display slot, while keeping urgent alerts visible over routine progress.
- Show useful progress in Pulse and the browser preview, let smaller devices express activity within their limits, and keep compatibility with existing firmware.
- Keep `suzu run` a transparent command wrapper that still runs the child and returns its exit status if the daemon is unavailable.

Done when a local script can show progress, finish, fail, or disappear midway, with every path returning the display to monitoring without manual cleanup and without a job database, scheduler, or background worker.

## 0.5: Publish integration recipes

Provide small, readable examples for a backup, a build or test run, and a coding agent waiting for input using the CLI, stdin, local HTTP, or the stdio MCP tool. Keep hooks and tool-specific parsing beside the producer, and leave approval decisions in the originating tool.

Done when each recipe works with local sample input over loopback alone, needs no external account, and can be deleted without touching Suzu, while a producer that exits early leaves no stale activity behind.

## 0.6: Let people try Suzu without hardware

Offer an offline demonstration using synthetic data in Pulse or the web display, walking through normal telemetry, progress, a warning, recovery, and idle behavior, plus a short visual walkthrough in the README.

Done when someone with the native binary can try the full sequence without a board, serial discovery, a running production daemon, or changes to their settings, with demo data isolated from any live instance.

## 0.7: Make board contributions repeatable

- Validate local board manifests, firmware presence, declared capabilities, and version agreement offline.
- Pin firmware build inputs and compile each supported board in CI, keeping the shared core transcript suite fast enough to run on its own.
- Extend the [board guide](docs/bring-your-own-device.md) with a minimal example, compatibility notes, and a checklist separating simulated checks from physical verification.

Done when a contributor can validate a board pack for an existing transport locally, load it as an overlay, and submit the same folder for embedding without changing Rust or using a hosted registry.

## 1.0: Stabilize the local interfaces

Document compatibility and migration rules for the CLI, HTTP and serial protocols, board packs, and `suzu.toml`. Exercise older firmware, restarts, reconnects, partial updates, and missing optional tools.

Done when a clean Windows or Linux host can run the native release offline, accept local commands, and display useful state without extra services. Every supported release target needs verification evidence, and each official board needs separate, explicitly approved bench checks. Normal automated tests must never enumerate, open, or write serial ports.

## What stays outside Suzu

Accounts, hosted relays, analytics, fleet administration, durable metric history, workflow execution engines, and provider-specific plugins are out of scope. A self-hosted service can still report its state to Suzu through the same local interfaces as a shell script.

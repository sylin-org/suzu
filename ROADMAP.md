# Suzu roadmap

Suzu makes the current state of a computer easy to understand at a glance. The [design principles](DESIGN.md) set the boundaries for every milestone.

## Status in 0.5.0

Several features landed earlier than planned. The numbered sections below preserve the original goals and completion criteria. They are planning milestones with no fixed dates. See the [current protocol](docs/protocol.md) and [upgrade notes](docs/compatibility.md) for shipped behavior.

| Goal | Available now | Remaining work |
| --- | --- | --- |
| Trustworthy displays | Mount selection safeguards, exact origin checks, save errors, brightness conversion, capacity limits, and live bench verification across all 3 board families | Continue tracking multi-OS edge cases before 1.0. |
| Work in progress | Expiring activities, command wrapper, Pulse, browser, and native header/ribbon progress on all 3 board families | Keep samples aligned with the command grammar. |
| Status badges | Curated 8-badge TTL vocabulary (`badge` command, `badge.active` wire projection) with native cap-height-aligned icons across OLED, TFT, RP2040 Matrix, Pulse, and `/app/` | Keep the vocabulary deliberately small and semantic-free. |
| Integration recipes | [Backup, build, and approval examples](examples/README.md) in shell and PowerShell | Keep samples aligned with the command grammar. |
| Zero-hardware displays | `suzu pulse` (local or over SSH) and `/app/` browser dashboard with live virtual display previews | Separate synthetic demo mode adjourned — Pulse + `/app/` + `examples/` cover hardware-free usage without extra server code. |
| Board contributions | [Offline validation](docs/bring-your-own-device.md), pinned board dependencies and firmware builds in CI | Verify new packs on their intended hardware. |
| Stable interfaces | [Compatibility guide](docs/compatibility.md) and simulated integration tests | Gather release-target and physical-board evidence before declaring 1.0. |

## 0.3.x — Make the display trustworthy

Start with device selection and honest reporting of failed operations.

- **Firmware targeting.** Associate the selected RP2040 with its bootloader volume. If identity is ambiguous, stop before writing and explain how to select the intended volume. Cover pre-existing mounts and multiple matching devices in tests.
- **Local HTTP.** Parse browser origins and compare the complete host against the supported loopback addresses. Test every mutating route, including valid local clients without an `Origin` header.
- **Saved preferences.** Report write failures to the caller. Distinguish a change applied in RAM from one saved to disk. Define one conversion between UI brightness percentages and the 0–255 firmware scale.
- **Display limits.** Budget for entry count and key/value lengths as well as line length. Reserve space for essential settings and host metrics before adding optional data. Apply the same selection rules to deltas and full snapshots.
- **Accurate reporting.** Make the monitored filesystem explicit. Document which metrics each face renders, align the identify route with the API, and reconcile host and firmware overlay timing.

**Done when** simulated ambiguous targets produce zero writes, failed saves are visible, and a Rust-generated snapshot replayed through the C++ core preserves essential readings even when the 16-entry table is oversubscribed. Test brightness endpoints, timed recovery, and the documented HTTP routes.

## 0.4 — Show work in progress

Start with the existing `progress.*` keys, `suzu run`, and timed events. Both ESP display families already have a progress area.

- Define how a producer reports a label, optional percentage, and a short-lived activity such as running or waiting for input. Reuse existing commands wherever possible.
- Specify expiry, refresh, completion, and which activity wins when several compete for one display slot. Keep an urgent alert visible over routine progress.
- Show useful progress in Pulse and the browser preview. Let smaller devices express activity within their capabilities. Preserve compatibility with existing firmware.
- Keep `suzu run` a transparent command wrapper. If the daemon is unavailable, still run the command and return its exit status to the caller.

**Done when** a local script can show progress, finish, fail, or disappear midway. Each path returns the display to monitoring without manual cleanup. No job database, scheduler, or background worker is required.

## 0.5 — Publish integration recipes

Provide small, inspectable examples for a backup, a build or test run, and a coding agent waiting for input. Use the CLI, stdin, local HTTP, or the existing stdio MCP tool. Put hooks and tool-specific parsing beside the producer. Keep approval decisions in the originating tool.

**Done when** each recipe works with local sample input and loopback alone, requires no external account, and can be removed without changing Suzu. A producer that exits unexpectedly leaves no stale activity.

## 0.6 — Let people try Suzu without hardware

Offer an offline demonstration using synthetic data and the existing Pulse or web display. Show normal telemetry, progress, a warning, recovery, and idle behavior. Include a short visual walkthrough in the README.

**Done when** someone with the native binary can try the full sequence without a board, serial discovery, a running production daemon, or changes to their settings. Demo data must stay isolated from any live instance.

## 0.7 — Make board contributions repeatable

- Validate local board manifests, firmware presence, declared capabilities, and version agreement without touching hardware.
- Pin firmware build inputs and compile each supported board in CI. Keep the shared core transcript suite fast enough to run independently.
- Extend the [board guide](docs/bring-your-own-device.md) with a minimal example, compatibility notes, and a checklist that distinguishes simulated checks from physical verification.

**Done when** a contributor can validate a board pack for an existing transport locally, load it as an overlay, and submit the same folder for embedding without changing Rust or using a hosted registry.

## 1.0 — Stabilize the local interfaces

Document compatibility and migration expectations for the CLI, HTTP and serial protocols, board packs, and `suzu.toml`. Exercise older firmware, restart, reconnect, partial updates, and missing optional tools.

**Done when** a clean Windows or Linux host can run the native release offline, receive local commands, and display useful state without additional services. Require evidence for each supported release target and separate, explicitly approved bench checks for each official board. Normal automated tests never enumerate, open, or write serial ports.

## What stays outside Suzu

Accounts, hosted relays, analytics, fleet administration, durable metric history, workflow execution engines, and provider-specific plugins are outside the product's scope. A self-hosted service can still report its state to Suzu through the same local interfaces as a shell script.

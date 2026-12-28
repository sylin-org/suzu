# Suzu architectural assessment

**Generic invokers, specific implementors** · [dev at 6a443c54c7cdf683db7de9182dd73e5638443d17](https://github.com/sylin-org/suzu/tree/6a443c54c7cdf683db7de9182dd73e5638443d17) · 0.6.0-rc.3

Design review only. All descriptions of current behavior refer to the revision above. The proposed types, sequences, tests and migration steps are design sketches. Source links are relative to this checkout. Their labels identify the module and the lines at that revision.

[1. Assessment](#assessment) · [2. Architecture and traces](#current) · [3. Findings](#findings) · [4. Parity](#parity) · [5. Consolidation and history](#duplication) · [6. Design](#target) · [7. Decisions](#decisions) · [8. Enforcement](#tests) · [9. Roadmap](#roadmap) · [10. Preserve](#preserve) · [11. Evidence limits](#limits)

<a id="assessment"></a>
## 1. Executive assessment

**Keep the five contexts. Move the decisions that cross several entry points to the narrowest existing owner that can enforce them.** Suzu already does this well for activity ownership, per-device composition, generation-aware detach and much of daemon-mediated flashing. A sixth context, a plugin registry or a common adapter for every operation would add work to a small offline service.

The main weakness is the difference between a declared operation and the evidence that it succeeded. A config can validate yet prevent metrics from updating. A board can fail validation yet replace an embedded pack. A service manager can accept a start while the installer reports success before the service runs. A transferred image can remain indefinitely in history with no indication that its confirmation window closed.

| Priority | Why it matters | First intervention |
|---|---|---|
| High | [F01](#f01) A valid startup file can block even replacement writes. [F02](#f02) A single CLI argument can execute a second command. | Enforce store admission and one-command framing at construction. |
| High | [F03](#f03) Runtime accepts invalid overlays. [F04](#f04) Embedding can associate the wrong file. [F05](#f05) A lost inventory response changes who operates the device. | Validate the effective pack, bind bytes to board and source, preserve authority across failures. |
| High | [F06](#f06) External stop budgets can interrupt an admitted update. [F07](#f07) Installation paths can stop an excluded service. [F08](#f08) An archive can be installed without digest verification. | Align stop contracts, suppress excluded actions before execution, require the promised integrity check. |
| Next | Fragmented capability resolution, error interpretation, preference durability, action verification and wire conformance make these failures easy to repeat. | Extend the existing flash plan, snapshot, config commit and protocol tests. Move common install sequencing above the OS modules. |

The high ratings reflect the effect of an attainable failure, including persistent loss of telemetry or interruption of a write. I found no demonstrated remote authorization bypass, misflash or permanent hardware damage. [Local probes](#probes) distinguish observed results from predicted consequences.

**Sustainability.** An additional renderer on an existing transport is relatively inexpensive. Another update method or system service currently has to reproduce too many decisions. The smallest sustainable change is one admission path for each kind of input, one decision per operation about who owns it, and a result that records the strongest observation actually made. Reuse the existing project-specific types wherever they already carry that information.

<a id="current"></a>
## 2. Current architecture

### Scope, constraints and release model

Reviewed [agent guidance](../../AGENTS.md), [design](../../DESIGN.md), [roadmap](../../ROADMAP.md), [protocol](../protocol.md), [configuration](../configuration.md), [compatibility](../compatibility.md), [hardware](../hardware.md), [board onboarding](../bring-your-own-device.md), [operations](../operations.md) and [building](../building.md) alongside the implementation and [scoped repository rules](../../.agents/rules). The roadmap expresses intent. The running CLI, service, embedded packs and local overlays can all have different versions. Earlier 0.5.0 installations are a real compatibility case.

- One [Rust package](../../crates/suzu/Cargo.toml) builds a native host. Tokio, Axum, watch channels, serde and TOML implement most of the application boundary. Serialport, sysinfo, target-specific libc and Windows bindings expose native mechanisms. Ratatui and crossterm implement Pulse. The UI is static and embedded. Normal operation needs no account, database, package registry, interpreter or network service outside loopback.
- The default listener is `127.0.0.1:7899`. A local producer is trusted to issue commands. Browser Origin checks protect mutations. They provide no per-user authentication. Run owners separate concurrent producers. Flash tokens bind observations to a selection. Neither grants identity to the caller. SSH forwarding is a client option and relies on the external SSH client and its trust configuration.
- Only setup preferences belong in the optional configuration file. Metrics, overlays, activity owners, badges, sessions and update records live in memory. The product bounds metric storage, display bandwidth and event retention. It may drop superseded states. Timed overlays must clear and monitoring must resume even when the producer disappears.
- The three [official packs](../../devices) cover ESP8266 OLED, ESP32 T-Display and RP2040 matrix. Local packs overlay by ID. Firmware lives in [native board projects](../../firmware/platformio.ini) with a shared C++ parser and board-specific drawing. Prebuilt artifacts enter the binary at build time. A host-only release need not change firmware. Confirmed eligible ESPs update automatically by default. Explicit opt-outs, disabled serial, ignored ports, ROM checks and UF2 ambiguity restrictions remain important.
- The [release workflow](../../.github/workflows/release.yml) produces Windows x86-64, Linux musl x86-64/i686/aarch64 and FreeBSD x86-64 binaries and archives. macOS installer code exists independently of the release matrix. Local release tools, npm launcher, Linux shell and Guix packaging, and Windows PowerShell provide additional delivery paths. Downloads belong to distribution. The daemon resolves firmware offline.

### Dependencies and runtime data

An arrow in the first diagram means a source dependency. Composition-root and support modules sit outside the five domain contexts.

```text
main / OS service entry / CLI
  ├── config ───────────────────────► snapshot
  ├── sensor ──► config, snapshot
  ├── ingest ──► config, snapshot, device
  ├── composer ► snapshot, device
  ├── device ──► own modules, host facilities, http_client (setup)
  └── doctor / install / win_service / http_client

snapshot and device have no dependency on each other.
sensor, ingest and composer have no dependency on one another.
```

```text
CLI / stdin / MCP / web ─► loopback API ─┐
OS probes ─► samples and alerts ──────────┼─► SnapshotStore ─watch─┬─► view + log ─SSE─► web / Pulse
button ◄─► serial worker ─► main + config ┘                       └─► composer per channel
               ▲                                                          │
USB census ─► DeviceManager ─inventory─► API and composer         bounded DeviceFrame queue
               │                                                          │
               └─► update permit + port lease ─► ROM / UF2      serial codec ─► shared core ─► face
```

See [library surface](../../crates/suzu/src/lib.rs), [arch:11–66](../../crates/suzu/tests/architecture.rs#L11-L66), [main:685–884](../../crates/suzu/src/main.rs#L685-L884) and [devices:123–247](../../crates/suzu/src/device/mod.rs#L123-L247). UI and Pulse observe a full host view and register virtual presence. They do not consume the constrained serial projection. [Static routes](../../crates/suzu/src/ingest/http_app.rs#L1-L26) have no role in API validation. The button path crosses through main so device never writes snapshot directly.

### Responsibility inventory

Each row reads left to right from caller to outcome. A dash means no independent durable state or resource. Traces below identify failure and ownership changes.

| Operation and invoker | Decision, permission and support | Mechanism and state owner | Evidence, failure, cleanup and reporting |
|---|---|---|---|
| Serve from CLI or SCM | Main validates config, loopback, bind and effective serial mode | Main owns listener, shutdown signal and tasks. SCM owns service status | Bind failure precedes serial. Worker joins and update drain belong to main. SCM callback, stderr, info and health expose different facts. |
| CLI verbs, pipe, MCP, wrapper, browser | Clap or JSON-RPC interprets input. API checks Origin. Ingest parses lines or run JSON. Store enforces ownership and validity | CLI owns child, stdio and request. Store owns RAM state and expiry | Per-line reply, HTTP status, MCP result or wrapper exit. Request ends independently of latest state. |
| Config startup, UI patch, physical button | Config validates file. API validates fields. Main checks current generation. Store normalizes values | Shared config lock, store, filesystem patch and temporary file | Config commit separates apply and save. Caller reports partial success or logs error. Sweep removes transient state. |
| Host monitoring | Sensor selects available sources and configured mount. Alert policy uses thresholds and hysteresis | sysinfo, native GPU sources or optional child. Sampler owns caches. Store owns published values | Missing data can withdraw a key. Probe deadline and child cleanup are local. Sampling and store errors differ in visibility. |
| USB discovery and identify | Mode, ignored-port filter, manifest candidates and greeting determine eligibility. Manager resolves target | Manager owns sessions, generations, inventory and worker reservations. Serial owns open I/O | Parser checks greeting. Guards detach on replacement or failure. Inventory, logs and queued identify expose results. |
| Serial display delivery | Composer chooses wanted keys, priority, event format, rate and repair. Device sets limits | Per-channel task owns previous projection. Codec owns bytes. Firmware owns display state | Counted commit, deletion, timed fallback and resync repair divergence. Dropped channels end work. No render receipt. |
| Browser and terminal | API selects virtual session. Client determines presentation and fallback | API owns streams and detach guard. UI owns EventSource. Pulse owns reader, terminal and optional SSH | Heartbeats, disconnection and reconnect. Clients render cached data. Channel drop and terminal restoration release resources. |
| Pack authors, build and runtime | Pack validator, build scanner, overlay resolver and negotiated greeting each select facts | Generated embedded tables and ordered file overlays feed manifest. Loader pins bytes | Validation report, warnings, simulation and image-specific checks cover different predicates. Files remain author-owned. |
| Setup, web flash or automatic upgrade | Local setup or manager chooses method. API enforces serial mode. Manager verifies target and plan | Daemon owns permit, epochs, lease and history. Direct setup owns local port or volume | ROM fingerprint, image checks and later greeting supply evidence. Guards, reset and rediscovery handle release. CLI, inventory and stderr report. |
| Install, migrate, upgrade, uninstall | CLI flags, OS detection, user choice, privilege and manager availability | Native installer or script owns files, service registration and handoff to OS | Process exit, manager query, config import and cleanup vary. Console reports completion. |
| Diagnose and publish | Doctor evaluates PATH, running service, packs and OS. Build and publish tools select targets and versions | Read-only reports, CI artifacts, staging dirs, archive checksums, launcher cache | Doctor distinguishes warning and failure. Build tools verify staged files. Consumer verifies according to channel. |

### End-to-end traces

**Boot and stop.** Main loads config, checks the address and binds, calls the optional ready hook, constructs the store and effective policy, then starts sweep, sensor, composition, discovery and config event handling. The router serves after those selections. A second daemon losing the bind cannot open serial through this path. On normal signals or external stop, main closes update admission, signals workers, bounds the HTTP drain at two seconds, waits for admitted updates and joins tasks. HTTP disconnection cannot revoke a blocking write. A server error can exit via `?` before the normal tail. Worker join results are discarded. SCM and a process supervisor can impose independent deadlines. [main:685–818](../../crates/suzu/src/main.rs#L685-L818) [main:827–884](../../crates/suzu/src/main.rs#L827-L884) [scm:135–194](../../crates/suzu/src/win_service.rs#L135-L194)

**Producer and wrapper.** A CLI verb becomes a text line. Explicit batches and stdin can contain several. MCP handles JSON-RPC request IDs locally and forwards tool calls through main. The mutation endpoint checks Origin, interprets lines and returns per-line results, with earlier successful effects preserved on error. The store validates and publishes an immutable snapshot. Readers observe the current value. A command acknowledgement ends there. The wrapper owns a child, sends an owner-scoped running heartbeat at the returned interval clamped to 250 ms–10 s, then sends a terminal report. It retries service loss at two seconds and can recreate activity after restart. Conflict stops stale reporting. The child still determines command exit. A progress hook with the same ID enriches the activity. Owner checks, bounded completion memory and expiration handle repeats and late reports. [main:551–560](../../crates/suzu/src/main.rs#L551-L560) [main:662–684](../../crates/suzu/src/main.rs#L662-L684) [main:989–1103](../../crates/suzu/src/main.rs#L989-L1103) [mcp:16–102](../../crates/suzu/src/ingest/mcp.rs#L16-L102) [cmd:14–81](../../crates/suzu/src/ingest/mod.rs#L14-L81) [snap:616–803](../../crates/suzu/src/snapshot/mod.rs#L616-L803)

**Preferences and restart.** A device patch validates a nonempty set and translates brightness percent to the wire scale. The scoped key survives offline. A physical config report goes via a generation check under the shared config lock. Commit applies in RAM, patches current TOML while preserving unrelated data, writes and syncs a fresh sibling, then checks the original and replaces or creates. External edits detected before replacement can leave the change RAM-only. Save failure is reported separately. Restart reloads the file, loses transient activity and rederives display state. Stale sessions must lose the right to publish. [api:321–455](../../crates/suzu/src/ingest/http_api.rs#L321-L455) [main:779–815](../../crates/suzu/src/main.rs#L779-L815) [config:231–310](../../crates/suzu/src/config.rs#L231-L310) [config:366–400](../../crates/suzu/src/config.rs#L366-L400)

**Sampling and alerts.** The periodic sampler refreshes CPU, memory and disk, selects a mount and probes GPU where supported. Linux prefers DRM busy files and gates the optional NVIDIA command on device availability. A previously absent GPU leaves producer-only values alone. [system:450–481](../../crates/suzu/src/sensor/system.rs#L450-L481) Linux can reconsider devices on OS events. Windows uses PDH. A missing explicit mount or failed previously valid reading can withdraw its metric. A fallback subprocess has a bounded wait. The sampler commits a group of changes and runs alert logic. Quiet settings, threshold state, overlay priority and expiry determine presentation. Loss of a sensor, loss of publication and an idle sensor currently have different paths to the same absent value. [system:49–99](../../crates/suzu/src/sensor/system.rs#L49-L99) [system:110–218](../../crates/suzu/src/sensor/system.rs#L110-L218) [system:241–260](../../crates/suzu/src/sensor/system.rs#L241-L260) [system:394–450](../../crates/suzu/src/sensor/system.rs#L394-L450) [system:505–617](../../crates/suzu/src/sensor/system.rs#L505-L617) [alerts:38–88](../../crates/suzu/src/sensor/alerts.rs#L38-L88)

**Display attach, replace and detach.** Discovery filters USB candidates, applies ignored-port policy and reserves a worker. Windows avoids raising DTR at open. Unix clears RTS before DTR to avoid holding an ESP in reset. Serial monitoring is silent until a valid greeting. [serial:442–489](../../crates/suzu/src/device/serial.rs#L442-L489) [serial:530–553](../../crates/suzu/src/device/serial.rs#L530-L553) A bounded serial reader waits for `hi`. Manifest defaults and greeting overrides produce capabilities. Registration creates a generation and 32-frame queue. Composer reconciles channel identity, sends a complete image, then delete-before-put deltas at the negotiated rate. It sends events promptly and repairs with periodic full snapshots. Filtering, priorities and UTF-8 fitting protect constrained displays. New peers can stage counted rows and honor remaining milliseconds. Legacy peers receive `snap/put/end` and `evt`. Re-greeting, `bye`, cancellation or I/O failure ends a session. Stale guards cannot remove a replacement. An identify POST succeeds once the frame enters the queue. A missing or disconnected target returns 404. Neither path can observe the screen. [api:306–318](../../crates/suzu/src/ingest/http_api.rs#L306-L318) [devices:468–479](../../crates/suzu/src/device/mod.rs#L468-L479) The firmware parser owns incomplete-frame discard and idle recovery. [serial:63–141](../../crates/suzu/src/device/serial.rs#L63-L141) [serial:185–255](../../crates/suzu/src/device/serial.rs#L185-L255) [serial:596–751](../../crates/suzu/src/device/serial.rs#L596-L751) [devices:275–394](../../crates/suzu/src/device/mod.rs#L275-L394) [compose:22–67](../../crates/suzu/src/composer/mod.rs#L22-L67) [compose:77–152](../../crates/suzu/src/composer/mod.rs#L77-L152) [compose:173–341](../../crates/suzu/src/composer/mod.rs#L173-L341) [core:195–267](../../firmware/suzu_core/suzu_core.cpp#L195-L267) [core:404–456](../../firmware/suzu_core/suzu_core.cpp#L404-L456)

**SSE and interactive clients.** Subscription attaches a virtual session. Initial state, full log and inventory are followed by watch changes, log sequence changes and heartbeats. Slow consumers have bounded queues. Detach-on-drop removes the session. The browser uses EventSource. Pulse uses a separate TCP reader with a single timed header/body loop, optional forwarded port and retry. It reconstructs display time locally. A dead SSH child can restart. Leaving terminal mode and dropping the child are client responsibilities. The demo bypasses the transport. [api:578–722](../../crates/suzu/src/ingest/http_api.rs#L578-L722) [ui:1485–1551](../../crates/suzu/ui/app.js#L1485-L1551) [pulse:139–264](../../crates/suzu/src/device/pulse.rs#L139-L264) [pulse:330–485](../../crates/suzu/src/device/pulse.rs#L330-L485) [pulse:637–716](../../crates/suzu/src/device/pulse.rs#L637-L716)

**Pack selection and firmware update.** Build scans board folders. Runtime overlays replace by ID in order. Explicit firmware directories can override the file. A selected overlay missing its file fails closed. Setup can select an explicit board, inspect candidates, prompt, run automatically or delegate. A verified client takes the inventory token and a set of board/spec/image approvals. The daemon captures identity, serializes work, rechecks the session, USB facts and approval, freezes bytes before handoff and obtains an exclusive lease. A changed token or digest rejects the request. An older eligible greeting can initiate this without a human prompt. [build:26–48](../../crates/suzu/build.rs#L26-L48) [build:70–140](../../crates/suzu/build.rs#L70-L140) [manifest:188–250](../../crates/suzu/src/device/manifest.rs#L188-L250) [flash:196–254](../../crates/suzu/src/device/flash/mod.rs#L196-L254) [setup:198–268](../../crates/suzu/src/device/setup.rs#L198-L268) [setup:692–754](../../crates/suzu/src/device/setup.rs#L692-L754) [setup:1450–1522](../../crates/suzu/src/device/setup.rs#L1450-L1522) [update:40–136](../../crates/suzu/src/device/update.rs#L40-L136) [update:210–355](../../crates/suzu/src/device/update.rs#L210-L355) [update:375–529](../../crates/suzu/src/device/update.rs#L375-L529)

- ESP enters ROM, fingerprints silicon, checks the live chip when known, resolves an unambiguous approved image, writes with protocol-specific acknowledgement rules and attempts reset. A failed fingerprint must end the operation before erase. The MAC suffix limits identity strength. A successful transfer alone cannot establish that the expected application booted. [update:160–186](../../crates/suzu/src/device/update.rs#L160-L186) [update:542–575](../../crates/suzu/src/device/update.rs#L542-L575) [esp:521–545](../../crates/suzu/src/device/flash/esp_slip.rs#L521-L545) [esp:748–816](../../crates/suzu/src/device/flash/esp_slip.rs#L748-L816)
- UF2 requires access to mounts. Serial boot can fall back to 1200 baud after a failed command. Existing volumes are excluded for a new-volume transition. Ambiguity or disappearance prevents a confident selection. A final write followed by ejection may be uncertain. An explicit BOOTSEL volume follows its own selection path. Automatic UF2 is refused because the family volume ID cannot identify a unit. [setup:542–625](../../crates/suzu/src/device/setup.rs#L542-L625) [uf2:185–221](../../crates/suzu/src/device/flash/rp2040_uf2.rs#L185-L221) [uf2:267–343](../../crates/suzu/src/device/flash/rp2040_uf2.rs#L267-L343) [uf2:365–464](../../crates/suzu/src/device/flash/rp2040_uf2.rs#L365-L464) [update:488–541](../../crates/suzu/src/device/update.rs#L488-L541)
- A blocking daemon worker retains the permit, catches panic, records a result and drops the lease. A unique matching chip, board and version greeting within 30 seconds can confirm the latest applicable record. Re-enumeration can change ports. Direct setup lacks the same persistent observer. The daemon retains only 32 results in RAM. [update:7–38](../../crates/suzu/src/device/update.rs#L7-L38) [update:375–446](../../crates/suzu/src/device/update.rs#L375-L446) [update:578–621](../../crates/suzu/src/device/update.rs#L578-L621) [devices:502–568](../../crates/suzu/src/device/mod.rs#L502-L568)

**Install, upgrade, remove.** Main parses shared flags. Compile-time dispatch selects a whole OS program. Linux resolves the service account and first-run config including elevated invocation, then applies files and systemd, OpenRC or runit changes. FreeBSD uses rc.d and dialer access. Windows separates per-user files from privileged SCM registration and machine PATH. macOS uses a user LaunchAgent. Existing configs, dry-run checks, command failures and teardown diverge. Some removals ignore failure before deleting files. A rerun can encounter partially installed state. Standalone scripts also contain service policy. [main:94–122](../../crates/suzu/src/main.rs#L94-L122) [install:27–104](../../crates/suzu/src/install/mod.rs#L27-L104) [linux:352–392](../../crates/suzu/src/install/linux.rs#L352-L392) [linux:455–581](../../crates/suzu/src/install/linux.rs#L455-L581) [linux:611–803](../../crates/suzu/src/install/linux.rs#L611-L803) [bsd:197–240](../../crates/suzu/src/install/freebsd.rs#L197-L240) [windows:77–166](../../crates/suzu/src/install/windows.rs#L77-L166) [windows:247–296](../../crates/suzu/src/install/windows.rs#L247-L296) [mac:62–137](../../crates/suzu/src/install/macos.rs#L62-L137)

**Distribution and diagnosis.** Local tooling maps target to build, stages binaries, assembles archives and computes checksums. Publishing checks version parity and can require all npm artifacts. CI separately builds a target matrix and publishes tag artifacts with checksums. The launcher selects a platform asset or uses a cached path. Doctor inspects PATH, service version, manifest and OS prerequisites. Health queries service information. Reachability, service readiness, telemetry freshness, firmware transfer and observed boot are five different claims. [bundle:50–62](../../tools/build_release.py#L50-L62) [bundle:433–480](../../tools/build_release.py#L433-L480) [publish:54–85](../../tools/publish.py#L54-L85) [publish:119–185](../../tools/publish.py#L119-L185) [release:30–66](../../.github/workflows/release.yml#L30-L66) [npm:23–57](../../packaging/npm/bin/install.js#L23-L57) [npm:101–142](../../packaging/npm/bin/install.js#L101-L142) [doctor:149–206](../../crates/suzu/src/doctor.rs#L149-L206) [doctor:303–352](../../crates/suzu/src/doctor.rs#L303-L352) [main:1114–1154](../../crates/suzu/src/main.rs#L1114-L1154)

<a id="findings"></a>
## 3. Findings register

Severity ranks consequence and exposure. **High** covers substantial state, integrity or service risks. **Medium** covers inconsistent outcomes or plausible degradation. **Low** covers preventative simplification or enforcement gaps with limited immediate effect. No critical failure was established. Confidence applies to the stated behavior. A reproduced precursor does not prove all possible consequences. Each entry names affected paths in its heading or first line. P references point to the [probe record](#probes). The [roadmap](#roadmap) maps the findings to changes and exit tests.

| Area | Findings |
|---|---|
| State and producers | [F01 capacity](#f01) · [F02 command framing](#f02) · [F09 identity](#f09) · [F10 Origin](#f10) · [F11 staging](#f11) |
| Device and update | [F03 pack validation](#f03) · [F04 binding](#f04) · [F05 ownership](#f05) · [F06 drain](#f06) · [F12 eligibility](#f12) · [F13 confirmation](#f13) |
| Installation and delivery | [F07 exclusion](#f07) · [F08 verification](#f08) · [F14 readiness](#f14) · [F15 teardown](#f15) · [F23 release coverage](#f23) |
| Session and persistence | [F16 buttons](#f16) · [F17 replacement](#f17) · [F18 transport](#f18) · [F19 negotiation](#f19) · [F20 presentation](#f20) |
| Monitoring and maintainability | [F21 probe cache](#f21) · [F22 workers](#f22) · [F24 imports](#f24) · [F25 attachment signal](#f25) |

<a id="f01"></a>
### F01 · Startup can exceed the live metric budget

**High · Reproduced · State admission** — config, snapshot, sensor, all producers. [config:149–173](../../crates/suzu/src/config.rs#L149-L173) `Config::validate`, [snap:445–477](../../crates/suzu/src/snapshot/mod.rs#L445-L477) `new`, [snap:520–556](../../crates/suzu/src/snapshot/mod.rs#L520-L556) `apply_at`, [system:173–189](../../crates/suzu/src/sensor/system.rs#L173-L189).

- **Behavior and cause.** P1 loaded 512 configured metrics plus `host.name`. Construction inserts directly. Live updates check the final size against 512. Replacing an existing key failed. Adding a new system key to an already full map also rejects the whole sample. Sensor publication discards the error.
- **Impact.** A responding daemon can have no host measurements. A user can create pressure at runtime even with a valid initial map.
- **Correction and verification.** Preflight the complete unique seed map in snapshot, reserve admission for required sensor keys and surface a failed sample. Test 511, 512 and 513 final entries, overlapping seeds, full-map replacement, delete-and-add, absent GPU and its later return.

<a id="f02"></a>
### F02 · One CLI command can become a batch

**High · Reproduced · Framing** — CLI set, events and other interpolated verbs forwarded to ingest. [main:551–560](../../crates/suzu/src/main.rs#L551-L560) and [main:1091–1103](../../crates/suzu/src/main.rs#L1091-L1103) `send_cmd_line`, [cmd:14–81](../../crates/suzu/src/ingest/mod.rs#L14-L81) `execute_batch`.

- **Behavior and cause.** P2 passed a literal LF inside one value. The CLI concatenates text and adds a newline. The server interprets all resulting lines independently. Both mutations succeeded.
- **Impact.** A script interpolating external text can invoke additional verbs with the producer's existing local authority. Partial batch success is documented behavior.
- **Correction and verification.** Make a validated one-line value mandatory for single-verb senders. Reject CR/LF before transport. Preserve explicitly requested batches. Exercise every interpolated field, Unicode and an intentional mixed-result batch.

<a id="f03"></a>
### F03 · A pack rejected by validation can override a working board

**High · Reproduced · Split validation** — pack authoring, overlays, boards, setup and automatic candidate selection. [validate:120–205](../../crates/suzu/src/device/validate.rs#L120-L205) and [validate:393–402](../../crates/suzu/src/device/validate.rs#L393-L402) `is_valid_semver`, [manifest:91–109](../../crates/suzu/src/device/manifest.rs#L91-L109) [manifest:314–339](../../crates/suzu/src/device/manifest.rs#L314-L339) [manifest:370–384](../../crates/suzu/src/device/manifest.rs#L370-L384) `parse_overlay_file`.

- **Behavior and cause.** P3 selected a 99 Hz, `v0.1.8-beta` overlay. The runtime parser primarily checks nonempty ID after TOML decode. Author validation expects tighter rate, line, identifier, method and numeric-version constraints. The live version comparator accepts decorated numeric triples. Defaults and greeting overrides also have different clamps.
- **Impact.** An invalid local target can influence rate, available version and update selection. Later image and fingerprint checks still apply. P3 performed no write.
- **Correction and verification.** Share a validated board representation across pack readers. Keep tolerant live-version parsing distinct. Report an invalid shadow explicitly and block writes for that selection. Test flat and nested packs, multi-board files, precedence, malformed methods and old live greetings.

<a id="f04"></a>
### F04 · Embedded asset lookup loses board identity

**High · Source-confirmed · Artifact binding** — build, validator, embedded loader and future packs. [build:26–48](../../crates/suzu/build.rs#L26-L48) [build:70–140](../../crates/suzu/build.rs#L70-L140) firmware extraction and map generation, [flash:196–254](../../crates/suzu/src/device/flash/mod.rs#L196-L254) `load_firmware_bytes`, [image:12–155](../../crates/suzu/src/device/flash/esp_image.rs#L12-L155), [validate:331–350](../../crates/suzu/src/device/validate.rs#L331-L350) [validate:413–423](../../crates/suzu/src/device/validate.rs#L413-L423).

- **Behavior and cause.** A textual double-quote scanner and a filename-keyed map duplicate TOML discovery. Two folders using the same basename can overwrite one mapping. Missing files can be skipped. Source matching searches for board/version text. These mechanisms cannot prove the selected binary belongs to that source.
- **Impact.** Adding a second same-family pack with a reused filename could bind the wrong bytes before approval. Structural validation, silicon checks and a digest of those bytes cannot recover lost provenance. Current official names are distinct.
- **Correction and verification.** Embed by directory and filename, check declared paths and uniqueness with the existing parser and reject missing bindings at release. Test same basename/different contents, valid TOML quoting, absent assets, changed bytes and a wrong-family image.

<a id="f05"></a>
### F05 · An inconclusive daemon probe can select direct hardware access

**High · Source-confirmed · Authority and ownership** — interactive, explicit-port and automatic setup. [setup:198–237](../../crates/suzu/src/device/setup.rs#L198-L237) `run_for_port`, [setup:692–754](../../crates/suzu/src/device/setup.rs#L692-L754) `confirm_and_flash`, [setup:1434–1436](../../crates/suzu/src/device/setup.rs#L1434-L1436) [setup:1524–1539](../../crates/suzu/src/device/setup.rs#L1524-L1539) `probe_running_service`.

- **Behavior and cause.** Timeout, malformed JSON, non-200 and connection failure collapse to `None`. An inventory and no local overrides are required for delegation. Direct paths can then fingerprint or open independently. A warning supplies no lease. The reverse dependency is also visible inside device. The daemon reaches into setup for `resolve_unambiguous_slip_board`, whose ambiguity error instructs a CLI user to pass `--board`. [devices:28](../../crates/suzu/src/device/mod.rs#L28) [update:551](../../crates/suzu/src/device/update.rs#L551) [setup:1177–1203](../../crates/suzu/src/device/setup.rs#L1177-L1203)
- **Impact.** A slow daemon, a version mismatch or an override can put two controllers in contention. OS exclusivity may prevent the second open. Concurrent writes were not demonstrated.
- **Correction and verification.** Distinguish verified owner, confirmed absence and indeterminate probe. Refuse automatic fallback on ambiguity. Require exclusive direct ownership and a fresh check when an override prevents delegation. Move the pure selector to device matching code and leave flag advice in setup. Fake refusal, timeout, malformed success, stale inventory, override and owner appearance between plan and acquisition. Assert zero opens for ambiguous cases.

<a id="f06"></a>
### F06 · Service stop policy can undercut the update drain

**High · Inferred · Lifecycle integration** — daemon, Linux systemd definitions and upgrades. [main:860–884](../../crates/suzu/src/main.rs#L860-L884) `drain_updates`, [update:395–445](../../crates/suzu/src/device/update.rs#L395-L445) [update:525–541](../../crates/suzu/src/device/update.rs#L525-L541), [esp:17–18](../../crates/suzu/src/device/flash/esp_slip.rs#L17-L18) [esp:765–789](../../crates/suzu/src/device/flash/esp_slip.rs#L765-L789), [linux:44](../../crates/suzu/src/install/linux.rs#L44) [unit:13](../../packaging/linux/suzu@.service#L13) [shell:202](../../packaging/linux/install.sh#L202).

- **Behavior and cause.** Three definitions use a ten-second systemd stop budget. A UF2 wait alone allows 20 seconds. For scale, 301,296 bytes at 115,200 bit/s and ten serial bits per byte take about 26 seconds before overhead at that speed. Actual speed and remaining work vary.
- **Impact.** The manager could force termination during an admitted transfer despite correct in-process permit ownership. No forced stop was attempted.
- **Correction and verification.** Derive a documented stop budget from bounded handoff, transfer, retries and reset. Make upgrade wait for verified stop and expose remaining work where supported. Use a fake slow transfer and compare every emitted service definition. Verify with a disposable service and simulated worker.

<a id="f07"></a>
### F07 · Excluding service installation can still stop a service

**High · Source-confirmed · Plan divergence** — FreeBSD Rust, Linux shell and Linux Rust comparison. [main:113–115](../../crates/suzu/src/main.rs#L113-L115) `no_service`, [bsd:197–240](../../crates/suzu/src/install/freebsd.rs#L197-L240) `run_freebsd`, [shell:125–149](../../packaging/linux/install.sh#L125-L149) [shell:177–204](../../packaging/linux/install.sh#L177-L204), [linux:611–625](../../crates/suzu/src/install/linux.rs#L611-L625) [linux:696–708](../../crates/suzu/src/install/linux.rs#L696-L708).

- **Behavior and cause.** The FreeBSD and shell paths stop Suzu before the later service-enable guard. Linux Rust guards the stop. Separate imperative scripts decide inclusion one step at a time.
- **Impact.** An existing service can be left down after a binary-only install. A locked executable complicates safe replacement.
- **Correction and verification.** Resolve an explicit service action before any stop. Preserve the running process for a files-only request or explain inability to replace a busy file. Record all manager calls with an active fixture on every path. Uninstall has separate semantics.

<a id="f08"></a>
### F08 · Download integrity depends on an optional utility

**High · Source-confirmed · Distribution integrity** — Linux shell bootstrap versus Windows and npm downloads. [shell:125–141](../../packaging/linux/install.sh#L125-L141) digest check and extraction, [ps:124–142](../../packaging/windows/install.ps1#L124-L142), [npm:101–142](../../packaging/npm/bin/install.js#L101-L142).

- **Behavior and cause.** Missing `sha256sum` skips the shell comparison and the archive proceeds to extraction. Other consumers have native hash support. Each channel owns its prerequisites.
- **Impact.** Two installations of the same release can have different evidence of integrity. HTTPS and a digest served with the archive also share a trust source.
- **Correction and verification.** Require a working verifier for downloaded artifacts before extraction or privileged changes. Preserve explicit local-binary use. Exercise absent verifier, missing entry, mismatch, success and offline local mode with fake downloads and no elevation.

<a id="f09"></a>
### F09 · Startup, metric and presentation identity differ

**Medium · Reproduced · State semantics** — config, snapshot, serial and browser. [snap:379–434](../../crates/suzu/src/snapshot/mod.rs#L379-L434) `build_snapshot`, [snap:445–477](../../crates/suzu/src/snapshot/mod.rs#L445-L477) [snap:910–922](../../crates/suzu/src/snapshot/mod.rs#L910-L922) [snap:1018–1024](../../crates/suzu/src/snapshot/mod.rs#L1018-L1024), [ui:224](../../crates/suzu/ui/app.js#L224) [ui:412–425](../../crates/suzu/ui/app.js#L412-L425).

- **Behavior and cause.** P4 changed `metrics["host.name"]` while `host_name` retained the configured name. Initial keys are inserted without expiry and reserved badge seeds are skipped. Runtime values pass through other rules. Permanent seeds may be intended.
- **Impact.** Two consumers can label the same host differently. An accepted config can contain an ineffective reserved setting.
- **Correction and verification.** Define canonical host identity and any scoped display alias separately. Model seed lifetime explicitly and diagnose ignored keys. Compare startup, mutation, deletion, scoped resolution, sweep and restart across state and serial views before tightening compatibility.

<a id="f10"></a>
### F10 · Origin enforcement depends on extractor order

**Medium · Reproduced · Request admission** — seven mutating routes, including both identify and flash aliases. [api:55–76](../../crates/suzu/src/ingest/http_api.rs#L55-L76) `router`, [api:206–290](../../crates/suzu/src/ingest/http_api.rs#L206-L290) `check_origin`, [api:354–374](../../crates/suzu/src/ingest/http_api.rs#L354-L374) [api:472–532](../../crates/suzu/src/ingest/http_api.rs#L472-L532) [api:1041–1164](../../crates/suzu/src/ingest/http_api.rs#L1041-L1164).

- **Behavior and cause.** P5 got 403 on run/config and 400 on cmd/verified flash for the same disallowed Origin and invalid UTF-8. Some handlers take a decoded string before calling a shared guard. Tests already cover valid text and malformed JSON.
- **Impact.** Failure precedence and decoding work vary. No unauthorized mutation was observed.
- **Correction and verification.** Wrap the POST methods together before extracting bodies. Preserve missing-Origin native clients and GET preview. Run all seven with invalid bytes, broken JSON, ordinary valid bodies, malformed origins and absent Origin. Verify zero effects on denial.

<a id="f11"></a>
### F11 · Preference storage and device support are different facts

**Medium · Reproduced · Capability reporting** — offline and live config API, web selection, serial. [api:329–455](../../crates/suzu/src/ingest/http_api.rs#L329-L455) `handle_device_config`, [protocol:292–302](../../crates/suzu/src/device/protocol.rs#L292-L302) `valid_face`, [snap:934–989](../../crates/suzu/src/snapshot/mod.rs#L934-L989) [ui:870–983](../../crates/suzu/ui/app.js#L870-L983).

- **Behavior and cause.** P6 got applied and saved for `fiction` on an absent device. Token syntax and RAM/file state are known. Advertised face support and actual display application are separate. The UI can narrow choices with inventory.
- **Impact.** Automation can mistake successful staging for a rendered choice. Rejecting every offline preference would also remove useful behavior.
- **Correction and verification.** Preserve staging semantics and existing response fields. Expose supported, unknown or incompatible selection in diagnostics. Exercise missing ID, known lists, legacy absent capabilities and reconnect with a changed list.

<a id="f12"></a>
### F12 · Update availability is mistaken for automatic eligibility

**Medium · Source-confirmed · Policy placement** — serial attach, inventory and updater. [devices:275–291](../../crates/suzu/src/device/mod.rs#L275-L291) `register`, [devices:591–607](../../crates/suzu/src/device/mod.rs#L591-L607) `try_claim_auto_update`, [serial:148–179](../../crates/suzu/src/device/serial.rs#L148-L179) [update:488–508](../../crates/suzu/src/device/update.rs#L488-L508).

- **Behavior and cause.** A newer pack populates availability for any method. Serial can claim and spawn work before transfer refuses automatic UF2. The bounded once-per-chip/version attempt set records an ineligible attempt.
- **Impact.** A manual-only update can look like a failed automatic operation and consume work. The late refusal correctly prevents automatic UF2 writes.
- **Correction and verification.** Derive available version and allowed actions together before a claim. Repeat the eligibility check under ownership. Feed older, current and unknown versions through ESP, UF2, manual and disabled modes. Assert no UF2 auto claim or task.

<a id="f13"></a>
### F13 · Confirmation evidence expires silently

**Medium · Source-confirmed · Update lifecycle** — daemon history, direct setup, API and UI. [update:7–38](../../crates/suzu/src/device/update.rs#L7-L38) `observe_greeting`, [update:375–446](../../crates/suzu/src/device/update.rs#L375-L446) `run_update`, [update:530–575](../../crates/suzu/src/device/update.rs#L530-L575) [setup:1499–1522](../../crates/suzu/src/device/setup.rs#L1499-L1522).

- **Behavior and cause.** A string state, optional chip and hidden deadline represent several independent facts. A transfer may be uncertain. Only a matching unique greeting inside the window upgrades it to confirmed. Elapsed time alone publishes no transition. Some candidate UF2 writes lack a chip to match. Delegation reduces the immediate result to text.
- **Impact.** Consumers cannot reliably distinguish still awaiting evidence, elapsed, and unobservable cases. Uncertain transfer is unsafe to retry blindly.
- **Correction and verification.** Keep transfer and boot observation separate internally. Derive legacy status and message. Use fake time for same-chip wrong board, wrong version, duplicate IDs, port change, late greeting, no chip and bounded eviction.

<a id="f14"></a>
### F14 · Successful registration, start and readiness are conflated

**Medium · Source-confirmed · Service verification** — SCM, runit, rc.d, systemd, OpenRC and startup callback. [scm:473–504](../../crates/suzu/src/win_service.rs#L473-L504) `install_and_start_service`, [windows:287–296](../../crates/suzu/src/install/windows.rs#L287-L296) [linux:583–601](../../crates/suzu/src/install/linux.rs#L583-L601) [linux:696–764](../../crates/suzu/src/install/linux.rs#L696-L764) [bsd:231–240](../../crates/suzu/src/install/freebsd.rs#L231-L240) [main:700–708](../../crates/suzu/src/main.rs#L700-L708).

- **Behavior and cause.** SCM polling can return success with the last pending or stopped state. Windows prints started. New runit registration reports enabled, rc.d checks command exit and systemd checks activity. Main calls ready after bind before serving requests.
- **Impact.** Provisioning can finish while the expected daemon is unavailable or another instance answers.
- **Correction and verification.** Define required evidence for registered, active and API-ready. Only claim the highest observed level. Check expected instance facts where available. Inject pending, stopped, denied, timeout, stale responder and delayed readiness.

<a id="f15"></a>
### F15 · Migration and removal do not share an ownership policy

**Medium · Source-confirmed · Persistence and teardown** — Linux elevated setup, FreeBSD removal, Windows migration and macOS agent. [linux:455–581](../../crates/suzu/src/install/linux.rs#L455-L581) `setup_service_config`, [linux:775–803](../../crates/suzu/src/install/linux.rs#L775-L803) `execute_linux_uninstall`, [bsd:197–205](../../crates/suzu/src/install/freebsd.rs#L197-L205) [windows:263–278](../../crates/suzu/src/install/windows.rs#L263-L278) [mac:62–137](../../crates/suzu/src/install/macos.rs#L62-L137).

- **Behavior and cause.** Linux checks first-start policy inheritance. Windows can silently continue after a failed config copy. Some uninstall branches ignore stop/disable and delete failures. Linux can remove the shared template after targeting a single instance.
- **Impact.** A manual opt-out might be lost at migration or a remaining instance left without its shared files. Cross-instance impact depends on installation layout.
- **Correction and verification.** Resolve config provenance before activation. Classify absent, failed and shared resources. Preserve existing config and block destructive follow-up after failed stop. Test elevated XDG, failed copy, two instances, non-owned files and repeat uninstall.

<a id="f16"></a>
### F16 · Button updates can be lost before commit

**Medium · Source-confirmed · Delivery and concurrency** — serial button, main and config. [devices:237–261](../../crates/suzu/src/device/mod.rs#L237-L261) `report_device_config`, [main:730–815](../../crates/suzu/src/main.rs#L730-L815) `subscribe_device_config`, [config:231–259](../../crates/suzu/src/config.rs#L231-L259) `commit`.

- **Behavior and cause.** Discovery starts before the consumer subscribes. Broadcast lag skips lost messages while the consumer serializes blocking saves. The generation check is valuable but cannot recover a lost final setting.
- **Impact.** A button change can be superseded by an older stored preference after reconnect. No sustained flood was measured.
- **Correction and verification.** Subscribe before discovery. Retain the latest pending value per live generation and key with bounded storage, or explicitly resync on loss. Stall a fake saver, overflow with alternating keys, replace the session and stop. Preserve the final valid value and discard stale reports.

<a id="f17"></a>
### F17 · Atomic replacement has a narrower guarantee than conflict exclusion

**Low · Inferred · Persistence boundary** — config writers and external editors. [config:261–310](../../crates/suzu/src/config.rs#L261-L310) `save_patch`, [config:366–400](../../crates/suzu/src/config.rs#L366-L400) `write_atomic`.

- **Behavior and cause.** The writer syncs a create-new sibling, rereads the destination and renames. A separate writer can still change an existing file between compare and replace. A stale PID-named sibling can block a later save.
- **Impact.** The final external edit can be lost in a small window or a preference can remain RAM-only. The in-process lock already serializes ordinary daemon callers.
- **Correction and verification.** State the single-writer guarantee and best-effort external detection. Use unique owned temporary names and retain conflict reporting. Inject edits before compare and after compare, and stale temp collisions. Require stronger coordination only if multi-writer support becomes a product requirement.

<a id="f18"></a>
### F18 · Local clients interpret HTTP framing and limits independently

**Medium · Source-confirmed · Transport** — CLI, setup, Pulse and MCP. [client:17–49](../../crates/suzu/src/http_client.rs#L17-L49) `request`, [main:1189–1208](../../crates/suzu/src/main.rs#L1189-L1208) [setup:1472–1522](../../crates/suzu/src/device/setup.rs#L1472-L1522) [pulse:637–716](../../crates/suzu/src/device/pulse.rs#L637-L716) `sse_reader_with_timeout`, [mcp:16–38](../../crates/suzu/src/ingest/mcp.rs#L16-L38).

- **Behavior and cause.** Blocking requests read to EOF without a byte ceiling and use per-I/O timeouts. CLI accepts status below 400 while delegation expects 2xx. Pulse skips status and headers, then parses raw lines without decoding HTTP chunk boundaries. Lines and accumulated events can grow without a fixed ceiling. MCP also reads unbounded lines.
- **Impact.** A slow peer can stretch a deadline. A legal chunk split within an SSE field could lose an event. A non-stream response can look like an ordinary disconnect. Existing header EOF/timeout handling already exits promptly.
- **Correction and verification.** Specify a bounded HTTP subset and separate stream and finite-body readers. Validate status, lengths and transfer framing before events. Add finite deadlines, inactivity semantics, MCP line limits and fixtures for every split, oversized input, trickle, 3xx, 4xx and clean reconnect.

<a id="f19"></a>
### F19 · Negotiated capabilities are assembled twice and simulation omits modern frames

**Medium · Source-confirmed · Protocol conformance** — manifest, serial, composer, validator and shared firmware. [protocol:102–184](../../crates/suzu/src/device/protocol.rs#L102-L184) `parse_hi`, [manifest:285–310](../../crates/suzu/src/device/manifest.rs#L285-L310) `resolve_capabilities`, [serial:119–131](../../crates/suzu/src/device/serial.rs#L119-L131) [sim:31–68](../../crates/suzu/src/composer/simulate.rs#L31-L68) [sim:111–147](../../crates/suzu/src/composer/simulate.rs#L111-L147) `simulate_board`, [protocol:199–252](../../crates/suzu/src/device/protocol.rs#L199-L252) [core:195–267](../../firmware/suzu_core/suzu_core.cpp#L195-L267).

- **Behavior and cause.** The resolver handles rate, line size, wants and faces. Serial patches five more fields covering entry, key and value budgets, counted snapshots and timed events. Simulation builds a limited greeting and exercises legacy frames. The [common firmware greeting](../../firmware/suzu_core/suzu_core.hpp#L26-L28) advertises both extensions on [ESP32](../../firmware/esp32-tdisplay/src/main.cpp#L391), [OLED](../../firmware/esp8266-oled/src/main.cpp#L114) and [matrix](../../firmware/rp2040-matrix/src/main.cpp#L67). Codec tests already check counted row fitting.
- **Impact.** A green simulation can miss a negotiation error, counted rollback or event lifetime mismatch on current boards.
- **Correction and verification.** Resolve one complete greeting and replay both profiles through production composition and encoding. Feed resulting streams to the native parser. Test dropped rows, interruption, 5×5 limits, multibyte truncation and remaining milliseconds.

<a id="f20"></a>
### F20 · Fallback activity interpretation varies by renderer

**Medium · Source-confirmed · Presentation semantics** — web, Pulse and shared firmware. [snap:184–256](../../crates/suzu/src/snapshot/mod.rs#L184-L256) `view_at` and `resolved_for_device`, [ui:371–385](../../crates/suzu/ui/app.js#L371-L385) `activeProgress`, [pulse:139–264](../../crates/suzu/src/device/pulse.rs#L139-L264) `PulseModel`, [core:720–785](../../firmware/suzu_core/suzu_core.cpp#L720-L785).

- **Behavior and cause.** Rich activity is projected centrally. Raw compatibility fields are interpreted separately. The browser and Pulse require label or ID. Pulse parses an unsigned integer percentage and gives the raw fallback 30 seconds. Firmware can use percentage-only or older named progress. Renderers also have different clocks and screen space.
- **Impact.** The same legacy producer can appear active on only some displays. Pixel layout and compact WAIT indications are legitimate differences.
- **Correction and verification.** Define semantic fixtures for legacy forms and local timeout behavior. Keep board layout local. Cover percentage alone, invalid number, missing label, waiting, quiet, scoped overrides, overlay expiry and reconnect.

<a id="f21"></a>
### F21 · A cached GPU failure can count as several attempts

**Medium · Source-confirmed · Acquisition policy** — Linux NVIDIA provider and sensor publication. [system:496–538](../../crates/suzu/src/sensor/system.rs#L496-L538) `run_probe`, [system:562–612](../../crates/suzu/src/sensor/system.rs#L562-L612) `capture`, [system:770–801](../../crates/suzu/src/sensor/system.rs#L770-L801).

- **Behavior and cause.** The NVIDIA cache stores an optional reading. Reusing cached absence advances the same consecutive-failure counter as a new failed probe. Source invalidation can depend on sampler frequency.
- **Impact.** Fast sampling can discard the source early and delay recovery. Immediate withdrawal of a missing published reading is still desirable.
- **Correction and verification.** Track fresh versus reused observations. Count failures per actual probe. With fake time vary sample rate across the cache interval and verify identical attempt thresholds, missing tool, timeout, device-change invalidation and recovery.

<a id="f22"></a>
### F22 · Worker failure is poorly observable through service success

**Medium · Source-confirmed · Supervision** — main, sensor, health and doctor. [main:730–777](../../crates/suzu/src/main.rs#L730-L777) [main:860–884](../../crates/suzu/src/main.rs#L860-L884) [main:1114–1154](../../crates/suzu/src/main.rs#L1114-L1154) [system:173–217](../../crates/suzu/src/sensor/system.rs#L173-L217) [doctor:98–163](../../crates/suzu/src/doctor.rs#L98-L163).

- **Behavior and cause.** The service discards task join results at normal shutdown. Unexpected worker completion is not supervised concurrently. Sensor publication errors can be silent. Health tests reachability, as P1 confirms.
- **Impact.** An operator can see a healthy endpoint with no advancing telemetry. The existing liveness contract remains useful.
- **Correction and verification.** Observe worker termination, last successful publication and cause of degradation. Keep liveness stable. Make normal signals and server errors converge on cleanup. Inject panic, full store, unavailable optional provider, listener failure and normal stop.

<a id="f23"></a>
### F23 · Release targets and verification coverage can drift

**Medium · Source-confirmed · Delivery and tests** — build tools, release workflow, npm and CI. [bundle:50–62](../../tools/build_release.py#L50-L62) [release:30–66](../../.github/workflows/release.yml#L30-L66) [publish:119–185](../../tools/publish.py#L119-L185) [npm:23–57](../../packaging/npm/bin/install.js#L23-L57) [npm:101–142](../../packaging/npm/bin/install.js#L101-L142) [ci:29–55](../../.github/workflows/ci.yml#L29-L55) [ci:76–117](../../.github/workflows/ci.yml#L76-L117).

- **Behavior and cause.** Targets recur in Python, YAML and JS. All-target npm staging is optional. An existing launcher binary bypasses download verification. The cited CI job runs launcher tests and basic pack validation, omitting the dashboard test and simulation. Board compilation and source-marker checks are separate.
- **Impact.** Adding an architecture or changing a board can leave an advertised but untested channel. Current test success does not establish release asset provenance.
- **Correction and verification.** Cross-check published sets and digest coverage at release, distinguish trusted cache policy from fresh downloads and gate dashboard plus simulated negotiation. Delete one fixture target, change a digest and supply an outdated cached file.

<a id="f24"></a>
### F24 · Dependency enforcement misses alternate import syntax

**Low · Source-confirmed · Boundary enforcement** — five Rust contexts. [arch:11–66](../../crates/suzu/tests/architecture.rs#L11-L66) `assert_no_forbidden_imports` and [module exports](../../crates/suzu/src/lib.rs).

- **Behavior and cause.** A line scan looks for a literal `crate::<name>`. A grouped `use crate::{sensor, ...}` or relative import can avoid that substring. This is a guard limitation. No actual forbidden edge was established.
- **Impact.** An apparently green test can miss newly introduced coupling.
- **Correction and verification.** Restrict visibility where practical and test the guard against grouped, multiline, alias and relative imports, plus harmless text. Keep the explicit edge list. Avoid adding a parser dependency for this alone.

<a id="f25"></a>
### F25 · An attachment notification duplicates current inventory

**Low · Source-confirmed · Redundant surface** — manager and serial tests. [devices:190–247](../../crates/suzu/src/device/mod.rs#L190-L247) `subscribe_attached`, [devices:320–339](../../crates/suzu/src/device/mod.rs#L320-L339) [devices:394–399](../../crates/suzu/src/device/mod.rs#L394-L399) [serial:910](../../crates/suzu/src/device/serial.rs#L910) [serial:1015](../../crates/suzu/src/device/serial.rs#L1015) [compose:22–67](../../crates/suzu/src/composer/mod.rs#L22-L67).

- **Behavior and cause.** The two in-tree subscribers are tests. Production composer reconciles inventory and current channels. Registration also publishes a separate attachment broadcast.
- **Impact.** Two observation protocols and race assumptions have to be maintained. External Rust callers have not been ruled out.
- **Correction and verification.** Move tests to current-channel observation if they require state only. Check public API commitments before narrowing or deleting the signal. Prove same-ID replacement, rapid detach and late subscription still work.

<a id="parity"></a>
## 4. Behavioral parity matrices

Read cells by guarantee, with the implementation named in the heading. **S** shared implementation · **E** independently equivalent for this guarantee · **I** intentional difference · **D** inconsistent with a common guarantee · **P** partial · **M** missing · **U** unsupported or outside that path · **?** unverified. D marks the assessment of a discrepancy, regardless of author intent. E describes a local rule and does not imply identical native behavior.

### Command and persistence surfaces · F01–02, F09–11, F16–18

| Guarantee | CLI verb | stdin / MCP command | HTTP cmd | run wrapper / JSON | device patch | button | Intended owner |
|---|---|---|---|---|---|---|---|
| Framing | D injectable line | I explicit batch | S batch | I owner JSON | I patch | I wire report | ingress codec |
| Origin before decoding | P shared endpoint | P shared endpoint | D string first | S guard first | S guard first | U | POST group |
| Semantic validation | S store | S store | S store | S owner rules | S scoped commit | S scoped commit | snapshot |
| Identity / support | I local | I local | I local | I ID + owner | P staged | S generation | snapshot or device |
| Mutation boundary | P one intended | S per line | S per line | S per report | S patch | I last report | store |
| Durability | U RAM | U RAM | U RAM | U RAM | S save result | S save, P delivery | config |
| Cancel / recovery | I caller exits | I partial effects | I partial effects | I heartbeat, TTL | P save retry by caller | M lag recovery | producer and config |
| Error evidence | P text | P HTTP/RPC | S per line | I conflict/child | S applied/saved | P log | edge adapters |

Startup is a separate writer. It receives syntax validation but bypasses live capacity and expiry admission. The answer to the badge TTL question belongs in config and snapshot. The legacy hold and cooldown fields are explicitly retained for file compatibility, so their presence alone does not justify reintroducing alert timers. [config:15–30](../../crates/suzu/src/config.rs#L15-L30) [snap:14–20](../../crates/suzu/src/snapshot/mod.rs#L14-L20)

### Sessions and presentation · F09, F11, F18–20, F25

| Guarantee | Legacy serial | Negotiated serial | Browser | Pulse direct / SSH | Simulation | Intended owner |
|---|---|---|---|---|---|---|
| Capabilities | S defaults | P split overrides | I full view | I full view | P subset | device resolver |
| Selection and limits | S composer | S composer | I full state | I full state | S projection | composer |
| Full replacement | I uncounted | S counted if offered | I JSON | I JSON | P legacy | protocol + core |
| Timed event | I legacy fallback | S remaining time | P server refresh | I local clock | P legacy | snapshot and consumer |
| Activity fallback | E core | E core | D label gate | P own parsing | P synthetic | compatibility fixtures |
| Transport resources | S bounded queues | S bounded queues | S SSE, native parser | S SSE, D raw reader | U | device / ingest |
| Disconnect cleanup | S generation | S generation | S detach | S detach, I SSH child | U | session owner |
| Recovery / repair | S full repair | S full repair | E reconnect | E reconnect | P deltas | consumer |
| Physical rendering evidence | ? | ? | U | U | U | board-specific acceptance |

### Update invocations · F03–06, F12–13

| Guarantee | Daemon automatic | Verified web / delegated | Legacy POST | Direct ESP | Explicit UF2 | Intended owner |
|---|---|---|---|---|---|---|
| Permission | S effective mode | S Origin and mode | S Origin and mode | I local OS | I mount access | entry and update policy |
| Capability | D late UF2 gate | S selected / candidate | S selected / candidate | P separate branch | I volume | device |
| Preview bound to execution | I internal intent | S token + approvals | I plan optional | P branch-dependent | P path + image | device plan |
| Changed identity | S recheck | S recheck | S recheck | P probe-dependent | I rescan | session / method |
| Exclusive ownership | S permit + lease | S permit + lease | S permit + lease | P OS only | P local volume | executing authority |
| Image validation | S method | S method | S method | S ESP | S UF2 | method |
| Cancellation / cleanup | S worker | S worker | S worker | I process lifetime | I process / eject | owner until safe stop |
| Repeat behavior | I once per version | I explicit | I explicit | I explicit | I explicit | admission |
| Outcome | P RAM history | P history + text | P history + text | P transfer | P uncertainty | update record |
| Boot verification | P greeting | P greeting | P greeting | M shared observer | P identity may be unknown | device |

The original flash route remains a compatibility surface. [api:507–556](../../crates/suzu/src/ingest/http_api.rs#L507-L556) dispatches verified behavior by URI suffix. The current dashboard checks for replacement before sending the exact plan, covered by [its test](../../tests/dashboard_flash.test.cjs). Verified selection is additional stale-target protection. Neither a plan nor a USB vendor/product match proves unit identity.

### Installation and service lifetime · F06–08, F14–15

| Guarantee | systemd Rust | OpenRC Rust | runit Rust | FreeBSD rc.d | Windows SCM | macOS agent | Linux shell | Intended owner |
|---|---|---|---|---|---|---|---|---|
| Plan / dry run | P text | P text | P text | P text | P text | P text | M common plan | install |
| Files-only excludes stop | S | S | S | D | P flag order | I no-op | D | service action |
| First config provenance | S Linux | S Linux | S Linux | ? | P copy | I user path | P distinct path | install and config |
| Permissions | I group / udev | I group / udev | I groups | I dialer | I elevation | I user | I sudo | native preflight |
| Active evidence | S query | E status | P link or up | P start | D pending possible | P launchctl | P commands | verifier |
| HTTP readiness | M | M | M | M | M | M | M | common observer if requested |
| Drain before replacement | P timeout | ? | ? | ? | ? | ? | P timeout | stop contract |
| Removal / leftovers | P ignored errors | P ignored errors | P ignored errors | P ignored errors | P native | P unload | P quiet | install |

On Windows explicit service flags take precedence over `--no-service` in [windows:164–177](../../crates/suzu/src/install/windows.rs#L164-L177). On macOS `--no-service` deliberately leaves nothing to do in [mac:85–106](../../crates/suzu/src/install/macos.rs#L85-L106). The [Guix service](../../packaging/linux/suzu.scm.in) is declarative. Windows [PowerShell](../../packaging/windows/install.ps1) can register a login task. They need equivalent effective settings and honest diagnostics while retaining their distinct lifecycle owners.

### Sensor and distribution boundaries · F01, F08, F21–23

| Guarantee | sysinfo CPU / RAM / disk | Linux sysfs | NVIDIA child | Windows PDH | Other GPU targets | Intended owner |
|---|---|---|---|---|---|---|
| Selection | I mount policy | S Linux detect | S Linux detect | I counters | U | sensor |
| Acquisition | I snapshot | I files | I deadline | I query | U | native mechanism |
| Missing reading | I source rules | S withdrawal | S withdrawal | S withdrawal | U | sampler |
| Failure / recovery | I refresh | S reprobe | D cached misses | ? native recovery | U | source-specific retry |
| Publish and saturation | P ignored result | P same | P same | P same | U | sampler + store |
| Cleanup | I owned state | I file close | I kill / wait | ? native runtime | U | acquiring adapter |

| Guarantee | Release workflow | Local tools | npm | Linux shell | Windows script | Guix | Intended owner |
|---|---|---|---|---|---|---|---|
| Target selection | P matrix | P list | P mapping | I supported subset | I Windows | I packaged target | release inventory |
| Digest evidence | S generated sums | S checked list | P pin or sums, cache | D optional | E required download check | I recipe hash | publisher / installer |
| Missing dependency | I job failure | I tool failure | I install failure | D verifier skipped | ? native | I build inputs | channel |
| Activation | U | U packaging | I binary launch | P init | I login task | I Shepherd | OS owner |
| Upgrade verification | U | P artifact checks | P cache | P service | P service | ? deployment | install and release tests |

<a id="duplication"></a>
## 5. Duplication and consolidation opportunities

### Where duplication costs maintenance

| Repeated decision or mechanism | Diagnosis | Consolidation boundary and deletion |
|---|---|---|
| Seven POSTs served by five handler bodies, plus suffix inspection | Guards depend on registration and extraction order. Aliases are intentional. | One method-scoped gate, two explicit flash admission modes, remove handler guards and URI sniffing. |
| Config seeds, interactive writes, sensor batch and computed keys | Common constraints have different bypasses. | Store builds a checked seed projection and owns reservation. Remove unchecked insertion and duplicate silent filtering. |
| Board facts in build, strict validator, overlay parser, live greeting and simulator | Different source grammars are necessary. Effective limits and validated target identity should converge. | One validated static spec, one greeting merger. Remove five post-resolution assignments and simulated independent defaults. |
| ESP board names in layout checks and per-board tooling | Exact offsets and bundled segments are safety rules. IDs currently select them inside a generic method. | Keep a closed, trusted layout table in the ESP adapter, referenced by validated pack identity. Avoid accepting arbitrary layout constraints from an untrusted manifest. [image:98–117](../../crates/suzu/src/device/flash/esp_image.rs#L98-L117) [fwbuild:112–135](../../tools/build_firmware.py#L112-L135) |
| Setup branches, preview, daemon intent, web confirmation | Repeated method selection and result formatting obscure authority. | Reuse `Intent`, `Approval`, `FlashPlan`, `PortLease`. Remove direct fallback on a lossy probe and parallel approval construction where a verified daemon plan is authoritative. |
| ESP `flash_port` and `flash_port_resolved` | Shared sync, rate switch, reset and wait surround different verification entry points. | Extract one private session finalization path after proving identical failure ordering. Keep the actual fingerprint checks. [esp:748–816](../../crates/suzu/src/device/flash/esp_slip.rs#L748-L816) |
| OS installers, service templates and scripts | Four Rust modules each own most of a workflow. Three copies of one stop timeout illustrate drift. | One action plan. Retain native commands, existing [template parity tests](../../crates/suzu/src/install/linux.rs#L926-L946), minimal bootstraps and declarative packaging. |
| SSE state, legacy progress and badges in three runtimes | Language and display constraints require independent renderers. | Share semantic examples and clocks as test data. Keep syntax parsers, drawing and accessibility local. |
| Install reports, HTTP errors, CLI text, dashboard state | Strings often carry outcomes that callers need to reason about. | Typed internal observations plus edge formatting. Remove text interpretation only when equivalent machine data exists. |
| Watch inventory plus attachment broadcast | Extra notification appears useful only to test callers. | Verify external use, then retire it if state observation suffices. No general event bus. |

### Version-control evidence

Counts use `git diff-tree --no-commit-id --name-only -r REV -- crates tools firmware tests packaging .github devices`. They count paths including binaries and tests. They measure change surface, not effort or causality.

| Revision | Paths | Architectural evidence |
|---|---:|---|
| [9ce2c51](https://github.com/sylin-org/suzu/commit/9ce2c51) | 28 | Badges crossed eight Rust source files, UI, packs, common core and faces. Cross-language rendering was intrinsic. Repeating command policy was avoidable. |
| [eef03b0](https://github.com/sylin-org/suzu/commit/eef03b0) | 14 | Removing per-command TTL and reserving the derived key revisited MCP, command parser, CLI and snapshot. The same commit also changed firmware and publishing, so 14 is not a count of TTL implementations. |
| [82ee286](https://github.com/sylin-org/suzu/commit/82ee286) | 2 | Device-event and GPU recovery changes stayed in sensor/system and the dependency manifest. This is evidence for keeping source details local. |
| [31efb2f](https://github.com/sylin-org/suzu/commit/31efb2f) | 6 | The installer split separated OS files. F07 and F14 show why source separation alone cannot guarantee behavioral reuse. |
| [12b07a9](https://github.com/sylin-org/suzu/commit/12b07a9) | 38 | Broad candidate release introduced or changed update, protocol, UI and firmware work together. Its update tests now exercise queued replacement, panic and cancellation in one owner. |
| [6a443c5](https://github.com/sylin-org/suzu/commit/6a443c5) | 2 | The Guix recipe and test corrected a channel-specific default without changing Rust. Effective service policy needs verification at every packaging boundary. |

The sequence [bc7d4a7](https://github.com/sylin-org/suzu/commit/bc7d4a7), [5fd883f](https://github.com/sylin-org/suzu/commit/5fd883f) and [f512116](https://github.com/sylin-org/suzu/commit/f512116) records SLIP noise, delimiter/retry and ESP8266 register corrections. These changes justify specialization inside the ROM adapter. They provide no reason to generalize SLIP behavior to UF2.

### Four change exercises

Counts below are lower-bound impact estimates from inspected references. They exclude documentation and new files unless specified.

1. **A · Add a fourth board using an existing ESP layout.** A local overlay can need **zero** host edits. An official build adds a pack and board code and touches at least three existing integration files, `platformio.ini`, the firmware builder and CI board matrix. A distinct layout also reaches image validation. Discovery, composer, leases, approval and core tests can be inherited. Current simulation could miss capability differences. With validated pack discovery, the unique work becomes native rendering, truthful greeting, packaging and a layout fixture. A genuinely new flash method still requires a trusted adapter.
2. **B · Change rejection precedence for all mutations.** Today five handler bodies serve seven POST paths. A fix in one extractor can leave another unchanged, as P5 showed. Existing valid-body tests cannot detect it. One method group and a route corpus turn an eighth mutation into a registration and one test vector. GET preview remains available.
3. **C · Make upgrades safe during long transfers.** At least three Linux definitions, the daemon drain and installer stop path must agree. Fixing only `drain_updates` leaves external termination intact. Current lease tests remain useful but cannot exercise an OS deadline. One budget specification, three rendered assertions and per-manager stop fixtures close that gap.
4. **D · Remove FreeBSD distribution.** At least five tracked surfaces include the release matrix, build target list, publishing inventory, npm mapping and launcher test. Removing native installation too reaches `install/mod.rs` and `install/freebsd.rs`. Packaging removal need not disable source builds. Under a checked release inventory the first change is a target deletion with intentional consumer differences enumerated. Native code removal remains a separate support decision.

<a id="target"></a>
## 6. Proposed target architecture

### Make decisions once at the right scope

```text
CLI, MCP, UI, service control                         native package bootstrap
        │                                                     │
        ├─► ingest (Origin gate, wire parsing, reply)          └─► install (resolved actions)
        │       ├─► snapshot (admission, time, view)               └─► native files / manager
        │       └─► device (target, verified plan, outcome)
        ├─► setup ─► device (same planning rules, explicit execution owner)
        └─► main (bind, lifecycle, config coordination, health observations)
                      │
sensor ─► snapshot ◄─ composer ─► device ─► serial, ROM, UF2
config ─► snapshot                └─► virtual presence / Pulse HTTP client
```

Arrows show use. The existing [five-context rules](../../crates/suzu/tests/architecture.rs) remain in force. These are local functions and private types in the named modules. No shared application framework sits above all operations. Main assembles OS dependencies and bridges button reports. Device accepts facts about update permission through its own types. It remains independent of config, ingest, sensor, snapshot and composer.

| Decision | Authoritative owner | Provided by implementor | Consumers inherit |
|---|---|---|---|
| One command versus batch | CLI construction, ingest grammar | validated line or explicit collection | predictable mutation count |
| Origin, route and response | ingest | headers, method and body bytes | denial order and legacy formatting |
| Key admission, owner precedence, time and limits | snapshot | checked input, source class and clock | same invariants at boot and runtime |
| File patch, save evidence | config | current bytes, filesystem result | no conflation of RAM and disk |
| Freshness and optional source loss | sensor | fresh, cached, missing or failed sample | withdrawal and observability |
| Supported display operations | device manifest and greeting resolver | validated pack and parsed peer claims | complete capabilities for composer, inventory and simulation |
| Projection, eviction and repair | composer | snapshot plus capabilities | one per-channel scheduling rule |
| Selection, approval, lease and evidence | device update | ROM fingerprint, volume facts, transfer observation | common authorization, verification and history |
| Termination and service evidence | main for worker lifetime, install for OS operations | signals, process states, commands and queries | safe drain and precise outcomes |
| Release coverage | build/publish checks | actual artifacts and explicit channel subsets | version, target and digest parity |

### A. Admission without a new framework

Current flow, simplified from [main:555–556](../../crates/suzu/src/main.rs#L555-L556) [api:270–290](../../crates/suzu/src/ingest/http_api.rs#L270-L290) [snap:445–477](../../crates/suzu/src/snapshot/mod.rs#L445-L477) and [snap:520–556](../../crates/suzu/src/snapshot/mod.rs#L520-L556).

```text
set(args) -> interpolate line -> append LF -> server splits lines
config.validate -> SnapshotStore::new -> direct map insertion
sensor       -> apply_at -> ignore error
```

Proposed flow in Rust-like pseudocode. Names describe responsibilities, without prescribing a public API.

```rust
send_one(SingleLine::from_verb_and_args(verb, args)?)   // CR/LF rejected
send_batch(explicit_lines)                            // preserve partial effects
post_group.before_extract(check_origin).route(commands, run, preferences, flash)

let seeds = SeedSet::checked(host_name, keys, limits, seed_lifetime)?;
let store = SnapshotStore::from_checked(seeds, ttl, overlay_duration);
let change = store.apply_at(source, patch, now)?;
record_publication(change);
```

The store counts unique final entries and computes reserved headroom for absent required system keys. Already present system keys count once. The total stays within 512 stored keys and 64/256 byte key/value limits. Derived activity and badge projections are distinct from stored entries. Retain 32 activities, eight badges and the 50-event ring. Reject over-capacity before boot or mutation with a useful count. Define how old full configs migrate before enforcement. Do not evict preferences silently. Preserve immutable watch updates, deterministic `*_at` clocks and per-line batch results.

For preferences, expose `Rejected(reason)`, `AppliedRamOnly(reason)` and `Saved` internally, keeping the current public booleans. A no-path case must be distinguishable from a failed write. Capability evidence is a separate field in internal diagnostics. Report each skipped button or retained coalesced key. A generation change invalidates pending values. Acquire the config lock before checking generation, recheck at application, and avoid holding a manager lock across disk I/O.

### B. Resolve a peer once

```text
Today     BoardSpec defaults -> partial resolve_capabilities -> five serial assignments
          simulation -> defaults -> synthetic legacy greeting -> legacy frames

Proposed  checked pack or conservative unknown defaults + parsed HiMessage
                 └─► resolve_peer -> Capabilities -> composer -> encode_frame
                         ▲                            └─► captured native transcript
                   live or fixture
```

Keep a permissive reader for legacy greetings. Reject invalid static update targets. A safe unknown display can receive conservative monitoring while remaining ineligible for an automatic write. Preserve absence of a capability, explicit false and malformed claims where that changes fallback. Keep the existing public `Capabilities` shape until migration needs more. Supply a private constructor that handles all nine dimensions together. Count accepted rows after byte fitting. Preserve small-display filtering and ten-second repair. Firmware keeps fixed buffers, local timing and board-specific graphics.

### C. Separate authority from method and observed result

Today's `run_for_port`, `confirm_and_flash` and `run_uf2_board_setup` branch on flags, method and available inventory. `DeviceManager::flash_checked` independently captures the target and enforces most daemon guarantees. Strengthen that existing plan boundary. Device owns the following distinctions locally.

```rust
enum Support<T> {
    Supported(T),
    Unsupported(Reason),     // method or operation absent
    Unavailable(Reason),     // could be supported, prerequisite missing
    Denied(Reason),          // ignored, disabled, or forbidden by policy
    Degraded(T, Reason),     // explicitly safe subset
}
enum Authority { Daemon(InventoryEpoch), Direct(ExclusiveTarget) }
enum Transfer { Written, Uncertain(Reason) }
enum Boot { Awaiting(Deadline), Confirmed, WindowElapsed, Unobservable }
enum Failure { Invalid, Unsupported, Unavailable, Denied, Changed,
               Busy, TimedOut, Interrupted, Io, VerificationFailed }
```

An ambiguous ownership probe is unavailable. An ignored port is denied. A matrix supports manual UF2 while automated association is unsupported. A missing automount is unavailable. A legacy greeting may permit degraded display service. Degraded evidence never authorizes a more permissive write. Keep method-specific error details as causes. Avoid a project-wide error enum. API mappings preserve existing statuses, newline-terminated text and JSON. Internally include stage and whether side effects may have started. Timeouts after a write cannot be mapped to safe preflight failure.

```rust
// Shared device rules, two ownership environments.
let evidence = inspect_owner_and_target(request)?;
let owner = choose_authority(evidence, request.overrides)?;
let preview = owner.plan(request)?;       // existing FlashPlan projection
show_if_requested(&preview);
owner.execute(request, preview)           // no second choice of authority
```

```text
Daemon execution
  capture Intent → compare token and approval → wait for admission
  → recheck current policy, epoch, USB, session and uniqueness
  → validate and pin approved bytes → reserve port and recheck → handoff
  → method verifies final identity against allowed choices → transfer
  → publish transfer evidence → release lease and permit → observe boot if possible

Direct execution
  resolve absence and local selection → validate bytes → acquire exclusivity
  → recheck owner and target → same method checks and transfer rules
  → close/reset or account for eject → report available evidence
```

The public preview contains candidate hashes, never a live port handle. A preview is revocable. The caller cannot authorize arbitrary bytes. An override that the daemon cannot resolve must stop with a diagnostic if that daemon owns the target. Legacy POST creates a fresh internal plan. A verified POST requires the supplied one. A single typed mode at route registration replaces path inspection.

Acquisition order must respect the existing passive port and worker handoff. A probe that actively enters ROM is itself a consequential operation and requires ownership first. Direct access has no daemon epoch. Use fresh local evidence and OS exclusivity and refuse operations where the required isolation cannot be established. No global process lock is assumed. The default remains automatic on eligible confirmed ESPs and manual on ambiguous UF2. The current claim-once bound prevents retry loops.

```text
eligible → queued → admitted → prepared → owned → identity verified → writing
   └─ rejected / changed / cancelled before write                   │
              ┌────────────────────────────────────────────────────┘
              ├─ known failure with stage
              ├─ uncertain, retain evidence
              └─ written, retain evidence
                        └─ awaiting → confirmed or elapsed
                           unobservable if identity insufficient
```

Once handoff is claimed, ownership follows the blocking worker until safe finalization. Dropping a request cancels only its wait. Never retry an uncertain erase or final copy automatically. Only a unique matching greeting may confirm. Allow port migration. Preserve the bounded record and degrade to unknown across daemon restart. No persistent update journal is warranted.

### D. Factor service intent from OS mechanisms

```text
Today     InstallOptions -> cfg(OS) -> four planners/prompters/executors -> text

Proposed  options -> validated intent + native facts -> ordered InstallPlan
                                                      ├─► dry-run description
                                                      └─► apply -> observe -> InstallReport
```

```rust
enum ServiceAction { LeaveAlone, Register, StartAndVerify, Remove }
enum Observed { Absent, Registered, Pending, Active, Ready, Stopped, Unknown }
let facts = native.inspect(&intent)?;
let plan = resolve_install(&intent, facts)?;
if preview { return describe(plan) }
for step in plan.steps() {
    native.recheck(step.prerequisites())?;
    let observation = native.perform_and_observe(step)?;
    report.require(step.expected(), observation)?;
}
```

Use direct functions and the existing compile-time module choice. A narrow test seam around commands, file operations and observations suffices. Validate contradictory flags before elevation. An elevated child recomputes the same plan from validated inputs and fresh facts. If account, executable, config source, active owners or service type changed, require a fresh plan. A dry run labels checks that need privilege. It cannot promise a future successful start.

Compute a files-only plan with no stop, disable or registration actions. Probe busy files before replacement. A managed upgrade checks config migration and drain readiness before stopping, then verifies stop, replaces owned files, configures native integration, starts and observes. A failure report lists completed work and remaining recovery steps. Restore only a known prior state where safe. Removal checks shared use and treats absent owned resources as idempotent success. Preserve user data. Setup remains distinct from host installation.

### E. Lifetime and resource ledger

| Resource | Sole owner while active | Termination and evidence |
|---|---|---|
| Listener, worker set, shutdown signal | main | Refuse new updates, stop producers, bound client drain, wait for owned work, inspect joins on normal and error exits. |
| CLI child and heartbeat | wrapper | Child exit determines result. Close heartbeat, join, send permitted terminal report. TTL handles a killed producer. |
| SSE subscription, forwarding child, terminal | API stream guard, Pulse runner respectively | Disconnect drops virtual ID. Bound parsing, close child, restore terminal even on error. |
| Display queue, serial I/O, worker generation | manager and current serial worker | Drop stale session by generation. Cancel and join bridge before exclusive transfer. Keep passive-open line ordering. |
| File patch and temp sibling | config writer | Sync, compare, atomically publish, clean only owned temp. Return both apply and save facts. |
| Probe process and cached sample | sensor provider | Deadline, kill and reap. Cache reuse supplies age and no additional attempt. |
| Approved bytes, boot request, lease, permit | update worker | Revocable before claim. After claim finish or record uncertainty, release exactly once even on unwind. |
| Service files, process and registration | installer until handoff, OS manager thereafter | Inspect actual state on retry. Preserve shared assets and prior config. |
| Release staging and cache | packaging command or installer | Verify declared targets and digests before publication. Replace only owned output and clean failed temporary writes. |

<a id="decisions"></a>
## 7. Architectural decisions and alternatives

| Decision and evidence | Alternative evaluated | Added cost and residual trade-off | Complexity removed or contained |
|---|---|---|---|
| Enforce store construction and framing separately (F01–02, F09) | Sanitize every client or reserve space by silently evicting keys | A checked seed path and migration diagnostic. Capacity policy needs a decision. | No hidden partial rewrite of producer input or invalid initial map. |
| Gate POST at registration (F10) | Continue calling the helper in every handler | Method grouping must preserve mixed GET/POST and error compatibility. | One denial order, independent of extractor or future aliases. |
| Resolve static packs, negotiated peers and approval in device (F03–04, F11–12, F19) | One permissive parser everywhere, or introduce a runtime plugin schema | Two intentional grammars and a pack binding check. Old local overlays may need repair. | Removes ad hoc override mutation and unsafe inference from names. No new runtime dependency. |
| Reuse daemon planning and isolate direct execution (F05, F13) | Always require a running daemon, or leave all setup paths autonomous | Freshness checks and explicit unknown ownership. May decline a previously attempted operation. | Keeps offline setup and eliminates silent authority changes. |
| Separate transfer from confirmation (F06, F13) | Block the operation awaiting reboot or persist a job database | A small observation state and timer. Restart still loses history. | Removes ambiguous booleans, unnecessary write retries and connection lifetime coupling. |
| Shared install actions with native observation (F07, F14–15) | One universal service-manager trait or four independent scripts | Static plan and fixtures. Manager evidence varies. Cross-OS rollback cannot be universal. | One exclusion, config and verification policy. Admin, PATH, rc.d and LaunchAgent mechanics stay local. |
| Bounded finite and streaming clients (F18) | Merge into one blocking parser or add an HTTP dependency | Explicit supported framing, byte limits and protocol tests. Reassess if general HTTP is ever needed. | Preserves sync CLI and async Pulse while sharing status and framing rules. |
| Latest pending preferences, explicit save facts (F16–17) | Unbounded event queue or synchronous I/O in serial | Bounded coalescing loses intermediate button history by design. External editors still race. | Keeps serial latency independent of disk throughput and bounds memory. |
| Source freshness and supervision (F21–22) | Introduce a universal provider trait and a supervisor service | A few sample facts and monitored worker handles. Needs a policy for terminal failures. | Distinguishes absent optional features from lost workers without new processes. |
| Cross-language fixtures and release parity checks (F08, F19–20, F23) | Generate all parsers and release workflows from a new schema | Shared vectors and a release inventory comparison. Some channel mapping remains manual. | Removes repeated product decisions while keeping fixed firmware storage and independent package formats. |
| Tighten local guards and retire unused notification if safe (F24–25) | Split five crates immediately or retain both observation protocols indefinitely | Visibility checks and import fixtures cannot prove every macro expansion. External users need checking. | Preserves small build graph and reduces redundant observation state. |

<a id="tests"></a>
## 8. Testing and enforcement strategy

### What already carries weight

- [Architecture guard](../../crates/suzu/tests/architecture.rs) names the five contexts. [Compatibility tests](../../crates/suzu/tests/compatibility.rs) exercise older peers, reconnect, TOML migration and a loopback lifecycle. [HTTP tests](../../crates/suzu/src/ingest/http_api.rs#L764-L1165) cover stalled subscribers, full-ring sequence changes, policies, stale previews and Origin. [Ingest tests](../../crates/suzu/src/ingest/mod.rs#L173-L246) deliberately allow valid lines after an error.
- [Serial duplex tests](../../crates/suzu/src/device/serial.rs#L826-L1192) check noise bounds, silence before greeting, overrides, cancellation, replacement and automatic eligibility. [Update tests](../../crates/suzu/src/device/update.rs#L658-L978) inject queued replacement, stale bytes, panic, revoked boot, client cancellation and drain failure. [Pulse tests](../../crates/suzu/src/device/pulse.rs#L1298-L1373) cover header EOF/stall and tunnel recovery.
- [Simulation tests](../../crates/suzu/src/composer/simulate.rs#L212-L299), [native C++ tests](../../firmware/suzu_core/test_suzu_core.cpp) and [transcripts](../../tests/transcripts) each protect part of the wire boundary. [Linux installer tests](../../crates/suzu/src/install/linux.rs#L821-L947) already check activation failure and template equivalence. [Node launcher](../../packaging/npm/test/launcher.test.js), [Guix](../../tests/test_guix_packaging.py) and [dashboard](../../tests/dashboard_flash.test.cjs) tests provide reusable release fixtures.

### One suite per guarantee

Use existing Rust test utilities, temporary directories, paused input streams, injected `Instant` values, table-driven permutations, native C++ and built-in Node/Python runners. No new test dependency is required. Each fixture advertises which observations it can supply. An unsupported feature runs a negative test that proves zero side effects.

| Contract executed once per case | Implementations and fixtures | Required observations |
|---|---|---|
| State admission and time | Config startup, cmd, run, sensor, scoped patch, button | Exact capacity transitions, value bytes, TTL boundaries, owner replacement and tombstones, priority and quiet restoration. Rejected patch changes no keys. |
| Request admission | All POST patterns and aliases via router, CLI argv, stdio, RPC notifications | Origin rejection precedes body work, GET unaffected, one verb stays one, explicit batch preserves per-line results and invalid notifications have no side effects. |
| Negotiation and projection | Each pack × legacy/current/unknown peer × budget, UI and Pulse semantic cases | First frame complete, every line including LF fits, UTF-8 valid, row count exact, deletion frees space, interruption preserves prior state, repair converges. |
| Update authority | Auto, verified, compatibility POST and direct requests with fake inventory, ROM and volumes | Ambiguity, disabled serial, stale versions, denied access, wrong digest or fingerprint reach no writer. Recheck immediately before handoff. |
| Update lifecycle | Failure or cancellation before and after each transition, including panic and ejection | At most one owner, release once, no late revoked boot, no retry on uncertainty, status and history before rediscovery, expiry without false confirmation. |
| Acquisition | sysfs fixture, optional child, fake PDH, disk list and clock | Missing tools, denied file, empty output, noisy child, timeout and stale cache. Exactly one failure per attempted acquisition. |
| Transport and teardown | Fragmented loopback bytes, SSE flood, disconnected receiver, tunnel exit, worker panic | Finite byte and time bounds, no unbounded line, signal cancels blocked tasks, detach once, old session cannot affect new. |
| Install actions | Fake files and command log for every manager and script | Preview equals applied actions under unchanged facts. No mutation on dry run. Permission denial, missing tool, idle/active upgrade, failed migration, timeout, shared removal and second run yield precise outcomes. |
| Distribution | Staged synthetic binaries, release target sets, package templates and digest files | Every declared channel resolves matching asset, default and opt-out retained, no extraction after integrity failure, missing platforms explicitly unsupported. |

```text
for each entry permitted by an operation:
    for each supported fixture and injected failure stage:
        capture effects from inspect, prepare, acquire, execute, verify, release
        assert order, absence of forbidden effects and final ownership
        compare the structured result and the public compatibility projection
repeat with each unsupported capability and require an explicit reason
```

### Enforcement boundaries

1. **At compile time** make unchecked plan fields private, restrict constructors and expose only the checked executor to generic callers. Keep the raw ROM and UF2 operations private to the narrowest feasible module. Make method and action matches exhaustive. Declare an explicit compatibility exception for legacy input at the decoder.
2. **At source review and CI** retain the import-edge test, add negative syntax fixtures and require the relevant route, pack, manager or release case for new registrations. Run existing locked Rust tests, formatting and warning-free lint where configured, then simulation, native transcripts, dashboard and packaging checks. Verify the generated host stream through C++ in the same job. Exercise legacy and negotiated modes independently.
3. **At integration** separate manager-specific tests on disposable Windows SCM, Linux systemd/OpenRC/runit, FreeBSD rc.d, Guix Shepherd and macOS launchd from ordinary unit tests. Use a simulated process and private files. Verify privilege transitions, stop timeout, reboot persistence and correct executable identity. Cross-compilation does not prove manager behavior.
4. **Hardware boundary** normal tests must never enumerate, open or write physical serial ports. Use in-memory duplex streams, a fake fingerprint source, dummy mount trees and firmware transcripts. A real screen, line-control timing, physical BOOTSEL eject and throughput remain separate operational evidence. Avoid inferring them from simulations.

<a id="roadmap"></a>
## 9. Prioritized migration roadmap

Each package can land behind existing interfaces. The last column is the exit test. Completion also requires removing the superseded branch or documenting a named compatibility exception, preserving the five-context guard, passing the affected regression suite and updating the corresponding contract documentation. Complexity is relative to this codebase. S is a local change, M coordinates a few modules, L crosses execution or OS boundaries.

### Immediate correctness and containment

| Package, dependencies and scope | Ownership, reuse and removal | Benefit, cost and compatibility risk | Required tests and exit evidence |
|---|---|---|---|
| **W01** · F01, F09, F22 · independent · snapshot, config, sensor | Checked seed admission and visible sample result. Reuse normalization and `apply_at`. Remove silent invalid admission. | M. Restores telemetry. Full legacy files need actionable diagnostics. Keep identity policy separate until decided. | P1 plus capacity, reserved overlap, GPU return and replacement. Every accepted seed set has room for required samples. A conflicting policy fails before serve. |
| **W02** · F02, F10 · independent · main and ingest | SingleLine and method gate using existing grammar and Origin function. Delete repeated checks after router tests pass. | S. Blocks unintended commands. Preserve explicit batches and GET routes. | P2/P5, CR and LF per field, seven route pairs. No mutation on denial or rejected single command. |
| **W03** · F03–04 · independent · manifest, validate, build, loader | Checked static spec and board-qualified binding. Reuse TOML in host validation. Build can enumerate directory-qualified candidate files without a second TOML dependency. Delete filename map and field scanner once equivalent. | M. Prevents invalid override and file alias. Keep flat and multi-board overlays, report invalid old ones. | P3, quoting, duplicate basename, missing bytes, override order. All shipped IDs resolve exact expected bytes and invalid shadows cannot trigger writes. |
| **W04** · F05, F12 · independent of W03 for containment · setup, serial, update | Explicit owner probe and automatic eligibility before claim. Reuse session recheck. Remove lossy fallback and ineligible scheduling. | M. Avoids ambiguous access. Sluggish services may now require retry. Preserve confirmed ESP defaults. | Simulate service refusal, malformed inventory, timeout, manual matrix, override and replacement. Ambiguous owner and automatic UF2 yield zero opens and claims. |
| **W05** · F06–08 · independent · service definitions, Linux shell, native installers | Guard stop with service intent, require download digest, reconcile supervisor stop allowance and verified stop. Reuse template tests. Remove optional downloaded-file check and unconditional stop. | M. Prevents outage and truncation. Missing verifier blocks online bootstrap. Longer clean stops require operator documentation. | Missing verifier, files-only active service, delayed worker, failed stop. No privileged work after digest failure, no stop for excluded service, all stop definitions honor tested bound. |

### Foundations and high-value consolidation

| Package, dependencies and scope | Ownership, reuse and removal | Benefit, cost and compatibility risk | Required tests and exit evidence |
|---|---|---|---|
| **W06** · F03, F11, F19–20 · after W03 · device, composer, firmware tests, clients | Resolve complete peer once and use profile fixtures. Reuse `HiMessage`, `Capabilities`, codec and C++ harness. Remove post-merge assignments and simulated second resolver. | M. New peers inherit negotiation. Preserve old greetings and fixed firmware buffers. | Every pack replays both profiles including rollback, timing and shortest lines. P6 remains staged with support described accurately. |
| **W07** · F04–05, F12–13 · after W03–04 · device and setup | Extend `Intent`, `FlashPlan`, `Approval`, `Prepared` and lease. Add method-specific identity evidence. Move pure matching out of setup, unify finalization and eliminate redundant selection after approval. | L. Fewer stale-target branches. Highest risk is changing pre-erase ordering or losing explicit BOOTSEL support. | Run existing cancellation and stale tests across entry paths. Wrong evidence never reaches write. Exact digest and identity match at handoff. Preserve direct offline setup. |
| **W08** · F06, F13, F22 · after W05 and W07 for full integration · update, main, SCM, doctor | Typed transfer/boot record, tracked worker results, common shutdown tail. Retire free-form internal state changes and ignored joins. | M. Distinguishes degraded, failed and unconfirmed. Preserve existing response shapes and health liveness. | Fake deadlines, peer loss, panic, shutdown during write, late greeting, duplicate chip. No false confirmation, permit release exactly once, termination evidence available. |
| **W09** · F07, F14–15 · after W05 · install, native managers, scripts | Resolve install steps and expected observations. Reuse OS templates and Linux account checks. Delete independent action selection as each platform passes. | L. Consistent migration and teardown. Preserve user versus machine scope and declarative ownership. | Port systemd first, then OpenRC/runit, rc.d, SCM and agent individually. Dry-run/action comparison, pending, permission denied and shared uninstall. Only observed state is reported. |
| **W10** · F16–17, F11 · independent · main, config, API, device events | Bounded latest preference handoff and typed save evidence. Reuse commit and generation checks. Remove silent lag branch. | M. Keeps last choice across slow writes. Coalescing deliberately omits intermediate actions. | Overflow, rapid reconnect, conflicting edit, no-path and disk failure. Latest current-generation value is saved or a precise loss/failure appears. |

### Incremental simplification and optional work

| Package, dependencies and scope | Ownership, reuse and removal | Benefit, cost and compatibility risk | Required tests and exit evidence |
|---|---|---|---|
| **W11** · F18 · independent, coordinate W04 · client, Pulse, MCP, main | Shared HTTP status and bound rules, separate stream and finite decoders. Remove unlimited accumulation and unchecked status. | M. Predictable resources. Avoid rejecting large valid log/state responses. | Split every SSE field across chunks, wrong status, trickle, invalid UTF-8, EOF, oversized RPC and successful retry. Existing header-timeout regression stays green. |
| **W12** · F21–22 · independent · sensor | Carry source freshness alongside observation. Reuse provider cache, withdrawal and alert logic. Delete counter updates on cache reuse. | S. Sampling frequency no longer determines probe failure count. Preserve producer-only GPU behavior. | Fake clock and missing tool corpus. Equal physical probe counts produce equal invalidation across sample rates. |
| **W13** · F19, F23–24 · start now, extend after W06 · CI and packaging | Target-set comparison, syntax guard fixtures and existing omitted tests. Reuse current jobs. Remove unchecked publication differences. | M. Stops future drift. Channel subsets must be deliberate and native runs can add cost. | Omit a target, alter a checksum, introduce a grouped illegal import and break a negotiated transcript in test fixtures. Each is caught by its designated check. |
| **W14** · F09, F20, F25 · optional after W01 and W06 · snapshot, consumers, manager | Decide display alias and fallback vectors. Retire attachment broadcast if public-use audit permits. Reuse current channel inventory. | S–M. Less API surface. Preserve scoped aliases, legacy producers and public Rust compatibility. | P4, legacy raw progress fixtures, same-ID replacement and late subscriber. Every retained divergence is documented. No duplicated observation path remains without a consumer. |

**Sequencing.** W01–05 and the current-test portion of W13 are independently reviewable. Capture failing cases before consolidation. Run old and proposed pure decisions over the same fixtures during migration. Never execute both hardware or installer paths to compare them. Switch one caller or manager at a time, remove temporary comparisons after equivalence, and revert a package independently if a compatibility fixture fails. Defer further abstraction until a concrete implementation needs it.

<a id="preserve"></a>
## 10. Areas that should remain unchanged

- Keep the offline binary, embedded UI and [optional static router](../../crates/suzu/src/ingest/http_app.rs#L1-L20), loopback-only admission and bind before discovery. No cloud registry, external scheduler, runtime download or new credential system.
- Keep the five-context DAG, synchronous RAM-only snapshot, timed overlays, severity preemption, quiet mode and automatic monitoring return. Preserve scoped resolution, run-owner isolation, TTL recovery, coalesced watch snapshots and bounded history. Keep user theme storage local to the browser.
- Preserve display-specific rate and byte budgets, passive silence before valid greeting, OS line-control order, generation-aware detach, serial worker reservation, bounded ownership and the small C++ core without heap allocation. Host transport changes need no board-specific drawing logic.
- Preserve silicon checks, trusted layout restrictions, exact approval bytes, ignored ports, UF2 ambiguity refusal, boot-command/touch fallback and conservative final-write uncertainty. Keep automatic updates enabled for eligible confirmed ESPs unless configured otherwise.
- Retain distinct native failure handling for SLIP acknowledgements, UF2 volume disappearance, PDH, Linux device events, service managers and SSH. Neither a generic retry policy nor a common terminal result can erase these distinctions.
- Keep ordinary users able to use explicit batches, old firmware and direct offline setup. Avoid a crate split, dynamic registry, blanket trait hierarchy, generated universal protocol, journal, new process, database or generic event bus for these findings.

<a id="limits"></a>
## 11. Open questions and limitations

<a id="probes"></a>
### Reproducible evidence

The assessment used the existing Windows `target/release/suzu.exe` reporting `0.6.0-rc.3`, SHA-256 `3302B46BC8224322FF5BA0B5D2BE784CFAF9F7141275B315ADA4275E65C9F9BD`. Comparing `12b07a9` with the assessed revision under `crates`, `devices` and `firmware` gave an empty diff. Version and hash identify the tested artifact. This comparison does not certify reproducible binary provenance.

For HTTP probes, create a temporary working directory with private `APPDATA`, `LOCALAPPDATA`, `USERPROFILE` and `XDG_CONFIG_HOME`. Choose an unused nondefault loopback port. Use the following private file, substituting the port. Start only the test process with `serve --config <file> --no-serial --no-ui`. Check `GET /api/v1/info` for `original` and serial disabled before sending anything. Invoke the CLI with `--host 127.0.0.1:<port>`. Endpoint suffixes below are relative to `/api/v1/`.

```toml
listen = "127.0.0.1:<port>"
host_name = "original"
auto_update = false
[ttl_secs]
"sys." = 10
"temp." = 1
[keys]
"temp.boot" = "1"
"badge.active" = "lock"
```

| Probe | Input and observation | Conclusion and limit |
|---|---|---|
| P1 | Separate run replacing both seeds with `k0="1"` through `k511="1"`. After 2.7 s state contained **513** metrics, no `sys.*`. POST cmd `set k0 2` returned 400 with `err board full`. CLI `health --json` exited 0. | F01, F22. Snapshot admission failure while reachable. No claim that health promises freshness. |
| P2 | Invoke `set`, `first`, then one argv value containing `one`, a literal LF and `set second two`. Exit 0 and `ok\nok\n`. State contained both keys. | F02. One CLI invocation reached two mutations without shell expansion. |
| P3 | In an isolated overlay copy of the OLED pack, retain the image and change `default_hz` to 99 and version to `v0.1.8-beta`. `validate <pack>` exited 1 with rate and version errors. `boards --devices-dir <overlay> --json` exited 0 and selected the changed version. | F03. Divergence in static selection only. No flash attempt. |
| P4 | POST cmd `set host.name other\nbad\nset temp.live 1\n` returned 400 and `ok\nerr unknown verb 'bad'\nok\n`. After 2.7 s `host_name` was original, `host.name` was other, `temp.boot` remained, `temp.live` expired and `badge.active` was absent. | F09. Partial line success is deliberate. Which lifetime and identity rules are desirable needs a compatibility decision. |
| P5 | POST byte `0xff` with `Origin: https://unrelated.invalid` and JSON content type. `run` and `devices/offline/config` returned 403. `cmd` and `devices/offline/flash/verified` returned 400. | F10. Demonstrates rejection order. Both classes rejected input. |
| P6 | POST `{"face":"fiction"}` to `devices/offline/config` with no serial sessions. HTTP 200 with applied and saved true. | F11. Supports offline staging. Provides no hardware observation. |

Temporary files, private process and isolated Rust build output were removed. No existing daemon, user config, service, lab machine, physical port, firmware binary or dependency was changed. The pre-existing untracked `docs/invariants.md` is outside the pinned revision and was left alone.

### Checks run for this assessment

| Offline check | Observed result |
|---|---|
| `cargo test --locked --offline --all-targets` with a temporary `CARGO_TARGET_DIR` | **169 passed** across groups of 133, 32, 1 and 3. Zero failures or ignored tests. |
| `target/release/suzu.exe validate devices --firmware-src firmware --simulate` | **3 passed, 0 failed**. ESP32, OLED and matrix longest simulated lines were 121/256, 102/128 and 98/128 bytes respectively. All showed 16/16 entries. |
| `node --test packaging/npm/test/launcher.test.js tests/dashboard_flash.test.cjs` | **5 passed**, four launcher and one dashboard. Zero failures or skips. |
| `python -B -m unittest -v tests/test_guix_packaging.py` | **2 passed**. |

These checks establish the existing baseline. Proposed contract suites in section 8 were not implemented. This review did not rerun native C++ builds, firmware builds, release publication, non-Windows service-manager integration or physical transfers. Existing CI definitions, tests and history for those paths are source evidence. A successful simulated transcript cannot prove physical wiring, panel appearance, RAM headroom, power-loss recovery or the identity of a reconnected unit.

### Decisions still needed before implementation

1. **Capacity and identity.** Which sensor slots must stay available on hosts without that provider? Should a global metric change rename the host or create a display alias? Are file seeds deliberately immortal? Check real configuration compatibility before tightening.
2. **Pack rejection.** Decide the diagnostics for malformed multi-board overrides and how to show the embedded alternative without silently selecting it for a write. Determine whether the release process requires reproducible artifacts or a documented build-and-attestation step.
3. **Direct ownership.** Determine which OS guarantees are strong enough to establish exclusive direct access, particularly for mounts and a service configured on a different port. A refused TCP connection alone proves little about another controller. Measure actual safe stop budgets with controlled fixtures.
4. **Outcome compatibility.** Define whether pending activation fails the installer or is an explicit incomplete result. Confirm which consumers rely on current update strings, public Rust notifications, launcher cache reuse and raw progress fallbacks before retirement.
5. **Native evidence.** Verify actual SCM stop notifications, service account access, launchd behavior, OpenRC/runit status, Shepherd shutdown and FreeBSD mount timing in disposable environments. No claim about their runtime equivalence follows from source alone.

[Return to the assessment](#assessment) · [Findings](#findings) · [Work packages](#roadmap)

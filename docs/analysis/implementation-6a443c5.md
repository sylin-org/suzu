# Architecture review implementation

This table maps the [review of 6a443c5](architecture-6a443c5.md#roadmap) to the changes and the regression checks that exercise them. The review describes the starting revision. The current contracts live in [configuration](../configuration.md), [operations](../operations.md), [protocol](../protocol.md) and [board onboarding](../bring-your-own-device.md).

| Package | Findings | What changed | Where to check |
|---|---|---|---|
| W01 | F01, F09, F22 | Validate seeds before serving. Reserve six of 512 entries for identity and telemetry, even while sensors are absent. Record the last successful sample. | Snapshot capacity, GPU withdrawal and return, unchanged sample heartbeat and configuration tests |
| W02 | F02, F10 | Reject line breaks in single commands. Apply the Origin gate before extraction on all seven POST routes. Keep explicit batches. | CLI framing and HTTP router tests |
| W03 | F03, F04 | Validate overlay metadata using the pack rules. Quarantine rejected overrides. Bind images by board and filename. | Manifest tests and byte comparisons for every repository pack |
| W04 | F05, F12 | Reserve the loopback endpoint for direct setup only after refusal. Reject ambiguous replies. Gate automatic claims on ESP eligibility. | Setup ownership tests, serial matrix test and update preflight tests |
| W05 | F06, F07, F08 | Honor service exclusions, check stops and allow time for writes. Require a digest before extracting downloaded installers. | Service plan tests, supervisor templates, simulated shell download failures and update drain tests |
| W06 | F03, F11, F19, F20 | Resolve the full greeting in one place. Simulate both protocol profiles. Report whether a staged face is supported. | Board simulation, desktop C++ replay, API reconnect and dashboard tests |
| W07 | F04, F05, F12, F13 | Share image preparation and silicon matching. Verify the approved pack and exact bytes before handoff. Recheck session, ESP identity or BOOTSEL evidence at the relevant boundary. | Device setup, update, ESP image and temporary UF2 volume tests |
| W08 | F06, F13, F22 | Track transfer and boot evidence separately. Expire confirmation windows, join workers, drain writes and expose sample age. | Update cancellation, late greeting, panic, lease and external shutdown tests |
| W09 | F07, F14, F15 | Check service intent and readiness against version, startup time, configuration path and policy. Preserve existing settings and shared systemd assets. | Installer plan, migration, removal, shared instance, manager polling and responder tests |
| W10 | F11, F16, F17 | Coalesce pending settings by attachment and key. Reject obsolete generations and distinguish RAM application from persistence. Use exclusive temporary siblings. | Device queue, configuration conflict and HTTP persistence tests |
| W11 | F18 | Bound finite HTTP, streaming HTTP, stdin and MCP. Check response framing and enforce deadlines for complete SSE events. | Decoder boundary, Pulse peer and oversized RPC tests |
| W12 | F21, F22 | Distinguish fresh GPU probes from cached values. Count only new misses toward invalidation. | Sensor cache and provider tests |
| W13 | F19, F23, F24 | Check target sets and hashes across delivery channels, verify cached executables, exercise both wire profiles in CI and check grouped imports. | Python release contract tests, npm launcher tests, replay script and architecture fixtures |
| W14 | F09, F20, F25 | Restore configured identity on alias deletion. Share progress examples between Pulse and the dashboard. Observe attachment changes through current inventory. | Snapshot identity, progress fixtures, replacement and SSE inventory tests |

## Verification boundaries

The desktop replay feeds the host's actual output to the native parser, including incomplete counted snapshots. It uses the existing firmware images and does not exercise physical USB devices. Cross-target checks cover compilation and linting. Native supervisor behavior, release publication and physical updates require separate integration environments.

External config edits are detected on a best-effort basis. The atomic file replacement does not provide a cross-process lock. An approved transfer still requires a matching subsequent greeting to confirm a boot. An elapsed window or a missing identity provides no such confirmation.

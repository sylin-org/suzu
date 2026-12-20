---
trigger: glob
globs: "crates/suzu/src/ingest/**/*.rs,crates/suzu/ui/**/*"
description: "Loopback API/App split, CSRF guard, and zero-build web UI rules."
---

# Ingest & Static Web App Rules

- **Strict split:** `/api/v1/*` (`http_api.rs`) must stand completely on its own without HTML assumptions. `/app/*` (`http_app.rs`) is strictly static embedded assets that talk only to `/api/v1/*` and can be disabled with `--no-ui`.
- **Loopback security:** Validate the `Origin` header on all mutating `POST` routes (allow empty `Origin` or `http://127.0.0.1*` / `http://localhost*` / `http://[::1]*`; reject everything else with `403`).
- **Unified plain-text grammar:** `POST /api/v1/cmd`, CLI verbs, stdin `-`, and `suzu mcp` all execute the same `ingest::execute_batch` pipeline (`info|ok|warn|error`, `set`, `del`, `quiet`).
- **Zero-build UI:** `crates/suzu/ui/` uses plain HTML/CSS/JS with no bundler, no npm dependencies, and no external CDN loads.
- **SSE hygiene:** Register SSE clients as virtual devices in `DeviceManager` with an RAII drop guard so disconnects detach cleanly, and emit `event: bye` on daemon shutdown.

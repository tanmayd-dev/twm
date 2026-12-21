# Agent Guide — `twm`

`twm` is a single-binary Wayland compositor for **one user on one machine**. Keep changes minimal, compile-time over runtime, lazy by default, and free of speculative generality or legacy daemons.

## Build, Lint & Test
```bash
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Proof-of-Work Verification Rules
- **Selective visual demos:** Only capture screenshots/recordings for critical UI, layout, or visual changes that warrant a full demo. Small tweaks, logic fixes, or config/catalog updates only need targeted tests and build/lint checks.
- **No fake green:** When you do claim GPU rendering proof, verify `"source":"gpu"` in screenshot/record output (`"cpu_fallback"` is only valid for software rasterizer checks or during early startup before `gpu_backend_active` flips `true`).
- **Motion / animation / transition changes:** When a demo is warranted, attach an MP4 from `twmctl record --duration 2 --fps 10 --output /tmp/proof.mp4` verifying frames visually.
- **Performance / IPC / render changes:** Include before/after `twmctl metrics` (`p50`/`p95`/`p99`/`avg`) or `cargo bench` numbers. `twmctl metrics` is read-only unless `--sample` is passed.
- **Exit codes matter:** `twmctl` now exits non-zero on JSON-RPC errors and `success: false`. Never ignore failing `twmctl` calls.

## Headless Smoke & Visual Proof Recipe
Pass a unique `--socket` when running alongside a live `twm` session (otherwise it collides with `wayland-twm`), and wait until `gpu_backend_active` is `true` before capturing a GPU screenshot:
```bash
twm --headless-gpu --socket wayland-twm-proof --ipc-socket /tmp/twm-proof.sock & TWM_PID=$!
TWM_IPC_SOCKET=/tmp/twm-proof.sock twmctl wait-for idle --timeout-ms 5000
TWM_IPC_SOCKET=/tmp/twm-proof.sock twmctl overlay sysmenu show
TWM_IPC_SOCKET=/tmp/twm-proof.sock twmctl wait-for overlay sysmenu --visible true
TWM_IPC_SOCKET=/tmp/twm-proof.sock twmctl screenshot --output /tmp/twm-proof.png
kill "$TWM_PID" 2>/dev/null || true
```

## Key `twmctl` Commands
- `twmctl ping` — IPC health check
- `twmctl snapshot` — structured UI tree (windows, bar, all overlays/popups, hitboxes, `animations_active`)
- `twmctl overlay <name> [show|hide|toggle|status]` — drive any overlay or bar popup (`spotlight`, `sysmenu`, `clipboard`, `tag_grid`, `emoji`, `volume_popup`, `brightness_popup`, `battery_popup`, `clock_popup`, `network_popup`, `bt_popup`, `sysmon`, `night_light`, `osk`, `radial_menu`, `dock`, `lockscreen`)
- `twmctl wait-for {event|window|overlay|idle}` — deterministic sync (never `sleep`)
- `twmctl spawn [--tag N] -- <cmd...>` — spawn a client on the compositor session
- `twmctl inject key <keysym> [press|release] [--modifiers super+shift]` / `pointer <x> <y> [click] [--state ...]`
- `twmctl screenshot [--output path.png] [--region x,y,w,h] [--window id]`
- `twmctl record [--output path.mp4] [--duration 3] [--fps 10]`
- `twmctl metrics [--sample] [--reset]`
- `twmctl subscribe [events...] [--count N] [--timeout-ms T]` (single-line NDJSON by default; `--pretty` for multi-line)

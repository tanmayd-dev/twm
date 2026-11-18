# `twm` Architecture Specification & Implementation Plan (v2.1)

> **Execution status (updated 2026-11-18):** The seven original milestones describe the long-term target and are not all complete. The single-output TTY desktop path initializes a libseat-managed DRM/KMS output, renders Wayland surfaces through GBM/EGL/GLES, handles page flips and VT session events, and routes libinput keyboard and pointer events. Physical TTY validation confirmed DRM startup, `foot` launch, client keyboard input, pointer-driven focus changes, and shutdown through `twmctl quit`; the post-workaround trace showed no saved-state restore error and completed libseat/device cleanup. The compositor now has Super-based window/tag/layout shortcuts, live-rendered bar and dock controls, pointer focus, Spotlight text entry, a cursor crosshair, and eased geometry transitions. Those new controls have automated coverage and a nested Winit smoke run; direct physical TTY validation of the new UI is still outstanding. Multi-output/hotplug support remains outstanding. Treat remaining feature claims below as target design until individually verified.

> **Project Target:** A suckless, high-performance Wayland compositor in Rust inspired by `dwl`, featuring an integrated status bar, empty-workspace dock, Fuzzel/KRunner-style Spotlight HUD, native PS3 controller WM mode (radial menu, window drag, virtual keyboard), Krita-optimized Wacom tablet support, zero-downtime hot reloading, Zen browser pre-warming, hardware-safe gaming power mode, **and a comprehensive CLI controlling, observability, and autonomous testing harness (`twmctl`)**.

---

## 1. Summary of Updates (v2.1)

1. **CLI Controlling & IPC Subsystem (`twmctl`):**
   - High-performance, lightweight UNIX domain socket IPC (`$XDG_RUNTIME_DIR/twm-ipc.sock`) utilizing line-delimited JSON (NDJSON).
   - Dedicated CLI tool `twmctl` for querying state, dispatching window manager actions, controlling UI elements, and injecting simulated input.
2. **Deep Observability & Telemetry:**
   - Real-time event streaming (`twmctl subscribe` / `listen`) for window lifecycle, focus, tag switches, battery alerts, and game mode state changes.
   - Frame and performance metrics (`twmctl metrics`): render latencies, Direct KMS Scanout unredirection state, and memory allocations.
   - Scene-graph and layout introspection (`twmctl inspect-scene` / `inspect-layout`): pixel-exact geometric bounds `[x, y, w, h]`, z-index, and layer surfaces.
   - Buffer capture endpoint (`twmctl screenshot`): headless framebuffer capture to PNG for automated visual assertions.
3. **Extensible Plugin Ecosystem:**
   - **Out-of-Process Socket Plugins:** Language-agnostic (Bash, Python, Rust) plugins that consume events and send commands without risk of crashing the compositor.
   - **Custom Status Bar Hooks:** Plugins can dynamically push and update widgets in the integrated bar via `twmctl bar push-widget`.
4. **Autonomous Testing Harness (Zero Manual Intervention):**
   - Headless & nested backend support (Smithay `HeadlessBackend` and `WinitBackend`) enabling test execution inside an existing desktop or CI.
   - Scripted test runner enabling the AI agent (Antigravity) to spawn `twm`, create synthetic client windows, inject keyboard/pointer/gamepad/tablet events, verify layout geometry, simulate low battery, trigger hot reloads, and verify zero window disconnects **without requiring the user to manually test or switch TTYs**.
5. **Existing Core Features Retained:**
   - Zero-downtime hot reload via `twm-host` and `libtwm_shell.so`.
   - Integrated status bar, empty-workspace dock, Fuzzel-style Spotlight HUD, and red perimeter low-battery alert.
   - PS3 controller modal navigation (`BTN_MODE`, radial menu, window pickup/drag, on-screen keyboard).
   - Creative Wacom tablet support (Krita sub-pixel precision, `Super+T` surface confinement).
   - Hardware-safe Game Mode and Zen Browser pre-warmed scratchpad.

---

## 2. System Architecture with IPC & Observability

```mermaid
flowchart TD
    subgraph Host ["twm-host (Static Supervisor ~800 LOC)"]
        DRM_DEV["DRM / KMS / EGL / Headless Backend (Smithay)"]
        WL_SOCK["Wayland Display Socket ($XDG_RUNTIME_DIR/wayland-0)"]
        LIBSEAT["libseat Device & Session Manager"]
        HOT_LOADER["libloading Dynamic Library Supervisor"]
    end

    subgraph ShellLib ["libtwm_shell.so (Hot-Reloadable via cdylib)"]
        CONFIG["Compiled Configuration (config.rs)"]
        WM_CORE["Tag Bitmasks (1..9), Tiling Engine, Focus Stack"]
        UI_ENGINE["Internal Bar, Dock & Spotlight HUD (Fuzzel-style)"]
        INPUT_ENGINE["PS3 Controller WM Mode & Wacom Krita Pipeline"]
        SAFE_POWER["Safe Game Detection & Direct Scanout"]
        IPC_SERVER["UNIX Socket Server ($XDG_RUNTIME_DIR/twm-ipc.sock)"]
        OBSERVER["Telemetry Engine & Scene Graph Introspection"]
    end

    subgraph Control ["CLI, Testing & Plugin Layer"]
        TWMCTL["twmctl (CLI Tool)"]
        TEST_HARNESS["Autonomous Test Suite (Agent Verification)"]
        PLUGINS["External Plugins & Scripts (Python, Bash, Rust)"]
    end

    subgraph Clients ["Clients (Zero Disconnects on Reload)"]
        FOOT["foot --server (Managed Daemon)"]
        ZEN["Zen Browser (Pre-warmed Scratchpad)"]
        STEAM["Steam / Proton / PineconeMC Games"]
        SYNTH["Synthetic Test Clients (Headless)"]
    end

    DRM_DEV <--> HOT_LOADER
    HOT_LOADER <-->|State Handoff (SIGUSR1)| ShellLib

    WL_SOCK <--> FOOT
    WL_SOCK <--> ZEN
    WL_SOCK <--> STEAM
    WL_SOCK <--> SYNTH

    IPC_SERVER <--> OBSERVER
    IPC_SERVER <-->|NDJSON IPC| TWMCTL
    TWMCTL <--> TEST_HARNESS
    IPC_SERVER <-->|Event Stream & RPC| PLUGINS
```

---

## 3. CLI Controlling & IPC Architecture (`twmctl`)

The IPC system operates over a local UNIX domain stream socket located at `$XDG_RUNTIME_DIR/twm-ipc.sock` (with fallback to `/tmp/twm-ipc-$UID.sock`).

### 3.1 IPC Protocol Specification
- **Format:** Line-delimited JSON (NDJSON) or JSON-RPC 2.0 messages.
- **Request Structure:**
  ```json
  {"id": 1, "method": "dispatch", "params": {"action": "tag", "args": ["2"]}}
  ```
- **Response Structure:**
  ```json
  {"id": 1, "result": {"success": true, "active_tag": 2}}
  ```
- **Error Structure:**
  ```json
  {"id": 1, "error": {"code": 404, "message": "Window with id 12 not found"}}
  ```

### 3.2 `twmctl` CLI Command Surface

| Command Category | Command Syntax | Description |
| :--- | :--- | :--- |
| **State Inspection** | `twmctl get state` | Returns full JSON state: active tags, layout, windows, focus, monitors. |
| | `twmctl get windows` | Lists all mapped and unmapped windows (ID, title, app_id, tag, geometry, floating, fullscreen). |
| | `twmctl get focus` | Returns currently focused window ID and metadata. |
| | `twmctl get tags` | Returns state of tags 1..9 (occupied, active, urgent). |
| | `twmctl get power-mode` | Returns current power state (`desktop`, `game`, or `battery_saver`), direct scanout status. |
| **Window & Layout Control** | `twmctl dispatch focus [next\|prev\|id]` | Change window focus. |
| | `twmctl dispatch close [id]` | Close focused window (or specified window ID). |
| | `twmctl dispatch toggle-floating [id]` | Toggle floating state. |
| | `twmctl dispatch toggle-fullscreen [id]` | Toggle fullscreen state. |
| | `twmctl dispatch set-master [id]` | Promote window to master tile position. |
| | `twmctl dispatch set-layout [tile\|float\|monocle\|grid]` | Set active tag layout. |
| **Workspace / Tags** | `twmctl dispatch tag view <1..9>` | Switch to tag 1..9. |
| | `twmctl dispatch tag toggle <1..9>` | Multi-tag view toggle. |
| | `twmctl dispatch tag move-window [id] <1..9>` | Send window to tag. |
| **UI Subsystems** | `twmctl spotlight [show\|hide\|toggle]` | Toggle or show Spotlight HUD. |
| | `twmctl spotlight query "<text>"` | Programmatically send search query to Spotlight and return matching items. |
| | `twmctl dock [show\|hide]` | Force dock visibility. |
| | `twmctl radial-menu [show\|hide\|select <slice>]`| Open/select radial menu on focused window. |
| **Compositor Lifecycle** | `twmctl reload` | Trigger zero-downtime hot reload (`SIGUSR1`). |
| | `twmctl quit` | Gracefully terminate compositor. |
| **Input Injection (Testing)** | `twmctl inject key <keysym> [press\|release]` | Inject synthetic keyboard events. |
| | `twmctl inject pointer <x> <y> [click <btn>]` | Inject synthetic cursor motion/clicks. |
| | `twmctl inject gamepad <button\|axis> <value>` | Inject synthetic PS3 controller input (e.g. `BTN_MODE`, stick delta). |
| | `twmctl inject tablet <x> <y> <pressure> <tilt_x> <tilt_y>` | Inject synthetic Wacom stylus inputs. |
| **Mocks & Testing** | `twmctl mock battery <percent> [charging\|discharging]` | Mock battery state to test perimeter red border. |
| | `twmctl mock game-start <app_id>` | Mock game launch to verify Game Mode transitions. |

---

## 4. Deep Observability, Telemetry & Plugin System

### 4.1 Real-Time Event Subscription (`twmctl subscribe`)
External programs or plugins can subscribe to a live event stream by executing:
```sh
twmctl subscribe [events...]
```
The stream outputs newline-delimited JSON events:
```json
{"event": "window_mapped", "timestamp": 1731853400120, "data": {"id": 4, "title": "foot", "app_id": "foot", "tag": 1, "geometry": [0, 24, 960, 1056]}}
{"event": "tag_changed", "timestamp": 1731853401500, "data": {"previous": 1, "current": 2}}
{"event": "game_mode_changed", "timestamp": 1731853405000, "data": {"active": true, "reason": "PineconeMC", "scanout": "direct_kms"}}
{"event": "battery_alert", "timestamp": 1731853410000, "data": {"capacity": 12, "perimeter_border": true}}
{"event": "hot_reload", "timestamp": 1731853420000, "data": {"status": "success", "duration_ms": 14, "clients_preserved": 3}}
```

### 4.2 Telemetry & Metrics (`twmctl metrics`)
Provides real-time compositor health and graphics pipeline statistics:
- **Render Latencies:** Minimum, average, and 99th-percentile compositor frame render times in microseconds.
- **Direct Scanout Status:** Whether direct KMS scanout is currently engaged (`true`/`false`), which CRTC/plane is used, and reason if blocked (e.g., "overlay active", "scaling mismatch").
- **Frame Drop Counter:** Presentation clock vs actual DRM vblank timestamp alignment.
- **Memory Profiling:**
  - `twm-host` and `libtwm_shell.so` resident memory (RSS).
  - Pre-warmed Zen Browser scratchpad process RSS and CPU state (`S` sleeping / `T` stopped).
- **Seat & Input Device Status:** List of active libinput devices, Wacom surface mapping modes, and PS3 controller state (`vanilla` vs `wm_mode`).

### 4.3 Scene Graph & Layout Introspection (`twmctl inspect-scene`)
Dumps the complete mathematical layout tree:
```json
{
  "output": "eDP-1",
  "resolution": [1920, 1080],
  "bar": {"geometry": [0, 0, 1920, 24], "visible": true},
  "battery_perimeter_border": {"active": false, "thickness_px": 2, "color": "#FF2020"},
  "active_tag": 1,
  "layout": "tiled",
  "master_factor": 0.55,
  "windows": [
    {"id": 1, "title": "foot", "geometry": [0, 24, 1056, 1056], "focused": true, "tiled": true},
    {"id": 2, "title": "htop", "geometry": [1056, 24, 864, 1056], "focused": false, "tiled": true}
  ],
  "overlays": {
    "spotlight": {"visible": false},
    "dock": {"visible": false},
    "radial_menu": {"visible": false}
  }
}
```

### 4.4 Automated Buffer Capture (`twmctl screenshot`)
- Pulls the current composited frame from the GPU framebuffer directly into memory:
  ```sh
  twmctl screenshot --output /tmp/twm-test-frame.png
  ```
- **Autonomous Agent Verification:** The AI agent can trigger visual features (such as the red battery perimeter border or Spotlight HUD), dump a screenshot, and verify pixel attributes or dimensions without human intervention.

### 4.5 Plugin System
1. **Out-of-Process Socket Plugins:**
   - Any script or daemon connects to `$XDG_RUNTIME_DIR/twm-ipc.sock`.
   - Listens on `subscribe` and executes actions via `dispatch`.
   - Completely safe: if a plugin crashes, compositor execution is uninterrupted.
2. **Integrated Bar Extension API:**
   - External plugins can inject custom status blocks:
     ```sh
     twmctl bar push-widget --id "spotify" --icon "🎵" --text "Daft Punk - Veridis Quo" --click "playerctl play-pause"
     ```
   - Enables lightweight, zero-fork custom status modules.

---

## 5. Autonomous Testing & Verification Harness

To allow the AI agent to develop, verify, and debug `twm` without manual intervention from the user:

```mermaid
sequenceDiagram
    autonumber
    actor Agent as Antigravity (AI Agent)
    participant Runner as twm-test (Headless / Nested Harness)
    participant Host as twm-host (Wayland Socket)
    participant Shell as libtwm_shell.so
    participant CTL as twmctl (CLI Tool)
    participant Dummy as Synthetic Wayland Client

    Agent->>Runner: cargo test -p twm-test -- --nocapture
    Runner->>Host: Spawn twm in Headless/Winit mode
    Host->>Shell: Load libtwm_shell.so & open IPC socket
    Runner->>CTL: twmctl get state
    CTL-->>Runner: Return initial compositor state
    Runner->>Dummy: Launch 2 synthetic test windows
    Runner->>CTL: twmctl inspect-layout
    CTL-->>Runner: Verify master-stack split [0, 24, 1056, 1056] & [1056, 24, 864, 1056]
    Runner->>CTL: twmctl inject gamepad BTN_MODE press
    CTL-->>Runner: Verify Gamepad switched to WM Mode (Rumble event fired)
    Runner->>CTL: twmctl mock battery 10 discharging
    Runner->>CTL: twmctl screenshot --output /tmp/test_battery.png
    CTL-->>Runner: Frame captured; assert red perimeter border drawn
    Runner->>CTL: twmctl reload
    Host->>Shell: SIGUSR1 reload libtwm_shell.so
    Runner->>CTL: twmctl get windows
    CTL-->>Runner: Assert 2 test windows STILL connected (Zero disconnects)
    Runner-->>Agent: Test Suite PASS (All assertions verified)
```

### Automated Test Matrix
1. **Layout & Tiling Tests:** Verify window sizing, borders, padding, tag assignment, multi-window tiling math.
2. **Hot Reload Verification:** Open clients, update code/reload, verify all client sockets survive and layout is restored.
3. **PS3 Controller Navigation Tests:** Inject synthetic stick motion and button chording (`L1 + stick`), verify window reordering in the tiling stack and radial menu state transitions.
4. **Wacom Surface Mapping Tests:** Inject tablet events, toggle `Super+T`, verify coordinate clamping to focused window surface.
5. **Battery Alert Verification:** Mock low battery (<15%), verify the perimeter border is rendered; mock AC plug-in, verify immediate dismissal.
6. **Game Mode Safety & Debounce Tests:** Mock game launch and rapid fullscreen toggle on YouTube app_id, verify YouTube NEVER triggers Game Mode and 3-second hysteresis debounce holds.

---

## 6. Updated Repository Layout (`~/.local/src/twm`)

```
twm/
├── Cargo.toml                  # Cargo workspace definition
├── twm-host/                   # Minimal Static Host Supervisor (~800 LOC)
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs             # CLI args, signal handling, libloading supervisor
│       └── backend.rs          # Smithay DRM/KMS, EGL, Headless/Winit, Libinput
├── twm-shell/                  # Hot-Reloadable Shell (~4,000 LOC)
│   ├── Cargo.toml
│   └── src/
│       ├── lib.rs              # FFI state transfer & hot reload entry points
│       ├── config.rs           # Compile-time configuration (keys, colors, rules)
│       ├── ipc/                # UNIX domain socket IPC server & protocol
│       │   ├── server.rs       # Async/polling stream listener
│       │   ├── protocol.rs     # JSON-RPC / NDJSON command schemas
│       │   └── observer.rs     # Event broadcasting & telemetry collector
│       ├── wm/                 # Tags 1-9, dwl-style tiling ([]=, ><>, [M]), scratchpad
│       ├── ui/
│       │   ├── bar.rs          # Integrated status bar, widget API & close [X]
│       │   ├── dock.rs         # Empty-workspace app dock
│       │   ├── spotlight.rs    # Fuzzel-style app/window launcher & calculator
│       │   └── battery.rs      # Low-battery perimeter red border overlay
│       ├── input/
│       │   ├── tablet.rs       # Native Wacom tablet-v2 & surface confinement
│       │   ├── gamepad.rs      # PS3 controller WM navigation, radial menu & virtual mouse
│       │   └── keyboard.rs     # XKB keyboard shortcuts
│       └── power/
│           └── game.rs         # Safe game detection, Direct KMS Scanout, task suspension
├── twm-ctl/                    # Standalone CLI Control Client (~600 LOC)
│   ├── Cargo.toml
│   └── src/
│       └── main.rs             # Command line parsing (clap) & IPC client
└── tests/                      # Autonomous Integration & Headless Test Suite
    ├── test_layout.rs          # Geometric layout assertions
    ├── test_reload.rs          # Client persistence across libloading reload
    ├── test_gamepad.rs         # Synthetic PS3 gamepad state machine tests
    └── test_observability.rs   # Event subscription & telemetry validation
```

---

## 7. Step-by-Step Implementation Roadmap

1. **Milestone 1: Workspace Skeleton, IPC Protocol & Hot-Reload Harness**:
   - Initialize Cargo workspace with `twm-host`, `twm-shell`, and `twm-ctl`.
   - Implement `twm-ipc.sock` server in `twm-shell` with basic ping/pong and state query.
   - Implement `libloading` with `SIGUSR1` / `twmctl reload` hot reloading, ensuring Wayland sockets and client connections persist across reloads.
2. **Milestone 2: Autonomous Headless Test Harness & Smithay Backend**:
   - Implement Smithay backend initialization with both DRM/KMS and Headless/Winit support.
   - Build `tests/` integration runner: enable the AI agent to boot `twm` headlessly, connect synthetic test clients, query state via `twmctl`, and assert behavior.
3. **Milestone 3: Tiling Core, dwl Layouts & Window Control via CLI**:
   - Implement 9-tag bitmask system, dwl-style tiling algorithms (`[]=`, `><>`, `[M]`), and focus stack.
   - Expose window management commands to `twmctl` (`focus`, `close`, `tag`, `float`, `fullscreen`).
   - Run automated headless tests to verify layout geometry.
4. **Milestone 4: Integrated Bar, Dock, Spotlight, & Battery Perimeter Alert**:
   - Implement internal status bar with native `[X]` close button and plugin widget API.
   - Implement empty-workspace dock and Fuzzel-style Spotlight HUD.
   - Implement the full-screen red border low-battery indicator, with `twmctl mock battery` test support and screenshot verification.
5. **Milestone 5: PS3 Controller WM Mode & Wacom Tablet**:
   - Implement PS3 controller modal toggle (`BTN_MODE`), analog cursor, window drag/reorder, radial pie menu, and virtual on-screen keyboard.
   - Implement Wacom `tablet-v2` with surface confinement toggle (`Super+T`).
   - Add automated synthetic input injection tests via `twmctl inject gamepad` and `twmctl inject tablet`.
6. **Milestone 6: Hardware-Safe Game Mode & Zen Browser Pre-Warming**:
   - Implement process-based game detection, 3-second debounce hysteresis, Direct KMS Scanout, and `SIGSTOP` background pausing.
   - Implement Zen Browser hidden scratchpad pre-warmer and memory threshold enforcement.
7. **Milestone 7: Foot Daemon Lifecycle, End-to-End Autonomous Run & Validation**:
   - Manage `foot --server` lifecycle within `twm`.
   - Run complete end-to-end integration test suite using `twmctl` and report full telemetry.

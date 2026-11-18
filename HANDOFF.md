# `twm` Project Handoff

## Target

Reach a usable graphical Wayland session by running `starttwm`, with a real display backend, interactive input, visible windows, and a reliable session exit path.

## Verified repository state

- Branch: `feat/nested-winit-compositor`, based on `930459d` (`feat(host): add -s/--startup flag and standard fallback paths for libtwm_shell.so`).
- The shell has a Wayland server, IPC, tiling/state logic, UI models, input-related models, and headless integration coverage.
- `scripts/starttwm` and `scripts/install.sh` install and launch the host, CLI, and shell library under a configurable prefix. The launcher resolves assets from its installed prefix and defaults to nested Winit.
- The nested Winit path is owned by the shell Wayland server so the renderer can access client surfaces; it renders mapped XDG toplevel and popup surface trees, forwards keyboard and pointer events, and exits cleanly when the nested window closes. Direct DRM/KMS presentation remains a scaffold.
- A live `starttwm` run opened a nested window with `foot` mapped, visible, and focused. This requires an existing Wayland or X11 session; it does not provide a standalone TTY/display-manager session yet.
- No `twm.desktop` session entry or `twm-autostart` script is tracked in this repository. `starttwm` can optionally find an installed `~/.local/bin/twm-autostart`; the installer does not install one or a desktop entry.
- `README.md`, `HANDOFF.md`, `PLAN.md`, and `scripts/` were uncommitted at handoff and are part of the current branch changes.

## Verification performed

- `cargo test --workspace -- --test-threads=1`: passed (46 tests across unit and integration targets; doc tests passed).
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- A custom-prefix launcher check passed using a temporary prefix with a stub host and shell library.
- A live `starttwm` run created the nested Winit window; `twmctl get windows` reported `foot` visible and focused. The host shut down cleanly on timeout. Keyboard interaction and popup behavior have not yet been manually exercised in a running session.

## Work plan to a usable `starttwm` session

1. **Define and stabilize the session contract.** Decide the supported first target (nested Winit for safe iteration, then direct DRM/KMS), determine socket ownership and cleanup, validate environment setup, and make startup failures visible in logs. Make `starttwm` report whether it launched a nested window or acquired a real seat.
2. **Build the smallest end-to-end nested compositor.** Implemented in the current branch: the Smithay nested window/event loop renders mapped XDG toplevel and popup surface trees, sends frame callbacks, and dispatches keyboard/pointer events. The terminal has been observed mapped and visible in a real nested session. Next exercise keyboard interaction and client popups, then improve focus/layout behavior.
3. **Make core desktop interaction real.** Wire mapped surfaces and input events to the existing window manager state, then implement configure/commit, focus, tiling, keyboard shortcuts, pointer focus/move/resize, and graceful close. Validate with real Wayland clients in the nested session.
4. **Complete the direct-display session.** Implement DRM/KMS device discovery, libseat pause/resume, EGL/renderer setup, output hotplug/modeset, frame scheduling/presentation, libinput dispatch, and shutdown/recovery. Exercise it from a TTY or display manager on the target machine.
5. **Package and validate the user-facing command.** Install `starttwm`, a `.desktop` session entry, and an explicit example autostart configuration; verify the installed binaries/library paths and logs. Test cold launch, terminal launch, input, session exit, relaunch, and failures on the actual target hardware.
6. **Then complete optional features.** Reconcile the aspirational features in `PLAN.md` with the working compositor and prioritize bar/launcher, tablet/gamepad, power management, and hot reload only after ordinary desktop use is reliable.

## Acceptance criteria

From a clean install, `starttwm` launches a graphical session; a terminal opens and renders; keyboard and pointer input work; ordinary Wayland clients can map and close; the session exits cleanly; and launch/backend errors are diagnosable. Passing headless tests alone is not acceptance.

## Immediate next task

Validate keyboard/pointer interaction and client popup behavior in the nested session. Then continue to direct DRM/KMS behind the nested path. Update this handoff as verified capabilities change.

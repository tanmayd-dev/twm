// tests/src/test_reload.rs
//
// Tests for the hot-reload FFI roundtrip.
// All tests run in-process without dlopen so they work in CI.

use std::sync::{Arc, Mutex};
use twm_shell::{
    ipc::observer::ObserverHub,
    ShellHandle, ShellState,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Create a ShellHandle via the safe Rust API (not via FFI raw pointer).
fn make_handle() -> Box<ShellHandle> {
    let state = Arc::new(Mutex::new(ShellState::new()));
    let observer = Arc::new(ObserverHub::new());
    Box::new(ShellHandle::new(state, observer))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn test_shell_state_default() {
    let state = ShellState::new();
    assert_eq!(state.active_tags, 1, "tag 1 should be active by default");
    assert_eq!(state.layout, "tile");
    assert_eq!(state.power_mode, "desktop");
    assert_eq!(state.reload_count, 0);
    assert!(state.windows.is_empty());
}

#[test]
fn test_handoff_serialise_deserialise() {
    // Arrange: build state with some mutations
    let mut state = ShellState::new();
    state.active_tags = 0b0000_0100; // tag 3 active
    state.layout = "monocle".to_string();
    state.reload_count = 2;
    state.power_mode = "game".to_string();

    // Act: serialise
    let json = serde_json::to_string(&state).expect("serialise should succeed");
    assert!(!json.is_empty());

    // Act: deserialise
    let restored: ShellState = serde_json::from_str(&json).expect("deserialise should succeed");

    // Assert: round-trip fidelity
    assert_eq!(restored.active_tags, state.active_tags);
    assert_eq!(restored.layout, state.layout);
    assert_eq!(restored.reload_count, state.reload_count);
    assert_eq!(restored.power_mode, state.power_mode);
}

#[test]
fn test_ffi_init_returns_valid_handle() {
    // We call the FFI functions directly but through Rust pointer mechanics
    // (not dlopen) to verify they don't crash or return null.
    use twm_shell::{twm_shell_init, HostState};

    let mut host = HostState {
        backend_mode: 1, // headless
        socket_path: std::ptr::null(),
    };

    let handle = unsafe { twm_shell_init(&mut host as *mut HostState) };
    assert!(!handle.is_null(), "twm_shell_init should return non-null handle");

    // Cleanup
    unsafe { twm_shell::twm_shell_drop(handle) };
}

#[test]
fn test_ffi_init_null_host_ptr() {
    use twm_shell::twm_shell_init;

    // Should not crash even with null host ptr (shell handles it gracefully)
    let handle = unsafe { twm_shell_init(std::ptr::null_mut()) };
    assert!(!handle.is_null(), "should handle null host ptr gracefully");
    unsafe { twm_shell::twm_shell_drop(handle) };
}

#[test]
fn test_ffi_handoff_resume_roundtrip() {
    use twm_shell::{twm_shell_init, twm_shell_handoff, twm_shell_resume, twm_shell_drop, HostState};

    // Initialise
    let mut host = HostState {
        backend_mode: 1,
        socket_path: std::ptr::null(),
    };
    let handle = unsafe { twm_shell_init(&mut host as *mut HostState) };
    assert!(!handle.is_null());

    // Mutate state
    {
        let handle_ref = unsafe { &*handle };
        let mut s = handle_ref.state.lock().unwrap();
        s.active_tags = 0b0001_0000; // tag 5
        s.layout = "grid".to_string();
        s.reload_count = 1;
    }

    // Handoff
    let handoff = unsafe { twm_shell_handoff(handle) };
    assert!(!handoff.is_null(), "handoff should return non-null state");

    // Drop old handle (in reality the host unloads the .so here)
    unsafe { twm_shell_drop(handle) };

    // Resume (simulating new .so being loaded and resumed)
    let new_handle = unsafe { twm_shell_resume(handoff) };
    assert!(!new_handle.is_null(), "resume should return non-null handle");

    // Verify state was preserved
    {
        let handle_ref = unsafe { &*new_handle };
        let s = handle_ref.state.lock().unwrap();
        assert_eq!(s.active_tags, 0b0001_0000, "active_tags should be preserved");
        assert_eq!(s.layout, "grid", "layout should be preserved");
        // reload_count is incremented on resume
        assert_eq!(s.reload_count, 2, "reload_count should be incremented");
    }

    // Cleanup
    unsafe { twm_shell_drop(new_handle) };
}

#[test]
fn test_ffi_handoff_null_handle() {
    use twm_shell::twm_shell_handoff;

    // Null handle should return null, not crash
    let handoff = unsafe { twm_shell_handoff(std::ptr::null_mut()) };
    assert!(handoff.is_null(), "null handle should yield null handoff");
}

#[test]
fn test_ffi_resume_null_state() {
    use twm_shell::twm_shell_resume;

    // Null state should return null, not crash
    let handle = unsafe { twm_shell_resume(std::ptr::null_mut()) };
    assert!(handle.is_null(), "null state should yield null handle");
}

#[test]
fn test_drop_handoff_null() {
    use twm_shell::twm_shell_drop_handoff;

    // Should not crash
    unsafe { twm_shell_drop_handoff(std::ptr::null_mut()) };
}

#[test]
fn test_shell_state_arc_sharing() {
    // Verify Arc<Mutex<ShellState>> can be shared safely between threads
    let state = Arc::new(Mutex::new(ShellState::new()));
    let state2 = Arc::clone(&state);

    let handle = std::thread::spawn(move || {
        let mut s = state2.lock().unwrap();
        s.active_tags = 0b1111_1111;
        s.layout = "monocle".to_string();
    });

    handle.join().expect("thread should not panic");

    let s = state.lock().unwrap();
    assert_eq!(s.active_tags, 0b1111_1111);
    assert_eq!(s.layout, "monocle");
}

// tests/src/test_reload.rs
//
// Tests for the hot-reload FFI roundtrip.
// All tests run in-process without dlopen so they work in CI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use twm_shell::ShellState;

static RELOAD_TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique_sock(name: &str) -> (std::ffi::CString, PathBuf) {
    let id = RELOAD_TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let path_str = format!("/tmp/twm-test-reload-{}-{}-{}.sock", name, std::process::id(), id);
    let cstr = std::ffi::CString::new(path_str.clone()).unwrap();
    (cstr, PathBuf::from(path_str))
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
    use twm_shell::{twm_shell_init, HostState};

    let (sock_cstr, sock_path) = unique_sock("init");
    let mut host = HostState {
        backend_mode: 1, // headless
        socket_path: sock_cstr.as_ptr(),
    };

    let handle = unsafe { twm_shell_init(&mut host as *mut HostState) };
    assert!(!handle.is_null(), "twm_shell_init should return non-null handle");

    // Verify IPC server started
    let handle_ref = unsafe { &*handle };
    assert!(handle_ref.ipc_server.is_some(), "IPC server should be running");
    assert!(sock_path.exists(), "IPC socket file should exist on disk");

    // Cleanup
    unsafe { twm_shell::twm_shell_drop(handle) };
    assert!(!sock_path.exists(), "IPC socket file should be removed after drop");
}

#[test]
fn test_ffi_init_null_host_ptr() {
    use twm_shell::twm_shell_init;

    // Set a per-process fallback so null host ptr does not collide with real session
    let (_cstr, sock_path) = unique_sock("nullhost");
    std::env::set_var("TWM_IPC_SOCKET", &sock_path);

    // Should not crash even with null host ptr (shell handles it gracefully)
    let handle = unsafe { twm_shell_init(std::ptr::null_mut()) };
    assert!(!handle.is_null(), "should handle null host ptr gracefully");
    unsafe { twm_shell::twm_shell_drop(handle) };

    std::env::remove_var("TWM_IPC_SOCKET");
}

#[test]
fn test_ffi_handoff_resume_roundtrip() {
    use twm_shell::{twm_shell_init, twm_shell_handoff, twm_shell_resume, twm_shell_drop, HostState};
    use std::os::unix::net::UnixStream;

    let (sock_cstr, sock_path) = unique_sock("roundtrip");
    // Initialise
    let mut host = HostState {
        backend_mode: 1,
        socket_path: sock_cstr.as_ptr(),
    };
    let handle = unsafe { twm_shell_init(&mut host as *mut HostState) };
    assert!(!handle.is_null());
    assert!(sock_path.exists(), "socket should exist after init");

    // Mutate state
    {
        let handle_ref = unsafe { &*handle };
        let mut s = handle_ref.state.lock().unwrap();
        s.active_tags = 0b0001_0000; // tag 5
        s.layout = "grid".to_string();
        s.reload_count = 1;
    }

    // Handoff (serialises state into C-allocated HandoffState)
    let handoff = unsafe { twm_shell_handoff(handle) };
    assert!(!handoff.is_null(), "handoff should return non-null state");

    // Drop old handle (simulating host unloading old shell library)
    unsafe { twm_shell_drop(handle) };

    // Resume (simulating new shell library loading and resuming from handoff)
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
        assert!(handle_ref.ipc_server.is_some(), "IPC server should be running after resume");
    }

    // Verify socket exists and is connectable
    assert!(sock_path.exists(), "socket should still exist after resume");
    let stream = UnixStream::connect(&sock_path);
    assert!(stream.is_ok(), "should be able to connect to socket after reload");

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

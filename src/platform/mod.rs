//! OS integration stays below the shared viewer and renderer.
#[cfg(unix)]
#[path = "unix.rs"]
pub mod ipc;

#[cfg(windows)]
#[path = "windows.rs"]
pub mod ipc;

#[cfg(windows)]
pub(crate) use ipc::windows_path;

#[cfg(all(not(windows), test))]
pub mod windows_path;

#[cfg(any(target_os = "macos", all(test, unix)))]
pub mod mac;

/// Cap glibc's per-thread malloc arenas before spawning startup and background
/// workers so short-lived threads don't accumulate extra arenas while still
/// giving the 4 parallel shader compilation threads and 4 Linux workers an
/// uncontended arena each.
pub fn configure_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 4);
    }
}

/// Return freed heap pages from allocator arenas back to the OS.
///
/// On Linux/glibc, short-lived startup threads (parallel shader pipeline
/// compilation) and background diagram/math renders leave several MiB of freed
/// memory sitting in per-thread malloc arenas unless trimmed.
pub fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

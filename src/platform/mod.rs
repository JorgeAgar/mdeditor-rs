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

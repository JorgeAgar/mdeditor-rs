//! Per-user named pipe IPC. No GPU, font or window initialization on handoff.
#[path = "windows_path.rs"]
pub(crate) mod windows_path;

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};
use windows::{
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
                GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

pub enum Instance {
    Forwarded,
    Primary(Option<Server>),
}
pub struct Server(File);
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const MAX_PATHS: usize = 65_536;

/// The token SID both scopes the endpoint and restricts its ACL to this user.
fn identity() -> windows::core::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        let mut size = 0;
        let _ = GetTokenInformation(HANDLE(token.as_raw_handle()), TokenUser, None, 0, &mut size);
        let mut buf = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size,
            &mut size,
        )?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let value = sid.to_string();
        LocalFree(Some(HLOCAL(sid.0.cast())));
        Ok(value?)
    }
}

fn create(name: &HSTRING, sid: &str) -> windows::core::Result<Server> {
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(format!("D:P(A;;GA;;;{sid})")),
            1,
            &mut descriptor,
            None,
        )?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let handle = CreateNamedPipeW(
            name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            65536,
            0,
            Some(&attrs),
        );
        let error = windows::core::Error::from_win32();
        LocalFree(Some(HLOCAL(descriptor.0)));
        if handle.is_invalid() {
            return Err(error);
        }
        Ok(Server(File::from_raw_handle(handle.0)))
    }
}

fn handoff(name: &HSTRING, message: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(PathBuf::from(OsString::from_wide(name.as_ref())))?;
    unsafe {
        let mut pid = 0;
        if GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut pid).is_ok() {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    file.write_all(&(message.len() as u32).to_le_bytes())?;
    file.write_all(message)?;
    // Keep the client connected until the server has read the whole frame.
    // Disconnecting before ConnectNamedPipe loses early-launch requests.
    let mut ack = [0];
    file.read_exact(&mut ack)?;
    if ack != [1] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub fn start(standalone: bool, paths: &[PathBuf]) -> Instance {
    if standalone {
        return Instance::Primary(None);
    }
    let sid = match identity() {
        Ok(sid) => sid,
        Err(e) => {
            eprintln!("mdeditor: single-instance identity: {e}");
            return Instance::Primary(None);
        }
    };
    let name = HSTRING::from(format!(r"\\.\pipe\mdeditor-{sid}"));
    let Some(message) = encode(paths) else {
        eprintln!("mdeditor: can't hand these paths off; opening a separate window");
        return Instance::Primary(None);
    };
    if handoff(&name, &message).is_ok() {
        return Instance::Forwarded;
    }
    match create(&name, &sid) {
        Ok(server) => Instance::Primary(Some(server)),
        Err(e) => {
            // Another launch can win the creation race, or be serving a client.
            unsafe {
                let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), 2000);
            }
            if handoff(&name, &message).is_ok() {
                return Instance::Forwarded;
            }
            eprintln!("mdeditor: single-instance pipe unavailable: {e}");
            Instance::Primary(None)
        }
    }
}

impl Server {
    pub fn serve(mut self, mut send: impl FnMut(Vec<PathBuf>) -> bool) {
        loop {
            let handle = HANDLE(self.0.as_raw_handle());
            let connected = unsafe { ConnectNamedPipe(handle, None) };
            if connected.is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) {
                break;
            }
            let keep_running = match read_message(&mut self.0) {
                Ok(paths) => {
                    let keep_running = send(paths);
                    if keep_running && self.0.write_all(&[1]).is_ok() {
                        unsafe {
                            let _ = FlushFileBuffers(handle);
                        }
                    }
                    keep_running
                }
                Err(_) => true,
            };
            unsafe {
                let _ = DisconnectNamedPipe(handle);
            }
            if !keep_running {
                break;
            }
        }
    }
}

fn encode(paths: &[PathBuf]) -> Option<Vec<u8>> {
    if paths.len() > MAX_PATHS {
        return None;
    }
    let mut message = Vec::new();
    for path in paths {
        let units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if units.is_empty() || units.contains(&0) {
            return None;
        }
        let unit_count = u32::try_from(units.len()).ok()?;
        let frame_bytes = units.len().checked_mul(2)?.checked_add(4)?;
        if message.len().checked_add(frame_bytes)? > MAX_MESSAGE {
            return None;
        }
        message.extend_from_slice(&unit_count.to_le_bytes());
        for unit in units {
            message.extend_from_slice(&unit.to_le_bytes());
        }
    }
    Some(message)
}

fn read_message(reader: &mut impl Read) -> io::Result<Vec<PathBuf>> {
    let mut len = [0; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = Vec::new();
    reader.take(len as u64).read_to_end(&mut message)?;
    if message.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut paths = Vec::new();
    let mut rest = message.as_slice();
    while !rest.is_empty() {
        if rest.len() < 4 || paths.len() == MAX_PATHS {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let units = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        rest = &rest[4..];
        if units == 0 || units > rest.len() / 2 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let (path, tail) = rest.split_at(units * 2);
        let units: Vec<u16> = path
            .as_chunks::<2>()
            .0
            .iter()
            .map(|u| u16::from_le_bytes([u[0], u[1]]))
            .collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        paths.push(PathBuf::from(OsString::from_wide(&units)));
        rest = tail;
    }
    Ok(paths)
}

fn shell_path(path: &std::path::Path) -> Option<HSTRING> {
    let os = path.as_os_str();
    if os.is_empty() {
        return None;
    }
    let raw: Vec<u16> = os.encode_wide().collect();
    if raw.contains(&0) {
        return None;
    }
    let mut units = windows_path::simplify_windows_verbatim(&raw).unwrap_or(raw);
    if !units.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16]) {
        for u in &mut units {
            if *u == b'/' as u16 {
                *u = b'\\' as u16;
            }
        }
    }
    Some(HSTRING::from_wide(&units))
}

/// ShellExecute accepts native UTF-16 paths, including unpaired surrogates.
/// Passing paths directly also avoids interpreting # and % as URL syntax.
pub fn open_file(path: &std::path::Path) {
    let Some(path) = shell_path(path) else {
        eprintln!("mdeditor: refusing to open local file with invalid path");
        return;
    };
    use windows::Win32::{UI::Shell::ShellExecuteW, UI::WindowsAndMessaging::SW_SHOWNORMAL};
    unsafe {
        let result = ShellExecuteW(
            None,
            windows::core::w!("open"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (result.0 as isize) <= 32 {
            eprintln!(
                "mdeditor: failed to open local file (Windows shell error {})",
                result.0 as isize
            );
        }
    }
}

pub fn cleanup() {} // Closing the process handles releases the pipe.

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_preserves_windows_paths() {
        let paths = vec![
            PathBuf::from(r"C:\a b\日本語.md"),
            PathBuf::from(r"\\server\share\a.md"),
            PathBuf::from("line\nbreak.md"),
            PathBuf::from(OsString::from_wide(&[0xD800, 46, 109, 100])),
        ];
        let msg = encode(&paths).unwrap();
        let mut wire = (msg.len() as u32).to_le_bytes().to_vec();
        wire.extend(msg);
        assert_eq!(read_message(&mut wire.as_slice()).unwrap(), paths);
        assert!(read_message(&mut [0u8; 4].as_slice()).unwrap().is_empty());
        assert!(encode(&[]).unwrap().is_empty());
    }
    #[test]
    fn malformed_protocol_is_rejected() {
        assert!(encode(&[PathBuf::from("")]).is_none());
        assert!(encode(&[PathBuf::from("a\0b")]).is_none());
        for wire in [
            vec![],
            vec![1, 0, 0, 0, 0],
            vec![4, 0, 0, 0, 1, 0, 0, 0],
            // Empty path frame (units == 0).
            vec![4, 0, 0, 0, 0, 0, 0, 0],
            // Path containing interior NUL code unit.
            vec![6, 0, 0, 0, 1, 0, 0, 0, 0, 0],
            // Unfulfilled header length (must fail without large allocation).
            (MAX_MESSAGE as u32).to_le_bytes().to_vec(),
            ((MAX_MESSAGE + 1) as u32).to_le_bytes().to_vec(),
        ] {
            assert!(read_message(&mut wire.as_slice()).is_err(), "{wire:?}");
        }
    }
    #[test]
    fn pipe_handoff_and_exclusive_ownership() {
        let sid = identity().unwrap();
        let name = HSTRING::from(format!(r"\\.\pipe\mdeditor-test-{}", std::process::id()));
        let server = create(&name, &sid).unwrap();
        assert!(create(&name, &sid).is_err());
        let first = vec![PathBuf::from(r"C:\test.md")];
        let second = vec![PathBuf::from(r"C:\dropped.md")];
        let thread = std::thread::spawn(move || {
            let mut got = Vec::new();
            server.serve(|p| {
                got.push(p);
                got.len() == 1
            });
            got
        });
        handoff(&name, &encode(&first).unwrap()).unwrap();
        // Wait for the server to cycle DisconnectNamedPipe -> ConnectNamedPipe
        // before sending the second message, and verify it does NOT ack `[1]`
        // when `send` returns `false` (receiver dropped during shutdown).
        let second_msg = encode(&second).unwrap();
        let err = loop {
            unsafe {
                let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), 2000);
            }
            match handoff(&name, &second_msg) {
                Ok(()) => panic!("expected handoff to fail when send returns false"),
                Err(e) if e.raw_os_error() == Some(231) => continue,
                Err(e) => break e,
            }
        };
        assert_ne!(err.raw_os_error(), Some(231));
        assert_eq!(thread.join().unwrap(), vec![first, second]);
    }
    #[test]
    fn shell_path_rejects_embedded_nul_and_empty_paths() {
        assert!(shell_path(std::path::Path::new("")).is_none());
        assert!(shell_path(std::path::Path::new("evil.bat\0.png")).is_none());
        assert!(shell_path(std::path::Path::new(r"C:\docs\evil.bat\0.png")).is_some());
        assert!(shell_path(std::path::Path::new("C:\\docs\\evil.bat\0.png")).is_none());
        assert_eq!(
            shell_path(std::path::Path::new(r"C:\a b\#1%20日本語.png")),
            Some(HSTRING::from(r"C:\a b\#1%20日本語.png"))
        );
        let surrogate = PathBuf::from(OsString::from_wide(&[0xD800, 46, 112, 110, 103]));
        assert_eq!(
            shell_path(&surrogate),
            Some(HSTRING::from(surrogate.as_os_str()))
        );
        assert_eq!(
            shell_path(std::path::Path::new(r"\\?\C:\docs\report.pdf")),
            Some(HSTRING::from(r"C:\docs\report.pdf"))
        );
        assert_eq!(
            shell_path(std::path::Path::new(r"\\?\UNC\server\share\report.pdf")),
            Some(HSTRING::from(r"\\server\share\report.pdf"))
        );
        assert_eq!(
            shell_path(std::path::Path::new(r"C:\docs\sub/report.pdf")),
            Some(HSTRING::from(r"C:\docs\sub\report.pdf"))
        );
    }
}

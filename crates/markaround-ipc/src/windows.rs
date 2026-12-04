//! The Windows side of the endpoint: the user's SID, which names the pipe
//! and is the only account its security descriptor lets in, and the
//! client's check that the pipe's server runs as that user.

use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;
use widestring::U16CString;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The SID of the user `process` runs as, as `S-1-5-21-...`.
fn process_user(process: HANDLE) -> io::Result<String> {
    // SAFETY: each call gets valid pointers and sizes; the token is closed
    // and the string freed on every path; TOKEN_USER is read from a buffer
    // the system filled, aligned for it (u64 elements).
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        let err = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(err);
        }
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Ok(sid)
    }
}

/// The current user's SID.
pub(crate) fn user_sid() -> io::Result<String> {
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no
    // closing.
    process_user(unsafe { GetCurrentProcess() })
}

/// The process serving `pipe` runs as the current user. Another user may
/// have created the pipe's name first, to read what is sent or to answer
/// in MarkAround's place: such a pipe is refused.
pub(crate) fn check_server(pipe: &std::fs::File) -> io::Result<()> {
    let handle: HANDLE = pipe.as_raw_handle();
    // SAFETY: `handle` is the open pipe's; the process handle is closed on
    // every path after use.
    let server = unsafe {
        let mut pid = 0u32;
        if GetNamedPipeServerProcessId(handle, &mut pid) == 0 {
            return Err(io::Error::last_os_error());
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let user = process_user(process);
        CloseHandle(process);
        user?
    };
    if server == user_sid()? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MarkAround's pipe is held by another user's process: refusing it",
        ))
    }
}

/// Wait up to `d` for an instance of the pipe at `path` to be free.
pub(crate) fn wait_pipe(path: &Path, d: Duration) {
    let Ok(name) = U16CString::from_os_str(path.as_os_str()) else {
        return;
    };
    let ms = u32::try_from(d.as_millis()).unwrap_or(u32::MAX).max(1);
    // SAFETY: `name` is NUL-terminated and outlives the call. The result
    // does not matter: the caller tries to open the pipe again either way.
    unsafe {
        WaitNamedPipeW(name.as_ptr(), ms);
    }
}

/// A security descriptor that lets in the current user and no one else
/// (protected: nothing inherited).
pub(crate) fn user_only() -> io::Result<SecurityDescriptor> {
    let sddl = format!("D:P(A;;GA;;;{})", user_sid()?);
    let wide = U16CString::from_str(sddl)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    SecurityDescriptor::deserialize(&wide)
}

#[cfg(test)]
mod tests {
    /// The current user is a user, and the SDDL built from it parses.
    #[test]
    fn the_users_sid_makes_a_descriptor() {
        assert!(super::user_sid().unwrap().starts_with("S-1-"));
        super::user_only().unwrap();
    }
}

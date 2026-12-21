#[cfg(windows)]
use std::ffi::{OsStr, c_void};
#[cfg(windows)]
use std::io;
#[cfg(windows)]
use std::ptr::null_mut;
#[cfg(windows)]
use std::slice;

#[cfg(windows)]
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
#[cfg(windows)]
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(windows)]
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Creates a named-pipe instance with a protected DACL that grants access only
/// to the SID of the user running the daemon.
#[cfg(windows)]
pub fn create(options: &ServerOptions, pipe_name: &str) -> io::Result<NamedPipeServer> {
    let mut security = CurrentUserSecurity::new()?;
    // SAFETY: `security.attributes` is initialized with a valid security
    // descriptor and remains alive for the duration of the API call.
    unsafe {
        options.create_with_security_attributes_raw(
            OsStr::new(pipe_name),
            &mut security.attributes as *mut SECURITY_ATTRIBUTES as *mut c_void,
        )
    }
}

#[cfg(windows)]
struct CurrentUserSecurity {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

#[cfg(windows)]
impl CurrentUserSecurity {
    fn new() -> io::Result<Self> {
        let user_sid = current_user_sid_string()?;
        let sddl = format!("D:P(A;;GA;;;{user_sid})\0")
            .encode_utf16()
            .collect::<Vec<_>>();
        let mut descriptor = null_mut();
        // SAFETY: the input is a NUL-terminated UTF-16 SDDL string and the
        // output pointer is freed together with the attributes in `Drop`.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        Ok(Self {
            descriptor,
            attributes,
        })
    }
}

#[cfg(windows)]
impl Drop for CurrentUserSecurity {
    fn drop(&mut self) {
        // SAFETY: `descriptor` was allocated by the LocalAlloc-based Windows
        // security-descriptor conversion API and is owned by this value.
        unsafe {
            LocalFree(self.descriptor);
        }
    }
}

#[cfg(windows)]
fn current_user_sid_string() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: the process pseudo-handle is valid for the current process and
    // `token` is closed before this function returns.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let result = current_user_sid_from_token(token);
    // SAFETY: `token` was opened successfully above and is closed once.
    unsafe {
        CloseHandle(token);
    }
    result
}

#[cfg(windows)]
fn current_user_sid_from_token(
    token: windows_sys::Win32::Foundation::HANDLE,
) -> io::Result<String> {
    let mut required = 0;
    // SAFETY: this size query is allowed to fail with ERROR_INSUFFICIENT_BUFFER;
    // only the returned required byte count is used.
    unsafe {
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut required);
    }
    if required == 0 {
        return Err(io::Error::last_os_error());
    }

    let word_count = (required as usize).div_ceil(std::mem::size_of::<usize>());
    let mut buffer = vec![0usize; word_count];
    let buffer_bytes = buffer.len() * std::mem::size_of::<usize>();
    // SAFETY: the usize buffer is pointer-aligned and writable for at least the
    // number of bytes requested by the preceding TokenUser size query.
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            u32::try_from(buffer_bytes).expect("TOKEN_USER allocation exceeds u32"),
            &mut required,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: a successful TokenUser query populated a TOKEN_USER at the start
    // of the aligned buffer.
    let token_user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut raw_sid = null_mut();
    // SAFETY: `Sid` is a valid pointer into `buffer`, and Windows allocates the
    // returned UTF-16 string with LocalAlloc.
    if unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut raw_sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut length = 0;
    // SAFETY: `raw_sid` is a valid NUL-terminated UTF-16 string.
    while unsafe { *raw_sid.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: the preceding scan established exactly `length` elements before
    // the terminator.
    let sid = String::from_utf16_lossy(unsafe { slice::from_raw_parts(raw_sid, length) });
    // SAFETY: `raw_sid` was allocated by ConvertSidToStringSidW and is freed once.
    unsafe {
        LocalFree(raw_sid.cast());
    }
    Ok(sid)
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows_sys::Win32::Foundation::{HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};

    use super::*;

    static NEXT_PIPE: AtomicU32 = AtomicU32::new(1);

    #[tokio::test]
    async fn created_pipe_has_a_protected_current_user_only_dacl() {
        let pipe_name = format!(
            r"\\.\pipe\mcp-hub-acl-test-{}-{}",
            std::process::id(),
            NEXT_PIPE.fetch_add(1, Ordering::Relaxed)
        );
        let mut options = ServerOptions::new();
        options.first_pipe_instance(true);
        let pipe = create(&options, &pipe_name).expect("create secured pipe");

        let actual = pipe_sddl(&pipe);
        let expected = format!("D:P(A;;FA;;;{})", current_user_sid_string().unwrap());
        assert_eq!(actual, expected);
    }

    fn pipe_sddl(pipe: &NamedPipeServer) -> String {
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `pipe` owns a live handle and all optional output pointers are
        // null; Windows returns an allocated security descriptor on success.
        let error = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(error, 0, "GetSecurityInfo failed");

        let mut raw = null_mut();
        // SAFETY: `descriptor` is valid and `raw` is allocated by Windows.
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut raw,
                null_mut(),
            )
        };
        if converted == 0 {
            // SAFETY: `descriptor` was allocated by GetSecurityInfo.
            unsafe {
                LocalFree(descriptor);
            }
            panic!("ConvertSecurityDescriptor... failed");
        }
        let mut length = 0;
        // SAFETY: conversion succeeded and returned a NUL-terminated string.
        while unsafe { *raw.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the preceding scan established the UTF-16 length.
        let result = String::from_utf16_lossy(unsafe { slice::from_raw_parts(raw, length) });
        // SAFETY: both pointers were allocated by Windows APIs above.
        unsafe {
            LocalFree(raw.cast());
            LocalFree(descriptor);
        }
        result
    }
}

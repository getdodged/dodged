//! A role's stdin with a deadline for the whole frame. No writer thread or
//! pending queue can outlive the child. Only the child receives the read end.

use std::{io, time::Instant};

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "role input deadline expired")
}

#[cfg(windows)]
pub(super) use windows::RoleInput;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        fs::File,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        sync::atomic::{AtomicU64, Ordering},
    };
    use windows_sys::Win32::{
        Foundation::{
            LocalFree, ERROR_IO_PENDING, GENERIC_READ, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
            WAIT_TIMEOUT,
        },
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateFileW, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
            OPEN_EXISTING, PIPE_ACCESS_OUTBOUND,
        },
        System::{
            Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT},
            Threading::{CreateEventW, WaitForSingleObject},
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        },
    };

    pub(crate) struct RoleInput(OwnedHandle);

    impl RoleInput {
        #[cfg(any(test, feature = "test-util"))]
        pub(crate) fn prepare(command: &mut std::process::Command) -> io::Result<Self> {
            let (writer, reader) = Self::pipe()?;
            command.stdin(std::process::Stdio::from(reader));
            Ok(writer)
        }

        pub(crate) fn pipe() -> io::Result<(Self, File)> {
            static NEXT_PIPE: AtomicU64 = AtomicU64::new(0);
            let name = format!(
                r"\\.\pipe\dodged-role-{}-{}",
                std::process::id(),
                NEXT_PIPE.fetch_add(1, Ordering::Relaxed)
            );
            let name = name.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
            // Named-pipe defaults include Everyone/Anonymous read. Restrict
            // the instance to its owner before opening our client endpoint.
            let sddl = "D:P(A;;GA;;;OW)"
                .encode_utf16()
                .chain(Some(0))
                .collect::<Vec<_>>();
            let mut descriptor = std::ptr::null_mut();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            // The server end is non-inheritable; only Stdio's duplicated
            // client handle is inherited by the role. FIRST_PIPE_INSTANCE
            // fails closed on a collision and remote clients are refused.
            let raw = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_OUTBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    64 * 1024,
                    0,
                    0,
                    &security,
                )
            };
            let writer = if raw == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
            };
            unsafe {
                LocalFree(descriptor);
            }
            let writer = writer?;
            // Opening the single local client connects the pipe before the
            // child starts; no server-side connection wait is needed.
            let raw = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let reader = unsafe { OwnedHandle::from_raw_handle(raw) };
            Ok((Self(writer), File::from(reader)))
        }

        pub(crate) fn write_until(
            &mut self,
            mut bytes: &[u8],
            deadline: Instant,
        ) -> io::Result<()> {
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let event = unsafe { OwnedHandle::from_raw_handle(event) };
            while !bytes.is_empty() {
                if Instant::now() >= deadline {
                    return Err(timed_out());
                }
                let mut pending = OVERLAPPED {
                    hEvent: event.as_raw_handle(),
                    ..Default::default()
                };
                let pipe = self.0.as_raw_handle();
                // The frame is bounded by dodged-ipc's 1 MiB limit.
                let ok = unsafe {
                    WriteFile(
                        pipe,
                        bytes.as_ptr(),
                        bytes.len() as u32,
                        std::ptr::null_mut(),
                        &mut pending,
                    )
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                        return Err(error);
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let millis = remaining
                        .as_millis()
                        .saturating_add(1)
                        .min(u32::MAX as u128 - 1) as u32;
                    let waited = unsafe { WaitForSingleObject(event.as_raw_handle(), millis) };
                    if waited != WAIT_OBJECT_0 {
                        let error = if waited == WAIT_TIMEOUT {
                            timed_out()
                        } else {
                            io::Error::last_os_error()
                        };
                        // Cancellation is asynchronous. Reap it before the
                        // stack OVERLAPPED or borrowed frame may be released.
                        unsafe {
                            CancelIoEx(pipe, &pending);
                            let mut ignored = 0;
                            GetOverlappedResult(pipe, &pending, &mut ignored, 1);
                        }
                        return Err(error);
                    }
                }
                let mut written = 0;
                if unsafe { GetOverlappedResult(pipe, &pending, &mut written, 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if written == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                bytes = &bytes[written as usize..];
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
#[cfg_attr(not(any(test, feature = "test-util")), allow(dead_code))]
pub(super) struct RoleInput(std::process::ChildStdin);

#[cfg(unix)]
impl RoleInput {
    #[cfg(any(test, feature = "test-util"))]
    pub(super) fn new(stdin: std::process::ChildStdin) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let fd = stdin.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(stdin))
    }

    pub(super) fn write_until(&mut self, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        use std::{io::Write, os::fd::AsRawFd};
        while !bytes.is_empty() {
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            match self.0.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => bytes = &bytes[written..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let millis = remaining
                        .as_millis()
                        .saturating_add(1)
                        .min(i32::MAX as u128) as i32;
                    let mut fd = libc::pollfd {
                        fd: self.0.as_raw_fd(),
                        events: libc::POLLOUT,
                        revents: 0,
                    };
                    let result = unsafe { libc::poll(&mut fd, 1, millis) };
                    if result == 0 {
                        return Err(timed_out());
                    }
                    if result < 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

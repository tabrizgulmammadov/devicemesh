//! The Windows calls. Each `unsafe` block says why it is sound.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use devicemesh_protocol::SessionKind;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{HANDLE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SecurityImpersonation,
    SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary, TokenSessionId,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeClientSessionId};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTS_SESSION_INFOW, WTSActive, WTSClientProtocolType,
    WTSConnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSGetActiveConsoleSessionId,
    WTSQuerySessionInformationW, WTSUserName,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessAsUserW, GetCurrentProcess,
    GetExitCodeProcess, INFINITE, OpenProcessToken, PROCESS_INFORMATION, ResumeThread,
    STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

use crate::rules;

// The rules use their own copies of these values, so they also build on Linux.
const _: () = assert!(rules::STATE_ACTIVE == WTSActive && rules::STATE_CONNECTED == WTSConnected);

/// LocalSystem only, with a protected list (no inherited entries).
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)";

/// One session that can be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: u32,
    pub kind: SessionKind,
    /// The signed-in user name, empty on the sign-in screen.
    pub user: String,
}

/// A process started by [`spawn_in_session`]. The handle stays open while this
/// value lives, so Windows does not give its process id to another process.
#[derive(Debug)]
pub struct Child {
    pid: u32,
    process: OwnedHandle,
}

/// A job object that ends its processes when its last handle closes, so
/// helpers do not outlive the agent, also when the agent crashes or is killed.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    /// A new unnamed job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    ///
    /// # Errors
    ///
    /// Fails when Windows refuses.
    pub fn kill_on_close() -> io::Result<Self> {
        // SAFETY: null attributes mean the default descriptor and no inheritance;
        // a null name makes an unnamed job.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `raw` is a new open job handle owned here.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the handle is open; the pointer and length describe `limits`,
        // a local of the type this information class expects.
        let ok = unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

/// Creates one instance of the helper pipe `name` (`\\.\pipe\...`).
///
/// Only LocalSystem may open it (`D:P(A;;GA;;;SY)`), clients on other machines
/// are refused, and with `first` the call fails when the name already exists, so
/// no other process can own the pipe first.
///
/// # Errors
///
/// Fails outside a Tokio runtime with I/O enabled, or when Windows refuses.
pub fn pipe_server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let sddl = wide(PIPE_SDDL);
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `sddl` is NUL-terminated UTF-16 that lives through the call, and
    // `descriptor` is a valid place for the out pointer. The size out pointer may
    // be null.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let descriptor = LocalMemory(descriptor);
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES, and the descriptor it
    // points at is freed only when `descriptor` drops, after this call. Windows
    // copies the descriptor into the new pipe.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast::<c_void>())
    }
}

/// The session id and the process id of the client connected to `pipe`.
///
/// # Errors
///
/// Fails when no client is connected.
pub fn client_session_and_pid(pipe: &NamedPipeServer) -> io::Result<(u32, u32)> {
    let handle: HANDLE = pipe.as_raw_handle();
    let mut session = 0u32;
    let mut pid = 0u32;
    // SAFETY: `handle` is the open pipe handle borrowed from `pipe` for this
    // call, and `session` is a valid out pointer.
    if unsafe { GetNamedPipeClientSessionId(handle, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above, with `pid` as the out pointer.
    if unsafe { GetNamedPipeClientProcessId(handle, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((session, pid))
}

/// The sessions that can be shared, in the order Windows lists them.
///
/// A session that ends while it is read is left out.
///
/// # Errors
///
/// Fails when Windows cannot list the sessions.
pub fn sessions() -> io::Result<Vec<SessionInfo>> {
    let mut list: *mut WTS_SESSION_INFOW = null_mut();
    let mut count = 0u32;
    // SAFETY: the current-server handle needs no open; reserved is 0 and version
    // is 1 as documented; `list` and `count` are valid out pointers.
    let ok =
        unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut list, &mut count) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let memory = WtsMemory(list.cast());
    let entries = if list.is_null() || count == 0 {
        &[][..]
    } else {
        // SAFETY: on success `list` points at `count` entries in one block that
        // stays valid until `memory` drops at the end of this function.
        unsafe { std::slice::from_raw_parts(list, count as usize) }
    };
    // SAFETY: no arguments and no pointers.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    let mut out = Vec::new();
    for entry in entries {
        let id = entry.SessionId;
        if !rules::can_show(id, entry.State) {
            continue;
        }
        let (Ok(user), Ok(protocol)) = (
            query_text(id, WTSUserName),
            query_u16(id, WTSClientProtocolType),
        ) else {
            continue;
        };
        if let Some(kind) = rules::session_kind(id, console, entry.State, protocol, &user) {
            out.push(SessionInfo { id, kind, user });
        }
    }
    drop(memory);
    Ok(out)
}

/// Starts `exe` with `args` in `session`, as the account of this process (the
/// agent's LocalSystem), on the session's default desktop, with no window and
/// no inherited handles. With `job`, the process is put in the job before it
/// runs its first instruction (it starts suspended).
///
/// # Errors
///
/// Fails when the path is not Unicode or holds a quote, an argument holds a NUL,
/// the account lacks the rights (`SeTcbPrivilege` to set the session,
/// `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege` to start), or
/// the session does not exist.
pub fn spawn_in_session(
    session: u32,
    exe: &Path,
    args: &[&str],
    job: Option<&Job>,
) -> io::Result<Child> {
    let exe = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the program path is not Unicode",
        )
    })?;
    let mut command = wide(&rules::command_line(exe, args)?);
    let application = wide(exe);
    let mut desktop = wide("winsta0\\default");
    let token = token_for_session(session)?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `token` is an open primary token. `application`, `command` and
    // `desktop` are NUL-terminated UTF-16 buffers that live through the call;
    // `command` is writable as the function requires. Null process and thread
    // attributes, null environment and null directory mean the defaults.
    // Handles are not inherited. `startup` and `info` are valid structures.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_SUSPENDED,
            null(),
            null(),
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success both handles are new, open and owned by this process;
    // each is wrapped once, so each is closed once. The thread handle is kept
    // until the suspended process is resumed.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
        )
    };
    let child = Child {
        pid: info.dwProcessId,
        process,
    };
    if let Some(job) = job {
        // SAFETY: both handles are open: the job while `job` lives, the process
        // while `child` lives.
        let ok = unsafe {
            AssignProcessToJobObject(job.0.as_raw_handle(), child.process.as_raw_handle())
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            // The process never ran; end it, so no helper runs outside the job.
            let _ = child.kill();
            return Err(error);
        }
    }
    // SAFETY: `thread` is the open handle of the process's first thread, which
    // was created suspended.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        return Err(error);
    }
    drop(thread);
    Ok(child)
}

impl Child {
    /// The process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The exit code when the process has ended, without waiting.
    ///
    /// # Errors
    ///
    /// Fails when Windows cannot read the process state.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        self.wait_for(0)
    }

    /// Waits until the process ends and returns its exit code. This blocks the
    /// thread; in async code run it with `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Fails when Windows cannot read the process state.
    pub fn wait(&self) -> io::Result<u32> {
        match self.wait_for(INFINITE)? {
            Some(code) => Ok(code),
            None => Err(io::Error::other("the wait ended before the process")),
        }
    }

    /// Ends the process. A process that has already ended is not an error.
    ///
    /// # Errors
    ///
    /// Fails when Windows refuses.
    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: the handle is open while `self` lives.
        if unsafe { TerminateProcess(self.process.as_raw_handle(), 1) } != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if self.try_wait()?.is_some() {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn wait_for(&self, milliseconds: u32) -> io::Result<Option<u32>> {
        let handle = self.process.as_raw_handle();
        // SAFETY: the handle is open while `self` lives.
        match unsafe { WaitForSingleObject(handle, milliseconds) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Ok(None),
            _ => return Err(io::Error::last_os_error()),
        }
        let mut code = 0u32;
        // SAFETY: the handle is open while `self` lives; `code` is a valid out pointer.
        if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(code))
    }
}

/// A primary copy of this process's token, moved to `session`.
fn token_for_session(session: u32) -> io::Result<OwnedHandle> {
    let mut raw: HANDLE = null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no close;
    // `raw` is a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `raw` is a new open token handle owned here.
    let own = unsafe { OwnedHandle::from_raw_handle(raw) };
    let access = TOKEN_ASSIGN_PRIMARY
        | TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    let mut copy: HANDLE = null_mut();
    // SAFETY: `own` is an open token with TOKEN_DUPLICATE; null attributes mean
    // the default descriptor; `copy` is a valid out pointer.
    let ok = unsafe {
        DuplicateTokenEx(
            own.as_raw_handle(),
            access,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut copy,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `copy` is a new open token handle owned here.
    let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
    // SAFETY: `copy` is open with TOKEN_ADJUST_SESSIONID; the data pointer is a
    // `u32` that lives through the call, and the length is its size.
    let ok = unsafe {
        SetTokenInformation(
            copy.as_raw_handle(),
            TokenSessionId,
            (&raw const session).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(copy)
}

/// Reads one text value of a session, such as the user name.
fn query_text(session: u32, class: WTS_INFO_CLASS) -> io::Result<String> {
    let (memory, bytes) = query(session, class)?;
    let units = bytes / 2;
    if memory.0.is_null() || units == 0 {
        return Ok(String::new());
    }
    // SAFETY: on success the buffer holds `bytes` bytes of UTF-16 from LocalAlloc,
    // which aligns to at least 8, and stays valid until `memory` drops below.
    let text = unsafe { std::slice::from_raw_parts(memory.0.cast::<u16>().cast_const(), units) };
    let end = text.iter().position(|&u| u == 0).unwrap_or(text.len());
    Ok(String::from_utf16_lossy(&text[..end]))
}

/// Reads one 16-bit value of a session, such as the client protocol.
fn query_u16(session: u32, class: WTS_INFO_CLASS) -> io::Result<u16> {
    let (memory, bytes) = query(session, class)?;
    if memory.0.is_null() || bytes < 2 {
        return Err(io::Error::other("short session value"));
    }
    // SAFETY: the buffer holds at least two bytes and stays valid until `memory`
    // drops below; the read does not need alignment.
    Ok(unsafe { memory.0.cast::<u16>().read_unaligned() })
}

fn query(session: u32, class: WTS_INFO_CLASS) -> io::Result<(WtsMemory, usize)> {
    let mut buffer: *mut u16 = null_mut();
    let mut bytes = 0u32;
    // SAFETY: the current-server handle needs no open; `buffer` and `bytes` are
    // valid out pointers.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            class,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((WtsMemory(buffer.cast()), bytes as usize))
}

/// Memory from a WTS function, freed with `WTSFreeMemory`.
struct WtsMemory(*mut c_void);

impl Drop for WtsMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a WTS function and is freed once.
            unsafe { WTSFreeMemory(self.0) };
        }
    }
}

/// Memory from LocalAlloc, freed with `LocalFree`.
struct LocalMemory(*mut c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from LocalAlloc inside Windows and is freed once.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// NUL-terminated UTF-16.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

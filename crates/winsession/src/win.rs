//! The Windows calls. Each `unsafe` block says why it is sound.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use devicemesh_protocol::SessionKind;
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_ALL_ASSIGNED, HANDLE, LUID, LocalFree, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, DuplicateTokenEx, GetAce, GetAclInformation,
    GetTokenInformation, INHERIT_ONLY_ACE, LUID_AND_ATTRIBUTES, LookupPrivilegeNameW,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_REMOVED,
    SECURITY_ATTRIBUTES, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenPrimary, TokenPrivileges, TokenSessionId,
    TokenUser,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::{
    GetNamedPipeClientProcessId, GetNamedPipeClientSessionId, GetNamedPipeServerSessionId,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTS_SESSION_INFOW, WTSActive,
    WTSClientProtocolType, WTSConnected, WTSEnumerateSessionsW, WTSFreeMemory,
    WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSQueryUserToken, WTSUserName,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_JOURNALPLAYBACK, DESKTOP_READOBJECTS,
    DESKTOP_WRITEOBJECTS, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop,
    SetThreadDesktop, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetExitCodeProcess, INFINITE,
    OpenProcessToken, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures,
    SHGetKnownFolderPath,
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

/// A job object for one program and every process it starts, so that all of them can be ended
/// together ([`ProcessTree::end`]). Closing it ends nothing: what the program left running after
/// it ended normally keeps running.
#[derive(Debug)]
pub struct ProcessTree(OwnedHandle);

impl ProcessTree {
    /// Put `child`, which has just started, in a new job. A process that it started before this
    /// call is not in the job.
    ///
    /// # Errors
    ///
    /// Fails when Windows refuses.
    pub fn of(child: &std::process::Child) -> io::Result<Self> {
        // SAFETY: null attributes mean the default descriptor and no inheritance;
        // a null name makes an unnamed job.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `raw` is a new open job handle owned here.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        // SAFETY: both handles are open: the job's is owned here, and `child` owns its process
        // handle while it lives.
        let ok = unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// End every process in the job.
    ///
    /// # Errors
    ///
    /// Fails when Windows refuses.
    pub fn end(&self) -> io::Result<()> {
        // SAFETY: the job handle is open while `self` lives.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
    pipe_with(name, first, PIPE_SDDL)
}

fn pipe_with(name: &str, first: bool, sddl: &str) -> io::Result<NamedPipeServer> {
    let sddl = wide(sddl);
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

/// The primary token of the user signed in to a session (`WTSQueryUserToken`).
/// Needs `SeTcbPrivilege`: the agent (LocalSystem) has it, the helper does not.
#[derive(Debug)]
pub struct UserToken(OwnedHandle);

impl UserToken {
    /// The token of `session`'s user.
    ///
    /// # Errors
    ///
    /// Fails when nobody is signed in to the session, or without `SeTcbPrivilege`.
    pub fn of_session(session: u32) -> io::Result<Self> {
        let mut raw: HANDLE = null_mut();
        // SAFETY: `raw` is a valid out pointer; on success Windows gives a new
        // primary token handle that the caller must close.
        if unsafe { WTSQueryUserToken(session, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `raw` is a new open token handle owned here, wrapped once.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    /// The user's SID as `S-1-...` text.
    ///
    /// # Errors
    ///
    /// Fails when Windows cannot read the token.
    pub fn sid(&self) -> io::Result<String> {
        let mut bytes = 0u32;
        // SAFETY: the token is open with TOKEN_QUERY (WTSQueryUserToken gives
        // full access). A null buffer with length 0 asks only for the size.
        let ok = unsafe {
            GetTokenInformation(self.0.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes)
        };
        let error = io::Error::last_os_error();
        if ok != 0 || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        // `u64` elements align the buffer for TOKEN_USER, which holds a pointer.
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
        let length = u32::try_from(buffer.len() * 8).map_err(io::Error::other)?;
        // SAFETY: as above; the buffer is writable for `length` bytes and lives
        // through the call.
        let ok = unsafe {
            GetTokenInformation(
                self.0.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast::<c_void>(),
                length,
                &mut bytes,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if (bytes as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::other("short token user"));
        }
        // SAFETY: Windows wrote a TOKEN_USER at the start of the aligned buffer
        // (size checked above); its SID points inside the buffer, which lives
        // until `sid_text` returns.
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        sid_text(user.User.Sid)
    }
}

/// Start `exe` as the user of `token` in that user's session, with the user's own
/// environment, inside `job`. The process has the user's rights only, so what it
/// writes is checked against the user's access, never LocalSystem's.
///
/// # Errors
///
/// Fails as [`spawn_in_session`] does, or when the user's environment cannot be made.
pub fn spawn_as_user(
    token: &UserToken,
    exe: &Path,
    args: &[&str],
    job: Option<&Job>,
) -> io::Result<Child> {
    let mut env: *mut c_void = null_mut();
    // SAFETY: `env` is a valid out pointer; the token is open. With FALSE the
    // block holds the user's variables only, not this process's.
    if unsafe { CreateEnvironmentBlock(&mut env, token.0.as_raw_handle(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let started = spawn_with(&token.0, Some(env.cast_const()), exe, args, job);
    // SAFETY: `env` came from CreateEnvironmentBlock and is freed once, after
    // CreateProcessAsUserW copied it.
    unsafe { DestroyEnvironmentBlock(env) };
    started
}

/// Creates the one instance of a pipe `name` that LocalSystem and the user `sid`
/// (`S-1-...`) may open, refusing remote clients and failing when the name exists.
///
/// # Errors
///
/// Fails when `sid` is not SID text, outside a Tokio runtime, or when Windows refuses.
pub fn user_pipe_server(name: &str, sid: &str) -> io::Result<NamedPipeServer> {
    if !rules::sid_like(sid) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a SID"));
    }
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{sid})");
    pipe_with(name, true, &sddl)
}

/// Another instance of a pipe made with [`user_pipe_server`] (same rights).
///
/// # Errors
///
/// As [`user_pipe_server`], except that the name may exist.
pub fn user_pipe_next(name: &str, sid: &str) -> io::Result<NamedPipeServer> {
    if !rules::sid_like(sid) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a SID"));
    }
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{sid})");
    pipe_with(name, false, &sddl)
}

/// The session this process runs in.
///
/// # Errors
///
/// Fails when Windows cannot tell.
pub fn current_session() -> io::Result<u32> {
    let mut session = 0u32;
    // SAFETY: GetCurrentProcessId takes nothing; `session` is a valid out pointer.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// The session of the process that made the pipe `client` is connected to. Only services
/// run in session 0.
///
/// # Errors
///
/// Fails when Windows cannot tell.
pub fn pipe_server_session(client: &NamedPipeClient) -> io::Result<u32> {
    let handle: HANDLE = client.as_raw_handle();
    let mut session = 0u32;
    // SAFETY: `handle` is the open pipe handle borrowed from `client` for this call, and
    // `session` is a valid out pointer.
    if unsafe { GetNamedPipeServerSessionId(handle, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// A known folder of a user ([`known_folder`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownFolder {
    Downloads,
    Desktop,
    Documents,
    Pictures,
}

/// The Downloads folder of the user this process runs as (`FOLDERID_Downloads`),
/// also when the user moved it.
///
/// # Errors
///
/// Fails when the user has no such folder.
pub fn downloads_folder() -> io::Result<std::path::PathBuf> {
    known_folder(KnownFolder::Downloads)
}

/// The known folder of the user this process runs as (`FOLDERID_Desktop`, …), also when the user
/// moved it (to OneDrive, say).
///
/// # Errors
///
/// Fails when the user has no such folder.
pub fn known_folder(which: KnownFolder) -> io::Result<std::path::PathBuf> {
    let id = match which {
        KnownFolder::Downloads => &FOLDERID_Downloads,
        KnownFolder::Desktop => &FOLDERID_Desktop,
        KnownFolder::Documents => &FOLDERID_Documents,
        KnownFolder::Pictures => &FOLDERID_Pictures,
    };
    let mut path: *mut u16 = null_mut();
    // SAFETY: the GUID is a static; flags 0 and a null token mean this process's
    // user. `path` is a valid out pointer; Windows sets it even on failure, to a
    // string that CoTaskMemFree frees (or null).
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut path) };
    let text = if hr >= 0 && !path.is_null() {
        let mut len = 0;
        // SAFETY: on success the string is NUL-terminated, so every read up to the NUL is inside it.
        while unsafe { *path.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` units before the NUL, all inside the string read above.
        let units = unsafe { std::slice::from_raw_parts(path, len) };
        Some(String::from_utf16_lossy(units))
    } else {
        None
    };
    // SAFETY: `path` is null or a string from SHGetKnownFolderPath, freed once.
    unsafe { CoTaskMemFree(path.cast_const().cast()) };
    text.map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::from_raw_os_error(hr))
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
/// The process gets a copy of this process's token without its privileges:
/// every privilege except those in `rules::HELPER_PRIVILEGES`
/// (`SeChangeNotifyPrivilege`) is removed, so it cannot be enabled again. The
/// account, its groups and the integrity level stay, so the process can still
/// open the input desktop as SYSTEM.
///
/// # Errors
///
/// Fails when the path is not Unicode or holds a quote, an argument holds a NUL,
/// the account lacks the rights (`SeTcbPrivilege` to set the session,
/// `SeAssignPrimaryTokenPrivilege` and `SeIncreaseQuotaPrivilege` to start), or
/// the session does not exist, or a privilege cannot be removed from the copied
/// token.
pub fn spawn_in_session(
    session: u32,
    exe: &Path,
    args: &[&str],
    job: Option<&Job>,
) -> io::Result<Child> {
    let token = token_for_session(session)?;
    spawn_with(&token, None, exe, args, job)
}

/// Start `exe` with `token` (a primary token), the environment block `env` (Unicode) or the
/// default, suspended until it is in `job`.
fn spawn_with(
    token: &OwnedHandle,
    env: Option<*const c_void>,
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
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    let flags = CREATE_NO_WINDOW
        | CREATE_SUSPENDED
        | if env.is_some() {
            CREATE_UNICODE_ENVIRONMENT
        } else {
            0
        };
    // SAFETY: `token` is an open primary token. `application`, `command` and
    // `desktop` are NUL-terminated UTF-16 buffers that live through the call;
    // `command` is writable as the function requires. Null process and thread
    // attributes and null directory mean the defaults; the environment is null
    // (the default) or a block from CreateEnvironmentBlock that the caller keeps
    // alive through the call. Handles are not inherited. `startup` and `info` are
    // valid structures.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            application.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            flags,
            env.unwrap_or(null()),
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

/// A primary copy of this process's token, moved to `session`, with only the
/// helper's privileges left.
fn token_for_session(session: u32) -> io::Result<OwnedHandle> {
    let copy = primary_copy()?;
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
    remove_helper_privileges(&copy)?;
    Ok(copy)
}

/// A primary copy of this process's token, open to query, adjust and assign.
fn primary_copy() -> io::Result<OwnedHandle> {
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
        | TOKEN_ADJUST_SESSIONID
        | TOKEN_ADJUST_PRIVILEGES;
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
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

/// Removes from `token` every privilege the helper does not keep
/// (`rules::privileges_to_remove`), then reads the token again and fails if
/// one is left.
///
/// Why `AdjustTokenPrivileges` with `SE_PRIVILEGE_REMOVED` and not
/// `CreateRestrictedToken`: the call changes only the privilege list of the
/// copy this crate already made. The SYSTEM SID, the groups, the integrity
/// level, the session and the default access list stay as they are, so the
/// helper opens `winsta0`, the default desktop and the Winlogon desktop as
/// before. `CreateRestrictedToken` makes yet another token, and its other
/// options (restricting SIDs, `WRITE_RESTRICTED`, `LUA_TOKEN`) add a second
/// access check that the desktops' access lists would fail;
/// `DISABLE_MAX_PRIVILEGE` alone would also keep Windows's choice of
/// privileges, not the allowlist of this crate. A removed privilege is gone
/// from the token: neither the helper nor code it loads can enable it again.
fn remove_helper_privileges(token: &OwnedHandle) -> io::Result<()> {
    for luid in rules::privileges_to_remove(&privileges(token)?) {
        let change = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_REMOVED,
            }],
        };
        // SAFETY: `token` is open with TOKEN_ADJUST_PRIVILEGES. `change` is a
        // local TOKEN_PRIVILEGES with one entry, as its count says. No previous
        // state is asked for, so its buffer may be null with length 0.
        let ok = unsafe {
            AdjustTokenPrivileges(token.as_raw_handle(), 0, &change, 0, null_mut(), null_mut())
        };
        // The call also succeeds when it changed nothing; then the last error is
        // ERROR_NOT_ALL_ASSIGNED.
        let error = io::Error::last_os_error();
        if ok == 0 || error.raw_os_error() == Some(ERROR_NOT_ALL_ASSIGNED as i32) {
            return Err(error);
        }
    }
    let left = privileges(token)?;
    if rules::privileges_to_remove(&left).is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(
            "a privilege is left in the helper's token after removal",
        ))
    }
}

/// The privileges in `token`, each with its name when Windows knows it.
fn privileges(token: &OwnedHandle) -> io::Result<Vec<(LUID, Option<String>)>> {
    let mut bytes = 0u32;
    // SAFETY: `token` is open with TOKEN_QUERY. A null buffer with length 0 asks
    // only for the size, written to `bytes`, a valid out pointer.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenPrivileges,
            null_mut(),
            0,
            &mut bytes,
        )
    };
    let error = io::Error::last_os_error();
    if ok != 0 || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(error);
    }
    // `u32` elements align the buffer for TOKEN_PRIVILEGES (alignment 4).
    let mut buffer = vec![0u32; (bytes as usize).div_ceil(4)];
    let length = u32::try_from(buffer.len() * 4).map_err(io::Error::other)?;
    // SAFETY: as above; the buffer is writable for `length` bytes and lives
    // through the call.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenPrivileges,
            buffer.as_mut_ptr().cast::<c_void>(),
            length,
            &mut bytes,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let count = buffer.first().copied().unwrap_or(0) as usize;
    let start = std::mem::offset_of!(TOKEN_PRIVILEGES, Privileges);
    let end = count
        .checked_mul(size_of::<LUID_AND_ATTRIBUTES>())
        .and_then(|n| n.checked_add(start));
    if end.is_none_or(|end| end > bytes as usize || end > buffer.len() * 4) {
        return Err(io::Error::other("short privilege list"));
    }
    let entries = if count == 0 {
        &[][..]
    } else {
        // SAFETY: Windows wrote a TOKEN_PRIVILEGES with `count` entries into
        // `buffer`; the check above shows that they lie inside it. `start` is 4
        // and the buffer is 4-aligned, the alignment of LUID_AND_ATTRIBUTES. The
        // slice borrows `buffer`, which is not changed while it lives.
        unsafe {
            std::slice::from_raw_parts(
                buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(start)
                    .cast::<LUID_AND_ATTRIBUTES>(),
                count,
            )
        }
    };
    Ok(entries
        .iter()
        .map(|entry| (entry.Luid, privilege_name(&entry.Luid)))
        .collect())
}

/// The name of a privilege, such as `SeTcbPrivilege`, or `None` when Windows
/// does not know it.
fn privilege_name(luid: &LUID) -> Option<String> {
    // The longest name Windows has is 41 characters; one retry with the size
    // Windows asks for covers a longer one.
    let mut name = vec![0u16; 64];
    for _ in 0..2 {
        let mut chars = u32::try_from(name.len()).ok()?;
        // SAFETY: `luid` is a valid LUID; `name` is writable for `chars` UTF-16
        // units, and `chars` is a valid in/out pointer. A null system name means
        // this computer.
        let ok = unsafe { LookupPrivilegeNameW(null(), luid, name.as_mut_ptr(), &mut chars) };
        if ok != 0 {
            // On success `chars` is the length without the NUL.
            return name.get(..chars as usize).map(String::from_utf16_lossy);
        }
        if io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return None;
        }
        // On ERROR_INSUFFICIENT_BUFFER `chars` is the size needed, NUL included.
        name = vec![0u16; chars as usize];
    }
    None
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

/// The rights the helper asks for on the input desktop: read the screen and
/// windows (`DESKTOP_READOBJECTS`, for `BitBlt` from the desktop window, the
/// foreground window and the cursor), change objects on it
/// (`DESKTOP_WRITEOBJECTS`) and play input into it (`DESKTOP_JOURNALPLAYBACK`,
/// which `SendInput` needs). Not asked for: creating windows or menus, hooks,
/// enumerating, switching the desktop, and changing its access list or owner.
const INPUT_DESKTOP_ACCESS: DESKTOP_ACCESS_FLAGS =
    DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_JOURNALPLAYBACK;

/// The name of the desktop that takes input now in this process's window
/// station, such as `Default` or `Winlogon` (the secure desktop: sign-in, lock
/// screen, UAC prompts, Ctrl+Alt+Del).
///
/// # Errors
///
/// Fails when the input desktop cannot be opened, for example in session 0
/// or a window station without one (access denied), or the name cannot be read.
pub fn input_desktop_name() -> io::Result<String> {
    let input = DesktopHandle::open_input()?;
    desktop_name(input.0)
}

/// Locks the session of the calling process, as Windows + L on the real keyboard does. Windows
/// takes Windows + L only from the real keyboard, so the desktop helper calls this instead.
///
/// # Errors
///
/// Fails when the process is not in an interactive session on its input desktop.
pub fn lock_workstation() -> io::Result<()> {
    // SAFETY: no arguments; it only asks Windows to lock the calling process's session.
    if unsafe { windows_sys::Win32::System::Shutdown::LockWorkStation() } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The text on the clipboard of the calling thread's window station, read once: `None` when the
/// clipboard holds no text. At most `max_units` UTF-16 code units are read; a surrogate pair cut
/// in half at the end becomes U+FFFD.
///
/// # Errors
///
/// Fails when another program keeps the clipboard open for more than about 200 ms, or Windows
/// gives no data for the text format it lists.
pub fn clipboard_text(max_units: usize) -> io::Result<Option<String>> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    /// `CF_UNICODETEXT` (Win32_System_Ole, not built for this one constant).
    const UNICODE_TEXT: u32 = 13;

    /// Closes the clipboard that this thread opened.
    struct Opened;
    impl Drop for Opened {
        fn drop(&mut self) {
            // SAFETY: no arguments; this thread opened the clipboard, so it may close it.
            unsafe { CloseClipboard() };
        }
    }

    let mut opened = None;
    for _ in 0..10 {
        // SAFETY: a null owner is allowed: the clipboard is opened for this task, only to read.
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            opened = Some(Opened);
            break;
        }
        // Another program writes to it: a moment later it is free again.
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let Some(_opened) = opened else {
        return Err(io::Error::last_os_error());
    };
    // SAFETY: a format number only; the clipboard is open.
    if unsafe { IsClipboardFormatAvailable(UNICODE_TEXT) } == 0 {
        return Ok(None);
    }
    // SAFETY: the clipboard is open; the handle belongs to the clipboard and stays valid until it
    // closes, after the copy below.
    let handle = unsafe { GetClipboardData(UNICODE_TEXT) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a clipboard text handle is global memory; locking it gives its start.
    let start = unsafe { GlobalLock(handle) }.cast::<u16>();
    if start.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is locked; GlobalSize reads only its size.
    let units = unsafe { GlobalSize(handle) } / 2;
    // SAFETY: `start` points to `units` u16 values of the locked block, which stays locked and
    // unchanged (the clipboard is open) until GlobalUnlock below, after the copy.
    let all = unsafe { std::slice::from_raw_parts(start, units) };
    let end = all.iter().position(|&u| u == 0).unwrap_or(units);
    let text = String::from_utf16_lossy(&all[..end.min(max_units)]);
    // SAFETY: unlocks the lock taken above; `all` is not used after it.
    unsafe { GlobalUnlock(handle) };
    Ok(Some(text))
}

/// Moves the pointer to `x`, `y` on the virtual screen, in pixels: any monitor, also one left
/// of or above the primary one. `SendInput` with `MOUSEEVENTF_VIRTUALDESK`, so the move reaches
/// every monitor (a plain absolute move covers only the primary one).
///
/// # Errors
///
/// Fails when Windows takes no input, for example on a desktop this thread may not play into.
pub fn move_mouse(x: i32, y: i32) -> io::Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: GetSystemMetrics takes a constant and reads no memory of ours.
    let metric = |m| unsafe { GetSystemMetrics(m) };
    let origin = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
    let size = (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN));
    if size.0 <= 0 || size.1 <= 0 {
        return Err(io::Error::other("no virtual screen size"));
    }
    let (dx, dy) = rules::virtual_desk_point((x, y), origin, size);
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: one INPUT value that lives for the call, with its true size.
    let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Switch the console's output code page to UTF-8 (65001), so the agent can print the QR code of
/// QR pairing with block characters. `false`: the process has no console or Windows refused; the
/// caller then prints the QR code with ASCII characters.
pub fn set_console_utf8() -> bool {
    // SAFETY: no pointers; it only changes the output code page of the calling process's console.
    unsafe { windows_sys::Win32::System::Console::SetConsoleOutputCP(65001) != 0 }
}

/// The system's OEM code page (`GetOEMCP`), such as 437, 857 or 866. A console program started
/// with a new console, as a ready action is, writes text to a pipe in it: cmd.exe and Windows
/// PowerShell 5.1 do.
pub fn oem_code_page() -> u32 {
    // SAFETY: no arguments and no pointers; it reads a system setting.
    unsafe { windows_sys::Win32::Globalization::GetOEMCP() }
}

/// `bytes` as text in the system's OEM code page. None: Windows could not convert them.
pub fn oem_text(bytes: &[u8]) -> Option<String> {
    code_page_text(oem_code_page(), bytes)
}

/// `bytes` as text in `code_page` (`MultiByteToWideChar`); a byte that the code page has no
/// character for becomes its default character. None: Windows refused, such as for a code page
/// it does not have, or the input is longer than 2 GiB.
pub fn code_page_text(code_page: u32, bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len = i32::try_from(bytes.len()).ok()?;
    // SAFETY: `bytes` is valid for reads of `len` bytes for the call; with a null output buffer
    // and a size of 0 the call writes nothing and returns the length in UTF-16 units.
    let units = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, null_mut(), 0) };
    let size = usize::try_from(units).ok().filter(|n| *n > 0)?;
    let mut wide = vec![0u16; size];
    // SAFETY: `bytes` as above; `wide` is valid for writes of `units` UTF-16 units, the size that
    // the call above returned, and the call writes at most that many.
    let written =
        unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), units) };
    let written = usize::try_from(written).ok().filter(|n| *n > 0)?;
    wide.truncate(written);
    Some(String::from_utf16_lossy(&wide))
}

/// Keeps the calling thread on the desktop that takes input (ADR 0027
/// Decision 2), so a screen capture (GDI) and `SendInput` from this thread act
/// on the desktop that shows: `Default`, or `Winlogon` while the sign-in
/// screen, the lock screen, a UAC prompt or Ctrl+Alt+Del shows.
///
/// `SetThreadDesktop` fails on a thread that owns a window or a hook, so use
/// it on a thread without windows, such as the helper's stream thread. The
/// value is tied to the thread that made it (it is neither `Send` nor `Sync`).
/// When it drops, the thread goes back to its first desktop and the handle
/// this value opened is closed.
#[derive(Debug)]
pub struct InputDesktop {
    /// The thread's desktop when this value was made. From `GetThreadDesktop`,
    /// so it is not closed.
    first: HDESK,
    first_name: String,
    /// The desktop this value opened and set on the thread, while the thread
    /// is not on its first desktop.
    opened: Option<DesktopHandle>,
    /// The name of the thread's desktop now.
    name: String,
}

impl InputDesktop {
    /// Starts with the calling thread's desktop.
    ///
    /// # Errors
    ///
    /// Fails when Windows gives no desktop or name for the thread.
    pub fn new() -> io::Result<Self> {
        // SAFETY: no pointers; the id is the calling thread's own.
        let first = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if first.is_null() {
            return Err(io::Error::last_os_error());
        }
        let first_name = desktop_name(first)?;
        Ok(Self {
            first,
            name: first_name.clone(),
            first_name,
            opened: None,
        })
    }

    /// The name of the thread's desktop now.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the thread is on the signed-in user's desktop (`Default`), not
    /// on the secure desktop or another one.
    pub fn is_user_desktop(&self) -> bool {
        rules::is_user_desktop(&self.name)
    }

    /// Opens the input desktop and, when it is another desktop than the
    /// thread's, sets it on the thread. Returns whether the thread moved.
    ///
    /// # Errors
    ///
    /// Fails when the input desktop cannot be opened or named, or
    /// `SetThreadDesktop` fails (for example because the thread owns a
    /// window). The thread then stays on its desktop.
    pub fn follow(&mut self) -> io::Result<bool> {
        let input = DesktopHandle::open_input()?;
        let name = desktop_name(input.0)?;
        match rules::step(&name, &self.name, &self.first_name) {
            // `input` closes here: it is a second handle to the thread's desktop.
            rules::Step::Stay => return Ok(false),
            rules::Step::BackToFirst => {
                // SAFETY: `first` came from GetThreadDesktop for this thread and
                // is never closed, so it is still a valid desktop handle; the
                // value is not Send, so this runs on that thread.
                if unsafe { SetThreadDesktop(self.first) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                // The thread left the opened desktop, so its handle can close.
                self.opened = None;
            }
            rules::Step::Switch => {
                // SAFETY: `input` is an open desktop handle with the rights of
                // INPUT_DESKTOP_ACCESS; it stays open while it is the thread's
                // desktop, because `self.opened` keeps it until the thread moves.
                if unsafe { SetThreadDesktop(input.0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                // The old opened desktop, if any, is no longer the thread's.
                self.opened = Some(input);
            }
        }
        self.name = name;
        Ok(true)
    }
}

impl Drop for InputDesktop {
    fn drop(&mut self) {
        if self.opened.is_some() {
            // SAFETY: as in `follow`. If this fails the handle below cannot
            // close either; Windows closes it when the process ends.
            unsafe { SetThreadDesktop(self.first) };
        }
        self.opened = None;
    }
}

/// A desktop handle this crate opened, closed once with `CloseDesktop`.
#[derive(Debug)]
struct DesktopHandle(HDESK);

impl DesktopHandle {
    /// The input desktop of this process's window station, with
    /// [`INPUT_DESKTOP_ACCESS`], not inherited by child processes.
    fn open_input() -> io::Result<Self> {
        // SAFETY: no pointers; flags 0 (no other-account hooks) and no inheritance.
        let raw = unsafe { OpenInputDesktop(0, 0, INPUT_DESKTOP_ACCESS) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw))
    }

    /// Closes the handle and says whether Windows closed it.
    #[cfg(test)]
    fn close(self) -> io::Result<()> {
        let raw = std::mem::ManuallyDrop::new(self).0;
        // SAFETY: the handle came from OpenInputDesktop and is closed once: the
        // ManuallyDrop keeps Drop from closing it again.
        if unsafe { CloseDesktop(raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for DesktopHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenInputDesktop and is closed once. It
        // fails for a desktop that a thread of this process still uses; callers
        // move the thread away first.
        unsafe { CloseDesktop(self.0) };
    }
}

/// The name of a desktop (`UOI_NAME`).
fn desktop_name(desktop: HDESK) -> io::Result<String> {
    // Desktop names are short; one retry with the size Windows asks for
    // covers a longer one.
    let mut name = vec![0u16; 64];
    for _ in 0..2 {
        let bytes = u32::try_from(name.len() * 2).map_err(io::Error::other)?;
        let mut needed = 0u32;
        // SAFETY: `desktop` is an open desktop handle for this call; `name` is
        // writable for `bytes` bytes and `needed` is a valid out pointer.
        let ok = unsafe {
            GetUserObjectInformationW(
                desktop,
                UOI_NAME,
                name.as_mut_ptr().cast::<c_void>(),
                bytes,
                &mut needed,
            )
        };
        if ok != 0 {
            let end = name.iter().position(|&u| u == 0).unwrap_or(name.len());
            return Ok(String::from_utf16_lossy(&name[..end]));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        // `needed` is in bytes, the NUL included.
        name = vec![0u16; (needed as usize).div_ceil(2).max(name.len() + 1)];
    }
    Err(io::Error::other("the desktop name does not fit"))
}

/// Check that only SYSTEM and Administrators own and may change the folder at `path` (audit O8):
/// the update helpers, which run as SYSTEM, call it before they use their folder. Links are not
/// followed by the caller's own check; this reads the folder's owner and access list.
///
/// # Errors
///
/// A sentence that names the folder, when it cannot be read or fails the rule.
pub fn check_admin_folder(path: &Path) -> Result<(), String> {
    let fail = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    let name = wide(&path.to_string_lossy());
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `name` is a NUL-terminated UTF-16 path that lives through the call; the out
    // pointers are locals. On success `owner` and `dacl` point into `sd`, which Windows allocated
    // with LocalAlloc and which the guard frees once, after the last use of both.
    let err = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    let _sd = LocalMemory(sd);
    if err != 0 {
        return Err(fail(&io::Error::from_raw_os_error(err as i32)));
    }
    let owner = sid_text(owner).map_err(|e| fail(&e))?;
    let aces = if dacl.is_null() {
        None
    } else {
        Some(read_aces(dacl).map_err(|e| fail(&e))?)
    };
    rules::admin_only_folder(&owner, aces.as_deref()).map_err(|why| fail(&why))
}

/// A SID as `S-1-...` text. `sid` must point at a valid SID that outlives the call.
fn sid_text(sid: PSID) -> io::Result<String> {
    if sid.is_null() {
        return Err(io::Error::other("no owner"));
    }
    let mut text: *mut u16 = null_mut();
    // SAFETY: `sid` is a valid SID (checked for null; Windows gave it); `text` is a local out
    // pointer. On success Windows allocates a NUL-terminated string with LocalAlloc, which the
    // guard frees once after it is copied.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _text = LocalMemory(text.cast());
    let mut len = 0;
    // SAFETY: the string is NUL-terminated, so every read up to the NUL is inside it.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units before the NUL, all inside the string read above.
    let units = unsafe { std::slice::from_raw_parts(text, len) };
    Ok(String::from_utf16_lossy(units))
}

/// The entries of an access list. `dacl` must point at a valid ACL that outlives the call.
fn read_aces(dacl: *mut ACL) -> io::Result<Vec<rules::Ace>> {
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` is a valid ACL from GetNamedSecurityInfoW; the out buffer is a local of
    // exactly the size passed.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&raw mut size).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::with_capacity(size.AceCount as usize);
    for i in 0..size.AceCount {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: `i` is below the count that Windows gave for this ACL; `ace` is a local out
        // pointer that Windows sets to an entry inside the ACL.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with an ACE_HEADER; read unaligned, it is a copy.
        let header = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
        let kind = header.AceType;
        let inherit_only = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
        if kind != rules::ACE_ALLOW && kind != rules::ACE_DENY {
            // Not read further: the rule refuses it by its kind.
            out.push(rules::Ace {
                kind,
                inherit_only,
                mask: 0,
                sid: String::new(),
            });
            continue;
        }
        if usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>() {
            return Err(io::Error::other("access entry too short"));
        }
        // SAFETY: allow and deny entries have the ACCESS_ALLOWED_ACE layout (the same as
        // ACCESS_DENIED_ACE) and are at least that long (checked); read unaligned, a copy.
        let entry = unsafe { ace.cast::<ACCESS_ALLOWED_ACE>().read_unaligned() };
        // SAFETY: the SID starts at `SidStart` inside the entry, which Windows keeps valid as
        // long as the ACL; it is only read by ConvertSidToStringSidW.
        let sid = unsafe {
            ace.cast::<u8>()
                .add(std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart))
        };
        out.push(rules::Ace {
            kind,
            inherit_only,
            mask: entry.Mask,
            sid: sid_text(sid.cast())?,
        });
    }
    Ok(out)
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::SE_PRIVILEGE_ENABLED;

    /// Cyrillic in code page 866, Turkish and Azerbaijani letters in 857, and the system's own
    /// OEM code page, as cmd.exe writes them to a pipe.
    #[test]
    fn oem_code_pages_become_text() {
        // "Привет" in 866.
        assert_eq!(
            code_page_text(866, &[0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2]).as_deref(),
            Some("Привет")
        );
        // "şığöüç" in 857.
        assert_eq!(
            code_page_text(857, &[0x9F, 0x8D, 0xA7, 0x94, 0x81, 0x87]).as_deref(),
            Some("şığöüç")
        );
        assert_eq!(code_page_text(437, b"").as_deref(), Some(""));
        assert_eq!(code_page_text(437, b"ok\r\n").as_deref(), Some("ok\r\n"));
        assert!(code_page_text(0xFFFF_FFF0, b"x").is_none());
        // Every byte has a character in the system's OEM code page.
        let all: Vec<u8> = (1..=255).collect();
        let text = oem_text(&all).unwrap_or_default();
        assert!(!text.is_empty(), "{}", oem_code_page());
    }

    fn names(token: &OwnedHandle) -> Vec<String> {
        match privileges(token) {
            Ok(list) => list.into_iter().filter_map(|(_, name)| name).collect(),
            Err(e) => panic!("privileges: {e}"),
        }
    }

    fn icacls(args: &[&str]) -> bool {
        std::process::Command::new(r"C:\Windows\System32\icacls.exe")
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// Audit O8 on the CI runner (an administrator): a folder with the install scripts' access
    /// list and owner passes; with write for Users, or a user as owner, it does not.
    #[test]
    fn the_helper_folder_check_reads_owner_and_access_list() {
        let dir = std::env::temp_dir().join(format!("dm-o8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            panic!("{e}");
        }
        let d = dir.to_string_lossy().into_owned();
        let installed = icacls(&[
            &d,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-32-545:(OI)(CI)RX",
        ]) && icacls(&[&d, "/setowner", "*S-1-5-32-544"]);
        assert!(installed, "icacls");
        // A folder made under the runner's own temp folder can keep an entry for the runner's
        // account; the installers' folders have none, so remove it here.
        let me = std::process::Command::new(r"C:\Windows\System32\whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let sid = me.trim().rsplit(',').next().unwrap_or("").trim_matches('"');
        assert!(sid.starts_with("S-1-"), "{me}");
        assert!(icacls(&[&d, "/remove", &format!("*{sid}")]));
        let listed = std::process::Command::new(r"C:\Windows\System32\icacls.exe")
            .arg(&d)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        assert_eq!(check_admin_folder(&dir), Ok(()), "{listed}");
        assert!(icacls(&[&d, "/grant", "*S-1-5-32-545:(OI)(CI)W"]));
        let open = check_admin_folder(&dir);
        assert!(
            open.as_ref().is_err_and(|e| e.contains("S-1-5-32-545")),
            "{open:?}"
        );
        assert!(icacls(&[&d, "/remove:g", "*S-1-5-32-545"]));
        assert!(icacls(&[&d, "/grant", "*S-1-5-32-545:(OI)(CI)RX"]));
        assert_eq!(check_admin_folder(&dir), Ok(()));
        assert!(check_admin_folder(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The CI runner is an administrator, not LocalSystem, so this checks a copy
    // of the runner's token: an elevated administrator holds SeDebugPrivilege,
    // SeBackupPrivilege, SeImpersonatePrivilege and more.
    #[test]
    fn copy_keeps_only_change_notify_and_cannot_enable_the_rest() {
        let token = match primary_copy() {
            Ok(token) => token,
            Err(e) => panic!("copy: {e}"),
        };
        let before = match privileges(&token) {
            Ok(list) => list,
            Err(e) => panic!("privileges: {e}"),
        };
        assert!(
            before
                .iter()
                .any(|(_, n)| n.as_deref() == Some("SeChangeNotifyPrivilege")),
            "{:?}",
            names(&token)
        );
        let removed = rules::privileges_to_remove(&before);
        assert!(!removed.is_empty(), "{:?}", names(&token));
        if let Err(e) = remove_helper_privileges(&token) {
            panic!("remove: {e}");
        }
        assert_eq!(names(&token), ["SeChangeNotifyPrivilege"]);
        // A removed privilege cannot come back.
        for luid in removed {
            let change = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            // SAFETY: as in `remove_helper_privileges`.
            let ok = unsafe {
                AdjustTokenPrivileges(token.as_raw_handle(), 0, &change, 0, null_mut(), null_mut())
            };
            let error = io::Error::last_os_error();
            assert!(
                ok == 0 || error.raw_os_error() == Some(ERROR_NOT_ALL_ASSIGNED as i32),
                "a removed privilege was enabled again"
            );
        }
        assert_eq!(names(&token), ["SeChangeNotifyPrivilege"]);
    }

    /// `OpenInputDesktop` fails with access denied where the process has no
    /// interactive window station, as in session 0 or a service's own station.
    /// The CI runner usually runs the tests in an interactive session, where
    /// the input desktop is `Default`; elsewhere the check is skipped.
    fn input_or_skip() -> Option<DesktopHandle> {
        match DesktopHandle::open_input() {
            Ok(handle) => Some(handle),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                eprintln!("skipped: no input desktop for this process ({e})");
                None
            }
            Err(e) => panic!("OpenInputDesktop: {e}"),
        }
    }

    // A second handle to the desktop the thread is on (the process's first
    // desktop) closes, so `InputDesktop::follow` leaks no handle when nothing
    // changed.
    #[test]
    fn a_second_handle_to_the_threads_desktop_closes() {
        let Some(input) = input_or_skip() else {
            return;
        };
        let name = match desktop_name(input.0) {
            Ok(name) => name,
            Err(e) => panic!("name: {e}"),
        };
        assert!(!name.is_empty());
        if let Err(e) = input.close() {
            panic!("CloseDesktop on {name}: {e}");
        }
    }

    /// The CI runner is an administrator, not LocalSystem: it has no SeTcbPrivilege, so no user
    /// token. The call fails with an error and never panics; a session that does not exist fails
    /// everywhere.
    #[test]
    fn a_user_token_needs_a_signed_in_session_and_the_right() {
        assert!(UserToken::of_session(u32::MAX).is_err());
    }

    #[tokio::test]
    async fn a_user_pipe_takes_only_sid_text_and_a_new_name() {
        let name = format!(r"\\.\pipe\devicemesh-test-{}", std::process::id());
        assert!(user_pipe_server(&name, "S-1-5-18)(A;;GA;;;WD").is_err());
        let Ok(pipe) = user_pipe_server(&name, "S-1-5-18") else {
            panic!("no pipe {name}");
        };
        // The first instance owns the name: a second one is refused.
        assert!(user_pipe_server(&name, "S-1-5-18").is_err());
        drop(pipe);
    }

    #[test]
    fn the_known_folders_are_absolute_when_there_are_some() {
        if let Ok(path) = downloads_folder() {
            assert!(path.is_absolute(), "{}", path.display());
        }
        for which in [
            KnownFolder::Desktop,
            KnownFolder::Documents,
            KnownFolder::Pictures,
        ] {
            if let Ok(path) = known_folder(which) {
                assert!(path.is_absolute(), "{which:?}: {}", path.display());
            }
        }
    }
}

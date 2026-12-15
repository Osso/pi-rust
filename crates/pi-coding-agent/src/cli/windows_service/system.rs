//! Win32 side of `pi server --windows-service`: the service control dispatcher, user tokens
//! (console session or S4U), and the server process inside a kill-on-close job object.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE, LUID, NO_ERROR, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authentication::Identity::{
    LSA_STRING, LSA_UNICODE_STRING, LsaDeregisterLogonProcess, LsaFreeReturnBuffer, LsaLogonUser,
    LsaLookupAuthenticationPackage, LsaNtStatusToWinError, LsaRegisterLogonProcess, MSV1_0_S4U_LOGON, MsV1_0S4ULogon,
    SECURITY_LOGON_TYPE,
};
use windows_sys::Win32::Security::{AllocateLocallyUniqueId, QUOTA_LIMITS, SECURITY_ATTRIBUTES, TOKEN_SOURCE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS, OPEN_EXISTING,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSQueryUserToken, WTSUserName,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_STATUS, SERVICE_STATUS_HANDLE,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetExitCodeProcess,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{LoadUserProfileW, PROFILEINFOW, UnloadUserProfile};

use super::{
    Action, ChildState, ServiceArgs, Supervisor, Target, decode_environment_block, desired_target,
    encode_environment_block, server_environment,
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const STOP_WAIT_MS: u32 = 10_000;
const INTERACTIVE_DESKTOP: &str = r"winsta0\default";
const NO_SESSION: u32 = u32::MAX;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn last_error(context: &str) -> io::Error {
    let error = io::Error::last_os_error();
    io::Error::new(error.kind(), format!("{context}: {error}"))
}

fn check(succeeded: i32, context: &str) -> io::Result<()> {
    if succeeded == 0 {
        Err(last_error(context))
    } else {
        Ok(())
    }
}

fn owned(handle: HANDLE, context: &str) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(last_error(context));
    }
    // SAFETY: the caller passes a handle it just opened and does not close.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A process and everything it starts, killed together when the job closes.
pub struct JobProcess {
    process: OwnedHandle,
    job: OwnedHandle,
    pid: u32,
}

impl JobProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The exit code once the main process has exited.
    pub fn exit_code(&self) -> Option<u32> {
        // SAFETY: `process` is a live process handle.
        if unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        // SAFETY: as above; `code` is a valid out pointer.
        unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) };
        Some(code)
    }

    /// Kills every process in the job and waits for the main process to end.
    pub fn terminate(self) {
        // SAFETY: both handles are live; failures leave KILL_ON_JOB_CLOSE to end the job on drop.
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), 1);
            WaitForSingleObject(self.process.as_raw_handle(), STOP_WAIT_MS);
        }
    }
}

fn inheritable() -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    }
}

fn open_inheritable(path: &[u16], access: u32, disposition: u32, context: &str) -> io::Result<OwnedHandle> {
    let attributes = inheritable();
    // SAFETY: `path` is NUL-terminated and `attributes` outlives the call.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &attributes,
            disposition,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    owned(handle, context)
}

fn create_kill_on_close_job() -> io::Result<OwnedHandle> {
    // SAFETY: anonymous job with default security.
    let job = owned(unsafe { CreateJobObjectW(null(), null()) }, "CreateJobObjectW")?;
    // SAFETY: zero is a valid bit pattern for this plain C struct.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // Tools may start programs that leave the job on purpose (CREATE_BREAKAWAY_FROM_JOB).
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    // SAFETY: `limits` matches the information class and size.
    check(
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        },
        "SetInformationJobObject",
    )?;
    Ok(job)
}

/// What to run with [`spawn_in_job`].
pub struct Launch<'a> {
    pub command_line: &'a str,
    pub environment: &'a [(String, String)],
    pub current_dir: &'a Path,
    /// Receives stdout and stderr (appended).
    pub log_file: &'a Path,
    /// `None` keeps the token's own window station (no visible desktop in session 0).
    pub desktop: Option<&'a str>,
}

/// Starts `launch` as the owner of `token`, in the token's session, inside a new job.
pub fn spawn_in_job(token: &OwnedHandle, launch: &Launch<'_>) -> io::Result<JobProcess> {
    let job = create_kill_on_close_job()?;
    let stdin = open_inheritable(&wide("NUL"), GENERIC_READ, OPEN_EXISTING, "open NUL")?;
    let output = open_inheritable(
        &wide_path(launch.log_file),
        FILE_APPEND_DATA,
        OPEN_ALWAYS,
        &format!("open {}", launch.log_file.display()),
    )?;
    let mut desktop = launch.desktop.map(wide);
    // SAFETY: zero is a valid bit pattern for this plain C struct.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = size_of::<STARTUPINFOW>() as u32;
    startup.dwFlags = STARTF_USESTDHANDLES;
    startup.hStdInput = stdin.as_raw_handle();
    startup.hStdOutput = output.as_raw_handle();
    startup.hStdError = output.as_raw_handle();
    startup.lpDesktop = desktop.as_mut().map_or(null_mut(), |desktop| desktop.as_mut_ptr());
    let mut command_line = wide(launch.command_line);
    let environment = encode_environment_block(launch.environment);
    let current_dir = wide_path(launch.current_dir);
    // SAFETY: zero is a valid bit pattern for this plain C struct.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every buffer is NUL-terminated and outlives the call; the only inheritable
    // handles are the two standard handles above.
    check(
        unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                null(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                environment.as_ptr().cast(),
                current_dir.as_ptr(),
                &startup,
                &mut info,
            )
        },
        "CreateProcessAsUserW",
    )?;
    let process = owned(info.hProcess, "process handle")?;
    let thread = owned(info.hThread, "thread handle")?;
    // SAFETY: both handles are live; a process that cannot join the job never runs.
    unsafe {
        if AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) == 0 {
            let error = last_error("AssignProcessToJobObject");
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(error);
        }
        ResumeThread(thread.as_raw_handle());
    }
    Ok(JobProcess {
        process,
        job,
        pid: info.dwProcessId,
    })
}

/// A user's primary token; an S4U token also keeps the user's profile loaded.
pub struct UserToken {
    profile: HANDLE,
    token: OwnedHandle,
}

impl Drop for UserToken {
    fn drop(&mut self) {
        if !self.profile.is_null() {
            // SAFETY: `profile` came from LoadUserProfileW for `token`.
            unsafe { UnloadUserProfile(self.token.as_raw_handle(), self.profile) };
        }
    }
}

impl UserToken {
    /// Wraps a primary token handle the caller owns.
    pub fn from_handle(token: OwnedHandle) -> Self {
        Self {
            profile: null_mut(),
            token,
        }
    }

    pub fn handle(&self) -> &OwnedHandle {
        &self.token
    }

    /// The token of the user logged on to `session`. Requires LocalSystem.
    pub fn of_session(session: u32) -> io::Result<Self> {
        let mut token = null_mut();
        // SAFETY: `token` is a valid out pointer.
        check(unsafe { WTSQueryUserToken(session, &mut token) }, "WTSQueryUserToken")?;
        Ok(Self::from_handle(owned(token, "WTSQueryUserToken")?))
    }

    /// An S4U batch logon of the local account `user` with its profile loaded. Requires
    /// LocalSystem (SeTcbPrivilege); needs no password. A batch logon is not UAC-filtered: an
    /// administrator keeps full rights. A restricted (filtered) copy of the token cannot start
    /// processes on the session 0 window station (STATUS_DLL_INIT_FAILED).
    pub fn s4u(user: &str) -> io::Result<Self> {
        let token = s4u_logon(user)?;
        let mut user_name = wide(user);
        // SAFETY: zero is a valid bit pattern for this plain C struct.
        let mut profile: PROFILEINFOW = unsafe { std::mem::zeroed() };
        profile.dwSize = size_of::<PROFILEINFOW>() as u32;
        profile.dwFlags = 1; // PI_NOUI
        profile.lpUserName = user_name.as_mut_ptr();
        // SAFETY: `profile` points at a NUL-terminated user name that outlives the call.
        check(
            unsafe { LoadUserProfileW(token.as_raw_handle(), &mut profile) },
            "LoadUserProfileW",
        )?;
        Ok(Self {
            profile: profile.hProfile,
            token,
        })
    }

    /// The user's default environment (`CreateEnvironmentBlock`).
    pub fn environment(&self) -> io::Result<Vec<(String, String)>> {
        let mut block: *mut c_void = null_mut();
        // SAFETY: `block` is a valid out pointer.
        check(
            unsafe { CreateEnvironmentBlock(&mut block, self.token.as_raw_handle(), 0) },
            "CreateEnvironmentBlock",
        )?;
        let units = block.cast::<u16>();
        let mut length = 0;
        // SAFETY: the block ends with two NUL units.
        unsafe {
            while *units.add(length) != 0 || *units.add(length + 1) != 0 {
                length += 1;
            }
        }
        // SAFETY: `length + 2` units were just read.
        let decoded = decode_environment_block(unsafe { std::slice::from_raw_parts(units, length + 2) });
        // SAFETY: `block` came from CreateEnvironmentBlock.
        unsafe { DestroyEnvironmentBlock(block) };
        decoded.map_err(io::Error::other)
    }
}

fn lsa_string(text: &'static str) -> LSA_STRING {
    LSA_STRING {
        Length: text.len() as u16,
        MaximumLength: text.len() as u16,
        Buffer: text.as_ptr().cast_mut(),
    }
}

fn nt_check(status: i32, context: &str) -> io::Result<()> {
    if status == 0 {
        return Ok(());
    }
    // SAFETY: pure status translation.
    let code = unsafe { LsaNtStatusToWinError(status) };
    let error = io::Error::from_raw_os_error(code as i32);
    Err(io::Error::new(error.kind(), format!("{context}: {error}")))
}

fn s4u_logon(user: &str) -> io::Result<OwnedHandle> {
    let mut lsa = null_mut();
    let mut mode = 0;
    // SAFETY: valid LSA_STRING and out pointers.
    nt_check(
        unsafe { LsaRegisterLogonProcess(&lsa_string("pi-service"), &mut lsa, &mut mode) },
        "LsaRegisterLogonProcess",
    )?;
    let result = s4u_logon_with(lsa, user);
    // SAFETY: `lsa` came from LsaRegisterLogonProcess.
    unsafe { LsaDeregisterLogonProcess(lsa) };
    result
}

fn s4u_logon_with(lsa: HANDLE, user: &str) -> io::Result<OwnedHandle> {
    let mut package = 0;
    // SAFETY: valid handle, LSA_STRING and out pointer.
    nt_check(
        unsafe {
            LsaLookupAuthenticationPackage(lsa, &lsa_string("MICROSOFT_AUTHENTICATION_PACKAGE_V1_0"), &mut package)
        },
        "LsaLookupAuthenticationPackage",
    )?;
    let domain = std::env::var("COMPUTERNAME").map_err(|_| io::Error::other("COMPUTERNAME is not set"))?;
    let logon = S4uLogonBuffer::new(user, &domain);
    // SAFETY: zero is a valid bit pattern for these plain C structs.
    let (mut source, mut logon_id, mut quotas): (TOKEN_SOURCE, LUID, QUOTA_LIMITS) = unsafe { std::mem::zeroed() };
    for (slot, byte) in source.SourceName.iter_mut().zip(b"pi-svc\0\0") {
        *slot = *byte as _;
    }
    // SAFETY: valid out pointer.
    check(
        unsafe { AllocateLocallyUniqueId(&mut source.SourceIdentifier) },
        "AllocateLocallyUniqueId",
    )?;
    let (mut profile, mut profile_length, mut token, mut substatus) = (null_mut(), 0, null_mut(), 0);
    // SAFETY: the logon buffer is self-contained and outlives the call; all out pointers are valid.
    let status = unsafe {
        LsaLogonUser(
            lsa,
            &lsa_string("pi-service"),
            SECURITY_LOGON_TYPE::Batch,
            package,
            logon.as_ptr(),
            logon.byte_len(),
            null(),
            &source,
            &mut profile,
            &mut profile_length,
            &mut logon_id,
            &mut token,
            &mut quotas,
            &mut substatus,
        )
    };
    if !profile.is_null() {
        // SAFETY: LSA allocated `profile`.
        unsafe { LsaFreeReturnBuffer(profile) };
    }
    nt_check(status, &format!("S4U logon of {user}"))?;
    owned(token, "LsaLogonUser token")
}

/// `MSV1_0_S4U_LOGON` followed by the UTF-16 user and domain it points at.
struct S4uLogonBuffer {
    words: Vec<u64>,
    bytes: usize,
}

impl S4uLogonBuffer {
    fn new(user: &str, domain: &str) -> Self {
        let user: Vec<u16> = user.encode_utf16().collect();
        let domain: Vec<u16> = domain.encode_utf16().collect();
        let header = size_of::<MSV1_0_S4U_LOGON>();
        let bytes = header + 2 * (user.len() + domain.len());
        let mut buffer = Self {
            words: vec![0; bytes.div_ceil(8)],
            bytes,
        };
        let base = buffer.words.as_mut_ptr().cast::<u8>();
        // SAFETY: the buffer holds the header and both strings; it is 8-byte aligned.
        unsafe {
            let user_at = base.add(header).cast::<u16>();
            let domain_at = user_at.add(user.len());
            user_at.copy_from_nonoverlapping(user.as_ptr(), user.len());
            domain_at.copy_from_nonoverlapping(domain.as_ptr(), domain.len());
            let logon = base.cast::<MSV1_0_S4U_LOGON>();
            (*logon).MessageType = MsV1_0S4ULogon;
            (*logon).UserPrincipalName = unicode_string(user_at, user.len());
            (*logon).DomainName = unicode_string(domain_at, domain.len());
        }
        buffer
    }

    fn as_ptr(&self) -> *const c_void {
        self.words.as_ptr().cast()
    }

    fn byte_len(&self) -> u32 {
        self.bytes as u32
    }
}

fn unicode_string(buffer: *mut u16, units: usize) -> LSA_UNICODE_STRING {
    LSA_UNICODE_STRING {
        Length: (units * 2) as u16,
        MaximumLength: (units * 2) as u16,
        Buffer: buffer,
    }
}

/// The active console session and its user name (empty at the logon screen).
pub fn console_session() -> Option<(u32, String)> {
    // SAFETY: no arguments.
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    if session == NO_SESSION {
        return None;
    }
    let (mut buffer, mut bytes) = (null_mut(), 0);
    // SAFETY: valid out pointers; a null server handle means this machine.
    if unsafe { WTSQuerySessionInformationW(null_mut(), session, WTSUserName, &mut buffer, &mut bytes) } == 0 {
        return Some((session, String::new()));
    }
    // SAFETY: WTS returned a NUL-terminated UTF-16 string of `bytes` bytes.
    let units = unsafe { std::slice::from_raw_parts(buffer, (bytes as usize / 2).saturating_sub(1)) };
    let user = String::from_utf16_lossy(units);
    // SAFETY: `buffer` came from WTSQuerySessionInformationW.
    unsafe { WTSFreeMemory(buffer.cast()) };
    Some((session, user))
}

/// One running `pi server`.
struct Server {
    target: Target,
    started: Instant,
    process: JobProcess,
    // Dropped after `process` so an S4U profile unloads after the server ends.
    _token: UserToken,
}

struct ServiceLog {
    path: PathBuf,
    file: File,
}

impl ServiceLog {
    fn open(path: &str) -> io::Result<Self> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            path: PathBuf::from(path),
            file,
        })
    }

    fn line(&mut self, message: &str) {
        // A full disk must not stop the supervisor.
        let _ = writeln!(self.file, "{} pi service: {message}", jiff::Timestamp::now());
    }
}

fn launch_server(user: &str, target: Target, log: &ServiceLog) -> io::Result<Server> {
    let token = match target {
        Target::Session(session) => UserToken::of_session(session)?,
        Target::Background => UserToken::s4u(user)?,
    };
    let service_environment: Vec<(String, String)> = std::env::vars().collect();
    let environment = server_environment(token.environment()?, &service_environment);
    let profile = environment
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("USERPROFILE"))
        .map(|(_, value)| PathBuf::from(value))
        .ok_or_else(|| io::Error::other("the user environment has no USERPROFILE"))?;
    let executable = std::env::current_exe()?;
    let command_line = format!("\"{}\" server", executable.display());
    let process = spawn_in_job(
        token.handle(),
        &Launch {
            command_line: &command_line,
            environment: &environment,
            current_dir: &profile,
            log_file: &log.path,
            desktop: matches!(target, Target::Session(_)).then_some(INTERACTIVE_DESKTOP),
        },
    )?;
    Ok(Server {
        target,
        started: Instant::now(),
        process,
        _token: token,
    })
}

fn describe(target: Target) -> String {
    match target {
        Target::Session(session) => format!("session {session}"),
        Target::Background => "session 0 (S4U, no desktop)".to_owned(),
    }
}

/// Set by the control handler; the supervisor polls it.
static STOP: Mutex<bool> = Mutex::new(false);
static STOP_CHANGED: Condvar = Condvar::new();

fn wait_for_stop(timeout: Duration) -> bool {
    let stop = STOP.lock().expect("service stop lock");
    let (stop, _) = STOP_CHANGED
        .wait_timeout_while(stop, timeout, |stop| !*stop)
        .expect("service stop lock");
    *stop
}

fn observe(server: Option<&Server>, launch_failed: bool, log: &mut ServiceLog) -> ChildState {
    if launch_failed {
        return ChildState::Exited {
            ran_for: Duration::ZERO,
        };
    }
    let Some(running) = server else {
        return ChildState::None;
    };
    match running.process.exit_code() {
        None => ChildState::Running(running.target),
        Some(code) => {
            log.line(&format!("server pid {} exited with code {code}", running.process.pid()));
            ChildState::Exited {
                ran_for: running.started.elapsed(),
            }
        }
    }
}

fn supervise(args: &ServiceArgs, log: &mut ServiceLog) {
    let mut supervisor = Supervisor::new();
    let mut server: Option<Server> = None;
    let mut launch_failed = false;
    log.line(&format!("started for user {}", args.user));
    loop {
        let console = console_session();
        let desired = desired_target(&args.user, console.as_ref().map(|(id, user)| (*id, user.as_str())));
        let state = observe(server.as_ref(), std::mem::take(&mut launch_failed), log);
        match supervisor.next_action(Instant::now(), desired, state) {
            Action::Wait => {}
            Action::Switch { from, to } => {
                log.line(&format!("moving server from {} to {}", describe(from), describe(to)));
                if let Some(running) = server.take() {
                    running.process.terminate();
                }
            }
            Action::Reap { delay } => {
                if let Some(exited) = server.take() {
                    exited.process.terminate();
                }
                log.line(&format!("restarting in {}s", delay.as_secs()));
            }
            Action::Launch(target) => match launch_server(&args.user, target, log) {
                Ok(started) => {
                    log.line(&format!(
                        "server pid {} running in {}",
                        started.process.pid(),
                        describe(target)
                    ));
                    server = Some(started);
                }
                Err(error) => {
                    log.line(&format!("launch in {} failed: {error}", describe(target)));
                    launch_failed = true;
                }
            },
        }
        if wait_for_stop(POLL_INTERVAL) {
            break;
        }
    }
    if let Some(running) = server.take() {
        log.line(&format!("stopping server pid {}", running.process.pid()));
        running.process.terminate();
    }
    log.line("stopped");
}

static ARGS: OnceLock<ServiceArgs> = OnceLock::new();
static STATUS: OnceLock<usize> = OnceLock::new();

fn report_status(state: u32, exit_code: u32) {
    let Some(handle) = STATUS.get() else {
        return;
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            STOP_WAIT_MS + 5_000
        } else {
            0
        },
    };
    // SAFETY: `handle` came from RegisterServiceCtrlHandlerExW.
    unsafe { SetServiceStatus(*handle as SERVICE_STATUS_HANDLE, &status) };
}

unsafe extern "system" fn control_handler(control: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report_status(SERVICE_STOP_PENDING, NO_ERROR);
            *STOP.lock().expect("service stop lock") = true;
            STOP_CHANGED.notify_all();
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_argc: u32, argv: *mut *mut u16) {
    // SAFETY: the SCM passes the service name as argv[0].
    let name = unsafe { *argv };
    // SAFETY: `name` is the NUL-terminated service name; the handler is a static function.
    let handle = unsafe { RegisterServiceCtrlHandlerExW(name, Some(control_handler), null()) };
    if handle.is_null() {
        return;
    }
    let _ = STATUS.set(handle as usize);
    let args = ARGS.get().expect("service arguments are set before dispatch");
    match ServiceLog::open(&args.log_file) {
        Ok(mut log) => {
            report_status(SERVICE_RUNNING, NO_ERROR);
            supervise(args, &mut log);
            report_status(SERVICE_STOPPED, NO_ERROR);
        }
        Err(error) => report_status(SERVICE_STOPPED, error.raw_os_error().unwrap_or(1) as u32),
    }
}

/// Runs the service control dispatcher until the service stops. Returns the process exit code.
pub fn run_service(args: ServiceArgs) -> i32 {
    let _ = ARGS.set(args);
    let mut name = wide("");
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table is NUL-terminated and outlives the dispatcher.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        eprintln!(
            "pi server: {}; --windows-service runs only under the Service Control Manager",
            last_error("StartServiceCtrlDispatcherW")
        );
        return 1;
    }
    0
}

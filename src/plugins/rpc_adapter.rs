//! Optional multi-language async multiplexed subprocess plugin adapter (Phase 2a).
//!
//! Communicates with an out-of-process plugin over anonymous pipes using a length-prefixed
//! `[u32_le][JSON-RPC 2.0]` wire framing protocol:
//! - Full-duplex split writer/reader/stderr OS threads with per-request `oneshot` routing and a
//!   bounded `broadcast` channel for unsolicited notifications (zero single-mutex HOL blocking).
//! - Race-free Windows process spawning via `CreateProcessW(CREATE_SUSPENDED | CREATE_NO_WINDOW)`,
//!   immediate `AssignProcessToJobObject` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE |
//!   JOB_OBJECT_LIMIT_JOB_MEMORY` (bounding the entire process tree including grandchildren),
//!   and only then `ResumeThread`.
//! - Non-inheritable parent pipe ends, explicit trust confirmation gate, Safe Mode bypass check,
//!   bounded `4 KiB` stderr draining, and automatic self-terminating idle auto-sleep/reclaim.

use crate::am_agent::AgentTrackInput;
use crate::backends::{
    BackendAuthInput, BackendAuthStatus, BackendCapabilities, BackendFetchContext, BackendId,
    BoxFuture, HomePageData, MusicBackend, PlayHistoryBundle, PlaybackBackend, PlatformCard,
    PlatformDetail, PlatformSearchResult, ResolvedAudioStream, StreamResolveRequest, TrackRecord,
    TransportControlRequest,
};
use crate::smtc::SmtcState;
use crate::theme::Color;
use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as TokioMutex};

/// Maximum permitted JSON-RPC payload length per wire frame (8 MiB).
pub const MAX_RPC_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Default job-wide memory limit across the plugin process tree (256 MiB).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 256 * 1024 * 1024;
/// Default inactivity window after which an idle subprocess plugin is terminated and reclaimed.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Default per-call RPC timeout.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);

const WRITE_CHANNEL_CAPACITY: usize = 128;
const NOTIFICATION_CHANNEL_CAPACITY: usize = 256;
const MAX_STDERR_LINE_BYTES: usize = 4 * 1024;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;

const SAFE_MODE_INHERIT: u8 = 0;
const SAFE_MODE_FORCE_OFF: u8 = 1;
const SAFE_MODE_FORCE_ON: u8 = 2;

static MONO_EPOCH: Lazy<Instant> = Lazy::new(Instant::now);

#[inline]
fn monotonic_now_ms() -> u64 {
    MONO_EPOCH.elapsed().as_millis().min(u64::MAX as u128) as u64
}

/// Errors produced by the subprocess JSON-RPC plugin transport and lifecycle gate.
#[derive(Clone, Debug, PartialEq)]
pub enum RpcError {
    Untrusted,
    SafeModeBypassed,
    SpawnFailed(String),
    Io(String),
    Protocol(String),
    Timeout,
    Disconnected,
    Remote {
        code: i64,
        message: String,
        data: Option<Value>,
    },
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untrusted => f.write_str("subprocess plugin has not been trusted by the user"),
            Self::SafeModeBypassed => {
                f.write_str("subprocess plugin execution is bypassed while Safe Mode is active")
            }
            Self::SpawnFailed(msg) => write!(f, "failed to spawn subprocess plugin: {msg}"),
            Self::Io(msg) => write!(f, "subprocess RPC I/O error: {msg}"),
            Self::Protocol(msg) => write!(f, "subprocess RPC protocol error: {msg}"),
            Self::Timeout => f.write_str("subprocess RPC call timed out"),
            Self::Disconnected => f.write_str("subprocess plugin disconnected"),
            Self::Remote { code, message, .. } => {
                write!(f, "remote RPC error ({code}): {message}")
            }
        }
    }
}

impl std::error::Error for RpcError {}

/// Unsolicited JSON-RPC 2.0 notification emitted by a subprocess plugin (`method` without `id`,
/// or `id: null`).
#[derive(Clone, Debug, PartialEq)]
pub struct RpcNotification {
    pub plugin_id: String,
    pub method: String,
    pub params: Option<Value>,
}

/// Encodes `payload` into a `[u32_le][payload]` wire frame, rejecting empty or oversized frames.
pub fn encode_rpc_frame(payload: &[u8]) -> Result<Vec<u8>, RpcError> {
    if payload.is_empty() {
        return Err(RpcError::Protocol(
            "RPC frame payload must not be empty".to_string(),
        ));
    }
    if payload.len() > MAX_RPC_FRAME_BYTES {
        return Err(RpcError::Protocol(format!(
            "RPC frame payload length {} exceeds maximum {}",
            payload.len(),
            MAX_RPC_FRAME_BYTES
        )));
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Reads a single `[u32_le][payload]` frame from `reader`.
///
/// Returns `Ok(None)` on a clean EOF at byte 0 of the header. Validates the length prefix against
/// `1..=MAX_RPC_FRAME_BYTES` **before** allocating the payload buffer.
pub fn read_rpc_frame<R: Read>(reader: &mut R) -> Result<Option<Vec<u8>>, RpcError> {
    let mut header = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        match reader.read(&mut header[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(RpcError::Io(
                    "unexpected EOF while reading RPC frame header".to_string(),
                ));
            }
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(RpcError::Io(e.to_string())),
        }
    }

    let len = u32::from_le_bytes(header) as usize;
    if len == 0 {
        return Err(RpcError::Protocol(
            "received empty (0-byte) RPC frame".to_string(),
        ));
    }
    if len > MAX_RPC_FRAME_BYTES {
        return Err(RpcError::Protocol(format!(
            "RPC frame length {len} exceeds maximum {MAX_RPC_FRAME_BYTES}"
        )));
    }

    let mut payload = vec![0u8; len];
    if let Err(e) = reader.read_exact(&mut payload) {
        return Err(RpcError::Io(e.to_string()));
    }
    Ok(Some(payload))
}

fn encode_request_frame(id: u64, method: &str, params: Value) -> Result<Vec<u8>, RpcError> {
    let envelope = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let bytes = serde_json::to_vec(&envelope)
        .map_err(|e| RpcError::Protocol(format!("failed to serialize RPC request: {e}")))?;
    encode_rpc_frame(&bytes)
}

fn encode_notification_frame(method: &str, params: Value) -> Result<Vec<u8>, RpcError> {
    let envelope = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    let bytes = serde_json::to_vec(&envelope)
        .map_err(|e| RpcError::Protocol(format!("failed to serialize RPC notification: {e}")))?;
    encode_rpc_frame(&bytes)
}

// ============================================================================
// Platform Process & Job Object Management
// ============================================================================

struct SpawnedProcess {
    process: LiveProcess,
    stdin_write: File,
    stdout_read: File,
    stderr_read: File,
}

#[cfg(windows)]
mod win_proc {
    use super::{RpcError, SpawnedProcess};
    use std::ffi::{c_void, OsStr};
    use std::fs::File;
    use std::io;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::ptr;
    use std::sync::Mutex;

    type Handle = *mut c_void;

    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const WAIT_OBJECT_0: u32 = 0;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;

    /// Serializes pipe creation (`bInheritHandle = 1`) through `CreateProcessW` so concurrent
    /// plugin spawns cannot accidentally inherit each other's still-inheritable pipe ends.
    static SPAWN_INHERIT_LOCK: Mutex<()> = Mutex::new(());

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: Handle,
        h_std_output: Handle,
        h_std_error: Handle,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: Handle,
        h_thread: Handle,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = {
        assert!(size_of::<JobObjectBasicLimitInformation>() == 64);
        assert!(size_of::<IoCounters>() == 48);
        assert!(size_of::<JobObjectExtendedLimitInformation>() == 144);
        assert!(size_of::<SecurityAttributes>() == 24);
        assert!(size_of::<StartupInfoW>() == 104);
        assert!(size_of::<ProcessInformation>() == 24);
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_information_class: u32,
            lp_job_object_information: *mut c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> i32;
        fn TerminateJobObject(h_job: Handle, u_exit_code: u32) -> i32;
        fn CreatePipe(
            h_read_pipe: *mut Handle,
            h_write_pipe: *mut Handle,
            lp_pipe_attributes: *const SecurityAttributes,
            n_size: u32,
        ) -> i32;
        fn SetHandleInformation(h_object: Handle, dw_mask: u32, dw_flags: u32) -> i32;
        fn CreateProcessW(
            lp_application_name: *const u16,
            lp_command_line: *mut u16,
            lp_process_attributes: *const SecurityAttributes,
            lp_thread_attributes: *const SecurityAttributes,
            b_inherit_handles: i32,
            dw_creation_flags: u32,
            lp_environment: *const c_void,
            lp_current_directory: *const u16,
            lp_startup_info: *const StartupInfoW,
            lp_process_information: *mut ProcessInformation,
        ) -> i32;
        fn ResumeThread(h_thread: Handle) -> u32;
        fn TerminateProcess(h_process: Handle, u_exit_code: u32) -> i32;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    struct OwnedHandle(Handle);

    // SAFETY: Win32 kernel job/process/pipe handles are safe to transfer and reference across threads.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl OwnedHandle {
        fn is_valid_raw(h: Handle) -> bool {
            !h.is_null() && h != INVALID_HANDLE_VALUE
        }

        fn from_raw(h: Handle) -> Option<Self> {
            Self::is_valid_raw(h).then_some(Self(h))
        }

        fn raw(&self) -> Handle {
            self.0
        }

        fn into_raw(mut self) -> Handle {
            let h = self.0;
            self.0 = ptr::null_mut();
            h
        }

        fn into_file(self) -> File {
            let raw = self.into_raw();
            // SAFETY: `self` exclusively owns a valid kernel pipe handle now transferred to `File`.
            unsafe { File::from_raw_handle(raw) }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if Self::is_valid_raw(self.0) {
                // SAFETY: `self.0` is an exclusively owned valid Win32 handle.
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    pub(super) struct LiveProcess {
        job: OwnedHandle,
        process: OwnedHandle,
        pid: u32,
    }

    impl LiveProcess {
        pub(super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(super) fn terminate(&self) {
            // SAFETY: Both handles remain valid for the entire lifetime of `self`.
            unsafe {
                TerminateJobObject(self.job.raw(), 1);
                TerminateProcess(self.process.raw(), 1);
            }
        }

        pub(super) fn has_exited(&self) -> bool {
            // SAFETY: `self.process` is a valid process handle alive for the call.
            unsafe { WaitForSingleObject(self.process.raw(), 0) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for LiveProcess {
        fn drop(&mut self) {
            self.terminate();
            // `job` drops first (triggering `KILL_ON_JOB_CLOSE`), followed by `process`.
        }
    }

    fn encode_wide_no_nul(s: &OsStr, label: &str) -> Result<Vec<u16>, RpcError> {
        let wide: Vec<u16> = s.encode_wide().collect();
        if wide.contains(&0) {
            return Err(RpcError::SpawnFailed(format!(
                "{label} contains an embedded NUL character"
            )));
        }
        Ok(wide)
    }

    fn needs_windows_quotes(units: &[u16]) -> bool {
        units.is_empty()
            || units.iter().any(|&u| {
                u == b' ' as u16
                    || u == b'\t' as u16
                    || u == b'"' as u16
                    || u == b'\n' as u16
                    || u == b'\r' as u16
                    || u == 0x000b
                    || u == 0x000c
            })
    }

    /// Formats `executable` and `args` into a NUL-terminated UTF-16 Windows command line obeying
    /// `CommandLineToArgvW` quoting and backslash-escaping rules.
    pub(super) fn build_windows_cmdline(
        executable: &OsStr,
        args: &[String],
    ) -> Result<Vec<u16>, RpcError> {
        let exe_units = encode_wide_no_nul(executable, "executable path")?;
        if exe_units.is_empty() {
            return Err(RpcError::SpawnFailed(
                "executable path must not be empty".to_string(),
            ));
        }
        if exe_units.contains(&(b'"' as u16)) {
            return Err(RpcError::SpawnFailed(
                "executable path must not contain '\"'".to_string(),
            ));
        }

        let mut out = Vec::with_capacity(exe_units.len() + 32);
        // Always quote argv[0] so `CreateProcessW` parses paths containing spaces unambiguously.
        out.push(b'"' as u16);
        out.extend_from_slice(&exe_units);
        out.push(b'"' as u16);

        for arg in args {
            let units = encode_wide_no_nul(OsStr::new(arg), "argument")?;
            out.push(b' ' as u16);
            if !needs_windows_quotes(&units) {
                out.extend_from_slice(&units);
                continue;
            }
            out.push(b'"' as u16);
            let mut backslashes = 0usize;
            for u in units {
                if u == b'\\' as u16 {
                    backslashes += 1;
                } else if u == b'"' as u16 {
                    for _ in 0..(backslashes * 2 + 1) {
                        out.push(b'\\' as u16);
                    }
                    out.push(b'"' as u16);
                    backslashes = 0;
                } else {
                    for _ in 0..backslashes {
                        out.push(b'\\' as u16);
                    }
                    backslashes = 0;
                    out.push(u);
                }
            }
            for _ in 0..(backslashes * 2) {
                out.push(b'\\' as u16);
            }
            out.push(b'"' as u16);
        }

        out.push(0);
        Ok(out)
    }

    fn create_inheritable_pipe() -> Result<(OwnedHandle, OwnedHandle), RpcError> {
        let sa = SecurityAttributes {
            n_length: size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: ptr::null_mut(),
            b_inherit_handle: 1,
        };
        let mut read_raw: Handle = ptr::null_mut();
        let mut write_raw: Handle = ptr::null_mut();
        // SAFETY: Output pointers and `sa` are valid and properly aligned.
        let ok = unsafe { CreatePipe(&mut read_raw, &mut write_raw, &sa, 0) };
        if ok == 0 {
            return Err(RpcError::SpawnFailed(format!(
                "CreatePipe failed: {}",
                io::Error::last_os_error()
            )));
        }
        let read_h = OwnedHandle::from_raw(read_raw)
            .ok_or_else(|| RpcError::SpawnFailed("CreatePipe returned invalid read handle".into()))?;
        let write_h = OwnedHandle::from_raw(write_raw).ok_or_else(|| {
            RpcError::SpawnFailed("CreatePipe returned invalid write handle".into())
        })?;
        Ok((read_h, write_h))
    }

    fn clear_inherit(handle: &OwnedHandle, label: &str) -> Result<(), RpcError> {
        // SAFETY: `handle` is a valid owned pipe handle.
        let ok = unsafe { SetHandleInformation(handle.raw(), HANDLE_FLAG_INHERIT, 0) };
        if ok == 0 {
            return Err(RpcError::SpawnFailed(format!(
                "SetHandleInformation({label}) failed: {}",
                io::Error::last_os_error()
            )));
        }
        Ok(())
    }

    fn create_job_object(memory_limit_bytes: usize) -> Result<OwnedHandle, RpcError> {
        // SAFETY: Creating an unnamed default-security job object.
        let raw = unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) };
        let job = OwnedHandle::from_raw(raw).ok_or_else(|| {
            RpcError::SpawnFailed(format!(
                "CreateJobObjectW failed: {}",
                io::Error::last_os_error()
            ))
        })?;

        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if memory_limit_bytes > 0 {
            info.basic_limit_information.limit_flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.job_memory_limit = memory_limit_bytes;
        }

        // SAFETY: `info` matches `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` layout and size.
        let ok = unsafe {
            SetInformationJobObject(
                job.raw(),
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&mut info as *mut JobObjectExtendedLimitInformation).cast::<c_void>(),
                size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok == 0 {
            return Err(RpcError::SpawnFailed(format!(
                "SetInformationJobObject failed: {}",
                io::Error::last_os_error()
            )));
        }
        Ok(job)
    }

    pub(super) fn spawn_in_job(
        executable: &Path,
        args: &[String],
        working_dir: Option<&Path>,
        memory_limit_bytes: usize,
    ) -> Result<SpawnedProcess, RpcError> {
        let mut cmdline = build_windows_cmdline(executable.as_os_str(), args)?;
        let app_name = if executable.is_file() {
            let mut w = encode_wide_no_nul(executable.as_os_str(), "executable path")?;
            w.push(0);
            Some(w)
        } else {
            None
        };
        let cwd_wide = match working_dir {
            Some(dir) => {
                let mut w = encode_wide_no_nul(dir.as_os_str(), "working directory")?;
                w.push(0);
                Some(w)
            }
            None => None,
        };

        let job = create_job_object(memory_limit_bytes)?;

        let (stdin_write, stdout_read, stderr_read, proc_handle, thread_handle, pid) = {
            let _inherit_guard = SPAWN_INHERIT_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());

            let (stdin_read, stdin_write) = create_inheritable_pipe()?;
            clear_inherit(&stdin_write, "stdin_write")?;

            let (stdout_read, stdout_write) = create_inheritable_pipe()?;
            clear_inherit(&stdout_read, "stdout_read")?;

            let (stderr_read, stderr_write) = create_inheritable_pipe()?;
            clear_inherit(&stderr_read, "stderr_read")?;

            // SAFETY: All-zero initialization is valid for `StartupInfoW` and `ProcessInformation`.
            let mut si: StartupInfoW = unsafe { zeroed() };
            si.cb = size_of::<StartupInfoW>() as u32;
            si.dw_flags = STARTF_USESTDHANDLES;
            si.h_std_input = stdin_read.raw();
            si.h_std_output = stdout_write.raw();
            si.h_std_error = stderr_write.raw();

            let mut pi: ProcessInformation = unsafe { zeroed() };

            // SAFETY: Buffers are NUL-terminated and live across the call; `cmdline` is mutable.
            let ok = unsafe {
                CreateProcessW(
                    app_name.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
                    cmdline.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    ptr::null(),
                    cwd_wide.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
                    &si,
                    &mut pi,
                )
            };
            if ok == 0 {
                return Err(RpcError::SpawnFailed(format!(
                    "CreateProcessW({}) failed: {}",
                    executable.display(),
                    io::Error::last_os_error()
                )));
            }

            // Close child pipe ends in the parent immediately after `CreateProcessW`.
            drop(stdin_read);
            drop(stdout_write);
            drop(stderr_write);

            let proc_handle = OwnedHandle::from_raw(pi.h_process).ok_or_else(|| {
                RpcError::SpawnFailed("CreateProcessW returned invalid process handle".into())
            })?;
            let thread_handle = OwnedHandle::from_raw(pi.h_thread).ok_or_else(|| {
                // SAFETY: `proc_handle` is valid; terminate since we cannot resume its main thread.
                unsafe {
                    TerminateProcess(proc_handle.raw(), 1);
                }
                RpcError::SpawnFailed("CreateProcessW returned invalid thread handle".into())
            })?;

            (
                stdin_write,
                stdout_read,
                stderr_read,
                proc_handle,
                thread_handle,
                pi.dw_process_id,
            )
        };

        // Bind the suspended process to the Job Object BEFORE resuming its main thread so no
        // user code or grandchild process can ever escape the job.
        // SAFETY: Both `job` and `proc_handle` are valid owned handles.
        let assigned = unsafe { AssignProcessToJobObject(job.raw(), proc_handle.raw()) };
        if assigned == 0 {
            let err = io::Error::last_os_error();
            // SAFETY: Kill the suspended child immediately so it cannot linger unmanaged.
            unsafe {
                TerminateProcess(proc_handle.raw(), 1);
            }
            return Err(RpcError::SpawnFailed(format!(
                "AssignProcessToJobObject failed: {err}"
            )));
        }

        // SAFETY: `thread_handle` is the valid primary thread of the newly assigned child.
        let prev_suspend = unsafe { ResumeThread(thread_handle.raw()) };
        if prev_suspend == u32::MAX {
            let err = io::Error::last_os_error();
            // SAFETY: Kill the child immediately if resuming its primary thread fails.
            unsafe {
                TerminateJobObject(job.raw(), 1);
                TerminateProcess(proc_handle.raw(), 1);
            }
            return Err(RpcError::SpawnFailed(format!(
                "ResumeThread failed: {err}"
            )));
        }

        drop(thread_handle);

        Ok(SpawnedProcess {
            process: LiveProcess {
                job,
                process: proc_handle,
                pid,
            },
            stdin_write: stdin_write.into_file(),
            stdout_read: stdout_read.into_file(),
            stderr_read: stderr_read.into_file(),
        })
    }
}

#[cfg(not(windows))]
mod win_proc {
    use super::{RpcError, SpawnedProcess};
    use std::path::Path;

    pub(super) struct LiveProcess;

    impl LiveProcess {
        pub(super) fn pid(&self) -> u32 {
            0
        }

        pub(super) fn terminate(&self) {}

        pub(super) fn has_exited(&self) -> bool {
            true
        }
    }

    pub(super) fn spawn_in_job(
        _executable: &Path,
        _args: &[String],
        _working_dir: Option<&Path>,
        _memory_limit_bytes: usize,
    ) -> Result<SpawnedProcess, RpcError> {
        Err(RpcError::SpawnFailed(
            "subprocess RPC plugin adapter is only supported on Windows".to_string(),
        ))
    }
}

use win_proc::LiveProcess;

// ============================================================================
// Live Multiplexed Session
// ============================================================================

type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>;
type SessionSlot = Arc<StdMutex<Option<Arc<LiveSession>>>>;

struct SessionShared {
    session_id: u64,
    plugin_id: String,
    alive: AtomicBool,
    in_flight: AtomicUsize,
    last_activity_ms: AtomicU64,
    pending: StdMutex<PendingMap>,
    notify_tx: broadcast::Sender<RpcNotification>,
    session_slot: Weak<StdMutex<Option<Arc<LiveSession>>>>,
}

impl SessionShared {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn touch(&self) {
        self.last_activity_ms
            .store(monotonic_now_ms(), Ordering::Release);
    }

    fn pending_count(&self) -> usize {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn mark_dead_and_drain(&self, err: RpcError) {
        self.alive.store(false, Ordering::Release);
        let drained: Vec<oneshot::Sender<Result<Value, RpcError>>> = {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.send(Err(err.clone()));
        }
    }

    fn detach_from_slot_and_close(&self, err: RpcError) {
        self.mark_dead_and_drain(err);
        let Some(slot) = self.session_slot.upgrade() else {
            return;
        };
        let removed = {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .as_ref()
                .is_some_and(|s| s.shared.session_id == self.session_id)
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(session) = removed {
            session.close_now();
            drop(session);
        }
    }
}

struct LiveSession {
    shared: Arc<SessionShared>,
    write_tx: mpsc::Sender<Vec<u8>>,
    process: LiveProcess,
}

impl LiveSession {
    fn close_now(&self) {
        self.shared.mark_dead_and_drain(RpcError::Disconnected);
        self.process.terminate();
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.close_now();
    }
}

/// RAII guard tracking an in-flight RPC call and ensuring its `pending` map entry is removed on
/// timeout, cancellation, write failure, or panic.
struct CallGuard {
    session: Arc<LiveSession>,
    pending_id: Option<u64>,
}

impl CallGuard {
    fn new(session: Arc<LiveSession>) -> Self {
        Self {
            session,
            pending_id: None,
        }
    }

    fn arm_pending(&mut self, id: u64) {
        self.pending_id = Some(id);
    }

    fn disarm_pending(&mut self) {
        self.pending_id = None;
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if let Some(id) = self.pending_id.take() {
            let mut map = self
                .session
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.remove(&id);
        }
        // Refresh activity timestamp BEFORE decrementing `in_flight` so `reap_if_idle` can never
        // observe `in_flight == 0` paired with a stale pre-call timestamp.
        self.session.shared.touch();
        self.session
            .shared
            .in_flight
            .fetch_sub(1, Ordering::Release);
    }
}

fn short_thread_suffix(plugin_id: &str) -> String {
    let mut out = String::with_capacity(plugin_id.len().min(32));
    for ch in plugin_id.chars() {
        if out.len() >= 32 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("plugin");
    }
    out
}

fn run_writer_loop(
    shared: Arc<SessionShared>,
    mut stdin_file: File,
    mut rx: mpsc::Receiver<Vec<u8>>,
) {
    while let Some(frame) = rx.blocking_recv() {
        if !shared.is_alive() {
            break;
        }
        if stdin_file.write_all(&frame).is_err() || stdin_file.flush().is_err() {
            shared.detach_from_slot_and_close(RpcError::Disconnected);
            return;
        }
    }
    // `write_tx` was dropped (session shutting down) or session already marked dead.
}

fn dispatch_incoming_payload(shared: &SessionShared, payload: &[u8]) {
    let parsed: Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => {
            crate::logger::warn(
                "plugins.rpc",
                &format!(
                    "[{}] dropping malformed JSON-RPC frame: {e}",
                    shared.plugin_id
                ),
            );
            return;
        }
    };
    let Value::Object(mut map) = parsed else {
        crate::logger::warn(
            "plugins.rpc",
            &format!("[{}] dropping non-object JSON-RPC frame", shared.plugin_id),
        );
        return;
    };
    if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        crate::logger::warn(
            "plugins.rpc",
            &format!(
                "[{}] dropping frame with invalid or missing jsonrpc version",
                shared.plugin_id
            ),
        );
        return;
    }

    let id_val = map.get("id");
    let has_non_null_id = id_val.is_some_and(|v| !v.is_null());
    if !has_non_null_id {
        if let Some(method) = map.remove("method").and_then(|v| v.as_str().map(str::to_string)) {
            let params = map.remove("params");
            shared.touch();
            let _ = shared.notify_tx.send(RpcNotification {
                plugin_id: shared.plugin_id.clone(),
                method,
                params,
            });
        } else {
            crate::logger::warn(
                "plugins.rpc",
                &format!(
                    "[{}] dropping JSON-RPC frame without id or method",
                    shared.plugin_id
                ),
            );
        }
        return;
    }

    let Some(id) = id_val.and_then(Value::as_u64) else {
        crate::logger::warn(
            "plugins.rpc",
            &format!(
                "[{}] dropping JSON-RPC response with non-u64 id",
                shared.plugin_id
            ),
        );
        return;
    };

    let sender = {
        let mut pending = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.remove(&id)
    };
    shared.touch();

    let Some(tx) = sender else {
        // Response arrived after the caller timed out or was cancelled.
        return;
    };

    let outcome = match map.remove("error") {
        Some(err_val) if !err_val.is_null() => match err_val {
            Value::Object(mut err_obj) => {
                let code = err_obj.get("code").and_then(Value::as_i64);
                let message = err_obj
                    .remove("message")
                    .and_then(|v| v.as_str().map(str::to_string));
                match (code, message) {
                    (Some(code), Some(message)) => Err(RpcError::Remote {
                        code,
                        message,
                        data: err_obj.remove("data"),
                    }),
                    _ => Err(RpcError::Protocol(
                        "JSON-RPC error object missing integer code or string message".to_string(),
                    )),
                }
            }
            _ => Err(RpcError::Protocol(
                "JSON-RPC error field must be an object".to_string(),
            )),
        },
        _ => match map.remove("result") {
            Some(result) => Ok(result),
            None => Err(RpcError::Protocol(
                "JSON-RPC response missing both result and error".to_string(),
            )),
        },
    };
    let _ = tx.send(outcome);
}

fn run_reader_loop(shared: Arc<SessionShared>, mut stdout_file: File) {
    loop {
        match read_rpc_frame(&mut stdout_file) {
            Ok(Some(payload)) => dispatch_incoming_payload(&shared, &payload),
            Ok(None) | Err(RpcError::Io(_)) => {
                shared.detach_from_slot_and_close(RpcError::Disconnected);
                return;
            }
            Err(err) => {
                crate::logger::warn(
                    "plugins.rpc",
                    &format!(
                        "[{}] framing violation, closing subprocess session: {err}",
                        shared.plugin_id
                    ),
                );
                shared.detach_from_slot_and_close(err);
                return;
            }
        }
    }
}

fn emit_stderr_line(plugin_id: &str, line: &[u8], truncated: bool) {
    if line.is_empty() && !truncated {
        return;
    }
    let text = String::from_utf8_lossy(line);
    if truncated {
        crate::logger::warn(
            "plugins.rpc",
            &format!("[{plugin_id}][stderr] {text}... (truncated at {MAX_STDERR_LINE_BYTES}B)"),
        );
    } else {
        crate::logger::warn("plugins.rpc", &format!("[{plugin_id}][stderr] {text}"));
    }
}

fn run_stderr_loop(plugin_id: String, mut stderr_file: File) {
    let mut read_buf = [0u8; 1024];
    let mut line = Vec::with_capacity(256);
    let mut truncated = false;
    loop {
        match stderr_file.read(&mut read_buf) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &read_buf[..n] {
                    if b == b'\n' {
                        emit_stderr_line(&plugin_id, &line, truncated);
                        line.clear();
                        truncated = false;
                    } else if b != b'\r' {
                        if line.len() < MAX_STDERR_LINE_BYTES {
                            line.push(b);
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    emit_stderr_line(&plugin_id, &line, truncated);
}

fn spawn_session_blocking(
    config: &RpcPluginConfig,
    session_id: u64,
    notify_tx: broadcast::Sender<RpcNotification>,
    session_slot: Weak<StdMutex<Option<Arc<LiveSession>>>>,
) -> Result<Arc<LiveSession>, RpcError> {
    let spawned = win_proc::spawn_in_job(
        &config.executable,
        &config.args,
        config.working_dir.as_deref(),
        config.memory_limit_bytes,
    )?;

    let (write_tx, write_rx) = mpsc::channel(WRITE_CHANNEL_CAPACITY);
    let shared = Arc::new(SessionShared {
        session_id,
        plugin_id: config.plugin_id.clone(),
        alive: AtomicBool::new(true),
        in_flight: AtomicUsize::new(0),
        last_activity_ms: AtomicU64::new(monotonic_now_ms()),
        pending: StdMutex::new(HashMap::new()),
        notify_tx,
        session_slot,
    });

    let suffix = short_thread_suffix(&config.plugin_id);
    let SpawnedProcess {
        process,
        stdin_write,
        stdout_read,
        stderr_read,
    } = spawned;

    let session = Arc::new(LiveSession {
        shared: Arc::clone(&shared),
        write_tx,
        process,
    });

    let wr_shared = Arc::clone(&shared);
    if let Err(e) = std::thread::Builder::new()
        .name(format!("amlight-rpc-wr-{suffix}"))
        .spawn(move || run_writer_loop(wr_shared, stdin_write, write_rx))
    {
        session.close_now();
        return Err(RpcError::SpawnFailed(format!(
            "failed to spawn writer thread: {e}"
        )));
    }

    let rd_shared = Arc::clone(&shared);
    if let Err(e) = std::thread::Builder::new()
        .name(format!("amlight-rpc-rd-{suffix}"))
        .spawn(move || run_reader_loop(rd_shared, stdout_read))
    {
        session.close_now();
        return Err(RpcError::SpawnFailed(format!(
            "failed to spawn reader thread: {e}"
        )));
    }

    let err_id = config.plugin_id.clone();
    if let Err(e) = std::thread::Builder::new()
        .name(format!("amlight-rpc-err-{suffix}"))
        .spawn(move || run_stderr_loop(err_id, stderr_read))
    {
        session.close_now();
        return Err(RpcError::SpawnFailed(format!(
            "failed to spawn stderr thread: {e}"
        )));
    }

    Ok(session)
}

fn spawn_session_idle_reaper(
    session_slot: Weak<StdMutex<Option<Arc<LiveSession>>>>,
    session_id: u64,
    idle_timeout: Duration,
) {
    if idle_timeout.is_zero() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let idle_ms = idle_timeout.as_millis().min(u64::MAX as u128) as u64;
    handle.spawn(async move {
        let mut sleep_dur = idle_timeout;
        loop {
            tokio::time::sleep(sleep_dur).await;
            let Some(slot) = session_slot.upgrade() else {
                return;
            };
            let (to_close, next_wait) = {
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                let Some(ref s) = *guard else {
                    return;
                };
                if s.shared.session_id != session_id || !s.shared.is_alive() {
                    return;
                }
                if s.shared.in_flight.load(Ordering::Acquire) > 0 {
                    (
                        None,
                        idle_timeout.clamp(Duration::from_millis(10), Duration::from_secs(5)),
                    )
                } else {
                    let elapsed = monotonic_now_ms()
                        .saturating_sub(s.shared.last_activity_ms.load(Ordering::Acquire));
                    if elapsed >= idle_ms {
                        s.shared.alive.store(false, Ordering::Release);
                        (guard.take(), Duration::ZERO)
                    } else {
                        (None, Duration::from_millis((idle_ms - elapsed).max(5)))
                    }
                }
            };
            if let Some(dead) = to_close {
                dead.close_now();
                drop(dead);
                return;
            }
            sleep_dur = next_wait;
        }
    });
}

// ============================================================================
// Public Client Configuration & RPC Client
// ============================================================================

/// Configuration for a subprocess JSON-RPC plugin client.
#[derive(Clone, Debug)]
pub struct RpcPluginConfig {
    pub plugin_id: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub memory_limit_bytes: usize,
    pub idle_timeout: Duration,
    pub default_call_timeout: Duration,
}

impl RpcPluginConfig {
    pub fn new(plugin_id: impl Into<String>, executable: impl Into<PathBuf>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            executable: executable.into(),
            args: Vec::new(),
            working_dir: None,
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            default_call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }

    /// Builds an `RpcPluginConfig` from a discovered `PluginManifest` and its root directory.
    pub fn from_manifest(
        manifest: &crate::plugins::PluginManifest,
        plugin_dir: &Path,
    ) -> Result<Self, RpcError> {
        let raw_cmd = manifest
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                RpcError::SpawnFailed(format!(
                    "plugin '{}' manifest missing non-empty 'command'",
                    manifest.id
                ))
            })?;
        let candidate = PathBuf::from(raw_cmd);
        let executable = if candidate.is_absolute() {
            candidate
        } else {
            let joined = plugin_dir.join(&candidate);
            if joined.is_file() || raw_cmd.contains('/') || raw_cmd.contains('\\') {
                joined
            } else {
                candidate
            }
        };
        let mut cfg = Self::new(manifest.id.clone(), executable);
        cfg.args = manifest.args.clone();
        cfg.working_dir = Some(plugin_dir.to_path_buf());
        Ok(cfg)
    }
}

/// Async multiplexed JSON-RPC 2.0 client managing a single lazily-spawned subprocess plugin.
///
/// New clients default to **untrusted** (`is_trusted() == false`) and refuse to spawn until
/// explicitly confirmed via [`Self::set_trusted(true)`].
pub struct RpcPluginClient {
    config: RpcPluginConfig,
    trusted: Arc<AtomicBool>,
    safe_mode_override: AtomicU8,
    next_req_id: AtomicU64,
    next_session_id: AtomicU64,
    notify_tx: broadcast::Sender<RpcNotification>,
    spawn_lock: TokioMutex<()>,
    session: SessionSlot,
}

impl RpcPluginClient {
    pub fn new(config: RpcPluginConfig) -> Self {
        let (notify_tx, _) = broadcast::channel(NOTIFICATION_CHANNEL_CAPACITY);
        Self {
            config,
            trusted: Arc::new(AtomicBool::new(false)),
            safe_mode_override: AtomicU8::new(SAFE_MODE_INHERIT),
            next_req_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(1),
            notify_tx,
            spawn_lock: TokioMutex::new(()),
            session: Arc::new(StdMutex::new(None)),
        }
    }

    /// Overrides the process-wide Safe Mode policy for this client (`None` inherits
    /// [`crate::plugins::safe_mode_policy`]).
    pub fn with_safe_mode_override(self, override_val: Option<bool>) -> Self {
        self.set_safe_mode_override(override_val);
        self
    }

    pub fn set_safe_mode_override(&self, override_val: Option<bool>) {
        let encoded = match override_val {
            None => SAFE_MODE_INHERIT,
            Some(false) => SAFE_MODE_FORCE_OFF,
            Some(true) => SAFE_MODE_FORCE_ON,
        };
        self.safe_mode_override.store(encoded, Ordering::Release);
    }

    pub fn is_safe_mode_active(&self) -> bool {
        match self.safe_mode_override.load(Ordering::Acquire) {
            SAFE_MODE_FORCE_OFF => false,
            SAFE_MODE_FORCE_ON => true,
            _ => crate::plugins::safe_mode_policy().bypass_third_party_plugins,
        }
    }

    pub fn config(&self) -> &RpcPluginConfig {
        &self.config
    }

    pub fn plugin_id(&self) -> &str {
        &self.config.plugin_id
    }

    pub fn set_trusted(&self, trusted: bool) {
        self.trusted.store(trusted, Ordering::Release);
        if !trusted {
            self.shutdown();
        }
    }

    pub fn is_trusted(&self) -> bool {
        self.trusted.load(Ordering::Acquire)
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<RpcNotification> {
        self.notify_tx.subscribe()
    }

    pub fn child_pid(&self) -> Option<u32> {
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let s = guard.as_ref()?;
        if s.shared.is_alive() && !s.process.has_exited() {
            Some(s.process.pid())
        } else {
            None
        }
    }

    pub fn pending_count(&self) -> usize {
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map_or(0, |s| s.shared.pending_count())
    }

    pub fn in_flight_count(&self) -> usize {
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .map_or(0, |s| s.shared.in_flight.load(Ordering::Acquire))
    }

    fn check_gate(&self) -> Result<(), RpcError> {
        if self.is_safe_mode_active() {
            return Err(RpcError::SafeModeBypassed);
        }
        if !self.is_trusted() {
            return Err(RpcError::Untrusted);
        }
        Ok(())
    }

    /// Acquires a clone of the currently live session and increments `in_flight` atomically under
    /// the session-slot lock so `reap_if_idle` can never race between acquire and increment.
    fn try_acquire_live_session(&self) -> Option<CallGuard> {
        let mut stale: Option<Arc<LiveSession>> = None;
        let acquired = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(s) if s.shared.is_alive() && !s.process.has_exited() => {
                    s.shared.in_flight.fetch_add(1, Ordering::AcqRel);
                    s.shared.touch();
                    Some(CallGuard::new(Arc::clone(s)))
                }
                Some(_) => {
                    stale = guard.take();
                    None
                }
                None => None,
            }
        };
        if let Some(dead) = stale {
            dead.close_now();
            drop(dead);
        }
        acquired
    }

    async fn acquire_or_spawn_session(&self) -> Result<CallGuard, RpcError> {
        self.check_gate()?;
        if let Some(guard) = self.try_acquire_live_session() {
            return Ok(guard);
        }

        let _spawn_guard = self.spawn_lock.lock().await;
        self.check_gate()?;
        if let Some(guard) = self.try_acquire_live_session() {
            return Ok(guard);
        }

        let config = self.config.clone();
        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let notify_tx = self.notify_tx.clone();
        let weak_slot = Arc::downgrade(&self.session);

        let session = tokio::task::spawn_blocking(move || {
            spawn_session_blocking(&config, session_id, notify_tx, weak_slot)
        })
        .await
        .map_err(|e| RpcError::SpawnFailed(format!("spawn task failed: {e}")))??;

        if let Err(err) = self.check_gate() {
            session.close_now();
            return Err(err);
        }

        let call_guard = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            session.shared.in_flight.fetch_add(1, Ordering::AcqRel);
            session.shared.touch();
            let cg = CallGuard::new(Arc::clone(&session));
            *guard = Some(session);
            cg
        };

        spawn_session_idle_reaper(
            Arc::downgrade(&self.session),
            session_id,
            self.config.idle_timeout,
        );

        Ok(call_guard)
    }

    /// Sends a JSON-RPC 2.0 request and awaits its response up to `timeout`.
    ///
    /// Lazily spawns the subprocess when needed and drops the spawn lock before awaiting I/O so
    /// concurrent calls multiplex freely and may complete out of order.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let frame = encode_request_frame(req_id, method, params)?;
        let mut call_guard = self.acquire_or_spawn_session().await?;

        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut pending = call_guard
                .session
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !call_guard.session.shared.is_alive() {
                return Err(RpcError::Disconnected);
            }
            pending.insert(req_id, resp_tx);
        }
        call_guard.arm_pending(req_id);

        let write_tx = call_guard.session.write_tx.clone();
        let wait_fut = async move {
            write_tx
                .send(frame)
                .await
                .map_err(|_| RpcError::Disconnected)?;
            resp_rx.await.map_err(|_| RpcError::Disconnected)?
        };

        match tokio::time::timeout(timeout, wait_fut).await {
            Ok(Ok(val)) => {
                call_guard.disarm_pending();
                Ok(val)
            }
            Ok(Err(err)) => {
                if matches!(err, RpcError::Remote { .. }) {
                    call_guard.disarm_pending();
                }
                Err(err)
            }
            Err(_) => Err(RpcError::Timeout),
        }
    }

    /// Sends a JSON-RPC 2.0 request using [`RpcPluginConfig::default_call_timeout`].
    pub async fn call_default(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.call(method, params, self.config.default_call_timeout)
            .await
    }

    /// Sends a fire-and-forget JSON-RPC 2.0 notification (omitting `id`).
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        let frame = encode_notification_frame(method, params)?;
        let call_guard = self.acquire_or_spawn_session().await?;
        call_guard
            .session
            .write_tx
            .send(frame)
            .await
            .map_err(|_| RpcError::Disconnected)
    }

    /// Terminates and reclaims the active subprocess if no calls are in flight and it has been
    /// idle for at least [`RpcPluginConfig::idle_timeout`]. Returns `true` if a session was reaped.
    pub fn reap_if_idle(&self) -> bool {
        if self.config.idle_timeout.is_zero() {
            return false;
        }
        let idle_ms = self.config.idle_timeout.as_millis().min(u64::MAX as u128) as u64;
        let removed = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(s) if !s.shared.is_alive() || s.process.has_exited() => guard.take(),
                Some(s) if s.shared.in_flight.load(Ordering::Acquire) == 0 => {
                    let elapsed = monotonic_now_ms()
                        .saturating_sub(s.shared.last_activity_ms.load(Ordering::Acquire));
                    if elapsed >= idle_ms {
                        s.shared.alive.store(false, Ordering::Release);
                        guard.take()
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(dead) = removed {
            dead.close_now();
            drop(dead);
            true
        } else {
            false
        }
    }

    /// Spawns a lightweight Tokio timer task that sleeps until the current session reaches
    /// `idle_timeout`, reaps it, and exits so idle plugins leave zero running tasks behind.
    ///
    /// Note: newly launched sessions already spawn an identical self-terminating reaper
    /// automatically inside [`Self::call`] / [`Self::notify`].
    pub fn spawn_idle_reaper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(client) = weak.upgrade() else {
                    return;
                };
                if client.config.idle_timeout.is_zero() {
                    return;
                }
                let idle_ms = client.config.idle_timeout.as_millis().min(u64::MAX as u128) as u64;
                let next_wait = {
                    let guard = client.session.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(ref s) = *guard else {
                        return;
                    };
                    if !s.shared.is_alive() {
                        Some(Duration::ZERO)
                    } else if s.shared.in_flight.load(Ordering::Acquire) > 0 {
                        Some(
                            client
                                .config
                                .idle_timeout
                                .clamp(Duration::from_millis(10), Duration::from_secs(5)),
                        )
                    } else {
                        let elapsed = monotonic_now_ms()
                            .saturating_sub(s.shared.last_activity_ms.load(Ordering::Acquire));
                        if elapsed >= idle_ms {
                            Some(Duration::ZERO)
                        } else {
                            Some(Duration::from_millis((idle_ms - elapsed).max(5)))
                        }
                    }
                };
                match next_wait {
                    None => return,
                    Some(d) if d.is_zero() => {
                        if client.reap_if_idle() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Some(d) => tokio::time::sleep(d).await,
                }
            }
        })
    }

    /// Immediately terminates the active subprocess tree (via its Windows Job Object) and fails
    /// all pending callers with [`RpcError::Disconnected`].
    pub fn shutdown(&self) {
        let removed = {
            let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(session) = removed {
            session.close_now();
            drop(session);
        }
    }

    // ---- High-Level Capability Helpers ----

    pub async fn fetch_lyrics(&self, track: &TrackRecord) -> Result<Value, RpcError> {
        self.call_default("lyrics.fetch", json!({ "track": track }))
            .await
    }

    pub async fn transform_lyrics(
        &self,
        lyrics: Value,
        track: Option<&TrackRecord>,
    ) -> Result<Value, RpcError> {
        self.call_default(
            "lyrics.transform",
            json!({ "lyrics": lyrics, "track": track }),
        )
        .await
    }

    pub async fn fetch_comments(
        &self,
        track: &TrackRecord,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<Value, RpcError> {
        self.call_default(
            "comments.fetch",
            json!({ "track": track, "cursor": cursor, "limit": limit }),
        )
        .await
    }

    pub async fn emit_event(&self, event: &str, payload: Value) -> Result<(), RpcError> {
        self.notify(
            "hooks.event",
            json!({ "event": event, "payload": payload }),
        )
        .await
    }

    pub async fn menu_items(&self, context: Value) -> Result<Value, RpcError> {
        self.call_default("hooks.menu_items", json!({ "context": context }))
            .await
    }

    pub async fn invoke_menu_action(
        &self,
        action_id: &str,
        context: Value,
    ) -> Result<Value, RpcError> {
        self.call_default(
            "hooks.invoke_menu_action",
            json!({ "action_id": action_id, "context": context }),
        )
        .await
    }
}

impl Drop for RpcPluginClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// MusicBackend Adapter
// ============================================================================

#[derive(Deserialize, Default)]
#[serde(default)]
struct WireSearchResult {
    artists: Vec<PlatformCard>,
    albums: Vec<PlatformCard>,
    playlists: Vec<PlatformCard>,
    songs: Vec<AgentTrackInput>,
    direct_detail: Option<PlatformDetail>,
}

fn parse_resolved_stream(val: Value) -> Result<ResolvedAudioStream, String> {
    let mut base = serde_json::to_value(ResolvedAudioStream::default())
        .map_err(|e| format!("failed to construct default ResolvedAudioStream: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "music.resolve_stream result must be a JSON object".to_string())?;
    if let Some(base_map) = base.as_object_mut() {
        for (k, v) in obj {
            if v.is_null() && base_map.get(k).is_some_and(|cur| !cur.is_null()) {
                continue;
            }
            base_map.insert(k.clone(), v.clone());
        }
    }
    let stream: ResolvedAudioStream = serde_json::from_value(base)
        .map_err(|e| format!("invalid ResolvedAudioStream payload: {e}"))?;
    if stream.url.trim().is_empty()
        && stream
            .local_path
            .as_deref()
            .is_none_or(|p| p.trim().is_empty())
    {
        return Err("music.resolve_stream returned neither url nor local_path".to_string());
    }
    Ok(stream)
}

/// Adapts an [`RpcPluginClient`] to AM-Light's polymorphic [`MusicBackend`] trait.
pub struct RpcMusicBackendAdapter {
    client: Arc<RpcPluginClient>,
    backend_id: BackendId,
    short_label: String,
    display_name: String,
    mode_tag: String,
    capabilities: BackendCapabilities,
    accent_color: Color,
    search_placeholder: String,
    home_heading: String,
    browse_heading: String,
    radio_heading: String,
    detail_kind_prefix: String,
}

impl RpcMusicBackendAdapter {
    pub fn new(
        client: Arc<RpcPluginClient>,
        backend_id: BackendId,
        display_name: impl Into<String>,
    ) -> Self {
        let plugin_id = client.plugin_id().to_string();
        let display_name = {
            let s = display_name.into();
            if s.trim().is_empty() {
                plugin_id.clone()
            } else {
                s
            }
        };
        let search_placeholder = format!("搜索 {display_name}");
        let home_heading = format!("{display_name} · 主页");
        let browse_heading = format!("{display_name} · 发现");
        let radio_heading = format!("{display_name} · 电台");
        Self {
            client,
            backend_id,
            short_label: display_name.clone(),
            display_name,
            mode_tag: format!("rpc:{plugin_id}"),
            capabilities: BackendCapabilities {
                supports_guest_browse: true,
                supports_quality_select: true,
                ..Default::default()
            },
            accent_color: PlaybackBackend::CustomSource.accent_color(),
            search_placeholder,
            home_heading,
            browse_heading,
            radio_heading,
            detail_kind_prefix: format!("rpc-{plugin_id}-"),
        }
    }

    pub fn with_short_label(mut self, label: impl Into<String>) -> Self {
        self.short_label = label.into();
        self
    }

    pub fn with_capabilities(mut self, capabilities: BackendCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub fn with_accent_color(mut self, color: Color) -> Self {
        self.accent_color = color;
        self
    }

    pub fn client(&self) -> &Arc<RpcPluginClient> {
        &self.client
    }
}

impl MusicBackend for RpcMusicBackendAdapter {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::CustomSource
    }

    fn backend_id(&self) -> BackendId {
        self.backend_id
    }

    fn short_label(&self) -> &str {
        &self.short_label
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn mode_tag(&self) -> &str {
        &self.mode_tag
    }

    fn accent_color(&self) -> Color {
        self.accent_color
    }

    fn capabilities(&self) -> &BackendCapabilities {
        &self.capabilities
    }

    fn search_placeholder(&self) -> &str {
        &self.search_placeholder
    }

    fn home_heading(&self) -> &str {
        &self.home_heading
    }

    fn browse_heading(&self) -> &str {
        &self.browse_heading
    }

    fn radio_heading(&self) -> &str {
        &self.radio_heading
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        kind.starts_with("local-")
            || kind.starts_with("webdav-")
            || kind.starts_with("subsonic-")
            || kind.starts_with(&self.detail_kind_prefix)
    }

    fn auth_status(&self, _input: &BackendAuthInput) -> BackendAuthStatus {
        if self.client.is_trusted() {
            BackendAuthStatus::GuestAvailable
        } else {
            BackendAuthStatus::NeedsSetup
        }
    }

    fn is_player_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            crate::native_player::is_active()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn playback_snapshot(&self) -> SmtcState {
        #[cfg(target_os = "windows")]
        {
            if crate::native_player::is_active() {
                return crate::native_player::get_playback_state();
            }
        }
        SmtcState::default()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        Box::pin(async move {
            #[cfg(target_os = "windows")]
            {
                let action = req.action;
                let seek_sec = req.seek_sec;
                tokio::task::spawn_blocking(move || {
                    crate::native_player::control(&action, seek_sec)
                })
                .await
                .map_err(|e| e.to_string())?
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = req;
                Ok(SmtcState::default())
            }
        })
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move {
            let params = json!({
                "uid": ctx.uid,
                "force_refresh": ctx.force_refresh,
                "cookie_or_token": ctx.cookie_or_token,
            });
            let val = client
                .call_default("music.home", params)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::from_value(val).map_err(|e| format!("invalid music.home payload: {e}"))
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move {
            let params = json!({
                "query": query,
                "kind": "tracks",
                "force_refresh": ctx.force_refresh,
                "cookie_or_token": ctx.cookie_or_token,
            });
            let val = client
                .call_default("music.search", params)
                .await
                .map_err(|e| e.to_string())?;
            if val.is_array() {
                serde_json::from_value(val)
                    .map_err(|e| format!("invalid music.search track list: {e}"))
            } else {
                let parsed: WireSearchResult = serde_json::from_value(val)
                    .map_err(|e| format!("invalid music.search payload: {e}"))?;
                Ok(parsed.songs)
            }
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move {
            let params = json!({
                "query": query,
                "kind": "catalog",
                "force_refresh": ctx.force_refresh,
                "cookie_or_token": ctx.cookie_or_token,
            });
            let val = client
                .call_default("music.search", params)
                .await
                .map_err(|e| e.to_string())?;
            if val.is_array() {
                let songs: Vec<AgentTrackInput> = serde_json::from_value(val)
                    .map_err(|e| format!("invalid music.search track list: {e}"))?;
                return Ok(PlatformSearchResult {
                    songs,
                    ..PlatformSearchResult::default()
                });
            }
            let parsed: WireSearchResult = serde_json::from_value(val)
                .map_err(|e| format!("invalid music.search payload: {e}"))?;
            Ok(PlatformSearchResult {
                artists: parsed.artists,
                albums: parsed.albums,
                playlists: parsed.playlists,
                songs: parsed.songs,
                direct_detail: parsed.direct_detail,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move {
            let params = json!({
                "kind": kind,
                "id": id,
                "title_hint": title_hint,
                "force_refresh": ctx.force_refresh,
                "cookie_or_token": ctx.cookie_or_token,
            });
            let val = client
                .call_default("music.detail", params)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::from_value(val).map_err(|e| format!("invalid music.detail payload: {e}"))
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move {
            let params = json!({
                "limit": ctx.history_limit,
                "force_refresh": ctx.force_refresh,
                "cookie_or_token": ctx.cookie_or_token,
            });
            match client.call_default("music.history", params).await {
                Ok(val) => serde_json::from_value(val)
                    .map_err(|e| format!("invalid music.history payload: {e}")),
                Err(RpcError::Remote {
                    code: JSONRPC_METHOD_NOT_FOUND,
                    ..
                }) => Ok(PlayHistoryBundle::default()),
                Err(e) => Err(e.to_string()),
            }
        })
    }

    fn resolve_stream<'a>(
        &'a self,
        track: &'a TrackRecord,
        req: &'a StreamResolveRequest,
    ) -> BoxFuture<'a, Result<ResolvedAudioStream, String>> {
        let client = Arc::clone(&self.client);
        let track_json = serde_json::to_value(track);
        let quality_hint = req.quality_hint.clone();
        let cookie_or_token = req.cookie_or_token.clone();
        let allow_fallback = req.allow_fallback;
        Box::pin(async move {
            let track_val =
                track_json.map_err(|e| format!("failed to serialize TrackRecord: {e}"))?;
            let params = json!({
                "track": track_val,
                "quality_hint": quality_hint,
                "cookie_or_token": cookie_or_token,
                "allow_fallback": allow_fallback,
            });
            let val = client
                .call_default("music.resolve_stream", params)
                .await
                .map_err(|e| e.to_string())?;
            parse_resolved_stream(val)
        })
    }
}

// ============================================================================
// Multi-Plugin Manager
// ============================================================================

/// Thread-safe registry of [`RpcPluginClient`] instances keyed by `plugin_id`.
#[derive(Default)]
pub struct RpcPluginManager {
    clients: StdMutex<HashMap<String, Arc<RpcPluginClient>>>,
}

impl RpcPluginManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `client` under `client.plugin_id()`. If an older client existed with the same
    /// ID, it is shut down (outside the lock) and returned.
    pub fn register(&self, client: Arc<RpcPluginClient>) -> Option<Arc<RpcPluginClient>> {
        let id = client.plugin_id().to_string();
        let prev = {
            let mut map = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(id, client)
        };
        if let Some(ref old) = prev {
            old.shutdown();
        }
        prev
    }

    pub fn register_config(&self, config: RpcPluginConfig) -> Arc<RpcPluginClient> {
        let client = Arc::new(RpcPluginClient::new(config));
        self.register(Arc::clone(&client));
        client
    }

    pub fn get(&self, plugin_id: &str) -> Option<Arc<RpcPluginClient>> {
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(plugin_id)
            .cloned()
    }

    pub fn remove(&self, plugin_id: &str) -> Option<Arc<RpcPluginClient>> {
        let removed = self
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);
        if let Some(ref client) = removed {
            client.shutdown();
        }
        removed
    }

    pub fn list_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    pub fn len(&self) -> usize {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn set_trusted(&self, plugin_id: &str, trusted: bool) -> bool {
        let Some(client) = self.get(plugin_id) else {
            return false;
        };
        client.set_trusted(trusted);
        true
    }

    pub fn reap_all_idle(&self) -> usize {
        let snapshot: Vec<Arc<RpcPluginClient>> = self
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        snapshot.into_iter().filter(|c| c.reap_if_idle()).count()
    }

    pub fn shutdown_all(&self) {
        let snapshot: Vec<Arc<RpcPluginClient>> = self
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for client in snapshot {
            client.shutdown();
        }
    }

    pub fn clear(&self) {
        let drained: Vec<Arc<RpcPluginClient>> = {
            let mut map = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, c)| c).collect()
        };
        for client in drained {
            client.shutdown();
        }
    }
}

impl Drop for RpcPluginManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

// ============================================================================
// Tests (Real Subprocess Integration + Wire Protocol / Quoting Unit Tests)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_codec_roundtrips_and_rejects_empty_and_oversized() {
        assert!(matches!(encode_rpc_frame(&[]), Err(RpcError::Protocol(_))));

        let zero_hdr = 0u32.to_le_bytes();
        assert!(matches!(
            read_rpc_frame(&mut Cursor::new(zero_hdr)),
            Err(RpcError::Protocol(_))
        ));

        let huge_hdr = ((MAX_RPC_FRAME_BYTES as u32) + 1).to_le_bytes();
        assert!(matches!(
            read_rpc_frame(&mut Cursor::new(huge_hdr)),
            Err(RpcError::Protocol(_))
        ));

        let max_u32_hdr = u32::MAX.to_le_bytes();
        assert!(matches!(
            read_rpc_frame(&mut Cursor::new(max_u32_hdr)),
            Err(RpcError::Protocol(_))
        ));

        let mut empty = Cursor::new(Vec::<u8>::new());
        assert_eq!(read_rpc_frame(&mut empty).unwrap(), None);

        let partial = [0x04u8, 0x00];
        assert!(matches!(
            read_rpc_frame(&mut Cursor::new(partial)),
            Err(RpcError::Io(_))
        ));

        let encoded = encode_rpc_frame(br#"{"ok":true}"#).unwrap();
        let mut cursor = Cursor::new(encoded);
        assert_eq!(
            read_rpc_frame(&mut cursor).unwrap().as_deref(),
            Some(&br#"{"ok":true}"#[..])
        );
        assert_eq!(read_rpc_frame(&mut cursor).unwrap(), None);
    }

    #[cfg(windows)]
    mod subprocess_tests {
        use super::*;
        use crate::plugins::{
            safe_mode_policy, set_safe_mode_policy, SafeModePolicy, SafeModeReason,
        };
        use std::ffi::{c_void, OsStr};
        use std::process::Command;
        use std::sync::OnceLock;

        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;

        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut c_void;
            fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
            fn CloseHandle(h_object: *mut c_void) -> i32;
        }

        extern "C" {
            fn atexit(cb: extern "C" fn()) -> i32;
        }

        struct TestProcessHandle(*mut c_void);

        impl TestProcessHandle {
            fn open_sync(pid: u32) -> Option<Self> {
                // SAFETY: Opening a handle with `SYNCHRONIZE` right only for wait checks in tests.
                let h = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
                (!h.is_null() && h != (-1isize) as *mut c_void).then_some(Self(h))
            }

            fn wait_exit(&self, timeout_ms: u32) -> bool {
                // SAFETY: `self.0` is a valid process handle owned by this test guard.
                unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
            }
        }

        impl Drop for TestProcessHandle {
            fn drop(&mut self) {
                if !self.0.is_null() && self.0 != (-1isize) as *mut c_void {
                    // SAFETY: Closing owned test handle.
                    unsafe {
                        CloseHandle(self.0);
                    }
                    self.0 = std::ptr::null_mut();
                }
            }
        }

        struct SafeModeRestoreGuard(SafeModePolicy);
        impl SafeModeRestoreGuard {
            fn set(policy: SafeModePolicy) -> Self {
                let prev = safe_mode_policy();
                set_safe_mode_policy(policy);
                Self(prev)
            }
        }
        impl Drop for SafeModeRestoreGuard {
            fn drop(&mut self) {
                set_safe_mode_policy(self.0.clone());
            }
        }

        static MOCK_DIR: OnceLock<PathBuf> = OnceLock::new();
        static MOCK_BIN: OnceLock<PathBuf> = OnceLock::new();

        extern "C" fn cleanup_mock_dir() {
            if let Some(dir) = MOCK_DIR.get() {
                for _ in 0..15 {
                    if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }

        const MOCK_CHILD_SRC: &str = r#"
use std::io::{self, Read, Write};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn write_frame(out: &Arc<Mutex<io::Stdout>>, json: &str) {
    let bytes = json.as_bytes();
    let len = (bytes.len() as u32).to_le_bytes();
    let mut guard = out.lock().unwrap();
    let _ = guard.write_all(&len);
    let _ = guard.write_all(bytes);
    let _ = guard.flush();
}

fn read_frame(inp: &mut io::StdinLock<'_>) -> Option<String> {
    let mut hdr = [0u8; 4];
    let mut filled = 0;
    while filled < 4 {
        match inp.read(&mut hdr[filled..]) {
            Ok(0) => return None,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let len = u32::from_le_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    inp.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
        *i += 1;
    }
}

fn read_value_span(b: &[u8], i: &mut usize) -> Option<(usize, usize)> {
    skip_ws(b, i);
    if *i >= b.len() {
        return None;
    }
    let start = *i;
    match b[start] {
        b'"' => {
            *i += 1;
            while *i < b.len() {
                match b[*i] {
                    b'\\' => *i += 2,
                    b'"' => {
                        *i += 1;
                        return Some((start, *i));
                    }
                    _ => *i += 1,
                }
            }
            None
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut in_str = false;
            while *i < b.len() {
                let c = b[*i];
                if in_str {
                    if c == b'\\' {
                        *i += 2;
                        continue;
                    }
                    if c == b'"' {
                        in_str = false;
                    }
                } else {
                    match c {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                *i += 1;
                                return Some((start, *i));
                            }
                        }
                        _ => {}
                    }
                }
                *i += 1;
            }
            None
        }
        _ => {
            while *i < b.len() && !matches!(b[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                *i += 1;
            }
            Some((start, *i))
        }
    }
}

fn unquote(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    if b.len() < 2 || b[0] != b'"' || b[b.len() - 1] != b'"' {
        return None;
    }
    let mut out = String::new();
    let mut chars = raw[1..raw.len() - 1].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn obj_get<'a>(obj: &'a str, target: &str) -> Option<&'a str> {
    let b = obj.as_bytes();
    let mut i = 0;
    skip_ws(b, &mut i);
    if i >= b.len() || b[i] != b'{' {
        return None;
    }
    i += 1;
    loop {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] == b'}' {
            return None;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        let (ks, ke) = read_value_span(b, &mut i)?;
        let key = unquote(&obj[ks..ke])?;
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i += 1;
        let (vs, ve) = read_value_span(b, &mut i)?;
        if key == target {
            return Some(&obj[vs..ve]);
        }
    }
}

fn main() {
    if std::env::args().any(|a| a == "--sleep") {
        thread::sleep(Duration::from_secs(60));
        return;
    }

    let stdin = io::stdin();
    let mut stdin_lock = stdin.lock();
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let mut grandchildren = Vec::new();

    while let Some(frame) = read_frame(&mut stdin_lock) {
        let id = obj_get(&frame, "id").and_then(|v| v.parse::<u64>().ok());
        let Some(method) = obj_get(&frame, "method").and_then(unquote) else {
            continue;
        };
        let params = obj_get(&frame, "params").unwrap_or("null").to_string();
        let Some(id) = id else {
            continue;
        };

        match method.as_str() {
            "ping" => {
                write_frame(&stdout, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":\"pong\"}}"));
            }
            "pid" => {
                write_frame(&stdout, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{}}}", std::process::id()));
            }
            "sleep_echo" => {
                let ms = obj_get(&params, "ms").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let value = obj_get(&params, "value").unwrap_or("null").to_string();
                let out = Arc::clone(&stdout);
                thread::spawn(move || {
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms));
                    }
                    write_frame(&out, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{value}}}"));
                });
            }
            "emit_notify" => {
                let nm = obj_get(&params, "method").and_then(unquote).unwrap_or_default();
                let np = obj_get(&params, "params").unwrap_or("null");
                write_frame(
                    &stdout,
                    &format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{}\",\"params\":{np}}}", escape(&nm)),
                );
                write_frame(&stdout, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"ok\":true}}}}"));
            }
            "spawn_grandchild" => {
                let exe = std::env::current_exe().unwrap();
                let child = Command::new(exe).arg("--sleep").spawn().unwrap();
                let gc_pid = child.id();
                grandchildren.push(child);
                write_frame(&stdout, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{gc_pid}}}"));
            }
            "error_test" => {
                write_frame(
                    &stdout,
                    &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32001,\"message\":\"boom\",\"data\":{{\"detail\":\"fail\"}}}}}}"),
                );
            }
            "stderr_flood" => {
                let mut err = io::stderr().lock();
                let chunk = vec![b'x'; 12 * 1024];
                let _ = err.write_all(&chunk);
                let _ = err.write_all(b"\n");
                let _ = err.flush();
                write_frame(&stdout, &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":\"ok\"}}"));
            }
            "music.resolve_stream" => {
                let track = obj_get(&params, "track").unwrap_or("{}");
                let tid = obj_get(track, "id").and_then(unquote).unwrap_or_default();
                let title = obj_get(track, "title").and_then(unquote).unwrap_or_default();
                let opaque = obj_get(track, "opaque_json").unwrap_or("null");
                let tok = obj_get(opaque, "token").and_then(unquote).unwrap_or_default();
                let quality = obj_get(&params, "quality_hint").and_then(unquote).unwrap_or_default();
                write_frame(
                    &stdout,
                    &format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"url\":\"https://cdn.example/{}?tok={}\",\"referer\":\"https://example.com\",\"file_ext\":\"flac\",\"quality_label\":\"{}\",\"nominal_bitrate_kbps\":960,\"is_trial\":false,\"codec\":\"flac\",\"extra_headers\":[[\"X-Title\",\"{}\"]]}}}}",
                        escape(&tid),
                        escape(&tok),
                        escape(&quality),
                        escape(&title),
                    ),
                );
            }
            _ => {
                write_frame(
                    &stdout,
                    &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32601,\"message\":\"method not found\"}}}}"),
                );
            }
        }
    }
}
"#;

        fn mock_plugin_exe() -> &'static PathBuf {
            MOCK_BIN.get_or_init(|| {
                let dir = std::env::temp_dir().join(format!(
                    "amlight_rpc_mock_{}_{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                ));
                std::fs::create_dir_all(&dir).expect("create mock temp dir");
                let _ = MOCK_DIR.set(dir.clone());
                // SAFETY: `cleanup_mock_dir` is a valid `extern "C"` function taking no arguments.
                unsafe {
                    atexit(cleanup_mock_dir);
                }

                let src_path = dir.join("mock_rpc_plugin.rs");
                let exe_path = dir.join("mock_rpc_plugin.exe");
                std::fs::write(&src_path, MOCK_CHILD_SRC).expect("write mock source");

                let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
                let output = Command::new(rustc)
                    .arg("--edition=2021")
                    .arg("-C")
                    .arg("opt-level=0")
                    .arg(&src_path)
                    .arg("-o")
                    .arg(&exe_path)
                    .output()
                    .expect("invoke rustc for mock rpc plugin");
                assert!(
                    output.status.success(),
                    "failed to compile mock rpc plugin:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                exe_path
            })
        }

        fn trusted_client(plugin_id: &str) -> Arc<RpcPluginClient> {
            let client = Arc::new(
                RpcPluginClient::new(RpcPluginConfig::new(plugin_id, mock_plugin_exe().clone()))
                    .with_safe_mode_override(Some(false)),
            );
            client.set_trusted(true);
            client
        }

        #[test]
        fn windows_cmdline_quotes_spaces_and_escapes_backslashes() {
            let wide = win_proc::build_windows_cmdline(
                OsStr::new(r"C:\Program Files\AM Light\plugin.exe"),
                &[
                    "plain".to_string(),
                    "two words".to_string(),
                    r#"a\"b"#.to_string(),
                    r"trail space\".to_string(),
                    String::new(),
                ],
            )
            .unwrap();
            assert_eq!(wide.last().copied(), Some(0));
            let rendered = String::from_utf16(&wide[..wide.len() - 1]).unwrap();
            assert_eq!(
                rendered,
                r#""C:\Program Files\AM Light\plugin.exe" plain "two words" "a\\\"b" "trail space\\" """#
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn out_of_order_multiplexing_has_no_hol_blocking() {
            let client = trusted_client("test.mux");
            assert_eq!(
                client
                    .call("ping", json!({}), Duration::from_secs(3))
                    .await
                    .unwrap(),
                json!("pong")
            );

            let slow_client = Arc::clone(&client);
            let slow_task = tokio::spawn(async move {
                let res = slow_client
                    .call(
                        "sleep_echo",
                        json!({ "ms": 300, "value": "slow" }),
                        Duration::from_secs(3),
                    )
                    .await;
                (res, Instant::now())
            });

            // Yield briefly so the slow request is already dispatched ahead of the fast request.
            tokio::time::sleep(Duration::from_millis(20)).await;

            let fast_start = Instant::now();
            let fast_res = client
                .call(
                    "sleep_echo",
                    json!({ "ms": 0, "value": "fast" }),
                    Duration::from_secs(3),
                )
                .await
                .unwrap();
            let fast_done = Instant::now();
            let fast_elapsed = fast_done.duration_since(fast_start);

            let (slow_res, slow_done) = slow_task.await.unwrap();
            assert_eq!(fast_res, json!("fast"));
            assert_eq!(slow_res.unwrap(), json!("slow"));
            assert!(
                fast_done < slow_done,
                "fast call must finish before slow call (zero HOL blocking)"
            );
            assert!(
                fast_elapsed < Duration::from_millis(200),
                "fast call took {fast_elapsed:?}, expected < 200ms"
            );
            assert_eq!(client.pending_count(), 0);
            client.shutdown();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn receives_unsolicited_server_notification() {
            let client = trusted_client("test.notify");
            let mut rx = client.subscribe_notifications();

            let reply = client
                .call(
                    "emit_notify",
                    json!({ "method": "catalog.updated", "params": { "count": 42 } }),
                    Duration::from_secs(3),
                )
                .await
                .unwrap();
            assert_eq!(reply, json!({ "ok": true }));

            let notif = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("notification receive timed out")
                .expect("notification channel closed");
            assert_eq!(notif.plugin_id, "test.notify");
            assert_eq!(notif.method, "catalog.updated");
            assert_eq!(notif.params, Some(json!({ "count": 42 })));
            client.shutdown();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn per_call_timeout_cleans_pending_map_and_keeps_session_healthy() {
            let client = trusted_client("test.timeout");
            let _ = client
                .call("ping", json!({}), Duration::from_secs(3))
                .await
                .unwrap();

            let err = client
                .call(
                    "sleep_echo",
                    json!({ "ms": 400, "value": "late" }),
                    Duration::from_millis(60),
                )
                .await
                .unwrap_err();
            assert_eq!(err, RpcError::Timeout);
            assert_eq!(client.pending_count(), 0);

            let pong = client
                .call("ping", json!({}), Duration::from_secs(3))
                .await
                .unwrap();
            assert_eq!(pong, json!("pong"));
            assert_eq!(client.pending_count(), 0);

            // Also verify oversized single-line stderr never deadlocks the child.
            assert_eq!(
                client
                    .call("stderr_flood", json!({}), Duration::from_secs(3))
                    .await
                    .unwrap(),
                json!("ok")
            );
            client.shutdown();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn remote_jsonrpc_error_maps_to_rpc_error_remote() {
            let client = trusted_client("test.remote_err");
            let err = client
                .call("error_test", json!({}), Duration::from_secs(3))
                .await
                .unwrap_err();
            assert_eq!(
                err,
                RpcError::Remote {
                    code: -32001,
                    message: "boom".to_string(),
                    data: Some(json!({ "detail": "fail" })),
                }
            );
            assert_eq!(client.pending_count(), 0);
            client.shutdown();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn job_object_teardown_kills_child_and_grandchild() {
            let client = trusted_client("test.job_tree");
            let child_pid = client
                .call("pid", json!({}), Duration::from_secs(3))
                .await
                .unwrap()
                .as_u64()
                .unwrap() as u32;
            let grandchild_pid = client
                .call("spawn_grandchild", json!({}), Duration::from_secs(3))
                .await
                .unwrap()
                .as_u64()
                .unwrap() as u32;
            assert_ne!(child_pid, grandchild_pid);
            assert_eq!(client.child_pid(), Some(child_pid));

            let child_h =
                TestProcessHandle::open_sync(child_pid).expect("open child process handle");
            let gc_h = TestProcessHandle::open_sync(grandchild_pid)
                .expect("open grandchild process handle");
            assert!(!gc_h.wait_exit(0), "grandchild should still be alive");

            client.shutdown();
            drop(client);

            assert!(
                child_h.wait_exit(2000),
                "child PID {child_pid} survived JobObject teardown"
            );
            assert!(
                gc_h.wait_exit(2000),
                "grandchild PID {grandchild_pid} survived JobObject teardown"
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn untrusted_client_refuses_to_spawn() {
            let client = RpcPluginClient::new(RpcPluginConfig::new(
                "test.untrusted",
                mock_plugin_exe().clone(),
            ))
            .with_safe_mode_override(Some(false));
            assert!(!client.is_trusted());

            let err = client
                .call("ping", json!({}), Duration::from_secs(2))
                .await
                .unwrap_err();
            assert_eq!(err, RpcError::Untrusted);
            assert_eq!(client.child_pid(), None);
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn safe_mode_refuses_to_spawn() {
            let client = RpcPluginClient::new(RpcPluginConfig::new(
                "test.safemode.override",
                mock_plugin_exe().clone(),
            ))
            .with_safe_mode_override(Some(true));
            client.set_trusted(true);
            assert_eq!(
                client
                    .call("ping", json!({}), Duration::from_secs(2))
                    .await
                    .unwrap_err(),
                RpcError::SafeModeBypassed
            );
            assert_eq!(client.child_pid(), None);

            let _guard =
                SafeModeRestoreGuard::set(SafeModePolicy::active_with(SafeModeReason::CliFlag));
            let inherited = RpcPluginClient::new(RpcPluginConfig::new(
                "test.safemode.global",
                mock_plugin_exe().clone(),
            ));
            inherited.set_trusted(true);
            assert_eq!(
                inherited
                    .call("ping", json!({}), Duration::from_secs(2))
                    .await
                    .unwrap_err(),
                RpcError::SafeModeBypassed
            );
            assert_eq!(inherited.child_pid(), None);
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn idle_auto_sleep_reclaims_child_and_respawns_on_next_call() {
            let mut cfg = RpcPluginConfig::new("test.idle", mock_plugin_exe().clone());
            cfg.idle_timeout = Duration::from_millis(120);
            let client = Arc::new(RpcPluginClient::new(cfg).with_safe_mode_override(Some(false)));
            client.set_trusted(true);

            assert_eq!(
                client
                    .call("ping", json!({}), Duration::from_secs(3))
                    .await
                    .unwrap(),
                json!("pong")
            );
            let pid1 = client.child_pid().expect("child must be running");
            let h1 = TestProcessHandle::open_sync(pid1).expect("open first child handle");

            let deadline = Instant::now() + Duration::from_secs(2);
            while client.child_pid().is_some() {
                assert!(
                    Instant::now() < deadline,
                    "idle plugin child PID {pid1} was not auto-reaped"
                );
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(h1.wait_exit(2000), "reaped child PID {pid1} did not exit");

            assert_eq!(
                client
                    .call("ping", json!({}), Duration::from_secs(3))
                    .await
                    .unwrap(),
                json!("pong")
            );
            let pid2 = client.child_pid().expect("child must respawn on next call");
            assert_ne!(pid1, pid2, "respawned child must have a new PID");
            client.shutdown();
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn music_backend_adapter_resolve_stream_forwards_full_track_record() {
            let client = trusted_client("test.backend");
            let manager = RpcPluginManager::new();
            manager.register(Arc::clone(&client));
            assert_eq!(manager.list_ids(), vec!["test.backend".to_string()]);

            let adapter =
                RpcMusicBackendAdapter::new(Arc::clone(&client), BackendId(42), "Mock RPC Source");
            assert_eq!(adapter.backend_id(), BackendId(42));
            assert_eq!(adapter.auth_status(&BackendAuthInput::default()), BackendAuthStatus::GuestAvailable);

            let track = TrackRecord {
                id: "trk-777".to_string(),
                title: "Midnight Echo".to_string(),
                artist: "Synth Wave".to_string(),
                album: "Neon".to_string(),
                duration_ms: 215_000,
                backend_id: BackendId(42),
                source_platform: Some("mock-rpc".to_string()),
                opaque_json: Some(json!({ "token": "opaque-secret-99" })),
            };
            let req = StreamResolveRequest {
                quality_hint: "Lossless".to_string(),
                cookie_or_token: None,
                allow_fallback: false,
            };

            let stream = adapter.resolve_stream(&track, &req).await.unwrap();
            assert_eq!(
                stream.url,
                "https://cdn.example/trk-777?tok=opaque-secret-99"
            );
            assert_eq!(stream.referer, "https://example.com");
            assert_eq!(stream.file_ext, "flac");
            assert_eq!(stream.quality_label, "Lossless");
            assert_eq!(stream.nominal_bitrate_kbps, 960);
            assert!(!stream.is_trial);
            assert_eq!(stream.codec, "flac");
            assert_eq!(
                stream.extra_headers,
                vec![("X-Title".to_string(), "Midnight Echo".to_string())]
            );

            manager.shutdown_all();
            assert_eq!(client.child_pid(), None);
        }
    }
}

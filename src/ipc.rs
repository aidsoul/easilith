use crate::config::AppConfig;
use crate::storage::AppProfileRecord;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Protocol version for forward-compatible extension when future modules are added.
pub const IPC_PROTOCOL_VERSION: u16 = 1;

/// Hard upper bound on a single IPC frame payload (256 KiB) — large enough for max-capacity
/// `AppConfig` (256 excluded classes + 256 window memory exclusions) while preventing memory DoS.
const MAX_IPC_FRAME_BYTES: usize = 256 * 1024;
const PIPE_BUFFER_BYTES: u32 = 16 * 1024;

// Daemon control HWND wakeup message posted when an IPC request arrives from `--settings`.
pub const WM_APP_IPC_DISPATCH: u32 = 0x8020;
// Settings UI window wakeup message posted when an IPC response/event arrives from the daemon.
pub const WM_APP_IPC_EVENT: u32 = 0x8021;

const INVALID_HANDLE_VAL: isize = -1;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
const PIPE_WAIT: u32 = 0x0000_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
const SECURITY_ANONYMOUS: u32 = 0x0000_0000;

const SDDL_REVISION_1: u32 = 1;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_PIPE_BUSY: u32 = 231;
const WAIT_OBJECT_0: u32 = 0;
const INFINITE: u32 = 0xFFFF_FFFF;
const SYNCHRONIZE: u32 = 0x0010_0000;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_INFORMATION_USER: u32 = 1;
const TOKEN_INFORMATION_ELEVATION: u32 = 20;

/// Protected DACL + High-Integrity mandatory label (`No Write-Up` + `No Read-Up`) when elevated:
/// - `D:P` = Protected DACL (blocks inherited unprivileged ACEs)
/// - `BA`  = Built-in Administrators (Generic All)
/// - `SY`  = Local System (Generic All)
/// - `S:(ML;;NWNR;;;HI)` = High Integrity mandatory label, No Write-Up + No Read-Up
const HIGH_INTEGRITY_SDDL: &str = "D:P(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NWNR;;;HI)";
/// Fallback protected DACL + Medium-Integrity mandatory label when running as standard user (`asInvoker`).
const MEDIUM_INTEGRITY_OWNER_SDDL: &str = "D:P(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NWNR;;;ME)";

#[repr(C)]
pub(crate) struct SecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: i32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Overlapped {
    pub(crate) internal: usize,
    pub(crate) internal_high: usize,
    pub(crate) offset: u32,
    pub(crate) offset_high: u32,
    pub(crate) h_event: isize,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const SecurityAttributes,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> isize;
    fn OpenMutexW(
        dw_desired_access: u32,
        b_inherit_handle: i32,
        lp_name: *const u16,
    ) -> isize;
    fn CreateNamedPipeW(
        lp_name: *const u16,
        dw_open_mode: u32,
        dw_pipe_mode: u32,
        n_max_instances: u32,
        n_out_buffer_size: u32,
        n_in_buffer_size: u32,
        n_default_time_out: u32,
        lp_security_attributes: *const SecurityAttributes,
    ) -> isize;
    fn ConnectNamedPipe(h_named_pipe: isize, lp_overlapped: *mut Overlapped) -> i32;
    fn DisconnectNamedPipe(h_named_pipe: isize) -> i32;
    fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const SecurityAttributes,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn ReadFile(
        h_file: isize,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        h_file: isize,
        lp_buffer: *const u8,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
    fn CancelIoEx(h_file: isize, lp_overlapped: *mut Overlapped) -> i32;
    fn GetOverlappedResult(
        h_file: isize,
        lp_overlapped: *mut Overlapped,
        lp_number_of_bytes_transferred: *mut u32,
        b_wait: i32,
    ) -> i32;
    fn CreateEventW(
        lp_event_attributes: *const c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> isize;
    fn SetEvent(h_event: isize) -> i32;
    fn ResetEvent(h_event: isize) -> i32;
    fn WaitForMultipleObjects(
        n_count: u32,
        lp_handles: *const isize,
        b_wait_all: i32,
        dw_milliseconds: u32,
    ) -> u32;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetLastError() -> u32;
    fn SetLastError(dw_err_code: u32);
    fn GetCurrentProcessId() -> u32;
    fn ProcessIdToSessionId(dw_process_id: u32, p_session_id: *mut u32) -> i32;
    fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GetCurrentProcess() -> isize;
    fn SetProcessWorkingSetSizeEx(
        h_process: isize,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
        flags: u32,
    ) -> i32;
    fn K32GetProcessMemoryInfo(
        process: isize,
        ppsmem_counters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> i32;
}

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_security_descriptor: *const u16,
        string_sd_revision: u32,
        security_descriptor: *mut *mut c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
    fn OpenProcessToken(
        process_handle: isize,
        desired_access: u32,
        token_handle: *mut isize,
    ) -> i32;
    fn GetTokenInformation(
        token_handle: isize,
        token_information_class: u32,
        token_information: *mut c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, string_sid: *mut *mut u16) -> i32;
}

#[repr(C)]
struct TokenElevationRaw {
    token_is_elevated: u32,
}

#[repr(C)]
struct SidAndAttributesRaw {
    sid: *const c_void,
    attributes: u32,
}

/// Returns `true` if the current process holds an elevated (Administrator) token.
/// Cached per-process because a process token's elevation level never changes after startup.
pub fn is_process_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            let mut token: isize = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token == 0 {
                return false;
            }
            let _guard = OwnedHandle(token);
            let mut elev = TokenElevationRaw {
                token_is_elevated: 0,
            };
            let mut ret_len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TOKEN_INFORMATION_ELEVATION,
                (&mut elev as *mut TokenElevationRaw).cast(),
                size_of::<TokenElevationRaw>() as u32,
                &mut ret_len,
            );
            ok != 0 && elev.token_is_elevated != 0
        }
        #[cfg(not(windows))]
        {
            false
        }
    })
}

/// Returns the current process user's Windows SID string (e.g. `"S-1-5-21-..."`).
pub fn current_user_sid_string() -> Option<String> {
    #[cfg(windows)]
    unsafe {
        let mut token: isize = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token == 0 {
            return None;
        }
        let _guard = OwnedHandle(token);
        let mut buf = [0u8; 256];
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_INFORMATION_USER,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut ret_len,
        );
        if ok == 0 || (ret_len as usize) < size_of::<SidAndAttributesRaw>() {
            return None;
        }
        let user = std::ptr::read_unaligned(buf.as_ptr() as *const SidAndAttributesRaw);
        if user.sid.is_null() {
            return None;
        }
        let mut str_ptr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.sid, &mut str_ptr) == 0 || str_ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 128 && *str_ptr.add(len) != 0 {
            len += 1;
        }
        let sid_str = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, len));
        let _ = LocalFree(str_ptr.cast());
        if sid_str.starts_with("S-1-") && sid_str.len() <= 96 {
            Some(sid_str)
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Builds a fail-closed Protected DACL + Mandatory Integrity Label matching the current process
/// privilege level: High Integrity when elevated, or strictly current-user Medium Integrity when `asInvoker`.
#[cfg(windows)]
fn build_process_sddl() -> String {
    if is_process_elevated() {
        return HIGH_INTEGRITY_SDDL.to_string();
    }
    if let Some(sid) = current_user_sid_string() {
        format!("D:P(A;;GA;;;{})(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NWNR;;;ME)", sid)
    } else {
        MEDIUM_INTEGRITY_OWNER_SDDL.to_string()
    }
}

/// Gently hints to the Windows memory manager to reclaim freed pages after unloading a module
/// or closing a transient popup, keeping the daemon working set within 3–6 MB in idle.
pub fn trim_process_working_set() {
    #[cfg(windows)]
    // SAFETY: Passing (-1, -1) to SetProcessWorkingSetSizeEx requests an OS working-set trim
    // without locking pages or modifying hard quota limits.
    unsafe {
        let proc_handle = GetCurrentProcess();
        let _ = SetProcessWorkingSetSizeEx(proc_handle, usize::MAX, usize::MAX, 0);
    }
}

/// Queries the OS-measured resident Working Set and Private Commit usage of the current process
/// in bytes via `K32GetProcessMemoryInfo` (O(1), zero heap allocations).
pub fn query_process_memory_bytes() -> (u64, u64) {
    #[cfg(windows)]
    // SAFETY: `counters` is initialized with exact struct size `cb` for `PROCESS_MEMORY_COUNTERS_EX`
    // and queried against the pseudo-handle returned by `GetCurrentProcess()`.
    unsafe {
        let mut counters = ProcessMemoryCountersEx {
            cb: size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        let ok = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb);
        if ok != 0 {
            let cap = i64::MAX as u64;
            let ws = (counters.working_set_size as u64).min(cap);
            let priv_bytes = (counters.private_usage as u64).min(cap);
            return (ws, priv_bytes);
        }
        (0, 0)
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

struct OwnedHandle(isize);

impl OwnedHandle {
    fn is_valid(&self) -> bool {
        self.0 != 0 && self.0 != INVALID_HANDLE_VAL
    }

    fn raw(&self) -> isize {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.is_valid() {
            // SAFETY: Releases owned Win32 kernel handle exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = 0;
        }
    }
}

struct OwnedSecurityDescriptor(*mut c_void);

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.0.is_null() {
            // SAFETY: Releases buffer allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe {
                let _ = LocalFree(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// RAII guard for a single-instance named Win32 Mutex hardened with a High-Integrity Protected DACL.
/// Rejects both `ERROR_ALREADY_EXISTS` and `ERROR_ACCESS_DENIED` (e.g. if an unprivileged process
/// attempted to squat the mutex name before the elevated daemon started).
pub struct SecuredMutexGuard {
    _handle: OwnedHandle,
}

impl SecuredMutexGuard {
    pub fn acquire(name: &str) -> Option<Self> {
        #[cfg(windows)]
        unsafe {
            let sddl = build_process_sddl();
            let sd = build_pipe_sd_from_sddl(&sddl)?;
            let sa = SecurityAttributes {
                n_length: size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: sd.0,
                b_inherit_handle: 0,
            };
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            SetLastError(0);
            let raw = CreateMutexW(&sa, 0, wide.as_ptr());
            let err = GetLastError();
            let handle = OwnedHandle(raw);
            if !handle.is_valid() || err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
                return None;
            }
            Some(Self { _handle: handle })
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            None
        }
    }
}

/// Returns `true` if a named Win32 mutex currently exists (another process holds it).
pub fn is_named_mutex_held(name: &str) -> bool {
    #[cfg(windows)]
    unsafe {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        SetLastError(0);
        let raw = OpenMutexW(SYNCHRONIZE, 0, wide.as_ptr());
        if raw != 0 && raw != INVALID_HANDLE_VAL {
            let _ = CloseHandle(raw);
            return true;
        }
        GetLastError() == ERROR_ACCESS_DENIED
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

/// Grants foreground activation permission to a newly spawned child process `pid`.
pub fn allow_foreground_for_pid(pid: u32) {
    #[cfg(windows)]
    if pid != 0 {
        const ASFW_ANY: u32 = u32::MAX;
        unsafe {
            if AllowSetForegroundWindow(pid) == 0 {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
    }
}

/// Builds a strict per-session pipe name: `\\.\pipe\EasilithControl_<SessionId>`.
fn session_pipe_name_wide() -> Vec<u16> {
    let mut session_id: u32 = 0;
    #[cfg(windows)]
    // SAFETY: Queries the calling process's Windows Terminal Services session ID.
    unsafe {
        let pid = GetCurrentProcessId();
        let _ = ProcessIdToSessionId(pid, &mut session_id);
    }
    let name = format!(r"\\.\pipe\EasilithControl_{}", session_id);
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Creates a protected DACL + High Integrity mandatory label security descriptor from an SDDL string.
#[cfg(windows)]
fn build_pipe_sd_from_sddl(sddl: &str) -> Option<OwnedSecurityDescriptor> {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: Valid null-terminated UTF-16 SDDL string and valid output pointer.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd_ptr,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 && !sd_ptr.is_null() {
        Some(OwnedSecurityDescriptor(sd_ptr))
    } else {
        None
    }
}

/// Creates a single-instance per-session Named Pipe protected fail-closed by a Protected DACL
/// and High Integrity mandatory label (`No Write-Up` + `No Read-Up`), rejecting remote SMB clients.
#[cfg(windows)]
unsafe fn create_secured_named_pipe(pipe_name: &[u16]) -> OwnedHandle {
    let sddl = build_process_sddl();
    let Some(sd) = build_pipe_sd_from_sddl(&sddl) else {
        return OwnedHandle(INVALID_HANDLE_VAL);
    };
    let sa = SecurityAttributes {
        n_length: size_of::<SecurityAttributes>() as u32,
        lp_security_descriptor: sd.0,
        b_inherit_handle: 0,
    };
    OwnedHandle(CreateNamedPipeW(
        pipe_name.as_ptr(),
        PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
        1,
        PIPE_BUFFER_BYTES,
        PIPE_BUFFER_BYTES,
        0,
        &sa,
    ))
}

// ============================================================================
// Versioned IPC Protocol (TOML-encoded flat envelope; zero extra crate bloat)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputCaptureKind {
    Hotkey,
    Trigger,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveModulesSnapshot {
    pub mouse_hook_active: bool,
    pub keyboard_hook_active: bool,
    pub free_cursor_running: bool,
    pub alt_tab_running: bool,
    pub window_memory_running: bool,
    pub saved_window_entries: usize,
    pub hidden_windows_count: usize,
    #[serde(default)]
    pub daemon_working_set_bytes: u64,
    #[serde(default)]
    pub daemon_private_bytes: u64,
    #[serde(default)]
    pub titlebar_ram_bytes: u64,
    #[serde(default)]
    pub hotkeys_ram_bytes: u64,
    #[serde(default)]
    pub free_cursor_ram_bytes: u64,
    #[serde(default)]
    pub alt_tab_ram_bytes: u64,
    #[serde(default)]
    pub window_memory_ram_bytes: u64,
    #[serde(default)]
    pub screenshots_busy: bool,
    #[serde(default)]
    pub screenshots_ram_bytes: u64,
    #[serde(default)]
    pub secondary_taskbar_running: bool,
    #[serde(default)]
    pub secondary_taskbar_count: usize,
    #[serde(default)]
    pub secondary_taskbar_ram_bytes: u64,
    #[serde(default)]
    pub image_viewer_open: bool,
    #[serde(default)]
    pub image_viewer_ram_bytes: u64,
    #[serde(default)]
    pub image_editor_open: bool,
    #[serde(default)]
    pub image_editor_ram_bytes: u64,
    #[serde(default)]
    pub launcher_running: bool,
    #[serde(default)]
    pub launcher_indexing: bool,
    #[serde(default)]
    pub launcher_indexed_count: usize,
    #[serde(default)]
    pub launcher_ram_bytes: u64,
    #[serde(default)]
    pub window_snap_running: bool,
    #[serde(default)]
    pub window_snap_ram_bytes: u64,
    #[serde(default)]
    pub app_profiles_running: bool,
    #[serde(default)]
    pub app_profiles_count: usize,
    #[serde(default)]
    pub app_profiles_ram_bytes: u64,
    #[serde(default)]
    pub clipboard_history_running: bool,
    #[serde(default)]
    pub clipboard_history_count: usize,
    #[serde(default)]
    pub clipboard_history_ram_bytes: u64,
    #[serde(default)]
    pub process_killer_picker_open: bool,
    #[serde(default)]
    pub process_killer_ram_bytes: u64,
    #[serde(default)]
    pub hotkey_conflicts: Vec<String>,
}

/// Serializable diagnostic ring-buffer entry sent from daemon to `--settings` (zero disk I/O).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagLogEntryWire {
    pub unix_secs: u64,
    pub pid: u32,
    pub level: String,
    pub component: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    ReadyToApply,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpdateStatusSnapshot {
    #[serde(default)]
    pub phase: UpdatePhase,
    #[serde(default)]
    pub checked_at_unix: u64,
    #[serde(default)]
    pub available_version: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub release_url: String,
    #[serde(default)]
    pub exe_name: String,
    #[serde(default)]
    pub exe_size: u64,
    #[serde(default)]
    pub has_sha256: bool,
    #[serde(default)]
    pub sha256_verified: bool,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone)]
pub enum IpcRequest {
    GetRuntimeState,
    ApplyConfig(AppConfig),
    BeginInputCapture(InputCaptureKind),
    CancelInputCapture,
    ClearWindowMemory,
    ClearClipboardHistory,
    RebuildLauncherIndex,
    GetDiagLogs,
    ClearDiagLogs,
    GetAppProfiles,
    UpsertAppProfile(AppProfileRecord),
    DeleteAppProfile(String),
    OpenScreenshotEditor(String),
    OpenScreenshotViewer(String),
    OpenImageEditor(Option<String>),
    GetUpdateStatus,
    CheckForUpdates,
    InstallUpdate,
    SkipUpdateVersion(String),
    ClientDisconnected,
}

#[derive(Debug, Clone)]
pub enum IpcResponse {
    RuntimeState {
        config: AppConfig,
        modules: ActiveModulesSnapshot,
    },
    ApplyResult {
        ok: bool,
        error: Option<String>,
        modules: ActiveModulesSnapshot,
    },
    WindowHistoryCleared {
        cleared_count: usize,
    },
    ClipboardHistoryCleared {
        cleared_count: usize,
    },
    LauncherIndexRebuilt {
        indexed_count: usize,
    },
    DiagLogs {
        entries: Vec<DiagLogEntryWire>,
    },
    AppProfiles {
        profiles: Vec<AppProfileRecord>,
    },
    UpdateStatus(UpdateStatusSnapshot),
    InputCapturedHotkey {
        modifiers: u8,
        vk: u16,
    },
    InputCapturedTrigger {
        packed: u32,
    },
    ScreenshotsHistoryChanged,
    FocusWindow,
    FocusSystemTab,
    DaemonExiting,
}

/// Flat TOML-serializable IPC envelope.
/// IMPORTANT: All scalar fields MUST precede table/struct fields (`modules`, `config`)
/// so `toml::to_string` never emits `Error::ValueAfterTable`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WireEnvelope {
    version: u16,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_kind: Option<InputCaptureKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exe_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleared_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    indexed_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modifiers: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vk: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    packed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modules: Option<ActiveModulesSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    config: Option<AppConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<AppProfileRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update_status: Option<UpdateStatusSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    diag_entries: Vec<DiagLogEntryWire>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    app_profiles: Vec<AppProfileRecord>,
}

impl WireEnvelope {
    fn empty(kind: &str) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            kind: kind.into(),
            capture_kind: None,
            ok: None,
            error: None,
            path: None,
            exe_name: None,
            update_version: None,
            cleared_count: None,
            indexed_count: None,
            modifiers: None,
            vk: None,
            packed: None,
            modules: None,
            config: None,
            profile: None,
            update_status: None,
            diag_entries: Vec::new(),
            app_profiles: Vec::new(),
        }
    }

    fn from_request(req: &IpcRequest) -> Option<Self> {
        let mut env = match req {
            IpcRequest::GetRuntimeState => Self::empty("get_state"),
            IpcRequest::ApplyConfig(cfg) => {
                let mut e = Self::empty("apply_config");
                e.config = Some(cfg.clone());
                e
            }
            IpcRequest::BeginInputCapture(kind) => {
                let mut e = Self::empty("begin_capture");
                e.capture_kind = Some(*kind);
                e
            }
            IpcRequest::CancelInputCapture => Self::empty("cancel_capture"),
            IpcRequest::ClearWindowMemory => Self::empty("clear_winmem"),
            IpcRequest::ClearClipboardHistory => Self::empty("clear_clipboard_history"),
            IpcRequest::RebuildLauncherIndex => Self::empty("rebuild_launcher_index"),
            IpcRequest::GetDiagLogs => Self::empty("get_diag_logs"),
            IpcRequest::ClearDiagLogs => Self::empty("clear_diag_logs"),
            IpcRequest::GetAppProfiles => Self::empty("get_app_profiles"),
            IpcRequest::UpsertAppProfile(profile) => {
                let mut e = Self::empty("upsert_app_profile");
                e.profile = Some(profile.clone());
                e
            }
            IpcRequest::DeleteAppProfile(exe_name) => {
                let mut e = Self::empty("delete_app_profile");
                e.exe_name = Some(exe_name.clone());
                e
            }
            IpcRequest::OpenScreenshotEditor(path) => {
                let mut e = Self::empty("open_screenshot_editor");
                e.path = Some(path.clone());
                e
            }
            IpcRequest::OpenScreenshotViewer(path) => {
                let mut e = Self::empty("open_screenshot_viewer");
                e.path = Some(path.clone());
                e
            }
            IpcRequest::OpenImageEditor(path) => {
                let mut e = Self::empty("open_image_editor");
                e.path = path.clone();
                e
            }
            IpcRequest::GetUpdateStatus => Self::empty("get_update_status"),
            IpcRequest::CheckForUpdates => Self::empty("check_for_updates"),
            IpcRequest::InstallUpdate => Self::empty("install_update"),
            IpcRequest::SkipUpdateVersion(ver) => {
                let mut e = Self::empty("skip_update_version");
                e.update_version = Some(ver.clone());
                e
            }
            IpcRequest::ClientDisconnected => return None,
        };
        env.version = IPC_PROTOCOL_VERSION;
        Some(env)
    }

    fn into_request(self) -> Option<IpcRequest> {
        if self.version != IPC_PROTOCOL_VERSION {
            return None;
        }
        match self.kind.as_str() {
            "get_state" => Some(IpcRequest::GetRuntimeState),
            "apply_config" => self.config.map(IpcRequest::ApplyConfig),
            "begin_capture" => self.capture_kind.map(IpcRequest::BeginInputCapture),
            "cancel_capture" => Some(IpcRequest::CancelInputCapture),
            "clear_winmem" => Some(IpcRequest::ClearWindowMemory),
            "clear_clipboard_history" => Some(IpcRequest::ClearClipboardHistory),
            "rebuild_launcher_index" => Some(IpcRequest::RebuildLauncherIndex),
            "get_diag_logs" => Some(IpcRequest::GetDiagLogs),
            "clear_diag_logs" => Some(IpcRequest::ClearDiagLogs),
            "get_app_profiles" => Some(IpcRequest::GetAppProfiles),
            "upsert_app_profile" => self.profile.map(IpcRequest::UpsertAppProfile),
            "delete_app_profile" => self.exe_name.map(IpcRequest::DeleteAppProfile),
            "open_screenshot_editor" => self.path.map(IpcRequest::OpenScreenshotEditor),
            "open_screenshot_viewer" => self.path.map(IpcRequest::OpenScreenshotViewer),
            "open_image_editor" => Some(IpcRequest::OpenImageEditor(self.path)),
            "get_update_status" => Some(IpcRequest::GetUpdateStatus),
            "check_for_updates" => Some(IpcRequest::CheckForUpdates),
            "install_update" => Some(IpcRequest::InstallUpdate),
            "skip_update_version" => self.update_version.map(IpcRequest::SkipUpdateVersion),
            _ => None,
        }
    }

    fn from_response(resp: &IpcResponse) -> Self {
        match resp {
            IpcResponse::RuntimeState { config, modules } => {
                let mut e = Self::empty("runtime_state");
                e.config = Some(config.clone());
                e.modules = Some(modules.clone());
                e
            }
            IpcResponse::ApplyResult { ok, error, modules } => {
                let mut e = Self::empty("apply_result");
                e.ok = Some(*ok);
                e.error = error.clone();
                e.modules = Some(modules.clone());
                e
            }
            IpcResponse::WindowHistoryCleared { cleared_count } => {
                let mut e = Self::empty("winmem_cleared");
                e.cleared_count = Some(*cleared_count);
                e
            }
            IpcResponse::ClipboardHistoryCleared { cleared_count } => {
                let mut e = Self::empty("clipboard_history_cleared");
                e.cleared_count = Some(*cleared_count);
                e
            }
            IpcResponse::LauncherIndexRebuilt { indexed_count } => {
                let mut e = Self::empty("launcher_index_rebuilt");
                e.indexed_count = Some(*indexed_count);
                e
            }
            IpcResponse::DiagLogs { entries } => {
                let mut e = Self::empty("diag_logs");
                e.diag_entries = entries.clone();
                e
            }
            IpcResponse::AppProfiles { profiles } => {
                let mut e = Self::empty("app_profiles");
                e.app_profiles = profiles.clone();
                e
            }
            IpcResponse::UpdateStatus(status) => {
                let mut e = Self::empty("update_status");
                e.update_status = Some(status.clone());
                e
            }
            IpcResponse::InputCapturedHotkey { modifiers, vk } => {
                let mut e = Self::empty("captured_hotkey");
                e.modifiers = Some(*modifiers);
                e.vk = Some(*vk);
                e
            }
            IpcResponse::InputCapturedTrigger { packed } => {
                let mut e = Self::empty("captured_trigger");
                e.packed = Some(*packed);
                e
            }
            IpcResponse::ScreenshotsHistoryChanged => Self::empty("screenshots_history_changed"),
            IpcResponse::FocusWindow => Self::empty("focus_window"),
            IpcResponse::FocusSystemTab => Self::empty("focus_system_tab"),
            IpcResponse::DaemonExiting => Self::empty("daemon_exiting"),
        }
    }

    fn into_response(self) -> Option<IpcResponse> {
        if self.version != IPC_PROTOCOL_VERSION {
            return None;
        }
        match self.kind.as_str() {
            "runtime_state" => Some(IpcResponse::RuntimeState {
                config: self.config?,
                modules: self.modules.unwrap_or_default(),
            }),
            "apply_result" => Some(IpcResponse::ApplyResult {
                ok: self.ok.unwrap_or(false),
                error: self.error,
                modules: self.modules.unwrap_or_default(),
            }),
            "winmem_cleared" => Some(IpcResponse::WindowHistoryCleared {
                cleared_count: self.cleared_count.unwrap_or(0),
            }),
            "clipboard_history_cleared" => Some(IpcResponse::ClipboardHistoryCleared {
                cleared_count: self.cleared_count.unwrap_or(0),
            }),
            "launcher_index_rebuilt" => Some(IpcResponse::LauncherIndexRebuilt {
                indexed_count: self.indexed_count.unwrap_or(0),
            }),
            "diag_logs" => Some(IpcResponse::DiagLogs {
                entries: self.diag_entries,
            }),
            "app_profiles" => Some(IpcResponse::AppProfiles {
                profiles: self.app_profiles,
            }),
            "update_status" => Some(IpcResponse::UpdateStatus(self.update_status?)),
            "captured_hotkey" => Some(IpcResponse::InputCapturedHotkey {
                modifiers: self.modifiers?,
                vk: self.vk?,
            }),
            "captured_trigger" => Some(IpcResponse::InputCapturedTrigger {
                packed: self.packed?,
            }),
            "screenshots_history_changed" => Some(IpcResponse::ScreenshotsHistoryChanged),
            "focus_window" => Some(IpcResponse::FocusWindow),
            "focus_system_tab" => Some(IpcResponse::FocusSystemTab),
            "daemon_exiting" => Some(IpcResponse::DaemonExiting),
            _ => None,
        }
    }
}

fn encode_frame(envelope: &WireEnvelope) -> Option<Vec<u8>> {
    let payload = toml::to_string(envelope).ok()?;
    let bytes = payload.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_IPC_FRAME_BYTES {
        return None;
    }
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
    Some(frame)
}

fn decode_payload(bytes: &[u8]) -> Option<WireEnvelope> {
    if bytes.is_empty() || bytes.len() > MAX_IPC_FRAME_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    toml::from_str::<WireEnvelope>(text).ok()
}

/// Incremental length-prefixed frame reassembler with strict maximum frame size enforcement.
struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    fn clear(&mut self) {
        self.buf.clear();
        if self.buf.capacity() > MAX_IPC_FRAME_BYTES * 2 {
            self.buf.shrink_to(4096);
        }
    }

    /// Appends `chunk` and returns all complete valid payloads, or `Err(())` on protocol violation.
    fn push_and_drain(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, ()> {
        // Allow up to 2 full frames in transit when two valid frames arrive back-to-back in one read.
        if self.buf.len().saturating_add(chunk.len()) > MAX_IPC_FRAME_BYTES * 2 + 16 {
            return Err(());
        }
        self.buf.extend_from_slice(chunk);

        let mut frames = Vec::new();
        let mut consumed = 0usize;
        let total = self.buf.len();
        while total - consumed >= 4 {
            let hdr = &self.buf[consumed..consumed + 4];
            let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            if len == 0 || len > MAX_IPC_FRAME_BYTES {
                self.buf.clear();
                return Err(());
            }
            if total - consumed < 4 + len {
                break;
            }
            frames.push(self.buf[consumed + 4..consumed + 4 + len].to_vec());
            consumed += 4 + len;
        }
        if consumed == total {
            self.buf.clear();
        } else if consumed > 0 {
            self.buf.drain(..consumed);
        }
        Ok(frames)
    }
}

#[cfg(windows)]
unsafe fn write_all_overlapped(
    pipe: isize,
    data: &[u8],
    write_event: isize,
    stop_event: isize,
) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let _ = ResetEvent(write_event);
        let mut ov = Overlapped {
            h_event: write_event,
            ..Default::default()
        };
        let mut written: u32 = 0;
        let remaining = &data[offset..];
        let chunk_len = remaining.len().min(u32::MAX as usize) as u32;
        let ok = WriteFile(pipe, remaining.as_ptr(), chunk_len, &mut written, &mut ov);
        if ok == 0 {
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return false;
            }
            let handles = [stop_event, write_event];
            let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
            if wait != WAIT_OBJECT_0 + 1 {
                let _ = CancelIoEx(pipe, &mut ov);
                let _ = GetOverlappedResult(pipe, &mut ov, &mut written, 1);
                return false;
            }
            if GetOverlappedResult(pipe, &mut ov, &mut written, 0) == 0 {
                return false;
            }
        }
        if written == 0 {
            return false;
        }
        offset += written as usize;
    }
    true
}

/// Flushes `data` with a bounded timeout on `write_event` ONLY (ignoring an already-signaled `stop_event`),
/// used during graceful shutdown so `DaemonExiting` reaches connected clients reliably.
#[cfg(windows)]
unsafe fn write_all_overlapped_timeout(
    pipe: isize,
    data: &[u8],
    write_event: isize,
    timeout_ms: u32,
) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let _ = ResetEvent(write_event);
        let mut ov = Overlapped {
            h_event: write_event,
            ..Default::default()
        };
        let mut written: u32 = 0;
        let remaining = &data[offset..];
        let chunk_len = remaining.len().min(u32::MAX as usize) as u32;
        let ok = WriteFile(pipe, remaining.as_ptr(), chunk_len, &mut written, &mut ov);
        if ok == 0 {
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return false;
            }
            let handles = [write_event];
            let wait = WaitForMultipleObjects(1, handles.as_ptr(), 0, timeout_ms);
            if wait != WAIT_OBJECT_0 {
                let _ = CancelIoEx(pipe, &mut ov);
                let _ = GetOverlappedResult(pipe, &mut ov, &mut written, 1);
                return false;
            }
            if GetOverlappedResult(pipe, &mut ov, &mut written, 0) == 0 {
                return false;
            }
        }
        if written == 0 {
            return false;
        }
        offset += written as usize;
    }
    true
}

// ============================================================================
// Daemon IPC Server (single zero-CPU WaitForMultipleObjects thread)
// ============================================================================

struct ServerShared {
    incoming: Mutex<VecDeque<IpcRequest>>,
    outgoing: Mutex<VecDeque<Vec<u8>>>,
    client_connected: AtomicBool,
    stop_requested: AtomicBool,
    stop_event: isize,
    outbox_event: isize,
}

pub struct IpcServer {
    shared: Arc<ServerShared>,
    handle: Option<JoinHandle<()>>,
}

impl IpcServer {
    pub fn start(daemon_hwnd: HWND) -> Self {
        #[cfg(windows)]
        let (stop_event, outbox_event) = unsafe {
            (
                CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
                CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
            )
        };
        #[cfg(not(windows))]
        let (stop_event, outbox_event) = (0isize, 0isize);

        let shared = Arc::new(ServerShared {
            incoming: Mutex::new(VecDeque::new()),
            outgoing: Mutex::new(VecDeque::new()),
            client_connected: AtomicBool::new(false),
            stop_requested: AtomicBool::new(false),
            stop_event,
            outbox_event,
        });

        let daemon_hwnd_raw = daemon_hwnd.0 as isize;
        let thread_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("easilith-ipc-srv".into())
            .spawn(move || {
                run_ipc_server_thread(thread_shared, daemon_hwnd_raw);
            })
            .ok();

        Self { shared, handle }
    }

    pub fn is_client_connected(&self) -> bool {
        self.shared.client_connected.load(Ordering::Acquire)
    }

    pub fn drain_requests(&self) -> Vec<IpcRequest> {
        self.shared
            .incoming
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn send(&self, response: IpcResponse) -> bool {
        if !self.is_client_connected() {
            return false;
        }
        let env = WireEnvelope::from_response(&response);
        let Some(frame) = encode_frame(&env) else {
            return false;
        };
        if let Ok(mut out) = self.shared.outgoing.lock() {
            if out.len() >= 32 {
                out.pop_front();
            }
            out.push_back(frame);
        }
        #[cfg(windows)]
        if self.shared.outbox_event != 0 {
            // SAFETY: Wakes the IPC server's WaitForMultipleObjects loop to flush outgoing frames.
            unsafe {
                let _ = SetEvent(self.shared.outbox_event);
            }
        }
        true
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = self.send(IpcResponse::DaemonExiting);
        self.shared.stop_requested.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        if self.shared.stop_event != 0 {
            // SAFETY: Signals stop_event to wake ConnectNamedPipe / ReadFile waits immediately.
            unsafe {
                let _ = SetEvent(self.shared.stop_event);
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        unsafe {
            if self.shared.stop_event != 0 {
                let _ = CloseHandle(self.shared.stop_event);
            }
            if self.shared.outbox_event != 0 {
                let _ = CloseHandle(self.shared.outbox_event);
            }
        }
    }
}

#[cfg(windows)]
fn run_ipc_server_thread(shared: Arc<ServerShared>, daemon_hwnd_raw: isize) {
    let pipe_name = session_pipe_name_wide();

    // SAFETY: Creates a single-instance per-session Named Pipe with High Integrity DACL
    // and Overlapped I/O so the thread consumes 0.0% CPU while waiting for connections or data.
    unsafe {
        if shared.stop_event == 0
            || shared.stop_event == INVALID_HANDLE_VAL
            || shared.outbox_event == 0
            || shared.outbox_event == INVALID_HANDLE_VAL
        {
            crate::diag_log::log_error("ipc", "Failed to create IPC server synchronization events");
            return;
        }
        let mut pipe = create_secured_named_pipe(&pipe_name);
        if !pipe.is_valid() {
            crate::diag_log::log_error(
                "ipc",
                format!("create_secured_named_pipe failed (win32 err={})", GetLastError()),
            );
            return;
        }

        let io_event = OwnedHandle(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()));
        let write_event = OwnedHandle(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()));
        if !io_event.is_valid() || !write_event.is_valid() {
            crate::diag_log::log_error("ipc", "Failed to create IPC server I/O events");
            return;
        }

        let mut read_buf = [0u8; 4096];
        let mut decoder = FrameDecoder::new();
        let mut consecutive_connect_failures: u32 = 0;

        while !shared.stop_requested.load(Ordering::Acquire) {
            if !pipe.is_valid() {
                pipe = create_secured_named_pipe(&pipe_name);
                if !pipe.is_valid() {
                    let err = GetLastError();
                    crate::diag_log::log_warn(
                        "ipc",
                        format!("create_secured_named_pipe retry failed (win32 err={})", err),
                    );
                    let handles = [shared.stop_event];
                    let _ = WaitForMultipleObjects(1, handles.as_ptr(), 0, 200);
                    continue;
                }
                consecutive_connect_failures = 0;
            }

            let _ = ResetEvent(io_event.raw());
            let mut conn_ov = Overlapped {
                h_event: io_event.raw(),
                ..Default::default()
            };

            let connected = if ConnectNamedPipe(pipe.raw(), &mut conn_ov) != 0 {
                true
            } else {
                match GetLastError() {
                    ERROR_PIPE_CONNECTED => true,
                    ERROR_IO_PENDING => {
                        let handles = [shared.stop_event, io_event.raw()];
                        let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                        if wait == WAIT_OBJECT_0 + 1 {
                            let mut transferred: u32 = 0;
                            GetOverlappedResult(pipe.raw(), &mut conn_ov, &mut transferred, 0) != 0
                        } else {
                            let _ = CancelIoEx(pipe.raw(), &mut conn_ov);
                            let mut transferred: u32 = 0;
                            let _ =
                                GetOverlappedResult(pipe.raw(), &mut conn_ov, &mut transferred, 1);
                            false
                        }
                    }
                    _ => false,
                }
            };

            if shared.stop_requested.load(Ordering::Acquire) {
                break;
            }
            if !connected {
                let err = GetLastError();
                let _ = DisconnectNamedPipe(pipe.raw());
                consecutive_connect_failures = consecutive_connect_failures.saturating_add(1);
                crate::diag_log::log_warn(
                    "ipc",
                    format!(
                        "ConnectNamedPipe transient failure (win32 err={}, attempt={})",
                        err, consecutive_connect_failures
                    ),
                );
                if consecutive_connect_failures >= 5 {
                    // Close the existing single-instance pipe handle first; otherwise
                    // `FILE_FLAG_FIRST_PIPE_INSTANCE` + `nMaxInstances = 1` always fails with
                    // `ERROR_ACCESS_DENIED`.
                    pipe = OwnedHandle(INVALID_HANDLE_VAL);
                    let replacement = create_secured_named_pipe(&pipe_name);
                    if replacement.is_valid() {
                        pipe = replacement;
                        consecutive_connect_failures = 0;
                    } else {
                        let recreate_err = GetLastError();
                        crate::diag_log::log_warn(
                            "ipc",
                            format!(
                                "create_secured_named_pipe recreation failed (win32 err={})",
                                recreate_err
                            ),
                        );
                    }
                }
                let wait_ms = if consecutive_connect_failures >= 5 {
                    200
                } else {
                    50
                };
                let handles = [shared.stop_event];
                let _ = WaitForMultipleObjects(1, handles.as_ptr(), 0, wait_ms);
                continue;
            }
            consecutive_connect_failures = 0;

            // Clear stale queued outgoing frames from any prior client before marking connected.
            if let Ok(mut out) = shared.outgoing.lock() {
                out.clear();
            }
            let _ = ResetEvent(shared.outbox_event);
            decoder.clear();
            shared.client_connected.store(true, Ordering::Release);

            // Active client session loop: single-thread WaitForMultipleObjects over
            // [stop_event, overlapped_read_event, outbox_event].
            let mut read_ov = Overlapped::default();
            let mut read_pending = false;

            loop {
                if shared.stop_requested.load(Ordering::Acquire) {
                    flush_server_outbox_with_timeout(pipe.raw(), &shared, write_event.raw(), 150);
                    break;
                }

                if !read_pending {
                    let _ = ResetEvent(io_event.raw());
                    read_ov = Overlapped {
                        h_event: io_event.raw(),
                        ..Default::default()
                    };
                    let mut immediate_read: u32 = 0;
                    let ok = ReadFile(
                        pipe.raw(),
                        read_buf.as_mut_ptr(),
                        read_buf.len() as u32,
                        &mut immediate_read,
                        &mut read_ov,
                    );
                    if ok != 0 {
                        if immediate_read == 0
                            || !process_server_chunk(
                                &mut decoder,
                                &read_buf[..immediate_read as usize],
                                &shared,
                                daemon_hwnd_raw,
                            )
                        {
                            break;
                        }
                        continue;
                    } else if GetLastError() == ERROR_IO_PENDING {
                        read_pending = true;
                    } else {
                        break;
                    }
                }

                let handles = [shared.stop_event, io_event.raw(), shared.outbox_event];
                let wait = WaitForMultipleObjects(3, handles.as_ptr(), 0, INFINITE);

                if wait == WAIT_OBJECT_0 {
                    // Wait on write_event with a 150 ms bound so DaemonExiting enters the pipe
                    // buffer without ever blocking indefinitely on a frozen client.
                    flush_server_outbox_with_timeout(pipe.raw(), &shared, write_event.raw(), 150);
                    break;
                } else if wait == WAIT_OBJECT_0 + 1 {
                    read_pending = false;
                    let mut nread: u32 = 0;
                    if GetOverlappedResult(pipe.raw(), &mut read_ov, &mut nread, 0) == 0
                        || nread == 0
                    {
                        break;
                    }
                    if !process_server_chunk(
                        &mut decoder,
                        &read_buf[..nread as usize],
                        &shared,
                        daemon_hwnd_raw,
                    ) {
                        break;
                    }
                } else if wait == WAIT_OBJECT_0 + 2 {
                    if !flush_server_outbox(
                        pipe.raw(),
                        &shared,
                        write_event.raw(),
                        shared.stop_event,
                    ) {
                        break;
                    }
                } else {
                    break;
                }
            }

            if read_pending {
                let _ = CancelIoEx(pipe.raw(), &mut read_ov);
                let mut ignored: u32 = 0;
                let _ = GetOverlappedResult(pipe.raw(), &mut read_ov, &mut ignored, 1);
            }

            shared.client_connected.store(false, Ordering::Release);
            decoder.clear();

            if !shared.stop_requested.load(Ordering::Acquire) {
                let _ = DisconnectNamedPipe(pipe.raw());
                // Notify daemon control HWND on disconnect so any active InputCapture is canceled
                // and temporary capture hooks are immediately unhooked.
                push_server_request(&shared, IpcRequest::ClientDisconnected, daemon_hwnd_raw);
            }
        }
    }
}

#[cfg(not(windows))]
fn run_ipc_server_thread(_shared: Arc<ServerShared>, _daemon_hwnd_raw: isize) {}

#[cfg(windows)]
unsafe fn flush_server_outbox(
    pipe: isize,
    shared: &ServerShared,
    write_event: isize,
    stop_event: isize,
) -> bool {
    let frames: Vec<Vec<u8>> = {
        let Ok(mut out) = shared.outgoing.lock() else {
            return true;
        };
        let _ = ResetEvent(shared.outbox_event);
        out.drain(..).collect()
    };
    for frame in frames {
        if !write_all_overlapped(pipe, &frame, write_event, stop_event) {
            return false;
        }
    }
    true
}

#[cfg(windows)]
unsafe fn flush_server_outbox_with_timeout(
    pipe: isize,
    shared: &ServerShared,
    write_event: isize,
    timeout_ms: u32,
) -> bool {
    let frames: Vec<Vec<u8>> = {
        let Ok(mut out) = shared.outgoing.lock() else {
            return true;
        };
        let _ = ResetEvent(shared.outbox_event);
        out.drain(..).collect()
    };
    for frame in frames {
        if !write_all_overlapped_timeout(pipe, &frame, write_event, timeout_ms) {
            return false;
        }
    }
    true
}

fn push_server_request(shared: &ServerShared, req: IpcRequest, daemon_hwnd_raw: isize) {
    if let Ok(mut queue) = shared.incoming.lock() {
        if queue.len() >= 32 {
            queue.pop_front();
        }
        queue.push_back(req);
    }
    if daemon_hwnd_raw != 0 {
        // SAFETY: Posts custom wake message to the daemon's HWND_MESSAGE control window.
        unsafe {
            let _ = PostMessageW(
                HWND(daemon_hwnd_raw as *mut _),
                WM_APP_IPC_DISPATCH,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn process_server_chunk(
    decoder: &mut FrameDecoder,
    chunk: &[u8],
    shared: &ServerShared,
    daemon_hwnd_raw: isize,
) -> bool {
    let frames = match decoder.push_and_drain(chunk) {
        Ok(f) => f,
        Err(()) => {
            crate::diag_log::log_warn("ipc", "Server FrameDecoder rejected malformed/oversized frame");
            return false;
        }
    };
    for payload in frames {
        if let Some(env) = decode_payload(&payload) {
            if let Some(req) = env.into_request() {
                push_server_request(shared, req, daemon_hwnd_raw);
            }
        } else {
            crate::diag_log::log_warn("ipc", "Server failed to decode WireEnvelope request");
        }
    }
    true
}

// ============================================================================
// Ephemeral Settings UI IPC Client
// ============================================================================

struct ClientShared {
    incoming: Mutex<VecDeque<IpcResponse>>,
    outgoing: Mutex<VecDeque<Vec<u8>>>,
    connected: AtomicBool,
    stop_requested: AtomicBool,
    stop_event: isize,
    outbox_event: isize,
    notify_hwnd: std::sync::atomic::AtomicIsize,
}

pub struct IpcClient {
    shared: Arc<ClientShared>,
    handle: Option<JoinHandle<()>>,
}

impl IpcClient {
    /// Connects to the running daemon's Named Pipe. Returns `None` if the daemon is not running
    /// (allowing `--settings` to fall back gracefully to standalone config editing).
    pub fn connect() -> Option<Self> {
        #[cfg(windows)]
        {
            let pipe_name = session_pipe_name_wide();
            // SAFETY: Opens existing per-session Named Pipe with SECURITY_ANONYMOUS impersonation level
            // and FILE_FLAG_OVERLAPPED for zero-CPU full-duplex messaging.
            let pipe_raw = unsafe {
                let mut handle = CreateFileW(
                    pipe_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    0,
                );
                if handle == INVALID_HANDLE_VAL && GetLastError() == ERROR_PIPE_BUSY {
                    if WaitNamedPipeW(pipe_name.as_ptr(), 1500) != 0 {
                        handle = CreateFileW(
                            pipe_name.as_ptr(),
                            GENERIC_READ | GENERIC_WRITE,
                            0,
                            std::ptr::null(),
                            OPEN_EXISTING,
                            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                            0,
                        );
                    }
                }
                handle
            };

            if pipe_raw == 0 || pipe_raw == INVALID_HANDLE_VAL {
                return None;
            }

            let (stop_event, outbox_event) = unsafe {
                (
                    CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
                    CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()),
                )
            };
            if stop_event == 0 || outbox_event == 0 {
                unsafe {
                    let _ = CloseHandle(pipe_raw);
                    if stop_event != 0 {
                        let _ = CloseHandle(stop_event);
                    }
                    if outbox_event != 0 {
                        let _ = CloseHandle(outbox_event);
                    }
                }
                return None;
            }

            let shared = Arc::new(ClientShared {
                incoming: Mutex::new(VecDeque::new()),
                outgoing: Mutex::new(VecDeque::new()),
                connected: AtomicBool::new(true),
                stop_requested: AtomicBool::new(false),
                stop_event,
                outbox_event,
                notify_hwnd: std::sync::atomic::AtomicIsize::new(0),
            });

            let thread_shared = Arc::clone(&shared);
            let pipe_owned = OwnedHandle(pipe_raw);
            let handle = match thread::Builder::new()
                .name("easilith-ipc-cli".into())
                .spawn(move || {
                    run_ipc_client_thread(pipe_owned, thread_shared);
                }) {
                Ok(h) => h,
                Err(_) => {
                    unsafe {
                        let _ = CloseHandle(stop_event);
                        let _ = CloseHandle(outbox_event);
                    }
                    return None;
                }
            };

            Some(Self {
                shared,
                handle: Some(handle),
            })
        }

        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn set_notify_hwnd(&self, hwnd: HWND) {
        self.shared
            .notify_hwnd
            .store(hwnd.0 as isize, Ordering::SeqCst);
        let has_pending = self
            .shared
            .incoming
            .lock()
            .map(|q| !q.is_empty())
            .unwrap_or(false);
        if has_pending && !hwnd.0.is_null() {
            // SAFETY: Wakes the Settings window if an initial response arrived before HWND registration.
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_IPC_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::Acquire)
    }

    pub fn send(&self, request: IpcRequest) -> bool {
        if !self.is_connected() {
            return false;
        }
        let Some(env) = WireEnvelope::from_request(&request) else {
            return false;
        };
        let Some(frame) = encode_frame(&env) else {
            return false;
        };
        if let Ok(mut out) = self.shared.outgoing.lock() {
            if out.len() >= 32 {
                out.pop_front();
            }
            out.push_back(frame);
        }
        #[cfg(windows)]
        if self.shared.outbox_event != 0 {
            // SAFETY: Wakes client IPC thread to transmit outgoing request frame.
            unsafe {
                let _ = SetEvent(self.shared.outbox_event);
            }
        }
        true
    }

    pub fn drain_responses(&self) -> Vec<IpcResponse> {
        self.shared
            .incoming
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.shared.stop_requested.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        if self.shared.stop_event != 0 {
            // SAFETY: Signals stop_event to unblock client IPC thread immediately.
            unsafe {
                let _ = SetEvent(self.shared.stop_event);
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        unsafe {
            if self.shared.stop_event != 0 {
                let _ = CloseHandle(self.shared.stop_event);
            }
            if self.shared.outbox_event != 0 {
                let _ = CloseHandle(self.shared.outbox_event);
            }
        }
    }
}

#[cfg(windows)]
fn run_ipc_client_thread(pipe: OwnedHandle, shared: Arc<ClientShared>) {
    unsafe {
        let io_event = OwnedHandle(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()));
        let write_event = OwnedHandle(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()));
        if !io_event.is_valid() || !write_event.is_valid() {
            shared.connected.store(false, Ordering::Release);
            notify_client_hwnd(&shared);
            return;
        }

        let mut read_buf = [0u8; 4096];
        let mut decoder = FrameDecoder::new();
        let mut read_ov = Overlapped::default();
        let mut read_pending = false;

        loop {
            if shared.stop_requested.load(Ordering::Acquire) {
                break;
            }

            if !read_pending {
                let _ = ResetEvent(io_event.raw());
                read_ov = Overlapped {
                    h_event: io_event.raw(),
                    ..Default::default()
                };
                let mut immediate_read: u32 = 0;
                let ok = ReadFile(
                    pipe.raw(),
                    read_buf.as_mut_ptr(),
                    read_buf.len() as u32,
                    &mut immediate_read,
                    &mut read_ov,
                );
                if ok != 0 {
                    if immediate_read == 0
                        || !process_client_chunk(
                            &mut decoder,
                            &read_buf[..immediate_read as usize],
                            &shared,
                        )
                    {
                        break;
                    }
                    continue;
                } else if GetLastError() == ERROR_IO_PENDING {
                    read_pending = true;
                } else {
                    break;
                }
            }

            let handles = [shared.stop_event, io_event.raw(), shared.outbox_event];
            let wait = WaitForMultipleObjects(3, handles.as_ptr(), 0, INFINITE);

            if wait == WAIT_OBJECT_0 {
                break;
            } else if wait == WAIT_OBJECT_0 + 1 {
                read_pending = false;
                let mut nread: u32 = 0;
                if GetOverlappedResult(pipe.raw(), &mut read_ov, &mut nread, 0) == 0 || nread == 0 {
                    break;
                }
                if !process_client_chunk(&mut decoder, &read_buf[..nread as usize], &shared) {
                    break;
                }
            } else if wait == WAIT_OBJECT_0 + 2 {
                let frames: Vec<Vec<u8>> = {
                    let Ok(mut out) = shared.outgoing.lock() else {
                        break;
                    };
                    let _ = ResetEvent(shared.outbox_event);
                    out.drain(..).collect()
                };
                let mut write_ok = true;
                for frame in frames {
                    if !write_all_overlapped(pipe.raw(), &frame, write_event.raw(), shared.stop_event)
                    {
                        write_ok = false;
                        break;
                    }
                }
                if !write_ok {
                    break;
                }
            } else {
                break;
            }
        }

        if read_pending {
            let _ = CancelIoEx(pipe.raw(), &mut read_ov);
            let mut ignored: u32 = 0;
            let _ = GetOverlappedResult(pipe.raw(), &mut read_ov, &mut ignored, 1);
        }

        shared.connected.store(false, Ordering::Release);
        if !shared.stop_requested.load(Ordering::Acquire) {
            notify_client_hwnd(&shared);
        }
    }
}

#[cfg(windows)]
fn notify_client_hwnd(shared: &ClientShared) {
    let raw_hwnd = shared.notify_hwnd.load(Ordering::Acquire);
    if raw_hwnd != 0 {
        // SAFETY: Posts custom wake message to the Settings window's Win32 message loop.
        unsafe {
            let _ = PostMessageW(
                HWND(raw_hwnd as *mut _),
                WM_APP_IPC_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[cfg(windows)]
fn process_client_chunk(decoder: &mut FrameDecoder, chunk: &[u8], shared: &ClientShared) -> bool {
    let frames = match decoder.push_and_drain(chunk) {
        Ok(f) => f,
        Err(()) => {
            crate::diag_log::log_warn("ipc", "Client FrameDecoder rejected malformed/oversized frame");
            return false;
        }
    };
    let mut pushed = false;
    for payload in frames {
        if let Some(env) = decode_payload(&payload) {
            if let Some(resp) = env.into_response() {
                if let Ok(mut queue) = shared.incoming.lock() {
                    if queue.len() >= 32 {
                        queue.pop_front();
                    }
                    queue.push_back(resp);
                    pushed = true;
                }
            }
        } else {
            crate::diag_log::log_warn("ipc", "Client failed to decode WireEnvelope response");
        }
    }
    if pushed {
        let raw_hwnd = shared.notify_hwnd.load(Ordering::Acquire);
        if raw_hwnd != 0 {
            // SAFETY: Notifies the Settings window on its Win32 message loop to drain IPC responses.
            unsafe {
                let _ = PostMessageW(
                    HWND(raw_hwnd as *mut _),
                    WM_APP_IPC_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_decoder_handles_fragmentation_and_multiple_frames() {
        let env1 = WireEnvelope::from_request(&IpcRequest::GetRuntimeState).unwrap();
        let env2 = WireEnvelope::from_request(&IpcRequest::ApplyConfig(AppConfig::default())).unwrap();
        let f1 = encode_frame(&env1).unwrap();
        let f2 = encode_frame(&env2).unwrap();

        let mut stream = Vec::with_capacity(f1.len() + f2.len());
        stream.extend_from_slice(&f1);
        stream.extend_from_slice(&f2);

        // Feed 1 byte at a time to test header and payload fragmentation.
        let mut dec = FrameDecoder::new();
        let mut collected = Vec::new();
        for b in &stream {
            let drained = dec.push_and_drain(std::slice::from_ref(b)).unwrap();
            collected.extend(drained);
        }
        assert_eq!(collected.len(), 2);

        let dec1 = decode_payload(&collected[0]).unwrap().into_request().unwrap();
        let dec2 = decode_payload(&collected[1]).unwrap().into_request().unwrap();
        assert!(matches!(dec1, IpcRequest::GetRuntimeState));
        assert!(matches!(dec2, IpcRequest::ApplyConfig(_)));

        // Also test receiving both frames in a single chunk.
        let mut dec_bulk = FrameDecoder::new();
        let all = dec_bulk.push_and_drain(&stream).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn frame_decoder_rejects_invalid_headers_and_oversized_frames() {
        // Zero-length header
        let mut dec = FrameDecoder::new();
        assert!(dec.push_and_drain(&[0, 0, 0, 0]).is_err());

        // Frame exceeding 256 KB limit
        let mut dec_big = FrameDecoder::new();
        let too_big = ((MAX_IPC_FRAME_BYTES as u32) + 1).to_le_bytes();
        assert!(dec_big.push_and_drain(&too_big).is_err());

        // Oversized incoming chunk exceeding decoder buffer cap
        let mut dec_flood = FrameDecoder::new();
        let flood = vec![1u8; MAX_IPC_FRAME_BYTES * 2 + 32];
        assert!(dec_flood.push_and_drain(&flood).is_err());
    }

    #[test]
    fn wire_envelope_toml_roundtrip_all_variants() {
        let mut cfg = AppConfig::default();
        cfg.launcher_folders.push(r"C:\Games".into());
        let snap = ActiveModulesSnapshot {
            mouse_hook_active: true,
            keyboard_hook_active: true,
            saved_window_entries: 42,
            daemon_working_set_bytes: 4_000_000,
            ..Default::default()
        };

        let sample_profile = AppProfileRecord {
            exe_name: "game.exe".into(),
            force_borderless: true,
            auto_free_cursor: true,
            exclude_window_snap: false,
            exclude_window_memory: false,
            updated_at: 1_750_000_000,
        };

        let requests = [
            IpcRequest::GetRuntimeState,
            IpcRequest::ApplyConfig(cfg.clone()),
            IpcRequest::BeginInputCapture(InputCaptureKind::Hotkey),
            IpcRequest::BeginInputCapture(InputCaptureKind::Trigger),
            IpcRequest::CancelInputCapture,
            IpcRequest::ClearWindowMemory,
            IpcRequest::ClearClipboardHistory,
            IpcRequest::RebuildLauncherIndex,
            IpcRequest::GetDiagLogs,
            IpcRequest::ClearDiagLogs,
            IpcRequest::GetAppProfiles,
            IpcRequest::UpsertAppProfile(sample_profile.clone()),
            IpcRequest::DeleteAppProfile("game.exe".into()),
            IpcRequest::OpenScreenshotEditor(r"C:\shot.png".into()),
            IpcRequest::OpenScreenshotViewer(r"C:\shot.webp".into()),
            IpcRequest::OpenImageEditor(None),
            IpcRequest::OpenImageEditor(Some(r"C:\edit.png".into())),
            IpcRequest::GetUpdateStatus,
            IpcRequest::CheckForUpdates,
            IpcRequest::InstallUpdate,
            IpcRequest::SkipUpdateVersion("0.2.0".into()),
        ];
        for req in &requests {
            let env = WireEnvelope::from_request(req).expect("request serializes");
            let frame = encode_frame(&env).expect("frame encodes without ValueAfterTable");
            let mut dec = FrameDecoder::new();
            let payloads = dec.push_and_drain(&frame).unwrap();
            assert_eq!(payloads.len(), 1);
            let parsed = decode_payload(&payloads[0]).unwrap().into_request();
            assert!(parsed.is_some());
        }
        assert!(WireEnvelope::from_request(&IpcRequest::ClientDisconnected).is_none());

        let responses = [
            IpcResponse::RuntimeState {
                config: cfg,
                modules: snap.clone(),
            },
            IpcResponse::ApplyResult {
                ok: false,
                error: Some("test error".into()),
                modules: snap,
            },
            IpcResponse::WindowHistoryCleared { cleared_count: 7 },
            IpcResponse::ClipboardHistoryCleared { cleared_count: 3 },
            IpcResponse::LauncherIndexRebuilt { indexed_count: 1234 },
            IpcResponse::AppProfiles {
                profiles: vec![sample_profile],
            },
            IpcResponse::DiagLogs {
                entries: vec![DiagLogEntryWire {
                    unix_secs: 1_700_000_000,
                    pid: 4242,
                    level: "ERROR".into(),
                    component: "ipc".into(),
                    message: "sample error".into(),
                }],
            },
            IpcResponse::UpdateStatus(UpdateStatusSnapshot {
                phase: UpdatePhase::Available,
                checked_at_unix: 1_750_000_000,
                available_version: "0.2.0".into(),
                published_at: "2026-12-22T10:00:00Z".into(),
                release_url: "https://github.com/aidsoul/easilith/releases/tag/v0.2.0".into(),
                exe_name: "easilith.exe".into(),
                exe_size: 2_500_000,
                has_sha256: true,
                sha256_verified: false,
                downloaded_bytes: 0,
                total_bytes: 2_500_000,
                error: String::new(),
            }),
            IpcResponse::InputCapturedHotkey {
                modifiers: 5,
                vk: 0x46,
            },
            IpcResponse::InputCapturedTrigger { packed: 0x0104_0000 },
            IpcResponse::ScreenshotsHistoryChanged,
            IpcResponse::FocusWindow,
            IpcResponse::FocusSystemTab,
            IpcResponse::DaemonExiting,
        ];
        for resp in &responses {
            let env = WireEnvelope::from_response(resp);
            let frame = encode_frame(&env).expect("response encodes without ValueAfterTable");
            let mut dec = FrameDecoder::new();
            let payloads = dec.push_and_drain(&frame).unwrap();
            assert_eq!(payloads.len(), 1);
            let parsed = decode_payload(&payloads[0]).unwrap().into_response();
            assert!(parsed.is_some());
        }

        // Version mismatch must be rejected cleanly.
        let mut bad_ver = WireEnvelope::empty("get_state");
        bad_ver.version = IPC_PROTOCOL_VERSION + 1;
        assert!(bad_ver.into_request().is_none());
    }
}


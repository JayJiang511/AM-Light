#![windows_subsystem = "windows"]

use std::borrow::Cow;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const AM_LIGHT_EXE_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/payload_am_light.exe.lzms"));
const AMP_PROXY_DLL_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/payload_amp_proxy.dll.lzms"));
const PAYLOAD_MAGIC_LZMS: &[u8; 8] = b"AMLZMS02";
const COMPRESS_ALGORITHM_LZMS: u32 = 5;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

const APP_NAME: &str = "AM Light";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_PUBLISHER: &str = "AM Light";
const UNINSTALL_KEY_SUB: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AMLight";
const APPLE_MUSIC_MS_STORE_URI: &str = "ms-windows-store://pdp/?ProductId=9PFHDD62MXS1";
const APPLE_MUSIC_MS_STORE_WEB_URL: &str = "https://apps.microsoft.com/detail/9PFHDD62MXS1";
const APPLE_MUSIC_PKG_PREFIX: &str = "AppleInc.AppleMusicWin_";
const APPMODEL_PACKAGES_SUBKEY: &str =
    "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
const RECOMMENDED_AM_MIN_BRANCH: (u16, u16, u16, u16) = (1, 1792, 0, 0);

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_OBJECT_0: u32 = 0x0000_0000;
const ERROR_ACCESS_DENIED: u32 = 5;
const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;

const BS_PUSHBUTTON: u32 = 0x0000_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const ES_AUTOHSCROLL: u32 = 0x0000_0080;
const SS_LEFT: u32 = 0x0000_0000;
const SS_NOPREFIX: u32 = 0x0000_0080;

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_SETFONT: u32 = 0x0030;
const WM_COMMAND: u32 = 0x0111;
const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const BST_UNCHECKED: usize = 0;
const BST_CHECKED: usize = 1;
const SW_HIDE: i32 = 0;
const SW_SHOWNORMAL: i32 = 1;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const MB_OK: u32 = 0x0000_0000;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONQUESTION: u32 = 0x0000_0020;
const IDYES: i32 = 6;

const IDC_DIR_EDIT: usize = 1001;
const IDC_BROWSE_BTN: usize = 1002;
const IDC_CHK_DESKTOP: usize = 1003;
const IDC_CHK_STARTMENU: usize = 1004;
const IDC_CHK_LAUNCH: usize = 1005;
const IDC_STATUS_LBL: usize = 1006;
const IDC_INSTALL_BTN: usize = 1007;
const IDC_CANCEL_BTN: usize = 1008;
const IDC_CHK_AUTO_UPDATE: usize = 1009;
const IDC_AM_NOTICE_LBL: usize = 1010;
const IDC_OPEN_AM_STORE_BTN: usize = 1011;

const HKEY_CURRENT_USER: isize = -0x7FFF_FFFF; // 0x80000001u32 as i32 as isize
const KEY_ALL_ACCESS: u32 = 0x000F_003F;
const KEY_READ: u32 = 0x0002_0019;
const ERROR_MORE_DATA: i32 = 234;
const ERROR_NO_MORE_ITEMS: i32 = 259;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const CSIDL_PROGRAMS: i32 = 0x0002;
const CSIDL_DESKTOPDIRECTORY: i32 = 0x0010;
const CSIDL_APPDATA: i32 = 0x001A;
const CSIDL_LOCAL_APPDATA: i32 = 0x001C;
const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
const MAX_PATH_W: usize = 520;

static H_DIR_EDIT: AtomicIsize = AtomicIsize::new(0);
static H_CHK_DESKTOP: AtomicIsize = AtomicIsize::new(0);
static H_CHK_STARTMENU: AtomicIsize = AtomicIsize::new(0);
static H_CHK_LAUNCH: AtomicIsize = AtomicIsize::new(0);
static H_CHK_AUTO_UPDATE: AtomicIsize = AtomicIsize::new(0);
static H_STATUS_LBL: AtomicIsize = AtomicIsize::new(0);
static H_INSTALL_BTN: AtomicIsize = AtomicIsize::new(0);
static H_FONT_TITLE: AtomicIsize = AtomicIsize::new(0);
static H_FONT_BODY: AtomicIsize = AtomicIsize::new(0);
static GUI_AM_UPGRADE_NOTICE: OnceLock<Option<String>> = OnceLock::new();
static PENDING_GUI_LAUNCH: Mutex<Option<PendingGuiLaunch>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingGuiLaunch {
    target_exe: PathBuf,
    work_dir: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
enum GuiPostInstallAction {
    CloseAndLaunch(PendingGuiLaunch),
    ShowSummaryAndClose(String),
}

fn set_pending_gui_launch(pending: Option<PendingGuiLaunch>) {
    let mut slot = PENDING_GUI_LAUNCH
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *slot = pending;
}

fn take_pending_gui_launch() -> Option<PendingGuiLaunch> {
    let mut slot = PENDING_GUI_LAUNCH
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    slot.take()
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_SHELL_LINK: GUID = GUID {
    data1: 0x0002_1401,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ISHELL_LINK_W: GUID = GUID {
    data1: 0x0002_14F9,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IPERSIST_FILE: GUID = GUID {
    data1: 0x0000_010B,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct MSG {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: POINT,
}

#[repr(C)]
struct INITCOMMONCONTROLSEX {
    dw_size: u32,
    dw_icc: u32,
}

#[repr(C)]
struct BROWSEINFOW {
    hwnd_owner: *mut c_void,
    pidl_root: *const c_void,
    psz_display_name: *mut u16,
    lpsz_title: *const u16,
    ul_flags: u32,
    lpfn: *const c_void,
    l_param: isize,
    i_image: i32,
}

#[repr(C)]
struct PROCESSENTRY32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
    fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut PROCESSENTRY32W) -> i32;
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
    fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
    fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
    fn MoveFileExW(
        lp_existing_file_name: *const u16,
        lp_new_file_name: *const u16,
        dw_flags: u32,
    ) -> i32;
    fn GetLastError() -> u32;
    fn Sleep(dw_milliseconds: u32);
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        hwnd_parent: *mut c_void,
        h_menu: *mut c_void,
        h_instance: *mut c_void,
        lp_param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetMessageW(lp_msg: *mut MSG, hwnd: *mut c_void, min_f: u32, max_f: u32) -> i32;
    fn TranslateMessage(lp_msg: *const MSG) -> i32;
    fn DispatchMessageW(lp_msg: *const MSG) -> isize;
    fn PostQuitMessage(exit_code: i32);
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetWindowTextLengthW(hwnd: *mut c_void) -> i32;
    fn GetWindowTextW(hwnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn SetWindowTextW(hwnd: *mut c_void, lp_string: *const u16) -> i32;
    fn EnableWindow(hwnd: *mut c_void, enable: i32) -> i32;
    fn LoadIconW(h_instance: *mut c_void, lp_icon_name: *const u16) -> *mut c_void;
    fn LoadCursorW(h_instance: *mut c_void, lp_cursor_name: *const u16) -> *mut c_void;
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, u_type: u32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn GetSystemMetrics(n_index: i32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateFontW(
        c_height: i32,
        c_width: i32,
        c_escapement: i32,
        c_orientation: i32,
        c_weight: i32,
        b_italic: u32,
        b_underline: u32,
        b_strike_out: u32,
        i_char_set: u32,
        i_out_precision: u32,
        i_clip_precision: u32,
        i_quality: u32,
        i_pitch_and_family: u32,
        psz_face_name: *const u16,
    ) -> *mut c_void;
    fn DeleteObject(ho: *mut c_void) -> i32;
}

#[link(name = "comctl32")]
extern "system" {
    fn InitCommonControlsEx(picce: *const INITCOMMONCONTROLSEX) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(lpbi: *mut BROWSEINFOW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, psz_path: *mut u16) -> i32;
    fn SHGetFolderPathW(
        hwnd: *mut c_void,
        csidl: i32,
        h_token: *mut c_void,
        dw_flags: u32,
        psz_path: *mut u16,
    ) -> i32;
    fn ShellExecuteW(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const GUID,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn CoTaskMemFree(pv: *mut c_void);
}

#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        h_key: isize,
        lp_sub_key: *const u16,
        reserved: u32,
        lp_class: *const u16,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *const c_void,
        phk_result: *mut isize,
        lpdw_disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        h_key: isize,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;
    fn RegCloseKey(h_key: isize) -> i32;
    fn RegDeleteTreeW(h_key: isize, lp_sub_key: *const u16) -> i32;
    fn RegOpenKeyExW(
        h_key: isize,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut isize,
    ) -> i32;
    fn RegEnumKeyExW(
        h_key: isize,
        dw_index: u32,
        lp_name: *mut u16,
        lpcch_name: *mut u32,
        lp_reserved: *mut u32,
        lp_class: *mut u16,
        lpcch_class: *mut u32,
        lpft_last_write_time: *mut c_void,
    ) -> i32;
}

fn to_w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn special_folder(csidl: i32) -> Option<PathBuf> {
    let mut buf = [0u16; MAX_PATH_W];
    let hr = unsafe { SHGetFolderPathW(null_mut(), csidl, null_mut(), 0, buf.as_mut_ptr()) };
    if hr < 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    (!s.is_empty()).then(|| PathBuf::from(s))
}

fn default_install_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("Programs").join("AM-Light");
    }
    special_folder(CSIDL_LOCAL_APPDATA)
        .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"))
        .join("Programs")
        .join("AM-Light")
}

fn terminate_running_am_light() {
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x0000_0002, 0);
        if snap.is_null() || (snap as isize) == -1 {
            return;
        }
        let mut pe: PROCESSENTRY32W = zeroed();
        pe.dw_size = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            let mut killed_any = false;
            loop {
                let end = pe
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.sz_exe_file.len());
                let name = String::from_utf16_lossy(&pe.sz_exe_file[..end]);
                if name.eq_ignore_ascii_case("AM-Light.exe") {
                    let h_proc = OpenProcess(0x0001 /* PROCESS_TERMINATE */, 0, pe.th32_process_id);
                    if !h_proc.is_null() {
                        let _ = TerminateProcess(h_proc, 0);
                        let _ = CloseHandle(h_proc);
                        killed_any = true;
                    }
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
            if killed_any {
                Sleep(350);
            }
        }
        let _ = CloseHandle(snap);
    }
}

fn create_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path, desc: &str) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建快捷方式目录失败: {e}"))?;
    }
    unsafe {
        let _ = CoInitializeEx(null_mut(), 2 /* COINIT_APARTMENTTHREADED */);
        let mut sl_ptr: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            1, // CLSCTX_INPROC_SERVER
            &IID_ISHELL_LINK_W,
            &mut sl_ptr,
        );
        if hr < 0 || sl_ptr.is_null() {
            return Err(format!("CoCreateInstance(ShellLink) 失败: 0x{:08X}", hr as u32));
        }
        let vtbl = *(sl_ptr as *const *const *const c_void);
        let qi_fn: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            std::mem::transmute(*(vtbl.add(0)));
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*(vtbl.add(2)));
        let set_desc: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(*(vtbl.add(7)));
        let set_workdir: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(*(vtbl.add(9)));
        let set_icon: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
            std::mem::transmute(*(vtbl.add(17)));
        let set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(*(vtbl.add(20)));

        let w_exe = to_w(&target_exe.to_string_lossy());
        let w_dir = to_w(&work_dir.to_string_lossy());
        let w_desc = to_w(desc);
        let _ = set_path(sl_ptr, w_exe.as_ptr());
        let _ = set_workdir(sl_ptr, w_dir.as_ptr());
        let _ = set_desc(sl_ptr, w_desc.as_ptr());
        let _ = set_icon(sl_ptr, w_exe.as_ptr(), 0);

        let mut pf_ptr: *mut c_void = null_mut();
        let hr_qi = qi_fn(sl_ptr, &IID_IPERSIST_FILE, &mut pf_ptr);
        if hr_qi >= 0 && !pf_ptr.is_null() {
            let pf_vtbl = *(pf_ptr as *const *const *const c_void);
            let pf_release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*(pf_vtbl.add(2)));
            let pf_save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(*(pf_vtbl.add(6)));
            let w_lnk = to_w(&lnk_path.to_string_lossy());
            let hr_save = pf_save(pf_ptr, w_lnk.as_ptr(), 1);
            let _ = pf_release(pf_ptr);
            let _ = release_fn(sl_ptr);
            if hr_save < 0 {
                return Err(format!("保存快捷方式失败: 0x{:08X}", hr_save as u32));
            }
            return Ok(());
        }
        let _ = release_fn(sl_ptr);
        Err(format!("QueryInterface(IPersistFile) 失败: 0x{:08X}", hr_qi as u32))
    }
}

fn write_uninstall_registry(install_dir: &Path, target_exe: &Path, uninstaller_exe: &Path) {
    unsafe {
        let mut h_key: isize = 0;
        let sub = to_w(UNINSTALL_KEY_SUB);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            null(),
            0,
            KEY_ALL_ACCESS,
            null(),
            &mut h_key,
            null_mut(),
        );
        if rc != 0 || h_key == 0 {
            return;
        }
        let set_str = |name: &str, val: &str| {
            let wn = to_w(name);
            let wv = to_w(val);
            let _ = RegSetValueExW(
                h_key,
                wn.as_ptr(),
                0,
                REG_SZ,
                wv.as_ptr() as *const u8,
                (wv.len() * 2) as u32,
            );
        };
        let set_dword = |name: &str, val: u32| {
            let wn = to_w(name);
            let bytes = val.to_le_bytes();
            let _ = RegSetValueExW(h_key, wn.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
        };

        set_str("DisplayName", APP_NAME);
        set_str("DisplayVersion", APP_VERSION);
        set_str("Publisher", APP_PUBLISHER);
        set_str("DisplayIcon", &target_exe.to_string_lossy());
        set_str("InstallLocation", &install_dir.to_string_lossy());
        set_str(
            "UninstallString",
            &format!("\"{}\" --uninstall", uninstaller_exe.display()),
        );
        set_dword("NoModify", 1);
        set_dword("NoRepair", 1);
        let _ = RegCloseKey(h_key);
    }
}

fn parse_quad_version(s: &str) -> Option<(u16, u16, u16, u16)> {
    let mut parts = s.trim().split('.');
    let parse_part = |p: Option<&str>| -> Option<u16> {
        let p = p?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        p.parse::<u16>().ok()
    };
    let a = parse_part(parts.next())?;
    let b = parse_part(parts.next())?;
    let c = parse_part(parts.next())?;
    let d = parse_part(parts.next())?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c, d))
}

fn format_quad_version(v: (u16, u16, u16, u16)) -> String {
    format!("{}.{}.{}.{}", v.0, v.1, v.2, v.3)
}

fn parse_apple_music_package_version(key_name: &str) -> Option<(u16, u16, u16, u16)> {
    let trimmed = key_name.trim();
    if trimmed.len() <= APPLE_MUSIC_PKG_PREFIX.len()
        || !trimmed
            .get(..APPLE_MUSIC_PKG_PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(APPLE_MUSIC_PKG_PREFIX))
    {
        return None;
    }
    let rest = &trimmed[APPLE_MUSIC_PKG_PREFIX.len()..];
    let ver_str = rest.split('_').next()?;
    parse_quad_version(ver_str)
}

fn detect_installed_apple_music_version() -> Option<(u16, u16, u16, u16)> {
    unsafe {
        let mut h_key: isize = 0;
        let sub = to_w(APPMODEL_PACKAGES_SUBKEY);
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            KEY_READ,
            &mut h_key,
        );
        if rc != 0 || h_key == 0 {
            return None;
        }
        let mut best: Option<(u16, u16, u16, u16)> = None;
        let mut index: u32 = 0;
        let mut name_buf = [0u16; 512];
        loop {
            let mut name_len = name_buf.len() as u32;
            let enum_rc = RegEnumKeyExW(
                h_key,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            if enum_rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if enum_rc != 0 {
                if enum_rc == ERROR_MORE_DATA {
                    continue;
                }
                break;
            }
            let actual_len = (name_len as usize).min(name_buf.len());
            let key_name = String::from_utf16_lossy(&name_buf[..actual_len]);
            if let Some(ver) = parse_apple_music_package_version(&key_name) {
                if best.is_none_or(|b| ver > b) {
                    best = Some(ver);
                }
            }
        }
        let _ = RegCloseKey(h_key);
        best
    }
}

fn evaluate_apple_music_upgrade_notice(ver: Option<(u16, u16, u16, u16)>) -> Option<String> {
    match ver {
        Some(v) if v >= RECOMMENDED_AM_MIN_BRANCH => None,
        Some(v) => Some(format!(
            "建议升级 Apple Music：检测到旧版 {}（旧指令表分支）。虽保留兼容模式，但旧版 AMPLibraryAgent 维护调试成本高，强烈建议经 Microsoft Store 升级至 1.1792+ 最新版。",
            format_quad_version(v)
        )),
        None => Some(
            "提示：未检测到 Microsoft Store 版 Apple Music。若使用本地 Apple Music 后端，建议通过 Microsoft Store 安装 1.1792+ 最新版以获得完整兼容与最佳体验。"
                .to_string(),
        ),
    }
}

fn build_install_complete_message(
    version: &str,
    install_dir: &Path,
    am_ver: Option<(u16, u16, u16, u16)>,
) -> String {
    let mut msg = format!(
        "AM Light v{} 已成功安装到：\n{}",
        version,
        install_dir.display()
    );
    if evaluate_apple_music_upgrade_notice(am_ver).is_some() {
        match am_ver {
            Some(v) => {
                msg.push_str(&format!(
                    "\n\n提示：当前 Apple Music（{}）低于 1.1792+ 分支，建议通过 Microsoft Store 更新至最新版。",
                    format_quad_version(v)
                ));
            }
            None => {
                msg.push_str(
                    "\n\n提示：未检测到 Microsoft Store 版 Apple Music，若使用本地后端建议前往商店安装 1.1792+ 最新版。",
                );
            }
        }
    }
    msg
}

fn format_install_summary_text(
    app_version: &str,
    install_dir: &Path,
    am_ver: Option<(u16, u16, u16, u16)>,
) -> String {
    let mut out = format!(
        "AM Light v{app_version}\nInstallDir: {}\nAppleMusicVersion: {}\n",
        install_dir.display(),
        am_ver
            .map(format_quad_version)
            .unwrap_or_else(|| "not detected".to_string()),
    );
    if let Some(notice) = evaluate_apple_music_upgrade_notice(am_ver) {
        out.push_str("AppleMusicUpgradeNotice: ");
        out.push_str(&notice);
        out.push('\n');
        out.push_str("AppleMusicStoreUri: ");
        out.push_str(APPLE_MUSIC_MS_STORE_URI);
        out.push('\n');
    }
    out
}

fn write_install_summary_txt(
    install_dir: &Path,
    app_version: &str,
    am_ver: Option<(u16, u16, u16, u16)>,
) {
    let summary = format_install_summary_text(app_version, install_dir, am_ver);
    let _ = write_file_atomic(&install_dir.join("install-summary.txt"), summary.as_bytes());
}

fn ensure_medium_integrity(dir: &Path) {
    let dir_str = dir.to_string_lossy().into_owned();
    let _ = std::process::Command::new("icacls")
        .args([&dir_str, "/setintegritylevel", "Medium", "/T"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

fn appdata_amlight_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| special_folder(CSIDL_APPDATA))
        .map(|p| p.join("AMLight"))
}

fn local_appdata_amlight_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| special_folder(CSIDL_LOCAL_APPDATA))
        .map(|p| p.join("AMLight"))
}

fn settings_json_paths() -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(2);
    if let Some(d) = appdata_amlight_dir() {
        out.push(d.join("settings_v2.json"));
    }
    if let Some(d) = local_appdata_amlight_dir() {
        let p = d.join("settings_v2.json");
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn pending_update_manifest_path() -> Option<PathBuf> {
    local_appdata_amlight_dir().map(|d| d.join("updates").join("pending_update.json"))
}

fn post_update_summary_path() -> Option<PathBuf> {
    appdata_amlight_dir().map(|d| d.join("just_updated_summary.json"))
}

fn embedded_changelog_summary(version: &str) -> String {
    format!(
        "AM Light v{version} 更新概要 / What's New:\n\
         【新增内容】\n\
         • 新增桌面悬浮歌词（自由拖动、穿透锁定、逐字上浮发光、多声部与置顶任务栏上方）\n\
         • 支持液态玻璃、毛玻璃与 Solid 三种表面材质，毛玻璃支持不透明度、精细度与四组合单层描边开关\n\
         • 新增自定义主题 4 角色配色、纯色渐变背景、自定义音源（.js 沙盒导入）与下载管理\n\
         • 新增多平台歌曲评论弹窗、设置页二级分类导航、三步登录指引与歌单手动刷新（#10）\n\
         • 支持 B 站视频播放、弹幕、评论、搜索翻页、百万录音棚及双击所有播放列表/收藏夹进 Cover Flow\n\
         • 新增右侧页面进度条、资料库 A–Z 首字母索引与专辑/艺人简介滚动淡出\n\
         【Bug 修复】\n\
         • 修复部分本地 OGG 音频闪退（内置 Vorbis/Opus/FLAC 解码，#9）及含 #/中文路径异常\n\
         • 修复视频背景不显示、歌词底部断层及低配设备卡顿后歌词抽搐不同步问题\n\
         • 修复旧版 Windows 托盘与快捷键注册失败、旧显卡 AudioLink 闪退及掉帧增多问题\n\
         • 修复专辑曲目封面闪黑、切页侧栏反射中断、Cover Flow 倒影异常与 B 站电台封面错配\n\
         【其他改动】\n\
         • 调整 B 站主页与新发现（5 个固定类型推荐）、资料库（4 项）、收藏夹与独立可折叠订阅合集\n\
         • 调整网易云心动模式至顶栏一起听左侧，迷你模式改为环形进度悬浮胶囊，统一 Hi-Res 单色标\n\
         • 调整本地音乐排序与液态玻璃控件、歌单详情刷新动效与菜单收纳，并移除 Cover Flow 彩蛋通知"
    )
}

enum WritePayloadError {
    AccessDenied(String),
    Other(String),
}

impl WritePayloadError {
    fn into_message(self) -> String {
        match self {
            Self::AccessDenied(m) | Self::Other(m) => m,
        }
    }
}

fn is_access_denied_io_error(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32)
        || err.kind() == std::io::ErrorKind::PermissionDenied
}

fn move_file_replace_err(src: &Path, dst: &Path) -> Result<(), u32> {
    let ws = to_w(&src.to_string_lossy());
    let wd = to_w(&dst.to_string_lossy());
    let ok = unsafe {
        MoveFileExW(
            ws.as_ptr(),
            wd.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ) != 0
    };
    if ok {
        Ok(())
    } else {
        Err(unsafe { GetLastError() })
    }
}

fn move_file_replace(src: &Path, dst: &Path) -> bool {
    move_file_replace_err(src, dst).is_ok()
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建目录 {}: {e}", parent.display()))?;
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp_path = path.with_file_name(format!("{fname}.{}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("写入临时文件失败: {e}"));
    }
    if move_file_replace(&tmp_path, path) {
        return Ok(());
    }
    unsafe {
        Sleep(25);
    }
    if move_file_replace(&tmp_path, path) {
        return Ok(());
    }
    let _ = fs::remove_file(&tmp_path);
    fs::write(path, bytes).map_err(|e| format!("写入 {} 失败: {e}", path.display()))
}

fn write_payload_atomic_with_retry_ex(
    target_path: &Path,
    bytes: &[u8],
    max_wait_ms: u32,
    kill_am_light_halfway: bool,
) -> Result<(), WritePayloadError> {
    if let Some(parent) = target_path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            let msg = format!("无法创建目录 {}: {e}", parent.display());
            return if is_access_denied_io_error(&e) {
                Err(WritePayloadError::AccessDenied(msg))
            } else {
                Err(WritePayloadError::Other(msg))
            };
        }
    }
    let fname = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("AM-Light.exe");
    let new_path = target_path.with_file_name(format!("{fname}.new"));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&new_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&new_path);
        let msg = format!("写入 {} 失败: {e}", new_path.display());
        return if is_access_denied_io_error(&e) {
            Err(WritePayloadError::AccessDenied(msg))
        } else {
            Err(WritePayloadError::Other(msg))
        };
    }

    let start = Instant::now();
    let mut tried_terminate = false;
    loop {
        let last_win32_err = match move_file_replace_err(&new_path, target_path) {
            Ok(()) => return Ok(()),
            Err(err_code) => err_code,
        };
        let elapsed_ms = start.elapsed().as_millis() as u32;
        if elapsed_ms >= max_wait_ms {
            let _ = fs::remove_file(&new_path);
            let msg = format!(
                "替换 {} 超时（Win32 错误码 {last_win32_err}，文件可能权限不足或仍被占用）",
                target_path.display()
            );
            return if last_win32_err == ERROR_ACCESS_DENIED {
                Err(WritePayloadError::AccessDenied(msg))
            } else {
                Err(WritePayloadError::Other(msg))
            };
        }
        if kill_am_light_halfway && !tried_terminate && elapsed_ms >= max_wait_ms / 2 {
            tried_terminate = true;
            terminate_running_am_light();
        }
        unsafe {
            Sleep(150);
        }
    }
}

fn write_payload_atomic_with_retry(
    target_path: &Path,
    bytes: &[u8],
    max_wait_ms: u32,
    kill_am_light_halfway: bool,
) -> Result<(), String> {
    write_payload_atomic_with_retry_ex(target_path, bytes, max_wait_ms, kill_am_light_halfway)
        .map_err(WritePayloadError::into_message)
}

fn wait_for_parent_exit(parent_pid: u32, timeout_ms: u32) {
    if parent_pid == 0 {
        return;
    }
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, parent_pid);
        if !h.is_null() {
            let res = WaitForSingleObject(h, timeout_ms);
            let _ = CloseHandle(h);
            if res == WAIT_OBJECT_0 {
                Sleep(120);
            }
        } else {
            Sleep(150);
        }
    }
}

// ============================================================================
// Zero-Dependency Lossless JSON Object Helpers (Top-Level Safe)
// ============================================================================

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn parse_hex4(bytes: &[u8], start: usize) -> Option<u16> {
    if start + 4 > bytes.len() {
        return None;
    }
    let mut val = 0u16;
    for &b in &bytes[start..start + 4] {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        val = (val << 4) | d;
    }
    Some(val)
}

fn parse_json_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    let mut seg_start = i;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                out.push_str(std::str::from_utf8(&bytes[seg_start..i]).ok()?);
                return Some((out, i + 1));
            }
            b'\\' => {
                out.push_str(std::str::from_utf8(&bytes[seg_start..i]).ok()?);
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u1 = parse_hex4(bytes, i + 1)?;
                        i += 4;
                        if (0xD800..=0xDBFF).contains(&u1)
                            && bytes.get(i + 1) == Some(&b'\\')
                            && bytes.get(i + 2) == Some(&b'u')
                        {
                            if let Some(u2) = parse_hex4(bytes, i + 3) {
                                if (0xDC00..=0xDFFF).contains(&u2) {
                                    i += 6;
                                    let cp = 0x10000
                                        + ((((u1 as u32) - 0xD800) << 10)
                                            | ((u2 as u32) - 0xDC00));
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                    }
                                    i += 1;
                                    seg_start = i;
                                    continue;
                                }
                            }
                        }
                        if let Some(ch) = char::from_u32(u1 as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return None,
                }
                i += 1;
                seg_start = i;
            }
            _ => i += 1,
        }
    }
    None
}

fn skip_json_value(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = skip_ws(bytes, start);
    let first = *bytes.get(i)?;
    match first {
        b'"' => parse_json_string(bytes, i).map(|(_, end)| end),
        b'{' | b'[' => {
            let mut depth = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        let (_, end) = parse_json_string(bytes, i)?;
                        i = end;
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            let begin = i;
            while i < bytes.len()
                && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']')
            {
                i += 1;
            }
            (i > begin).then_some(i)
        }
    }
}

fn find_top_level_field_value_span(src: &str, target_key: &str) -> Result<Option<(usize, usize)>, ()> {
    let bytes = src.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return Err(());
    }
    i += 1;
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'}') {
            return Ok(None);
        }
        let (key, next_i) = parse_json_string(bytes, i).ok_or(())?;
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return Err(());
        }
        i = skip_ws(bytes, i + 1);
        let val_start = i;
        let val_end = skip_json_value(bytes, val_start).ok_or(())?;
        if key == target_key {
            return Ok(Some((val_start, val_end)));
        }
        i = skip_ws(bytes, val_end);
        match bytes.get(i) {
            Some(&b',') => i += 1,
            Some(&b'}') => return Ok(None),
            _ => return Err(()),
        }
    }
}

fn json_read_top_level_bool(src: &str, key: &str) -> Option<bool> {
    let body = src.strip_prefix('\u{FEFF}').unwrap_or(src);
    let (s, e) = find_top_level_field_value_span(body, key).ok()??;
    match body[s..e].trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn json_read_top_level_string(src: &str, key: &str) -> Option<String> {
    let body = src.strip_prefix('\u{FEFF}').unwrap_or(src);
    let (s, _) = find_top_level_field_value_span(body, key).ok()??;
    parse_json_string(body.as_bytes(), s).map(|(val, _)| val)
}

fn json_merge_top_level_bool(existing: Option<&str>, key: &str, value: bool) -> Result<String, ()> {
    let val_lit = if value { "true" } else { "false" };
    let Some(raw) = existing else {
        return Ok(format!("{{\n  \"{key}\": {val_lit}\n}}\n"));
    };
    let body = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    if body.trim().is_empty() {
        return Ok(format!("{{\n  \"{key}\": {val_lit}\n}}\n"));
    }
    match find_top_level_field_value_span(body, key)? {
        Some((s, e)) => Ok(format!("{}{}{}", &body[..s], val_lit, &body[e..])),
        None => {
            let open_brace = body.find('{').ok_or(())?;
            let close_brace = body.rfind('}').ok_or(())?;
            if close_brace <= open_brace {
                return Err(());
            }
            let inner = body[open_brace + 1..close_brace].trim();
            if inner.is_empty() {
                return Ok(format!("{{\n  \"{key}\": {val_lit}\n}}\n"));
            }
            let prefix_trimmed = body[..close_brace].trim_end();
            let trailing = &body[close_brace + 1..];
            if prefix_trimmed.ends_with(',') {
                Ok(format!(
                    "{prefix_trimmed}\n  \"{key}\": {val_lit}\n}}{trailing}"
                ))
            } else {
                Ok(format!(
                    "{prefix_trimmed},\n  \"{key}\": {val_lit}\n}}{trailing}"
                ))
            }
        }
    }
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn read_existing_auto_update_pref() -> bool {
    let mut candidates: Vec<(SystemTime, bool)> = Vec::new();
    for p in settings_json_paths() {
        if let Ok(txt) = fs::read_to_string(&p) {
            if let Some(val) = json_read_top_level_bool(&txt, "auto_download_silent_install") {
                let mtime = fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                candidates.push((mtime, val));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.first().map(|(_, v)| *v).unwrap_or(true)
}

fn persist_auto_update_pref(enabled: bool) {
    let paths = settings_json_paths();
    let mut latest_existing: Option<(SystemTime, String)> = None;
    for p in &paths {
        if let Ok(txt) = fs::read_to_string(p) {
            if !txt.trim().is_empty() {
                let mtime = fs::metadata(p)
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                if latest_existing.as_ref().is_none_or(|(bt, _)| mtime >= *bt) {
                    latest_existing = Some((mtime, txt));
                }
            }
        }
    }
    let merged = match json_merge_top_level_bool(
        latest_existing.as_ref().map(|(_, s)| s.as_str()),
        "auto_download_silent_install",
        enabled,
    ) {
        Ok(s) => s,
        Err(()) => return,
    };

    if let Some(primary) = paths.first() {
        let _ = write_file_atomic(primary, merged.as_bytes());
    }
    for mirror in paths.iter().skip(1) {
        if mirror.is_file() {
            let _ = write_file_atomic(mirror, merged.as_bytes());
        }
    }
}

fn write_post_update_summary(version: &str, notes: &str) {
    let Some(path) = post_update_summary_path() else {
        return;
    };
    let installed_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default();
    let json = format!(
        "{{\n  \"version\": {},\n  \"notes\": {},\n  \"installed_at\": {}\n}}\n",
        json_escape_str(version),
        json_escape_str(notes),
        json_escape_str(&installed_at),
    );
    let _ = write_file_atomic(&path, json.as_bytes());
}

struct InstallOpts {
    dir: PathBuf,
    desktop_shortcut: bool,
    startmenu_shortcut: bool,
    register_app: bool,
    auto_download_silent_install: Option<bool>,
    write_summary: bool,
}

fn decode_embedded_payload(raw: &[u8]) -> Result<Cow<'_, [u8]>, String> {
    if !raw.starts_with(PAYLOAD_MAGIC_LZMS) {
        return Ok(Cow::Borrowed(raw));
    }
    if raw.len() < 24 {
        return Err("安装包内置压缩负载头损坏。".to_string());
    }
    let expected_len = u64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]) as usize;
    let expected_hash = u64::from_le_bytes([
        raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
    ]);
    if expected_len == 0 || expected_len > 256 * 1024 * 1024 {
        return Err(format!("安装包内置压缩负载长度异常 ({expected_len})。"));
    }
    let compressed = &raw[24..];

    type CreateDecompressorFn =
        unsafe extern "system" fn(u32, *const c_void, *mut *mut c_void) -> i32;
    type DecompressFn = unsafe extern "system" fn(
        *mut c_void,
        *const c_void,
        usize,
        *mut c_void,
        usize,
        *mut usize,
    ) -> i32;
    type CloseDecompressorFn = unsafe extern "system" fn(*mut c_void) -> i32;

    unsafe {
        let hmod = LoadLibraryA(b"Cabinet.dll\0".as_ptr());
        if hmod.is_null() {
            return Err("系统缺少 Cabinet.dll，无法解压安装包负载。".to_string());
        }
        let p_create = GetProcAddress(hmod, b"CreateDecompressor\0".as_ptr());
        let p_decomp = GetProcAddress(hmod, b"Decompress\0".as_ptr());
        let p_close = GetProcAddress(hmod, b"CloseDecompressor\0".as_ptr());
        if p_create.is_null() || p_decomp.is_null() || p_close.is_null() {
            return Err("系统 Cabinet.dll 不支持 LZMS 解压接口。".to_string());
        }
        let create_decompressor: CreateDecompressorFn = std::mem::transmute(p_create);
        let decompress: DecompressFn = std::mem::transmute(p_decomp);
        let close_decompressor: CloseDecompressorFn = std::mem::transmute(p_close);

        let mut h_dec: *mut c_void = null_mut();
        if create_decompressor(COMPRESS_ALGORITHM_LZMS, null(), &mut h_dec) == 0
            || h_dec.is_null()
        {
            return Err(format!(
                "初始化 LZMS 解压器失败 (Win32 错误码 {})。",
                GetLastError()
            ));
        }
        let mut out = vec![0u8; expected_len];
        let mut out_len: usize = 0;
        let ok = decompress(
            h_dec,
            compressed.as_ptr() as *const c_void,
            compressed.len(),
            out.as_mut_ptr() as *mut c_void,
            out.len(),
            &mut out_len,
        );
        let err_code = GetLastError();
        let _ = close_decompressor(h_dec);
        if ok == 0 || out_len != expected_len {
            return Err(format!(
                "解压安装包负载失败 (Win32 错误码 {err_code}，期望 {expected_len} 字节，实际 {out_len} 字节)。"
            ));
        }
        let actual_hash = fnv1a_64(&out);
        if actual_hash != expected_hash {
            return Err(format!(
                "安装包负载校验失败 (期望 {expected_hash:#018x}，实际 {actual_hash:#018x})。"
            ));
        }
        Ok(Cow::Owned(out))
    }
}

fn perform_install(opts: &InstallOpts) -> Result<PathBuf, String> {
    let exe_bytes = decode_embedded_payload(AM_LIGHT_EXE_BYTES)?;
    if exe_bytes.len() < 1024 {
        return Err("安装包未内置有效 AM-Light.exe 负载。".to_string());
    }
    let dll_bytes = decode_embedded_payload(AMP_PROXY_DLL_BYTES)?;
    terminate_running_am_light();
    fs::create_dir_all(&opts.dir).map_err(|e| format!("无法创建安装目录 {}: {e}", opts.dir.display()))?;

    let target_exe = opts.dir.join("AM-Light.exe");
    let target_dll = opts.dir.join("amp_proxy.dll");
    let uninstaller_exe = opts.dir.join("Uninstall-AM-Light.exe");

    write_payload_atomic_with_retry(&target_exe, &exe_bytes, 4000, true)?;
    let _ = write_payload_atomic_with_retry(&target_dll, &dll_bytes, 1500, false)
        .or_else(|_| fs::write(&target_dll, &dll_bytes).map_err(|e| format!("写入 {} 失败: {e}", target_dll.display())));

    if let Ok(self_exe) = std::env::current_exe() {
        if self_exe != uninstaller_exe {
            let _ = fs::copy(&self_exe, &uninstaller_exe);
        }
    }

    ensure_medium_integrity(&opts.dir);

    if opts.desktop_shortcut {
        if let Some(desktop) = special_folder(CSIDL_DESKTOPDIRECTORY) {
            create_shortcut(
                &desktop.join("AM Light.lnk"),
                &target_exe,
                &opts.dir,
                "AM Light Apple Music Desktop Client",
            )?;
        }
    }
    if opts.startmenu_shortcut {
        if let Some(progs) = special_folder(CSIDL_PROGRAMS) {
            let sm_dir = progs.join("AM Light");
            create_shortcut(
                &sm_dir.join("AM Light.lnk"),
                &target_exe,
                &opts.dir,
                "AM Light Apple Music Desktop Client",
            )?;
            if uninstaller_exe.exists() {
                let _ = create_shortcut(
                    &sm_dir.join("卸载 AM Light.lnk"),
                    &uninstaller_exe,
                    &opts.dir,
                    "卸载 AM Light",
                );
            }
        }
    }
    if opts.register_app {
        write_uninstall_registry(&opts.dir, &target_exe, &uninstaller_exe);
    }

    // Persist auto-update setting & post-update summary BEFORE launching AM-Light.exe!
    if let Some(auto_upd) = opts.auto_download_silent_install {
        persist_auto_update_pref(auto_upd);
    }
    if opts.write_summary {
        let am_ver = detect_installed_apple_music_version();
        write_post_update_summary(APP_VERSION, &embedded_changelog_summary(APP_VERSION));
        write_install_summary_txt(&opts.dir, APP_VERSION, am_ver);
    }

    Ok(target_exe)
}

fn launch_installed_app(target_exe: &Path, work_dir: &Path) -> Result<(), String> {
    std::process::Command::new(target_exe)
        .current_dir(work_dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| {
            format!(
                "AM Light 已成功安装到：\n{}\n\n但自动启动失败（{}）：{e}",
                work_dir.display(),
                target_exe.display()
            )
        })
}

fn plan_gui_post_install(
    launch_after: bool,
    target_exe: PathBuf,
    install_dir: &Path,
    am_ver: Option<(u16, u16, u16, u16)>,
) -> GuiPostInstallAction {
    if launch_after {
        GuiPostInstallAction::CloseAndLaunch(PendingGuiLaunch {
            target_exe,
            work_dir: install_dir.to_path_buf(),
        })
    } else {
        GuiPostInstallAction::ShowSummaryAndClose(build_install_complete_message(
            APP_VERSION,
            install_dir,
            am_ver,
        ))
    }
}

unsafe fn complete_gui_install_on_window<F>(
    hwnd: *mut c_void,
    h_stat: *mut c_void,
    launch_after: bool,
    target_exe: PathBuf,
    install_dir: &Path,
    am_ver: Option<(u16, u16, u16, u16)>,
    mut show_summary: F,
) where
    F: FnMut(*mut c_void, &str),
{
    if !h_stat.is_null() {
        let _ = SetWindowTextW(h_stat, to_w("安装成功！").as_ptr());
    }
    match plan_gui_post_install(launch_after, target_exe, install_dir, am_ver) {
        GuiPostInstallAction::CloseAndLaunch(pending) => {
            set_pending_gui_launch(Some(pending));
            let _ = DestroyWindow(hwnd);
        }
        GuiPostInstallAction::ShowSummaryAndClose(complete_msg) => {
            set_pending_gui_launch(None);
            show_summary(hwnd, &complete_msg);
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn finish_pending_gui_launch<F>(mut on_error: F) -> Result<bool, String>
where
    F: FnMut(&str),
{
    let Some(pending) = take_pending_gui_launch() else {
        return Ok(false);
    };
    match launch_installed_app(&pending.target_exe, &pending.work_dir) {
        Ok(()) => Ok(true),
        Err(err) => {
            on_error(&err);
            Err(err)
        }
    }
}

fn complete_silent_install<F>(
    install_result: Result<PathBuf, String>,
    install_dir: &Path,
    launch_after: bool,
    mut launch_fn: F,
) -> Result<(), String>
where
    F: FnMut(&Path, &Path) -> Result<(), String>,
{
    let target_exe = install_result?;
    if launch_after {
        launch_fn(&target_exe, install_dir)?;
    }
    Ok(())
}

fn build_elevated_silent_update_args(
    target_dir: &Path,
    parent_pid: Option<u32>,
    launch_after: bool,
) -> Vec<String> {
    let mut args = vec![
        "--silent-update".to_string(),
        "--elevated".to_string(),
    ];
    if launch_after {
        args.push("--launch-after".to_string());
    }
    if let Some(pid) = parent_pid {
        args.push("--parent-pid".to_string());
        args.push(pid.to_string());
    }
    args.push("--target-dir".to_string());
    args.push(target_dir.to_string_lossy().into_owned());
    args
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '"'))
    {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn build_elevated_silent_update_cmdline(
    target_dir: &Path,
    parent_pid: Option<u32>,
    launch_after: bool,
) -> String {
    build_elevated_silent_update_args(target_dir, parent_pid, launch_after)
        .into_iter()
        .map(|a| quote_windows_arg(&a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn relaunch_silent_update_elevated(
    target_dir: &Path,
    parent_pid: Option<u32>,
    launch_after: bool,
) -> Result<(), String> {
    let self_exe = std::env::current_exe()
        .map_err(|e| format!("无法获取安装程序路径以提权更新: {e}"))?;
    let params = build_elevated_silent_update_cmdline(target_dir, parent_pid, launch_after);
    let verb_w = to_w("runas");
    let file_w = to_w(&self_exe.to_string_lossy());
    let params_w = to_w(&params);
    let ret = unsafe {
        ShellExecuteW(
            null_mut(),
            verb_w.as_ptr(),
            file_w.as_ptr(),
            params_w.as_ptr(),
            null(),
            SW_HIDE,
        )
    };
    if ret > 32 {
        Ok(())
    } else {
        Err(format!("UAC 提权更新启动失败 (ShellExecuteW={ret})"))
    }
}

fn perform_silent_update(
    target_dir: &Path,
    parent_pid: Option<u32>,
    launch_after: bool,
    already_elevated: bool,
) -> Result<(), String> {
    let exe_bytes = decode_embedded_payload(AM_LIGHT_EXE_BYTES)?;
    if exe_bytes.len() < 1024 {
        return Err("安装包未内置有效 AM-Light.exe 负载。".to_string());
    }
    let dll_bytes = decode_embedded_payload(AMP_PROXY_DLL_BYTES)?;
    if let Some(pid) = parent_pid {
        wait_for_parent_exit(pid, 8000);
    }
    if let Err(e) = fs::create_dir_all(target_dir) {
        if is_access_denied_io_error(&e) && !already_elevated {
            return relaunch_silent_update_elevated(target_dir, parent_pid, launch_after);
        }
        return Err(format!("无法创建目标目录 {}: {e}", target_dir.display()));
    }

    let target_exe = target_dir.join("AM-Light.exe");
    let target_dll = target_dir.join("amp_proxy.dll");
    let uninstaller_exe = target_dir.join("Uninstall-AM-Light.exe");

    match write_payload_atomic_with_retry_ex(&target_exe, &exe_bytes, 5000, true) {
        Ok(()) => {}
        Err(WritePayloadError::AccessDenied(msg)) => {
            if !already_elevated {
                return relaunch_silent_update_elevated(target_dir, parent_pid, launch_after);
            }
            return Err(msg);
        }
        Err(WritePayloadError::Other(msg)) => return Err(msg),
    }
    let _ = write_payload_atomic_with_retry(&target_dll, &dll_bytes, 1200, false);

    if uninstaller_exe.exists() {
        if let Ok(self_exe) = std::env::current_exe() {
            if self_exe != uninstaller_exe {
                let _ = fs::copy(&self_exe, &uninstaller_exe);
            }
        }
        write_uninstall_registry(target_dir, &target_exe, &uninstaller_exe);
    }

    let mut summary_notes = String::new();
    if let Some(manifest_path) = pending_update_manifest_path() {
        if let Ok(txt) = fs::read_to_string(&manifest_path) {
            if let Some(n) = json_read_top_level_string(&txt, "notes") {
                if !n.trim().is_empty() {
                    summary_notes = n;
                }
            }
        }
        let _ = fs::remove_file(&manifest_path);
    }
    if summary_notes.trim().is_empty() {
        summary_notes = embedded_changelog_summary(APP_VERSION);
    }
    write_post_update_summary(APP_VERSION, &summary_notes);
    let am_ver = detect_installed_apple_music_version();
    write_install_summary_txt(target_dir, APP_VERSION, am_ver);

    if launch_after {
        let _ = std::process::Command::new(&target_exe)
            .current_dir(target_dir)
            .spawn();
    }
    Ok(())
}

fn perform_uninstall(dir: &Path, clean_shortcuts: bool) -> Result<(), String> {
    terminate_running_am_light();

    if clean_shortcuts {
        if let Some(desktop) = special_folder(CSIDL_DESKTOPDIRECTORY) {
            let _ = fs::remove_file(desktop.join("AM Light.lnk"));
        }
        if let Some(progs) = special_folder(CSIDL_PROGRAMS) {
            let _ = fs::remove_dir_all(progs.join("AM Light"));
        }
        unsafe {
            let sub = to_w(UNINSTALL_KEY_SUB);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, sub.as_ptr());
        }
    }

    for fname in [
        "AM-Light.exe",
        "amp_proxy.dll",
        "settings.json",
        "install-summary.txt",
    ] {
        let p = dir.join(fname);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }

    let uninst = dir.join("Uninstall-AM-Light.exe");
    let self_exe = std::env::current_exe().ok();
    if uninst.exists() && self_exe.as_ref().is_none_or(|s| s == &uninst) {
        let cmd = format!(
            "ping 127.0.0.1 -n 2 >nul & del /f /q \"{}\" & rmdir \"{}\" >nul 2>nul",
            uninst.display(),
            dir.display()
        );
        let _ = std::process::Command::new("cmd.exe")
            .args(["/c", &cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else if uninst.exists() {
        let _ = fs::remove_file(&uninst);
        let _ = fs::remove_dir(dir);
    } else {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

fn read_control_text(hwnd: *mut c_void) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize]).trim().to_string()
    }
}

fn dpi_scale() -> f32 {
    unsafe {
        let d = GetDpiForSystem();
        if d > 0 {
            (d as f32 / 96.0).max(1.0)
        } else {
            1.0
        }
    }
}

unsafe fn set_font_all(hwnd: *mut c_void, hfont: *mut c_void) {
    SendMessageW(hwnd, WM_SETFONT, hfont as usize, 1);
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    match msg {
        WM_CREATE => {
            let sc = dpi_scale();
            let px = |v: i32| -> i32 { ((v as f32) * sc).round() as i32 };
            let hinst = GetModuleHandleW(null());

            let face = to_w("Microsoft YaHei UI");
            let f_title = CreateFontW(
                -px(20), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
            );
            let f_body = CreateFontW(
                -px(13), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
            );
            H_FONT_TITLE.store(f_title as isize, Ordering::Release);
            H_FONT_BODY.store(f_body as isize, Ordering::Release);

            let cls_static = to_w("STATIC");
            let cls_edit = to_w("EDIT");
            let cls_btn = to_w("BUTTON");

            let h_title = CreateWindowExW(
                0,
                cls_static.as_ptr(),
                to_w("AM Light 安装向导").as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT,
                px(24), px(18), px(440), px(28),
                hwnd, null_mut(), hinst, null_mut(),
            );
            set_font_all(h_title, f_title);

            let h_sub = CreateWindowExW(
                0,
                cls_static.as_ptr(),
                to_w(&format!("版本 {} · 原生 Direct2D Apple Music 桌面客户端", APP_VERSION)).as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT,
                px(24), px(50), px(450), px(20),
                hwnd, null_mut(), hinst, null_mut(),
            );
            set_font_all(h_sub, f_body);

            let h_dir_lbl = CreateWindowExW(
                0,
                cls_static.as_ptr(),
                to_w("安装目录:").as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT,
                px(24), px(88), px(120), px(20),
                hwnd, null_mut(), hinst, null_mut(),
            );
            set_font_all(h_dir_lbl, f_body);

            let def_dir = default_install_dir();
            let h_edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                cls_edit.as_ptr(),
                to_w(&def_dir.to_string_lossy()).as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                px(24), px(112), px(352), px(26),
                hwnd, IDC_DIR_EDIT as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_edit, f_body);
            H_DIR_EDIT.store(h_edit as isize, Ordering::Release);

            let h_browse = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("浏览...").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON,
                px(384), px(111), px(88), px(28),
                hwnd, IDC_BROWSE_BTN as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_browse, f_body);

            let h_chk_d = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("创建桌面快捷方式").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                px(24), px(152), px(220), px(22),
                hwnd, IDC_CHK_DESKTOP as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_chk_d, f_body);
            SendMessageW(h_chk_d, BM_SETCHECK, BST_CHECKED, 0);
            H_CHK_DESKTOP.store(h_chk_d as isize, Ordering::Release);

            let h_chk_s = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("创建开始菜单快捷方式").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                px(24), px(180), px(220), px(22),
                hwnd, IDC_CHK_STARTMENU as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_chk_s, f_body);
            SendMessageW(h_chk_s, BM_SETCHECK, BST_CHECKED, 0);
            H_CHK_STARTMENU.store(h_chk_s as isize, Ordering::Release);

            let h_chk_l = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("安装完成后立即启动 AM Light").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                px(24), px(208), px(260), px(22),
                hwnd, IDC_CHK_LAUNCH as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_chk_l, f_body);
            SendMessageW(h_chk_l, BM_SETCHECK, BST_CHECKED, 0);
            H_CHK_LAUNCH.store(h_chk_l as isize, Ordering::Release);

            let h_chk_u = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("自动下载更新并在下次启动时静默安装").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                px(24), px(236), px(448), px(22),
                hwnd, IDC_CHK_AUTO_UPDATE as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_chk_u, f_body);
            let auto_upd_init = if read_existing_auto_update_pref() {
                BST_CHECKED
            } else {
                BST_UNCHECKED
            };
            SendMessageW(h_chk_u, BM_SETCHECK, auto_upd_init, 0);
            H_CHK_AUTO_UPDATE.store(h_chk_u as isize, Ordering::Release);

            let upgrade_notice = GUI_AM_UPGRADE_NOTICE.get().and_then(|n| n.as_deref());
            let y_off = if let Some(notice) = upgrade_notice {
                let h_notice = CreateWindowExW(
                    0,
                    cls_static.as_ptr(),
                    to_w(notice).as_ptr(),
                    WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX,
                    px(24), px(266), px(448), px(64),
                    hwnd, IDC_AM_NOTICE_LBL as *mut c_void, hinst, null_mut(),
                );
                set_font_all(h_notice, f_body);
                72
            } else {
                0
            };

            let h_stat = CreateWindowExW(
                0,
                cls_static.as_ptr(),
                to_w("准备就绪，将安装到用户本地目录（无需管理员权限）。").as_ptr(),
                WS_CHILD | WS_VISIBLE | SS_LEFT,
                px(24), px(272 + y_off), px(448), px(20),
                hwnd, IDC_STATUS_LBL as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_stat, f_body);
            H_STATUS_LBL.store(h_stat as isize, Ordering::Release);

            if upgrade_notice.is_some() {
                let h_store = CreateWindowExW(
                    0,
                    cls_btn.as_ptr(),
                    to_w("前往商店更新 Apple Music").as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON,
                    px(24), px(302 + y_off), px(208), px(32),
                    hwnd, IDC_OPEN_AM_STORE_BTN as *mut c_void, hinst, null_mut(),
                );
                set_font_all(h_store, f_body);
            }

            let h_inst = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("立即安装").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                px(272), px(302 + y_off), px(96), px(32),
                hwnd, IDC_INSTALL_BTN as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_inst, f_body);
            H_INSTALL_BTN.store(h_inst as isize, Ordering::Release);

            let h_cancel = CreateWindowExW(
                0,
                cls_btn.as_ptr(),
                to_w("取消").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON,
                px(376), px(302 + y_off), px(96), px(32),
                hwnd, IDC_CANCEL_BTN as *mut c_void, hinst, null_mut(),
            );
            set_font_all(h_cancel, f_body);
            0
        }

        WM_COMMAND => {
            let id = w_param & 0xFFFF;
            match id {
                IDC_BROWSE_BTN => {
                    let mut disp = [0u16; MAX_PATH_W];
                    let title = to_w("选择 AM Light 安装目录");
                    let mut bi = BROWSEINFOW {
                        hwnd_owner: hwnd,
                        pidl_root: null(),
                        psz_display_name: disp.as_mut_ptr(),
                        lpsz_title: title.as_ptr(),
                        ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
                        lpfn: null(),
                        l_param: 0,
                        i_image: 0,
                    };
                    let pidl = SHBrowseForFolderW(&mut bi);
                    if !pidl.is_null() {
                        let mut chosen = [0u16; MAX_PATH_W];
                        if SHGetPathFromIDListW(pidl, chosen.as_mut_ptr()) != 0 {
                            let end = chosen.iter().position(|&c| c == 0).unwrap_or(chosen.len());
                            let base = String::from_utf16_lossy(&chosen[..end]);
                            let p = PathBuf::from(&base);
                            let final_p = if p
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.eq_ignore_ascii_case("AM-Light"))
                            {
                                p
                            } else {
                                p.join("AM-Light")
                            };
                            let h_edit = H_DIR_EDIT.load(Ordering::Acquire) as *mut c_void;
                            if !h_edit.is_null() {
                                let wt = to_w(&final_p.to_string_lossy());
                                let _ = SetWindowTextW(h_edit, wt.as_ptr());
                            }
                        }
                        CoTaskMemFree(pidl);
                    }
                    0
                }
                IDC_INSTALL_BTN => {
                    let h_edit = H_DIR_EDIT.load(Ordering::Acquire) as *mut c_void;
                    let h_chk_d = H_CHK_DESKTOP.load(Ordering::Acquire) as *mut c_void;
                    let h_chk_s = H_CHK_STARTMENU.load(Ordering::Acquire) as *mut c_void;
                    let h_chk_l = H_CHK_LAUNCH.load(Ordering::Acquire) as *mut c_void;
                    let h_chk_u = H_CHK_AUTO_UPDATE.load(Ordering::Acquire) as *mut c_void;
                    let h_stat = H_STATUS_LBL.load(Ordering::Acquire) as *mut c_void;
                    let h_btn = H_INSTALL_BTN.load(Ordering::Acquire) as *mut c_void;

                    let dir_txt = read_control_text(h_edit);
                    let dir = if dir_txt.is_empty() {
                        default_install_dir()
                    } else {
                        PathBuf::from(dir_txt)
                    };
                    let auto_upd = SendMessageW(h_chk_u, BM_GETCHECK, 0, 0)
                        == BST_CHECKED as isize;
                    let launch_after =
                        SendMessageW(h_chk_l, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                    let opts = InstallOpts {
                        dir,
                        desktop_shortcut: SendMessageW(h_chk_d, BM_GETCHECK, 0, 0)
                            == BST_CHECKED as isize,
                        startmenu_shortcut: SendMessageW(h_chk_s, BM_GETCHECK, 0, 0)
                            == BST_CHECKED as isize,
                        register_app: true,
                        auto_download_silent_install: Some(auto_upd),
                        write_summary: true,
                    };

                    let _ = EnableWindow(h_btn, 0);
                    let _ = SetWindowTextW(h_stat, to_w("正在复制文件与创建快捷方式...").as_ptr());
                    UpdateWindow(hwnd);

                    match perform_install(&opts) {
                        Ok(target_exe) => {
                            let am_ver = if launch_after {
                                None
                            } else {
                                detect_installed_apple_music_version()
                            };
                            complete_gui_install_on_window(
                                hwnd,
                                h_stat,
                                launch_after,
                                target_exe,
                                &opts.dir,
                                am_ver,
                                |owner, complete_msg| {
                                    MessageBoxW(
                                        owner,
                                        to_w(complete_msg).as_ptr(),
                                        to_w("安装完成").as_ptr(),
                                        MB_OK | MB_ICONINFORMATION,
                                    );
                                },
                            );
                        }
                        Err(e) => {
                            let _ = EnableWindow(h_btn, 1);
                            let _ = SetWindowTextW(h_stat, to_w("安装失败，请查看提示。").as_ptr());
                            MessageBoxW(
                                hwnd,
                                to_w(&e).as_ptr(),
                                to_w("安装失败").as_ptr(),
                                MB_OK | MB_ICONERROR,
                            );
                        }
                    }
                    0
                }
                IDC_OPEN_AM_STORE_BTN => {
                    let verb = to_w("open");
                    let uri = to_w(APPLE_MUSIC_MS_STORE_URI);
                    let ret = ShellExecuteW(
                        hwnd,
                        verb.as_ptr(),
                        uri.as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    );
                    if ret <= 32 {
                        let fallback = to_w(APPLE_MUSIC_MS_STORE_WEB_URL);
                        let _ = ShellExecuteW(
                            hwnd,
                            verb.as_ptr(),
                            fallback.as_ptr(),
                            null(),
                            null(),
                            SW_SHOWNORMAL,
                        );
                    }
                    0
                }
                IDC_CANCEL_BTN => {
                    let _ = DestroyWindow(hwnd);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, w_param, l_param),
            }
        }

        WM_DESTROY => {
            let ft = H_FONT_TITLE.swap(0, Ordering::AcqRel) as *mut c_void;
            if !ft.is_null() {
                let _ = DeleteObject(ft);
            }
            let fb = H_FONT_BODY.swap(0, Ordering::AcqRel) as *mut c_void;
            if !fb.is_null() {
                let _ = DeleteObject(fb);
            }
            PostQuitMessage(0);
            0
        }

        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

fn run_gui_installer() {
    set_pending_gui_launch(None);
    unsafe {
        let _ = CoInitializeEx(null_mut(), 2);
        let icc = INITCOMMONCONTROLSEX {
            dw_size: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dw_icc: 0x0000_0008 | 0x0000_4000, // ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES
        };
        let _ = InitCommonControlsEx(&icc);

        let hinst = GetModuleHandleW(null());
        let cls_name = to_w("AMLightInstallerWnd");
        let h_icon = LoadIconW(hinst, 1usize as *const u16);
        let h_cursor = LoadCursorW(null_mut(), 32512usize as *const u16);

        let wc = WNDCLASSEXW {
            cb_size: size_of::<WNDCLASSEXW>() as u32,
            style: 0x0003,
            lpfn_wnd_proc: setup_wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon,
            h_cursor,
            hbr_background: (5 /* COLOR_WINDOW */ + 1) as isize as *mut c_void,
            lpsz_menu_name: null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: h_icon,
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let has_upgrade_notice = GUI_AM_UPGRADE_NOTICE
            .get_or_init(|| {
                evaluate_apple_music_upgrade_notice(detect_installed_apple_music_version())
            })
            .is_some();

        let sc = dpi_scale();
        let win_w = (508.0 * sc).round() as i32;
        let win_h = ((if has_upgrade_notice { 458.0 } else { 386.0 }) * sc).round() as i32;
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let pos_x = ((scr_w - win_w) / 2).max(20);
        let pos_y = ((scr_h - win_h) / 2).max(20);

        let style = WS_OVERLAPPEDWINDOW & !(WS_MAXIMIZEBOX | WS_THICKFRAME);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            to_w(&format!("AM Light v{} 安装程序", APP_VERSION)).as_ptr(),
            style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        CoUninitialize();

        let _ = finish_pending_gui_launch(|err| {
            MessageBoxW(
                null_mut(),
                to_w(err).as_ptr(),
                to_w("启动失败").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        });
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let invoked_as_uninstaller = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .is_some_and(|n| n.contains("uninstall"));

    let mut silent = false;
    let mut silent_update = false;
    let mut elevated = false;
    let mut launch_after_flag = false;
    let mut parent_pid: Option<u32> = None;
    let mut uninstall = invoked_as_uninstaller;
    let mut no_shortcuts = false;
    let mut no_launch = false;
    let mut dir_override: Option<PathBuf> = None;
    let mut target_dir_override: Option<PathBuf> = None;

    let mut i = 1usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a.eq_ignore_ascii_case("--silent-update") {
            silent_update = true;
        } else if a.eq_ignore_ascii_case("--elevated") {
            elevated = true;
        } else if a.eq_ignore_ascii_case("--launch-after") {
            launch_after_flag = true;
        } else if let Some(pid_s) = a.strip_prefix("--parent-pid=") {
            parent_pid = pid_s.trim().parse::<u32>().ok();
        } else if a.eq_ignore_ascii_case("--parent-pid") && i + 1 < args.len() {
            parent_pid = args[i + 1].trim().parse::<u32>().ok();
            i += 1;
        } else if let Some(d) = a.strip_prefix("--target-dir=") {
            target_dir_override = Some(PathBuf::from(d));
        } else if a.eq_ignore_ascii_case("--target-dir") && i + 1 < args.len() {
            target_dir_override = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        } else if a.eq_ignore_ascii_case("--silent") || a.eq_ignore_ascii_case("/S") {
            silent = true;
        } else if a.eq_ignore_ascii_case("--uninstall") {
            uninstall = true;
        } else if a.eq_ignore_ascii_case("--no-shortcuts") {
            no_shortcuts = true;
        } else if a.eq_ignore_ascii_case("--no-launch") {
            no_launch = true;
        } else if let Some(d) = a.strip_prefix("--dir=") {
            dir_override = Some(PathBuf::from(d));
        } else if a.eq_ignore_ascii_case("--dir") && i + 1 < args.len() {
            dir_override = Some(PathBuf::from(&args[i + 1]));
            i += 1;
        }
        i += 1;
    }

    if silent_update {
        let target_dir = target_dir_override
            .or(dir_override)
            .unwrap_or_else(default_install_dir);
        if perform_silent_update(&target_dir, parent_pid, launch_after_flag, elevated).is_err() {
            std::process::exit(1);
        }
        return;
    }

    if uninstall {
        let target_dir = dir_override.unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .unwrap_or_else(default_install_dir)
        });
        if !silent {
            let ans = unsafe {
                MessageBoxW(
                    null_mut(),
                    to_w(&format!("确定要卸载 AM Light 并移除以下目录吗？\n{}", target_dir.display()))
                        .as_ptr(),
                    to_w("卸载 AM Light").as_ptr(),
                    MB_YESNO | MB_ICONQUESTION,
                )
            };
            if ans != IDYES {
                return;
            }
        }
        match perform_uninstall(&target_dir, !no_shortcuts) {
            Ok(()) if !silent => unsafe {
                MessageBoxW(
                    null_mut(),
                    to_w("AM Light 已卸载完成。").as_ptr(),
                    to_w("卸载完成").as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            },
            Err(e) if !silent => unsafe {
                MessageBoxW(
                    null_mut(),
                    to_w(&e).as_ptr(),
                    to_w("卸载失败").as_ptr(),
                    MB_OK | MB_ICONERROR,
                );
            },
            _ => {}
        }
        return;
    }

    if silent {
        let launch_after = !no_launch;
        let opts = InstallOpts {
            dir: dir_override.or(target_dir_override).unwrap_or_else(default_install_dir),
            desktop_shortcut: !no_shortcuts,
            startmenu_shortcut: !no_shortcuts,
            register_app: !no_shortcuts,
            auto_download_silent_install: None,
            write_summary: true,
        };
        if complete_silent_install(
            perform_install(&opts),
            &opts.dir,
            launch_after,
            launch_installed_app,
        )
        .is_err()
        {
            std::process::exit(1);
        }
        return;
    }

    run_gui_installer();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_silent_update_args_preserve_flags_and_quote_program_files() {
        let target = Path::new(r"C:\Program Files\AM-Light");
        let args = build_elevated_silent_update_args(target, Some(4242), true);
        assert_eq!(
            args,
            vec![
                "--silent-update",
                "--elevated",
                "--launch-after",
                "--parent-pid",
                "4242",
                "--target-dir",
                r"C:\Program Files\AM-Light",
            ]
        );
        let cmdline = build_elevated_silent_update_cmdline(target, Some(4242), true);
        assert_eq!(
            cmdline,
            r#"--silent-update --elevated --launch-after --parent-pid 4242 --target-dir "C:\Program Files\AM-Light""#
        );
    }

    #[test]
    fn elevated_silent_update_args_omit_optional_flags_and_escape_trailing_slash() {
        let target = Path::new(r"C:\Program Files\AM-Light\");
        let args = build_elevated_silent_update_args(target, None, false);
        assert_eq!(
            args,
            vec![
                "--silent-update",
                "--elevated",
                "--target-dir",
                r"C:\Program Files\AM-Light\",
            ]
        );
        let cmdline = build_elevated_silent_update_cmdline(target, None, false);
        assert_eq!(
            cmdline,
            r#"--silent-update --elevated --target-dir "C:\Program Files\AM-Light\\""#
        );
    }

    #[test]
    fn parse_quad_version_handles_valid_and_invalid_inputs() {
        assert_eq!(parse_quad_version("1.1792.39942.0"), Some((1, 1792, 39942, 0)));
        assert_eq!(parse_quad_version(" 1.1792.0.0 "), Some((1, 1792, 0, 0)));
        assert_eq!(parse_quad_version("0.0.0.0"), Some((0, 0, 0, 0)));
        assert_eq!(parse_quad_version("65535.1.2.3"), Some((65535, 1, 2, 3)));

        assert_eq!(parse_quad_version(""), None);
        assert_eq!(parse_quad_version("1.1792.0"), None);
        assert_eq!(parse_quad_version("1.1792.0.0.1"), None);
        assert_eq!(parse_quad_version("1.70000.0.0"), None);
        assert_eq!(parse_quad_version("1.1792.x.0"), None);
        assert_eq!(parse_quad_version("+1.1792.0.0"), None);
        assert_eq!(parse_quad_version("1.-1.0.0"), None);
    }

    #[test]
    fn parse_apple_music_package_version_extracts_msix_quad_version() {
        assert_eq!(
            parse_apple_music_package_version(
                "AppleInc.AppleMusicWin_1.1792.39942.0_x64__nzyj5cx40ttqa"
            ),
            Some((1, 1792, 39942, 0))
        );
        assert_eq!(
            parse_apple_music_package_version(
                "appleinc.applemusicwin_1.1536.28741.0_x64__nzyj5cx40ttqa"
            ),
            Some((1, 1536, 28741, 0))
        );
        assert_eq!(
            parse_apple_music_package_version(
                "AppleInc.AppleTVWin_1.1792.39942.0_x64__nzyj5cx40ttqa"
            ),
            None
        );
        assert_eq!(
            parse_apple_music_package_version("AppleInc.AppleMusicWin_nzyj5cx40ttqa"),
            None
        );
        assert_eq!(
            parse_apple_music_package_version("AppleInc.AppleMusicWin_1.1792.bad_x64"),
            None
        );
        assert_eq!(parse_apple_music_package_version("中文测试"), None);
    }

    #[test]
    fn evaluate_apple_music_upgrade_notice_respects_1_1792_branch_threshold() {
        // Below 1.1792.0.0 -> outdated notice
        let old = evaluate_apple_music_upgrade_notice(Some((1, 1536, 28741, 0)))
            .expect("pre-1.1792 version should emit upgrade notice");
        assert!(old.contains("1.1536.28741.0"));
        assert!(old.contains("1.1792+"));
        assert!(old.contains("Microsoft Store"));

        let just_below = evaluate_apple_music_upgrade_notice(Some((1, 1791, 65535, 65535)))
            .expect("1.1791.x should emit upgrade notice");
        assert!(just_below.contains("1.1791.65535.65535"));

        // At and above 1.1792.0.0 -> no warning
        assert_eq!(evaluate_apple_music_upgrade_notice(Some((1, 1792, 0, 0))), None);
        assert_eq!(
            evaluate_apple_music_upgrade_notice(Some((1, 1792, 39942, 0))),
            None
        );
        assert_eq!(evaluate_apple_music_upgrade_notice(Some((2, 0, 0, 0))), None);

        // Missing -> install recommendation
        let missing = evaluate_apple_music_upgrade_notice(None)
            .expect("missing Apple Music should emit install notice");
        assert!(missing.contains("未检测到"));
        assert!(missing.contains("Microsoft Store"));
        assert!(missing.contains("1.1792+"));
    }

    #[test]
    fn install_complete_message_and_summary_reflect_apple_music_status() {
        let dir = Path::new(r"C:\Users\Test\AppData\Local\Programs\AM-Light");

        let ok_msg = build_install_complete_message("0.2.13", dir, Some((1, 1792, 39942, 0)));
        assert!(!ok_msg.contains("1.1792+"));
        let ok_sum = format_install_summary_text("0.2.13", dir, Some((1, 1792, 39942, 0)));
        assert!(ok_sum.contains("AppleMusicVersion: 1.1792.39942.0"));
        assert!(!ok_sum.contains("AppleMusicUpgradeNotice:"));

        let old_msg = build_install_complete_message("0.2.13", dir, Some((1, 1536, 28741, 0)));
        assert!(old_msg.contains("1.1536.28741.0"));
        assert!(old_msg.contains("1.1792+"));
        let old_sum = format_install_summary_text("0.2.13", dir, Some((1, 1536, 28741, 0)));
        assert!(old_sum.contains("AppleMusicVersion: 1.1536.28741.0"));
        assert!(old_sum.contains("AppleMusicUpgradeNotice:"));
        assert!(old_sum.contains(APPLE_MUSIC_MS_STORE_URI));

        let none_msg = build_install_complete_message("0.2.13", dir, None);
        assert!(none_msg.contains("未检测到"));
        assert!(none_msg.contains("1.1792+"));
        let none_sum = format_install_summary_text("0.2.13", dir, None);
        assert!(none_sum.contains("AppleMusicVersion: not detected"));
        assert!(none_sum.contains("AppleMusicUpgradeNotice:"));
        assert!(none_sum.contains(APPLE_MUSIC_MS_STORE_URI));
    }

    #[test]
    fn detect_installed_apple_music_version_round_trips_if_present() {
        let detected = detect_installed_apple_music_version();
        println!("detected Apple Music version: {:?}", detected);
        if let Some(ver) = detected {
            assert_eq!(parse_quad_version(&format_quad_version(ver)), Some(ver));
        }
    }

    #[test]
    fn embedded_amp_proxy_lzms_payload_decodes_to_exact_pe_dll_and_rejects_corrupt_header() {
        assert!(
            AMP_PROXY_DLL_BYTES.starts_with(PAYLOAD_MAGIC_LZMS),
            "amp_proxy.dll must be LZMS-compressed at installer build time"
        );
        let decoded = decode_embedded_payload(AMP_PROXY_DLL_BYTES)
            .expect("decode embedded LZMS amp_proxy.dll");
        let disk_dll = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../c_proxy/amp_proxy.dll"))
            .expect("read c_proxy/amp_proxy.dll from disk");
        assert_eq!(
            decoded.as_ref(),
            disk_dll.as_slice(),
            "LZMS-decompressed amp_proxy.dll must match disk DLL byte-for-byte"
        );
        assert!(
            AMP_PROXY_DLL_BYTES.len() < disk_dll.len(),
            "LZMS payload ({}) must be smaller than uncompressed DLL ({})",
            AMP_PROXY_DLL_BYTES.len(),
            disk_dll.len()
        );
        // Uncompressed passthrough still works
        let raw = b"PLAIN_BYTES";
        assert_eq!(decode_embedded_payload(raw).unwrap().as_ref(), raw);
        // Corrupt header / checksum / stream returns clean error
        assert!(decode_embedded_payload(b"AMLZMS02short").is_err());
        let mut bad_hash = AMP_PROXY_DLL_BYTES.to_vec();
        bad_hash[16] ^= 0x01;
        assert!(decode_embedded_payload(&bad_hash).is_err());
        let mut bad_body = AMP_PROXY_DLL_BYTES.to_vec();
        if bad_body.len() > 40 {
            bad_body[32] ^= 0xFF;
        }
        assert!(decode_embedded_payload(&bad_body).is_err());
    }

    static GUI_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: *mut c_void) -> i32;
    }

    unsafe extern "system" fn test_hidden_wnd_proc(
        hwnd: *mut c_void,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, w_param, l_param)
    }

    unsafe fn create_hidden_test_window() -> *mut c_void {
        let hinst = GetModuleHandleW(null());
        let cls_name = to_w("AMLightInstallerTestHiddenWnd");
        let wc = WNDCLASSEXW {
            cb_size: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: test_hidden_wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: null_mut(),
            h_cursor: null_mut(),
            hbr_background: null_mut(),
            lpsz_menu_name: null(),
            lpsz_class_name: cls_name.as_ptr(),
            h_icon_sm: null_mut(),
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls_name.as_ptr(),
            to_w("AM Light Test Hidden").as_ptr(),
            0,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        assert!(!hwnd.is_null(), "hidden test window must be created");
        hwnd
    }

    unsafe fn drain_message_loop_until_quit() {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }

    #[test]
    fn gui_checked_launch_closes_window_before_spawning_without_summary_dialog() {
        let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_pending_gui_launch(None);

        let fake_target = PathBuf::from(r"C:\Windows\System32\rundll32.exe");
        assert!(
            fake_target.exists(),
            "expected harmless Windows GUI binary at {}",
            fake_target.display()
        );
        let work_dir = std::env::temp_dir();
        let mut summary_shown = false;
        let mut error_shown = false;

        unsafe {
            let hwnd = create_hidden_test_window();
            assert_ne!(IsWindow(hwnd), 0);

            complete_gui_install_on_window(
                hwnd,
                null_mut(),
                true,
                fake_target.clone(),
                &work_dir,
                None,
                |_, _| {
                    summary_shown = true;
                },
            );

            assert!(!summary_shown, "checked launch must skip completion MessageBox");
            drain_message_loop_until_quit();
            assert_eq!(
                IsWindow(hwnd),
                0,
                "installer window must already be closed before spawning target"
            );
        }

        let launch_res = finish_pending_gui_launch(|_| {
            error_shown = true;
        });
        assert_eq!(launch_res, Ok(true));
        assert!(!error_shown);
        assert_eq!(take_pending_gui_launch(), None);
    }

    #[test]
    fn gui_checked_launch_surfaces_spawn_failure_after_closing_window() {
        let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_pending_gui_launch(None);

        let work_dir = std::env::temp_dir();
        let missing_target = work_dir.join("am-light-nonexistent-launch-target-999999.exe");
        let mut summary_shown = false;
        let mut reported_error: Option<String> = None;

        unsafe {
            let hwnd = create_hidden_test_window();
            assert_ne!(IsWindow(hwnd), 0);

            complete_gui_install_on_window(
                hwnd,
                null_mut(),
                true,
                missing_target.clone(),
                &work_dir,
                None,
                |_, _| {
                    summary_shown = true;
                },
            );
            assert!(!summary_shown);
            drain_message_loop_until_quit();
            assert_eq!(IsWindow(hwnd), 0);
        }

        let launch_res = finish_pending_gui_launch(|err| {
            reported_error = Some(err.to_string());
        });
        assert!(launch_res.is_err());
        let err_text = reported_error.expect("launch failure must invoke error callback");
        assert!(err_text.contains(&missing_target.to_string_lossy().into_owned()));
        assert!(err_text.contains(&work_dir.to_string_lossy().into_owned()));
    }

    #[test]
    fn gui_unchecked_launch_preserves_completion_summary_and_skips_spawn() {
        let _guard = GUI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_pending_gui_launch(None);

        let dir = Path::new(r"C:\Users\Test\AppData\Local\Programs\AM-Light");
        let target = dir.join("AM-Light.exe");
        let mut captured_summary: Option<String> = None;

        unsafe {
            let hwnd = create_hidden_test_window();
            assert_ne!(IsWindow(hwnd), 0);

            complete_gui_install_on_window(
                hwnd,
                null_mut(),
                false,
                target,
                dir,
                Some((1, 1536, 28741, 0)),
                |owner, msg| {
                    assert_eq!(owner, hwnd);
                    captured_summary = Some(msg.to_string());
                },
            );
            drain_message_loop_until_quit();
            assert_eq!(IsWindow(hwnd), 0);
        }

        let summary = captured_summary.expect("unchecked launch must show completion summary");
        assert!(summary.contains(APP_VERSION));
        assert!(summary.contains(&dir.to_string_lossy().into_owned()));
        assert!(summary.contains("1.1536.28741.0"));
        assert_eq!(finish_pending_gui_launch(|_| {}), Ok(false));
    }

    #[test]
    fn silent_install_respects_no_launch_flag_and_propagates_launch_failure() {
        let dir = Path::new(r"C:\Users\Test\AppData\Local\Programs\AM-Light");
        let target = dir.join("AM-Light.exe");

        let mut launched = false;
        let res_no_launch =
            complete_silent_install(Ok(target.clone()), dir, false, |_, _| {
                launched = true;
                Ok(())
            });
        assert_eq!(res_no_launch, Ok(()));
        assert!(!launched, "--no-launch must not spawn");

        let mut seen: Option<(PathBuf, PathBuf)> = None;
        let res_launch = complete_silent_install(Ok(target.clone()), dir, true, |exe, cwd| {
            seen = Some((exe.to_path_buf(), cwd.to_path_buf()));
            Ok(())
        });
        assert_eq!(res_launch, Ok(()));
        assert_eq!(seen, Some((target.clone(), dir.to_path_buf())));

        let res_fail = complete_silent_install(Ok(target), dir, true, |_, _| {
            Err("spawn failed".to_string())
        });
        assert_eq!(res_fail, Err("spawn failed".to_string()));
    }
}

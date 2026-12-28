//! The few Win32 calls the frontend needs, declared by hand (no external crates).
//!
//! On Windows these link to the system DLLs. Elsewhere they are stand-ins that panic, so
//! the frontend still type-checks (and its portable parts can be tested) on any host.

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, dead_code)]

use std::ffi::c_void;

pub type HANDLE = *mut c_void;
pub type HWND = HANDLE;
pub type HDC = HANDLE;
pub type HINSTANCE = HANDLE;
pub type HGDIOBJ = HANDLE;
pub type HFONT = HANDLE;
pub type HBRUSH = HANDLE;
pub type HCURSOR = HANDLE;
pub type HICON = HANDLE;
pub type HMODULE = HANDLE;
pub type HMENU = HANDLE;
pub type HHOOK = HANDLE;
pub type HMONITOR = HANDLE;
pub type HWAVEOUT = HANDLE;
pub type BOOL = i32;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type WNDPROC = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
pub type HOOKPROC = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;
pub type FARPROC = *const c_void;
pub type TIMERPROC = unsafe extern "system" fn(HWND, u32, usize, u32);
pub type BFFCALLBACK = unsafe extern "system" fn(HWND, u32, LPARAM, LPARAM) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SIZE {
    pub cx: i32,
    pub cy: i32,
}

/// A glyph's painted box: its size, and its top-left corner from the pen position on
/// the baseline (y up).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct GLYPHMETRICS {
    pub black_box_x: u32,
    pub black_box_y: u32,
    pub origin: POINT,
    pub cell_inc_x: i16,
    pub cell_inc_y: i16,
}

/// 2x2 transform of 16.16 fixed-point values, for GetGlyphOutlineW.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MAT2(pub [u32; 4]);
/// No transform.
pub const MAT2_IDENTITY: MAT2 = MAT2([0x1_0000, 0, 0, 0x1_0000]);
pub const GGO_METRICS: u32 = 0;
pub const GDI_ERROR: u32 = 0xFFFF_FFFF;
pub const TA_BASELINE: u32 = 24;
pub const TA_TOP: u32 = 0;

#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
    pub lPrivate: u32,
}

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<WNDPROC>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HICON,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HICON,
}

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [u32; 1],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MONITORINFO {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
}

/// Display mode (the display fields of the Windows DEVMODEW structure).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DEVMODEW {
    pub dmDeviceName: [u16; 32],
    pub dmSpecVersion: u16,
    pub dmDriverVersion: u16,
    pub dmSize: u16,
    pub dmDriverExtra: u16,
    pub dmFields: u32,
    pub dmPositionEtc: [u32; 4],
    pub dmColorEtc: [i16; 5],
    pub dmFormName: [u16; 32],
    pub dmLogPixels: u16,
    pub dmBitsPerPel: u32,
    pub dmPelsWidth: u32,
    pub dmPelsHeight: u32,
    pub dmDisplayFlags: u32,
    pub dmDisplayFrequency: u32,
    pub dmRest: [u32; 8],
}

impl Default for DEVMODEW {
    fn default() -> Self {
        // SAFETY: plain data; all-zero is a valid value.
        let mut d: DEVMODEW = unsafe { std::mem::zeroed() };
        d.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        d
    }
}

#[repr(C)]
pub struct RAWINPUTDEVICE {
    pub usUsagePage: u16,
    pub usUsage: u16,
    pub dwFlags: u32,
    pub hwndTarget: HWND,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RAWINPUTHEADER {
    pub dwType: u32,
    pub dwSize: u32,
    pub hDevice: HANDLE,
    pub wParam: WPARAM,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RAWMOUSE {
    pub usFlags: u16,
    pub _pad: u16,
    pub usButtonFlags: u16,
    pub usButtonData: u16,
    pub ulRawButtons: u32,
    pub lLastX: i32,
    pub lLastY: i32,
    pub ulExtraInformation: u32,
}

#[repr(C)]
pub struct KBDLLHOOKSTRUCT {
    pub vkCode: u32,
    pub scanCode: u32,
    pub flags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WAVEFORMATEX {
    pub wFormatTag: u16,
    pub nChannels: u16,
    pub nSamplesPerSec: u32,
    pub nAvgBytesPerSec: u32,
    pub nBlockAlign: u16,
    pub wBitsPerSample: u16,
    pub cbSize: u16,
}

#[repr(C)]
pub struct WAVEHDR {
    pub lpData: *mut u8,
    pub dwBufferLength: u32,
    pub dwBytesRecorded: u32,
    pub dwUser: usize,
    pub dwFlags: u32,
    pub dwLoops: u32,
    pub lpNext: *mut WAVEHDR,
    pub reserved: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XINPUT_GAMEPAD {
    pub wButtons: u16,
    pub bLeftTrigger: u8,
    pub bRightTrigger: u8,
    pub sThumbLX: i16,
    pub sThumbLY: i16,
    pub sThumbRX: i16,
    pub sThumbRY: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XINPUT_STATE {
    pub dwPacketNumber: u32,
    pub Gamepad: XINPUT_GAMEPAD,
}
pub type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

#[repr(C)]
pub struct OPENFILENAMEW {
    pub lStructSize: u32,
    pub hwndOwner: HWND,
    pub hInstance: HINSTANCE,
    pub lpstrFilter: *const u16,
    pub lpstrCustomFilter: *mut u16,
    pub nMaxCustFilter: u32,
    pub nFilterIndex: u32,
    pub lpstrFile: *mut u16,
    pub nMaxFile: u32,
    pub lpstrFileTitle: *mut u16,
    pub nMaxFileTitle: u32,
    pub lpstrInitialDir: *const u16,
    pub lpstrTitle: *const u16,
    pub Flags: u32,
    pub nFileOffset: u16,
    pub nFileExtension: u16,
    pub lpstrDefExt: *const u16,
    pub lCustData: LPARAM,
    pub lpfnHook: *const c_void,
    pub lpTemplateName: *const u16,
    pub pvReserved: *mut c_void,
    pub dwReserved: u32,
    pub FlagsEx: u32,
}

#[repr(C)]
pub struct BROWSEINFOW {
    pub hwndOwner: HWND,
    pub pidlRoot: *const c_void,
    pub pszDisplayName: *mut u16,
    pub lpszTitle: *const u16,
    pub ulFlags: u32,
    pub lpfn: *const c_void,
    pub lParam: LPARAM,
    pub iImage: i32,
}

// Messages and flags.
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_ACTIVATE: u32 = 0x0006;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_INPUT: u32 = 0x00FF;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const ETO_CLIPPED: u32 = 4;
/// Shift held, in a mouse message's key state.
pub const MK_SHIFT: usize = 0x0004;
pub const SC_KEYMENU: usize = 0xF100;
pub const MF_STRING: u32 = 0x0000;
pub const MF_CHECKED: u32 = 0x0008;
pub const MF_MENUBARBREAK: u32 = 0x0020;
pub const TPM_RETURNCMD: u32 = 0x0100;
pub const TPM_RIGHTBUTTON: u32 = 0x0002;
pub const PM_REMOVE: u32 = 1;
pub const CS_DBLCLKS: u32 = 0x0008;
pub const WS_POPUP: u32 = 0x8000_0000;
/// Raw mouse button flag: middle button pressed.
pub const RI_MOUSE_MIDDLE_BUTTON_DOWN: u16 = 0x0010;
pub const WS_VISIBLE: u32 = 0x1000_0000;
/// Title bar, sizing border, system menu, minimise and maximise buttons (maximise goes
/// back to full screen).
pub const WS_WINDOWED: u32 = 0x00C0_0000 | 0x0008_0000 | 0x0004_0000 | 0x0002_0000 | 0x0001_0000;
pub const SC_MAXIMIZE: usize = 0xF030;
pub const GWL_STYLE: i32 = -16;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_SIZING: u32 = 0x0214;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WMSZ_LEFT: usize = 1;
pub const WMSZ_RIGHT: usize = 2;
pub const WMSZ_TOP: usize = 3;
pub const WMSZ_TOPLEFT: usize = 4;
pub const WMSZ_TOPRIGHT: usize = 5;
pub const WMSZ_BOTTOM: usize = 6;
pub const WMSZ_BOTTOMLEFT: usize = 7;
pub const WMSZ_BOTTOMRIGHT: usize = 8;
pub const SW_SHOW: i32 = 5;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const IMAGE_ICON: u32 = 1;
pub const SM_CXICON: i32 = 11;
pub const SM_CXSMICON: i32 = 49;
pub const IDC_ARROW: usize = 32512;
pub const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
pub const MB_OK: u32 = 0;
pub const MB_OKCANCEL: u32 = 1;
pub const MB_ICONINFORMATION: u32 = 0x40;
pub const MB_ICONERROR: u32 = 0x10;
pub const MB_ICONWARNING: u32 = 0x30;
pub const IDOK: i32 = 1;
pub const WH_KEYBOARD_LL: i32 = 13;
pub const LLKHF_UP: u32 = 0x80;
pub const LLKHF_EXTENDED: u32 = 0x01;
pub const RID_INPUT: u32 = 0x1000_0003;
pub const RIM_TYPEMOUSE: u32 = 0;
pub const MOUSE_MOVE_ABSOLUTE: u16 = 1;
pub const DIB_RGB_COLORS: u32 = 0;
pub const SRCCOPY: u32 = 0x00CC_0020;
pub const BLACKNESS: u32 = 0x0000_0042;
pub const COLORONCOLOR: i32 = 3;
pub const TRANSPARENT: i32 = 1;
pub const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
pub const WAVE_FORMAT_PCM: u16 = 1;
pub const WHDR_DONE: u32 = 1;
pub const OFN_FILEMUSTEXIST: u32 = 0x1000;
pub const OFN_PATHMUSTEXIST: u32 = 0x0800;
pub const OFN_NOCHANGEDIR: u32 = 0x0008;
pub const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
pub const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
pub const COINIT_APARTMENTTHREADED: u32 = 0x2;
pub const BFFM_INITIALIZED: u32 = 1;
pub const ENUM_CURRENT_SETTINGS: u32 = 0xFFFF_FFFF;
pub const HALFTONE: i32 = 4;
pub const BFFM_SETSELECTIONW: u32 = 0x0400 + 103;
pub const BFFM_SETEXPANDED: u32 = 0x0400 + 106;
pub const CSIDL_DRIVES: i32 = 0x11;
pub const TVM_GETNEXTITEM: u32 = 0x1100 + 10;
pub const TVM_SELECTITEM: u32 = 0x1100 + 11;
pub const TVGN_FIRSTVISIBLE: usize = 5;
pub const TVGN_CARET: usize = 9;

/// Declares `extern "system"` functions from one DLL; on other hosts, stand-ins.
macro_rules! win32 {
    ($lib:literal { $( fn $name:ident ( $($arg:ident : $ty:ty),* $(,)? ) $(-> $ret:ty)? ; )* }) => {
        #[cfg(windows)]
        #[link(name = $lib)]
        unsafe extern "system" {
            $( pub fn $name($($arg: $ty),*) $(-> $ret)?; )*
        }
        $(
            #[cfg(not(windows))]
            #[allow(unused_variables, clippy::too_many_arguments, clippy::missing_safety_doc)]
            pub unsafe fn $name($($arg: $ty),*) $(-> $ret)? {
                unimplemented!(concat!(stringify!($name), " is only available on Windows"))
            }
        )*
    };
}

win32!("kernel32" {
    fn GetModuleHandleW(name: *const u16) -> HMODULE;
    fn LoadLibraryW(name: *const u16) -> HMODULE;
    fn GetProcAddress(module: HMODULE, name: *const u8) -> FARPROC;
    fn QueryPerformanceCounter(count: *mut i64) -> BOOL;
    fn QueryPerformanceFrequency(freq: *mut i64) -> BOOL;
    fn Sleep(ms: u32);
    fn GetLocalTime(t: *mut SYSTEMTIME);
});

win32!("user32" {
    fn GetKeyNameTextW(lparam: i32, buf: *mut u16, size: i32) -> i32;
    fn RegisterClassExW(class: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(ex_style: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: HANDLE, instance: HINSTANCE, param: *mut c_void) -> HWND;
    fn DestroyWindow(hwnd: HWND) -> BOOL;
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> BOOL;
    fn WaitMessage() -> BOOL;
    fn TranslateMessage(msg: *const MSG) -> BOOL;
    fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    fn PostQuitMessage(code: i32);
    fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32) -> BOOL;
    fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    fn GetDC(hwnd: HWND) -> HDC;
    fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL;
    fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: BOOL) -> BOOL;
    fn FillRect(hdc: HDC, rect: *const RECT, brush: HBRUSH) -> i32;
    fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> HCURSOR;
    fn GetSystemMetrics(index: i32) -> i32;
    fn LoadImageW(instance: HINSTANCE, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> HANDLE;
    fn ShowCursor(show: BOOL) -> i32;
    fn ClipCursor(rect: *const RECT) -> BOOL;
    fn MessageBoxW(hwnd: HWND, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn MonitorFromWindow(hwnd: HWND, flags: u32) -> HMONITOR;
    fn GetMonitorInfoW(monitor: HMONITOR, info: *mut MONITORINFO) -> BOOL;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn RegisterRawInputDevices(devices: *const RAWINPUTDEVICE, count: u32, size: u32) -> BOOL;
    fn GetRawInputData(input: HANDLE, command: u32, data: *mut c_void, size: *mut u32, header_size: u32) -> u32;
    fn SetWindowsHookExW(id: i32, proc_: HOOKPROC, module: HINSTANCE, thread: u32) -> HHOOK;
    fn UnhookWindowsHookEx(hook: HHOOK) -> BOOL;
    fn CallNextHookEx(hook: HHOOK, code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn SetProcessDpiAwarenessContext(ctx: HANDLE) -> BOOL;
    fn EnumDisplaySettingsW(device: *const u16, mode: u32, devmode: *mut DEVMODEW) -> BOOL;
    fn CreatePopupMenu() -> HMENU;
    fn AppendMenuW(menu: HMENU, flags: u32, id: usize, text: *const u16) -> BOOL;
    fn TrackPopupMenu(menu: HMENU, flags: u32, x: i32, y: i32, reserved: i32, hwnd: HWND, rect: *const RECT) -> BOOL;
    fn DestroyMenu(menu: HMENU) -> BOOL;
    fn ClientToScreen(hwnd: HWND, point: *mut POINT) -> BOOL;
    fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    fn AdjustWindowRectEx(rect: *mut RECT, style: u32, menu: BOOL, ex_style: u32) -> BOOL;
    fn GetCursorPos(point: *mut POINT) -> BOOL;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn ReleaseCapture() -> BOOL;
    fn FindWindowExW(parent: HWND, after: HWND, class: *const u16, title: *const u16) -> HWND;
    fn SetTimer(hwnd: HWND, id: usize, ms: u32, proc_: Option<TIMERPROC>) -> usize;
    fn KillTimer(hwnd: HWND, id: usize) -> BOOL;
});

win32!("gdi32" {
    fn StretchDIBits(hdc: HDC, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const c_void, info: *const BITMAPINFO, usage: u32, rop: u32) -> i32;
    fn SetStretchBltMode(hdc: HDC, mode: i32) -> i32;
    fn PatBlt(hdc: HDC, x: i32, y: i32, w: i32, h: i32, rop: u32) -> BOOL;
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> HGDIOBJ;
    fn BitBlt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> BOOL;
    fn DeleteDC(hdc: HDC) -> BOOL;
    fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(obj: HGDIOBJ) -> BOOL;
    fn CreateSolidBrush(color: u32) -> HBRUSH;
    fn CreateFontW(height: i32, width: i32, escapement: i32, orientation: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out_precision: u32, clip_precision: u32, quality: u32, pitch: u32, face: *const u16) -> HFONT;
    fn SetTextColor(hdc: HDC, color: u32) -> u32;
    fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    fn SetTextAlign(hdc: HDC, align: u32) -> u32;
    fn GetGlyphOutlineW(hdc: HDC, ch: u32, format: u32, gm: *mut GLYPHMETRICS, size: u32, buffer: *mut core::ffi::c_void, mat: *const MAT2) -> u32;
    fn TextOutW(hdc: HDC, x: i32, y: i32, text: *const u16, len: i32) -> BOOL;
    fn ExtTextOutW(hdc: HDC, x: i32, y: i32, options: u32, rect: *const RECT, text: *const u16, len: u32, dx: *const i32) -> BOOL;
    fn GetTextExtentPoint32W(hdc: HDC, text: *const u16, len: i32, size: *mut SIZE) -> BOOL;
});

win32!("winmm" {
    fn timeBeginPeriod(ms: u32) -> u32;
    fn timeEndPeriod(ms: u32) -> u32;
    fn waveOutOpen(out: *mut HWAVEOUT, device: u32, format: *const WAVEFORMATEX, callback: usize, instance: usize, flags: u32) -> u32;
    fn waveOutPrepareHeader(out: HWAVEOUT, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutUnprepareHeader(out: HWAVEOUT, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutWrite(out: HWAVEOUT, hdr: *mut WAVEHDR, size: u32) -> u32;
    fn waveOutReset(out: HWAVEOUT) -> u32;
    fn waveOutClose(out: HWAVEOUT) -> u32;
});

win32!("dwmapi" {
    fn DwmFlush() -> i32;
});

win32!("comdlg32" {
    fn GetOpenFileNameW(ofn: *mut OPENFILENAMEW) -> BOOL;
});

win32!("shell32" {
    fn SHBrowseForFolderW(bi: *const BROWSEINFOW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> BOOL;
    fn SHGetSpecialFolderLocation(hwnd: HWND, folder: i32, pidl: *mut *mut c_void) -> i32;
});

win32!("ole32" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoTaskMemFree(p: *mut c_void);
});

/// NUL-terminated UTF-16.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    /// Struct sizes as the 64-bit Windows SDK defines them.
    #[test]
    fn layouts_match_x64_windows() {
        if size_of::<usize>() != 8 {
            return;
        }
        assert_eq!(size_of::<WNDCLASSEXW>(), 80);
        assert_eq!(size_of::<PAINTSTRUCT>(), 72);
        assert_eq!(size_of::<BITMAPINFOHEADER>(), 40);
        assert_eq!(size_of::<MONITORINFO>(), 40);
        assert_eq!(size_of::<RAWINPUTDEVICE>(), 16);
        assert_eq!(size_of::<RAWINPUTHEADER>(), 24);
        assert_eq!(size_of::<RAWMOUSE>(), 24);
        assert_eq!(size_of::<WAVEHDR>(), 48);
        assert_eq!(size_of::<XINPUT_STATE>(), 16);
        assert_eq!(size_of::<GLYPHMETRICS>(), 20);
        assert_eq!(size_of::<MAT2>(), 16);
        assert_eq!(size_of::<OPENFILENAMEW>(), 152);
        assert_eq!(size_of::<BROWSEINFOW>(), 64);
        assert_eq!(size_of::<KBDLLHOOKSTRUCT>(), 24);
        assert_eq!(size_of::<DEVMODEW>(), 220);
        assert_eq!(std::mem::offset_of!(DEVMODEW, dmBitsPerPel), 168);
        assert_eq!(std::mem::offset_of!(DEVMODEW, dmDisplayFrequency), 184);
    }
}

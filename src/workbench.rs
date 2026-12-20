use crate::composer::{Anchor, Composer, Draft};
use crate::manager::{Manager, View as ManagerView};
use crate::presentation::{Item, Node, View as PresentationView};
use crate::surface::{self, Action, Layout, Scene};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{OsStr, c_void};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DeleteDC, DeleteObject,
    DrawTextW, FF_DONTCARE, FW_NORMAL, FillRect, GetDC, GetMonitorInfoW, GetStockObject, HBITMAP,
    HBRUSH, HDC, HFONT, HGDIOBJ, IntersectClipRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, OUT_DEFAULT_PRECIS, ReleaseDC, RestoreDC, SRCCOPY, SaveDC, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, SetViewportOrgEx, TRANSPARENT, UpdateWindow, WHITE_BRUSH,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Controls::{
    EM_GETFIRSTVISIBLELINE, EM_GETMARGINS, EM_GETSEL, EM_LINESCROLL, EM_REPLACESEL, EM_SCROLLCARET,
    EM_SETMARGINS, EM_SETREADONLY, EM_SETRECTNP, EM_SETSEL, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_PUSHBUTTON, CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EC_LEFTMARGIN, EC_RIGHTMARGIN, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_NOHIDESEL, ES_READONLY, ES_WANTRETURN, GWLP_USERDATA,
    GWLP_WNDPROC, GetClientRect, GetMessageW, GetScrollInfo, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_ARROW, IDI_APPLICATION,
    IsWindow, IsZoomed, KillTimer, LB_ADDSTRING, LB_GETCURSEL, LB_ITEMFROMPOINT, LB_SETCURSEL,
    LB_SETITEMHEIGHT, LBS_NOINTEGRALHEIGHT, LoadCursorW, LoadIconW, MB_ICONERROR, MB_OK,
    MINMAXINFO, MSG, MessageBoxW, MoveWindow, NCCALCSIZE_PARAMS, PRF_CLIENT, PRF_ERASEBKGND,
    PostMessageW, PostQuitMessage, RegisterClassExW, SB_VERT, SCROLLINFO, SIF_ALL, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNA, SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WA_INACTIVE, WHEEL_DELTA, WM_ACTIVATE, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETFONT, WM_GETMINMAXINFO, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_PAINT, WM_PRINT, WM_PRINTCLIENT, WM_SETFONT, WM_SETREDRAW,
    WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN, WM_THEMECHANGED, WM_TIMER, WNDCLASSEXW, WS_BORDER,
    WS_CHILD, WS_CLIPCHILDREN, WS_DISABLED, WS_EX_APPWINDOW, WS_EX_CONTROLPARENT, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE, WS_VSCROLL,
};
use windows_sys::core::BOOL;

type Result<T> = std::result::Result<T, String>;
type RawWindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

const CLASS_NAME: &str = "RelayWorkbenchWindow";
const WINDOW_TITLE: &str = "Relay";
const INITIAL_STATUS: &str = "正在等待 Pi 连接…";
const DEFAULT_PLACEHOLDER: &str = "跟 Relay 说…";
const TITLEBAR_LOGICAL_HEIGHT: i32 = 62;
const MIN_CLIENT_WIDTH: i32 = 480;
const MIN_CLIENT_HEIGHT: i32 = 440;
const INITIAL_WIDTH: i32 = 1080;
const INITIAL_HEIGHT: i32 = 740;
const INPUT_VERTICAL_PADDING: i32 = 10;

const MSG_UI_LAYOUT: u32 = WM_APP + 20;
const MSG_UI_DPI: u32 = WM_APP + 21;
const MSG_UI_TICK: u32 = WM_APP + 22;
const MSG_UI_COMMAND: u32 = WM_APP + 23;
const MSG_UI_THEME: u32 = WM_APP + 24;
const MSG_UI_FOCUS: u32 = WM_APP + 25;
const MSG_UI_INPUT_CHANGED: u32 = WM_APP + 26;
const MSG_UI_IME_END: u32 = WM_APP + 27;
const MSG_UI_MOUSE_MOVE: u32 = WM_APP + 28;
const MSG_UI_MOUSE_LEAVE: u32 = WM_APP + 29;
const MSG_UI_MOUSE_DOWN: u32 = WM_APP + 30;
const MSG_UI_MOUSE_UP: u32 = WM_APP + 31;
const MSG_UI_WHEEL: u32 = WM_APP + 32;

const TIMER_TICK: usize = 1;
const TIMER_TICK_MS: u32 = 60;

const ID_INPUT: usize = 101;
const ID_SEND: usize = 102;
const ID_STOP: usize = 103;
const ID_RECONNECT: usize = 104;
const ID_ALLOW_WAKE: usize = 105;
const ID_CANCEL_WAKE: usize = 106;
const ID_HISTORY: usize = 107;
const ID_NOTICES: usize = 108;
const ID_WAKE: usize = 109;
const ID_STATUS: usize = 110;
const ID_SCOPE_MENU: usize = 1900;
const HIT_ID_BASE: usize = 2000;

static IME_COMPOSING: AtomicBool = AtomicBool::new(false);
static INPUT_ORIGINAL_PROC: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone)]
struct InputVisual {
    placeholder: String,
    color: COLORREF,
}

static INPUT_VISUAL: Mutex<Option<InputVisual>> = Mutex::new(None);

fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16)
}

fn paper_color(dark: bool) -> COLORREF {
    if dark {
        rgb(30, 32, 33)
    } else {
        rgb(255, 255, 255)
    }
}

fn faint_color(dark: bool) -> COLORREF {
    if dark {
        rgb(37, 39, 41)
    } else {
        rgb(250, 250, 249)
    }
}

fn foreground_color(dark: bool) -> COLORREF {
    if dark {
        rgb(241, 242, 239)
    } else {
        rgb(34, 35, 33)
    }
}

fn quiet_color(dark: bool) -> COLORREF {
    if dark {
        rgb(162, 169, 175)
    } else {
        rgb(105, 111, 115)
    }
}

fn scaled(value: i32, dpi: u32) -> i32 {
    let dpi = i64::from(dpi.max(96));
    ((i64::from(value) * dpi + 48) / 96) as i32
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

fn normalize_to_crlf(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + text.len() / 16);
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                output.push_str("\r\n");
            }
            '\n' => output.push_str("\r\n"),
            _ => output.push(character),
        }
    }
    output
}

fn normalize_to_lf(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                output.push('\n');
            }
            _ => output.push(character),
        }
    }
    output
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

unsafe fn window_text(hwnd: HWND) -> String {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

unsafe fn set_window_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        SetWindowTextW(hwnd, text.as_ptr());
    }
}

unsafe fn set_text_if_changed(hwnd: HWND, text: &str) -> bool {
    if unsafe { window_text(hwnd) } == text {
        return false;
    }
    unsafe {
        set_window_text(hwnd, text);
    }
    true
}

unsafe fn set_enabled_if_changed(hwnd: HWND, enabled: bool) {
    if (unsafe { IsWindowEnabled(hwnd) } != 0) == enabled {
        return;
    }
    let enabled: BOOL = if enabled { 1 } else { 0 };
    unsafe {
        EnableWindow(hwnd, enabled);
    }
}

fn rect_is_empty(rect: RECT) -> bool {
    rect.right <= rect.left || rect.bottom <= rect.top
}

fn rect_eq(first: RECT, second: RECT) -> bool {
    first.left == second.left
        && first.top == second.top
        && first.right == second.right
        && first.bottom == second.bottom
}

fn rect_contains(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn intersect_rect(first: RECT, second: RECT) -> Option<RECT> {
    let rect = RECT {
        left: first.left.max(second.left),
        top: first.top.max(second.top),
        right: first.right.min(second.right),
        bottom: first.bottom.min(second.bottom),
    };
    (!rect_is_empty(rect)).then_some(rect)
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        GetClientRect(hwnd, &mut client);
    }
    (
        (client.right - client.left).max(0),
        (client.bottom - client.top).max(0),
    )
}

fn system_is_dark() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut kind = 0u32;
    let mut data = 1u32;
    let mut data_size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut kind,
            (&mut data as *mut u32).cast::<c_void>(),
            &mut data_size,
        )
    };
    status == 0 && data == 0
}

fn resolve_dark_theme() -> bool {
    match std::env::var("RELAY_THEME") {
        Ok(value) if value.eq_ignore_ascii_case("light") => false,
        Ok(value) if value.eq_ignore_ascii_case("dark") => true,
        _ => system_is_dark(),
    }
}

unsafe fn create_ui_font(pixel_height: i32, weight: u32) -> HFONT {
    let family = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -pixel_height.max(1),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET),
            u32::from(OUT_DEFAULT_PRECIS),
            u32::from(CLIP_DEFAULT_PRECIS),
            u32::from(CLEARTYPE_QUALITY),
            u32::from(DEFAULT_PITCH | FF_DONTCARE),
            family.as_ptr(),
        )
    }
}

struct Fonts {
    ui: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Result<Self> {
        let ui = unsafe { create_ui_font(scaled(15, dpi), FW_NORMAL) };
        if ui.is_null() {
            return Err("无法创建界面字体".to_owned());
        }
        Ok(Self { ui })
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        if !self.ui.is_null() {
            unsafe {
                DeleteObject(self.ui as HGDIOBJ);
            }
        }
    }
}

struct Controls {
    input: HWND,
    send: HWND,
    stop: HWND,
    reconnect: HWND,
    allow_wake: HWND,
    cancel_wake: HWND,
    history: HWND,
    notices: HWND,
    wake: HWND,
    status: HWND,
}

unsafe fn create_child(
    parent: HWND,
    instance: HINSTANCE,
    class_name: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    id: usize,
) -> Result<HWND> {
    let class_name = wide(class_name);
    let text_buffer = wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            text_buffer.as_ptr(),
            style,
            0,
            0,
            0,
            0,
            parent,
            id as *mut c_void,
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        Err(format!("无法创建界面控件「{text}」"))
    } else {
        Ok(hwnd)
    }
}

impl Controls {
    fn create(parent: HWND, instance: HINSTANCE) -> Result<Self> {
        let button_style = WS_CHILD | WS_DISABLED | BS_PUSHBUTTON as u32;
        let input_style = WS_CHILD
            | WS_TABSTOP
            | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32;
        let history_style = WS_CHILD
            | WS_TABSTOP
            | WS_VSCROLL
            | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32;
        let readonly_style =
            WS_CHILD | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32;

        let status = unsafe {
            create_child(
                parent,
                instance,
                "EDIT",
                INITIAL_STATUS,
                readonly_style,
                0,
                ID_STATUS,
            )?
        };
        let history =
            unsafe { create_child(parent, instance, "EDIT", "", history_style, 0, ID_HISTORY)? };
        let notices =
            unsafe { create_child(parent, instance, "EDIT", "", readonly_style, 0, ID_NOTICES)? };
        let wake =
            unsafe { create_child(parent, instance, "EDIT", "", readonly_style, 0, ID_WAKE)? };
        let input =
            unsafe { create_child(parent, instance, "EDIT", "", input_style, 0, ID_INPUT)? };
        let send = unsafe {
            create_child(parent, instance, "BUTTON", "发送", button_style, 0, ID_SEND)?
        };
        let stop = unsafe {
            create_child(parent, instance, "BUTTON", "停止", button_style, 0, ID_STOP)?
        };
        let reconnect = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "重连",
                button_style,
                0,
                ID_RECONNECT,
            )?
        };
        let allow_wake = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "允许一次",
                button_style,
                0,
                ID_ALLOW_WAKE,
            )?
        };
        let cancel_wake = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "取消唤醒",
                button_style,
                0,
                ID_CANCEL_WAKE,
            )?
        };

        Ok(Self {
            input,
            send,
            stop,
            reconnect,
            allow_wake,
            cancel_wake,
            history,
            notices,
            wake,
            status,
        })
    }
}

fn apply_fonts(controls: &Controls, fonts: &Fonts) {
    for hwnd in [
        controls.input,
        controls.history,
        controls.notices,
        controls.wake,
        controls.status,
        controls.send,
        controls.stop,
        controls.reconnect,
        controls.allow_wake,
        controls.cancel_wake,
    ] {
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, fonts.ui as usize as WPARAM, 0);
        }
    }
}

fn configure_multiline_edit(hwnd: HWND, dpi: u32, horizontal_pad: i32, vertical_pad: i32) {
    let (width, height) = client_size(hwnd);
    if width <= 0 || height <= 0 {
        return;
    }
    let top = scaled(vertical_pad, dpi).min((height - 1).max(0));
    let bottom = (height - top).max(top + 1);
    let margin = scaled(horizontal_pad, dpi).max(0) as u32;
    let margins = ((margin & 0xffff) | ((margin & 0xffff) << 16)) as LPARAM;
    unsafe {
        SendMessageW(
            hwnd,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM,
            margins,
        );
        let mut format = RECT {
            left: 0,
            top,
            right: width,
            bottom,
        };
        SendMessageW(hwnd, EM_SETRECTNP, 0, &mut format as *mut RECT as LPARAM);
    }
}

fn configure_history_edit(hwnd: HWND, width: i32, height: i32, dpi: u32) {
    if width <= 0 || height <= 0 {
        return;
    }
    let horizontal = scaled(28, dpi).min((width / 6).max(0));
    let vertical = scaled(16, dpi).min((height / 6).max(0));
    let mut format = RECT {
        left: horizontal,
        top: vertical,
        right: (width - horizontal).max(horizontal + 1),
        bottom: (height - vertical).max(vertical + 1),
    };
    unsafe {
        SendMessageW(hwnd, EM_SETRECTNP, 0, &mut format as *mut RECT as LPARAM);
    }
}

unsafe fn draw_input_placeholder(hdc: HDC, hwnd: HWND) {
    if IME_COMPOSING.load(Ordering::SeqCst) || unsafe { GetWindowTextLengthW(hwnd) } > 0 {
        return;
    }
    let visual = match INPUT_VISUAL.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => None,
    };
    let Some(visual) = visual else {
        return;
    };
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetClientRect(hwnd, &mut client) } == 0
        || client.right <= client.left
        || client.bottom <= client.top
    {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let margins = unsafe { SendMessageW(hwnd, EM_GETMARGINS, 0, 0) } as u32;
    let left = (margins & 0xffff) as i32;
    let right = ((margins >> 16) & 0xffff) as i32;
    let top_pad = scaled(INPUT_VERTICAL_PADDING, dpi);
    let mut text_rect = RECT {
        left: client.left + left + scaled(1, dpi),
        top: client.top + top_pad,
        right: (client.right - right - scaled(2, dpi)).max(client.left + left + scaled(1, dpi) + 1),
        bottom: (client.top + top_pad + scaled(24, dpi)).max(client.top + top_pad + 1),
    };
    let font = unsafe { SendMessageW(hwnd, WM_GETFONT, 0, 0) } as HFONT;
    let old_font = if !font.is_null() {
        unsafe { SelectObject(hdc, font as HGDIOBJ) }
    } else {
        null_mut()
    };
    let old_mode = unsafe { SetBkMode(hdc, TRANSPARENT as i32) };
    let old_color = unsafe { SetTextColor(hdc, visual.color) };
    let mut text = wide(&visual.placeholder);
    unsafe {
        DrawTextW(
            hdc,
            text.as_mut_ptr(),
            text.len().saturating_sub(1) as i32,
            &mut text_rect,
            DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SetTextColor(hdc, old_color);
        SetBkMode(hdc, old_mode);
        if !old_font.is_null() {
            SelectObject(hdc, old_font);
        }
    }
}

unsafe extern "system" fn input_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let original = INPUT_ORIGINAL_PROC.load(Ordering::SeqCst);
    if original == 0 {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let original_proc: RawWindowProc =
        unsafe { std::mem::transmute::<isize, RawWindowProc>(original) };
    match message {
        WM_IME_STARTCOMPOSITION => {
            IME_COMPOSING.store(true, Ordering::SeqCst);
            let result = unsafe { original_proc(hwnd, message, wparam, lparam) };
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, null(), 0);
            }
            result
        }
        WM_IME_ENDCOMPOSITION => {
            let result = unsafe { original_proc(hwnd, message, wparam, lparam) };
            IME_COMPOSING.store(false, Ordering::SeqCst);
            let parent = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetParent(hwnd) };
            if !parent.is_null() {
                unsafe {
                    PostMessageW(parent, MSG_UI_IME_END, 0, 0);
                }
            }
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, null(), 0);
            }
            result
        }
        WM_PAINT => {
            let result = unsafe { original_proc(hwnd, message, wparam, lparam) };
            let dc = unsafe { GetDC(hwnd) };
            if !dc.is_null() {
                unsafe {
                    draw_input_placeholder(dc, hwnd);
                    ReleaseDC(hwnd, dc);
                }
            }
            result
        }
        WM_PRINTCLIENT => {
            let result = unsafe { original_proc(hwnd, message, wparam, lparam) };
            let dc = wparam as HDC;
            if !dc.is_null() {
                unsafe {
                    draw_input_placeholder(dc, hwnd);
                }
            }
            result
        }
        _ => unsafe { original_proc(hwnd, message, wparam, lparam) },
    }
}

fn install_input_subclass(hwnd: HWND) {
    unsafe {
        let original = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, input_proc as usize as isize);
        if original != 0 {
            INPUT_ORIGINAL_PROC.store(original, Ordering::SeqCst);
        }
    }
}

struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    width: i32,
    height: i32,
}

impl BackBuffer {
    fn new() -> Self {
        Self {
            dc: null_mut(),
            bitmap: null_mut(),
            old_bitmap: null_mut(),
            width: 0,
            height: 0,
        }
    }

    fn ensure(&mut self, width: i32, height: i32) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if self.width == width && self.height == height && !self.dc.is_null() {
            return !self.bitmap.is_null();
        }
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(null_mut());
                if self.dc.is_null() {
                    return false;
                }
            }
            if !self.bitmap.is_null() {
                if !self.old_bitmap.is_null() {
                    SelectObject(self.dc, self.old_bitmap);
                }
                DeleteObject(self.bitmap as HGDIOBJ);
                self.bitmap = null_mut();
                self.old_bitmap = null_mut();
            }
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return false;
            }
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            ReleaseDC(null_mut(), screen);
            if bitmap.is_null() {
                return false;
            }
            let old = SelectObject(self.dc, bitmap as HGDIOBJ);
            if old.is_null() || old as isize == -1 {
                DeleteObject(bitmap as HGDIOBJ);
                return false;
            }
            self.bitmap = bitmap;
            self.old_bitmap = old;
            self.width = width;
            self.height = height;
            true
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old_bitmap.is_null() {
                    SelectObject(self.dc, self.old_bitmap);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap as HGDIOBJ);
                }
                DeleteDC(self.dc);
            }
        }
    }
}

fn collect_item_ids(node: &Node, ids: &mut HashSet<String>) {
    match node {
        Node::Text { .. } => {}
        Node::Columns { children, .. } => {
            for child in children {
                collect_item_ids(child, ids);
            }
        }
        Node::Section { entries, .. } => {
            for entry in entries {
                ids.insert(entry.id.clone());
            }
        }
    }
}

fn insert_proposals_in_first_todo(nodes: &mut [Node], proposals: &[Item], inserted: &mut bool) {
    if *inserted {
        return;
    }
    for node in nodes {
        match node {
            Node::Columns { children, .. } => {
                insert_proposals_in_first_todo(children, proposals, inserted);
                if *inserted {
                    return;
                }
            }
            Node::Section { title, entries, .. } if title == "待办" => {
                entries.splice(0..0, proposals.iter().cloned());
                *inserted = true;
                return;
            }
            _ => {}
        }
    }
}

fn merge_presentation(mut view: PresentationView, proposals: Vec<Item>) -> PresentationView {
    let mut present = HashSet::new();
    for node in &view.nodes {
        collect_item_ids(node, &mut present);
    }
    let mut additions = Vec::new();
    for proposal in proposals {
        if present.insert(proposal.id.clone()) {
            additions.push(proposal);
        }
    }
    if view.nodes.is_empty() {
        view.nodes.push(Node::Columns {
            children: vec![
                Node::Section {
                    title: "在做".to_owned(),
                    dense: false,
                    entries: Vec::new(),
                },
                Node::Section {
                    title: "待办".to_owned(),
                    dense: false,
                    entries: additions,
                },
            ],
            weights: vec![58, 42],
        });
        return view;
    }
    if additions.is_empty() {
        return view;
    }
    let mut inserted = false;
    insert_proposals_in_first_todo(&mut view.nodes, &additions, &mut inserted);
    if !inserted {
        view.nodes.push(Node::Section {
            title: "待办".to_owned(),
            dense: false,
            entries: additions,
        });
    }
    view
}

fn collect_workspaces(node: &Node, workspaces: &mut Vec<String>) {
    match node {
        Node::Text { .. } => {}
        Node::Columns { children, .. } => {
            for child in children {
                collect_workspaces(child, workspaces);
            }
        }
        Node::Section { entries, .. } => {
            for entry in entries {
                if !entry.workspace.is_empty() && !workspaces.contains(&entry.workspace) {
                    workspaces.push(entry.workspace.clone());
                }
            }
        }
    }
}

fn view_contains_anchor(node: &Node, anchor: &Anchor) -> bool {
    match node {
        Node::Text { .. } => false,
        Node::Columns { children, .. } => children
            .iter()
            .any(|child| view_contains_anchor(child, anchor)),
        Node::Section { entries, .. } => entries
            .iter()
            .any(|entry| entry.id == anchor.id && entry.workspace == anchor.workspace),
    }
}

fn presentation_contains_anchor(view: &PresentationView, anchor: &Anchor) -> bool {
    view.nodes
        .iter()
        .any(|node| view_contains_anchor(node, anchor))
}

fn compact_status(full: &str) -> String {
    let detail = full
        .split_once("｜状态：")
        .map(|(_, detail)| detail)
        .unwrap_or(full);
    single_line(if detail.trim().is_empty() {
        full
    } else {
        detail
    })
}

fn status_looks_like_error(detail: &str) -> bool {
    [
        "错误",
        "失败",
        "无法",
        "未配置",
        "中断",
        "断开",
        "拒绝",
        "缺失",
        "不可用",
        "异常",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
}

fn last_assistant_body(history: &str) -> Option<String> {
    let history = history.replace("\r\n", "\n");
    let marker = "管理模型（";
    let mut cursor = 0usize;
    let mut last_start = None;
    while let Some(offset) = history[cursor..].find(marker) {
        let absolute = cursor + offset;
        let boundary = absolute == 0 || history[..absolute].ends_with("\n\n");
        if boundary {
            last_start = Some(absolute);
        }
        cursor = absolute + marker.len();
    }
    let start = last_start?;
    let after_header = history[start..].split_once('\n')?.1;
    let boundaries = [
        "\n\n你（",
        "\n\n管理模型（",
        "\n\n系统提醒 · 非用户授权（",
        "\n\n[系统] ",
    ];
    let end = boundaries
        .iter()
        .filter_map(|boundary| after_header.find(*boundary))
        .min()
        .unwrap_or(after_header.len());
    Some(after_header[..end].to_owned())
}

fn two_line_tail(text: &str) -> String {
    let normalized = normalize_to_lf(text);
    let mut lines: Vec<&str> = normalized
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() > 2 {
        lines = lines.split_off(lines.len() - 2);
    }
    lines.join("\n")
}

fn derive_notice(view: &ManagerView) -> String {
    let detail = view
        .status
        .split_once("｜状态：")
        .map(|(_, detail)| detail)
        .unwrap_or(&view.status);
    if status_looks_like_error(detail) {
        return single_line(detail);
    }
    if let Some(body) = last_assistant_body(&view.history) {
        let tail = two_line_tail(&body);
        if !tail.is_empty() {
            return tail;
        }
    }
    String::new()
}

unsafe fn restore_first_visible_line(hwnd: HWND, target: i32) {
    let target = target.max(0);
    for _ in 0..2 {
        let current = unsafe { SendMessageW(hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        if current == target {
            return;
        }
        let difference = target - current;
        unsafe {
            SendMessageW(hwnd, EM_LINESCROLL, 0, difference as LPARAM);
        }
        let after = unsafe { SendMessageW(hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
        if after == target {
            return;
        }
        if after == current {
            unsafe {
                SendMessageW(hwnd, EM_LINESCROLL, 0, (-difference) as LPARAM);
            }
        }
    }
}

unsafe fn is_scrolled_to_bottom(hwnd: HWND) -> bool {
    let mut info = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        ..Default::default()
    };
    if unsafe { GetScrollInfo(hwnd, SB_VERT, &mut info) } == 0 || info.nPage == 0 {
        return true;
    }
    i64::from(info.nPos) + i64::from(info.nPage) >= i64::from(info.nMax)
}

unsafe fn update_readonly_text(hwnd: HWND, previous: &mut String, desired: String) {
    if desired == *previous {
        return;
    }
    let old_length = previous.encode_utf16().count();
    let new_length = desired.encode_utf16().count();
    let can_append = !previous.is_empty() && desired.starts_with(previous.as_str());
    let was_empty = previous.is_empty();
    let first_visible = unsafe { SendMessageW(hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
    let mut selection_start = 0u32;
    let mut selection_end = 0u32;
    unsafe {
        SendMessageW(
            hwnd,
            EM_GETSEL,
            (&mut selection_start as *mut u32) as WPARAM,
            (&mut selection_end as *mut u32) as LPARAM,
        );
    }
    let follow_tail =
        was_empty || (unsafe { is_scrolled_to_bottom(hwnd) } && selection_start == selection_end);
    unsafe {
        SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
    }
    if can_append {
        let suffix = &desired[previous.len()..];
        let suffix = wide(suffix);
        unsafe {
            SendMessageW(hwnd, EM_SETREADONLY, 0, 0);
            SendMessageW(hwnd, EM_SETSEL, old_length as WPARAM, old_length as LPARAM);
            SendMessageW(hwnd, EM_REPLACESEL, 0, suffix.as_ptr() as LPARAM);
            SendMessageW(hwnd, EM_SETREADONLY, 1, 0);
        }
    } else {
        let desired_wide = wide(&desired);
        unsafe {
            SetWindowTextW(hwnd, desired_wide.as_ptr());
        }
    }
    if follow_tail {
        unsafe {
            SendMessageW(hwnd, EM_SETSEL, new_length as WPARAM, new_length as LPARAM);
            SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
        }
    } else {
        let start = selection_start.min(new_length as u32);
        let end = selection_end.min(new_length as u32);
        unsafe {
            SendMessageW(hwnd, EM_SETSEL, start as WPARAM, end as LPARAM);
            restore_first_visible_line(hwnd, first_visible);
        }
    }
    unsafe {
        SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
    }
    *previous = desired;
}

fn action_is_scrollable(action: &Action) -> bool {
    matches!(
        action,
        Action::Scope(_) | Action::Quote { .. } | Action::External { .. }
    )
}

fn hit_index_in(
    hits: &[(RECT, Action)],
    body: RECT,
    x: i32,
    y: i32,
    enabled: impl Fn(&Action) -> bool,
) -> Option<usize> {
    for (index, (rect, action)) in hits.iter().enumerate().rev() {
        if !enabled(action) {
            continue;
        }
        let clickable = if action_is_scrollable(action) {
            let Some(clipped) = intersect_rect(*rect, body) else {
                continue;
            };
            clipped
        } else {
            *rect
        };
        if rect_contains(clickable, x, y) {
            return Some(index);
        }
    }
    None
}

struct ScopeMenu {
    hwnd: HWND,
    workspaces: Vec<String>,
}

struct State {
    app: RefCell<App>,
}

struct App {
    manager: Manager,
    hwnd: HWND,
    controls: Controls,
    fonts: Fonts,
    dpi: u32,
    dark: bool,
    paper_brush: HBRUSH,
    faint_brush: HBRUSH,
    last_status: String,
    status_base: String,
    last_history: String,
    last_notices: String,
    last_wake: String,
    raw_presentation: PresentationView,
    proposals: Vec<Item>,
    view: PresentationView,
    composer: Composer,
    status_line: String,
    manager_notice: String,
    notice_override: Option<String>,
    wake_line: String,
    busy: bool,
    ready: bool,
    disconnected: bool,
    can_allow: bool,
    can_cancel: bool,
    history_open: bool,
    scroll: i32,
    max_scroll: i32,
    wheel_accum: i32,
    hover_index: Option<usize>,
    keyboard_index: Option<usize>,
    keyboard_action: Option<Action>,
    mouse_pos: Option<(i32, i32)>,
    pressed_action: Option<Action>,
    input_focused: bool,
    body_rect: RECT,
    hits: Vec<(RECT, Action)>,
    hit_windows: Vec<HWND>,
    hit_snapshots: Vec<(RECT, Action)>,
    input_rect: Option<RECT>,
    history_rect: Option<RECT>,
    input_shown: bool,
    history_shown: bool,
    input_format_dpi: u32,
    input_format_size: (i32, i32),
    history_format_key: (u32, i32, i32),
    scope_menu: Option<ScopeMenu>,
    backbuffer: BackBuffer,
    placeholder_visual: String,
    placeholder_color: COLORREF,
}

impl App {
    fn new(
        manager: Manager,
        hwnd: HWND,
        controls: Controls,
        fonts: Fonts,
        dpi: u32,
        dark: bool,
    ) -> Self {
        let paper_brush = unsafe { CreateSolidBrush(paper_color(dark)) };
        let faint_brush = unsafe { CreateSolidBrush(faint_color(dark)) };
        let mut app = Self {
            manager,
            hwnd,
            controls,
            fonts,
            dpi: dpi.max(96),
            dark,
            paper_brush,
            faint_brush,
            last_status: String::new(),
            status_base: String::new(),
            last_history: String::new(),
            last_notices: String::new(),
            last_wake: String::new(),
            raw_presentation: PresentationView::default(),
            proposals: Vec::new(),
            view: PresentationView::default(),
            composer: Composer::new(),
            status_line: String::new(),
            manager_notice: String::new(),
            notice_override: None,
            wake_line: String::new(),
            busy: false,
            ready: false,
            disconnected: false,
            can_allow: false,
            can_cancel: false,
            history_open: false,
            scroll: 0,
            max_scroll: 0,
            wheel_accum: 0,
            hover_index: None,
            keyboard_index: None,
            keyboard_action: None,
            mouse_pos: None,
            pressed_action: None,
            input_focused: false,
            body_rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            hits: Vec::new(),
            hit_windows: Vec::new(),
            hit_snapshots: Vec::new(),
            input_rect: None,
            history_rect: None,
            input_shown: false,
            history_shown: false,
            input_format_dpi: 0,
            input_format_size: (0, 0),
            history_format_key: (0, 0, 0),
            scope_menu: None,
            backbuffer: BackBuffer::new(),
            placeholder_visual: String::new(),
            placeholder_color: 0,
        };
        let manager_view = app.manager.view();
        app.apply_manager_view(manager_view);
        app.raw_presentation = app.manager.presentation().clone();
        app.proposals = app.manager.proposals();
        app.rebuild_presentation();
        app.update_input_visual();
        app
    }

    fn refresh_status_control(&mut self) {
        let mut desired = self.status_base.clone();
        if let Some(notice) = self.notice_override.as_deref() {
            let notice = normalize_to_crlf(notice);
            if !notice.trim().is_empty() {
                desired.push_str("\r\n");
                desired.push_str(&notice);
            }
        }
        unsafe {
            update_readonly_text(self.controls.status, &mut self.last_status, desired);
        }
    }

    fn clear_notice_override(&mut self) {
        if self.notice_override.take().is_some() {
            self.refresh_status_control();
        }
    }

    fn apply_manager_view(&mut self, view: ManagerView) {
        self.busy = view.busy;
        self.ready = view.ready;
        self.disconnected = view.disconnected;
        self.can_allow = view.can_allow;
        self.can_cancel = view.can_cancel;
        self.status_line = compact_status(&view.status);
        self.manager_notice = derive_notice(&view);
        self.wake_line = if view.wake.starts_with("未预约唤醒") {
            String::new()
        } else {
            view.wake.clone()
        };
        self.status_base = normalize_to_crlf(&view.status);
        self.refresh_status_control();
        unsafe {
            update_readonly_text(
                self.controls.history,
                &mut self.last_history,
                normalize_to_crlf(&view.history),
            );
            update_readonly_text(
                self.controls.notices,
                &mut self.last_notices,
                normalize_to_crlf(&view.notices),
            );
            update_readonly_text(
                self.controls.wake,
                &mut self.last_wake,
                normalize_to_crlf(&view.wake),
            );
            set_text_if_changed(self.controls.send, if view.busy { "纠正" } else { "发送" });
            set_enabled_if_changed(self.controls.send, view.ready);
            set_enabled_if_changed(self.controls.stop, view.busy);
            set_enabled_if_changed(self.controls.reconnect, view.disconnected);
            set_enabled_if_changed(self.controls.allow_wake, view.can_allow);
            set_enabled_if_changed(self.controls.cancel_wake, view.can_cancel);
        }
    }

    fn rebuild_presentation(&mut self) {
        self.view = merge_presentation(self.raw_presentation.clone(), self.proposals.clone());
    }

    fn sync_manager(&mut self, force: bool) -> bool {
        let tick_changed = if force { false } else { self.manager.tick() };
        let presentation_changed = self.manager.presentation() != &self.raw_presentation;
        let proposals = self.manager.proposals();
        let proposals_changed = proposals != self.proposals;
        let view_changed = if force { true } else { tick_changed };
        if !view_changed && !presentation_changed && !proposals_changed {
            return false;
        }
        if view_changed {
            let manager_view = self.manager.view();
            self.apply_manager_view(manager_view);
        }
        if presentation_changed {
            self.raw_presentation = self.manager.presentation().clone();
        }
        if proposals_changed {
            self.proposals = proposals;
        }
        if presentation_changed || proposals_changed || force {
            self.rebuild_presentation();
            self.update_input_visual();
        }
        self.clear_notice_override();
        if self.scope_menu.is_some() {
            self.close_scope_menu(false);
        }
        self.request_rebuild();
        true
    }

    fn update_input_visual(&mut self) {
        let placeholder = if self.view.placeholder.trim().is_empty() {
            DEFAULT_PLACEHOLDER.to_owned()
        } else {
            self.view.placeholder.clone()
        };
        let color = quiet_color(self.dark);
        if placeholder == self.placeholder_visual && color == self.placeholder_color {
            return;
        }
        self.placeholder_visual = placeholder.clone();
        self.placeholder_color = color;
        if let Ok(mut guard) = INPUT_VISUAL.lock() {
            *guard = Some(InputVisual { placeholder, color });
        }
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.controls.input, null(), 0);
        }
    }

    fn request_rebuild(&mut self) {
        if IME_COMPOSING.load(Ordering::SeqCst) {
            return;
        }
        self.rebuild_ui();
    }

    fn rebuild_ui(&mut self) {
        if IME_COMPOSING.load(Ordering::SeqCst) {
            return;
        }
        let (width, height) = client_size(self.hwnd);
        if width <= 0 || height <= 0 || !self.backbuffer.ensure(width, height) {
            return;
        }

        for _ in 0..6 {
            let quote_text = match self.composer.quote() {
                Some(anchor) if !presentation_contains_anchor(&self.view, anchor) => format!(
                    "{}（原引用已不在当前视图）",
                    display_label(&anchor.label, &anchor.id)
                ),
                Some(anchor) => anchor.label.clone(),
                None => String::new(),
            };
            let notice = self
                .notice_override
                .as_deref()
                .unwrap_or(&self.manager_notice);
            let dc = self.backbuffer.dc;
            let layout = {
                let scene = Scene {
                    view: &self.view,
                    status: &self.status_line,
                    notice,
                    history: self.history_open,
                    busy: self.busy,
                    reconnect: self.disconnected,
                    wake: &self.wake_line,
                    can_allow: self.can_allow,
                    can_send: self.ready,
                    scope: self.composer.scope(),
                    quote: &quote_text,
                    focused: unsafe { GetFocus() == self.controls.input },
                    dark: self.dark,
                    dpi: self.dpi,
                    scroll: self.scroll,
                    hover: self.hover_index,
                    keyboard: self.keyboard_index,
                };
                surface::paint(dc, width, height, &scene)
            };

            let mut restart = false;
            let clamped = self.scroll.clamp(0, layout.max_scroll.max(0));
            if clamped != self.scroll {
                self.scroll = clamped;
                restart = true;
            }
            let new_hover = self.mouse_pos.and_then(|(x, y)| {
                hit_index_in(&layout.hits, layout.body, x, y, |action| {
                    self.action_enabled(action)
                })
            });
            if new_hover != self.hover_index {
                self.hover_index = new_hover;
                restart = true;
            }
            if let Some(action) = self.keyboard_action.clone() {
                let new_keyboard = match self.keyboard_index {
                    Some(index)
                        if layout
                            .hits
                            .get(index)
                            .is_some_and(|(_, candidate)| candidate == &action) =>
                    {
                        Some(index)
                    }
                    _ => layout
                        .hits
                        .iter()
                        .position(|(_, candidate)| candidate == &action),
                };
                if new_keyboard != self.keyboard_index {
                    self.keyboard_index = new_keyboard;
                    if new_keyboard.is_none() {
                        self.keyboard_action = None;
                    }
                    restart = true;
                }
            } else if self.keyboard_index.is_some() {
                self.keyboard_index = None;
                restart = true;
            }
            if restart {
                continue;
            }
            self.max_scroll = layout.max_scroll.max(0);
            self.body_rect = layout.body;
            self.hits = layout.hits.clone();
            self.apply_native_layout(&layout);
            self.update_hit_windows(&layout.hits);
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, null(), 0);
            }
            return;
        }
    }

    fn apply_native_layout(&mut self, layout: &Layout) {
        if !rect_is_empty(layout.input) {
            let input_changed = self
                .input_rect
                .is_none_or(|previous| !rect_eq(previous, layout.input));
            if input_changed {
                unsafe {
                    MoveWindow(
                        self.controls.input,
                        layout.input.left,
                        layout.input.top,
                        (layout.input.right - layout.input.left).max(1),
                        (layout.input.bottom - layout.input.top).max(1),
                        0,
                    );
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(
                        self.controls.input,
                        null(),
                        0,
                    );
                }
                self.input_rect = Some(layout.input);
            }
            if !self.input_shown {
                unsafe {
                    ShowWindow(self.controls.input, SW_SHOWNA);
                }
                self.input_shown = true;
            }
            let input_size = (
                (layout.input.right - layout.input.left).max(1),
                (layout.input.bottom - layout.input.top).max(1),
            );
            if self.input_format_dpi != self.dpi || self.input_format_size != input_size {
                configure_multiline_edit(self.controls.input, self.dpi, 1, INPUT_VERTICAL_PADDING);
                self.input_format_dpi = self.dpi;
                self.input_format_size = input_size;
                unsafe {
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(
                        self.controls.input,
                        null(),
                        0,
                    );
                }
            }
        }

        if self.history_open && !rect_is_empty(layout.history) {
            let history_changed = self
                .history_rect
                .is_none_or(|previous| !rect_eq(previous, layout.history));
            if history_changed {
                unsafe {
                    MoveWindow(
                        self.controls.history,
                        layout.history.left,
                        layout.history.top,
                        (layout.history.right - layout.history.left).max(1),
                        (layout.history.bottom - layout.history.top).max(1),
                        0,
                    );
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(
                        self.controls.history,
                        null(),
                        0,
                    );
                }
                self.history_rect = Some(layout.history);
            }
            let history_size = (
                (layout.history.right - layout.history.left).max(1),
                (layout.history.bottom - layout.history.top).max(1),
            );
            let key = (self.dpi, history_size.0, history_size.1);
            if self.history_format_key != key {
                configure_history_edit(
                    self.controls.history,
                    history_size.0,
                    history_size.1,
                    self.dpi,
                );
                self.history_format_key = key;
            }
            if !self.history_shown {
                unsafe {
                    ShowWindow(self.controls.history, SW_SHOWNA);
                }
                self.history_shown = true;
            }
        } else if self.history_shown {
            unsafe {
                ShowWindow(self.controls.history, SW_HIDE);
            }
            self.history_shown = false;
        }
    }

    fn update_hit_windows(&mut self, hits: &[(RECT, Action)]) {
        for (index, (rect, action)) in hits.iter().enumerate() {
            let normalized = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.right.max(rect.left + 1),
                bottom: rect.bottom.max(rect.top + 1),
            };
            let debug = format!("{action:?}");
            let existing = self
                .hit_windows
                .get(index)
                .copied()
                .filter(|hwnd| !hwnd.is_null() && unsafe { IsWindow(*hwnd) } != 0);
            if let Some(hwnd) = existing {
                let needs_update = match self.hit_snapshots.get(index) {
                    Some((previous_rect, previous_action)) => {
                        !rect_eq(*previous_rect, normalized) || previous_action != action
                    }
                    None => true,
                };
                if needs_update {
                    unsafe {
                        set_text_if_changed(hwnd, &debug);
                        MoveWindow(
                            hwnd,
                            normalized.left,
                            normalized.top,
                            normalized.right - normalized.left,
                            normalized.bottom - normalized.top,
                            0,
                        );
                    }
                }
            } else {
                let class_name = wide("STATIC");
                let text = wide(&debug);
                let instance = unsafe { GetModuleHandleW(null()) };
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        text.as_ptr(),
                        WS_CHILD,
                        normalized.left,
                        normalized.top,
                        normalized.right - normalized.left,
                        normalized.bottom - normalized.top,
                        self.hwnd,
                        (HIT_ID_BASE + index) as *mut c_void,
                        instance,
                        null(),
                    )
                };
                if index < self.hit_windows.len() {
                    self.hit_windows[index] = hwnd;
                } else {
                    self.hit_windows.push(hwnd);
                }
            }
            let snapshot = (normalized, action.clone());
            if index < self.hit_snapshots.len() {
                self.hit_snapshots[index] = snapshot;
            } else {
                self.hit_snapshots.push(snapshot);
            }
        }
        while self.hit_windows.len() > hits.len() {
            if let Some(hwnd) = self.hit_windows.pop()
                && !hwnd.is_null()
                && unsafe { IsWindow(hwnd) } != 0
            {
                unsafe {
                    DestroyWindow(hwnd);
                }
            }
            self.hit_snapshots.pop();
        }
    }

    fn action_enabled(&self, action: &Action) -> bool {
        match action {
            Action::Scope(_)
            | Action::PickScope
            | Action::Quote { .. }
            | Action::External { .. }
            | Action::History
            | Action::Minimize
            | Action::Maximize
            | Action::Close => true,
            Action::ClearQuote => self.composer.quote().is_some(),
            Action::Send => self.ready,
            Action::Stop => self.busy,
            Action::Reconnect => self.disconnected,
            Action::Allow => self.can_allow,
            Action::Cancel => self.can_cancel,
        }
    }

    fn hit_index_at(&self, x: i32, y: i32) -> Option<usize> {
        hit_index_in(&self.hits, self.body_rect, x, y, |action| {
            self.action_enabled(action)
        })
    }

    fn edit_draft(&self) -> Draft {
        let text = unsafe { window_text(self.controls.input) };
        let mut selection_start = 0u32;
        let mut selection_end = 0u32;
        unsafe {
            SendMessageW(
                self.controls.input,
                EM_GETSEL,
                (&mut selection_start as *mut u32) as WPARAM,
                (&mut selection_end as *mut u32) as LPARAM,
            );
        }
        Draft {
            text,
            selection_start: selection_start as usize,
            selection_end: selection_end as usize,
        }
    }

    fn sync_edit_to_composer(&mut self) {
        let draft = self.edit_draft();
        self.composer.remember(draft);
    }

    fn apply_edit_draft(&self, draft: Draft) {
        unsafe {
            set_window_text(self.controls.input, &draft.text);
            let length = draft.text.encode_utf16().count();
            let start = draft.selection_start.min(length);
            let end = draft.selection_end.min(length);
            SendMessageW(
                self.controls.input,
                EM_SETSEL,
                start as WPARAM,
                end as LPARAM,
            );
        }
    }

    fn focus_input(&mut self) {
        self.keyboard_index = None;
        self.keyboard_action = None;
        self.close_scope_menu(false);
        unsafe {
            SetFocus(self.controls.input);
        }
        self.input_focused = true;
    }

    fn switch_scope(&mut self, scope: String) {
        let current = self.edit_draft();
        let restored = self.composer.switch_scope(scope, current);
        self.apply_edit_draft(restored);
        self.clear_notice_override();
        self.focus_input();
        self.request_rebuild();
    }

    fn select_quote(&mut self, anchor: Anchor) {
        let current = self.edit_draft();
        let restored = self.composer.select_quote(anchor, current);
        self.apply_edit_draft(restored);
        self.clear_notice_override();
        self.focus_input();
        self.request_rebuild();
    }

    fn clear_quote(&mut self) {
        if self.composer.quote().is_none() {
            self.focus_input();
            self.request_rebuild();
            return;
        }
        let current = self.edit_draft();
        let restored = self.composer.clear_quote(current);
        self.apply_edit_draft(restored);
        self.clear_notice_override();
        self.focus_input();
        self.request_rebuild();
    }

    fn submit(&mut self) {
        if !self.ready || IME_COMPOSING.load(Ordering::SeqCst) {
            return;
        }
        let raw = unsafe { window_text(self.controls.input) };
        if raw.trim().is_empty() {
            self.focus_input();
            return;
        }
        let draft = self.edit_draft();
        self.composer.remember(draft);
        let body = normalize_to_lf(&raw);
        let message = self.composer.outgoing_message(&body);
        if self.manager.submit(&message) {
            self.composer.clear_current_after_send();
            unsafe {
                set_window_text(self.controls.input, "");
            }
            self.clear_notice_override();
        }
        self.sync_manager(true);
        self.focus_input();
        self.request_rebuild();
    }

    fn stop(&mut self) {
        if !self.busy {
            return;
        }
        self.manager.stop();
        self.clear_notice_override();
        self.sync_manager(true);
    }

    fn reconnect(&mut self) {
        if !self.disconnected {
            return;
        }
        self.manager.reconnect();
        self.clear_notice_override();
        self.sync_manager(true);
    }

    fn allow_wake(&mut self) {
        if !self.can_allow {
            return;
        }
        self.manager.allow_wake();
        self.clear_notice_override();
        self.sync_manager(true);
    }

    fn cancel_wake(&mut self) {
        if !self.can_cancel {
            return;
        }
        self.manager.cancel_wake();
        self.clear_notice_override();
        self.sync_manager(true);
    }

    fn toggle_history(&mut self) {
        self.history_open = !self.history_open;
        self.pressed_action = None;
        self.keyboard_index = None;
        self.keyboard_action = None;
        self.request_rebuild();
        unsafe {
            if self.history_open {
                SetFocus(self.controls.history);
            } else {
                SetFocus(self.controls.input);
            }
            self.input_focused = GetFocus() == self.controls.input;
        }
        self.request_rebuild();
    }

    fn external_session(&mut self, workspace: String, item: String, id: String, label: String) {
        match launch_external_session(&workspace, &item, &id) {
            Ok(()) => {
                self.clear_notice_override();
            }
            Err(error) => {
                let detail = if error.trim().is_empty() {
                    "原会话不可用".to_owned()
                } else {
                    error
                };
                self.notice_override = Some(format!("{} · {detail}", display_label(&label, &id)));
                self.refresh_status_control();
            }
        }
        self.request_rebuild();
    }

    fn execute_action(&mut self, action: Action) {
        if !self.action_enabled(&action) {
            return;
        }
        match action {
            Action::Scope(workspace) => self.switch_scope(workspace),
            Action::PickScope => self.open_scope_menu(),
            Action::Quote {
                workspace,
                id,
                label,
            } => self.select_quote(Anchor {
                workspace,
                id,
                label,
            }),
            Action::ClearQuote => self.clear_quote(),
            Action::External {
                workspace,
                item,
                id,
                label,
            } => self.external_session(workspace, item, id, label),
            Action::History => self.toggle_history(),
            Action::Send => self.submit(),
            Action::Stop => self.stop(),
            Action::Reconnect => self.reconnect(),
            Action::Allow => self.allow_wake(),
            Action::Cancel => self.cancel_wake(),
            Action::Minimize => unsafe {
                ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Action::Maximize => unsafe {
                if IsZoomed(self.hwnd) != 0 {
                    ShowWindow(self.hwnd, SW_RESTORE);
                } else {
                    ShowWindow(self.hwnd, SW_MAXIMIZE);
                }
            },
            Action::Close => unsafe {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            },
        }
    }

    fn open_scope_menu(&mut self) {
        self.close_scope_menu(false);
        let mut workspaces = Vec::new();
        for node in &self.view.nodes {
            collect_workspaces(node, &mut workspaces);
        }
        let current = self.composer.scope().to_owned();
        if !current.is_empty() && !workspaces.contains(&current) {
            workspaces.push(current.clone());
        }
        let anchor_rect = self
            .hits
            .iter()
            .find(|(_, action)| matches!(action, Action::PickScope))
            .map(|(rect, _)| *rect)
            .unwrap_or(RECT {
                left: scaled(27, self.dpi),
                top: scaled(80, self.dpi),
                right: scaled(180, self.dpi),
                bottom: scaled(112, self.dpi),
            });
        let (client_width, client_height) = client_size(self.hwnd);
        let item_height = scaled(28, self.dpi);
        let count = workspaces.len() + 1;
        let width = (anchor_rect.right - anchor_rect.left).max(scaled(180, self.dpi));
        let height = (count as i32 * item_height + scaled(8, self.dpi))
            .min((client_height - scaled(16, self.dpi)).max(item_height));
        let mut x = anchor_rect.left.min((client_width - width).max(0));
        let below = anchor_rect.bottom + scaled(4, self.dpi);
        let y = if below + height <= client_height - scaled(8, self.dpi) {
            below
        } else {
            (anchor_rect.top - scaled(4, self.dpi) - height).max(scaled(8, self.dpi))
        };
        if x < 0 {
            x = 0;
        }
        let class_name = wide("LISTBOX");
        let instance = unsafe { GetModuleHandleW(null()) };
        let style = WS_CHILD
            | WS_VISIBLE
            | WS_BORDER
            | WS_VSCROLL
            | WS_TABSTOP
            | LBS_NOINTEGRALHEIGHT as u32;
        let menu_hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                null(),
                style,
                x,
                y,
                width.max(1),
                height.max(1),
                self.hwnd,
                ID_SCOPE_MENU as *mut c_void,
                instance,
                null(),
            )
        };
        if menu_hwnd.is_null() {
            return;
        }
        unsafe {
            SendMessageW(menu_hwnd, WM_SETFONT, self.fonts.ui as usize as WPARAM, 0);
            SendMessageW(menu_hwnd, LB_SETITEMHEIGHT, 0, item_height as LPARAM);
            let global = wide("全局");
            SendMessageW(menu_hwnd, LB_ADDSTRING, 0, global.as_ptr() as LPARAM);
            for workspace in &workspaces {
                let text = wide(workspace);
                SendMessageW(menu_hwnd, LB_ADDSTRING, 0, text.as_ptr() as LPARAM);
            }
            let selection = if current.is_empty() {
                0
            } else {
                workspaces
                    .iter()
                    .position(|workspace| workspace == &current)
                    .map(|index| index + 1)
                    .unwrap_or(0)
            };
            SendMessageW(menu_hwnd, LB_SETCURSEL, selection, 0);
            SetFocus(menu_hwnd);
        }
        self.scope_menu = Some(ScopeMenu {
            hwnd: menu_hwnd,
            workspaces,
        });
    }

    fn close_scope_menu(&mut self, refocus: bool) {
        if let Some(menu) = self.scope_menu.take()
            && !menu.hwnd.is_null()
            && unsafe { IsWindow(menu.hwnd) } != 0
        {
            unsafe {
                DestroyWindow(menu.hwnd);
            }
        }
        if refocus {
            self.focus_input();
        }
    }

    fn choose_scope_index(&mut self, index: usize) {
        let workspace = if index == 0 {
            Some(String::new())
        } else {
            self.scope_menu
                .as_ref()
                .and_then(|menu| menu.workspaces.get(index - 1).cloned())
        };
        self.close_scope_menu(false);
        if let Some(workspace) = workspace {
            self.switch_scope(workspace);
        }
        self.focus_input();
        self.request_rebuild();
    }

    fn on_tick(&mut self) {
        self.sync_manager(false);
    }

    fn handle_command(&mut self, control_id: usize) {
        match control_id {
            ID_SEND => self.submit(),
            ID_STOP => self.stop(),
            ID_RECONNECT => self.reconnect(),
            ID_ALLOW_WAKE => self.allow_wake(),
            ID_CANCEL_WAKE => self.cancel_wake(),
            _ => {}
        }
    }

    fn handle_mouse_move(&mut self, x: i32, y: i32) {
        self.mouse_pos = Some((x, y));
        let new_hover = self.hit_index_at(x, y);
        if new_hover != self.hover_index {
            self.hover_index = new_hover;
            self.request_rebuild();
        }
    }

    fn handle_mouse_leave(&mut self) {
        self.mouse_pos = None;
        if self.hover_index.take().is_some() {
            self.request_rebuild();
        }
    }

    fn handle_mouse_down(&mut self, x: i32, y: i32) {
        if self.scope_menu.is_some() {
            self.close_scope_menu(false);
        }
        self.mouse_pos = Some((x, y));
        let hit = self.hit_index_at(x, y);
        self.hover_index = hit;
        self.pressed_action = hit.map(|index| self.hits[index].1.clone());
        self.keyboard_index = None;
        self.keyboard_action = None;
        unsafe {
            SetFocus(self.hwnd);
        }
        self.input_focused = unsafe { GetFocus() == self.controls.input };
        self.request_rebuild();
    }

    fn handle_mouse_up(&mut self, x: i32, y: i32) {
        self.mouse_pos = Some((x, y));
        let pressed = self.pressed_action.take();
        let hit = self.hit_index_at(x, y);
        self.hover_index = hit;
        if let (Some(pressed), Some(index)) = (pressed, hit) {
            let action = self.hits[index].1.clone();
            if action == pressed && self.action_enabled(&action) {
                self.execute_action(action);
                return;
            }
        }
        self.request_rebuild();
    }

    fn handle_wheel(&mut self, delta: i32) {
        self.wheel_accum = self.wheel_accum.saturating_add(delta);
        let step = scaled(72, self.dpi).max(24);
        let mut movement = 0i32;
        let wheel = WHEEL_DELTA as i32;
        while self.wheel_accum >= wheel {
            self.wheel_accum -= wheel;
            movement -= step;
        }
        while self.wheel_accum <= -wheel {
            self.wheel_accum += wheel;
            movement += step;
        }
        if movement == 0 {
            return;
        }
        let target = (self.scroll + movement).clamp(0, self.max_scroll.max(0));
        if target != self.scroll {
            self.scroll = target;
            self.request_rebuild();
        }
    }

    fn handle_focus_change(&mut self) {
        let focus = unsafe { GetFocus() };
        let focused_input = focus == self.controls.input;
        let focused_child = focused_input || focus == self.controls.history;
        let mut changed = focused_input != self.input_focused;
        self.input_focused = focused_input;
        if focused_child {
            if self.scope_menu.is_some() {
                self.close_scope_menu(false);
                changed = true;
            }
            if self.keyboard_action.take().is_some() || self.keyboard_index.take().is_some() {
                changed = true;
            }
        }
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.controls.input, null(), 0);
        }
        if changed {
            self.request_rebuild();
        }
    }

    fn handle_ime_end(&mut self) {
        IME_COMPOSING.store(false, Ordering::SeqCst);
        unsafe {
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.controls.input, null(), 0);
        }
        self.rebuild_ui();
    }

    fn reveal_action(&mut self, action: &Action) {
        let Some((rect, _)) = self
            .keyboard_index
            .and_then(|index| self.hits.get(index))
            .filter(|entry| &entry.1 == action)
            .cloned()
            .or_else(|| self.hits.iter().find(|entry| &entry.1 == action).cloned())
        else {
            return;
        };
        if !action_is_scrollable(action) || rect_is_empty(self.body_rect) {
            return;
        }
        let body = self.body_rect;
        let margin = scaled(6, self.dpi);
        let mut target = self.scroll;
        if rect.top < body.top + margin {
            target -= body.top + margin - rect.top;
        } else if rect.bottom > body.bottom - margin {
            target += rect.bottom - (body.bottom - margin);
        }
        let target = target.clamp(0, self.max_scroll.max(0));
        if target != self.scroll {
            self.scroll = target;
        }
    }

    fn cycle_keyboard(&mut self, backward: bool) {
        let count = self.hits.len();
        if count == 0 {
            return;
        }
        let mut candidate = match (self.keyboard_index, backward) {
            (None, false) => 0,
            (None, true) => count - 1,
            (Some(index), false) => (index + 1) % count,
            (Some(index), true) => (index + count - 1) % count,
        };
        let mut found = None;
        for _ in 0..count {
            if self.action_enabled(&self.hits[candidate].1) {
                found = Some(candidate);
                break;
            }
            candidate = if backward {
                (candidate + count - 1) % count
            } else {
                (candidate + 1) % count
            };
        }
        let Some(index) = found else {
            return;
        };
        let action = self.hits[index].1.clone();
        self.keyboard_index = Some(index);
        self.keyboard_action = Some(action.clone());
        unsafe {
            SetFocus(self.hwnd);
        }
        self.input_focused = unsafe { GetFocus() == self.controls.input };
        for _ in 0..2 {
            self.reveal_action(&action);
            self.rebuild_ui();
        }
    }

    fn activate_keyboard(&mut self) {
        let Some(action) = self.keyboard_action.clone() else {
            return;
        };
        self.execute_action(action);
    }

    fn escape(&mut self) {
        if self.scope_menu.is_some() {
            self.close_scope_menu(true);
            self.request_rebuild();
            return;
        }
        if self.history_open {
            self.history_open = false;
            self.focus_input();
            self.request_rebuild();
            return;
        }
        if self.composer.quote().is_some() {
            let current = self.edit_draft();
            let restored = self.composer.clear_quote(current);
            self.apply_edit_draft(restored);
            self.clear_notice_override();
        }
        self.focus_input();
        self.request_rebuild();
    }

    fn handle_keyboard_message(&mut self, message: &MSG) -> bool {
        if message.message != WM_KEYDOWN && message.message != WM_SYSKEYDOWN {
            return false;
        }
        let target = message.hwnd;
        if target != self.hwnd && target != self.controls.input && target != self.controls.history {
            return false;
        }
        let key = message.wParam;
        let composing = IME_COMPOSING.load(Ordering::SeqCst);
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        if target == self.controls.input && key == VK_RETURN as usize && ctrl {
            if !composing {
                self.submit();
            }
            return true;
        }
        if key == VK_TAB as usize {
            if composing {
                return false;
            }
            self.cycle_keyboard(shift);
            return true;
        }
        if composing {
            return false;
        }
        if self.keyboard_action.is_some() {
            if key == VK_RETURN as usize || key == VK_SPACE as usize {
                self.activate_keyboard();
                return true;
            }
            if key == VK_ESCAPE as usize {
                self.escape();
                return true;
            }
            return false;
        }
        if key == VK_ESCAPE as usize && (self.history_open || self.composer.quote().is_some()) {
            self.escape();
            return true;
        }
        false
    }

    fn handle_scope_menu_message(&mut self, message: &MSG) -> bool {
        let Some(menu) = self.scope_menu.as_ref() else {
            return false;
        };
        let menu_hwnd = menu.hwnd;
        if message.hwnd != menu_hwnd {
            return false;
        }
        match message.message {
            WM_LBUTTONUP => {
                let packed =
                    unsafe { SendMessageW(menu_hwnd, LB_ITEMFROMPOINT, 0, message.lParam) } as u32;
                let outside = ((packed >> 16) & 0xffff) != 0;
                let index = (packed & 0xffff) as usize;
                if !outside {
                    self.choose_scope_index(index);
                } else {
                    self.close_scope_menu(true);
                    self.request_rebuild();
                }
                true
            }
            WM_KEYDOWN => {
                let key = message.wParam;
                if key == VK_ESCAPE as usize {
                    self.close_scope_menu(true);
                    self.request_rebuild();
                    true
                } else if key == VK_RETURN as usize || key == VK_SPACE as usize {
                    let current = unsafe { SendMessageW(menu_hwnd, LB_GETCURSEL, 0, 0) } as isize;
                    if current >= 0 {
                        self.choose_scope_index(current as usize);
                    } else {
                        self.close_scope_menu(true);
                        self.request_rebuild();
                    }
                    true
                } else if key == VK_TAB as usize {
                    self.close_scope_menu(true);
                    self.request_rebuild();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn handle_dpi_change(&mut self) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        if dpi == self.dpi {
            self.rebuild_ui();
            return;
        }
        match Fonts::new(dpi) {
            Ok(new_fonts) => {
                let old_fonts = std::mem::replace(&mut self.fonts, new_fonts);
                self.dpi = dpi;
                apply_fonts(&self.controls, &self.fonts);
                drop(old_fonts);
                self.input_format_dpi = 0;
                self.history_format_key = (0, 0, 0);
                unsafe {
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(
                        self.controls.input,
                        null(),
                        0,
                    );
                    windows_sys::Win32::Graphics::Gdi::InvalidateRect(
                        self.controls.history,
                        null(),
                        0,
                    );
                }
                self.rebuild_ui();
            }
            Err(error) => {
                self.show_error("DPI 更新失败", &error);
                self.rebuild_ui();
            }
        }
    }

    fn handle_theme_change(&mut self) {
        let dark = resolve_dark_theme();
        if dark == self.dark {
            return;
        }
        let new_paper = unsafe { CreateSolidBrush(paper_color(dark)) };
        let new_faint = unsafe { CreateSolidBrush(faint_color(dark)) };
        if new_paper.is_null() || new_faint.is_null() {
            unsafe {
                if !new_paper.is_null() {
                    DeleteObject(new_paper as HGDIOBJ);
                }
                if !new_faint.is_null() {
                    DeleteObject(new_faint as HGDIOBJ);
                }
            }
            return;
        }
        let old_paper = std::mem::replace(&mut self.paper_brush, new_paper);
        let old_faint = std::mem::replace(&mut self.faint_brush, new_faint);
        self.dark = dark;
        unsafe {
            if !old_paper.is_null() {
                DeleteObject(old_paper as HGDIOBJ);
            }
            if !old_faint.is_null() {
                DeleteObject(old_faint as HGDIOBJ);
            }
        }
        self.update_input_visual();
        self.rebuild_ui();
    }

    fn validate_layout_request(&mut self) {
        if IME_COMPOSING.load(Ordering::SeqCst) {
            return;
        }
        self.rebuild_ui();
    }

    fn point_in_any_hit(&self, x: i32, y: i32) -> bool {
        hit_index_in(&self.hits, self.body_rect, x, y, |_| true).is_some()
    }

    fn paint_to_dc(&self, dc: HDC, print_children: bool) {
        if dc.is_null() || self.backbuffer.dc.is_null() || self.backbuffer.bitmap.is_null() {
            return;
        }
        let width = self.backbuffer.width;
        let height = self.backbuffer.height;
        if width <= 0 || height <= 0 {
            return;
        }
        unsafe {
            BitBlt(dc, 0, 0, width, height, self.backbuffer.dc, 0, 0, SRCCOPY);
        }
        if !print_children {
            return;
        }
        if let Some(rect) = self.input_rect && self.input_shown {
            unsafe {
                FillRect(dc, &rect, self.paper_brush);
            }
            print_child(dc, self.controls.input, rect);
        }
        if let Some(rect) = self.history_rect && self.history_shown {
            unsafe {
                FillRect(dc, &rect, self.faint_brush);
            }
            print_child(dc, self.controls.history, rect);
        }
        if let Some(menu) = self.scope_menu.as_ref() {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if unsafe { GetWindowRect(menu.hwnd, &mut rect) } != 0 {
                let client_origin =
                    client_origin_on_screen(self.hwnd).unwrap_or(POINT { x: 0, y: 0 });
                let local = RECT {
                    left: rect.left - client_origin.x,
                    top: rect.top - client_origin.y,
                    right: rect.right - client_origin.x,
                    bottom: rect.bottom - client_origin.y,
                };
                print_child(dc, menu.hwnd, local);
            }
        }
    }

    fn show_error(&self, heading: &str, error: &str) {
        let message = format!("{heading}。\n\n{error}");
        let caption = wide("Relay");
        let message = wide(&message);
        unsafe {
            MessageBoxW(
                self.hwnd,
                message.as_ptr(),
                caption.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            if !self.paper_brush.is_null() {
                DeleteObject(self.paper_brush as HGDIOBJ);
            }
            if !self.faint_brush.is_null() {
                DeleteObject(self.faint_brush as HGDIOBJ);
            }
        }
    }
}

fn display_label(label: &str, fallback_id: &str) -> String {
    if label.trim().is_empty() {
        fallback_id.to_owned()
    } else {
        label.to_owned()
    }
}

fn print_child(target: HDC, child: HWND, rect: RECT) {
    if target.is_null() || child.is_null() || rect_is_empty(rect) {
        return;
    }
    unsafe {
        let saved = SaveDC(target);
        IntersectClipRect(target, rect.left, rect.top, rect.right, rect.bottom);
        SetViewportOrgEx(target, rect.left, rect.top, null_mut());
        SendMessageW(
            child,
            WM_PRINTCLIENT,
            target as usize as WPARAM,
            (PRF_CLIENT | PRF_ERASEBKGND) as LPARAM,
        );
        if saved > 0 {
            RestoreDC(target, saved);
        }
    }
}

fn launch_external_session(
    _workspace: &str,
    _item: &str,
    _id: &str,
) -> std::result::Result<(), String> {
    Err("原会话不可用".to_owned())
}

unsafe fn window_state(hwnd: HWND) -> *mut State {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
}

fn pack_point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam & 0xffff) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xffff) as u16 as i16 as i32;
    (x, y)
}

fn client_origin_on_screen(hwnd: HWND) -> Option<POINT> {
    let mut origin = POINT { x: 0, y: 0 };
    (unsafe { ClientToScreen(hwnd, &mut origin) } != 0).then_some(origin)
}

fn titlebar_point_is_control(app: &App, client_x: i32, client_y: i32) -> bool {
    app.point_in_any_hit(client_x, client_y)
}

fn hit_test_nonclient(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let (screen_x, screen_y) = pack_point(lparam);
    let mut window = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(hwnd, &mut window) } == 0 {
        return HTCLIENT as LRESULT;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let maximized = unsafe { IsZoomed(hwnd) } != 0;
    if !maximized {
        let border = scaled(8, dpi).max(1);
        let left = screen_x < window.left + border;
        let right = screen_x >= window.right - border;
        let top = screen_y < window.top + border;
        let bottom = screen_y >= window.bottom - border;
        match (left, right, top, bottom) {
            (true, _, true, _) => return HTTOPLEFT as LRESULT,
            (_, true, true, _) => return HTTOPRIGHT as LRESULT,
            (true, _, _, true) => return HTBOTTOMLEFT as LRESULT,
            (_, true, _, true) => return HTBOTTOMRIGHT as LRESULT,
            (true, _, _, _) => return HTLEFT as LRESULT,
            (_, true, _, _) => return HTRIGHT as LRESULT,
            (_, _, true, _) => return HTTOP as LRESULT,
            (_, _, _, true) => return HTBOTTOM as LRESULT,
            _ => {}
        }
    }
    let client_origin = client_origin_on_screen(hwnd).unwrap_or(POINT {
        x: window.left,
        y: window.top,
    });
    let client_x = screen_x - client_origin.x;
    let client_y = screen_y - client_origin.y;
    let title_height = scaled(TITLEBAR_LOGICAL_HEIGHT, dpi);
    if client_y >= 0 && client_y < title_height {
        let state = unsafe { window_state(hwnd) };
        if !state.is_null()
            && let Ok(app) = unsafe { &(*state).app }.try_borrow()
            && titlebar_point_is_control(&app, client_x, client_y)
        {
            return HTCLIENT as LRESULT;
        }
        return HTCAPTION as LRESULT;
    }
    HTCLIENT as LRESULT
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCCALCSIZE => {
            if wparam == 0 {
                return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            }
            if lparam != 0 && unsafe { IsZoomed(hwnd) } != 0 {
                let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
                let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                if !monitor.is_null() {
                    let mut info = MONITORINFO {
                        cbSize: size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
                        params.rgrc[0] = info.rcWork;
                    }
                }
            }
            0
        }
        WM_NCHITTEST => hit_test_nonclient(hwnd, lparam),
        WM_NCLBUTTONDBLCLK => {
            let (screen_x, screen_y) = pack_point(lparam);
            let mut window = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let mut blank_title = false;
            if unsafe { GetWindowRect(hwnd, &mut window) } != 0 {
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let client_origin = client_origin_on_screen(hwnd).unwrap_or(POINT {
                    x: window.left,
                    y: window.top,
                });
                let client_x = screen_x - client_origin.x;
                let client_y = screen_y - client_origin.y;
                if client_y >= 0 && client_y < scaled(TITLEBAR_LOGICAL_HEIGHT, dpi) {
                    blank_title = true;
                    let state = unsafe { window_state(hwnd) };
                    if !state.is_null()
                        && let Ok(app) = unsafe { &(*state).app }.try_borrow()
                    {
                        blank_title = !titlebar_point_is_control(&app, client_x, client_y);
                    }
                }
            }
            if blank_title {
                unsafe {
                    if IsZoomed(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
                0
            } else {
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        WM_GETMINMAXINFO => {
            let result = unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            if lparam != 0 {
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = scaled(MIN_CLIENT_WIDTH, dpi);
                info.ptMinTrackSize.y = scaled(MIN_CLIENT_HEIGHT, dpi);
            }
            result
        }
        WM_SIZE => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_LAYOUT, 0, 0) };
            0
        }
        WM_DPICHANGED => {
            if lparam != 0 {
                let suggested = unsafe { *(lparam as *const RECT) };
                let width = (suggested.right - suggested.left).max(1);
                let height = (suggested.bottom - suggested.top).max(1);
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        suggested.left,
                        suggested.top,
                        width,
                        height,
                        windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                            | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                }
            }
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_DPI, 0, 0) };
            0
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_THEME, 0, 0) };
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut paint = windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let dc = unsafe { windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut paint) };
            if !dc.is_null() {
                let state = unsafe { window_state(hwnd) };
                if !state.is_null()
                    && let Ok(app) = unsafe { &(*state).app }.try_borrow()
                {
                    app.paint_to_dc(dc, false);
                }
                unsafe {
                    windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &paint);
                }
            }
            0
        }
        WM_PRINT | WM_PRINTCLIENT => {
            let dc = wparam as HDC;
            if !dc.is_null() {
                let state = unsafe { window_state(hwnd) };
                if !state.is_null()
                    && let Ok(app) = unsafe { &(*state).app }.try_borrow()
                {
                    app.paint_to_dc(dc, true);
                }
            }
            1
        }
        WM_COMMAND => {
            let control_id = wparam & 0xffff;
            let notification = ((wparam >> 16) & 0xffff) as u32;
            if control_id == ID_INPUT {
                if notification == EN_CHANGE {
                    let _ = unsafe { PostMessageW(hwnd, MSG_UI_INPUT_CHANGED, 0, 0) };
                } else if notification == EN_SETFOCUS || notification == EN_KILLFOCUS {
                    let _ = unsafe { PostMessageW(hwnd, MSG_UI_FOCUS, 0, 0) };
                }
            } else if control_id == ID_HISTORY
                && (notification == EN_SETFOCUS || notification == EN_KILLFOCUS)
            {
                let _ = unsafe { PostMessageW(hwnd, MSG_UI_FOCUS, 0, 0) };
            } else if notification == BN_CLICKED
                && matches!(
                    control_id,
                    ID_SEND | ID_STOP | ID_RECONNECT | ID_ALLOW_WAKE | ID_CANCEL_WAKE
                )
            {
                let _ = unsafe { PostMessageW(hwnd, MSG_UI_COMMAND, control_id, 0) };
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TICK {
                let _ = unsafe { PostMessageW(hwnd, MSG_UI_TICK, 0, 0) };
            }
            0
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let dc = wparam as HDC;
            if !dc.is_null() {
                let state = unsafe { window_state(hwnd) };
                if !state.is_null()
                    && let Ok(app) = unsafe { &(*state).app }.try_borrow()
                {
                    let is_history = lparam as usize as HWND == app.controls.history;
                    let (background, brush) = if is_history {
                        (faint_color(app.dark), app.faint_brush)
                    } else {
                        (paper_color(app.dark), app.paper_brush)
                    };
                    unsafe {
                        SetBkColor(dc, background);
                        SetTextColor(dc, foreground_color(app.dark));
                    }
                    return brush as LRESULT;
                }
                unsafe {
                    SetBkColor(dc, rgb(255, 255, 255));
                    SetTextColor(dc, rgb(31, 41, 55));
                }
            }
            unsafe { GetStockObject(WHITE_BRUSH) as LRESULT }
        }
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_MOUSE_MOVE, wparam, lparam) };
            0
        }
        WM_MOUSELEAVE => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_MOUSE_LEAVE, 0, 0) };
            0
        }
        WM_LBUTTONDOWN => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_MOUSE_DOWN, wparam, lparam) };
            0
        }
        WM_LBUTTONUP => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_MOUSE_UP, wparam, lparam) };
            0
        }
        WM_MOUSEWHEEL => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_WHEEL, wparam, lparam) };
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xffff) as u32 != WA_INACTIVE {
                let _ = unsafe { PostMessageW(hwnd, MSG_UI_FOCUS, 0, 0) };
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_TICK);
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

pub fn run() {
    if let Err(error) = run_window() {
        show_startup_error(&error);
    }
}

fn run_window() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let instance: HINSTANCE = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return Err("无法获取 Relay 程序实例".to_owned());
    }

    let class_name = wide(CLASS_NAME);
    let icon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    let cursor = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
    let window_class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: cursor,
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: icon,
    };
    let atom = unsafe { RegisterClassExW(&window_class) };
    if atom == 0 {
        return Err("无法注册 Relay 原生窗口类".to_owned());
    }

    let system_dpi = unsafe { GetDpiForSystem() }.max(96);
    let mut work = RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
    };
    unsafe {
        let mut candidate = work;
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut candidate as *mut RECT).cast::<c_void>(),
            0,
        ) != 0
            && candidate.right > candidate.left
            && candidate.bottom > candidate.top
        {
            work = candidate;
        }
    }
    let work_width = (work.right - work.left).max(1);
    let work_height = (work.bottom - work.top).max(1);
    let window_width = scaled(INITIAL_WIDTH, system_dpi).min(work_width);
    let window_height = scaled(INITIAL_HEIGHT, system_dpi).min(work_height);
    let window_x = work.left + (work_width - window_width) / 2;
    let window_y = work.top + (work_height - window_height) / 2;
    let window_title = wide(WINDOW_TITLE);
    let window_style =
        WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN;

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            window_title.as_ptr(),
            window_style,
            window_x,
            window_y,
            window_width,
            window_height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err("无法创建 Relay 工作台窗口".to_owned());
    }

    let dpi = match unsafe { GetDpiForWindow(hwnd) } {
        0 => system_dpi,
        value => value.max(96),
    };
    let fonts = match Fonts::new(dpi) {
        Ok(fonts) => fonts,
        Err(error) => {
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(error);
        }
    };
    let controls = match Controls::create(hwnd, instance) {
        Ok(controls) => controls,
        Err(error) => {
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(error);
        }
    };
    apply_fonts(&controls, &fonts);
    install_input_subclass(controls.input);
    let dark = resolve_dark_theme();
    let manager = Manager::new();
    let app = App::new(manager, hwnd, controls, fonts, dpi, dark);
    let state = Box::new(State {
        app: RefCell::new(app),
    });
    let state_ptr = Box::into_raw(state);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }

    let (input_hwnd, rendered) = {
        let state_ref = unsafe { &*state_ptr };
        let mut app = state_ref.app.borrow_mut();
        app.rebuild_ui();
        (app.controls.input, !app.backbuffer.bitmap.is_null())
    };
    if !rendered {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            DestroyWindow(hwnd);
        }
        return Err("无法创建 Relay 界面缓冲区".to_owned());
    }

    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        let _ = SetFocus(input_hwnd);
    }
    {
        let state_ref = unsafe { &*state_ptr };
        let mut app = state_ref.app.borrow_mut();
        app.input_focused = unsafe { GetFocus() == input_hwnd };
        app.rebuild_ui();
    }
    unsafe {
        UpdateWindow(hwnd);
    }

    let timer = unsafe { SetTimer(hwnd, TIMER_TICK, TIMER_TICK_MS, None) };
    if timer == 0 {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            DestroyWindow(hwnd);
        }
        return Err("无法启动工作台定时器".to_owned());
    }

    let state_ref = unsafe { &*state_ptr };
    let mut message = MSG::default();
    let mut loop_error = None;
    loop {
        let status = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if status == 0 {
            break;
        }
        if status == -1 {
            loop_error = Some("界面消息循环异常中断".to_owned());
            break;
        }
        if message.hwnd == hwnd {
            match message.message {
                MSG_UI_LAYOUT => {
                    state_ref.app.borrow_mut().validate_layout_request();
                    continue;
                }
                MSG_UI_DPI => {
                    state_ref.app.borrow_mut().handle_dpi_change();
                    continue;
                }
                MSG_UI_TICK => {
                    state_ref.app.borrow_mut().on_tick();
                    continue;
                }
                MSG_UI_THEME => {
                    state_ref.app.borrow_mut().handle_theme_change();
                    continue;
                }
                MSG_UI_COMMAND => {
                    state_ref.app.borrow_mut().handle_command(message.wParam);
                    continue;
                }
                MSG_UI_FOCUS => {
                    state_ref.app.borrow_mut().handle_focus_change();
                    continue;
                }
                MSG_UI_INPUT_CHANGED => {
                    state_ref.app.borrow_mut().sync_edit_to_composer();
                    continue;
                }
                MSG_UI_IME_END => {
                    state_ref.app.borrow_mut().handle_ime_end();
                    continue;
                }
                MSG_UI_MOUSE_MOVE => {
                    let (x, y) = pack_point(message.lParam);
                    state_ref.app.borrow_mut().handle_mouse_move(x, y);
                    continue;
                }
                MSG_UI_MOUSE_LEAVE => {
                    state_ref.app.borrow_mut().handle_mouse_leave();
                    continue;
                }
                MSG_UI_MOUSE_DOWN => {
                    let (x, y) = pack_point(message.lParam);
                    state_ref.app.borrow_mut().handle_mouse_down(x, y);
                    continue;
                }
                MSG_UI_MOUSE_UP => {
                    let (x, y) = pack_point(message.lParam);
                    state_ref.app.borrow_mut().handle_mouse_up(x, y);
                    continue;
                }
                MSG_UI_WHEEL => {
                    let delta = ((message.wParam >> 16) & 0xffff) as u16 as i16 as i32;
                    state_ref.app.borrow_mut().handle_wheel(delta);
                    continue;
                }
                _ => {}
            }
        }
        if state_ref
            .app
            .borrow_mut()
            .handle_scope_menu_message(&message)
        {
            continue;
        }
        if state_ref.app.borrow_mut().handle_keyboard_message(&message) {
            continue;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    unsafe {
        KillTimer(hwnd, TIMER_TICK);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        drop(Box::from_raw(state_ptr));
    }
    if let Some(error) = loop_error {
        Err(error)
    } else {
        Ok(())
    }
}

fn show_startup_error(error: &str) {
    let message = format!("Relay 启动失败。\n\n{error}");
    let title = wide("Relay");
    let message = wide(&message);
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

use crate::board::{Action, Board, Task};
use crate::inbox::Inbox;
use crate::routing::Stage;
use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteObject, FF_DONTCARE, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, GetStockObject, HBRUSH, HDC, HFONT,
    HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS, SetBkColor, SetTextColor, UpdateWindow,
    WHITE_BRUSH,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    BST_CHECKED, BST_UNCHECKED, EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LINESCROLL, EM_SETSEL,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON,
    BeginDeferWindowPos, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CB_SETITEMHEIGHT,
    CBS_DROPDOWNLIST, CBS_HASSTRINGS, CreateWindowExW, DefWindowProcW, DeferWindowPos,
    DestroyWindow, DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE, ES_NOHIDESEL, ES_READONLY,
    ES_WANTRETURN, EndDeferWindowPos, GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowTextLengthW, GetWindowTextW, HDWP, IDC_ARROW, IDI_APPLICATION, IsDialogMessageW,
    IsWindow, IsWindowVisible, KillTimer, LB_ADDSTRING, LB_GETCURSEL, LB_GETTOPINDEX,
    LB_RESETCONTENT, LB_SETCURSEL, LB_SETTOPINDEX, LBN_SELCHANGE, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY,
    LoadCursorW, LoadIconW, MB_ICONERROR, MB_OK, MINMAXINFO, MSG, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetTimer, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, WM_APP, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED,
    WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_NCDESTROY, WM_SETFONT, WM_SETREDRAW, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_CONTROLPARENT,
    WS_GROUP, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows_sys::core::BOOL;

type Result<T> = std::result::Result<T, String>;

const CLASS_NAME: &str = "RelayWorkbenchWindow";
const WINDOW_TITLE: &str = "Relay 工作台";
const STATUS_TEXT: &str = "本地交接 · 未连接执行器";

const MSG_UI_COMMAND: u32 = WM_APP + 10;
const MSG_UI_RESIZE: u32 = WM_APP + 11;
const MSG_UI_DPI: u32 = WM_APP + 12;
const MSG_UI_POLL: u32 = WM_APP + 13;
const MSG_UI_TASK_CLICK: u32 = WM_APP + 14;

const TIMER_POLL: usize = 1;
const TIMER_POLL_MS: u32 = 3_000;
const SUBCLASS_TASK_LIST: usize = 1;

const ID_SUGGESTION: usize = 101;
const ID_MODEL_POOL: usize = 102;
const ID_REFRESH: usize = 103;
const ID_TASK_LIST: usize = 104;
const ID_CURRENT: usize = 105;
const ID_HISTORY: usize = 106;
const ID_NEXT_SUGGESTION: usize = 107;
const ID_MARK_READ: usize = 108;
const ID_STAGE: usize = 109;
const ID_HIGH_RISK: usize = 110;
const ID_PREPARE: usize = 111;
const ID_QUEUE: usize = 112;
const ID_PAUSE: usize = 113;
const ID_ACCEPT: usize = 114;
const ID_REJECT: usize = 115;
const ID_INPUT: usize = 116;
const ID_CREATE: usize = 117;
const ID_CORRECT: usize = 118;
const ID_RECORD: usize = 119;

const STAGES: [Stage; 4] = [
    Stage::Plan,
    Stage::Investigate,
    Stage::Implement,
    Stage::Review,
];

#[derive(Clone, Copy, Eq, PartialEq)]
enum DetailMode {
    Current,
    History,
    Suggestion,
}

fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16)
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

fn scaled(value: i32, dpi: u32) -> i32 {
    let dpi = i64::from(dpi.max(96));
    ((i64::from(value) * dpi + 48) / 96) as i32
}

fn normalize_newlines(text: &str) -> String {
    let mut output =
        String::with_capacity(text.len() + text.bytes().filter(|b| *b == b'\n').count());
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                output.push('\r');
                if chars.peek() == Some(&'\n') {
                    output.push('\n');
                    chars.next();
                } else {
                    output.push('\n');
                }
            }
            '\n' => output.push_str("\r\n"),
            _ => output.push(character),
        }
    }
    output
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn stage_index(stage: Stage) -> usize {
    STAGES
        .iter()
        .position(|candidate| *candidate == stage)
        .unwrap_or(0)
}

fn stage_from_index(index: usize) -> Stage {
    STAGES.get(index).copied().unwrap_or(Stage::Plan)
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
    title: HFONT,
    section: HFONT,
    body: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Result<Self> {
        let title = unsafe { create_ui_font(scaled(26, dpi), FW_BOLD) };
        if title.is_null() {
            return Err("无法创建标题字体".to_owned());
        }
        let section = unsafe { create_ui_font(scaled(16, dpi), FW_SEMIBOLD) };
        if section.is_null() {
            unsafe {
                DeleteObject(title as HGDIOBJ);
            }
            return Err("无法创建分区字体".to_owned());
        }
        let body = unsafe { create_ui_font(scaled(15, dpi), FW_NORMAL) };
        if body.is_null() {
            unsafe {
                DeleteObject(title as HGDIOBJ);
                DeleteObject(section as HGDIOBJ);
            }
            return Err("无法创建正文字体".to_owned());
        }
        Ok(Self {
            title,
            section,
            body,
        })
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.title as HGDIOBJ);
            DeleteObject(self.section as HGDIOBJ);
            DeleteObject(self.body as HGDIOBJ);
        }
    }
}

struct Controls {
    title: HWND,
    status: HWND,
    suggestion_button: HWND,
    model_pool_button: HWND,
    refresh_button: HWND,
    tasks_label: HWND,
    task_list: HWND,
    current_button: HWND,
    history_button: HWND,
    next_suggestion_button: HWND,
    mark_read_button: HWND,
    detail_edit: HWND,
    stage_label: HWND,
    stage_combo: HWND,
    high_risk_check: HWND,
    prepare_button: HWND,
    queue_button: HWND,
    pause_button: HWND,
    accept_button: HWND,
    reject_button: HWND,
    input_edit: HWND,
    create_button: HWND,
    correct_button: HWND,
    record_button: HWND,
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
    fn create(parent: HWND, instance: HINSTANCE, dpi: u32) -> Result<Self> {
        let static_style = WS_CHILD | WS_VISIBLE;
        let button_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32;
        let hidden_button_style = WS_CHILD | WS_TABSTOP | BS_PUSHBUTTON as u32;
        let radio_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTORADIOBUTTON as u32;
        let checkbox_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32;
        let list_style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | WS_TABSTOP
            | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32;
        let readonly_edit_style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | WS_TABSTOP
            | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_NOHIDESEL) as u32;
        let input_edit_style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | WS_TABSTOP
            | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32;
        let combo_style = WS_CHILD
            | WS_VISIBLE
            | WS_VSCROLL
            | WS_TABSTOP
            | (CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32;

        let title =
            unsafe { create_child(parent, instance, "STATIC", WINDOW_TITLE, static_style, 0, 0)? };
        let status =
            unsafe { create_child(parent, instance, "STATIC", STATUS_TEXT, static_style, 0, 0)? };
        let suggestion_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "",
                button_style,
                0,
                ID_SUGGESTION,
            )?
        };
        let model_pool_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "模型池",
                button_style,
                0,
                ID_MODEL_POOL,
            )?
        };
        let refresh_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "刷新模型",
                button_style,
                0,
                ID_REFRESH,
            )?
        };
        let tasks_label =
            unsafe { create_child(parent, instance, "STATIC", "任务", static_style, 0, 0)? };
        let task_list = unsafe {
            create_child(
                parent,
                instance,
                "LISTBOX",
                "",
                list_style,
                WS_EX_CLIENTEDGE,
                ID_TASK_LIST,
            )?
        };
        let current_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "当前",
                radio_style | WS_GROUP,
                0,
                ID_CURRENT,
            )?
        };
        let history_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "历史",
                radio_style,
                0,
                ID_HISTORY,
            )?
        };
        let next_suggestion_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "下一条",
                hidden_button_style,
                0,
                ID_NEXT_SUGGESTION,
            )?
        };
        let mark_read_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "标为已读",
                hidden_button_style,
                0,
                ID_MARK_READ,
            )?
        };
        let detail_edit = unsafe {
            create_child(
                parent,
                instance,
                "EDIT",
                "",
                readonly_edit_style,
                WS_EX_CLIENTEDGE,
                0,
            )?
        };
        let stage_label =
            unsafe { create_child(parent, instance, "STATIC", "阶段", static_style, 0, 0)? };
        let stage_combo =
            unsafe { create_child(parent, instance, "COMBOBOX", "", combo_style, 0, ID_STAGE)? };
        for stage in STAGES {
            let label = wide(stage.label());
            unsafe {
                SendMessageW(stage_combo, CB_ADDSTRING, 0, label.as_ptr() as LPARAM);
            }
        }
        unsafe {
            SendMessageW(stage_combo, CB_SETCURSEL, 0, 0);
            let item_height = scaled(28, dpi) as LPARAM;
            SendMessageW(stage_combo, CB_SETITEMHEIGHT, usize::MAX, item_height);
            SendMessageW(stage_combo, CB_SETITEMHEIGHT, 0, item_height);
        }
        let high_risk_check = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "高风险",
                checkbox_style,
                0,
                ID_HIGH_RISK,
            )?
        };
        let prepare_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "评估选模",
                button_style,
                0,
                ID_PREPARE,
            )?
        };
        let queue_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "生成交接单",
                button_style,
                0,
                ID_QUEUE,
            )?
        };
        let pause_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "暂停修改",
                button_style,
                0,
                ID_PAUSE,
            )?
        };
        let accept_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "通过",
                button_style,
                0,
                ID_ACCEPT,
            )?
        };
        let reject_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "不通过",
                button_style,
                0,
                ID_REJECT,
            )?
        };
        let input_edit = unsafe {
            create_child(
                parent,
                instance,
                "EDIT",
                "",
                input_edit_style,
                WS_EX_CLIENTEDGE,
                ID_INPUT,
            )?
        };
        let create_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "新建工作",
                button_style,
                0,
                ID_CREATE,
            )?
        };
        let correct_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "改口",
                button_style,
                0,
                ID_CORRECT,
            )?
        };
        let record_button = unsafe {
            create_child(
                parent,
                instance,
                "BUTTON",
                "记录结果",
                button_style,
                0,
                ID_RECORD,
            )?
        };

        Ok(Self {
            title,
            status,
            suggestion_button,
            model_pool_button,
            refresh_button,
            tasks_label,
            task_list,
            current_button,
            history_button,
            next_suggestion_button,
            mark_read_button,
            detail_edit,
            stage_label,
            stage_combo,
            high_risk_check,
            prepare_button,
            queue_button,
            pause_button,
            accept_button,
            reject_button,
            input_edit,
            create_button,
            correct_button,
            record_button,
        })
    }
}

unsafe extern "system" fn task_list_subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    ref_data: usize,
) -> LRESULT {
    if message == WM_LBUTTONDOWN {
        let parent = ref_data as HWND;
        if !parent.is_null() {
            unsafe {
                PostMessageW(parent, MSG_UI_TASK_CLICK, 0, 0);
            }
        }
    }
    if message == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(task_list_subclass), subclass_id);
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_SIZE => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_RESIZE, 0, 0) };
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
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_DPI, 0, 0) };
            0
        }
        WM_GETMINMAXINFO => {
            let result = unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            if lparam != 0 {
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = scaled(960, dpi);
                info.ptMinTrackSize.y = scaled(640, dpi);
            }
            result
        }
        WM_COMMAND => {
            let _ = unsafe { PostMessageW(hwnd, MSG_UI_COMMAND, wparam, lparam) };
            0
        }
        WM_TIMER => {
            if wparam == TIMER_POLL {
                let _ = unsafe { PostMessageW(hwnd, MSG_UI_POLL, 0, 0) };
            }
            0
        }
        WM_CTLCOLORSTATIC => {
            let device_context = wparam as HDC;
            if !device_context.is_null() {
                unsafe {
                    SetBkColor(device_context, rgb(255, 255, 255));
                    SetTextColor(device_context, rgb(31, 41, 55));
                }
            }
            (unsafe { GetStockObject(WHITE_BRUSH) }) as LRESULT
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_POLL);
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn task_label(task: &Task) -> String {
    let paused = if task.edits_paused { "[暂停] " } else { "" };
    format!(
        "{paused}{} · #{} {}",
        single_line(&task.status()),
        task.id,
        single_line(&task.goal)
    )
}

unsafe fn defer_place(position: &mut HDWP, hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    if position.is_null() {
        return;
    }
    let next = unsafe {
        DeferWindowPos(
            *position,
            hwnd,
            null_mut(),
            x,
            y,
            width.max(1),
            height.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    *position = next;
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

struct App {
    board: Board,
    inbox: Inbox,
    hwnd: HWND,
    controls: Controls,
    fonts: Fonts,
    dpi: u32,
    selected_id: Option<u64>,
    detail_mode: DetailMode,
    last_caption: String,
    last_detail: String,
    list_entries: Vec<String>,
}

impl App {
    fn new(board: Board, hwnd: HWND, controls: Controls, fonts: Fonts, dpi: u32) -> Self {
        let mut inbox = Inbox::open();
        inbox.poll();
        let mut app = Self {
            board,
            inbox,
            hwnd,
            controls,
            fonts,
            dpi: dpi.max(96),
            selected_id: None,
            detail_mode: DetailMode::Current,
            last_caption: String::new(),
            last_detail: String::new(),
            list_entries: Vec::new(),
        };
        app.apply_fonts();
        app.update_caption();
        app.sync_board_state(true);
        app.layout();
        app
    }

    unsafe fn set_checked(&self, hwnd: HWND, checked: bool) {
        let desired = if checked { BST_CHECKED } else { BST_UNCHECKED };
        let current = unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) } as u32;
        if current != desired {
            unsafe {
                SendMessageW(hwnd, BM_SETCHECK, desired as WPARAM, 0);
            }
        }
    }

    fn apply_fonts(&self) {
        let set_font = |hwnd: HWND, font: HFONT| unsafe {
            SendMessageW(hwnd, WM_SETFONT, font as usize as WPARAM, 1);
        };
        set_font(self.controls.title, self.fonts.title);
        set_font(self.controls.tasks_label, self.fonts.section);
        set_font(self.controls.stage_label, self.fonts.section);
        for hwnd in [
            self.controls.status,
            self.controls.suggestion_button,
            self.controls.model_pool_button,
            self.controls.refresh_button,
            self.controls.task_list,
            self.controls.current_button,
            self.controls.history_button,
            self.controls.next_suggestion_button,
            self.controls.mark_read_button,
            self.controls.detail_edit,
            self.controls.stage_combo,
            self.controls.high_risk_check,
            self.controls.prepare_button,
            self.controls.queue_button,
            self.controls.pause_button,
            self.controls.accept_button,
            self.controls.reject_button,
            self.controls.input_edit,
            self.controls.create_button,
            self.controls.correct_button,
            self.controls.record_button,
        ] {
            set_font(hwnd, self.fonts.body);
        }
        let item_height = scaled(28, self.dpi) as LPARAM;
        unsafe {
            SendMessageW(
                self.controls.stage_combo,
                CB_SETITEMHEIGHT,
                usize::MAX,
                item_height,
            );
            SendMessageW(self.controls.stage_combo, CB_SETITEMHEIGHT, 0, item_height);
        }
    }

    fn layout(&self) {
        let mut client = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            GetClientRect(self.hwnd, &mut client);
        }
        let client_width = (client.right - client.left).max(0);
        let client_height = (client.bottom - client.top).max(0);
        if client_width <= 0 || client_height <= 0 {
            return;
        }

        let dpi = self.dpi;
        let margin = scaled(20, dpi);
        let header_y = scaled(14, dpi);
        let header_height = scaled(36, dpi);
        let header_button_y = header_y;
        let header_button_height = scaled(32, dpi);
        let small_gap = scaled(8, dpi);

        let refresh_width = scaled(104, dpi);
        let model_pool_width = scaled(88, dpi);
        let suggestion_width = scaled(160, dpi);
        let refresh_x = client_width - margin - refresh_width;
        let model_pool_x = refresh_x - small_gap - model_pool_width;
        let suggestion_x = model_pool_x - small_gap - suggestion_width;

        let section_y = header_y + header_height + scaled(10, dpi);
        let section_height = scaled(24, dpi);
        let panel_top = section_y + section_height + scaled(6, dpi);
        let bottom_height = scaled(92, dpi);
        let bottom_y = client_height - scaled(18, dpi) - bottom_height;
        let action_height = scaled(32, dpi);
        let action_y = bottom_y - scaled(14, dpi) - action_height;
        let panel_bottom = action_y - scaled(12, dpi);
        let panel_height = (panel_bottom - panel_top).max(scaled(120, dpi));

        let content_width = (client_width - 2 * margin).max(1);
        let left_width = (content_width / 3).max(scaled(210, dpi));
        let right_x = margin + left_width + scaled(16, dpi);
        let right_width = (client_width - margin - right_x).max(1);

        let view_button_height = scaled(27, dpi);
        let current_width = scaled(62, dpi);
        let history_width = scaled(62, dpi);
        let history_x = right_x + current_width + scaled(6, dpi);
        let mark_read_width = scaled(104, dpi);
        let next_width = scaled(88, dpi);
        let mark_read_x = client_width - margin - mark_read_width;
        let next_x = mark_read_x - small_gap - next_width;

        let stage_label_width = scaled(34, dpi);
        let combo_x = margin + stage_label_width + scaled(6, dpi);
        let combo_width = scaled(112, dpi);
        let risk_x = combo_x + combo_width + small_gap;
        let risk_width = scaled(78, dpi);
        let mut action_x = risk_x + risk_width + small_gap;
        let prepare_width = scaled(88, dpi);
        let queue_width = scaled(104, dpi);
        let pause_width = scaled(100, dpi);
        let accept_width = scaled(60, dpi);
        let reject_width = scaled(72, dpi);
        let action_button_height = scaled(30, dpi);

        let right_column_width = scaled(240, dpi);
        let right_column_x = client_width - margin - right_column_width;
        let input_width = (right_column_x - scaled(12, dpi) - margin).max(scaled(180, dpi));
        let primary_height = scaled(42, dpi);
        let secondary_height = scaled(42, dpi);
        let secondary_y = bottom_y + primary_height + small_gap;
        let half_button_width = ((right_column_width - small_gap).max(2) / 2).max(1);

        let mut position = unsafe { BeginDeferWindowPos(28) };
        let mut place = |hwnd: HWND, x: i32, y: i32, width: i32, height: i32| unsafe {
            defer_place(&mut position, hwnd, x, y, width, height);
        };

        place(
            self.controls.title,
            margin,
            scaled(11, dpi),
            scaled(196, dpi),
            scaled(42, dpi),
        );
        place(
            self.controls.status,
            margin + scaled(204, dpi),
            scaled(18, dpi),
            scaled(260, dpi),
            scaled(28, dpi),
        );
        place(
            self.controls.suggestion_button,
            suggestion_x,
            header_button_y,
            suggestion_width,
            header_button_height,
        );
        place(
            self.controls.model_pool_button,
            model_pool_x,
            header_button_y,
            model_pool_width,
            header_button_height,
        );
        place(
            self.controls.refresh_button,
            refresh_x,
            header_button_y,
            refresh_width,
            header_button_height,
        );
        place(
            self.controls.tasks_label,
            margin,
            section_y,
            left_width,
            section_height,
        );
        place(
            self.controls.current_button,
            right_x,
            section_y,
            current_width,
            view_button_height,
        );
        place(
            self.controls.history_button,
            history_x,
            section_y,
            history_width,
            view_button_height,
        );
        place(
            self.controls.next_suggestion_button,
            next_x,
            section_y,
            next_width,
            view_button_height,
        );
        place(
            self.controls.mark_read_button,
            mark_read_x,
            section_y,
            mark_read_width,
            view_button_height,
        );
        place(
            self.controls.task_list,
            margin,
            panel_top,
            left_width,
            panel_height,
        );
        place(
            self.controls.detail_edit,
            right_x,
            panel_top,
            right_width,
            panel_height,
        );
        place(
            self.controls.stage_label,
            margin,
            action_y + scaled(3, dpi),
            stage_label_width,
            scaled(24, dpi),
        );
        place(
            self.controls.stage_combo,
            combo_x,
            action_y,
            combo_width,
            scaled(160, dpi),
        );
        place(
            self.controls.high_risk_check,
            risk_x,
            action_y + scaled(2, dpi),
            risk_width,
            scaled(28, dpi),
        );
        place(
            self.controls.prepare_button,
            action_x,
            action_y,
            prepare_width,
            action_button_height,
        );
        action_x += prepare_width + small_gap;
        place(
            self.controls.queue_button,
            action_x,
            action_y,
            queue_width,
            action_button_height,
        );
        action_x += queue_width + small_gap;
        place(
            self.controls.pause_button,
            action_x,
            action_y,
            pause_width,
            action_button_height,
        );
        action_x += pause_width + small_gap;
        place(
            self.controls.accept_button,
            action_x,
            action_y,
            accept_width,
            action_button_height,
        );
        action_x += accept_width + small_gap;
        place(
            self.controls.reject_button,
            action_x,
            action_y,
            reject_width,
            action_button_height,
        );
        place(
            self.controls.input_edit,
            margin,
            bottom_y,
            input_width,
            bottom_height,
        );
        place(
            self.controls.create_button,
            right_column_x,
            bottom_y,
            right_column_width,
            primary_height,
        );
        place(
            self.controls.correct_button,
            right_column_x,
            secondary_y,
            half_button_width,
            secondary_height,
        );
        place(
            self.controls.record_button,
            right_column_x + half_button_width + small_gap,
            secondary_y,
            (right_column_width - half_button_width - small_gap).max(1),
            secondary_height,
        );

        if !position.is_null() {
            unsafe {
                EndDeferWindowPos(position);
            }
        }
    }

    fn explicit_selected_id(&self) -> Option<u64> {
        self.selected_id
            .filter(|id| self.board.tasks().iter().any(|task| task.id == *id))
    }

    fn update_caption(&mut self) {
        let caption = self.inbox.caption();
        if caption != self.last_caption {
            unsafe {
                set_window_text(self.controls.suggestion_button, &caption);
            }
            self.last_caption = caption;
        }
    }

    fn sync_task_list(&mut self) {
        let entries: Vec<String> = self.board.tasks().iter().map(task_label).collect();
        if entries == self.list_entries {
            return;
        }

        let list = self.controls.task_list;
        let old_top = unsafe { SendMessageW(list, LB_GETTOPINDEX, 0, 0) } as i32;
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            SendMessageW(list, LB_RESETCONTENT, 0, 0);
        }
        for entry in &entries {
            let buffer = wide(entry);
            unsafe {
                SendMessageW(list, LB_ADDSTRING, 0, buffer.as_ptr() as LPARAM);
            }
        }

        let selected_index = self
            .selected_id
            .and_then(|id| self.board.tasks().iter().position(|task| task.id == id));
        let select_value = selected_index
            .map(|index| index as WPARAM)
            .unwrap_or(usize::MAX);
        unsafe {
            SendMessageW(list, LB_SETCURSEL, select_value, 0);
        }
        if !entries.is_empty() {
            let highest = entries.len().saturating_sub(1) as i32;
            let top = old_top.clamp(0, highest);
            unsafe {
                SendMessageW(list, LB_SETTOPINDEX, top as WPARAM, 0);
            }
        }
        unsafe {
            SendMessageW(list, WM_SETREDRAW, 1, 0);
            InvalidateRect(list, null(), 1);
        }
        self.list_entries = entries;
    }

    fn reset_evaluation_controls(&self) {
        let stage = self
            .explicit_selected_id()
            .and_then(|id| {
                self.board
                    .tasks()
                    .iter()
                    .find(|task| task.id == id)
                    .map(|task| task.stage)
            })
            .unwrap_or(Stage::Plan);
        unsafe {
            SendMessageW(
                self.controls.stage_combo,
                CB_SETCURSEL,
                stage_index(stage) as WPARAM,
                0,
            );
            SendMessageW(
                self.controls.high_risk_check,
                BM_SETCHECK,
                BST_UNCHECKED as WPARAM,
                0,
            );
        }
    }

    fn update_selection_controls(&self) {
        let paused = self.explicit_selected_id().and_then(|id| {
            self.board
                .tasks()
                .iter()
                .find(|task| task.id == id)
                .map(|task| task.edits_paused)
        });
        let enabled: BOOL = if paused.is_some() { 1 } else { 0 };
        for hwnd in [
            self.controls.stage_combo,
            self.controls.high_risk_check,
            self.controls.prepare_button,
            self.controls.queue_button,
            self.controls.pause_button,
            self.controls.accept_button,
            self.controls.reject_button,
        ] {
            unsafe {
                EnableWindow(hwnd, enabled);
            }
        }
        let pause_text = if paused.unwrap_or(false) {
            "恢复修改"
        } else {
            "暂停修改"
        };
        unsafe {
            set_text_if_changed(self.controls.pause_button, pause_text);
            EnableWindow(self.controls.current_button, 1);
            EnableWindow(self.controls.history_button, 1);
            self.set_checked(
                self.controls.current_button,
                self.detail_mode == DetailMode::Current,
            );
            self.set_checked(
                self.controls.history_button,
                self.detail_mode == DetailMode::History,
            );
        }

        let suggestion_visible = self.detail_mode == DetailMode::Suggestion;
        for hwnd in [
            self.controls.next_suggestion_button,
            self.controls.mark_read_button,
        ] {
            let visible = unsafe { IsWindowVisible(hwnd) } != 0;
            if visible != suggestion_visible {
                unsafe {
                    ShowWindow(hwnd, if suggestion_visible { SW_SHOW } else { SW_HIDE });
                }
            }
            unsafe {
                EnableWindow(hwnd, if suggestion_visible { 1 } else { 0 });
            }
        }
    }

    fn update_detail_text(&mut self, raw: &str, preserve_scroll: bool) {
        let text = normalize_newlines(raw);
        if text == self.last_detail {
            return;
        }

        let detail = self.controls.detail_edit;
        let mut first_line = 0i32;
        let mut selection_start = 0u32;
        let mut selection_end = 0u32;
        if preserve_scroll {
            first_line = unsafe { SendMessageW(detail, EM_GETFIRSTVISIBLELINE, 0, 0) } as i32;
            unsafe {
                SendMessageW(
                    detail,
                    EM_GETSEL,
                    (&mut selection_start as *mut u32) as WPARAM,
                    (&mut selection_end as *mut u32) as LPARAM,
                );
            }
        }

        unsafe {
            set_window_text(detail, &text);
        }
        self.last_detail = text.clone();

        if preserve_scroll {
            let text_length = text.encode_utf16().count() as u32;
            let start = selection_start.min(text_length);
            let end = selection_end.min(text_length);
            unsafe {
                SendMessageW(detail, EM_SETSEL, start as WPARAM, end as LPARAM);
                restore_first_visible_line(detail, first_line);
            }
        }
    }

    fn refresh_board_detail(&mut self) {
        if self.detail_mode == DetailMode::Suggestion {
            return;
        }
        let text = if let Some(id) = self.explicit_selected_id() {
            match self.detail_mode {
                DetailMode::History => self
                    .board
                    .tasks()
                    .iter()
                    .find(|task| task.id == id)
                    .map(Task::history)
                    .unwrap_or_default(),
                DetailMode::Current => self
                    .board
                    .tasks()
                    .iter()
                    .find(|task| task.id == id)
                    .map(Task::details)
                    .unwrap_or_else(|| self.board.overview()),
                DetailMode::Suggestion => unreachable!(),
            }
        } else {
            self.board.overview()
        };
        self.update_detail_text(&text, false);
    }

    fn refresh_suggestion_detail(&mut self, preserve_scroll: bool) {
        let text = self.inbox.view();
        self.update_detail_text(&text, preserve_scroll);
    }

    fn sync_board_state(&mut self, reset_evaluation: bool) {
        if self.explicit_selected_id().is_none() {
            self.selected_id = None;
            if self.detail_mode == DetailMode::History {
                self.detail_mode = DetailMode::Current;
            }
        }
        self.sync_task_list();
        if reset_evaluation {
            self.reset_evaluation_controls();
        }
        self.update_selection_controls();
        if self.detail_mode != DetailMode::Suggestion {
            self.refresh_board_detail();
        }
    }

    fn enter_suggestion(&mut self) {
        self.detail_mode = DetailMode::Suggestion;
        self.update_selection_controls();
        self.refresh_suggestion_detail(false);
    }

    fn show_overview(&mut self) {
        self.selected_id = None;
        self.detail_mode = DetailMode::Current;
        unsafe {
            SendMessageW(self.controls.task_list, LB_SETCURSEL, usize::MAX, 0);
        }
        self.update_selection_controls();
        self.refresh_board_detail();
    }

    fn show_selected_view(&mut self, mode: DetailMode) {
        self.detail_mode = mode;
        self.update_selection_controls();
        if mode == DetailMode::History && self.explicit_selected_id().is_none() {
            self.update_detail_text("尚未选中任务。\n\n请先在左侧选择一项任务查看历史。", false);
        } else {
            self.refresh_board_detail();
        }
    }

    fn on_task_click(&mut self) {
        let index = unsafe { SendMessageW(self.controls.task_list, LB_GETCURSEL, 0, 0) };
        if index < 0 {
            return;
        }
        let Some(task_id) = self.board.tasks().get(index as usize).map(|task| task.id) else {
            return;
        };
        let changed = self.selected_id != Some(task_id);
        self.selected_id = Some(task_id);
        self.detail_mode = DetailMode::Current;
        if changed {
            self.reset_evaluation_controls();
        }
        self.update_selection_controls();
        self.refresh_board_detail();
    }

    fn refresh_models(&mut self) {
        let result = self.board.refresh();
        self.sync_board_state(false);
        if let Err(error) = result {
            self.show_error("刷新模型失败", &error);
        }
    }

    fn poll_inbox(&mut self) {
        self.inbox.poll();
        self.update_caption();
        if self.detail_mode == DetailMode::Suggestion {
            self.refresh_suggestion_detail(true);
        }
    }

    fn advance_suggestion(&mut self) {
        self.inbox.advance();
        self.update_caption();
        self.refresh_suggestion_detail(false);
    }

    fn mark_suggestion_read(&mut self) {
        match self.inbox.mark_read() {
            Ok(()) => {
                self.update_caption();
                self.refresh_suggestion_detail(false);
            }
            Err(error) => self.show_error("标为已读失败", &error),
        }
    }

    fn show_error(&self, heading: &str, error: &str) {
        let message = normalize_newlines(&format!("{heading}。\n\n{error}"));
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

    fn prepare_selected(&mut self) {
        let Some(task_id) = self.explicit_selected_id() else {
            self.show_error(
                "无法评估选模",
                "请先在左侧明确选中一项任务；未选中时不会猜测或修改已有任务。",
            );
            return;
        };
        let selected_index = unsafe { SendMessageW(self.controls.stage_combo, CB_GETCURSEL, 0, 0) };
        let stage = if selected_index >= 0 {
            stage_from_index(selected_index as usize)
        } else {
            self.board
                .tasks()
                .iter()
                .find(|task| task.id == task_id)
                .map(|task| task.stage)
                .unwrap_or(Stage::Plan)
        };
        let high_risk = unsafe { SendMessageW(self.controls.high_risk_check, BM_GETCHECK, 0, 0) }
            == BST_CHECKED as LRESULT;
        match self.board.prepare(task_id, stage, high_risk) {
            Ok(()) => self.sync_board_state(false),
            Err(error) => self.show_error("评估选模失败", &error),
        }
    }

    fn apply_selected(&mut self, action: Action, heading: &str) {
        let Some(task_id) = self.explicit_selected_id() else {
            self.show_error(
                heading,
                "请先在左侧明确选中一项任务；未选中时不会猜测或修改已有任务。",
            );
            return;
        };
        match self.board.apply(task_id, action) {
            Ok(()) => self.sync_board_state(false),
            Err(error) => self.show_error(heading, &error),
        }
    }

    fn toggle_pause(&mut self) {
        let Some(task_id) = self.explicit_selected_id() else {
            self.show_error(
                "无法切换修改状态",
                "请先在左侧明确选中一项任务；未选中时不会猜测或修改已有任务。",
            );
            return;
        };
        let paused = self
            .board
            .tasks()
            .iter()
            .find(|task| task.id == task_id)
            .map(|task| task.edits_paused);
        match paused {
            Some(true) => self.apply_selected(Action::ResumeEdits, "无法恢复修改"),
            Some(false) => self.apply_selected(Action::PauseEdits, "无法暂停修改"),
            None => self.show_error("无法切换修改状态", "选中的任务已不存在"),
        }
    }

    fn submit_create(&mut self) {
        let raw = unsafe { window_text(self.controls.input_edit) };
        let goal = raw.trim();
        if goal.is_empty() {
            self.show_error("无法新建工作", "请输入工作目标后再提交。");
            return;
        }
        match self.board.create(goal) {
            Ok(task_id) => {
                unsafe {
                    set_window_text(self.controls.input_edit, "");
                }
                self.selected_id = Some(task_id);
                self.detail_mode = DetailMode::Current;
                self.sync_board_state(true);
            }
            Err(error) => self.show_error("新建工作失败", &error),
        }
    }

    fn submit_correct(&mut self) {
        let Some(task_id) = self.explicit_selected_id() else {
            self.show_error(
                "无法改口",
                "请先在左侧明确选中一项任务；未选中时不会猜测或修改已有任务。",
            );
            return;
        };
        let raw = unsafe { window_text(self.controls.input_edit) };
        let goal = raw.trim();
        if goal.is_empty() {
            self.show_error("无法改口", "改口后的目标不能为空。");
            return;
        }
        match self.board.apply(task_id, Action::Correct(goal.to_owned())) {
            Ok(()) => {
                unsafe {
                    set_window_text(self.controls.input_edit, "");
                }
                self.sync_board_state(false);
            }
            Err(error) => self.show_error("改口失败", &error),
        }
    }

    fn submit_record(&mut self) {
        let Some(task_id) = self.explicit_selected_id() else {
            self.show_error(
                "无法记录结果",
                "请先在左侧明确选中一项任务；未选中时不会猜测或修改已有任务。",
            );
            return;
        };
        let raw = unsafe { window_text(self.controls.input_edit) };
        let result = raw.trim();
        if result.is_empty() {
            self.show_error("无法记录结果", "请填写实际结果后再记录。");
            return;
        }
        match self.board.apply(task_id, Action::Record(result.to_owned())) {
            Ok(()) => {
                unsafe {
                    set_window_text(self.controls.input_edit, "");
                }
                self.sync_board_state(false);
            }
            Err(error) => self.show_error("记录结果失败", &error),
        }
    }

    fn handle_command(&mut self, raw_wparam: WPARAM) {
        let control_id = raw_wparam & 0xffff;
        let notification = ((raw_wparam >> 16) & 0xffff) as u32;
        match control_id {
            ID_SUGGESTION if notification == BN_CLICKED => self.enter_suggestion(),
            ID_MODEL_POOL if notification == BN_CLICKED => self.show_overview(),
            ID_REFRESH if notification == BN_CLICKED => self.refresh_models(),
            ID_TASK_LIST if notification == LBN_SELCHANGE => self.on_task_click(),
            ID_CURRENT if notification == BN_CLICKED => {
                self.show_selected_view(DetailMode::Current);
            }
            ID_HISTORY if notification == BN_CLICKED => {
                self.show_selected_view(DetailMode::History);
            }
            ID_NEXT_SUGGESTION if notification == BN_CLICKED => self.advance_suggestion(),
            ID_MARK_READ if notification == BN_CLICKED => self.mark_suggestion_read(),
            ID_PREPARE if notification == BN_CLICKED => self.prepare_selected(),
            ID_QUEUE if notification == BN_CLICKED => {
                self.apply_selected(Action::Queue, "无法生成交接单");
            }
            ID_PAUSE if notification == BN_CLICKED => self.toggle_pause(),
            ID_ACCEPT if notification == BN_CLICKED => {
                self.apply_selected(Action::Accept, "无法通过");
            }
            ID_REJECT if notification == BN_CLICKED => {
                self.apply_selected(Action::Reject, "无法驳回");
            }
            ID_CREATE if notification == BN_CLICKED => self.submit_create(),
            ID_CORRECT if notification == BN_CLICKED => self.submit_correct(),
            ID_RECORD if notification == BN_CLICKED => self.submit_record(),
            _ => {}
        }
    }

    fn handle_dpi_change(&mut self) {
        let new_dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        if new_dpi == self.dpi {
            self.layout();
            return;
        }
        match Fonts::new(new_dpi) {
            Ok(new_fonts) => {
                let old_fonts = std::mem::replace(&mut self.fonts, new_fonts);
                self.dpi = new_dpi;
                self.apply_fonts();
                drop(old_fonts);
                self.layout();
            }
            Err(error) => {
                self.show_error("DPI 更新失败", &error);
                self.layout();
            }
        }
    }
}

pub fn run(board: Board) -> Result<()> {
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
    let background = unsafe { GetStockObject(WHITE_BRUSH) as HBRUSH };
    let window_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: cursor,
        hbrBackground: background,
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: icon,
    };
    let atom = unsafe { RegisterClassExW(&window_class) };
    if atom == 0 {
        return Err("无法注册 Relay 原生窗口类".to_owned());
    }

    let system_dpi = unsafe { GetDpiForSystem() }.max(96);
    let window_width = scaled(1150, system_dpi);
    let window_height = scaled(760, system_dpi);
    let screen_width = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(window_width);
    let screen_height = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(window_height);
    let window_x = (screen_width - window_width) / 2;
    let window_y = (screen_height - window_height) / 2;
    let window_title = wide(WINDOW_TITLE);

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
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
    let controls = match Controls::create(hwnd, instance, dpi) {
        Ok(controls) => controls,
        Err(error) => {
            unsafe {
                DestroyWindow(hwnd);
            }
            return Err(error);
        }
    };
    let subclassed = unsafe {
        SetWindowSubclass(
            controls.task_list,
            Some(task_list_subclass),
            SUBCLASS_TASK_LIST,
            hwnd as usize,
        )
    };
    if subclassed == 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
        return Err("无法初始化任务列表点击处理".to_owned());
    }
    let timer = unsafe { SetTimer(hwnd, TIMER_POLL, TIMER_POLL_MS, None) };
    if timer == 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
        return Err("无法启动建议轮询定时器".to_owned());
    }

    let mut app = App::new(board, hwnd, controls, fonts, dpi);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetFocus(app.controls.input_edit);
    }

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
                MSG_UI_RESIZE => {
                    app.layout();
                    continue;
                }
                MSG_UI_DPI => {
                    app.handle_dpi_change();
                    continue;
                }
                MSG_UI_POLL => {
                    app.poll_inbox();
                    continue;
                }
                MSG_UI_TASK_CLICK => {
                    app.on_task_click();
                    continue;
                }
                MSG_UI_COMMAND => {
                    app.handle_command(message.wParam);
                    continue;
                }
                _ => {}
            }
        }
        let handled = unsafe { IsDialogMessageW(hwnd, &message) };
        if handled == 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    unsafe {
        KillTimer(hwnd, TIMER_POLL);
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    if let Some(error) = loop_error {
        Err(error)
    } else {
        Ok(())
    }
}

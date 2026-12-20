use crate::presentation::{Item, Link, Node, View};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, Ellipse, FF_DONTCARE, FillRect,
    GetStockObject, GetTextExtentPoint32W, HBRUSH, HDC, HFONT, HGDIOBJ, HOLLOW_BRUSH, HPEN,
    IntersectClipRect, LineTo, MoveToEx, NULL_PEN, OUT_DEFAULT_PRECIS, PS_SOLID, Polygon, Polyline,
    RestoreDC, RoundRect, SaveDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};

pub struct Scene<'a> {
    pub view: &'a View,
    pub status: &'a str,
    pub notice: &'a str,
    pub history: bool,
    pub busy: bool,
    pub reconnect: bool,
    pub wake: &'a str,
    pub can_allow: bool,
    pub can_send: bool,
    pub scope: &'a str,
    pub quote: &'a str,
    pub focused: bool,
    pub dark: bool,
    pub dpi: u32,
    pub scroll: i32,
    pub hover: Option<usize>,
    pub keyboard: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Scope(String),
    PickScope,
    Quote {
        workspace: String,
        id: String,
        label: String,
    },
    ClearQuote,
    External {
        workspace: String,
        item: String,
        id: String,
        label: String,
    },
    History,
    Send,
    Stop,
    Reconnect,
    Allow,
    Cancel,
    Minimize,
    Maximize,
    Close,
}

pub struct Layout {
    pub input: RECT,
    pub history: RECT,
    pub body: RECT,
    pub hits: Vec<(RECT, Action)>,
    pub max_scroll: i32,
}

#[derive(Clone, Copy)]
struct Theme {
    fg: COLORREF,
    paper: COLORREF,
    faint: COLORREF,
    rule: COLORREF,
    edge: COLORREF,
    grey: COLORREF,
    quiet: COLORREF,
    ink: COLORREF,
    accent: COLORREF,
    plum: COLORREF,
    lavender: COLORREF,
    blue: COLORREF,
    dot: COLORREF,
}

impl Theme {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                fg: rgb(241, 242, 239),
                paper: rgb(30, 32, 33),
                faint: rgb(37, 39, 41),
                rule: rgb(56, 59, 62),
                edge: rgb(72, 76, 78),
                grey: rgb(189, 195, 199),
                quiet: rgb(162, 169, 175),
                ink: rgb(241, 242, 240),
                accent: rgb(106, 212, 181),
                plum: rgb(200, 175, 255),
                lavender: rgb(44, 39, 54),
                blue: rgb(143, 194, 247),
                dot: rgb(115, 121, 129),
            }
        } else {
            Self {
                fg: rgb(34, 35, 33),
                paper: rgb(255, 255, 255),
                faint: rgb(250, 250, 249),
                rule: rgb(233, 233, 230),
                edge: rgb(222, 223, 218),
                grey: rgb(83, 91, 96),
                quiet: rgb(105, 111, 115),
                ink: rgb(35, 37, 36),
                accent: rgb(11, 115, 101),
                plum: rgb(114, 80, 180),
                lavender: rgb(246, 243, 252),
                blue: rgb(56, 115, 173),
                dot: rgb(162, 168, 173),
            }
        }
    }
}

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    (red as u32) | ((green as u32) << 8) | ((blue as u32) << 16)
}

fn mix(first: COLORREF, second: COLORREF, first_percent: u32) -> COLORREF {
    let percent = first_percent.min(100);
    let other = 100 - percent;
    let red = (((first & 0xff) * percent + (second & 0xff) * other + 50) / 100) & 0xff;
    let green =
        ((((first >> 8) & 0xff) * percent + ((second >> 8) & 0xff) * other + 50) / 100) & 0xff;
    let blue =
        ((((first >> 16) & 0xff) * percent + ((second >> 16) & 0xff) * other + 50) / 100) & 0xff;
    rgb(red as u8, green as u8, blue as u8)
}

fn scaled(value: i32, dpi: u32) -> i32 {
    let dpi = i64::from(dpi.max(96));
    ((i64::from(value) * dpi + 48) / 96) as i32
}

fn empty_rect() -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    }
}

struct Fonts {
    brand: HFONT,
    section: HFONT,
    title: HFONT,
    title_compact: HFONT,
    body: HFONT,
    label: HFONT,
    number: HFONT,
    small: HFONT,
    small_medium: HFONT,
    small_semibold: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Self {
        let face: Vec<u16> = "Segoe UI Variable".encode_utf16().chain(Some(0)).collect();
        let create = |pixel: i32, weight: i32| create_font(&face, scaled(pixel, dpi), weight);
        Self {
            brand: create(21, 675),
            section: create(17, 620),
            title: create(15, 580),
            title_compact: create(14, 580),
            body: create(14, 400),
            label: create(13, 400),
            number: create(13, 500),
            small: create(12, 400),
            small_medium: create(12, 500),
            small_semibold: create(12, 590),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [
            self.brand,
            self.section,
            self.title,
            self.title_compact,
            self.body,
            self.label,
            self.number,
            self.small,
            self.small_medium,
            self.small_semibold,
        ] {
            if !font.is_null() {
                unsafe {
                    DeleteObject(font as HGDIOBJ);
                }
            }
        }
    }
}

fn create_font(face: &[u16], pixel_height: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -pixel_height.max(1),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            u32::from(DEFAULT_CHARSET),
            u32::from(OUT_DEFAULT_PRECIS),
            u32::from(CLIP_DEFAULT_PRECIS),
            u32::from(CLEARTYPE_QUALITY),
            u32::from(DEFAULT_PITCH | FF_DONTCARE),
            face.as_ptr(),
        )
    }
}

struct DcGuard {
    dc: HDC,
    state: i32,
}

impl DcGuard {
    fn new(dc: HDC) -> Self {
        Self {
            dc,
            state: unsafe { SaveDC(dc) },
        }
    }
}

impl Drop for DcGuard {
    fn drop(&mut self) {
        if self.state > 0 && !self.dc.is_null() {
            unsafe {
                RestoreDC(self.dc, self.state);
            }
        }
    }
}

fn select_object(dc: HDC, object: HGDIOBJ) -> HGDIOBJ {
    if dc.is_null() || object.is_null() {
        null_mut()
    } else {
        unsafe { SelectObject(dc, object) }
    }
}

fn restore_object(dc: HDC, object: HGDIOBJ) {
    if !dc.is_null() && !object.is_null() {
        unsafe {
            SelectObject(dc, object);
        }
    }
}

fn fill_rect(dc: HDC, rect: RECT, color: COLORREF) {
    if dc.is_null() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let brush = unsafe { CreateSolidBrush(color) };
    if brush.is_null() {
        return;
    }
    unsafe {
        FillRect(dc, &rect, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn draw_line(dc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, width: i32, color: COLORREF) {
    if dc.is_null() {
        return;
    }
    let pen = unsafe { CreatePen(PS_SOLID, width.max(1), color) };
    if pen.is_null() {
        return;
    }
    let old = select_object(dc, pen as HGDIOBJ);
    unsafe {
        MoveToEx(dc, x1, y1, null_mut());
        LineTo(dc, x2, y2);
    }
    restore_object(dc, old);
    unsafe {
        DeleteObject(pen as HGDIOBJ);
    }
}

fn draw_round_rect(
    dc: HDC,
    rect: RECT,
    radius: i32,
    fill: Option<COLORREF>,
    border: Option<(i32, COLORREF)>,
) {
    if dc.is_null() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let mut created_brush: Option<HBRUSH> = None;
    let mut created_pen: Option<HPEN> = None;
    let brush = match fill {
        Some(color) => {
            let value = unsafe { CreateSolidBrush(color) };
            if value.is_null() {
                unsafe { GetStockObject(HOLLOW_BRUSH) }
            } else {
                created_brush = Some(value);
                value as HGDIOBJ
            }
        }
        None => unsafe { GetStockObject(HOLLOW_BRUSH) },
    };
    let pen = match border {
        Some((width, color)) => {
            let value = unsafe { CreatePen(PS_SOLID, width.max(1), color) };
            if value.is_null() {
                unsafe { GetStockObject(NULL_PEN) }
            } else {
                created_pen = Some(value);
                value as HGDIOBJ
            }
        }
        None => unsafe { GetStockObject(NULL_PEN) },
    };
    let old_pen = select_object(dc, pen);
    let old_brush = select_object(dc, brush);
    let diameter = radius.max(0).saturating_mul(2);
    unsafe {
        RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            diameter,
            diameter,
        );
    }
    restore_object(dc, old_brush);
    restore_object(dc, old_pen);
    if let Some(value) = created_brush {
        unsafe {
            DeleteObject(value as HGDIOBJ);
        }
    }
    if let Some(value) = created_pen {
        unsafe {
            DeleteObject(value as HGDIOBJ);
        }
    }
}

fn draw_ellipse(dc: HDC, rect: RECT, fill: Option<COLORREF>, border: Option<(i32, COLORREF)>) {
    if dc.is_null() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let mut created_brush: Option<HBRUSH> = None;
    let mut created_pen: Option<HPEN> = None;
    let brush = match fill {
        Some(color) => {
            let value = unsafe { CreateSolidBrush(color) };
            if value.is_null() {
                unsafe { GetStockObject(HOLLOW_BRUSH) }
            } else {
                created_brush = Some(value);
                value as HGDIOBJ
            }
        }
        None => unsafe { GetStockObject(HOLLOW_BRUSH) },
    };
    let pen = match border {
        Some((width, color)) => {
            let value = unsafe { CreatePen(PS_SOLID, width.max(1), color) };
            if value.is_null() {
                unsafe { GetStockObject(NULL_PEN) }
            } else {
                created_pen = Some(value);
                value as HGDIOBJ
            }
        }
        None => unsafe { GetStockObject(NULL_PEN) },
    };
    let old_pen = select_object(dc, pen);
    let old_brush = select_object(dc, brush);
    unsafe {
        Ellipse(dc, rect.left, rect.top, rect.right, rect.bottom);
    }
    restore_object(dc, old_brush);
    restore_object(dc, old_pen);
    if let Some(value) = created_brush {
        unsafe {
            DeleteObject(value as HGDIOBJ);
        }
    }
    if let Some(value) = created_pen {
        unsafe {
            DeleteObject(value as HGDIOBJ);
        }
    }
}

fn draw_polygon(dc: HDC, points: &[POINT], fill: COLORREF) {
    if dc.is_null() || points.len() < 3 {
        return;
    }
    let brush = unsafe { CreateSolidBrush(fill) };
    if brush.is_null() {
        return;
    }
    let null_pen = unsafe { GetStockObject(NULL_PEN) };
    let old_pen = select_object(dc, null_pen);
    let old_brush = select_object(dc, brush as HGDIOBJ);
    unsafe {
        Polygon(dc, points.as_ptr(), points.len() as i32);
    }
    restore_object(dc, old_brush);
    restore_object(dc, old_pen);
    unsafe {
        DeleteObject(brush as HGDIOBJ);
    }
}

fn draw_polyline(dc: HDC, points: &[POINT], width: i32, color: COLORREF) {
    if dc.is_null() || points.len() < 2 {
        return;
    }
    let pen = unsafe { CreatePen(PS_SOLID, width.max(1), color) };
    if pen.is_null() {
        return;
    }
    let old = select_object(dc, pen as HGDIOBJ);
    unsafe {
        Polyline(dc, points.as_ptr(), points.len() as i32);
    }
    restore_object(dc, old);
    unsafe {
        DeleteObject(pen as HGDIOBJ);
    }
}

fn draw_closed_outline(dc: HDC, points: &[POINT], width: i32, color: COLORREF) {
    if points.len() < 2 {
        return;
    }
    let mut closed = points.to_vec();
    closed.push(points[0]);
    draw_polyline(dc, &closed, width, color);
}

fn measure_text(dc: HDC, font: HFONT, text: &str) -> i32 {
    if dc.is_null() || text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return 0;
    }
    let old = select_object(dc, font as HGDIOBJ);
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut size);
    }
    restore_object(dc, old);
    size.cx.max(0)
}

fn draw_text_line(
    dc: HDC,
    font: HFONT,
    color: COLORREF,
    text: &str,
    rect: RECT,
    alignment: u32,
    ellipsis: bool,
) {
    if dc.is_null() || rect.right <= rect.left || rect.bottom <= rect.top || text.is_empty() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return;
    }
    let old = select_object(dc, font as HGDIOBJ);
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color);
    }
    let mut bounds = rect;
    let mut flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | alignment;
    if ellipsis {
        flags |= DT_END_ELLIPSIS;
    }
    unsafe {
        DrawTextW(dc, wide.as_ptr(), wide.len() as i32, &mut bounds, flags);
    }
    restore_object(dc, old);
}

fn wrap_text_widths(
    dc: HDC,
    font: HFONT,
    text: &str,
    first_width: i32,
    rest_width: i32,
) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let paragraph = paragraph.trim_end_matches('\r');
        if paragraph.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        let chars: Vec<char> = paragraph.chars().collect();
        let mut start = 0usize;
        while start < chars.len() {
            while start < chars.len() && chars[start].is_whitespace() {
                start += 1;
            }
            if start >= chars.len() {
                break;
            }
            let width = if lines.is_empty() {
                first_width.max(1)
            } else {
                rest_width.max(1)
            };
            let remaining = chars.len() - start;
            let mut low = 1usize;
            let mut high = remaining;
            let mut best = 1usize;
            while low <= high {
                let middle = (low + high) / 2;
                let candidate: String = chars[start..start + middle].iter().collect();
                let candidate_width = measure_text(dc, font, &candidate);
                if middle == 1 || candidate_width <= width {
                    best = middle;
                    low = middle + 1;
                } else {
                    high = middle.saturating_sub(1);
                }
            }
            let mut cut = start + best.min(remaining);
            if cut < chars.len()
                && let Some(position) = chars[start..cut]
                    .iter()
                    .rposition(|character| character.is_whitespace())
                && position > 0
            {
                cut = start + position + 1;
            }
            let line: String = chars[start..cut].iter().collect();
            lines.push(line.trim_end().to_string());
            start = cut;
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn wrap_text(dc: HDC, font: HFONT, text: &str, width: i32) -> Vec<String> {
    wrap_text_widths(dc, font, text, width, width)
}

fn truncate_line(dc: HDC, font: HFONT, text: &str, width: i32, force_ellipsis: bool) -> String {
    if width <= 0 {
        return String::new();
    }
    if !force_ellipsis && measure_text(dc, font, text) <= width {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let middle = (low + high).div_ceil(2);
        let mut candidate: String = chars[..middle].iter().collect();
        candidate.push('…');
        if measure_text(dc, font, &candidate) <= width {
            low = middle;
        } else {
            high = middle.saturating_sub(1);
        }
    }
    let mut result: String = chars[..low].iter().collect();
    result.push('…');
    result
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn workspace_label(workspace: &str) -> String {
    if workspace.is_empty() {
        "全局".to_owned()
    } else {
        workspace.to_owned()
    }
}

fn stable_name_hash(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn scope_label(scope: &str) -> String {
    workspace_label(scope)
}

fn link_label(link: &Link) -> &str {
    if link.label.trim().is_empty() {
        &link.id
    } else {
        &link.label
    }
}

#[derive(Clone, Copy)]
enum HeaderKind {
    Reconnect,
    History,
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy)]
enum SendKind {
    Arrow,
    Correct,
}

struct NoticePlan {
    rect: RECT,
    lines: Vec<String>,
    line_height: i32,
}

struct WakePlan {
    rect: RECT,
    text_rect: RECT,
    allow: Option<RECT>,
    cancel: RECT,
}

struct ChromePlan {
    notice: Option<NoticePlan>,
    wake: Option<WakePlan>,
    content_top: i32,
}

struct InputPlan {
    card: RECT,
    quote: Option<RECT>,
    clear: Option<RECT>,
    edit: RECT,
    scope: RECT,
    send: RECT,
    stop: Option<RECT>,
    send_kind: SendKind,
}

struct SuggestionPlan {
    top: i32,
    height: i32,
    inner_x: i32,
    hint_width: i32,
    first_x: i32,
    rest_x: i32,
    first_width: i32,
    rest_width: i32,
    line_height: i32,
    lines: Vec<String>,
    reply: RECT,
}

struct Painter<'a> {
    dc: HDC,
    fonts: &'a Fonts,
    theme: Theme,
    dpi: u32,
    width: i32,
    height: i32,
    pad: i32,
    hover: Option<usize>,
    keyboard: Option<usize>,
    hits: Vec<(RECT, Action)>,
}

impl<'a> Painter<'a> {
    fn s(&self, value: i32) -> i32 {
        scaled(value, self.dpi)
    }

    fn register(&mut self, rect: RECT, action: Action, draw: bool) -> Option<usize> {
        if !draw {
            return None;
        }
        let index = self.hits.len();
        self.hits.push((rect, action));
        Some(index)
    }

    fn hovered(&self, index: Option<usize>) -> bool {
        index.is_some() && index == self.hover
    }

    fn focused(&self, index: Option<usize>) -> bool {
        index.is_some() && index == self.keyboard
    }

    fn draw_focus(&self, rect: RECT, radius: i32, index: Option<usize>) {
        if self.focused(index) {
            draw_round_rect(
                self.dc,
                rect,
                radius,
                None,
                Some((self.s(2).max(1), self.theme.accent)),
            );
        }
    }

    fn draw_notice(&self, plan: &NoticePlan) {
        draw_round_rect(self.dc, plan.rect, self.s(10), Some(self.theme.faint), None);
        let text_x = plan.rect.left + self.s(12);
        let text_width = (plan.rect.right - self.s(12) - text_x).max(0);
        for (index, line) in plan.lines.iter().enumerate() {
            let line_rect = RECT {
                left: text_x,
                top: plan.rect.top + self.s(6) + index as i32 * plan.line_height,
                right: text_x + text_width,
                bottom: plan.rect.top + self.s(6) + (index as i32 + 1) * plan.line_height,
            };
            draw_text_line(
                self.dc,
                self.fonts.label,
                self.theme.grey,
                line,
                line_rect,
                0,
                false,
            );
        }
    }

    fn draw_wake(&mut self, plan: &WakePlan, scene: &Scene<'_>) {
        draw_round_rect(
            self.dc,
            plan.rect,
            self.s(10),
            Some(mix(self.theme.accent, self.theme.paper, 8)),
            Some((
                self.s(1).max(1),
                mix(self.theme.accent, self.theme.paper, 28),
            )),
        );
        let wake_text = single_line(scene.wake);
        let text_width = (plan.text_rect.right - plan.text_rect.left).max(0);
        let fitted = truncate_line(self.dc, self.fonts.label, &wake_text, text_width, false);
        draw_text_line(
            self.dc,
            self.fonts.label,
            self.theme.fg,
            &fitted,
            plan.text_rect,
            0,
            false,
        );
        if scene.can_allow && let Some(rect) = plan.allow {
            let index = self.register(rect, Action::Allow, true);
            self.draw_wake_button(rect, "允许一次", true, index);
        }
        let cancel_index = self.register(plan.cancel, Action::Cancel, true);
        self.draw_wake_button(plan.cancel, "取消唤醒", false, cancel_index);
    }

    fn draw_wake_button(&self, rect: RECT, label: &str, accent: bool, index: Option<usize>) {
        let hovered = self.hovered(index);
        let base = if accent {
            self.theme.accent
        } else {
            self.theme.grey
        };
        if hovered {
            draw_round_rect(
                self.dc,
                rect,
                self.s(8),
                Some(mix(base, self.theme.paper, 12)),
                None,
            );
        }
        draw_round_rect(
            self.dc,
            rect,
            self.s(8),
            None,
            Some((
                self.s(1).max(1),
                if hovered {
                    self.theme.accent
                } else {
                    mix(base, self.theme.paper, 48)
                },
            )),
        );
        draw_text_line(
            self.dc,
            self.fonts.small_medium,
            if hovered { self.theme.accent } else { base },
            label,
            rect,
            DT_CENTER,
            false,
        );
        self.draw_focus(rect, self.s(8), index);
    }

    fn draw_header(&mut self, scene: &Scene<'_>) {
        let header_height = self.s(62).min(self.height);
        let logo_size = self.s(27);
        let logo_y = (header_height - logo_size) / 2;
        draw_relay_logo(self.dc, self.pad, logo_y, logo_size, self.theme.accent);

        let brand_x = self.pad + logo_size + self.s(8);
        let brand_line = self.s(29);
        let brand_top = (header_height - brand_line) / 2;
        let brand_width = measure_text(self.dc, self.fonts.brand, "Relay");
        draw_text_line(
            self.dc,
            self.fonts.brand,
            self.theme.fg,
            "Relay",
            RECT {
                left: brand_x,
                top: brand_top,
                right: brand_x + brand_width + self.s(4),
                bottom: brand_top + brand_line,
            },
            0,
            false,
        );

        let divider_x = brand_x + brand_width + self.s(16);
        let divider_half = self.s(8).max(1);
        fill_rect(
            self.dc,
            RECT {
                left: divider_x,
                top: header_height / 2 - divider_half,
                right: divider_x + self.s(1).max(1),
                bottom: header_height / 2 + divider_half,
            },
            self.theme.edge,
        );
        let crumb_x = divider_x + self.s(15);
        let crumb_line = self.s(18);
        let crumb_width = measure_text(self.dc, self.fonts.label, "全局");
        draw_text_line(
            self.dc,
            self.fonts.label,
            self.theme.grey,
            "全局",
            RECT {
                left: crumb_x,
                top: (header_height - crumb_line) / 2,
                right: crumb_x + crumb_width + self.s(3),
                bottom: (header_height + crumb_line) / 2,
            },
            0,
            false,
        );
        let left_end = crumb_x + crumb_width;

        let button_size = self.s(32);
        let button_height = self.s(32);
        let button_top = (header_height - button_height) / 2;
        let button_gap = self.s(2);
        let right_edge = self.width - self.s(16);
        let close = RECT {
            left: right_edge - button_size,
            top: button_top,
            right: right_edge,
            bottom: button_top + button_height,
        };
        let maximize = RECT {
            left: close.left - button_gap - button_size,
            top: button_top,
            right: close.left - button_gap,
            bottom: button_top + button_height,
        };
        let minimize = RECT {
            left: maximize.left - button_gap - button_size,
            top: button_top,
            right: maximize.left - button_gap,
            bottom: button_top + button_height,
        };

        let mut buttons = vec![
            (minimize, HeaderKind::Minimize),
            (maximize, HeaderKind::Maximize),
            (close, HeaderKind::Close),
        ];
        let history_label = if scene.history {
            "返回全局"
        } else {
            "对话"
        };
        let history_width = (measure_text(self.dc, self.fonts.small_medium, history_label)
            + self.s(18))
        .max(self.s(42));
        let history_height = self.s(30);
        let history_rect = RECT {
            left: minimize.left - self.s(8) - history_width,
            top: (header_height - history_height) / 2,
            right: minimize.left - self.s(8),
            bottom: (header_height + history_height) / 2,
        };
        buttons.push((history_rect, HeaderKind::History));
        if scene.reconnect {
            let reconnect_width = (measure_text(self.dc, self.fonts.small_medium, "重连")
                + self.s(18))
            .max(self.s(44));
            let reconnect_rect = RECT {
                left: history_rect.left - self.s(6) - reconnect_width,
                top: (header_height - history_height) / 2,
                right: history_rect.left - self.s(6),
                bottom: (header_height + history_height) / 2,
            };
            buttons.push((reconnect_rect, HeaderKind::Reconnect));
        }
        buttons.sort_by_key(|(rect, _)| rect.left);

        let first_button_left = buttons
            .first()
            .map(|(rect, _)| rect.left)
            .unwrap_or(right_edge);
        let status_left = left_end + self.s(16);
        let status_right = first_button_left - self.s(12);
        let status = single_line(scene.status);
        if !status.is_empty() && status_right > status_left + self.s(8) {
            let fitted = truncate_line(
                self.dc,
                self.fonts.small,
                &status,
                status_right - status_left,
                false,
            );
            let status_line = self.s(20);
            draw_text_line(
                self.dc,
                self.fonts.small,
                self.theme.quiet,
                &fitted,
                RECT {
                    left: status_left,
                    top: (header_height - status_line) / 2,
                    right: status_right,
                    bottom: (header_height + status_line) / 2,
                },
                DT_RIGHT,
                false,
            );
        }

        for (rect, kind) in buttons {
            let action = match kind {
                HeaderKind::Reconnect => Action::Reconnect,
                HeaderKind::History => Action::History,
                HeaderKind::Minimize => Action::Minimize,
                HeaderKind::Maximize => Action::Maximize,
                HeaderKind::Close => Action::Close,
            };
            let index = self.register(rect, action, true);
            self.draw_header_button(rect, kind, index, scene.history);
        }
        fill_rect(
            self.dc,
            RECT {
                left: 0,
                top: (header_height - self.s(1).max(1)).max(0),
                right: self.width,
                bottom: header_height,
            },
            self.theme.rule,
        );
    }

    fn draw_header_button(
        &self,
        rect: RECT,
        kind: HeaderKind,
        index: Option<usize>,
        history_active: bool,
    ) {
        let hovered = self.hovered(index);
        let center_x = (rect.left + rect.right) / 2;
        let center_y = (rect.top + rect.bottom) / 2;
        let stroke = self.s(1).max(1);
        match kind {
            HeaderKind::Reconnect => {
                if hovered {
                    draw_round_rect(
                        self.dc,
                        rect,
                        self.s(8),
                        Some(mix(self.theme.accent, self.theme.paper, 10)),
                        None,
                    );
                }
                draw_round_rect(
                    self.dc,
                    rect,
                    self.s(8),
                    None,
                    Some((stroke, self.theme.accent)),
                );
                draw_text_line(
                    self.dc,
                    self.fonts.small_medium,
                    self.theme.accent,
                    "重连",
                    rect,
                    DT_CENTER,
                    false,
                );
            }
            HeaderKind::History => {
                if hovered || history_active {
                    draw_round_rect(
                        self.dc,
                        rect,
                        self.s(8),
                        Some(mix(self.theme.accent, self.theme.paper, 8)),
                        None,
                    );
                }
                draw_text_line(
                    self.dc,
                    self.fonts.small_medium,
                    if hovered || history_active {
                        self.theme.accent
                    } else {
                        self.theme.grey
                    },
                    if history_active {
                        "返回全局"
                    } else {
                        "对话"
                    },
                    rect,
                    DT_CENTER,
                    false,
                );
            }
            HeaderKind::Minimize | HeaderKind::Maximize | HeaderKind::Close => {
                let close_hover = hovered && matches!(kind, HeaderKind::Close);
                if hovered {
                    let background = if close_hover {
                        rgb(196, 43, 28)
                    } else {
                        mix(self.theme.ink, self.theme.paper, 9)
                    };
                    draw_round_rect(self.dc, rect, self.s(7), Some(background), None);
                }
                let color = if close_hover {
                    rgb(255, 255, 255)
                } else if hovered {
                    self.theme.fg
                } else {
                    self.theme.grey
                };
                let half = self.s(5).max(3);
                match kind {
                    HeaderKind::Minimize => {
                        draw_line(
                            self.dc,
                            center_x - half,
                            center_y,
                            center_x + half + 1,
                            center_y,
                            stroke,
                            color,
                        );
                    }
                    HeaderKind::Maximize => {
                        draw_round_rect(
                            self.dc,
                            RECT {
                                left: center_x - half,
                                top: center_y - half,
                                right: center_x + half + 1,
                                bottom: center_y + half + 1,
                            },
                            0,
                            None,
                            Some((stroke, color)),
                        );
                    }
                    HeaderKind::Close => {
                        draw_line(
                            self.dc,
                            center_x - half,
                            center_y - half,
                            center_x + half,
                            center_y + half,
                            stroke,
                            color,
                        );
                        draw_line(
                            self.dc,
                            center_x + half,
                            center_y - half,
                            center_x - half,
                            center_y + half,
                            stroke,
                            color,
                        );
                    }
                    _ => {}
                }
            }
        }
        self.draw_focus(rect, self.s(7), index);
    }

    fn draw_input(&mut self, plan: &InputPlan, scene: &Scene<'_>) {
        let clear_index = plan
            .clear
            .map(|rect| self.register(rect, Action::ClearQuote, true))
            .unwrap_or(None);
        let scope_index = self.register(plan.scope, Action::PickScope, true);
        let send_index = if scene.can_send {
            self.register(plan.send, Action::Send, true)
        } else {
            None
        };
        let stop_index = plan
            .stop
            .map(|rect| self.register(rect, Action::Stop, true))
            .unwrap_or(None);

        let border_color = if scene.focused {
            self.theme.accent
        } else {
            self.theme.edge
        };
        let border_width = if scene.focused {
            self.s(2).max(1)
        } else {
            self.s(1).max(1)
        };
        draw_round_rect(
            self.dc,
            plan.card,
            self.s(15),
            Some(self.theme.paper),
            Some((border_width, border_color)),
        );

        if let (Some(quote_rect), Some(clear_rect)) = (plan.quote, plan.clear) {
            draw_round_rect(
                self.dc,
                quote_rect,
                self.s(9),
                Some(self.theme.lavender),
                None,
            );
            let clear_hovered = self.hovered(clear_index);
            if clear_hovered {
                draw_round_rect(
                    self.dc,
                    clear_rect,
                    self.s(7),
                    Some(mix(self.theme.plum, self.theme.lavender, 12)),
                    None,
                );
            }
            let text_left = quote_rect.left + self.s(10);
            let text_right = clear_rect.left - self.s(4);
            let quote_text = single_line(scene.quote);
            let fitted = truncate_line(
                self.dc,
                self.fonts.label,
                &quote_text,
                (text_right - text_left).max(0),
                false,
            );
            draw_text_line(
                self.dc,
                self.fonts.label,
                self.theme.plum,
                &fitted,
                RECT {
                    left: text_left,
                    top: quote_rect.top,
                    right: text_right,
                    bottom: quote_rect.bottom,
                },
                0,
                false,
            );
            let half = self.s(5).max(3);
            let clear_x = (clear_rect.left + clear_rect.right) / 2;
            let clear_y = (clear_rect.top + clear_rect.bottom) / 2;
            let clear_color = if clear_hovered {
                self.theme.accent
            } else {
                self.theme.plum
            };
            let stroke = self.s(2).max(1);
            draw_line(
                self.dc,
                clear_x - half,
                clear_y - half,
                clear_x + half,
                clear_y + half,
                stroke,
                clear_color,
            );
            draw_line(
                self.dc,
                clear_x + half,
                clear_y - half,
                clear_x - half,
                clear_y + half,
                stroke,
                clear_color,
            );
            self.draw_focus(clear_rect, self.s(7), clear_index);
        }

        let scope_hovered = self.hovered(scope_index);
        if scope_hovered {
            draw_round_rect(
                self.dc,
                plan.scope,
                self.s(8),
                Some(mix(self.theme.accent, self.theme.paper, 8)),
                None,
            );
        }
        draw_round_rect(
            self.dc,
            plan.scope,
            self.s(8),
            Some(if scope_hovered {
                mix(self.theme.accent, self.theme.faint, 8)
            } else {
                self.theme.faint
            }),
            None,
        );
        let scope_text = scope_label(scene.scope);
        let chevron = self.s(10);
        let scope_text_left = plan.scope.left + self.s(10);
        let scope_text_right = plan.scope.right - self.s(10) - chevron - self.s(5);
        let fitted_scope = truncate_line(
            self.dc,
            self.fonts.small,
            &scope_text,
            (scope_text_right - scope_text_left).max(0),
            false,
        );
        draw_text_line(
            self.dc,
            self.fonts.small,
            if scope_hovered {
                self.theme.accent
            } else {
                self.theme.grey
            },
            &fitted_scope,
            RECT {
                left: scope_text_left,
                top: plan.scope.top,
                right: scope_text_right,
                bottom: plan.scope.bottom,
            },
            0,
            false,
        );
        let chevron_right = plan.scope.right - self.s(10);
        let chevron_center_y = (plan.scope.top + plan.scope.bottom) / 2;
        let chevron_points = [
            POINT {
                x: chevron_right - chevron,
                y: chevron_center_y - self.s(2),
            },
            POINT {
                x: chevron_right - chevron / 2,
                y: chevron_center_y + self.s(3),
            },
            POINT {
                x: chevron_right,
                y: chevron_center_y - self.s(2),
            },
        ];
        draw_polyline(
            self.dc,
            &chevron_points,
            self.s(1).max(1),
            if scope_hovered {
                self.theme.accent
            } else {
                self.theme.grey
            },
        );
        self.draw_focus(plan.scope, self.s(8), scope_index);

        match plan.send_kind {
            SendKind::Arrow => {
                let enabled = scene.can_send;
                let hovered = enabled && self.hovered(send_index);
                let background = if !enabled {
                    mix(self.theme.edge, self.theme.paper, 52)
                } else if hovered {
                    self.theme.accent
                } else {
                    self.theme.ink
                };
                draw_round_rect(self.dc, plan.send, self.s(10), Some(background), None);
                draw_up_arrow(
                    self.dc,
                    plan.send,
                    if enabled {
                        self.theme.paper
                    } else {
                        self.theme.quiet
                    },
                    self.s(2).max(1),
                    self.dpi,
                );
                if enabled {
                    self.draw_focus(plan.send, self.s(10), send_index);
                }
            }
            SendKind::Correct => {
                let enabled = scene.can_send;
                let hovered = enabled && self.hovered(send_index);
                let background = if !enabled {
                    self.theme.faint
                } else if hovered {
                    mix(self.theme.accent, self.theme.paper, 86)
                } else {
                    self.theme.accent
                };
                draw_round_rect(
                    self.dc,
                    plan.send,
                    self.s(10),
                    Some(background),
                    if enabled {
                        None
                    } else {
                        Some((self.s(1).max(1), self.theme.edge))
                    },
                );
                draw_text_line(
                    self.dc,
                    self.fonts.small_medium,
                    if enabled {
                        self.theme.paper
                    } else {
                        self.theme.quiet
                    },
                    "纠正",
                    plan.send,
                    DT_CENTER,
                    false,
                );
                if enabled {
                    self.draw_focus(plan.send, self.s(10), send_index);
                }
            }
        }

        if let Some(stop_rect) = plan.stop {
            let hovered = self.hovered(stop_index);
            draw_round_rect(
                self.dc,
                stop_rect,
                self.s(10),
                Some(if hovered {
                    self.theme.accent
                } else {
                    self.theme.ink
                }),
                None,
            );
            let square = self.s(10).max(4);
            let center_x = (stop_rect.left + stop_rect.right) / 2;
            let center_y = (stop_rect.top + stop_rect.bottom) / 2;
            draw_round_rect(
                self.dc,
                RECT {
                    left: center_x - square / 2,
                    top: center_y - square / 2,
                    right: center_x + square / 2 + 1,
                    bottom: center_y + square / 2 + 1,
                },
                0,
                Some(self.theme.paper),
                None,
            );
            self.draw_focus(stop_rect, self.s(10), stop_index);
        }
    }

    fn plan_suggestion(
        &self,
        item: &Item,
        main_x: i32,
        main_width: i32,
        top: i32,
    ) -> SuggestionPlan {
        let indent = self.s(11);
        let line_height = self.s(21);
        let reply_height = self.s(24);
        let inner_x = main_x + indent;
        let inner_width = (main_width - indent).max(1);
        let reply_width = self.reply_width();
        let reply = RECT {
            left: inner_x + inner_width - reply_width,
            top,
            right: inner_x + inner_width,
            bottom: top + reply_height,
        };
        let hint = "建议";
        let hint_width = measure_text(self.dc, self.fonts.small_medium, hint);
        let text_total = (inner_width - reply_width - self.s(10)).max(self.s(20));
        let first_width = (text_total - hint_width - self.s(7)).max(self.s(16));
        let lines = wrap_text_widths(
            self.dc,
            self.fonts.label,
            &item.suggestion,
            first_width,
            text_total,
        );
        let height = (lines.len() as i32 * line_height).max(reply_height);
        SuggestionPlan {
            top,
            height,
            inner_x,
            hint_width,
            first_x: inner_x + hint_width + self.s(7),
            rest_x: inner_x,
            first_width,
            rest_width: text_total,
            line_height,
            lines,
            reply,
        }
    }

    fn reply_width(&self) -> i32 {
        let text_width = measure_text(self.dc, self.fonts.small, "聊聊");
        self.s(14) + self.s(4) + text_width + self.s(12)
    }

    fn register_suggestion_quote(
        &mut self,
        item: &Item,
        plan: &SuggestionPlan,
        draw: bool,
    ) -> Option<usize> {
        self.register(
            plan.reply,
            Action::Quote {
                workspace: item.workspace.clone(),
                id: item.id.clone(),
                label: format!("{} · {}", item.title, item.suggestion),
            },
            draw,
        )
    }

    fn draw_suggestion(&self, plan: &SuggestionPlan, quote_index: Option<usize>) {
        fill_rect(
            self.dc,
            RECT {
                left: plan.inner_x - self.s(11),
                top: plan.top,
                right: plan.inner_x - self.s(11) + self.s(2).max(1),
                bottom: plan.top + plan.height,
            },
            mix(self.theme.plum, self.theme.paper, 42),
        );
        draw_text_line(
            self.dc,
            self.fonts.small_medium,
            self.theme.plum,
            "建议",
            RECT {
                left: plan.inner_x,
                top: plan.top,
                right: plan.inner_x + plan.hint_width + self.s(2),
                bottom: plan.top + plan.line_height,
            },
            0,
            false,
        );
        for (index, line) in plan.lines.iter().enumerate() {
            let first = index == 0;
            let left = if first { plan.first_x } else { plan.rest_x };
            let width = if first {
                plan.first_width
            } else {
                plan.rest_width
            };
            let top = plan.top + index as i32 * plan.line_height;
            draw_text_line(
                self.dc,
                self.fonts.label,
                self.theme.grey,
                line,
                RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: top + plan.line_height,
                },
                0,
                false,
            );
        }
        self.draw_reply_button(plan.reply, quote_index, self.theme.paper);
    }

    fn draw_reply_button(&self, rect: RECT, index: Option<usize>, base: COLORREF) {
        let hovered = self.hovered(index);
        if hovered {
            draw_round_rect(
                self.dc,
                rect,
                self.s(7),
                Some(mix(self.theme.plum, base, 11)),
                None,
            );
        }
        let icon_size = self.s(14);
        let icon_x = rect.left + self.s(6);
        let center_y = (rect.top + rect.bottom) / 2;
        draw_reply_icon(
            self.dc,
            icon_x,
            center_y,
            icon_size,
            self.theme.plum,
            self.dpi,
        );
        let text_x = icon_x + icon_size + self.s(4);
        draw_text_line(
            self.dc,
            self.fonts.small,
            self.theme.plum,
            "聊聊",
            RECT {
                left: text_x,
                top: rect.top,
                right: rect.right - self.s(4),
                bottom: rect.bottom,
            },
            0,
            false,
        );
        self.draw_focus(rect, self.s(7), index);
    }

    fn link_width(&self, link: &Link) -> i32 {
        self.s(11)
            + self.s(4)
            + measure_text(self.dc, self.fonts.small_medium, link_label(link))
            + self.s(16)
    }

    fn workspace_width(&self, workspace: &str, available: i32) -> i32 {
        let label = workspace_label(workspace);
        let natural =
            self.s(14) + self.s(5) + measure_text(self.dc, self.fonts.small_medium, &label);
        natural.min(available.max(0))
    }

    fn register_external(
        &mut self,
        item: &Item,
        link: &Link,
        rect: RECT,
        draw: bool,
    ) -> Option<usize> {
        self.register(
            rect,
            Action::External {
                workspace: item.workspace.clone(),
                item: item.id.clone(),
                id: link.id.clone(),
                label: link.label.clone(),
            },
            draw,
        )
    }

    fn draw_external_button(&self, rect: RECT, link: &Link, index: Option<usize>) {
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let hovered = self.hovered(index);
        draw_round_rect(
            self.dc,
            rect,
            self.s(7),
            Some(if hovered {
                mix(self.theme.accent, self.theme.paper, 7)
            } else {
                self.theme.paper
            }),
            Some((
                self.s(1).max(1),
                if hovered {
                    self.theme.accent
                } else {
                    self.theme.edge
                },
            )),
        );
        let color = if hovered {
            self.theme.accent
        } else {
            self.theme.grey
        };
        let icon_size = self.s(11);
        let icon_x = rect.left + self.s(8);
        let icon_y = (rect.top + rect.bottom) / 2 - icon_size / 2;
        draw_external_arrow(self.dc, icon_x, icon_y, icon_size, color, self.dpi);
        let text_x = icon_x + icon_size + self.s(4);
        let fitted = truncate_line(
            self.dc,
            self.fonts.small_medium,
            link_label(link),
            (rect.right - self.s(8) - text_x).max(0),
            false,
        );
        draw_text_line(
            self.dc,
            self.fonts.small_medium,
            color,
            &fitted,
            RECT {
                left: text_x,
                top: rect.top,
                right: rect.right - self.s(8),
                bottom: rect.bottom,
            },
            0,
            false,
        );
        self.draw_focus(rect, self.s(7), index);
    }

    fn draw_workspace_button(&self, workspace: &str, rect: RECT, index: Option<usize>) {
        let hovered = self.hovered(index);
        if hovered {
            draw_round_rect(
                self.dc,
                RECT {
                    left: rect.left - self.s(4),
                    top: rect.top,
                    right: rect.right + self.s(4),
                    bottom: rect.bottom,
                },
                self.s(7),
                Some(mix(self.theme.accent, self.theme.paper, 7)),
                None,
            );
        }
        let label = workspace_label(workspace);
        let icon_size = self.s(14);
        let icon_y = (rect.top + rect.bottom) / 2 - icon_size / 2;
        let icon_color = if stable_name_hash(&label) & 1 == 0 {
            self.theme.blue
        } else {
            self.theme.accent
        };
        draw_workspace_icon(self.dc, rect.left, icon_y, icon_size, icon_color, self.dpi);
        let text_x = rect.left + icon_size + self.s(5);
        let fitted = truncate_line(
            self.dc,
            self.fonts.small_medium,
            &label,
            (rect.right - text_x).max(0),
            false,
        );
        draw_text_line(
            self.dc,
            self.fonts.small_medium,
            if hovered {
                self.theme.accent
            } else {
                self.theme.grey
            },
            &fitted,
            RECT {
                left: text_x,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            },
            0,
            false,
        );
        self.draw_focus(
            RECT {
                left: rect.left - self.s(2),
                top: rect.top,
                right: rect.right + self.s(2),
                bottom: rect.bottom,
            },
            self.s(6),
            index,
        );
    }

    fn draw_active_dot(&self, x: i32, y: i32, active: bool) {
        let diameter = self.s(16);
        let rect = RECT {
            left: x,
            top: y,
            right: x + diameter,
            bottom: y + diameter,
        };
        if !active {
            draw_ellipse(
                self.dc,
                rect,
                None,
                Some((self.s(2).max(1), self.theme.dot)),
            );
            return;
        }
        draw_ellipse(
            self.dc,
            rect,
            None,
            Some((self.s(2).max(1), self.theme.accent)),
        );
        let center_x = x + diameter / 2;
        let center_y = y + diameter / 2;
        let radius = (diameter / 2 - self.s(3)).max(2) as f64;
        let mut points = Vec::with_capacity(15);
        points.push(POINT {
            x: center_x,
            y: center_y,
        });
        let start = -std::f64::consts::FRAC_PI_2;
        let sweep = std::f64::consts::TAU * 0.45;
        for step in 0..=12 {
            let angle = start + sweep * step as f64 / 12.0;
            points.push(POINT {
                x: center_x + (radius * angle.cos()).round() as i32,
                y: center_y + (radius * angle.sin()).round() as i32,
            });
        }
        draw_polygon(self.dc, &points, self.theme.accent);
    }

    fn render_stack(&mut self, nodes: &[Node], x: i32, width: i32, y: i32, draw: bool) -> i32 {
        let mut cursor = y;
        let mut previous_section = false;
        for (index, node) in nodes.iter().enumerate() {
            let is_section = matches!(node, Node::Section { .. });
            if index > 0 && previous_section && is_section {
                if draw {
                    fill_rect(
                        self.dc,
                        RECT {
                            left: x,
                            top: cursor,
                            right: x + width,
                            bottom: cursor + self.s(1).max(1),
                        },
                        self.theme.rule,
                    );
                }
                cursor += self.s(1).max(1);
            }
            cursor = self.render_node(node, x, width, cursor, draw);
            previous_section = is_section;
        }
        cursor
    }

    fn render_node(&mut self, node: &Node, x: i32, width: i32, y: i32, draw: bool) -> i32 {
        match node {
            Node::Text { text } => self.render_text(text, x, width, y, draw),
            Node::Columns { children, weights } => {
                self.render_columns(children, weights, x, width, y, draw)
            }
            Node::Section {
                title,
                dense,
                entries,
            } => self.render_section(title, *dense, entries, x, width, y, draw),
        }
    }

    fn render_text(&self, text: &str, x: i32, width: i32, y: i32, draw: bool) -> i32 {
        let horizontal = self.pad.min((width / 8).max(0));
        let inner_x = x + horizontal;
        let inner_width = (width - horizontal * 2).max(0);
        let line_height = self.s(23);
        let lines = wrap_text(self.dc, self.fonts.body, text, inner_width);
        let top_padding = self.s(15);
        let bottom_padding = self.s(15);
        let height = top_padding + lines.len() as i32 * line_height + bottom_padding + 1;
        if draw {
            fill_rect(
                self.dc,
                RECT {
                    left: x,
                    top: y,
                    right: x + width,
                    bottom: y + height,
                },
                self.theme.faint,
            );
            for (index, line) in lines.iter().enumerate() {
                let top = y + top_padding + index as i32 * line_height;
                draw_text_line(
                    self.dc,
                    self.fonts.body,
                    self.theme.fg,
                    line,
                    RECT {
                        left: inner_x,
                        top,
                        right: inner_x + inner_width,
                        bottom: top + line_height,
                    },
                    0,
                    false,
                );
            }
            fill_rect(
                self.dc,
                RECT {
                    left: x,
                    top: y + height - self.s(1).max(1),
                    right: x + width,
                    bottom: y + height,
                },
                self.theme.rule,
            );
        }
        y + height
    }

    fn render_columns(
        &mut self,
        children: &[Node],
        weights: &[u32],
        x: i32,
        width: i32,
        y: i32,
        draw: bool,
    ) -> i32 {
        if children.is_empty() {
            return y;
        }
        if children.len() == 1 {
            return self.render_node(&children[0], x, width, y, draw);
        }
        let minimum = self.s(330);
        let proportions: Vec<u64> =
            if weights.len() == children.len() && weights.iter().any(|weight| *weight > 0) {
                weights
                    .iter()
                    .map(|weight| u64::from((*weight).max(1)))
                    .collect()
            } else if children.len() == 2 {
                vec![136, 100]
            } else {
                vec![1; children.len()]
            };
        let total: u64 = proportions.iter().sum();
        let mut columns = Vec::with_capacity(children.len());
        let mut cumulative = 0u64;
        let mut start_x = x;
        let right = x.saturating_add(width);
        for (index, proportion) in proportions.iter().enumerate() {
            cumulative += *proportion;
            let end_x = if index + 1 == children.len() {
                right
            } else {
                x.saturating_add(
                    ((width as i64 * cumulative as i64 + total as i64 / 2) / total as i64) as i32,
                )
            };
            let column_width = (end_x - start_x).max(0);
            columns.push((start_x, column_width));
            start_x = end_x;
        }
        let must_stack = columns
            .iter()
            .any(|(_, column_width)| *column_width < minimum);
        if must_stack {
            let mut cursor = y;
            for (index, child) in children.iter().enumerate() {
                if index > 0 {
                    if draw {
                        fill_rect(
                            self.dc,
                            RECT {
                                left: x,
                                top: cursor,
                                right: x + width,
                                bottom: cursor + self.s(1).max(1),
                            },
                            self.theme.rule,
                        );
                    }
                    cursor += self.s(1).max(1);
                }
                cursor = self.render_node(child, x, width, cursor, draw);
            }
            return cursor;
        }
        let mut row_height = 0;
        for (child, (column_x, column_width)) in children.iter().zip(columns.iter()) {
            let bottom = self.render_node(child, *column_x, *column_width, y, false);
            row_height = row_height.max(bottom - y);
        }
        if draw {
            for (child, (column_x, column_width)) in children.iter().zip(columns.iter()) {
                self.render_node(child, *column_x, *column_width, y, true);
            }
            for (divider_x, _) in columns.iter().skip(1) {
                fill_rect(
                    self.dc,
                    RECT {
                        left: *divider_x,
                        top: y,
                        right: *divider_x + self.s(1).max(1),
                        bottom: y + row_height,
                    },
                    self.theme.rule,
                );
            }
        }
        y + row_height
    }

    #[allow(clippy::too_many_arguments)]
    fn render_section(
        &mut self,
        title: &str,
        dense: bool,
        entries: &[Item],
        x: i32,
        width: i32,
        y: i32,
        draw: bool,
    ) -> i32 {
        let horizontal = self.pad.min((width / 8).max(0));
        let inner_x = x + horizontal;
        let inner_width = (width - horizontal * 2).max(0);
        let top_padding = if dense { self.s(13) } else { self.s(22) };
        let bottom_padding = if dense { self.s(13) } else { self.s(12) };
        let title_height = self.s(26);
        let count = entries.len().to_string();
        let count_width = measure_text(self.dc, self.fonts.number, &count);
        let title_available = (inner_width - count_width - self.s(6)).max(self.s(24));
        let title_lines = wrap_text(self.dc, self.fonts.section, title, title_available);
        let title_top = y + top_padding;
        let title_block_height = title_lines.len() as i32 * title_height;
        if draw {
            for (index, line) in title_lines.iter().enumerate() {
                let top = title_top + index as i32 * title_height;
                draw_text_line(
                    self.dc,
                    self.fonts.section,
                    self.theme.fg,
                    line,
                    RECT {
                        left: inner_x,
                        top,
                        right: inner_x + title_available,
                        bottom: top + title_height,
                    },
                    0,
                    false,
                );
            }
            let last_width = title_lines
                .last()
                .map(|line| measure_text(self.dc, self.fonts.section, line))
                .unwrap_or(0);
            let number_x = (inner_x + last_width + self.s(6)).min(inner_x + inner_width);
            let number_top = title_top + (title_lines.len() as i32 - 1).max(0) * title_height;
            draw_text_line(
                self.dc,
                self.fonts.number,
                self.theme.quiet,
                &count,
                RECT {
                    left: number_x,
                    top: number_top,
                    right: (number_x + count_width + self.s(4)).min(inner_x + inner_width),
                    bottom: number_top + title_height,
                },
                0,
                false,
            );
        }
        let mut cursor = title_top + title_block_height + self.s(3);
        if entries.is_empty() {
            let empty_height = self.s(24);
            if draw {
                draw_text_line(
                    self.dc,
                    self.fonts.label,
                    self.theme.grey,
                    "暂无内容",
                    RECT {
                        left: inner_x,
                        top: cursor,
                        right: inner_x + inner_width,
                        bottom: cursor + empty_height,
                    },
                    0,
                    false,
                );
            }
            cursor += empty_height;
        } else {
            let compact_wide = dense && self.width > self.s(665);
            for (index, entry) in entries.iter().enumerate() {
                let previous_proposal = index > 0 && entries[index - 1].proposal;
                if index > 0 && !entry.proposal && !previous_proposal {
                    if draw {
                        fill_rect(
                            self.dc,
                            RECT {
                                left: inner_x,
                                top: cursor,
                                right: inner_x + inner_width,
                                bottom: cursor + self.s(1).max(1),
                            },
                            self.theme.rule,
                        );
                    }
                    cursor += self.s(1).max(1);
                }
                cursor = if entry.proposal {
                    self.render_proposal(
                        entry,
                        inner_x,
                        inner_width,
                        cursor,
                        draw,
                        dense,
                        compact_wide,
                    )
                } else if compact_wide {
                    self.render_compact_item(entry, inner_x, inner_width, cursor, draw)
                } else {
                    self.render_normal_item(entry, inner_x, inner_width, cursor, draw, dense)
                };
            }
        }
        cursor + bottom_padding
    }

    fn render_normal_item(
        &mut self,
        item: &Item,
        x: i32,
        width: i32,
        y: i32,
        draw: bool,
        compact_style: bool,
    ) -> i32 {
        let top_padding = if compact_style {
            self.s(10)
        } else {
            self.s(16)
        };
        let bottom_padding = top_padding;
        let dot_gap = if compact_style {
            self.s(10)
        } else {
            self.s(11)
        };
        let main_x = x + self.s(16) + dot_gap;
        let main_width = (width - self.s(16) - dot_gap).max(0);
        let content_top = y + top_padding;
        let title_font = if compact_style {
            self.fonts.title_compact
        } else {
            self.fonts.title
        };
        let title_line = if compact_style {
            self.s(22)
        } else {
            self.s(23)
        };
        let title_lines = wrap_text(self.dc, title_font, &item.title, main_width);
        let title_height = title_lines.len() as i32 * title_line;
        let title_rect = RECT {
            left: main_x,
            top: content_top,
            right: main_x + main_width,
            bottom: content_top + title_height.max(title_line),
        };
        let mut cursor = content_top + title_height;

        let description_lines = if item.text.is_empty() {
            Vec::new()
        } else {
            wrap_text(self.dc, self.fonts.label, &item.text, main_width)
        };
        let description_line = self.s(21);
        if !description_lines.is_empty() {
            cursor += if compact_style { self.s(2) } else { self.s(5) };
        }
        let description_top = cursor;
        cursor += description_lines.len() as i32 * description_line;

        let suggestion_plan = if item.suggestion.is_empty() {
            None
        } else {
            cursor += if compact_style { self.s(4) } else { self.s(9) };
            let plan = self.plan_suggestion(item, main_x, main_width, cursor);
            cursor += plan.height;
            Some(plan)
        };

        cursor += self.s(9);
        let meta_top = cursor;
        let workspace = workspace_label(&item.workspace);
        let workspace_text = measure_text(self.dc, self.fonts.small_medium, &workspace);
        let workspace_height = self.s(20);
        let workspace_width = (self.s(14) + self.s(5) + workspace_text).min(main_width.max(0));
        let mut scope_rect = RECT {
            left: main_x,
            top: meta_top,
            right: main_x + workspace_width,
            bottom: meta_top + workspace_height,
        };
        let mut link_widths = Vec::with_capacity(item.links.len());
        let mut links_total = 0i32;
        for link in &item.links {
            let width = self.link_width(link).min(main_width.max(0));
            link_widths.push(width);
            links_total = links_total.saturating_add(width);
        }
        if item.links.len() > 1 {
            links_total = links_total.saturating_add((item.links.len() as i32 - 1) * self.s(5));
        }
        let mut external_rects: Vec<(RECT, &Link)> = Vec::with_capacity(item.links.len());
        let meta_bottom;
        if item.links.is_empty() {
            meta_bottom = meta_top + workspace_height;
        } else {
            let link_height = self.s(25);
            let right_start = main_x + main_width - links_total;
            if links_total <= main_width && right_start >= scope_rect.right + self.s(10) {
                scope_rect.top = meta_top + ((link_height - workspace_height) / 2).max(0);
                scope_rect.bottom = scope_rect.top + workspace_height;
                let mut link_x = right_start;
                for (link, width) in item.links.iter().zip(link_widths.iter()) {
                    external_rects.push((
                        RECT {
                            left: link_x,
                            top: meta_top,
                            right: link_x + *width,
                            bottom: meta_top + link_height,
                        },
                        link,
                    ));
                    link_x += *width + self.s(5);
                }
                meta_bottom = meta_top + link_height;
            } else {
                let links_top = meta_top + workspace_height + self.s(6);
                let mut row_top = links_top;
                let mut row_x = main_x;
                let mut bottom = links_top;
                for (link, width) in item.links.iter().zip(link_widths.iter()) {
                    if row_x > main_x && row_x + *width > main_x + main_width {
                        row_x = main_x;
                        row_top += link_height + self.s(5);
                    }
                    external_rects.push((
                        RECT {
                            left: row_x,
                            top: row_top,
                            right: row_x + *width,
                            bottom: row_top + link_height,
                        },
                        link,
                    ));
                    row_x += *width + self.s(5);
                    bottom = row_top + link_height;
                }
                meta_bottom = bottom;
            }
        }

        let title_index = if !item.title.is_empty() {
            self.register(
                title_rect,
                Action::Quote {
                    workspace: item.workspace.clone(),
                    id: item.id.clone(),
                    label: item.title.clone(),
                },
                draw,
            )
        } else {
            None
        };
        let suggestion_index = suggestion_plan
            .as_ref()
            .map(|plan| self.register_suggestion_quote(item, plan, draw))
            .unwrap_or(None);
        let scope_index = self.register(scope_rect, Action::Scope(item.workspace.clone()), draw);
        let mut external_indices = Vec::with_capacity(external_rects.len());
        for (rect, link) in &external_rects {
            external_indices.push(self.register_external(item, link, *rect, draw));
        }

        if draw {
            let dot_y = content_top + self.s(4);
            self.draw_active_dot(x, dot_y, item.active);
            let title_color = if self.hovered(title_index) {
                self.theme.accent
            } else {
                self.theme.fg
            };
            for (index, line) in title_lines.iter().enumerate() {
                let top = content_top + index as i32 * title_line;
                draw_text_line(
                    self.dc,
                    title_font,
                    title_color,
                    line,
                    RECT {
                        left: main_x,
                        top,
                        right: main_x + main_width,
                        bottom: top + title_line,
                    },
                    0,
                    false,
                );
            }
            self.draw_focus(title_rect, self.s(7), title_index);
            for (index, line) in description_lines.iter().enumerate() {
                let top = description_top + index as i32 * description_line;
                draw_text_line(
                    self.dc,
                    self.fonts.label,
                    self.theme.grey,
                    line,
                    RECT {
                        left: main_x,
                        top,
                        right: main_x + main_width,
                        bottom: top + description_line,
                    },
                    0,
                    false,
                );
            }
            if let Some(plan) = suggestion_plan.as_ref() {
                self.draw_suggestion(plan, suggestion_index);
            }
            self.draw_workspace_button(&item.workspace, scope_rect, scope_index);
            for ((rect, link), index) in external_rects.iter().zip(external_indices.iter()) {
                self.draw_external_button(*rect, link, *index);
            }
        }
        meta_bottom + bottom_padding
    }

    fn render_compact_item(&mut self, item: &Item, x: i32, width: i32, y: i32, draw: bool) -> i32 {
        let top_padding = self.s(10);
        let bottom_padding = self.s(10);
        let dot_gap = self.s(10);
        let main_x = x + self.s(16) + dot_gap;
        let main_width = (width - self.s(16) - dot_gap).max(0);
        let project_width = self.s(80);
        let column_gap = self.s(12);
        let mut link_widths = Vec::with_capacity(item.links.len());
        let mut links_width = 0i32;
        for link in &item.links {
            let width = self.link_width(link);
            link_widths.push(width);
            links_width = links_width.saturating_add(width);
        }
        if item.links.len() > 1 {
            links_width = links_width.saturating_add((item.links.len() as i32 - 1) * self.s(5));
        }
        let trailing = links_width + if links_width > 0 { column_gap } else { 0 };
        let content_width = main_width - project_width - column_gap - trailing;
        if content_width < self.s(150) {
            return self.render_normal_item(item, x, width, y, draw, true);
        }
        let content_x = main_x + project_width + column_gap;
        let content_top = y + top_padding;
        let title_line = self.s(22);
        let title_lines = wrap_text(
            self.dc,
            self.fonts.title_compact,
            &item.title,
            content_width,
        );
        let title_height = title_lines.len() as i32 * title_line;
        let title_rect = RECT {
            left: content_x,
            top: content_top,
            right: content_x + content_width,
            bottom: content_top + title_height.max(title_line),
        };
        let mut cursor = content_top + title_height;
        let description_lines = if item.text.is_empty() {
            Vec::new()
        } else {
            wrap_text(self.dc, self.fonts.label, &item.text, content_width)
        };
        let description_line = self.s(21);
        if !description_lines.is_empty() {
            cursor += self.s(2);
        }
        let description_top = cursor;
        cursor += description_lines.len() as i32 * description_line;
        let suggestion_plan = if item.suggestion.is_empty() {
            None
        } else {
            cursor += self.s(4);
            let plan = self.plan_suggestion(item, content_x, content_width, cursor);
            cursor += plan.height;
            Some(plan)
        };
        let content_height = cursor - content_top;
        let link_height = self.s(25);
        let row_height = content_height
            .max(self.s(24))
            .max(if item.links.is_empty() {
                0
            } else {
                link_height
            });
        let scope_y = content_top + (row_height - self.s(24)) / 2;
        let workspace_w = self.workspace_width(&item.workspace, project_width);
        let scope_rect = RECT {
            left: main_x,
            top: scope_y,
            right: main_x + workspace_w,
            bottom: scope_y + self.s(24),
        };
        let links_x = content_x + content_width + column_gap;
        let links_top = content_top + (row_height - link_height) / 2;
        let mut external_rects: Vec<(RECT, &Link)> = Vec::with_capacity(item.links.len());
        if !item.links.is_empty() {
            let mut link_x = links_x;
            for (link, width) in item.links.iter().zip(link_widths.iter()) {
                external_rects.push((
                    RECT {
                        left: link_x,
                        top: links_top,
                        right: link_x + *width,
                        bottom: links_top + link_height,
                    },
                    link,
                ));
                link_x += *width + self.s(5);
            }
        }

        let scope_index = self.register(scope_rect, Action::Scope(item.workspace.clone()), draw);
        let title_index = self.register(
            title_rect,
            Action::Quote {
                workspace: item.workspace.clone(),
                id: item.id.clone(),
                label: item.title.clone(),
            },
            draw,
        );
        let mut external_indices = Vec::with_capacity(external_rects.len());
        for (rect, link) in &external_rects {
            external_indices.push(self.register_external(item, link, *rect, draw));
        }
        let suggestion_index = suggestion_plan
            .as_ref()
            .map(|plan| self.register_suggestion_quote(item, plan, draw))
            .unwrap_or(None);

        if draw {
            let dot_y = content_top + ((title_line - self.s(16)) / 2).max(0);
            self.draw_active_dot(x, dot_y, item.active);
            let title_color = if self.hovered(title_index) {
                self.theme.accent
            } else {
                self.theme.fg
            };
            for (index, line) in title_lines.iter().enumerate() {
                let top = content_top + index as i32 * title_line;
                draw_text_line(
                    self.dc,
                    self.fonts.title_compact,
                    title_color,
                    line,
                    RECT {
                        left: content_x,
                        top,
                        right: content_x + content_width,
                        bottom: top + title_line,
                    },
                    0,
                    false,
                );
            }
            self.draw_focus(title_rect, self.s(7), title_index);
            for (index, line) in description_lines.iter().enumerate() {
                let top = description_top + index as i32 * description_line;
                draw_text_line(
                    self.dc,
                    self.fonts.label,
                    self.theme.grey,
                    line,
                    RECT {
                        left: content_x,
                        top,
                        right: content_x + content_width,
                        bottom: top + description_line,
                    },
                    0,
                    false,
                );
            }
            if let Some(plan) = suggestion_plan.as_ref() {
                self.draw_suggestion(plan, suggestion_index);
            }
            self.draw_workspace_button(&item.workspace, scope_rect, scope_index);
            for ((rect, link), index) in external_rects.iter().zip(external_indices.iter()) {
                self.draw_external_button(*rect, link, *index);
            }
        }
        y + top_padding + row_height + bottom_padding
    }

    #[allow(clippy::too_many_arguments)]
    fn render_proposal(
        &mut self,
        item: &Item,
        x: i32,
        width: i32,
        y: i32,
        draw: bool,
        dense: bool,
        compact_wide: bool,
    ) -> i32 {
        let (margin_top, margin_bottom, horizontal, vertical) = if dense {
            (self.s(5), self.s(10), self.s(12), self.s(10))
        } else {
            (self.s(11), self.s(13), self.s(15), self.s(13))
        };
        let card_top = y + margin_top;
        let inner_x = x + horizontal;
        let inner_width = (width - horizontal * 2).max(0);
        let reply_width = self.reply_width();
        let reply_height = self.s(24);
        let star_size = self.s(17);
        let label = "主动建议";
        let label_width = measure_text(self.dc, self.fonts.small_semibold, label);
        let by_width = star_size + self.s(6) + label_width;
        let title_line = self.s(24);
        let evidence_line = self.s(21);
        let (
            card_height,
            reply_rect,
            title_lines,
            evidence_lines,
            title_x,
            title_width,
            by_x,
            by_y,
            title_y,
            evidence_y,
        ) = if compact_wide {
            let middle_x = inner_x + by_width + self.s(14);
            let middle_width = (inner_width - by_width - reply_width - self.s(28)).max(self.s(40));
            let lines = wrap_text(self.dc, self.fonts.body, &item.title, middle_width);
            let evidence = if item.text.is_empty() {
                Vec::new()
            } else {
                wrap_text(self.dc, self.fonts.label, &item.text, middle_width)
            };
            let title_height = lines.len() as i32 * title_line;
            let evidence_height = evidence.len() as i32 * evidence_line;
            let middle_height = title_height
                + if evidence.is_empty() {
                    0
                } else {
                    self.s(3) + evidence_height
                };
            let row_height = middle_height.max(reply_height).max(star_size);
            let content_top = card_top + vertical;
            let reply = RECT {
                left: inner_x + inner_width - reply_width,
                top: content_top,
                right: inner_x + inner_width,
                bottom: content_top + reply_height,
            };
            (
                vertical * 2 + row_height,
                reply,
                lines,
                evidence,
                middle_x,
                middle_width,
                inner_x,
                content_top + (title_line.max(star_size) - star_size) / 2,
                content_top,
                content_top + title_height + self.s(3),
            )
        } else {
            let content_top = card_top + vertical;
            let reply = RECT {
                left: inner_x + inner_width - reply_width,
                top: content_top,
                right: inner_x + inner_width,
                bottom: content_top + reply_height,
            };
            let lines = wrap_text(self.dc, self.fonts.body, &item.title, inner_width);
            let evidence = if item.text.is_empty() {
                Vec::new()
            } else {
                wrap_text(self.dc, self.fonts.label, &item.text, inner_width)
            };
            let header_height = reply_height.max(star_size);
            let title_top = content_top + header_height + self.s(4);
            let title_height = lines.len() as i32 * title_line;
            let evidence_top = title_top + title_height + self.s(3);
            let evidence_height = evidence.len() as i32 * evidence_line;
            let height = vertical
                + header_height
                + self.s(4)
                + title_height
                + if evidence.is_empty() {
                    0
                } else {
                    self.s(3) + evidence_height
                }
                + vertical;
            (
                height,
                reply,
                lines,
                evidence,
                inner_x,
                inner_width,
                inner_x,
                content_top + (header_height - star_size) / 2,
                title_top,
                evidence_top,
            )
        };
        let card = RECT {
            left: x,
            top: card_top,
            right: x + width,
            bottom: card_top + card_height,
        };
        let reply_index = self.register(
            reply_rect,
            Action::Quote {
                workspace: item.workspace.clone(),
                id: item.id.clone(),
                label: item.title.clone(),
            },
            draw,
        );
        if draw {
            draw_round_rect(self.dc, card, self.s(12), Some(self.theme.lavender), None);
            draw_sparkle(
                self.dc,
                by_x + star_size / 2,
                by_y + star_size / 2,
                star_size,
                self.theme.plum,
                self.dpi,
            );
            let label_y = if compact_wide {
                title_y + (title_line.max(star_size) - self.s(20)) / 2
            } else {
                by_y + (star_size - self.s(20)) / 2
            };
            draw_text_line(
                self.dc,
                self.fonts.small_semibold,
                self.theme.plum,
                label,
                RECT {
                    left: by_x + star_size + self.s(6),
                    top: label_y,
                    right: by_x + star_size + self.s(6) + label_width + self.s(2),
                    bottom: label_y + self.s(20),
                },
                0,
                false,
            );
            for (index, line) in title_lines.iter().enumerate() {
                let top = title_y + index as i32 * title_line;
                draw_text_line(
                    self.dc,
                    self.fonts.body,
                    self.theme.fg,
                    line,
                    RECT {
                        left: title_x,
                        top,
                        right: title_x + title_width,
                        bottom: top + title_line,
                    },
                    0,
                    false,
                );
            }
            for (index, line) in evidence_lines.iter().enumerate() {
                let top = evidence_y + index as i32 * evidence_line;
                draw_text_line(
                    self.dc,
                    self.fonts.label,
                    self.theme.grey,
                    line,
                    RECT {
                        left: title_x,
                        top,
                        right: title_x + title_width,
                        bottom: top + evidence_line,
                    },
                    0,
                    false,
                );
            }
            self.draw_reply_button(reply_rect, reply_index, self.theme.lavender);
        }
        card.bottom + margin_bottom
    }
}

fn plan_chrome(
    dc: HDC,
    fonts: &Fonts,
    dpi: u32,
    width: i32,
    height: i32,
    pad: i32,
    scene: &Scene<'_>,
) -> ChromePlan {
    let mut cursor = scaled(62, dpi).min(height);
    let content_width = (width - pad * 2).max(0);
    let notice = if !scene.notice.trim().is_empty() && content_width > 0 {
        let line_height = scaled(20, dpi);
        let inner_width = (content_width - scaled(24, dpi)).max(1);
        let mut lines = wrap_text(dc, fonts.label, scene.notice, inner_width);
        if lines.len() > 2 {
            lines.truncate(2);
            if let Some(last) = lines.last_mut() {
                *last = truncate_line(dc, fonts.label, last, inner_width, true);
            }
        }
        let rect = RECT {
            left: pad,
            top: cursor + scaled(8, dpi),
            right: width - pad,
            bottom: cursor + scaled(8, dpi) + scaled(12, dpi) + lines.len() as i32 * line_height,
        };
        cursor = rect.bottom + scaled(8, dpi);
        Some(NoticePlan {
            rect,
            lines,
            line_height,
        })
    } else {
        None
    };
    let wake = if !scene.wake.trim().is_empty() && content_width > 0 {
        let top = if notice.is_some() {
            cursor
        } else {
            cursor + scaled(8, dpi)
        };
        let rect = RECT {
            left: pad,
            top,
            right: width - pad,
            bottom: top + scaled(38, dpi),
        };
        let button_height = scaled(28, dpi);
        let button_top = rect.top + (rect.bottom - rect.top - button_height) / 2;
        let pad_x = scaled(10, dpi);
        let cancel_width = measure_text(dc, fonts.small_medium, "取消唤醒") + pad_x * 2;
        let cancel = RECT {
            left: rect.right - scaled(10, dpi) - cancel_width,
            top: button_top,
            right: rect.right - scaled(10, dpi),
            bottom: button_top + button_height,
        };
        let allow = if scene.can_allow {
            let allow_width = measure_text(dc, fonts.small_medium, "允许一次") + pad_x * 2;
            Some(RECT {
                left: cancel.left - scaled(6, dpi) - allow_width,
                top: button_top,
                right: cancel.left - scaled(6, dpi),
                bottom: button_top + button_height,
            })
        } else {
            None
        };
        let first_button_left = allow.map(|value| value.left).unwrap_or(cancel.left);
        let text_rect = RECT {
            left: rect.left + scaled(12, dpi),
            top: rect.top,
            right: (first_button_left - scaled(10, dpi)).max(rect.left + scaled(12, dpi)),
            bottom: rect.bottom,
        };
        cursor = rect.bottom + scaled(8, dpi);
        Some(WakePlan {
            rect,
            text_rect,
            allow,
            cancel,
        })
    } else {
        None
    };
    ChromePlan {
        notice,
        wake,
        content_top: cursor,
    }
}

fn plan_input(
    dc: HDC,
    fonts: &Fonts,
    dpi: u32,
    width: i32,
    scene: &Scene<'_>,
    card_top: i32,
    pad: i32,
) -> InputPlan {
    let card_left = pad;
    let card_right = width - pad;
    let inner_left = card_left + scaled(12, dpi);
    let inner_right = card_right - scaled(12, dpi);
    let mut cursor = card_top + scaled(8, dpi);
    let quote = if !scene.quote.trim().is_empty() {
        let rect = RECT {
            left: inner_left,
            top: cursor,
            right: inner_right,
            bottom: cursor + scaled(30, dpi),
        };
        cursor = rect.bottom + scaled(6, dpi);
        Some(rect)
    } else {
        None
    };
    let clear = quote.map(|rect| {
        let size = scaled(24, dpi);
        let top = rect.top + (rect.bottom - rect.top - size) / 2;
        RECT {
            left: rect.right - scaled(4, dpi) - size,
            top,
            right: rect.right - scaled(4, dpi),
            bottom: top + size,
        }
    });
    let row_height = scaled(42, dpi);
    let primary_height = scaled(35, dpi);
    let primary_top = cursor + (row_height - primary_height) / 2;
    let (send_kind, send, stop) = if scene.busy {
        let stop_rect = RECT {
            left: inner_right - scaled(35, dpi),
            top: primary_top,
            right: inner_right,
            bottom: primary_top + primary_height,
        };
        let correction_width = measure_text(dc, fonts.small_medium, "纠正") + scaled(24, dpi);
        let correction = RECT {
            left: stop_rect.left - scaled(8, dpi) - correction_width,
            top: primary_top,
            right: stop_rect.left - scaled(8, dpi),
            bottom: primary_top + primary_height,
        };
        (SendKind::Correct, correction, Some(stop_rect))
    } else {
        let send_rect = RECT {
            left: inner_right - scaled(35, dpi),
            top: primary_top,
            right: inner_right,
            bottom: primary_top + primary_height,
        };
        (SendKind::Arrow, send_rect, None)
    };
    let scope_text = scope_label(scene.scope);
    let scope_width = (measure_text(dc, fonts.small, &scope_text)
        + scaled(10, dpi) * 2
        + scaled(10, dpi)
        + scaled(5, dpi))
    .clamp(scaled(64, dpi), scaled(150, dpi));
    let scope_height = scaled(31, dpi);
    let scope_top = cursor + (row_height - scope_height) / 2;
    let scope_right = send.left - scaled(8, dpi);
    let scope = RECT {
        left: scope_right - scope_width,
        top: scope_top,
        right: scope_right,
        bottom: scope_top + scope_height,
    };
    let edit_right = (scope.left - scaled(8, dpi)).max(inner_left + scaled(24, dpi));
    let edit = RECT {
        left: inner_left,
        top: cursor,
        right: edit_right,
        bottom: cursor + row_height,
    };
    let card_bottom = cursor + row_height + scaled(8, dpi);
    InputPlan {
        card: RECT {
            left: card_left,
            top: card_top,
            right: card_right,
            bottom: card_bottom,
        },
        quote,
        clear,
        edit,
        scope,
        send,
        stop,
        send_kind,
    }
}

pub fn paint(dc: HDC, width: i32, height: i32, scene: &Scene<'_>) -> Layout {
    if dc.is_null() || width <= 0 || height <= 0 {
        return Layout {
            input: empty_rect(),
            history: empty_rect(),
            body: empty_rect(),
            hits: Vec::new(),
            max_scroll: 0,
        };
    }
    let theme = Theme::new(scene.dark);
    let fonts = Fonts::new(scene.dpi);
    let _dc_guard = DcGuard::new(dc);
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
    }
    let pad = scaled(27, scene.dpi).min((width / 10).max(1));
    fill_rect(
        dc,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        theme.paper,
    );
    let chrome = plan_chrome(dc, &fonts, scene.dpi, width, height, pad, scene);
    let mut painter = Painter {
        dc,
        fonts: &fonts,
        theme,
        dpi: scene.dpi,
        width,
        height,
        pad,
        hover: scene.hover,
        keyboard: scene.keyboard,
        hits: Vec::new(),
    };
    painter.draw_header(scene);
    if let Some(notice) = chrome.notice.as_ref() {
        painter.draw_notice(notice);
    }
    if let Some(wake) = chrome.wake.as_ref() {
        painter.draw_wake(wake, scene);
    }

    let probe = plan_input(dc, &fonts, scene.dpi, width, scene, 0, pad);
    let input_height = probe.card.bottom;
    let mut body_top;
    let mut body_bottom;
    let input_plan;
    let input_at_start = scene.view.position == "start";
    if input_at_start {
        let desired_top = chrome.content_top + scaled(4, scene.dpi);
        let max_top = (height - input_height - scaled(4, scene.dpi)).max(scaled(62, scene.dpi));
        let card_top = desired_top.min(max_top.max(scaled(62, scene.dpi)));
        input_plan = plan_input(dc, &fonts, scene.dpi, width, scene, card_top, pad);
        body_top = input_plan.card.bottom + scaled(12, scene.dpi);
        body_bottom = height - scaled(8, scene.dpi);
    } else {
        let desired_top = height - scaled(16, scene.dpi) - input_height;
        let minimum_top = chrome.content_top + scaled(4, scene.dpi);
        let card_top = desired_top.max(minimum_top).min(height);
        input_plan = plan_input(dc, &fonts, scene.dpi, width, scene, card_top, pad);
        body_top = chrome.content_top;
        body_bottom = input_plan.card.top - scaled(12, scene.dpi);
    }
    if body_top < chrome.content_top {
        body_top = chrome.content_top;
    }
    if body_bottom < body_top {
        body_bottom = body_top;
    }
    let body = RECT {
        left: 0,
        top: body_top,
        right: width,
        bottom: body_bottom,
    };
    let mut max_scroll = 0;
    let mut scroll = 0;
    if !scene.history && body.bottom > body.top {
        let content_bottom = painter.render_stack(&scene.view.nodes, 0, width, body.top, false);
        max_scroll = (content_bottom - body.bottom).max(0);
        scroll = scene.scroll.clamp(0, max_scroll);
    }
    if input_at_start {
        painter.draw_input(&input_plan, scene);
    }
    if scene.history {
        fill_rect(painter.dc, body, painter.theme.paper);
    } else {
        paint_body(&mut painter, scene, body, scroll, max_scroll);
    }
    if !input_at_start {
        painter.draw_input(&input_plan, scene);
    }
    let history = if scene.history { body } else { empty_rect() };
    Layout {
        input: input_plan.edit,
        history,
        body,
        hits: painter.hits,
        max_scroll,
    }
}

fn paint_body(
    painter: &mut Painter<'_>,
    scene: &Scene<'_>,
    body: RECT,
    scroll: i32,
    max_scroll: i32,
) {
    if body.bottom <= body.top || body.right <= body.left {
        return;
    }
    let local = unsafe { SaveDC(painter.dc) };
    unsafe {
        IntersectClipRect(painter.dc, body.left, body.top, body.right, body.bottom);
    }
    painter.render_stack(&scene.view.nodes, 0, painter.width, body.top - scroll, true);
    if local > 0 {
        unsafe {
            RestoreDC(painter.dc, local);
        }
    }
    if max_scroll > 0 {
        let body_height = (body.bottom - body.top).max(1);
        let thumb_width = painter.s(4).max(2);
        let content_height = body_height + max_scroll;
        let thumb_height = ((i64::from(body_height) * i64::from(body_height)
            / i64::from(content_height.max(1))) as i32)
            .max(painter.s(24))
            .min(body_height);
        let travel = (body_height - thumb_height).max(1) as i64;
        let thumb_top =
            body.top + ((i64::from(scroll) * travel) / i64::from(max_scroll.max(1))) as i32;
        let thumb = RECT {
            left: body.right - scaled(10, painter.dpi),
            top: thumb_top,
            right: body.right - scaled(6, painter.dpi),
            bottom: thumb_top + thumb_height,
        };
        draw_round_rect(
            painter.dc,
            thumb,
            thumb_width / 2,
            Some(mix(painter.theme.accent, painter.theme.paper, 55)),
            None,
        );
    }
}

fn draw_relay_logo(dc: HDC, x: i32, y: i32, size: i32, color: COLORREF) {
    let map = |point_x: i32, point_y: i32| POINT {
        x: x + (point_x * size + 16) / 32,
        y: y + (point_y * size + 16) / 32,
    };
    draw_polygon(
        dc,
        &[map(2, 17), map(12, 3), map(21, 3), map(11, 17), map(2, 17)],
        color,
    );
    draw_polygon(
        dc,
        &[
            map(12, 17),
            map(22, 3),
            map(30, 3),
            map(20, 17),
            map(29, 29),
            map(19, 29),
            map(12, 17),
        ],
        color,
    );
    draw_polygon(
        dc,
        &[
            map(2, 29),
            map(10, 18),
            map(15, 24),
            map(11, 29),
            map(2, 29),
        ],
        color,
    );
}

fn draw_up_arrow(dc: HDC, rect: RECT, color: COLORREF, stroke: i32, dpi: u32) {
    let center_x = (rect.left + rect.right) / 2;
    let center_y = (rect.top + rect.bottom) / 2;
    let half = scaled(6, dpi);
    let top = center_y - half;
    let bottom = center_y + half;
    draw_line(dc, center_x, bottom, center_x, top, stroke, color);
    draw_line(
        dc,
        center_x - half,
        top + half,
        center_x,
        top,
        stroke,
        color,
    );
    draw_line(
        dc,
        center_x + half,
        top + half,
        center_x,
        top,
        stroke,
        color,
    );
}

fn draw_reply_icon(dc: HDC, x: i32, center_y: i32, size: i32, color: COLORREF, dpi: u32) {
    let left = x + (size as f64 * 0.10).round() as i32;
    let mid_y = center_y;
    let arrow_tip_x = x + (size as f64 * 0.34).round() as i32;
    let top_y = center_y - (size as f64 * 0.34).round() as i32;
    let bottom_y = center_y + (size as f64 * 0.34).round() as i32;
    let tail_end = x + (size as f64 * 0.88).round() as i32;
    let tail_drop = center_y + (size as f64 * 0.28).round() as i32;
    let points = [
        POINT {
            x: arrow_tip_x,
            y: top_y,
        },
        POINT { x: left, y: mid_y },
        POINT {
            x: arrow_tip_x,
            y: bottom_y,
        },
    ];
    draw_polyline(dc, &points, scaled(1, dpi).max(1), color);
    let tail = [
        POINT { x: left, y: mid_y },
        POINT {
            x: x + (size as f64 * 0.52).round() as i32,
            y: mid_y,
        },
        POINT {
            x: x + (size as f64 * 0.76).round() as i32,
            y: center_y + (size as f64 * 0.12).round() as i32,
        },
        POINT {
            x: tail_end,
            y: tail_drop,
        },
    ];
    draw_polyline(dc, &tail, scaled(1, dpi).max(1), color);
}

fn draw_external_arrow(dc: HDC, x: i32, y: i32, size: i32, color: COLORREF, dpi: u32) {
    let stroke = scaled(1, dpi).max(1);
    draw_line(
        dc,
        x + size / 5,
        y + size * 4 / 5,
        x + size * 4 / 5,
        y + size / 5,
        stroke,
        color,
    );
    let points = [
        POINT {
            x: x + size / 3,
            y: y + size / 5,
        },
        POINT {
            x: x + size * 4 / 5,
            y: y + size / 5,
        },
        POINT {
            x: x + size * 4 / 5,
            y: y + size * 2 / 3,
        },
    ];
    draw_polyline(dc, &points, stroke, color);
}

fn draw_sparkle(dc: HDC, center_x: i32, center_y: i32, size: i32, color: COLORREF, dpi: u32) {
    let outer = size as f64 * 0.42;
    let inner = outer * 0.24;
    let points = [
        POINT {
            x: center_x,
            y: center_y - outer.round() as i32,
        },
        POINT {
            x: center_x + inner.round() as i32,
            y: center_y - inner.round() as i32,
        },
        POINT {
            x: center_x + outer.round() as i32,
            y: center_y,
        },
        POINT {
            x: center_x + inner.round() as i32,
            y: center_y + inner.round() as i32,
        },
        POINT {
            x: center_x,
            y: center_y + outer.round() as i32,
        },
        POINT {
            x: center_x - inner.round() as i32,
            y: center_y + inner.round() as i32,
        },
        POINT {
            x: center_x - outer.round() as i32,
            y: center_y,
        },
        POINT {
            x: center_x - inner.round() as i32,
            y: center_y - inner.round() as i32,
        },
    ];
    draw_closed_outline(dc, &points, scaled(1, dpi).max(1), color);
    let tiny_x = center_x + (size as f64 * 0.30).round() as i32;
    let tiny_y = center_y - (size as f64 * 0.32).round() as i32;
    let ray = scaled(3, dpi).max(2);
    draw_line(
        dc,
        tiny_x - ray,
        tiny_y,
        tiny_x + ray,
        tiny_y,
        scaled(1, dpi).max(1),
        color,
    );
    draw_line(
        dc,
        tiny_x,
        tiny_y - ray,
        tiny_x,
        tiny_y + ray,
        scaled(1, dpi).max(1),
        color,
    );
}

fn draw_workspace_icon(dc: HDC, x: i32, y: i32, size: i32, color: COLORREF, dpi: u32) {
    let inset = (size / 7).max(1);
    let rect = RECT {
        left: x + inset,
        top: y + inset,
        right: x + size - inset,
        bottom: y + size - inset,
    };
    draw_round_rect(
        dc,
        rect,
        (size / 4).max(1),
        None,
        Some((scaled(1, dpi).max(1), color)),
    );
}

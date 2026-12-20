use crate::desktop::{App, Msg};
use crate::presentation::{Item, Node};
use iced::font::Weight;
use iced::widget::svg::{Handle as SvgHandle, Style as SvgStyle, Svg};
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::widget::{
    Id, button, column, container, keyed_column, mouse_area, pick_list, responsive, row,
    scrollable, text, text_editor,
};
use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Padding, Shadow, Theme, Vector,
};

const UI_FAMILY: &str = "Microsoft YaHei UI";
const DISPLAY_FAMILY: &str = "Segoe UI Variable";
const BASE_PAD: f32 = 27.0;
const STACK_WIDTH: f32 = 665.0;
const MIN_COLUMN_WIDTH: f32 = 330.0;

const LOGO: &[u8] = include_bytes!("icons/relay.svg");
const REPLY: &[u8] = include_bytes!("icons/reply.svg");
const SPARKLE: &[u8] = include_bytes!("icons/sparkle.svg");
const EXTERNAL: &[u8] = include_bytes!("icons/external.svg");
const SEND: &[u8] = include_bytes!("icons/send.svg");
const STOP: &[u8] = include_bytes!("icons/stop.svg");
const MINIMIZE: &[u8] = include_bytes!("icons/minimize.svg");
const MAXIMIZE: &[u8] = include_bytes!("icons/maximize.svg");
const CLOSE: &[u8] = include_bytes!("icons/close.svg");
const STATUS_IDLE: &[u8] = include_bytes!("icons/status-idle.svg");
const STATUS_ACTIVE: &[u8] = include_bytes!("icons/status-active.svg");
const WORKSPACE: &[u8] = include_bytes!("icons/workspace.svg");

#[derive(Clone, Copy)]
struct Palette {
    fg: Color,
    paper: Color,
    faint: Color,
    rule: Color,
    edge: Color,
    grey: Color,
    quiet: Color,
    ink: Color,
    accent: Color,
    plum: Color,
    lav: Color,
    blue: Color,
    dot: Color,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                fg: rgb(0xf1f2ef),
                paper: rgb(0x1e2021),
                faint: rgb(0x252729),
                rule: rgb(0x383b3e),
                edge: rgb(0x484c4e),
                grey: rgb(0xbdc3c7),
                quiet: rgb(0xa2a9af),
                ink: rgb(0xf1f2f0),
                accent: rgb(0x6ad4b5),
                plum: rgb(0xc8afff),
                lav: rgb(0x2c2736),
                blue: rgb(0x8fc2f7),
                dot: rgb(0x737981),
            }
        } else {
            Self {
                fg: rgb(0x222321),
                paper: rgb(0xffffff),
                faint: rgb(0xfafaf9),
                rule: rgb(0xe9e9e6),
                edge: rgb(0xdedfda),
                grey: rgb(0x535b60),
                quiet: rgb(0x696f73),
                ink: rgb(0x232524),
                accent: rgb(0x0b7365),
                plum: rgb(0x7250b4),
                lav: rgb(0xf6f3fc),
                blue: rgb(0x3873ad),
                dot: rgb(0xa2a8ad),
            }
        }
    }
}

fn rgb(value: u32) -> Color {
    Color::from_rgb8(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    )
}

fn alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

fn mix(first: Color, second: Color, first_percent: f32) -> Color {
    let second_percent = 1.0 - first_percent;
    Color {
        r: first.r * first_percent + second.r * second_percent,
        g: first.g * first_percent + second.g * second_percent,
        b: first.b * first_percent + second.b * second_percent,
        a: first.a * first_percent + second.a * second_percent,
    }
}

fn ui(weight: Weight) -> Font {
    Font {
        weight,
        ..Font::with_name(UI_FAMILY)
    }
}

fn display(weight: Weight) -> Font {
    Font {
        weight,
        ..Font::with_name(DISPLAY_FAMILY)
    }
}

macro_rules! bare {
    ($value:expr, $size:expr, $weight:expr, $line:expr, $wrap:expr) => {
        text($value)
            .size($size)
            .font(ui($weight))
            .line_height(LineHeight::Relative($line))
            .shaping(Shaping::Advanced)
            .wrapping($wrap)
    };
}

macro_rules! tinted {
    ($value:expr, $size:expr, $weight:expr, $color:expr, $line:expr, $wrap:expr) => {
        bare!($value, $size, $weight, $line, $wrap).color($color)
    };
}

macro_rules! copy {
    ($value:expr, $size:expr, $weight:expr, $color:expr, $line:expr) => {
        tinted!($value, $size, $weight, $color, $line, Wrapping::WordOrGlyph).width(Length::Fill)
    };
}

fn icon(bytes: &'static [u8], size: f32, color: Color) -> Svg<'static> {
    Svg::new(SvgHandle::from_memory(bytes))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_theme, _status| SvgStyle { color: Some(color) })
}

fn boxed(color: Color, radius: f32) -> impl Fn(&Theme) -> container::Style + 'static {
    move |_theme| container::Style {
        background: Some(Background::Color(color)),
        border: Border::rounded(radius),
        ..container::Style::default()
    }
}

fn framed(
    background: Color,
    border: Color,
    width: f32,
    radius: f32,
) -> impl Fn(&Theme) -> container::Style + 'static {
    move |_theme| container::Style {
        background: Some(Background::Color(background)),
        border: Border {
            color: border,
            width,
            ..Border::rounded(radius)
        },
        ..container::Style::default()
    }
}

fn rule<'a>(color: Color) -> Element<'a, Msg> {
    container("")
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(boxed(color, 0.0))
        .into()
}

fn vrule<'a>(color: Color, height: Length) -> Element<'a, Msg> {
    container("")
        .width(Length::Fixed(1.0))
        .height(height)
        .style(boxed(color, 0.0))
        .into()
}

pub(crate) fn view(app: &App) -> Element<'_, Msg> {
    let pal = Palette::new(app.dark);
    container(responsive(move |size| layout(app, pal, size.width)))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(boxed(pal.paper, 0.0))
        .into()
}

fn layout<'a>(app: &'a App, pal: Palette, width: f32) -> Element<'a, Msg> {
    let header = header(app, pal, width);
    let composer = composer(app, pal, width);
    let body = container(responsive(move |size| body_view(app, size.width, pal)))
        .width(Length::Fill)
        .height(Length::Fill);
    let mut children: Vec<(u8, Element<'_, Msg>)> = vec![(0, header)];
    if app.view.position == "start" {
        children.extend([(1, composer), (2, body.into())]);
    } else {
        children.extend([(2, body.into()), (1, composer)]);
    }
    container(
        keyed_column(children)
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn header<'a>(app: &'a App, pal: Palette, width: f32) -> Element<'a, Msg> {
    let bar = container(header_row(app, pal, width))
        .width(Length::Fill)
        .height(Length::Fixed(62.0))
        .style(boxed(pal.paper, 0.0));
    column![bar, rule(pal.rule)]
        .width(Length::Fill)
        .spacing(0)
        .into()
}

fn header_row<'a>(app: &'a App, pal: Palette, width: f32) -> Element<'a, Msg> {
    let pad = if width <= 465.0 {
        12.0
    } else if width <= 840.0 {
        18.0
    } else {
        BASE_PAD
    };
    let brand = row![
        icon(LOGO, 27.0, pal.accent),
        text("Relay")
            .size(21.0)
            .font(display(Weight::Bold))
            .color(pal.fg)
            .line_height(LineHeight::Relative(29.0 / 21.0))
            .shaping(Shaping::Advanced)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let crumb = container(tinted!(
        workspace_name(&app.scope),
        13.0,
        Weight::Normal,
        pal.grey,
        16.0 / 13.0,
        Wrapping::None
    ))
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 10.0,
    });
    let identity = row![brand, vrule(pal.edge, Length::Fixed(16.0)), crumb]
        .spacing(8)
        .align_y(Alignment::Center);
    let drag =
        mouse_area(container("").width(Length::Fill).height(Length::Fill)).on_press(Msg::Drag);
    let mut controls = Vec::new();
    if width >= 570.0 && !app.status.trim().is_empty() {
        controls.push(
            container(tinted!(
                app.status.as_str(),
                12.0,
                Weight::Normal,
                pal.quiet,
                1.5,
                Wrapping::None
            ))
            .max_width(145.0)
            .clip(true)
            .into(),
        );
    }
    if app.reconnect {
        controls.push(text_button(
            "重连",
            Msg::Reconnect,
            pal,
            ButtonKind::Reconnect,
            [5.0, 8.0],
        ));
    }
    controls.push(text_button(
        if app.history {
            "返回全局"
        } else {
            "对话"
        },
        Msg::History,
        pal,
        ButtonKind::History(app.history),
        [5.0, 8.0],
    ));
    let control_width = if width < 560.0 { 35.0 } else { 40.0 };
    for (glyph, message) in [
        (MINIMIZE, Msg::Minimize),
        (MAXIMIZE, Msg::Maximize),
        (CLOSE, Msg::Close),
    ] {
        controls.push(
            button(icon(glyph, 16.0, pal.grey))
                .on_press(message)
                .padding(8.0)
                .width(Length::Fixed(control_width))
                .height(Length::Fixed(31.0))
                .style(button_style(pal, ButtonKind::Window))
                .into(),
        );
    }
    row![
        identity,
        drag,
        row(controls).spacing(4).align_y(Alignment::Center)
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .padding([0.0, pad])
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn composer<'a>(app: &'a App, pal: Palette, width: f32) -> Element<'a, Msg> {
    let first = app.view.position == "start";
    let pad = if width <= 465.0 {
        12.0
    } else if width <= 840.0 {
        18.0
    } else {
        BASE_PAD
    };
    let top = if width <= 465.0 {
        12.0
    } else if width <= 840.0 {
        14.0
    } else {
        16.0
    };
    let bottom = if first {
        16.0
    } else if width <= 465.0 {
        12.0
    } else if width <= 840.0 {
        14.0
    } else {
        22.0
    };
    let mut children = Vec::new();
    if !app.notice.trim().is_empty() {
        children.push(copy!(app.notice.as_str(), 13.0, Weight::Normal, pal.grey, 1.5).into());
    }
    if !app.wake.trim().is_empty() {
        children.push(wake_row(app, pal));
    }
    children.push(input_card(app, pal, width));
    let panel = container(column(children).spacing(10).width(Length::Fill))
        .padding(Padding {
            top,
            right: pad,
            bottom,
            left: pad,
        })
        .width(Length::Fill);
    let mut outer: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
    if !first {
        outer.push(rule(pal.rule));
    }
    outer.push(panel.into());
    if first {
        outer.push(rule(pal.rule));
    }
    column(outer).spacing(0).width(Length::Fill).into()
}

fn wake_row<'a>(app: &'a App, pal: Palette) -> Element<'a, Msg> {
    let mut children: Vec<Element<'a, Msg>> =
        vec![copy!(app.wake.as_str(), 13.0, Weight::Normal, pal.fg, 1.5).into()];
    if app.can_allow {
        children.push(text_button(
            "允许一次",
            Msg::Allow,
            pal,
            ButtonKind::WakeAllow,
            [5.0, 9.0],
        ));
    }
    children.push(text_button(
        "取消唤醒",
        Msg::Cancel,
        pal,
        ButtonKind::WakeCancel,
        [5.0, 9.0],
    ));
    container(
        row(children)
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding([8.0, 10.0])
    .width(Length::Fill)
    .style(framed(
        mix(pal.paper, pal.accent, 0.92),
        alpha(pal.accent, 0.28),
        1.0,
        10.0,
    ))
    .into()
}

fn input_card<'a>(app: &'a App, pal: Palette, width: f32) -> Element<'a, Msg> {
    let mut parts = Vec::new();
    if !app.quote.is_empty() {
        let clear = button(icon(CLOSE, 14.0, pal.plum))
            .on_press(Msg::ClearQuote)
            .padding([3.0, 4.0])
            .style(button_style(pal, ButtonKind::Respond));
        parts.push(
            container(
                row![
                    tinted!(
                        app.quote.as_str(),
                        13.0,
                        Weight::Normal,
                        pal.plum,
                        1.5,
                        Wrapping::WordOrGlyph
                    )
                    .width(Length::Fill),
                    clear
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .padding([6.0, 9.0])
            .width(Length::Fill)
            .style(boxed(pal.lav, 9.0))
            .into(),
        );
    }
    let pad = if width <= 465.0 {
        12.0
    } else if width <= 840.0 {
        18.0
    } else {
        BASE_PAD
    };
    let inner_width = width - pad * 2.0 - 24.0;
    let actions_width = if app.busy {
        35.0 + 50.0 + 36.0
    } else {
        35.0 + 24.0
    };
    let editor_width = (inner_width - 88.0 - actions_width).max(80.0);
    let lines = editor_line_count(&app.editor.text(), editor_width);
    let editor = text_editor(&app.editor)
        .id(Id::new("composer"))
        .placeholder(app.view.placeholder.as_str())
        .on_action(Msg::Edit)
        .padding([3.0, 6.0])
        .size(15.0)
        .font(ui(Weight::Normal))
        .line_height(LineHeight::Relative(1.5))
        .height(Length::Fixed(32.0 + lines.saturating_sub(1) as f32 * 23.0))
        .style(editor_style(pal));
    let global = app
        .scopes
        .first()
        .cloned()
        .unwrap_or_else(|| "全局".to_owned());
    let selected = if app.scope.is_empty() {
        global
    } else {
        app.scope.clone()
    };
    let scope = pick_list(app.scopes.as_slice(), Some(selected), Msg::Scope)
        .width(Length::Shrink)
        .padding([6.0, 8.0])
        .text_size(12.0)
        .text_line_height(LineHeight::Relative(1.5))
        .font(ui(Weight::Normal))
        .text_shaping(Shaping::Advanced)
        .style(pick_style(pal));
    let mut write: Vec<Element<'a, Msg>> = vec![
        editor.into(),
        container(scope).max_width(140.0).clip(true).into(),
    ];
    if app.busy {
        write.push(
            button(icon(STOP, 16.0, pal.ink))
                .on_press(Msg::Stop)
                .padding(9.0)
                .width(Length::Fixed(35.0))
                .height(Length::Fixed(35.0))
                .style(button_style(pal, ButtonKind::Stop))
                .into(),
        );
        let mut correction = button(bare!("纠正", 12.0, Weight::Medium, 1.5, Wrapping::None))
            .padding([0.0, 11.0])
            .height(Length::Fixed(35.0))
            .style(button_style(pal, ButtonKind::Primary(app.can_send)));
        if app.can_send {
            correction = correction.on_press(Msg::Send);
        }
        write.push(correction.into());
    } else {
        let mut send = button(icon(
            SEND,
            19.0,
            if app.can_send { pal.paper } else { pal.quiet },
        ))
        .padding(8.0)
        .width(Length::Fixed(35.0))
        .height(Length::Fixed(35.0))
        .style(button_style(pal, ButtonKind::Primary(app.can_send)));
        if app.can_send {
            send = send.on_press(Msg::Send);
        }
        write.push(send.into());
    }
    parts.push(
        row(write)
            .spacing(12.0)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into(),
    );
    container(column(parts).spacing(10).width(Length::Fill))
        .padding(11.0)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(pal.paper)),
            border: Border {
                color: pal.edge,
                width: 1.0,
                ..Border::rounded(15.0)
            },
            shadow: Shadow {
                color: Color {
                    r: 0.09,
                    g: 0.10,
                    b: 0.125,
                    a: 0.031,
                },
                offset: Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            ..container::Style::default()
        })
        .into()
}

fn editor_line_count(text: &str, width: f32) -> usize {
    let mut total = 0usize;
    for line in text.split('\n') {
        let units: f32 = line
            .chars()
            .filter(|character| *character != '\r')
            .map(|character| if character.is_ascii() { 0.56 } else { 1.0 })
            .sum();
        total += ((units * 15.0 / width.max(80.0)).ceil() as usize).max(1);
    }
    total.clamp(1, 4)
}

fn body_view<'a>(app: &'a App, width: f32, pal: Palette) -> Element<'a, Msg> {
    let pad = body_pad(width);
    let inner = if app.history {
        let empty = app.transcript.trim().is_empty();
        container(copy!(
            if empty {
                "暂无对话"
            } else {
                app.transcript.as_str()
            },
            14.0,
            Weight::Normal,
            if empty { pal.quiet } else { pal.fg },
            1.65
        ))
        .padding(Padding {
            top: 22.0,
            right: pad,
            bottom: 18.0,
            left: pad,
        })
        .width(Length::Fill)
        .into()
    } else if app.view.nodes.is_empty() {
        container(tinted!(
            "暂无内容",
            13.0,
            Weight::Normal,
            pal.quiet,
            1.65,
            Wrapping::WordOrGlyph
        ))
        .padding(Padding {
            top: 22.0,
            right: pad,
            bottom: 12.0,
            left: pad,
        })
        .width(Length::Fill)
        .into()
    } else {
        stack_nodes(&app.view.nodes, width, pal)
    };
    let bar = scrollable::Scrollbar::new()
        .width(5.0)
        .scroller_width(3.0)
        .margin(2.0);
    container(
        scrollable(inner)
            .direction(scrollable::Direction::Vertical(bar))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(scroll_style(pal)),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn body_pad(width: f32) -> f32 {
    if width <= 840.0 { 18.0 } else { BASE_PAD }
}

fn stack_nodes<'a>(nodes: &'a [Node], width: f32, pal: Palette) -> Element<'a, Msg> {
    let mut children = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        if index > 0
            && matches!(nodes[index - 1], Node::Section { .. })
            && matches!(node, Node::Section { .. })
        {
            children.push(rule(pal.rule));
        }
        children.push(node_view(node, width, pal));
    }
    column(children).spacing(0).width(Length::Fill).into()
}

fn node_view<'a>(node: &'a Node, width: f32, pal: Palette) -> Element<'a, Msg> {
    match node {
        Node::Text { text: value } => column![
            container(copy!(value.as_str(), 14.0, Weight::Normal, pal.fg, 1.65))
                .padding([15.0, BASE_PAD])
                .width(Length::Fill)
                .style(boxed(pal.faint, 0.0)),
            rule(pal.rule)
        ]
        .spacing(0)
        .width(Length::Fill)
        .into(),
        Node::Columns { children, weights } => columns_view(children, weights, width, pal),
        Node::Section {
            title,
            dense,
            entries,
        } => section_view(title, *dense, entries, width, pal),
    }
}

fn columns_view<'a>(
    children: &'a [Node],
    weights: &'a [u32],
    width: f32,
    pal: Palette,
) -> Element<'a, Msg> {
    if children.is_empty() {
        return container("").width(Length::Fill).into();
    }
    let units: Vec<u32> = if weights.len() == children.len() {
        weights.iter().map(|weight| (*weight).max(1)).collect()
    } else {
        vec![1; children.len()]
    };
    let total: u32 = units.iter().sum::<u32>().max(1);
    let horizontal = width >= STACK_WIDTH
        && children.len() > 1
        && units
            .iter()
            .all(|weight| width * *weight as f32 / total as f32 >= MIN_COLUMN_WIDTH);
    let mut layout = Vec::new();
    for (index, child) in children.iter().enumerate() {
        let separator = index > 0
            && matches!(children[index - 1], Node::Section { .. })
            && matches!(child, Node::Section { .. });
        if horizontal {
            if separator {
                layout.push(vrule(pal.rule, Length::Fill));
            }
            let child_width = width * units[index] as f32 / total as f32;
            layout.push(
                container(node_view(child, child_width, pal))
                    .width(Length::FillPortion(units[index] as u16))
                    .into(),
            );
        } else {
            if separator {
                layout.push(rule(pal.rule));
            }
            layout.push(node_view(child, width, pal));
        }
    }
    if horizontal {
        row(layout)
            .spacing(0)
            .align_y(Alignment::Start)
            .width(Length::Fill)
            .into()
    } else {
        column(layout).spacing(0).width(Length::Fill).into()
    }
}

fn section_view<'a>(
    title: &'a str,
    dense: bool,
    entries: &'a [Item],
    width: f32,
    pal: Palette,
) -> Element<'a, Msg> {
    let pad = body_pad(width);
    let compact = dense && width > STACK_WIDTH;
    let heading = row![
        tinted!(
            title,
            17.0,
            Weight::Bold,
            pal.fg,
            1.55,
            Wrapping::WordOrGlyph
        ),
        tinted!(
            entries.len().to_string(),
            13.0,
            Weight::Medium,
            pal.quiet,
            1.55,
            Wrapping::None
        )
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let mut children: Vec<Element<'a, Msg>> = vec![
        container(heading)
            .padding([0.0, 0.0, 3.0, 0.0])
            .width(Length::Fill)
            .into(),
    ];
    if entries.is_empty() {
        children.push(
            container(tinted!(
                "暂无内容",
                13.0,
                Weight::Normal,
                pal.quiet,
                1.65,
                Wrapping::WordOrGlyph
            ))
            .padding([4.0, 0.0, 6.0, 0.0])
            .into(),
        );
    }
    for (index, item) in entries.iter().enumerate() {
        if index > 0 && !item.proposal && !entries[index - 1].proposal {
            children.push(rule(pal.rule));
        }
        if item.proposal {
            children.push(proposal_view(item, compact, pal));
        } else {
            children.push(
                container(item_row(item, dense, compact, width, pad, pal))
                    .padding([if dense { 10.0 } else { 16.0 }, 0.0])
                    .width(Length::Fill)
                    .into(),
            );
        }
    }
    container(column(children).spacing(0).width(Length::Fill))
        .padding(Padding {
            top: if width <= 840.0 { 16.0 } else { 22.0 },
            right: pad,
            bottom: if width <= 840.0 { 10.0 } else { 12.0 },
            left: pad,
        })
        .width(Length::Fill)
        .into()
}

fn item_row<'a>(
    item: &'a Item,
    dense: bool,
    compact: bool,
    width: f32,
    pad: f32,
    pal: Palette,
) -> Element<'a, Msg> {
    let status = container(icon(
        if item.active {
            STATUS_ACTIVE
        } else {
            STATUS_IDLE
        },
        16.0,
        if item.active { pal.accent } else { pal.dot },
    ))
    .padding([4.0, 0.0, 0.0, 0.0]);
    let main = if compact {
        compact_wide_item(item, pal)
    } else if dense {
        compact_narrow_item(item, pal)
    } else {
        regular_item(item, width - pad * 2.0 - 27.0, pal)
    };
    row![status, main]
        .spacing(if dense { 10.0 } else { 11.0 })
        .align_y(Alignment::Start)
        .width(Length::Fill)
        .into()
}

fn item_body<'a>(
    item: &'a Item,
    title: f32,
    desc_top: f32,
    suggestion_top: f32,
    pal: Palette,
) -> Element<'a, Msg> {
    let mut parts: Vec<Element<'a, Msg>> = vec![title_button(item, title, pal)];
    if !item.text.is_empty() {
        parts.push(
            container(copy!(
                item.text.as_str(),
                13.0,
                Weight::Normal,
                pal.grey,
                1.65
            ))
            .padding([desc_top, 0.0, 0.0, 0.0])
            .width(Length::Fill)
            .into(),
        );
    }
    if !item.suggestion.is_empty() {
        parts.push(suggestion_block(item, suggestion_top, pal));
    }
    column(parts).spacing(0).width(Length::Fill).into()
}

fn regular_item<'a>(item: &'a Item, main_width: f32, pal: Palette) -> Element<'a, Msg> {
    let content = item_body(item, 15.0, 5.0, 9.0, pal);
    column![content, meta_block(item, main_width, pal)]
        .spacing(0)
        .width(Length::Fill)
        .into()
}

fn compact_narrow_item<'a>(item: &'a Item, pal: Palette) -> Element<'a, Msg> {
    let mut parts: Vec<Element<'a, Msg>> = vec![
        container(workspace_button(item, pal)).clip(true).into(),
        item_body(item, 14.0, 2.0, 4.0, pal),
    ];
    if let Some(links) = link_row(item, pal) {
        parts.push(container(links).padding([4.0, 0.0, 0.0, 0.0]).into());
    }
    column(parts)
        .spacing(4)
        .align_x(Alignment::Start)
        .width(Length::Fill)
        .into()
}

fn compact_wide_item<'a>(item: &'a Item, pal: Palette) -> Element<'a, Msg> {
    let mut parts: Vec<Element<'a, Msg>> = vec![
        container(workspace_button(item, pal))
            .width(Length::Fixed(80.0))
            .clip(true)
            .into(),
        item_body(item, 14.0, 2.0, 4.0, pal),
    ];
    if let Some(links) = link_row(item, pal) {
        parts.push(links);
    }
    row(parts)
        .spacing(12)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}

fn title_button<'a>(item: &'a Item, size: f32, pal: Palette) -> Element<'a, Msg> {
    button(
        bare!(
            item.title.as_str(),
            size,
            Weight::Bold,
            1.55,
            Wrapping::WordOrGlyph
        )
        .width(Length::Fill),
    )
    .on_press(Msg::Quote {
        workspace: item.workspace.clone(),
        id: item.id.clone(),
        label: item.title.clone(),
    })
    .padding(0.0)
    .width(Length::Fill)
    .style(button_style(pal, ButtonKind::Title))
    .into()
}

fn meta_block<'a>(item: &'a Item, main_width: f32, pal: Palette) -> Element<'a, Msg> {
    let project = workspace_button(item, pal);
    let Some(links) = link_row(item, pal) else {
        return container(project).padding([8.0, 0.0, 0.0, 0.0]).into();
    };
    let body: Element<'a, Msg> = if main_width < 440.0 {
        column![project, links]
            .spacing(6)
            .align_x(Alignment::Start)
            .into()
    } else {
        row![
            project,
            container(links).width(Length::Fill).align_x(Alignment::End)
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    };
    container(body)
        .padding([9.0, 0.0, 0.0, 0.0])
        .width(Length::Fill)
        .into()
}

fn workspace_button<'a>(item: &'a Item, pal: Palette) -> Element<'a, Msg> {
    let label = workspace_name(&item.workspace);
    let color = if stable_hash(label) & 1 == 0 {
        pal.blue
    } else {
        pal.accent
    };
    button(
        row![
            icon(WORKSPACE, 14.0, color),
            bare!(label, 12.0, Weight::Medium, 20.0 / 12.0, Wrapping::None)
        ]
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .on_press(Msg::Scope(item.workspace.clone()))
    .padding(0.0)
    .style(button_style(pal, ButtonKind::Project))
    .into()
}

fn link_row<'a>(item: &'a Item, pal: Palette) -> Option<Element<'a, Msg>> {
    if item.links.is_empty() {
        return None;
    }
    let mut buttons = Vec::new();
    for link in &item.links {
        buttons.push(
            button(
                row![
                    bare!(
                        link.label.as_str(),
                        12.0,
                        Weight::Medium,
                        19.0 / 12.0,
                        Wrapping::None
                    ),
                    icon(EXTERNAL, 13.0, pal.grey)
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .on_press(Msg::External {
                workspace: item.workspace.clone(),
                item: item.id.clone(),
                id: link.id.clone(),
                label: link.label.clone(),
            })
            .padding([3.0, 8.0])
            .style(button_style(pal, ButtonKind::External))
            .into(),
        );
    }
    Some(
        row(buttons)
            .spacing(5)
            .align_y(Alignment::Center)
            .wrap()
            .into(),
    )
}

fn suggestion_block<'a>(item: &'a Item, top: f32, pal: Palette) -> Element<'a, Msg> {
    let message = Msg::Quote {
        workspace: item.workspace.clone(),
        id: item.id.clone(),
        label: format!("{} · {}", item.title, item.suggestion),
    };
    let content = row![
        tinted!("建议", 12.0, Weight::Medium, pal.plum, 1.6, Wrapping::None),
        copy!(
            item.suggestion.as_str(),
            13.0,
            Weight::Normal,
            pal.grey,
            1.6
        ),
        respond_button(message, pal)
    ]
    .spacing(6)
    .align_y(Alignment::Start)
    .width(Length::Fill);
    container(
        row![vrule(mix(pal.plum, pal.paper, 0.39), Length::Fill), content]
            .spacing(11)
            .align_y(Alignment::Start)
            .width(Length::Fill),
    )
    .padding([top, 0.0, 0.0, 0.0])
    .width(Length::Fill)
    .into()
}

fn respond_button<'a>(message: Msg, pal: Palette) -> Element<'a, Msg> {
    button(
        row![
            icon(REPLY, 14.0, pal.plum),
            bare!("聊聊", 12.0, Weight::Normal, 1.5, Wrapping::None)
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .on_press(message)
    .padding([3.0, 4.0])
    .style(button_style(pal, ButtonKind::Respond))
    .into()
}

fn proposal_view<'a>(item: &'a Item, compact: bool, pal: Palette) -> Element<'a, Msg> {
    let by = row![
        icon(SPARKLE, 17.0, pal.plum),
        tinted!(
            "主动建议",
            12.0,
            Weight::Semibold,
            pal.plum,
            20.0 / 12.0,
            Wrapping::None
        )
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    let respond = respond_button(
        Msg::Quote {
            workspace: item.workspace.clone(),
            id: item.id.clone(),
            label: item.title.clone(),
        },
        pal,
    );
    let mut idea: Vec<Element<'a, Msg>> = vec![
        tinted!(
            item.title.as_str(),
            14.0,
            Weight::Normal,
            pal.ink,
            1.7,
            Wrapping::WordOrGlyph
        )
        .width(Length::Fill)
        .into(),
    ];
    if !item.text.is_empty() {
        idea.push(
            container(copy!(
                item.text.as_str(),
                13.0,
                Weight::Normal,
                pal.grey,
                1.6
            ))
            .padding([3.0, 0.0, 0.0, 0.0])
            .width(Length::Fill)
            .into(),
        );
    }
    let idea = column(idea).spacing(0).width(Length::Fill);
    let card = if compact {
        container(
            row![by, idea, respond]
                .spacing(14)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        )
        .padding([10.0, 12.0])
    } else {
        container(
            column![
                row![
                    by,
                    container(respond)
                        .width(Length::Fill)
                        .align_x(Alignment::End)
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
                container(idea)
                    .padding([5.0, 0.0, 0.0, 0.0])
                    .width(Length::Fill)
            ]
            .spacing(0)
            .width(Length::Fill),
        )
        .padding([13.0, 15.0, 14.0, 15.0])
    }
    .width(Length::Fill)
    .style(boxed(pal.lav, 12.0));
    container(card)
        .padding(if compact {
            [5.0, 0.0, 10.0, 0.0]
        } else {
            [11.0, 0.0, 13.0, 0.0]
        })
        .width(Length::Fill)
        .into()
}

fn workspace_name(workspace: &str) -> &str {
    if workspace.is_empty() {
        "全局"
    } else {
        workspace
    }
}

fn stable_hash(name: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Reconnect,
    History(bool),
    Project,
    External,
    Respond,
    Title,
    Primary(bool),
    Stop,
    WakeAllow,
    WakeCancel,
    Window,
}

fn button_style(
    pal: Palette,
    kind: ButtonKind,
) -> impl Fn(&Theme, button::Status) -> button::Style + 'static {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let pressed = matches!(status, button::Status::Pressed);
        let (background, text_color, border) = match kind {
            ButtonKind::Project | ButtonKind::Window | ButtonKind::WakeCancel => (
                hovered.then(|| Background::Color(alpha(pal.accent, 0.07))),
                if hovered { pal.accent } else { pal.grey },
                Border::rounded(7.0),
            ),
            ButtonKind::Reconnect => (
                Some(Background::Color(alpha(
                    pal.accent,
                    if hovered { 0.13 } else { 0.07 },
                ))),
                pal.accent,
                Border {
                    color: alpha(pal.accent, 0.25),
                    width: 1.0,
                    ..Border::rounded(7.0)
                },
            ),
            ButtonKind::History(active) => (
                (hovered || active).then(|| {
                    Background::Color(alpha(pal.accent, if hovered { 0.12 } else { 0.08 }))
                }),
                if hovered || active {
                    pal.accent
                } else {
                    pal.grey
                },
                Border::rounded(7.0),
            ),
            ButtonKind::External => (
                Some(Background::Color(if pressed {
                    alpha(pal.accent, 0.08)
                } else {
                    pal.paper
                })),
                if hovered { pal.accent } else { pal.grey },
                Border {
                    color: if hovered { pal.accent } else { pal.edge },
                    width: 1.0,
                    ..Border::rounded(7.0)
                },
            ),
            ButtonKind::Respond => (
                hovered
                    .then(|| Background::Color(alpha(pal.plum, if pressed { 0.16 } else { 0.10 }))),
                pal.plum,
                Border::rounded(7.0),
            ),
            ButtonKind::Title => (
                hovered.then(|| {
                    Background::Color(alpha(pal.accent, if pressed { 0.09 } else { 0.04 }))
                }),
                if hovered { pal.accent } else { pal.ink },
                Border::rounded(6.0),
            ),
            ButtonKind::Primary(enabled) if !enabled => (
                Some(Background::Color(pal.edge)),
                pal.quiet,
                Border::rounded(10.0),
            ),
            ButtonKind::Primary(_) => (
                Some(Background::Color(if hovered {
                    pal.accent
                } else {
                    pal.ink
                })),
                pal.paper,
                Border::rounded(10.0),
            ),
            ButtonKind::Stop => (
                Some(Background::Color(if hovered {
                    alpha(pal.accent, 0.10)
                } else {
                    pal.faint
                })),
                if hovered { pal.accent } else { pal.ink },
                Border {
                    color: pal.edge,
                    width: 1.0,
                    ..Border::rounded(10.0)
                },
            ),
            ButtonKind::WakeAllow => (
                Some(Background::Color(if hovered {
                    mix(pal.accent, pal.ink, 0.12)
                } else {
                    pal.accent
                })),
                pal.paper,
                Border::rounded(8.0),
            ),
        };
        button::Style {
            background,
            text_color,
            border,
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

fn text_button<'a>(
    label: &'a str,
    message: Msg,
    pal: Palette,
    kind: ButtonKind,
    padding: [f32; 2],
) -> Element<'a, Msg> {
    button(bare!(label, 12.0, Weight::Medium, 1.5, Wrapping::None))
        .on_press(message)
        .padding(padding)
        .style(button_style(pal, kind))
        .into()
}

fn pick_style(pal: Palette) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style + 'static {
    move |_theme, status| pick_list::Style {
        background: Background::Color(pal.faint),
        text_color: if matches!(
            status,
            pick_list::Status::Hovered | pick_list::Status::Opened
        ) {
            pal.accent
        } else {
            pal.grey
        },
        placeholder_color: pal.quiet,
        handle_color: pal.grey,
        border: Border::rounded(8.0),
    }
}

fn editor_style(
    pal: Palette,
) -> impl Fn(&Theme, text_editor::Status) -> text_editor::Style + 'static {
    move |_theme, status| text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border {
            color: if matches!(status, text_editor::Status::Focused { .. }) {
                pal.accent
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            ..Border::rounded(8.0)
        },
        placeholder: pal.quiet,
        value: pal.fg,
        selection: alpha(pal.accent, 0.24),
    }
}

fn scroll_style(
    pal: Palette,
) -> impl Fn(&Theme, scrollable::Status) -> scrollable::Style + 'static {
    move |theme, status| {
        let mut style = scrollable::default(theme, status);
        let rail = scrollable::Rail {
            background: None,
            border: Border::default(),
            scroller: scrollable::Scroller {
                background: Background::Color(alpha(pal.quiet, 0.32)),
                border: Border::rounded(2.0),
            },
        };
        style.container = container::Style::default();
        style.vertical_rail = rail.clone();
        style.horizontal_rail = rail;
        style.gap = None;
        style
    }
}

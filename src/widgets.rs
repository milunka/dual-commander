//! Small GPUI building blocks shared by the main window, the dialogs and the
//! Lister: painting helpers for custom-drawn areas (file lists, the command
//! line, the viewer), a text-field painter, and simple widgets made of divs
//! (buttons, check boxes, popup menus, modal frames, progress bars, tooltips).

use crate::text_field::TextField;
use crate::theme::Colors;
use gpui::prelude::*;
use gpui::{
    anchored, canvas, deferred, div, fill, point, px, AnyView, Bounds, ContentMask, Context, Corners, Div, ElementId,
    Font, Hsla, MouseButton, PathBuilder, Pixels, Point, ShapedLine, SharedString, Stateful, TextAlign, TextRun,
    UnderlineStyle, Window,
};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::OnceLock;

/// The platform's UI font.
pub const UI_FONT: &str = ".SystemUIFont";

static MONO: OnceLock<SharedString> = OnceLock::new();

/// Pick the monospace font once, from the fonts installed on this system.
pub fn init_fonts(cx: &gpui::App) {
    let names = cx.text_system().all_font_names();
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["Menlo", "SF Mono", "Monaco", "Courier New"]
    } else if cfg!(windows) {
        &["Cascadia Mono", "Consolas", "Lucida Console", "Courier New"]
    } else {
        &[
            "DejaVu Sans Mono",
            "Ubuntu Mono",
            "Noto Sans Mono",
            "Liberation Mono",
            "Fira Mono",
            "Source Code Pro",
            "Cascadia Mono",
            "monospace",
        ]
    };
    let pick = candidates
        .iter()
        .find(|c| names.iter().any(|n| n.eq_ignore_ascii_case(c)))
        .copied()
        .unwrap_or(candidates[0]);
    let _ = MONO.set(pick.into());
}

pub fn ui_font() -> Font {
    gpui::font(UI_FONT)
}

pub fn mono_font() -> Font {
    gpui::font(MONO.get().cloned().unwrap_or_else(|| "monospace".into()))
}

/// Height of a list row for font size `fs`.
pub fn row_height(fs: f32) -> f32 {
    (fs * 1.25).round() + 5.0
}

// ------------------------------------------------------------------ painting

/// Shape one line of text (control characters are shown as spaces).
pub fn shape(window: &Window, text: &str, font: &Font, size: f32, color: Hsla) -> ShapedLine {
    let clean: SharedString = if text.contains(|c: char| c.is_control()) {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .into()
    } else {
        SharedString::from(text.to_string())
    };
    let run = TextRun {
        len: clean.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(clean, px(size), &[run], None)
}

/// Width of `text` in pixels.
pub fn text_width(window: &Window, text: &str, font: &Font, size: f32) -> f32 {
    f32::from(shape(window, text, font, size, gpui::black()).width())
}

/// Width of one character (`ch`) of a font.
pub fn char_width(window: &Window, font: &Font, size: f32, ch: char) -> f32 {
    text_width(window, &ch.to_string().repeat(10), font, size) / 10.0
}

/// Paint `line` with its line box's top-left corner at `pos`, vertically centred in `line_h`.
pub fn paint_line(window: &mut Window, cx: &mut gpui::App, line: &ShapedLine, pos: Point<Pixels>, line_h: f32) {
    let _ = line.paint(pos, px(line_h), TextAlign::Left, None, window, cx);
}

/// Paint text left-aligned at `x`, in the row starting at `y` of height `line_h`.
#[allow(clippy::too_many_arguments)]
pub fn text(
    window: &mut Window,
    cx: &mut gpui::App,
    s: &str,
    x: f32,
    y: f32,
    line_h: f32,
    font: &Font,
    size: f32,
    color: Hsla,
) -> f32 {
    let line = shape(window, s, font, size, color);
    let w = f32::from(line.width());
    paint_line(window, cx, &line, point(px(x), px(y)), line_h);
    w
}

/// Paint text right-aligned so it ends at `right`.
#[allow(clippy::too_many_arguments)]
pub fn text_right(
    window: &mut Window,
    cx: &mut gpui::App,
    s: &str,
    right: f32,
    y: f32,
    line_h: f32,
    font: &Font,
    size: f32,
    color: Hsla,
) {
    let line = shape(window, s, font, size, color);
    let x = right - f32::from(line.width());
    paint_line(window, cx, &line, point(px(x), px(y)), line_h);
}

/// Paint (possibly multi-line) text centred in `b`.
pub fn text_centered(
    window: &mut Window,
    cx: &mut gpui::App,
    s: &str,
    b: Bounds<Pixels>,
    font: &Font,
    size: f32,
    color: Hsla,
) {
    let lines: Vec<&str> = s.split('\n').collect();
    let lh = (size * 1.4).round();
    let total = lh * lines.len() as f32;
    let top = f32::from(b.origin.y) + (f32::from(b.size.height) - total) / 2.0;
    let cx_mid = f32::from(b.origin.x) + f32::from(b.size.width) / 2.0;
    for (i, l) in lines.iter().enumerate() {
        let line = shape(window, l, font, size, color);
        let x = cx_mid - f32::from(line.width()) / 2.0;
        paint_line(window, cx, &line, point(px(x), px(top + i as f32 * lh)), lh);
    }
}

pub fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), gpui::size(px(w.max(0.0)), px(h.max(0.0))))
}

pub fn fill_rect(window: &mut Window, b: Bounds<Pixels>, color: Hsla) {
    window.paint_quad(fill(b, color));
}

pub fn fill_rounded(window: &mut Window, b: Bounds<Pixels>, r: f32, color: Hsla) {
    window.paint_quad(fill(b, color).corner_radii(Corners::all(px(r))));
}

/// A rectangle outline `w` pixels wide, inside `b`.
pub fn stroke_rect(window: &mut Window, b: Bounds<Pixels>, w: f32, color: Hsla) {
    window.paint_quad(gpui::quad(
        b,
        Corners::default(),
        gpui::transparent_black(),
        px(w),
        color,
        gpui::BorderStyle::Solid,
    ));
}

pub fn stroke_rounded(window: &mut Window, b: Bounds<Pixels>, w: f32, r: f32, color: Hsla) {
    window.paint_quad(gpui::quad(
        b,
        Corners::all(px(r)),
        gpui::transparent_black(),
        px(w),
        color,
        gpui::BorderStyle::Solid,
    ));
}

pub fn vline(window: &mut Window, x: f32, y0: f32, y1: f32, w: f32, color: Hsla) {
    fill_rect(window, bounds(x - w / 2.0, y0, w, y1 - y0), color);
}

/// A straight line of width `w` (any direction).
pub fn line(window: &mut Window, a: (f32, f32), b: (f32, f32), w: f32, color: Hsla) {
    let mut p = PathBuilder::stroke(px(w));
    p.move_to(point(px(a.0), px(a.1)));
    p.line_to(point(px(b.0), px(b.1)));
    if let Ok(path) = p.build() {
        window.paint_path(path, color);
    }
}

/// Run `f` with painting clipped to `b`.
pub fn clipped<R>(window: &mut Window, b: Bounds<Pixels>, f: impl FnOnce(&mut Window) -> R) -> R {
    window.with_content_mask(Some(ContentMask { bounds: b }), f)
}

pub fn x(b: &Bounds<Pixels>) -> f32 {
    f32::from(b.origin.x)
}
pub fn y(b: &Bounds<Pixels>) -> f32 {
    f32::from(b.origin.y)
}
pub fn w(b: &Bounds<Pixels>) -> f32 {
    f32::from(b.size.width)
}
pub fn h(b: &Bounds<Pixels>) -> f32 {
    f32::from(b.size.height)
}
pub fn contains(b: &Bounds<Pixels>, p: Point<Pixels>) -> bool {
    b.contains(&p)
}

// ------------------------------------------------------------------ text field painter

/// What a text field paints (a snapshot taken at render time).
#[derive(Clone)]
pub struct FieldLook {
    pub text: String,
    pub sel: Range<usize>,
    pub caret: usize,
    pub marked: Option<Range<usize>>,
    pub focused: bool,
    pub placeholder: String,
    pub font: Font,
    pub size: f32,
    pub color: Hsla,
    pub dim: Hsla,
    pub sel_bg: Hsla,
}

impl FieldLook {
    pub fn new(f: &TextField, focused: bool, c: &Colors, font: Font, size: f32) -> FieldLook {
        FieldLook {
            text: f.text.clone(),
            sel: f.selection(),
            caret: f.head,
            marked: f.marked.clone(),
            focused,
            placeholder: String::new(),
            font,
            size,
            color: c.text,
            dim: c.text_dim,
            sel_bg: c.selection_bg,
        }
    }

    pub fn placeholder(mut self, p: &str) -> Self {
        self.placeholder = p.into();
        self
    }
}

/// Horizontal scroll that keeps the caret visible in a field `width` wide.
fn field_scroll(caret_x: f32, text_w: f32, width: f32) -> f32 {
    if text_w <= width || caret_x < width - 8.0 {
        0.0
    } else {
        (caret_x - width + 8.0).min(text_w - width + 8.0).max(0.0)
    }
}

/// Paint a field's text, selection and caret into `b` (no background).
pub fn paint_field(window: &mut Window, cx: &mut gpui::App, look: &FieldLook, b: Bounds<Pixels>) {
    let lh = h(&b);
    if look.text.is_empty() && !look.placeholder.is_empty() && !look.focused {
        text(
            window,
            cx,
            &look.placeholder,
            x(&b),
            y(&b),
            lh,
            &look.font,
            look.size,
            look.dim,
        );
    }
    let line = field_line(window, look);
    let caret_x = f32::from(line.x_for_index(look.caret.min(look.text.len())));
    let scroll = field_scroll(caret_x, f32::from(line.width()), w(&b));
    let x0 = x(&b) - scroll;
    clipped(window, b, |window| {
        if look.focused && !look.sel.is_empty() {
            let a = f32::from(line.x_for_index(look.sel.start));
            let e = f32::from(line.x_for_index(look.sel.end));
            fill_rect(window, bounds(x0 + a, y(&b) + 1.0, e - a, lh - 2.0), look.sel_bg);
        }
        paint_line(window, cx, &line, point(px(x0), b.origin.y), lh);
        if look.focused {
            fill_rect(window, bounds(x0 + caret_x, y(&b) + 2.0, 1.5, lh - 4.0), look.color);
        }
    });
}

fn field_line(window: &Window, look: &FieldLook) -> ShapedLine {
    let text: SharedString = look.text.replace(|c: char| c.is_control(), " ").into();
    let base = TextRun {
        len: text.len(),
        font: look.font.clone(),
        color: look.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = match &look.marked {
        Some(m) if m.end <= text.len() && m.start < m.end => {
            let mut v = Vec::new();
            if m.start > 0 {
                v.push(TextRun {
                    len: m.start,
                    ..base.clone()
                });
            }
            v.push(TextRun {
                len: m.end - m.start,
                underline: Some(UnderlineStyle {
                    color: Some(look.color),
                    thickness: px(1.0),
                    wavy: false,
                }),
                ..base.clone()
            });
            if m.end < text.len() {
                v.push(TextRun {
                    len: text.len() - m.end,
                    ..base
                });
            }
            v
        }
        _ => vec![base],
    };
    window.text_system().shape_line(text, px(look.size), &runs, None)
}

/// Byte offset in the field's text closest to window x-coordinate `px_x`.
pub fn field_index_at(window: &Window, look: &FieldLook, b: Bounds<Pixels>, px_x: f32) -> usize {
    let line = field_line(window, look);
    let caret_x = f32::from(line.x_for_index(look.caret.min(look.text.len())));
    let scroll = field_scroll(caret_x, f32::from(line.width()), w(&b));
    line.closest_index_for_x(px(px_x - x(&b) + scroll)).min(look.text.len())
}

/// Screen position of the caret (for the IME candidate window).
pub fn field_caret_bounds(window: &Window, look: &FieldLook, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let line = field_line(window, look);
    let caret_x = f32::from(line.x_for_index(look.caret.min(look.text.len())));
    let scroll = field_scroll(caret_x, f32::from(line.width()), w(&b));
    bounds(x(&b) + caret_x - scroll, y(&b), 2.0, h(&b))
}

/// A text field box: background, border, and the field painted inside.
/// `on_bounds` receives the text area's bounds every frame (for mouse clicks
/// and the IME); the caller adds the mouse handlers.
pub fn field_box(
    id: impl Into<ElementId>,
    look: FieldLook,
    c: &Colors,
    on_bounds: impl Fn(Bounds<Pixels>, &FieldLook, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let lh = (look.size * 1.4).round() + 2.0;
    let border = if look.focused { c.accent } else { c.widget_border };
    div()
        .id(id)
        .h(px(lh + 4.0))
        .w_full()
        .px(px(4.0))
        .py(px(2.0))
        .bg(c.panel_bg)
        .border_1()
        .border_color(border)
        .rounded(px(2.0))
        .cursor(gpui::CursorStyle::IBeam)
        .child(
            canvas(
                move |_, _, _| (),
                move |b, _, window, cx| {
                    paint_field(window, cx, &look, b);
                    on_bounds(b, &look, window, cx);
                },
            )
            .size_full(),
        )
}

// ------------------------------------------------------------------ widgets

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, c: &Colors, enabled: bool) -> Stateful<Div> {
    let hover = c.widget_hover;
    let d = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .py(px(3.0))
        .min_w(px(60.0))
        .bg(c.widget_bg)
        .border_1()
        .border_color(c.widget_border)
        .rounded(px(3.0))
        .child(label.into());
    if enabled {
        d.cursor_pointer().hover(move |s| s.bg(hover))
    } else {
        d.text_color(c.text_dim)
    }
}

/// A small flat button (tool-bar style).
pub fn small_button(id: impl Into<ElementId>, label: impl Into<SharedString>, c: &Colors, on: bool) -> Stateful<Div> {
    let hover = c.widget_hover;
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(3.0))
        .when(on, |d| d.bg(c.accent).text_color(c.accent_text))
        .when(!on, |d| d.bg(c.widget_bg))
        .border_1()
        .border_color(c.widget_border)
        .cursor_pointer()
        .hover(move |s| if on { s } else { s.bg(hover) })
        .child(label.into())
}

/// A panel tab, with only the active tab merging into the content below.
pub fn tab(id: impl Into<ElementId>, label: impl Into<SharedString>, c: &Colors, active: bool) -> Stateful<Div> {
    let hover = c.widget_hover;
    div()
        .id(id)
        .flex()
        .items_center()
        .px(px(7.0))
        .py(px(2.0))
        .rounded_t(px(4.0))
        .border_1()
        .border_color(c.widget_border)
        .when(active, |d| d.bg(c.panel_bg).text_color(c.text).border_b_0())
        .when(!active, |d| d.bg(c.widget_bg))
        .cursor_pointer()
        .hover(move |d| if active { d } else { d.bg(hover) })
        .child(label.into())
}

pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    focused: bool,
    c: &Colors,
) -> Stateful<Div> {
    let mark = if checked { "✓" } else { "" };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .child(
            div()
                .size(px(15.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(c.panel_bg)
                .border_1()
                .border_color(if focused { c.accent } else { c.widget_border })
                .rounded(px(2.0))
                .text_size(px(12.0))
                .child(mark),
        )
        .child(div().when(focused, |d| d.underline()).child(label.into()))
}

pub fn radio(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, c: &Colors) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .cursor_pointer()
        .child(
            div()
                .size(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(c.panel_bg)
                .border_1()
                .border_color(c.widget_border)
                .rounded_full()
                .child(div().size(px(6.0)).rounded_full().when(on, |d| d.bg(c.text))),
        )
        .child(label.into())
}

pub fn progress_bar(frac: f32, c: &Colors, height: f32, label: Option<String>) -> Div {
    let frac = frac.clamp(0.0, 1.0);
    div()
        .relative()
        .w_full()
        .h(px(height))
        .bg(c.widget_bg)
        .border_1()
        .border_color(c.widget_border)
        .rounded(px(2.0))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(gpui::relative(frac))
                .bg(c.accent),
        )
        .when_some(label, |d, l| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(height * 0.75))
                    .child(l),
            )
        })
}

/// A key hint / small dim text.
pub fn hint(s: impl Into<SharedString>, c: &Colors, fs: f32) -> Div {
    div()
        .text_size(px((fs * 0.85).round()))
        .text_color(c.text_dim)
        .child(s.into())
}

/// A modal dialog: shades the window, blocks the mouse to everything behind it,
/// and shows a titled box in the centre.
pub fn modal(
    c: &Colors,
    width: f32,
    title: impl Into<SharedString>,
    fs: f32,
    body: impl IntoElement,
) -> impl IntoElement {
    deferred(
        div()
            .id("modal-shade")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(c.modal_shade)
            .occlude()
            .child(
                div()
                    .id("modal-box")
                    .w(px(width))
                    .max_h(gpui::relative(0.92))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(12.0))
                    .bg(c.popup_bg)
                    .text_color(c.text)
                    .border_1()
                    .border_color(c.widget_border)
                    .rounded(px(6.0))
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(px((fs * 1.25).round()))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .pb(px(4.0))
                            .child(title.into()),
                    )
                    .child(body),
            ),
    )
    .with_priority(1)
}

/// One entry of a popup menu.
#[derive(Clone, Debug, PartialEq)]
pub enum PopupItem {
    Separator,
    Item {
        label: String,
        shortcut: String,
        /// `Some(on)`: shows a check mark column.
        checked: Option<bool>,
        enabled: bool,
    },
}

impl PopupItem {
    pub fn item(label: impl Into<String>, shortcut: impl Into<String>) -> PopupItem {
        PopupItem::Item {
            label: label.into(),
            shortcut: shortcut.into(),
            checked: None,
            enabled: true,
        }
    }
    pub fn check(label: impl Into<String>, shortcut: impl Into<String>, on: bool) -> PopupItem {
        PopupItem::Item {
            label: label.into(),
            shortcut: shortcut.into(),
            checked: Some(on),
            enabled: true,
        }
    }
}

/// A popup menu at `pos` (window coordinates). Clicking an item calls `on_pick`
/// with its index; a click anywhere outside (below `top`, so a menu bar above
/// stays usable) calls `on_dismiss`. `hover` is the keyboard-highlighted item.
#[allow(clippy::too_many_arguments)]
pub fn popup_menu<V: 'static>(
    id: &'static str,
    items: &[PopupItem],
    hover: Option<usize>,
    pos: Point<Pixels>,
    top: f32,
    c: &Colors,
    fs: f32,
    cx: &mut Context<V>,
    on_pick: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
    on_dismiss: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> impl IntoElement {
    let on_pick = std::rc::Rc::new(on_pick);
    let accent = c.accent;
    let accent_text = c.accent_text;
    let any_check = items
        .iter()
        .any(|i| matches!(i, PopupItem::Item { checked: Some(_), .. }));
    let rows: Vec<gpui::AnyElement> = items
        .iter()
        .enumerate()
        .map(|(i, it)| match it {
            PopupItem::Separator => div().h(px(1.0)).my(px(3.0)).mx(px(4.0)).bg(c.border).into_any_element(),
            PopupItem::Item {
                label,
                shortcut,
                checked,
                enabled,
            } => {
                let pick = on_pick.clone();
                let hi = hover == Some(i);
                div()
                    .id(ElementId::NamedInteger(id.into(), i as u64))
                    .flex()
                    .items_center()
                    .gap(px(18.0))
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .when(hi, |d| d.bg(accent).text_color(accent_text))
                    .when(*enabled, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(accent).text_color(accent_text))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, _, window, cx| {
                                    cx.stop_propagation();
                                    pick(v, i, window, cx)
                                }),
                            )
                    })
                    .when(!*enabled, |d| d.text_color(c.text_dim))
                    .when(any_check, |d| {
                        d.child(div().w(px(12.0)).child(if *checked == Some(true) { "✓" } else { "" }))
                    })
                    .child(div().flex_1().child(label.clone()))
                    .child(div().text_color(c.text_dim).child(shortcut.clone()))
                    .into_any_element()
            }
        })
        .collect();
    let on_dismiss = std::rc::Rc::new(on_dismiss);
    let view = cx.weak_entity();
    let dismiss = move || {
        let f = on_dismiss.clone();
        let view = view.clone();
        move |_: &gpui::MouseDownEvent, window: &mut Window, cx: &mut gpui::App| {
            let _ = view.update(cx, |v, cx| f(v, window, cx));
        }
    };
    let (dismiss_left, dismiss_right) = (dismiss(), dismiss());
    deferred(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                // Catches clicks outside the menu.
                div()
                    .id(SharedString::from(format!("{id}-outside")))
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .top(px(top))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, dismiss_left)
                    .on_mouse_down(MouseButton::Right, dismiss_right),
            )
            .child(
                anchored().position(pos).snap_to_window().child(
                    div()
                        .id(SharedString::from(format!("{id}-menu")))
                        .occlude()
                        .min_w(px(180.0))
                        .p(px(3.0))
                        .bg(c.popup_bg)
                        .text_color(c.text)
                        .text_size(px(fs))
                        .border_1()
                        .border_color(c.widget_border)
                        .rounded(px(4.0))
                        .shadow_md()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
            ),
    )
    .with_priority(2)
}

// ------------------------------------------------------------------ client-side window decorations
//
// Linux compositors without server-side decorations (GNOME on Wayland) leave the
// title bar and the window border to the application. When GPUI reports
// `Decorations::Client`, the windows draw a title bar (their menu bar row, with a
// drag area and the window buttons) and an invisible resize border.

/// Width of the invisible resize border around a window with client-side decorations.
pub const FRAME_INSET: f32 = 8.0;

/// Whether the window must draw its own title bar and border.
pub fn client_decorated(window: &Window) -> bool {
    matches!(window.window_decorations(), gpui::Decorations::Client { .. })
}

/// What a click in a client-side title bar does (a press-and-move starts a window move).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleClick {
    /// Double-click: maximize / restore.
    Zoom,
    /// Right click: the window manager's window menu.
    Menu,
}

pub fn title_click(button: MouseButton, click_count: usize) -> Option<TitleClick> {
    match button {
        MouseButton::Left if click_count >= 2 => Some(TitleClick::Zoom),
        MouseButton::Right => Some(TitleClick::Menu),
        _ => None,
    }
}

/// The resize handles of a client-side frame: every edge that is not tiled
/// (maximized windows are tiled on all sides), and the corners between two of them.
pub fn resize_edges(tiling: gpui::Tiling) -> Vec<gpui::ResizeEdge> {
    use gpui::ResizeEdge as E;
    let (t, b, l, r) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    [
        (E::Top, t),
        (E::Bottom, b),
        (E::Left, l),
        (E::Right, r),
        (E::TopLeft, t && l),
        (E::TopRight, t && r),
        (E::BottomLeft, b && l),
        (E::BottomRight, b && r),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(e, _)| e)
    .collect()
}

fn resize_handle(edge: gpui::ResizeEdge) -> Stateful<Div> {
    use gpui::{CursorStyle as C, ResizeEdge as E};
    let i = px(FRAME_INSET);
    let d = div().absolute();
    let (d, cursor, name) = match edge {
        E::Top => (d.top_0().left(i).right(i).h(i), C::ResizeUpDown, "top"),
        E::Bottom => (d.bottom_0().left(i).right(i).h(i), C::ResizeUpDown, "bottom"),
        E::Left => (d.left_0().top(i).bottom(i).w(i), C::ResizeLeftRight, "left"),
        E::Right => (d.right_0().top(i).bottom(i).w(i), C::ResizeLeftRight, "right"),
        E::TopLeft => (d.top_0().left_0().size(i), C::ResizeUpLeftDownRight, "top-left"),
        E::BottomRight => (d.bottom_0().right_0().size(i), C::ResizeUpLeftDownRight, "bottom-right"),
        E::TopRight => (d.top_0().right_0().size(i), C::ResizeUpRightDownLeft, "top-right"),
        E::BottomLeft => (d.bottom_0().left_0().size(i), C::ResizeUpRightDownLeft, "bottom-left"),
    };
    d.id(SharedString::from(format!("resize-{name}")))
        .debug_selector(move || format!("resize-{name}"))
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
}

/// A window's content, framed for client-side decorations when the platform
/// wants them: a transparent resize border, a 1 px outline and a shadow.
/// With server-side decorations the content is returned unchanged.
pub fn window_frame(window: &mut Window, c: &Colors, content: impl IntoElement) -> gpui::AnyElement {
    let gpui::Decorations::Client { tiling } = window.window_decorations() else {
        return content.into_any_element();
    };
    window.set_client_inset(px(FRAME_INSET));
    let i = px(FRAME_INSET);
    let shadow = gpui::BoxShadow::new(px(0.0), px(0.0), gpui::black().opacity(0.35)).blur_radius(i / 2.0);
    div()
        .id("window-frame")
        .relative()
        .size_full()
        .when(!tiling.top, |d| d.pt(i))
        .when(!tiling.bottom, |d| d.pb(i))
        .when(!tiling.left, |d| d.pl(i))
        .when(!tiling.right, |d| d.pr(i))
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .border_color(c.border)
                .when(!tiling.top, |d| d.border_t_1())
                .when(!tiling.bottom, |d| d.border_b_1())
                .when(!tiling.left, |d| d.border_l_1())
                .when(!tiling.right, |d| d.border_r_1())
                .when(!tiling.is_tiled(), |d| d.shadow(vec![shadow]))
                .child(content),
        )
        .children(resize_edges(tiling).into_iter().map(resize_handle))
        .into_any_element()
}

/// The drag area of a client-side title bar (shows `title`): press and move to
/// move the window, double-click to maximize, right-click for the window menu.
/// `moving` remembers the press between events (keep it in the view).
pub fn title_drag_area(title: impl Into<SharedString>, c: &Colors, moving: Rc<Cell<bool>>) -> Stateful<Div> {
    let (down, up, mv) = (moving.clone(), moving.clone(), moving);
    div()
        .id("title-drag")
        .debug_selector(|| "title-drag".into())
        .flex_1()
        .h_full()
        .min_w(px(40.0))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_color(c.text_dim)
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            down.set(title_click(MouseButton::Left, ev.click_count).is_none());
            if title_click(MouseButton::Left, ev.click_count) == Some(TitleClick::Zoom) {
                window.zoom_window();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, _| up.set(false))
        .on_mouse_move(move |ev, window, _| {
            if mv.get() && ev.pressed_button == Some(MouseButton::Left) {
                mv.set(false);
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |ev, window, cx| {
            cx.stop_propagation();
            window.show_window_menu(ev.position);
        })
        .child(title.into())
}

/// The window buttons of one side of a client-side title bar, in the desktop's
/// button layout (GNOME's `button-layout`; default: minimize, maximize and close
/// on the right). `on_close` runs for the close button.
pub fn window_buttons<V: 'static>(
    right: bool,
    window: &Window,
    c: &Colors,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Div {
    use gpui::WindowButton as B;
    let buttons: Vec<B> = match cx.button_layout() {
        Some(l) => {
            let side = if right { l.right } else { l.left };
            side.iter().flatten().copied().collect()
        }
        None if right => vec![B::Minimize, B::Maximize, B::Close],
        None => Vec::new(),
    };
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let on_close = Rc::new(on_close);
    let view = cx.weak_entity();
    let icon_color = c.text;
    let hover = c.widget_hover;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .px(px(4.0))
        .children(
            buttons
                .into_iter()
                .filter(|b| match b {
                    B::Minimize => controls.minimize,
                    B::Maximize => controls.maximize,
                    B::Close => true,
                })
                .map(|b| {
                    let name = match b {
                        B::Minimize => "minimize",
                        B::Maximize => "maximize",
                        B::Close => "close",
                    };
                    let hover_bg = if b == B::Close {
                        crate::theme::rgb(220, 50, 50)
                    } else {
                        hover
                    };
                    let base = div()
                        .id(SharedString::from(format!("window-{name}")))
                        .debug_selector(move || format!("window-{name}"))
                        .w(px(34.0))
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(window_icon(b, maximized, icon_color));
                    match b {
                        B::Minimize => base.on_click(|_, window, _| window.minimize_window()),
                        B::Maximize => base.on_click(|_, window, _| window.zoom_window()),
                        B::Close => {
                            let (f, view) = (on_close.clone(), view.clone());
                            base.on_click(move |_, window, cx| {
                                let _ = view.update(cx, |v, cx| f(v, window, cx));
                            })
                        }
                    }
                }),
        )
}

/// A window button's icon: a bar, a square (two when maximized) or a cross.
fn window_icon(b: gpui::WindowButton, maximized: bool, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bb, _, window, _| {
            let (cx_, cy) = (x(&bb) + w(&bb) / 2.0, y(&bb) + h(&bb) / 2.0);
            let s = 5.0;
            match b {
                gpui::WindowButton::Minimize => fill_rect(window, bounds(cx_ - s, cy + 2.0, 2.0 * s, 1.2), color),
                gpui::WindowButton::Maximize if maximized => {
                    // Restore: a square with another one behind it (top right).
                    stroke_rect(
                        window,
                        bounds(cx_ - s, cy - s + 2.0, 2.0 * s - 2.0, 2.0 * s - 2.0),
                        1.0,
                        color,
                    );
                    fill_rect(window, bounds(cx_ - s + 2.0, cy - s, 2.0 * s - 2.0, 1.0), color);
                    fill_rect(window, bounds(cx_ + s - 1.0, cy - s, 1.0, 2.0 * s - 2.0), color);
                }
                gpui::WindowButton::Maximize => {
                    stroke_rect(window, bounds(cx_ - s, cy - s, 2.0 * s, 2.0 * s), 1.0, color)
                }
                gpui::WindowButton::Close => {
                    line(window, (cx_ - s, cy - s), (cx_ + s, cy + s), 1.3, color);
                    line(window, (cx_ + s, cy - s), (cx_ - s, cy + s), 1.3, color);
                }
            }
        },
    )
    .w(px(12.0))
    .h(px(12.0))
}

/// Tooltip view (GPUI tooltips are views).
pub struct Tip {
    text: SharedString,
    colors: Colors,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(6.0))
            .py(px(3.0))
            .bg(self.colors.popup_bg)
            .text_color(self.colors.text)
            .text_size(px(12.0))
            .border_1()
            .border_color(self.colors.widget_border)
            .rounded(px(3.0))
            .shadow_md()
            .children(
                self.text
                    .split('\n')
                    .map(|l| div().child(SharedString::from(l.to_string()))),
            )
    }
}

/// A tooltip builder for `.tooltip(..)`.
pub fn tip(text: impl Into<SharedString>, c: &Colors) -> impl Fn(&mut Window, &mut gpui::App) -> AnyView + 'static {
    let text = text.into();
    let colors = *c;
    move |_, cx| {
        cx.new(|_| Tip {
            text: text.clone(),
            colors,
        })
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_scroll_keeps_the_caret_visible() {
        assert_eq!(field_scroll(10.0, 50.0, 100.0), 0.0);
        assert_eq!(field_scroll(300.0, 300.0, 100.0), 208.0);
        assert_eq!(field_scroll(50.0, 300.0, 100.0), 0.0);
    }

    #[test]
    fn title_bar_clicks() {
        assert_eq!(title_click(MouseButton::Left, 1), None, "a press may become a move");
        assert_eq!(title_click(MouseButton::Left, 2), Some(TitleClick::Zoom));
        assert_eq!(title_click(MouseButton::Right, 1), Some(TitleClick::Menu));
        assert_eq!(title_click(MouseButton::Middle, 1), None);
    }

    #[test]
    fn resize_handles_skip_tiled_edges() {
        use gpui::ResizeEdge as E;
        assert_eq!(resize_edges(gpui::Tiling::default()).len(), 8);
        assert!(resize_edges(gpui::Tiling::tiled()).is_empty(), "maximized: no handles");
        let left_half = gpui::Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        };
        assert_eq!(resize_edges(left_half), [E::Right]);
    }

    #[test]
    fn row_height_grows_with_the_font() {
        assert!(row_height(14.0) < row_height(20.0));
        assert!(row_height(14.0) >= 20.0);
    }
}

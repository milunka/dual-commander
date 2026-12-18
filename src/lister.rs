//! The Lister (F3) window: a [`Viewer`] in its own OS window, with a menu bar,
//! a find bar and a status line.

use crate::keys::{self, Key};
use crate::text_field::{FieldKey, TextField};
use crate::theme::Colors;
use crate::viewer::{Enc, Mode, Viewer, ViewerKey};
use crate::widgets::{self as wd, FieldLook, PopupItem};
use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, size, AnyWindowHandle, Bounds, ClipboardItem, Context, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, ScrollEvent, UTF16Selection, Window, WindowBounds, WindowOptions,
};
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

/// What a Lister menu item does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmd {
    None,
    Next,
    Prev,
    Reload,
    Close,
    Find,
    FindNext,
    FindPrev,
    Mode(Mode),
    Wrap,
    Bigger,
    Smaller,
    Enc(Enc),
}

const MENUS: [&str; 4] = ["File", "Search", "Options", "Encoding"];

/// A text field's text area and caret.
type FieldRects = (Bounds<Pixels>, Bounds<Pixels>);

pub struct ListerView {
    pub viewer: Viewer,
    colors: Colors,
    focus: FocusHandle,
    find: TextField,
    /// Text area and caret of the find field in the last frame.
    find_rect: Rc<Cell<Option<FieldRects>>>,
    /// Menu bar title positions in the last frame.
    titles: Rc<Cell<[Option<Bounds<Pixels>>; 4]>>,
    /// Open menu: index into `MENUS`.
    menu: Option<usize>,
    /// The main window, activated again when the Lister closes.
    main: Option<AnyWindowHandle>,
    title: String,
    /// Client-side title bar: the mouse was pressed in its drag area.
    title_moving: Rc<Cell<bool>>,
}

impl ListerView {
    pub fn new(viewer: Viewer, colors: Colors, main: Option<AnyWindowHandle>, cx: &mut Context<Self>) -> Self {
        ListerView {
            viewer,
            colors,
            focus: cx.focus_handle(),
            find: TextField::new(""),
            find_rect: Rc::new(Cell::new(None)),
            titles: Rc::new(Cell::new([None; 4])),
            menu: None,
            main,
            title: String::new(),
            title_moving: Rc::default(),
        }
    }

    /// Open `viewer` in a new Lister window (the window opens when the task runs).
    pub fn open(
        viewer: Viewer,
        colors: Colors,
        main: Option<AnyWindowHandle>,
        cx: &mut gpui::App,
    ) -> gpui::Task<gpui::Result<gpui::WindowHandle<ListerView>>> {
        let bounds = Bounds::centered(None, size(px(960.0), px(720.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(viewer.title().into()),
                ..Default::default()
            }),
            app_id: Some("dual-commander".into()),
            window_min_size: Some(size(px(320.0), px(200.0))),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| {
                cx.observe_window_appearance(window, |_, window, _| window.refresh())
                    .detach();
                ListerView::new(viewer, colors, main, cx)
            });
            view.read(cx).focus.clone().focus(window, cx);
            view
        })
    }

    fn field_focused(&self) -> bool {
        self.viewer.find_open && self.viewer.find_focus && self.menu.is_none()
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer.open = false;
        window.remove_window();
        if let Some(main) = self.main {
            let _ = main.update(cx, |_, w, _| w.activate_window());
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let kp = keys::from_keystroke(&ev.keystroke);
        if self.menu.is_some() {
            if kp.key == Key::Escape {
                self.menu = None;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let field = self.field_focused();
        if field {
            let r = self.find.key(&kp);
            if r != FieldKey::Ignored {
                match r {
                    FieldKey::Copy(t) | FieldKey::Cut(t) if !t.is_empty() => {
                        cx.write_to_clipboard(ClipboardItem::new_string(t))
                    }
                    FieldKey::Paste => {
                        if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                            self.find.insert(&t.replace(['\r', '\n'], " "));
                        }
                    }
                    _ => {}
                }
                self.viewer.set_find_text(&self.find.text);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        match self.viewer.key(&kp, field) {
            ViewerKey::Ignored => return,
            ViewerKey::Handled => {}
            ViewerKey::Close => return self.close(window, cx),
            ViewerKey::Copy(t) => cx.write_to_clipboard(ClipboardItem::new_string(t)),
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn run(&mut self, c: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let v = &mut self.viewer;
        match c {
            Cmd::None => {}
            Cmd::Next => v.next_file(1),
            Cmd::Prev => v.next_file(-1),
            Cmd::Reload => v.reload(),
            Cmd::Close => return self.close(window, cx),
            Cmd::Find => v.open_find(),
            Cmd::FindNext => v.find(false),
            Cmd::FindPrev => v.find(true),
            Cmd::Mode(m) => v.set_mode(m),
            Cmd::Wrap => v.toggle_wrap(),
            Cmd::Bigger => v.zoom(1),
            Cmd::Smaller => v.zoom(-1),
            Cmd::Enc(e) => v.set_encoding(e),
        }
        cx.notify();
    }

    fn menu_items(&self, i: usize) -> Vec<(PopupItem, Cmd)> {
        let v = &self.viewer;
        let it = |l: &str, k: &str, c| (PopupItem::item(l, k), c);
        let sep = (PopupItem::Separator, Cmd::None);
        match i {
            0 => vec![
                it("Next file", "N", Cmd::Next),
                it("Previous file", "P", Cmd::Prev),
                it("Reload", "F2", Cmd::Reload),
                sep,
                it("Close", "Esc", Cmd::Close),
            ],
            1 => vec![
                it("Find...", "F7", Cmd::Find),
                it("Find next", "F3", Cmd::FindNext),
                it("Find previous", "Shift+F3", Cmd::FindPrev),
            ],
            2 => {
                let mut items: Vec<(PopupItem, Cmd)> = [
                    (Mode::Text, "1"),
                    (Mode::Binary, "2"),
                    (Mode::Hex, "3"),
                    (Mode::Image, "4"),
                ]
                .into_iter()
                .map(|(m, k)| (PopupItem::check(m.label(), k, v.mode == m), Cmd::Mode(m)))
                .collect();
                items.push(sep);
                items.push((PopupItem::check("Wrap lines", "W", v.wrap), Cmd::Wrap));
                items.push(it("Bigger font", "+", Cmd::Bigger));
                items.push(it("Smaller font", "-", Cmd::Smaller));
                items
            }
            _ => Enc::ALL
                .into_iter()
                .map(|e| (PopupItem::check(e.label(), "", v.enc == e), Cmd::Enc(e)))
                .collect(),
        }
    }

    /// The menu bar; with client-side decorations also the title bar.
    fn menu_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let csd = wd::client_decorated(window);
        let titles = self.titles.clone();
        let close = |this: &mut ListerView, window: &mut Window, cx: &mut Context<ListerView>| this.close(window, cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(2.0))
            .when(csd, |d| d.h(px(34.0)))
            .bg(c.window_bg)
            .border_b_1()
            .border_color(c.border)
            .when(csd, |d| d.child(wd::window_buttons(false, window, &c, cx, close)))
            .children(MENUS.iter().enumerate().map(|(i, name)| {
                let titles = titles.clone();
                div()
                    .id(("lister-menu", i))
                    .relative()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .when(self.menu == Some(i), |d| d.bg(c.accent).text_color(c.accent_text))
                    .when(self.menu != Some(i), |d| d.hover(move |s| s.bg(c.widget_hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.menu = if this.menu == Some(i) { None } else { Some(i) };
                            cx.notify();
                        }),
                    )
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered && this.menu.is_some() && this.menu != Some(i) {
                            this.menu = Some(i);
                            cx.notify();
                        }
                    }))
                    .child(*name)
                    .child(
                        canvas(
                            move |b, _, _| {
                                let mut t = titles.get();
                                t[i] = Some(b);
                                titles.set(t);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
            }))
            .when(csd, |d| {
                d.child(wd::title_drag_area(self.title.clone(), &c, self.title_moving.clone()))
                    .child(wd::window_buttons(true, window, &c, cx, close))
            })
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let focused = self.field_focused();
        let look = FieldLook::new(&self.find, focused, &c, wd::ui_font(), 14.0);
        let rect = self.find_rect.clone();
        let look2 = look.clone();
        let (case, hex) = self.viewer.find_options();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(6.0))
            .py(px(3.0))
            .bg(c.window_bg)
            .border_b_1()
            .border_color(c.border)
            .child("Find:")
            .child(
                div().w(px(260.0)).child(
                    wd::field_box("lister-find", look, &c, move |b, look, window, _| {
                        rect.set(Some((b, wd::field_caret_bounds(window, look, b))));
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.viewer.find_focus = true;
                            if let Some((b, _)) = this.find_rect.get() {
                                let at = wd::field_index_at(window, &look2, b, f32::from(ev.position.x));
                                this.find.click(at, ev.modifiers.shift);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
                ),
            )
            .child(
                wd::checkbox("lister-case", "Case sensitive", case, false, &c).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.viewer.toggle_find_case();
                        cx.notify();
                    },
                )),
            )
            .child(
                wd::checkbox("lister-hex", "Hex", hex, false, &c).on_click(cx.listener(|this, _, _, cx| {
                    this.viewer.toggle_find_hex();
                    cx.notify();
                })),
            )
            .child(
                wd::button("lister-next", "Find next (F3)", &c, true)
                    .on_click(cx.listener(|this, _, w, cx| this.run(Cmd::FindNext, w, cx))),
            )
            .child(
                wd::button("lister-prev", "Previous (Shift+F3)", &c, true)
                    .on_click(cx.listener(|this, _, w, cx| this.run(Cmd::FindPrev, w, cx))),
            )
            .child(
                wd::button("lister-close-find", "Close", &c, true).on_click(cx.listener(|this, _, _, cx| {
                    this.viewer.find_open = false;
                    this.viewer.find_focus = false;
                    cx.notify();
                })),
            )
    }
}

impl Focusable for ListerView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ListerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.colors;
        let title = self.viewer.title();
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let entity = cx.entity();
        let prepaint_entity = entity.clone();
        let colors = self.colors;
        let content = canvas(
            move |b, window, cx| {
                prepaint_entity.update(cx, |this, _| {
                    this.viewer
                        .selectable_text_bounds(b)
                        .map(|bounds| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal))
                })
            },
            move |b, hitbox, window, cx| {
                if let Some(hitbox) = hitbox {
                    window.set_cursor_style(gpui::CursorStyle::IBeam, &hitbox);
                }
                entity.update(cx, |this, cx| {
                    this.viewer.paint(b, window, cx, &colors);
                    if this.viewer.loading() {
                        window.request_animation_frame();
                    }
                });
            },
        )
        .size_full();
        let status = self.viewer.status_text();
        let msg = self.viewer.status_message().to_string();
        let input = {
            let entity = cx.entity();
            let focus = self.focus.clone();
            let rect = self.find_rect.clone();
            let active = self.field_focused();
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    if active {
                        let b = rect.get().map(|r| r.0).unwrap_or_default();
                        window.handle_input(&focus, ElementInputHandler::new(b, entity), cx);
                    }
                },
            )
            .size_0()
        };
        let popup = self.menu.map(|i| {
            let items = self.menu_items(i);
            let cmds: Vec<Cmd> = items.iter().map(|x| x.1).collect();
            let shown: Vec<PopupItem> = items.into_iter().map(|x| x.0).collect();
            let pos = self.titles.get()[i]
                .map(|b| point(b.origin.x, b.origin.y + b.size.height))
                .unwrap_or_default();
            let top = self.titles.get()[i]
                .map(|b| f32::from(b.origin.y + b.size.height))
                .unwrap_or(0.0);
            wd::popup_menu(
                "lister-popup",
                &shown,
                None,
                pos,
                top,
                &c,
                14.0,
                cx,
                move |this: &mut ListerView, idx, w, cx| this.run(cmds[idx], w, cx),
                |this: &mut ListerView, _, cx| {
                    this.menu = None;
                    cx.notify();
                },
            )
        });
        let root = div()
            .id("lister")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.window_bg)
            .text_color(c.text)
            .text_size(px(14.0))
            .font_family(wd::UI_FONT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.menu_bar(window, cx))
            .when(self.viewer.find_open, |d| d.child(self.find_bar(cx)))
            .child(
                div()
                    .id("lister-content")
                    .flex_1()
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            this.viewer.mouse_down(ev.position);
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(MouseButton::Left) {
                            this.viewer.mouse_drag(ev.position);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.viewer.mouse_up();
                            cx.notify();
                        }),
                    )
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        let d = ev.delta.pixel_delta(px(20.0));
                        this.viewer.wheel(f32::from(d.y));
                        cx.notify();
                    }))
                    .child(content),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(12.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .bg(c.window_bg)
                    .border_t_1()
                    .border_color(c.border)
                    .child(status)
                    .when(!msg.is_empty(), |d| d.child(div().text_color(c.text_dim).child(msg))),
            )
            .child(input)
            .children(popup);
        wd::window_frame(window, &c, root)
    }
}

impl EntityInputHandler for ListerView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.find.range_from_utf16(&range);
        actual.replace(self.find.range_to_utf16(&r));
        Some(self.find.text[r].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.find.range_to_utf16(&self.find.selection()),
            reversed: self.find.head < self.find.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.find.marked.as_ref().map(|m| self.find.range_to_utf16(m))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.find.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.field_focused() {
            self.find.replace_utf16(range, &text.replace(['\r', '\n'], ""));
            self.viewer.set_find_text(&self.find.text);
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.field_focused() {
            self.find.replace_and_mark_utf16(range, text, sel);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.find_rect.get().map(|r| r.1)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

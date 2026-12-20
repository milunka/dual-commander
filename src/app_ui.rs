//! The main window: startup ([`run`]), the GPUI view (`impl Render for App`),
//! the input handler, mouse handling, and the custom-painted parts (file lists,
//! column headers, the command line, quick view).
//!
//! All keys go to `App::on_key` (`app.rs`). Typed characters that no key used
//! arrive through the input handler: into the focused text field (dialogs,
//! inline rename) or `App::on_text` (command line, quick search).

use crate::app::{Action, App, ColumnDrag, DragFiles, Popup, PopupKind, FIELD_CMD, FIELD_RENAME, MENU_TITLE_BASE};
use crate::config::{self, Persisted, SortMode, ViewMode, WindowGeom};
use crate::dialogs::{Dialog, InputDialog, InputKind};
use crate::drives::{self, DriveKind};
use crate::keys;
use crate::lister::ListerView;
use crate::listing::{Entry, Location};
use crate::notify::Notifier;
use crate::ops::{Answer, OpKind};
use crate::panel::ShowFilter;
use crate::theme::{self, Colors};
use crate::util;
use crate::viewer::Viewer;
use crate::widgets::{self as wd, bounds as rect, FieldLook};
use gpui::prelude::*;
use gpui::{
    anchored, canvas, deferred, div, point, px, size, AnyElement, Bounds, Context, DragMoveEvent, ElementInputHandler,
    EntityInputHandler, ExternalDragPayload, ExternalPaths, FocusHandle, Focusable, KeyDownEvent,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent,
    UTF16Selection, Window, WindowBounds, WindowOptions,
};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Double-click: two clicks on the same row within this many seconds.
const DOUBLE_CLICK: f64 = 0.4;

pub(crate) fn application_title_for(username: Option<&str>) -> String {
    let username = username
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown");
    format!("Dual Commander {} - {username}", env!("CARGO_PKG_VERSION"))
}

fn application_title() -> String {
    let username = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).ok();
    application_title_for(username.as_deref())
}

#[derive(Clone, Copy)]
pub(crate) struct FKeyStyle {
    pub(crate) gap: f32,
    pub(crate) outer_x: f32,
    pub(crate) outer_y: f32,
    pub(crate) button_x: f32,
    pub(crate) button_y: f32,
}

pub(crate) fn fkey_style(macos: bool) -> FKeyStyle {
    if macos {
        FKeyStyle {
            gap: 2.0,
            outer_x: 12.0,
            outer_y: 2.0,
            button_x: 4.0,
            button_y: 1.0,
        }
    } else {
        FKeyStyle {
            gap: 4.0,
            outer_x: 4.0,
            outer_y: 3.0,
            button_x: 10.0,
            button_y: 3.0,
        }
    }
}

/// Start the application: open the main window and run until it closes.
pub fn run() {
    let st = config::load();
    // Command line: dual-commander [left] [right]
    let args: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
    gpui_platform::application().run(move |cx: &mut gpui::App| {
        wd::init_fonts(cx);
        if cfg!(target_os = "macos") {
            install_native_menu(cx);
        }
        let options = main_window_options(st.window, cx);
        cx.open_window(options, move |window, cx| {
            cx.new(|cx| App::create(st, &args, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn main_window_options(geom: Option<WindowGeom>, cx: &mut gpui::App) -> WindowOptions {
    let bounds = match geom {
        Some(g) if g.width >= 320.0 && g.height >= 200.0 => {
            Bounds::new(point(px(g.x), px(g.y)), size(px(g.width), px(g.height)))
        }
        _ => Bounds::centered(None, size(px(1280.0), px(800.0)), cx),
    };
    let maximized = geom.is_some_and(|g| g.maximized);
    const ICON: u32 = 64;
    WindowOptions {
        window_bounds: Some(if maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(application_title().into()),
            ..Default::default()
        }),
        app_id: Some("dual-commander".into()),
        window_min_size: Some(size(px(640.0), px(400.0))),
        icon: image::RgbaImage::from_raw(ICON, ICON, crate::icon::rgba(ICON)).map(Arc::new),
        ..Default::default()
    }
}

/// The main window, for actions that arrive from the native menu bar.
struct MainWindow(gpui::AnyWindowHandle, gpui::WeakEntity<App>);
impl gpui::Global for MainWindow {}

fn with_main(cx: &mut gpui::App, f: impl FnOnce(&mut App, &mut Window, &mut Context<App>)) {
    let Some((window, app)) = cx.try_global::<MainWindow>().map(|m| (m.0, m.1.clone())) else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| app.update(cx, |app, cx| f(app, window, cx)));
}

/// macOS: the main menu goes into the system menu bar (`native_menu.rs`).
fn install_native_menu(cx: &mut gpui::App) {
    use crate::native_menu as nm;
    cx.bind_keys(nm::key_bindings());
    cx.on_action(|_: &nm::HideApp, cx| cx.hide());
    cx.on_action(|_: &nm::HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &nm::ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &nm::QuitApp, cx| {
        with_main(cx, |app, _, _| app.shutdown());
        cx.quit();
    });
    cx.on_action(|c: &nm::MenuCommand, cx| {
        let a = c.action;
        with_main(cx, |app, window, cx| app.native_menu_command(a, window, cx));
    });
}

/// Column x-offsets for the full view: [icon, name, ext, size, date, attr, end].
struct Cols {
    x: [f32; 7],
    widths: [f32; 5],
}

impl Cols {
    fn new(left: f32, width: f32, ch: f32, configured: [f32; 5]) -> Cols {
        let icon = 20.0;
        let attr = if width > 560.0 { ch * 10.5 } else { 0.0 };
        let date = if width > 400.0 { ch * 17.5 } else { 0.0 };
        let size = if width > 280.0 { ch * 12.0 } else { 0.0 };
        let ext = if width > 220.0 { ch * 6.0 } else { 0.0 };
        let name = (width - icon - ext - size - date - attr).max(40.0);
        let automatic = [name, ext, size, date, attr];
        let mut widths = std::array::from_fn(|i| {
            if configured[i].is_finite() && configured[i] > 0.0 {
                configured[i]
            } else {
                automatic[i]
            }
        });
        if configured.iter().any(|w| w.is_finite() && *w > 0.0) {
            let available = (width - icon).max(0.0);
            let total: f32 = widths.iter().sum();
            if total > available {
                let scale = available / total;
                widths.iter_mut().for_each(|w| *w *= scale);
            } else {
                widths[0] += available - total;
            }
        }
        let mut x = [0.0; 7];
        x[0] = left;
        x[1] = x[0] + icon;
        x[2] = x[1] + widths[0];
        x[3] = x[2] + widths[1];
        x[4] = x[3] + widths[2];
        x[5] = x[4] + widths[3];
        x[6] = x[5] + widths[4];
        Cols { x, widths }
    }
    fn range(&self, i: usize) -> (f32, f32) {
        (self.x[i], self.x[i + 1])
    }
}

impl App {
    fn native_menu_command(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_clicked(cx, a);
        self.after_event(window, cx);
    }

    /// The application's main window view.
    fn create(st: Persisted, args: &[String], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let notifier = Notifier::new(move || {
            let _ = tx.unbounded_send(());
        });
        let mut app = App::with_state(st, args, notifier);
        app.save_on_exit = true;
        app.os_clipboard = crate::os_clipboard::OsClipboard::system();
        app.native_menu = cfg!(target_os = "macos");
        if app.native_menu {
            let menus = app.menu_model();
            cx.set_menus(crate::native_menu::build(menus.clone()));
            app.native_menu_shown = Some(menus);
        }
        app.attach(window, cx);
        cx.set_global(MainWindow(window.window_handle(), cx.weak_entity()));
        // Background threads wake the UI through the notifier.
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                while rx.try_recv().is_ok() {}
                if this
                    .update(cx, |app, cx| {
                        app.poll();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        app.bench_hook(window, cx);
        let entity = cx.entity();
        window.on_window_should_close(cx, move |_, cx| {
            entity.update(cx, |app, _| app.shutdown());
            cx.quit();
            true
        });
        cx.on_app_quit(|app, _| {
            app.shutdown();
            async {}
        })
        .detach();
        app
    }

    /// TEMP (issue #4): `DC_BENCH="copy|pack;SRC;DEST;visible|hide|minimize"` starts the
    /// operation by itself, prints how long it took and quits.
    fn bench_hook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var("DC_BENCH") else { return };
        self.save_on_exit = false;
        let parts: Vec<String> = spec.split(';').map(str::to_string).collect();
        let src = PathBuf::from(&parts[1]);
        let dest = PathBuf::from(&parts[2]);
        let kind = if parts[0] == "pack" {
            OpKind::Pack {
                base: src.parent().unwrap().to_path_buf(),
                move_files: false,
            }
        } else {
            OpKind::Copy
        };
        let mode = parts[3].clone();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let _ = this.update_in(cx, |_, window, cx| match mode.trim_end_matches("-guard") {
                "hide" => cx.hide(),
                "minimize" => window.minimize_window(),
                _ => {}
            });
            // Give the OS time to treat the app as hidden (App Nap).
            let wait = std::env::var("DC_BENCH_WAIT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(5000);
            cx.background_executor().timer(Duration::from_millis(wait)).await;
            let main_diag = crate::ops::sched_diag();
            let guard = mode
                .ends_with("-guard")
                .then(|| cx.background_executor().prevent_app_nap("benchmark"));
            let t0 = std::time::Instant::now();
            let progress = this
                .update(cx, |app, _| {
                    app.start_op(crate::ops::OpRequest {
                        kind,
                        sources: vec![src],
                        dest,
                    });
                    app.ops[0].progress.clone()
                })
                .unwrap();
            loop {
                cx.background_executor().timer(Duration::from_millis(5)).await;
                if this.update(cx, |app, _| app.ops.is_empty()).unwrap_or(true) {
                    break;
                }
            }
            let ui = t0.elapsed().as_secs_f64();
            drop(guard);
            let p = progress.lock().unwrap();
            eprintln!(
                "DC_BENCH {:<5} {:<11} files {:>6}  worker {:7.3}s  seen by UI {:7.3}s  errors {}",
                parts[0],
                mode,
                p.done_files,
                p.elapsed.map(|d| d.as_secs_f64()).unwrap_or(f64::NAN),
                ui,
                p.errors.len()
            );
            eprintln!("DC_BENCH   main thread: {main_diag}\nDC_BENCH   worker: {}", p.diag);
            drop(p);
            let _ = this.update(cx, |_, cx| cx.quit());
        })
        .detach();
    }

    /// Connect the app to its window: keyboard focus and the periodic tick
    /// (auto-refresh, blinking caret, status messages). The tests call this too.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.focus = Some(focus);
        // Redraw when the platform switches between server- and client-side decorations.
        cx.observe_window_appearance(window, |_, window, _| window.refresh())
            .detach();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            if this
                .update(cx, |app, cx| {
                    app.tick();
                    cx.notify();
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
    }

    /// Save the state and stop the background work (the app is about to exit).
    pub(crate) fn shutdown(&mut self) {
        if self.save_on_exit {
            config::save(&self.persisted());
            self.save_on_exit = false;
        }
        for op in &self.ops {
            op.cancel.store(true, Ordering::Relaxed);
            let _ = op.answer_tx.send(Answer::Cancel);
        }
        crate::ops::cleanup_temp();
    }

    pub(crate) fn quit(&mut self, cx: &mut gpui::App) {
        self.quit_requested = true;
        self.shutdown();
        cx.quit();
    }

    /// Periodic work (every half second).
    pub(crate) fn tick(&mut self) {
        self.poll();
        if self.save_on_exit && self.now - self.last_save > 30.0 {
            self.last_save = self.now;
            config::save(&self.persisted());
        }
    }

    /// Bring everything up to date after an event: open requested Lister windows,
    /// update the native menu bar, redraw.
    pub(crate) fn after_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Quick view follows the cursor at once, finished work shows up at once.
        self.poll();
        self.open_listers(window, cx);
        if self.native_menu {
            let menus = self.menu_model();
            if self.native_menu_shown.as_ref() != Some(&menus) {
                cx.set_menus(crate::native_menu::build(menus.clone()));
                self.native_menu_shown = Some(menus);
            }
        }
        cx.notify();
    }

    fn open_listers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open: Vec<gpui::WindowId> = cx.windows().iter().map(|w| w.window_id()).collect();
        self.listers.retain(|h| open.contains(&h.window_id()));
        let main = Some(window.window_handle());
        for v in std::mem::take(&mut self.viewers) {
            let task = ListerView::open(v, self.colors, main, cx);
            cx.spawn(async move |this, cx| {
                if let Ok(h) = task.await {
                    let _ = this.update(cx, |app, cx| {
                        app.listers.push(h);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    /// Background results and periodic checks.
    pub(crate) fn poll(&mut self) {
        self.now = self.clock();
        self.poll_size_jobs();
        if let Some(d) = self.dialog.as_mut() {
            d.poll();
        }
        // Finished operations
        let mut finished = Vec::new();
        for (i, op) in self.ops.iter().enumerate() {
            if op.progress.lock().unwrap().finished {
                finished.push(i);
            }
        }
        for i in finished.into_iter().rev() {
            let op = self.ops.remove(i);
            let p = op.progress.lock().unwrap();
            let cancelled = p.cancelled;
            let errors = p.errors.clone();
            drop(p);
            if !cancelled && errors.is_empty() && !matches!(op.kind, OpKind::Extract { .. } | OpKind::Unpack { .. }) {
                let s = op.source_side;
                self.panels[s].tab_mut().select_all(false, true);
            }
            self.reload_all();
            if !errors.is_empty() {
                let n = errors.len();
                let shown: Vec<String> = errors.into_iter().take(30).collect();
                self.info(
                    &format!("{} finished with errors", op.title),
                    format!(
                        "{n} problem(s):\n\n{}{}",
                        shown.join("\n"),
                        if n > 30 { "\n…" } else { "" }
                    ),
                );
            } else if cancelled {
                self.flash(format!("{} cancelled", op.title));
            }
        }
        // Auto refresh when the directory changes on disk
        if self.now - self.last_poll > 1.0 {
            self.last_poll = self.now;
            for side in 0..2 {
                let t = self.panels[side].tab();
                let stamp = match &t.loc {
                    Location::Fs(p) => std::fs::metadata(p).and_then(|m| m.modified()).ok(),
                    Location::Archive { archive, .. } => std::fs::metadata(archive).and_then(|m| m.modified()).ok(),
                    Location::List { .. } => None,
                };
                let gone = match &t.loc {
                    Location::Fs(p) => !p.is_dir(),
                    Location::Archive { archive, .. } => !archive.is_file(),
                    Location::List { .. } => false,
                };
                if gone || (stamp.is_some() && stamp != t.stamp) {
                    if self.rename.as_ref().map(|r| r.side == side).unwrap_or(false) {
                        continue;
                    }
                    self.reload(side);
                }
            }
        }
        // Quick view follows the cursor of the active panel
        if self.quick_view {
            let t = self.tab();
            let target = t
                .cursor_entry()
                .filter(|e| !e.is_dir && e.inner.is_none())
                .map(|e| e.path.clone());
            match (&mut self.qv, target) {
                (Some(v), Some(p)) if v.path == p => {}
                (_, Some(p)) => {
                    let mut v = Viewer::new(0, p, vec![], self.settings.viewer_font_size, true);
                    if v.mode == crate::viewer::Mode::Hex {
                        v.wrap = false;
                    }
                    self.qv = Some(v);
                }
                (_, None) => self.qv = None,
            }
        }
        if let Some((_, until)) = &self.status {
            if self.now > *until {
                self.status = None;
            }
        }
    }

    // ------------------------------------------------------------ events

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let kp = keys::from_keystroke(&ev.keystroke);
        if self.on_key(&kp, ev.prefer_character_input, cx) {
            cx.stop_propagation();
        }
        self.after_event(window, cx);
    }

    fn activate_side(&mut self, side: usize) {
        if self.active != side {
            self.active = side;
            self.quick = None;
        }
    }

    /// A file list row under `pos`, if any.
    fn hit_test(&self, side: usize, pos: Point<Pixels>) -> Option<usize> {
        let list = self.list_rects[side];
        let t = self.panels[side].tab();
        if !list.contains(&pos) {
            return None;
        }
        let row_h = wd::row_height(self.settings.font_size);
        let row = ((f32::from(pos.y) - wd::y(&list)) / row_h).floor() as usize;
        let idx = match t.view {
            ViewMode::Full => t.scroll + row,
            ViewMode::Brief => {
                let ncols = t.page_cols.max(1);
                let col_w = (wd::w(&list) - 2.0) / ncols as f32;
                let col = ((f32::from(pos.x) - wd::x(&list)) / col_w).floor() as usize;
                (t.scroll + col) * t.page_rows.max(1) + row.min(t.page_rows.max(1) - 1)
            }
        };
        (idx < t.entries.len()).then_some(idx)
    }

    /// The inline rename field's rectangle and look, if it is on `side`.
    fn rename_hit(&self, pos: Point<Pixels>) -> Option<Bounds<Pixels>> {
        let b = self.geo.borrow().fields.get(&FIELD_RENAME).copied()?;
        b.contains(&pos).then_some(b)
    }

    fn list_mouse_down(&mut self, side: usize, ev: &MouseDownEvent, window: &mut Window) {
        self.now = self.clock();
        if let Some(r) = self.rename.as_ref() {
            if r.side == side {
                if let Some(b) = self.rename_hit(ev.position) {
                    let look = self.rename_look();
                    let at = wd::field_index_at(window, &look, b, f32::from(ev.position.x));
                    if let Some(r) = self.rename.as_mut() {
                        r.field.click(at, ev.modifiers.shift);
                    }
                    return;
                }
            }
            // Clicked elsewhere: cancel the rename.
            self.rename = None;
        }
        if !self.panel_mode() {
            return;
        }
        self.activate_side(side);
        let track = self.geo.borrow().scrollbars[side];
        if let Some(track) = track {
            if track.contains(&ev.position) {
                self.sb_drag = Some(side);
                self.scrollbar_to(side, ev.position);
                return;
            }
        }
        let Some(i) = self.hit_test(side, ev.position) else {
            return;
        };
        let mods = keys::Modifiers::from_gpui(&ev.modifiers);
        // Own double-click detection: two clicks on the same row in time (a quick
        // click on another row before must not count).
        let now = self.now;
        let double = matches!(self.last_click, Some((s, r, t)) if s == side && r == i && now - t < DOUBLE_CLICK);
        self.last_click = if double { None } else { Some((side, i, now)) };
        let t = self.panels[side].tab_mut();
        if double {
            t.cursor = i;
            return self.action_no_cx(Action::Enter);
        } else if mods.command() {
            t.toggle_select(i);
        } else if mods.shift {
            let c0 = t.cursor;
            t.select_range(c0, i, true);
        }
        t.cursor = i;
    }

    /// Run an action that needs no clipboard / quit (mouse double-click: Enter).
    fn action_no_cx(&mut self, a: Action) {
        self.pending_action = Some(a);
    }

    fn list_right_down(&mut self, side: usize, ev: &MouseDownEvent) {
        self.rename = None;
        if !self.panel_mode() {
            return;
        }
        self.activate_side(side);
        if let Some(i) = self.hit_test(side, ev.position) {
            self.panels[side].tab_mut().cursor = i;
        }
        self.open_popup(PopupKind::Context, ev.position);
    }

    fn list_wheel(&mut self, side: usize, ev: &ScrollEvent) {
        let row_h = wd::row_height(self.settings.font_size);
        let d = ev.delta.pixel_delta(px(row_h));
        let dy = f32::from(d.y) + f32::from(d.x);
        let t = self.panels[side].tab_mut();
        let n = t.entries.len();
        let rows = t.page_rows.max(1);
        t.wheel_acc += dy;
        let steps = (t.wheel_acc / row_h).trunc();
        if steps != 0.0 {
            t.wheel_acc -= steps * row_h;
            let delta = -steps as isize;
            let max_scroll = match t.view {
                ViewMode::Full => n.saturating_sub(rows),
                ViewMode::Brief => n.div_ceil(rows).saturating_sub(t.page_cols.max(1)),
            };
            t.scroll = (t.scroll as isize + delta).clamp(0, max_scroll as isize) as usize;
        }
    }

    fn scrollbar_to(&mut self, side: usize, p: Point<Pixels>) {
        let Some(track) = self.geo.borrow().scrollbars[side] else {
            return;
        };
        let t = self.panels[side].tab_mut();
        let n = t.entries.len();
        let rows = t.page_rows.max(1);
        if n <= rows {
            return;
        }
        let frac_h = (rows as f32 / n as f32).clamp(0.05, 1.0);
        let thumb_h = (wd::h(&track) * frac_h).max(16.0);
        let max_scroll = (n - rows) as f32;
        let f = ((f32::from(p.y) - wd::y(&track) - thumb_h / 2.0) / (wd::h(&track) - thumb_h).max(1.0)).clamp(0.0, 1.0);
        t.scroll = (f * max_scroll).round() as usize;
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let held = ev.pressed_button == Some(MouseButton::Left);
        if !held {
            if self.split_drag || self.sb_drag.is_some() || self.column_drag.is_some() {
                self.split_drag = false;
                self.sb_drag = None;
                self.column_drag = None;
            }
            self.drag = None;
            self.drag_pos = None;
            return;
        }
        if let Some(drag) = &self.column_drag {
            let minimums: [f32; 5] = [40.0, 24.0, 40.0, 60.0, 40.0];
            let i = drag.divider;
            let left_min = minimums[i].min(drag.widths[i]);
            let right_min = minimums[i + 1].min(drag.widths[i + 1]);
            let delta = (f32::from(ev.position.x) - drag.start_x)
                .clamp(left_min - drag.widths[i], drag.widths[i + 1] - right_min);
            let mut widths = drag.widths;
            widths[i] += delta;
            widths[i + 1] -= delta;
            self.panels[drag.side].column_widths = widths;
        } else if self.split_drag {
            let full = self.geo.borrow().panels;
            if wd::w(&full) > 0.0 {
                self.split = ((f32::from(ev.position.x) - wd::x(&full)) / wd::w(&full)).clamp(0.15, 0.85);
            }
        } else if let Some(side) = self.sb_drag {
            self.scrollbar_to(side, ev.position);
        } else {
            return;
        }
        cx.notify();
    }

    pub(crate) fn drag_files(&self, side: usize, row: usize) -> DragFiles {
        let t = self.panels[side].tab();
        let Some(e) = t.entries.get(row) else {
            return DragFiles {
                side,
                paths: Vec::new(),
                directories: Vec::new(),
            };
        };
        if e.is_up || e.inner.is_some() {
            return DragFiles {
                side,
                paths: Vec::new(),
                directories: Vec::new(),
            };
        }
        let entries: Vec<&Entry> = if e.selected {
            t.entries
                .iter()
                .filter(|x| x.selected && !x.is_up && x.inner.is_none())
                .collect()
        } else {
            vec![e]
        };
        DragFiles {
            side,
            paths: entries.iter().map(|e| e.path.clone()).collect(),
            directories: entries.iter().map(|e| e.is_dir).collect(),
        }
    }

    fn mouse_up(&mut self, _ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.split_drag = false;
        self.sb_drag = None;
        self.column_drag = None;
        self.drag = None;
        self.drag_pos = None;
        self.after_event(window, cx);
    }

    /// Files dragged from one panel were released at `p`.
    fn drop_files(&mut self, d: DragFiles, p: Point<Pixels>, is_move: bool) {
        let target_side = 1 - d.side;
        if !self.list_rects[target_side].contains(&p) {
            return;
        }
        let t = self.panels[target_side].tab();
        let Some(base) = t.loc.as_fs().map(|p| p.to_path_buf()) else {
            return self.error("Can only drop files into a normal directory.");
        };
        let dest = match self.hit_test(target_side, p).and_then(|i| t.entries.get(i)) {
            Some(e) if e.is_dir && !e.is_up => e.path.clone(),
            _ => base,
        };
        let mut s = dest.to_string_lossy().into_owned();
        if !s.ends_with(std::path::MAIN_SEPARATOR) {
            s.push(std::path::MAIN_SEPARATOR);
        }
        let what = format!("{} item(s)", d.paths.len());
        let verb = if is_move { "Move" } else { "Copy" };
        self.active = d.side;
        self.dialog = Some(Dialog::Input(InputDialog::new(
            verb,
            &format!("{verb} {what} to:"),
            s,
            InputKind::CopyTo {
                sources: d.paths,
                is_move,
            },
        )));
    }

    /// Files dropped onto the window from another application.
    pub(crate) fn dropped_files(&mut self, files: Vec<PathBuf>, pos: Point<Pixels>) {
        let side = (0..2)
            .find(|s| self.list_rects[*s].contains(&pos))
            .unwrap_or(self.active);
        self.dropped_files_on_side(files, pos, side);
    }

    fn dropped_files_on_side(&mut self, files: Vec<PathBuf>, pos: Point<Pixels>, side: usize) {
        let files: Vec<PathBuf> = files.into_iter().filter(|p| !p.as_os_str().is_empty()).collect();
        if files.is_empty() || !self.panel_mode() {
            return;
        }
        let t = self.panels[side].tab();
        let Some(base) = t.loc.as_fs().map(|p| p.to_path_buf()) else {
            return;
        };
        let dest = match self.hit_test(side, pos).and_then(|i| t.entries.get(i)) {
            Some(e) if e.is_dir && !e.is_up => e.path.clone(),
            _ => base,
        };
        self.active = side;
        let mut s = dest.to_string_lossy().into_owned();
        if !s.ends_with(std::path::MAIN_SEPARATOR) {
            s.push(std::path::MAIN_SEPARATOR);
        }
        self.dialog = Some(Dialog::Input(InputDialog::new(
            "Copy",
            &format!("Copy {} dropped item(s) to:", files.len()),
            s,
            InputKind::CopyTo {
                sources: files,
                is_move: false,
            },
        )));
    }

    /// Run the action a mouse handler left behind (it needs the app context).
    fn run_pending(&mut self, cx: &mut gpui::App) {
        if let Some(a) = self.pending_action.take() {
            self.action(cx, a);
        }
    }

    /// A mouse handler for the main window: runs `f`, then any pending action, then redraws.
    fn on_mouse<E: 'static>(
        f: impl Fn(&mut App, &E, &mut Window, &mut Context<App>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&E, &mut Window, &mut gpui::App) + 'static {
        let view = cx.weak_entity();
        move |e: &E, window: &mut Window, cx: &mut gpui::App| {
            let _ = view.update(cx, |app, cx| {
                f(app, e, window, cx);
                app.run_pending(cx);
                app.after_event(window, cx);
            });
        }
    }

    // ------------------------------------------------------------ view parts

    /// The in-window menu bar. With client-side decorations (GNOME on Wayland) it
    /// is the title bar too: drag area with the title, and the window buttons.
    fn menu_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let csd = wd::client_decorated(window);
        let open = match &self.popup {
            Some(Popup {
                kind: PopupKind::MainMenu(i),
                ..
            }) => Some(*i),
            _ => None,
        };
        let titles: Vec<&'static str> = self.menu_model().iter().map(|m| m.title).collect();
        let quit = |app: &mut App, _: &mut Window, cx: &mut Context<App>| app.quit(cx);
        div()
            .id("menu-bar")
            .flex()
            .flex_row()
            .items_center()
            .px(px(2.0))
            .py(px(1.0))
            .when(csd, |d| d.h(px(34.0)))
            .bg(c.window_bg)
            .border_b_1()
            .border_color(c.border)
            .when(csd, |d| d.child(wd::window_buttons(false, window, &c, cx, quit)))
            .children(titles.into_iter().enumerate().map(|(i, title)| {
                let geo = self.geo.clone();
                div()
                    .id(("menu-title", i))
                    .relative()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .cursor_pointer()
                    .when(open == Some(i), |d| d.bg(c.accent).text_color(c.accent_text))
                    .when(open != Some(i), |d| d.hover(move |s| s.bg(c.widget_hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        App::on_mouse(
                            move |app, _: &MouseDownEvent, _, _| {
                                let is_open = matches!(&app.popup, Some(p) if p.kind == PopupKind::MainMenu(i));
                                if is_open {
                                    app.popup = None;
                                } else if app.panel_mode() {
                                    let pos = app.menu_title_pos(i);
                                    app.open_popup(PopupKind::MainMenu(i), pos);
                                }
                            },
                            cx,
                        ),
                    )
                    .on_hover(cx.listener(move |app, hovered: &bool, _, cx| {
                        let other_open =
                            matches!(&app.popup, Some(p) if matches!(p.kind, PopupKind::MainMenu(j) if j != i));
                        if *hovered && other_open {
                            let pos = app.menu_title_pos(i);
                            app.open_popup(PopupKind::MainMenu(i), pos);
                            cx.notify();
                        }
                    }))
                    .child(title)
                    .child(
                        canvas(
                            move |b, _, _| {
                                geo.borrow_mut().fields.insert(MENU_TITLE_BASE + i, b);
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
                d.child(wd::title_drag_area(application_title(), &c, self.title_moving.clone()))
                    .child(wd::window_buttons(true, window, &c, cx, quit))
            })
            .into_any_element()
    }

    fn fkey_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let style = fkey_style(cfg!(target_os = "macos"));
        let keys: [(&str, &str, Action); 7] = [
            ("F3", "View", Action::View),
            ("F4", "Edit", Action::Edit),
            ("F5", "Copy", Action::Copy),
            ("F6", "Move", Action::Move),
            ("F7", "NewFolder", Action::Mkdir),
            ("F8", "Delete", Action::Delete),
            ("Alt+F4", "Exit", Action::Quit),
        ];
        div()
            .id("fkey-bar")
            .debug_selector(|| "fkey-bar".into())
            .flex()
            .flex_row()
            .gap(px(style.gap))
            .px(px(style.outer_x))
            .py(px(style.outer_y))
            .overflow_hidden()
            .children(keys.into_iter().enumerate().map(|(i, (k, label, a))| {
                wd::button(("fkey", i), format!("{k} {label}"), &c, true)
                    .flex_1()
                    .min_w(px(0.0))
                    .px(px(style.button_x))
                    .py(px(style.button_y))
                    .truncate()
                    .debug_selector(move || format!("fkey-{i}"))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if app.panel_mode() {
                            app.action(cx, a);
                        }
                        app.after_event(window, cx);
                    }))
            }))
            .into_any_element()
    }

    fn cmdline(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let fs = self.settings.font_size;
        let row_h = wd::row_height(fs);
        let dir = self.tab().loc.fs_dir();
        let prompt = format!("{}>", dir.display());
        let ui = wd::ui_font();
        let max = f32::from(window.viewport_size().width) * 0.35;
        let prompt = util::elide_start(&prompt, max, |s| wd::text_width(window, s, &ui, fs));
        let entity = cx.entity();
        let field = canvas(
            |_, _, _| (),
            move |b, _, window, cx| entity.update(cx, |app, cx| app.paint_cmdline(b, window, cx)),
        )
        .size_full();
        let ops: Vec<(u64, String, f64)> = self
            .ops
            .iter()
            .filter(|o| o.background)
            .map(|op| {
                let p = op.progress.lock().unwrap();
                let pct = if p.total_bytes > 0 {
                    p.done_bytes as f64 * 100.0 / p.total_bytes as f64
                } else {
                    0.0
                };
                (op.id, op.title.clone(), pct)
            })
            .collect();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(4.0))
            .py(px(2.0))
            .child(div().flex_shrink_0().text_color(c.text_dim).child(prompt))
            .child(
                div()
                    .id("cmdline")
                    .flex_1()
                    .min_w(px(40.0))
                    .h(px(row_h + 2.0))
                    .bg(c.panel_bg)
                    .border_1()
                    .border_color(c.border)
                    .rounded(px(2.0))
                    .cursor(gpui::CursorStyle::IBeam)
                    .tooltip(wd::tip(
                        "Type to enter a command. Enter: run   Shift+Enter: run in terminal   Esc: clear   Ctrl+E / Alt+F8: history",
                        &c,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        App::on_mouse(|app, ev: &MouseDownEvent, window, _| app.cmdline_click(ev.position, window), cx),
                    )
                    .child(field),
            )
            .children(ops.into_iter().map(|(id, title, pct)| {
                wd::small_button(("bg-op", id as usize), format!("{title} {pct:.0}%"), &c, false)
                    .flex_shrink_0()
                    .tooltip(wd::tip("Show progress", &c))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if let Some(op) = app.ops.iter_mut().find(|o| o.id == id) {
                            op.background = false;
                        }
                        app.after_event(window, cx);
                    }))
            }))
            .when_some(self.status.as_ref(), |d, (msg, _)| {
                d.child(div().flex_shrink_0().max_w(gpui::relative(0.4)).italic().child(msg.clone()))
            })
            .into_any_element()
    }

    fn cmd_look(&self) -> FieldLook {
        let field = crate::text_field::TextField {
            head: self
                .cmd
                .char_indices()
                .nth(self.cmd_cursor)
                .map(|(i, _)| i)
                .unwrap_or(self.cmd.len()),
            anchor: 0,
            text: self.cmd.clone(),
            marked: None,
        };
        let mut look = FieldLook::new(&field, false, &self.colors, wd::mono_font(), self.settings.font_size);
        look.sel = 0..0;
        look
    }

    fn paint_cmdline(&mut self, b: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        let inner = rect(wd::x(&b) + 4.0, wd::y(&b), wd::w(&b) - 8.0, wd::h(&b));
        self.cmd_rect = b;
        let mut look = self.cmd_look();
        let caret_on = self.panel_mode() && self.popup.is_none();
        look.focused = caret_on && (self.now * 2.0) as i64 % 2 == 0;
        wd::paint_field(window, cx, &look, inner);
        let mut g = self.geo.borrow_mut();
        g.fields.insert(FIELD_CMD, inner);
        if caret_on {
            g.caret = Some(wd::field_caret_bounds(window, &look, inner));
        }
    }

    fn cmdline_click(&mut self, pos: Point<Pixels>, window: &mut Window) {
        if !self.panel_mode() {
            return;
        }
        let Some(inner) = self.geo.borrow().fields.get(&FIELD_CMD).copied() else {
            return;
        };
        let look = self.cmd_look();
        let at = wd::field_index_at(window, &look, inner, f32::from(pos.x));
        self.cmd_cursor = self.cmd[..at].chars().count();
    }

    fn panel_view(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let c = self.colors;
        let fs = self.settings.font_size;
        let small = (fs * 0.85).round();
        let row_h = wd::row_height(fs);
        let is_active = side == self.active;
        let drives = self.drives.lock().unwrap().clone();
        let cur_dir = self.panels[side].tab().loc.fs_dir();
        let cur_drive = drives::drive_for_path(&drives, &cur_dir).cloned();
        let mut col = div()
            .id(("panel", side))
            .flex()
            .flex_col()
            .h_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .gap(px(2.0));

        // --- drive buttons
        if self.settings.show_drive_buttons {
            let buttons = drives.iter().enumerate().map(|(i, d)| {
                let selected = match d.kind {
                    DriveKind::Home => cur_dir == d.path,
                    _ => cur_drive.as_ref().map(|x| x.path == d.path).unwrap_or(false) && cur_dir != util::home_dir(),
                };
                let icon = match d.kind {
                    DriveKind::Removable => "⏏",
                    DriveKind::Network => "🖧",
                    DriveKind::CdRom => "💿",
                    DriveKind::Home => "🏠",
                    _ => "🖴",
                };
                let label = if cfg!(windows) {
                    format!("{icon}{}", d.label)
                } else {
                    format!("{icon} {}", d.label)
                };
                let tip = format!(
                    "{}{}\n{} free of {}",
                    d.path.display(),
                    if d.volume.is_empty() {
                        String::new()
                    } else {
                        format!("  [{}]", d.volume)
                    },
                    util::format_size_short(d.free),
                    util::format_size_short(d.total)
                );
                let path = d.path.clone();
                wd::small_button(("drive", side * 1000 + i), label, &c, selected)
                    .tooltip(wd::tip(tip, &c))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        if app.panel_mode() {
                            app.activate_side(side);
                            app.go(side, Location::Fs(path.clone()), None);
                        }
                        app.after_event(window, cx);
                    }))
            });
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(2.0))
                    .text_size(px(small))
                    .children(buttons),
            );
        }

        // --- drive info row
        let combo_label = format!(
            "{} ▾",
            cur_drive
                .as_ref()
                .map(|d| d.label.clone())
                .unwrap_or_else(|| "?".into())
        );
        let free = cur_drive.as_ref().map(|d| {
            let vol = if d.volume.is_empty() {
                String::new()
            } else {
                format!("[{}]  ", d.volume)
            };
            format!(
                "{vol}{} of {} free",
                util::format_size_short(d.free),
                util::format_size_short(d.total)
            )
        });
        let nav = |id: &'static str, label: String, tip: &'static str, a: Action, cx: &mut Context<Self>| {
            wd::small_button((id, side), label, &c, false)
                .tooltip(wd::tip(tip, &c))
                .on_click(cx.listener(move |app, _, window, cx| {
                    if app.panel_mode() {
                        app.activate_side(side);
                        app.action(cx, a);
                    }
                    app.after_event(window, cx);
                }))
        };
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .text_size(px(small))
                .child(
                    wd::small_button(("drive-combo", side), combo_label, &c, false)
                        .min_w(px(56.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            App::on_mouse(
                                move |app, ev: &MouseDownEvent, _, _| {
                                    if app.panel_mode() {
                                        app.activate_side(side);
                                        app.open_popup(PopupKind::Drives(side), ev.position);
                                    }
                                },
                                cx,
                            ),
                        ),
                )
                .children(free.map(|f| div().text_color(c.text_dim).child(f)))
                .child(div().flex_1())
                .child(nav(
                    "hot",
                    "★".into(),
                    "Directory hotlist (Ctrl+D)",
                    Action::Hotlist,
                    cx,
                ))
                .child(nav(
                    "root",
                    std::path::MAIN_SEPARATOR.to_string(),
                    "Root directory (Ctrl+\\)",
                    Action::Root,
                    cx,
                ))
                .child(nav(
                    "up",
                    "..".into(),
                    "Parent directory (Backspace)",
                    Action::Parent,
                    cx,
                )),
        );

        // --- tabs
        let ntabs = self.panels[side].tabs.len();
        if ntabs > 1 {
            let tabs = self.panels[side].tabs.iter().enumerate().map(|(i, t)| {
                let mut title = t.title();
                if title.chars().count() > 20 {
                    title = format!("{}…", title.chars().take(19).collect::<String>());
                }
                let on = i == self.panels[side].active;
                wd::tab(("tab", side * 1000 + i), title, &c, on)
                    .debug_selector(move || format!("panel-tab-{side}-{i}"))
                    .tooltip(wd::tip(t.loc.display(), &c))
                    .on_mouse_down(
                        MouseButton::Left,
                        App::on_mouse(
                            move |app, ev: &MouseDownEvent, _, _| {
                                if ev.click_count >= 2 {
                                    app.close_tab(side, i);
                                } else {
                                    app.switch_tab(side, i);
                                }
                            },
                            cx,
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        App::on_mouse(move |app, _: &MouseDownEvent, _, _| app.close_tab(side, i), cx),
                    )
            });
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_end()
                    .flex_wrap()
                    .gap(px(0.0))
                    .px(px(2.0))
                    .pt(px(2.0))
                    .border_b_1()
                    .border_color(c.border)
                    .text_size(px(small))
                    .children(tabs),
            );
        }

        // --- path header
        let (hbg, hfg) = if is_active {
            (c.header_active_bg, c.header_active_text)
        } else {
            (c.header_inactive_bg, c.header_inactive_text)
        };
        let header = {
            let t = self.panels[side].tab();
            let mut text = t.loc.display();
            if !matches!(t.loc, Location::List { .. }) {
                if !text.ends_with(std::path::MAIN_SEPARATOR) {
                    text.push(std::path::MAIN_SEPARATOR);
                }
                text.push_str(match &t.show_filter {
                    ShowFilter::All => "*.*",
                    ShowFilter::Programs => "<programs>",
                    ShowFilter::Custom(m) => m.as_str(),
                });
            }
            if let Some(q) = &t.quick_filter {
                text.push_str(&format!("   [filter: {q}]"));
            }
            let width = {
                let w = wd::w(&self.list_rects[side]);
                if w > 0.0 {
                    w
                } else {
                    f32::from(window.viewport_size().width) * if side == 0 { self.split } else { 1.0 - self.split }
                }
            };
            let ui = wd::ui_font();
            let text = util::elide_start(&text, width - 12.0, |s| wd::text_width(window, s, &ui, fs));
            self.header_text[side] = text.clone();
            text
        };
        col = col.child(
            div()
                .id(("header", side))
                .h(px(row_h + 2.0))
                .flex()
                .items_center()
                .px(px(5.0))
                .bg(hbg)
                .text_color(hfg)
                .rounded(px(2.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .tooltip(wd::tip("Double-click: enter a path   Right-click: history", &c))
                .on_mouse_down(
                    MouseButton::Left,
                    App::on_mouse(
                        move |app, ev: &MouseDownEvent, _, _| {
                            if app.panel_mode() {
                                app.activate_side(side);
                                if ev.click_count >= 2 {
                                    app.pending_action = Some(Action::GoToPath);
                                }
                            }
                        },
                        cx,
                    ),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    App::on_mouse(
                        move |app, _: &MouseDownEvent, _, _| {
                            if app.panel_mode() {
                                app.activate_side(side);
                                app.pending_action = Some(Action::HistList);
                            }
                        },
                        cx,
                    ),
                )
                .child(header),
        );

        // --- quick view replaces the inactive panel
        if self.quick_view && !is_active {
            let entity = cx.entity();
            let status = self
                .qv
                .as_ref()
                .map(|v| format!("{}  |  {}", util::file_name_string(&v.path), v.status_text()));
            col = col.child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.0))
                            .on_scroll(cx.listener(|app, ev: &ScrollEvent, _, cx| {
                                if let Some(v) = app.qv.as_mut() {
                                    v.wheel(f32::from(ev.delta.pixel_delta(px(20.0)).y));
                                    cx.notify();
                                }
                            }))
                            .child(
                                canvas(
                                    |_, _, _| (),
                                    move |b, _, window, cx| {
                                        entity.update(cx, |app, cx| app.paint_quick_view(side, b, window, cx))
                                    },
                                )
                                .size_full(),
                            ),
                    )
                    .children(status.map(|s| {
                        div()
                            .px(px(4.0))
                            .bg(c.column_bg)
                            .text_color(c.column_text)
                            .text_size(px(small))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(s)
                    })),
            );
            return col.into_any_element();
        }

        // --- column headers (full view)
        if self.panels[side].tab().view == ViewMode::Full {
            let entity = cx.entity();
            let prepaint_entity = entity.clone();
            col = col.child(
                div()
                    .id(("colheads", side))
                    .h(px(row_h))
                    .flex_shrink_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        App::on_mouse(
                            move |app, ev: &MouseDownEvent, _, _| {
                                if !app.panel_mode() {
                                    return;
                                }
                                let (divider, widths, hit) = {
                                    let geometry = app.geo.borrow();
                                    (
                                        app.column_divider_at(ev.position)
                                            .filter(|(s, _)| *s == side)
                                            .map(|(_, i)| i),
                                        geometry.colwidths[side],
                                        geometry.colheads[side]
                                            .iter()
                                            .find(|(_, b)| b.contains(&ev.position))
                                            .map(|(m, _)| *m),
                                    )
                                };
                                if let Some(divider) = divider {
                                    app.column_drag = Some(ColumnDrag {
                                        side,
                                        divider,
                                        start_x: f32::from(ev.position.x),
                                        widths,
                                    });
                                    app.activate_side(side);
                                    return;
                                }
                                app.activate_side(side);
                                if let Some(m) = hit {
                                    app.panels[side].tab_mut().set_sort(m);
                                }
                            },
                            cx,
                        ),
                    )
                    .child(
                        canvas(
                            move |b, window, cx| {
                                prepaint_entity.update(cx, |app, _| {
                                    app.column_dividers(side, b, window)
                                        .into_iter()
                                        .map(|r| window.insert_hitbox(r, gpui::HitboxBehavior::Normal))
                                        .collect::<Vec<_>>()
                                })
                            },
                            move |b, hitboxes, window, cx| {
                                for hitbox in hitboxes {
                                    window.set_cursor_style(gpui::CursorStyle::ResizeColumn, &hitbox);
                                }
                                entity.update(cx, |app, cx| app.paint_colheads(side, b, window, cx))
                            },
                        )
                        .size_full(),
                    ),
            );
        }

        // --- file list
        let entity = cx.entity();
        let drag = self.drag_files(side, self.panels[side].tab().cursor);
        col = col.child(
            div()
                .id(("list", side))
                .flex_1()
                .min_h(px(row_h))
                .on_mouse_down(
                    MouseButton::Left,
                    App::on_mouse(
                        move |app, ev: &MouseDownEvent, window, _| app.list_mouse_down(side, ev, window),
                        cx,
                    ),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    App::on_mouse(move |app, ev: &MouseDownEvent, _, _| app.list_right_down(side, ev), cx),
                )
                .on_drag(drag, move |drag, _, _, cx| {
                    let paths = drag.paths.clone().into();
                    cx.new(|_| ExternalPaths(paths))
                })
                .external_drag_payload::<DragFiles>(|drag, _, _| drag.file_drag_paths().map(ExternalDragPayload::Files))
                .on_drag_move::<DragFiles>(cx.listener(|app, event: &DragMoveEvent<DragFiles>, _, cx| {
                    let drag = event.drag(cx).clone();
                    if !drag.paths.is_empty() {
                        app.drag = Some(drag);
                        app.drag_pos = Some(event.event.position);
                        cx.notify();
                    }
                }))
                .on_drop::<DragFiles>(cx.listener(move |app, drag: &DragFiles, window, cx| {
                    let is_move = app.modifiers.shift;
                    app.drag = None;
                    app.drag_pos = None;
                    app.drop_files(drag.clone(), window.mouse_position(), is_move);
                    app.after_event(window, cx);
                }))
                .on_drop::<ExternalPaths>(cx.listener(move |app, paths: &ExternalPaths, window, cx| {
                    app.dropped_files_on_side(paths.paths().to_vec(), window.mouse_position(), side);
                    app.after_event(window, cx);
                }))
                .on_scroll(cx.listener(move |app, ev: &ScrollEvent, _, cx| {
                    app.list_wheel(side, ev);
                    cx.notify();
                }))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |b, _, window, cx| entity.update(cx, |app, cx| app.paint_list(side, b, window, cx)),
                    )
                    .size_full(),
                ),
        );

        // --- quick search box
        if let Some(q) = self.quick.as_ref().filter(|q| q.side == side) {
            let label = if q.filter { "Filter:" } else { "Search:" };
            col = col.child(
                div().px(px(4.0)).py(px(2.0)).child(
                    div()
                        .w(gpui::relative(0.6))
                        .min_w(px(160.0))
                        .px(px(4.0))
                        .bg(c.panel_bg)
                        .border_2()
                        .border_color(c.header_active_bg)
                        .rounded(px(2.0))
                        .child(format!("{label} {}▏", q.text)),
                ),
            );
        }

        // --- status line
        let t = self.panels[side].tab();
        let (sf, tf, sd, td, sb, tb) = t.stats();
        let status = if let Some(e) = &t.error {
            e.clone()
        } else {
            format!(
                "{} / {} in {} / {} file(s), {} / {} dir(s)",
                util::format_size_short(sb),
                util::format_size_short(tb),
                sf,
                tf,
                sd,
                td
            )
        };
        col = col.child(
            div()
                .h(px(row_h))
                .flex_shrink_0()
                .flex()
                .items_center()
                .px(px(4.0))
                .bg(c.column_bg)
                .text_color(c.column_text)
                .text_size(px(fs - 1.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(status),
        );
        col.into_any_element()
    }

    fn switch_tab(&mut self, side: usize, i: usize) {
        if !self.panel_mode() {
            return;
        }
        let sh = self.settings.show_hidden;
        let p = &mut self.panels[side];
        if i < p.tabs.len() {
            p.active = i;
            let _ = p.tab_mut().load(sh, None);
        }
        self.activate_side(side);
    }

    fn close_tab(&mut self, side: usize, i: usize) {
        if !self.panel_mode() {
            return;
        }
        let p = &mut self.panels[side];
        if p.tabs.len() > 1 && i < p.tabs.len() {
            p.tabs.remove(i);
            p.active = p.active.min(p.tabs.len() - 1);
        }
    }

    fn ops_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.colors;
        let fs = self.settings.font_size;
        for op in self.ops.iter_mut() {
            if op.progress.lock().unwrap().question.is_some() {
                op.background = false;
            }
        }
        let op = self.ops.iter().find(|op| !op.background)?;
        let id = op.id;
        let p = op.progress.lock().unwrap();
        let question = p.question.clone();
        let total = if p.total_bytes > 0 {
            p.done_bytes as f32 / p.total_bytes as f32
        } else if p.total_files > 0 {
            p.done_files as f32 / p.total_files as f32
        } else {
            0.0
        };
        let file = if p.file_bytes > 0 {
            p.file_done as f32 / p.file_bytes as f32
        } else {
            0.0
        };
        let current = p.current.clone();
        let target = p.target.clone();
        let scanning = p.scanning;
        let (df, tf, db, tb) = (p.done_files, p.total_files, p.done_bytes, p.total_bytes);
        drop(p);
        let elapsed = op.started.elapsed().as_secs_f64().max(0.1);
        let speed = db as f64 / elapsed;
        let title = op.title.clone();
        let body =
            if let Some(q) = question {
                let answers = q.answers.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(q.title.clone()))
                    .child(
                        div()
                            .font_family(wd::mono_font().family)
                            .children(q.text.lines().map(|l| div().child(l.to_string()))),
                    )
                    .child(div().flex().flex_row().flex_wrap().gap(px(6.0)).children(
                        answers.into_iter().enumerate().map(|(i, a)| {
                            wd::button(("answer", i), a.label(), &c, true).on_click(cx.listener(
                                move |app, _, window, cx| {
                                    if let Some(op) = app.ops.iter().find(|o| o.id == id) {
                                        let _ = op.answer_tx.send(a);
                                    }
                                    app.after_event(window, cx);
                                },
                            ))
                        }),
                    ))
            } else {
                let lines = if scanning {
                    vec!["Counting files…".to_string()]
                } else {
                    let mut v = vec![format!("From: {current}")];
                    if !target.is_empty() {
                        v.push(format!("To:   {target}"));
                    }
                    v
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .children(
                        lines
                            .into_iter()
                            .map(|l| div().overflow_hidden().whitespace_nowrap().child(l)),
                    )
                    .child(wd::progress_bar(file, &c, 8.0, None))
                    .child(wd::progress_bar(
                        total,
                        &c,
                        (fs * 1.3).round(),
                        Some(format!("{:.0}%", total.clamp(0.0, 1.0) * 100.0)),
                    ))
                    .child(format!(
                        "{df} / {tf} file(s),  {} / {},  {}/s",
                        util::format_size_short(db),
                        util::format_size_short(tb),
                        util::format_size_short(speed as u64)
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(wd::button("op-cancel", "Cancel", &c, true).on_click(cx.listener(
                                move |app, _, window, cx| {
                                    if let Some(op) = app.ops.iter().find(|o| o.id == id) {
                                        op.cancel.store(true, Ordering::Relaxed);
                                    }
                                    app.after_event(window, cx);
                                },
                            )))
                            .child(
                                wd::button("op-bg", "Background", &c, true)
                                    .tooltip(wd::tip(
                                        "Continue in background; progress is shown next to the command line",
                                        &c,
                                    ))
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(op) = app.ops.iter_mut().find(|o| o.id == id) {
                                            op.background = true;
                                        }
                                        app.after_event(window, cx);
                                    })),
                            ),
                    )
            };
        Some(wd::modal(&c, 560.0, title, fs, body).into_any_element())
    }

    fn popup_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.popup.as_ref()?;
        let top = match p.kind {
            PopupKind::MainMenu(i) => f32::from(self.menu_title_pos(i).y),
            _ => 0.0,
        };
        Some(
            wd::popup_menu(
                "popup",
                &p.items,
                p.hover,
                p.pos,
                top,
                &self.colors,
                self.settings.font_size,
                cx,
                |app: &mut App, i, window, cx| {
                    app.popup_pick(i, cx);
                    app.after_event(window, cx);
                },
                |app: &mut App, window, cx| {
                    app.popup = None;
                    app.after_event(window, cx);
                },
            )
            .into_any_element(),
        )
    }

    fn drag_view(&self) -> Option<AnyElement> {
        let d = self.drag.as_ref()?;
        let pos = self.drag_pos?;
        let c = self.colors;
        let verb = if self.modifiers.shift { "Move" } else { "Copy" };
        Some(
            deferred(
                anchored().position(point(pos.x + px(14.0), pos.y + px(10.0))).child(
                    div()
                        .px(px(6.0))
                        .py(px(3.0))
                        .bg(c.popup_bg)
                        .text_color(c.text)
                        .border_1()
                        .border_color(c.widget_border)
                        .rounded(px(3.0))
                        .shadow_md()
                        .child(format!("{verb} {} item(s)", d.paths.len())),
                ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    // ------------------------------------------------------------ painting

    fn paint_colheads(&mut self, side: usize, b: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        let c = self.colors;
        let fs = self.settings.font_size;
        let ui = wd::ui_font();
        wd::fill_rect(window, b, c.column_bg);
        let cols = self.column_layout(side, b, window);
        let t = self.panels[side].tab();
        let heads = [
            ("Name", SortMode::Name, 1),
            ("Ext", SortMode::Ext, 2),
            ("Size", SortMode::Size, 3),
            ("Date", SortMode::Date, 4),
            ("Attr", SortMode::Unsorted, 5),
        ];
        let mut hits = Vec::new();
        let mut dividers = Vec::new();
        let (y, h) = (wd::y(&b), wd::h(&b));
        for (label, mode, ci) in heads {
            let (x0, x1) = cols.range(ci);
            if x1 - x0 < 4.0 {
                continue;
            }
            let left = if ci == 1 { cols.x[0] } else { x0 };
            let r = rect(left, y, x1 - left, h);
            let arrow = if t.sort == mode && ci != 5 {
                if t.sort_desc {
                    " ↓"
                } else {
                    " ↑"
                }
            } else {
                ""
            };
            let s = format!("{label}{arrow}");
            wd::clipped(window, r, |window| {
                if ci == 3 {
                    wd::text_right(window, cx, &s, x1 - 6.0, y, h, &ui, fs - 1.0, c.column_text);
                } else {
                    wd::text(window, cx, &s, left + 4.0, y, h, &ui, fs - 1.0, c.column_text);
                }
            });
            wd::vline(window, x1 - 1.0, y, y + h, 1.0, c.border);
            if ci < 5 && x1 - x0 >= 4.0 {
                dividers.push((ci - 1, rect(x1 - 4.0, y, 8.0, h)));
            }
            if ci != 5 {
                hits.push((mode, r));
            }
        }
        let mut geo = self.geo.borrow_mut();
        geo.colheads[side] = hits;
        geo.coldivs[side] = dividers;
        geo.colwidths[side] = cols.widths;
    }

    fn column_layout(&self, side: usize, b: Bounds<Pixels>, window: &Window) -> Cols {
        let ch = wd::char_width(window, &wd::ui_font(), self.settings.font_size, '0');
        Cols::new(wd::x(&b), wd::w(&b) - 12.0, ch, self.panels[side].column_widths)
    }

    fn column_dividers(&self, side: usize, b: Bounds<Pixels>, window: &Window) -> Vec<Bounds<Pixels>> {
        let cols = self.column_layout(side, b, window);
        (1..5)
            .filter_map(|ci| {
                let (x0, x1) = cols.range(ci);
                (x1 - x0 >= 4.0).then(|| rect(x1 - 4.0, wd::y(&b), 8.0, wd::h(&b)))
            })
            .collect()
    }

    pub(crate) fn column_divider_at(&self, p: Point<Pixels>) -> Option<(usize, usize)> {
        if !self.panel_mode() {
            return None;
        }
        self.geo
            .borrow()
            .coldivs
            .iter()
            .enumerate()
            .find_map(|(side, dividers)| {
                dividers
                    .iter()
                    .find(|(_, bounds)| bounds.contains(&p))
                    .map(|(divider, _)| (side, *divider))
            })
    }

    fn paint_list(&mut self, side: usize, list: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        self.list_rects[side] = list;
        let c = self.colors;
        let fs = self.settings.font_size;
        let row_h = wd::row_height(fs);
        let font = wd::ui_font();
        let ch = wd::char_width(window, &font, fs, '0');
        let is_active = side == self.active;
        let dyn_sizes = self.settings.dynamic_sizes;
        let date_fmt = self.settings.date_format.clone();
        let drop_hover = self.drag.as_ref().map(|d| d.side != side).unwrap_or(false)
            && self.drag_pos.is_some_and(|p| list.contains(&p));
        let rename_idx = self.rename.as_ref().filter(|r| r.side == side).map(|r| r.index);
        let cols = Cols::new(wd::x(&list), wd::w(&list) - 12.0, ch, self.panels[side].column_widths);
        let attr_font = wd::mono_font();
        let (lx, ly, lw, lh) = (wd::x(&list), wd::y(&list), wd::w(&list), wd::h(&list));
        wd::fill_rect(window, list, c.panel_bg);
        let t = self.panels[side].tab_mut();
        let n = t.entries.len();
        let rows = ((lh / row_h).floor() as usize).max(1);
        t.page_rows = rows;
        let mut scrollbar = None;
        wd::clipped(window, list, |window| match t.view {
            ViewMode::Full => {
                t.page_cols = 1;
                if t.ensure_visible {
                    if t.cursor < t.scroll {
                        t.scroll = t.cursor;
                    } else if t.cursor >= t.scroll + rows {
                        t.scroll = t.cursor + 1 - rows;
                    }
                    t.ensure_visible = false;
                }
                t.scroll = t.scroll.min(n.saturating_sub(rows));
                for row in 0..rows {
                    let i = t.scroll + row;
                    if i >= n {
                        break;
                    }
                    let e = &t.entries[i];
                    let y = ly + row as f32 * row_h;
                    let r = rect(lx, y, lw - 10.0, row_h);
                    let is_cursor = i == t.cursor;
                    let color = row_color(e, is_cursor && is_active, &c);
                    if is_cursor {
                        if is_active {
                            wd::fill_rect(window, r, c.cursor_bg);
                        } else {
                            wd::stroke_rect(window, r, 1.0, c.cursor_inactive);
                        }
                    }
                    draw_icon(window, cols.x[0] + 2.0, y + row_h / 2.0, e, &c);
                    if Some(i) == rename_idx {
                        continue;
                    }
                    let cell = |ci: usize| {
                        let (a, b) = cols.range(ci);
                        rect(a, y, b - 4.0 - a, row_h)
                    };
                    let name = if e.is_dir {
                        e.name.clone()
                    } else if cols.x[3] - cols.x[2] > 1.0 {
                        e.stem().to_string()
                    } else {
                        e.name.clone()
                    };
                    wd::clipped(window, cell(1), |window| {
                        wd::text(window, cx, &name, cols.x[1] + 2.0, y, row_h, &font, fs, color);
                    });
                    if cols.x[3] - cols.x[2] > 1.0 {
                        wd::clipped(window, cell(2), |window| {
                            wd::text(window, cx, e.ext(), cols.x[2] + 2.0, y, row_h, &font, fs, color);
                        });
                    }
                    if cols.x[4] - cols.x[3] > 1.0 {
                        let size = if e.is_dir {
                            match e.dir_size {
                                Some(s) => util::format_size(s, dyn_sizes),
                                None => "<DIR>".into(),
                            }
                        } else {
                            util::format_size(e.size, dyn_sizes)
                        };
                        wd::clipped(window, cell(3), |window| {
                            wd::text_right(window, cx, &size, cols.x[4] - 8.0, y, row_h, &font, fs, color);
                        });
                    }
                    if cols.x[5] - cols.x[4] > 1.0 && !e.is_up {
                        let date = util::format_time(e.mtime, &date_fmt);
                        wd::clipped(window, cell(4), |window| {
                            wd::text(window, cx, &date, cols.x[4] + 4.0, y, row_h, &font, fs, color);
                        });
                    }
                    if cols.x[6] - cols.x[5] > 1.0 {
                        wd::clipped(window, cell(5), |window| {
                            wd::text(
                                window,
                                cx,
                                &e.attrs,
                                cols.x[5] + 4.0,
                                y,
                                row_h,
                                &attr_font,
                                fs - 2.0,
                                color,
                            );
                        });
                    }
                }
                // Scrollbar
                if n > rows {
                    let track = rect(lx + lw - 9.0, ly + 1.0, 8.0, lh - 2.0);
                    wd::fill_rounded(window, track, 3.0, c.column_bg);
                    let frac_h = (rows as f32 / n as f32).clamp(0.05, 1.0);
                    let thumb_h = (wd::h(&track) * frac_h).max(16.0);
                    let max_scroll = (n - rows) as f32;
                    let ty = wd::y(&track) + (t.scroll as f32 / max_scroll) * (wd::h(&track) - thumb_h);
                    wd::fill_rounded(window, rect(wd::x(&track) + 1.0, ty, 6.0, thumb_h), 3.0, c.border);
                    scrollbar = Some(track);
                }
            }
            ViewMode::Brief => {
                let longest = t
                    .entries
                    .iter()
                    .map(|e| e.name.chars().count())
                    .max()
                    .unwrap_or(8)
                    .clamp(8, 40) as f32;
                let col_w_target = 22.0 + longest * ch * 0.95;
                let ncols = ((lw / col_w_target).floor() as usize).clamp(1, 12);
                t.page_cols = ncols;
                let col_w = (lw - 2.0) / ncols as f32;
                let total_cols = n.div_ceil(rows);
                if t.ensure_visible {
                    let cc = t.cursor / rows;
                    if cc < t.scroll {
                        t.scroll = cc;
                    } else if cc >= t.scroll + ncols {
                        t.scroll = cc + 1 - ncols;
                    }
                    t.ensure_visible = false;
                }
                t.scroll = t.scroll.min(total_cols.saturating_sub(ncols));
                for col in 0..ncols {
                    for row in 0..rows {
                        let i = (t.scroll + col) * rows + row;
                        if i >= n {
                            break;
                        }
                        let e = &t.entries[i];
                        let x = lx + col as f32 * col_w;
                        let y = ly + row as f32 * row_h;
                        let r = rect(x, y, col_w - 2.0, row_h);
                        let is_cursor = i == t.cursor;
                        if is_cursor {
                            if is_active {
                                wd::fill_rect(window, r, c.cursor_bg);
                            } else {
                                wd::stroke_rect(window, r, 1.0, c.cursor_inactive);
                            }
                        }
                        draw_icon(window, x + 2.0, y + row_h / 2.0, e, &c);
                        if Some(i) == rename_idx {
                            continue;
                        }
                        let color = row_color(e, is_cursor && is_active, &c);
                        wd::clipped(window, rect(x + 2.0, y, col_w - 6.0, row_h), |window| {
                            wd::text(window, cx, &e.name, x + 22.0, y, row_h, &font, fs, color);
                        });
                    }
                    if col > 0 {
                        let x = lx + col as f32 * col_w - 1.0;
                        wd::vline(window, x, ly, ly + lh, 1.0, c.column_bg);
                    }
                }
            }
        });
        if n <= 1 && t.entries.first().map(|e| e.is_up).unwrap_or(true) {
            let msg = if t.quick_filter.is_some() || t.show_filter != ShowFilter::All {
                "(no matching files)"
            } else {
                "(empty)"
            };
            let r = rect(lx, ly + row_h * 2.0, lw, row_h);
            wd::text_centered(window, cx, msg, r, &font, fs, c.text_dim);
        }
        let border = if is_active {
            c.header_active_bg.opacity(0.6)
        } else {
            c.border
        };
        wd::stroke_rect(window, list, 1.0, border);
        if drop_hover {
            wd::stroke_rect(window, rect(lx + 1.0, ly + 1.0, lw - 2.0, lh - 2.0), 2.0, c.drop_target);
        }
        self.geo.borrow_mut().scrollbars[side] = scrollbar;
        self.paint_rename(side, list, &cols, row_h, window, cx);
    }

    fn rename_look(&self) -> FieldLook {
        let fs = self.settings.font_size;
        match &self.rename {
            Some(r) => FieldLook::new(&r.field, true, &self.colors, wd::ui_font(), fs),
            None => FieldLook::new(&Default::default(), false, &self.colors, wd::ui_font(), fs),
        }
    }

    /// The inline rename editor (Shift+F6) over its row.
    fn paint_rename(
        &mut self,
        side: usize,
        list: Bounds<Pixels>,
        cols: &Cols,
        row_h: f32,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let Some(r) = self.rename.as_ref().filter(|r| r.side == side) else {
            return;
        };
        let index = r.index;
        let t = self.panels[side].tab_mut();
        if index >= t.entries.len() {
            self.rename = None;
            return;
        }
        // keep the row visible
        let rows = t.page_rows.max(1);
        let (lx, ly, lw) = (wd::x(&list), wd::y(&list), wd::w(&list));
        let (x0, x1, y) = match t.view {
            ViewMode::Full => {
                if index < t.scroll || index >= t.scroll + rows {
                    t.scroll = index.saturating_sub(rows / 2);
                }
                (
                    cols.x[1],
                    cols.x[5].max(cols.x[3]),
                    ly + (index - t.scroll) as f32 * row_h,
                )
            }
            ViewMode::Brief => {
                let ncols = t.page_cols.max(1);
                let col = index / rows;
                if col < t.scroll || col >= t.scroll + ncols {
                    t.scroll = col;
                }
                let col_w = (lw - 2.0) / ncols as f32;
                let x = lx + (col - t.scroll) as f32 * col_w + 20.0;
                (x, x + col_w - 22.0, ly + (index % rows) as f32 * row_h)
            }
        };
        let b = rect(x0, y, x1.min(lx + lw - 12.0) - x0, row_h);
        let c = self.colors;
        wd::fill_rect(window, b, c.panel_bg);
        wd::stroke_rect(window, b, 1.0, c.accent);
        let inner = rect(x0 + 3.0, y, wd::w(&b) - 6.0, row_h);
        let look = self.rename_look();
        wd::paint_field(window, cx, &look, inner);
        let mut g = self.geo.borrow_mut();
        g.fields.insert(FIELD_RENAME, inner);
        g.caret = Some(wd::field_caret_bounds(window, &look, inner));
    }

    fn paint_quick_view(&mut self, _side: usize, b: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        let c = self.colors;
        match self.qv.as_mut() {
            Some(v) => {
                v.paint(b, window, cx, &c);
                if v.loading() {
                    window.request_animation_frame();
                }
            }
            None => {
                wd::fill_rect(window, b, c.viewer_bg);
                let msg = match self.tab().cursor_entry() {
                    Some(e) if e.is_dir => format!(
                        "{}\n\n{}",
                        e.name,
                        e.dir_size
                            .map(|s| format!("{} bytes", util::format_thousands(s)))
                            .unwrap_or_else(|| "Directory (Space: calculate size)".into())
                    ),
                    _ => "Quick view (Ctrl+Q to close)".into(),
                };
                let fs = self.settings.font_size;
                wd::text_centered(window, cx, &msg, b, &wd::ui_font(), fs, c.viewer_dim);
            }
        }
    }
}

fn row_color(e: &Entry, cursor_active: bool, c: &Colors) -> gpui::Hsla {
    if cursor_active {
        if e.selected {
            c.cursor_selected_text
        } else {
            c.cursor_text
        }
    } else if e.selected {
        c.selected_text
    } else if e.hidden {
        c.text_dim
    } else {
        c.text
    }
}

/// The file-type icon at (`x`, centre line `cy`): folder, page, up arrow, link mark.
fn draw_icon(window: &mut Window, x: f32, cy: f32, e: &Entry, c: &Colors) {
    if e.is_up {
        let col = c.dir_icon;
        wd::line(window, (x + 8.0, cy - 5.0), (x + 8.0, cy + 5.0), 1.6, col);
        wd::line(window, (x + 8.0, cy - 5.0), (x + 4.0, cy - 1.0), 1.6, col);
        wd::line(window, (x + 8.0, cy - 5.0), (x + 12.0, cy - 1.0), 1.6, col);
        return;
    }
    if e.is_dir {
        wd::fill_rounded(window, rect(x + 1.0, cy - 6.5, 6.0, 3.0), 1.0, c.dir_icon);
        wd::fill_rounded(window, rect(x + 1.0, cy - 4.5, 14.0, 10.0), 1.0, c.dir_icon);
    } else {
        let col = if util::is_archive_name(&e.name) {
            c.archive_icon
        } else if util::is_image_name(&e.name) {
            c.image_icon
        } else if e.exec {
            c.exe_icon
        } else {
            c.file_icon
        };
        wd::stroke_rounded(window, rect(x + 3.0, cy - 6.5, 10.0, 13.0), 1.2, 1.0, col);
        wd::fill_rect(window, rect(x + 5.0, cy - 3.0, 6.0, 1.0), col);
        wd::fill_rect(window, rect(x + 5.0, cy, 6.0, 1.0), col);
        wd::fill_rect(window, rect(x + 5.0, cy + 3.0, 4.0, 1.0), col);
    }
    if e.is_link {
        let col = c.link_icon;
        wd::line(window, (x, cy + 6.0), (x + 5.0, cy + 1.0), 1.4, col);
        wd::line(window, (x + 5.0, cy + 1.0), (x + 2.0, cy + 1.0), 1.4, col);
        wd::line(window, (x + 5.0, cy + 1.0), (x + 5.0, cy + 4.0), 1.4, col);
    }
}

impl Focusable for App {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.focus.clone().unwrap_or_else(|| cx.focus_handle())
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.now = self.clock();
        if self.colors.dark != self.settings.dark_mode {
            self.colors = theme::colors(self.settings.dark_mode);
        }
        let wb = window.window_bounds();
        let (b, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        self.window_geom = Some(WindowGeom {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            width: f32::from(b.size.width),
            height: f32::from(b.size.height),
            maximized,
        });
        let c = self.colors;
        let fs = self.settings.font_size;
        let menu = (!self.native_menu).then(|| self.menu_bar(window, cx));
        let left = self.panel_view(0, window, cx);
        let right = self.panel_view(1, window, cx);
        let cmdline = self.settings.show_command_line.then(|| self.cmdline(window, cx));
        let fkeys = self.settings.show_function_keys.then(|| self.fkey_bar(cx));
        let dialog = self.dialog_view(window, cx);
        let ops = self.ops_view(cx);
        let popup = self.popup_view(cx);
        let drag = self.drag_view();
        let geo = self.geo.clone();
        let input = {
            let entity = cx.entity();
            let focus = self.focus.clone();
            let geo = self.geo.clone();
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    if let Some(focus) = &focus {
                        let b = geo.borrow().caret.unwrap_or_default();
                        window.handle_input(focus, ElementInputHandler::new(b, entity), cx);
                    }
                },
            )
            .size_0()
        };
        let split = self.split;
        let mut root = div()
            .id("root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.window_bg)
            .text_color(c.text)
            .text_size(px(fs))
            .font_family(wd::UI_FONT)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|app, c: &crate::native_menu::MenuCommand, window, cx| {
                app.native_menu_command(c.action, window, cx);
            }))
            .on_modifiers_changed(cx.listener(|app, ev: &ModifiersChangedEvent, _, _| {
                app.modifiers = keys::Modifiers::from_gpui(&ev.modifiers);
            }))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_drop(cx.listener(|app, paths: &ExternalPaths, window, cx| {
                let pos = window.mouse_position();
                app.dropped_files(paths.paths().to_vec(), pos);
                app.after_event(window, cx);
            }));
        if let Some(f) = &self.focus {
            root = root.track_focus(f);
        }
        let root = root
            .children(menu)
            .child(
                div()
                    .id("panels")
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .p(px(2.0))
                    .child(
                        canvas(move |b, _, _| geo.borrow_mut().panels = b, |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    )
                    .child(div().w(gpui::relative(split)).h_full().min_w(px(0.0)).child(left))
                    .child(
                        div()
                            .id("splitter")
                            .w(px(6.0))
                            .h_full()
                            .flex_shrink_0()
                            .cursor(gpui::CursorStyle::ResizeLeftRight)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|app, ev: &MouseDownEvent, _, cx| {
                                    if ev.click_count >= 2 {
                                        app.split = 0.5;
                                    } else {
                                        app.split_drag = true;
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(div().flex_1().h_full().min_w(px(0.0)).child(right)),
            )
            .children(cmdline)
            .children(fkeys)
            .child(input)
            .children(dialog)
            .children(ops)
            .children(popup)
            .children(drag);
        wd::window_frame(window, &c, root)
    }
}

impl EntityInputHandler for App {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let f = self.input_target();
        let r = f.range_from_utf16(&range);
        actual.replace(f.range_to_utf16(&r));
        Some(f.text[r].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let f = self.input_target();
        Some(UTF16Selection {
            range: f.range_to_utf16(&f.selection()),
            reversed: f.head < f.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let f = self.field_ref()?;
        f.marked.as_ref().map(|m| f.range_to_utf16(m))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if let Some(f) = self.field_mut() {
            f.marked = None;
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(f) = self.field_mut() {
            f.replace_utf16(range, &text.replace(['\r', '\n'], ""));
            self.field_edited();
        } else {
            self.on_text(text);
        }
        self.after_event(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The command line shows no composition; the result arrives as normal text.
        if let Some(f) = self.field_mut() {
            f.replace_and_mark_utf16(range, text, sel);
            self.after_event(window, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.geo.borrow().caret
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

impl App {
    /// What the input handler reports as the text being edited: the focused
    /// field, or the command line.
    fn input_target(&self) -> crate::text_field::TextField {
        match self.field_ref() {
            Some(f) => f.clone(),
            None => {
                let head = self
                    .cmd
                    .char_indices()
                    .nth(self.cmd_cursor)
                    .map(|(i, _)| i)
                    .unwrap_or(self.cmd.len());
                crate::text_field::TextField {
                    text: self.cmd.clone(),
                    anchor: head,
                    head,
                    marked: None,
                }
            }
        }
    }
}

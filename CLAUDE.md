# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

Dual Commander: a cross-platform (Linux/Windows/macOS) Total Commander-style dual-pane file manager in Rust, built on **GPUI 0.3** (Zed's GPU-accelerated UI framework: Metal on macOS, DirectX 11 on Windows, wgpu/Vulkan with an OpenGL ES fallback on Linux). The central requirement is **Total Commander keyboard behaviour**. `README.md` holds the user-facing feature list, the shortcut table and the list of known differences from TC.

## Commands

```sh
cargo build                      # debug build (dependencies are built with opt-level 2, see Cargo.toml)
cargo build --release
cargo run -- [LEFT_DIR] [RIGHT_DIR]
cargo test                       # whole suite (unit + integration tests)
cargo test --lib app::tests      # keyboard / UI tests only
cargo test --test file_ops       # one integration test file (tests/file_ops.rs)
cargo test f5_copies             # tests whose name contains "f5_copies"
cargo clippy --all-targets
cargo fmt
# Windows compile check / clippy (no linker needed; the target is installed). GPUI's build
# script needs a resource compiler, so point it at the stand-in script:
RC_x86_64_pc_windows_gnu="$PWD/.github/scripts/fake-windres.sh" cargo check --target x86_64-pc-windows-gnu
RC_x86_64_pc_windows_gnu="$PWD/.github/scripts/fake-windres.sh" cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings
.github/scripts/package.sh linux # release package into dist/ (as CI does)
docker run --rm -v "$PWD":/repo -w /repo rhysd/actionlint:latest   # lint workflow changes
```

Platform-specific code is selected with `#[cfg(windows)]`, `#[cfg(unix)]` and `#[cfg(target_os = "macos")]` (in `drives.rs`, `listing.rs`, `util.rs`, `viewer.rs`, `ops.rs`, `macos_fs.rs`, `keys.rs` and `build.rs`), so a change that touches those must pass `cargo check` for Windows too.
- **The crate cannot be checked for macOS from Linux**: GPUI's macOS build script only runs on a Mac (it generates the Metal shader sources; with the `runtime_shaders` feature we enable, they are compiled when the app starts, so no `xcrun metal` is needed). CI's macOS job covers it. Keep macOS-only code minimal and prefer `if cfg!(target_os = "macos")` over `#[cfg]` so it is type-checked everywhere (`native_menu.rs` builds on every platform and only macOS installs it).
  - `ops.rs` and `macos_fs.rs` don't use GPUI: to type-check them for macOS, include them with `#[path]` in a scratch crate (with stubs for the few `crate::` items `ops.rs` uses) and run `cargo clippy --target x86_64-apple-darwin --all-targets` (that target's std is installed).
- **Linux builds need no `-dev` packages**: fontconfig is loaded at run time (`yeslogic-fontconfig-sys` with `dlopen`), and `build.rs` symlinks the runtime `libxkbcommon.so.0` into `OUT_DIR` for the linker when `libxkbcommon-dev` is missing. Debug binaries are large (~800 MB); that is GPUI.

## Testing (mandatory)

**Every new feature or bug fix must come with tests in the same change, and `cargo test` must pass before the work is finished.** A project Stop hook (`.claude/settings.json` → `.claude/hooks/run-tests.sh`) enforces this:
- It runs `cargo test` whenever `src/`, `tests/` or `Cargo.*` changed since the last green run.
- If tests fail, the hook blocks finishing and feeds the failure output back to Claude. After 3 failed attempts in a row it stops blocking and only warns the user.
- Don't weaken or delete tests to get the hook green. Fix the code, or fix the test if it encoded the wrong behaviour.

Where tests go:
- **Keyboard shortcuts and other UI behaviour → `src/app/tests.rs`.**
  - The harness (`harness()` / `H`) opens the real `App` in a headless GPUI test window (`TestAppContext::single()` + `VisualTestContext`) around temp directories (`left/` and `right/`). Keys go through GPUI's own dispatch (`Window::dispatch_keystroke`): `App::on_key` first, then the typed text through the input handler the window registers while painting. Test windows are drawn when effects flush, so painting, hit testing and the input handler are all real.
  - Use `press(key, mods)` and `key_text(key, mods, text)`; numpad keys are `Key::KpPlus`, `KpMinus`, `KpMultiply`, `KpDivide`. `type_text` types character by character. `press_only` skips the extra `poll()` that `frame()` does in place of the timer.
  - Read state with `h.app().field` (a borrow guard: don't hold it across another `h.` call); change it with `h.update(|app, cx| ..)`.
  - Other helpers: `answer_input` (fill in and confirm the open input dialog), `wait_ops` (wait for background file operations), `click` / `mouse_down` / `row_pos` for the mouse, `clipboard()`, `listers()` (paths of open Lister windows).
  - The tests use GPUI's no-op text system: every character is 0.6 × font size wide.
  - Every new shortcut or `Action` needs a test here.
- **Pure logic → integration tests in `tests/`**, written against the library crate (`dual_commander::…`):
  - `listing_panel.rs`: listing, sorting, tab state.
  - `file_ops.rs`: background operations, answering their questions through `answer_tx`.
  - `search_rename.rs`: Find Files and Multi-Rename.
  - `cli.rs`: command-line flags of the real binary. The release smoke test depends on the exact `--version` output.
  - Shared helpers live in `tests/common/mod.rs`.
- **Module internals → `#[cfg(test)] mod tests` inside the module**, as in `viewer.rs` (private scroll and search state), `util.rs` and `multirename.rs`.
- Platform-specific behaviour (hidden dotfiles, permissions, symlinks) goes behind `#[cfg(unix)]` / `#[cfg(windows)]` so the suite passes on every OS.
- Tests must not touch the user's real files or trash. Use `tempfile::tempdir()`. The app harness sets `delete_to_trash = false`, and `App::with_state` leaves `save_on_exit` off, so tests never write the user's `state.json`.
- Visual check (not part of the suite): GPUI's `HeadlessAppContext` with `gpui_renderer_wgpu::CosmicTextSystem` and `gpui_platform::current_headless_renderer()` (feature `test-support`) can render the real window to a PNG with `capture_screenshot`; on Linux this works with Mesa's software Vulkan (lavapipe).

## CI and releases

`.github/workflows/ci.yml` runs on GitHub Actions:
- **Pull requests to `master`:** `cargo fmt --check`, then `cargo clippy --all-targets -- -D warnings` and `cargo test` on Linux, Windows and macOS. Keep clippy clean for all three targets (Windows: the cross command above; macOS: CI only).
- **Pushes to `master`:** the same checks, then `.github/scripts/package.sh <linux|windows|macos>` builds the three packages and uploads them as artifacts.
- **Releases:** for a final version, if `version` in `Cargo.toml` has no `v<version>` tag yet, the push also creates a GitHub release with the packages (once). `release-notes.sh` writes the notes from the commit messages since the previous tag.
  - **Pre-release versions** (any `-` suffix: `0.2.0-beta`, `-alpha.2`, `-rc1`): *every* push to `master` creates or updates the pre-release `v<version>`. The release job force-moves the tag to the pushed commit, rewrites the notes, re-uploads the packages with `--clobber` and deletes assets the new build lacks. It skips a run whose commit is an ancestor of the commit the tag already points to (an older run that finished late). Release jobs run one at a time (`concurrency: release`).
  - **Changing the version publishes a release.** Don't bump it unless the user asks for a release. While the version is a pre-release, every merge to `master` republishes it.
  - Bump `Cargo.lock` along with it (`cargo build`).
- **Packaging details:**
  - Linux packages are built on `ubuntu-22.04`, so they need glibc 2.35 or newer.
  - macOS gets a universal `.app`, ad-hoc signed and not notarized.
  - Every package is smoke-tested with `--version`.
  - The icon comes from `src/icon.rs`, exported by `examples/make_icon.rs`.

## GPUI 0.3 notes

GPUI is pre-1.0 and changes between releases. Check the real sources in `~/.cargo/registry/src/*/gpui-0.3.*` (and `gpui_platform*`), not older examples:
- Start: `gpui_platform::application().run(|cx| ..)`. On Linux `gpui_platform` needs the `wayland`/`x11` features, or it is headless.
- `cx.open_window(..)` returns a `Task`; the window opens when it runs (Lister windows are tracked once it completes).
- Views implement `Render`; state changes need `cx.notify()`. Custom painting uses `canvas(prepaint, paint)` with `window.paint_quad`, `paint_path` and shaped text (`window.text_system().shape_line`; it must not contain `\n`). Painting closures update the app through `entity.update(cx, ..)`: that is allowed during paint, but don't call `cx.notify()` there.
- An `absolute()` element without insets is placed at its in-flow position; add `.top_0().left_0()`.
- Key dispatch order: keymap bindings first (only the macOS ⌘Q/⌘H/⌥⌘H are bound), then `on_key_down` listeners (bubble from the focused element), then, if nothing stopped propagation, `key_char` goes to the window's input handler (`EntityInputHandler`, registered with `window.handle_input` while painting).
- `cx.listener(..)` returns a closure that captures the context's lifetime; helper functions returning listeners build them from `cx.weak_entity()` instead (see `App::on_mouse`).
- Popups use `deferred(anchored().position(..))`; modals are a deferred, `occlude()`d full-window div.
- Tests: `TestAppContext::single()`; its scheduler panics when a task is woken from another OS thread, so the tests give the app `Notifier::noop()` and poll in `H::frame`.
- `ScrollWheelEvent` / `on_scroll_wheel` are deprecated: use `ScrollEvent` / `on_scroll`.
- sysinfo 0.40 needs Rust 1.95 (`rust-version` in Cargo.toml); GPUI itself tracks the latest stable Rust. sysinfo's `Disks::new_with_refreshed_list()` returns a `Result`.

## Architecture

The crate is a library (`src/lib.rs`) plus a thin binary (`src/main.rs`: command-line flags, then `dual_commander::run()`). This lets the integration tests in `tests/` use the modules. `run()` opens the main window with `App::create`; the tests build the app with `App::with_state` + `App::attach`.

### Keyboard routing (the most important mechanism)
TC-style keys can't go through normal widget focus handling: typed letters have to reach the command line, and Tab must switch panels. The routing works like this:
- The main window's root element has the only focus handle and an `on_key_down` listener (`App::key_down` in `app_ui.rs`). `keys::from_keystroke` turns the GPUI keystroke into a `KeyPress` (`Key`, `Modifiers`, typed text). `App::on_key` (`app.rs`) routes it: open popup menu → foreground file operation → inline rename → open dialog → the panels (`handle_key`, the TC key map). It returns whether the key was used; if so, propagation stops.
- An unused key types its character through the input handler (`impl EntityInputHandler for App`): into the focused `TextField` (dialog fields, inline rename) or `App::on_text` (command line, quick search). So Space, Num+ etc. never type a character once a shortcut used them.
- Text fields are plain data (`text_field.rs`), owned by their dialog; `App::field_mut` finds the one with the keyboard. Their editing keys run in `on_key` before the dialog's keys (`Dialog::key`).
- `handle_key` is the TC key map. It turns key + modifiers into an `Action`. Cursor movement, command-line editing and quick search are handled directly. On macOS, Cmd works as Ctrl (`Modifiers::command`).
- Numpad keys: Linux reports them by name ("add", "subtract", ...). On Windows and macOS GPUI reports Num+ as "+", so `keys::from_keystroke` asks the OS whether the keypad key is held (`GetKeyState` / `CGEventSourceKeyState`). The main-keyboard `+ - * /` type into the command line, as in TC.
- AltGr: when the platform says the key types a character (`prefer_character_input`), it is never a shortcut.
- The command line is drawn by hand (`App::cmd`, `cmd_cursor`), not a text field.

### Actions and dialogs
- Menus, function-key buttons, context menus and keys all go through `App::action(cx, Action)` (`app.rs`). Add new features as an `Action` variant and dispatch them from there.
- The main menu is described once, as data, in `App::menu_model` (`menu.rs`). Add menu entries there, not in drawing code:
  - Linux and Windows: `App::menu_bar` draws it inside the window; a title opens a `Popup` (`PopupKind::MainMenu`). Popup menus (main menu, right-click menu, drive combo, Multi-Rename case) are one mechanism: `App::open_popup` / `popup_pick`, drawn by `widgets::popup_menu`, keyboard in `App::popup_key`.
  - macOS: `native_menu.rs` puts it into the system menu bar with GPUI's `cx.set_menus`. About and Quit move to the application menu (`menu::macos_menus`). Clicks arrive as `MenuCommand` actions and go through `App::menu_clicked`, which ignores them while a dialog is open. `App::after_event` re-sets the menus when check marks change. The native items have no key equivalents, so they never bypass the TC key map.
  - The tests have no native menu, so on macOS they draw the in-window menu too.
- Dialogs (`dialogs.rs`) never touch `App` directly:
  1. Keys: `Dialog::key` returns a `DlgOut`. Clicks in the dialog's view (`dialogs_ui.rs`) become a `DlgMsg` for `Dialog::msg`, which also returns a `DlgOut`.
  2. `App::apply_dialog_out` closes the dialog (or keeps it) and `App::handle_dialog_out` carries out the result.

  Input dialogs carry an `InputKind` that says what to do with the entered value.
- `app_ui.rs` contains startup, the main window's view, mouse handling and painting (`impl App` continues there); `dialogs_ui.rs` the dialog views; `widgets.rs` painting helpers and small widgets. Panel lists, column headers, the command line and quick view are painted on `canvas` elements, with virtual rows. Geometry the mouse needs (list rectangles, field and column-header bounds, the caret for the IME) is recorded while painting (`App::list_rects`, `App::geo`).
- Client-side decorations: GNOME on Wayland draws no title bar or border, and GPUI then reports `Decorations::Client`. Both windows check `widgets::client_decorated`: their menu bar becomes the title bar (`widgets::title_drag_area` and `widgets::window_buttons`, in the desktop's `cx.button_layout()`), and `widgets::window_frame` adds the invisible resize border (`FRAME_INSET`, none on tiled or maximized sides). The test window can't minimize, zoom or move (it panics), so tests only check that these parts are drawn (`simulate_window_decorations_change`, `debug_bounds("window-close")`) and click Close.
- Every event handler ends with `App::after_event`: it polls background results (so quick view and finished work show at once), opens requested Lister windows and redraws. Mouse handlers that need the app context for an action set `pending_action` (see `App::on_mouse`).

### File clipboard (`os_clipboard.rs`)
- GPUI's clipboard writes only text and images, so Ctrl+C puts a real file list on the system clipboard through `arboard` (`OsClipboard`: NSURL on macOS, CF_HDROP on Windows, `text/uri-list` on X11 and Wayland). Other apps can paste the files; if that fails, the paths go on the clipboard as text through GPUI.
- Ctrl+X puts only the paths as text (another app would copy instead of moving) and remembers the cut in `App::clipboard` (`FileClip`).
- Ctrl+V (`App::paste_from_os`): our own pending cut moves; otherwise files on the system clipboard (copied here or in another app) are copied into the panel directory; otherwise the text goes to `App::paste` (command line).
- `App::with_state` uses `OsClipboard::memory()`, so the tests never touch the real clipboard; only `App::create` switches to `OsClipboard::system()`.

### Panel data model (`panel.rs`, `listing.rs`)
- `Location` is one of three kinds:
  - `Fs(path)`: a real directory.
  - `Archive { archive, inner }`: inside a zip; `inner` uses `/` separators.
  - `List { base, items }`: search results ("feed to listbox") or the Ctrl+B branch view.
- `Location::fs_dir()` gives the nearest real directory.
- Each `Panel` has `tabs`. Each `Tab` has two lists:
  - `all`: everything read from disk, with hidden files already filtered out.
  - `entries`: what is shown, after the quick filter, the show filter and sorting.

  Selection and computed directory sizes live on `Entry` and are copied back from `entries` to `all` (`sync_to_all`) before every reload or rebuild. Use `Tab::load` / `rebuild_view` / `navigate`; don't edit `entries` structurally. The `..` entry is `Entry::is_up` and is never selected.
- `Tab::targets()` gives the selected entries, or the entry under the cursor if nothing is selected. This is TC's rule for which files an operation applies to.

### Background work
All background jobs send progress back through shared state and wake the UI with a `notify::Notifier` (the app's one sends on a channel that a GPUI task reads; it then calls `App::poll`). A 500 ms timer (`App::tick`) also polls: auto-refresh, the blinking caret, status messages, the 30 s autosave:
- `ops.rs`: file operations run on a thread. Progress goes into `Arc<Mutex<Progress>>`. When the worker needs to ask something (overwrite? error?), it sets `Progress::question` and blocks until an `Answer` arrives over an mpsc channel. `App::poll` picks up finished operations, reloads both panels and clears the source selection.
- `search.rs` (Find files) and `SizeJob` (directory sizes for Space and Ctrl+L) follow the same pattern.
- While a file operation, a size job or Find Files runs (`App::busy`), `App::update_nap_guard` holds GPUI's `prevent_app_nap`. macOS throttles the disk I/O of an app in App Nap (window hidden or covered), which made copying thousands of small files take minutes (issue #4).
- `drives.rs` refreshes the drive list every 3 seconds on its own thread, so a hung network mount never blocks the UI.
- Auto-refresh compares each panel directory's mtime with `Tab::stamp` about once per second.

### Lister (`viewer.rs`)
- Each Lister runs in its own OS window (`lister.rs`, `ListerView`: menu bar, find bar with its own input handler, status line). Actions that open one push a `Viewer` onto `App::viewers`; `App::after_event` opens the windows. The same `Viewer` is painted inside a panel for Ctrl+Q quick view (`Viewer::paint`). Its keys are `Viewer::key` (pure, unit-tested).
- Images are decoded on a thread into a BGRA `RenderImage` and painted with `window.paint_image`.
- Files over 16 MB are memory-mapped. Text is **never indexed**: the view position is a byte offset (`top`, plus `sub` for wrapped rows), and only the visible lines are decoded each frame. `line_end` / `line_start_containing` force a break in lines longer than `MAX_LINE` bytes, so scrolling up stays consistent.
- UTF-16 files are converted to a UTF-8 buffer (`utf8`) for text mode only; binary and hex modes always show the raw bytes.
- Search uses `regex::bytes`. For single-byte encodings, the pattern is built from the encoded bytes, with case variants as alternations.

### Persistence
- `config::Persisted` holds settings, the panels' tabs, the hotlist, history and the window geometry. It is saved as `state.json` in `config::storage_dir()` (the directory eframe used) at exit (`App::shutdown`) and every 30 s. If you change its shape, keep `#[serde(default)]` working.
- When there is no `state.json` yet, `config::load` migrates the eframe-era `app.ron` (a RON map; the state is under `STORAGE_KEY`).

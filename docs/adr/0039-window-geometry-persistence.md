# ADR-0039: Main window geometry persistence

- Status: accepted
- Date: 2026-12-13
- Verification: the automated gates listed under Verification. The field checks in
  `docs/WINDOWS-BUILD.md` §10 "Unreleased — window geometry persistence field verification" remain
  pending on real Windows and macOS devices.

## Context

`apps/mast/src-tauri/tauri.conf.json` fixed the main window to `1150×780`, and mast never saved or
restored the window's size, position, or maximized state. Every restart therefore opened at the
default size even though workspace layout, tabs, and the notepad drawer geometry (ADR-0036) were
preserved.

Two platform constraints in Tauri 2.11 (`tao` 0.35.3) shape the design:

1. **Coordinate spaces differ across OSes.** On Windows, virtual desktop coordinates,
   `outer_position()`, `inner_size()`, and `Monitor::work_area()` are physical pixels, and `tao`'s
   `set_outer_position`/`set_inner_size` pass `Physical` values through without scaling. On macOS,
   AppKit's virtual desktop is logical points, and `tao` converts `Logical` inputs without scaling
   while dividing `Physical` inputs by the window's current `scale_factor` (which misplaces a
   window restored onto a display with a different DPI).
2. **Apply order and Windows maximize events.** On macOS, `NSWindow::setContentSize:` anchors the
   bottom-left corner and shifts the top edge, so `set_size` must run before `set_position`. On
   Windows, `SetWindowPos` anchors the top-left corner and `set_inner_size` adjusts frame chrome
   using the DPI of the monitor the window is currently on, so `set_position` must run before
   `set_size`. In addition, Windows delivers `WM_WINDOWPOSCHANGED` (`Moved` at `(-8, -8)` or
   `(-32000, -32000)`) before `WM_SIZE` updates `tao`'s `WindowFlags::MAXIMIZED`, so sampling inside
   `Moved` would overwrite the normal position during maximize or minimize.

## Decisions

### 1. Separate `window.json` beside `state.json`

Main window geometry lives in `<app_data_dir>/window.json`, alongside `state.json`, `records/`,
and `notes/`. Nothing is added to `AppState`, `state.json`, `settings.json`, frontend IPC, or the
remote surfaces: dragging or resizing the window never acquires the `Dispatcher` lock, bumps the
snapshot `revision`, or emits `state-changed`.

The file format is versioned camelCase JSON (`version: 1`) written atomically through a same-directory
`.tmp-<pid>` file with `sync_all` + `rename` (the same discipline as `persist.rs`):

```json
{
  "version": 1,
  "unit": "physical",
  "x": 120,
  "y": 80,
  "width": 1400,
  "height": 900,
  "maximized": false
}
```

Windows writes `"physical"` (`outer_position` + `inner_size`); macOS writes `"logical"` (the same
values converted with `scale_factor` and rounded to integers). On boot, a missing file starts at
the `tauri.conf.json` default (`1150×780`). A corrupt file, unsupported version, mismatched
coordinate unit, or out-of-range size (`< 320×240` or `> 32768`) is logged through `winlog!` and
ignored without blocking boot or creating a `.corrupt` backup — window geometry is not user data,
and the next normal save overwrites the file. Stale `window.json.tmp-*` files are swept on load.

### 2. Core logic in `mast-core::window`, thin glue in `src-tauri::window_state`

File persistence, monitor visibility validation/clamping (`resolve_restore`), and runtime state
tracking (`WindowGeometryTracker`) live in `crates/mast-core/src/window.rs` with no Tauri
dependency so they run under `cargo test -p mast-core` on Linux. No external Tauri plugin
(`tauri-plugin-window-state`) is added.

### 3. Restore before `show()`, with platform-specific apply order

`tauri.conf.json` sets `"visible": false` on the `main` window so a restored window does not flash
at `1150×780` before jumping. During `setup()` (after `app.manage(WindowState)` so the manage-first
invariant holds), `restore_and_show` loads `window.json`, resolves it against the current
monitors' `work_area` rectangles, applies size/position (`set_position` then `set_size` on Windows;
`set_size` then `set_position` on macOS), unconditionally calls `window.show()`, and finally calls
`window.maximize()` when `maximized` is true.

The saved `rect` is always the **normal** (unmaximized) window geometry. Applying it before
`maximize()` ensures that unmaximizing later returns to the user's previous size and position.

### 4. Off-screen and oversized monitor protection without pixel drift

`resolve_restore` checks each valid monitor's `work_area` (in the same unit as the saved file):

- A window's titlebar is considered reachable on a monitor when at least `min(width, 100, mon.width)`
  horizontal units overlap and `mon.y <= y <= mon.y + mon.height - min(32, mon.height)`.
- If at least one monitor satisfies that test, the monitor with the largest intersection area is
  selected. The size is clamped only if it exceeds that monitor's `work_area`, and the saved
  `(x, y)` is kept unchanged (preserving Windows left-edge invisible shadow offsets such as `x = -8`
  with zero drift) unless shrinking the width made the titlebar unreachable, in which case `x` is
  clamped into the monitor.
- If no monitor satisfies the titlebar check (for example, a detached external display), the window
  is sized to fit the primary monitor's `work_area` and centered on it.
- If `available_monitors()` fails or returns empty, the saved size is still applied and positioning
  is left to the OS.

### 5. Debounced main-thread sampling and synchronous exit flush

`on_window_event` never reads OS geometry or touches the disk directly:

- `Resized` (with non-zero dimensions) and `Moved` on the `main` window reset a 350 ms trailing
  debounce timer on the single bounded `mast-window-state` worker thread. When the timer expires,
  the worker schedules one main-thread capture (`app.run_on_main_thread`) that reads
  `is_minimized`, `is_fullscreen`, `is_maximized`, `outer_position`, and `inner_size` together.
  Because Windows sends `WM_WINDOWPOSCHANGED` and `WM_SIZE` in the same message dispatch, sampling
  after the debounce avoids capturing transient maximize/minimize coordinates.
- `WindowGeometryTracker` ignores `minimized` and `fullscreen` observations, preserves the last
  known normal `rect` while `maximized` is true, and suppresses writes when the resulting
  `WindowGeometry` equals the last persisted value.
- `CloseRequested` on the `main` window and `RunEvent::Exit` (covering macOS Dock Quit with clean
  drafts where `CloseRequested` is bypassed) perform an immediate synchronous capture on the main
  thread, and `RunEvent::Exit` calls `WindowState::flush()` to wait for the latest generation to
  reach disk before exit.

## Alternatives rejected

- **`tauri-plugin-window-state`.** Adds a third-party plugin crate to `Cargo.lock` and couples
  window persistence to a plugin lifecycle that does not match mast's `unstable` multi-webview
  setup (`get_window("main")` vs `get_webview_window`), bounded single-worker persistence style,
  and explicit Windows/macOS DPI handling.
- **Storing window geometry in `state.json` (`AppState`).** Would couple window moves/resizes to
  `Dispatcher` locking, snapshot `revision` bumps, `state-changed` broadcasts, and remote surface
  schemas.
- **Using Win32 `GetWindowPlacement` (`rcNormalPosition`).** `rcNormalPosition` uses workspace
  coordinates relative to the taskbar work area rather than screen coordinates, and mixing it with
  `tao`'s `SetWindowPos` / `GetWindowRect` introduces taskbar-offset and DWM-frame drift across
  restarts. Reading and applying through `tao`'s matched `outer_position`/`inner_size` ↔
  `set_position`/`set_size` pair guarantees round-trip identity.

## Accepted limits

- Fullscreen state is not restored on launch; quitting while fullscreen preserves the last normal
  geometry instead of forcing a fullscreen transition at boot.
- On macOS, `tao`'s `set_size` and `set_position` dispatch asynchronously on the main queue while
  `show()` runs synchronously, so a brief jump on first paint is possible on macOS even though the
  final geometry and maximize state settle in FIFO order (`set_size` → `set_position` → `maximize`).
- Resizing a normal window and clicking maximize within the 350 ms debounce window may keep the
  earlier normal size as the restore size after unmaximizing.

## Verification

Automated coverage:

- `crates/mast-core/src/window.rs` — atomic save/load round-trip in both coordinate units and
  negative coordinates; missing, corrupt, unsupported-version, unit-mismatch, and out-of-range
  rejection; stale `.tmp-*` cleanup; exact preservation including Windows `x = -8` shadow margin;
  multi-monitor negative and straddling positions; detached-monitor / off-screen centering on the
  primary monitor; oversized clamping; empty-monitor fallback; tracker preservation of normal
  geometry across maximize, minimize, and fullscreen, no-op deduplication, and first-run maximize
  with a seeded normal rect.
- `cargo test -p mast-core`, `cargo test -p mast-remote`, `cargo test -p mast-agy-hook`, and
  `cargo clippy -p mast-core --all-targets -- -D warnings` on Linux.
- Windows x64/ARM64 clippy (`mast-app`) runs in CI's `windows-gates` job on the PR.

Not verified by these gates:

- Real Windows and macOS device runs in `docs/WINDOWS-BUILD.md` §10 "Unreleased — window geometry
  persistence field verification".

use crate::db::{self, Db, Memo, SaveMemo, Settings};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, State,
    WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;

/// Minimum EXPANDED memo size (logical px): the titlebar must fit every control
/// plus >=5 chars of title, and the content area must show >=1 line. The OS
/// min-size floor enforces this for user resize too.
const MIN_EXPANDED_W: f64 = 260.0;
const MIN_EXPANDED_H: f64 = 90.0;

/// Label for a memo window: `memo-{id}`. The frontend parses the id back out.
pub fn memo_label(id: i64) -> String {
    format!("memo-{id}")
}

/// Build (or focus) the window for a memo. The window is created at the EXPANDED
/// size; a saved-collapsed memo is created HIDDEN and the frontend reveals it
/// (via `win_show`) only after applying the collapsed size — otherwise the
/// window would flash its enlarged expanded size on restore (and at a screen
/// edge Windows may snap/reposition it before the JS can shrink it).
pub fn open_memo_window(app: &AppHandle, memo: &Memo) -> tauri::Result<WebviewWindow> {
    let label = memo_label(memo.id);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(w);
    }

    let init_w = memo.width.unwrap_or(300.0).max(MIN_EXPANDED_W);
    let init_h = memo.height.unwrap_or(320.0).max(MIN_EXPANDED_H);
    // Collapsed windows are far smaller than the expanded min, so start them
    // with a tiny floor; the frontend lowers it further in applyCollapsedSize()
    // and re-applies MIN_EXPANDED_* on expand().
    let (min_w, min_h) = if memo.collapsed {
        (40.0, 30.0)
    } else {
        (MIN_EXPANDED_W, MIN_EXPANDED_H)
    };

    let mut builder = WebviewWindowBuilder::new(
        app,
        &label,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title(&memo.title)
    .decorations(false)
    .skip_taskbar(true)
    // resizable(false) drops WS_THICKFRAME, which excludes the window from Aero
    // Snap. set_size still works; the corner grip resizes via set_size.
    .resizable(false)
    .visible(!memo.collapsed)
    .always_on_top(memo.always_on_top)
    .inner_size(init_w, init_h)
    .min_inner_size(min_w, min_h);

    if let (Some(x), Some(y)) = (memo.x, memo.y) {
        builder = builder.position(x, y);
    }

    builder.build()
}

/// Single-instance trash window (normal OS window, in taskbar).
pub fn open_trash_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(w) = app.get_webview_window("trash") {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(w);
    }
    WebviewWindowBuilder::new(app, "trash", tauri::WebviewUrl::App("index.html".into()))
        .title("Trash")
        .decorations(true)
        .skip_taskbar(false)
        .resizable(true)
        .inner_size(440.0, 500.0)
        .min_inner_size(320.0, 240.0)
        .build()
}

/// Single-instance settings window (normal OS window, in taskbar).
pub fn open_settings_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(w);
    }
    WebviewWindowBuilder::new(app, "settings", tauri::WebviewUrl::App("index.html".into()))
        .title("Settings")
        .decorations(true)
        .skip_taskbar(false)
        .resizable(false)
        .inner_size(420.0, 540.0)
        .min_inner_size(420.0, 540.0)
        .build()
}

/// Create a new memo (DB row) and open its window. Used by the hotkey, the tray
/// "New memo" item, and the tray left-click.
///
/// Window creation must NOT run inline on the handler call stack: these handlers
/// (tray menu, tray click, global shortcut) are dispatched from the app's event
/// loop, and `WebviewWindowBuilder::build()` has to round-trip through that same
/// main thread (WebView2 init also needs the message pump). Doing it inline can
/// stall the UI and make the app appear frozen. We keep the DB insert inline
/// (fast, owns no window) then hand window creation to a detached async task.
pub fn create_and_open_memo(app: &AppHandle) -> Result<Memo, Box<dyn std::error::Error>> {
    let db = app.state::<Db>();
    let memo = db.create()?;
    let memo_for_win = memo.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = open_memo_window(&app, &memo_for_win);
    });
    Ok(memo)
}

/// Flush all open memo windows, then exit. We emit `before-quit` so each window
/// performs a final synchronous save; a short delay lets the writes land before
/// the process tears the webviews down.
pub fn quit_app(app: &AppHandle) {
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|l| l.starts_with("memo-"))
        .cloned()
        .collect();
    for label in &labels {
        let _ = app.emit_to(label, "before-quit", ());
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(450));
        app.exit(0);
    });
}

/// Bring every memo window to the front (above other apps) WITHOUT changing its
/// always-on-top "pin" setting. Each window's pin state is snapshotted, briefly
/// flipped to topmost to force the raise (the only reliable way to defeat Windows
/// foreground-locking for several windows at once), then restored to its original
/// value. Nothing here is persisted; pin buttons and saved state stay untouched.
/// Triggered by the Ctrl+Alt+S global shortcut.
pub fn raise_all_memos(app: &AppHandle) {
    let memos: Vec<WebviewWindow> = app
        .webview_windows()
        .into_values()
        .filter(|w| w.label().starts_with("memo-"))
        .collect();

    let pinned: Vec<bool> = memos
        .iter()
        .map(|w| w.is_always_on_top().unwrap_or(false))
        .collect();

    for w in &memos {
        let _ = w.set_always_on_top(true);
        let _ = w.show();
    }
    for (w, was_pinned) in memos.iter().zip(pinned.iter()) {
        let _ = w.set_always_on_top(*was_pinned);
        let _ = w.set_focus();
    }
}

// ---------------------------------------------------------------------------
// Memo CRUD
// ---------------------------------------------------------------------------

/// Same deadlock-avoidance rationale as `create_and_open_memo` /
/// `trash_restore`: the command runs on the IPC thread, and
/// `WebviewWindowBuilder::build()` must round-trip through the main thread. We
/// spawn window creation off the call stack and return immediately.
#[tauri::command]
pub async fn memo_create(app: AppHandle, db: State<'_, Db>) -> Result<Memo, String> {
    let memo = db.create().map_err(|e| e.to_string())?;
    let memo_for_win = memo.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = open_memo_window(&app, &memo_for_win);
    });
    Ok(memo)
}

#[tauri::command]
pub fn memo_get(id: i64, db: State<'_, Db>) -> Result<Option<Memo>, String> {
    db.get(id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn memo_save(
    window: WebviewWindow,
    payload: SaveMemo,
    db: State<'_, Db>,
) -> Result<(), String> {
    // Position is read from the actual window so it is always correct (even when
    // the frontend saved while collapsed; size is the frontend-tracked expanded
    // size). Convert physical -> logical px via the window's scale factor.
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let x = pos.x as f64 / scale;
    let y = pos.y as f64 / scale;
    db.save(&payload, x, y).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn memo_list_active(db: State<'_, Db>) -> Result<Vec<Memo>, String> {
    db.list_active().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn memo_soft_delete(id: i64, app: AppHandle, db: State<'_, Db>) -> Result<(), String> {
    db.soft_delete(id).map_err(|e| e.to_string())?;
    if let Some(w) = app.get_webview_window(&memo_label(id)) {
        // `destroy()` (not `close()`): fully tears down the webview + window so
        // the label is freed immediately. With `close()` the teardown is async, so
        // a later restore could find a half-dead window via its label and `show()`
        // a frozen white window that never re-renders.
        let _ = w.destroy();
    }
    // `emit_to` is a no-op when no `trash` window is open yet.
    let _ = app.emit_to("trash", "trash-changed", ());
    Ok(())
}

/// Export a memo to a `.md` file via a native save dialog (parented to the
/// calling window). Returns false if the user cancelled.
#[tauri::command]
pub async fn memo_export_file(id: i64, app: AppHandle, window: WebviewWindow) -> Result<bool, String> {
    let memo = app
        .state::<Db>()
        .get(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "memo not found".to_string())?;

    let file = rfd::AsyncFileDialog::new()
        .set_file_name(format!("{}.md", sanitize_filename(&memo.title)))
        .add_filter("Markdown", &["md"])
        .add_filter("Text", &["txt"])
        .set_parent(&window)
        .save_file()
        .await;

    let Some(handle) = file else {
        return Ok(false);
    };

    let body = format!("# {}\n\n{}", memo.title, memo.content);
    std::fs::write(handle.path(), body.as_bytes()).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Import a `.md`/`.txt` file into the editor via a native open dialog
/// (parented to the calling window). Returns the file contents, or `None` when
/// the user cancelled. Persistence is left to the frontend's normal save flow.
#[tauri::command]
pub async fn memo_import_file(window: WebviewWindow) -> Result<Option<String>, String> {
    let file = rfd::AsyncFileDialog::new()
        .set_title("Open File")
        .add_filter("Markdown", &["md"])
        .add_filter("Text", &["txt"])
        .set_parent(&window)
        .pick_file()
        .await;

    let Some(handle) = file else {
        return Ok(None);
    };

    std::fs::read_to_string(handle.path())
        .map_err(|e| e.to_string())
        .map(Some)
}

/// Native Yes/No confirmation dialog (a real OS window, unlike the WebView2
/// `confirm()` which is suppressed in Tauri). Returns `true` when the user
/// picks "Yes". Used by the delete confirmation.
#[tauri::command]
pub async fn confirm_dialog(
    title: String,
    message: String,
    window: WebviewWindow,
) -> Result<bool, String> {
    let result = rfd::AsyncMessageDialog::new()
        .set_title(&title)
        .set_description(&message)
        .set_level(rfd::MessageLevel::Info)
        .set_buttons(rfd::MessageButtons::YesNo)
        .set_parent(&window)
        .show()
        .await;
    Ok(matches!(result, rfd::MessageDialogResult::Yes))
}

fn sanitize_filename(s: &str) -> String {
    const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let cleaned: String = s
        .chars()
        .map(|c| if FORBIDDEN.contains(&c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "memo".to_string()
    } else {
        trimmed.to_string()
    }
}

// ---------------------------------------------------------------------------
// Trash
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn trash_list(db: State<'_, Db>) -> Result<Vec<Memo>, String> {
    db.list_trash().map_err(|e| e.to_string())
}

/// Restoring must NOT run the window creation inline: this command runs on the
/// IPC thread that `trash_restore` was invoked from, and `WebviewWindowBuilder::build()`
/// has to round-trip through the app main thread. Doing both on the same call
/// stack deadlocks — `trash_restore` never returns, so the trash window's click
/// handler stays parked forever and the whole UI appears frozen. We keep the DB
/// work inline (it's fast and owns no window) then hand window creation to a
/// detached async task and return immediately.
#[tauri::command]
pub async fn trash_restore(id: i64, app: AppHandle, db: State<'_, Db>) -> Result<(), String> {
    db.restore(id).map_err(|e| e.to_string())?;
    let memo = db.get(id).map_err(|e| e.to_string())?;
    if let Some(memo) = memo {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = open_memo_window(&app, &memo);
        });
    }
    Ok(())
}

#[tauri::command]
pub fn trash_purge(id: i64, db: State<'_, Db>) -> Result<(), String> {
    db.purge(id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn trash_empty(db: State<'_, Db>) -> Result<(), String> {
    db.empty_trash().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn settings_get(db: State<'_, Db>) -> Result<Settings, String> {
    let mut s = db.get_settings().map_err(|e| e.to_string())?;
    s.db_path = db::read_registry_db_path();
    Ok(s)
}

/// Resolve the DB file path actually in use right now (for the settings UI to
/// display). Reads the registry override and combines it with the app data dir
/// default.
#[tauri::command]
pub fn settings_resolved_db_path(app: AppHandle) -> Result<String, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let configured = db::read_registry_db_path();
    Ok(db::resolve_db_path(&data_dir, configured.as_deref())
        .to_string_lossy()
        .to_string())
}

/// Native "Save As" for a new DB location. No side effects; just returns the
/// chosen path (or None on cancel). Applying it happens in `settings_save`.
#[tauri::command]
pub async fn settings_choose_db_location(
    window: WebviewWindow,
) -> Result<Option<String>, String> {
    let file = rfd::AsyncFileDialog::new()
        .set_title("Choose Memo Data File Location")
        .add_filter("Memo DB", &["db"])
        .set_file_name("memo.db")
        .set_parent(&window)
        .save_file()
        .await;
    Ok(file.map(|h| h.path().to_string_lossy().to_string()))
}

/// Persist all settings. Returns `true` when the DB file location changed and a
/// restart is required to reopen from the new path. Autostart is reconciled
/// against the autostart plugin here (DB is source of truth).
#[tauri::command]
pub async fn settings_save(
    payload: Settings,
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<bool, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let current = db.get_settings().map_err(|e| e.to_string())?;
    let current_configured = db::read_registry_db_path();
    let current_resolved = db::resolve_db_path(&data_dir, current_configured.as_deref());
    let desired_trim = payload
        .db_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let desired_resolved = db::resolve_db_path(&data_dir, desired_trim);

    let mut restart_needed = false;

    if desired_resolved != current_resolved {
        // Refuse to clobber an existing file at the new location.
        if desired_resolved.exists() {
            return Err(format!(
                "Target file already exists: {}",
                desired_resolved.display()
            ));
        }
        if let Some(parent) = desired_resolved.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Copy the live DB file to the new location so the user keeps their data.
        std::fs::copy(&current_resolved, &desired_resolved).map_err(|e| e.to_string())?;
        db::write_registry_db_path(desired_trim)
            .map_err(|e| e.to_string())?;
        restart_needed = true;
    }

    if payload.autostart != current.autostart {
        let mgr = app.autolaunch();
        if payload.autostart {
            mgr.enable().map_err(|e| e.to_string())?;
        } else {
            mgr.disable().map_err(|e| e.to_string())?;
        }
    }

    db.save_settings(&payload).map_err(|e| e.to_string())?;
    Ok(restart_needed)
}

/// Restart the app (after a DB relocation). Set QUITTING first so the
/// `ExitRequested` guard in main.rs doesn't `prevent_exit()` the restart.
#[tauri::command]
pub fn app_restart(app: AppHandle) {
    use std::sync::atomic::Ordering;
    crate::QUITTING.store(true, Ordering::SeqCst);
    app.restart();
}

// ---------------------------------------------------------------------------
// Window helpers (all mutations go through Rust so capabilities stay minimal)
// ---------------------------------------------------------------------------

/// Current outer top-left of the window in LOGICAL px. The frontend reads this
/// once when a manual drag starts, then adds the pointer's screen-space delta
/// each frame to compute the target handed to `win_snap_move`.
#[tauri::command]
pub fn win_outer_position(window: WebviewWindow) -> Result<(f64, f64), String> {
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    Ok((pos.x as f64 / scale, pos.y as f64 / scale))
}

/// Move the window to the logical top-left `(x, y)`, magnetically snapping:
/// (1) each edge to the current monitor's WORK area (taskbar excluded) when
///     within `SNAP_PX` (existing behavior), AND
/// (2) when the dragged memo is COLLAPSED, each edge to a sibling collapsed
///     memo's edges when within `SNAP_PX` — so minimized memos "stick" to each
///     other like magnets, arranging into neat rows/columns. Engages only when
///     both the dragged memo and the sibling are collapsed (small titlebar-only
///     height); expanded memos are not snap targets.
///
/// The target comes from the frontend's pure pointer-delta math, so the window
/// never reads its own position back mid-drag: no feedback loop, and the snap
/// releases cleanly once the pointer leaves the snap zone. This is the custom
/// (non-OS) drag for memo windows, which are non-resizable to disable Aero
/// Snap and therefore can't use the OS drag-and-snap either.
#[tauri::command]
pub fn win_snap_move(
    app: AppHandle,
    window: WebviewWindow,
    x: f64,
    y: f64,
) -> Result<(), String> {
    const SNAP_PX: f64 = 16.0;
    // Collapsed memos are just a titlebar (~28-36px tall); expanded memos are
    // >= 90px (MIN_EXPANDED_H). 60px cleanly separates the two.
    const COLLAPSED_H_MAX: f64 = 60.0;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;
    let wa = work_area(&window, scale);

    let mut nx = x;
    let mut ny = y;

    // (1) Monitor work-area edge snap.
    if (nx - wa.left).abs() <= SNAP_PX {
        nx = wa.left;
    }
    if ((nx + w) - wa.right).abs() <= SNAP_PX {
        nx = wa.right - w;
    }
    if (ny - wa.top).abs() <= SNAP_PX {
        ny = wa.top;
    }
    if ((ny + h) - wa.bottom).abs() <= SNAP_PX {
        ny = wa.bottom - h;
    }

    // (2) Collapsed-memo sibling snap. Sibling geometry is read fresh each
    // frame; only the dragged window ever moves (Windows gives mouse capture to
    // one window at a time), so sibling reads don't reintroduce a feedback loop.
    if h <= COLLAPSED_H_MAX {
        let self_label = window.label().to_string();
        let siblings: Vec<(f64, f64, f64, f64)> = app
            .webview_windows()
            .into_values()
            .filter(|o| o.label() != self_label && o.label().starts_with("memo-"))
            .filter(|o| o.is_visible().unwrap_or(false))
            .filter_map(|o| {
                let osize = o.outer_size().ok()?;
                let opos = o.outer_position().ok()?;
                let ow = osize.width as f64 / scale;
                let oh = osize.height as f64 / scale;
                if oh > COLLAPSED_H_MAX {
                    return None;
                }
                Some((opos.x as f64 / scale, opos.y as f64 / scale, ow, oh))
            })
            .collect();

        apply_sibling_snap(&siblings, &mut nx, &mut ny, w, h, SNAP_PX);
    }

    window
        .set_position(LogicalPosition::new(nx, ny))
        .map_err(|e| e.to_string())
}

/// For each sibling rect `(sx, sy, sw, sh)`, consider all pairings of the
/// dragged window's vertical edges (left/right) with the sibling's vertical
/// edges; when a pair is within `snap_px` AND the two rects overlap on Y
/// (with `snap_px` slack so a memo just barely outside still engages), the
/// smallest delta wins. Symmetric logic runs for horizontal edges with X
/// overlap. This yields both flush alignment (same-side edges coincide) and
/// side-by-side / stacked attachment (opposite-side edges touch).
fn apply_sibling_snap(
    siblings: &[(f64, f64, f64, f64)],
    nx: &mut f64,
    ny: &mut f64,
    w: f64,
    h: f64,
    snap_px: f64,
) {
    let d_left = *nx;
    let d_right = *nx + w;
    let d_top = *ny;
    let d_bottom = *ny + h;
    let mut best_x: Option<f64> = None;
    let mut best_y: Option<f64> = None;

    for &(sx, sy, sw, sh) in siblings {
        let s_left = sx;
        let s_right = sx + sw;
        let s_top = sy;
        let s_bottom = sy + sh;

        // Y overlap with snap_px slack: positive = overlap amount, negative = gap.
        let y_overlap = d_bottom.min(s_bottom) - d_top.max(s_top);
        if y_overlap >= -snap_px {
            for &d_e in &[d_left, d_right] {
                for &s_e in &[s_left, s_right] {
                    let delta = s_e - d_e;
                    if delta.abs() <= snap_px && best_x.map_or(true, |b| delta.abs() < b.abs()) {
                        best_x = Some(delta);
                    }
                }
            }
        }

        let x_overlap = d_right.min(s_right) - d_left.max(s_left);
        if x_overlap >= -snap_px {
            for &d_e in &[d_top, d_bottom] {
                for &s_e in &[s_top, s_bottom] {
                    let delta = s_e - d_e;
                    if delta.abs() <= snap_px && best_y.map_or(true, |b| delta.abs() < b.abs()) {
                        best_y = Some(delta);
                    }
                }
            }
        }
    }

    if let Some(dx) = best_x {
        *nx += dx;
    }
    if let Some(dy) = best_y {
        *ny += dy;
    }
}

struct WorkArea {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// Usable screen area (taskbar excluded) of the monitor the window is on, in
/// logical px. Falls back to that monitor's full bounds if the Win32 work area
/// can't be read.
fn work_area(window: &WebviewWindow, scale: f64) -> WorkArea {
    #[cfg(windows)]
    if let Some(wa) = win32_work_area(window, scale) {
        return wa;
    }
    monitor_full_bounds(window, scale).unwrap_or(WorkArea {
        left: 0.0,
        top: 0.0,
        right: f64::MAX,
        bottom: f64::MAX,
    })
}

#[cfg(windows)]
fn win32_work_area(window: &WebviewWindow, scale: f64) -> Option<WorkArea> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let hwnd = window.hwnd().ok()?;
    let hmon = unsafe { MonitorFromWindow(hwnd.0 as _, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_null() {
        return None;
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(hmon, &mut mi) } == 0 {
        return None;
    }
    let r = mi.rcWork;
    Some(WorkArea {
        left: r.left as f64 / scale,
        top: r.top as f64 / scale,
        right: r.right as f64 / scale,
        bottom: r.bottom as f64 / scale,
    })
}

fn monitor_full_bounds(window: &WebviewWindow, scale: f64) -> Option<WorkArea> {
    let mon = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())?;
    let pos = mon.position();
    let size = mon.size();
    Some(WorkArea {
        left: pos.x as f64 / scale,
        top: pos.y as f64 / scale,
        right: (pos.x + size.width as i32) as f64 / scale,
        bottom: (pos.y + size.height as i32) as f64 / scale,
    })
}

#[tauri::command]
pub fn win_set_size(window: WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn win_show(window: WebviewWindow) -> Result<(), String> {
    window.show().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn win_set_min_size(window: WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_min_size(Some(LogicalSize::new(width, height)))
        .map_err(|e| e.to_string())
}

/// Resize the window and, if the new rect would spill off the screen, slide the
/// origin so the full expanded window stays inside the monitor the memo lives
/// on. Used when a collapsed memo at a screen edge is expanded: grow toward the
/// saved (expanded) size and nudge back on-screen by exactly the overflow.
#[tauri::command]
pub fn win_set_size_onscreen(
    window: WebviewWindow,
    width: f64,
    height: f64,
) -> Result<(), String> {
    // Snapshot position + monitor BEFORE resizing: a memo that grows at a
    // screen edge may straddle a second monitor, so reading the monitor
    // afterwards would pick the wrong one. Clamp against the monitor the memo
    // currently occupies.
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .or_else(|| window.primary_monitor().ok().flatten())
        .ok_or_else(|| "no monitor available".to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let new_w = (width * scale).round() as i32;
    let new_h = (height * scale).round() as i32;

    let mon_pos = monitor.position();
    let mon_size = monitor.size();
    let left = mon_pos.x;
    let top = mon_pos.y;
    let right = mon_pos.x + mon_size.width as i32;
    let bottom = mon_pos.y + mon_size.height as i32;

    let mut x = pos.x;
    let mut y = pos.y;
    if x + new_w > right {
        x = right - new_w;
    }
    if y + new_h > bottom {
        y = bottom - new_h;
    }
    if x < left {
        x = left;
    }
    if y < top {
        y = top;
    }

    if x != pos.x || y != pos.y {
        window
            .set_position(PhysicalPosition::new(x, y))
            .map_err(|e| e.to_string())?;
    }
    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn win_set_always_on_top(window: WebviewWindow, on_top: bool) -> Result<(), String> {
    window
        .set_always_on_top(on_top)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// System font enumeration (GDI: EnumFontFamiliesExW)
// ---------------------------------------------------------------------------

/// Installed font family names, suitable for CSS `font-family`. Enumerated via
/// GDI, which returns names **localized to the user's UI language** (Korean
/// Windows shows "맑은 고딕" instead of "Malgun Gothic"). Chromium accepts
/// localized names in `font-family`, so the value can be used directly.
#[tauri::command]
pub fn list_system_fonts() -> Vec<String> {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::Mutex;
    use windows_sys::Win32::Graphics::Gdi::{
        EnumFontFamiliesExW, GetDC, ReleaseDC, DEFAULT_CHARSET, LOGFONTW, TEXTMETRICW,
    };

    extern "system" fn enum_proc(
        lf: *const LOGFONTW,
        _tm: *const TEXTMETRICW,
        _ftype: u32,
        lparam: isize,
    ) -> i32 {
        if lf.is_null() {
            return 1;
        }
        let face = unsafe { (*lf).lfFaceName };
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        if len == 0 {
            return 1;
        }
        let s = OsString::from_wide(&face[..len]).to_string_lossy().into_owned();
        let collected = unsafe { &*(lparam as *const Mutex<BTreeSet<String>>) };
        collected.lock().unwrap().insert(s);
        1
    }

    let collected: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

    // Empty lfFaceName + DEFAULT_CHARSET → GDI calls back once per family,
    // reading each font's own localized `name` table for the UI locale.
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if !hdc.is_null() {
            let mut lf: LOGFONTW = std::mem::zeroed();
            lf.lfCharSet = DEFAULT_CHARSET;
            let lparam = &collected as *const _ as isize;
            EnumFontFamiliesExW(hdc, &lf, Some(enum_proc), lparam, 0);
            ReleaseDC(std::ptr::null_mut(), hdc);
        }
    }

    collected.into_inner().unwrap().into_iter().collect()
}

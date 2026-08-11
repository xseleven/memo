use crate::db::{self, Db, Memo, SaveMemo, Settings};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State,
    WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;

/// Minimum EXPANDED memo size (logical px): the titlebar must fit every control
/// plus >=5 chars of title, and the content area must show >=1 line. The OS
/// min-size floor enforces this for user resize too.
const MIN_EXPANDED_W: f64 = 260.0;
const MIN_EXPANDED_H: f64 = 90.0;

/// Collapsed memo geometry (logical px). Keep in sync with the frontend:
/// COLLAPSED_W/COLLAPSED_MIN_* in `frontend/src/memo.ts`; COLLAPSED_H is the
/// titlebar height (`--titlebar-h` in `frontend/index.html`). A collapsed
/// window is born at this size (hidden) so the frontend never resizes it down
/// from the expanded size on startup — that resize raced `show()` on a hidden
/// window and produced a DPI-dependent size mismatch vs session-collapsed
/// memos.
const COLLAPSED_W: f64 = 180.0;
const COLLAPSED_H: f64 = 24.0;
const COLLAPSED_MIN_W: f64 = 40.0;
const COLLAPSED_MIN_H: f64 = 20.0;

/// Label for a memo window: `memo-{id}`. The frontend parses the id back out.
pub fn memo_label(id: i64) -> String {
    format!("memo-{id}")
}

/// Build (or focus) the window for a memo. The window is ALWAYS created HIDDEN
/// (`visible(false)`) and revealed by the frontend via `win_show` once it has
/// applied size/min-size/color/font/content — so the user never sees an empty
/// or default-size window flash before the saved geometry + content land. A
/// memo WITH a saved position opens there; a memo WITHOUT one (a brand-new
/// memo from the hotkey/tray/"New memo" button) opens centered on the cursor,
/// clamped to the cursor monitor's work area.
pub fn open_memo_window(app: &AppHandle, memo: &Memo) -> tauri::Result<WebviewWindow> {
    let label = memo_label(memo.id);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(w);
    }

    // Collapsed memos are born directly at their final collapsed size + min
    // (see COLLAPSED_*); expanded memos at their saved size clamped to the
    // expanded floor. The frontend re-applies these on collapse/expand.
    let (init_w, init_h, min_w, min_h) = if memo.collapsed {
        (COLLAPSED_W, COLLAPSED_H, COLLAPSED_MIN_W, COLLAPSED_MIN_H)
    } else {
        (
            memo.width.unwrap_or(300.0).max(MIN_EXPANDED_W),
            memo.height.unwrap_or(320.0).max(MIN_EXPANDED_H),
            MIN_EXPANDED_W,
            MIN_EXPANDED_H,
        )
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
    // Always hidden at birth: the frontend calls `win_show` (which also does
    // the foreground bump) after sizing + mounting content. This avoids the
    // empty/default-size flash that an immediate `show()` caused on new memos.
    .visible(false)
    .always_on_top(memo.always_on_top)
    .inner_size(init_w, init_h)
    .min_inner_size(min_w, min_h);

    if let (Some(x), Some(y)) = (memo.x, memo.y) {
        builder = builder.position(x, y);
    } else if let Some(((cx, cy), wa)) = cursor_pos_and_work_area() {
        // Brand-new memo (no saved position): center it on the cursor and clamp
        // to the cursor monitor's work area so it opens fully on-screen.
        let x = (cx - init_w / 2.0).max(wa.left).min(wa.right - init_w);
        let y = (cy - init_h / 2.0).max(wa.top).min(wa.bottom - init_h);
        builder = builder.position(x, y);
    }

    Ok(builder.build()?)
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
    // A title-only memo (no real content) is hard-deleted outright: there is
    // nothing worth restoring from the trash, so it never enters the trash.
    // Everything else is soft-deleted as usual.
    let empty = db
        .get(id)
        .map_err(|e| e.to_string())?
        .map(|m| m.content.trim().is_empty())
        .unwrap_or(true);
    if empty {
        db.hard_delete(id).map_err(|e| e.to_string())?;
    } else {
        db.soft_delete(id).map_err(|e| e.to_string())?;
    }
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
    const SNAP_PX: f64 = 8.0;
    // Collapsed memos are just a titlebar (~28-36px tall); expanded memos are
    // >= 90px (MIN_EXPANDED_H). 60px cleanly separates the two.
    const COLLAPSED_H_MAX: f64 = 60.0;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;
    let wa = work_area(&window, scale);
    // `outer_position`/`outer_size` include the frameless window's invisible DWM
    // border; snap on VISIBLE edges (outer inset by these) so memos touch fully.
    let (dl, dt, dr, db) = visible_insets_logical(&window, scale);

    let mut nx = x;
    let mut ny = y;

    // (1) Monitor work-area edge snap — snap the VISIBLE edges to the work area.
    if (nx + dl - wa.left).abs() <= SNAP_PX {
        nx = wa.left - dl;
    }
    if ((nx + w - dr) - wa.right).abs() <= SNAP_PX {
        nx = wa.right - w + dr;
    }
    if (ny + dt - wa.top).abs() <= SNAP_PX {
        ny = wa.top - dt;
    }
    if ((ny + h - db) - wa.bottom).abs() <= SNAP_PX {
        ny = wa.bottom - h + db;
    }

    // (2) Collapsed-memo sibling snap. Sibling geometry is read fresh each
    // frame; only the dragged window ever moves (Windows gives mouse capture to
    // one window at a time), so sibling reads don't reintroduce a feedback loop.
    if h <= COLLAPSED_H_MAX {
        let self_label = window.label().to_string();
        // Each sibling tuple: (outer x, y, w, h, insets l, t, r, b) — all logical.
        let siblings: Vec<(f64, f64, f64, f64, f64, f64, f64, f64)> = app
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
                let (il, it, ir, ib) = visible_insets_logical(&o, scale);
                Some((
                    opos.x as f64 / scale,
                    opos.y as f64 / scale,
                    ow,
                    oh,
                    il,
                    it,
                    ir,
                    ib,
                ))
            })
            .collect();

        apply_sibling_snap(&siblings, &mut nx, &mut ny, w, h, (dl, dt, dr, db), SNAP_PX);
    }

    window
        .set_position(LogicalPosition::new(nx, ny))
        .map_err(|e| e.to_string())
}

/// For each sibling rect, consider all pairings of the dragged window's
/// vertical edges (left/right) with the sibling's vertical edges; when a pair
/// is within `snap_px` AND the two rects overlap on Y (with `snap_px` slack so
/// a memo just barely outside still engages), the smallest delta wins.
/// Symmetric logic runs for horizontal edges with X overlap. This yields both
/// flush alignment (same-side edges coincide) and side-by-side / stacked
/// attachment (opposite-side edges touch).
///
/// All edges here are VISIBLE edges (each window's outer rect inset by its own
/// invisible DWM border), so snapped memos touch pixel-for-pixel. The chosen
/// delta is applied to the OUTER position, which shifts visible and outer edges
/// equally, so the math stays valid.
fn apply_sibling_snap(
    siblings: &[(f64, f64, f64, f64, f64, f64, f64, f64)],
    nx: &mut f64,
    ny: &mut f64,
    w: f64,
    h: f64,
    di: (f64, f64, f64, f64),
    snap_px: f64,
) {
    let (dl, dt, dr, db) = di;
    let d_left = *nx + dl;
    let d_right = *nx + w - dr;
    let d_top = *ny + dt;
    let d_bottom = *ny + h - db;
    let mut best_x: Option<f64> = None;
    let mut best_y: Option<f64> = None;

    for &(sx, sy, sw, sh, sl, st, sr, sb) in siblings {
        let s_left = sx + sl;
        let s_right = sx + sw - sr;
        let s_top = sy + st;
        let s_bottom = sy + sh - sb;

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

/// Invisible DWM border of a frameless window, per side, in logical px:
/// (left, top, right, bottom). The visible (colored) content is inset this far
/// from the outer rect that `outer_position`/`outer_size` report. Returns zeros
/// if it can't be read (non-Windows, DWM off, or a not-yet-composed window), in
/// which case snapping falls back to outer edges (the pre-existing behavior).
///
/// Cached by scale factor: every memo window is frameless (`decorations:
/// false`) with identical DWM style, so its visible insets are a pure function
/// of the scale. Without caching, `win_snap_move` re-queried DWM (plus two
/// `outer_*`) for the dragged window AND every collapsed sibling on every
/// animation frame — the dominant per-frame cost during a collapsed-memo drag.
fn visible_insets_logical(window: &WebviewWindow, scale: f64) -> (f64, f64, f64, f64) {
    let key = (scale * 100.0).round() as i32;
    {
        let cache = insets_cache().lock().unwrap();
        if let Some(v) = cache.get(&key) {
            return *v;
        }
    }
    #[cfg(windows)]
    {
        // Only cache real measurements — a transient DWM failure returns zeros
        // (the documented fallback) without poisoning the cache, so the next
        // frame retries instead of permanently using outer edges.
        if let Some(v) = win32_frame_insets(window, scale) {
            insets_cache().lock().unwrap().insert(key, v);
            return v;
        }
    }
    let _ = window;
    (0.0, 0.0, 0.0, 0.0)
}

/// Process-wide DWM insets cache, keyed by `(scale * 100).round()`. One entry
/// per distinct scale factor (typically 1–2 for a single monitor setup).
fn insets_cache() -> &'static Mutex<HashMap<i32, (f64, f64, f64, f64)>> {
    static CACHE: OnceLock<Mutex<HashMap<i32, (f64, f64, f64, f64)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(windows)]
fn win32_frame_insets(window: &WebviewWindow, scale: f64) -> Option<(f64, f64, f64, f64)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};

    let hwnd = window.hwnd().ok()?;
    // DWMWA_EXTENDED_FRAME_BOUNDS = the visible window rect, excluding the
    // invisible border/shadow region that the plain window rect includes.
    let mut ext: RECT = unsafe { std::mem::zeroed() };
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd.0 as _,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut ext as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    if hr != 0 {
        return None;
    }
    let p = window.outer_position().ok()?;
    let s = window.outer_size().ok()?;
    let outer_right = p.x + s.width as i32;
    let outer_bottom = p.y + s.height as i32;
    let il = (ext.left - p.x).max(0) as f64 / scale;
    let it = (ext.top - p.y).max(0) as f64 / scale;
    let ir = (outer_right - ext.right).max(0) as f64 / scale;
    let ib = (outer_bottom - ext.bottom).max(0) as f64 / scale;
    Some((il, it, ir, ib))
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

/// Mouse cursor position in LOGICAL px and the WORK area (taskbar excluded) of
/// the monitor the cursor is on, both in logical px. Returns None off-Windows
/// or if any Win32 call fails (the caller then falls back to the OS default
/// window placement). Used to open a brand-new memo centered on the cursor.
fn cursor_pos_and_work_area() -> Option<((f64, f64), WorkArea)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

        let mut pt: POINT = unsafe { std::mem::zeroed() };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return None;
        }
        // Resolve the monitor the cursor is on (NOT a window's monitor, since
        // at creation time no window exists yet) and its DPI -> logical scale.
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if hmon.is_null() {
            return None;
        }
        let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut mi) } == 0 {
            return None;
        }
        let mut dpi: u32 = 96;
        let mut dpi_y: u32 = 96;
        // GetDpiForMonitor returns an HRESULT; non-zero is a failure. Fall back
        // to 96 (logical == physical) so placement still works on odd setups.
        if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) } != 0 {
            dpi = 96;
        }
        let scale = dpi as f64 / 96.0;
        let r = mi.rcWork;
        Some((
            ((pt.x as f64) / scale, (pt.y as f64) / scale),
            WorkArea {
                left: r.left as f64 / scale,
                top: r.top as f64 / scale,
                right: r.right as f64 / scale,
                bottom: r.bottom as f64 / scale,
            },
        ))
    }
    #[cfg(not(windows))]
    None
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
    // Single reveal point for memo windows (all created `visible(false)` by
    // open_memo_window so the frontend can size + populate them first). This
    // also forces the window to the FOREGROUND: creation runs on a background
    // task, so by reveal time the OS has revoked the foreground privilege the
    // triggering hotkey/click briefly granted — without this nudge the memo
    // would surface behind whatever currently has focus. The always-on-top bump
    // (the same trick raise_all_memos uses) steals the foreground; the memo's
    // real pin state is then restored. If the pin read itself errors, leave the
    // window on top (still visible) rather than wrongly force-unpinning it.
    let pin = window.is_always_on_top();
    let _ = window.set_always_on_top(true);
    let res = window.show();
    if let Ok(p) = pin {
        let _ = window.set_always_on_top(p);
    }
    let _ = window.set_focus();
    res.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn win_set_min_size(window: WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_min_size(Some(LogicalSize::new(width, height)))
        .map_err(|e| e.to_string())
}

/// Resize the window to `width`×`height` (logical px) keeping the anchored
/// edges fixed, so a memo's visual position survives expand/collapse cycles.
///
/// Anchor selection:
/// - `anchor_right` / `anchor_bottom` = `Some(b)`: use `b` — caller-controlled,
///   used when COLLAPSING to mirror the anchor chosen on the matching expand.
/// - `None`: decide from overflow — anchor that edge iff growing the window
///   from its current top-left would spill off the monitor work area (used when
///   EXPANDING). This keeps the memo's OWN right/bottom edge put (growing
///   inward) instead of jumping it to the screen edge.
///
/// Returns `(anchored_right, anchored_bottom)` so the caller can remember the
/// choice and pass it back when collapsing — that makes expand↔collapse
/// reversible, so the memo re-collapses to exactly where it was. The full
/// window is finally clamped inside the monitor work area (taskbar excluded).
#[tauri::command]
pub fn win_set_size_anchored(
    window: WebviewWindow,
    width: f64,
    height: f64,
    anchor_right: Option<bool>,
    anchor_bottom: Option<bool>,
) -> Result<(bool, bool), String> {
    // Work in logical px against the WORK area (taskbar excluded) — the same
    // bounds `win_snap_move` snaps to. Using the full monitor bounds instead
    // let a bottom-edge memo slip behind the taskbar on expand, and a
    // right/bottom edge drift on re-collapse. Snapshot position + size BEFORE
    // resizing.
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let outer = window.outer_size().map_err(|e| e.to_string())?;
    let inner = window.inner_size().map_err(|e| e.to_string())?;
    let wa = work_area(&window, scale);
    // Three rects: INNER (client, = `width`/`height` from set_size), OUTER
    // (inner + constant non-client bw/bh), VISIBLE/DWM (outer inset by
    // dl,dt,dr,db — what `win_snap_move` snaps). The visible size is NOT width
    // (client ≠ DWM rect, fixed slack), so visible-coord anchoring drifts.
    // Anchor on OUTER edges (constant insets ⇒ fixed outer edge ⇒ fixed visible
    // edge); clamp on VISIBLE edges so a drag-snapped memo stays flush.
    let (dl, dt, dr, db) = visible_insets_logical(&window, scale);

    let lx = pos.x as f64 / scale;
    let ly = pos.y as f64 / scale;
    let bw = (outer.width - inner.width) as f64 / scale;
    let bh = (outer.height - inner.height) as f64 / scale;
    let ow = width + bw;
    let oh = height + bh;

    let cur_right = lx + outer.width as f64 / scale;
    let cur_bottom = ly + outer.height as f64 / scale;

    let anchor_r = anchor_right.unwrap_or(lx + ow - dr > wa.right);
    let anchor_b = anchor_bottom.unwrap_or(ly + oh - db > wa.bottom);

    let mut nx = if anchor_r { cur_right - ow } else { lx };
    let mut ny = if anchor_b { cur_bottom - oh } else { ly };

    if nx + ow - dr > wa.right {
        nx = wa.right - ow + dr;
    }
    if ny + oh - db > wa.bottom {
        ny = wa.bottom - oh + db;
    }
    if nx + dl < wa.left {
        nx = wa.left - dl;
    }
    if ny + dt < wa.top {
        ny = wa.top - dt;
    }

    if (nx - lx).abs() > 0.5 || (ny - ly).abs() > 0.5 {
        window
            .set_position(LogicalPosition::new(nx, ny))
            .map_err(|e| e.to_string())?;
    }
    window
        .set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;

    // TEMP DIAGNOSTIC (remove once drift is fixed): appends one line per call to
    // %TEMP%\memo_anchored.log — insets, pre/post visible edges, decided anchor.
    {
        use std::io::Write;
        let path = std::env::temp_dir().join("memo_anchored.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let (rpx, rpy, rsw, rsh) = match (window.outer_position(), window.outer_size()) {
                (Ok(p), Ok(s)) => (p.x, p.y, s.width, s.height),
                _ => (0, 0, 0, 0),
            };
            let rl = rpx as f64 / scale;
            let rt = rpy as f64 / scale;
            let rrw = rl + rsw as f64 / scale - dr;
            let rrb = rt + rsh as f64 / scale - db;
            let _ = writeln!(
                f,
                "ar={:?} ab={:?} | req=({},{}) | insets=({},{},{},{}) bw,bh=({},{}) | pre_v=({:.1},{:.1},{:.1},{:.1}) | wa=({:.0},{:.0},{:.0},{:.0}) | decided=({},{}) | out=({:.1},{:.1}) | readback outer_pos=({},{}) size=({},{}) -> visible=({:.1},{:.1},{:.1},{:.1})",
                anchor_right, anchor_bottom, width, height, dl, dt, dr, db, bw, bh,
                lx + dl, ly + dt, cur_right - dr, cur_bottom - db,
                wa.left, wa.top, wa.right, wa.bottom,
                anchor_r, anchor_b, nx, ny, rpx, rpy, rsw, rsh, rl + dl, rt + dt, rrw, rrb,
            );
        }
    }

    Ok((anchor_r, anchor_b))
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
///
/// The installed-font set is process-stable (it only changes when the user
/// installs/removes fonts, which requires an app restart to matter anyway), so
/// the enumeration runs ONCE per process and is then cached. Each memo window
/// calls this when its font picker opens; without caching, N open memos meant N
/// GDI enumerations of the whole font table.
#[tauri::command]
pub fn list_system_fonts() -> Vec<String> {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(enumerate_system_fonts).clone()
}

fn enumerate_system_fonts() -> Vec<String> {
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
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

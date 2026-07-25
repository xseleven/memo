// Show the console window in debug (so panics/Rust stdout are visible while
// developing) and hide it in release. Run `deno task dev` (cargo tauri dev) for
// debug; `deno task build` (cargo tauri build) produces the console-less exe.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod db;

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, TrayIconBuilder, TrayIconEvent},
    Manager, RunEvent,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, ShortcutState};

use commands::{
    create_and_open_memo, open_memo_window, open_settings_window, open_trash_window, quit_app,
    raise_all_memos,
};

/// Distinguishes a real Quit (tray) or Restart from the automatic exit Tauri
/// fires when the last window closes. Set true right before `quit_app` /
/// `app.restart()` so the `ExitRequested` guard lets the exit through.
pub(crate) static QUITTING: AtomicBool = AtomicBool::new(false);

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    if shortcut.matches(Modifiers::CONTROL | Modifiers::ALT, Code::KeyN) {
                        let _ = create_and_open_memo(app);
                    } else if shortcut.matches(Modifiers::CONTROL | Modifiers::ALT, Code::KeyS) {
                        raise_all_memos(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            // ---- Database ----
            // Resolve which DB file to open via the Windows registry (value
            // `db_path` under `HKCU\SOFTWARE\com.memo.app`), written by the
            // Settings window when the user relocates the DB. Falls back to
            // the default `<app_data_dir>/memo.db`.
            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            // One-time migration: if the legacy config.json bootstrap pointer
            // exists, move its db_path into the registry and delete the file.
            if let Some(old) = db::read_config_db_path(&data_dir) {
                let _ = db::write_registry_db_path(Some(&old));
                let _ = std::fs::remove_file(data_dir.join("config.json"));
            }
            let configured = db::read_registry_db_path();
            let db_path = db::resolve_db_path(&data_dir, configured.as_deref());
            if let Some(parent) = db_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let db = db::open(&db_path)?;
            db.ensure_settings_row()?;
            // Reconcile the autostart plugin with the stored setting (DB is
            // source of truth: if the registry entry drifted, re-sync it).
            {
                let s = db.get_settings()?;
                let mgr = app.autolaunch();
                let enabled = mgr.is_enabled().unwrap_or(false);
                if s.autostart && !enabled {
                    let _ = mgr.enable();
                } else if !s.autostart && enabled {
                    let _ = mgr.disable();
                }
            }
            app.manage(db);

            // ---- Tray icon + menu ----
            let new_i = MenuItem::with_id(app, "new", "New memo", true, None::<&str>)?;
            let trash_i = MenuItem::with_id(app, "trash", "Trash", true, None::<&str>)?;
            let settings_i = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&new_i, &trash_i, &settings_i, &quit_i])?;

            TrayIconBuilder::with_id("main")
                .icon(tauri::image::Image::from_bytes(include_bytes!(
                    "../icons/icon.png"
                ))?)
                .tooltip("Memo")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "new" => {
                        let _ = create_and_open_memo(app);
                    }
                    "trash" => {
                        let _ = open_trash_window(app);
                    }
                    "settings" => {
                        let _ = open_settings_window(app);
                    }
                    "quit" => {
                        QUITTING.store(true, Ordering::SeqCst);
                        quit_app(app);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    // Single left-click shows the context menu (handled
                    // automatically by `show_menu_on_left_click(true)`); a
                    // double-click creates a new memo instead.
                    if let TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        let _ = create_and_open_memo(tray.app_handle());
                    }
                })
                .build(app)?;

            // ---- Global hotkeys ----
            // Tolerate registration conflicts: another app (or a leftover
            // instance) may already own a hotkey. Propagating the error would
            // abort the whole app via `expect()`, so log and carry on without
            // that shortcut instead of crashing on startup.
            for sc in ["Ctrl+Alt+N", "Ctrl+Alt+S"] {
                if let Err(e) = app.global_shortcut().register(sc) {
                    eprintln!("global shortcut '{sc}' not registered (in use?): {e}");
                }
            }

            // ---- Restore previous session (all active memos) ----
            let handle = app.handle().clone();
            let memos = app.state::<db::Db>().list_active()?;
            for memo in memos {
                let _ = open_memo_window(&handle, &memo);
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::memo_create,
            commands::memo_get,
            commands::memo_save,
            commands::memo_list_active,
            commands::memo_soft_delete,
            commands::memo_export_file,
            commands::memo_import_file,
            commands::confirm_dialog,
            commands::trash_list,
            commands::trash_restore,
            commands::trash_purge,
            commands::trash_empty,
            commands::list_system_fonts,
            commands::win_outer_position,
            commands::win_snap_move,
            commands::win_set_size,
            commands::win_show,
            commands::win_set_min_size,
            commands::win_set_size_onscreen,
            commands::win_set_always_on_top,
            commands::settings_get,
            commands::settings_resolved_db_path,
            commands::settings_choose_db_location,
            commands::settings_save,
            commands::app_restart,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            if let RunEvent::ExitRequested { api, .. } = event {
                // Prevent the app from exiting when the last memo window closes.
                // A real Quit (tray) sets QUITTING first, so we let that through.
                if !QUITTING.load(Ordering::SeqCst) {
                    api.prevent_exit();
                }
            }
        });
}

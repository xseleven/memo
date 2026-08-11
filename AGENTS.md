# AGENTS.md

A Windows **post-it style memo** app. Tray-only (no main window). `Ctrl+Alt+N`
opens a small markdown memo window. Built with **Tauri v2** (Rust backend) +
**Deno** (frontend TypeScript bundler) + **SQLite** (file DB).

---

## Tech stack — the role of each layer

| Layer | Tool | Role |
|---|---|---|
| Backend / native | Rust + Tauri v2 | Tray, global hotkeys, multi-window, lifecycle, SQLite |
| Frontend | TypeScript (vanilla, no framework) | Memo UI + Trash UI, rendered in WebView2 |
| Frontend build | Deno `deno bundle --platform=browser` | Bundles `frontend/src/main.ts` (+ `marked` from esm.sh) into a single `frontend/dist/main.js` |
| Storage | SQLite via `rusqlite` (`bundled` feature) | One file DB, no system SQLite dependency |

> **Why Deno:** the frontend has no npm/node toolchain. Deno bundles the TS +
> remote imports into a single JS file that Tauri's WebView2 loads. The Rust
> backend is pure Tauri. `@tauri-apps/api` is **not used** —
> `app.withGlobalTauri: true` exposes `window.__TAURI__`, so the frontend calls
> `window.__TAURI__.core.invoke(...)` and
> `window.__TAURI__.window.getCurrentWindow()` with no npm dependency.

---

## Feature spec

### App shell
- **No main window.** Only a tray icon. Stays alive via
  `RunEvent::ExitRequested { api.prevent_exit() }` (otherwise Tauri exits when
  the window count hits zero).
- **Global hotkey `Ctrl+Alt+N`** → creates a new memo and opens its window.
  Each press = a new memo (it does not focus an existing window). `Ctrl+Alt+S`
  brings all memo windows to the front (`raise_all_memos`; pin state is
  preserved).
- **Tray menu:** `New memo`, `Trash`, `Quit`. A **single click** on the tray
  icon shows the menu (`show_menu_on_left_click(true)`); a **double-click**
  creates a new memo (`TrayIconEvent::DoubleClick`).
- **On startup:** every non-deleted memo is restored at its saved geometry.
- **Multiple memo windows** can be open simultaneously, each labeled
  `memo-{id}`.

### Memo window (frameless, custom titlebar)
- `decorations: false`, `skip_taskbar: true`, `resizable: false` (Windows Aero
  Snap requires `WS_THICKFRAME` to work, so non-resizable disables snap
  outright). Programmatic `set_size` works regardless of resizable.
- **Titlebar**, left → right: `[📝 icon menu ▾] [title]` …
  `[🎨 color] [🔒 lock] [📌 pin] [⚊ collapse] [✕ close]`.
- **Icon menu** (📝): `New memo`, `Lock memo` / `Unlock`, `Color…`,
  `Font…`, `Save to file…` (native save dialog → `.md`), `Load file…`,
  `Delete`.
- **Color picker** (🎨): a grid of post-it palette swatches. Accessible from
  both the titlebar button and the `Color…` entry in the icon menu.
- **Font picker** (📝 → `Font…`): per-memo `font` (persisted); applied to editor +
  preview. Lists **every font installed** on Windows in a searchable dropdown
  (enumerated from the registry by `list_system_fonts`); each entry is
  rendered in its own face; `Default` clears the override.
- **Press F2 anywhere in the memo window** (including while editing the
  content) → inline rename of the title (input field, full select; saved on
  `Enter` / blur). Disabled while locked, or while a dropdown menu is open.
- **Title double-click (when expanded)** → collapse. **Double-click a collapsed
  window** → expand. The collapse button also toggles.
- **Lock** (🔒): session-only guard (not persisted). Toggles
  `textarea.readOnly` and blocks rename. The icon flips `🔓`↔`🔒`. A memo
  always reopens unlocked.
- **Pin** (📌): toggles always-on-top and persists; a single unified `📌`
  glyph whose opacity conveys state (dim when off, full when on).
- **Close** (✕): rendered like a window close button (red on hover); asks
  `Move to trash?` then soft-deletes.
- **Collapse:** hides the content area, shrinks the window height to the
  titlebar, and narrows the width to the title's natural width
  (icon+title+padding, measured from the DOM). While collapsed, **the color,
  lock, pin, collapse, and close buttons are all hidden** — only the icon menu
  (📝) and the title remain; double-click the titlebar to expand again. The
  expanded size is preserved (tracked in JS, persisted as `width`/`height`) so
  collapsing never overwrites the saved expanded geometry. **On startup
  restore** a collapsed memo is created with `visible(false)` by Rust, the
  frontend applies the collapsed size, then reveals it via `win_show` (to
  avoid the expanded size flashing / a screen-edge snap interfering).
- **Content area:** markdown. **Edit mode** = `<textarea>`; **Preview** = HTML
  rendered by `marked`. A small toggle switches modes; edit is the default.
  Scrollable (`overflow: auto`). Resize via the bottom-right grip — since the
  window is non-resizable, the grip calls `win_set_size` from JS using mouse
  deltas instead of `start_resize_dragging`.
- **Dragging** is done by pressing the titlebar to move the window → JS uses
  the mouse delta to call `win_snap_move` (same pattern as the bottom-right
  resize grip, coalesced to one IPC per animation frame). When within 8px of
  a screen edge of the monitor's work area (taskbar excluded) the window
  **magnetically snaps** to it (`MonitorFromWindow` + `GetMonitorInfoW` work
  area). The window is non-resizable so Aero Snap is off, which is why this
  custom drag is used instead of the OS drag. **When the dragged memo is
  collapsed**, `win_snap_move` also magnetically snaps its edges to the edges
  of sibling collapsed memos (every pairing of left/right and top/bottom is
  considered when within 8px and the two windows overlap on the
  perpendicular axis), so minimized memos stick together into tidy
  rows/columns — side-by-side, stacked, or flush-aligned. Expanded memos are
  never snap targets (a 60px height threshold distinguishes collapsed from
  expanded). Sibling geometry is read fresh each frame; because Windows gives
  mouse capture to one window at a time, this introduces no feedback loop.
- **Color:** a random post-it color assigned on creation (bright palette with
  black-text readability). Default text color `#111`. Palette (Material light
  shades): `#FFF9C4` yellow, `#F8BBD0` pink, `#B3E5FC` blue, `#C5E1A5` green,
  `#FFCC80` orange, `#D1C4E9` purple, `#B2EBF2` cyan.

### Persistence and autosave
- **Save triggers:** debounce (500ms after an edit), **window blur** (loss of
  focus — an explicit requirement), and **on app quit** (flush all windows).
- **Geometry persistence trick:** the DB `width`/`height` always mean the
  **expanded** size. While collapsed, the frontend preserves the expanded size
  in JS and sends it on save; the `collapsed` flag records the visual state.
  Position `x,y` is read by Rust from the actual window at save time
  (logical px).

### Soft delete / Trash
- The delete button **never hard-deletes**. It sets `deleted_at` and closes the
  window. Soft-deleted memos are not reopened on startup.
- The **Trash window** (label `trash`, single instance — focuses if open)
  lists the trash memos with **Restore** and **Purge** (hard delete), plus
  **Empty trash**.

### Settings window
- Default window size, default font family, default font size.
- **Data file location** override (written to the Windows registry; applied on
  next launch).
- **Launch on Windows startup** (`tauri-plugin-autostart`).

---

## Project structure

```
D:\workspace\memo
├─ AGENTS.md
├─ deno.json                      # task: bundle
├─ frontend/
│  ├─ index.html                  # committed source + serving entry (Tauri frontendDist = ../frontend)
│  ├─ src/
│  │  ├─ main.ts                  # router: window label selects memo vs trash vs settings view
│  │  ├─ memo.ts                  # memo window logic
│  │  ├─ trash.ts                 # trash window logic
│  │  ├─ settings.ts              # settings window logic
│  │  ├─ tauri.ts                 # typed window.__TAURI__ bindings + shared Memo type
│  │  └─ markdown.ts              # marked wrapper
│  └─ dist/                       # build output (gitignored) — main.js is produced here
│     └─ main.js                  # `deno bundle` output; index.html references ./dist/main.js
└─ src-tauri/
   ├─ Cargo.toml
   ├─ build.rs
   ├─ tauri.conf.json
   ├─ capabilities/default.json   # windows: ["*"], permissions: core:default
   ├─ icons/
   │  ├─ icon.ico                 # Windows resource icon (multi-size; required by tauri-build)
   │  └─ icon.png                 # tray + window icon (embedded via include_bytes in main.rs)
   └─ src/
      ├─ main.rs                  # builder, tray, global hotkeys, restore, keep-alive
      ├─ db.rs                    # rusqlite Connection + schema + queries
      └─ commands.rs              # #[tauri::command] memo CRUD + window helpers
```

> `frontendDist` points at `../frontend`, so `frontend/index.html` is the
> serving root. The bundled `main.js` is written by Deno into `frontend/dist/`
> and loaded via `<script src="./dist/main.js">`. No HTML copy step is needed.

---

## Development commands

Prerequisites (Windows): Rust stable, Deno ≥ 2.4, WebView2 runtime (preinstalled
on Win10/11), Tauri CLI v2 (`cargo install tauri-cli --version "^2.0.0"`).

```bash
# dev: rebuilds the frontend, then runs the app with a console (debug) build.
deno task dev

# release: builds a Windows installer (.msi/.exe) — console-less exe.
# (also runs deno task bundle first via beforeBuildCommand)
deno task build

# frontend bundle only (the two commands above run this automatically)
deno task bundle

# backend typecheck only (no Tauri CLI needed); run inside src-tauri/
cargo check
```

- `deno.json` tasks: `dev` = `cargo tauri dev`, `build` = `cargo tauri build`,
  `bundle` = `deno bundle --platform=browser frontend/src/main.ts -o frontend/dist/main.js`.
- Tauri `build.beforeDevCommand` / `beforeBuildCommand` = `deno task bundle`.
- The debug build keeps a console window (to see panics/stdout); the release
  build hides it via
  `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`.

---

## Data model

A SQLite file in the Tauri app data directory:
`%APPDATA%\com.memo.app\memo.db` (identifier `com.memo.app`).

```sql
CREATE TABLE IF NOT EXISTS memos (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  title         TEXT    NOT NULL DEFAULT 'Memo',
  content       TEXT    NOT NULL DEFAULT '',
  color         TEXT    NOT NULL DEFAULT '#FFF9C4',
  x             REAL,                       -- logical px
  y             REAL,
  width         REAL,                       -- expanded width (see persistence note)
  height        REAL,                       -- expanded height
  collapsed     INTEGER NOT NULL DEFAULT 0,
  always_on_top INTEGER NOT NULL DEFAULT 0,
  edit_mode     INTEGER NOT NULL DEFAULT 1, -- 1=edit, 0=preview (last used)
  created_at    TEXT    NOT NULL,
  updated_at    TEXT    NOT NULL,
  deleted_at    TEXT,                        -- NULL=active; set => trash (soft delete)
  font          TEXT                          -- per-memo font-family; NULL=default
);
```

> The schema is created on first run and evolves idempotently: `db::migrate()`
> adds missing columns (e.g. `font`) via `ALTER TABLE` guarded by
> `pragma_table_info` checks.

Tauri commands: `memo_create`, `memo_get`, `memo_save`, `memo_list_active`,
`memo_soft_delete`, `memo_export_file`, `memo_import_file`, `confirm_dialog`,
`list_system_fonts` (Windows registry font enumeration), `trash_list`,
`trash_restore`, `trash_purge`, `trash_empty`, `settings_get`,
`settings_resolved_db_path`, `settings_choose_db_location`, `settings_save`,
`app_restart`, plus window helpers `win_outer_position` (drag-start logical
coordinates), `win_snap_move` (magnetic snap move — screen work-area edges,
plus collapsed-memo-to-collapsed-memo edges when the dragged memo is itself
collapsed), `win_set_size`,
`win_set_min_size`, `win_set_size_anchored` (resize keeping an anchored edge
fixed: on expand it auto-anchors the edge that would overflow the work area so
a screen-edge memo grows inward instead of jumping; on collapse the frontend
passes back the anchor the expand returned, making expand↔collapse reversible
so the memo's saved position is preserved), `win_show` (reveal after applying
the final size on collapsed-memo restore), `win_set_always_on_top`.

---

## Conventions and caveats

- **No npm, no `@tauri-apps/api`.** All IPC is `window.__TAURI__.core.invoke`
  (requires `app.withGlobalTauri: true`). Window mutations (drag, resize,
  always-on-top, size) go through **Rust commands** that receive the calling
  `WebviewWindow`, so capabilities stay minimal (`core:default` only — custom
  commands are implicitly allowed in v2; no per-API ACL needed).
- **Each memo window = one webview** running the same bundle. The view is
  selected by `getCurrentWindow().label`: `trash` → trash UI; `settings` →
  settings UI; `memo-{id}` → parse the id and load that memo.
- **Keep-alive is mandatory:** without `prevent_exit()` on `ExitRequested` the
  app exits immediately (no windows) or when the last memo window closes.
- **No console window:** `#![windows_subsystem = "windows"]` is applied
  unconditionally (not only in release), so double-clicking the debug exe
  does not pop a cmd window. Trade-off: `cargo tauri dev` does not show Rust
  stdout; see the one-line revert in the comment at the top of `main.rs`.
- **`tauri` cargo features:** `tray-icon` (and `image-png` for the embedded
  icon). Global hotkeys come from a plugin
  (`tauri-plugin-global-shortcut`). File save/open uses the `rfd` crate
  (native dialogs, parented to the calling window); the font picker enumerates
  installed fonts from the Windows registry via `winreg`.
- **CSP:** `null` (a local single-user app; per-memo dynamic colors use inline
  styles). `marked` is inlined by Deno, so there are no remote scripts at
  runtime.
- **Soft delete only.** Never `DELETE` from the delete button — set
  `deleted_at`. Hard delete happens only in the Trash UI.
- **Markdown is trusted local content** (the user's own notes); no
  DOMPurify. Add sanitization if notes ever become shared.
- **Frameless window resize / Aero Snap:** the window is made `resizable:
  false` to turn off Windows Aero Snap (the drag-to-screen-edge snap that
  resizes) — snap requires `WS_THICKFRAME`, so non-resizable windows are
  excluded from snap entirely (including the preview overlay). `set_size`
  works regardless of resizable, so collapse/expand and the corner grip both
  go through `win_set_size` — the grip uses JS mouse tracking + `set_size`
  (coalesced to once per frame via rAF) because `start_resize_dragging` also
  does not work on non-resizable windows.
- Build artifacts (`target/`, `frontend/dist/`, `gen/`) are gitignored.

---

## Status

The app is functional and in active use. The scaffold compiles (`cargo check`)
and the frontend bundles (`deno task bundle`); extend this file only when an
unclear convention emerges. Re-run `/init-deep` once a CI/release flow is in
place.

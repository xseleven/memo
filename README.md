# 📝 Memo

A **post-it style memo app** for Windows. It lives in the tray with no main
window; the global hotkey `Ctrl+Alt+N` pops a small markdown memo window. Keep
several memos open at once and scatter them across the desktop like real
sticky notes.

Built with **Tauri v2** (Rust backend) + **vanilla TypeScript** (Deno bundle) +
**SQLite** (file DB). The frontend ships with no npm/node toolchain.

---

## 📸 Screenshots

### Memo windows on the desktop

Frameless, colored notes with a custom titlebar. Each memo is an independent
window that can be dragged, resized, pinned, collapsed, and recolored.

![Memo windows on the desktop](./docs/screenshot-memos.png)

### Edit mode ↔ Markdown preview

A single toggle switches each memo between a plain `<textarea>` editor and a
`marked`-rendered HTML preview.

![Edit and preview modes](./docs/screenshot-edit-preview.png)

### Titlebar controls

`[📝 menu] [🎨 color] [🔤 font] [title] … [🔓 lock] [📌 pin] [⚊ collapse] [✕ close]`

The icon menu (📝) offers New memo / Lock / Save to file… / Load file… / Delete.
The font picker (🔤) lists every font installed on Windows.

![Titlebar menus](./docs/screenshot-titlebar.png)

### Trash window

Deleted memos are soft-deleted into the Trash, where they can be restored or
purged forever.

![Trash window](./docs/screenshot-trash.png)

### Settings window

Default window size, default font family and size, the data file location, and
launch-on-Windows-startup.

![Settings window](./docs/screenshot-settings.png)

---

## ✨ Features

### App shell
- **Tray-only** — there is no main window. Single tray click = menu,
  double-click = new memo.
- **Global hotkeys**
  - `Ctrl+Alt+N` — create a new memo (each press opens a fresh window).
  - `Ctrl+Alt+S` — bring every open memo to the front (pin state preserved).
- **Tray menu** — `New memo` · `Trash` · `Settings` · `Quit`.
- **Restore on startup** — every non-deleted memo reopens at its saved
  position and size.
- **Keep-alive** — closing all windows keeps the app alive in the tray; the
  only way out is `Quit`.

### Memo window (frameless, custom titlebar)
- **Titlebar** — `[📝 menu] [🎨 color] [🔤 font] [title] … [🔓 lock] [📌 pin] [⚊ collapse] [✕ close]`
- **Markdown** — toggle between edit mode (`<textarea>`) and preview (rendered
  with `marked`).
- **Font picker** — per-memo font, persisted; enumerates every font installed
  on Windows from the registry.
- **Lock** (🔓) — session-only edit guard (toggles `readOnly`).
- **Pin** (📌) — toggle always-on-top, persisted. A single unified glyph whose
  opacity conveys state.
- **Collapse** (⚊) — shrinks to just the titlebar; the expanded size is
  preserved so re-expanding restores it.
- **Rename** — press `F2` anywhere in the window (including while editing
  content) to rename the memo inline.
- **Color** — randomly assigned from a bright post-it palette.
- **Drag / resize** — drag from the titlebar (with magnetic edge snapping to
  the screen work area); resize from the bottom-right grip.
  - The window is created `resizable: false` to disable Windows Aero Snap, and
    uses custom delta-driven movement instead.
  - **Collapsed memos snap to each other** — drag a minimized memo near
    another and their edges stick together (side-by-side, stacked, or
    flush-aligned), so you can arrange them into tidy rows and columns.

### Persistence
- **Autosave** — debounced (500ms), on window blur, and on app quit (flush).
- **Geometry** — `width`/`height` always store the expanded size; the collapsed
  state is a separate flag.
- **Soft delete** — the delete button only sets `deleted_at` → the **Trash**
  window handles restore / purge / empty.
- **Export / import** — save a memo as `.md` via a native dialog, or load a
  `.md`/`.txt` file into the editor.

### Settings window
- Default window size, default font family, default font size.
- **Data file location** override (written to the Windows registry; applied on
  next launch).
- **Launch on Windows startup** (`tauri-plugin-autostart`).

---

## 🧱 Tech stack

| Layer | Tool | Role |
|---|---|---|
| Backend / native | Rust + Tauri v2 | Tray, global hotkeys, multi-window, lifecycle, SQLite |
| Frontend | TypeScript (vanilla, no framework) | Memo · Trash · Settings UI, rendered in WebView2 |
| Frontend build | Deno `deno bundle --platform=browser` | `main.ts` (+ esm.sh `marked`) → single `dist/main.js` |
| Storage | SQLite via `rusqlite` (`bundled`) | One file DB, no system SQLite dependency |

> `@tauri-apps/api` is **not** used. `app.withGlobalTauri: true` exposes
> `window.__TAURI__.core.invoke(...)`, which is how every IPC call is made.
> Window mutations (drag, resize, always-on-top, size) go through Rust commands
> that receive the calling `WebviewWindow`, so capabilities stay minimal.

---

## ✅ Requirements (Windows)

- **Rust** stable (`rust-version = 1.77`)
- **Deno** ≥ 2.4
- **WebView2** runtime (preinstalled on Win10/11)
- **Tauri CLI** v2 — `cargo install tauri-cli --version "^2.0.0"`

---

## 🚀 Development

```bash
# Run the app in debug (rebuilds the frontend bundle, then launches with a console)
deno task dev

# Build a Windows installer (.msi/.exe) — console-less exe
deno task build

# Rebuild the frontend bundle only (dev/build run this automatically)
deno task bundle

# Backend typecheck only (run inside src-tauri/)
cargo check
```

`deno.json` task mapping:
- `dev` → `cargo tauri dev`
- `build` → `cargo tauri build`
- `bundle` → `deno bundle --platform=browser frontend/src/main.ts -o frontend/dist/main.js`

Tauri's `beforeDevCommand` / `beforeBuildCommand` call `deno task bundle`
automatically.

> The debug exe uses `#![windows_subsystem = "windows"]`, so it does not open a
> console window. As a result `cargo tauri dev` does not surface Rust stdout.
> Temporarily comment out that attribute at the top of `main.rs` to see stdout.

---

## 📁 Project structure

```
memo/
├─ deno.json                       # tasks: bundle / dev / build
├─ frontend/
│  ├─ index.html                   # serving entry (Tauri frontendDist = ../frontend)
│  ├─ src/
│  │  ├─ main.ts                   # router: branches on window label → memo / trash / settings
│  │  ├─ memo.ts                   # memo window logic
│  │  ├─ trash.ts                  # trash window logic
│  │  ├─ settings.ts               # settings window logic
│  │  ├─ tauri.ts                  # typed window.__TAURI__ bindings + shared types
│  │  └─ markdown.ts               # marked wrapper
│  └─ dist/                        # bundle output (gitignored) — main.js
└─ src-tauri/
   ├─ Cargo.toml
   ├─ tauri.conf.json              # identifier: com.memo.app
   ├─ capabilities/default.json    # windows: ["*"], core:default
   ├─ icons/                       # icon.ico (resource) · icon.png (tray/window)
   └─ src/
      ├─ main.rs                   # builder, tray, global hotkeys, restore, keep-alive
      ├─ db.rs                     # rusqlite Connection + schema + queries
      └─ commands.rs               # #[tauri::command] memo CRUD + window helpers
```

---

## 💾 Data storage location

Default: `%APPDATA%\com.memo.app\memo.db` (identifier `com.memo.app`).

When you change the data file location in the Settings window, the path is
written to the Windows registry (`db_path` under
`HKCU\SOFTWARE\com.memo.app`) and the next launch opens that file. Existing
data is **not** moved automatically — copy it manually if needed.

### Schema

```sql
CREATE TABLE IF NOT EXISTS memos (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  title         TEXT    NOT NULL DEFAULT 'Memo',
  content       TEXT    NOT NULL DEFAULT '',
  color         TEXT    NOT NULL DEFAULT '#FFF9C4',
  x, y          REAL,                       -- logical-px position
  width, height REAL,                       -- expanded size (independent of collapsed state)
  collapsed     INTEGER NOT NULL DEFAULT 0,
  always_on_top INTEGER NOT NULL DEFAULT 0,
  edit_mode     INTEGER NOT NULL DEFAULT 1, -- 1=edit, 0=preview
  created_at    TEXT    NOT NULL,
  updated_at    TEXT    NOT NULL,
  deleted_at    TEXT,                        -- NULL=active, set => trash
  font          TEXT                          -- per-memo font-family; NULL=default
);
```

The schema is created on first run, and `db::migrate()` adds any missing
columns idempotently via `ALTER TABLE`.

---

## ⌨️ Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Alt+N` | Create a new memo |
| `Ctrl+Alt+S` | Bring all open memos to the front |
| `F2` | Rename the memo inline (works anywhere in the window) |
| `Esc` | Toggle collapse / expand the memo |
| Titlebar double-click | Toggle collapse / expand |
| Tray double-click | Create a new memo |

---

## 📝 Design notes

- **Soft delete only** — the delete button never hard-deletes. Permanent
  deletion happens only in the Trash UI.
- **Markdown is trusted local content** (the user's own notes), so DOMPurify
  is not applied. Add sanitization before notes are ever shared.
- **CSP `null`** — a local single-user app where per-memo dynamic colors use
  inline styles. `marked` is inlined into the bundle, so there are no remote
  scripts at runtime.
- **Aero Snap disabled** — memo windows are non-resizable, which excludes them
  from Windows edge-snap; a custom magnetic edge snap is implemented instead.

For design rationale and conventions, see [`AGENTS.md`](./AGENTS.md).

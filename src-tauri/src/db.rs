use rand::seq::SliceRandom;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Wraps a single SQLite connection guarded by a mutex. One DB file for the app.
pub struct Db(pub Mutex<Connection>);

/// Full memo row. Returned to the frontend (serde) and used for startup restore.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memo {
    pub id: i64,
    pub title: String,
    pub content: String,
    pub color: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub collapsed: bool,
    pub always_on_top: bool,
    pub edit_mode: bool,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub font: Option<String>,
}

/// Payload sent from the frontend on save. Position (x,y) is filled in by Rust
/// from the actual window position at save time; width/height are the EXPANDED
/// geometry (the frontend tracks expanded size while collapsed).
#[derive(Debug, Deserialize)]
pub struct SaveMemo {
    pub id: i64,
    pub title: String,
    pub content: String,
    pub color: String,
    pub width: f64,
    pub height: f64,
    pub collapsed: bool,
    pub always_on_top: bool,
    pub edit_mode: bool,
    pub font: Option<String>,
}

/// App-wide settings. Stored as a single row (id=1) in the `settings` table.
/// Defaults mirror the previous hardcoded values: window 300x320, no font
/// override, 13px font size, default DB location, autostart off.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub default_width: f64,
    pub default_height: f64,
    pub default_font: Option<String>,
    pub default_font_size: f64,
    /// Configured DB override path (absolute). `None` means "use the default
    /// location in the app data dir". NOT stored in the database — this field
    /// is IPC-only; it is filled from / written to the Windows registry by the
    /// commands layer (`read_registry_db_path` / `write_registry_db_path`).
    /// The DB can't store its own location (chicken-and-egg), so the registry
    /// is the bootstrap pointer startup reads.
    pub db_path: Option<String>,
    pub autostart: bool,
}

/// Bright post-it palette (Material light shades). All readable with black text.
pub const PALETTE: &[&str] = &[
    "#FFF9C4", // yellow
    "#F8BBD0", // pink
    "#B3E5FC", // blue
    "#C5E1A5", // green
    "#FFCC80", // orange
    "#D1C4E9", // purple
    "#B2EBF2", // cyan
];

pub fn random_color() -> String {
    let mut rng = rand::thread_rng();
    PALETTE
        .choose(&mut rng)
        .expect("palette is non-empty")
        .to_string()
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS memos (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    title         TEXT    NOT NULL DEFAULT 'Memo',
    content       TEXT    NOT NULL DEFAULT '',
    color         TEXT    NOT NULL DEFAULT '#FFF9C4',
    x             REAL,
    y             REAL,
    width         REAL,
    height        REAL,
    collapsed     INTEGER NOT NULL DEFAULT 0,
    always_on_top INTEGER NOT NULL DEFAULT 0,
    edit_mode     INTEGER NOT NULL DEFAULT 1,
    created_at    TEXT    NOT NULL,
    updated_at    TEXT    NOT NULL,
    deleted_at    TEXT,
    font          TEXT
);

CREATE TABLE IF NOT EXISTS settings (
    id                INTEGER PRIMARY KEY CHECK (id = 1),
    default_width     REAL    NOT NULL DEFAULT 300,
    default_height    REAL    NOT NULL DEFAULT 320,
    default_font      TEXT,
    default_font_size REAL    NOT NULL DEFAULT 13,
    autostart         INTEGER NOT NULL DEFAULT 0
);
";

const SELECT_COLS: &str = "id, title, content, color, x, y, width, height, \
collapsed, always_on_top, edit_mode, created_at, updated_at, deleted_at, font";

pub fn open(path: &std::path::Path) -> rusqlite::Result<Db> {
    let conn = Connection::open(path)?;
    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    Ok(Db(Mutex::new(conn)))
}

// ---------------------------------------------------------------------------
// DB file location resolution + bootstrap pointer
// ---------------------------------------------------------------------------

/// Default DB location: `<app_data_dir>/memo.db`.
pub fn default_db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("memo.db")
}

/// Resolve the DB file to actually open: the configured override if set,
/// otherwise the default in the app data dir.
pub fn resolve_db_path(data_dir: &Path, configured: Option<&str>) -> PathBuf {
    match configured.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => default_db_path(data_dir),
    }
}

// Registry location: `HKCU\SOFTWARE\com.memo.app` value `db_path`.
const REG_SUBKEY: &str = "SOFTWARE\\com.memo.app";
const REG_VALUE_DB_PATH: &str = "db_path";

/// Read the configured DB override path from the Windows registry. `None` if
/// the value is absent or empty (meaning "use the default app-data-dir location).
pub fn read_registry_db_path() -> Option<String> {
    use winreg::enums::*;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey(REG_SUBKEY).ok()?;
    key.get_value::<String, _>(REG_VALUE_DB_PATH)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Write (or clear) the configured DB override path in the Windows registry.
/// `None` deletes the value, reverting to the default app-data-dir location.
pub fn write_registry_db_path(path: Option<&str>) -> std::io::Result<()> {
    use winreg::enums::*;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu.create_subkey(REG_SUBKEY)?;
    match path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => key.set_value(REG_VALUE_DB_PATH, &p),
        None => {
            let _ = key.delete_value(REG_VALUE_DB_PATH);
            Ok(())
        }
    }
}

/// Legacy: read the old `config.json` bootstrap pointer. Used only for the
/// one-time migration to the registry on startup. Returns `None` if the file
/// is absent, unparseable, or empty.
pub fn read_config_db_path(data_dir: &Path) -> Option<String> {
    let txt = std::fs::read_to_string(data_dir.join("config.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
    v.get("db_path")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

// Idempotent schema evolution for DBs created before newer columns existed.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let has_font: i64 = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('memos') WHERE name='font'")?
        .query_row([], |r| r.get(0))?;
    if has_font == 0 {
        conn.execute("ALTER TABLE memos ADD COLUMN font TEXT", [])?;
    }
    Ok(())
}

fn row_to_memo(r: &rusqlite::Row<'_>) -> rusqlite::Result<Memo> {
    Ok(Memo {
        id: r.get(0)?,
        title: r.get(1)?,
        content: r.get(2)?,
        color: r.get(3)?,
        x: r.get(4)?,
        y: r.get(5)?,
        width: r.get(6)?,
        height: r.get(7)?,
        collapsed: r.get::<_, i64>(8)? != 0,
        always_on_top: r.get::<_, i64>(9)? != 0,
        edit_mode: r.get::<_, i64>(10)? != 0,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        deleted_at: r.get(13)?,
        font: r.get(14)?,
    })
}

fn fetch_memo(conn: &Connection, id: i64) -> rusqlite::Result<Option<Memo>> {
    let sql = format!("SELECT {SELECT_COLS} FROM memos WHERE id = ?1");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![id])?;
    match rows.next()? {
        Some(r) => Ok(Some(row_to_memo(r)?)),
        None => Ok(None),
    }
}

fn now() -> String {
    chrono::Local::now().to_rfc3339()
}

impl Db {
    pub fn create(&self) -> rusqlite::Result<Memo> {
        let conn = self.0.lock().unwrap();
        let ts = now();
        let color = random_color();
        // New memos adopt the configured default window size. Falls back to NULL
        // (open_memo_window then uses its built-in 300x320 floor) if no row yet.
        // New memos start PINNED (always_on_top=1) so they surface above other
        // windows. The schema default stays 0; setting it here (not in the
        // column default) means restore/trash-restore, which read the saved
        // value, keep honoring each memo's own pin state.
        let (dw, dh): (Option<f64>, Option<f64>) = conn
            .query_row(
                "SELECT default_width, default_height FROM settings WHERE id=1",
                [],
                |r| Ok((Some(r.get::<_, f64>(0)?), Some(r.get::<_, f64>(1)?))),
            )
            .unwrap_or((None, None));
        conn.execute(
            "INSERT INTO memos (title, color, width, height, always_on_top, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
            params!["Memo", color, dw, dh, ts],
        )?;
        let id = conn.last_insert_rowid();
        fetch_memo(&conn, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
    }

    pub fn get(&self, id: i64) -> rusqlite::Result<Option<Memo>> {
        let conn = self.0.lock().unwrap();
        fetch_memo(&conn, id)
    }

    /// Persist a memo. x,y = logical window position (from Rust); width/height =
    /// expanded geometry (from frontend).
    pub fn save(&self, s: &SaveMemo, x: f64, y: f64) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute(
            "UPDATE memos SET \
title=?1, content=?2, color=?3, x=?4, y=?5, width=?6, height=?7, \
collapsed=?8, always_on_top=?9, edit_mode=?10, font=?11, updated_at=?12 \
WHERE id=?13",
            params![
                s.title,
                s.content,
                s.color,
                x,
                y,
                s.width,
                s.height,
                s.collapsed as i64,
                s.always_on_top as i64,
                s.edit_mode as i64,
                s.font,
                now(),
                s.id,
            ],
        )?;
        Ok(())
    }

    pub fn list_active(&self) -> rusqlite::Result<Vec<Memo>> {
        let conn = self.0.lock().unwrap();
        let sql = format!("SELECT {SELECT_COLS} FROM memos WHERE deleted_at IS NULL ORDER BY id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_memo)?;
        rows.collect()
    }

    pub fn soft_delete(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        let ts = now();
        conn.execute(
            "UPDATE memos SET deleted_at=?1, updated_at=?1 WHERE id=?2",
            params![ts, id],
        )?;
        Ok(())
    }

    pub fn list_trash(&self) -> rusqlite::Result<Vec<Memo>> {
        let conn = self.0.lock().unwrap();
        let sql = format!(
            "SELECT {SELECT_COLS} FROM memos WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_memo)?;
        rows.collect()
    }

    pub fn restore(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute(
            "UPDATE memos SET deleted_at=NULL, updated_at=?1 WHERE id=?2",
            params![now(), id],
        )?;
        Ok(())
    }

    pub fn purge(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute(
            "DELETE FROM memos WHERE id=?1 AND deleted_at IS NOT NULL",
            params![id],
        )?;
        Ok(())
    }

    /// Hard-delete a memo regardless of its `deleted_at` state. Used to bypass
    /// the trash for memos with no real content (title-only): there is nothing
    /// worth restoring, so they are removed outright instead of soft-deleted.
    /// Unlike `purge`, this does NOT require `deleted_at` to be set.
    pub fn hard_delete(&self, id: i64) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute("DELETE FROM memos WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn empty_trash(&self) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute("DELETE FROM memos WHERE deleted_at IS NOT NULL", [])?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Settings (single row, id=1)
    // -----------------------------------------------------------------------

    /// Ensure the default settings row exists. Safe to call every startup.
    pub fn ensure_settings_row(&self) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute("INSERT OR IGNORE INTO settings (id) VALUES (1)", [])?;
        Ok(())
    }

    pub fn get_settings(&self) -> rusqlite::Result<Settings> {
        let conn = self.0.lock().unwrap();
        conn.query_row(
            "SELECT default_width, default_height, default_font, \
default_font_size, autostart FROM settings WHERE id=1",
            [],
            |r| {
                Ok(Settings {
                    default_width: r.get(0)?,
                    default_height: r.get(1)?,
                    default_font: r.get(2)?,
                    default_font_size: r.get(3)?,
                    // Not stored in the DB — filled from the registry by the caller.
                    db_path: None,
                    autostart: r.get::<_, i64>(4)? != 0,
                })
            },
        )
    }

    pub fn save_settings(&self, s: &Settings) -> rusqlite::Result<()> {
        let conn = self.0.lock().unwrap();
        conn.execute(
            "UPDATE settings SET default_width=?1, default_height=?2, default_font=?3, \
default_font_size=?4, autostart=?5 WHERE id=?6",
            params![
                s.default_width,
                s.default_height,
                s.default_font,
                s.default_font_size,
                s.autostart as i64,
                1,
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_db(name: &str) -> Db {
        let dir = std::env::temp_dir().join(format!("memo-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        let db = open(&path).expect("open");
        db.ensure_settings_row().expect("ensure row");
        db
    }

    #[test]
    fn settings_roundtrip() {
        let db = fresh_db("roundtrip.db");

        let s = db.get_settings().expect("get default");
        assert_eq!(s.default_width, 300.0);
        assert_eq!(s.default_height, 320.0);
        assert!(s.default_font.is_none());
        assert_eq!(s.default_font_size, 13.0);
        assert!(s.db_path.is_none());
        assert!(!s.autostart);

        let mut next = s.clone();
        next.default_width = 420.0;
        next.default_height = 360.0;
        next.default_font = Some("Arial".to_string());
        next.default_font_size = 16.0;
        db.save_settings(&next).expect("save");

        let again = db.get_settings().expect("get after save");
        assert_eq!(again.default_width, 420.0);
        assert_eq!(again.default_font.as_deref(), Some("Arial"));
        assert_eq!(again.default_font_size, 16.0);
        assert!(!again.autostart);
    }

    #[test]
    fn settings_idempotent_ensure_row() {
        let db = fresh_db("idempotent.db");
        db.ensure_settings_row().expect("ensure again");
        db.ensure_settings_row().expect("ensure third");
        let s = db.get_settings().expect("get");
        assert_eq!(s.default_width, 300.0);
    }
}

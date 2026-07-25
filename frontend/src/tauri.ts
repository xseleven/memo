// Minimal, typed access to the global Tauri API exposed by `app.withGlobalTauri`.
// No `@tauri-apps/api` npm package is used.

interface TauriEvent<T = unknown> {
  event: string;
  id: number;
  payload: T;
}

interface TauriWindow {
  label: string;
  listen: <T = unknown>(
    event: string,
    handler: (e: TauriEvent<T>) => void,
  ) => Promise<() => void>;
}

interface TauriCore {
  invoke: <T = unknown>(
    cmd: string,
    args?: Record<string, unknown>,
  ) => Promise<T>;
}

interface TauriGlobal {
  core: TauriCore;
  window: { getCurrentWindow: () => TauriWindow };
}

declare global {
  interface Window {
    __TAURI__: TauriGlobal;
  }
}

const tauri: TauriGlobal = window.__TAURI__;

export const invoke = tauri.core.invoke;

export function currentWindow(): TauriWindow {
  return tauri.window.getCurrentWindow();
}

// ---------------------------------------------------------------------------
// Shared data shapes (mirror src-tauri/src/db.rs)
// ---------------------------------------------------------------------------

export interface Memo {
  id: number;
  title: string;
  content: string;
  color: string;
  x: number | null;
  y: number | null;
  width: number | null;
  height: number | null;
  collapsed: boolean;
  always_on_top: boolean;
  edit_mode: boolean;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  font: string | null;
}

export interface SaveMemo {
  id: number;
  title: string;
  content: string;
  color: string;
  width: number;
  height: number;
  collapsed: boolean;
  always_on_top: boolean;
  edit_mode: boolean;
  font: string | null;
}

export interface Settings {
  default_width: number;
  default_height: number;
  default_font: string | null;
  default_font_size: number;
  db_path: string | null;
  autostart: boolean;
}

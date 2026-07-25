import { invoke, currentWindow, type Memo, type SaveMemo, type Settings } from "./tauri.ts";
import { renderMarkdown } from "./markdown.ts";

const MIN_COLLAPSED_W = 120;

// Minimum EXPANDED size (logical px): every titlebar control + >=5 chars of
// title, and >=1 line of content. The OS min-size floor blocks manual resize
// below this. COLLAPSED_MIN_* is the tiny floor allowed only while collapsed.
const MIN_EXPANDED_W = 260;
const MIN_EXPANDED_H = 90;
const COLLAPSED_MIN_W = 40;
const COLLAPSED_MIN_H = 30;

// 16 post-it friendly colors (Material 100/200 pastel shades); all remain
// readable with the default black text (#111). Used by the color picker.
const COLOR_PALETTE: readonly string[] = [
  "#FFF9C4", // Yellow 100
  "#FFF59D", // Yellow 200
  "#FFE0B2", // Orange 100
  "#FFCC80", // Orange 200
  "#FFCCBC", // Deep Orange 100 (peach)
  "#FFCDD2", // Red 100
  "#F8BBD0", // Pink 100
  "#E1BEE7", // Purple 200 (lavender)
  "#D1C4E9", // Deep Purple 100
  "#BBDEFB", // Blue 100 (sky)
  "#B3E5FC", // Light Blue 200
  "#B2EBF2", // Cyan 200
  "#A5D6A7", // Green 200 (mint)
  "#C5E1A5", // Light Green 200
  "#DCEDC8", // Light Green 100
  "#CFD8DC", // Blue Grey 100 (silver)
];

interface Elements {
  root: HTMLElement;
  titlebar: HTMLElement;
  memoIcon: HTMLButtonElement;
  colorBtn: HTMLButtonElement;
  fontBtn: HTMLButtonElement;
  title: HTMLElement;
  lock: HTMLButtonElement;
  pin: HTMLButtonElement;
  collapse: HTMLButtonElement;
  del: HTMLButtonElement;
  content: HTMLElement;
  editor: HTMLTextAreaElement;
  preview: HTMLElement;
  modeToggle: HTMLButtonElement;
  grip: HTMLElement;
}

interface State {
  memo: Memo;
  expanded: { w: number; h: number };
  mode: "edit" | "preview";
  hoveringTitle: boolean;
  renaming: boolean;
  renameInput: HTMLInputElement | null;
  saveTimer: number | undefined;
  // Session-only guard (not persisted): prevents content/title editing.
  locked: boolean;
}

interface MenuItem {
  label: string;
  action: () => void;
  fontFamily?: string;
}

let els: Elements;
let state: State;

export async function mountMemo(id: number): Promise<void> {
  const memo = await invoke<Memo | null>("memo_get", { id });
  if (!memo) {
    document.getElementById("app")!.textContent = `Memo ${id} not found.`;
    return;
  }
  build(memo);
}

function build(memo: Memo): void {
  const app = document.getElementById("app")!;
  app.innerHTML = "";

  const root = document.createElement("div");
  root.className = "memo";
  root.style.setProperty("--color", memo.color);
  root.innerHTML = `
    <div class="titlebar" data-el="titlebar">
      <button class="ic icon-btn" data-el="memoIcon" data-dd-trigger title="Menu">📝</button>
      <button class="ic color-btn" data-el="colorBtn" data-dd-trigger title="Color">🎨</button>
      <button class="ic font-btn" data-el="fontBtn" data-dd-trigger title="Font">Aa</button>
      <div class="title" data-el="title"></div>
      <div class="btns">
        <button class="btn lock" data-el="lock" title="Lock editing">🔓</button>
        <button class="btn pin" data-el="pin" title="Always on top">📌</button>
        <button class="btn collapse" data-el="collapse" title="Collapse / expand">⚊</button>
        <button class="btn delete" data-el="del" title="Close (move to trash)">✕</button>
      </div>
    </div>
    <div class="content" data-el="content">
      <textarea class="editor" data-el="editor" spellcheck="false" placeholder="Write markdown..."></textarea>
      <div class="preview hidden" data-el="preview"></div>
    </div>
    <button class="mode-toggle" data-el="modeToggle">👁 Preview</button>
    <div class="resize-grip" data-el="grip"></div>
  `;
  app.appendChild(root);

  els = {
    root,
    titlebar: q(root, "titlebar"),
    memoIcon: q(root, "memoIcon"),
    colorBtn: q(root, "colorBtn"),
    fontBtn: q(root, "fontBtn"),
    title: q(root, "title"),
    lock: q(root, "lock"),
    pin: q(root, "pin"),
    collapse: q(root, "collapse"),
    del: q(root, "del"),
    content: q(root, "content"),
    editor: q(root, "editor"),
    preview: q(root, "preview"),
    modeToggle: q(root, "modeToggle"),
    grip: q(root, "grip"),
  };

  state = {
    memo,
    // Clamp the restored size to the expanded minimum so an undersized saved
    // memo can never open below the icon/title/1-line floor.
    expanded: {
      w: Math.max(memo.width ?? 300, MIN_EXPANDED_W),
      h: Math.max(memo.height ?? 320, MIN_EXPANDED_H),
    },
    mode: memo.edit_mode ? "edit" : "preview",
    hoveringTitle: false,
    renaming: false,
    renameInput: null,
    saveTimer: undefined,
    locked: false,
  };

  els.title.textContent = memo.title;
  els.editor.value = memo.content;

  applyPinned();
  applyFont();
  applyMode();
  applyLock();

  wire();
  void applyDefaults();

  if (memo.collapsed) {
    // The window was created HIDDEN by Rust (see open_memo_window) so the
    // expanded size never flashes. Apply the collapsed size, then reveal the
    // window at its final collapsed size. `applyCollapsedSize` keeps
    // `state.expanded` at the saved DB value above.
    void (async () => {
      try {
        await applyCollapsedSize();
      } catch (e) {
        console.error("initial collapsed sizing failed", e);
      }
      await invoke("win_show");
    })();
  } else {
    void invoke("win_set_min_size", { width: MIN_EXPANDED_W, height: MIN_EXPANDED_H });
  }
}

function q<E extends HTMLElement>(root: HTMLElement, el: string): E {
  return root.querySelector(`[data-el="${el}"]`) as unknown as E;
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

function wire(): void {
  // Drag the window from the titlebar. Memo windows are non-resizable (to block
  // Windows Aero Snap), so they can't use the OS drag-and-snap either; instead
  // we move them manually via `win_snap_move`, which magnetically snaps each
  // edge to the screen's work area (taskbar excluded) when within ~16px. The
  // target is computed purely from the pointer's screen-space delta (start pos
  // + delta), never read back from the window, so the snap releases cleanly
  // once the pointer leaves the snap zone. As with the corner grip, moves are
  // coalesced to one IPC per animation frame. A threshold must be crossed
  // before dragging begins so clicks and the title double-click (toggle
  // collapse) still fire normally.
  const DRAG_THRESHOLD = 4;
  els.titlebar.addEventListener("mousedown", (e) => {
    if (e.button !== 0 || isOnButton(e.target) || state.renaming) return;
    const sx = e.screenX;
    const sy = e.screenY;
    let wx = 0;
    let wy = 0;
    let posReady = false;
    let started = false;
    let pending: { x: number; y: number } | null = null;
    let rafId = 0;

    void invoke<[number, number]>("win_outer_position")
      .then((p) => {
        wx = p[0];
        wy = p[1];
        posReady = true;
      })
      .catch((err) => console.error("win_outer_position failed", err));

    const onMove = (ev: MouseEvent): void => {
      if (!posReady) return;
      if (!started) {
        if (
          Math.abs(ev.screenX - sx) < DRAG_THRESHOLD &&
          Math.abs(ev.screenY - sy) < DRAG_THRESHOLD
        ) {
          return;
        }
        started = true;
      }
      pending = { x: wx + (ev.screenX - sx), y: wy + (ev.screenY - sy) };
      if (!rafId) {
        rafId = requestAnimationFrame(() => {
          rafId = 0;
          if (pending) void invoke("win_snap_move", pending);
        });
      }
    };
    const onUp = (): void => {
      document.removeEventListener("mousemove", onMove);
      document.removeEventListener("mouseup", onUp);
      if (rafId) cancelAnimationFrame(rafId);
    };
    document.addEventListener("mousemove", onMove);
    document.addEventListener("mouseup", onUp);
  });

  // Title interactions: hover + F2 rename, dblclick toggle collapse.
  els.title.addEventListener("mouseenter", () => (state.hoveringTitle = true));
  els.title.addEventListener("mouseleave", () => (state.hoveringTitle = false));
  els.titlebar.addEventListener("dblclick", (e) => {
    if (isOnButton(e.target) || state.renaming) return;
    void toggleCollapse();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "F2" && state.hoveringTitle && !state.renaming && !state.locked) {
      e.preventDefault();
      startRename();
    }
  });

  // Left-side icon menu + font picker.
  els.memoIcon.addEventListener("click", (e) => {
    e.stopPropagation();
    if (state.memo.collapsed) return;
    openDropdown(els.memoIcon, [
      { label: "New memo", action: newMemo },
      { label: state.locked ? "Unlock memo" : "Lock memo", action: toggleLock },
      { label: "Save to file…", action: exportFile },
      { label: "Load file…", action: importFile },
      { label: "Delete", action: doDelete },
    ]);
  });
  els.colorBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    if (state.memo.collapsed) return;
    openColorMenu();
  });
  els.fontBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    if (state.memo.collapsed) return;
    void openFontMenu();
  });

  // Right-side buttons.
  els.lock.addEventListener("click", () => {
    if (state.memo.collapsed) return;
    toggleLock();
  });
  els.pin.addEventListener("click", () => {
    state.memo.always_on_top = !state.memo.always_on_top;
    applyPinned();
    void invoke("win_set_always_on_top", { onTop: state.memo.always_on_top });
    scheduleSave();
  });
  els.collapse.addEventListener("click", () => void toggleCollapse());
  els.del.addEventListener("click", () => void doDelete());

  // Editor + mode toggle.
  els.editor.addEventListener("input", () => {
    if (state.locked) return;
    scheduleSave();
  });
  els.modeToggle.addEventListener("click", () => {
    state.mode = state.mode === "edit" ? "preview" : "edit";
    applyMode();
    scheduleSave();
  });

  // Corner grip: the window is non-resizable (to block Aero Snap), so it can't
  // use start_resize_dragging. Drive the resize manually with set_size, clamped
  // to the expanded floor and coalesced to one IPC per animation frame.
  els.grip.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.screenX;
    const startY = e.screenY;
    const startW = window.innerWidth;
    const startH = window.innerHeight;
    let pending: { width: number; height: number } | null = null;
    let rafId = 0;
    const onMove = (ev: MouseEvent) => {
      pending = {
        width: Math.max(startW + ev.screenX - startX, MIN_EXPANDED_W),
        height: Math.max(startH + ev.screenY - startY, MIN_EXPANDED_H),
      };
      if (!rafId) {
        rafId = requestAnimationFrame(() => {
          rafId = 0;
          if (pending) void invoke("win_set_size", pending);
        });
      }
    };
    const onUp = () => {
      document.removeEventListener("mousemove", onMove);
      document.removeEventListener("mouseup", onUp);
      if (rafId) cancelAnimationFrame(rafId);
      state.expanded = { w: window.innerWidth, h: window.innerHeight };
      scheduleSave();
    };
    document.addEventListener("mousemove", onMove);
    document.addEventListener("mouseup", onUp);
  });

  // Autosave on focus loss (explicit requirement), on quit, and close menus.
  window.addEventListener("blur", () => {
    closeMenu();
    void saveNow();
  });
  void currentWindow().listen("before-quit", () => void saveNow());
}

function isOnButton(target: EventTarget | null): boolean {
  return target instanceof Element && !!target.closest("button, input");
}

// ---------------------------------------------------------------------------
// Dropdown menu
// ---------------------------------------------------------------------------

let openMenuEl: HTMLDivElement | null = null;

function closeMenu(): void {
  if (openMenuEl) {
    openMenuEl.remove();
    openMenuEl = null;
    document.removeEventListener("mousedown", onMenuOutside, true);
  }
}

function onMenuOutside(e: MouseEvent): void {
  const t = e.target;
  if (
    openMenuEl &&
    t instanceof Element &&
    !openMenuEl.contains(t) &&
    !t.closest("[data-dd-trigger]")
  ) {
    closeMenu();
  }
}

function openDropdown(anchor: HTMLElement, items: MenuItem[]): void {
  closeMenu();
  const m = document.createElement("div");
  m.className = "dropdown";
  for (const it of items) {
    const b = document.createElement("button");
    b.className = "dd-item";
    b.textContent = it.label;
    if (it.fontFamily) b.style.fontFamily = it.fontFamily;
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      closeMenu();
      it.action();
    });
    m.appendChild(b);
  }
  document.body.appendChild(m);
  const r = anchor.getBoundingClientRect();
  m.style.left = Math.min(r.left, window.innerWidth - m.offsetWidth - 6) + "px";
  m.style.top = r.bottom - 1 + "px";
  openMenuEl = m;
  document.addEventListener("mousedown", onMenuOutside, true);
}

// Installed font families are fetched once (per window) from the Rust backend.
let cachedFonts: string[] | null = null;
async function getFonts(): Promise<string[]> {
  if (cachedFonts) return cachedFonts;
  try {
    cachedFonts = await invoke<string[]>("list_system_fonts");
  } catch {
    cachedFonts = [];
  }
  return cachedFonts ?? [];
}

// Font picker: a searchable dropdown of every installed font (each rendered in
// its own face), plus a "Default" entry that clears the override.
async function openFontMenu(): Promise<void> {
  closeMenu();
  const fonts = await getFonts();
  const m = document.createElement("div");
  m.className = "dropdown font-menu";

  const search = document.createElement("input");
  search.type = "search";
  search.className = "font-search";
  search.placeholder = "Search fonts…";
  search.autocomplete = "off";

  const list = document.createElement("div");
  list.className = "font-list";

  const all: { label: string; family: string }[] = [
    { label: "Default", family: "" },
    ...fonts.map((f) => ({ label: f, family: f })),
  ];
  const renderItems = (q: string): void => {
    list.innerHTML = "";
    const ql = q.trim().toLowerCase();
    for (const f of all) {
      if (ql && f.label.toLowerCase().indexOf(ql) < 0) continue;
      const b = document.createElement("button");
      b.className = "dd-item";
      b.textContent = f.label;
      if (f.family) b.style.fontFamily = `'${f.family}'`;
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        closeMenu();
        state.memo.font = f.family || null;
        applyFont();
        scheduleSave();
      });
      list.appendChild(b);
    }
  };
  search.addEventListener("input", () => renderItems(search.value));
  renderItems("");

  m.appendChild(search);
  m.appendChild(list);
  document.body.appendChild(m);
  const r = els.fontBtn.getBoundingClientRect();
  m.style.left = Math.min(r.left, window.innerWidth - m.offsetWidth - 6) + "px";
  m.style.top = r.bottom - 1 + "px";
  openMenuEl = m;
  document.addEventListener("mousedown", onMenuOutside, true);
  search.focus();
}

function openColorMenu(): void {
  closeMenu();
  const m = document.createElement("div");
  m.className = "dropdown color-menu";
  const grid = document.createElement("div");
  grid.className = "color-grid";
  for (const c of COLOR_PALETTE) {
    const sw = document.createElement("button");
    sw.className = "color-swatch";
    sw.style.background = c;
    sw.title = c;
    if (c.toLowerCase() === state.memo.color.toLowerCase()) sw.classList.add("active");
    sw.addEventListener("click", (e) => {
      e.stopPropagation();
      closeMenu();
      state.memo.color = c;
      els.root.style.setProperty("--color", c);
      scheduleSave();
    });
    grid.appendChild(sw);
  }
  m.appendChild(grid);
  document.body.appendChild(m);
  const r = els.colorBtn.getBoundingClientRect();
  m.style.left = Math.min(r.left, window.innerWidth - m.offsetWidth - 6) + "px";
  m.style.top = r.bottom - 1 + "px";
  openMenuEl = m;
  document.addEventListener("mousedown", onMenuOutside, true);
}

// ---------------------------------------------------------------------------
// Actions: new / lock / font / pin / mode
// ---------------------------------------------------------------------------

function newMemo(): void {
  void invoke("memo_create").catch((e) => alert("Failed to create memo: " + e));
}

function toggleLock(): void {
  state.locked = !state.locked;
  applyLock();
}

async function exportFile(): Promise<void> {
  try {
    await invoke<boolean>("memo_export_file", { id: state.memo.id });
  } catch (e) {
    alert("Failed to save file: " + e);
  }
}

async function importFile(): Promise<void> {
  let content: string | null;
  try {
    content = await invoke<string | null>("memo_import_file");
  } catch (e) {
    alert("Failed to load file: " + e);
    return;
  }
  if (content === null) return;
  if (state.locked) {
    alert("Unlock the memo before loading a file.");
    return;
  }
  els.editor.value = content;
  state.memo.content = content;
  if (state.mode === "preview") {
    els.preview.innerHTML = renderMarkdown(content);
  }
  scheduleSave();
}

function applyLock(): void {
  els.editor.readOnly = state.locked;
  els.lock.textContent = state.locked ? "🔒" : "🔓";
  els.lock.classList.toggle("active", state.locked);
  els.lock.title = state.locked ? "Unlock memo" : "Lock memo";
}

function applyPinned(): void {
  // Single unified glyph; on/off is conveyed by intensity (CSS dims when off).
  els.pin.textContent = "📌";
  els.pin.classList.toggle("active", state.memo.always_on_top);
}

function applyFont(): void {
  const fam = state.memo.font ? `'${state.memo.font}'` : "";
  els.editor.style.fontFamily = fam;
  els.preview.style.fontFamily = fam;
}

// Apply app-wide default font family + size as CSS vars on the memo root. The
// per-memo override (applyFont, inline) wins when set; otherwise these vars
// drive the editor/preview via the CSS fallback chain.
async function applyDefaults(): Promise<void> {
  try {
    const s = await invoke<Settings>("settings_get");
    if (s.default_font && s.default_font.trim() !== "") {
      els.root.style.setProperty("--memo-font-family", `'${s.default_font}'`);
    } else {
      els.root.style.removeProperty("--memo-font-family");
    }
    els.root.style.setProperty("--memo-font-size", `${s.default_font_size}px`);
  } catch (e) {
    console.error("settings load failed", e);
  }
}

function applyMode(): void {
  const editing = state.mode === "edit";
  els.editor.classList.toggle("hidden", !editing);
  els.preview.classList.toggle("hidden", editing);
  if (!editing) {
    els.preview.innerHTML = renderMarkdown(els.editor.value);
  }
  els.modeToggle.textContent = editing ? "👁 Preview" : "✎ Edit";
  state.memo.edit_mode = editing;
}

// ---------------------------------------------------------------------------
// Collapse / expand
// ---------------------------------------------------------------------------

async function toggleCollapse(): Promise<void> {
  if (state.memo.collapsed) {
    await expand();
  } else {
    await collapse();
  }
}

// Idempotent: applies the collapsed visuals + size WITHOUT touching
// `state.expanded` (which on initial load must stay at the saved DB value).
async function applyCollapsedSize(): Promise<void> {
  els.content.classList.add("hidden");
  els.grip.classList.add("hidden");
  els.modeToggle.classList.add("hidden");
  els.fontBtn.classList.add("hidden");
  els.colorBtn.classList.add("hidden");
  els.lock.classList.add("hidden");
  els.pin.classList.add("hidden");
  els.collapse.classList.add("hidden");
  els.del.classList.add("hidden");
  closeMenu();

  const tbH = els.titlebar.offsetHeight;
  const tbW = Math.max(measureTitlebarNaturalWidth(), MIN_COLLAPSED_W);

  await invoke("win_set_min_size", { width: COLLAPSED_MIN_W, height: COLLAPSED_MIN_H });
  await invoke("win_set_size", { width: tbW, height: tbH });
}

async function collapse(): Promise<void> {
  if (state.memo.collapsed) return;
  state.expanded = { w: window.innerWidth, h: window.innerHeight };
  state.memo.collapsed = true;
  await applyCollapsedSize();
  scheduleSave();
}

async function expand(): Promise<void> {
  if (!state.memo.collapsed) return;
  state.memo.collapsed = false;
  els.content.classList.remove("hidden");
  els.grip.classList.remove("hidden");
  els.modeToggle.classList.remove("hidden");
  els.fontBtn.classList.remove("hidden");
  els.colorBtn.classList.remove("hidden");
  els.lock.classList.remove("hidden");
  els.pin.classList.remove("hidden");
  els.collapse.classList.remove("hidden");
  els.del.classList.remove("hidden");

  await invoke("win_set_size_onscreen", {
    width: state.expanded.w,
    height: state.expanded.h,
  });
  // Re-apply the expanded floor so manual resize can't shrink below it.
  await invoke("win_set_min_size", { width: MIN_EXPANDED_W, height: MIN_EXPANDED_H });
  scheduleSave();
}

// Measure the titlebar's natural (shrink-to-fit) width by cloning it off-screen.
function measureTitlebarNaturalWidth(): number {
  const clone = els.titlebar.cloneNode(true) as HTMLElement;
  clone.style.position = "fixed";
  clone.style.left = "-9999px";
  clone.style.top = "0";
  clone.style.width = "max-content";
  clone.style.visibility = "hidden";
  document.body.appendChild(clone);
  const w = clone.offsetWidth;
  document.body.removeChild(clone);
  return w;
}

// ---------------------------------------------------------------------------
// Rename (F2)
// ---------------------------------------------------------------------------

function startRename(): void {
  if (state.renaming || state.locked) return;
  state.renaming = true;

  const input = document.createElement("input");
  input.className = "rename";
  input.value = state.memo.title;
  els.title.textContent = "";
  els.title.appendChild(input);
  state.renameInput = input;
  input.focus();
  input.select();

  const commit = () => {
    if (!state.renaming) return;
    state.renaming = false;
    state.renameInput = null;
    const v = input.value.trim() || "Memo";
    state.memo.title = v;
    els.title.textContent = v;
    scheduleSave();
  };
  const cancel = () => {
    state.renaming = false;
    state.renameInput = null;
    els.title.textContent = state.memo.title;
  };

  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      input.blur();
    } else if (e.key === "Escape") {
      e.preventDefault();
      cancel();
    }
    e.stopPropagation();
  });
  input.addEventListener("blur", commit);
}

// ---------------------------------------------------------------------------
// Delete (with confirmation) + save (debounced, on blur, on quit)
// ---------------------------------------------------------------------------

async function doDelete(): Promise<void> {
  let ok: boolean;
  try {
    ok = await invoke<boolean>("confirm_dialog", {
      title: "Delete memo",
      message: "Move to trash?",
    });
  } catch (e) {
    alert("Failed to open confirmation dialog: " + e);
    return;
  }
  if (!ok) return;
  try {
    await invoke("memo_soft_delete", { id: state.memo.id });
  } catch (e) {
    alert("Failed to delete: " + e);
  }
}

function scheduleSave(): void {
  if (state.saveTimer !== undefined) clearTimeout(state.saveTimer);
  state.saveTimer = window.setTimeout(() => void saveNow(), 500);
}

const DEFAULT_TITLE = "Memo";
const AUTO_TITLE_MAX = 50;

function maybeAutoTitle(): boolean {
  if (state.memo.title !== DEFAULT_TITLE) return false;
  const firstLine = state.memo.content.split("\n", 1)[0]?.trim() ?? "";
  if (!firstLine) return false;
  const title =
    firstLine.length > AUTO_TITLE_MAX
      ? firstLine.slice(0, AUTO_TITLE_MAX) + "…"
      : firstLine;
  state.memo.title = title;
  if (!state.renaming) {
    els.title.textContent = title;
  }
  return true;
}

async function saveNow(): Promise<void> {
  if (state.saveTimer !== undefined) {
    clearTimeout(state.saveTimer);
    state.saveTimer = undefined;
  }
  // If a rename is in progress, finalize it first so the new title is saved.
  if (state.renaming && state.renameInput) {
    state.renameInput.blur();
  }

  state.memo.content = els.editor.value;
  maybeAutoTitle();

  const payload: SaveMemo = {
    id: state.memo.id,
    title: state.memo.title,
    content: state.memo.content,
    color: state.memo.color,
    // Always the EXPANDED geometry; the collapsed state is recorded separately.
    width: state.expanded.w,
    height: state.expanded.h,
    collapsed: state.memo.collapsed,
    always_on_top: state.memo.always_on_top,
    edit_mode: state.mode === "edit",
    font: state.memo.font,
  };

  try {
    await invoke("memo_save", { payload });
  } catch (err) {
    console.error("memo_save failed", err);
  }
}

import { invoke, type Settings } from "./tauri.ts";

export async function mountSettings(): Promise<void> {
  const app = document.getElementById("app")!;
  app.innerHTML = "";

  const s = await invoke<Settings>("settings_get");
  const resolved = await invoke<string>("settings_resolved_db_path");

  const root = document.createElement("div");
  root.className = "settings";
  root.innerHTML = `
    <header><h1>⚙ Settings</h1></header>
    <div class="body">
      <div class="row">
        <label>Default window size</label>
        <div class="size">
          <input type="number" data-k="default_width" min="260" step="1" value="${s.default_width}" />
          <span>×</span>
          <input type="number" data-k="default_height" min="90" step="1" value="${s.default_height}" />
        </div>
      </div>
      <div class="row">
        <label>Default font</label>
        <button class="font-val" data-el="fontBtn">${s.default_font ? escapeHtml(s.default_font) : "Default"}</button>
      </div>
      <div class="row">
        <label>Default font size (px)</label>
        <input type="number" class="num" data-k="default_font_size" min="8" max="72" step="1" value="${s.default_font_size}" />
      </div>
      <div class="row">
        <label>Data file location</label>
        <div class="db-loc">
          <input type="text" data-el="dbPath" value="${escapeHtml(resolved)}" readonly />
          <button data-act="choose">Change…</button>
        </div>
      </div>
      <div class="row check">
        <label>Launch on Windows startup</label>
        <input type="checkbox" data-k="autostart" ${s.autostart ? "checked" : ""} />
      </div>
      <div class="actions">
        <button class="save" data-act="save">Save</button>
        <span class="status" data-el="status"></span>
      </div>
    </div>
  `;
  app.appendChild(root);

  let pendingFont: string | null = s.default_font;
  // The configured value (may be null = default). Updated only by the chooser.
  let pendingDbPath: string | null = s.db_path;

  const fontBtn = root.querySelector<HTMLButtonElement>("[data-el='fontBtn']")!;
  const status = root.querySelector<HTMLElement>("[data-el='status']")!;
  const dbPathInput = root.querySelector<HTMLInputElement>("[data-el='dbPath']")!;

  fontBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    void openFontMenu(fontBtn, (family) => {
      pendingFont = family;
      fontBtn.textContent = family ?? "Default";
    });
  });

  root.querySelector<HTMLButtonElement>("[data-act='choose']")!.addEventListener("click", async () => {
    try {
      const chosen = await invoke<string | null>("settings_choose_db_location");
      if (chosen) {
        pendingDbPath = chosen;
        dbPathInput.value = chosen;
      }
    } catch (err) {
      status.textContent = "Error: " + err;
    }
  });

  root.querySelector<HTMLButtonElement>("[data-act='save']")!.addEventListener("click", async () => {
    const payload: Settings = {
      default_width: numVal(root, "default_width", s.default_width),
      default_height: numVal(root, "default_height", s.default_height),
      default_font: pendingFont,
      default_font_size: numVal(root, "default_font_size", s.default_font_size),
      db_path: pendingDbPath,
      autostart: root.querySelector<HTMLInputElement>("[data-k='autostart']")!.checked,
    };
    status.textContent = "Saving…";
    try {
      const restartNeeded = await invoke<boolean>("settings_save", { payload });
      if (restartNeeded) {
        const ok = await invoke<boolean>("confirm_dialog", {
          title: "Restart",
          message: "The data file location has changed. The app must restart to apply it. Restart now?",
        });
        if (ok) {
          await invoke("app_restart");
          return;
        }
        status.textContent = "Saved (restart required)";
      } else {
        status.textContent = "Saved";
      }
    } catch (err) {
      status.textContent = "Error: " + err;
    }
  });
}

function numVal(root: HTMLElement, key: string, fallback: number): number {
  const el = root.querySelector<HTMLInputElement>(`[data-k='${key}']`)!;
  const n = Number(el.value);
  return Number.isFinite(n) ? n : fallback;
}

// ---------------------------------------------------------------------------
// Font picker (self-contained: this window doesn't share memo.ts's dropdown)
// ---------------------------------------------------------------------------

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
    !(t as Element).closest("[data-el='fontBtn']")
  ) {
    closeMenu();
  }
}

async function openFontMenu(
  anchor: HTMLElement,
  onPick: (family: string | null) => void,
): Promise<void> {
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

  const all: { label: string; family: string | null }[] = [
    { label: "Default", family: null },
    ...fonts.map((f) => ({ label: f, family: f })),
  ];

  const render = (q: string): void => {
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
        onPick(f.family);
      });
      list.appendChild(b);
    }
  };

  search.addEventListener("input", () => render(search.value));
  render("");

  m.appendChild(search);
  m.appendChild(list);
  document.body.appendChild(m);
  const r = anchor.getBoundingClientRect();
  m.style.left = Math.min(r.left, window.innerWidth - m.offsetWidth - 6) + "px";
  m.style.top = r.bottom - 1 + "px";
  openMenuEl = m;
  document.addEventListener("mousedown", onMenuOutside, true);
  search.focus();
}

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

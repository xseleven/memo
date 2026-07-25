import { currentWindow } from "./tauri.ts";
import { mountMemo } from "./memo.ts";
import { mountSettings } from "./settings.ts";
import { mountTrash } from "./trash.ts";

// Router: every window loads this same bundle. The window label decides the view.
//   `memo-{id}` -> memo view (parse the id, load that memo)
//   `trash`     -> trash view
//   `settings`  -> settings view
function start(): void {
  const label = currentWindow().label;
  if (label === "trash") {
    void mountTrash();
  } else if (label === "settings") {
    void mountSettings();
  } else if (label.startsWith("memo-")) {
    const id = Number(label.slice("memo-".length));
    if (Number.isNaN(id)) {
      document.getElementById("app")!.textContent = `Bad memo label: ${label}`;
      return;
    }
    void mountMemo(id);
  } else {
    document.getElementById("app")!.textContent = `Unknown window: ${label}`;
  }
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", start);
} else {
  start();
}

import { invoke, currentWindow, type Memo } from "./tauri.ts";

export async function mountTrash(): Promise<void> {
  const app = document.getElementById("app")!;
  app.innerHTML = "";

  const root = document.createElement("div");
  root.className = "trash";
  root.innerHTML = `
    <header>
      <h1>🗑 Trash</h1>
      <button class="empty-btn" data-act="empty">Empty trash</button>
    </header>
    <div class="list" data-el="list"></div>
  `;
  app.appendChild(root);

  const list = root.querySelector<HTMLElement>("[data-el='list']")!;
  const emptyBtn = root.querySelector<HTMLButtonElement>("[data-act='empty']")!;

  emptyBtn.addEventListener("click", async () => {
    const ok = await invoke<boolean>("confirm_dialog", {
      title: "Empty trash",
      message: "Permanently delete every memo in the trash? This cannot be undone.",
    });
    if (!ok) return;
    await invoke("trash_empty");
    await refresh();
  });

  list.addEventListener("click", async (e) => {
    const t = e.target;
    if (!(t instanceof Element)) return;
    const row = t.closest<HTMLElement>("[data-id]");
    if (!row) return;
    const id = Number(row.dataset.id);
    const act = (t.closest<HTMLElement>("[data-act]"))?.dataset.act;
    if (act === "restore") {
      await invoke("trash_restore", { id });
      await refresh();
    } else if (act === "purge") {
      const ok = await invoke<boolean>("confirm_dialog", {
        title: "Delete memo forever",
        message: "Permanently delete this memo? This cannot be undone.",
      });
      if (!ok) return;
      await invoke("trash_purge", { id });
      await refresh();
    }
  });

  async function refresh(): Promise<void> {
    const items = await invoke<Memo[]>("trash_list");
    if (items.length === 0) {
      list.innerHTML = `<div class="empty-state">Trash is empty.</div>`;
      return;
    }
    list.innerHTML = items
      .map(
        (m) => `
        <div class="row" data-id="${m.id}">
          <div class="info">
            <div class="t">${escapeHtml(m.title)}</div>
            <div class="s">${escapeHtml(snippet(m.content))}</div>
            <div class="d">${escapeHtml(formatDate(m.deleted_at))}</div>
          </div>
          <button class="restore" data-act="restore">Restore</button>
          <button class="purge" data-act="purge">Delete forever</button>
        </div>`,
      )
      .join("");
  }

  await currentWindow().listen("trash-changed", () => void refresh());

  await refresh();
}

function snippet(content: string): string {
  const text = content.replace(/\s+/g, " ").trim();
  return text.length > 80 ? text.slice(0, 80) + "…" : text || "(empty)";
}

function formatDate(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (isNaN(d.getTime())) return "";
  return d.toLocaleString();
}

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

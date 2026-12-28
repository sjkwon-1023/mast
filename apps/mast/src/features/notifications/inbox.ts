import type { StateSnapshot, TabId } from "../../shared/types";
import { abbreviatePath } from "../workspace/sidebar-model";
import { isWaitingTab } from "./needs-input";
import "./inbox.css";

interface Entry {
  id: TabId;
  workspace: string;
  title: string;
  path: string;
  message: string;
  since?: number;
}

function entries(snapshot: StateSnapshot, since: ReadonlyMap<TabId, number>): Entry[] {
  const waiting: Entry[] = [];
  for (const ws of snapshot.state.workspaces) {
    for (const pane of Object.values(ws.panes)) {
      for (const tab of pane.tabs) {
        if (!isWaitingTab(tab)) continue;
        waiting.push({
          id: tab.id,
          workspace: ws.name,
          title: tab.title,
          path: tab.kind.cwd ?? ws.rootPath ?? "",
          message: tab.lastAgentMessage?.trim() || "Waiting for your input",
          since: since.get(tab.id),
        });
      }
    }
  }
  // 첫 스냅샷부터 대기하던 탭은 시작 시각을 알 수 없다. 이후에 발생한 요청보다 앞에 둔다.
  return waiting.sort((a, b) => (a.since ?? 0) - (b.since ?? 0));
}

function age(since: number | undefined): string {
  if (since === undefined) return "";
  const minutes = Math.floor((Date.now() - since) / 60000);
  if (minutes < 1) return "Just now";
  return minutes < 60 ? `${minutes}m ago` : `${Math.floor(minutes / 60)}h ago`;
}

function setText(el: Element, value: string): void {
  if (el.textContent !== value) el.textContent = value;
}

export class Inbox {
  private readonly dialog = document.createElement("dialog");
  private readonly list: HTMLElement;
  private readonly count: HTMLElement;
  private readonly timer: ReturnType<typeof setInterval>;
  private readonly rows = new Map<TabId, HTMLElement>();
  private selected: TabId | undefined;

  constructor(
    snapshot: StateSnapshot,
    private readonly since: ReadonlyMap<TabId, number>,
    private readonly onClose: (tab?: TabId) => void,
  ) {
    const dialog = this.dialog;
    dialog.className = "agent-inbox";
    dialog.setAttribute("aria-labelledby", "inbox-heading");
    dialog.innerHTML = `<section>
      <header><h2 id="inbox-heading">Input needed</h2><span class="waiting-count"></span>
        <span>All workspaces</span><button type="button" aria-label="Close">×</button></header>
      <div role="listbox" aria-labelledby="inbox-heading" tabindex="0" data-keep-focus autofocus></div>
      <p role="status">No tabs need input</p>
      <footer><kbd>↑</kbd><kbd>↓</kbd> Select <kbd>Esc</kbd> Close <kbd>Enter</kbd> Go to tab</footer>
    </section>`;
    this.list = dialog.querySelector<HTMLElement>("[role=listbox]")!;
    this.count = dialog.querySelector<HTMLElement>(".waiting-count")!;
    dialog.querySelector("button")!.addEventListener("click", () => this.close());
    dialog.addEventListener("click", (event) => { if (event.target === dialog) this.close(); });
    dialog.addEventListener("cancel", (event) => { event.preventDefault(); this.close(); });
    dialog.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        this.close();
      } else if (event.key === "Enter" && event.target === this.list) {
        event.preventDefault();
        if (!event.repeat && this.selected !== undefined) this.close(this.selected);
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        if (this.selected === undefined) return;
        const ids = [...this.rows.keys()];
        const delta = event.key === "ArrowDown" ? 1 : -1;
        this.list.focus();
        this.select(ids[(ids.indexOf(this.selected) + delta + ids.length) % ids.length]);
      }
    });
    this.update(snapshot);
    document.body.append(dialog);
    dialog.showModal();
    this.list.focus();
    this.timer = setInterval(() => {
      for (const [id, row] of this.rows) setText(row.querySelector("time")!, age(since.get(id)));
    }, 60000);
  }

  update(snapshot: StateSnapshot): void {
    const waiting = entries(snapshot, this.since);
    setText(this.count, String(waiting.length));
    const old = new Map(this.rows);
    this.rows.clear();
    for (const [index, entry] of waiting.entries()) {
      const { id, title, workspace, message, path, since } = entry;
      let row = old.get(id);
      if (!row) {
        row = document.createElement("div");
        row.id = `waiting-${id}`;
        row.setAttribute("role", "option");
        row.innerHTML = `<div><strong></strong><span></span><code></code><time></time></div><p></p>`;
        row.addEventListener("click", () => { if (this.rows.has(id)) this.close(id); });
      }
      old.delete(id);
      setText(row.querySelector("strong")!, workspace);
      setText(row.querySelector("span")!, `${title} #${id}`);
      const code = row.querySelector("code")!;
      setText(code, abbreviatePath(path) ?? "");
      if (code.title !== path) code.title = path;
      setText(row.querySelector("time")!, age(since));
      setText(row.querySelector("p")!, message);
      const at = this.list.children.item(index);
      if (at !== row) this.list.insertBefore(row, at);
      this.rows.set(id, row);
    }
    for (const row of old.values()) row.remove();
    if (this.selected === undefined || !this.rows.has(this.selected)) this.select(waiting[0]?.id);
  }

  private select(id: TabId | undefined): void {
    if (this.selected !== undefined) this.rows.get(this.selected)?.setAttribute("aria-selected", "false");
    this.selected = id;
    if (id === undefined) {
      this.list.removeAttribute("aria-activedescendant");
      return;
    }
    const row = this.rows.get(id)!;
    row.setAttribute("aria-selected", "true");
    this.list.setAttribute("aria-activedescendant", row.id);
    if (this.dialog.open) row.scrollIntoView({ block: "nearest" });
  }

  close(tab?: TabId): void {
    if (!this.dialog.open) return;
    clearInterval(this.timer);
    this.dialog.close();
    this.dialog.remove();
    this.onClose(tab);
  }
}

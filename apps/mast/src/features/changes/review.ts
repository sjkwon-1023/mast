import { copyText } from "../wsl/clipboard";

export type DiffSide = "before" | "after";

export interface ReviewFile {
  root: string;
  scope: string;
  path: string;
  originalPath: string | null;
  untracked: boolean;
}

export interface ReviewNote extends ReviewFile {
  side: DiffSide;
  line: number;
  code: string;
  text: string;
  draft?: string;
}

function location(note: ReviewNote): string {
  const path = note.side === "before" ? note.originalPath ?? note.path : note.path;
  return `${path}:${note.line} · ${note.side}`;
}

export function reviewMarkdown(notes: readonly ReviewNote[]): string {
  return notes.filter((note) => note.text).map((note) => {
    const file = location(note).replaceAll("\n", "\\n");
    const code = note.code ? `\n>     ${note.code}\n` : "";
    return `### ${file}\n${note.root} · ${note.scope}\n${code}\n${note.text}`;
  }).join("\n\n");
}

function button(label: string, click: () => void): HTMLButtonElement {
  const el = document.createElement("button");
  el.type = "button";
  el.textContent = label;
  el.addEventListener("click", click);
  return el;
}

export class Review {
  readonly button = button("Review", () => this.summary());
  redraw?: (focus?: ReviewNote) => void;
  private dialog?: HTMLDialogElement;
  private changedInSummary = false;

  constructor(private readonly root: HTMLElement, private readonly notes: ReviewNote[]) {
    this.button.className = "changes-review";
    this.button.title = "Review local comments and copy as Markdown";
    this.update();
  }

  forFile(file: ReviewFile): ReviewNote[] {
    return this.notes.filter((note) =>
      note.root === file.root && note.scope === file.scope && note.path === file.path &&
      note.originalPath === file.originalPath && note.untracked === file.untracked);
  }

  start(file: ReviewFile, side: DiffSide, line: number, code: string): void {
    let note = this.forFile(file).find((item) => item.side === side && item.line === line && item.code === code);
    if (!note) {
      if (this.notes.length >= 100) {
        this.summary();
        return;
      }
      // 짧은 부분 문자열이 탭을 떠난 뒤에도 원래 패치 전체를 붙잡지 않게 한다.
      note = { ...file, side, line, code: structuredClone(code), text: "" };
      this.notes.push(note);
    }
    this.edit(note);
  }

  private edit(note: ReviewNote): void {
    note.draft ??= note.text;
    this.update(note);
  }

  private remove(note: ReviewNote): void {
    const index = this.notes.indexOf(note);
    if (index !== -1) this.notes.splice(index, 1);
    this.update();
  }

  private update(focus?: ReviewNote): void {
    this.button.textContent = this.notes.length ? `Review (${this.notes.length})` : "Review";
    if (this.dialog?.open) {
      this.changedInSummary = true;
      this.drawSummary(this.dialog, focus);
    } else this.redraw?.(focus);
  }

  card(note: ReviewNote, summary = false): HTMLElement {
    const card = document.createElement("article");
    card.className = "review-card";
    const header = document.createElement("header");
    const label = document.createElement("strong");
    label.textContent = location(note);
    header.append(label);
    card.append(header);
    if (summary) {
      const source = document.createElement("small");
      source.textContent = `${note.root} · ${note.scope}`;
      const code = document.createElement("code");
      code.textContent = note.code;
      card.append(source, code);
    }
    if (note.draft === undefined) {
      header.append(button("Edit", () => this.edit(note)), button("Delete", () => this.remove(note)));
      const text = document.createElement("p");
      text.textContent = note.text;
      card.append(text);
      return card;
    }

    const input = document.createElement("textarea");
    input.rows = 3;
    input.maxLength = 4000;
    input.placeholder = "Leave a comment";
    input.setAttribute("aria-label", `Comment on ${location(note)}`);
    input.value = note.draft;
    const cancel = button("Cancel", () => {
      delete note.draft;
      if (!note.text) this.remove(note);
      else this.update();
    });
    const save = button(note.text ? "Save" : "Add comment", () => {
      if (!input.value.trim()) return;
      note.text = input.value.trim();
      delete note.draft;
      this.update();
    });
    save.className = "review-save";
    save.disabled = !input.value.trim();
    input.addEventListener("input", () => {
      if (summary) this.changedInSummary = true;
      note.draft = input.value;
      save.disabled = !input.value.trim();
    });
    input.addEventListener("keydown", (event) => {
      if (event.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        cancel.click();
      } else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        save.click();
      }
    });
    const footer = document.createElement("footer");
    const hint = document.createElement("small");
    hint.textContent = "Local to this tab";
    footer.append(hint, cancel, save);
    card.append(input, footer);
    return card;
  }

  private summary(): void {
    const dialog = document.createElement("dialog");
    dialog.className = "changes-picker review-summary";
    dialog.dataset.blockNavigation = "";
    dialog.setAttribute("aria-label", "Local review");
    dialog.addEventListener("close", () => {
      dialog.remove();
      this.dialog = undefined;
      if (this.changedInSummary) this.redraw?.();
      this.changedInSummary = false;
    });
    this.dialog = dialog;
    this.drawSummary(dialog);
    this.root.append(dialog);
    dialog.showModal();
  }

  private drawSummary(dialog: HTMLDialogElement, focus?: ReviewNote): void {
    const scroll = dialog.scrollTop;
    const heading = document.createElement("h2");
    heading.textContent = "Local review";
    const detail = document.createElement("p");
    detail.textContent = !this.notes.length
      ? "Use + beside a code line to add a comment. Comments stay in this tab until it closes."
      : "All files and comparisons in this tab. Copy includes saved comments only. Closing the tab removes them.";
    dialog.replaceChildren(heading, detail);
    let editor: HTMLElement | undefined;
    for (const note of this.notes) {
      const card = this.card(note, true);
      dialog.append(card);
      if (note === focus) editor = card;
    }
    const status = document.createElement("div");
    status.setAttribute("role", "status");
    if (this.notes.length >= 100) status.textContent = "Limit reached. Delete a comment to add another.";
    const copy = button("Copy review", async () => {
      const markdown = reviewMarkdown(this.notes);
      if (await copyText(markdown)) {
        status.textContent = "Review copied as Markdown";
      } else {
        const fallback = document.createElement("textarea");
        fallback.readOnly = true;
        fallback.value = markdown;
        status.textContent = "Could not access the clipboard. Copy the selected text manually.";
        status.append(fallback);
        fallback.select();
      }
    });
    copy.className = "review-copy";
    copy.disabled = !this.notes.some((note) => note.text);
    const footer = document.createElement("footer");
    footer.append(button("Close", () => dialog.close()), copy);
    dialog.append(status, footer);
    dialog.scrollTop = scroll;
    editor?.querySelector("textarea")?.focus();
  }
}

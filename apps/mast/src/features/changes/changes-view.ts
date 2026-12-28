// Changes 탭의 읽기 전용 뷰. 상태 목록은 한 번 읽고, 사용자가 고른 항목의
// 통합 diff만 별도로 읽는다. 탭을 떠날 때는 조회 대상과 리뷰만 남긴다.

import { gitDiff, gitStatus } from "../../infrastructure/backend";
import type { GitChange, GitDiffScope, GitStatus } from "../../infrastructure/backend";
import type { TabId } from "../../shared/types";
import type { ViewerKind, ViewerView } from "../viewers/viewer-view";
import { renderDiff } from "./diff-presentation-view";
import { openCompareDialog, shortRef, type ReviewTarget } from "./compare-dialog";
import { Review } from "./review";
import type { ChangesSession } from "./sessions";
import "./changes.css";

export { ChangesSessions } from "./sessions";
export type ChangesScope = GitDiffScope;

export const CHANGES_SCOPES: readonly ChangesScope[] = ["working", "staged", "all"];

export function changeMatchesScope(change: GitChange, scope: ChangesScope): boolean {
  switch (scope) {
    case "working":
      return change.untracked || change.worktreeStatus !== ".";
    case "staged":
      return !change.untracked && change.indexStatus !== ".";
    case "all":
      return true;
  }
}

export function filterGitChanges(
  entries: readonly GitChange[],
  scope: ChangesScope,
): GitChange[] {
  return entries.filter((entry) => changeMatchesScope(entry, scope));
}

/** 같은 경로에 tracked·untracked 레코드가 함께 올 수 있어 path만으로는 부족하다. */
export function gitChangeKey(change: GitChange): string {
  return JSON.stringify([change.path, change.untracked]);
}

export function gitDiffSource(change: GitChange, scope: ChangesScope): string | null {
  const status = scope === "working" ? change.worktreeStatus : change.indexStatus;
  return scope === "all" || status === "R" || status === "C" ? change.originalPath : null;
}

export function gitChangeLabel(change: GitChange): string {
  if (change.originalPath !== null && change.originalPath !== change.path) {
    return `${change.originalPath} → ${change.path}`;
  }
  return change.path;
}

export class ChangesView implements ViewerView {
  readonly root: HTMLDivElement;
  private readonly review: Review;
  private readonly rootPathEl: HTMLSpanElement;
  private readonly branchEl = document.createElement("span");
  private readonly compareButton = document.createElement("button");
  private readonly filters = document.createElement("div");
  private readonly localButton = document.createElement("button");
  private readonly totals = document.createElement("span");
  private readonly statusNoticeEl: HTMLDivElement;
  private readonly listCountEl: HTMLSpanElement;
  private readonly listEl: HTMLDivElement;
  private readonly diffNoticeEl: HTMLDivElement;
  private readonly diffEmptyEl: HTMLDivElement;
  private readonly diffEl: HTMLDivElement;
  private readonly diffHeaderEl: HTMLDivElement;
  private readonly filterButtons = new Map<ChangesScope, HTMLButtonElement>();
  private readonly refreshButton: HTMLButtonElement;

  private path: string;
  private scope: ChangesScope = "all";
  private status: GitStatus | null = null;
  private statusError: string | null = null;
  private statusLoading = false;
  private selectedKey: string | null = null;
  private selectedChange: GitChange | null = null;
  private statusRequest = 0;
  private diffRequest = 0;
  private disposed = false;

  constructor(
    parent: HTMLElement,
    private readonly tab: TabId,
    private readonly distro: string | null,
    kind: ViewerKind,
    private readonly session: ChangesSession = {},
    private readonly workspaceRoot: string | null = null,
  ) {
    this.path = kind.type === "changesViewer" ? kind.path : "";
    this.scope = session.scope ?? "all";
    this.selectedKey = session.file ?? null;

    this.root = document.createElement("div");
    this.root.className = "changes-view";
    this.review = new Review(this.root, session.notes ??= []);

    const toolbar = document.createElement("div");
    toolbar.className = "changes-toolbar";

    const title = document.createElement("span");
    title.className = "changes-title";
    title.textContent = "Changes";

    this.rootPathEl = document.createElement("span");
    this.rootPathEl.className = "changes-root";
    this.rootPathEl.textContent = this.path;
    this.rootPathEl.title = this.path;

    this.branchEl.className = "changes-branch";
    this.compareButton.className = "changes-compare";
    this.compareButton.type = "button";
    this.compareButton.textContent = "Compare…";
    this.compareButton.title = "Choose a worktree, branch or tag";
    this.compareButton.addEventListener("click", () => {
      openCompareDialog(this.root, this.distro, this.target, this.path, this.workspaceRoot,
        (target) => this.setTarget(target));
    });
    this.localButton.type = "button";
    this.localButton.className = "changes-local";
    this.localButton.textContent = "Uncommitted";
    this.localButton.addEventListener("click", () => this.setTarget({ path: this.target.path, base: null }));
    this.totals.className = "changes-totals";
    const filters = this.filters;
    filters.className = "changes-filters";
    filters.setAttribute("role", "group");
    filters.setAttribute("aria-label", "Change scope");
    for (const scope of CHANGES_SCOPES) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "changes-filter";
      button.dataset.scope = scope;
      button.textContent = scope[0].toUpperCase() + scope.slice(1);
      button.setAttribute("aria-pressed", String(scope === this.scope));
      button.addEventListener("click", () => this.setScope(scope));
      this.filterButtons.set(scope, button);
      filters.append(button);
    }

    this.refreshButton = document.createElement("button");
    this.refreshButton.type = "button";
    this.refreshButton.className = "changes-refresh";
    this.refreshButton.textContent = "Refresh";
    this.refreshButton.title = "Refresh changes";
    this.refreshButton.addEventListener("click", () => this.refresh());

    const actions = document.createElement("div");
    actions.className = "changes-actions";
    actions.append(this.compareButton, filters, this.localButton, this.review.button, this.refreshButton);
    toolbar.append(title, this.branchEl, this.rootPathEl, actions);

    this.statusNoticeEl = document.createElement("div");
    this.statusNoticeEl.className = "changes-notice";
    this.statusNoticeEl.hidden = true;

    const body = document.createElement("div");
    body.className = "changes-body";

    const listPanel = document.createElement("section");
    listPanel.className = "changes-list-panel";
    const listHeader = document.createElement("div");
    listHeader.className = "changes-list-header";
    this.listCountEl = document.createElement("span");
    this.listCountEl.className = "changes-list-count";
    listHeader.append(this.listCountEl, this.totals);

    this.listEl = document.createElement("div");
    this.listEl.className = "changes-list";
    this.listEl.tabIndex = -1;
    this.listEl.setAttribute("aria-label", "Changed files");
    listPanel.append(listHeader, this.listEl);

    const diffPanel = document.createElement("section");
    diffPanel.className = "changes-diff-panel";
    this.diffHeaderEl = document.createElement("div");
    this.diffHeaderEl.className = "changes-diff-header";
    this.diffHeaderEl.textContent = "Diff";

    const diffScroll = document.createElement("div");
    diffScroll.className = "changes-diff-scroll";
    diffScroll.tabIndex = -1;
    this.diffNoticeEl = document.createElement("div");
    this.diffNoticeEl.className = "changes-diff-notice";
    this.diffNoticeEl.hidden = true;
    this.diffEmptyEl = document.createElement("div");
    this.diffEmptyEl.className = "changes-diff-empty";
    this.diffEmptyEl.textContent = "select a changed file to view its diff";
    this.diffEl = document.createElement("div");
    this.diffEl.className = "changes-diff";
    this.diffEl.hidden = true;
    diffScroll.append(this.diffNoticeEl, this.diffEmptyEl, this.diffEl);
    diffPanel.append(this.diffHeaderEl, diffScroll);

    body.append(listPanel, diffPanel);
    this.root.append(toolbar, this.statusNoticeEl, body);
    parent.appendChild(this.root);

    this.updateFilterButtons();
    this.renderList();
    this.loadStatus();
  }

  update(kind: ViewerKind): void {
    if (kind.type !== "changesViewer") {
      console.error("[mast] changes view received a non-changesViewer kind", kind);
      return;
    }
    if (kind.path === this.path) return;
    this.setTarget({ path: kind.path, base: null });
    this.path = kind.path;
  }

  private get target(): ReviewTarget {
    return this.session.target ?? { path: this.path, base: null };
  }

  private setTarget(target: ReviewTarget): void {
    if (this.disposed) return;
    if (target.path !== this.target.path) this.clearSelection();
    this.session.target = target;
    this.scope = this.session.scope = "all";
    this.updateFilterButtons();
    this.loadStatus();
  }

  flushScroll(): void {}

  focus(): void {
    this.listEl.focus();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.review.redraw = undefined;
    this.statusRequest += 1;
    this.diffRequest += 1;
    for (const dialog of this.root.querySelectorAll<HTMLDialogElement>("dialog[open]")) dialog.close();
    this.root.remove();
  }

  private refresh(): void {
    if (this.disposed || this.statusLoading) return;
    this.loadStatus();
  }

  private loadStatus(): void {
    const request = ++this.statusRequest;
    this.diffRequest += 1;
    this.statusLoading = true;
    this.status = null;
    this.statusError = null;
    const { path, base } = this.target;
    this.rootPathEl.textContent = this.rootPathEl.title = path;
    this.totals.textContent = "";
    this.branchEl.textContent = this.branchEl.title = base ? `${shortRef(base)} → HEAD` : "";
    this.filters.hidden = base !== null;
    this.localButton.hidden = base === null;
    this.setStatusNotice("loading…", false);
    this.clearDiffForStatusRefresh();
    this.updateControls();
    this.renderList();
    const query = base ? gitStatus(this.distro, path, base) : gitStatus(this.distro, path);
    void query.then(
      (status) => {
        if (this.disposed || request !== this.statusRequest) return;
        this.statusLoading = false;
        this.status = status;
        this.statusError = null;
        this.rootPathEl.textContent = status.root;
        this.rootPathEl.title = status.root;
        this.session.target = { path: status.root, base };
        const name = status.branch ?? "Detached HEAD";
        const range = status.comparison;
        this.branchEl.textContent = base ? `${shortRef(base)} → ${name}` : name;
        this.branchEl.title = range ? `${base} · merge base ${range.base} → ${range.head}` : name;
        if (range && !status.truncated) {
          const added = document.createElement("span");
          const removed = document.createElement("span");
          added.textContent = `+${range.additions}`;
          removed.textContent = `−${range.deletions}`;
          this.totals.append(added, " ", removed);
        }
        this.reconcileSelection();
        this.renderList();
        this.updateControls();
        if (status.truncated) {
          this.setStatusNotice("status truncated — some changed files are not shown", false);
        } else {
          this.setStatusNotice(null, false);
        }
      },
      (error: unknown) => {
        if (this.disposed || request !== this.statusRequest) return;
        this.statusLoading = false;
        this.status = null;
        this.statusError = String(error);
        this.clearSelection();
        this.setStatusNotice(base ? `Cannot compare ${shortRef(base)} with HEAD. ${error}` : `cannot read git status: ${error}`, true);
        this.updateControls();
        this.renderList();
      },
    );
  }

  private updateControls(): void {
    this.refreshButton.disabled = this.statusLoading;
    this.compareButton.disabled = this.localButton.disabled = this.statusLoading;
    for (const button of this.filterButtons.values()) {
      button.disabled = this.statusLoading || this.status === null;
    }
  }

  private clearDiffForStatusRefresh(): void {
    this.review.redraw = undefined;
    this.diffHeaderEl.textContent = "Diff";
    this.diffNoticeEl.hidden = this.selectedKey === null;
    this.diffNoticeEl.classList.remove("error");
    this.diffNoticeEl.textContent = this.selectedKey === null ? "" : "refreshing changes…";
    this.diffEmptyEl.hidden = this.selectedKey !== null;
    this.diffEmptyEl.textContent = "select a changed file to view its diff";
    this.diffEl.hidden = true;
    this.diffEl.textContent = "";
  }

  private reconcileSelection(): void {
    const selected = this.findVisibleChange(this.selectedKey);
    if (selected === null) {
      this.clearSelection();
      return;
    }
    this.selectedChange = selected;
    this.loadDiff(selected);
  }

  private findVisibleChange(key: string | null): GitChange | null {
    if (key === null || this.status === null) return null;
    return (
      filterGitChanges(this.status.entries, this.scope).find(
        (entry) => gitChangeKey(entry) === key,
      ) ?? null
    );
  }

  private setScope(scope: ChangesScope): void {
    if (this.disposed || this.statusLoading || this.status === null || scope === this.scope) return;
    this.scope = this.session.scope = scope;
    this.updateFilterButtons();
    const selected = this.findVisibleChange(this.selectedKey);
    if (selected === null) {
      this.clearSelection();
    } else {
      this.selectedChange = selected;
      this.loadDiff(selected);
    }
    this.renderList();
  }

  private updateFilterButtons(): void {
    for (const [scope, button] of this.filterButtons) {
      button.setAttribute("aria-pressed", String(scope === this.scope));
      button.classList.toggle("active", scope === this.scope);
    }
  }

  private selectChange(change: GitChange): void {
    if (this.disposed || this.statusLoading || this.status === null) return;
    const key = gitChangeKey(change);
    if (key === this.selectedKey && this.selectedChange === change) return;
    this.selectedKey = this.session.file = key;
    this.selectedChange = change;
    for (const row of this.listEl.querySelectorAll<HTMLButtonElement>(".changes-file")) {
      const selected = row.dataset.changeKey === key;
      row.classList.toggle("selected", selected);
      row.setAttribute("aria-pressed", String(selected));
    }
    this.loadDiff(change);
  }

  private clearSelection(): void {
    this.review.redraw = undefined;
    this.diffHeaderEl.textContent = "Diff";
    this.selectedKey = this.session.file = null;
    this.selectedChange = null;
    this.diffRequest += 1;
    this.diffNoticeEl.hidden = true;
    this.diffNoticeEl.textContent = "";
    this.diffEmptyEl.hidden = false;
    this.diffEmptyEl.textContent = "select a changed file to view its diff";
    this.diffEl.hidden = true;
    this.diffEl.textContent = "";
  }

  private loadDiff(change: GitChange): void {
    const status = this.status;
    if (status === null) return;
    this.review.redraw = undefined;
    const request = ++this.diffRequest;
    const range = status.comparison;
    this.diffHeaderEl.textContent = "Diff";
    this.diffNoticeEl.hidden = false;
    this.diffNoticeEl.classList.remove("error");
    this.diffNoticeEl.textContent = "loading diff…";
    this.diffEmptyEl.hidden = true;
    this.diffEl.hidden = true;
    this.diffEl.textContent = "";
    void gitDiff(this.distro, {
      root: status.root,
      path: change.path,
      originalPath: gitDiffSource(change, this.scope),
      scope: range ? { branch: { base: range.base, head: range.head } } : this.scope,
      untracked: change.untracked,
      unborn: status.unborn,
    }).then(
      (diff) => {
        if (
          this.disposed ||
          request !== this.diffRequest ||
          this.selectedKey !== gitChangeKey(change)
        ) {
          return;
        }
        const presentation = renderDiff(this.diffEl, diff.text, {
          scope: this.scope,
          comparison: range,
          comments: {
            review: this.review,
            file: {
              root: status.root,
              scope: range
                ? `${this.target.base} → ${status.branch ?? "HEAD"} (${range.base.slice(0, 12)}…${range.head.slice(0, 12)})`
                : `${status.branch ?? "Detached HEAD"} · ${this.scope}`,
              path: change.path,
              originalPath: gitDiffSource(change, this.scope),
              untracked: change.untracked,
            },
          },
          untracked: change.untracked,
          unborn: status.unborn,
          truncated: diff.truncated,
        });
        this.diffHeaderEl.textContent = presentation.mode === "comparison"
          ? "Before / After · changed sections"
          : "Unified diff";
        this.diffEl.hidden = diff.text.length === 0;
        if (diff.text.length === 0) {
          this.diffEmptyEl.hidden = false;
          this.diffEmptyEl.textContent = "no diff for this file in this scope";
        } else {
          this.diffEmptyEl.hidden = true;
        }
        const notices = [
          diff.truncated ? "diff truncated — showing the first 512 KiB" : null,
          presentation.notice,
        ].filter((notice): notice is string => notice !== null);
        if (notices.length > 0) {
          this.diffNoticeEl.hidden = false;
          this.diffNoticeEl.classList.remove("error");
          this.diffNoticeEl.textContent = notices.join(" · ");
        } else {
          this.diffNoticeEl.hidden = true;
          this.diffNoticeEl.textContent = "";
        }
      },
      (error: unknown) => {
        if (
          this.disposed ||
          request !== this.diffRequest ||
          this.selectedKey !== gitChangeKey(change)
        ) {
          return;
        }
        this.diffEl.hidden = true;
        this.diffEl.textContent = "";
        this.diffEmptyEl.hidden = true;
        this.diffNoticeEl.hidden = false;
        this.diffNoticeEl.classList.add("error");
        this.diffNoticeEl.textContent = `cannot read diff: ${error}`;
      },
    );
  }

  private renderList(): void {
    const entries = this.status === null ? [] : filterGitChanges(this.status.entries, this.scope);
    this.listCountEl.textContent = `${entries.length} ${entries.length === 1 ? "file" : "files"}`;
    if (entries.length === 0) {
      const empty = document.createElement("div");
      empty.className = "changes-list-empty";
      empty.textContent =
        this.status === null
          ? this.statusLoading
            ? "loading changes…"
            : this.statusError === null
              ? "no changes"
              : "changes unavailable"
          : "no changes";
      this.listEl.replaceChildren(empty);
      return;
    }

    const rows = entries.map((entry) => {
      const row = document.createElement("button");
      row.type = "button";
      row.className = "changes-file";
      const key = gitChangeKey(entry);
      row.dataset.changeKey = key;
      row.classList.toggle("selected", key === this.selectedKey);
      row.setAttribute("aria-pressed", String(key === this.selectedKey));
      row.title = gitChangeLabel(entry);

      const status = document.createElement("span");
      status.className = "changes-file-status";
      status.textContent = this.status?.comparison ? entry.indexStatus : `${entry.indexStatus}${entry.worktreeStatus}`;

      const name = document.createElement("span");
      name.className = "changes-file-name";
      const slash = entry.path.lastIndexOf("/", entry.path.length - 2);
      if (slash >= 0 && !entry.originalPath) {
        const folder = document.createElement("small");
        folder.textContent = entry.path.slice(0, slash + 1);
        const file = document.createElement("span");
        file.textContent = entry.path.slice(slash + 1);
        name.append(folder, file);
      } else {
        name.textContent = row.title;
      }

      row.append(status, name);
      row.addEventListener("click", () => this.selectChange(entry));
      return row;
    });
    this.listEl.replaceChildren(...rows);
  }

  private setStatusNotice(text: string | null, error: boolean): void {
    this.statusNoticeEl.textContent = text ?? "";
    this.statusNoticeEl.hidden = text === null;
    this.statusNoticeEl.classList.toggle("error", error);
  }
}

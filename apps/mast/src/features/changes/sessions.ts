import type { GitDiffScope } from "../../infrastructure/backend";
import { REVIEW_DRAFT_KEY, type Command, type StateSnapshot, type TabId } from "../../shared/types";
import type { ReviewTarget } from "./compare-dialog";
import type { ReviewNote } from "./review";

export interface ChangesSession {
  notes?: ReviewNote[];
  target?: ReviewTarget;
  scope?: GitDiffScope;
  file?: string | null;
}

// 뷰어가 내려갈 때 DOM과 패치는 버린다. 터미널로 돌아가도 검토 중인 줄과 메모는 탭에 남긴다.
export class ChangesSessions {
  private readonly sessions = new Map<TabId, ChangesSession>();

  constructor() {
    try {
      const raw = sessionStorage.getItem(REVIEW_DRAFT_KEY);
      if (raw === null) return;
      sessionStorage.removeItem(REVIEW_DRAFT_KEY);
      for (const [tab, session] of JSON.parse(raw) as [TabId, ChangesSession][]) {
        if (Number.isSafeInteger(tab) && Array.isArray(session.notes)) this.sessions.set(tab, session);
      }
    } catch (error) {
      console.warn("[mast] could not restore local reviews", error);
    }
  }

  forTab(id: TabId): ChangesSession {
    let session = this.sessions.get(id);
    if (!session) {
      session = {};
      this.sessions.set(id, session);
    }
    return session;
  }

  prune(existing: Set<TabId>): void {
    for (const id of this.sessions.keys()) {
      if (!existing.has(id)) this.sessions.delete(id);
    }
  }

  // 자동 리로드 직전에만 백업한다. 입력할 때마다 전체 코멘트를 직렬화하지 않는다.
  backup(): void {
    const reviews = [...this.sessions].filter(([, session]) => session.notes?.length);
    if (!reviews.length) return;
    try {
      sessionStorage.setItem(REVIEW_DRAFT_KEY, JSON.stringify(reviews));
    } catch (error) {
      console.warn("[mast] could not back up local reviews", error);
    }
  }

  closingReview(command: Command, snapshot: StateSnapshot | null): boolean {
    const edited = (id: TabId) => this.sessions.get(id)?.notes?.some((note) => note.text || note.draft?.trim()) ?? false;
    if (command.type === "closeTab") return edited(command.tab);
    if (!snapshot || (command.type !== "closePane" && command.type !== "closeWorkspace")) return false;
    for (const ws of snapshot.state.workspaces) {
      if (command.type === "closeWorkspace" && ws.id !== command.workspace) continue;
      for (const pane of Object.values(ws.panes)) {
        if (command.type === "closePane" && pane.id !== command.pane) continue;
        if (pane.tabs.some((tab) => edited(tab.id))) return true;
      }
    }
    return false;
  }
}

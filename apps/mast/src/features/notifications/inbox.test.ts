// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import fixture from "../../../../../fixtures/stage10-snapshot.json";
import type { StateSnapshot } from "../../shared/types";
import { Inbox } from "./inbox";

function sample(): StateSnapshot {
  const snapshot = structuredClone(fixture) as unknown as StateSnapshot;
  const ws = snapshot.state.workspaces[0];
  const tab = ws.panes["2"].tabs[0];
  tab.agentStatus = "needsInput";
  tab.lastAgentMessage = "<b>continue?</b>";
  ws.panes["2"].tabs[1].agentStatus = "needsInput";
  ws.panes["3"].tabs[0].agentStatus = "needsInput";
  return snapshot;
}

function press(key: string): void {
  document.querySelector("[role=listbox]")!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
}

let inbox: Inbox;
afterEach(() => {
  inbox?.close();
  vi.useRealTimers();
  document.body.replaceChildren();
});

describe("통합 대기 목록", () => {
  it("실행 중인 터미널만 대기 순으로 표시하고, 선택은 위치나 제목 대신 탭 ID를 따른다", () => {
    const snapshot = sample();
    const close = vi.fn();
    inbox = new Inbox(snapshot, new Map([[4, Date.now() - 60000]]), close);
    const rows = document.querySelectorAll('[role="option"]');
    expect([...rows].map((row) => row.id)).toEqual(["waiting-15", "waiting-4"]);
    expect(rows[0].querySelector("time")!.textContent).toBe("");
    expect(rows[1].querySelector("time")!.textContent).toBe("1m ago");
    expect(rows[1].querySelector("p")!.textContent).toBe("<b>continue?</b>");
    expect(rows[1].querySelector("b")).toBeNull();
    press("ArrowDown");
    snapshot.state.workspaces[1].panes["11"].tabs[1].agentStatus = "running";
    inbox.update(snapshot);
    expect(document.querySelector('[aria-selected="true"]')).toBe(rows[1]);
    press("Enter");
    expect(close).toHaveBeenCalledWith(4);
    expect(document.querySelector("dialog")).toBeNull();
  });

  it("열어 둔 동안 끝난 요청은 사라지고 새 요청이 들어오면 클릭으로 이동한다", () => {
    const snapshot = sample();
    const close = vi.fn();
    inbox = new Inbox(snapshot, new Map(), close);
    snapshot.state.workspaces.pop();
    const tab = snapshot.state.workspaces[0].panes["2"].tabs[0];
    tab.agentStatus = "idle";
    inbox.update(snapshot);
    expect(document.querySelector("[role=option]")).toBeNull();
    press("Enter");
    expect(close).not.toHaveBeenCalled();
    tab.agentStatus = "needsInput";
    inbox.update(snapshot);
    document.querySelector<HTMLElement>("[role=option]")!.click();
    expect(close).toHaveBeenCalledWith(4);
  });

  it("Esc와 닫기 버튼으로 나가면 이동하지 않고 갱신 타이머를 제거한다", () => {
    vi.useFakeTimers();
    const close = vi.fn();
    const timers = vi.getTimerCount();
    inbox = new Inbox(sample(), new Map(), close);
    press("Escape");
    expect(vi.getTimerCount()).toBe(timers);
    inbox = new Inbox(sample(), new Map(), close);
    document.querySelector("button")!.click();
    expect(close.mock.calls).toEqual([[undefined], [undefined]]);
    expect(vi.getTimerCount()).toBe(timers);
  });
});

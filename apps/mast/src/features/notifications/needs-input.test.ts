import { describe, expect, it } from "vitest";

import { detectNeedsInputOnset, findNextNeedsInputTab, needsInputToasts, needsInputToastTargets } from "./needs-input";
import type { OnsetTab, OnsetWorkspace, TabOnset } from "./needs-input";
import snapshotFixtureJson from "../../../../../fixtures/stage10-snapshot.json";
import type {
  AgentStatus,
  Pane,
  StateSnapshot,
  Tab,
  TabId,
  TerminalStatus,
  Workspace,
  WorkspaceId,
} from "../../shared/types";

function statuses(entries: [TabId, AgentStatus][]): Map<TabId, AgentStatus> {
  return new Map(entries);
}

function tab(
  id: TabId,
  agentStatus: AgentStatus,
  lastAgentMessage: string | null = null,
): OnsetTab {
  return { id, title: `tab ${id}`, agentStatus, lastAgentMessage };
}

function ws(id: WorkspaceId, ...panes: OnsetTab[][]): OnsetWorkspace {
  const record: Record<string, { tabs: OnsetTab[] }> = {};
  panes.forEach((tabs, i) => {
    record[String(id * 10 + i)] = { tabs };
  });
  return { id, name: `ws ${id}`, panes: record };
}

function onset(workspaceId: WorkspaceId, tabId: TabId): TabOnset {
  return { workspaceId, tabId };
}

describe("detectNeedsInputOnset", () => {
  it("부팅 첫 스냅샷(prev=null)은 기준선으로만 쓰고 알리지 않는다", () => {
    // WebView 리로드 직후처럼 살아 있는 needsInput 이 첫 스냅샷에 실려 와도 조용하다.
    const out = detectNeedsInputOnset(null, [
      ws(1, [tab(11, "needsInput"), tab(12, "running")]),
      ws(2, [tab(21, "idle")]),
    ]);
    expect(out.onsets).toEqual([]);
    expect(out.next).toEqual(statuses([[11, "needsInput"], [12, "running"], [21, "idle"]]));
  });

  it("리로드 기준선 뒤에도 이미 기다리던 탭은 조용하고, 새로 기다리기 시작한 탭만 알린다", () => {
    const baseline = detectNeedsInputOnset(null, [
      ws(1, [tab(11, "needsInput"), tab(12, "running")]),
    ]);
    const same = detectNeedsInputOnset(baseline.next, [
      ws(1, [tab(11, "needsInput"), tab(12, "running")]),
    ]);
    expect(same.onsets).toEqual([]);
    const second = detectNeedsInputOnset(same.next, [
      ws(1, [tab(11, "needsInput"), tab(12, "needsInput")]),
    ]);
    expect(second.onsets).toEqual([onset(1, 12)]);
  });

  it("idle·running → needsInput 은 onset 이다", () => {
    const fromIdle = detectNeedsInputOnset(statuses([[11, "idle"]]), [
      ws(1, [tab(11, "needsInput")]),
    ]);
    expect(fromIdle.onsets).toEqual([onset(1, 11)]);
    const fromRunning = detectNeedsInputOnset(statuses([[11, "running"]]), [
      ws(1, [tab(11, "needsInput")]),
    ]);
    expect(fromRunning.onsets).toEqual([onset(1, 11)]);
  });

  it("같은 needsInput 이 유지되는 재렌더는 onset 이 아니다", () => {
    const out = detectNeedsInputOnset(statuses([[11, "needsInput"]]), [
      ws(1, [tab(11, "needsInput")]),
    ]);
    expect(out.onsets).toEqual([]);
  });

  it("needsInput 이 아닌 쪽으로 가는 전환은 전부 onset 이 아니다", () => {
    const toIdle = detectNeedsInputOnset(statuses([[11, "needsInput"]]), [ws(1, [tab(11, "idle")])]);
    const toRunning = detectNeedsInputOnset(statuses([[11, "idle"]]), [ws(1, [tab(11, "running")])]);
    expect(toIdle.onsets).toEqual([]);
    expect(toRunning.onsets).toEqual([]);
  });

  // 워크스페이스 파생 상태는 이미 needsInput 이라 변하지 않는다 — 탭 단위로 봐야 보이는 전이다.
  it("이미 needsInput 인 워크스페이스의 두 번째 탭이 기다리기 시작하면 그 탭이 onset 이다", () => {
    const prev = statuses([[11, "needsInput"], [12, "running"]]);
    const out = detectNeedsInputOnset(prev, [
      ws(1, [tab(11, "needsInput")], [tab(12, "needsInput")]),
    ]);
    expect(out.onsets).toEqual([onset(1, 12)]);
  });

  it("같은 워크스페이스의 두 탭이 함께 전이하면 둘 다 담긴다", () => {
    const prev = statuses([[11, "running"], [12, "idle"]]);
    const out = detectNeedsInputOnset(prev, [ws(1, [tab(11, "needsInput"), tab(12, "needsInput")])]);
    expect(out.onsets).toEqual([onset(1, 11), onset(1, 12)]);
  });

  it("여러 워크스페이스가 함께 전이하면 워크스페이스·pane·탭 순서대로 담긴다", () => {
    const prev = statuses([[11, "running"], [12, "idle"], [21, "idle"], [31, "idle"]]);
    const out = detectNeedsInputOnset(prev, [
      ws(2, [tab(21, "needsInput")]),
      ws(1, [tab(11, "needsInput")], [tab(12, "needsInput")]),
      ws(3, [tab(31, "running")]),
    ]);
    expect(out.onsets).toEqual([onset(2, 21), onset(1, 11), onset(1, 12)]);
  });

  it("신규 탭의 첫 상태가 needsInput 이면 onset 이다 (다른 첫 상태는 아니다)", () => {
    const prev = statuses([[11, "idle"]]);
    const added = detectNeedsInputOnset(prev, [ws(1, [tab(11, "idle"), tab(12, "needsInput")])]);
    expect(added.onsets).toEqual([onset(1, 12)]);
    const addedRunning = detectNeedsInputOnset(prev, [ws(1, [tab(11, "idle"), tab(12, "running")])]);
    expect(addedRunning.onsets).toEqual([]);
  });

  it("사라진 탭은 기준선에서 빠지고, 같은 id 가 다시 나타나면 신규로 취급된다", () => {
    const closed = detectNeedsInputOnset(statuses([[11, "needsInput"], [12, "idle"]]), [
      ws(1, [tab(12, "idle")]),
    ]);
    expect(closed.onsets).toEqual([]);
    expect(closed.next).toEqual(statuses([[12, "idle"]]));
    const reappeared = detectNeedsInputOnset(closed.next, [
      ws(1, [tab(11, "needsInput"), tab(12, "idle")]),
    ]);
    expect(reappeared.onsets).toEqual([onset(1, 11)]);
  });

  it("needsInput 에서 벗어났다가 다시 들어오면 다시 onset 이다", () => {
    const left = detectNeedsInputOnset(statuses([[11, "needsInput"]]), [
      ws(1, [tab(11, "running")]),
    ]);
    expect(left.onsets).toEqual([]);
    const reentered = detectNeedsInputOnset(left.next, [ws(1, [tab(11, "needsInput")])]);
    expect(reentered.onsets).toEqual([onset(1, 11)]);
  });

  it("워크스페이스가 하나도 없으면 onset 이 없고 기준선은 빈 맵이다", () => {
    const out = detectNeedsInputOnset(statuses([[11, "needsInput"]]), []);
    expect(out.onsets).toEqual([]);
    expect(out.next.size).toBe(0);
  });

  it("실제 스냅샷 fixture 의 모든 pane·탭을 훑는다", () => {
    const snapshot = snapshotFixtureJson as unknown as StateSnapshot;
    const allIdle = new Map<TabId, AgentStatus>();
    for (const w of snapshot.state.workspaces) {
      for (const p of Object.values(w.panes)) for (const t of p.tabs) allIdle.set(t.id, "idle");
    }
    const out = detectNeedsInputOnset(allIdle, snapshot.state.workspaces);
    expect(out.onsets).toEqual([onset(10, 15)]);
    const byId = (a: TabId, b: TabId): number => a - b;
    expect([...out.next.keys()].sort(byId)).toEqual([...allIdle.keys()].sort(byId));
  });
});

describe("needsInputToastTargets", () => {
  it("포커스 중인 창의 활성 워크스페이스는 어느 탭이든 조용하다", () => {
    // 사용자가 지금 그 화면을 보고 있다 — 가려진 탭은 탭·pane 배지가 말한다.
    expect(needsInputToastTargets([onset(7, 71), onset(7, 72)], 7, true)).toEqual([]);
  });

  it("포커스 중이라도 비활성 워크스페이스는 알린다", () => {
    // v0.3.6 까지 놓치던 경우: 창은 보고 있지만 그 워크스페이스는 화면에 없다.
    expect(needsInputToastTargets([onset(8, 81)], 7, true)).toEqual([onset(8, 81)]);
  });

  it("비포커스면 활성 워크스페이스라도 알린다", () => {
    expect(needsInputToastTargets([onset(7, 71)], 7, false)).toEqual([onset(7, 71)]);
    expect(needsInputToastTargets([onset(8, 81)], 7, false)).toEqual([onset(8, 81)]);
  });

  it("여러 전이 중 활성 워크스페이스의 것만 빠지고 순서는 유지된다", () => {
    const onsets = [onset(5, 51), onset(7, 71), onset(9, 91), onset(7, 72)];
    expect(needsInputToastTargets(onsets, 7, true)).toEqual([onset(5, 51), onset(9, 91)]);
    expect(needsInputToastTargets(onsets, 7, false)).toEqual(onsets);
  });

  it("활성 워크스페이스가 없으면(null) 포커스와 무관하게 억제 조건이 성립하지 않는다", () => {
    expect(needsInputToastTargets([onset(5, 51)], null, true)).toEqual([onset(5, 51)]);
    expect(needsInputToastTargets([onset(5, 51)], null, false)).toEqual([onset(5, 51)]);
  });

  it("전이가 없으면 대상도 없다", () => {
    expect(needsInputToastTargets([], 7, true)).toEqual([]);
    expect(needsInputToastTargets([], 7, false)).toEqual([]);
  });
});

describe("needsInputToasts", () => {
  it("같은 워크스페이스 두 탭의 동시 전이는 토스트 2개이고 본문은 각 탭의 메시지다", () => {
    const workspaces = [
      ws(1, [
        tab(11, "needsInput", "approve rm -rf build?"),
        tab(12, "needsInput", "pick a branch"),
      ]),
    ];
    const prev = statuses([[11, "running"], [12, "running"]]);
    const { onsets } = detectNeedsInputOnset(prev, workspaces);
    const targets = needsInputToastTargets(onsets, 2, true);

    expect(needsInputToasts(targets, workspaces)).toEqual([
      { title: "mast — ws 1 · tab 11", body: "approve rm -rf build?", logLabel: "ws 1 #11", tabId: 11 },
      { title: "mast — ws 1 · tab 12", body: "pick a branch", logLabel: "ws 1 #12", tabId: 12 },
    ]);
  });

  it("본문은 메시지 첫 줄이고, 없거나 비면 기본 문구다 — 워크스페이스 메시지로 대신하지 않는다", () => {
    const withWorkspaceMessage = {
      ...ws(1, [
        tab(11, "needsInput", "  first line  \nsecond"),
        tab(12, "needsInput"),
        tab(13, "needsInput", " \n"),
      ]),
      lastAgentMessage: "a question from another tab",
    };
    const toasts = needsInputToasts(
      [onset(1, 11), onset(1, 12), onset(1, 13)],
      [withWorkspaceMessage],
    );
    expect(toasts.map((t) => t.body)).toEqual([
      "first line",
      "agent needs your input",
      "agent needs your input",
    ]);
  });

  it("로그 라벨에는 탭 제목이 실리지 않는다", () => {
    const titled = { ...tab(31, "needsInput"), title: "fix /secret/path" };
    const workspaces = [{ id: 3, name: "backend", panes: { "30": { tabs: [titled] } } }];
    const [toast] = needsInputToasts([onset(3, 31)], workspaces);
    expect(toast.title).toBe("mast — backend · fix /secret/path");
    expect(toast.logLabel).toBe("backend #31");
  });

  it("스냅샷에서 찾을 수 없는 대상은 건너뛴다", () => {
    const workspaces = [ws(1, [tab(11, "needsInput")])];
    expect(needsInputToasts([onset(1, 99), onset(9, 11)], workspaces)).toEqual([]);
  });
});

function termTab(
  id: TabId,
  agentStatus: AgentStatus,
  options: { status?: TerminalStatus; notification?: Tab["notification"] } = {},
): Tab {
  return {
    id,
    title: "Terminal",
    kind: { type: "terminal", ptySession: id, status: options.status ?? { type: "running" }, cwd: null },
    notification: options.notification ?? "none",
    lastActivityMs: null,
    agentStatus,
    lastAgentMessage: null,
  };
}

function paneOf(id: number, activeTab: TabId | null, tabs: Tab[]): Pane {
  return { id, tabs, activeTab };
}

/** 레이아웃 트리는 이 판정이 읽지 않으므로 활성 pane 하나의 leaf 로만 채운다. */
function workspaceOf(id: WorkspaceId, activePane: number, panes: Pane[]): Workspace {
  return {
    id,
    name: `ws ${id}`,
    rootPath: null,
    distro: null,
    gitBranch: null,
    gitDirty: null,
    layout: { type: "leaf", pane: activePane },
    panes: Object.fromEntries(panes.map((p) => [String(p.id), p])),
    activePane,
    viewerPane: null,
    agentStatus: "idle",
    lastAgentMessage: null,
  };
}

function snapshotOf(workspaces: Workspace[], activeWorkspace: WorkspaceId | null): StateSnapshot {
  return { revision: 1, state: { workspaces, activeWorkspace, nextId: 100, revision: 1 } };
}

/** 두 워크스페이스 샘플. 배열 순서는 ws1 → ws2, ws1 의 pane 은 삽입 순서가 20·5·9 라서
 *  pane ID 순서(5 → 9 → 20)가 삽입 순서와 다르다. 대기 탭은 91·201·301 이다. */
function sample(ws1Pane: number, ws2Pane = 3): Workspace[] {
  return [
    workspaceOf(1, ws1Pane, [
      paneOf(20, 201, [termTab(201, "needsInput")]),
      paneOf(5, 50, [termTab(50, "idle")]),
      paneOf(9, 91, [termTab(90, "idle"), termTab(91, "needsInput")]),
    ]),
    workspaceOf(2, ws2Pane, [paneOf(3, 301, [termTab(301, "needsInput")])]),
  ];
}

describe("findNextNeedsInputTab", () => {
  it("현재 위치(대기 탭이 아님) 다음부터 워크스페이스 순·pane ID 순·탭 순으로 찾고, 같은 제목의 탭은 id 로 구별한다", () => {
    // 현재 탭 50(pane 5, idle) 다음은 pane 9 의 90(대기 아님)을 건너 91 이다 — 삽입 순서의 201 이 아니다.
    expect(findNextNeedsInputTab(snapshotOf(sample(5), 1))).toBe(91);
    expect(findNextNeedsInputTab(snapshotOf(sample(9), 1))).toBe(201);
    expect(findNextNeedsInputTab(snapshotOf(sample(20), 1))).toBe(301);
  });

  it("마지막 후보 다음은 처음 후보로 순환한다", () => {
    // 활성 워크스페이스 2 의 현재 탭 301 이 마지막 후보이므로 원형으로 돌아 처음 후보 91 이다.
    expect(findNextNeedsInputTab(snapshotOf(sample(5, 3), 2))).toBe(91);
  });

  it("현재 탭이 유일한 후보면 현재 탭을 돌려준다 — 호출자는 이동하지 않는다", () => {
    const only = [workspaceOf(1, 2, [paneOf(2, 7, [termTab(7, "needsInput")])])];
    expect(findNextNeedsInputTab(snapshotOf(only, 1))).toBe(7);
  });

  it("후보가 없으면 null", () => {
    const idle = [workspaceOf(1, 2, [paneOf(2, 7, [termTab(7, "idle"), termTab(8, "running")])])];
    expect(findNextNeedsInputTab(snapshotOf(idle, 1))).toBeNull();
    expect(findNextNeedsInputTab(snapshotOf([], null))).toBeNull();
  });

  it("활성 워크스페이스가 없으면 배열 처음부터 찾는다", () => {
    expect(findNextNeedsInputTab(snapshotOf(sample(5), null))).toBe(91);
  });

  it("터미널이 running 이고 needsInput 인 탭만 후보다 — 종료·미시작 터미널과 뷰어는 아니다", () => {
    const viewer: Tab = {
      ...termTab(3, "needsInput"),
      kind: { type: "textViewer", path: "/n.txt", scrollTop: 0 },
    };
    const tabs = [
      termTab(1, "needsInput", { status: { type: "exited", code: 0, endedAtMs: 1 } }),
      termTab(2, "needsInput", { status: { type: "notStarted" } }),
      viewer,
      termTab(4, "running"),
    ];
    const workspaces = [workspaceOf(1, 2, [paneOf(2, 4, tabs)])];
    expect(findNextNeedsInputTab(snapshotOf(workspaces, 1))).toBeNull();
  });

  it("unread 여부와 무관하다 — 알림이 읽히지 않은 대기 탭도, 없는 대기 탭도 후보다", () => {
    const tabs = [termTab(4, "idle"), termTab(5, "needsInput", { notification: "unread" }), termTab(6, "needsInput")];
    expect(findNextNeedsInputTab(snapshotOf([workspaceOf(1, 2, [paneOf(2, 4, tabs)])], 1))).toBe(5);
    expect(findNextNeedsInputTab(snapshotOf([workspaceOf(1, 2, [paneOf(2, 5, tabs)])], 1))).toBe(6);
  });
});

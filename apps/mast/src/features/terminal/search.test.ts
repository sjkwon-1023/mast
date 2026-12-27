// @vitest-environment happy-dom
//
// 찾기 줄을 실제 `@xterm/xterm` 6.0 과 실제 `@xterm/addon-search` 0.16.0 으로 돌린다 (happy-dom 위의 브라우저 빌드,
// tooling/ime-composition.test.ts 와 같은 방식). 일치 표시는 터미널 선택이므로 선택 좌표와 선택 문자열로 판정한다.
// 뒤쪽 describe 는 TerminalView 에 붙여 탭 숨김·닫힘·읽는 도중의 경합을 본다. 백엔드 IPC 는 mock 이다.

import { SearchAddon } from "@xterm/addon-search";
import { Terminal } from "@xterm/xterm";
import { afterEach, describe, expect, it, vi } from "vitest";

import { HistoryView } from "../../shared/history-view";
import { openTerminalSearch } from "./search";

vi.mock("../../infrastructure/backend", () => ({
  writeStdin: vi.fn(async () => undefined),
  openUrl: vi.fn(async () => undefined),
  attachTerminal: vi.fn(async () => attachBody()),
  resizeTerminal: vi.fn(async () => undefined),
  detachTerminal: vi.fn(async () => undefined),
  ackOutput: vi.fn(async () => undefined),
  logLine: vi.fn(async () => undefined),
  readHistoryPage: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((chunk: ArrayBuffer | Uint8Array) => void) | undefined;
  },
}));

import { attachTerminal, readHistoryPage } from "../../infrastructure/backend";
import { TerminalView } from "./view";
import { WorkspaceView } from "../workspace/workspace-view";
import { SwitchTracer } from "../workspace/switch-trace";
import { attachBody, deferred, installCharMeasureGeometry, outputFrame, termOf } from "../../test-helpers";
import type { Pane, StateSnapshot, Tab, Workspace } from "../../shared/types";

// 스크롤백 테스트는 Viewport 가 셀 높이를 알아야 스크롤이 움직인다 (happy-dom 에는 레이아웃이 없다).
installCharMeasureGeometry();

const ROWS = 5;
const COLS = 40;

// 테스트가 만든 터미널·뷰는 teardown 에서 dispose 한다. 뷰는 전역 liveViews 에 남기 때문이다 (settings.ts).
const created: Array<{ dispose(): void }> = [];

function mountTerminal(): { term: Terminal; root: HTMLElement } {
  const root = document.createElement("div");
  document.body.append(root);
  const term = new Terminal({ cols: COLS, rows: ROWS, scrollback: 200 });
  term.open(root);
  created.push(term);
  return { term, root };
}

function write(term: Terminal, data: string): Promise<void> {
  return new Promise((resolve) => term.write(data, resolve));
}

function inputOf(root: HTMLElement): HTMLInputElement {
  const input = root.querySelector<HTMLInputElement>(".term-search-input");
  if (input === null) throw new Error("find bar is not open");
  return input;
}

function statusOf(root: HTMLElement): string {
  return root.querySelector(".term-search-status")?.textContent ?? "";
}

/** 입력칸에 키를 눌러 찾기를 실행한다. 이벤트를 돌려줘 defaultPrevented 를 본다. */
function pressKey(input: HTMLInputElement, key: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const ev = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  input.dispatchEvent(ev);
  return ev;
}

/** 검색어를 바꾸고 Enter(또는 Shift+Enter)를 눌러 찾은 일치의 시작 행을 돌려준다. */
function findStep(term: Terminal, input: HTMLInputElement, text: string, shift = false): number | undefined {
  input.value = text;
  pressKey(input, "Enter", { shiftKey: shift });
  return term.getSelectionPosition()?.start.y;
}

/** 스크롤 복원이 아직 걸려 있는 행. 찾기 입력의 키가 이것을 끊는지 보는 데 쓴다 (TerminalView 내부 필드). */
function restoreOffsetOf(view: TerminalView): number | null {
  return (view as unknown as { restoreOffset: number | null }).restoreOffset;
}

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
  for (const item of created.splice(0)) item.dispose();
  document.body.replaceChildren();
});

describe("찾기 줄 (실제 xterm + addon-search)", () => {
  it("Enter 는 가장 최근 일치에서 위로, Shift+Enter 는 아래로 가고 끝에서 반대편으로 돈다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "alpha foo\r\nbeta foo\r\ngamma foo\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);

    expect(findStep(term, input, "foo")).toBe(2);
    expect(findStep(term, input, "foo")).toBe(1);
    expect(findStep(term, input, "foo")).toBe(0);
    expect(findStep(term, input, "foo")).toBe(2);
    expect(findStep(term, input, "foo", true)).toBe(0);
    expect(findStep(term, input, "foo", true)).toBe(1);
    expect(term.getSelection()).toBe("foo");
    expect(statusOf(root)).toBe("");

    // 검색어가 바뀐 첫 Enter 는 옛 선택(1행)에서 이어 찾지 않고 가장 최근 일치(2행)로 간다.
    expect(findStep(term, input, "fo")).toBe(2);
  });

  it("대소문자를 무시하고 정규식이 아닌 글자 그대로 찾는다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "Error: a.b\r\nerror: axb\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);

    expect(findStep(term, input, "ERROR")).toBe(1);
    expect(findStep(term, input, "a.b")).toBe(0);
    expect(term.getSelection()).toBe("a.b");
    expect(findStep(term, input, "a.*b")).toBeUndefined();
    expect(statusOf(root)).toBe("No matches");
  });

  it("일치가 없으면 찾기 줄에 No matches 를 보이고 이전 일치 표시를 지운다, 빈 검색어는 상태만 비운다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "alpha\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);

    findStep(term, input, "alpha");
    expect(term.getSelection()).toBe("alpha");

    findStep(term, input, "zzz");
    expect(term.getSelection()).toBe("");
    expect(statusOf(root)).toBe("No matches");

    findStep(term, input, "");
    expect(statusOf(root)).toBe("");
  });

  it("실시간 일치와 파일의 같은 문자열 사이를 앞뒤로 순환한다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "latest target");
    const read = vi.fn(async (at: number) => {
      const start = at === 0 || at === 1 ? 0 : 2;
      const data = start ? "get\x1b[m\r\nolder target" : "first\r\n가나다 \x1b[31mtar";
      return { first: 0, total: 4, start, data };
    });
    const history = new HistoryView({ root, read, liveRows: () => 0, live: vi.fn(), error: vi.fn() });
    history.output(4);
    const bar = openTerminalSearch(term, root, () => {}, history);
    const input = inputOf(root);
    expect(findStep(term, input, "target")).toBe(0);
    expect(read).not.toHaveBeenCalled();
    const selected = () => window.getSelection()?.anchorNode?.textContent;
    findStep(term, input, "target");
    await vi.waitFor(() => expect(selected()).toBe("older target"));
    findStep(term, input, "target");
    await vi.waitFor(() => expect(selected()).toBe("tar"));
    expect(window.getSelection()?.toString()).toBe("target");
    findStep(term, input, "target");
    await vi.waitFor(() => expect(history.active).toBe(false));
    expect(statusOf(root)).toBe("");
    expect(term.getSelection()).toBe("target");
    findStep(term, input, "target", true);
    await vi.waitFor(() => expect(selected()).toBe("tar"));
    bar.close(true);
  });

  it.each([false, true])("지난 파일 검색의 선택만 지운다 (다른 곳을 선택함 %s)", async moved => {
    const { term, root } = mountTerminal();
    const read = async () => ({ first: 0, start: 0, total: 1, data: "target" });
    const history = new HistoryView({ root, read, liveRows: () => 0, live: vi.fn(), error: vi.fn() });
    history.output(1);
    openTerminalSearch(term, root, () => {}, history);
    const input = inputOf(root);
    findStep(term, input, "target");
    const selection = window.getSelection()!;
    await vi.waitFor(() => expect(selection.toString()).toBe("target"));
    if (moved) {
      const other = document.createElement("span");
      other.textContent = "keep";
      document.body.append(other);
      selection.selectAllChildren(other);
    }
    findStep(term, input, "absent");
    await vi.waitFor(() => expect(statusOf(root)).toBe("No matches"));
    expect(selection.toString()).toBe(moved ? "keep" : "");
    pressKey(input, "Escape");
    expect(selection.toString()).toBe(moved ? "keep" : "");
  });

  it("표시한 파일 행이 없는 동안에는 검색이 새 출력을 미리 읽지 않는다", async () => {
    const { term, root } = mountTerminal();
    const read = vi.fn();
    const history = new HistoryView({ root, read, liveRows: () => 0, live: vi.fn(), error: vi.fn() });
    const bar = openTerminalSearch(term, root, () => {}, history);
    findStep(term, inputOf(root), "future");
    await vi.waitFor(() => expect(statusOf(root)).toBe("No matches"));
    expect(read).not.toHaveBeenCalled();
    bar.close(false);
  });

  it.each([false, true])("파일이 600행 앞서도 화면에서 이미 찾은 512행을 건너뛴다 (아래쪽 %s)", async down => {
    const { term, root } = mountTerminal();
    term.options.scrollback = 512;
    const lines = Array.from({ length: 1600 }, (_, i) => i === 600 ? "target" : String(i));
    await write(term, lines.slice(0, 1000 + ROWS).join("\r\n"));
    const read = vi.fn(async (at: number) => {
      const start = Math.floor((at < 0 ? 1600 + at : at) / 128) * 128;
      return { first: 0, start, total: 1600, data: lines.slice(start, start + 128).join("\r\n") };
    });
    const history = new HistoryView({ root, read, liveRows: () => term.buffer.normal.baseY, live: vi.fn(), error: vi.fn() });
    history.output(1000);
    const bar = openTerminalSearch(term, root, () => {}, history);
    const input = inputOf(root);
    expect(findStep(term, input, "target")).toBe(112);
    findStep(term, input, "target", down);
    await vi.waitFor(() => expect(statusOf(root)).toBe(""));
    expect(term.getSelection()).toBe("target");
    expect(read.mock.calls.map(([at]) => at)).toEqual(down ? [0, 128, 256, 384] : [487, 383, 255, 127]);
    bar.close(false);
  });

  it.each([false, true])("자동 줄바꿈이 파일과 실시간 버퍼에 걸친 단어도 찾는다 (아래쪽 %s)", async down => {
    const { term, root } = mountTerminal();
    term.options.scrollback = 3;
    const first = "x".repeat(COLS - 3) + "tar";
    await write(term, first + "get" + "\r\ny".repeat(7));
    const buffer = term.buffer.normal;
    expect(buffer.getLine(0)?.isWrapped).toBe(true);
    const pending = deferred<void>();
    const read = async (at: number) => {
      await pending.promise;
      return at === 1
        ? { first: 0, start: 1, total: 4, data: "get\r\ny\r\ny" }
        : { first: 0, start: 0, total: 4, data: first };
    };
    const history = new HistoryView({ root, read, liveRows: () => buffer.baseY, live: vi.fn(), error: vi.fn() });
    history.output(4);
    const bar = openTerminalSearch(term, root, () => {}, history);
    findStep(term, inputOf(root), "target", down);
    await write(term, "\r\nz");
    history.output(5);
    expect(buffer.getLine(0)?.isWrapped).toBe(false);
    pending.resolve();
    await vi.waitFor(() => expect(history.active).toBe(true));
    expect(window.getSelection()?.toString()).toBe("target");
    bar.close(false);
  });

  it("표시용 페이지가 늦어도 Esc로 닫은 검색이 과거 화면을 다시 열지 않는다", async () => {
    const { term, root } = mountTerminal();
    const page = { first: 0, start: 0, total: 1, data: "target" };
    const pending = deferred<typeof page>();
    const read = vi.fn(async () => pending.promise).mockResolvedValueOnce(page);
    const history = new HistoryView({ root, read, liveRows: () => 0, live: vi.fn(), error: vi.fn() });
    history.output(page.total);
    openTerminalSearch(term, root, () => {}, history);
    const input = inputOf(root);
    findStep(term, input, "target");
    await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(2));
    pressKey(input, "Escape");
    pending.resolve(page);
    await vi.waitFor(() => expect(history.active).toBe(false));
    expect(root.querySelector(".history-viewport")).toBeNull();
  });

  it("스크롤백으로 밀려난 줄도 찾고, 그 줄이 화면에 보이도록 스크롤한다", async () => {
    const { term, root } = mountTerminal();
    let text = "needle target\r\n";
    for (let i = 0; i < 60; i++) text += `filler ${i}\r\n`;
    await write(term, text);
    const buffer = term.buffer.active;
    expect(buffer.viewportY).toBeGreaterThan(0);

    openTerminalSearch(term, root, () => {});
    const row = findStep(term, inputOf(root), "needle");

    expect(row).toBe(0);
    expect(term.getSelection()).toBe("needle");
    expect(buffer.viewportY).toBeLessThanOrEqual(0);
    expect(buffer.viewportY + term.rows).toBeGreaterThan(0);
  });

  it("한글과 wide 문자 뒤의 일치를 칸 단위로 정확히 잡는다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "가나다 hello 나다\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);

    findStep(term, input, "나다");
    expect(term.getSelectionPosition()?.start.x).toBe(13);
    expect(term.getSelection()).toBe("나다");

    findStep(term, input, "나다");
    expect(term.getSelectionPosition()?.start.x).toBe(2);

    findStep(term, input, "hello");
    expect(term.getSelectionPosition()?.start.x).toBe(7);
    expect(term.getSelection()).toBe("hello");
  });

  it("검색 중에 출력이 늘면 새로 쓰인 줄의 일치를 다음 Enter 에서 찾는다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "one\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);

    expect(findStep(term, input, "one")).toBe(0);
    await write(term, "two one\r\n");
    expect(findStep(term, input, "one")).toBe(1);
    expect(term.getSelectionPosition()?.start.x).toBe(4);
  });

  it("닫으면 일치 표시를 지우고 애드온을 해제해 찾기 줄을 뗀다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "alpha\r\n");
    const dispose = vi.spyOn(SearchAddon.prototype, "dispose");
    const onClosed = vi.fn();
    const bar = openTerminalSearch(term, root, onClosed);

    findStep(term, inputOf(root), "alpha");
    expect(term.getSelection()).toBe("alpha");

    bar.close(false);
    expect(term.getSelection()).toBe("");
    expect(dispose).toHaveBeenCalledOnce();
    expect(root.querySelector(".term-search")).toBeNull();
    expect(onClosed).toHaveBeenCalledExactlyOnceWith(false);
  });

  it("Esc 는 닫고 터미널로 포커스를 돌릴 것을 알린다, 다른 키는 찾기 줄에서 소비하지 않는다", async () => {
    const { term, root } = mountTerminal();
    await write(term, "alpha\r\n");
    const onClosed = vi.fn();
    openTerminalSearch(term, root, onClosed);
    const input = inputOf(root);

    const letter = pressKey(input, "a");
    expect(letter.defaultPrevented).toBe(false);
    expect(onClosed).not.toHaveBeenCalled();

    const esc = pressKey(input, "Escape");
    expect(esc.defaultPrevented).toBe(true);
    expect(onClosed).toHaveBeenCalledExactlyOnceWith(true);
    expect(root.querySelector(".term-search")).toBeNull();
  });

  it("한글 조합 중의 Enter 는 찾기를 실행하지 않는다 (입력기가 먼저 쓴다)", async () => {
    const { term, root } = mountTerminal();
    await write(term, "alpha\r\n");
    openTerminalSearch(term, root, () => {});
    const input = inputOf(root);
    input.value = "alpha";

    const composing = pressKey(input, "Enter", { isComposing: true });
    expect(composing.defaultPrevented).toBe(false);
    expect(term.getSelection()).toBe("");

    const plain = pressKey(input, "Enter");
    expect(plain.defaultPrevented).toBe(true);
    expect(term.getSelection()).toBe("alpha");
  });

});

describe("TerminalView 와 찾기 줄", () => {
  async function attachedView(): Promise<TerminalView> {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const view = new TerminalView(host, 7);
    created.push(view);
    await view.attach();
    return view;
  }

  const settle = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 20));

  it("토글하면 찾기 줄이 열려 입력칸에 포커스가 가고, 다시 토글하면 닫히며 터미널로 포커스가 돌아간다", async () => {
    const view = await attachedView();

    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search-input")).not.toBeNull());
    expect(document.activeElement).toBe(view.root.querySelector(".term-search-input"));

    view.toggleSearch();
    expect(view.root.querySelector(".term-search")).toBeNull();
    expect(document.activeElement?.classList.contains("xterm-helper-textarea")).toBe(true);
  });

  it("모듈을 읽는 동안 토글이 한 번 더 오면 읽기가 끝난 뒤 찾기 줄은 닫혀 있고 포커스는 터미널에 있다", async () => {
    const view = await attachedView();
    // 사용자가 터미널에 있을 때 키를 누른 모양이다. 포커스가 이미 터미널이면 두 번째 읽기가 포커스 비교를 통과해 다시 열 수 있다.
    termOf(view).textarea!.focus();
    view.toggleSearch();
    view.toggleSearch();

    await settle();
    expect(view.root.querySelector(".term-search")).toBeNull();
    expect(document.activeElement?.classList.contains("xterm-helper-textarea")).toBe(true);
  });

  it("탭이 숨겨지면 찾기 줄이 닫히고, 다시 보여도 저절로 열리지 않는다", async () => {
    const view = await attachedView();
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search")).not.toBeNull());

    view.setVisible(false);
    expect(view.root.querySelector(".term-search")).toBeNull();

    view.setVisible(true);
    await settle();
    expect(view.root.querySelector(".term-search")).toBeNull();
  });

  it("찾기 모듈을 읽는 도중 탭이 숨겨지면 찾기 줄을 붙이지 않는다", async () => {
    const view = await attachedView();
    view.toggleSearch();
    view.setVisible(false);

    await settle();
    expect(view.root.querySelector(".term-search")).toBeNull();
  });

  it("모듈 읽기가 한 번 실패해도 상태를 남기지 않아 다음 토글이 다시 읽는다", async () => {
    const view = await attachedView();
    let reads = 0;
    vi.doMock("./search", async () => {
      reads += 1;
      if (reads === 1) throw new Error("chunk load failed");
      return vi.importActual<typeof import("./search")>("./search");
    });
    try {
      const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
      view.toggleSearch();
      await settle();
      expect(log).toHaveBeenCalledWith("terminal search failed", expect.any(Error));
      expect(view.root.querySelector(".term-search")).toBeNull();

      view.toggleSearch();
      await vi.waitFor(() => expect(view.root.querySelector(".term-search")).not.toBeNull());
      expect(reads).toBe(2);
    } finally {
      vi.doUnmock("./search");
    }
  });

  it("열고 닫기를 반복하면 열 때마다 만든 애드온을 닫을 때 해제한다", async () => {
    const view = await attachedView();
    const dispose = vi.spyOn(SearchAddon.prototype, "dispose");

    for (let i = 1; i <= 3; i++) {
      view.toggleSearch();
      await vi.waitFor(() => expect(view.root.querySelector(".term-search")).not.toBeNull());
      view.toggleSearch();
      expect(dispose).toHaveBeenCalledTimes(i);
    }
  });

  it("찾기 줄이 열린 뷰에 focus() 가 오면 터미널이 아니라 찾기 입력칸이 포커스를 받는다", async () => {
    const view = await attachedView();
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search-input")).not.toBeNull());
    const other = document.createElement("button");
    document.body.append(other);
    other.focus();

    view.focus();
    expect(document.activeElement).toBe(view.root.querySelector(".term-search-input"));
  });

  it("찾기 줄이 열린 뷰에서 포커스가 이미 터미널 본문에 있으면 focus() 는 그 자리를 그대로 둔다", async () => {
    const view = await attachedView();
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search-input")).not.toBeNull());
    const textarea = termOf(view).textarea!;
    textarea.focus();

    view.focus();
    expect(document.activeElement).toBe(textarea);
  });

  it("찾기 모듈을 읽는 동안 포커스가 다른 요소로 옮겨지면 찾기 줄을 열지 않는다", async () => {
    const view = await attachedView();
    const other = document.createElement("button");
    document.body.append(other);

    view.toggleSearch();
    other.focus();

    await settle();
    expect(view.root.querySelector(".term-search")).toBeNull();
  });

  it("찾기 모듈을 읽는 동안 dispose 되면 찾기 줄과 애드온을 붙이지 않는다", async () => {
    const view = await attachedView();
    const loadAddon = vi.spyOn(termOf(view), "loadAddon");

    view.toggleSearch();
    view.dispose();

    await settle();
    expect(loadAddon.mock.calls.some(([addon]) => addon instanceof SearchAddon)).toBe(false);
    expect(view.root.querySelector(".term-search")).toBeNull();
  });

  it("찾기 입력칸의 키 입력은 스크롤 복원을 취소하지 않고, 터미널의 키 입력은 취소한다", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const view = new TerminalView(host, 7, undefined, 5);
    created.push(view);
    await view.attach();
    expect(restoreOffsetOf(view)).toBe(5);
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search-input")).not.toBeNull());

    view.root.querySelector(".term-search-input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true }));
    expect(restoreOffsetOf(view)).toBe(5);

    termOf(view).textarea!.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true }));
    expect(restoreOffsetOf(view)).toBeNull();
  });

  it("찾기 줄의 Enter 로 찾은 일치는 복원이 걸려 있던 다음 출력 조각이 맨 아래로 되돌리지 않는다", async () => {
    const sent: Parameters<typeof attachTerminal>[1][] = [];
    vi.mocked(attachTerminal).mockImplementationOnce(async (_session, channel) => {
      sent.push(channel);
      return attachBody(`needle target\r\n${"filler\r\n".repeat(60)}`);
    });
    const host = document.createElement("div");
    document.body.appendChild(host);
    const view = new TerminalView(host, 7, undefined, 3);
    created.push(view);
    await view.attach();
    await settle();
    expect(restoreOffsetOf(view)).toBe(3);

    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search-input")).not.toBeNull());
    expect(restoreOffsetOf(view)).toBe(3);
    const term = termOf(view);
    const row = findStep(term, inputOf(view.root), "needle");
    expect(row).toBe(0);

    sent[0].onmessage?.(outputFrame(0, "tail\r\n"));
    await settle();
    const { viewportY } = term.buffer.active;
    expect(viewportY).toBeLessThanOrEqual(row!);
    expect(row!).toBeLessThan(viewportY + term.rows);
  });

  it("뷰를 닫은 뒤 도착한 결과로 다음 파일 페이지를 요청하지 않는다", async () => {
    vi.mocked(attachTerminal).mockResolvedValueOnce(attachBody("", false, 2));
    const view = await attachedView();
    const page = { first: 0, start: 0, total: 2, data: "old" };
    const pending = deferred<typeof page>();
    const read = vi.mocked(readHistoryPage).mockResolvedValue(null).mockReturnValueOnce(pending.promise);
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search")).not.toBeNull());
    findStep(termOf(view), inputOf(view.root), "absent", true);
    expect(read).toHaveBeenCalledOnce();
    view.dispose();
    pending.resolve(page);
    await settle();
    expect(read).toHaveBeenCalledOnce();
  });

  it("dispose 는 열린 찾기 줄의 애드온도 해제한다", async () => {
    const view = await attachedView();
    // xterm 은 loadAddon 때 dispose 를 붙잡으므로 spy 는 여는 것보다 먼저 건다.
    const dispose = vi.spyOn(SearchAddon.prototype, "dispose");
    view.toggleSearch();
    await vi.waitFor(() => expect(view.root.querySelector(".term-search")).not.toBeNull());

    view.dispose();
    expect(dispose).toHaveBeenCalledOnce();
  });
});

function terminalTab(id: number, ptySession: number): Tab {
  return {
    id,
    title: `tab ${id}`,
    kind: { type: "terminal", ptySession, status: { type: "running" }, cwd: "/tmp" },
    notification: "none",
    lastActivityMs: null,
    agentStatus: "idle",
    lastAgentMessage: null,
  };
}

/** 두 pane 짜리 활성 워크스페이스. 왼쪽 pane 은 터미널 하나이고 오른쪽 pane 의 탭은 인자로 받는다. */
function twoPanes(activePane: number, rightTabs: Tab[]): StateSnapshot {
  const right: Pane = { id: 2, activeTab: rightTabs[0]?.id ?? null, tabs: rightTabs };
  const ws: Workspace = {
    id: 1,
    name: "ws",
    rootPath: "/tmp",
    distro: null,
    gitBranch: null,
    gitDirty: null,
    layout: {
      type: "split",
      id: 10,
      direction: "horizontal",
      ratio: 0.5,
      first: { type: "leaf", pane: 1 },
      second: { type: "leaf", pane: 2 },
    },
    panes: { "1": { id: 1, activeTab: 2, tabs: [terminalTab(2, 7)] }, "2": right },
    activePane,
    viewerPane: null,
    agentStatus: "idle",
    lastAgentMessage: null,
  };
  return { revision: 1, state: { revision: 1, nextId: 50, activeWorkspace: 1, workspaces: [ws] } };
}

describe("WorkspaceView 의 활성 pane 에서 찾기", () => {
  let workspace: WorkspaceView | null = null;

  function mountWorkspace(): WorkspaceView {
    const root = document.createElement("div");
    document.body.append(root);
    workspace = new WorkspaceView(root, async () => null, new SwitchTracer(() => undefined));
    return workspace;
  }

  afterEach(() => {
    // 뷰를 해제해야 열린 찾기 줄과 애드온이 정리된다 (빈 워크스페이스 렌더가 모든 터미널 뷰를 dispose 한다).
    workspace?.render({ revision: 99, state: { revision: 99, nextId: 50, activeWorkspace: null, workspaces: [] } });
    workspace = null;
  });

  it("활성 pane 이 빈 pane 이면 찾기 줄을 열지 않고 false 를 돌려준다", () => {
    const view = mountWorkspace();
    view.render(twoPanes(2, []));
    expect(view.toggleActiveTerminalSearch()).toBe(false);
    expect(document.querySelector(".term-search")).toBeNull();
  });

  it("활성 pane 의 살아 있는 터미널에 찾기 줄을 연다", async () => {
    const view = mountWorkspace();
    view.render(twoPanes(1, [terminalTab(4, 8)]));
    expect(view.toggleActiveTerminalSearch()).toBe(true);
    await vi.waitFor(() => expect(document.querySelector('.pane[data-pane-id="1"] .term-search')).not.toBeNull());
  });

});

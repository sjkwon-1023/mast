// @vitest-environment happy-dom
import { describe, expect, it, vi } from "vitest";
import { HistoryView, type HistoryHost } from "./history-view";
import { historyRows } from "./history-rows";
import { LIGHT_THEME } from "./terminal-theme";
import type { HistoryPage } from "./history";

function setup() {
  const root = document.createElement("div");
  const read = vi.fn(async (at: number): Promise<HistoryPage | null> => {
    const start = Math.floor((at < 0 ? 2048 + at : at) / 128) * 128;
    const data = Array.from({ length: 128 }, (_, i) => "\nline " + (start + i)).join("\r");
    return { first: 0, start, total: 2048, data };
  });
  const host: HistoryHost = { read, root, liveRows: () => 512, live: vi.fn(), error: vi.fn() };
  return { root, read, view: new HistoryView(host), host };
}

describe("터미널의 파일 스크롤", () => {
  it("처음에는 조회하지 않고 Home과 임의 위치에서 필요한 페이지만 읽고 이웃을 재사용한다", async () => {
    const { root, read, view, host } = setup();
    const rows = () => root.querySelectorAll("[data-row]");
    expect(read).not.toHaveBeenCalled();
    await view.go(0);
    expect(rows()).toHaveLength(256);
    expect(root.textContent).toMatch(/^line 0\nline 1\n/);
    expect(read.mock.calls).toEqual([[0], [128]]);
    await view.go(1024);
    expect(rows()).toHaveLength(384);
    expect(root.textContent).toMatch(/^line 896\n/);
    read.mockClear();
    await view.go(1152);
    expect(read.mock.calls).toEqual([[1280]]);
    expect(rows()).toHaveLength(384);
    expect(root.textContent).toMatch(/^line 1024\n/);
    view.key("End");
    expect(rows()).toHaveLength(0);
    expect(host.live).toHaveBeenCalledWith(0, 0);
    expect(host.error).not.toHaveBeenCalled();
  });

  it("양쪽으로 페이지를 옮겨도 겹치는 행은 DOM에서 떼지 않는다", async () => {
    const { root, view } = setup();
    await view.go(300);
    const row = root.querySelector('[data-row="300"]')!;
    const records: MutationRecord[] = [];
    const observer = new MutationObserver(batch => records.push(...batch));
    observer.observe(row.parentNode!, { childList: true });
    await view.go(390);
    await view.go(300);
    records.push(...observer.takeRecords());
    expect(records.some(record => [...record.removedNodes].includes(row))).toBe(false);
    expect(root.querySelector('[data-row="300"]')).toBe(row);
    expect(root.textContent?.split("\n")).toEqual(Array.from({ length: 384 }, (_, n) => "line " + (128 + n)));
    observer.disconnect();
    view.close();
  });

  it("탭을 숨기면 행 DOM을 놓고 복귀할 때 읽던 위치를 다시 연다", async () => {
    const { root, read, view } = setup();
    await view.go(0);
    // happy-dom은 배치 계산이 없으므로 각 행에 실제와 같은 위치를 준다.
    root.querySelectorAll("[data-row]").forEach((row, i) => {
      Object.defineProperties(row, { offsetTop: { value: i * 16 }, offsetHeight: { value: 16 } });
    });
    root.querySelector(".history-viewport")!.scrollTop = 48 * 16;
    view.output();
    expect(view.row).toBe(48);
    view.hide();
    expect(view.row).toBe(48);
    expect(root.children).toHaveLength(0);
    read.mockClear();
    view.show();
    await vi.waitFor(() => expect(view.active).toBe(true));
    expect(read).toHaveBeenCalledWith(48);
  });

  it("상대 위치 복원은 서버가 앞서도 마지막으로 그린 행에서 거꾸로 센다", async () => {
    const { root, view, read, host } = setup();
    view.output(1050);
    await view.go(-700);
    expect(read.mock.calls[0]).toEqual([350]);
    expect(root.querySelector('[data-row="350"]')?.textContent).toBe("line 350");
    expect(host.error).not.toHaveBeenCalled();
  });

  it("읽는 도중 닫은 탭에 늦은 응답을 붙이지 않는다", async () => {
    const { root, view } = setup();
    const pending = view.go(0);
    view.close();
    await pending;
    expect(root.children).toHaveLength(0);
  });

  it("짧은 출력은 기본 스크롤로 처리하고 읽기 오류는 알린다", async () => {
    const { view, read, host } = setup();
    read.mockResolvedValueOnce(null).mockRejectedValueOnce(new Error("I/O"));
    await view.go(0);
    expect(host.live).toHaveBeenCalledWith(512, 0);
    await view.go(0);
    expect(host.error).toHaveBeenCalledOnce();
    expect(view.active).toBe(false);
  });

  it("페이지 상한을 넘긴 응답은 DOM으로 만들지 않는다", () => {
    expect(() => historyRows({ first: 0, start: 0, total: 129, data: "\r".repeat(128) })).toThrow("Too many rows");
  });

  it("SGR과 실제 줄바꿈을 보존하고 HTML은 글자로만 표시한다", () => {
    const data = "\x1b[31m한글\r계속\r\n\x1b[38;2;1;2;3m색\x1b[m<b>x</b>\r\n";
    const rows = historyRows({ first: 0, start: 8, total: 12, data }, LIGHT_THEME);
    expect(rows.map(row => row.textContent)).toEqual(["한글", "계속", "색<b>x</b>", ""]);
    expect(rows.map(row => row.className)).toEqual(["", "", "hard-break", "hard-break"]);
    expect(rows[1].firstElementChild?.getAttribute("style")).toContain(LIGHT_THEME.red);
    expect(rows[2].firstElementChild?.getAttribute("style")).toContain("rgb(1, 2, 3)");
    expect(rows[2].querySelector("b")).toBeNull();
  });
});

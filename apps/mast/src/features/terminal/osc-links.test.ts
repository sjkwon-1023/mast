// @vitest-environment happy-dom

import { beforeEach, describe, expect, it, vi } from "vitest";
import { Terminal, type ILink, type ILinkProvider } from "@xterm/xterm";

const h = vi.hoisted(() => ({
  openUrl: vi.fn(async (_url: string) => undefined),
  openFile: vi.fn(async (_session: number, _path: string) => undefined),
  writeStdin: vi.fn(async (_session: number, _data: string) => undefined),
}));

vi.mock("../../infrastructure/backend", () => ({
  writeStdin: h.writeStdin,
  openUrl: h.openUrl,
  presentTerminalPath: h.openFile,
  readHistoryPage: vi.fn(async (_, at: number) => at === 0
    ? { first: 0, start: 0, total: 700, data: "see https://github.\rcom/sjkwon-1023/mast \x1b[32msrc/\x1b[0mapp.ts:8\r\nnext" }
    : { first: 0, start: 3, total: 700, data: "\nmore" }),
  attachTerminal: vi.fn(async () => attachBody()),
  resizeTerminal: vi.fn(async () => undefined),
  detachTerminal: vi.fn(async () => undefined),
  ackOutput: vi.fn(async () => undefined),
  logLine: vi.fn(async () => undefined),
}));

vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage: ((chunk: ArrayBuffer | Uint8Array) => void) | undefined;
  },
}));

import { TerminalView } from "./view";
import { attachBody, termOf } from "../../test-helpers";

async function linksOf(term: Terminal, providerIndex: number): Promise<ILink[]> {
  // 실제 브라우저 번들의 OSC 8 제공자와 일반 URL 제공자를 각각 실행한다.
  const core = (term as unknown as {
    _core: { _linkProviderService: { linkProviders: ILinkProvider[] } };
  })._core;
  return new Promise((resolve) => {
    core._linkProviderService.linkProviders[providerIndex].provideLinks(1, (links) => resolve(links ?? []));
  });
}

const URL = "https://github.com/sjkwon-1023/mast/releases/tag/v0.3.36";

async function write(term: Terminal, data: string): Promise<void> {
  await new Promise<void>((resolve) => term.write(data, resolve));
}

describe("터미널 링크를 기본 브라우저로 열기", () => {
  beforeEach(() => h.openUrl.mockClear());

  it("파일의 접힌 URL과 색이 섞인 경로도 실시간과 같은 클릭 규칙을 쓴다", async () => {
    const rects = vi.spyOn(Range.prototype, "getClientRects").mockImplementation(function (this: Range) {
      return [new DOMRect(this.toString().startsWith("https:") ? 10 : 30, 0, 15, 12)] as unknown as DOMRectList;
    });
    const view = new TerminalView(document.body, 7, undefined, { row: 0 });
    try {
      await view.attach();
      const row = await vi.waitFor(() => {
        const el = view.root.querySelector<HTMLElement>('[data-row="1"]');
        expect(el).not.toBeNull();
        return el!;
      });
      const send = (type: string, clientX: number, ctrlKey = false) =>
        row.dispatchEvent(new MouseEvent(type, { clientX, clientY: 4, ctrlKey, bubbles: true }));
      const first = row.firstChild;
      send("mousemove", 35);
      expect(row.parentElement?.title).toBe("src/app.ts");
      expect(row.firstChild).toBe(first);
      send("click", 5);
      expect(h.openUrl).not.toHaveBeenCalled();
      send("click", 12);
      expect(h.openUrl).toHaveBeenCalledExactlyOnceWith("https://github.com/sjkwon-1023/mast");
      send("click", 35);
      expect(h.openFile).not.toHaveBeenCalled();
      send("click", 35, true);
      expect(h.openFile).toHaveBeenCalledExactlyOnceWith(7, "src/app.ts");
      row.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, buttons: 1 }));
      send("click", 12);
      expect(h.openUrl).toHaveBeenCalledOnce();
    } finally {
      rects.mockRestore();
      view.dispose();
      view.root.remove();
    }
  });

  for (const kind of ["osc", "plain"] as const) {
    it(`${kind} 링크는 경고창이나 window.open 없이 openUrl로 전달한다`, async () => {
      const host = document.createElement("div");
      document.body.appendChild(host);
      const view = new TerminalView(host, 7);
      const confirm = vi.fn();
      vi.stubGlobal("confirm", confirm);
      const popup = vi.spyOn(window, "open");
      try {
        await view.attach();
        const term = termOf(view);
        await write(term, kind === "osc" ? `\x1b]8;;${URL}\x07릴리즈\x1b]8;;\x07` : URL);
        const links = await linksOf(term, kind === "osc" ? 0 : 1);
        expect(links).toHaveLength(1);
        links[0].activate(new MouseEvent("click"), links[0].text);
        expect(h.openUrl).toHaveBeenCalledExactlyOnceWith(URL);
        expect(confirm).not.toHaveBeenCalled();
        expect(popup).not.toHaveBeenCalled();
      } finally {
        view.dispose();
        host.remove();
        vi.unstubAllGlobals();
        popup.mockRestore();
      }
    });
  }

  it("OSC 8도 HTTP(S) 제한과 TUI 마우스 모드 검사를 따른다", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const view = new TerminalView(host, 7);
    try {
      await view.attach();
      const term = termOf(view);
      await write(term, "\x1b]8;;file:///C:/test.txt\x07파일\x1b]8;;\x07");
      expect(await linksOf(term, 0)).toEqual([]);
      await write(term, `\r\x1b[2K\x1b]8;;${URL}\x07릴리즈\x1b]8;;\x07\x1b[?1000h`);
      const links = await linksOf(term, 0);
      expect(links).toHaveLength(1);
      links[0].activate(new MouseEvent("click"), links[0].text);
      expect(h.openUrl).not.toHaveBeenCalled();
    } finally {
      view.dispose();
      host.remove();
    }
  });
});

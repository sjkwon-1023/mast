import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "../../infrastructure/backend";
import type { ViewerKind, ViewerView } from "../viewers/viewer-view";
import { isWindowHidden, onWindowHiddenChange } from "../../infrastructure/window-visibility";
import { browserEnabled } from "./settings";

interface Page { tab: number; url: string; title: string; loading: boolean; error: string | null }
let nextOwner = 0;

/** 주소창 입력에 스킴이 없으면 붙인다 — localhost 와 IP 는 http, 나머지는 https.
 *  허용 여부는 정하지 않는다: 거부와 그 사유는 백엔드(`normalize_url`) 몫이고 상태 줄에 뜬다. */
export function addressUrl(input: string): string {
  const text = input.trim();
  if (text === "" || /^[a-z][a-z0-9+.-]*:\/\//i.test(text)) return text;
  const host = text.split(/[/?#]/, 1)[0];
  const local = /^(localhost|\d{1,3}(\.\d{1,3}){3}|\[[0-9a-f:]+\])(:\d+)?$/i.test(host);
  return `${local ? "http" : "https"}://${text}`;
}

export class BrowserView implements ViewerView {
  readonly root = document.createElement("div");
  private readonly content = document.createElement("div");
  private readonly address = document.createElement("input");
  private readonly status = document.createElement("span");
  private readonly owner = `${Date.now()}-${++nextOwner}`;
  private disposed = false;
  private frame = 0;
  private surfaceRevision = 0;
  private chain: Promise<unknown> = Promise.resolve();
  private observer: ResizeObserver | null = null;
  private dialogs: MutationObserver | null = null;
  private unlisten: (() => void) | null = null;
  private unlistenFocus: (() => void) | null = null;
  private attached = false;
  private lastBounds: string | null = null;
  private unwatchWindow: (() => void) | null = null;

  constructor(parent: HTMLElement, private readonly tab: number, kind: ViewerKind) {
    const url = kind.type === "browser" ? kind.url : "";
    this.root.className = "browser-view";
    parent.append(this.root);
    if (!browserEnabled()) {
      this.root.classList.add("browser-off");
      this.root.textContent = `Browser is disabled in settings. Saved URL: ${url || "(empty tab)"}`;
      return;
    }
    const toolbar = document.createElement("form");
    toolbar.className = "browser-toolbar";
    // type=url 의 기본 검증은 스킴 없는 입력(`google.com`)의 Enter 를 submit 없이 조용히 막는다.
    toolbar.setAttribute("novalidate", "");
    this.address.type = "url";
    this.address.placeholder = "http://localhost:3000";
    this.address.setAttribute("aria-label", "Browser address");
    this.address.value = url;
    for (const [label, name, action] of [["←", "Back", "back"], ["→", "Forward", "forward"], ["↻", "Reload", "reload"], ["✕", "Stop", "stop"]]) {
      const button = document.createElement("button");
      button.type = "button"; button.textContent = label; button.title = name;
      button.setAttribute("aria-label", name);
      button.addEventListener("click", () => this.request(action));
      toolbar.append(button);
    }
    // 입력칸 하나뿐인 form 이라 Enter 가 submit 이 된다 — 별도 Go 버튼은 두지 않는다.
    toolbar.append(this.address);
    const external = document.createElement("button"); external.type = "button"; external.textContent = "↗"; external.title = "Open in external browser";
    external.addEventListener("click", () => { void openUrl(addressUrl(this.address.value)).catch(e => this.showError(e)); });
    toolbar.append(external);
    toolbar.addEventListener("submit", e => { e.preventDefault(); this.request("navigate", addressUrl(this.address.value)); });
    this.content.className = "browser-content";
    this.status.className = "browser-status";
    this.status.setAttribute("role", "status");
    this.status.hidden = true;
    this.root.append(toolbar, this.status, this.content);
    this.observer = new ResizeObserver(() => this.schedule());
    this.observer.observe(this.content);
    this.dialogs = new MutationObserver(() => this.schedule());
    this.dialogs.observe(document.body, {subtree: true, attributes: true, attributeFilter: ["open"]});
    document.addEventListener("visibilitychange", this.schedule);
    window.addEventListener("resize", this.schedule);
    void listen<Page>("browser-changed", ({payload}) => {
      if (payload.tab !== tab || this.disposed) return;
      this.showPage(payload);
    }).then(unlisten => { if (this.disposed) unlisten(); else this.unlisten = unlisten; }).catch(e => this.showError(e));
    void listen<number>("browser-address-focus", ({payload}) => { if (payload === tab) { this.address.focus(); this.address.select(); } })
      .then(stop => { if (this.disposed) stop(); else this.unlistenFocus = stop; }).catch(e => this.showError(e));
    this.unwatchWindow = onWindowHiddenChange(this.schedule);
    this.schedule();
  }
  private showError(error: unknown): void {
    if (!this.disposed) this.showStatus(typeof error === "object" && error !== null && "message" in error ? String(error.message) : String(error), true);
  }
  private showPage(page: Page): void {
    if (document.activeElement !== this.address) this.address.value = page.url;
    this.showStatus(page.error ?? (page.loading ? "Loading…" : ""), page.error !== null);
  }
  // 제목은 탭바가 이미 보여 주므로, 상태 줄은 로딩·오류가 있을 때만 자리를 차지한다.
  private showStatus(message: string, error: boolean): void {
    this.status.textContent = message;
    this.status.title = message;
    this.status.hidden = message === "";
    this.status.classList.toggle("error", error);
  }
  private request(action: string, url?: string): void {
    void this.chain.then(() => invoke("browser_request", {request: {action, tab: this.tab, url}})).catch(e => this.showError(e));
  }
  private schedule = (): void => {
    if (this.disposed || this.frame) return;
    this.frame = requestAnimationFrame(() => { this.frame = 0; this.sync(); });
  };
  private sync(): void {
    const rect = this.content.getBoundingClientRect();
    const visible = !isWindowHidden() && !document.hidden && !document.querySelector("dialog[open]") && rect.width >= 1 && rect.height >= 1;
    if (!visible && !this.attached && this.lastBounds === null) return;
    const bounds = visible ? {x: rect.x, y: rect.y, width: rect.width, height: rect.height} : null;
    const signature = JSON.stringify(bounds);
    if (signature === this.lastBounds) return;
    this.lastBounds = signature;
    const revision = ++this.surfaceRevision;
    if (!visible) {
      this.attached = false;
      void invoke<Page | null>("browser_surface", {tab: this.tab, owner: this.owner, bounds: null})
        .catch(e => {
          if (revision !== this.surfaceRevision) return;
          // 숨김이 적용됐는지 모르므로 다음 sync 가 숨김이든 같은 크기의 재표시든 다시 보내게 한다.
          this.attached = true;
          this.lastBounds = null;
          this.showError(e);
        });
      return;
    }
    this.chain = this.chain.then(async () => {
      if (this.disposed || revision !== this.surfaceRevision) return;
      const page = await invoke<Page | null>("browser_surface", {tab: this.tab, owner: this.owner, bounds});
      if (revision === this.surfaceRevision) this.attached = visible;
      if (page && !this.disposed) this.showPage(page);
    }).catch(e => {
      if (revision !== this.surfaceRevision) return;
      this.lastBounds = null;
      this.showError(e);
    });
  }
  update(kind: ViewerKind): void {
    if (kind.type === "browser" && document.activeElement !== this.address) this.address.value = kind.url;
    if (browserEnabled()) this.schedule();
  }
  flushScroll(): void {}
  focus(): void { this.address.focus(); }
  dispose(): void {
    this.disposed = true;
    this.surfaceRevision++;
    cancelAnimationFrame(this.frame);
    this.observer?.disconnect(); this.dialogs?.disconnect(); this.unlisten?.(); this.unlistenFocus?.(); this.unwatchWindow?.();
    document.removeEventListener("visibilitychange", this.schedule);
    window.removeEventListener("resize", this.schedule);
    if (browserEnabled()) void invoke("browser_surface", {tab: this.tab, owner: this.owner, bounds: null}).catch(e => console.error("browser hide failed", e));
    this.root.remove();
  }
}

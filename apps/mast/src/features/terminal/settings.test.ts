// @vitest-environment node
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import type { ITheme } from "@xterm/xterm";
import { afterEach, describe, expect, it } from "vitest";

import type { UiSettings } from "../../infrastructure/backend";
import { applyTerminalSettings, terminalViewOptions } from "./settings";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../../..");
const read = (path: string) => readFileSync(resolve(repo, path), "utf8");

// styles.css 의 두 루트 블록(dark 기본, light 표식)을 변수 이름 → 값으로 읽는다.
const styles = read("apps/mast/src/app/styles.css");
function rootVariables(block: RegExp): Map<string, string> {
  const match = block.exec(styles);
  if (match === null) throw new Error("styles.css has no matching root block");
  return new Map([...match[1].matchAll(/--([\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
}
const DARK_ROOT = rootVariables(/:root\s*\{([^}]*)\}/);
const LIGHT_ROOT = rootVariables(/:root\[data-theme="light"\]\s*\{([^}]*)\}/);

function boot(theme: "light" | null): void {
  applyTerminalSettings({
    fontFamily: null,
    fontSize: null,
    highlightLanguages: null,
    log: null,
    remote: null,
    showTabIds: null,
    macOptionIsMeta: false,
    theme,
  } satisfies UiSettings);
}

function palette(): ITheme {
  return terminalViewOptions(false).theme;
}

function color(theme: ITheme, key: keyof ITheme): string {
  const value = theme[key];
  if (typeof value !== "string") throw new Error(`palette has no color for ${String(key)}`);
  return value;
}

// WCAG 2.x 상대 휘도와 대비 비율. 라이트 팔레트의 가독성 기준을 값으로 고정한다.
function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((offset) => {
    const channel = Number.parseInt(hex.slice(offset, offset + 2), 16) / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

// 셸 시작 색: `\033]10;#fg\033\\\033]11;#bg\033\\` 를 스크립트 소스 텍스트 그대로 만든다.
function shellOsc(fg: string, bg: string): string {
  return "\\033]10;#" + fg.slice(1) + "\\033\\\\\\033]11;#" + bg.slice(1) + "\\033\\\\";
}

// Rust 색 질의 응답: `\x1b]10;rgb:cc cc/…\x1b\\` 의 4자리 컴포넌트는 8비트 값을 두 번 쓴 것이다.
function rgbReply(code: number, hex: string): string {
  const parts = [hex.slice(1, 3), hex.slice(3, 5), hex.slice(5, 7)].map((byte) => byte.repeat(2));
  return "\\x1b]" + code + ";rgb:" + parts.join("/") + "\\x1b\\\\";
}

const DARK_PALETTE = {
  foreground: "#cccccc",
  background: "#1e1e1e",
  cursor: "#cccccc",
  selectionBackground: "#264f78",
  black: "#000000",
  red: "#cd3131",
  green: "#0dbc79",
  yellow: "#e5e510",
  blue: "#2472c8",
  magenta: "#bc3fbc",
  cyan: "#11a8cd",
  white: "#e5e5e5",
  brightBlack: "#666666",
  brightRed: "#f14c4c",
  brightGreen: "#23d18b",
  brightYellow: "#f5f543",
  brightBlue: "#3b8eea",
  brightMagenta: "#d670d6",
  brightCyan: "#29b8db",
  brightWhite: "#e5e5e5",
};

const BASE_COLORS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const;
const BRIGHT_COLORS = [
  "brightBlack",
  "brightRed",
  "brightGreen",
  "brightYellow",
  "brightBlue",
  "brightMagenta",
  "brightCyan",
  "brightWhite",
] as const;

describe("terminal palette by boot theme", () => {
  afterEach(() => boot(null));

  it("keeps the dark palette byte-for-byte when the theme is absent or null", () => {
    boot(null);
    expect(palette()).toMatchObject(DARK_PALETTE);
    expect(Object.keys(palette()).sort()).toEqual(Object.keys(DARK_PALETTE).sort());
  });

  it("selects the light palette only for the light boot theme", () => {
    boot("light");
    expect(palette()).toMatchObject({
      foreground: "#24292f",
      background: "#ffffff",
      cursor: "#24292f",
      cursorAccent: "#ffffff",
      selectionBackground: "#b6d7ff",
      black: "#24292f",
      brightWhite: "#8c959f",
    });
  });

  it("returns a fresh copy so a caller cannot change the shared palette", () => {
    boot("light");
    const mutated = palette();
    mutated.background = "#000000";
    expect(palette().background).toBe("#ffffff");
  });

  it("keeps the light text and the eight base colors at 4.5:1 or more on the white background", () => {
    boot("light");
    const theme = palette();
    const background = color(theme, "background");
    expect(contrast(color(theme, "foreground"), background)).toBeGreaterThanOrEqual(4.5);
    for (const key of BASE_COLORS) {
      expect(contrast(color(theme, key), background), key).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the bright eight colors at 3:1 or more on the white background", () => {
    boot("light");
    const theme = palette();
    for (const key of BRIGHT_COLORS) {
      expect(contrast(color(theme, key), color(theme, "background")), key).toBeGreaterThanOrEqual(3);
    }
  });

  it("keeps the character under the block cursor (cursorAccent) at 4.5:1 or more on the cursor", () => {
    boot("light");
    const theme = palette();
    expect(contrast(color(theme, "cursorAccent"), color(theme, "cursor"))).toBeGreaterThanOrEqual(4.5);
  });
});

describe("terminal theme sync contract", () => {
  // 3자 동기화: 두 셸 시작 색, sink.rs 의 OSC 10/11 응답, 프론트 팔레트의 fg/bg 가 테마별로 같아야 한다.
  const wslLaunch = read("scripts/wsl/launch.sh");
  const macLaunch = read("scripts/macos/launch.sh");
  const sink = read("apps/mast/src-tauri/src/sink.rs");
  const themes = {
    dark: { fg: DARK_PALETTE.foreground, bg: DARK_PALETTE.background },
    light: { fg: "#24292f", bg: "#ffffff" },
  } as const;

  for (const name of ["dark", "light"] as const) {
    const { fg, bg } = themes[name];

    it(`${name}: both shell launch scripts start with the same OSC 10/11 colors as the palette`, () => {
      expect(wslLaunch).toContain(shellOsc(fg, bg));
      expect(macLaunch).toContain(shellOsc(fg, bg));
    });

    it(`${name}: sink.rs answers OSC 10/11 with the same colors as the palette`, () => {
      expect(sink).toContain(rgbReply(10, fg));
      expect(sink).toContain(rgbReply(11, bg));
    });

    it(`${name}: the palette and the rendered terminal agree on fg and bg`, () => {
      boot(name === "light" ? "light" : null);
      expect(color(palette(), "foreground")).toBe(fg);
      expect(color(palette(), "background")).toBe(bg);
    });

    it(`${name}: the app surface --bg in styles.css is the palette background`, () => {
      boot(name === "light" ? "light" : null);
      const surface = name === "light" ? LIGHT_ROOT : DARK_ROOT;
      expect(surface.get("bg")).toBe(color(palette(), "background"));
    });
  }
});

// 값을 `rgb(r g b / a%)` 로 읽는다. 반투명 토큰은 바탕 위에 합성해 실제 칠해지는 색으로 대조한다.
function composite(value: string, backdrop: string): string {
  const match = /^rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)%\)$/.exec(value);
  if (match === null) throw new Error(`not a translucent rgb token: ${value}`);
  const alpha = Number(match[4]) / 100;
  const channels = [1, 2, 3].map((i) => {
    const under = Number.parseInt(backdrop.slice(i * 2 - 1, i * 2 + 1), 16);
    return Math.round(Number(match[i]) * alpha + under * (1 - alpha)).toString(16).padStart(2, "0");
  });
  return "#" + channels.join("");
}

describe("styles.css light surface", () => {
  const DARK_VALUES = {
    bg: "#1e1e1e",
    "bg-panel": "#252526",
    fg: "#d4d4d4",
    "fg-muted": "#8a8a8a",
    border: "#3c3c3c",
    hover: "#3c3c3c",
    accent: "#007acc",
    error: "#f48771",
    warn: "#d7a55b",
    "warn-bg": "#332b16",
    tint: "rgb(255 255 255 / 6%)",
    "accent-soft": "rgb(0 122 204 / 18%)",
    "diff-add-fg": "#a8ddb5",
    "diff-add-bg": "#244032",
    "diff-del-fg": "#f2b0ad",
    "diff-del-bg": "#482b2d",
    "diff-meta": "#9cbdda",
  };

  it("keeps every dark :root value exactly as it was before the light surface", () => {
    for (const [name, value] of Object.entries(DARK_VALUES)) {
      expect(DARK_ROOT.get(name), name).toBe(value);
    }
  });

  it("gives the light surface a value for every variable the dark surface defines", () => {
    expect([...DARK_ROOT.keys()].filter((name) => !LIGHT_ROOT.has(name))).toEqual([]);
  });

  it("keeps the light text and accent colors at 4.5:1 or more on the page and panel backgrounds", () => {
    const bg = LIGHT_ROOT.get("bg")!;
    const panel = LIGHT_ROOT.get("bg-panel")!;
    for (const name of ["fg", "fg-muted", "accent", "error", "warn"]) {
      const text = LIGHT_ROOT.get(name)!;
      expect(contrast(text, bg), `--${name} on --bg`).toBeGreaterThanOrEqual(4.5);
      expect(contrast(text, panel), `--${name} on --bg-panel`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the text drawn over the hover background at 4.5:1 or more", () => {
    const hover = LIGHT_ROOT.get("hover")!;
    for (const name of ["fg", "fg-muted", "accent", "error", "warn"]) {
      expect(contrast(LIGHT_ROOT.get(name)!, hover), `--${name} on --hover`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the text on the colors moved into tokens at 4.5:1 or more", () => {
    const v = (name: string) => LIGHT_ROOT.get(name)!;
    const bg = v("bg");
    const panel = v("bg-panel");
    const pairs: [string, string, string][] = [
      ["diff added text on its background", v("diff-add-fg"), v("diff-add-bg")],
      ["diff removed text on its background", v("diff-del-fg"), v("diff-del-bg")],
      ["diff meta on the page", v("diff-meta"), bg],
      ["diff meta on the panel", v("diff-meta"), panel],
      ["text on the warning banner", v("fg"), v("warn-bg")],
      ["text on the selected notepad scope", v("fg"), composite(v("accent-soft"), bg)],
      ["muted text on the selected notepad scope", v("fg-muted"), composite(v("accent-soft"), bg)],
      ["text on the pairing notice", v("fg"), composite(v("tint"), panel)],
      ["page text on the warning tab badge", bg, v("warn")],
      ["white text on the accent selected row (kept literal)", "#ffffff", v("accent")],
    ];
    for (const [label, text, background] of pairs) {
      expect(contrast(text, background), label).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the border color out of text backgrounds: only the scrollbar thumb and the splitter use it", () => {
    // 글자 밑에 --border 를 깔면 라이트 표면에서 글자 대비가 무너진다 (hover 는 --hover 를 쓴다). 남은 두 곳은 글자가 없다.
    const filled = cssRules(styles)
      .filter((rule) => rule.declarations.some((d) => /^background:\s*var\(--border\)$/.test(d)))
      .flatMap((rule) => rule.selectors);
    expect(filled.sort()).toEqual([".splitter", "::-webkit-scrollbar-thumb"]);
  });
});

// 설치된 구문 강조 light 스타일(highlight.js github.css)을 읽는다. 패키지를 올리면 이 파일이 새 색으로 다시 검사된다.
const highlightLightStyle = readFileSync(resolve(here, "../../../node_modules/highlight.js/styles/github.css"), "utf8");

describe("syntax highlight colors on the light surface", () => {
  const LIGHT_PREFIX = ':root[data-theme="light"] ';

  // styles.css 가 light 표식 아래에서 덮는 토큰: 선택자(접두사 없이) → 색.
  const overrides = new Map<string, string>();
  for (const rule of cssRules(styles)) {
    const color = colorOf(rule.declarations);
    if (color === undefined) continue;
    for (const selector of rule.selectors) {
      if (selector.startsWith(LIGHT_PREFIX)) overrides.set(selector.slice(LIGHT_PREFIX.length), color);
    }
  }

  it("keeps every github.css text color at 4.5:1 or more on the light background, or overrides that token", () => {
    const background = LIGHT_ROOT.get("bg")!;
    const checked: string[] = [];
    for (const rule of cssRules(highlightLightStyle)) {
      const color = colorOf(rule.declarations);
      if (color === undefined) continue;
      for (const selector of rule.selectors) {
        checked.push(selector);
        if (contrast(color, background) >= 4.5) continue;
        const override = overrides.get(selector);
        expect(override, `${selector} is ${color} (under 4.5:1) and styles.css does not override it`).toBeDefined();
        expect(contrast(override!, background), `${selector} override ${override}`).toBeGreaterThanOrEqual(4.5);
      }
    }
    // 파싱이 빈 목록을 내며 통과하지 않도록, 실제로 읽힌 토큰을 확인한다.
    expect(checked).toContain(".hljs-built_in");
    expect(checked).toContain(".hljs-keyword");
  });
});

// 주석을 뺀 규칙 목록. 두 파일(styles.css·github.css)은 중첩 없는 단순한 `선택자 { 선언 }` 형태다.
function cssRules(source: string): { selectors: string[]; declarations: string[] }[] {
  const bare = source.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...bare.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((match) => ({
    selectors: match[1].split(",").map((s) => s.trim()).filter(Boolean),
    declarations: match[2].split(";").map((d) => d.trim()).filter(Boolean),
  }));
}

function colorOf(declarations: string[]): string | undefined {
  for (const declaration of declarations) {
    const match = /^color:\s*(#[0-9a-fA-F]{6})$/.exec(declaration);
    if (match !== null) return match[1];
  }
  return undefined;
}

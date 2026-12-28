// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import type { ITheme } from "@xterm/xterm";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { UiSettings } from "../../infrastructure/backend";
import { applyTerminalSettings, terminalViewOptions } from "./settings";

import { loadAppStyles } from "../../../tests/app-styles";
import { applyThemeMarker } from "../../shared/theme";

loadAppStyles();
afterEach(() => { delete document.documentElement.dataset.theme; });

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

describe("앱과 터미널의 배경색", () => {
  it.each([null, "light"] as const)("%s 테마에서 두 배경색이 일치한다", (theme) => {
    boot(theme);
    applyThemeMarker({ theme });
    expect(getComputedStyle(document.body).backgroundColor).toBe(palette().background);
  });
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
  beforeEach(() => applyThemeMarker({ theme: "light" }));
  const light = (name: string) => getComputedStyle(document.documentElement).getPropertyValue("--" + name);

  it("keeps the light text and accent colors at 4.5:1 or more on the page and panel backgrounds", () => {
    const bg = light("bg");
    const panel = light("bg-panel");
    for (const name of ["fg", "fg-muted", "accent", "error", "warn"]) {
      const text = light(name);
      expect(contrast(text, bg), `--${name} on --bg`).toBeGreaterThanOrEqual(4.5);
      expect(contrast(text, panel), `--${name} on --bg-panel`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the text drawn over the hover background at 4.5:1 or more", () => {
    const hover = light("hover");
    for (const name of ["fg", "fg-muted", "accent", "error", "warn"]) {
      expect(contrast(light(name), hover), `--${name} on --hover`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("keeps the text on the colors moved into tokens at 4.5:1 or more", () => {
    const bg = light("bg");
    const panel = light("bg-panel");
    const pairs: [string, string, string][] = [
      ["diff added text on its background", light("diff-add-fg"), light("diff-add-bg")],
      ["diff removed text on its background", light("diff-del-fg"), light("diff-del-bg")],
      ["diff meta on the page", light("diff-meta"), bg],
      ["diff meta on the panel", light("diff-meta"), panel],
      ["text on the warning banner", light("fg"), light("warn-bg")],
      ["text on the selected notepad scope", light("fg"), composite(light("accent-soft"), bg)],
      ["muted text on the selected notepad scope", light("fg-muted"), composite(light("accent-soft"), bg)],
      ["text on the pairing notice", light("fg"), composite(light("tint"), panel)],
      ["page text on the warning tab badge", bg, light("warn")],
      ["white text on the accent selected row (kept literal)", "#ffffff", light("accent")],
    ];
    for (const [label, text, background] of pairs) {
      expect(contrast(text, background), label).toBeGreaterThanOrEqual(4.5);
    }
  });
});

describe("라이트 테마 구문 강조", () => {
  it("코드 토큰은 배경과 4.5:1 이상 대비된다", () => {
    applyThemeMarker({ theme: "light" });
    const style = document.createElement("style");
    style.textContent = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../../../node_modules/highlight.js/styles/github.css"), "utf8");
    document.head.append(style);
    const token = document.createElement("span");
    document.body.append(token);
    try {
      const background = getComputedStyle(document.body).backgroundColor;
      for (const name of ["keyword", "built_in", "symbol", "string", "comment", "number", "title"]) {
        token.className = "hljs-" + name;
        expect(contrast(getComputedStyle(token).color, background), name).toBeGreaterThanOrEqual(4.5);
      }
    } finally {
      token.remove();
      style.remove();
    }
  });
});

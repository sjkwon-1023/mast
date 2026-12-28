import { IS_MAC } from "../../shared/platform";
import type { ITheme } from "@xterm/xterm";
import { clampFontSize } from "../../shared/font-size";
import type { UiSettings } from "../../infrastructure/backend";

// 두 팔레트의 foreground/background 는 셸 시작 색(scripts/*/launch.sh 의 OSC 10/11)과 sink.rs DARK_REPLY_*·LIGHT_REPLY_*와
// 같아야 한다 (3자 동기화 계약, settings.test.ts 가 대조한다). background 는 styles.css `--bg` 와도 맞춘다.
// 라이트 ANSI 16색은 GitHub Light 의 터미널 팔레트다. 배경 대비는 settings.test.ts 가 고정한다.
const DARK_THEME: ITheme = {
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

const LIGHT_THEME: ITheme = {
  foreground: "#24292f",
  background: "#ffffff",
  cursor: "#24292f",
  // 블록 커서 위의 글자는 배경색이어야 보인다. xterm 기본값(#000000)은 어두운 커서 위에서 글자가 묻힌다.
  cursorAccent: "#ffffff",
  selectionBackground: "#b6d7ff",
  black: "#24292f",
  red: "#cf222e",
  green: "#116329",
  yellow: "#4d2d00",
  blue: "#0969da",
  magenta: "#8250df",
  cyan: "#1b7c83",
  white: "#6e7781",
  brightBlack: "#57606a",
  brightRed: "#a40e26",
  brightGreen: "#1a7f37",
  brightYellow: "#633c01",
  brightBlue: "#218bff",
  brightMagenta: "#a475f9",
  brightCyan: "#3192aa",
  brightWhite: "#8c959f",
};

const DEFAULT_FONT_FAMILY = IS_MAC ? "Menlo, 'SFMono-Regular', monospace" : "Consolas, 'Cascadia Mono', monospace";

const DEFAULT_FONT_SIZE = 13;

// xterm 기본값과 같다. pane 셀 환산(pane-geometry.ts)이 같은 값을 읽도록 여기 한 곳에 둔다.
const TERMINAL_LINE_HEIGHT = 1;

// 줌은 세션 한정이다. baseFontSize는 설정에서 읽은 리셋 기준값을 유지한다.
let fontFamily = DEFAULT_FONT_FAMILY;

let fontSize = DEFAULT_FONT_SIZE;

let baseFontSize = DEFAULT_FONT_SIZE;

// macOS 에서 Option 을 Meta(ESC 접두)로 쓸지 — settings.json `macOptionIsMeta`, 기본 false.
// false 면 Option 은 macOS 문자 입력(예: Option+2 = ™)이다. Windows 는 읽지 않는다.
let macOptionIsMeta = false;

// 부팅 때 받은 테마로 고른 팔레트. 테마는 앱을 다시 시작해야 바뀐다.
let terminalTheme = DARK_THEME;

export interface TerminalFontTarget {
  setFontSize(size: number): void;
}

// 글꼴 변경을 받아야 하는 대상(살아 있는 터미널·기록 뷰와 pane)만 등록한다. 생성자와 dispose에서 등록/해제를 짝지운다.
const liveViews = new Set<TerminalFontTarget>();

export function registerTerminalFontTarget(view: TerminalFontTarget): void {
  liveViews.add(view);
}

export function unregisterTerminalFontTarget(view: TerminalFontTarget): void {
  liveViews.delete(view);
}

export function terminalViewOptions(mac = IS_MAC): {
  scrollback: number;
  fontSize: number;
  fontFamily: string;
  lineHeight: number;
  theme: ITheme;
  macOptionIsMeta?: boolean;
  macOptionClickForcesSelection?: boolean;
} {
  const base = {
    scrollback: 10_000,
    fontSize,
    fontFamily,
    lineHeight: TERMINAL_LINE_HEIGHT,
    theme: { ...terminalTheme },
  };
  if (!mac) return base;
  // 마우스를 추적하는 TUI 안에서도 Option+드래그로 텍스트를 선택할 수 있게 한다
  // (Terminal.app·iTerm2 관례). Windows 는 Shift+드래그가 같은 일을 하고 여기서 바꾸지 않는다.
  return { ...base, macOptionIsMeta, macOptionClickForcesSelection: true };
}

export interface TerminalFont {
  family: string;
  size: number;
  lineHeight: number;
}

/** 지금 적용 중인 글꼴. pane 크기 보고가 viewer 칸 수를 셀 크기로 나눌 때 읽는다. */
export function currentTerminalFont(): TerminalFont {
  return { family: fontFamily, size: fontSize, lineHeight: TERMINAL_LINE_HEIGHT };
}

export function adjustFontSize(delta: number): void {
  applyFontSize(clampFontSize(fontSize + delta));
}

export function resetFontSize(): void {
  applyFontSize(baseFontSize);
}

function applyFontSize(size: number): void {
  if (size === fontSize) return;
  fontSize = size;
  for (const view of liveViews) view.setFontSize(size);
}

// 백엔드가 검증한 설정을 첫 뷰 생성 전에 한 번 적용한다.
export function applyTerminalSettings(settings: UiSettings): void {
  terminalTheme = settings.theme === "light" ? LIGHT_THEME : DARK_THEME;
  if (settings.fontFamily !== null) fontFamily = settings.fontFamily;
  if (settings.macOptionIsMeta !== null) macOptionIsMeta = settings.macOptionIsMeta;
  if (settings.fontSize !== null) {
    fontSize = settings.fontSize;

    baseFontSize = settings.fontSize;
  }
}

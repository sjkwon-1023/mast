import type { ITheme } from "@xterm/xterm";

// 두 팔레트의 foreground/background 는 셸 시작 색(scripts/*/launch.sh 의 OSC 10/11)과 sink.rs DARK_REPLY_*·LIGHT_REPLY_*와
// 같아야 한다 (3자 동기화 계약, settings.test.ts 가 대조한다). background 는 styles.css `--bg` 와도 맞춘다.
// 라이트 ANSI 16색은 GitHub Light 의 터미널 팔레트다. 배경 대비는 settings.test.ts 가 고정한다.
export const DARK_THEME: ITheme = {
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

export const LIGHT_THEME: ITheme = {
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

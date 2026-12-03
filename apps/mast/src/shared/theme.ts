// 루트의 `data-theme="light"` 표식을 CSS(styles.css `:root[data-theme="light"]`)와 구문 강조가 읽는다.
// 터미널 팔레트는 같은 부팅 설정의 `theme` 으로 features/terminal/settings.ts 가 고른다.
// 부팅 때 설정을 받은 뒤 한 번만 세운다. 실행 중에는 바꾸지 않는다 — 테마는 재시작해야 바뀐다.
export function applyThemeMarker(
  settings: { theme?: string | null },
  root: HTMLElement = document.documentElement,
): void {
  if (settings.theme === "light") root.dataset.theme = "light";
}

export function isLightTheme(root: HTMLElement = document.documentElement): boolean {
  return root.dataset.theme === "light";
}

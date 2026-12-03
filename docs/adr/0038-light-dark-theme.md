# ADR-0038: Light and dark theme

- Status: accepted
- Date: 2026-12-03
- Verification: the automated gates in the Verification section. The field checks in
  `docs/WINDOWS-BUILD.md` §10 "Unreleased — theme field verification" have not been run on a
  device, so no item there is recorded as passed.

## Context

mast was dark only. Its app surface, the terminal palette, the shell start colors and the color
query answers were all fixed to the dark palette, so a user who works in a light Windows setup had
no light option. The product wants a light theme without an automatic contrast engine and without
a settings screen (ADR-0023).

The constraint that shapes most decisions: the terminal colors reach the programs running in
it through three paths that must agree. A shell start sequence sets the default colors, mast answers
OSC 10/11 color queries (`sink.rs`), and the xterm palette draws the screen. If they disagree, a TUI
such as Claude Code or Codex reads its own colors from the query and picks the wrong ones.

## Decisions

### 1. Two values, and the dark one stays exactly as it was

`theme` is `"dark"` (default) or `"light"`. An absent key or `null` means dark. Every dark color,
including the ANSI 16 palette and the fg `#cccccc` / bg `#1e1e1e` pair, is unchanged, and a test
pins the dark `:root` values.

Not included: a `system` value (it would need a live change when the OS theme flips, which the
boot-value rule forbids), 16-color overrides from the user, and switching while the app runs.

### 2. The boot value is the theme for the whole run

The value read at boot fixes every surface: the app CSS, the xterm palette, the OSC 10/11 answers
(`sink.rs`), and the colors a new shell starts with (`scripts/wsl/launch.sh` and
`scripts/macos/launch.sh`). `get_ui_settings` returns the boot value even when the file changes,
the same way `browser` and `windowsShell` do. A live shell never receives a color command, because
a TUI that already read its colors would keep them while the screen changed under it.

PowerShell integration scripts emit no start colors, so they are unchanged.

### 3. One root marker, set once

`shared/theme.ts` sets `data-theme="light"` on the document root after the settings arrive, and only
for `theme: "light"`. `styles.css` overrides the `:root` variables under
`:root[data-theme="light"]`, and the syntax highlighter reads the same marker to choose its style.
The terminal palette does not read the marker: `settings.ts` picks it from the `theme` value of the
same boot settings payload. The marker and the palette therefore come from one boot value, and
neither changes while the app runs.

### 4. Light palette and contrast

The light app colors are: bg `#ffffff`, panel `#f3f3f3`, fg `#24292f`, muted `#57606a`, border
`#8c959f`, accent `#005fb8`, error `#a1260d`, warn `#7a4b00`.
The terminal palette is GitHub Light. The block cursor's character color (`cursorAccent`) is the
background `#ffffff`, so the character under the cursor stays readable on the `#24292f` cursor.

Surfaces that draw text on a background that was `--border` in the dark theme (tab, folder row and
button hovers) use their own token, `--hover`. Its dark value is `#3c3c3c`, the same as `--border`,
so the dark screen does not change. Its light value is `#d8dee4`, on which accent text is 4.65:1.
`--border` stays on the scrollbar thumb and the splitter, which draw no text.

Tests in `settings.test.ts` compute the WCAG contrast of each text and background pair from the CSS
and the palette, and fail below the thresholds:

- text and accent colors on both backgrounds, on the hover background, and the moved token pairs
  (diff, warning banner, selected notepad scope, pairing notice), at 4.5:1 or more;
- the block cursor's character on the cursor, at 4.5:1 or more;
- the eight base ANSI colors on the white background at 4.5:1 or more, the eight bright colors at 3:1;
- `--bg` in `styles.css` equals the palette background in both themes.

With these values the lowest text pair is accent text on the hover background at 4.65:1, and the
highest is 14.65:1 (body text on the background, and the cursor character). The lowest base ANSI
color on white is 4.55:1 and the lowest bright color is 3.04:1. Apart from `--hover`, none of these
values needed adjustment.

Colors that stay literal, because they carry the same meaning in both themes or only one theme uses
them: the modal backdrop (`rgb(0 0 0 / 50%)`), the pairing QR's white, the two drop shadows, the
white text on accent-colored selected rows (white on `#005fb8` is 6.3:1, so the value does not vary),
and the `#f66` fallback that is never reached while `--error` is defined.

### 5. No automatic contrast correction

Light colors are not adjusted per user (for example, by a contrast engine that rewrites agent
colors). The user decided this on 2026-12-03: agents' own themes are switched by a question
instead, see ADR-0023's amendment of the same date.

### 6. Syntax highlighting loads one style

The text viewer loads `highlight.js/styles/vs2015.css` in dark and `highlight.js/styles/github.css` in
light, and only the style for the boot theme. The two imports are literal so the build splits each
into its own lazy chunk. A session that never highlights reads neither.

Light does not use `vs.css`: on white, its `#00b0e8` (2.51:1), `#2b91af` (3.64:1) and `#f00`
(4.00:1) tokens fall below 4.5:1.

Light uses `github.css` because every one of its text colors passes 4.5:1 on white except one:
`.hljs-built_in` and `.hljs-symbol` (`#e36209`, 3.49:1). `styles.css` overrides exactly those two
selectors under `:root[data-theme="light"]` with `#b35900` (4.83:1). The override's selector is more
specific than the lazily loaded style's, so it wins whatever the load order.

`settings.test.ts` reads the installed `github.css` and fails when a text color is under 4.5:1 on the
light background and no `styles.css` override of that selector reaches 4.5:1. A package upgrade that
adds a low-contrast token therefore fails the gate instead of shipping.

### 7. First paint: the light surface can follow a dark first frame

The stylesheet paints dark before the settings arrive. The settings come from an async IPC call in
`main.ts`, and the main window is created visible from `tauri.conf.json`. A light user may therefore
see a dark frame at launch, until the marker is set. The same happens each time the page is read
again (Ctrl+Shift+R and the automatic reloads), so the dark first frame is not limited to the first
launch.

The smaller option was chosen, which is to accept the frame and document it. The alternatives were
rejected:

- Setting the marker before the first paint needs the value synchronously, and the only source is
  the async IPC. It would need a Rust initialization script or a programmatic window (a change to
  Rust behavior outside this change), or hiding the page until boot, which turns a failed boot into a
  blank window.

This machine cannot show the screen, so the frame is not measured. It is listed in
`docs/WINDOWS-BUILD.md` §10 for a field check.

### 8. Agents' themes

`mast config set theme` and `reset theme` can switch Claude Code and Antigravity CLI to the same side,
but only after the user answers yes to the question, which is asked when standard input is a
terminal. The mechanism, its limits and the Codex exception are in ADR-0023's amendment of
2026-12-03.

## Consequences

- A light user gets a readable app and terminal after a full restart. Until then the terminal, the
  shell colors and the app stay on the old theme together, by design.
- The dark path has no visual change, and a test pins its values, so a later edit to a dark token
  fails the gate.
- Adding a color now means choosing its token and checking its pairs in both themes; a literal that
  varies by theme belongs in `:root` and `:root[data-theme="light"]`.
- The dark first frame of a light user is a known limit until §10 records the field result.
- If `settings.json` cannot be read while the app runs (for example after a typo), the next reload
  shows the settings error and draws the screen in the default dark theme. The shell start colors and
  the color query answers keep the boot value. Fixing the file and reloading brings the screen back to
  the boot value, which the shell colors and query answers have all along.

## Verification

Automated (the gates on the working tree; the change is not committed yet):

- `settings.test.ts`: the palette selection, the dark palette byte-for-byte, the light contrast
  pairs, the three-way sync of the shell start colors, `sink.rs` and the palette, and `--bg`
  against the palette in both themes, and the dark `:root` values. Also the light syntax colors
  against the installed `github.css` and its one override, and the rule that `--border` is a
  text background nowhere except the scrollbar thumb and the splitter.
- `shared/theme.test.ts`: the marker is set only for `"light"`.
- `view.test.ts`: the highlighter loads only the style for the boot theme. Each case mocks the two
  style files afresh and loads through a fresh module graph, so an earlier case cannot hide a second
  import.
- `config-cli.test.ts`: the `theme` key, the atomic write and the check just before replacement
  (including an agent save that lands during the temporary write), the agent-file rules with `null`
  as a missing key, and the consent flow.
- `test_shells.py`: the start colors follow only the `light` argument, and the shell tests pass with
  a parent environment that carries `MAST`/`MAST_*` markers.

Field checks are the pending items in `docs/WINDOWS-BUILD.md` §10: each surface in light and dark,
the restart rule, the agents' screens and the consent outcomes, the first dark frame, PowerShell mode,
and whether font settings follow `Ctrl+Shift+R`. Items 12–13 (hover and cursor contrast), 14 (the
upgraded install) and 15–16 (the title bar and ended-tab records) are in the same section.

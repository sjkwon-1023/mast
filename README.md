# mast

[![CI](https://github.com/sjkwon-1023/mast/actions/workflows/ci.yml/badge.svg)](https://github.com/sjkwon-1023/mast/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

**A lightweight terminal multiplexer for Windows + WSL2, made for running several coding agents
side by side.** Split panes and tabs, see at a glance which agent is waiting for you, and answer
it from your desk or your phone. A native Apple Silicon build is available too.

![Demo of sending a command from the phone remote to a desktop terminal](docs/image/mast-mobile-command-demo.gif)

## Why mast

- **Light on your machine.** The app process itself stays around 15 MB. Workspaces you are not
  looking at do not keep a screen alive — only their shells keep running — so a long list of
  workspaces costs almost nothing until you open one. The window is drawn by WebView2, which
  Windows lists as separate `msedgewebview2` processes.
- **Know who needs you.** Claude Code, Codex and Antigravity CLI report whether they are running,
  waiting for your input or done. Each workspace card shows the most urgent tab with the agent's
  last message, and Windows notifies you when one starts waiting.
- **Answer from your phone.** Pair a phone on your home network by QR code, then read output and
  type into any tab — an agent or a plain shell.
- **Pick up where you left off.** Close mast and reopen it: workspaces, splits and tabs come back
  in the directories they were in. Press `Up` in a restored tab to get the command that resumes its
  Claude Code, Codex, OpenCode or Antigravity CLI session, or turn on `autoResume` to have agents that
  were still running relaunch by themselves, one tab at a time.
- **Agents can work together.** Inside a mast terminal, `mast ls` lists the tabs in the workspace
  with each tab's agent state, and `mast send` types into another one, so one agent can hand work to
  another. With `mast config set paneRead true`, `mast read` returns the last lines of another tab's
  screen; it stays off until you turn it on. `mast open` and `mast diff` show a file or a Git diff in
  a viewer pane, and `mast layout` reports the panes.
- **One executable.** No installer, no setup wizard. `Ctrl+Shift+R` reloads the window without
  stopping your shells or agents.

## Install on Windows

**You need** Windows 11 (x64 or ARM64) with WebView2, which Windows 11 includes, and WSL2 with a
Linux distribution such as Ubuntu. If WSL is not ready, mast walks you through installing it; the
built-in browser tab works without WSL. A PC without WSL can use
[PowerShell mode](#install-on-windows-without-wsl-powershell-mode) instead.

1. **Set up WSL2** if you have not: run `wsl --install` in an administrator PowerShell, restart
   Windows, then open Ubuntu once and create your Linux user.
   ([Microsoft's guide](https://learn.microsoft.com/en-us/windows/wsl/install))
2. **Install your agents inside WSL** (optional — mast is a fine plain terminal too): Claude Code,
   Codex, Antigravity CLI or OpenCode. For full agent status, also run
   `sudo apt install python3 jq coreutils`.
3. **Install mast.** In PowerShell:

   ```powershell
   irm https://raw.githubusercontent.com/sjkwon-1023/mast/main/scripts/win/install.ps1 | iex
   ```

   This puts `mast.exe` in `%LOCALAPPDATA%\Programs\mast`. Run it once and mast appears in the
   Start menu.

The executable is not code-signed. Installing with the line above avoids the SmartScreen warning.
If you download the exe from the [latest release](https://github.com/sjkwon-1023/mast/releases/latest)
in a browser instead, SmartScreen warns once: choose **More info** → **Run anyway**. With Smart
App Control turned on, Windows blocks the unsigned exe either way.

### Updating

In any mast terminal, run:

```sh
mast update
```

Then quit mast completely and open it again. The sidebar shows your version, and mast tells you
when a newer release is out; it never installs anything on its own.

## Install on Windows without WSL (PowerShell mode)

A PC without WSL can run mast with its terminal tabs in Windows PowerShell. This mode needs Windows 11
x64 and nothing else: no WSL and no Linux distribution. Only x64 is checked for it, and this mode has
not yet been run on a real PC; its device checklist is in [WINDOWS-BUILD.md](docs/WINDOWS-BUILD.md).
In PowerShell:

```powershell
$env:MAST_WINDOWS_SHELL='powershell'; irm https://raw.githubusercontent.com/sjkwon-1023/mast/main/scripts/win/install.ps1 | iex
```

The installer puts `mast.exe` in `%LOCALAPPDATA%\Programs\mast`, installs the hook that reports
Antigravity CLI status, and sets `"windowsShell": "powershell"` in
`%AppData%\app.mast.desktop\settings.json`. Quit mast completely and open it again. New terminal tabs
open Windows PowerShell in your home folder.

**Works:** terminal tabs, splits and workspaces. A tab goes back to its folder after a restart when
the folder is on a drive letter (`C:\...`). The Antigravity CLI card shows running and idle, and
`mast update` in a PowerShell tab installs the latest version. A restored tab prints the
`agy --conversation <id>` command that reopens its last Antigravity CLI conversation; add
`"autoResume": true` to `settings.json` to have conversations that were still open at quit reopen by
themselves.

**Does not work:** Claude Code, Codex and OpenCode status; Windows notifications (Antigravity CLI has
no "waiting for you" signal, so it never notifies in this mode); the **Changes** viewer, the folder
browser and Ctrl+click on file paths; `mast ls`, `send`, `read`, `open`, `diff`, `config` and `layout`;
`Up` for the resume command (it is only printed); cmd tabs. The notepad and the built-in browser tab are still available. The phone remote is
too, but its use with PowerShell tabs has not been checked on a real PC yet.

Moving an existing WSL install to this mode, or back, has not been tested on a device. Use a fresh
install for this mode.

## Install on macOS (Apple Silicon)

```sh
curl -fsSL https://raw.githubusercontent.com/sjkwon-1023/mast/main/scripts/macos/install.sh | bash
```

This installs mast into `/Applications`. Later, `mast update` in a mast terminal does the same;
quit and reopen mast to use the new version. The app is not signed or notarized: install it with
the line above, because a zip downloaded in a browser is blocked by Gatekeeper. See the
[macOS guide](docs/MACOS.md) for details and limits.

## First steps

- On first launch mast opens your default WSL distribution and wires up the agents it finds. If
  something could not be set up, `~/.mast/setup.log` says what and how to fix it.
- **Codex** asks you once to trust mast's hooks (the **Hooks need review** prompt). Accept it to
  get Codex status; until you do, Codex asks again at every launch.
- Split a pane with `Ctrl+Shift+D` or `Alt+Shift+D`, open a tab with `Ctrl+Shift+T`, and start a
  new workspace with `Ctrl+Shift+N`. A new pane or tab opens in the directory you were in.
- When an agent asks for something, its tab and workspace card turn to **needs input**. Click the
  card to jump there.

[How the agent integration works, and setting it up by hand](scripts/wsl/claude-hook-example.md).

## Features

- **Panes, tabs and workspaces** — split either way and drag to resize; every pane has its own
  tabs, and background tabs keep running.
- **Find in terminal** — `Alt+Shift+F` (`⌘F` on macOS) searches the active terminal's output.
- **Shortcut and command list** — `Alt+Shift+/` (`⌘/` on macOS) opens a small window that lists the
  shortcuts and `mast` commands; it stays open while you keep working.
- **Dark and light theme** — dark by default; `mast config set theme light` switches the app,
  the terminal and the new shells' colors after a restart, and can switch Claude Code and
  Antigravity CLI to match.
- **Agent status and notifications** — running / needs input / done per tab, the agent's last
  message on the workspace card, and a Windows notification when a tab starts waiting.
  Clicking that notification while mast is running opens its tab.
  Antigravity CLI reports running and done only.
- **Viewers** — a folder browser, text and Markdown viewers for your WSL files, and a read-only
  **Changes** view of your Git working tree and staged changes (needs Git in WSL). Ctrl+click
  (`⌘`+click on macOS) a file path in terminal output to open it in a viewer.
- **Phone remote (opt-in)** — *Pair phone* shows a QR code. **Secure Remote** needs no setup and
  encrypts the connection; **Local HTTP** is a plain-HTTP mode you turn on in settings. Both work
  only on your own network — mast has no cloud relay, so mobile data or another Wi-Fi reaches your
  PC only through a VPN or tunnel you set up yourself.
  [Details](docs/SETTINGS.md#remote-local-http).
- **Built-in browser tab** — open it with the `◎` button; agents can inspect and click it with
  `mast browser`. [Browser guide](docs/BROWSER.md).
- **Notepad** — a right-side note drawer over the pane, with one note per workspace and a global
  note. Notes save as you type and never resize your terminals. Toggle it with `Ctrl+Shift+M` /
  `Alt+Shift+M` (`⌘⇧M` on macOS).
- **Resume and auto-resume** — see *Pick up where you left off* above. `autoResume` runs only
  agents that were still open when mast quit, never one you exited yourself.

## Settings

Change settings from a mast terminal:

```sh
mast config                             # show every setting
mast config set fontSize 15
mast config set autoResume true         # relaunch agents that were running at quit
mast config set theme light             # light colors after a restart (default: dark)
mast config set paneRead true           # let programs read other tabs' screens in their workspace with mast read (default: off)
mast config set remote                  # turn on Local HTTP phone access (port 7331)
mast config reset fontSize
```

Settings live in `%AppData%\app.mast.desktop\settings.json` and take effect after you **quit mast
completely and open it again** (`Ctrl+Shift+R` is not enough). Quitting ends running terminal
processes, so finish your work first. `paneRead` is the exception: it applies to the next `mast read`.
[All settings](docs/SETTINGS.md).

## 에이전트와 대화하기

WSL과 macOS에서 `mast ls`로 같은 워크스페이스의 탭과 실행 중인 CLI를 확인합니다. Codex처럼 붙여넣기 구분자(bracketed paste)를 지원하는 에이전트에는 질문과 답변을 직접 보낼 수 있습니다.

```bash
mast send --agent '#42' '검토를 마쳤습니다. 수정할 곳이 한 군데 있습니다.'
```

`--agent`는 본문을 붙여넣기로 감싸고 끝 표시 뒤에 Enter를 붙여 한 번에 보냅니다. 수신 쪽이 밀린 입력을 한꺼번에 읽어도 Enter가 본문에 섞이지 않습니다. 수신 여부는 확인하지 않습니다. 셸 명령이나 `/exit`은 일반 `mast send`로 보내고, 입력만 채울 때는 `-l`을 씁니다.

## 에이전트에 보낸 작업 확인

한 줄짜리 작업에 요청 번호와 회신 방법을 붙이고 전달 상태를 조회하려면 `--receipt`를 단독으로 사용합니다.

```bash
mast send --receipt '#42' '변경점 검토해 줘'    # 보낸 탭에서 출력된 id 확인
mast ack 123abc456def '검토 완료'               # 받은 탭에서 실제 id와 함께 실행
mast receipt 123abc456def                       # 보낸 탭에서 결과 확인
mast receipt                                    # 이 세션에서 주고받은 최근 요청
```

`written`은 터미널에 본문과 Enter를 썼다는 뜻입니다. 대상 세션이 직접 `mast ack`를 보내야 `acknowledged`가 `true`로 바뀌며, 작업 결과는 `reply`에서 확인합니다. `unconfirmed` 또는 시간 초과가 나오면 중복 지시를 피하기 위해 먼저 요청 번호로 확인하세요. 화면 읽기 권한은 필요 없습니다.

[전달 확인의 범위와 보관 기간](docs/adr/0042-agent-delivery-receipts.md)

## Keyboard shortcuts

Most app shortcuts use `Ctrl+Shift` or `Alt+Shift`. Pane navigation also accepts `Ctrl+Alt+arrows`.

| Key | Action |
|---|---|
| `Ctrl+1` … `Ctrl+9` / `Alt+1` … `Alt+9` | Switch workspace by sidebar position |
| `Ctrl+Shift+[` / `]` or `Alt+Shift+[` / `]` | Previous / next workspace |
| `Alt+Shift+↑ ↓ ← →` or `Ctrl+Alt+↑ ↓ ← →` | Move to the neighboring pane |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab in the pane |
| `Alt+Shift+L` (macOS `⌘⇧L`) | Last used tab across workspaces |
| `Alt+Shift+Z` (macOS `⌘⇧Enter`) | Maximize / restore the focused pane |
| `Alt+Shift+I` (macOS `⌘⇧I`) | Input needed (all workspaces) |
| `Alt+Shift+U` (macOS `⌘⇧U`) | Next tab waiting for your input (`Ctrl+Shift+U` goes to the terminal) |
| `Alt+Shift+F` (macOS `⌘F`) | Find text in the active terminal (Enter searches up from the newest output, Shift+Enter searches down, Esc closes; `Ctrl+Shift+F` goes to the terminal) |
| `Ctrl+Shift+T` / `Alt+Shift+T` | New terminal tab |
| `Ctrl+Shift+B` / `Alt+Shift+B` | New folder browser tab |
| `Ctrl+Shift+W` / `Alt+Shift+W` | Close the tab |
| `Alt+Shift+R` (macOS `⌘⇧T`) | 최근 닫은 탭 다시 열기. 터미널은 같은 작업 폴더에 새 셸을 열며, 재개 명령이 있으면 복사할 수 있습니다. |
| `Ctrl+Shift+D` | Split the pane top/bottom |
| `Alt+Shift+D` | Split along the pane's longer side |
| `Ctrl+Shift+N` / `Alt+Shift+N` | New workspace |
| `Ctrl+Shift+Q` / `Alt+Shift+Q` | Close the workspace |
| `Ctrl+Shift+M` / `Alt+Shift+M` | Toggle the notepad drawer |
| `Alt+Shift+/` (macOS `⌘/`) | Show or hide the list of shortcuts and `mast` commands (`Ctrl+Shift+/` goes to the terminal) |
| `Ctrl+Shift+R` | Reload the window |
| `Ctrl+V` / `Ctrl+Shift+V` / `Shift+Insert` | Paste |
| `Ctrl+C` / `Ctrl+Shift+C` | Copy the selection (with nothing selected, `Ctrl+C` interrupts as usual) |

Drag workspace cards to reorder them. Hold `Alt` for about a second to see the Alt shortcuts on
the buttons. The full list is in [`apps/mast/src/shared/keys.ts`](apps/mast/src/shared/keys.ts).

## Troubleshooting

**A new tab stays empty, or running sessions stop responding.** This is usually WSL running out of
memory rather than mast. WSL2 gets half of your RAM by default; a big build can exhaust it. Raising
its swap in `%UserProfile%\.wslconfig` usually fixes it:

```ini
[wsl2]
swap=8GB
autoMemoryReclaim=gradual
```

Run `wsl --shutdown` to apply it — this ends every WSL session, so do it between tasks. A tab whose
shell never started offers **Retry**.

**Claude Code asks "trust this folder" at every launch.** This happens when it starts in your home
directory (`~`); the answer is kept for project folders. Start agents from a project folder.

## Status

One maintainer, used daily on an x64 Windows 11 desktop. ARM64 is built and checked on every
release but has not run on real hardware yet. Contributor notes live in [`CLAUDE.md`](CLAUDE.md)
and [`docs/WINDOWS-BUILD.md`](docs/WINDOWS-BUILD.md).

## License

MIT — see [LICENSE](LICENSE).

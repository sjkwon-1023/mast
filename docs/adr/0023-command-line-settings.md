# ADR-0023: Command-line settings without a settings-write terminal channel

Status: accepted (2026-09-13)

## Context

Users needed to enable phone access and change fonts without finding a Windows JSON file.
They chose a command-line interface and restart-only application over a settings window or
live reconfiguration. The existing `mast` CLI sends OSC sequences through terminal output;
extending that channel to global configuration would let displayed output request settings
changes, including opening a LAN listener.

## Decision

`mast config` invokes a provisioned Python standard-library helper. It resolves the Windows
Application Data directory through a fixed PowerShell command, converts the path with `wslpath`,
and reads or updates `app.mast.desktop/settings.json` directly. No OSC command, app IPC handler,
daemon, timer or new tab kind is introduced. The script is embedded from its source file into
setup v13 rather than maintaining a second copy.

`set remote [true] [--port N]` is an explicit enable action. Omitting the port writes 7331;
`set remote false` and `reset remote` remove the key. An existing custom port is not implicitly
retained by a port-less enable command. The stored schema stays `{"remote":{"port":7331}}`:
the app still requires an explicit port in JSON, and an untouched installation stays off.
This preserves ADR-0016's opt-in listener and compatibility with earlier builds.

The helper validates known settings before and after a mutation, preserves unknown keys,
and refuses corrupt or oversized input. Writes use a same-directory temporary file followed
by replacement. An atomic directory lock prevents cooperating CLI writers, including different
distributions targeting the same Windows file, from losing one another's changes. A busy lock
fails immediately. A lock left by a killed writer requires manual removal after confirming the
writer is no longer running; external editors do not observe this protocol.

Output identifies saved overrides separately from built-in defaults, never as a live-state
query. All changes request a full app restart and warn that it ends running terminal processes.
No automatic restart or firewall change is performed.

## Consequences and verification

Configuration now depends on Python 3, Windows interop, PowerShell, `wslpath` and Windows drive
access when invoked. A locked-down distribution can still use mast's terminals and manually
edit the JSON from Windows. A local process with the user's filesystem authority can edit the
file; the helper is not a sandbox for same-user programs. Printed terminal text alone gains no
new authority.

Python validation mirrors the existing Rust settings reader rather than adding a native CLI
binary or another dependency. Changes to accepted fields, ranges or highlight languages must
update both validators and the CLI contract tests. The settings-file reader remains unchanged.

Tests execute the real helper against temporary files, check input rejection and original-file
preservation, lock handling, remote defaults/overrides/disable, and provisioned command routing.
The Windows field check uses a disposable file on the Windows drive, not the running app's
settings. A full quit/relaunch with a changed setting remains a release field check: it must
not be automated while users have active agent sessions.

## Amendment (2026-12-03) — `theme` and the agents' own theme files

`theme` (`"dark"` default, `"light"`) joins the keys. Like the other keys it is read at boot
and needs a full restart. It is validated in both validators, and a value other than the two
words or a non-string stops startup.

This amendment is the first time the CLI edits **another program's settings file**. After a
`set theme` or `reset theme` in a terminal, the CLI asks once whether to switch Claude Code and
Antigravity CLI to the same side, and changes their files only on `y` or `yes`. The file names and
key values were checked on 2026-12-03 against each agent's documentation and the files on the
development PC:

- Claude Code: `theme` in `~/.claude/settings.json`. Antigravity CLI: `colorScheme` in
  `~/.gemini/antigravity-cli/settings.json`. Codex has no light/dark setting and is reported as
  not supported; its `[tui] theme` only picks the syntax-highlighting theme, and mast leaves it alone.
- Only the `dark`/`light` word is replaced; a value that names neither side (`auto`,
  `custom:…`, `terminal`, `tokyo night`) is left alone.
- A Claude Code file without a `theme` key, or with `"theme": null`, gets the target value written
  explicitly, and the result line reads `unset -> …`. Claude Code uses the value in an older
  `~/.claude.json` when no settings file names a theme, so reading an absent key as `dark` could
  report `already dark` wrongly. mast neither reads nor changes `~/.claude.json`. A missing or `null`
  Antigravity CLI key counts as its default `terminal` and is left alone.
- A file is checked again just before it is replaced: its size, modification time and inode must
  match what was read. If another program changed it in between (an agent saving its `/config`, for
  example), that agent reports `failed` and its file is left untouched. This is the best protection
  available, not a guarantee: a save that lands between the check and the replacement is still lost,
  because no lock is shared with the agents.
- A missing file is never created. A non-object file is left unchanged. A symbolic link stays a
  link and its target is edited. Other keys keep their order, and the write is atomic.
- Agent files are rewritten as 2-space indented JSON. Keys, values and order are kept, but
  hand-made formatting is not.
- Only the default user file under each agent's home is edited. A `theme` in project, local or
  managed settings, or a config directory moved with `CLAUDE_CONFIG_DIR`, is not followed.
- The question appears only when standard input is a terminal. Outside a terminal (for example a
  pipe), the CLI does not ask and does not change any agent file, and it says so. A command an agent
  runs through a pseudo-terminal can see one and get the question; the answer it gives decides.
- Claude Code reads its file again at once, but mast's colors change only after its full restart, so
  the two can differ until then.
- The setup script version rises from 28 to 29 (`SETUP_VERSION` in `provision.rs`). An existing WSL
  install keeps the old `~/.mast/bin/mast-config.py`, which does not know `theme`. While the
  `.setup-v28` marker is present, setup runs only the agent steps and does not refresh the helper, so
  the version bump is what installs the new one. The cost: the marker name changes, so every existing
  user runs the full setup once. The comment at `provision.rs` lines 921–925 records that a full run
  can bring back Codex notify lines, `AGENTS.md` blocks and hook rows that a user removed on purpose,
  so the first v29 run can undo those opt-outs.

The limits are these: the CLI edits only the default file of an agent on the same WSL or macOS
home, and the agent's own key names can change in a later agent release. PowerShell mode has no
`mast config`, so it has neither the question nor the edit; `settings.json` must be edited by hand
there.

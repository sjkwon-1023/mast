# ADR-0005: Stage 17 — inter-pane text passing (built; removed)

- Status: accepted; the header buttons were removed 2026-08-10 and the dormant machinery
  was deleted 2026-09-30 (see "Machinery removal")
- Date: 2026-08-10 (stage landed and verified 2026-08-09)

## Context

Stage 17 of 계획 v2 section 17 implements section 8's "pass text from one pane to
another" (send / send-and-run). A small UI stage on settled architecture, so it was
planned by the main agent directly (`docs/plans/mvp-stage17-plan.md`, now distilled here)
with a change-critic pass after implementation. It landed 2026-08-09, passed checkpoint 2,
and its **UI entry points were removed the following day** (the machinery stays, unwired).
The design matters going forward: the delivery mechanism and its safety rules are what the
v2 agent-facing channel will be built from — by re-arming the same state machine
programmatically instead of from a header button.

## Decisions

1. **Delivery goes through the target view's `term.paste()` — never a raw `ESC[200~`
   write.** xterm owns bracketed-paste mode tracking; emitting the markers ourselves puts
   literal `ESC[200~` on the input line whenever the receiving program has the mode off
   (the ADR-0001 paste bug in a new dress). The resulting bytes flow out through the
   existing `onData` → `write_stdin` path. Submit is a *separate* single `\r` write, so
   "send" alone can never execute anything.
2. **No new backend command.** The plan's three APIs (sendText / sendTextAndSubmit /
   sendRaw) were realized as `TerminalView` methods on the frontend, deferring promotion to
   glue commands until the v2 MCP surface needs them — the core bus stays structural
   mutations only (ADR-0002 decision 2).
3. **Mouse-first UI with the two gestures visually separated.** Two pane-header icons
   (`⤷` send, `⤷⏎` send and run) captured the source pane's selection and armed a
   target-pick mode; the next primary mousedown on a pane delivered. Separate icons are
   section 8's mis-run guard. `Esc` was intercepted **only while armed** — a deliberate,
   documented extension of the interception list, not a permanent claim on the key.
4. **A pure `SendMode` state machine** (arm(text, submit, source) / cancel /
   resolve(target) + the prompt string), DOM-free and vitest-locked; DOM and dispatch
   wiring stayed in `workspace-view`.
5. **The delivery guards found by review are the lasting knowledge**:
   - **Multi-line send to a target not in bracketed-paste mode is refused outright.** The
     paste path prevents stray markers, not line execution: without the mode the target
     cannot tell pasted newlines from Enter, so every intermediate line runs as a command.
     Refusing (with a status-line error, writing nothing) is the only safe behavior;
     single-line sends to the same target still work.
   - **Target acceptance is pre-checked before either half fires.** With the replay gate
     still closed, `onData` swallowed the pasted text while the submit CR went through on
     its own — executing whatever happened to be on the target's line. `resolveSend` now
     checks the target (running terminal tab, replay gate open) and skips paste *and*
     submit together, surfacing an error.
   - **Armed mode auto-cancels when the active workspace changes or the source pane
     disappears**, closing the cross-workspace bypass — a background workspace's views are
     detached, so there is no paste path to deliver into.
   - **stdin writes serialize per view through a promise queue**, so pasted text always
     lands before the send-and-run CR (`spawn_blocking` made the ordering racy). The queue
     outlived the feature — it orders ordinary writes too.
   - **An exited target surfaces an error** instead of silently dropping the text.

## Verification

Checkpoint 2 (`docs/WINDOWS-BUILD.md` §10, stage-17 items 1–9) passed on Windows
2026-08-09: send vs. send-and-run separation, bracketed-paste safety into `vim` (no
autoindent staircase, no marker fragments, nothing executed), the multi-line refusal, the
no-selection error, Esc and self-click cancel, workspace-switch auto-cancel, the exited
target error, and paste-before-CR ordering. Automated: the pure `SendMode` suite plus the
existing gates.

## UI entry removal (2026-08-10)

**The two header buttons (`⤷`/`⤷⏎`) are gone; the machinery stays.** Manual pane-to-pane
sending turned out not to be a real workflow: text moves between an *agent* and a pane,
not between two panes a human is watching, and the gesture (select → click icon → click
target) costs more than an ordinary copy/paste. The permanent per-pane buttons were the
cost that did not pay.

Removed: only the two header icons — the arm entry points. With nothing arming the mode,
the `Esc` capture never installs, so in practice `Esc` always belongs to the terminal.

Kept deliberately (dormant, by explicit user decision): `features/workspace/send-mode.ts` and its tests, the
target-resolve/delivery path in `workspace-view` with all five delivery guards,
`TerminalView`'s delivery methods (`getSelection` / `paste` / `submit` / `canAcceptSend` /
`bracketedPaste`), and the status-line delegation contract (`SendStatus`). The v2
agent-facing channel re-arms this exact machinery programmatically; nothing needs to be
rebuilt, only re-entered.

## Machinery removal (2026-09-30)

**The dormant machinery is deleted** (user decision). The reason for keeping it was the v2
agent channel, and that channel shipped on a different path: `mast send` writes to the
target session's stdin in Rust and never re-entered the frontend send mode. `SendMode`,
the delivery path and guards in `workspace-view`, the `PaneView` send contract, the
delivery-only `TerminalView` methods (`getSelection` / `submit` / `canAcceptSend` /
`bracketedPaste`), `SendStatus`, the status-line prompt slot and the `.send-mode` CSS are
gone. `TerminalView.paste` stays because clipboard paste and file drop use it. A future
manual send would start from this record, not from preserved code.

## Follow-ups

- **Agent-facing pane-send channel (v2)** — the same delivery mechanism driven by the
  management agent rather than a mouse: promote sendText / sendTextAndSubmit to dispatcher
  (MCP) commands addressed by **tab id**, and carry decision 5's rules over as contract —
  the bracketed-paste refusal and the acceptance pre-check are what keep a delivered
  prompt from executing itself.
- Absorbed by the retirement: the "keyboard targeting for send mode" idea (never built)
  dies with the mouse UI.
- **Landed 2026-08-11 (addendum)**: the channel shipped as `OSC 777;mast-send` plus a
  `mast-query` read half behind the `mast` CLI — tab-id addressing as planned, but
  written to the target session's stdin in Rust rather than through this ADR's frontend
  paste path, so decision 5's bracketed-paste refusal and acceptance pre-check do not apply
  to it; the machinery kept dormant above is still unused. Contract:
  `scripts/wsl/claude-hook-example.md`.
- **Confined to the requester's workspace (2026-08-11, user decision)**: both halves of that
  channel — `mast send`'s target resolution and `mast ls`'s enumeration — stop at the
  workspace the requester's own tab is in, because a workspace is the project isolation unit
  and a channel crossing it gave a mis-aimed line a blast radius reaching unrelated projects.
  A globally unique `#id` is no exception: uniqueness is a property of the address, not a key
  past the boundary. This is the same instinct as decision 5's workspace-switch auto-cancel,
  now enforced in the core rather than by the frontend's detached views.

## Addendum (2026-12-03) — reading another pane (`mast read`)

The channel could send text and list tabs (`mast-query`), but nothing could read another tab's
screen. This addendum adds that read: `mast read [--lines N] <target>` returns the last N lines
(1–1000, default 100) of another terminal tab's screen, and `mast ls` gains an `AGENT` column. Decisions:

1. **Off by default; turning it on needs a yes in a terminal.** `paneRead` in `settings.json` is off
   unless the user runs `mast config set paneRead true` in a terminal and answers `y` or `yes`. A
   screen can show secrets, and reading it is a capability no agent had before. A run without a
   terminal (a pipe, an agent's non-terminal shell) is refused before the settings file is read, so
   it cannot switch the setting on. The default guards against accidental exposure; it is not a
   permission boundary. A program running as the user can edit `settings.json` directly, and a tool
   that drives a PTY can answer the question. That is the premise `mast send` already has: it can type
   into another tab on the user's own machine, among cooperating agents. The skills tell agents not to
   turn it on, and the CLI refuses the non-terminal path.
2. **The setting is read on every request.** The other keys are read once at boot. `paneRead` is
   the exception: the read handler calls `read_ui_settings` each time, so `set paneRead false`
   stops the next read without a restart. The cost is one small file read per read request, on the
   blocking pool, not the reader thread. Because nothing restarts between turning it on and the next
   read, the confirmation in decision 1 sits on the turning-on side. A file that cannot be read or
   does not validate fails the request with `io_error`; it is treated as neither on nor off.
3. **The scope is the send scope.** The same workspace only, never the requester's own tab, running
   terminal tabs only, `#<id>` or a unique title match (`resolve_send_target`). Reading another
   workspace would need its own opt-in, as the workspace-confinement follow-up above requires.
4. **The check order is the contract.** Setting, then arguments (`invalid_params`), then target
   (`no_match`, `ambiguous`), then screen (`no_match` if the session vanished), then the conversion to
   lines, which the time budget bounds (`too_slow`, decision 13), and last the reply size (`too_large`,
   decision 7). `disabled` comes before the target lookup, so a disabled app reveals nothing about which
   tabs exist.
5. **Rust converts the bytes, not the WebView.** `mast_core::screen_text::last_screen_lines` runs in
   the query handler on the `vt100` terminal parser. A WebView-side conversion fails whenever the
   window is covered for more than ten minutes, because the screen then reloads, and it would need
   a second channel into the page. The cost is a dependency set in `mast-core` and a larger
   executable: `vt100` 0.18.1 (MIT, minimum Rust 1.85), `vte` 0.15.0 (Apache-2.0 OR MIT, 1.62.1),
   `unicode-width` 0.2.3 (MIT OR Apache-2.0, 1.66) and `arrayvec` 0.7.9 (MIT OR Apache-2.0, 1.51).
   The project declares no `rust-version` and CI builds on stable, so the 1.85 floor costs nothing there.
   The cost of each read is a copy of the retained window (up to 1 MiB) and a parse of it from the
   start with a new parser each time, so decision 13 sets the time limit. The grid is bounded by
   `cols × (screen rows + N)` cells at 32 bytes each (`vt100::Cell`): a 200×50 screen at N=1000 is
   about 6.4 MiB, and the eight concurrent reads of decision 6 hold at most about 51 MiB.
6. **Invariants.** A read calls only `PtySession::screen_since(None)`. It does not attach,
   acknowledge, resize, write, renew a lease, or change the model's revision, unread state or agent
   status. The log line carries the requester, the target id, the result code and the line count;
   neither screen text nor raw bytes are logged. The request runs on the existing query path, the
   blocking pool shared with send and the other queries (`MAX_IN_FLIGHT`, 8). The Dispatcher lock
   covers only the target resolution and the tab and distro lookups.
7. **The reply is capped at 1 MiB.** A serialized reply over 1 MiB becomes `too_large`, with the
   message `the reply exceeds 1 MiB; use a smaller --lines`. No success line is logged for it. The
   file write path has no size check of its own.
8. **The lines are a reconstruction, not a capture.** The retained output can start in the middle
   of an escape sequence. The alternate screen is not re-entered (ADR-0015 keeps it out of the
   replay preamble), so a full-screen program whose switch was evicted reads as its normal buffer.
   `vt100` understands fewer DEC modes than xterm, so output that depends on a mode can differ from
   the screen.
9. **Not built:** reading another workspace; a live subscription or `mast wait` (sending already
   works, so the user deferred it); a `/tmp` hardening of the reply path (the send channel's
   string-level check stays as it is); PowerShell mode, whose `mast` accepts only `update`.
10. **The CLI contract.** `mast read` prints the lines as plain text, one per line, and prints
    nothing for an empty result; it is the one command of `mast-presentation.py` whose success is not
    a single JSON line, so an agent can pipe it. Failures keep the JSON error line on stderr. Its
    timeout message does not say the request "may already have taken effect", because a read changes
    nothing. In `mast ls` the JSON key `agentStatus` is the contract, not the position of the `AGENT`
    column, and a reply without the key (an older app) shows `?`. `paneRead` never reaches the
    frontend payload, and because the whole settings file is validated on each read, an invalid value
    in any other key also fails the request with `io_error`. The lines are written to the standard
    output's binary stream as UTF-8, not through the text layer, so a locale that is not UTF-8 does not
    fail on a Hangul line.
11. **The setup script version rises from 29 to 30.** `mast`, `mast-presentation.py` and
    `mast-config.py` changed, and an existing WSL distro keeps the old helpers until setup runs
    again. The marker name changes, so every existing user runs the full setup once. The cost is
    the one ADR-0023 recorded for 28 → 29: a full run can bring back Codex notify lines, `AGENTS.md`
    blocks and hook rows the user removed by hand (the comment next to `SETUP_VERSION` in
    `provision.rs`).
12. **Who can request a read.** The request is an OSC sequence in a tab's output stream, not a call
    by an agent. While the setting is on, any output that reaches a tab of the same workspace can
    request a read and name a reply path under `/tmp`, and the reply is written there: a `cat` of an
    untrusted file or the output of a remote shell included. So turning the setting on grants reading
    to everything that prints in those tabs, not only to agents. Decision 1's confirmation is the only
    gate; the path check stays at the string level (decision 9).
13. **The conversion has a time budget.** `last_screen_lines` takes a deadline and checks it before
    each 1 KiB piece of input. `vt100` runs a `CSI b` repeat (up to 65535 characters) inside one
    call, so an 80 KB input of repeats takes seconds unbudgeted. Each read gets `READ_BUDGET` = 2 s, and
    the clock starts just before the conversion: the Dispatcher lock wait and the screen copy are not
    counted. Going over it is `too_slow`, with the message `converting this tab's output took too long; a
    smaller --lines will not help`, and the in-flight slot is released when the closure returns.
    Measured on the development PC (WSL2 Linux, `--release`, one run each): a normal 1 MiB output
    (multi-line text, SGR colors, Hangul) at 200×50 with N=1000 converts in 15.8 ms; the repeat input
    (80 KB, `x` then 10 000 × `CSI 65535 b`) takes 5.74 s with no budget; with the 2 s budget the
    conversion returns `BudgetExceeded` after 2.01 s. The budget is about 127 times the normal
    conversion, and one worst-case piece (1 KiB of repeats) costs about 75 ms, which bounds the overshoot
    past the deadline. A line-heavy 1 MiB output is much slower than that normal case: `y\r\n` repeated
    converts in 251 ms (median of 7 runs, min 247 ms) and bare `y\n` repeated in 302 ms (median of 7,
    min 294 ms), at 200×50 with N=1000 and `--release`, about one seventh of the budget. The test
    `the_deadline_is_checked_between_pieces_not_only_before_the_first` fails when the check is moved out
    of the piece loop: it then converts the whole 80 KB input (94 s in a debug build) instead of stopping
    at its 50 ms deadline; with the check in the loop the `screen_text` suite runs in 1.2 s. The Windows
    PC is not measured here; WINDOWS-BUILD §10 records the elapsed time of a large read on the device.
14. **A parser panic ends only that request.** A panic during conversion stops the blocking task, so
    no reply is written and the CLI ends with `timeout`. The Dispatcher lock is not held during the
    conversion, so the app keeps running. No known input causes this; it is an accepted limit.
15. **Verification.** Automated: the `sink::tests` and `commands::tests` suites (Windows, `mast-app`),
    the `mast-core` session test that `screen_since(None)` leaves the flow stats and size unchanged,
    the `screen_text` tests (including a check that 1-, 2- and 5-byte pieces give the same lines, a
    deadline already passed, and a deadline that passes between pieces of a long repeat input), the
    presentation CLI (server errors passed through, a closed pipe that exits 0 with no error on a real
    process, and UTF-8 bytes when the stdout text encoding is not UTF-8), the `mast config` tests for the
    confirmation, and
    `mast ls` and the usage-consistency and hook-example tests. The field checks are in WINDOWS-BUILD
    §10, "Unreleased — pane read field verification".

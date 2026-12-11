# ADR-0016 — A poll-based remote surface over the LAN

Status: accepted (2026-09-05) · Verification: WINDOWS-BUILD §10 v0.3.17

## Context

The request was to see the workspaces, panes and tabs of a running mast from a phone on the
same router, read a terminal tab's current screen, and send text to it — "PC on, lying in bed,
answer the agent". Three constraints shaped the answer. mast must stay light, so whatever
serves the phone has to cost nothing while it is off. No streaming is needed: a poll every two
seconds is the whole interaction. And the PTY sessions live inside the mast process, so any
remote surface must be a door that mast itself opens — there is no adapter process that could
reach a session from outside.

Two facts about the existing code decided the shape. The Tauri glue (`apps/mast/src-tauri`)
cannot compile on the Linux dev host, so code placed there cannot be tested by `cargo test`;
authentication and request parsing are exactly the code that must be. And ADR-0002 made the
command bus and the state snapshot serializable, so the phone can be handed the very JSON the
desktop already receives.

## Decisions

1. **The HTTP server lives inside the mast process, on the Windows side, off by default.**
   `settings.json` gains `"remote": { "port": <1024-65535> }`; the key's presence turns the
   surface on, `port` is required and range-checked with the same loud failure as `fontSize`,
   and the file is read once at boot (ADR-0014's rule). While off nothing exists — no listener,
   no thread, no token file. Windows-side because a Windows process is reachable at the router
   IP without WSL2's NAT.

2. **A new crate, `crates/mast-remote`, owns everything network-facing** and knows nothing
   about Tauri. It receives `Arc<Mutex<Dispatcher>>` and `Arc<SessionManager>` from the glue
   plus two closures — one that resolves a static asset key, one that logs a line — and is
   tested on Linux against a real listener on `127.0.0.1:0`. The glue keeps only settings,
   the token file, boot wiring, the asset callback and two commands.

3. **Synchronous HTTP on `std::net::TcpListener` with `httparse`; no async runtime and no
   server crate.** The brief's candidate, `tiny_http` 0.12, was read and rejected: its request
   line and headers have no size cap (`client.rs:79-101` accumulates into an unbounded `Vec`),
   and dropping a request with an unread body allocates the declared `Content-Length` and reads
   it to the end (`util/equal_reader.rs:66-86`), which makes "reject before reading the body"
   impossible. Owning the ~250-line connection loop means the caps (8 KiB head, 32 headers,
   64 KiB body), the timeouts and the thread model are constants in our code. `httparse`,
   `getrandom` and `base64` were already in `Cargo.lock`, so no third-party package was added.

4. **The order inside a connection is the security contract.** A blocked IP is answered 429
   before its head is read; the head is capped; the route is decided (anything else, including
   `OPTIONS`, is 404); the limiter is checked again; only then is `Authorization: Bearer` compared
   in constant time. Ten failures in sixty seconds block the IP for sixty seconds for every
   request, static assets included, and the eleventh failure is itself the 429. No response
   carries a CORS or `Server` header, every response says `Connection: close`, and a token in
   the query string or a cookie is ignored. Requiring the header is also the CSRF defence: a
   page on another origin cannot add it without a preflight, and the preflight gets 404.

5. **Reading a screen is offset-based and read-only.** `PtySession::screen_since(since)` returns
   a raw delta from a stream offset, or — when the offset is absent, older than the retained
   replay window, or ahead of the stream — a reset payload built like `reattach()` (the DEC
   mode preamble of ADR-0015 plus the snapshot). Unlike `reattach()` it never resets flow
   control, never touches the sink and never wakes the reader: the phone watches the same
   session the desktop is attached to, and one poll must not erase the desktop's backpressure
   accounting. The session remembers its PTY size (an atomic written under the master guard)
   so the phone can build a terminal of the same size; the phone never resizes.

6. **Every screen and input carries a session token `<epoch>:<id>`.** `SessionId` restarts at 1
   in every process and a respawned tab (ADR-0010) is a new session whose stream restarts at
   0, so an offset alone can silently continue into the wrong session. The epoch is drawn at
   `serve()`; a delta request whose token does not match is served a reset, and an input whose
   token does not match is refused with 409 rather than typed into a shell the phone was not
   looking at.

7. **Input is raw bytes, and the phone's terminal never emits any.** The server writes the body
   to the PTY verbatim — no CR appended, no interpretation — and refuses chunked transfer,
   conflicting lengths, `Expect`, and any body that did not arrive whole. The phone does not
   run a DOM terminal at all: a headless xterm (`@xterm/headless`) at the PTY's size is the
   screen *model*, and its buffer is rendered as wrapped text, so the page scrolls vertically
   only and the font size is a CSS knob (v0.3.18 — the first field round found the desktop-width
   xterm unreadable and its input bar hidden under the phone keyboard). A headless instance has
   no input path, so the replayed terminal queries (`ESC[6n`) that the desktop guards with its
   `replayDone` gate cannot be answered into a PTY the desktop already answers for. The phone
   encodes input itself from `term.modes` — bracketed paste when the mode is on — sends actions
   one at a time, and sends Enter as a **separate** request at least 150 ms after a paste, for
   the reason recorded with the v0.3.16 `mast send` fix: both agent TUIs treat one burst as a
   paste and swallow a CR inside it. The page sizes itself to the visual viewport, since phone
   browsers shrink only the visible window when the keyboard opens.

   *Amendment (v0.3.20).* The text rendering has no history to show for the programs the surface
   exists for: Claude Code 2.1.x and Codex 0.153.x both run on the **alternate screen** by
   default and take the mouse (`?1049h`, `?1000/1002/1003/1006h`, read off a live tab), and an
   alternate buffer has no scrollback — the desktop shows earlier content only because the wheel
   reaches the TUI and it scrolls its own transcript. So the one exception to "the phone's
   terminal never emits any input" is deliberate and narrow: ▲/▼ buttons, shown only while the
   active buffer is the alternate one or mouse tracking is on, send five SGR wheel notches aimed
   at the screen centre, or PageUp/PageDown when the program has mouse tracking without SGR or
   no mouse at all — the phone tracks `?1006` with a CSI hook on the headless parser and never
   sends the X10 encoding. The mouse modes survive replay eviction because the snapshot preamble
   re-asserts them; 1049 does not (ADR-0015), which is why the mouse condition is part of the
   rule. Every input burst also triggers an immediate poll when the queue drains, since a
   2 s wait after a scroll tap reads as a dead button.

   *Amendment (v0.3.22).* "Rendered as wrapped text" was breaking every long line twice: the
   headless terminal has the PTY's width, so it soft-wraps a long line into several buffer
   rows, and the CSS then wrapped each row again at the phone's width. The rows a terminal
   wrapped are marked (`isWrapped`), so the phone now joins them back into one logical line
   before the CSS sees it, trimming the right only where the logical line ends. Rows a TUI drew
   with cursor moves are never marked and pass through unchanged, which is also the limit: a
   full-width TUI layout still fragments at the phone's width, and re-interpreting the byte
   stream at the phone's width cannot fix that because the stream carries absolute cursor
   positions for the desktop's width. The only correct narrow layout comes from the TUI itself,
   i.e. a PTY that follows the most recently active viewer (tmux's `window-size latest`) —
   that reverses decision 5's "the phone never resizes" and is recorded as a backlog item
   rather than decided here.

8. **Static assets are gated by the embedded key set.** Tauri's release asset lookup falls back
   to `index.html` for any unknown path (`manager/mod.rs:406-428` in 2.11.5), so without a gate
   `/remote/typo` would serve the desktop page to an unauthenticated client. The glue collects
   the embedded keys at boot (they carry a leading `/` that the lookup strips), serves only
   `/` → `remote/index.html` and `/remote/<safe segments>`, and refuses to start when the
   bundle has no `remote/index.html` at all. Path segments must match
   `^[A-Za-z0-9][A-Za-z0-9._-]*$` and are never percent-decoded — not decoding is the whole
   traversal defence. The phone page is a second Vite build (`dist/remote/`) so no desktop
   chunk lands under `/remote/`. Every response carries `Cache-Control: no-store` and
   `X-Content-Type-Options: nosniff`, and the HTML carries a `Content-Security-Policy` of
   `default-src 'self'` (inline styles allowed, since xterm attaches its own), so the page's
   `textContent`-only rule is enforced by the browser as well as by review.

9. **The pairing token is a 32-byte secret shown once as a QR.** It lives in `remote-token`
   next to `state.json`, is created atomically, validated on read (43 base64url characters that
   decode to 32 bytes) and never silently regenerated — a corrupt file fails loudly, and deleting
   it is the regeneration procedure. It reaches the phone only through the pairing dialog's URL
   fragment, which the page stores and strips from the address bar; `remote_status` reports
   on/off/failed without it so the token never crosses to the renderer at boot. On unix the
   file is created owner-readable only. A 401 makes the page forget its stored token, so the
   next visit starts from the pairing hint instead of repeating the failure.

## Consequences and accepted limits

- **Plain HTTP.** Anyone with the Wi-Fi password can read the token and the typed text, and
  `localStorage` is bound to `http://<ip>:<port>`, so a device that later receives that IP can
  impersonate the origin. TLS was excluded: a self-signed certificate has to be installed on
  the phone, and Tailscale — the upgrade path that adds encryption, device identity and valid
  HTTPS without touching mast — costs a separate process. The pairing dialog says so.
- **The connection cap does not stop a slowloris.** Thirty-two slots, a ten-second timeout per
  read and a fifteen-second deadline per request bound each connection; a LAN host can still
  cycle through the slots and deny the phone. It cannot reach the desktop.
- **A remote write shares the tab's `writer` mutex with the desktop.** If the child stops
  reading stdin, the desktop's typing into that tab waits behind the remote write, and closing
  the tab then waits on `PtySession::kill` under the Dispatcher lock — the same path a desktop
  paste already has (the "input stops reaching a shell" backlog item). What the remote adds is
  a trigger that sits across the network, and a second cost: thirty-two remote writes stuck this
  way also exhaust the connection pool. WINDOWS-BUILD §10 v0.3.17 measures it, and letting
  `kill()` drop the master before waiting on the writer is the recorded follow-up.
- **The first frame may be incomplete** until the TUI redraws: the desktop nudges a redraw with
  a rows-1/rows resize after attach, and the remote must not touch the desktop's PTY size. The
  same nudge can show the phone a rows-1 screen for one poll, after which it rebuilds.
- **A reset copies up to 1 MiB under the session lock**, the same cost as `reattach()`. The
  reader takes that lock only to commit a chunk, so nothing deadlocks; an authenticated client
  hammering `since`-less requests can make the reader wait, and the limiter counts only
  authentication failures.
- **Scrollback leaves the app.** `mast ls` deliberately returns metadata only (ADR-0005
  addendum); this surface returns a tab's replay bytes. The difference is that it is a named
  opt-in for the user's own device, locked by the token — the ADR-0005 rule that another radius
  arrives only as an explicit opt-in is exactly what `"remote"` is.

## Rejected

- **A separate adapter process.** With polling there is nothing for it to do but proxy, and
  the sessions are in-process anyway.
- **WebSocket / streaming, push notifications, MCP.** More moving parts than the bed use case
  needs; push in particular cannot work over plain HTTP on a LAN.
- **Per-IP connection caps, authenticated-client rate limits, token rotation from the UI,
  IPv6, a native app, resizing or workspace control from the phone.** Recorded as follow-ups.

## Amendment (v0.3.23) — the pairing dialog checks, and can write, the firewall rule

The surface above reads screens and writes input; nothing in it touched the PC's own
security settings. This amendment adds one such capability, deliberately narrow: **on the
user's click, the app writes one Windows Firewall allow rule for itself.**

The incident behind it: the rename to `mast` changed the exe's file name, and Windows Firewall
binds an allow rule to the exe **path**. The old rule kept allowing an exe that no longer ran,
the new exe had no rule, and on a PC whose firewall profiles have `NotifyOnListen` off — this
one — Windows never asked. The server logged `remote: listening on 0.0.0.0:7331`, the phone
timed out, and nothing in between said why.

1. **Detection is unprivileged COM, not a shell-out.** The app glue’s `firewall.rs` enumerates
   `INetFwPolicy2.Rules` in-process; `mast_core::firewall` judges whether an enabled inbound Allow rule reaches
   *this* exe on *this* port for the *current* profile from *this* LAN — a rule that names no
   program counts, a `Protocol=Any` rule is exempt from the port check because that is exactly
   the rule Windows's own "allow this app" prompt writes, and a rule whose remote scope
   excludes the local subnet does not count, since reading it as `allowed` would hide the
   button while the phone still cannot connect. Reading rules needs no elevation; parsing
   `netsh` or PowerShell output would be slow and would read a localized (Korean) Windows
   differently from an English one. The verdict is one of `allowed`, `blocked`, `stalePath`
   (our own rule points at another copy of the exe), `profileMismatch`, `missing`,
   `firewallOff`, or `unknown` when COM itself fails — and `unknown` keeps the button, because
   the judgment failing is not a reason to stop the user fixing the rule.
2. **Block beats Allow, as it does in Windows**, so a program-bound Block rule for this exe is
   reported as `blocked` with the rule's name and no button: adding an allow rule would change
   nothing, and the app does not delete rules it did not write. The match is narrow on purpose —
   only rules that name this exe and whose remote scope is `*` or includes `LocalSubnet` — so
   an internet-scoped Block or a policy-wide "block everything" rule does not turn a working PC
   into a false `blocked`, which, with the button hidden, would be worse than a false
   `allowed`.
3. **Writing goes through an elevated, Microsoft-signed `netsh.exe`, once.** The app never
   elevates itself: an unsigned exe's UAC prompt carries the yellow "unknown publisher" warning
   and self-elevation would need a command-line mode in `main`. Instead `ShellExecuteExW` with
   the `runas` verb runs `netsh.exe -f <script>` from the system directory reported by
   `GetSystemDirectoryW` (not `%SystemRoot%`, which any same-user process can change) — the standard UAC
   prompt, one click — and the script is built from `current_exe()` and the `u16` port and
   nothing else; a path containing `"` is refused, `cmd.exe` is never involved, and the script
   file in `%TEMP%` is removed on every exit path. When a rule of our name already exists it is
   deleted first so the name does not double — except when detection itself failed, where the
   script is a bare add and a duplicate is the accepted price of the button still working.
4. **Success is judged by re-detection, not by netsh's exit code.** Whether `netsh -f` stops at
   a failing line and what its exit code reflects is undocumented, so the code is logged
   (`remote: firewall apply exit=N`) and the dialog is updated from a fresh detection. A
   declined UAC prompt (`ERROR_CANCELLED`) is reported as declined, not as an error.
5. **The rule covers `domain,private` only.** No code path produces `profile=public` or `any`;
   when the current network is Public the dialog says to mark it Private instead of offering
   the button. Opening a port on a public network is the user's decision, made in Windows.
6. **One log line at boot** (`remote: firewall <state> for <exe>:<port>`) whenever the server is
   up, so the next "the phone does not load" report is answered by `mast.log`.

Accepted limits: third-party firewalls (V3, Norton…) are invisible to this API and the dialog
speaks only for Windows Defender Firewall; the Hyper-V/WSL firewall is out of scope; a
hand-made rule whose `ApplicationName` uses an environment variable (`%ProgramFiles%\…`)
reads as `missing`; rule scope is modelled as one check — the remote addresses are `*`, empty
or include `LocalSubnet` — on both Allow and Block, so interfaces, services and per-interface
profiles are not seen and a rule bound to another active profile's interface can still count;
the script file in `%TEMP%` is the one input the elevated `netsh` reads and a same-user process
could in principle replace it between write and read, accepted because UAC is not a security
boundary and the window is milliseconds; detection is a snapshot at dialog-open and boot, not a watch; the
`#[cfg(not(windows))]` stubs are compiled by no gate; and the module's unit tests run only on
the Windows CI job, since the glue does not build on the Linux dev host. Verification is
WINDOWS-BUILD §10 v0.3.23, all of it field-only.

## Amendment (2026-09-14) — host-testable firewall policy

`mast_core::firewall` owns the rule records, target, verdict, matching functions and
netsh script generation. Its unit tests run in the existing host-side `cargo test -p
mast-core` gate. The app retains COM collection, current-executable discovery, temporary
script lifetime, UAC/netsh execution and the serialized IPC status. Rule interpretation,
script content and UI outcomes are unchanged; no Windows API is needed to test the policy.

## Amendment (2026-09-17) — the phone can own the PTY size, as a lease

Decision 5's "the phone never resizes" is what made the phone readable at all, and it has one
known cost: the phone renders the PTY's own grid as text, so a TUI drawing at the desktop's
width fragments at the phone's (v0.3.22 amendment). The only correct narrow layout comes from
the TUI itself — a PTY that follows the phone, tmux's `window-size latest`. This amendment adds
that, deliberately reversible from the phone.

1. **Ownership lives in the session, not in the remote crate.** `PtySession` keeps a
   `SizeOwner` (`Desktop`/`Mobile`) plus the desktop pane's last reported size, and every
   transition and the PTY call it makes happen **under the existing `master` guard** — a
   desktop `resize` racing a phone claim cannot end as "owner mobile, PTY desktop".
   `PtySession::resize` — the path the desktop's fit and attach nudge already used — records
   the pane size **even while suppressed** and applies it only when the phone is not owning.
   That is what makes *Desktop* restore the *current* pane size: a window, zoom or workspace
   resize during mobile mode updates the record without touching the PTY.
2. **The wire is one authenticated mutation**: `POST /api/tabs/{id}/resize?session=<token>`
   with `mode=mobile&cols=&rows=` or `mode=desktop`. Session-token rules are the input path's
   (a mismatch is 409 and changes nothing); the response carries the applied
   `X-Mast-Size-Owner`/`Cols`/`Rows`, and mobile sizes are clamped to 20–400 columns and 5–150
   rows. Every `/screen` reply carries `X-Mast-Size-Owner` too, so the phone's two buttons are
   painted from server truth — lease lapse, another phone's press and a tab restart all happen
   server-side.
3. **Ownership is a lease, and polls keep it alive.** A token-matched `/screen` poll refreshes
   an active claim (any phone watching the tab keeps the layout it is looking at); the lease is
   **30 s**, so a phone that is locked, killed or off Wi-Fi does not hold the desktop hostage.
   A lapsed lease is restored by whichever comes first: the next token-matched poll — which is
   also how a returning phone gets a desktop-sized first frame — or the next desktop resize.
   A poll without a matching token neither renews nor releases (it cannot speak for the
   session it is looking at).
4. **The phone decides once, on a button press.** The size is a snapshot of the visible output
   area (measured character grid minus one column of slack, `mobile-size.ts`); the keyboard
   opening or closing afterwards changes nothing — no viewport listener feeds this path, which
   is the point (a PTY that resizes with the keyboard redraws the TUI under the user's hands).
5. **Disposal returns the size early; the lease is the net.** Leaving the tab, or the page
   itself going away (`pagehide`), sends a `keepalive` `mode=desktop`; the lease covers the
   paths that never run (crash, battery, network loss).

Accepted costs and limits. The desktop pane shows the phone's narrow layout while the phone
owns the size — its terminal keeps its own geometry, so the TUI's redraw is drawn at phone
width until the size is released (the cost the backlog named). If the phone vanishes *and* the
desktop is not touched, the narrow PTY outlives the lease: nothing polls and nothing resizes,
and the next window resize, zoom, splitter drag or workspace switch (attach nudge) restores it.
Last press wins when two phones disagree, and both see the loser's result on their next poll.
A restarted tab is a new session owned by the desktop — the phone's stale token gets 409 from
`/resize` and a reset from `/screen`. Verification: WINDOWS-BUILD §10 "Phone-controlled PTY
size" — field-only, since the layout question needs a real phone and a real TUI.

## Amendment (2026-09-17) — a secure pairing path over Tailscale, behind a Secure/Normal choice

Superseded in part by the 2026-11-25 amendment: the dialog's Tailscale mode now reaches the PC by
its tailnet address over plain HTTP, without `serve`. The HTTPS `serve` path below is still the
route to home-screen install and web push, and is still not started.

The plain-HTTP limit above is not hypothetical on a shared network, and it hard-blocks the two
features that were rejected partly because of it — home-screen install and web push ("push in
particular cannot work over plain HTTP on a LAN"). Building TLS into mast was the costly half
of every fix: a self-signed certificate has to be trusted on the phone (profile install on
iOS), a stable hostname has to exist anyway or origin-bound state (localStorage, the home-screen
icon, later a push subscription) dies with a DHCP lease, and TLS would pull a certificate stack
into a crate whose whole point is a small dependency surface.

1. **The *Pair phone* dialog offers two modes: Secure (Tailscale) and Normal (trusted LAN).**
   Normal is the existing surface, unchanged: LAN HTTP, the QR carries `http://<ip>:<port>/#t=…`,
   and the warning that anyone with the Wi-Fi password can read the token and the typed text
   stays in the dialog. Secure is the path below. The choice is presented at pairing time
   because that is the moment the user is deciding how their phone will reach their PC.

2. **Secure means Tailscale, and mast terminates no TLS.** Tailscale's `serve` runs inside the
   installed client: `tailscale serve --bg --https=443 http://127.0.0.1:<remote port>` maps
   HTTPS on the tailnet to the local listener, terminating TLS in the daemon with an
   automatically provisioned certificate for `<machine>.<tailnet>.ts.net`. mast keeps binding
   `0.0.0.0:<port>` and speaks plain HTTP on the loopback hop; nothing in `crates/mast-remote`
   changes for this. The pairing QR then carries `https://<machine>.<tailnet>.ts.net/#t=…`.

3. **The dialog guides; what mast automates stays behind a button and is verified after.** If
   Tailscale is not installed on the PC, Secure shows the download link and a retry (the shape
   the firewall dialog already uses). If it is installed, mast reads the node's DNS name
   (`tailscale status --json`) and the serve state (`tailscale serve status`), and offers to run
   the `serve` mapping — the firewall amendment's precedent: one explicit user act, a narrow
   write, and success judged by re-reading state rather than by the command's exit code. Port
   forwarding through `serve` needs no elevation per Tailscale's docs; that is to be confirmed
   on the field machine before the button is wired. The tailnet's HTTPS certificates must be
   enabled in the Tailscale admin console by the user — mast cannot do it, so the dialog names
   that as the next step when certificate provisioning fails.

4. **Both modes can be live at once, and they are different origins.** The listener serves the
   LAN and the loopback hop at the same time, so the modes are not exclusive; a phone paired
   over the ts.net name has a different origin and its own token copy in storage (the token
   file is the same secret). Switching modes therefore means re-pairing — accepted, and the
   reason the choice lives in the pairing dialog.

5. **What the secure origin buys.** Traffic on the phone's leg is WireGuard-encrypted and the
   bearer token is no longer readable by a LAN peer; the origin is stable across DHCP changes
   and works away from home; and it is the prerequisite for the home-screen *install* on
   Android and for web push on both platforms. Push itself is still not started — this
   amendment removes its blocker, not the work.

Accepted costs and limits. A third-party client and a tailnet account join the setup (the cost
ADR-0016 already named for this upgrade path), and the phone keeps a VPN profile (always-on
cost, battery). The tailnet name and machine names are published in the public certificate
ledger when HTTPS is enabled — a privacy step the dialog should say out loud. Tailnet clients
reach the server from `127.0.0.1` through the proxy, so the per-IP limiter degenerates to one
bucket shared by the user's own devices; the token remains the gate. The surface becomes
reachable from any device in the tailnet — device identity, not the LAN, is the perimeter — and
Funnel (public internet exposure) is not part of this. The `serve` mapping is Tailscale-side
state that survives mast restarts, but its absence must surface as a pairing-dialog failure,
not a silent timeout.

Not implemented. This amendment records the direction and the contract sketch; no code changed
with it. The field checklist (both phone platforms, the admin-console step, the away-from-home
case) belongs in WINDOWS-BUILD §10 with the implementation.

## Amendment (2026-09-19) — ownership moves only on a successful PTY resize

The 2026-09-17 lease amendment said "every transition and the PTY call it makes happen under
the existing `master` guard". That was necessary but not sufficient: the guard kept two racing
callers from interleaving, while a **failed** `master.resize` (ioctl error, or a master that is
alive but no longer answering) still moved ownership first. The result was the split state the
amendment was meant to prevent, in a form the guard cannot see — owner mobile with the PTY at
the desktop size (or the reverse), which suppresses every desktop resize until the lease lapses.

1. **A claim or a release transfers ownership only after `master.resize` returns `Ok`.**
   `resize_mobile` keeps its previous lease value when the apply fails, so the desktop's
   resizes are not suppressed and the phone can press *Mobile* again; `release_mobile_size`
   keeps the mobile lease when the restore fails, so a later release (or the next lapsed-lease
   heartbeat) retries instead of leaving the PTY narrow with a desktop owner. The lapsed-lease
   restore in `renew_mobile_lease` and the desktop `resize` path likewise clear the expired
   record only after an apply succeeds — the next poll (or the next desktop resize) retries,
   where before a failed restore was handed to "the next desktop resize" that may never come.
2. **Only a successful resize reply writes the owner into the phone's lifetime state.**
   The button paint used to be the reply's only effect, so a *Back*/*pagehide* between the
   reply and the next poll skipped the release and parked the desktop on the narrow layout
   until the lease lapsed. The reply's owner is now stored where the dispose/pagehide path
   reads it; the reply's cols/rows are deliberately **not** stored — the screen instance's
   geometry still comes from the next `/screen` meta, which is what keeps `needsRecreate`
   honest.
3. **Leaving during an in-flight claim still hands the size back.** If the page goes away
   while a `mode=mobile` request is on the wire, the successful reply is answered with the
   same `keepalive` `mode=desktop` the ordinary dispose path sends. A release that fails is
   not recorded as a success: the local owner stays mobile, so a later leave retries, and the
   30 s lease remains the net. A page restored from the back-forward cache is alive again:
   `pageshow` clears the leaving flag, or its next *Mobile* press would be handed back the
   moment it succeeded.
4. **A screen reply cannot undo a newer resize reply.** Each successful resize bumps a
   request-ordering stamp; a poll whose request predates the stamp keeps the local owner
   instead of applying the stale `X-Mast-Size-Owner` it carries. Size, session and reset
   fields are unaffected, and the next poll restores server truth.

Verification: the failure branches run on the dev host with a test-only resize-failure
injection point in `PtySession` (`cargo test -p mast-core`, four cases: failed claim, failed
release, failed lapsed restore, failed desktop resize) plus the existing unix PTY integration suite; the phone
lifecycle is locked by `npx vitest run src/remote/tab-view.test.ts` (success-then-Back,
in-flight leave, failed keepalive, stale poll). Field items 5–7 of WINDOWS-BUILD §10
"Phone-controlled PTY size" cover what only a real phone and TUI can answer.


## 2026-09-20 패키지 전용 방화벽 규칙의 허용 오판 수정

실제 PC의 Microsoft Store 인바운드 규칙에는 `PFN`과 `LUOwn` 제한이 있었지만
기존 수집기는 `ApplicationName`만 읽었다. 빈 경로를 모든 프로그램으로 해석해
mast의 UDP 허용 규칙이 없어도 `allowed`를 반환하고 허용 버튼을 숨겼다.

`INetFwRule3`의 패키지 ID·로컬 사용자 소유자와 서비스 이름을 함께 수집하고,
이 범위가 지정된 규칙은 일반 데스크톱 mast에 대한 허용·차단 근거에서 제외한다.
조회 실패를 빈 값으로 치환하지 않는다. 제한이 없는 모든 프로그램 규칙과
mast 실행 파일에 대한 규칙은 기존 프로토콜·포트·프로필·주소 판정을 유지한다.

검증은 TCP·UDP 각각에 대해 패키지·소유자·서비스 전용 규칙의 거부와 일반 규칙의
허용을 확인한다. Windows 네이티브 테스트는 정책에 등록하지 않은 COM 규칙으로
소유자 범위 수집과 판정을 검증한다. 실제 UAC 및 휴대폰 재연결은 별도 실기 확인이다.

## Amendment (2026-09-24) — native macOS host and application firewall

The same `remote` settings key enables Local HTTP in the native Apple Silicon build. It remains
off by default: with no key, macOS starts no listener or listener thread and creates no token
file. When enabled, the host stores the token as `remote-token` in the app data directory beside
`state.json`; the path is normally `~/Library/Application Support/app.mast.desktop/remote-token`.
The phone keeps its Local HTTP pairing token in browser local storage. Local HTTP remains plain
HTTP and is intended for a trusted LAN.

macOS Application Firewall decisions are application-scoped, not port- or protocol-scoped.
The pairing dialog reads the global firewall state, block-all state and the current executable's
entry in the firewall app list (`socketfilterfw --listapps`). `--getappblocked` is not used as
evidence: it answers "permitted" for paths that are not in the list at all, so an unlisted
executable is reported as not yet allowed rather than allowed. Output that does not match the
known formats (including the current and older block-all wording) is reported as unknown. Its status covers both Local HTTP over TCP and Secure Remote over UDP, and an allow
rule can cover other incoming connections for that executable as well. Mast requests administrator
approval only after the user presses **Allow in macOS Firewall**; it adds and unblocks the current
executable (both steps are attempted even if adding reports it is already listed), then re-reads
the status. It does not change global firewall state or block-all. The
separate macOS incoming-connection prompt, when shown by the OS, is not the same flow. Windows
continues to use its existing port, profile and rule-name checks without change.

Automated macOS tests cover parsing known `socketfilterfw` responses, unknown output, application
scope, argument quoting and post-allow re-detection. A real allow/decline prompt and enabled,
blocked and block-all system states remain device checks; they are not recorded as passed here.

## Amendment (2026-11-25) — Tailscale pairing by the tailnet address, without `serve`

The user chose the cheaper path to reach the PC from another network: the phone and the PC join
the same tailnet, and the phone opens the existing Local HTTP surface at the PC's tailnet address.
Tailscale then carries the traffic between networks and encrypts it, so mast needs no TLS, no
`tailscale` CLI call and no Tailscale-side state.

1. **The dialog's Tailscale mode is a second QR for the same server.** It shows
   `http://<tailnet IPv4>:<port>/#t=<token>`: the same `remote` key, TCP listener, token file and
   firewall section as Local HTTP. The Local HTTP QR is unchanged. With `remote` unset the mode
   points at `settings.json`, as Local HTTP does. The command is `remote_tailscale_pairing`, which
   shares `remote_pairing`'s state handling and differs only in the address.
2. **The address comes from the routing table, as `lan_ip()` does.** The glue connects a UDP
   socket to `100.100.100.100:53` (Tailscale's MagicDNS address; no packet is sent) and reads the
   local address the route chose. While Tailscale is connected that route goes through its
   interface, and the address is in 100.64.0.0/10. When Tailscale is stopped or not installed, the
   default route answers with the LAN address. The range check is
   `mast_remote::tailscale::tailnet_ipv4`, which runs as a host test. Outside the range the dialog
   says Tailscale is not connected. It does not tell "not installed" from "stopped", and it shows
   no QR rather than a wrong one.
3. **What the phone gets.** WireGuard encrypts the phone's leg, so a LAN or café peer can no longer
   read the token or the typed text. Inside the tunnel mast still speaks plain HTTP. Tailnet peers
   connect from their own 100.x addresses with no proxy, so the per-IP limiter works per device. A
   node keeps its tailnet address, so the pairing survives DHCP changes and network moves. The
   origin differs from the LAN QR, so the phone keeps a separate token copy for it (same secret).
4. **The perimeter is the tailnet.** Any device in the user's tailnet can reach the port; the token
   is the gate, as on the LAN. The listener still binds `0.0.0.0`, so LAN exposure is exactly
   Local HTTP's. Windows applies the profile of the adapter a packet arrives on, so the existing
   `domain,private` rule admits tailnet peers only while the Tailscale adapter is Private. A PC
   whose Wi-Fi is Public is then reachable over Tailscale and not from the LAN.

Accepted limits. No HTTPS origin, so home-screen install and web push stay blocked; that is the
2026-09-17 `serve` path, still not started. A PC wired directly into a carrier CGNAT network that
uses 100.64.0.0/10 without Tailscale would have its LAN address read as a tailnet address. That
QR still works on that LAN. A Tailscale client that stops routing the MagicDNS address through
its interface would make the mode report "not connected", a loud failure rather than a wrong QR.
An allow rule scoped to `LocalSubnet` is judged allowed by the firewall check but may not admit
tailnet peers.

Verification: `cargo test -p mast-remote tailscale` (range edges, LAN addresses, IPv6) and
`npx vitest run src/features/pairing` (the mode is selectable, uses the TCP firewall commands and
never the LAN pairing command, shows the not-connected reason without a firewall section, and drops
a late URL after Back). The device checks are WINDOWS-BUILD §10 "Unreleased — Tailscale pairing
field verification".

## Amendment (2026-12-11) — keep the HTTP listener alive across transient accept errors and bound client requests

Field use over Tailscale (Windows, PowerShell mode, phone locked and reopened later) hit permanent
disconnects where reloading the phone page did not reconnect. Two faults in the Local HTTP path
explained permanent listener loss and hung polling:

1. **The accept loop treats transient OS errors as survivable instead of dropping the listener.**
   `accept_loop` previously continued only on `ErrorKind::Interrupted` and returned silently on
   every other `TcpListener::accept` error, closing the listening socket until mast was restarted.
   Because every response sends `Connection: close` and the phone polls every 2 s, mobile suspend,
   preconnect cancellation, or a Tailscale path blip can surface `WSAECONNRESET` / `ECONNABORTED`
   or transient resource/network errors (`WSAENETDOWN`, `WSAEMFILE`, `WSAENOBUFS`, `WouldBlock`)
   from `accept()`.
   - Per-connection transient errors (`ConnectionAborted`, `ConnectionReset`, `ConnectionRefused`,
     `TimedOut`) continue immediately and log at most once per 60 s (`remote: transient accept error
     (continuing): ...`).
   - Resource and network errors back off exponentially from 50 ms to 1 s, logging once per episode
     (`remote: accept error (retrying): ...`) and resetting on the next accepted connection.
   - Only fatal listener invalidation (`InvalidInput`, `Unsupported`, and OS-specific
     `EBADF`/`EFAULT`/`EINVAL`/`ENOTSOCK`/`EOPNOTSUPP`/`WSANOTINITIALISED`) exits the loop, always
     logging `remote: accept loop stopped: ...` unless shutdown was requested.
2. **Every Local HTTP `fetch()` carries a 10 s deadline covering headers and body read.**
   `apps/mast/src/remote/api.ts` previously awaited `fetch()` and body reads without a timeout, so
   a half-open TCP connection after phone lock or a Tailscale path change could hold
   `PollSchedule.inFlight` and `InputQueue` blocked for minutes. Each request now uses an
   `AbortController` and a 10 s `REQUEST_TIMEOUT_MS` race; timed-out requests abort the underlying
   fetch, ignore late responses (including a late 401), and reject with `RequestTimeoutError` so
   the 2 s poll loop recovers automatically once the tunnel returns.

Verification: `cargo test -p mast-remote` (error classification, throttled transient-error survival,
backoff/reset/fatal logging, shutdown quiet exit, dropped-connection integration) and
`npx vitest run src/remote/api.test.ts` (hung fetch timeout, stalled body timeout, timer cleanup,
late 401 suppression, `PollSchedule` recovery). Field checks remain WINDOWS-BUILD §10 "Unreleased —
Tailscale pairing field verification" item 6.

# mast UX 개선 묶음 계획

여러 에이전트를 돌리는 사용자가 기다리는 에이전트에게 바로 가고(알림 클릭·대기 탭 이동), 긴 터미널 출력에서 찾고(검색),
단축키와 `mast` 명령을 앱 안에서 찾아보고(안내 창), 밝은 화면을 고르고(테마), 에이전트가 같은 워크스페이스의 다른 탭 화면을
읽을 수 있게(`mast read`) 하는 다섯 PR 의 설계와 검증 절차다. 쓰지 않을 때의 비용은 늘리지 않는다.

이 문서는 진행 중인 작업의 계획이다. 각 PR 이 끝나면 결정을 ADR 로 옮기고, 마지막 PR 이 이 파일을 지운다 (`CLAUDE.md` Docs).

## 확정된 결정 (2026-12-02, 사용자)

- 테마는 `dark`/`light` 두 가지이고, 바꾸면 앱을 다시 실행해야 반영된다.
- 새 키 세 개는 `Alt+Shift` 조합만 가로채고 같은 글자의 `Ctrl+Shift` 는 터미널로 보낸다.
- `mast read` 는 기본 꺼짐이다. `paneRead` 설정은 켜고 끄는 즉시 반영된다.
- `mast read` 의 화면 변환은 Rust(`mast-core`)에서 하고, 그 용도로 `vt100` 의존성을 더한다
  (새 크레이트: `vt100`, `vte`, `unicode-width`, `arrayvec`).
- 기능별로 PR 을 나눈다.
- 검수 기준: 코드의 간결함, 구현의 깔끔함, 코드 최소화, 실행 시 리소스 소모 최소화.

줄인 것: 검색은 살아 있는 터미널에서 현재 일치 항목만 표시한다. 단축키 판정 코드는 표로 옮기지 않고, 안내용 표와 그 표를 실제 판정에
대조하는 테스트를 둔다. 토스트 클릭의 탭 이동은 프런트 한 곳에서 한다. 질의 회신 경로(`/tmp`)의 심볼릭 링크 보강은 넣지 않는다.

제외: 사이드바 카드의 git 표시, 키보드로 분할 크기 조절, 사이드바 접기, `mast wait`, 폰 앱·푸시 알림, 명령 팔레트,
테마의 `system` 값과 터미널 16색 직접 지정.

## PR 순서

| PR | 브랜치 | 청크 | base |
|---|---|---|---|
| A | `feat/notification-navigation` | C1, C2 | `main` |
| B | `feat/terminal-search` | C3 | A 브랜치 |
| C | `feat/shortcut-help` | C4 | B 브랜치 |
| D | `feat/dark-light-theme` | C5, C6 | C 브랜치 |
| E | `feat/pane-read` | C7, C8 | D 브랜치 |

앞 PR 이 아직 머지되지 않았으면 다음 브랜치는 앞 브랜치 위에 쌓고, 앞 PR 이 머지되면 `main` 기준으로 맞춘다.
각 PR 이 자기 결정을 ADR 에 옮기고, 마지막 PR(E)이 이 계획 파일을 지운다.

## 완료 조건의 세 단

1. **로컬 게이트** — 청크를 끝냈다고 보는 기준.
2. **PR CI** (`windows-gates`) — push 뒤에 돈다. 실패하면 그 PR 에서 고친다.
3. **사용자 실기** — `docs/WINDOWS-BUILD.md` §10 에 `pending` 체크리스트로 적는다. 청크 완료와 PR 제출을 막지 않는다.
   실행하지 않은 실기를 확인됐다고 적지 않는다.

## 공유 계약

### K1. 키

- Windows 새 키는 `alt && shift && !ctrl && !meta` 에서만 가로챈다: `U`(대기 탭으로 이동), `F`(검색), `/` 와 그 shift 결과 `?`(안내 창).
  같은 글자의 `Ctrl+Shift` 조합은 가로채지 않고 터미널로 간다. 기존 단축키의 Ctrl/Alt 양쪽 별칭과 `d` 의 구분은 그대로다.
- macOS: `⌘⇧U`, `⌘F`, `⌘/` (`meta && !ctrl && !alt`; U 는 shift, F 와 / 는 shift 없이).
- `isComposing` 이면 가로채지 않는다. 토글(검색·안내)과 대기 탭 이동의 반복 keydown 은 소비만 하고 다시 실행하지 않는다.
- 키를 추가하는 PR 이 `shared/keys.ts` 상단 주석의 정본 표와 README 키 표를 함께 고친다.
- 내장 브라우저 페이지에 키보드 포커스가 있을 때 앱 단축키를 메인 UI 로 넘기는 목록(`src-tauri/src/browser/windows.rs`·
  `browser/macos.rs` 의 `is_mast_shortcut`, macOS 의 `ansi_key`)에도 같은 PR 이 새 키를 넣는다. Windows 는 alt 한정이다.
  토글과 대기 탭 이동은 그 경로에서도 반복 keydown 을 소비만 한다(전달되는 합성 이벤트에는 repeat 가 없다).
  검색 키(F)는 넘기지 않는다 — 검색 대상은 활성 터미널이고, 페이지에 포커스가 있으면 활성 탭이 터미널이 아니다.
  macOS 의 `⌘F` 는 페이지 자신의 찾기 키이기도 하다.
- 안내 창(C4)은 **표시용 표** 하나를 읽는다. 표의 각 항목은 (키 조합, 설명)이고, 테스트가 표의 모든 전역 키 조합을 `keyAction` 에 넣어
  설명된 동작이 나오는지 Windows·macOS 양쪽으로 확인한다. `keyAction` 의 기존 분기는 표 판정기로 옮기지 않는다.

### K2. 대기 탭과 알림

- 대기 탭: 터미널 상태가 running 이고 `agentStatus === "needsInput"` 인 탭. unread 여부와 무관하다.
- 순서: `state.workspaces` 배열 순 → 워크스페이스 안에서는 pane ID 오름차순 → pane 의 `tabs` 순. 현재 위치(활성 워크스페이스·활성 pane·
  활성 탭) **다음**부터 원형으로 찾는다. 후보가 없으면 상태를 바꾸지 않고 상태 줄에 `No tabs need input` 을 잠깐 보인다
  (기존 `flashInfo` — 스스로 사라진다. 다음 조작 때까지 남는 문구는 터미널 영역을 계속 줄이므로 쓰지 않는다). 후보가 현재 탭
  하나뿐이면 아무 일도 하지 않는다.
- "탭을 연다" = `activateTab` → `focusPane` → `switchWorkspace` 를 `dispatchUI` 로 순서대로 보낸다(이미 만족한 단계는 건너뛴다).
  코어의 `activateTab`·`focusPane` 은 비활성 워크스페이스에도 적용되므로, 전환을 마지막에 보내면 목적지를 최종 상태로 한 번만 그린다.
  중간 실패는 뒤 명령을 보내지 않는다. 새 코어 명령은 만들지 않는다.
- 토스트 클릭: Windows `notify_toast` 가 탭의 안정 ID 를 받아 `on_activated` 를 등록한다. 콜백은 (1) 메인 창을 앞으로 가져오고
  (show·unminimize·set_focus, 메인 스레드에서) (2) 탭 ID 를 메인 웹뷰에 이벤트로 보낸다. 이동은 프런트가 최신 스냅샷에서 그 탭의 현재
  위치를 찾아 위의 "탭을 연다"를 그대로 부른다. Rust 는 모델 명령을 dispatch 하지 않는다. 탭이 없어졌으면 아무 일도 하지 않는다.
  창은 `get_window("main")` 으로 찾는다(브라우저 탭의 자식 웹뷰가 붙으면 `get_webview_window` 는 None 이다). 창을 올린 뒤
  메인 UI 웹뷰에 포커스를 준다(브라우저 페이지 웹뷰가 포커스를 갖고 있던 경우).
  알림 클릭은 대상 탭에 입력 포커스를 준다 — 이미 보이는 탭이어도, 포커스 보호 중인 입력(`data-keep-focus`: 메모장·카드 이름 편집)에
  커서가 있어도 그렇다. 대기 탭 이동 키는 다른 이동 키처럼 포커스 보호를 따른다.
  더 이상 needsInput 이 아니어도 그 탭으로 간다.
- 범위: 실행 중인 같은 프로세스 안의 클릭만. 앱을 껐다 켠 뒤 남은 토스트는 다루지 않는다. 클릭이 WebView 리로드와 겹치면 이벤트를
  놓칠 수 있다(한계로 문서화). macOS 는 `osascript` 배너 그대로이고 클릭 처리가 없다.
- 방문이 `agentStatus` 를 바꾸지 않는다. 토스트 판정·포커스 억제·`toast.log` 규칙은 그대로다.

### K3. 테마와 설정

- `theme`: `"dark"` | `"light"`. 없거나 `null` 이면 dark. 그 밖의 값·타입은 설정 오류(다른 키와 같이 시작 실패).
- **부팅 값 고정**: 앱이 시작할 때 읽은 값이 다시 실행할 때까지의 실행값이다. 프런트 색(CSS·xterm), OSC 10/11 질의 응답(`sink.rs`),
  새 셸의 시작 색(`scripts/wsl/launch.sh`, `scripts/macos/launch.sh`)이 모두 그 값을 쓴다. PowerShell 통합 스크립트는 시작 색을 내지 않으므로 그대로 둔다. `get_ui_settings` 는 파일이 바뀌어도 부팅 값을 돌려준다
  (`browser`·`windowsShell` 선례). 살아 있는 셸의 stdin 에 색 명령을 넣지 않는다.
  예외(받아들인 한계): 실행 중 `settings.json` 을 읽을 수 없게 되면 다음 리로드에서 `get_ui_settings` 가 실패해 화면은 기본값(dark)으로 그려지고
  셸 색·질의 응답은 부팅 값으로 남는다. 설정 오류가 화면에 표시되고, 파일을 고쳐 리로드하면 돌아온다 (ADR 에 적는다).
- dark 는 지금 값 그대로다 (fg `#cccccc`, bg `#1e1e1e`, ANSI 16색·CSS 변수 불변). light 시작값: 앱 bg `#ffffff`, panel `#f3f3f3`,
  fg `#24292f`, muted `#57606a`, border `#8c959f`, accent `#005fb8`, error `#a1260d`, warn `#7a4b00`; 터미널 fg `#24292f`, bg `#ffffff`,
  선택 `#b6d7ff`. light 의 글자/배경 조합은 대비를 값으로 계산해 본문 4.5:1 에 못 미치면 조정한다.
  light 의 터미널 ANSI 16색은 GitHub Light 의 터미널 팔레트를 시작값으로 하고, 배경 대비가 기본 8색 4.5:1·밝은 8색 3:1 이상임을
  테스트로 고정한다 (흰 배경에서 `white`·`brightWhite` 도 읽혀야 한다).
- 에이전트의 테마 (사용자 결정 2026-12-03: 자동 대비 보정은 넣지 않는다. 에이전트는 mast 에서만 쓴다):
  `mast config set theme <값>`(과 `reset theme`)은 저장한 뒤 (1) 앱을 다시 실행해야 적용된다고 알리고 (2) Claude Code·Codex·
  Antigravity CLI 의 테마도 같은 쪽으로 바꿀지 묻는다 (실제로 바뀔 수 있는 것은 Claude Code 와 Antigravity CLI 이고, 질문이 Codex 는 바뀌지 않는다고 함께 알린다).
  동의했을 때만 바꾼다. 표준 입력이 터미널이 아니면 묻지 않고 바꾸지도 않으며, 그 사실을 출력한다. 판정은 표준 입력의 터미널 여부 하나다 —
  명령을 PTY 로 돌리는 에이전트 도구에서는 질문이 나올 수 있다.
  - 바꾸는 방법 (2026-12-03 각 에이전트의 공식 문서와 이 PC 의 파일로 확인):
    - Claude Code: `~/.claude/settings.json` 의 `theme`. 문서는 테마를 이 파일에 저장되는 사용자 설정으로 적는다. 값은 `dark`·`light`·
      `dark-daltonized`·`light-daltonized`·`dark-ansi`·`light-ansi`, 그리고 `auto`, `custom:<slug>`. 설정 파일은 감시되어 실행 중에도 반영된다.
    - Antigravity CLI: `~/.gemini/antigravity-cli/settings.json` 의 `colorScheme`. 기본 `terminal`(터미널 색을 쓴다). 그 밖에 `light`·`dark`·
      `solarized light`·`solarized dark`·`colorblind-friendly light`·`colorblind-friendly dark`·`tokyo night`.
    - Codex: light/dark 설정이 없다 (`[tui] theme` 은 구문 강조 테마다). 바꾸지 않고 그렇게 알린다.
  - 값 규칙: 지금 값에 반대쪽 낱말(`dark`/`light`)이 있으면 그 낱말만 바꾼다 (`dark-daltonized` → `light-daltonized`,
    `solarized dark` → `solarized light`). 이미 같은 쪽이면 그대로 둔다. 어느 쪽도 아닌 값(`auto`, `custom:…`, `terminal`, `tokyo night`)은
    건드리지 않는다. Antigravity CLI 는 키가 없으면 기본값 `terminal` 로 본다. Claude Code 는 키가 없으면 목표 값을 명시적으로 쓴다 —
    문서상 그때는 옛 `~/.claude.json` 의 값이 쓰일 수 있어 지금 값을 단정할 수 없다 (옛 파일은 읽지도 고치지도 않는다).
  - 설정 파일이 없으면 만들지 않는다. 내용이 JSON 객체가 아니면 건드리지 않는다. 심볼릭 링크면 링크를 유지하고 가리키는 파일을 고친다.
    다른 키와 키 순서를 보존하고 원자적으로 저장한다. 교체 직전에 파일이 읽을 때와 같은지 확인해, 바뀌었으면 덮어쓰지 않고 실패로 알린다 (에이전트가 참여하는 lock 이 없으므로 최선의 보호다). 저장은 2칸 들여쓰기 JSON 으로 다시 쓴다 (문서에 밝힌다).
  - 변경은 동의 즉시 CLI 가 한다. 에이전트 설정 파일은 CLI 가 도는 WSL·macOS 홈에 있고, Claude Code 의 테마 파일은 실행 중 계속
    다시 쓰이는 상태 파일(`~/.claude.json`)이 아니다. 실행 중인 Claude Code 는 바로 바뀌므로, mast 를 다시 실행하기 전까지 터미널 색과
    어긋날 수 있음을 알린다. (이전 판의 "다음 mast 시작 때 적용"은 이 확인으로 필요 없어졌다.)
  - 에이전트별 결과(바꿈·이미 같음·그대로 둠·파일 없음·지원 안 함·실패)를 출력한다. PowerShell 모드에는 `mast config` 가 없어 이 기능도 없다.
- macOS 의 셸 시작 색 출력은 선택된 테마와 어긋나지 않아야 한다 (같은 색을 내거나, 내지 않는다 — 구현 때 `scripts/macos/tests` 기대값과 함께 정한다).
- 글꼴 등 다른 키의 리로드 반영은 이 묶음에서 바꾸지 않는다. §10 에 실기 확인 항목을 넣고, `docs/SETTINGS.md` 의 "재시작 필요" 문구는
  사용자가 실기로 확인한 키에 대해서만 뒤에 고친다.
- `paneRead`: boolean. 없거나 `null` 이면 false. 다른 타입은 설정 오류. **읽기 요청을 받을 때마다** 서버가 `settings.json` 을 읽어 판정한다.
  그 시점에 파일을 못 읽거나 잘못됐으면 요청은 `io_error` 로 실패하고 메시지에 `read_ui_settings` 의 사유를 싣는다(켜진 것으로도,
  `disabled` 로도 치지 않는다). 검증은 파일 전체에 걸리므로 다른 키가 잘못돼도 실패한다. 프런트로 값을 넘기지 않는다
  (`UiSettings` 필드에 `#[serde(skip_serializing)]`). PowerShell 모드에서는 효과가 없다(문서에 적는다). "설정은 부팅 때 한 번"의
  예외라는 사실은 ADR-0005 추가 기록과 `docs/SETTINGS.md` 에 남긴다.
- `mast config` (공용 `scripts/wsl/mast-config.py`, macOS 도 같은 파일)는 `theme`·`paneRead` 의 get/set/reset 과 도움말을 지원하고,
  적용 시점을 키별로 맞게 적는다 (`theme`: 재시작, `paneRead`: 즉시).

### K4. `mast ls` 와 `mast read`

- `mast ls`: list-tabs 회신의 각 탭에 `agentStatus`(`"running"` | `"needsInput"` | `"idle"`)를 더한다. 기존 키와 값은 그대로다. 표에는
  COMMAND 앞에 AGENT 열을 더하고, 필드가 없는 회신(옛 앱)에는 `?` 를 보인다. 열 위치는 계약이 아니고 JSON 키가 계약이다.
  표 렌더러는 WSL(`provision.rs` 의 히어독)과 macOS(`scripts/macos/mast.py`) 두 곳이고 사용법 문구의 열 이름도 함께 고친다.
- CLI: `mast read [--lines N] <target>`. target 은 `mast send` 와 같다(`#<id>` 또는 제목의 유일한 부분 일치). N 기본 100, 범위 1..1000.
  빈 target 은 CLI 와 서버가 모두 거부한다. 성공하면 줄마다 LF 를 붙여 stdout 에 쓴다(종료 코드 0, 줄이 0개면 아무것도 쓰지 않는다).
  이것은 "성공은 result JSON 한 줄"이라는 `mast-presentation.py` 관례의 예외이므로 스크립트 머리말에 적는다. 실패는 기존 관례대로
  stderr 에 `{"error": {"code", "message"}}`, 종료 코드 1. 사용법 오류는 2. 시간 초과 문구는 읽기에 맞게 따로 둔다
  ("이미 반영됐을 수 있다"는 안내를 쓰지 않는다).
- wire: 기존 질의 채널의 kind 를 `read:<base64 JSON>` 으로 쓴다 (`browser:<base64>` 선례). 요청 JSON 은 `{"target": string, "lines": integer}`.
- 서버 처리 순서: (1) `paneRead` 확인 — 꺼져 있으면 대상 확인보다 먼저 `disabled` (2) 인자 검증 — `invalid_params`
  (3) `resolve_send_target` 그대로 — 같은 워크스페이스, 자기 제외, running 터미널, 유일 매치. 실패는 `no_match` / `ambiguous`
  (4) 대상 세션의 `screen_since(None)` 로 cols·rows·원본 바이트를 얻는다. 그 사이 세션이 사라졌으면 `no_match`
  (5) `mast-core` 의 변환 함수로 마지막 N행을 얻는다 (6) `{"result": {"tab": <id>, "lines": [..]}}` 를 기존 회신 경로로 쓴다.
  직렬화한 본문이 1 MiB 를 넘으면 서버가 `too_large` 오류 본문으로 바꿔 쓴다(`write_reply_file` 에는 크기 검사가 없다).
- 변환 함수(`mast-core`, 순수): 입력은 원본 바이트·cols·rows·N, 출력은 마지막 최대 N개의 **물리 행** 문자열. 오른쪽 공백과 끝의 빈 행은
  없앤다. 사이의 빈 행은 남긴다. 터미널 에뮬레이터(`vt100`)로 해석하고 스크롤백은 N 으로 묶는다. 제어 시퀀스를 정규식으로 지우는 방식은
  쓰지 않는다. 출력에는 제어 문자가 없어야 한다. cols 나 rows 가 0 이면 빈 결과다(`vt100::Parser::new` 는 0 을 받지 않는다).
  화면과 조금 다를 수 있다는 한계를 스킬 문서에 한 줄 적는다 (대체 화면 전환은 preamble 로 다시 세우지 않음, 보관 창이 시퀀스 중간에서
  시작할 수 있음, `vt100` 이 아는 DEC 모드가 xterm 보다 적음).
- 불변식: 읽기는 `screen_since(None)` 만 쓴다 — attach·ACK·resize·write·lease 갱신이 없다. 모델 revision·unread·agentStatus 가 바뀌지 않는다.
  기존 질의 경로(blocking 풀, `MAX_IN_FLIGHT` 8) 안에서 돈다. Dispatcher 잠금은 대상 해석·탭 ID·distro 조회까지만 잡는다.
  세션 핸들 조회, `screen_since`, 변환, 파일 쓰기는 잠금 밖에서 한다(전송 경로 `sink.rs` 의 선례와 같다). 화면 내용과 원본 바이트를 로그에 남기지 않는다. 프런트·WebView 는 이 경로에 없다.
- 회신 경로는 기존 `decode_reply_path`·`write_reply_file` 을 그대로 쓴다 (문자열 수준 검사라는 기존 한계는 백로그에 남는다).
  CLI 는 `_query_once` 가 kind 이름으로 만드는 크기 초과 문구(`read reply exceeds …`)를 `too_large` 로 옮긴다.
- 오류 코드: 서버가 내는 `disabled`, `invalid_params`, `no_match`, `ambiguous`, `too_large`, `io_error`(설정 파일 오류)와,
  CLI 쪽 공용 헬퍼가 내는 `timeout`·`too_large`·`io_error`.
- PowerShell 모드의 `mast` 는 `update` 만 받는다(변경 없음). Codex 의 `~/.codex/AGENTS.md` 관리 블록에는 `read` 를 넣지 않는다.

## 청크

로컬 게이트의 공통 명령 (워크트리 루트에서):

```bash
export PATH="$HOME/.local/node/bin:$HOME/.cargo/bin:$PATH"
cargo test -p mast-core
cargo test -p mast-remote
cargo test -p mast-agy-hook
(cd apps/spike && npm run build && npx vitest run)
(cd apps/mast && npm run build && npm run audit:secure-remote && npm run audit:secure-remote:self-test && npx vitest run)
git diff --check
```

`apps/mast/src-tauri` 를 고친 청크는 Windows 대상 컴파일을 로컬에서 추가로 돌린다 (이 PC 의 Windows `cargo.exe`, 워크트리 루트에서):

```bash
WSLENV=CARGO_INCREMENTAL CARGO_INCREMENTAL=0 /mnt/c/Users/sjkwo/.cargo/bin/cargo.exe clippy -p mast-app --all-targets --target x86_64-pc-windows-msvc -- -D warnings
WSLENV=CARGO_INCREMENTAL CARGO_INCREMENTAL=0 /mnt/c/Users/sjkwo/.cargo/bin/cargo.exe test -p mast-app --target x86_64-pc-windows-msvc <고친 모듈의 필터>
```

새 워크트리에서는 먼저 `apps/mast` 와 `apps/spike` 에서 `npm ci` 를 돌린다. Windows debug 빌드는 이 PC 에서 처음이라
첫 `cargo.exe clippy` 는 의존성 전체를 컴파일해 오래 걸린다.
ARM64 clippy 와 나머지 필터는 PR CI 가 본다. 셸·CLI 스크립트를 고친 청크는 `python3 scripts/macos/tests/test_native.py -v`,
`test_transport.py -v`, `test_shells.py -v` 를 더한다.

### C1 — 대기 탭 이동 키 (PR A)

- 목표: `Alt+Shift+U`(macOS `⌘⇧U`)로 다음 대기 탭을 연다.
- 선행: 없음.
- 소유 파일: `apps/mast/src/shared/keys.ts`, `shared/keys.test.ts`, `shared/macos-keys.test.ts`, `app/navigation/actions.ts`,
  `app/navigation/actions.test.ts`, `app/main.ts`, `features/notifications/needs-input.ts`, `needs-input.test.ts`, 브라우저 포커스 중 전달 목록
  `apps/mast/src-tauri/src/browser/windows.rs`·`browser/macos.rs`, `README.md`(키 표),
  `docs/adr/0007-keyboard-model.md`, `docs/plans/ux-improvements-plan.md`(이 문서 — PR A 가 추가).
- 변경 동작: K1 의 U 키, K2 의 후보 선택(순수 함수)과 "탭을 연다" 함수. 이 함수는 C2 가 그대로 부른다.
- 완료 조건: 여러 워크스페이스·분할·같은 제목·마지막 후보에서의 순환·현재 위치가 후보가 아닌 경우·후보 없음·현재 탭이 유일한 후보를
  테스트한다. `Ctrl+Shift+U` 와 조합 중 입력은 가로채지 않는다. 반복 keydown 으로 여러 탭을 건너뛰지 않는다. 키 입력이 없을 때 도는
  새 타이머·캐시가 없다.
- 로컬 게이트: 공통 명령 + Windows clippy + `cargo.exe test … browser`.

### C2 — 토스트 클릭으로 탭 열기 (PR A)

- 목표: Windows 알림을 누르면 그 탭이 열리고 입력 포커스가 간다.
- 선행: C1.
- 소유 파일: `features/notifications/needs-input.ts`·테스트, `app/main.ts`, `infrastructure/backend.ts`,
  `apps/mast/src-tauri/src/commands.rs`, 필요하면 `src-tauri/src/main.rs`; `docs/adr/0006-osc-notification-routing.md`,
  `docs/WINDOWS-BUILD.md` §10, `README.md`.
- 변경 동작: K2 의 토스트 클릭. 토스트 대상에 탭 ID 를 싣는다. 콜백은 창을 앞으로 가져오고 메인 UI 웹뷰에 포커스를 준 뒤
  탭 ID 를 이벤트로 보낸다. 프런트의 클릭 처리 함수가 탭을 열고 K2 의 포커스 규칙을 적용한다.
- 완료 조건: 프런트의 클릭 처리 함수를 DOM 테스트로 고정한다 — 포커스 보호 중인 입력에 커서가 있을 때 이미 보이는 탭,
  다른 워크스페이스의 탭, 없는 탭. 콜백 실패는 `winlog!` 로
  남기고 제목·본문은 로그에 넣지 않는다. 콜백을 보관하는 상한 없는 목록이 없다. macOS·기타 유닉스의 `notify_toast` 동작은 그대로다.
- 로컬 게이트: 공통 명령 + Windows clippy + `cargo.exe test … commands::tests`.
- 실기(§10 pending): 떠 있는 토스트 클릭, 알림 센터에 쌓인 토스트 클릭, 앱 최소화·다른 앱 포커스·다른 워크스페이스·배경 탭,
  이동·삭제된 탭, 클릭 뒤 타이핑이 그 터미널로 들어가는지, 알림 센터 클릭으로 mast 가 하나 더 뜨지 않는지.

### C3 — 터미널 검색 (PR B)

- 목표: `Alt+Shift+F`(macOS `⌘F`)로 활성 pane 의 살아 있는 터미널에서 문자열을 찾는다.
- 선행: PR A.
- 소유 파일: `apps/mast/package.json`, `package-lock.json`, `src/features/terminal/view.ts`, `features/workspace/workspace-view.ts`
  (활성 터미널 뷰에 닿는 데 필요하면), `app/navigation/actions.ts`·테스트, `app/main.ts`, `shared/keys.ts`·테스트, `app/styles.css`,
  새 파일 `features/terminal/search.ts`·`search.test.ts`; `README.md`, `docs/adr/0007-keyboard-model.md`,
  `docs/adr/0030-optional-runtime-cost.md`, `docs/WINDOWS-BUILD.md` §10.
- 변경 동작: `@xterm/addon-search`(후보 0.16.0 — 설치해 xterm 6.0.0 과 맞는지 확인하고 lock 에 고정)를 첫 검색 때 동적 import 한다.
  찾기 줄은 pane 위에 겹쳐 뜨고 PTY 크기를 바꾸지 않는다. 대소문자 무시 literal 검색. Enter 는 가장 최근 출력에서 시작해 위(더 오래된 쪽)로, Shift+Enter 는 아래(더 최근 쪽)로 찾고 끝에서 순환,
  Esc 로 닫고 터미널로 포커스를 돌린다. 일치 없음은 찾기 줄에 표시한다. 현재 일치 항목만 표시하고 전체 강조는 넣지 않는다.
  활성 탭이 터미널이 아니면 상태 줄로 알린다. 탭·워크스페이스가 바뀌면 찾기 줄을 닫고 애드온을 해제한다.
  찾기 줄이 열려 있는 터미널로 밖에서 오는 포커스(다른 pane 에서 넘어온 뒤의 포커스 보상)는 찾기 입력칸이 받는다.
  포커스가 이미 그 터미널 안(본문이나 찾기 입력칸)에 있으면 누른 곳에 둔다. 모듈을 읽는 동안 포커스가 다른 곳으로
  옮겨졌으면 찾기 줄을 열지 않고, 읽는 동안 키를 한 번 더 누르면 닫힌 상태로 끝난다. 찾기 입력칸의 Enter 는 진행 중인
  스크롤 복원을 끝내 찾은 위치를 지킨다. 찾기 줄은 pane 마다 따로 열릴 수 있다.
  찾기는 Enter 를 누를 때 실행한다(입력할 때마다 버퍼를 훑지 않는다).
- 완료 조건: 실제 xterm(테스트는 기존 방식대로)으로 스크롤백·한글·wide 문자·일치 없음·검색 중 출력 증가·로딩 중 탭 닫힘을 검증한다.
  찾기 줄의 Enter·Esc 는 조합 중이면 조합이 먼저다. 검색어가 PTY 로 가지 않는다. 검색 모듈과 애드온이 진입 번들의 정적 import 에 없다.
  기존 IME 어댑터 테스트와 `tooling/ime-composition.test.ts` 가 통과한다.
- 로컬 게이트: 공통 명령 + `cd apps/mast && npm ls @xterm/xterm @xterm/addon-search`. Rust 는 고치지 않는다.
- 넣지 않는 것: 죽은 탭의 기록 뷰 검색, 정규식·단어 단위 옵션, 이전/다음 버튼, 검색 이력.

### C4 — 단축키·명령 안내 창 (PR C)

- 목표: `Alt+Shift+/`(macOS `⌘/`)로 단축키와 `mast` 명령을 보는 비모달 창을 연다.
- 선행: PR B.
- 소유 파일: `shared/keys.ts`·`keys.test.ts`·`macos-keys.test.ts`, `app/navigation/actions.ts`·테스트, `app/main.ts`, `app/styles.css`,
  새 파일 `features/shortcut-help/view.ts`·`view.test.ts`; `README.md`, `docs/adr/0007-keyboard-model.md`,
  `docs/adr/0030-optional-runtime-cost.md`, `docs/WINDOWS-BUILD.md` §10; 브라우저 포커스 중 전달 목록
  `apps/mast/src-tauri/src/browser/windows.rs`·`browser/macos.rs`.
- 변경 동작: K1 의 표시용 표와 일치 테스트. 창은 첫 사용 때 동적 import 하고 `<dialog open>`(비모달)으로 띄운다. 내용은 앱 단축키와
  `mast ls`·`send`·`open`·`diff`·`config`·`update`·`browser`·`id`·`layout` 의 한 줄 설명이다 (실제 CLI 와 대조). PowerShell 모드에서는
  `mast update` 만 안내한다. 터미널·뷰어 한정 키(복사·붙여넣기 등)는 담당 표면을 적어 안내하고 전역 키로 만들지 않는다.
  `mast read` 는 C8 이 기능과 함께 넣는다.
- 브라우저 포커스 중 전달 목록에 `/` 를 넣을 때 Windows `is_mast_shortcut` 의 alt 한정 키(방향키·U·`/`)를 한 조건으로 묶는다
  (PR A 검수에서 미룬 정리).
- 완료 조건: 같은 키와 Esc(창에 포커스가 있을 때)로 닫힌다. 닫을 때 포커스가 창 안에 있으면 열기 전에 메인 화면에서 포커스가 있던 요소로 돌아가고, 그런 요소가 없거나
  포커스를 받지 못하면 활성 pane 으로 간다. 내장 브라우저 페이지에서 연 경우에도 같은 규칙이고 페이지로는 돌려주지 않는다
  (메모장 닫기와 같다). 포커스가 창 밖에 있으면 건드리지 않는다. 메모장과 함께 열려도 서로를 닫지 않는다.
  내장 브라우저는 기존 `dialog[open]` 감지로 숨는다. 모듈이 진입 번들의 정적 import 에 없다. 기존 Alt 길게 누르기 배지는 그대로 동작한다.
  위치·크기 저장, 드래그, 클릭 실행, 명령 입력은 넣지 않는다.
- 로컬 게이트: 공통 명령 + Windows clippy + `cargo.exe test … browser`.

### C5 — 테마 실행값과 터미널 색 (PR D 전반)

- 목표: 설정부터 셸 시작 색·색 질의 응답·터미널까지 같은 테마로 시작한다.
- 선행: PR C.
- 소유 파일: `apps/mast/src-tauri/src/commands.rs`, `main.rs`, `state.rs`(부팅 값 보관에 필요하면), `host.rs`, `sink.rs`,
  `platform/macos.rs`; `scripts/wsl/launch.sh`, `scripts/macos/launch.sh`;
  `scripts/wsl/mast-config.py`; `src/infrastructure/backend.ts`, `features/terminal/settings.ts`, `app/main.ts`; 관련 테스트
  (`apps/mast/tests/config-cli.test.ts`, `scripts/macos/tests/`, `scripts/win/tests/`), 새 테스트 `features/terminal/settings.test.ts`.
- 변경 동작: K3 의 `theme` 검증·부팅 고정·전달, `mast config` 지원, 셸 시작 색과 OSC 질의 응답을 선택된 테마로 맞춘다. 새 세션·복원 세션·
  Restart 모두 같은 값을 쓴다.
- 완료 조건: 잘못된 값 거부, 알 수 없는 키 보존, 설정 CLI 의 원자 저장·lock 회귀 없음. 설치 스크립트 버전(`provision.rs` 의 `SETUP_VERSION`)을 올려
  기존 WSL 설치에 새 설정 헬퍼가 다시 깔리게 한다 (헬퍼나 CLI 를 바꾸는 뒤 PR 도 같다). 시작 표식이 첫 출력이라는 기존 계약 유지.
  fg/bg 값이 Rust 와 TS 사이에서 어긋나지 않음을 테스트로 묶는다. 테마를 바꿀 때의 안내·질문과 에이전트 테마 변경(K3)을
  테스트한다: 동의 없음·터미널 아님이면 에이전트 설정이 그대로다. 실행 중 설정 감시·세션별 테마 캐시가 없다.
- 로컬 게이트: 공통 명령 + macOS 파이썬 테스트 3종 + Windows clippy + `cargo.exe test … commands::tests`·`host::tests`·`sink::tests`.

### C6 — light 표면과 문서 (PR D 후반)

- 목표: light 에서 앱 표면이 읽힌다.
- 선행: C5.
- 소유 파일: `app/styles.css`, `features/terminal/settings.ts`, `features/viewers/text/highlight.ts`, `app/main.ts`, 색 리터럴을 검사하는
  기존 테스트; `README.md`, `docs/SETTINGS.md`, `docs/adr/0023-command-line-settings.md`, 새 ADR(테마의 색 동기화와 부팅 고정 이유,
  번호는 그때의 다음 번호), `docs/WINDOWS-BUILD.md` §10.
- 변경 동작: 루트 선택자 하나로 dark(기본)/light 를 가른다. `styles.css` 의 색 리터럴을 테마 토큰으로 옮긴다(QR 의 흑백처럼 뜻이 있는
  색은 그대로). 구문 강조는 선택된 테마의 스타일 하나만 지연 로드한다(light 는 `highlight.js/styles/github.css` — `vs.css` 는 흰 배경에서 일부 색의 대비가 낮다. `github.css` 에서 4.5:1 에 못 미치는 토큰 색은 light 에서만 덮어쓴다).
  글자 밑에 깔리는 hover·활성 배경은 테두리 색과 다른 토큰을 쓴다 (light 의 테두리 색은 배경으로 쓰기에 어둡다). 폰 번들은 건드리지 않는다.
- 완료 조건: light 팔레트의 글자/배경 조합 대비를 값으로 계산한 테스트. 설정을 받기 전 dark 로 잠깐 그려지는지 확인하고, 그렇다면
  §10 에 한계로 적거나 첫 그리기 전에 적용한다(더 작은 쪽). 처음 열지 않은 뷰어·하이라이터는 로드되지 않는다.
- 로컬 게이트: 공통 명령.
- 실기(§10 pending): light/dark 로 각 표면 확인, 테마 변경이 재시작 뒤에만 반영되는지, 글꼴 설정이 `Ctrl+Shift+R` 로 반영되는지,
  테마를 바꾸며 에이전트 테마 변경에 동의했을 때 재시작 뒤 Claude Code·Codex·Antigravity CLI 의 화면이 읽히는지, 동의하지
  않았을 때 에이전트 설정이 그대로인지.

### C7 — 읽기 변환·설정 키·ls 상태 (PR E 전반, 코어)

- 목표: 화면 바이트를 줄로 바꾸는 순수 함수와, 읽기에 필요한 설정·목록 계약을 코어와 CLI 설정에 넣는다.
- 선행: PR D.
- 소유 파일: `crates/mast-core/Cargo.toml`, `Cargo.lock`, `crates/mast-core/src/lib.rs`, 변환 모듈(새 파일 하나, 테스트 포함),
  `crates/mast-core/src/command.rs`·`command/queries.rs`·`command/tests.rs`(TabInfo.agentStatus), `crates/mast-core/src/session.rs`
  (테스트만), `scripts/wsl/mast-config.py`, `apps/mast/tests/config-cli.test.ts`. `src-tauri` 는 건드리지 않는다
  (`UiSettings.pane_read` 는 읽는 코드가 생기는 C8 이 넣는다 — C7 에 넣으면 읽히지 않는 필드로 clippy 가 실패한다).
- 변경 동작: K4 의 변환 함수(`vt100` 의존성 추가), `agentStatus` 필드, K3 의 `paneRead` 키의 `mast config` 지원.
- 완료 조건: 변환 테스트 — CR 덮어쓰기, 커서 이동·지우기, UTF-8 이 바이트 경계에서 잘린 입력, 한글·wide 문자, 자동 줄바꿈, alt screen,
  빈 화면, N 이 가진 행보다 클 때, N=1·1000, cols 또는 rows 가 0, 시퀀스 중간에서 시작하는 입력, OSC(제목·클립보드)와 DSR 이 섞인
  입력에서 출력에 제어 문자가 없음. `list_tabs` 의 기존 키가 그대로이고 `agentStatus` 가 모델 값과 같다. `screen_since(None)` 호출 전후로
  세션의 `stats()`·`size()` 가 같다는 것을 `mast-core` 의 세션 테스트(리눅스)로 고정한다. 추가된 크레이트 목록과 각 라이선스·최소 Rust
  버전을 결과에 적는다.
- 로컬 게이트: 공통 명령 + `python3 scripts/macos/tests/test_native.py -v` + Windows `cargo.exe clippy -p mast-core -p mast-app --all-targets
  --target x86_64-pc-windows-msvc -- -D warnings`.

### C8 — 읽기 질의·CLI·문서 (PR E 후반)

- 목표: `mast config set paneRead true` 뒤 `mast read '#<id>'` 가 실제 화면 줄을 돌려준다.
- 선행: C7.
- 소유 파일: `apps/mast/src-tauri/src/sink.rs`(질의 분기와 그 테스트), `apps/mast/src-tauri/src/commands.rs`(`UiSettings.pane_read`
  파싱·검증·테스트, `skip_serializing`), 세션 스냅샷에 닿는 데 필요한 기존 글루 파일,
  `apps/mast/src-tauri/src/provision.rs`(WSL `mast` 스크립트의 `read` 분기, `ls` 표의 AGENT 열, 도움말), `scripts/wsl/mast-presentation.py`,
  `scripts/macos/mast.py`, `apps/mast/src-tauri/src/platform/macos.rs`(자산 목록이 바뀌면), `features/shortcut-help/view.ts`(read 한 줄);
  테스트 `apps/mast/tests/presentation-cli.test.ts`, `provision-setup.test.ts`, `hook-example.test.ts`, `scripts/macos/tests/`;
  문서 `scripts/wsl/skills/mast/SKILL.md`, `scripts/wsl/skills/mast-send/SKILL.md`, `scripts/wsl/claude-hook-example.md`
  (질의 kind 목록과 list-tabs 스키마), `docs/adr/0005-inter-pane-text-passing.md`, `docs/SETTINGS.md`, `README.md`, `CLAUDE.md`
  (백로그의 pane 읽기 항목), `docs/WINDOWS-BUILD.md` §10, `docs/MACOS.md`; 계획 파일 `docs/plans/ux-improvements-plan.md` 삭제.
- 변경 동작: K4 의 서버 처리 순서와 CLI. 읽기 처리는 `AppHandle` 없이 테스트할 수 있는 함수로 둔다 — 입력은 `paneRead` 판정 결과
  (`Result<bool, String>`), `&Dispatcher`, 세션 스냅샷을 얻는 통로, 요청자, payload (`presentation.rs` 의 `FakeHost` 선례).
  별도 `mast-read.py` 를 만들지 않고 `mast-presentation.py` 의 인자·회신 처리에 `read` 를 넣는다.
  스킬 문서의 "다른 pane 의 출력을 읽을 방법이 없다"는 문장은 "기본 꺼짐, 켜면 `mast read`" 로 바꾼다.
- 완료 조건: 꺼짐·켜짐·설정 파일 오류(`io_error`), 빈 target, 범위 밖·정수가 아닌 N, 다른 워크스페이스·자기·뷰어·죽은 탭, 모호한 제목,
  1 MiB 초과(`too_large`)를 글루 테스트로 고정한다. 읽기 전후로 모델 revision 이 그대로다 (세션의 flow·크기 불변은 C7 의 코어 테스트). CLI 는 정상 출력·사용법 오류·`disabled`·시간 초과·너무 큰 회신을 검증한다.
  `mast ls` 는 기존 열과 JSON 키를 유지한다. 설정을 끄면 다음 요청부터 바로 거부된다.
- 로컬 게이트: 공통 명령 + macOS 파이썬 테스트 3종 + Windows clippy + `cargo.exe test … sink::tests`·`provision::tests`.
- 실기(§10 pending): 꺼진 상태 실패 → 켠 직후 성공 → 끈 직후 실패, 다른 워크스페이스 ID, 창이 가려진 상태에서의 읽기, 출력이 쏟아지는
  탭 읽기.

//! Tauri 커맨드 — 프론트엔드 ↔ mast-core 글루.
//!
//! 세 갈래로 나뉜다:
//!
//! - **구조 변이** (`dispatch`, `get_state`): `Mutex<Dispatcher>` 를 잡는다.
//!   dispatch 는 내부 스폰이 블로킹이라 전체를 `spawn_blocking` 에서 돈다.
//! - **핫패스** (`attach_terminal`/`write_stdin`/`send_raw`/`resize`/`ack_output`/
//!   `get_stats`): Dispatcher lock 을 절대 타지 않는다 — `SessionManager`·sink
//!   레지스트리의 짧은 내부 lock 만 스친다. write·resize 는 블로킹 가능성이
//!   있어 `spawn_blocking`, ack 은 뮤텍스 갱신 + condvar notify 뿐이라 sync 즉시
//!   처리한다 (paused 재개 최단 경로 — spike 와 동일 규율).
//! - **뷰어 파일 접근** (`fs_list_dir`/`fs_stat`/`fs_read_chunk`): 상태를
//!   건드리지 않는 읽기 전용 콘텐츠 플레인이라 Dispatcher lock 도 관리 상태도
//!   타지 않는다. 9P(`\\wsl.localhost`) I/O 와 distro 질의(프로세스 스폰)가 전부
//!   블로킹이라 **경로 해석까지 통째로** `spawn_blocking` 안에서 돈다.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use tauri::ipc::{Channel, InvokeResponseBody, Response};
use tauri::{AppHandle, Manager, State};
use mast_core::command::{Command, CommandError, CommandOutput, Dispatcher, NewTab};
use mast_core::model::{TabId, WorkspaceId};
use mast_core::notes::{NoteAccess, NoteScope, NoteStore, SaveOutcome};
use mast_core::record::RecordStore;
use mast_core::session::{PtySession, SessionId};
#[cfg(not(target_os = "macos"))]
use mast_core::wslpath;

use crate::state::{publish_state, AppState};
use crate::wsl_health::{self, WslStatusDto};
use crate::winlog;

/// `get_stats` 직렬화형 (spike 이식). 코어 `SessionStats` 는 serde 의존이 없어
/// 글루 DTO 로 내보낸다. `id` 는 레지스트리 발급 `SessionId` — 커맨드·이벤트의
/// id 와 같은 공간이다.
#[derive(serde::Serialize)]
pub struct SessionStatsDto {
    pub id: SessionId,
    pub bytes_out: u64,
    pub pending: usize,
    pub paused: bool,
    pub osc_count: u64,
    pub last_osc: Option<String>,
    pub alive: bool,
}

/// id 로 세션 핸들을 얻는다. 매니저 내부 lock 은 이 조회 안에서만 잡힌다 —
/// 반환된 핸들에 대한 호출은 전부 lock 밖에서 이뤄진다.
fn session(state: &AppState, id: SessionId) -> Result<Arc<PtySession>, String> {
    state
        .sessions
        .get(id)
        .ok_or_else(|| format!("unknown session id: {id}"))
}

/// 이 명령이 터미널 셸 스폰을 일으키는가 — "진단 전 스폰 금지" 의 대상 판별이다.
/// 뷰어 탭 생성·분할(tab 없음)은 스폰이 없으므로 진단을 기다리지 않는다.
fn creates_terminal(cmd: &Command) -> bool {
    match cmd {
        Command::CreateWorkspace { tab, .. } => matches!(tab, Some(NewTab::Terminal { .. })),
        Command::CreateTab { tab, .. } => matches!(tab, NewTab::Terminal { .. }),
        Command::SplitPane { tab, .. } => matches!(tab, Some(NewTab::Terminal { .. })),
        _ => false,
    }
}

/// 이미 닫혔거나 없는 워크스페이스를 범위로 준 메모 요청의 거절 사유.
const UNKNOWN_WORKSPACE: &str = "unknown workspace";

/// notes 작업 잠금을 잡고, workspace 범위면 그 ID 가 지금 상태에 있는지 Dispatcher
/// 잠금을 **짧게** 빌려 확인한다. 파일 I/O 는 이 함수 밖에서 Dispatcher 잠금 없이
/// 일어나고, 잠금 순서는 항상 notes → Dispatcher 다 (역순 금지 — `state.rs`).
fn notes_access<'a>(
    notes: &'a NoteStore,
    dispatcher: &Mutex<Dispatcher>,
    scope: NoteScope,
) -> Result<NoteAccess<'a>, String> {
    let access = notes.lock()?;
    if let NoteScope::Workspace { workspace } = scope {
        if dispatcher
            .lock()
            .unwrap()
            .state()
            .workspace(workspace)
            .is_none()
        {
            return Err(UNKNOWN_WORKSPACE.to_owned());
        }
    }
    Ok(access)
}

fn read_note(
    notes: &NoteStore,
    dispatcher: &Mutex<Dispatcher>,
    scope: NoteScope,
) -> Result<String, String> {
    notes_access(notes, dispatcher, scope)?.read(scope)
}

fn save_note(
    notes: &NoteStore,
    dispatcher: &Mutex<Dispatcher>,
    scope: NoteScope,
    expected: &str,
    content: &str,
) -> Result<SaveOutcome, String> {
    notes_access(notes, dispatcher, scope)?.save(scope, expected, content)
}

fn workspace_has_note(
    notes: &NoteStore,
    dispatcher: &Mutex<Dispatcher>,
    workspace: WorkspaceId,
) -> Result<bool, String> {
    notes_access(notes, dispatcher, NoteScope::Workspace { workspace })?.has_content(workspace)
}

/// 구조 변이의 실제 실행부 — CloseWorkspace 만 메모 파일 경계를 함께 통과한다.
///
/// 닫기는 notes 잠금을 **dispatch 가 끝날 때까지** 쥔다. 삭제와 구조 닫기 사이에
/// 저장이 끼어들면 이미 지운 파일이 되살아나고, 반대로 닫기가 먼저 끝나면 늦은
/// 저장은 [`UNKNOWN_WORKSPACE`] 로 거부되어 되살아나지 않는다. 다른 명령은 notes
/// 잠금을 타지 않는다.
///
/// 기존 CloseWorkspace 의 실패 조건은 대상 부재뿐이다
/// (`command/mutations.rs`). 메모를 지운 뒤 닫기가 실패하는 창을 만들지 않으려고
/// 그 조건을 삭제 전에 확인한다. `publish` 는 성공했을 때만 Dispatcher 잠금
/// 안에서 부른다 — 실패 경로는 emit 도 저장 예약도 하지 않는다.
fn dispatch_with_notes(
    notes: &NoteStore,
    dispatcher: &Mutex<Dispatcher>,
    cmd: Command,
    publish: impl FnOnce(&Dispatcher),
) -> Result<CommandOutput, CommandError> {
    let _close_access = match &cmd {
        Command::CloseWorkspace { workspace } => {
            let workspace = *workspace;
            let access = notes
                .lock()
                .map_err(|message| CommandError::NoteStorage { message })?;
            if dispatcher
                .lock()
                .unwrap()
                .state()
                .workspace(workspace)
                .is_none()
            {
                return Err(CommandError::UnknownTarget {
                    target: format!("workspace {}", workspace.0),
                });
            }
            access
                .delete_workspace(workspace)
                .map_err(|message| CommandError::NoteStorage { message })?;
            Some(access)
        }
        _ => None,
    };
    let mut d = dispatcher.lock().unwrap();
    let mut out = d.dispatch(cmd)?;
    publish(&d);
    if let CommandOutput::TabReopened { resume, .. } = &mut out {
        let hint = d.take_reopened_hint();
        drop(d);
        // 새 탭은 이미 표시됐다. 직전 닫기의 파일 정리가 늦어져도 다른 탭 조작을 막지 않는다.
        *resume = hint.and_then(|rx| rx.recv_timeout(std::time::Duration::from_secs(2)).ok());
    }
    Ok(out)
}

/// 구조 변이 단일 진입점 — 커맨드 bus. 성공 시 `state-changed` 로 새 스냅샷을
/// emit + 저장 예약하고(`publish_state`) `CommandOutput` 을 돌려준다 (dev 훅·
/// MCP 가 생성 id 를 후속 조작에 쓴다). 실패(`CommandError`)는 상태 불변이
/// 보장되므로 emit 도 저장도 하지 않는다.
#[tauri::command]
pub async fn dispatch(
    app: AppHandle,
    state: State<'_, AppState>,
    cmd: Command,
) -> Result<CommandOutput, CommandError> {
    // 활동 신호용 판별 — cmd 는 아래 클로저로 move 되므로 먼저 본다.
    let is_workspace_switch = matches!(cmd, Command::SwitchWorkspace { .. });
    // 새 워크스페이스의 distro 도 먼저 복사해 둔다 (성공 후 프로비저닝 대상).
    // 부팅 때 없던 distro 가 이 경로로만 들어오므로 여기가 두 번째 호출 지점이다.
    let created_distro = match &cmd {
        Command::CreateWorkspace { distro, .. } => Some(distro.clone()),
        _ => None,
    };
    // 탭이 사라지는 세 경로 — 성공하면 그 탭이 물고 있던 세션·sink 가 모델에서 끊기므로,
    // 레지스트리에 남은 것이 없는지 dispatch 뒤에 확인한다 (ADR-0018 D5의 실행 지점).
    let closes_tabs = matches!(
        cmd,
        Command::CloseTab { .. } | Command::ClosePane { .. } | Command::CloseWorkspace { .. }
    );
    let provision_app = app.clone();
    let audit_app = app.clone();
    // 전체를 spawn_blocking 에서: CreateTab 의 셸 스폰(프로세스 생성 — 수십 ms
    // 블로킹)이 Dispatcher lock 아래에서 일어난다 (출력 핫패스와 무관해 수용한다).
    // 메인(이벤트 루프) 스레드는 잡지 않는다.
    let dispatcher = Arc::clone(&state.dispatcher);
    let notes = Arc::clone(&state.notes);
    let wsl_for_dispatch = Arc::clone(&state.wsl);
    let wsl_for_provision = Arc::clone(&state.wsl);
    let result = tauri::async_runtime::spawn_blocking(move || {
        // 터미널을 만드는 명령은 **진단이 끝난 뒤에만** 실행한다 (진단 전 스폰 금지).
        // 기다리는 자리가 Dispatcher lock **밖**이라는 것이 요점이다 — 락을 쥔 채
        // 기다리면 무관한 핫패스가 전부 밀린다. 준비 여부의 최종 판정은 host.rs 의
        // 스폰 게이트가 하고, 그 사유가 SpawnFailed 로 표면화된다.
        if matches!(cmd, Command::ReopenClosedTab) {
            let target = dispatcher.lock().unwrap().closed_terminal_workspace().map(|ws| ws.distro.clone());
            if let Some(distro) = target {
                wsl_health::ensure_target(&wsl_for_dispatch, crate::host::resolve_distro(distro));
            }
        } else if creates_terminal(&cmd) {
            let distro = match &cmd {
                Command::CreateWorkspace { distro, .. } => distro.clone(),
                Command::CreateTab { pane, .. } | Command::SplitPane { pane, .. } => {
                    let d = dispatcher.lock().unwrap();
                    d.state().workspaces.iter().find(|w| w.panes.contains_key(pane)).and_then(|w| w.distro.clone())
                }
                _ => None,
            };
            wsl_health::ensure_target(&wsl_for_dispatch, crate::host::resolve_distro(distro));
        }
        // emit + 저장 예약은 lock 안에서 — revision 과 상태가 일관된 스냅샷만
        // 나가고, 같은 상태가 디스크 저장으로도 예약된다.
        dispatch_with_notes(&notes, &dispatcher, cmd, |d| publish_state(&app, d))
    })
    .await
    // join 실패 = 위 클로저의 패닉(락 poison 등 프로그램 결함) — 가려서 ok 로
    // 만들지 않고 그대로 크게 터뜨린다.
    .expect("dispatch task panicked");
    // 성공한 dispatch 는 실제 사용자 활동이다 (UI·dev 훅 발).
    // SwitchWorkspace 성공은 추가로 pending 워치독의 "안전한 순간" 신호.
    if result.is_ok() {
        state.reset.user_input("dispatch");
        if is_workspace_switch {
            state.reset.workspace_switch();
        }
        // 워크스페이스가 실제로 생겼을 때만 — 이미 프로비저닝한 distro(부팅 때
        // 건 것 포함)는 `ensure_provisioned` 의 프로세스 수명 캐시가 걸러 낸다.
        if let Some(distro) = created_distro {
            crate::provision::ensure_provisioned(&provision_app, &wsl_for_provision, distro.as_deref());
        }
        // Dispatcher lock 은 위 `spawn_blocking` 클로저가 끝나며 이미 풀렸다 — 검사는
        // 그 lock 을 다시 잡으므로 여기서(await 뒤)가 가장 이른 안전한 지점이다.
        // 다시 `spawn_blocking` 인 이유는 이 함수 머리의 규율 그대로다: 검사는 그
        // lock 을 기다리고 고아를 찾으면 `kill` 까지 부르므로(그 tail 은 writer
        // mutex 를 기다린다) async 워커를 붙잡으면 무관한 커맨드의 재개가 밀린다.
        if closes_tabs {
            let joined = tauri::async_runtime::spawn_blocking(move || {
                match audit_app.try_state::<AppState>() {
                    Some(state) => {
                        crate::audit::run_audit(&audit_app, &state, "close");
                    }
                    None => winlog!("dispatch: managed state unavailable; audit skipped"),
                }
            })
            .await;
            // 검사가 터져도 닫기 자체는 성공이다 — 결과를 뒤집지 않되 조용히 넘기지도
            // 않는다.
            if let Err(err) = joined {
                winlog!("dispatch: audit task failed: {err}");
            }
        }
    }
    result
}

/// 메모 읽기 — 범위 파일의 UTF-8 원문. 파일이 없을 때만 빈 문자열이고, 잘못된
/// UTF-8·비정규 파일·2 MiB 초과는 오류다. workspace 범위는 살아 있는 ID 만 받는다.
/// 경로·distro 인자는 없고 크기 검증은 core 가 다시 한다.
#[tauri::command]
pub async fn notes_read(
    state: State<'_, AppState>,
    scope: NoteScope,
) -> Result<String, String> {
    let notes = Arc::clone(&state.notes);
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || read_note(&notes, &dispatcher, scope))
        .await
        .map_err(|err| format!("notes_read task join failed: {err}"))?
}

/// 메모 저장 — `expected` 가 디스크 원문과 같을 때만 원자 교체한다. 충돌은 오류가
/// 아니라 현재 원문을 실은 [`SaveOutcome::Conflict`] 로 돌려주고 파일을 건드리지
/// 않는다 (프런트가 기준만 갱신해 이어 저장한다).
#[tauri::command]
pub async fn notes_save(
    state: State<'_, AppState>,
    scope: NoteScope,
    expected: String,
    content: String,
) -> Result<SaveOutcome, String> {
    let notes = Arc::clone(&state.notes);
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || {
        save_note(&notes, &dispatcher, scope, &expected, &content)
    })
    .await
    .map_err(|err| format!("notes_save task join failed: {err}"))?
}

/// 워크스페이스 메모가 비어 있지 않은지 — 본문을 프런트로 가져오지 않고 길이만
/// 판정한다 (닫기 확인 문구용). 파일 없음만 false, 확인 불능은 오류다.
#[tauri::command]
pub async fn notes_workspace_has_content(
    state: State<'_, AppState>,
    workspace: WorkspaceId,
) -> Result<bool, String> {
    let notes = Arc::clone(&state.notes);
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || {
        workspace_has_note(&notes, &dispatcher, workspace)
    })
    .await
    .map_err(|err| format!("notes_workspace_has_content task join failed: {err}"))?
}

/// 셸이 없는 탭에 셸을 다시 띄운다 — `NotStarted`(시작 못 함)와 `Exited`(죽음) 양쪽이
/// 대상이고, pane 배너의 Retry / Restart 버튼이 이 커맨드를 부른다 (적격성 계약은
/// `Dispatcher::respawn_tab` rustdoc).
///
/// **성공·실패 어느 쪽이든 publish 한다.** `dispatch` 의 "실패 = 상태 불변" 계약과 달리
/// `Dispatcher::respawn_tab` 은 스폰이 실패하면 그 탭을 강등하고 revision 을 올리므로,
/// 성공 시에만 publish 하면 실패한 재시도가 화면에 닿지 않는다 (부팅 복원 경로인
/// `main.rs` 가 무조건 publish 하는 것과 같은 규율).
#[tauri::command]
pub async fn respawn_tab(
    app: AppHandle,
    state: State<'_, AppState>,
    tab: u64,
) -> Result<SessionId, CommandError> {
    let dispatcher = Arc::clone(&state.dispatcher);
    let records = Arc::clone(&state.records);
    let wsl = Arc::clone(&state.wsl);
    tauri::async_runtime::spawn_blocking(move || {
        // 준비되지 않은 distro 의 재시작 시도는 **상태를 건드리지 않고** 거부한다.
        // `Dispatcher::respawn_tab` 의 스폰 실패 강등(`Exited`)은 WSL 문제를 탭
        // 상태에 각인시켜, 사용자가 WSL 을 고쳐도 기록 뷰의 배지만 남는다 — 여기서
        // 걸러야 탭이 세션 없는 Running 으로 남아 재검사 후 살아난다.
        wsl.wait_for_first(crate::wsl_health::STATUS_WAIT);
        let blocked = {
            let d = dispatcher.lock().unwrap();
            mast_core::wsl::tab_distro(d.state(), TabId(tab)).and_then(|distro| {
                // 스폰 경로와 같은 해석 (요청값 → MAST_DISTRO → 기본).
                let requested = crate::host::resolve_distro(distro);
                mast_core::wsl::spawn_block_reason(&wsl.status(), requested.as_deref())
            })
        };
        if let Some(reason) = blocked {
            return Err(CommandError::SpawnFailed { message: reason });
        }
        let result = {
            let mut d = dispatcher.lock().unwrap();
            let result = d.respawn_tab(TabId(tab));
            publish_state(&app, &d);
            result
        };
        if result.is_ok() {
            forget_record_after_respawn(&records, TabId(tab));
        }
        result
    })
    .await
    .expect("respawn_tab task panicked")
}

/// 재시작에 **성공한** 탭의 기록 파일을 지운다 — 그 탭의 화면은 이제 새 셸의 것이고,
/// 남겨 두면 다음 exit 까지 낡은 화면이 파일로 남는다 (ADR-0018 수명 규칙).
///
/// 재시작 실패에는 부르지 않는다: 실패한 재시도가 사용자가 보던 마지막 화면을 지우면
/// 배너만 남은 빈 탭이 된다. 삭제 실패도 치명적이지 않아 로그로만 드러낸다 — 다음 exit
/// 의 덮어쓰기나 부팅 sweep 이 뒤를 받는다.
///
/// 삭제가 스폰 **뒤**라, 새 셸이 그 사이에 죽어 버리면 방금 쓰인 새 기록을 지운다
/// (탭은 Exited + 빈 기록 뷰). 창은 스폰→exit→파일 쓰기가 전부 들어가야 하는 폭이라
/// 감수한다 — 순서를 뒤집으면 스폰 실패 때 마지막 화면을 잃는 위 경우가 상시화된다
/// (ADR-0018 accepted limits).
///
/// 호출 지점이 둘(이 커맨드의 Restart 버튼 경로와 `boot.rs` 의 부팅 웨이브)이라 함수로
/// 뺐다. 둘 다 **Dispatcher lock 을 놓은 뒤** 부른다 (`state.rs` 잠금 규율).
pub(crate) fn forget_record_after_respawn(records: &RecordStore, tab: TabId) {
    if let Err(err) = records.remove(tab) {
        winlog!("could not remove the record of respawned tab {}: {err}", tab.0);
    }
}

/// 끝난 탭의 마지막 화면과 스크롤 페이지 유무를 보낸다. 기록이 없으면 끝의 플래그만 있다.
#[tauri::command]
pub async fn read_tab_record(state: State<'_, AppState>, tab: u64) -> Result<Response, String> {
    let records = Arc::clone(&state.records);
    let bytes = tauri::async_runtime::spawn_blocking(move || records.read(TabId(tab)))
        .await
        .map_err(|err| format!("read_tab_record task join failed (tab={tab}): {err}"))?
        .map_err(|err| format!("cannot read the record of tab {tab}: {err}"))?;
    // IPC에만 페이지 유무 한 바이트를 덧붙인다. 디스크의 기록 형식은 그대로다.
    let mut bytes = bytes.unwrap_or_default();
    bytes.push(u8::from(state.records.has_history(TabId(tab))));
    Ok(Response::new(bytes))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistorySource {
    Session(SessionId),
    Tab(TabId),
}

#[tauri::command]
pub async fn read_history_page(
    state: State<'_, AppState>,
    source: HistorySource,
    at: i64,
) -> Result<Option<mast_core::history::HistoryPage>, String> {
    let page = match source {
        HistorySource::Session(id) => {
            let pty = session(&state, id)?;
            tauri::async_runtime::spawn_blocking(move || pty.history_page(at))
        }
        HistorySource::Tab(tab) => {
            let records = Arc::clone(&state.records);
            tauri::async_runtime::spawn_blocking(move || records.history_page(tab, at))
        }
    };
    page.await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 현재 상태 스냅샷 (`{ revision, state }`) — 부팅·재동기화용.
/// async 인 이유: dispatch(spawn_blocking)가 스폰 수십 ms 동안 Dispatcher lock 을
/// 쥘 수 있는데, sync 커맨드로 메인 스레드에서 그 lock 을 기다리면 뒤에 줄 선
/// sync 핫패스(ack_output)까지 지연이 전파된다.
#[tauri::command]
pub async fn get_state(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || {
        let d = dispatcher.lock().unwrap();
        // 순수 데이터 직렬화라 실패는 프로그램 결함뿐 — 가리지 않고 패닉.
        serde_json::to_value(d.snapshot()).expect("state snapshot must serialize")
    })
    .await
    .map_err(|err| format!("get_state task join failed: {err}"))
}

/// 터미널 출력 스트림 접속(재접속). raw body
/// `[u64 LE end_offset][u64 LE history_end][u8 first_attach][replay bytes]` 를 돌려주고, 이후 출력은
/// `on_output` 채널로 `[u64 LE offset][u64 LE history_end][bytes]` 프레임이 흐른다. Dispatcher lock
/// 불필요 (핫패스).
///
/// `first_attach` (1 = 이 세션의 최초 attach): 프론트가 replay 속 단말 질의에
/// 대한 xterm 자동 응답을 허용할지 판정한다 — 최초 attach 의 질의는 아직 응답이
/// 안 간 라이브 질의(억제 시 conhost 가 CPR 대기로 셸이 멈춤), 재-attach 의
/// 질의는 이미 응답된 낡은 질의(재응답 시 stray `R`)다. `TerminalSink::mark_attached`
/// rustdoc 참조.
///
/// **순서 불변식**: 채널을 sink 슬롯에 먼저 장착하고 그 다음 `reattach()` —
/// 순서를 바꾸면 그 사이 출력이 스냅샷에도 채널에도 없는 유실 창이 생긴다
/// (`PtySession::reattach` rustdoc). 겹침은 프론트가 `offset < end_offset` 폐기로
/// dedup 하되 폐기분 포함 전량 ack 한다.
#[tauri::command]
pub fn attach_terminal(
    state: State<'_, AppState>,
    session: SessionId,
    on_output: Channel<InvokeResponseBody>,
) -> Result<Response, String> {
    let sink = state
        .sinks
        .get(session)
        .ok_or_else(|| format!("unknown session id: {session}"))?;
    let handle = self::session(&state, session)?;
    let first_attach = !sink.mark_attached();
    // 1) 채널 먼저 장착 —
    sink.attach(on_output);
    // 2) — 그 다음 reattach (flow 리셋 + 일관 스냅샷).
    let (end_offset, history_end, replay) = handle.reattach();
    let mut body = Vec::with_capacity(17 + replay.len());
    body.extend_from_slice(&end_offset.to_le_bytes());
    body.extend_from_slice(&history_end.to_le_bytes());
    body.push(u8::from(first_attach));
    body.extend_from_slice(&replay);
    Ok(Response::new(body))
}

/// 출력 채널 분리 — 뷰 dispose 시, 그리고 부트 리컨실 스윕(attach 하지 않는 전
/// 터미널 세션 대상)에서 호출된다. 채널 분리 후 이후
/// 출력은 Dropped(detach 모드)로 보상 롤백된다 (`TerminalSink::detach` rustdoc).
/// 이어서 `reset_flow()` 로 flow 계정까지 리셋한다 — 이미
/// paused 인 세션은 리더가 read 를 안 해 Dropped 롤백 경로 자체가 실행되지
/// 않으므로, detach 시점에 리셋해야 detach 된 세션이 어떤 경로로든 paused 에
/// 고착되지 않는다. 미지 id 는 무해한 no-op (이미 닫힌 세션의 늦은 dispose 가
/// 정상 순서로 도착할 수 있고, 스윕은 멱등해야 한다).
#[tauri::command]
pub fn detach_terminal(state: State<'_, AppState>, session: SessionId) {
    if let Some(sink) = state.sinks.get(session) {
        sink.detach();
    }
    if let Some(handle) = state.sessions.get(session) {
        handle.reset_flow();
    }
}

#[tauri::command]
pub async fn write_stdin(
    state: State<'_, AppState>,
    id: SessionId,
    data: String,
) -> Result<(), String> {
    // paused 상태에서 자식이 stdin 을 읽지 않으면 write 가 블록될 수 있다 —
    // 메인 스레드가 잡히면 ack_output 도 못 돌아 영구 교착이므로 blocking 풀로.
    let session = session(&state, id)?;
    tauri::async_runtime::spawn_blocking(move || session.write(data.as_bytes()))
        .await
        .map_err(|err| format!("write task join failed (id={id}): {err}"))?
        .map_err(|err| format!("write_stdin failed (id={id}): {err:#}"))
    // 주의: stdin 기록은 활동 신호로 치지 **않는다**.
    // xterm 의 onData 는 사용자 타이핑뿐 아니라 단말 질의(DA·DSR·OSC 색상 질의)에
    // 대한 **자동 응답**에도 발화하고, 그 질의는 replay 에 보존돼 리셋 후 재생된다
    // — 여기서 활동으로 집계하면 리셋 → replay → 자동 응답 → idle 재무장의
    // 자기루프가 된다. 실제 타이핑은 프론트 활동 핑(window capture keydown)이
    // 이미 잡으므로 유실도 없다.
}

#[tauri::command]
pub async fn send_raw(
    state: State<'_, AppState>,
    id: SessionId,
    bytes: Vec<u8>,
) -> Result<(), String> {
    let session = session(&state, id)?;
    tauri::async_runtime::spawn_blocking(move || session.write(&bytes))
        .await
        .map_err(|err| format!("write task join failed (id={id}): {err}"))?
        .map_err(|err| format!("send_raw failed (id={id}): {err:#}"))
    // write_stdin 과 동일하게 활동 신호로 치지 않는다 (자동 응답 자기루프 —
    // write_stdin 의 주석 참조).
}

#[tauri::command]
pub async fn resize(
    state: State<'_, AppState>,
    id: SessionId,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    // ConPTY resize 는 conhost 채널 경유라 이론상 블록 가능 — write 와 같은 경로.
    let session = session(&state, id)?;
    tauri::async_runtime::spawn_blocking(move || session.resize(cols, rows))
        .await
        .map_err(|err| format!("resize task join failed (id={id}): {err}"))?
        .map_err(|err| format!("resize failed (id={id}): {err:#}"))
}

#[tauri::command]
pub fn ack_output(state: State<'_, AppState>, id: SessionId, n: usize) -> Result<(), String> {
    // ack 는 뮤텍스 갱신 + condvar notify 뿐 — sync 즉시 처리해 paused 세션이
    // 최대한 빨리 재개되게 한다.
    let session = session(&state, id)?;
    session.ack(n);
    Ok(())
}

#[tauri::command]
pub fn get_reset_enabled(state: State<'_, AppState>) -> bool {
    state.reset.enabled()
}

/// 프론트 활동 핑 — throttled 사용자 입력 신호
/// (wheel/mousedown/keydown, 10초당 1회) + `document.visibilitychange` 보조 신호.
/// `visible` 이 Some 이면 visibility 전이도 함께 반영한다. 순수 열람(스크롤백
/// wheel)도 여기로 잡혀 "활성 사용 중 절대 리셋 금지"가 성립한다 (ADR-0016 결정 8).
#[tauri::command]
pub fn user_activity(state: State<'_, AppState>, visible: Option<bool>) {
    match visible {
        // visibility 전이 보고는 **활동이 아니다**.
        // 활동으로 집계하면: 최소화 보고(visible=false)가 hidden 카운트다운을
        // 스스로 재무장해 hidden 리셋이 영원히 발화하지 못하고, 리로드 직후의
        // visible=true 동기화는 idle 을 재무장해 30초 주기 재발화 루프가 된다.
        // 최소화 클릭 같은 실제 제스처는 그 직전의 mousedown 핑이 이미 잡는다.
        Some(visible) => state.reset.visibility(visible),
        None => state.reset.user_input("ping"),
    }
}

// ---------------------------------------------------------------------------
// WSL 준비 상태
//
// 진단 자체는 `wsl_health` 모듈이 소유한다 — 여기는 프론트 계약(조회·재검사)과
// 앱 설정 파일 열기뿐이다.
// ---------------------------------------------------------------------------

/// WSL 준비 상태 조회 — 프론트 안내 배너가 부팅 때 한 번, 그리고
/// `wsl-status-changed` 이벤트마다 읽는다.
///
/// `spawn_blocking` 인 이유는 DTO 의 `missingDistros` 계산이 Dispatcher lock 을
/// 잠깐 타기 때문이다 (스폰이 락을 오래 쥘 수 있어 async 워커에서 기다리지 않는다).
#[tauri::command]
pub async fn get_wsl_status(state: State<'_, AppState>) -> Result<WslStatusDto, String> {
    let wsl = Arc::clone(&state.wsl);
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || {
        let status = wsl.status();
        wsl_health::dto(&status, &dispatcher.lock().unwrap())
    })
    .await
    .map_err(|err| format!("get_wsl_status task join failed: {err}"))
}

/// 명시적 재검사 — 새 진단을 돌린다 (도는 진단이 있으면 그 결과를 기다린다).
/// 성공하면 밀린 부팅 작업(초기 탭 생성·재스폰·프로비저닝)을 다시 적용한다.
///
/// 진단 완료 이벤트는 진단기의 완료 콜백이 보낸다 (`wsl_health::create`) —
/// 여기서 또 보내면 같은 결과가 두 번 간다.
#[tauri::command]
pub async fn recheck_wsl(
    _app: AppHandle,
    state: State<'_, AppState>,
) -> Result<WslStatusDto, String> {
    let wsl = Arc::clone(&state.wsl);
    let dispatcher = Arc::clone(&state.dispatcher);
    tauri::async_runtime::spawn_blocking(move || {
        let status = wsl
            .refresh(crate::wsl_health::STATUS_WAIT)
            .ok_or_else(|| "the WSL diagnosis did not finish in time".to_owned())?;
        winlog!("wsl: recheck: {} ({})", status.summary(), status.state_name());
        // 준비됐다면 밀린 부팅 작업을 다시 적용한다 — 웨이브가 초 단위로 걸릴 수
        // 있어 별도 스레드에서 돈다 (`BootWork::retry`). 이미 끝난 작업은 각자의
        // 가드가 걸러 내므로 재검사를 여러 번 눌러도 초기 탭이 중복 생성되지 않는다.
        Ok(wsl_health::dto(&status, &dispatcher.lock().unwrap()))
    })
    .await
    .map_err(|err| format!("recheck_wsl task join failed: {err}"))?
}

/// 앱 설정 파일(`settings.json`)을 기본 편집기로 연다 — WSL 안내 배너의
/// "Open settings.json" 버튼이다. 파일이 없으면 **빈 JSON 객체로 만들어 준다**:
/// 앱의 모든 설정은 기본값이라 동작은 파일이 없는 것과 같고, 사용자에게는 편집할
/// 실체가 생긴다 (기본값을 채워 넣는 것은 별도 결정 — 백로그의 "첫 실행
/// settings.json" 항목).
///
/// 경로는 앱이 읽는 바로 그 파일이다 (`get_ui_settings` 와 같은 `app_config_dir`) —
/// 임의 경로를 열 수 있는 표면이 아니다.
#[cfg(windows)]
#[tauri::command]
pub async fn open_settings_file(app: AppHandle) -> Result<(), String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|err| format!("cannot resolve the app config dir: {err}"))?;
    let path = dir.join("settings.json");
    tauri::async_runtime::spawn_blocking(move || {
        if !path.exists() {
            std::fs::create_dir_all(&dir)
                .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
            use std::io::Write;
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => file.write_all(b"{}\n").map_err(|err| err.to_string())?,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {},
                Err(err) => return Err(format!("cannot create {}: {err}", path.display())),
            }
        }
        shell_execute(&path.to_string_lossy())
    })
    .await
    .map_err(|err| format!("open_settings_file task join failed: {err}"))?
}

/// unix(개발 실행)에는 열 Windows 설정 파일이 없다 — 조용한 no-op 으로 가리지
/// 않고 명시적으로 실패한다 (`pick_workspace_folder` 와 같은 규율).
#[cfg(not(windows))]
#[tauri::command]
pub async fn open_settings_file() -> Result<(), String> {
    Err("opening settings.json is Windows-only".to_owned())
}

// ---------------------------------------------------------------------------
// UI 설정 (`settings.json`)
//
// 설정 **UI 는 없다** — 사용자가 앱 설정 디렉터리의 `settings.json` 을 직접 쓰고
// 앱을 재시작한다. 그래서 이 커맨드는 부팅 때 한 번 불린다.
// ---------------------------------------------------------------------------

/// 설정 파일에서 오는 프론트 UI 설정 — 터미널 폰트와 뷰어 하이라이트 언어 목록.
///
/// 필드는 전부 `Option` 이고 **None = 미설정**(프론트의 기존 하드코딩 기본값을
/// 그대로 쓴다)이다. serde 는 camelCase 로 읽고 쓴다 — 사용자가 손으로 쓰는
/// 파일의 키(`fontFamily`/`fontSize`/`highlightLanguages`)와 프론트 미러 타입
/// (`backend.ts` 의 `UiSettings`)이 같은 이름이어야 하기 때문이다.
///
/// `deny_unknown_fields` 는 **일부러 걸지 않는다** — 뒤 버전이 넣을 키가 든
/// 파일을 옛 빌드가 통째로 거부하면 폰트까지 같이 죽는다 (전방 호환).
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    /// macOS 로그인 셸 실행 파일. 비어 있으면 계정 로그인 셸을 쓴다. Windows 설정·모델
    /// 호환성이 바뀌지 않도록 optional 로 둔다.
    pub shell: Option<String>,
    /// xterm `fontFamily` — CSS font-family 문자열 그대로.
    pub font_family: Option<String>,
    /// xterm `fontSize` (px). [`FONT_SIZE_RANGE`] 밖이면 에러다.
    pub font_size: Option<u16>,
    /// 텍스트 뷰어에서 구문 하이라이팅을 켤 언어 이름. [`HIGHLIGHT_LANGUAGES`]
    /// 밖의 이름이 하나라도 있으면 에러이고, **빈 배열은 "끄기"** 로 유효하다.
    pub highlight_languages: Option<Vec<String>>,
    /// 런타임 로그 파일(`mast.log`)을 켤지. 미설정·`false` 면 꺼진 것이고, 그때는
    /// 파일도 열지 않고 쓰기 스레드도 뜨지 않는다 ([`crate::logfile`]). 켠 뒤에는
    /// 앱을 다시 시작해야 한다 — 부팅 때 한 번만 읽는다.
    pub log: Option<bool>,
    /// 탭 제목 옆에 그 탭의 안정 `Tab.id`(`#12` — `mast ls`/`mast send '#<id>'` 의
    /// 주소)를 보여 줄지. **미설정은 표시가 기본값**이라 여기서는 `None` 과 `true`
    /// 가 같은 뜻이고 `false` 만 숨긴다 — 기본값 해석은 프론트가 한다
    /// (features/workspace/tab-id-settings.ts). `log` 와 같은 규율로 부팅 때 한 번만
    /// 읽으므로 바꾼 뒤에는 앱을 다시 시작해야 한다.
    pub show_tab_ids: Option<bool>,
    /// macOS 에서 Option 키를 Meta(ESC 접두)로 보낼지 — xterm `macOptionIsMeta`. 미설정·
    /// `false` 는 macOS 기본(Option 은 문자 입력)이다. 프론트가 macOS 에서만 적용하고
    /// Windows 는 읽지 않는다. `log` 와 같은 규율로 부팅 때 한 번만 읽는다.
    pub mac_option_is_meta: Option<bool>,
    /// 에이전트 세션 자동 재실행을 켤지. 미설정·`null`·`false` 는 꺼짐이다. 부팅 때 한 번만
    /// 읽어 [`crate::host`] 가 셸 spawn 인자로 넘기므로 바꾼 뒤에는 앱을 다시 시작해야 한다.
    pub auto_resume: Option<bool>,
    /// 원격 표면(LAN 폴링, [`crate::remote`]). **키가 있으면 켜짐**이고 없으면
    /// 리스너도 스레드도 토큰 파일도 생기지 않는다. `log` 와 같은 규율으로 부팅 때
    /// 한 번만 읽으므로 바꾼 뒤에는 앱을 다시 시작해야 한다.
    pub remote: Option<RemoteSettings>,
    pub browser: Option<BrowserSettings>,
    /// Windows 실행 셸 — `"wsl"`(기본) 또는 `"powershell"`. 부팅 때 한 번만 읽는다.
    ///
    /// 타입을 `String` 으로 두지 않는다: 잘못된 타입이 파일 전체의 파싱을 막으면 macOS 가
    /// 이 키 하나로 시작하지 못한다. 검증은 Windows 빌드에서만 하고 ([`windows_shell_setting`]),
    /// 그 뒤 값은 `"powershell"` 일 때만 남는다 — 없음·`"wsl"` 은 직렬화에서도 빠져 프론트
    /// payload 가 기존과 같다.
    #[serde(rename = "windowsShell", default, skip_serializing_if = "Option::is_none")]
    pub windows_shell: Option<serde_json::Value>,
    /// 터미널·셸 시작 색의 테마 — `"dark"` 또는 `"light"`. 없음·`null` 은 dark 다. 부팅 때 한 번만
    /// 읽어 셸 시작 색·OSC 색 질의 응답·프런트 팔레트가 모두 같은 값을 쓴다 ([`crate::host::light_theme`]).
    pub theme: Option<String>,
    /// 다른 터미널 탭의 화면을 `mast read` 로 읽게 할지. 없음·`null`·`false` 는 꺼짐이다. 부팅 때가 아니라
    /// 읽기 요청마다 [`read_ui_settings`] 로 다시 읽으므로 바꾸면 재시작 없이 다음 요청부터 반영된다.
    /// 프론트로는 보내지 않는다 (읽기 경로만 쓴다).
    #[serde(skip_serializing)]
    pub pane_read: Option<bool>,
}

impl UiSettings {
    /// Windows PowerShell 모드인가. 검증을 통과한 값만 보므로 WSL·macOS 에서는 항상 거짓이다.
    pub fn powershell_mode(&self) -> bool {
        self.windows_shell.as_ref().and_then(serde_json::Value::as_str) == Some("powershell")
    }

    /// 라이트 테마인가. [`parse_ui_settings`] 가 `"dark"`·`"light"`·없음만 통과시키므로 이 비교로 충분하다.
    pub fn light_theme(&self) -> bool {
        self.theme.as_deref() == Some("light")
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct BrowserSettings {
    pub enabled: bool,
    #[serde(rename = "agentEval", default = "default_agent_eval", skip_serializing)]
    pub agent_eval: bool,
}

fn default_agent_eval() -> bool {
    true
}

/// `settings.json` 의 `remote` 객체.
///
/// `port` 를 `Option` 으로 두지 않는 것이 계약이다 — 빠지면 serde 가 "missing field"
/// 로 파일 전체의 파싱을 실패시켜 사용자가 상태 라인에서 이유를 본다. 기본 포트를
/// 몰래 채우면 사용자가 쓰지 않은 포트가 LAN 에 열린다.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSettings {
    /// 바인드할 TCP 포트. [`REMOTE_PORT_RANGE`] 밖이면 에러다.
    pub port: u16,
}

/// 허용 폰트 크기(px). 밖의 값은 조용히 조정하지 않고 **거부**한다 — 0 이나 5000
/// 이 들어간 파일을 말없이 고쳐 쓰면 사용자는 자기가 쓴 값이 먹은 줄 안다.
const FONT_SIZE_RANGE: std::ops::RangeInclusive<u16> = 6..=72;

/// 허용 원격 포트. 1024 미만은 Windows 에서도 관리자 권한이 필요한 well-known 대역이라
/// 실수로 쓰면 바인드가 통째로 실패한다.
const REMOTE_PORT_RANGE: std::ops::RangeInclusive<u16> = 1024..=65535;

/// 구문 하이라이팅을 지원하는 언어 이름. 프론트가 언어당 하나씩 lazy-load 하는
/// hljs 모듈 목록(`apps/mast/src/features/viewers/text/highlight.ts` 의 `LANGUAGE_LOADERS`)과 **같은
/// 목록이어야 한다** — 여기만 넓히면 로드할 모듈이 없는 이름이 통과한다.
const HIGHLIGHT_LANGUAGES: [&str; 8] = [
    "css",
    "html",
    "javascript",
    "json",
    "python",
    "rust",
    "toml",
    "typescript",
];

/// 앱 설정 디렉터리(`%AppData%\app.mast.desktop`)의 `settings.json` 을 읽는다.
///
/// - 파일 없음 → `Ok(기본값)`. 설정을 쓴 적 없는 것이 정상 상태다.
/// - 파싱 실패·범위 밖 값 → `Err(사유)`. **가라 기본값으로 가리지 않는다** —
///   프론트가 상태 라인에 사유를 띄우고 기본 폰트로 진행하므로, 사용자는 자기
///   파일이 안 먹었다는 사실과 이유를 함께 본다.
///
/// sync 커맨드인 이유: 앱 설정 디렉터리는 Windows 로컬 디스크라(뷰어의 9P 경로와
/// 다르다) 작은 파일 읽기 한 번이고, 호출도 부팅당 1회다.
#[tauri::command]
pub fn get_ui_settings(app: AppHandle) -> Result<UiSettings, String> {
    let mut settings = read_ui_settings(&app)?;
    settings.browser = Some(BrowserSettings {
        enabled: crate::browser::enabled(&app),
        agent_eval: crate::browser::agent_eval(&app),
    });
    apply_boot_windows_shell(&mut settings, crate::host::powershell_mode());
    apply_boot_theme(&mut settings, crate::host::light_theme());
    Ok(settings)
}

/// 앱 부팅, 웹뷰 초기화와 실행 중 pane 읽기 권한 확인에서 사용한다.
pub(crate) fn read_ui_settings(app: &AppHandle) -> Result<UiSettings, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|err| format!("cannot resolve the app config dir: {err}"))?;
    let path = dir.join("settings.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(UiSettings::default());
        }
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    parse_ui_settings(&text, &path)
}

/// JSON 텍스트 → 검증된 설정. 파일 읽기와 분리한 순수 부분이라 단위 테스트가
/// `AppHandle` 없이 직접 부른다 (아래 `tests` — Windows CI 에서만 도는 글루라
/// 파싱 계약은 여기에 잠근다). `path` 는 오류 문구에 쓰는 표시용 경로다.
fn parse_ui_settings(text: &str, path: &Path) -> Result<UiSettings, String> {
    let mut settings: UiSettings = serde_json::from_str(text)
        .map_err(|err| format!("cannot parse {}: {err}", path.display()))?;
    settings.windows_shell = windows_shell_setting(settings.windows_shell.take(), path)?;
    if let Some(shell) = &settings.shell {
        if shell.trim().is_empty() || shell.contains('\0') {
            return Err(format!("shell in {} must not be blank or contain NUL", path.display()));
        }
    }
    if let Some(size) = settings.font_size {
        if !FONT_SIZE_RANGE.contains(&size) {
            return Err(format!(
                "fontSize {size} in {} is out of range ({}-{})",
                path.display(),
                FONT_SIZE_RANGE.start(),
                FONT_SIZE_RANGE.end()
            ));
        }
    }
    if let Some(remote) = &settings.remote {
        if !REMOTE_PORT_RANGE.contains(&remote.port) {
            return Err(format!(
                "remote.port {} in {} is out of range ({}-{})",
                remote.port,
                path.display(),
                REMOTE_PORT_RANGE.start(),
                REMOTE_PORT_RANGE.end()
            ));
        }
    }
    // fontSize 와 같은 loud-fail 대칭: 공백뿐인 fontFamily 를 조용히
    // 넘기면 xterm 등폭 렌더가 깨진 채 원인이 숨는다.
    if let Some(family) = &settings.font_family {
        if family.trim().is_empty() {
            return Err(format!("fontFamily in {} must not be blank", path.display()));
        }
    }
    // 다른 값은 조용히 dark 로 돌리지 않고 시작을 막는다 — `Light` 를 dark 로 쓰는 것은 사용자가 모르는 실패다.
    if let Some(theme) = &settings.theme {
        if theme != "dark" && theme != "light" {
            return Err(format!(
                "theme in {} must be \"dark\" or \"light\", got {theme:?}",
                path.display()
            ));
        }
    }
    // 같은 loud-fail 규율: 오타 난 언어 이름("pyton")을 조용히 무시하면 사용자는
    // 그 파일만 색이 안 붙는 이유를 영영 알 수 없다. 지원 목록을 같이 알려 준다.
    if let Some(languages) = &settings.highlight_languages {
        if let Some(unknown) = languages
            .iter()
            .find(|name| !HIGHLIGHT_LANGUAGES.contains(&name.as_str()))
        {
            return Err(format!(
                "highlightLanguages in {} has an unsupported language {unknown:?} (supported: {})",
                path.display(),
                HIGHLIGHT_LANGUAGES.join(", ")
            ));
        }
    }
    Ok(settings)
}

/// `windowsShell` 원본 값 → 정규화된 값. Windows 에서는 `"powershell"` 만 남기고 `"wsl"`·없음·`null`
/// 은 `None` 으로 바꾼다. 그 밖의 값과 타입은 사유와 함께 파일 전체를 실패시킨다 (fontSize 와 같은
/// loud-fail 규율). 다른 플랫폼은 키를 읽지 않은 것과 같이 지운다.
#[cfg(windows)]
fn windows_shell_setting(
    raw: Option<serde_json::Value>,
    path: &Path,
) -> Result<Option<serde_json::Value>, String> {
    match raw {
        None => Ok(None),
        Some(value) => match value.as_str() {
            Some("wsl") => Ok(None),
            Some("powershell") => Ok(Some(value)),
            _ => Err(format!(
                "windowsShell in {} must be \"wsl\" or \"powershell\", got {value}",
                path.display()
            )),
        },
    }
}

#[cfg(not(windows))]
fn windows_shell_setting(
    _raw: Option<serde_json::Value>,
    _path: &Path,
) -> Result<Option<serde_json::Value>, String> {
    Ok(None)
}

/// 프론트로 보내는 `windowsShell` 은 부팅 때 정한 모드를 따른다. 화면을 리로드할 때 다시 읽은 파일 값을
/// 보내면 탭은 옛 모드로 떠 있는데 화면만 새 모드로 그려져 어긋난다 (`browser` 가 부팅 때 만든 상태를 보내는 규율과 같다).
fn apply_boot_windows_shell(settings: &mut UiSettings, boot_powershell: bool) {
    settings.windows_shell = boot_powershell.then(|| serde_json::Value::from("powershell"));
}

/// 프론트로 보내는 `theme` 도 부팅 때 정한 값을 따른다 — 화면을 리로드해도 탭의 셸 색과 프론트 팔레트가 어긋나지 않게
/// 한다. 프런트는 `"light"` 일 때만 라이트 팔레트를 고르므로 dark 는 키를 비운다 (`null`).
fn apply_boot_theme(settings: &mut UiSettings, boot_light: bool) {
    settings.theme = boot_light.then(|| "light".to_owned());
}

/// 프론트엔드가 런타임 로그 파일에 한 줄 남긴다 — 로그가 켜져 있을 때만이고,
/// 꺼져 있으면 이 커맨드 자체가 no-op 이다 (프론트도 꺼져 있으면 부르지 않는다).
///
/// **이 창구가 있는 이유**: 한글 IME 조합처럼 전부 WebView 안에서 벌어지는 문제는 글루 로그로는 한 줄도 안 잡힌다.
///
/// 길이를 자르는 것은 방어다 — 프론트의 버그 하나가 루프에서 부르면 로그가 그
/// 내용으로만 차 정작 필요한 줄이 회전으로 밀려난다. 자를 때는 잘랐다는 사실을
/// 남긴다 (조용히 잘라 내면 읽는 사람이 원문으로 오독한다).
#[tauri::command]
pub fn log_line(text: String) {
    if !crate::logfile::enabled() {
        return;
    }
    let line = if text.len() > crate::logfile::MAX_LINE_BYTES {
        let mut cut = crate::logfile::MAX_LINE_BYTES;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}… (truncated)", &text[..cut])
    } else {
        text
    };
    crate::logfile::write(line);
}

/// 수동 WebView 리셋 — **dev 훅(`window.__mast.resetUi`)·향후 MCP 전용이며 UI
/// 버튼으로 노출하지 않는다**. 코어 Command bus 는 구조 변이
/// 전용(ADR-0002)이고 리셋은 상태 무변이·Tauri 의존 동작이라 글루 커맨드로 둔다
/// (ADR-0016 결정 8의 의도적 이탈 — ADR 증류 시 기록).
#[tauri::command]
pub fn reset_ui(state: State<'_, AppState>) {
    state.reset.reset_now();
}

/// 토스트 진단 로그 파일 — 앱 데이터 디렉터리(`%APPDATA%\app.mast.desktop`)의
/// `toast.log`. 다음 필드 라운드에서 "토스트가 안 보였다"를 앱 밖에서 판별하기 위한
/// 창구다: 시도 자체가 없었는지(줄이 없다), 발송은 했는데 화면에 안 떴는지(`ok`),
/// WinRT 가 거부했는지(`err` + 사유)가 파일 하나로 갈린다.
#[cfg(windows)]
const TOAST_LOG_FILE: &str = "toast.log";

/// 토스트 로그 크기 상한 (64 KiB). 넘으면 잘라 내고 새로 시작한다 — 진단에 필요한
/// 건 최근 몇 줄이고, 상시 도는 앱의 로그가 무한히 자라면 안 된다.
#[cfg(windows)]
const TOAST_LOG_MAX_BYTES: u64 = 64 * 1024;

/// needsInput OS 토스트. WinRT 발송과 클릭 수신은 별도 프로세스가 맡는다.
/// 발신 AUMID 는 셸에 등록하는 값과 같은 [`crate::app_identity::APP_USER_MODEL_ID`] 다.
///
/// **언제 부를지는 전적으로 프론트 계약이다**: `app/main.ts` 의 `notifyNeedsInput` 이
/// 탭 단위 needsInput 상승 전이(`features/notifications/needs-input.ts::detectNeedsInputOnset`
/// 의 `onsets`) 중 `features/notifications/needs-input.ts::needsInputToastTargets` 가 남긴
/// 것마다 한 번씩 부른다 — 창이 포커스이고 그 워크스페이스가 활성일 때(=이미 화면에
/// 보인다)만 조용하고, 비포커스거나 다른 워크스페이스면 띄운다. 여기서 포커스를 다시
/// 판정하지 않는 이유는 판정을 두 곳에 두면 두 사실이 어긋나기 때문이다 — 프론트가
/// 쓰는 포커스도 결국 이 프로세스가 보낸 OS 신호(`main.rs` `window-focus`)다.
///
/// 자식이 발송 도중 종료돼도 부모가 실패를 기록하고 호출측에 돌려준다.
/// `tab` 은 토스트를 누르면 열 탭의 ID 다. 클릭 콜백은 [`on_toast_activated`] 가 받는다.
#[cfg(windows)]
#[tauri::command]
pub async fn notify_toast(
    app: AppHandle,
    title: String,
    body: String,
    log_label: String,
    tab: TabId,
) -> Result<(), String> {
    let result = crate::toast::show(&app, tab, title, body).await;
    log_toast_attempt(&app, &log_label, &result);
    result
}

/// 토스트 클릭 이벤트 이름 — 프론트 `infrastructure/backend.ts` 의 `onToastActivated` 와 짝이다
/// (payload: 탭 ID 숫자).
#[cfg(windows)]
const TOAST_ACTIVATED_EVENT: &str = "toast-activated";

/// 토스트 클릭 — 자식의 클릭 이벤트를 읽는 스레드에서 실행된다. 메인 창을 앞으로 가져오고 메인 UI 웹뷰에
/// 포커스를 준 뒤 탭 ID 를 메인 웹뷰에 보낸다. 탭으로 옮기는 일은 프런트가 `handleNotificationClick`
/// 으로 한다. 모델 명령을 dispatch 하지 않으므로 Dispatcher lock 도 잡지 않는다. 창 조작은 메인 스레드에서 한다.
///
/// 실패는 `winlog!` 로만 남기며 제목·본문은 넣지 않는다.
#[cfg(windows)]
pub(crate) fn on_toast_activated(app: &AppHandle, tab: TabId) {
    use tauri::Emitter;

    let handle = app.clone();
    let queued = app.run_on_main_thread(move || {
        // `get_webview_window` 는 브라우저 탭의 자식 웹뷰가 메인 창에 붙어 있으면 None 을 돌려준다.
        match handle.get_window("main") {
            Some(window) => {
                let raised = window
                    .show()
                    .and_then(|()| window.unminimize())
                    .and_then(|()| window.set_focus());
                if let Err(err) = raised {
                    winlog!("toast click: cannot bring the main window forward: {err}");
                }
            }
            None => winlog!("toast click: main window not found"),
        }
        // 창 활성화는 마지막으로 포커스를 가졌던 웹뷰(브라우저 페이지일 수 있다)로 돌아가므로 메인 UI 로 되돌린다.
        match handle.get_webview("main") {
            Some(ui) => {
                if let Err(err) = ui.set_focus() {
                    winlog!("toast click: cannot focus the main webview: {err}");
                }
            }
            None => winlog!("toast click: main webview not found"),
        }
        if let Err(err) = handle.emit_to("main", TOAST_ACTIVATED_EVENT, tab) {
            winlog!("toast click: tab event emit failed (tab={}): {err}", tab.0);
        }
    });
    if let Err(err) = queued {
        winlog!("toast click: cannot reach the main thread: {err}");
    }
}

/// unix(개발 실행)에는 띄울 WinRT 토스트가 없다 — 조용한 성공으로 가리지 않고
/// 명시적으로 실패한다 (`pick_workspace_folder` 의 cfg 분기와 같은 규율).
#[cfg(not(any(windows, target_os = "macos")))]
#[tauri::command]
pub fn notify_toast(title: String, body: String, _log_label: String) -> Result<(), String> {
    Err(format!("toasts are Windows-only (dropped: {title} / {body})"))
}

/// 토스트 시도를 [`TOAST_LOG_FILE`] 에 한 줄 append 한다 — **베스트에포트**다.
/// 로그를 못 남기는 것 자체는 알림 동작과 무관하므로 어떤 실패도 조용히 포기한다
/// (여기서 다시 Err 를 만들면 진단 장치가 진단 대상을 가린다).
///
/// 본문(에이전트 마지막 메시지)도 제목도 **일부러 남기지 않는다** — 제목에는 OSC 0/2 로
/// 들어온 탭 제목(작업 주제·경로)이 실린다. 어느 워크스페이스의 어느 탭에 무슨 결과로
/// 시도했는지가 진단에 필요한 전부라, 프론트가 `워크스페이스 이름 #탭 id` 형태의
/// `label` 을 따로 넘긴다. 줄바꿈은 공백으로 눕혀 "시도 1건 = 1줄"을 지킨다.
#[cfg(windows)]
fn log_toast_attempt(app: &AppHandle, label: &str, result: &Result<(), String>) {
    use std::io::Write;

    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // 비동기 커맨드들의 기록·회전이 겹치지 않게 한다.
    static LOG_LOCK: Mutex<()> = Mutex::new(());
    let Ok(_guard) = LOG_LOCK.lock() else { return };
    let path = dir.join(TOAST_LOG_FILE);
    // 상한을 넘었으면 append 대신 truncate 로 연다 (회전 파일을 따로 두지 않는다 —
    // 최근 이력만 있으면 되는 진단 로그다).
    let rotate = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > TOAST_LOG_MAX_BYTES);
    let mut options = std::fs::OpenOptions::new();
    options.create(true);
    if rotate {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    let Ok(mut file) = options.open(&path) else {
        return;
    };
    let flat_label = label.replace(['\r', '\n'], " ");
    let line = match result {
        Ok(()) => format!("{} ok label=\"{flat_label}\"", local_timestamp()),
        Err(err) => format!("{} err label=\"{flat_label}\": {err}", local_timestamp()),
    };
    let _ = writeln!(file, "{line}");
}

/// 로그용 현지 시각 `YYYY-MM-DD HH:MM:SS`. 사용자가 "몇 시쯤 토스트를 못 봤다"와
/// 대조하는 파일이라 epoch 초로 남기지 않는다.
#[cfg(windows)]
fn local_timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: 인자도 포인터도 없는 조회 호출이다 — 채워진 SYSTEMTIME 을 값으로 받는다.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// `pick_workspace_folder` 응답 — 고른 폴더를 워크스페이스 생성 인자로 편 형태.
/// 필드명은 글루 DTO 관례(serde 기본 snake_case, `DirEntryDto` 전례) 그대로다.
/// 터미널에서 클릭한 URL 을 Windows 기본 브라우저로 넘긴다 (ADR-0012).
///
/// **스킴 검사를 프런트와 여기 양쪽에서 하는 이유**: 이 커맨드는 webview 안의 어떤
/// 코드에서도 부를 수 있으므로 프런트의 판정은 UX 이지 계약이 아니다. `ShellExecute` 는
/// 등록된 프로토콜 핸들러를 전부 열 수 있어서(`file:`·`ms-settings:`·서드파티 스킴),
/// 터미널에 텍스트를 찍을 수 있는 쪽이 그 표면을 겨누지 못하게 마지막 문을 여기서 닫는다.
///
/// 호출은 `spawn_blocking` 에서 돈다 — `ShellExecuteW` 는 COM/셸을 거치므로 이벤트 루프
/// 스레드에서 부를 일이 아니다. Dispatcher lock 은 타지 않는다.
#[cfg(windows)]
#[tauri::command]
pub async fn open_url(url: String) -> Result<(), String> {
    let url = validated_http_url(url)?;
    tauri::async_runtime::spawn_blocking(move || shell_execute(&url))
        .await
        .map_err(|err| format!("open_url task join failed: {err}"))?
}

/// unix(개발 실행)에는 넘길 Windows 셸이 없다 — 가짜로 성공하지 않고 명시적으로 실패한다
/// (`pick_workspace_folder` 와 같은 규율).
#[cfg(not(any(windows, target_os = "macos")))]
#[tauri::command]
pub async fn open_url(_url: String) -> Result<(), String> {
    Err("opening links is Windows-only".to_owned())
}

/// http/https 만 통과시킨다. 제어문자·공백은 거부한다 — URL 로 쓰일 수 없는 문자이고,
/// 로그·파일 내용에서 잘못 잘려 나온 문자열이 여기까지 오는 것을 막는다. 길이 상한은
/// 브라우저들이 실질적으로 다루는 범위(2048)를 기준으로 둔다.
#[cfg(any(windows, target_os = "macos"))]
fn validated_http_url(url: String) -> Result<String, String> {
    const MAX_LEN: usize = 2048;
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!("refusing to open a non-http(s) URL: {url}"));
    }
    if url.len() > MAX_LEN {
        return Err(format!("URL is longer than {MAX_LEN} bytes"));
    }
    // 제어문자·공백에 더해 `"` 와 `\` 도 거부한다. RFC 3986 상 URL 에 그대로 올 수 없는
    // 문자이고, 브라우저 등록 템플릿 중에는 `%1` 을 순진하게 인용하는 것이 있어 인자 주입
    // 표면이 된다 — 잃는 것 없이 닫을 수 있는 문이라 닫는다 (심층방어).
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\\')
    {
        return Err("URL contains control, whitespace, quote or backslash characters".to_owned());
    }
    Ok(url)
}

/// `ShellExecuteW` 로 기본 브라우저에 넘긴다. **커맨드라인을 만들지 않는 것이 요점이다**
/// — `cmd /c start <url>` 은 `&` 가 든 URL(OAuth 콜백에 흔하다)에서 인용 지옥이 되고,
/// 그 실수의 대가가 임의 명령 실행이다.
#[cfg(windows)]
fn shell_execute(url: &str) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb = HSTRING::from("open");
    let file = HSTRING::from(url);
    // 반환값은 레거시 HINSTANCE 규약이다: **32 초과만 성공**이고 그 이하는 오류 코드다.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecute refused to open the URL (code {code})"))
    }
}

#[derive(serde::Serialize)]
pub struct PickedFolder {
    /// 워크스페이스 `rootPath` 로 그대로 쓰는 리눅스 절대 경로. PowerShell 모드에서는 고른
    /// Windows 경로를 그대로 담는다 (필드 이름은 프론트 계약이라 바꾸지 않는다).
    pub linux_path: String,
    /// `\\wsl.localhost\<distro>\...` 를 골랐을 때의 배포판 이름. 드라이브 경로
    /// (`C:\...` → `/mnt/c/...`)는 배포판을 알 수 없어 None 이고, 그때는 기존
    /// 기본값 해석(워크스페이스 distro 미지정 → MAST_DISTRO → wsl 기본)을 탄다.
    pub distro: Option<String>,
    /// 워크스페이스 이름 기본값 — 고른 폴더의 마지막 세그먼트.
    pub name: String,
}

/// 워크스페이스 폴더 선택 (Windows 네이티브 대화상자). 취소는 `Ok(None)` —
/// 에러가 아니다. 선택된 Windows 경로는 `wslpath::from_windows_path` 로 리눅스
/// 경로 + 배포판으로 되돌리고, 되돌릴 수 없는 경로(네트워크 UNC 등)는 그 사유를
/// 그대로 Err 로 올린다 (프론트가 상태 라인에 표시).
///
/// 대화상자는 블로킹 모달이라 통째로 `spawn_blocking` 에서 돈다 — 메인(이벤트
/// 루프) 스레드를 잡으면 대화상자가 떠 있는 동안 앱 전체가 멈춘다. Dispatcher
/// lock 은 타지 않는다 (선택 결과로 CreateWorkspace 를 보내는 것은 프론트 몫).
#[cfg(windows)]
#[tauri::command]
pub async fn pick_workspace_folder() -> Result<Option<PickedFolder>, String> {
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Select a workspace folder")
            .pick_folder()
    })
    .await
    .map_err(|err| format!("pick_workspace_folder task join failed: {err}"))?;
    let Some(picked) = picked else {
        return Ok(None); // 사용자 취소 — 조용한 no-op
    };
    // 비 UTF-8 Windows 경로는 코어 경로 계약(String)에 실을 수 없다 — 조용히
    // lossy 변환해 다른 폴더를 가리키게 두지 않고 거부한다.
    let path = picked
        .to_str()
        .ok_or_else(|| format!("selected path is not valid UTF-8: {}", picked.display()))?;
    if crate::host::powershell_mode() {
        return powershell_picked_folder(path).map(Some);
    }
    let (distro, linux_path) = wslpath::from_windows_path(path)?;
    // Windows 드라이브 픽(UNC 가 아닌 경로 → distro None → /mnt/<d>/...)은 워크
    // 스페이스 루트가 될 수 없다 (코어 CreateWorkspace 도 /mnt 를 거부하지만, 여기서
    // 잡아야 문구가 픽커 상황에 맞는다). 드라이브
    // 데이터는 뷰어(폴더 브라우저)로 접근한다.
    if distro.is_none() {
        return Err(format!(
            "Windows drives cannot host a workspace (data-only; browse them with the folder \
             viewer instead) — pick a folder under \\\\wsl.localhost\\<distro>\\...: {path}"
        ));
    }
    Ok(Some(PickedFolder {
        name: folder_name(&linux_path, distro.as_deref()),
        linux_path,
        distro,
    }))
}

/// unix(개발 실행)에는 띄울 네이티브 대화상자가 없다 — 조용한 no-op 이나 가짜
/// 경로로 가리지 않고 명시적으로 실패한다 (`host.rs`·`host_path` 의 cfg 분기와
/// 같은 규율: Windows 전용 기능은 dev 경로에서 loud 하게 없음을 알린다).
#[cfg(not(any(windows, target_os = "macos")))]
#[tauri::command]
pub async fn pick_workspace_folder() -> Result<Option<PickedFolder>, String> {
    Err("folder picker is Windows-only".to_owned())
}

/// PowerShell 모드의 폴더 선택 결과 — 고른 Windows 경로를 WSL 경로로 바꾸지 않고 그대로 쓴다 (ADR-0037 결정 5).
/// 드라이브 루트도 워크스페이스가 될 수 있다: WSL 쪽의 `/mnt` 거부는 이 모드에 없다.
/// 드라이브 문자가 없는 경로(UNC `\\server\share` 등)는 거부한다: 탭 스폰은 드라이브 경로만
/// 작업 폴더로 넘기므로, 받아들이면 그 워크스페이스의 셸이 조용히 홈에서 열린다.
#[cfg(windows)]
fn powershell_picked_folder(path: &str) -> Result<PickedFolder, String> {
    if !crate::host::is_drive_path(path) {
        return Err(format!(
            "PowerShell mode needs a folder on a drive letter; map the network folder to a drive first: {path}"
        ));
    }
    Ok(PickedFolder {
        linux_path: path.to_owned(),
        distro: None,
        name: windows_folder_name(path),
    })
}

/// Windows 경로의 마지막 세그먼트 — `\` 와 `/` 를 모두 구분자로 본다. 드라이브 루트(`C:\`)는 `C:` 다.
/// [`folder_name`] 은 WSL·macOS 가 함께 쓰므로 바꾸지 않고, 백슬래시를 아는 것은 이 함수뿐이다.
#[cfg(windows)]
fn windows_folder_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .find(|component| !component.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// 리눅스 경로의 마지막 세그먼트 (빈 세그먼트는 건너뛴다) — 코어의 탭 제목
/// 규칙(`command.rs::path_title`)과 같은 계산이되, distro 루트("/") 픽의 퇴화만
/// 보정한다: `"/"` 대신 distro 이름이 워크스페이스 이름으로 자연스럽다.
#[cfg(any(windows, target_os = "macos"))]
fn folder_name(linux_path: &str, distro: Option<&str>) -> String {
    if linux_path == "/" {
        if let Some(d) = distro {
            return d.to_owned();
        }
    }
    linux_path
        .rsplit('/')
        .find(|component| !component.is_empty())
        .unwrap_or("/")
        .to_owned()
}

#[tauri::command]
pub fn get_stats(state: State<'_, AppState>) -> Vec<SessionStatsDto> {
    // 코어 `stats()` 가 레지스트리 lock 을 놓은 채 세션별 stats 를 뜨고 id
    // 오름차순 (id, stats) 쌍을 돌려준다.
    state
        .sessions
        .stats()
        .into_iter()
        .map(|(id, stats)| SessionStatsDto {
            id,
            bytes_out: stats.bytes_out,
            pending: stats.pending,
            paused: stats.paused,
            osc_count: stats.osc_count,
            last_osc: stats.last_osc,
            alive: stats.alive,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 뷰어 파일 접근
//
// folderBrowser·textViewer 가 쓰는 읽기 전용 커맨드 3종. Windows 에서는
// `\\wsl.localhost\<distro>\...` UNC 로 접근한다 — Windows→WSL 방향이라 interop 을
// 잠근 배포판에서도 동작한다. 경로 형태 검증·UNC 조립은 순수 함수
// (`mast_core::wslpath`)에 있고 테스트도 거기 있다 — 게이트가 `-p mast-core` 만
// 돌기 때문이다.
//
// 이 3종의 실동작은 UNC·9P 가 필요해 Windows 수동 검증(WINDOWS-BUILD)으로 확인한다.
// ---------------------------------------------------------------------------

/// `fs_list_dir` 한 번이 돌려주는 최대 항목 수. 9P 는 대형 디렉터리에서 느리고
/// 프론트도 이 이상을 한 번에 그리지 않는다 — 넘치면 잘라내고 `truncated` 로
/// 알린다.
const MAX_DIR_ENTRIES: usize = 5_000;

/// `fs_read_chunk` 한 번의 최대 길이 (4 MiB). textViewer 의 윈도우는 512KiB 라
/// 통상 한참 아래고, 이 상한은 프론트 결함이 IPC 로 거대 버퍼를 요구하는 것을
/// 막는다.
const MAX_READ_LEN: u32 = 4 * 1024 * 1024;

/// `fs_list_dir` 응답. **정렬하지 않는다** — dirs-first·name asc 정렬은 프론트
/// 순수 함수(vitest 대상)의 몫이다.
#[derive(serde::Serialize)]
pub struct DirListing {
    pub entries: Vec<DirEntryDto>,
    /// 상한(`MAX_DIR_ENTRIES`) 초과로 목록을 잘랐다 — 프론트가 배너로 알린다.
    pub truncated: bool,
}

/// 디렉터리 항목 하나. 필드명은 글루 DTO 관례대로 serde 기본(snake_case)이다
/// (코어 모델의 camelCase 는 코어 타입 쪽 rename 계약이라 별개다).
#[derive(serde::Serialize)]
pub struct DirEntryDto {
    pub name: String,
    pub is_dir: bool,
    /// 디렉터리이거나 항목 metadata 조회가 실패하면 None.
    pub size: Option<u64>,
}

/// `fs_stat` 응답 — 링크는 따라간 뒤의 **최종 대상** 기준이다.
#[derive(serde::Serialize)]
pub struct FileStat {
    pub size: u64,
    pub mtime_ms: u64,
    pub is_dir: bool,
}

/// 뷰어 디렉터리 목록 (folderBrowser).
#[tauri::command]
pub async fn fs_list_dir(distro: Option<String>, path: String) -> Result<DirListing, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // 경로 해석도 블로킹이다 — Windows 경로는 distro 질의(wsl.exe 스폰)를
        // 유발할 수 있어 해석까지 이 안에서 한다.
        let root = host_path(distro, &path)?;
        list_dir(&root)
    })
    .await
    .map_err(|err| format!("fs_list_dir task join failed: {err}"))?
}

/// 파일 크기·수정시각 조회 (textViewer 윈도우 계산).
#[tauri::command]
pub async fn fs_stat(distro: Option<String>, path: String) -> Result<FileStat, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = host_path(distro, &path)?;
        // `metadata` 는 링크를 따라간다 — 뷰어가 알고 싶은 것은 최종 대상이다.
        let meta = std::fs::metadata(&target)
            .map_err(|err| format!("cannot stat {}: {err}", target.display()))?;
        let modified = meta
            .modified()
            .map_err(|err| format!("cannot read mtime of {}: {err}", target.display()))?;
        // 라이브 리로드의 판정 기준값이라 조회 실패를 조용한 0 으로 대체하지
        // 않는다 (epoch 이전 시각도 이 용도에선 의미가 없어 그대로 에러).
        let since_epoch = modified.duration_since(UNIX_EPOCH).map_err(|err| {
            format!(
                "mtime of {} is before the unix epoch: {err}",
                target.display()
            )
        })?;
        Ok(FileStat {
            size: meta.len(),
            // u128 → u64 는 포화시킨다 (실재하지 않는 범위지만 조용한 절단 금지).
            mtime_ms: u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX),
            is_dir: meta.is_dir(),
        })
    })
    .await
    .map_err(|err| format!("fs_stat task join failed: {err}"))?
}

/// 파일의 바이트 윈도우 읽기 (textViewer). 응답은 **raw 바이트** —
/// `attach_terminal` 과 같은 `tauri::ipc::Response` 경로라 base64 왕복이 없다.
/// UTF-8 파단·부분행 절삭은 프론트 몫이다.
///
/// `len` 상한 초과는 조용히 줄이지 않고 **거부**한다 — 요청한 크기와 다른 윈도우가
/// 돌아가면 프론트의 오프셋 계산이 어긋난다. EOF 를 넘는 `offset` 은 빈 응답이며
/// 에러가 아니다 (파일이 그새 줄어든 경우 — 프론트가 윈도우를 되감는다).
#[tauri::command]
pub async fn fs_read_chunk(
    distro: Option<String>,
    path: String,
    offset: u64,
    len: u32,
) -> Result<Response, String> {
    if len > MAX_READ_LEN {
        return Err(format!(
            "fs_read_chunk len {len} exceeds the {MAX_READ_LEN} byte limit"
        ));
    }
    let bytes =
        tauri::async_runtime::spawn_blocking(move || read_chunk(distro, &path, offset, len))
            .await
            .map_err(|err| format!("fs_read_chunk task join failed: {err}"))??;
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn fs_save_markdown(
    distro: Option<String>,
    path: String,
    expected: String,
    content: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = host_path(distro, &path)?;
        mast_core::document::save_markdown(&target, &expected, &content)
    })
    .await
    .map_err(|err| format!("fs_save_markdown task join failed: {err}"))?
}

/// 블로킹 디렉터리 열거 — fs 순서 그대로, 상한 초과분은 잘라낸다.
fn list_dir(root: &Path) -> Result<DirListing, String> {
    let iter =
        std::fs::read_dir(root).map_err(|err| format!("cannot list {}: {err}", root.display()))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in iter {
        // 상한 도달 후 **다음 항목이 실재할 때만** truncated 다.
        if entries.len() >= MAX_DIR_ENTRIES {
            truncated = true;
            break;
        }
        let entry = entry.map_err(|err| format!("cannot list {}: {err}", root.display()))?;
        entries.push(dir_entry(&entry));
    }
    Ok(DirListing { entries, truncated })
}

/// 항목 하나의 표시 정보. 개별 metadata 조회 실패는 그 항목만 "파일·크기 미상"으로
/// 낮춰 담는다 — 9P 에서 항목 하나의 권한·경합 실패가 목록 전체를 죽이지 않게.
fn dir_entry(entry: &std::fs::DirEntry) -> DirEntryDto {
    let name = entry.file_name().to_string_lossy().into_owned();
    // `file_type`·`DirEntry::metadata` 는 링크를 따라가지 않는다. 클릭 동작이
    // 종류로 갈리므로(디렉터리 탐색 vs 파일 열기) 링크일 때만 대상 metadata 를
    // 한 번 더 조회한다 — 링크가 아닌 항목에는 추가 I/O 가 없다.
    let meta = match entry.file_type() {
        Ok(file_type) if file_type.is_symlink() => std::fs::metadata(entry.path()).ok(),
        _ => entry.metadata().ok(),
    };
    match meta {
        Some(meta) if meta.is_dir() => DirEntryDto {
            name,
            is_dir: true,
            size: None,
        },
        Some(meta) => DirEntryDto {
            name,
            is_dir: false,
            size: Some(meta.len()),
        },
        None => DirEntryDto {
            name,
            is_dir: false,
            size: None,
        },
    }
}

/// 블로킹 윈도우 읽기 — `offset` 에서 최대 `len` 바이트.
fn read_chunk(
    distro: Option<String>,
    path: &str,
    offset: u64,
    len: u32,
) -> Result<Vec<u8>, String> {
    let target = host_path(distro, path)?;
    let mut file = std::fs::File::open(&target)
        .map_err(|err| format!("cannot open {}: {err}", target.display()))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| format!("cannot seek {} to {offset}: {err}", target.display()))?;
    let mut buf = Vec::new();
    file.take(u64::from(len))
        .read_to_end(&mut buf)
        .map_err(|err| format!("cannot read {}: {err}", target.display()))?;
    Ok(buf)
}

/// 리눅스 경로 → 이 프로세스가 실제로 열 수 있는 호스트 경로.
///
/// Windows 는 `\\wsl.localhost\<distro>\...` UNC 로 조립하고, unix(개발 실행)는
/// 형태 검증만 한 뒤 리눅스 경로를 직접 쓴다 (distro 는 의미가 없다). 스폰 쪽
/// `host.rs::spawn_spec` 의 cfg 분기와 같은 대칭이다.
///
/// 뷰어 읽기 경로와 질의 회신 쓰기 경로(`sink.rs`)가 공유한다 — 같은 distro
/// 해석·같은 UNC 조립을 두 벌 두지 않기 위해서다.
#[cfg(windows)]
pub(crate) fn host_path(distro: Option<String>, path: &str) -> Result<PathBuf, String> {
    crate::host::require_wsl("WSL file paths")?;
    let distro = resolve_distro(distro)?;
    Ok(PathBuf::from(wslpath::to_unc(&distro, path)?))
}

#[cfg(not(windows))]
pub(crate) fn host_path(_distro: Option<String>, path: &str) -> Result<PathBuf, String> {
    mast_core::platform::validate_viewer_path(path)?;
    Ok(PathBuf::from(path))
}

/// distro 해석: 인자(workspace.distro) → env `MAST_DISTRO`
/// → `wsl.exe -l -q` 기본 배포판 lazy 질의. **셋 다 실패해야** 에러다 — 터미널
/// 스폰(`host.rs`: distro 없으면 wsl.exe 기본값)과 정합을 맞춘 것으로, 둘 다
/// 미설정인 가장 흔한 구성에서 뷰어만 죽는 비대칭을 만들지 않는다. 빈 문자열은
/// 미설정 취급 (`host.rs::spawn_spec` 과 동일).
#[cfg(windows)]
fn resolve_distro(distro: Option<String>) -> Result<String, String> {
    if let Some(distro) = distro.filter(|d| !d.is_empty()) {
        return Ok(distro);
    }
    if let Some(distro) = std::env::var("MAST_DISTRO").ok().filter(|d| !d.is_empty()) {
        return Ok(distro);
    }
    default_distro()
}

/// 기본 배포판 이름을 프로세스 수명 동안 캐시한다 — 파일 접근마다 wsl.exe 를
/// 띄우지 않기 위한 캐시라 **성공만** 담는다. 실패까지 캐시하면 앱을 켠 뒤
/// 배포판을 설치·복구한 사용자가 재시작 전까지 영구히 막힌다. (초기 경합으로
/// 질의가 두 번 나갈 수 있으나 결과는 하나로 수렴한다.)
#[cfg(windows)]
pub(crate) fn default_distro() -> Result<String, String> {
    static DEFAULT_DISTRO: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(cached) = DEFAULT_DISTRO.get() {
        return Ok(cached.clone());
    }
    let distro = query_default_distro()?;
    Ok(DEFAULT_DISTRO.get_or_init(|| distro).clone())
}

/// `wsl.exe -l -q` 질의. 출력은 파이프로 리다이렉트해도 **UTF-16LE** 이고, `-l` 은 기본 배포판을 맨 앞에 내므로 디코드 후
/// 첫 비어있지 않은 줄이 답이다. 실패 메시지에는 사용자가 취할 조치를 함께 적는다.
#[cfg(windows)]
fn query_default_distro() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    crate::host::require_wsl("the WSL default distribution lookup")?;
    let output = std::process::Command::new("wsl.exe")
        .args(["-l", "-q"])
        // 릴리스 빌드는 windows_subsystem="windows" 라 콘솔이 없다 — 이 플래그가
        // 없으면 질의마다 콘솔 창이 깜빡인다.
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| {
            format!(
                "cannot run 'wsl.exe -l -q' to find the default distro: {err}; \
                 set workspace distro or MAST_DISTRO"
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "'wsl.exe -l -q' failed ({}): {}; set workspace distro or MAST_DISTRO",
            output.status,
            decode_utf16le(&output.stderr).trim()
        ));
    }
    let listing = decode_utf16le(&output.stdout);
    // BOM(U+FEFF)은 공백류가 아니라 trim 으로 떨어지지 않는다 — 명시적으로 벗긴다.
    listing
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            "'wsl.exe -l -q' listed no distro; set workspace distro or MAST_DISTRO".to_owned()
        })
}

/// UTF-16LE 바이트열 → String. 짝이 안 맞는 마지막 바이트는 버리고, 부적합
/// 서로게이트는 U+FFFD 로 둔다 (진단 문자열 용도라 lossy 로 충분하다).
#[cfg(windows)]
fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

// 글루는 Linux 개발 호스트에서 컴파일되지 않으므로 이 테스트들은 Windows CI 에서만
// 돈다 (ci.yml 의 `cargo test --workspace --target x86_64-pc-windows-msvc`).
// `AppHandle` 을 타지 않는 순수 파싱·검증만 여기서 잠근다.
#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> &'static Path {
        Path::new("settings.json")
    }

    #[test]
    fn show_tab_ids_reads_a_boolean_and_leaves_missing_as_unset() {
        let off = parse_ui_settings(r#"{"showTabIds": false}"#, path()).unwrap();
        assert_eq!(off.show_tab_ids, Some(false));

        let on = parse_ui_settings(r#"{"showTabIds": true}"#, path()).unwrap();
        assert_eq!(on.show_tab_ids, Some(true));

        // 미설정(None)과 true 는 같은 뜻 — "표시" 기본값 해석은 프론트가 한다
        // (features/workspace/tab-id-settings.ts). 여기서 true 를 채우면 기본값이
        // 두 곳에 생긴다.
        let absent = parse_ui_settings("{}", path()).unwrap();
        assert_eq!(absent.show_tab_ids, None);
    }

    #[test]
    fn show_tab_ids_rejects_a_non_boolean_instead_of_defaulting() {
        // 잘못된 타입은 조용히 기본값으로 넘기지 않고 파일 전체를 사유와 함께
        // 실패시킨다 (fontSize·remote.port 와 같은 loud-fail 규율).
        for text in [r#"{"showTabIds": "yes"}"#, r#"{"showTabIds": 1}"#] {
            let err = parse_ui_settings(text, path()).unwrap_err();
            assert!(err.contains("settings.json"), "{err}");
        }
    }

    #[test]
    fn mac_option_is_meta_reads_a_boolean_and_rejects_other_types() {
        let on = parse_ui_settings(r#"{"macOptionIsMeta": true}"#, path()).unwrap();
        assert_eq!(on.mac_option_is_meta, Some(true));
        let off = parse_ui_settings(r#"{"macOptionIsMeta": false}"#, path()).unwrap();
        assert_eq!(off.mac_option_is_meta, Some(false));
        assert_eq!(parse_ui_settings("{}", path()).unwrap().mac_option_is_meta, None);
        for text in [r#"{"macOptionIsMeta": "yes"}"#, r#"{"macOptionIsMeta": 1}"#] {
            assert!(parse_ui_settings(text, path()).is_err(), "{text}");
        }
    }

    #[test]
    fn auto_resume_reads_a_boolean_and_leaves_null_or_missing_as_unset() {
        let on = parse_ui_settings(r#"{"autoResume": true}"#, path()).unwrap();
        assert_eq!(on.auto_resume, Some(true));
        let off = parse_ui_settings(r#"{"autoResume": false}"#, path()).unwrap();
        assert_eq!(off.auto_resume, Some(false));
        assert_eq!(parse_ui_settings("{}", path()).unwrap().auto_resume, None);
        let null = parse_ui_settings(r#"{"autoResume": null}"#, path()).unwrap();
        assert_eq!(null.auto_resume, None);
    }

    #[test]
    fn auto_resume_rejects_other_types_instead_of_enabling() {
        for text in [
            r#"{"autoResume": "yes"}"#,
            r#"{"autoResume": "true"}"#,
            r#"{"autoResume": 1}"#,
        ] {
            assert!(parse_ui_settings(text, path()).is_err(), "{text}");
        }
    }

    #[test]
    fn unknown_keys_stay_forward_compatible_and_known_range_checks_still_hold() {
        // 뒤 버전이 넣을 키가 든 파일을 옛 빌드가 거부하면 안 된다 (deny_unknown_fields
        // 를 걸지 않은 이유).
        let future = parse_ui_settings(r#"{"future": {"enabled": true}}"#, path()).unwrap();
        assert_eq!(future.show_tab_ids, None);
        assert!(parse_ui_settings(r#"{"fontSize": 200}"#, path()).is_err());
        assert!(parse_ui_settings(r#"{"remote": {"port": 80}}"#, path()).is_err());
    }

    #[test]
    fn windows_shell_absent_null_or_wsl_keeps_the_wsl_mode_and_its_output() {
        for text in ["{}", r#"{"windowsShell": null}"#, r#"{"windowsShell": "wsl"}"#] {
            let settings = parse_ui_settings(text, path()).unwrap();
            assert!(!settings.powershell_mode(), "{text}");
            // 직렬화(프론트 payload)에도 키가 나타나지 않아야 WSL 사용자의 출력이 그대로다.
            let serialized = serde_json::to_value(settings).unwrap();
            assert!(serialized.get("windowsShell").is_none(), "{text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_shell_powershell_is_read_and_sent_to_the_frontend() {
        let settings = parse_ui_settings(r#"{"windowsShell": "powershell"}"#, path()).unwrap();
        assert!(settings.powershell_mode());
        let serialized = serde_json::to_value(settings).unwrap();
        assert_eq!(serialized["windowsShell"], "powershell");
    }

    #[cfg(windows)]
    #[test]
    fn windows_shell_rejects_other_values_and_types_instead_of_falling_back() {
        for text in [
            r#"{"windowsShell": "PowerShell"}"#,
            r#"{"windowsShell": "cmd"}"#,
            r#"{"windowsShell": ""}"#,
            r#"{"windowsShell": 1}"#,
            r#"{"windowsShell": true}"#,
            r#"{"windowsShell": ["powershell"]}"#,
        ] {
            let err = parse_ui_settings(text, path()).unwrap_err();
            assert!(err.contains("windowsShell"), "{text} → {err}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_macos_shell_path_does_not_block_the_windows_powershell_mode() {
        // `shell` 은 macOS 로그인 셸 경로다. 같은 파일에 있어도 Windows 시작을 막지 않는다.
        let settings = parse_ui_settings(
            r#"{"shell": "/bin/zsh", "windowsShell": "powershell"}"#,
            path(),
        )
        .unwrap();
        assert!(settings.powershell_mode());
        assert_eq!(settings.shell.as_deref(), Some("/bin/zsh"));
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_shell_is_not_read_off_windows() {
        // macOS 빌드는 이 키를 읽지도 검증하지도 않는다 — 어떤 값이어도 시작을 막지 않고 모드는 꺼진다.
        for text in [
            r#"{"windowsShell": "powershell"}"#,
            r#"{"windowsShell": 1}"#,
            r#"{"windowsShell": "nonsense"}"#,
        ] {
            let settings = parse_ui_settings(text, path()).unwrap();
            assert!(!settings.powershell_mode(), "{text}");
            assert!(serde_json::to_value(settings).unwrap().get("windowsShell").is_none());
        }
    }

    /// 화면 리로드가 다시 읽은 파일 값으로 모드를 바꾸지 않는다: 부팅은 WSL 인데 파일이 powershell 이면 키가 없고,
    /// 부팅은 PowerShell 인데 파일이 없으면 powershell 이 간다.
    #[test]
    fn frontend_windows_shell_follows_the_boot_mode_not_the_reloaded_file() {
        let mut file_edited_to_powershell = UiSettings {
            windows_shell: Some(serde_json::Value::from("powershell")),
            ..UiSettings::default()
        };
        apply_boot_windows_shell(&mut file_edited_to_powershell, false);
        let serialized = serde_json::to_value(file_edited_to_powershell).unwrap();
        assert!(serialized.get("windowsShell").is_none());

        let mut file_without_key = UiSettings::default();
        apply_boot_windows_shell(&mut file_without_key, true);
        let serialized = serde_json::to_value(file_without_key).unwrap();
        assert_eq!(serialized["windowsShell"], "powershell");
    }

    #[test]
    fn theme_absent_null_or_dark_is_dark() {
        for text in ["{}", r#"{"theme": null}"#, r#"{"theme": "dark"}"#] {
            let settings = parse_ui_settings(text, path()).unwrap();
            assert!(!settings.light_theme(), "{text}");
        }
    }

    #[test]
    fn theme_light_is_read() {
        let settings = parse_ui_settings(r#"{"theme": "light"}"#, path()).unwrap();
        assert!(settings.light_theme());
    }

    #[test]
    fn theme_rejects_other_strings_and_types_instead_of_falling_back() {
        for text in [r#"{"theme": "Light"}"#, r#"{"theme": "auto"}"#, r#"{"theme": ""}"#] {
            let err = parse_ui_settings(text, path()).unwrap_err();
            assert!(err.contains("theme"), "{text} → {err}");
        }
        for text in [r#"{"theme": 1}"#, r#"{"theme": true}"#, r#"{"theme": ["light"]}"#] {
            assert!(parse_ui_settings(text, path()).is_err(), "{text}");
        }
    }

    #[test]
    fn theme_does_not_block_or_change_other_keys() {
        let settings = parse_ui_settings(
            r#"{"theme": "light", "fontSize": 14, "futureKey": {"x": 1}}"#,
            path(),
        )
        .unwrap();
        assert!(settings.light_theme());
        assert_eq!(settings.font_size, Some(14));
    }

    /// 화면 리로드가 다시 읽은 파일 값으로 테마를 바꾸지 않는다: 부팅이 dark 면 파일이 light 여도 키가 비고,
    /// 부팅이 light 면 파일에 키가 없어도 `"light"` 가 간다.
    #[test]
    fn frontend_theme_follows_the_boot_value_not_the_reloaded_file() {
        let mut file_edited_to_light = parse_ui_settings(r#"{"theme": "light"}"#, path()).unwrap();
        apply_boot_theme(&mut file_edited_to_light, false);
        let serialized = serde_json::to_value(file_edited_to_light).unwrap();
        assert!(serialized["theme"].is_null());

        let mut file_without_key = UiSettings::default();
        apply_boot_theme(&mut file_without_key, true);
        let serialized = serde_json::to_value(file_without_key).unwrap();
        assert_eq!(serialized["theme"], "light");
    }

    #[test]
    fn pane_read_reads_a_boolean_and_leaves_absent_or_null_unset() {
        assert_eq!(parse_ui_settings("{}", path()).unwrap().pane_read, None);
        assert_eq!(parse_ui_settings(r#"{"paneRead": null}"#, path()).unwrap().pane_read, None);
        assert_eq!(parse_ui_settings(r#"{"paneRead": false}"#, path()).unwrap().pane_read, Some(false));
        assert_eq!(parse_ui_settings(r#"{"paneRead": true}"#, path()).unwrap().pane_read, Some(true));
    }

    #[test]
    fn pane_read_rejects_other_types_and_fails_the_whole_file() {
        for text in [r#"{"paneRead": 1}"#, r#"{"paneRead": "true"}"#, r#"{"paneRead": ["true"]}"#] {
            assert!(parse_ui_settings(text, path()).is_err(), "{text}");
        }
        assert!(parse_ui_settings(r#"{"paneRead": true, "fontSize": 5}"#, path()).is_err());
    }

    #[test]
    fn pane_read_never_reaches_the_frontend_payload() {
        let settings = parse_ui_settings(r#"{"paneRead": true}"#, path()).unwrap();
        let serialized = serde_json::to_value(settings).unwrap();
        assert!(serialized.get("paneRead").is_none());
    }

    #[test]
    fn browser_agent_eval_defaults_true_and_reads_saved_values() {
        let absent = parse_ui_settings(r#"{"browser": {"enabled": true}}"#, path()).unwrap();
        assert!(absent.browser.unwrap().agent_eval);

        let disabled = parse_ui_settings(
            r#"{"browser": {"enabled": false, "agentEval": false}}"#,
            path(),
        )
        .unwrap();
        let browser = disabled.browser.unwrap();
        assert!(!browser.enabled);
        assert!(!browser.agent_eval);
    }

    #[test]
    fn browser_agent_eval_rejects_non_boolean_values_and_missing_enabled() {
        for text in [
            r#"{"browser": {"enabled": true, "agentEval": "no"}}"#,
            r#"{"browser": {"enabled": true, "agentEval": 1}}"#,
            r#"{"browser": {"enabled": true, "agentEval": null}}"#,
            r#"{"browser": {"agentEval": false}}"#,
        ] {
            assert!(parse_ui_settings(text, path()).is_err(), "{text}");
        }
    }

    #[test]
    fn browser_agent_eval_is_not_serialized_to_ui_settings() {
        let settings = parse_ui_settings(
            r#"{"browser": {"enabled": true, "agentEval": false}}"#,
            path(),
        )
        .unwrap();
        let serialized = serde_json::to_value(settings).unwrap();
        assert_eq!(serialized["browser"]["enabled"], true);
        assert!(serialized["browser"].get("agentEval").is_none());
    }

    // --- 메모장 파일 경계 (C2) -------------------------------------------------
    //
    // 실제 Dispatcher 와 실제 임시 디렉터리 NoteStore 를 쓴다 — 파일 I/O 를 대체하지
    // 않는다. mast-app 은 Windows 에서만 컴파일되므로 이 테스트는 Windows native
    // 게이트(`cargo test -p mast-app --target x86_64-pc-windows-msvc commands::tests`)
    // 에서 돈다.

    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use mast_core::command::{SessionHost, ShellSpawnReq};
    use mast_core::session::SessionId;

    #[derive(Clone, Default)]
    struct TestHost {
        next_session: Arc<AtomicU32>,
        kills: Arc<Mutex<Vec<SessionId>>>,
        hint: Arc<Mutex<Option<std::sync::mpsc::Sender<String>>>>,
    }

    impl SessionHost for TestHost {
        fn spawn_shell(&self, _req: ShellSpawnReq) -> anyhow::Result<SessionId> {
            Ok(self.next_session.fetch_add(1, Ordering::SeqCst) + 1)
        }

        fn kill(&self, id: SessionId) {
            self.kills.lock().unwrap().push(id);
        }

        fn release_closed_tab(&self, _: TabId, _: Option<&str>) -> Option<std::sync::mpsc::Receiver<String>> {
            let (tx, rx) = std::sync::mpsc::channel();
            *self.hint.lock().unwrap() = Some(tx);
            Some(rx)
        }
    }

    /// Windows 테스트에서 쓸 임시 디렉터리 — tempfile 은 mast-app 의 Windows
    /// 의존이 아니라(추가하면 Cargo.lock 이 바뀐다) 직접 만들고 지운다.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "mast-commands-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn notes_fixture() -> (TestDir, NoteStore, Mutex<Dispatcher>, TestHost) {
        let dir = TestDir::new();
        let notes = NoteStore::new(dir.path().join("notes"));
        let host = TestHost::default();
        let dispatcher = Mutex::new(Dispatcher::new(Box::new(host.clone())));
        (dir, notes, dispatcher, host)
    }

    fn create_workspace(
        notes: &NoteStore,
        dispatcher: &Mutex<Dispatcher>,
        with_terminal: bool,
    ) -> (WorkspaceId, Option<SessionId>) {
        let out = dispatch_with_notes(
            notes,
            dispatcher,
            Command::CreateWorkspace {
                name: "api".to_owned(),
                root_path: None,
                distro: None,
                tab: with_terminal.then_some(NewTab::Terminal { cwd: None }),
            },
            |_| {},
        )
        .unwrap();
        let CommandOutput::WorkspaceCreated {
            workspace,
            session,
            ..
        } = out
        else {
            panic!("createWorkspace must return workspaceCreated");
        };
        (workspace, session)
    }

    fn note_file(dir: &TestDir, name: &str) -> PathBuf {
        dir.path().join("notes").join(name)
    }

    #[test]
    fn reopen_publishes_and_unlocks_before_waiting_for_a_private_hint() {
        let (_dir, notes, dispatcher, host) = notes_fixture();
        let (workspace, _) = create_workspace(&notes, &dispatcher, true);
        let tab = {
            let d = dispatcher.lock().unwrap();
            let ws = d.state().workspace(workspace).unwrap();
            ws.panes[&ws.active_pane].active_tab.unwrap()
        };
        dispatch_with_notes(&notes, &dispatcher, Command::CloseTab { tab }, |_| {}).unwrap();
        let tx = host.hint.lock().unwrap().take().unwrap();
        let (published, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                let out = dispatch_with_notes(&notes, &dispatcher, Command::ReopenClosedTab, |_| {
                    published.send(()).unwrap();
                }).unwrap();
                assert!(matches!(out, CommandOutput::TabReopened { resume: Some(text), .. } if text == "codex resume abc"));
            });
            rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
            let d = dispatcher.lock().unwrap();
            tx.send("codex resume abc".into()).unwrap();
            assert!(!serde_json::to_string(&d.snapshot()).unwrap().contains("codex resume"));
        });
    }

    #[test]
    fn notes_helpers_use_the_real_store_and_keep_scopes_apart() {
        let (dir, notes, dispatcher, _host) = notes_fixture();
        let (workspace, _) = create_workspace(&notes, &dispatcher, false);
        let scope = NoteScope::Workspace { workspace };

        // setup 은 디렉터리를 만들지 않는다 — 첫 저장에서 생긴다.
        assert!(!dir.path().join("notes").exists());
        assert_eq!(read_note(&notes, &dispatcher, NoteScope::Global).unwrap(), "");
        assert_eq!(
            save_note(&notes, &dispatcher, NoteScope::Global, "", "전역 메모").unwrap(),
            SaveOutcome::Saved
        );
        assert_eq!(
            save_note(&notes, &dispatcher, scope, "", "워크스페이스 메모").unwrap(),
            SaveOutcome::Saved
        );
        assert_eq!(read_note(&notes, &dispatcher, scope).unwrap(), "워크스페이스 메모");
        assert!(workspace_has_note(&notes, &dispatcher, workspace).unwrap());
        assert_eq!(
            std::fs::read_to_string(note_file(
                &dir,
                &format!("workspace-{}.txt", workspace.0)
            ))
            .unwrap(),
            "워크스페이스 메모"
        );

        // 늦은 기준의 저장은 파일을 덮어쓰지 않고 현재 원문을 돌려준다.
        assert_eq!(
            save_note(&notes, &dispatcher, scope, "stale", "덮어쓰기").unwrap(),
            SaveOutcome::Conflict {
                current: "워크스페이스 메모".into()
            }
        );
        assert_eq!(read_note(&notes, &dispatcher, scope).unwrap(), "워크스페이스 메모");
        assert_eq!(read_note(&notes, &dispatcher, NoteScope::Global).unwrap(), "전역 메모");
    }

    #[test]
    fn workspace_note_helpers_reject_unknown_workspaces_without_touching_files() {
        let (dir, notes, dispatcher, _host) = notes_fixture();
        let unknown = NoteScope::Workspace {
            workspace: WorkspaceId(99),
        };
        assert_eq!(
            read_note(&notes, &dispatcher, unknown).unwrap_err(),
            UNKNOWN_WORKSPACE
        );
        assert_eq!(
            save_note(&notes, &dispatcher, unknown, "", "x").unwrap_err(),
            UNKNOWN_WORKSPACE
        );
        assert_eq!(
            workspace_has_note(&notes, &dispatcher, WorkspaceId(99)).unwrap_err(),
            UNKNOWN_WORKSPACE
        );
        assert!(!dir.path().join("notes").exists());
    }

    #[test]
    fn closing_a_workspace_deletes_only_its_note_and_publishes_once() {
        let (dir, notes, dispatcher, host) = notes_fixture();
        let (workspace, session) = create_workspace(&notes, &dispatcher, true);
        let scope = NoteScope::Workspace { workspace };
        save_note(&notes, &dispatcher, scope, "", "workspace note").unwrap();
        save_note(&notes, &dispatcher, NoteScope::Global, "", "global note").unwrap();
        let before = dispatcher.lock().unwrap().state().revision;

        let published = AtomicBool::new(false);
        let out = dispatch_with_notes(
            &notes,
            &dispatcher,
            Command::CloseWorkspace { workspace },
            |_| published.store(true, Ordering::SeqCst),
        )
        .unwrap();

        assert_eq!(out, CommandOutput::Done);
        assert!(published.load(Ordering::SeqCst));
        assert!(!note_file(&dir, &format!("workspace-{}.txt", workspace.0)).exists());
        assert_eq!(
            std::fs::read_to_string(note_file(&dir, "global.txt")).unwrap(),
            "global note"
        );
        let d = dispatcher.lock().unwrap();
        assert!(d.state().workspaces.is_empty());
        assert_eq!(d.state().revision, before + 1);
        drop(d);
        assert_eq!(*host.kills.lock().unwrap(), vec![session.unwrap()]);
    }

    #[test]
    fn a_late_save_after_close_cannot_recreate_the_note() {
        let (dir, notes, dispatcher, _host) = notes_fixture();
        let (workspace, _) = create_workspace(&notes, &dispatcher, false);
        let scope = NoteScope::Workspace { workspace };
        let file = note_file(&dir, &format!("workspace-{}.txt", workspace.0));
        save_note(&notes, &dispatcher, scope, "", "saved before close").unwrap();
        dispatch_with_notes(
            &notes,
            &dispatcher,
            Command::CloseWorkspace { workspace },
            |_| {},
        )
        .unwrap();
        assert!(!file.exists());

        assert_eq!(
            save_note(&notes, &dispatcher, scope, "", "late save").unwrap_err(),
            UNKNOWN_WORKSPACE
        );
        assert!(!file.exists());
    }

    #[test]
    fn closing_twice_reports_unknown_target_and_keeps_the_file_deleted() {
        let (dir, notes, dispatcher, _host) = notes_fixture();
        let (workspace, _) = create_workspace(&notes, &dispatcher, false);
        save_note(
            &notes,
            &dispatcher,
            NoteScope::Workspace { workspace },
            "",
            "note",
        )
        .unwrap();
        dispatch_with_notes(
            &notes,
            &dispatcher,
            Command::CloseWorkspace { workspace },
            |_| {},
        )
        .unwrap();
        let file = note_file(&dir, &format!("workspace-{}.txt", workspace.0));
        let revision = dispatcher.lock().unwrap().state().revision;

        let published = AtomicBool::new(false);
        let err = dispatch_with_notes(
            &notes,
            &dispatcher,
            Command::CloseWorkspace { workspace },
            |_| published.store(true, Ordering::SeqCst),
        )
        .unwrap_err();

        assert!(matches!(err, CommandError::UnknownTarget { .. }), "{err:?}");
        assert!(!published.load(Ordering::SeqCst));
        assert_eq!(dispatcher.lock().unwrap().state().revision, revision);
        assert!(!file.exists());
    }

    #[test]
    fn a_failed_note_delete_keeps_the_workspace_session_and_revision() {
        let (dir, notes, dispatcher, host) = notes_fixture();
        let (workspace, session) = create_workspace(&notes, &dispatcher, true);
        // 삭제가 불가능한 대상 — 같은 이름의 디렉터리.
        let file = note_file(&dir, &format!("workspace-{}.txt", workspace.0));
        std::fs::create_dir_all(&file).unwrap();
        let before = dispatcher.lock().unwrap();
        let before_state = serde_json::to_value(before.state()).unwrap();
        let before_revision = before.state().revision;
        drop(before);

        let published = AtomicBool::new(false);
        let err = dispatch_with_notes(
            &notes,
            &dispatcher,
            Command::CloseWorkspace { workspace },
            |_| published.store(true, Ordering::SeqCst),
        )
        .unwrap_err();

        let CommandError::NoteStorage { message } = err else {
            panic!("expected a note storage error, got {err:?}");
        };
        assert!(message.contains("regular file"), "{message}");
        assert!(!published.load(Ordering::SeqCst));
        let after = dispatcher.lock().unwrap();
        assert_eq!(serde_json::to_value(after.state()).unwrap(), before_state);
        assert_eq!(after.state().revision, before_revision);
        assert!(after.state().workspaces.iter().any(|ws| ws.id == workspace));
        drop(after);
        assert!(host.kills.lock().unwrap().is_empty());
        assert_eq!(session, Some(1));
        assert!(file.is_dir());
    }

    #[test]
    fn note_storage_error_serializes_as_the_ts_mirror() {
        assert_eq!(
            serde_json::to_value(CommandError::NoteStorage {
                message: "note is not a regular file".into()
            })
            .unwrap(),
            serde_json::json!({ "type": "noteStorage", "message": "note is not a regular file" })
        );
    }

    #[test]
    fn the_state_snapshot_never_carries_note_content() {
        let (_dir, notes, dispatcher, _host) = notes_fixture();
        let (workspace, _) = create_workspace(&notes, &dispatcher, false);
        save_note(
            &notes,
            &dispatcher,
            NoteScope::Workspace { workspace },
            "",
            "secret workspace body",
        )
        .unwrap();
        save_note(
            &notes,
            &dispatcher,
            NoteScope::Global,
            "",
            "secret global body",
        )
        .unwrap();

        let d = dispatcher.lock().unwrap();
        let json = serde_json::to_string(&d.snapshot()).unwrap();
        assert!(!json.contains("secret workspace body"));
        assert!(!json.contains("secret global body"));
        assert!(!json.contains("noteStorage"));
    }

    /// PowerShell 모드의 폴더 선택은 Windows 경로를 WSL 로 바꾸지 않고, 배포판을 비운다 (ADR-0037 결정 5).
    #[cfg(windows)]
    #[test]
    fn powershell_picked_folder_keeps_the_windows_path_without_a_distro() {
        let folder = powershell_picked_folder(r"C:\Users\me\proj").unwrap();
        assert_eq!(folder.linux_path, r"C:\Users\me\proj");
        assert_eq!(folder.distro, None);
        assert_eq!(folder.name, "proj");
        // 드라이브 루트도 워크스페이스가 될 수 있다 (WSL 의 /mnt 거부는 이 모드에 없다).
        let root = powershell_picked_folder(r"D:\").unwrap();
        assert_eq!(root.linux_path, r"D:\");
        assert_eq!(root.name, "D:");
    }

    /// 드라이브 문자가 없는 폴더(UNC 등)는 워크스페이스로 받지 않고 영어 오류로 거부한다 — 스폰이 드라이브 경로만 넘기기 때문이다.
    #[cfg(windows)]
    #[test]
    fn powershell_picked_folder_refuses_a_folder_without_a_drive_letter() {
        for path in [r"\\server\share\proj", r"C:proj", r"\proj"] {
            let Err(err) = powershell_picked_folder(path) else {
                panic!("accepted a folder without a drive letter: {path}");
            };
            assert!(
                err.starts_with("PowerShell mode needs a folder on a drive letter"),
                "{err}"
            );
            assert!(err.ends_with(path), "{err}");
        }
        assert!(powershell_picked_folder(r"z:\lower").is_ok());
    }

    /// 워크스페이스 이름은 `\` 와 `/` 가 섞인 Windows 경로의 마지막 세그먼트다.
    #[cfg(windows)]
    #[test]
    fn windows_folder_name_splits_on_backslashes_and_keeps_drive_roots() {
        assert_eq!(windows_folder_name(r"C:\Users\me\proj"), "proj");
        assert_eq!(windows_folder_name(r"C:\Users\me\proj\"), "proj");
        assert_eq!(windows_folder_name(r"C:\"), "C:");
        assert_eq!(windows_folder_name(r"\\server\share\proj"), "proj");
        assert_eq!(windows_folder_name("C:/mixed/dir"), "dir");
    }
}

// 네이티브 서비스는 macOS cfg 게이트 뒤에 둔다 — 위의 WinRT/WSL 경로는 그대로 남는다.
// 값은 argv 로 넘기며, 셸·AppleScript 에 끼워 넣지 않는다.
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn open_url(url: String) -> Result<(), String> {
    let url = validated_http_url(url)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut command = std::process::Command::new("/usr/bin/open");
        command.arg(url);
        crate::platform::macos::run(command, 5).map(|_| ())
    }).await.map_err(|e| e.to_string())?
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn pick_workspace_folder() -> Result<Option<PickedFolder>, String> {
    let Some(picked) = rfd::AsyncFileDialog::new()
        .set_title("Select a workspace folder").pick_folder().await else { return Ok(None); };
    let path = picked.path().to_str().ok_or("selected path is not valid UTF-8")?.to_owned();
    mast_core::platform::validate_native_path(&path)?;
    Ok(Some(PickedFolder { name: folder_name(&path, None), linux_path: path, distro: None }))
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn notify_toast(title: String, body: String, log_label: String) -> Result<(), String> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        // osascript 는 번들되지 않은 개발 빌드에서도 네이티브 배너를 띄울 수 있다.
        // UNUserNotificationCenter 는 서명·번들된 앱 identity 를 요구한다.
        // 고정 스크립트가 argv 를 읽는다 — 신뢰할 수 없는 에이전트 텍스트는 절대 소스 코드가 되지 않는다.
        let script = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
        let mut command = std::process::Command::new("/usr/bin/osascript");
        command.args(["-e", script, "--", &title, &body]);
        crate::platform::macos::run(command, 5).map(|_| ())
    }).await.map_err(|e| e.to_string())?;
    if let Err(error) = &result {
        winlog!("native notification failed ({}): {error}", log_label.replace(['\r', '\n'], " "));
    }
    result
}

/// 예/아니오 확인 — 프론트 `infrastructure/confirm.ts` 의 macOS 경로.
///
/// wry 0.55 의 WKUIDelegate 에는 `runJavaScriptConfirmPanelWithMessage` 가 없어 WKWebView 의
/// `window.confirm()` 이 대화상자 없이 false 를 돌려준다. 그래서 파괴적 동작의 확인을 여기서
/// 네이티브로 묻는다: main 창에 붙는 sheet(NSAlert, OK/Cancel)이고, OK 일 때만 true 다.
///
/// rfd 의 sheet 경로는 AppKit 객체(부모 NSView → NSWindow, NSAlert)를 만지므로 대화상자를
/// **메인 스레드에서** 연다. `show()` 는 sheet 를 띄우고 곧바로 future 를 돌려주며, 그 future 는
/// sheet 의 완료 핸들러가 깨운다 — 커맨드는 그 future 만 기다리므로 메인 스레드를 막지 않는다.
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn confirm_dialog(window: tauri::WebviewWindow, message: String) -> Result<bool, String> {
    let (sender, mut receiver) = tauri::async_runtime::channel(1);
    let parent = window.clone();
    window
        .run_on_main_thread(move || {
            let answer = rfd::AsyncMessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(message.as_str())
                .set_buttons(rfd::MessageButtons::OkCancel)
                .set_parent(&parent)
                .show();
            // 용량 1 채널의 첫 전송이라 가득 찰 수 없다. 받는 쪽이 이미 사라졌으면(커맨드 취소)
            // 대화상자의 답을 받을 곳이 없을 뿐이다.
            let _ = sender.try_send(answer);
        })
        .map_err(|error| format!("cannot open the confirmation dialog: {error}"))?;
    let answer = receiver
        .recv()
        .await
        .ok_or("the confirmation dialog was not opened")?;
    Ok(answer.await == rfd::MessageDialogResult::Ok)
}

/// 프론트엔드의 Markdown draft 상태를 받아 둔다. Dock Quit·로그아웃·AppleScript quit
/// 이 부르는 `applicationShouldTerminate:` 판정이 이 값을 읽는다
/// ([`crate::platform::macos::set_draft_state`]). 값은 idempotent 라 재전송해도 된다.
#[cfg(target_os = "macos")]
#[tauri::command]
pub fn set_markdown_draft_state(state: crate::platform::macos::DraftState) {
    crate::platform::macos::set_draft_state(state);
}

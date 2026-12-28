//! `SessionSink` 구현 — 세션 출력·이벤트를 프론트엔드로 나른다.
//!
//! - 터미널 출력: `tauri::ipc::Channel` 에 `[u64 LE offset][u64 LE history_end][bytes]` 프레임을
//!   `InvokeResponseBody::Raw` 로 전송한다 (JSON 직렬화 금지).
//!   프론트는 offset 으로 replay 스냅샷과의 겹침을 dedup 한다.
//! - exit: 마지막 화면을 기록 파일로 남기고, Dispatcher 에 `SessionExited` 를
//!   반영하고 `publish_state` 로 `state-changed` emit + 저장 예약한 뒤 세션·sink 를
//!   레지스트리에서 놓는다 (dispatch 와 함께 상태 변이의 유일한 두 경로. 순서 계약은
//!   [`SinkHandle::on_exit`]).
//! - OSC: [`OscRouter`] 에 밀어넣기만 한다 — 모델 반영은 라우터 worker 가 flush
//!   창당 한 번 한다. 리더 스레드에서 Dispatcher lock 을
//!   잡지 않는 경계가 여기다.
//! - pane 간 전송(`OSC 777;mast-send`)·탭 열거 질의(`OSC 777;mast-query`)·
//!   색상 질의(`OSC 10/11 ;?`)만 예외로 라우터를 타지 않는다 — 상태 델타가 아니라
//!   **액션**이라 코얼레싱할 것이 없다 ([`deliver_send`]·[`deliver_query`]·
//!   [`answer_color_query`]).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager};
use mast_core::command::{Dispatcher, SessionEvent, TabInfo};
use mast_core::model::{AppState as CoreState, TabId, TabKind};
use mast_core::osc::OscEvent;
use mast_core::screen_text::last_screen_lines;
use mast_core::send::{decode_reply_path, decode_send_text, SendTargetError};
use mast_core::session::{Delivery, Screen, SessionId, SessionSink};

use crate::commands::read_ui_settings;
use crate::presentation;
use crate::router::{now_ms, OscRouter};
use crate::state::{publish_state, AppState, ExitInFlight};
use crate::{winlog, wintrace};

/// 세션 1개 분의 sink. 레지스트리(`SinkRegistry`)와 리더 스레드([`SinkHandle`])가
/// `Arc` 로 공유한다 — attach_terminal 이 실행 중인 세션의 채널 슬롯을 갈아끼울
/// 수 있어야 하기 때문.
pub struct TerminalSink {
    session: SessionId,
    /// 이 세션이 실린 터미널 탭 — exit 이 기록 파일을 어디에 쓸지 정하는 유일한
    /// 근거다 (파일명이 탭 id 유도, ADR-0018 D4). `ShellSpawnReq.history_tab` 이
    /// 없는 스폰(히스토리 미할당 경로)에서는 None 이고, 그 세션의 exit 은 기록을
    /// 남기지 않는다.
    tab: Option<TabId>,
    app: AppHandle,
    /// 프론트 출력 채널 슬롯. attach 시 장착되고, send 실패(webview 소멸 등)
    /// 시 해제된다 — 이후 출력은 Dropped(detach 모드)로 흐른다.
    channel: Mutex<Option<Channel<InvokeResponseBody>>>,
    /// 이 세션에 채널이 장착된 적이 있는가 — attach_terminal 이 "최초 attach"
    /// 판정에 쓴다. 최초 attach 의 replay 에 담긴 단말 질의(ConPTY 의 ESC[6n 등)
    /// 는 아직 아무도 응답하지 않은 **라이브 질의**라 xterm 이 응답해야 하고
    /// (미응답 시 conhost 가 CPR 을 기다리며 셸이 멈춰 빈 화면이 된다), 재-attach 의 replay 질의는 이전 프론트가 이미 응답한 낡은
    /// 질의라 응답을 억제해야 한다 (stray `R` 버그).
    attached_once: std::sync::atomic::AtomicBool,
    /// OSC 배치 라우터 — [`SessionSink::on_osc`] 가 이벤트를 흘려보내는 곳.
    router: Arc<OscRouter>,
}

impl TerminalSink {
    pub fn new(
        session: SessionId,
        tab: Option<TabId>,
        app: AppHandle,
        router: Arc<OscRouter>,
    ) -> Self {
        Self {
            session,
            tab,
            app,
            channel: Mutex::new(None),
            attached_once: std::sync::atomic::AtomicBool::new(false),
            router,
        }
    }

    /// attach 이력을 기록하고 **이전 값**(이미 attach 된 적 있었는지)을 돌려준다.
    pub fn mark_attached(&self) -> bool {
        self.attached_once
            .swap(true, std::sync::atomic::Ordering::Relaxed)
    }

    /// 새 출력 채널을 슬롯에 장착한다 (기존 채널은 대체·폐기).
    ///
    /// **호출 순서 불변식**: `attach_terminal` 은 반드시 이 장착을 먼저 하고
    /// `PtySession::reattach()` 를 나중에 호출해야 한다 — 순서를 바꾸면 그 사이
    /// 출력이 스냅샷에도 채널에도 담기지 않는 유실 창이 생긴다 (reattach rustdoc).
    pub fn attach(&self, channel: Channel<InvokeResponseBody>) {
        *self.channel.lock().unwrap() = Some(channel);
    }

    /// 채널 슬롯을 분리한다 — 뷰 dispose(탭 전환 등) 시 호출. 슬롯이 남아 있으면
    /// 이후 출력이 send 성공(Delivered)인데 프론트는 버리고 ack 하지 않아 pending
    /// 이 high_water 까지 쌓여 백그라운드 세션이 paused 에 고착된다. 분리하면
    /// 출력이 Dropped(detach 모드)로 보상 롤백돼 세션이 자유 진행한다.
    pub fn detach(&self) {
        *self.channel.lock().unwrap() = None;
    }
}

/// `SessionManager::create` 에 넘기는 `Box<dyn SessionSink>` 어댑터 —
/// 레지스트리와 같은 `TerminalSink` 를 공유한다.
pub struct SinkHandle(pub Arc<TerminalSink>);

impl SessionSink for SinkHandle {
    fn on_output(&self, offset: u64, history_end: u64, bytes: &[u8]) -> Delivery {
        let mut slot = self.0.channel.lock().unwrap();
        let Some(channel) = slot.as_ref() else {
            // 채널 미장착(attach 전·해제 후) — 리더가 flow 를 보상 롤백하는
            // detach 모드. 출력은 replay buffer 에만 쌓인다.
            return Delivery::Dropped;
        };
        let mut frame = Vec::with_capacity(16 + bytes.len());
        frame.extend_from_slice(&offset.to_le_bytes());
        frame.extend_from_slice(&history_end.to_le_bytes());
        frame.extend_from_slice(bytes);
        match channel.send(InvokeResponseBody::Raw(frame)) {
            Ok(()) => Delivery::Delivered,
            Err(err) => {
                // send 실패(webview 소멸 등) — 죽은 채널을 슬롯에서 해제해 이후
                // chunk 가 send 시도 없이 Dropped 로 빠지게 한다. 실패 자체는
                // 삼키지 않고 stderr 에 남긴다.
                winlog!(
                    "output channel send failed (session={}): {err}",
                    self.0.session
                );
                *slot = None;
                Delivery::Dropped
            }
        }
    }

    fn on_osc(&self, event: &OscEvent) {
        match event {
            // 전송·질의는 상태 델타가 아니라 액션이다 — 배치에 넣으면 flush 창만큼
            // 늦어지고 코얼레싱(last-wins)이 두 번째 요청을 삼킨다. 둘 다 리더
            // 스레드에서는 넘기기만 하고 실제 작업은 blocking 풀에서 돈다.
            OscEvent::Osc777Send { target, text_b64 } => {
                deliver_send(&self.0.app, self.0.session, target, text_b64);
            }
            OscEvent::Osc777Query { kind, reply_b64 } => {
                deliver_query(&self.0.app, self.0.session, kind, reply_b64);
            }
            // 색상 질의도 같은 이유로 즉시 처리한다 — 질의를 낸 TUI 앱은 응답을
            // 기다리는 중이라 flush 창만큼 늦출 수 없다 ([`answer_color_query`]).
            OscEvent::OscColorQuery { code } => {
                answer_color_query(&self.0.app, self.0.session, *code);
            }
            // 리더 스레드 핫패스 — 배치에 합치고 깨우기만 한다. 모델 반영은 라우터
            // worker 가 flush 창당 한 번 하며, 여기서 Dispatcher lock 을 잡지 않는다
            // (router.rs 잠금 규율).
            _ => self.0.router.push(self.0.session, event),
        }
    }

    /// 끝난 셸을 **세션에서 기록으로** 바꾸는 자리 (ADR-0018 D2). 호출자는 세션당
    /// 정확히 한 번 도는 **waiter 스레드**다.
    ///
    /// 순서가 계약이다 — ① 기록 재료를 떠내고(`take_record`) **①.5 이 스폰을 모델이
    /// 채택했는지 확인한 뒤** ② 파일로 쓰고 ③ Dispatcher lock 아래에서 모델을
    /// 갱신·publish 하고, lock 을 놓은 다음에야 ④ 세션·sink 를 레지스트리에서 놓고
    /// ⑤ 정합성 검사를 돌린다. ②가 ③보다 뒤면 프론트가 `state-changed` 를 보고 아직
    /// 없는 기록을 읽는 창이 생기고, ④가 ③보다 앞이면 프론트가 "Running + 세션 있음"
    /// 스냅샷으로 attach 해 미지 세션 에러를 본다. 파일 I/O 가 lock 밖인 것은
    /// `state.rs` 잠금 규율 그대로다.
    ///
    /// Dispatcher lock 을 여기서 잡아도 교착이 없는 근거는 종전과 같다: dispatch 가
    /// lock 아래에서 부르는 kill 은 join 없는 신호라(코어 rustdoc) 이 스레드의 종료를
    /// 기다리지 않는다. 탭이 먼저 닫힌 경우(CloseTab 선행)는 코어 `apply_event` 가
    /// 미지 세션을 무해한 no-op 으로 흘린다.
    fn on_exit(&self, code: Option<u32>) {
        let Some(state) = self.0.app.try_state::<AppState>() else {
            // 앱 teardown 중 관리 상태가 이미 내려간 경우뿐 — 기록만 남긴다.
            winlog!(
                "on_exit: managed state unavailable (session={})",
                self.0.session
            );
            return;
        };
        wintrace!("session {} exited (code={code:?})", self.0.session);

        // ① 세션 핸들에 거는 유일한 호출이다 (join 도, 두 번째 메서드도 없다 —
        // 여기서 세션을 기다리면 waiter 스레드가 자기 자신을 기다린다). `None` 일 수
        // 있다: `SessionManager::create` 는 `PtySession::spawn` 이 **반환한 뒤**
        // 레지스트리에 넣는데(session.rs) waiter 는 그 spawn 안에서 이미 돌기 시작하므로,
        // 즉사한 셸의 exit 이 등록을 앞지른다.
        let mut record = state
            .sessions
            .get(self.0.session)
            .and_then(|session| session.take_record());

        // ①.5 등록 장벽 겸 채택 확인. 스폰하는 dispatch 는 **하나의 Dispatcher lock
        // 임계구역 안에서** 레지스트리 삽입과 `pty_session` 기록을 끝내므로, 여기서
        // lock 을 한 번 잡았다 놓는 것만으로 둘 다 끝난 뒤임이 보장된다 — 그래서 ① 이
        // 빈손이었더라도 여기서 다시 떠내면 등록을 앞지른 exit 의 화면을 잃지 않는다.
        // 재조회가 lock 안인 것은 `take_record` 가 세션 자기 mutex 만 건드리기
        // 때문이다(Dispatcher → 세션, dispatch 와 같은 방향). **파일 쓰기는 여전히
        // lock 밖**이다 (`state.rs` 잠금 규율).
        let adopted = {
            let dispatcher = state.dispatcher.lock().unwrap();
            let adopted = dispatcher.tab_of_session(self.0.session) == self.0.tab;
            if adopted && record.is_none() {
                record = state
                    .sessions
                    .get(self.0.session)
                    .and_then(|session| session.take_record());
            }
            adopted
        };

        // ② 기록은 모델 갱신보다 먼저 디스크에 있어야 한다(위 순서 계약). 실패는
        // 한 줄로 드러내되 나머지 단계를 끊지 않는다 — 기록을 못 남기는 것과 탭이
        // 영영 Running 으로 남는 것은 무게가 다르다.
        //
        // **채택된 세션만 기록을 건드린다.** 모델이 이 탭에 싣지 않은 스폰(데드라인을
        // 넘겨 실패한 Restart 의 늦은 세션, 또는 이미 닫힌·정리된 탭)의 exit 이 파일을
        // 쓰거나 지우면 남의 화면을 덮는다 — 실패한 Restart 는 이전 기록을 보존한다는
        // 계약(ADR-0018 D4)이 거기서 깨진다. 늦은 세션의 레지스트리 자리는 스폰 쪽의
        // late cleanup 이 치운다.
        let mut history = None;
        if adopted {
            match (self.0.tab, record) {
                (Some(tab), Some(bytes)) if !bytes.is_empty() => {
                    if let Err(err) = state.records.write(tab, &bytes) {
                        winlog!("on_exit: cannot write the record of tab {}: {err}", tab.0);
                    } else if let Some(session) = state.sessions.get(self.0.session) {
                        match session.finish_history() {
                            Ok(archive) => history = archive.map(|a| (tab, a)),
                            Err(err) => {
                                winlog!("on_exit: cannot finish history of tab {}: {err}", tab.0)
                            }
                        }
                    }
                }
                // 남길 화면이 없다(`take_record` 의 빈 바이트 계약) — 낡은 기록이 방금
                // 끝난 셸의 화면 행세를 하지 않게 지운다.
                (Some(tab), Some(_)) => {
                    if let Err(err) = state.records.remove(tab) {
                        winlog!("on_exit: cannot remove the record of tab {}: {err}", tab.0);
                    }
                }
                // ① 도 ①.5 의 재조회도 빈손 — 탭은 여전히 이 세션을 가리키는데
                // 레지스트리에는 없다, 즉 정합성 검사의 고아 해제 같은 다른 경로가
                // 핸들을 먼저 놓았다. 남길 화면이 애초에 없으므로 기존 기록은 둔다.
                (Some(_), None) => wintrace!(
                    "on_exit: session {} is already released; no record taken",
                    self.0.session
                ),
                (None, _) => winlog!(
                    "on_exit: session {} has no tab; no record written",
                    self.0.session
                ),
            }
        } else {
            wintrace!(
                "on_exit: session {} is not the session of tab {:?}; record untouched",
                self.0.session,
                self.0.tab.map(|tab| tab.0)
            );
        }

        // ③④ 는 밖에서 보면 하나여야 한다: 그 사이의 세션은 탭이 놓았는데 레지스트리에는
        // 남아 있어 동시에 도는 정합성 검사가 고아로 읽는다. 표식은 ③ 의 lock 을 잡기
        // **전**에 세운다 — 검사는 lock 아래에서 이 집합을 먼저 읽으므로(`audit`), 그래야
        // 검사가 이 id 를 못 본 회차에는 ③ 이 아직 일어나지 않았음이 보장된다. 가드로
        // 드는 것은 되감기 때문이다: ③④ 사이의 패닉이 표식을 남기면 그 뒤의 모든 검사가
        // 조용히 고아 판정을 버린다.
        let exiting = ExitInFlight::enter(&state.exits_in_flight, self.0.session);

        let mut dispatcher = state.dispatcher.lock().unwrap();
        // 파일을 쓰는 동안 닫힌 탭을 다시 등록하지 않는다.
        if let Some((tab, archive)) = history {
            if dispatcher.tab_of_session(self.0.session) == Some(tab) {
                state.records.keep_history(tab, archive);
            }
        }
        dispatcher.apply_event(SessionEvent::SessionExited {
            session: self.0.session,
            code,
            ended_at_ms: now_ms(),
        });
        publish_state(&self.0.app, &dispatcher);
        // ③ 의 끝 — lock 은 스코프 끝이 아니라 여기서 놓는다, ④ 가 lock 밖이어야
        // 한다 (위 순서 계약).
        drop(dispatcher);

        // ④ 레지스트리 해제 — 이 탭은 더 이상 세션을 참조하지 않으므로 남겨 두면
        // 아무도 닿지 못하는 replay 버퍼와 sink 가 된다. `remove` 의 kill 은 멱등이라
        // 이미 죽은 자식에 무해하다.
        state.sinks.remove(self.0.session);
        state.sessions.remove(self.0.session);
        // ④ 의 끝 — 표식은 여기서 내린다. 이 세션은 이제 어느 레지스트리에도 없으므로
        // 고아 후보로 잡힐 수 없다.
        drop(exiting);

        // ⑤ 이 exit 이 어긋남을 남기지 않았는지 본다 — 검사도 Dispatcher lock 을 잡으므로
        // ④ 뒤, 즉 이 함수가 레지스트리를 다 정리한 뒤여야 방금 놓은 세션이 고아로
        // 잡히지 않는다 (ADR-0018 D5).
        crate::audit::run_audit(&self.0.app, &state, "exit");
    }

    fn on_startup_timeout(&self) {
        // 워치독 스레드에서 Dispatcher lock 을 잡는다 — on_exit 과 같은 규율이고 같은
        // 이유로 안전하다. 다만 이쪽은 세션을 죽이지 않으므로, 표식이 늦게 도착하면
        // 라우터 경로(OscBatch)가 이 상태를 되돌린다.
        let Some(state) = self.0.app.try_state::<AppState>() else {
            winlog!(
                "on_startup_timeout: managed state unavailable (session={})",
                self.0.session
            );
            return;
        };
        let mut dispatcher = state.dispatcher.lock().unwrap();
        dispatcher.apply_event(SessionEvent::SessionStartupTimeout {
            session: self.0.session,
        });
        publish_state(&self.0.app, &dispatcher);
    }
}

/// 진행 중 blocking 태스크 상한 — 전송([`deliver_send`])과
/// 질의([`deliver_query`])가 **하나의 카운터를 공유**한다. 임의 PTY 프로그램이
/// 이 채널들을 고속 연사하면 태스크가 무한히 쌓여 blocking 풀을 포화시키고,
/// paused 대상에의 write 도 9P 회신 파일 쓰기도 스레드를 오래 점유할 수 있다.
/// 보호 대상이 같은 풀 하나이므로 상한도 하나여야 한다 (채널마다 따로 두면
/// 합산 상한이 두 배가 된다). 초과분은 로그와 함께 폐기한다 — 협력 에이전트의
/// 정상 사용(초당 몇 건)에는 닿지 않는 수치다.
const MAX_IN_FLIGHT: usize = 8;
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// 카운터를 어떤 return 경로에서도 되돌리는 Drop 가드. [`acquire_in_flight`] 만
/// 이것을 만들 수 있다 — 증가 없는 감소로 짝이 어긋나는 길을 막는다.
struct InFlightGuard;

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 슬롯 하나를 확보한다 — 상한을 넘으면 되돌리고 `None`. 리더 스레드에서 부르고
/// 얻은 가드를 blocking 클로저 안으로 옮긴다: 클로저가 어느 경로로 끝나든, 또는
/// 실행되지 못한 채 버려지든 카운터가 회수된다.
fn acquire_in_flight() -> Option<InFlightGuard> {
    if IN_FLIGHT.fetch_add(1, Ordering::AcqRel) >= MAX_IN_FLIGHT {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    Some(InFlightGuard)
}

/// pane 간 텍스트 전송 (에이전트 채널 — `scripts/wsl/skills/mast-send/SKILL.md`).
/// `OSC 777;mast-send;<target>;<base64>` 를 받은 세션이 호출한다.
///
/// # 왜 즉시 처리하나
///
/// 알림은 **상태**라 flush 창에 모아 last-wins 로 합치는 것이 옳지만, 전송은
/// **액션**이다. 배치에 넣으면 (1) 창만큼 늦어지고 (2) 같은 창의 두 번째 전송이
/// 첫 번째를 덮어써 사라진다. 그래서 코얼레싱을 건너뛴다. **모델** 변이가 없으므로
/// 스냅샷 발행·저장 예약도 하지 않는다 (성공·실패 모두) — 단 리더 루프의 공통 OSC
/// 계정(`osc_count`·`last_osc = "777-send:<target>"`·replay 버퍼의 원본 시퀀스)은
/// 다른 OSC 와 똑같이 남는다 (payload 는 요약에 싣지 않아 유출 없음).
///
/// # 스레드·잠금
///
/// 호출자는 PTY **리더 스레드**다. 여기서 Dispatcher lock 을 잡거나 대상 PTY 에
/// write 하면 송신자 pane 의 출력이 그동안 멈춘다 (대상이 paused 면 write 는
/// 무기한 블록될 수도 있다). 그래서 실제 작업은 통째로 blocking 풀로 넘기고
/// (`commands.rs` 의 write 경로와 같은 규율), 그 안에서도 Dispatcher lock 은
/// 대상 해석에만 잡았다가 **write 전에 놓는다** (state.rs 잠금 규율).
///
/// # 실패
///
/// 디코드·대상 해석·write 실패는 전부 stderr 로만 남기고 **송신자 세션에는 아무
/// 것도 쓰지 않는다** — 진단 문자열이 남의 터미널 화면(그리고 replay 버퍼)에
/// 섞이면 그게 더 나쁜 오염이다. 송신 측에서 보면 전송은 무음 fire-and-forget 이다.
fn deliver_send(app: &AppHandle, sender: SessionId, target: &str, text_b64: &str) {
    let Some(guard) = acquire_in_flight() else {
        winlog!(
            "send: dropped from session {sender}: too many deliveries in flight \
             (cap {MAX_IN_FLIGHT})"
        );
        return;
    };
    let app = app.clone();
    let target = target.to_owned();
    let text_b64 = text_b64.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let bytes = match decode_send_text(&text_b64) {
            Ok(bytes) => bytes,
            Err(err) => {
                winlog!("send: rejected from session {sender}: {err}");
                return;
            }
        };
        let Some(state) = app.try_state::<AppState>() else {
            // 앱 teardown 중 관리 상태가 이미 내려간 경우뿐 (on_exit 과 같은 규율).
            winlog!("send: managed state unavailable; dropped");
            return;
        };
        // 대상 해석은 순수 조회다 — lock 은 조회 동안만 잡고 곧바로 놓는다.
        let resolved = state
            .dispatcher
            .lock()
            .unwrap()
            .resolve_send_target(sender, &target);
        let session = match resolved {
            Ok(session) => session,
            Err(err) => {
                winlog!("send: {err} (target={target:?}, from session {sender})");
                return;
            }
        };
        let Some(handle) = state.sessions.get(session) else {
            // 해석과 write 사이에 탭이 닫힌 경우 — 드물지만 정상 순서다.
            winlog!("send: target session {session} is gone; dropped");
            return;
        };
        if let Err(err) = handle.write(&bytes) {
            winlog!("send: write to session {session} failed: {err:#}");
        }
    });
}

/// 이 글루가 답하는 유일한 질의 종류. 다른 값은 [`deliver_query`] 에서 무응답으로
/// 떨어진다 (전방 호환 — 새 kind 를 아는 CLI 가 옛 mast 를 만나도 안전하다).
const QUERY_KIND_LIST_TABS: &str = "list-tabs";

/// 질의 kind 가 가는 처리. 알 수 없는 kind 는 [`QueryRoute::Unknown`] 으로 무응답이 된다.
#[derive(Debug, PartialEq, Eq)]
enum QueryRoute<'a> {
    Browser(&'a str),
    Delivery(&'a str),
    Presentation(&'a str),
    Read(&'a str),
    ListTabs,
    Unknown,
}

fn query_route(kind: &str) -> QueryRoute<'_> {
    if let Some(payload) = kind.strip_prefix("browser:") {
        QueryRoute::Browser(payload)
    } else if let Some(payload) = kind.strip_prefix("delivery:") {
        QueryRoute::Delivery(payload)
    } else if let Some(payload) = kind.strip_prefix(presentation::KIND_PREFIX) {
        QueryRoute::Presentation(payload)
    } else if let Some(payload) = kind.strip_prefix("read:") {
        QueryRoute::Read(payload)
    } else if kind == QUERY_KIND_LIST_TABS {
        QueryRoute::ListTabs
    } else {
        QueryRoute::Unknown
    }
}

/// 질의 회신 JSON 의 최상위 형태 — `{"tabs": [...], "self_tab": <탭 id|null>}`.
///
/// `tabs` 의 원소는 코어 [`TabInfo`] 의 직렬화형이다. `self_tab` 은 **요청자
/// 자신의 탭 id** 로, CLI 가 자기 행을 표시하거나 목록에서 빼는 데 쓴다. 요청자
/// 세션에 대응하는 탭을 못 찾으면 `null` 이다 — 나머지 목록은 그대로 유효하므로
/// 회신 자체를 버리지 않는다.
#[derive(serde::Serialize)]
struct QueryReply<'a> {
    tabs: &'a [TabInfo],
    self_tab: Option<u64>,
    #[cfg(target_os = "macos")]
    ttys: std::collections::BTreeMap<u64, String>,
}

/// 에이전트 질의 채널 (`OSC 777;mast-query;<kind>;<base64 회신 경로>`) —
/// **요청자와 같은 워크스페이스**의 탭 목록을 요청자가 지정한 `/tmp` 파일로
/// 회신한다 (범위 결정은 코어 몫 — [`mast_core::command::Dispatcher::list_tabs`]).
///
/// # 왜 즉시 처리하나
///
/// [`deliver_send`] 와 같은 이유다: 질의도 상태 델타가 아니라 **액션**이라
/// flush 창에 모을 것이 없고, 코얼레싱하면 같은 창의 두 번째 질의가 사라진다.
/// 모델 변이가 없으므로 스냅샷 발행·저장 예약도 하지 않는다.
///
/// # 스레드·잠금
///
/// 호출자는 PTY **리더 스레드**다. 여기서는 넘기기만 하고, Dispatcher lock 도
/// 9P 파일 쓰기(수십 ms 이상)도 blocking 풀 안에서 한다 — 리더가 잡히면 요청자
/// pane 의 출력이 그동안 멈춘다. lock 은 열거·역매핑 동안만 잡고 **파일 I/O 전에
/// 놓는다** (state.rs 잠금 규율). 진행 중 태스크 상한은 전송과 [`IN_FLIGHT`] 를
/// 공유한다.
///
/// # 실패
///
/// 경로 디코드·직렬화·파일 쓰기 실패는 전부 stderr 로만 남기고 **요청자 세션에는
/// 아무것도 쓰지 않는다** (전송과 같은 무음 계약 — 진단 문자열이 남의 터미널
/// 화면과 replay 버퍼를 오염시키는 쪽이 더 나쁘다). 회신 파일이 나타나지 않는
/// 것이 요청자가 보는 유일한 신호다.
fn deliver_query(app: &AppHandle, requester: SessionId, kind: &str, reply_b64: &str) {
    let request_received = std::time::Instant::now();
    let Some(guard) = acquire_in_flight() else {
        winlog!(
            "query: dropped from session {requester}: too many deliveries in flight \
             (cap {MAX_IN_FLIGHT})"
        );
        return;
    };
    let app = app.clone();
    let kind = kind.to_owned();
    let reply_b64 = reply_b64.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        // 회신 경로 검증이 먼저다 — 경로가 불량하면 어떤 kind 든 답할 곳이 없다.
        let reply_path = match decode_reply_path(&reply_b64) {
            Ok(path) => path,
            Err(err) => {
                winlog!("query: rejected from session {requester}: {err}");
                return;
            }
        };
        if let QueryRoute::Browser(payload) = query_route(&kind) {
            let Some(state) = app.try_state::<AppState>() else { return };
            let (workspace, distro) = {
                let d = state.dispatcher.lock().unwrap();
                let (tab, distro) = requester_tab_and_distro(d.state(), requester);
                let workspace = tab.and_then(|id| d.state().workspaces.iter().find(|w| w.panes.values().any(|p| p.tabs.iter().any(|t| t.id.0 == id))).map(|w| w.id.0));
                (workspace, distro)
            };
            let result = match workspace {
                Some(workspace) => decode_send_text(payload).map_err(|e| e.to_string())
                    .and_then(|bytes| serde_json::from_slice::<crate::browser::Request>(&bytes).map_err(|e| e.to_string()))
                    .map(|request| crate::browser::execute(&app, request, Some(workspace), request_received)),
                None => Err("requester terminal no longer exists".into()),
            };
            let response = match result {
                Ok(Ok(value)) => serde_json::json!({"result": value}),
                Ok(Err(err)) => serde_json::json!({"error": err}),
                Err(message) => serde_json::json!({"error": {"code": "invalid_params", "message": message}}),
            };
            match serde_json::to_vec(&response) {
                Ok(bytes) if bytes.len() <= 24 * 1024 * 1024 => {
                    if let Err(err) = write_reply_file(distro, &reply_path, &bytes) { winlog!("browser reply failed: {err}"); }
                }
                _ => {
                    let _ = write_reply_file(distro, &reply_path, br#"{"error":{"code":"too_large","message":"Browser response exceeds 24 MiB"}}"#);
                }
            }
            return;
        }
        if let QueryRoute::Delivery(payload) = query_route(&kind) {
            let Some(state) = app.try_state::<AppState>() else { return };
            let distro = requester_tab_and_distro(state.dispatcher.lock().unwrap().state(), requester).1;
            let body = mast_core::command::delivery::answer(
                &state.dispatcher, &state.sessions, requester, payload, request_received,
            );
            if let Err(err) = write_reply_file(distro, &reply_path, body.as_bytes()) {
                winlog!("delivery reply for session {requester} failed: {err}");
            }
            return;
        }
        if let QueryRoute::Presentation(payload) = query_route(&kind) {
            let (distro, body) =
                presentation::answer_osc(&app, requester, payload, request_received);
            if let Err(err) = write_reply_file(distro, &reply_path, body.as_bytes()) {
                winlog!("presentation reply for session {requester} failed: {err}");
            }
            return;
        }
        if let QueryRoute::Read(payload) = query_route(&kind) {
            let Some(state) = app.try_state::<AppState>() else {
                // 앱 teardown 중 관리 상태가 이미 내려간 경우뿐 (list-tabs 와 같은 규율).
                winlog!("read: managed state unavailable; dropped");
                return;
            };
            // 설정은 요청마다 파일에서 읽는다 — 켜고 끈 값이 재시작 없이 다음 요청부터 반영된다.
            let pane_read = read_ui_settings(&app).map(|settings| settings.pane_read == Some(true));
            let (distro, body) = pane_read_body(
                pane_read,
                &state.dispatcher,
                |session| state.sessions.get(session).map(|handle| handle.screen_since(None)),
                requester,
                payload,
                READ_BUDGET,
            );
            if let Err(err) = write_reply_file(distro, &reply_path, body.as_bytes()) {
                winlog!("read reply for session {requester} failed: {err}");
            }
            return;
        }
        if query_route(&kind) != QueryRoute::ListTabs {
            winlog!(
                "query: unsupported kind {kind:?} from session {requester}; ignored"
            );
            return;
        }
        let Some(state) = app.try_state::<AppState>() else {
            // 앱 teardown 중 관리 상태가 이미 내려간 경우뿐 (send 와 같은 규율).
            winlog!("query: managed state unavailable; dropped");
            return;
        };
        // 열거와 요청자 역매핑은 둘 다 순수 조회다 — 한 번 잡은 lock 아래에서
        // 같이 읽어 두 조회가 서로 다른 순간의 상태를 보는 일을 막고, 파일 I/O
        // 전에 놓는다.
        // macOS 의 tty 이름표도 같은 lock 아래에서 만든다 — tabs·self_tab 과 다른
        // 순간의 상태를 보면 방금 열거한 탭의 세션이 바뀌어 있을 수 있다.
        #[cfg(target_os = "macos")]
        let ttys;
        let (tabs, self_tab, distro) = {
            let dispatcher = state.dispatcher.lock().unwrap();
            // 열거 범위는 코어가 요청자 세션에서 워크스페이스를 되짚어 정한다
            // (전송과 같은 격리 경계 — `Dispatcher::list_tabs`).
            let tabs = dispatcher.list_tabs(requester);
            let (self_tab, distro) = requester_tab_and_distro(dispatcher.state(), requester);
            #[cfg(target_os = "macos")]
            {
                let mut names = std::collections::BTreeMap::new();
                for ws in &dispatcher.state().workspaces {
                    for pane in ws.panes.values() {
                        for tab in &pane.tabs {
                            if !tabs.iter().any(|listed| listed.tab == tab.id.0) { continue; }
                            if let mast_core::model::TabKind::Terminal { pty_session: Some(id), .. } = &tab.kind {
                                if let Some(tty) = state.sessions.get(*id).and_then(|s| s.tty_name()) {
                                    names.insert(tab.id.0, tty);
                                }
                            }
                        }
                    }
                }
                ttys = names;
            }
            (tabs, self_tab, distro)
        };
        let json = match serde_json::to_vec(&QueryReply {
            tabs: &tabs,
            self_tab,
            #[cfg(target_os = "macos")]
            ttys,
        }) {
            Ok(json) => json,
            Err(err) => {
                winlog!("query: cannot serialize reply for session {requester}: {err}");
                return;
            }
        };
        if let Err(err) = write_reply_file(distro, &reply_path, &json) {
            winlog!("query: reply for session {requester} failed: {err}");
        }
    });
}

/// 요청자 세션의 **탭 id** 와 그 탭이 속한 워크스페이스의 **distro** 를 역으로
/// 찾는다 — `Dispatcher::resolve_send_target` 의 순회와 같은 모양이되, 거기가
/// 세션 → 상대라면 여기는 세션 → 자기 자신이다.
///
/// distro 가 필요한 이유는 회신이 **파일 쓰기**이기 때문이다: 요청자가 도는
/// 배포판의 `/tmp` 에 놓아야 그 셸이 방금 지정한 경로에서 읽는다. 못 찾으면
/// `None` 을 주고 `commands::host_path` 의 기본 해석에 맡긴다 (`MAST_DISTRO` →
/// `wsl.exe` 기본 배포판) — 터미널 스폰이 distro 없는 워크스페이스를 다루는
/// 방식과 같은 기본값이다.
///
/// 터미널 상태(Running/Exited)는 보지 않는다. 요청자는 방금 OSC 를 낸 살아 있는
/// 세션이고, 여기서 알아야 할 것은 "이 세션이 어느 탭·워크스페이스에 있나"뿐이다.
fn requester_tab_and_distro(
    state: &CoreState,
    requester: SessionId,
) -> (Option<u64>, Option<String>) {
    for ws in &state.workspaces {
        for pane in ws.panes.values() {
            for tab in &pane.tabs {
                let TabKind::Terminal {
                    pty_session: Some(session),
                    ..
                } = &tab.kind
                else {
                    continue;
                };
                if *session == requester {
                    return (Some(tab.id.0), ws.distro.clone());
                }
            }
        }
    }
    (None, None)
}

/// `mast read` 의 요청 JSON — `read:<base64>` 의 payload. 정수가 아니면 역직렬화가 실패하므로 `lines` 는 `u64` 다.
#[derive(serde::Deserialize)]
struct ReadRequest {
    target: String,
    lines: u64,
}

/// `mast read` 가 받는 줄 수 범위. CLI 의 `--lines` 도 같은 범위다.
const READ_LINES: std::ops::RangeInclusive<u64> = 1..=1000;

/// `read` 회신 본문 상한. 넘으면 잘라내지 않고 `too_large` 로 바꾼다 (presentation 의 상한과 같다).
const MAX_READ_REPLY_BYTES: usize = 1024 * 1024;

/// `read` 한 건의 화면 변환 예산. 변환을 시작하는 순간부터 잰다 — 잠금 대기와 화면 복사는 들어가지 않는다.
/// 반복 시퀀스가 동시 처리 슬롯([`MAX_IN_FLIGHT`] 의 한 칸)을 오래 잡지 못하게 하고, 넘으면 `too_slow` 다.
const READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// `read` 회신 본문. 바깥 키가 `result` 나 `error` 하나뿐이다. 오류도 같은 모양으로 만들어 한 곳에서 직렬화한다.
#[derive(serde::Serialize)]
enum ReadReply<'a> {
    #[serde(rename = "result")]
    Result { tab: u64, lines: &'a [String] },
    #[serde(rename = "error")]
    Error { code: &'a str, message: &'a str },
}

/// 읽기 질의 한 건의 회신 `(요청자 distro, 본문)`. `AppHandle` 없이 시험하도록 설정 판정·Dispatcher 잠금·
/// 세션 화면 조회·변환 예산을 인자로 받는다 — 호출자가 설정 파일과 `state.sessions` 를 넘긴다.
///
/// 요청자 distro 는 설정과 무관하게 먼저 구한다. 그래야 `disabled` 같은 오류도 요청한 셸의 `/tmp` 로 돌아간다.
/// 성공 로그는 회신이 상한 안에 들어갔을 때만 남긴다. 상한 초과도 아래 오류 갈래를 그대로 탄다.
fn pane_read_body(
    pane_read: Result<bool, String>,
    dispatcher: &Mutex<Dispatcher>,
    screen_of: impl Fn(SessionId) -> Option<Screen>,
    requester: SessionId,
    payload: &str,
    budget: std::time::Duration,
) -> (Option<String>, String) {
    let distro = requester_tab_and_distro(dispatcher.lock().unwrap().state(), requester).1;
    let outcome = read_lines(pane_read, dispatcher, screen_of, requester, payload, budget).and_then(|(tab, lines)| {
        let body = serde_json::to_string(&ReadReply::Result { tab, lines: &lines })
            .expect("a reply of integers and strings always serializes");
        if body.len() > MAX_READ_REPLY_BYTES {
            return Err(("too_large", "the reply exceeds 1 MiB; use a smaller --lines".to_owned()));
        }
        winlog!("read: requester {requester} read tab {tab} ({} lines)", lines.len());
        Ok(body)
    });
    let body = outcome.unwrap_or_else(|(code, message)| {
        winlog!("read: requester {requester} refused: {code}");
        serde_json::to_string(&ReadReply::Error { code, message: &message })
            .expect("a reply of integers and strings always serializes")
    });
    (distro, body)
}

/// [`pane_read_body`] 의 알맹이. 성공은 `(탭 id, 줄 목록)`, 실패는 `(code, message)` 다. 직렬화는 호출자가 한다.
///
/// 판정 순서가 계약이다: 설정 → 인자 → 대상 해석 → 화면 → 마지막 N행. 꺼져 있으면 대상을 보기 전에 `disabled` 다.
/// Dispatcher 잠금은 대상 해석과 탭 id 조회 동안만 잡고, 화면 조회와 변환은 잠금 밖에서 한다.
/// 변환이 예산을 넘기면 `too_slow` 다. 줄 수를 줄여도 같은 입력은 같은 시간이 걸리므로 그 점을 문구에 적는다.
fn read_lines(
    pane_read: Result<bool, String>,
    dispatcher: &Mutex<Dispatcher>,
    screen_of: impl Fn(SessionId) -> Option<Screen>,
    requester: SessionId,
    payload: &str,
    budget: std::time::Duration,
) -> Result<(u64, Vec<String>), (&'static str, String)> {
    match pane_read {
        Ok(true) => {}
        Ok(false) => {
            return Err((
                "disabled",
                "reading another pane is off; the user can turn it on by running 'mast config set paneRead true' in a terminal".to_owned(),
            ))
        }
        Err(message) => return Err(("io_error", message)),
    }
    let request = decode_read_request(payload).map_err(|message| ("invalid_params", message))?;
    let (session, tab) = {
        let dispatcher = dispatcher.lock().unwrap();
        let session = dispatcher
            .resolve_send_target(requester, &request.target)
            .map_err(target_error)?;
        (session, dispatcher.tab_of_session(session))
    };
    // 같은 잠금 아래에서 해석한 세션이라 탭을 잃을 수 없다. 그래도 있을 수 없는 분기는 패닉 대신 같은 문구를 쓴다.
    let tab = tab.ok_or_else(|| target_error(SendTargetError::NoMatch))?;
    // 해석과 이 지점 사이에 세션이 사라졌으면 정상 순서의 no_match 다.
    let screen = screen_of(session)
        .ok_or_else(|| ("no_match", "the terminal closed before it could be read".to_owned()))?;
    let deadline = std::time::Instant::now() + budget;
    let lines = last_screen_lines(&screen.bytes, screen.cols, screen.rows, request.lines as usize, deadline)
        .map_err(|_| {
            (
                "too_slow",
                "converting this tab's output took too long; a smaller --lines will not help".to_owned(),
            )
        })?;
    Ok((tab.0, lines))
}

/// 대상 해석 실패를 `(code, message)` 로 바꾼다. 문구는 [`SendTargetError`] 의 `Display` 를 그대로 쓴다.
fn target_error(err: SendTargetError) -> (&'static str, String) {
    let code = match err {
        SendTargetError::NoMatch => "no_match",
        SendTargetError::Ambiguous { .. } => "ambiguous",
    };
    (code, err.to_string())
}

/// `read:` payload 를 풀고 값을 검사한다 (base64 → JSON → target·lines). 실패 문구는 `invalid_params` 의 메시지다.
fn decode_read_request(payload: &str) -> Result<ReadRequest, String> {
    let bytes = decode_send_text(payload).map_err(|err| format!("malformed read payload: {err}"))?;
    let request: ReadRequest =
        serde_json::from_slice(&bytes).map_err(|err| format!("malformed read request: {err}"))?;
    if request.target.trim().is_empty() {
        return Err("target must not be empty".to_owned());
    }
    if !READ_LINES.contains(&request.lines) {
        return Err(format!(
            "lines must be an integer from {} to {}",
            READ_LINES.start(),
            READ_LINES.end()
        ));
    }
    Ok(request)
}

/// OSC 10/11 색상 질의에 대한 응답 시퀀스 — **테마 3자 동기화 계약**.
///
/// 두 테마의 값은 프론트 팔레트(`apps/mast/src/features/terminal/settings.ts` 의 `DARK_THEME`·`LIGHT_THEME`)의
/// fg/bg 와, 셸 시작 색(`scripts/wsl/launch.sh`·`scripts/macos/launch.sh` 의 OSC 10/11)과 **같은 색**이다.
/// **한 테마의 값을 바꾸면 나머지 둘도 같이 바꾼다** — 갈라지면 질의한 TUI 앱이 실제 배경과 다른 색을
/// 기준으로 자기 색을 골라 입력창이 배경에 묻힌다 (이 기능이 고치려는 그 결함).
/// `features/terminal/settings.test.ts` 가 세 곳을 소스에서 읽어 대조한다.
///
/// 형식은 xterm 관례인 `rgb:<r>/<g>/<b>` 이고 컴포넌트마다 **4자리**(16bit
/// 확장 — `cc` → `cccc`), 종결은 ST(`ESC \`)다. Codex 의 `parse_osc_color` 가
/// 받는 형식이 이것이라 BEL 종결·짧은 자릿수로 줄이지 않는다.
const DARK_REPLY_FOREGROUND: &str = "\x1b]10;rgb:cccc/cccc/cccc\x1b\\";
const DARK_REPLY_BACKGROUND: &str = "\x1b]11;rgb:1e1e/1e1e/1e1e\x1b\\";
const LIGHT_REPLY_FOREGROUND: &str = "\x1b]10;rgb:2424/2929/2f2f\x1b\\";
const LIGHT_REPLY_BACKGROUND: &str = "\x1b]11;rgb:ffff/ffff/ffff\x1b\\";

/// 부팅 테마에 맞는 OSC 10/11 응답. 10·11 이 아닌 질의 번호는 `None` 이다.
fn color_reply(code: u8, light: bool) -> Option<&'static str> {
    Some(match (code, light) {
        (10, false) => DARK_REPLY_FOREGROUND,
        (11, false) => DARK_REPLY_BACKGROUND,
        (10, true) => LIGHT_REPLY_FOREGROUND,
        (11, true) => LIGHT_REPLY_BACKGROUND,
        _ => return None,
    })
}

/// OSC 10/11 색상 질의에 **질의를 낸 그 세션의 stdin** 으로 우리 테마 값을 답한다.
///
/// # 왜 앱이 답하나
///
/// 실측에서 **OSC 11 질의에 아무도 답하지 않았다** (conhost 도, xterm 도). Codex 는 배경색을 못 받으면 입력창 배경을 아예 그리지
/// 않으므로 그 미응답이 곧 "입력칸 구분 없음"이다. 그래서 질의가 conhost 를
/// **통과해 우리 출력 스트림까지 도달한 경우**에 한해 우리가 덮어 답한다. 도달하지
/// 않으면 코어 스캐너가 이벤트를 내지 않아 이 경로가 발동조차 하지 않는다(무해).
/// 자세한 계약은 [`OscEvent::OscColorQuery`] rustdoc.
///
/// # 진단 관측점
///
/// 응답할 때마다 한 줄 남긴다. **로그가 찍히지 않으면 질의가 conhost 에서 소멸한
/// 것**이다 (`docs/WINDOWS-BUILD.md` §10 "v0.3.1 — verification" 1번).
///
/// # 스레드·잠금
///
/// [`deliver_send`] 와 **같은 규율**이다: 호출자가 PTY 리더 스레드라 여기서 write
/// 하면 (대상이 paused 일 때) 그 pane 의 출력이 멈출 수 있다. 그래서 실제 쓰기는
/// `spawn_blocking` 으로 넘기고 진행 중 태스크 상한([`IN_FLIGHT`])도 전송·질의와
/// 공유한다 — 질의를 연사하는 TUI 앱이 blocking 풀을 포화시키지 못하게. Dispatcher
/// lock 은 아예 잡지 않는다 (대상이 요청자 자신이라 해석할 것이 없다).
///
/// # 실패
///
/// 전송·질의와 같은 무음 계약 — 실패는 stderr 로만 남긴다.
fn answer_color_query(app: &AppHandle, session: SessionId, code: u8) {
    let reply = match color_reply(code, crate::host::light_theme()) {
        Some(reply) => reply,
        // 코어 파서가 10/11 만 이 이벤트로 만든다 — 다른 값이 오면 계약이 갈라진
        // 것이므로 지어낸 색으로 답하지 않고 드러낸다.
        None => {
            winlog!(
                "color query: unsupported code {code} (session={session}); ignored"
            );
            return;
        }
    };
    let Some(guard) = acquire_in_flight() else {
        winlog!(
            "color query: dropped from session {session}: too many deliveries in flight \
             (cap {MAX_IN_FLIGHT})"
        );
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let Some(state) = app.try_state::<AppState>() else {
            // 앱 teardown 중 관리 상태가 이미 내려간 경우뿐 (send 와 같은 규율).
            winlog!("color query: managed state unavailable; dropped");
            return;
        };
        let Some(handle) = state.sessions.get(session) else {
            // 질의와 write 사이에 탭이 닫힌 경우 — 드물지만 정상 순서다.
            winlog!("color query: session {session} is gone; dropped");
            return;
        };
        if let Err(err) = handle.write(reply.as_bytes()) {
            winlog!("color query: write to session {session} failed: {err:#}");
            return;
        }
        winlog!("color query {code} answered (session={session})");
    });
}

/// 회신 JSON 을 **완성된 상태로만** 최종 경로에 나타나게 한다: 같은 디렉터리의
/// `<경로>.partial` 에 전부 쓰고 rename 한다.
///
/// 요청자 CLI 는 이 경로가 나타나기를 기다리다 읽는다. 최종 경로에 직접 쓰면
/// 아직 다 쓰이지 않은 파일을 읽어 JSON 파싱이 깨진다 (특히 9P 를 사이에 둔
/// 쓰기는 한 번에 끝나지 않는다). rename 은 같은 디렉터리 안이라 파일시스템
/// 경계를 넘지 않는다.
fn write_reply_file(distro: Option<String>, reply_path: &str, json: &[u8]) -> Result<(), String> {
    let partial = crate::commands::host_path(distro.clone(), &format!("{reply_path}.partial"))?;
    let final_path = crate::commands::host_path(distro, reply_path)?;
    std::fs::write(&partial, json)
        .map_err(|err| format!("cannot write {}: {err}", partial.display()))?;
    std::fs::rename(&partial, &final_path).map_err(|err| {
        // 개명이 실패하면 우리가 만든 임시 파일만 남는다 — 치우고 나간다.
        let _ = std::fs::remove_file(&partial);
        format!(
            "cannot rename {} to {}: {err}",
            partial.display(),
            final_path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use serde_json::{json, Value};

    #[test]
    fn each_query_kind_reaches_its_own_handler() {
        assert_eq!(query_route("list-tabs"), QueryRoute::ListTabs);
        assert_eq!(query_route("browser:e30="), QueryRoute::Browser("e30="));
        assert_eq!(query_route("delivery:e30="), QueryRoute::Delivery("e30="));
        assert_eq!(query_route("delivery"), QueryRoute::Unknown);
        assert_eq!(query_route("delivery-more:e30="), QueryRoute::Unknown);
        assert_eq!(
            query_route("presentation:e30="),
            QueryRoute::Presentation("e30=")
        );
        assert_eq!(query_route("presentation:"), QueryRoute::Presentation(""));
        assert_eq!(query_route("presentation"), QueryRoute::Unknown);
        assert_eq!(query_route("read:e30="), QueryRoute::Read("e30="));
        assert_eq!(query_route("read:"), QueryRoute::Read(""));
        assert_eq!(query_route("read"), QueryRoute::Unknown);
        assert_eq!(query_route("list-tabs2"), QueryRoute::Unknown);
    }

    /// `AppHandle` 없이 [`pane_read_body`] 를 돌리는 호스트 (presentation 의 `FakeHost` 선례). 스폰은 증가하는 세션 id 만 준다.
    #[derive(Default)]
    struct FakeHost {
        next: std::sync::atomic::AtomicU32,
    }

    impl mast_core::command::SessionHost for FakeHost {
        fn spawn_shell(&self, _req: mast_core::command::ShellSpawnReq) -> anyhow::Result<SessionId> {
            Ok(self.next.fetch_add(1, Ordering::Relaxed) + 1)
        }

        fn kill(&self, _id: SessionId) {}
    }

    /// 워크스페이스 `main`(distro `Ubuntu`)에 요청자 탭과 제목 `Terminal` 인 탭 하나, 죽은 탭, 뷰어 탭을 두고,
    /// 워크스페이스 `other` 에 탭 하나를 둔다. 기본 제목이 모두 `Terminal` 이라 제목 검색이 겹친다.
    struct Fixture {
        dispatcher: Mutex<Dispatcher>,
        pane: mast_core::model::PaneId,
        requester: SessionId,
        requester_tab: TabId,
        peer: (TabId, SessionId),
        dead: TabId,
        viewer: TabId,
        outside: (TabId, SessionId),
    }

    fn terminal_tab(dispatcher: &mut Dispatcher, pane: mast_core::model::PaneId) -> (TabId, SessionId) {
        use mast_core::command::{Command, CommandOutput, NewTab};
        match dispatcher
            .dispatch(Command::CreateTab { pane, tab: NewTab::Terminal { cwd: None } })
            .unwrap()
        {
            CommandOutput::TabCreated { tab, session: Some(session) } => (tab, session),
            other => panic!("unexpected output: {other:?}"),
        }
    }

    fn fixture() -> Fixture {
        use mast_core::command::{Command, CommandOutput, NewTab};
        let mut dispatcher = Dispatcher::new(Box::new(FakeHost::default()));
        let CommandOutput::WorkspaceCreated {
            pane,
            tab: Some(requester_tab),
            session: Some(requester),
            ..
        } = dispatcher
            .dispatch(Command::CreateWorkspace {
                name: "main".into(),
                root_path: None,
                distro: Some("Ubuntu".into()),
                tab: Some(NewTab::Terminal { cwd: None }),
            })
            .unwrap()
        else {
            panic!("the first workspace must open a terminal tab");
        };
        let peer = terminal_tab(&mut dispatcher, pane);
        let (dead, dead_session) = terminal_tab(&mut dispatcher, pane);
        dispatcher.apply_event(SessionEvent::SessionExited {
            session: dead_session,
            code: Some(0),
            ended_at_ms: 1,
        });
        let viewer = match dispatcher
            .dispatch(Command::CreateTab {
                pane,
                tab: NewTab::Browser { url: "https://example.com/".into() },
            })
            .unwrap()
        {
            CommandOutput::TabCreated { tab, session: None } => tab,
            other => panic!("unexpected output: {other:?}"),
        };
        let CommandOutput::WorkspaceCreated {
            tab: Some(outside_tab),
            session: Some(outside_session),
            ..
        } = dispatcher
            .dispatch(Command::CreateWorkspace {
                name: "other".into(),
                root_path: None,
                distro: Some("Debian".into()),
                tab: Some(NewTab::Terminal { cwd: None }),
            })
            .unwrap()
        else {
            panic!("the second workspace must open a terminal tab");
        };
        Fixture {
            dispatcher: Mutex::new(dispatcher),
            pane,
            requester,
            requester_tab,
            peer,
            dead,
            viewer,
            outside: (outside_tab, outside_session),
        }
    }

    /// 화면은 `alpha`·`beta` 두 줄이다. 대상 세션만 화면이 있고 나머지는 사라진 것으로 답한다.
    fn visible_only(session: SessionId) -> impl Fn(SessionId) -> Option<Screen> {
        move |id| {
            (id == session).then(|| Screen {
                history_end: 0,
                end_offset: 0,
                reset: false,
                cols: 80,
                rows: 24,
                size_owner: mast_core::session::SizeOwner::Desktop,
                bytes: b"alpha\r\nbeta\r\n".to_vec(),
            })
        }
    }

    fn payload_of(request: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(request)
    }

    fn read(fx: &Fixture, pane_read: Result<bool, String>, payload: &str, screen_of: impl Fn(SessionId) -> Option<Screen>) -> Value {
        read_until(fx, pane_read, payload, screen_of, std::time::Duration::from_secs(60))
    }

    fn read_until(
        fx: &Fixture,
        pane_read: Result<bool, String>,
        payload: &str,
        screen_of: impl Fn(SessionId) -> Option<Screen>,
        budget: std::time::Duration,
    ) -> Value {
        let (distro, body) = pane_read_body(pane_read, &fx.dispatcher, screen_of, fx.requester, payload, budget);
        assert_eq!(distro.as_deref(), Some("Ubuntu"), "the reply goes to the requester's distro");
        serde_json::from_str(&body).expect("the body is JSON")
    }

    fn read_request(fx: &Fixture, target: &str, lines: u64) -> Value {
        let request = json!({ "target": target, "lines": lines }).to_string();
        read(fx, Ok(true), &payload_of(&request), visible_only(fx.peer.1))
    }

    fn error_code(reply: &Value) -> &str {
        reply["error"]["code"].as_str().expect("an error reply carries a code")
    }

    #[test]
    fn disabled_answers_the_same_with_or_without_a_target_and_before_checking_the_arguments() {
        let fx = fixture();
        let peer = format!("#{}", fx.peer.0 .0);
        for request in [
            json!({ "target": peer, "lines": 5 }).to_string(),
            json!({ "target": "#999999", "lines": 5 }).to_string(),
            json!({ "target": "", "lines": 0 }).to_string(),
        ] {
            let reply = read(&fx, Ok(false), &payload_of(&request), visible_only(fx.peer.1));
            assert_eq!(error_code(&reply), "disabled", "{request}");
            assert!(reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("the user can turn it on by running 'mast config set paneRead true' in a terminal"));
        }
    }

    #[test]
    fn enabled_returns_the_last_lines_of_the_target_screen() {
        let fx = fixture();
        let reply = read_request(&fx, &format!("#{}", fx.peer.0 .0), 1);
        assert_eq!(reply, json!({ "result": { "tab": fx.peer.0 .0, "lines": ["beta"] } }));

        let reply = read_request(&fx, &format!("#{}", fx.peer.0 .0), 100);
        assert_eq!(reply["result"]["lines"], json!(["alpha", "beta"]));
    }

    #[test]
    fn a_settings_file_error_is_io_error_with_its_reason() {
        let fx = fixture();
        let reason = "cannot parse /home/u/settings.json: paneRead must be a boolean".to_owned();
        let reply = read(&fx, Err(reason.clone()), &payload_of("{}"), visible_only(fx.peer.1));
        assert_eq!(reply, json!({ "error": { "code": "io_error", "message": reason } }));
    }

    #[test]
    fn broken_payloads_and_out_of_range_values_are_invalid_params() {
        let fx = fixture();
        let target = format!("#{}", fx.peer.0 .0);
        let cases = [
            "%%% not base64".to_owned(),
            payload_of("not json"),
            payload_of(&json!({ "target": target }).to_string()),
            payload_of(&json!({ "target": "", "lines": 5 }).to_string()),
            payload_of(&json!({ "target": "  \t ", "lines": 5 }).to_string()),
            payload_of(&json!({ "target": target, "lines": 0 }).to_string()),
            payload_of(&json!({ "target": target, "lines": 1001 }).to_string()),
            payload_of(&json!({ "target": target, "lines": 2.5 }).to_string()),
            payload_of(&json!({ "target": target, "lines": "5" }).to_string()),
            payload_of(&json!({ "target": target, "lines": -1 }).to_string()),
            payload_of(&json!({ "target": 7, "lines": 5 }).to_string()),
        ];
        for payload in cases {
            let reply = read(&fx, Ok(true), &payload, visible_only(fx.peer.1));
            assert_eq!(error_code(&reply), "invalid_params", "{payload}");
        }
    }

    #[test]
    fn targets_outside_the_running_terminals_of_the_workspace_are_no_match() {
        let fx = fixture();
        let peer_tab = fx.peer.0 .0;
        for target in [
            format!("#{}", fx.outside.0 .0),     // 다른 워크스페이스
            format!("#{}", fx.requester_tab.0),  // 자기 자신
            format!("#{}", fx.dead.0),           // 끝난 터미널
            format!("#{}", fx.viewer.0),         // 뷰어 탭
            "Browser".to_owned(),                // 뷰어의 제목
            format!("#{}", peer_tab + 1000),     // 없는 id
        ] {
            let reply = read_request(&fx, &target, 5);
            assert_eq!(error_code(&reply), "no_match", "{target}");
        }
    }

    #[test]
    fn a_title_that_matches_a_single_peer_is_read_and_a_shared_title_is_ambiguous() {
        let fx = fixture();
        // 요청자와 죽은 탭은 후보가 아니고 다른 워크스페이스의 탭도 아니므로 "terminal" 은 peer 하나만 맞는다.
        let reply = read_request(&fx, "terminal", 5);
        assert_eq!(reply["result"]["tab"], fx.peer.0 .0);

        let second = terminal_tab(&mut fx.dispatcher.lock().unwrap(), fx.pane);
        let reply = read_request(&fx, "terminal", 5);
        assert_eq!(error_code(&reply), "ambiguous");
        assert!(reply["error"]["message"].as_str().unwrap().contains("2 running terminal tabs"));
        let by_id = json!({ "target": format!("#{}", second.0 .0), "lines": 5 }).to_string();
        let reply = read(&fx, Ok(true), &payload_of(&by_id), visible_only(second.1));
        assert_eq!(reply["result"]["tab"], second.0 .0);
    }

    #[test]
    fn a_session_that_vanished_after_the_target_was_resolved_is_no_match() {
        let fx = fixture();
        let reply = read(&fx, Ok(true), &payload_of(&json!({ "target": format!("#{}", fx.peer.0 .0), "lines": 5 }).to_string()), |_| None);
        assert_eq!(error_code(&reply), "no_match");
    }

    #[test]
    fn a_reply_over_one_mebibyte_is_replaced_by_too_large() {
        let fx = fixture();
        // 1000 행 × 1100 바이트 = 1.1 MB 라 본문이 1 MiB 를 넘는다.
        let line = "x".repeat(1100);
        let bytes: Vec<u8> = (0..1000).flat_map(|_| format!("{line}\r\n").into_bytes()).collect();
        let request = json!({ "target": format!("#{}", fx.peer.0 .0), "lines": 1000 }).to_string();
        let reply = read(&fx, Ok(true), &payload_of(&request), |session| {
            (session == fx.peer.1).then(|| Screen {
                history_end: 0,
                end_offset: bytes.len() as u64,
                reset: false,
                cols: 1200,
                rows: 24,
                size_owner: mast_core::session::SizeOwner::Desktop,
                bytes: bytes.clone(),
            })
        });
        assert_eq!(
            reply,
            json!({ "error": { "code": "too_large", "message": "the reply exceeds 1 MiB; use a smaller --lines" } })
        );
    }

    #[test]
    fn a_conversion_past_its_budget_is_too_slow_and_returns_no_lines() {
        let fx = fixture();
        let request = json!({ "target": format!("#{}", fx.peer.0 .0), "lines": 5 }).to_string();
        // 예산이 0이면 첫 조각 앞에서 이미 넘은 것이다. 실제 시간에 기대지 않는다.
        let reply = read_until(&fx, Ok(true), &payload_of(&request), visible_only(fx.peer.1), std::time::Duration::ZERO);
        assert_eq!(error_code(&reply), "too_slow");
        assert!(reply["error"]["message"].as_str().unwrap().contains("a smaller --lines will not help"));
        assert!(reply.get("result").is_none());
    }

    #[test]
    fn a_read_leaves_the_model_revision_unchanged() {
        let fx = fixture();
        let before = fx.dispatcher.lock().unwrap().state().revision;
        assert_eq!(read_request(&fx, &format!("#{}", fx.peer.0 .0), 5)["result"]["tab"], fx.peer.0 .0);
        let after = fx.dispatcher.lock().unwrap().state().revision;
        assert_eq!(before, after);
    }

    #[test]
    fn dark_color_replies_stay_byte_for_byte_the_same() {
        assert_eq!(color_reply(10, false), Some("\x1b]10;rgb:cccc/cccc/cccc\x1b\\"));
        assert_eq!(color_reply(11, false), Some("\x1b]11;rgb:1e1e/1e1e/1e1e\x1b\\"));
    }

    #[test]
    fn light_color_replies_are_the_light_palette() {
        assert_eq!(color_reply(10, true), Some("\x1b]10;rgb:2424/2929/2f2f\x1b\\"));
        assert_eq!(color_reply(11, true), Some("\x1b]11;rgb:ffff/ffff/ffff\x1b\\"));
    }

    #[test]
    fn only_codes_10_and_11_get_a_color_reply() {
        for light in [false, true] {
            assert_eq!(color_reply(12, light), None);
        }
    }
}

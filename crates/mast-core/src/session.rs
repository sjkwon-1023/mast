//! PTY 세션 — 셸 프로세스를 PTY 로 띄우고 출력 파이프라인을 구동한다.
//!
//! `portable-pty` 를 사용해 Windows(ConPTY)/Unix(표준 PTY) 양쪽에서 동작한다.
//!
//! # 출력 파이프라인 계약
//!
//! 세션마다 리더 스레드 하나가 PTY 출력을 chunk 단위로 읽어 다음 순서로 처리한다.
//!
//! 1. `OscScanner::feed` 로 제어 시퀀스를 감지하고(passthrough — 원본 바이트는
//!    그대로 흘러간다) **OSC 이벤트만** `sink.on_osc` 로 전달한다 (lock 밖).
//!    DEC private mode·리셋은 OSC 가 아니므로 세션이 소비한다 — sink 로도 가지
//!    않고 OSC 계정에도 잡히지 않는다 ([`PtySession::reattach`] 의 preamble).
//! 2. 상태 lock **안**에서 OSC 계정 → 모드 추적 갱신 → `offset = bytes_out`
//!    캡처 → `replay.push` → `flow.on_sent(n)` → `bytes_out += n` 까지 끝낸다.
//!    모드 맵과 replay 가 같은 lock 에서 확정되므로 둘은 chunk 단위로 정합하고,
//!    offset·replay·flow 계정도 한 lock 에서 일관되게 확정된다.
//! 3. lock 을 놓은 **뒤** `sink.on_output(offset, chunk)` 를 호출한다 — 콜백이
//!    `ack()` 등을 재진입 호출해도 안전하다. `Dropped` 반환 시 lock 재취득 후
//!    `flow.on_acked(n)` 보상 롤백 (순서 근거는 리더 루프 주석 참조).
//!
//! flow control 이 Pause 상태이면 전달만 멈추는 게 아니라 **PTY read 자체를
//! 중단**(condvar 대기)해 OS 파이프에 backpressure 를 넘긴다.
//!
//! # 스레드 구조와 종료 감지 (리더 + waiter)
//!
//! 세션마다 스레드 둘이 돈다 — **리더**(위 출력 파이프라인 전담)와 **waiter**
//! (수명 전담 — `Child` 를 소유하고 `child.wait()` 로 종료를 관측한다).
//!
//! 종료 감지를 waiter 로 분리한 근거는 Windows ConPTY 다: **ConPTY 는 자식
//! 프로세스가 종료해도 출력 파이프를 EOF 시키지 않는다** — conhost 가
//! `ClosePseudoConsole` 전까지 파이프를 유지한다. 따라서 "read 탈출(EOF/EIO)
//! 후 wait" 하는 Unix 식 단일 스레드 구조로는 Windows 자연 종료 시 리더가
//! read 에 영구 블록돼 종료를 영영 감지하지 못한다. waiter 는 wait 반환 시
//! 다음 순서로 종료를 전파한다: lock 안에서 alive=false·killed=true 확정 →
//! `notify_all`(paused 리더 해제) → writer·master drop(=`ClosePseudoConsole`
//! — 블록된 read 가 에러로 풀려 리더 탈출; Unix 에선 fd 회수만) →
//! `sink.on_exit(code)`.
//!
//! `on_exit` 는 자연 종료·kill 어느 경로든 **waiter 만, 세션당 정확히 1회**
//! 호출한다 — 리더와 [`PtySession::kill`] 은 호출 경로가 아니다.
//!
//! # offset 스트림과 reattach
//!
//! `offset` 은 세션 시작부터의 누적 출력 오프셋(u64)이다. 각 chunk 는 자기 시작
//! offset 을 달고 나가며, 연속 전달이라면 다음 chunk 의 offset 은 직전
//! offset + len 과 같다. 프론트 재접속은 [`PtySession::reattach`] 로 한다 —
//! "채널 먼저 장착, reattach 나중" 불변식과 offset 기반 dedup 규칙은 해당
//! rustdoc 이 호출자 계약으로 명시한다.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure};
use portable_pty::{
    native_pty_system, Child, CommandBuilder, MasterPty, PtyPair, PtySize,
};

#[cfg(not(target_os = "macos"))]
use portable_pty::ChildKiller;

use crate::flow::{FlowAction, FlowControl};
use crate::osc::{OscEvent, OscScanner};
use crate::replay::ReplayBuffer;

/// 리더 스레드의 1회 read 버퍼 크기.
const READ_BUF_BYTES: usize = 16 * 1024;

/// 재-attach 때 다시 세워 줄 DEC private mode 의 최대 가짓수. 실제 TUI 가 쓰는
/// 모드는 열 몇 개 수준이라 정상 사용은 닿지 않는 선이고, 넘어가는 것은 모드
/// 번호를 흘리는 스트림뿐이다 — 맵이 무한히 자라지 않게 하는 메모리 방어선이다.
const MAX_TRACKED_DEC_MODES: usize = 64;

/// **추적하지 않는** DEC private mode. 여기 있는 번호들은 설정값이 아니라
/// **부수효과가 있는 전이(transition)** 라서, 나중에 다시 세우는 것 자체가 틀린
/// 동작이 된다.
///
/// - 대체 화면 전환(47·1047·1049)과 커서 저장/복원(1048·1049): xterm.js 의
///   `setModePrivate` 은 1049 에서 `saveCursor()` 후 `activateAltBuffer()` 로
///   흘러가는데, `BufferSet.activateAltBuffer` 는 **이미 alt 버퍼면 곧바로
///   반환한다**(`src/common/buffer/BufferSet.ts` ~:99-102). preamble 이 replay
///   보다 앞서므로 `ESC[?1049h` 를 먼저 세우면 replay 안의 진짜 `ESC[?1049h` 가
///   no-op 이 되고, **전환 이전의 replay(셸 스크롤백)까지 스크롤백이 없는 alt
///   버퍼에 그려진다**. 반대로 `resetModePrivate` 의 1049 는 `restoreCursor()` 를
///   불러 커서를 저장된 위치(없으면 0,0)로 옮기므로, 뒤늦은 `ESC[?1049l` 은 살아
///   있는 프롬프트의 커서를 엉뚱한 데로 보낸다.
/// - synchronized output(2026): begin(`?2026h`)/end(`?2026l`) 쌍으로만 의미가
///   있는 일시 상태라, begin 을 다시 세우면 짝이 되는 end 가 영영 오지 않아
///   xterm 이 replay 전체를 프레임에 묶어 둔 채 아무것도 그리지 않는다.
const UNTRACKED_DEC_MODES: [u16; 5] = [47, 1047, 1048, 1049, 2026];

/// DECSTR(soft reset)이 기본값으로 되돌리는 DEC private mode. RIS 와 달리 단말
/// 전체를 초기화하지 않으므로, 추적 맵에서도 이 번호들만 지운다.
///
/// 목록은 xterm.js 가 실제로 되돌리는 것과 맞춘 값이다 —
/// `InputHandler.ts::softReset` 이 `isCursorHidden = false`(25)와
/// `decPrivateModes.origin = false`(6)를 직접 놓고, `CoreService::reset` 이
/// `DEFAULT_DEC_PRIVATE_MODES` 로 되돌리는 필드가 `applicationCursorKeys`(1)·
/// `origin`(6)·`wraparound`(7)·`reverseWraparound`(45)·`applicationKeypad`(66)·
/// `sendFocus`(1004)·`bracketedPasteMode`(2004)다. 마우스 트래킹은
/// `CoreMouseService` 에, 대체 화면은 `BufferSet` 에 있어 **둘 다 soft reset 이
/// 건드리지 않는다** — 그래서 DECSTR 뒤에도 그 모드들은 추적을 유지해야 한다.
const SOFT_RESET_DEC_MODES: [u16; 8] = [1, 6, 7, 25, 45, 66, 1004, 2004];

/// PTY 세션의 휘발성 런타임 식별자. `SessionManager` 가 발급하며 프로세스 수명
/// 안에서 재사용하지 않는다. persistence·MCP 대상인 안정 ID(u64 newtype)와는
/// 별개의 공간이다.
pub type SessionId = u32;

/// `SessionSink::on_output` 의 결과 — sink 가 chunk 를 실제로 전달했는지 여부.
/// 리더 스레드의 flow 계정 처리(유지 vs 보상 롤백)를 가른다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// 프론트로 전달됐다 — flow 계정을 유지한다 (이후 ack 으로 회수).
    Delivered,
    /// 전달되지 않았다 (채널 부재·전송 실패 등) — 리더가 flow 계정을 보상
    /// 롤백한다.
    Dropped,
}

/// 세션 이벤트 수신자. Tauri 글루(채널 emit)나 테스트 하네스가 구현한다.
/// 리더 스레드(`on_output`·`on_osc`)와 waiter 스레드(`on_exit`)에서 호출되므로
/// 구현은 블로킹을 최소화해야 한다.
pub trait SessionSink: Send + Sync + 'static {
    /// PTY 출력 chunk. OSC 감지는 passthrough 라 원본 바이트가 그대로 온다.
    /// `offset` = 이 chunk 시작 시점의 누적 스트림 오프셋. `Dropped` 반환 시
    /// 리더는 이 chunk 의 flow 계정을 보상 롤백한다 (detach 모드).
    ///
    /// 주의 — detach 가 무조건 자유 진행을 뜻하지는 않는다: (a) 이미 paused 인
    /// 상태에서 프론트가 사라지면(ack 두절) 리더는 read 자체를 안 하므로 Dropped
    /// 경로가 실행되지 않고 휴면이 지속되며, (b) Dropped 전환 시점의 잔여 pending
    /// 이 low_water 를 웃돌면 롤백 후에도 paused 가 남는다. 두 경우 모두
    /// `reset_flow()`(detach 시점 자동 치유)·`reattach()`(flow reset
    /// 포함) 또는 `kill()` 이 회복 경로다.
    fn on_output(&self, offset: u64, bytes: &[u8]) -> Delivery;
    /// 감지된 OSC 이벤트. 같은 chunk 의 `on_output` 보다 먼저 호출된다.
    fn on_osc(&self, event: &OscEvent);
    /// 프로세스 종료. 자연 종료·kill 어느 쪽이든 세션당 정확히 1회 호출된다.
    /// `code` 는 exit code (signal 종료 등으로 알 수 없으면 None).
    fn on_exit(&self, code: Option<u32>);
    /// `SessionOptions::startup_deadline` 안에 시작 표식이 오지 않았다. 최대 1회다
    /// (마감은 한 번만 지나간다).
    ///
    /// **세션은 살아 있다.** 죽이지 않는 것이 계약이라, 늦게 도착한 표식은
    /// `Osc777Started` 로 정상 전달되고 상위가 경고를 거둘 수 있다. 기본 구현이
    /// no-op 인 이유도 그것이다 — 이 신호를 안 보는 구현에게 이 기능은 존재하지 않는
    /// 것과 같고, 세션 동작은 어느 쪽이든 동일하다.
    fn on_startup_timeout(&self) {}
}

/// 스폰할 프로세스 사양.
#[derive(Debug, Clone)]
pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

/// 세션 튜닝 옵션. `Default` 는 replay 1MB, high 2MB, low 512KB.
#[derive(Debug, Clone, Copy)]
pub struct SessionOptions {
    pub replay_cap: usize,
    pub high_water: usize,
    pub low_water: usize,
    /// 이 시간 안에 시작 표식([`OscEvent::Osc777Started`])이 오지 않으면
    /// `on_startup_timeout` 을 부른다. `None` 이면 감시하지 않는다 — 표식을 낼 래퍼가
    /// 없는 경로(unix 개발 실행은 `$SHELL -l` 을 직접 띄운다)가 그렇다.
    ///
    /// 마감을 넘겨도 **세션을 죽이지 않기 때문에** 오탐의 대가가 경고 한 번뿐이고,
    /// 그래서 값을 넉넉히 증명하지 않아도 안전하다. WSL 콜드 스타트가 수 초에서 수
    /// 분까지 걸린 보고가 있어, 죽이는 설계였다면 이 값은 정당화가 불가능했다.
    pub startup_deadline: Option<Duration>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            replay_cap: 1024 * 1024,
            high_water: 2 * 1024 * 1024,
            low_water: 512 * 1024,
            startup_deadline: None,
        }
    }
}

/// 세션 상태 스냅샷. `last_osc` 는 사람이 읽을 요약 문자열 (예: "777:title").
/// id 는 담지 않는다 — 세션의 id 는 `SessionManager` 레지스트리가 소유한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStats {
    pub bytes_out: u64,
    pub pending: usize,
    pub paused: bool,
    pub osc_count: u64,
    pub last_osc: Option<String>,
    pub alive: bool,
    /// replay buffer 가 지금 들고 있는 바이트 수 — 세션 하나가 붙잡은 메모리의
    /// 대부분이라 진단의 관심사다. [`PtySession::take_record`] 뒤에는 0 이다.
    pub replay_bytes: usize,
}

/// PTY 창 크기를 지금 누가 정하는가. 데스크톱 pane 의 fit 이 기본이고, 폰이
/// 모바일 크기를 주장하는 동안(리스 유효)은 폰이다 — [`PtySession::resize`] 의
/// 억제 규칙과 [`PtySession::release_mobile_size`] 의 복원 대상이 이 값에서 나온다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeOwner {
    Desktop,
    Mobile,
}

impl SizeOwner {
    /// 와이어·응답 헤더(`X-Mast-Size-Owner`)에 싣는 문자열. 양쪽이 같은 값을
    /// 말해야 폰의 버튼 상태가 서버의 실제 소유자와 어긋나지 않는다.
    pub fn as_str(self) -> &'static str {
        match self {
            SizeOwner::Desktop => "desktop",
            SizeOwner::Mobile => "mobile",
        }
    }
}

/// [`PtySession::renew_mobile_lease`] 의 결과 — 폴 하트비트가 무엇을 했는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseRenewal {
    /// 폰이 이 세션의 크기를 소유하고 있지 않다 — 할 일이 없었다.
    NotOwned,
    /// 리스를 연장했다.
    Renewed,
    /// 리스가 이미 지나 있었다 — 데스크톱 크기로 복원했다.
    Lapsed { cols: u16, rows: u16 },
}

/// [`PtySession::screen_since`] 의 반환 — 폴링 소비자가 화면을 세우는 데 필요한
/// 전부다. `reset` 이면 `bytes` 는 처음부터 그릴 재료(모드 preamble + 스냅샷)이고,
/// 아니면 `since` 이후의 raw 델타다. `cols`/`rows` 는 이 세션의 현재 PTY 크기 —
/// 수신자가 같은 크기로 터미널을 만들어야 replay 가 맞게 그려진다. `size_owner` 는
/// 그 크기를 지금 누가 정하는지다 (버튼 상태용).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub end_offset: u64,
    pub reset: bool,
    pub cols: u16,
    pub rows: u16,
    pub size_owner: SizeOwner,
    pub bytes: Vec<u8>,
}

/// 리더 스레드와 세션 핸들이 공유하는 상태.
struct Shared {
    inner: Mutex<Inner>,
    /// paused → resume/kill 전환을 리더 스레드에 알리는 신호.
    cond: Condvar,
}

struct Inner {
    flow: FlowControl,
    replay: ReplayBuffer,
    /// 실행 중인 프로그램이 DECSET/DECRST 로 건드린 private mode 의 **현재 값**.
    /// 재-attach preamble 의 재료다 ([`PtySession::reattach`]). 오름차순 순회가
    /// 필요해 `BTreeMap` 을 쓴다 — preamble 바이트열이 재현 가능해진다.
    dec_modes: BTreeMap<u16, bool>,
    bytes_out: u64,
    osc_count: u64,
    last_osc: Option<String>,
    /// waiter 스레드가 프로세스 종료를 관측(`child.wait()` 반환)하면 false 로
    /// 내린다.
    alive: bool,
    /// `kill()` 또는 waiter(자식 종료 관측)가 올린다 — 리더 스레드는 이를 보면
    /// 즉시 루프를 빠져나간다.
    killed: bool,
    /// 시작 표식을 본 적이 있는지. 리더가 **sink 콜백보다 먼저** 올린다 — 콜백이
    /// 지연되는 사이 워치독이 마감을 지나면 살아 있는 셸을 못 떴다고 보고하게 된다.
    startup_seen: bool,
}

struct PtyInput {
    stream: Box<dyn Write + Send>,
    sequence: u64,
}

/// waiter 스레드와 공유하는 PTY 입력 writer. 종료 후에는 None (fd 회수됨).
type SharedWriter = Arc<Mutex<Option<PtyInput>>>;
/// waiter 스레드와 공유하는 PTY master. drop 이 Windows 에서는
/// `ClosePseudoConsole` 이라 블록된 read 를 풀어주는 종료 전파 수단이기도 하다.
type SharedMaster = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

/// PTY 창 크기의 소유권 상태 — `PtySession` 의 `size` Atomic 과 짝이다.
///
/// 소유권 전환과 PTY 적용은 **`master` guard 아래에서** 일어난다 — 판정과 적용이
/// 갈라지면 동시에 온 데스크톱 resize 와 모바일 주장이 서로 다른 순서로 PTY 에
/// 들어가 "소유자는 폰인데 PTY 는 데스크톱 크기"인 상태가 굳을 수 있다. 그래서
/// 이 상태를 만지는 모든 메서드가 `master` 를 먼저 잡는다 (lock 순서:
/// `master` → `size_state`, 역방향 없음 — `size_state` 는 다른 lock 을 잡지 않는다).
struct SizeState {
    /// 데스크톱 pane 이 **마지막으로 보고한** 크기. 폰이 소유하는 동안에도 계속
    /// 갱신된다 — "컴퓨터" 복원이 옛 크기가 아니라 지금 pane 크기로 돌아가게 하는
    /// 값이다 ([`PtySession::resize`]).
    desktop: (u16, u16),
    /// 모바일 소유 만료 시각. `Some` 이면 폰이 소유 중이고, 지난 시각이면 만료다.
    mobile_until: Option<Instant>,
}

impl SizeState {
    /// 지금 폰이 소유 중인가. 만료된 리스는 소유로 치지 않는다 — 만료 정리는
    /// 만료된 상태를 실제로 쓰는 메서드의 몫이다.
    fn mobile_owned(&self, now: Instant) -> bool {
        self.mobile_until.is_some_and(|until| now < until)
    }
}

/// PTY 세션 핸들. 스레드 간 공유 가능(`&self` API + 내부 Mutex).
pub struct PtySession {
    #[cfg(target_os = "macos")]
    process_scope: Arc<crate::platform::macos::ProcessScope>,
    shared: Arc<Shared>,
    /// PTY 입력 writer. waiter 와 공유 — kill·종료 후에는 None (fd 회수).
    writer: SharedWriter,
    /// PTY master. resize 에 사용하며 kill·종료 시 drop 해 fd 를 회수한다.
    /// waiter 와 공유 — Windows 자연 종료 시 waiter 가 이 drop 으로 리더의
    /// 블록된 read 를 풀어준다 (모듈 rustdoc "스레드 구조와 종료 감지").
    master: SharedMaster,
    /// waiter 스레드가 `Child` 본체(wait 용)를 가져가므로 kill 신호는 분리된 killer 로 보낸다.
    #[cfg(not(target_os = "macos"))]
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    /// 현재 PTY 창 크기 (`cols << 16 | rows`). [`screen_since`](Self::screen_since)
    /// 의 소비자는 데스크톱과 같은 크기의 터미널을 만들어야 하는데 PTY master 에는
    /// 크기를 되묻는 경로가 없어 세션이 기억한다. `inner` 와 겹치지 않는 별도
    /// Atomic 인 것은 이 파일에 없던 lock 순서 규약(`inner` ↔ `master`)을 새로
    /// 만들지 않기 위해서다.
    size: AtomicU32,
    /// 크기 소유권 (데스크톱 vs 모바일). `size` 와 달리 판정과 전환이 원자적이어야
    /// 해서 Mutex 다 — lock 순서는 [`SizeState`] rustdoc 참조.
    size_state: Mutex<SizeState>,
    /// 테스트 전용 resize 실패 주입. 라이브 PTY 의 `master.resize` 실패(ioctl 오류)는
    /// 재현할 방법이 없어 이 한 지점만 열어 둔다 — [`Self::apply_master_resize`].
    #[cfg(test)]
    fail_resizes: std::sync::atomic::AtomicBool,
}

impl PtySession {
    /// 프로세스를 PTY 로 스폰하고 리더(출력)·waiter(수명) 스레드를 시작한다.
    pub fn spawn(
        spec: SpawnSpec,
        sink: Box<dyn SessionSink>,
        opts: SessionOptions,
    ) -> anyhow::Result<Self> {
        ensure!(
            opts.low_water <= opts.high_water,
            "low_water ({}) must be <= high_water ({})",
            opts.low_water,
            opts.high_water
        );

        let PtyPair { master, slave } = native_pty_system().openpty(PtySize {
            rows: spec.rows,
            cols: spec.cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.cwd(cwd);
        }
        let child = slave.spawn_command(cmd)?;
        // slave fd 는 자식 프로세스가 물려받았으므로 우리 쪽 핸들은 바로 닫는다.
        // (이걸 잡고 있으면 자식 종료 후에도 master read 가 EOF 를 받지 못한다.)
        drop(slave);

        #[cfg(target_os = "macos")]
        let process_scope = Arc::new(crate::platform::macos::ProcessScope::new(
            child.process_id().ok_or_else(|| anyhow!("PTY child has no process ID"))?,
        ));
        #[cfg(target_os = "macos")]
        let mut spawn_guard = crate::platform::macos::SpawnGuard::new(Arc::clone(&process_scope));
        #[cfg(not(target_os = "macos"))]
        let killer = child.clone_killer();
        let reader = master.try_clone_reader()?;
        let writer = master.take_writer()?;

        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                flow: FlowControl::new(opts.high_water, opts.low_water),
                replay: ReplayBuffer::new(opts.replay_cap),
                dec_modes: BTreeMap::new(),
                bytes_out: 0,
                osc_count: 0,
                last_osc: None,
                alive: true,
                killed: false,
                startup_seen: false,
            }),
            cond: Condvar::new(),
        });

        // sink 는 리더(on_output·on_osc)·waiter(on_exit) 양쪽에서 쓰므로 Arc 로
        // 공유한다 (공개 API 는 Box 를 받고 내부에서만 변환 — 메서드가 전부
        // &self 라 가능).
        let sink: Arc<dyn SessionSink> = Arc::from(sink);
        let writer: SharedWriter = Arc::new(Mutex::new(Some(PtyInput { stream: writer, sequence: 0 })));
        let master: SharedMaster = Arc::new(Mutex::new(Some(master)));

        // JoinHandle 은 보관하지 않는다(detach). 리더는 EOF/에러/killed 로, waiter
        // 는 child.wait() 반환으로 반드시 종료되고, 종료하면서 자신이 가진
        // reader fd·child 핸들을 놓는다.
        std::thread::Builder::new()
            .name("mast-pty-reader".into())
            .spawn({
                let sink = Arc::clone(&sink);
                let shared = Arc::clone(&shared);
                move || reader_loop(reader, sink, shared)
            })?;
        std::thread::Builder::new()
            .name("mast-pty-waiter".into())
            .spawn({
                let sink = Arc::clone(&sink);
                let shared = Arc::clone(&shared);
                let writer = Arc::clone(&writer);
                let master = Arc::clone(&master);
                #[cfg(target_os = "macos")]
                let scope = Arc::clone(&process_scope);
                move || {
                    #[cfg(target_os = "macos")]
                    scope.before_reap();
                    waiter_loop(child, sink, shared, writer, master)
                }
            })?;
        #[cfg(target_os = "macos")]
        spawn_guard.disarm();
        // 워치독은 마감을 요구한 경우에만, 그리고 마감까지만 산다 — 표식이 오거나
        // 세션이 죽으면 리더·waiter 의 notify 로 즉시 회수된다. 상시 스레드 수는
        // 세션당 둘 그대로다.
        if let Some(deadline) = opts.startup_deadline {
            let started = std::thread::Builder::new()
                .name("mast-pty-startup".into())
                .spawn({
                    let sink = Arc::clone(&sink);
                    let shared = Arc::clone(&shared);
                    move || startup_watchdog(deadline, sink, shared)
                });
            // 실패를 `?` 로 올리지 않는다. 이 시점에는 자식과 reader·waiter 가 이미 떠
            // 있는데 `PtySession` 값은 아직 없어서, 여기서 반환하면 Drop 도 레지스트리
            // 등록도 없이 아무도 죽일 수 없는 프로세스가 남는다 — 이 기능이 없애려는
            // 좀비와 같은 종류다. 워치독은 감시일 뿐 세션의 전제가 아니므로, 없으면
            // 감시만 빠진 종전 동작이 된다.
            if let Err(err) = started {
                eprintln!(
                    "[mast] startup watchdog not started ({err}); this session runs unwatched"
                );
            }
        }

        Ok(Self {
            #[cfg(target_os = "macos")]
            process_scope,
            shared,
            writer,
            master,
            #[cfg(not(target_os = "macos"))]
            killer: Mutex::new(killer),
            size: AtomicU32::new(pack_size(spec.cols, spec.rows)),
            // 스폰 크기가 첫 데스크톱 크기다 — 데스크톱 pane 이 attach 하며 곧 실제
            // pane 크기로 덮어쓰지만, 그 전에 폰이 소유를 주장해도 복원할 값이 있다.
            size_state: Mutex::new(SizeState {
                desktop: (spec.cols, spec.rows),
                mobile_until: None,
            }),
            #[cfg(test)]
            fail_resizes: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// PTY 창 크기 적용 — 크기 소유권을 만지는 모든 경로가 이 한 지점을 지난다.
    ///
    /// 소유권 전이는 **이 호출이 성공한 뒤에만** 일어나야 한다: 적용이 실패했는데
    /// 소유권만 넘어가면 데스크톱 resize 가 전부 억제된 채 PTY 는 옛 크기로 굳는다.
    /// `#[cfg(test)]` 의 실패 주입도 이 지점 하나로 모은다 — 위 필드 rustdoc.
    fn apply_master_resize(
        &self,
        master: &(dyn MasterPty + Send),
        cols: u16,
        rows: u16,
    ) -> anyhow::Result<()> {
        #[cfg(test)]
        if self.fail_resizes.load(Ordering::SeqCst) {
            anyhow::bail!("injected resize failure");
        }
        master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }

    /// 테스트 전용 — resize 적용 실패를 주입한다 (단위 테스트가 소유권 전이의
    /// 실패 분기를 실제 코드 경로로 지나가게 하는 유일한 수단).
    #[cfg(all(test, unix))]
    fn inject_resize_failure(&self, fail: bool) {
        self.fail_resizes.store(fail, Ordering::SeqCst);
    }

    /// PTY 입력(stdin)으로 bytes 를 쓴다. kill 이후에는 에러.
    pub fn write(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.write_after(bytes, None).map(|_| ())
    }

    /// 본문과 Enter 사이에 다른 입력이 끼면 그 입력까지 제출하지 않는다.
    /// 부분 쓰기 뒤 실패도 입력이 바뀐 경우라서 쓰기 전에 순번을 올린다.
    pub(crate) fn write_after(&self, bytes: &[u8], after: Option<u64>) -> anyhow::Result<u64> {
        let mut guard = self.writer.lock().unwrap();
        let writer = guard
            .as_mut()
            .ok_or_else(|| anyhow!("session already killed"))?;
        if after.is_some_and(|seq| seq != writer.sequence) {
            anyhow::bail!("intervening terminal input");
        }
        writer.sequence = writer.sequence.wrapping_add(1);
        writer.stream.write_all(bytes)?;
        writer.stream.flush()?;
        Ok(writer.sequence)
    }

    /// PTY 창 크기를 변경한다 (자식에게 SIGWINCH 전달). kill 이후에는 에러.
    ///
    /// **데스크톱 pane 의 요청**이다 (fit·attach nudge 등). 폰이 모바일 크기를
    /// 소유하는 동안에는 PTY 에 적용하지 않고 **데스크톱 크기만 기록**한다 — 폰을
    /// 보는 사이 창을 옮기거나 workspace 를 오가도 TUI 가 폰 너비로 남아야 하기
    /// 때문이다. 기록은 억제 중에도 계속되므로, 리스가 끝난 뒤의 첫 적용
    /// (`resize` 자신 또는 [`release_mobile_size`](Self::release_mobile_size))은
    /// **저장된 옛 크기가 아니라 그 시점의 pane 크기**로 돌아간다.
    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        let guard = self.master.lock().unwrap();
        let master = guard
            .as_ref()
            .ok_or_else(|| anyhow!("session already killed"))?;
        let now = Instant::now();
        let mut state = self.size_state.lock().unwrap();
        state.desktop = (cols, rows);
        if state.mobile_owned(now) {
            return Ok(());
        }
        // 만료된 리스는 적용 경로에서 정리한다 — 남겨 두면 다음 판정도 같은
        // 결론이지만, 여기서 지워야 `screen_since` 가 소유자를 곧바로 Desktop 으로
        // 보고한다 (PTY 도 이 적용으로 실제로 돌아온다). **적용 성공 뒤에 지운다**:
        // 적용이 실패하면 기록이 남아야 다음 해제·하트비트가 복원을 재시도한다.
        self.apply_master_resize(&**master, cols, rows)?;
        state.mobile_until = None;
        drop(state);
        // guard 를 놓기 전에 기록한다 — 잠금 밖에서 순차로 쓰면 동시에 온 두 resize 가
        // PTY 와 이 기록에 서로 다른 순서로 들어가, 실제 크기와 다른 값이 굳는 창이 있다.
        self.size.store(pack_size(cols, rows), Ordering::Relaxed);
        Ok(())
    }

    /// 폰이 이 세션의 PTY 크기를 주장한다 (모바일 모드). 즉시 적용하고 리스를 세운다
    /// ([`renew_mobile_lease`](Self::renew_mobile_lease) 가 연장·만료를 맡는다).
    ///
    /// 버튼 재탭으로 같은 주장이 다시 오면 크기·리스만 갱신한다. 리스가 지나 있었다면
    /// 데스크톱 크기 기록은 그대로 두고 다시 폰 크기로 덮는다 — 어느 쪽이든 이 호출
    /// 뒤의 PTY 크기는 인자다. **적용이 실패하면 소유권을 넘기지 않는다**: 실패한
    /// 주장이 리스만 세우면 데스크톱 resize 가 억제된 채 PTY 는 옛 크기로 남는다.
    /// kill 이후에는 에러.
    pub fn resize_mobile(&self, cols: u16, rows: u16, lease: Duration) -> anyhow::Result<()> {
        let guard = self.master.lock().unwrap();
        let master = guard
            .as_ref()
            .ok_or_else(|| anyhow!("session already killed"))?;
        // 리스 갱신도 `size_state` 안이다 — 적용과 소유권이 갈라지면 동시에 온
        // 데스크톱 resize 와 순서가 뒤집혀 "소유자는 폰인데 PTY 는 데스크톱"이 굳는다.
        let mut state = self.size_state.lock().unwrap();
        self.apply_master_resize(&**master, cols, rows)?;
        state.mobile_until = Some(Instant::now() + lease);
        drop(state);
        self.size.store(pack_size(cols, rows), Ordering::Relaxed);
        Ok(())
    }

    /// 폰의 "컴퓨터" 복원 — **지금 기록된 데스크톱 pane 크기**로 되돌리고 소유권을
    /// 데스크톱에 넘긴다. 기록은 폰이 소유하는 동안에도 데스크톱의 resize 요청마다
    /// 갱신됐으므로( [`resize`](Self::resize) ) 옛 크기가 아니라 현재 pane 크기다.
    ///
    /// 멱등이고 **죽은 세션에도 관대하다**: 소유하지 않았거나 적용할 master 가 이미
    /// 없으면(종료·kill) 할 일이 없다는 뜻이라 `Ok` 다 — 탭을 떠나며 보내는 해제
    /// 요청이 실패로 보고될 이유가 없다. 반대로 주장([`resize_mobile`](Self::resize_mobile))은
    /// 적용할 대상이 없으면 에러다 (적용을 요구한 요청이 적용되지 않았다).
    ///
    /// **적용이 실패하면 소유권을 데스크톱으로 넘기지 않는다** — 넘기면 소유자만
    /// 데스크톱이고 PTY 는 폰 크기인 채라, 다음 해제가 재시도할 근거가 사라진다.
    pub fn release_mobile_size(&self) -> anyhow::Result<()> {
        let guard = self.master.lock().unwrap();
        let mut state = self.size_state.lock().unwrap();
        if state.mobile_until.is_none() {
            return Ok(());
        }
        let (cols, rows) = state.desktop;
        let Some(master) = guard.as_ref() else {
            // 적용할 master 가 없다(종료·kill) — 복원할 PTY 자체가 없으므로 소유권만
            // 정리한다. 죽은 세션의 해제가 실패로 보고될 이유는 없다.
            state.mobile_until = None;
            return Ok(());
        };
        self.apply_master_resize(&**master, cols, rows)?;
        state.mobile_until = None;
        drop(state);
        self.size.store(pack_size(cols, rows), Ordering::Relaxed);
        Ok(())
    }

    /// 폰의 폴 하트비트 — 리스가 살아 있으면 연장하고, 이미 지났으면 **그 자리에서
    /// 데스크톱 복원**을 수행한다. 만료 판정과 복원이 한 lock(master → size_state)
    /// 안에 있는 것은, 폰이 끊긴 뒤 처음 돌아온 폴이 데스크톱 크기를 곧바로 보게
    /// 하기 위해서다 (screen_since 는 이 호출 뒤에 읽는다).
    ///
    /// 세션이 이미 죽었으면(master 없음) 적용할 대상이 없으므로 상태만 정리하고
    /// [`LeaseRenewal::NotOwned`] 를 돌려준다 — 이 경로는 best-effort 라 에러가 아니다.
    /// 복원 적용이 실패하면 만료된 리스 기록을 지우지 않는다: 소유자 보고는 만료
    /// 시각 기준이라 그 순간에도 Desktop 이고, 기록이 남아야 다음 폴이 다시 시도한다.
    pub fn renew_mobile_lease(&self, lease: Duration) -> LeaseRenewal {
        let guard = self.master.lock().unwrap();
        let mut state = self.size_state.lock().unwrap();
        let now = Instant::now();
        if state.mobile_owned(now) {
            state.mobile_until = Some(now + lease);
            return LeaseRenewal::Renewed;
        }
        // 소유 이력이 없으면 할 일이 없다. 만료된 리스(Some, now 지남)는 여기서
        // 지우지 않고 복원 적용이 성공해야 지운다.
        if state.mobile_until.is_none() {
            return LeaseRenewal::NotOwned;
        }
        let (cols, rows) = state.desktop;
        let Some(master) = guard.as_ref() else {
            state.mobile_until = None;
            return LeaseRenewal::NotOwned;
        };
        if self.apply_master_resize(&**master, cols, rows).is_err() {
            // 적용 실패는 폰의 폴을 실패로 만들지 않는다 — 만료된 기록을 남겨
            // 다음 폴(또는 다음 데스크톱 resize)이 같은 복원을 다시 시도한다.
            return LeaseRenewal::NotOwned;
        }
        state.mobile_until = None;
        drop(state);
        self.size.store(pack_size(cols, rows), Ordering::Relaxed);
        LeaseRenewal::Lapsed { cols, rows }
    }

    /// 지금 크기를 정하는 소유자 — 만료된 리스는 `None` 으로 정리하지 않고
    /// 데스크톱으로 보고만 한다 (정리는 실제로 크기를 되돌리는 경로의 몫).
    pub fn size_owner(&self) -> SizeOwner {
        let state = self.size_state.lock().unwrap();
        if state.mobile_owned(Instant::now()) {
            SizeOwner::Mobile
        } else {
            SizeOwner::Desktop
        }
    }

    /// 현재 PTY 크기 `(cols, rows)` — 화면 바이트를 만들지 않는 값싼 조회다
    /// ([`screen_since`](Self::screen_since) 는 스냅샷까지 만든다).
    pub fn size(&self) -> (u16, u16) {
        unpack_size(self.size.load(Ordering::Relaxed))
    }

    /// 필요할 때 조회하는 CLI 메타데이터이며 영속 식별자가 아니다. 닫힌 PTY 에는 없다.
    #[cfg(target_os = "macos")]
    pub fn tty_name(&self) -> Option<String> {
        self.master.lock().unwrap().as_ref()?.tty_name()?
            .to_str().map(str::to_owned)
    }


    /// 프론트엔드가 n bytes 소비를 완료했다. Resume 전환 시 리더를 깨운다.
    pub fn ack(&self, n: usize) {
        let mut inner = self.shared.inner.lock().unwrap();
        if inner.flow.on_acked(n) == FlowAction::Resume {
            self.shared.cond.notify_all();
        }
    }

    /// flow 계정 리셋(pending = 0, paused = false) + paused 로 대기 중인 리더
    /// wake — **detach 자동 치유 경로**.
    ///
    /// detach(채널 분리)만으로는 자유 진행이 보장되지 않는다: **이미 paused 인
    /// 상태에서 채널이 죽으면**(F5 리로드 등 — dispose 를 타지 않는 소멸) 리더는
    /// condvar 대기 중이라 read 자체를 하지 않고, 따라서 `Dropped` 보상 롤백
    /// 경로가 실행되지 않아 세션이 paused 에 고착된다 (`SessionSink::on_output`
    /// rustdoc 의 (a)·(b) 케이스). detach 시점에 이 함수를 호출하면 detach 된
    /// 세션은 어떤 경로로든 paused 에 남지 않는다.
    ///
    /// 리셋 후 구채널의 잔여 ack 이 늦게 도착해도 saturating 으로 무해하다
    /// (`FlowControl::reset` rustdoc). [`reattach`](Self::reattach) 는 이 리셋에
    /// replay 스냅샷 확정까지 **한 lock 안에서** 묶은 상위 경로다 — 스냅샷 일관성
    /// 계약 때문에 이 함수를 재사용하지 못하고 lock 구간을 따로 가진다.
    pub fn reset_flow(&self) {
        self.shared.inner.lock().unwrap().flow.reset();
        // lock 을 놓은 뒤 notify — paused 로 대기하던 리더가 즉시 재개된다.
        self.shared.cond.notify_all();
    }

    /// 프론트 재접속 — 한 lock 안에서 flow 계정 리셋 + replay 스냅샷 + 스냅샷 끝
    /// 오프셋(= 현재 `bytes_out`)을 일관되게 확정해 반환하고, lock 해제 후
    /// paused 로 대기 중이던 리더를 깨운다. (flow 리셋만 필요한 detach 치유는
    /// [`reset_flow`](Self::reset_flow) — 스냅샷 없는 하위 경로.)
    ///
    /// 반환 `(end_offset, bytes)`: `bytes` 는 **모드 preamble + replay 스냅샷**이다.
    /// preamble 은 **추적 중인** DEC private mode 를 새 터미널에 다시 세우는
    /// `ESC [ ? <mode> h|l` 들이고(모드 번호 오름차순), 그 뒤에 replay buffer 의
    /// 최근 출력이 이어진다. 관측한 모드가 전부 추적되는 것은 아니다 —
    /// 대체 화면 전환처럼 "다시 세우는 것 자체가 틀린" 모드는 제외된다
    /// (`UNTRACKED_DEC_MODES`).
    ///
    /// preamble 이 필요한 이유는 프론트가 재-attach 때 **새 xterm 인스턴스**를
    /// 만들고 상태를 오직 이 바이트열에서만 되살리기 때문이다. 모드를 켠 시퀀스가
    /// replay 창 밖으로 밀려난 장수 TUI 는 그 방법으로는 모드를 되찾지 못한다
    /// ([`OscEvent::DecPrivateMode`] rustdoc 의 실기 사례).
    ///
    /// **길이로 오프셋을 역산하지 말 것.** preamble 은 스트림에 없던 바이트라
    /// `bytes` 의 길이는 더 이상 스냅샷 구간의 폭이 아니다 — 스냅샷 구간의 끝은
    /// `end_offset` 하나로만 말해지고, dedup 규칙(`offset < end_offset`)도 길이를
    /// 쓰지 않는다.
    ///
    /// # 호출자 계약
    ///
    /// - **채널 먼저 장착, reattach 나중.** 새 출력 수신 경로(sink 채널)를 먼저
    ///   연결한 뒤 이 함수를 호출해야 한다. 순서를 어기면 reattach 와 채널 장착
    ///   사이의 출력이 스냅샷에도 채널에도 담기지 않는 유실 창이 생긴다.
    /// - **dedup 규칙.** 채널을 먼저 장착했으므로 스냅샷 구간과 겹치는 chunk 가
    ///   채널로 도착할 수 있다. 호출자는 `offset < end_offset` 인 chunk 를
    ///   폐기하되, **폐기분 포함 받은 전량을 ack** 한다 — "받은 만큼 ack" 단일
    ///   규칙이라야 어떤 인터리빙에서도 flow 계정이 맞고, 계정이 리셋된 에폭에
    ///   대한 초과 ack 은 saturating 으로 무해하다 (`FlowControl::reset` 참조).
    pub fn reattach(&self) -> (u64, Vec<u8>) {
        let (end_offset, bytes) = {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.flow.reset();
            let mut bytes = dec_mode_preamble(&inner.dec_modes);
            let mut snapshot = inner.replay.snapshot();
            bytes.append(&mut snapshot);
            (inner.bytes_out, bytes)
        };
        // lock 을 놓은 뒤 notify — paused 로 대기하던 리더가 즉시 재개된다.
        self.shared.cond.notify_all();
        (end_offset, bytes)
    }

    /// 종료된 세션의 **마지막 화면 재료를 떠내고 replay 를 비운다** — 끝난 탭을
    /// 세션이 아니라 디스크 기록으로 남기는 경로다 (ADR-0018 D1). 내용은
    /// [`reattach`](Self::reattach) 와 같은 재료(모드 preamble + replay 스냅샷)이고,
    /// 호출자는 이 바이트를 파일에 쓴 뒤 세션을 레지스트리에서 놓는다.
    ///
    /// 살아 있는 세션에는 **None** 이다 — replay 를 비우면 그 세션에 재접속하는
    /// 프론트가 화면을 잃는다. 판정은 `killed` 가 아니라 `alive` 로 한다:
    /// [`kill`](Self::kill) 은 자식이 아직 살아 있는 동안에도 `killed` 를 올리지만
    /// `alive` 는 waiter 가 `child.wait()` 반환을 관측해야 내려간다.
    ///
    /// **화면이 없으면 빈 바이트**다. 모드 맵은 `clear` 대상이 아니라 두 번째
    /// 호출이나 이미 빈 replay 위에서도 preamble 은 만들어지지만, 그것만 담은
    /// 기록은 아무것도 그리지 않는 터미널 설정일 뿐이다 — 호출자는 빈 바이트를
    /// "남길 화면이 없다"로 읽고 기록 파일을 지운다(ADR-0018 수명 규칙). 그래서
    /// 스냅샷이 비면 preamble 도 버린다.
    ///
    /// # 리더 tail 경합
    ///
    /// waiter 가 `alive` 를 내린 뒤 `on_exit` 를 부르는 동안 리더 스레드는 아직
    /// 마지막 chunk 를 `replay.push` 하는 중일 수 있다. 그 chunk 는 기록에 담기지
    /// 않아 기록이 attach 화면보다 tail 하나만큼 짧을 수 있다 —
    /// [`waiter_loop`] 가 이미 받아들인 tail 유실(killed 지시와 잔여 read 사이의
    /// 경합)과는 별개의 창이다.
    ///
    /// flow 를 리셋하지도, 리더를 깨우지도 않는다 — 죽은 세션에는 깨울 리더도
    /// 되돌릴 backpressure 도 없다.
    pub fn take_record(&self) -> Option<Vec<u8>> {
        let mut inner = self.shared.inner.lock().unwrap();
        if inner.alive {
            return None;
        }
        let mut snapshot = inner.replay.snapshot();
        // clear 는 판정보다 먼저다 — evict 된 선두를 트림한 스냅샷이 비어도 버퍼에는
        // chunk 가 남아 있을 수 있고, 그 메모리는 어느 갈래로 나가든 반납 대상이다.
        inner.replay.clear();
        if snapshot.is_empty() {
            return Some(Vec::new());
        }
        let mut bytes = dec_mode_preamble(&inner.dec_modes);
        bytes.append(&mut snapshot);
        Some(bytes)
    }

    /// replay buffer 에 보관 중인 최근 출력 스냅샷 — **버퍼 원본 그대로**다.
    /// 모드 preamble 이 붙지 않으므로 새 터미널을 여기서 되살리면 안 된다
    /// (그 경로는 [`reattach`](Self::reattach)). 진단용 관측 창이다.
    pub fn replay(&self) -> Vec<u8> {
        self.shared.inner.lock().unwrap().replay.snapshot()
    }

    /// 원격(폴링) 소비자용 **read-only 관측** — `since` 이후에 나온 출력만 돌려준다.
    /// [`reattach`](Self::reattach) 와 달리 flow 를 리셋하지 않고 sink·dec_modes 도
    /// 건드리지 않으며 리더를 깨우지도 않는다. 폴링 소비자는 데스크톱 소비자와 **같은
    /// 세션을 동시에** 보므로, 여기서 flow 를 리셋하면 폰의 폴 한 번이 데스크톱의
    /// backpressure 계정을 지운다.
    ///
    /// `reset` 이 true 면 `bytes` 는 [`reattach`](Self::reattach) 와 같은 재료
    /// (모드 preamble + replay 스냅샷)이고 수신자는 터미널을 새로 만들어 처음부터
    /// 그린다. false 면 `bytes` 는 `since` 부터 `end_offset` 까지의 raw 델타이므로
    /// `end_offset == since + bytes.len()` 이 성립한다.
    ///
    /// reset 이 되는 갈래는 셋이다 — `since` 없음(첫 요청), 보관 창보다 오래된 `since`
    /// (그 구간은 이미 evict 됐다), 그리고 **`since > bytes_out`**. 마지막은 탭
    /// respawn(ADR-0010)처럼 수신자가 **다른 세션의 오프셋**을 들고 온 경우다: 새
    /// 세션의 `bytes_out` 은 0 부터 다시 시작하므로 옛 오프셋이 미래처럼 보인다.
    ///
    /// `size_owner` 는 폰의 버튼 상태용이다. 만료된 리스는 **소유자만** 데스크톱으로
    /// 보고하고 PTY 크기는 아직 폰 것일 수 있다 — 실제 복원은 폴 핸들러가
    /// [`renew_mobile_lease`](Self::renew_mobile_lease) 로 먼저 수행한다.
    pub fn screen_since(&self, since: Option<u64>) -> Screen {
        // 크기와 소유자는 `inner` 밖의 값이다. 다른 데이터를 발행하지 않는 값들이라
        // 여기서 `master` 를 잡지 않는다 — 그러면 lock 순서 규약이 생긴다.
        let (cols, rows) = self.size();
        let size_owner = self.size_owner();
        let inner = self.shared.inner.lock().unwrap();
        let end_offset = inner.bytes_out;
        // 보관 창의 시작 오프셋. replay 는 evict 로 앞이 잘리므로 스트림 좌표계로
        // 환산해야 `since` 가 창 안인지 판정할 수 있다.
        let retained_start = end_offset.saturating_sub(inner.replay.len() as u64);
        let (reset, bytes) = match since {
            Some(since) if since == end_offset => (false, Vec::new()),
            Some(since) if since >= retained_start && since < end_offset => (
                false,
                inner.replay.bytes_from((since - retained_start) as usize),
            ),
            _ => {
                let mut bytes = dec_mode_preamble(&inner.dec_modes);
                let mut snapshot = inner.replay.snapshot();
                bytes.append(&mut snapshot);
                (true, bytes)
            }
        };
        Screen {
            end_offset,
            reset,
            cols,
            rows,
            size_owner,
            bytes,
        }
    }

    /// 현재 상태 스냅샷.
    pub fn stats(&self) -> SessionStats {
        let inner = self.shared.inner.lock().unwrap();
        SessionStats {
            bytes_out: inner.bytes_out,
            pending: inner.flow.pending(),
            paused: inner.flow.is_paused(),
            osc_count: inner.osc_count,
            last_osc: inner.last_osc.clone(),
            alive: inner.alive,
            replay_bytes: inner.replay.len(),
        }
    }

    /// 세션을 종료한다: 자식 프로세스 kill + 리더 스레드 정리 + PTY fd 회수.
    /// 멱등 — 두 번째 호출부터는 아무것도 하지 않는다 (waiter 가 자연 종료를
    /// 먼저 관측해 killed 를 올린 뒤의 호출도 no-op).
    ///
    /// `on_exit` 는 여기서 호출하지 않는다 — kill 로 죽인 자식도 waiter 의
    /// `child.wait()` 를 반환시키므로, 자연 종료·kill 어느 경로든 **waiter 가
    /// 단독으로 정확히 1회** 호출한다 ([`waiter_loop`] 참조).
    ///
    /// macOS 에서는 leader 에 SIGHUP 만 동기로 보내고 곧바로 반환한다. HUP 을 무시한
    /// leader 는 분리 스레드가 grace 뒤 SIGKILL 한다 — 호출자가 Dispatcher lock 아래에
    /// 있어도 grace 를 기다리지 않는다.
    pub fn kill(&self) {
        let first = self.hang_up();
        #[cfg(target_os = "macos")]
        if first {
            crate::platform::macos::escalate_in_background(Arc::clone(&self.process_scope));
        }
        // macOS 밖에서는 에스컬레이션이 없으므로 결과를 쓰지 않는다.
        #[cfg(not(target_os = "macos"))]
        let _ = first;
    }

    /// [`kill`](Self::kill) 의 동기 부분 — killed 확정, 리더 깨우기, 종료 신호, PTY fd 회수.
    /// 이번 호출이 처음이었으면 true (이미 kill 됐거나 자연 종료됐으면 아무것도 하지 않고 false).
    fn hang_up(&self) -> bool {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            if inner.killed {
                return false;
            }
            inner.killed = true;
        }
        // paused 로 condvar 대기 중인 리더 스레드를 깨워 종료 경로로 보낸다.
        self.shared.cond.notify_all();

        // 자식이 방금 자연 종료했다면(waiter 가 아직 관측 전) 신호 전송이 실패
        // (ESRCH 등)할 수 있다. "프로세스가 죽어 있어야 한다"는 의도는 이미
        // 충족된 상태이므로 이 에러는 무시한다 (멱등 kill — 에러 은폐가 아님).
        #[cfg(target_os = "macos")]
        self.process_scope.hang_up();
        #[cfg(not(target_os = "macos"))]
        let _ = self.killer.lock().unwrap().kill();

        // writer/master 를 즉시 drop 해 우리가 쥔 PTY fd 를 회수한다. waiter 도
        // wait 반환 후 같은 drop 을 수행하지만 Option take 라 이중 drop 은 없다
        // — 여기서는 회수 시점을 앞당길 뿐이다. 리더 스레드의 복제 reader 는
        // 스레드 종료 시 함께 drop 된다.
        *self.writer.lock().unwrap() = None;
        *self.master.lock().unwrap() = None;
        true
    }
}

impl Drop for PtySession {
    /// 핸들이 사라질 때 자원(자식 프로세스·PTY fd)을 남기지 않는다.
    fn drop(&mut self) {
        self.kill();
    }
}

/// 리더 스레드 본체 — 출력 파이프라인 전담. 종료 시(EOF·read 에러·killed) 그냥
/// 리턴한다 — exit 관측·`on_exit`·alive 갱신·자식 회수(reap)는 전부 waiter 몫이다
/// ([`waiter_loop`]).
fn reader_loop(mut reader: Box<dyn Read + Send>, sink: Arc<dyn SessionSink>, shared: Arc<Shared>) {
    let mut scanner = OscScanner::new();
    let mut buf = [0u8; READ_BUF_BYTES];
    loop {
        // Pause 상태면 read 를 하지 않고 여기서 대기한다 — OS 파이프가 차면서
        // 자식 프로세스까지 backpressure 가 전파된다. kill·reattach 시에도 깨어난다.
        {
            let mut inner = shared.inner.lock().unwrap();
            while inner.flow.is_paused() && !inner.killed {
                inner = shared.cond.wait(inner).unwrap();
            }
            if inner.killed {
                break;
            }
        }

        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // 자식 종료 시 Unix 에서는 EOF 대신 EIO 가 오는 경우가 많다 —
            // 어느 쪽이든 "출력 끝"이므로 종료 처리로 넘어간다.
            Err(_) => break,
        };
        let chunk = &buf[..n];

        // 계약 순서: feed → on_osc(lock 밖) → [lock 안: osc 계정 → 모드 추적 →
        // offset 캡처 → replay.push → flow.on_sent → bytes_out += n] →
        // on_output(lock 밖).
        let events = scanner.feed(chunk);
        // 모드·리셋은 세션이 **소비**한다 — OSC 가 아니라서 sink 로도, osc 계정
        // 으로도 가지 않는다 (모듈 rustdoc 1단계).
        let (mode_events, osc_events): (Vec<OscEvent>, Vec<OscEvent>) =
            events.into_iter().partition(|event| {
                matches!(
                    event,
                    OscEvent::DecPrivateMode { .. } | OscEvent::TerminalReset { .. }
                )
            });
        // 표식 반영이 sink 콜백보다 앞서는 이유는 `Inner::startup_seen` 주석에 있다.
        if osc_events.contains(&OscEvent::Osc777Started) {
            let mut inner = shared.inner.lock().unwrap();
            if !inner.startup_seen {
                inner.startup_seen = true;
                drop(inner);
                shared.cond.notify_all();
            }
        }
        for event in &osc_events {
            sink.on_osc(event);
        }
        let offset = {
            let mut inner = shared.inner.lock().unwrap();
            inner.osc_count += osc_events.len() as u64;
            if let Some(event) = osc_events.last() {
                inner.last_osc = Some(summarize_osc(event));
            }
            for event in &mode_events {
                apply_mode_event(&mut inner.dec_modes, event);
            }
            // 이 chunk 의 시작 오프셋 — bytes_out 가산 전에 캡처해야 한다.
            let offset = inner.bytes_out;
            inner.replay.push(chunk);
            // Pause 지시는 다음 루프 상단의 is_paused 검사로 집행되므로
            // 반환 액션에 별도 분기가 필요 없다.
            let _ = inner.flow.on_sent(n);
            inner.bytes_out += n as u64;
            offset
        };
        // sink 콜백은 lock 밖에서 — 콜백이 ack() 등을 재진입 호출해도 안전하다.
        if sink.on_output(offset, chunk) == Delivery::Dropped {
            // 전달되지 않은 chunk 는 flow 계정을 보상 롤백해 미전달 바이트로
            // 계상한다 (detach 모드 — 잔여 pending 에 따라 paused 휴면이 남을 수
            // 있으며 회복은 reattach/kill, trait 문서 참조). on_sent 를 on_output
            // 뒤로 미루는 재배열 대신 롤백을 쓰는 이유: on_output 이 먼저면
            // 콜백 경로에서 유발된 ack 이 on_sent 보다 먼저 도착하는 경합에서
            // saturating_sub 가 그 ack 을 소실시켜 pending 이 영구 누수(래칫)
            // 된다. on_sent 선행을 유지한 채 미전달분만 롤백하면 그 경합이
            // 원천적으로 없다. 롤백이 Resume 을 반환해도 리더 자신이 루프
            // 상단에서 is_paused 를 재검사하므로 별도 notify 는 불필요하다.
            let mut inner = shared.inner.lock().unwrap();
            let _ = inner.flow.on_acked(n);
        }
    }
}

/// waiter 스레드 본체 — 세션 수명 전담. 자연 종료·kill 어느 경로든
/// `child.wait()` 가 반환하면 종료 시퀀스를 수행한다.
///
/// `sink.on_exit` 는 **이 스레드만** 호출한다 — 리더도 `kill()` 도 호출 경로가
/// 아니므로 "세션당 정확히 1회" 계약이 코드 구조로 보장된다.
///
/// 순서가 중요하다 (모듈 rustdoc "스레드 구조와 종료 감지"):
/// 1. lock 안에서 alive=false·killed=true — stats 관측과 리더 탈출 지시를 한
///    시점에 확정한다.
/// 2. `notify_all` — paused 로 condvar 대기 중인 리더를 깨워 탈출시킨다.
/// 3. writer·master drop — ConPTY 는 자식이 죽어도 출력 파이프를 EOF 시키지
///    않으므로 master drop(=`ClosePseudoConsole`)으로 블록된 read 를 에러로
///    풀어야 리더가 탈출한다. 이게 Windows 자연 종료 감지의 핵심이다 (Unix 는
///    EOF/EIO 로 이미 탈출하므로 fd 회수만 담당). kill() 경로에서는 이미 None
///    일 수 있다 — Option take 라 이중 drop 없음.
/// 4. `sink.on_exit(code)` — lock 밖에서 호출한다.
///
/// killed=true 지시와 리더의 잔여 read 사이 경합으로, 자식이 종료 직전 파이프에
/// 남긴 tail 출력 일부가 전달되지 않을 수 있다 — 종료 감지의 확실성(리더 블록
/// 해제)을 tail 완전 배출보다 우선한 트레이드오프다.
fn waiter_loop(
    mut child: Box<dyn Child + Send + Sync>,
    sink: Arc<dyn SessionSink>,
    shared: Arc<Shared>,
    writer: SharedWriter,
    master: SharedMaster,
) {
    // 자식을 회수(reap)해 exit code 를 얻는다. kill 경로에서는 신호가 이미
    // 전송됐으므로 곧 반환된다. wait 실패 시 code 는 알 수 없음(None).
    let code = child.wait().ok().map(|status| status.exit_code());
    {
        let mut inner = shared.inner.lock().unwrap();
        inner.alive = false;
        inner.killed = true;
    }
    shared.cond.notify_all();
    *writer.lock().unwrap() = None;
    *master.lock().unwrap() = None;
    sink.on_exit(code);
}

/// 시작 표식 감시 — 마감까지 표식이 없으면 sink 에 한 번 알리고 끝난다.
/// **세션을 죽이지 않는다** (계약은 [`SessionOptions::startup_deadline`] rustdoc).
///
/// 마감을 절대 시각으로 잡는 이유: `wait_timeout` 에 매번 전체 마감을 넘기면 spurious
/// wakeup 마다 타이머가 처음부터 다시 시작해 마감이 무한정 밀린다.
///
/// 깨어날 조건이 세 경로(표식 도착·kill·자연 종료) 모두에서 통지된다는 전제 위에
/// 선다 — 리더는 표식을 보면, `kill()` 과 waiter 는 `killed` 를 올리면서 각각
/// `notify_all` 한다. predicate 를 매번 재검사하므로 통지가 wait 보다 먼저 와도
/// 놓치지 않는다.
fn startup_watchdog(deadline: Duration, sink: Arc<dyn SessionSink>, shared: Arc<Shared>) {
    // env 로 임의의 밀리초를 받을 수 있어(`host.rs`) 덧셈이 시계 표현 범위를 넘길 수
    // 있다. panic 하면 그 세션만 조용히 감시에서 빠지므로 loud 하게 알리고 물러난다.
    let Some(mark) = Instant::now().checked_add(deadline) else {
        eprintln!("[mast] startup deadline {deadline:?} overflows the clock; not watching");
        return;
    };
    let mut inner = shared.inner.lock().unwrap();
    loop {
        if inner.startup_seen || inner.killed {
            return;
        }
        let remaining = mark.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let (guard, _) = shared.cond.wait_timeout(inner, remaining).unwrap();
        inner = guard;
    }
    drop(inner);
    sink.on_startup_timeout();
}

/// stats 표시용 OSC 요약 문자열 (예: "777:title").
fn summarize_osc(event: &OscEvent) -> String {
    match event {
        OscEvent::Osc0Title(title) => format!("0:{title}"),
        OscEvent::Osc7Cwd(uri) => format!("7:{uri}"),
        OscEvent::Osc9Notify(message) => format!("9:{message}"),
        OscEvent::Osc777Notify { title, .. } => format!("777:{title}"),
        // 전송 payload(base64)는 요약에 싣지 않는다 — 대상만 있으면 충분하고,
        // stats 문자열에 사용자 텍스트를 흘릴 이유가 없다.
        OscEvent::Osc777Send { target, .. } => format!("777-send:{target}"),
        // 질의도 같은 규율 — 종류만 싣고 회신 **경로는 싣지 않는다** (로그·stats
        // 에 파일시스템 경로를 흘릴 이유가 없다).
        OscEvent::Osc777Query { kind, .. } => format!("777-query:{kind}"),
        OscEvent::Osc777Started => "777-started".to_string(),
        // 색상 질의는 코드(10 = 전경, 11 = 배경)만으로 관측이 끝난다.
        OscEvent::OscColorQuery { code } => format!("color-query:{code}"),
        // 아래 둘은 OSC 가 아니라 리더가 소비하므로 `last_osc` 에 실리지 않는다.
        // 형식만 정의해 둔다 — 나중에 이 요약을 다른 곳에서 쓰게 돼도 조용히
        // 틀리지 않게.
        OscEvent::DecPrivateMode { modes, set } => {
            let verb = if *set { "set" } else { "reset" };
            format!("dec-mode-{verb}:{modes:?}")
        }
        OscEvent::TerminalReset { soft } => {
            let kind = if *soft { "soft" } else { "hard" };
            format!("terminal-reset:{kind}")
        }
    }
}

/// 모드 이벤트를 추적 맵에 반영한다. **정책은 여기 있고 스캐너에는 없다** —
/// 스캐너는 바이트를 알아볼 뿐이고, 무엇을 기억해 둘지는 세션의 판단이다.
fn apply_mode_event(modes: &mut BTreeMap<u16, bool>, event: &OscEvent) {
    match event {
        OscEvent::DecPrivateMode {
            modes: touched,
            set,
        } => {
            for &mode in touched {
                if UNTRACKED_DEC_MODES.contains(&mode) {
                    continue;
                }
                // 새 모드는 상한까지만 받는다. 이미 아는 모드의 값 갱신은 맵을
                // 키우지 않으므로 상한과 무관하게 통과시킨다 — 상한에 걸린 뒤
                // 추적 중인 모드가 옛 값으로 굳는 쪽이 더 나쁘다.
                if !modes.contains_key(&mode) && modes.len() >= MAX_TRACKED_DEC_MODES {
                    continue;
                }
                modes.insert(mode, *set);
            }
        }
        // 리셋 뒤에도 옛 값을 들고 있으면 재-attach 가 이미 꺼진 모드를 되살린다.
        // 지우는 범위는 리셋의 종류를 따른다 — RIS 는 단말 전체, DECSTR 은
        // `SOFT_RESET_DEC_MODES` 만.
        OscEvent::TerminalReset { soft } => {
            if *soft {
                modes.retain(|mode, _| !SOFT_RESET_DEC_MODES.contains(mode));
            } else {
                modes.clear();
            }
        }
        // 나머지는 이 함수의 호출자가 걸러 낸다 (리더 루프의 partition).
        _ => {}
    }
}

/// 재-attach 때 새 터미널에 모드를 다시 세우는 바이트열. 모드 번호 오름차순이라
/// 같은 맵이면 같은 바이트열이 나온다.
fn dec_mode_preamble(modes: &BTreeMap<u16, bool>) -> Vec<u8> {
    let mut out = Vec::new();
    for (mode, set) in modes {
        out.extend_from_slice(b"\x1b[?");
        out.extend_from_slice(mode.to_string().as_bytes());
        out.push(if *set { b'h' } else { b'l' });
    }
    out
}

/// `PtySession::size` 의 패킹 — cols 를 상위 16비트, rows 를 하위 16비트에 둔다.
fn pack_size(cols: u16, rows: u16) -> u32 {
    ((cols as u32) << 16) | rows as u32
}

fn unpack_size(packed: u32) -> (u16, u16) {
    ((packed >> 16) as u16, packed as u16)
}

/// 세션 레지스트리 — `SessionId` 를 발급하고 세션을 보관한다. 내부 동기화는
/// std Mutex (외부 lock 없이 스레드 간 공유 가능).
/// 최종 종료 중에는 sink 콜백이 영속된 Running 탭을 Exited 탭으로 바꾸면 안 된다 —
/// 앱을 다시 열 때 그 셸들을 다시 스폰해야 한다.
struct ManagedSink {
    sink: Box<dyn SessionSink>,
    stopping: Arc<AtomicBool>,
}
impl SessionSink for ManagedSink {
    fn on_output(&self, offset: u64, bytes: &[u8]) -> Delivery {
        if self.stopping.load(Ordering::Acquire) { Delivery::Dropped }
        else { self.sink.on_output(offset, bytes) }
    }
    fn on_osc(&self, event: &OscEvent) {
        if !self.stopping.load(Ordering::Acquire) { self.sink.on_osc(event); }
    }
    fn on_exit(&self, code: Option<u32>) {
        if !self.stopping.load(Ordering::Acquire) { self.sink.on_exit(code); }
    }
    fn on_startup_timeout(&self) {
        if !self.stopping.load(Ordering::Acquire) { self.sink.on_startup_timeout(); }
    }
}

pub struct SessionManager {
    stopping: Arc<AtomicBool>,
    next_id: Mutex<SessionId>,
    sessions: Mutex<HashMap<SessionId, Arc<PtySession>>>,
    /// 탭 닫기로 레지스트리에서 빠졌지만 leader 가 아직 reap 되지 않았을 수 있는 세션의
    /// 신호 권한. 에스컬레이션 스레드는 앱 종료(`process::exit`)와 함께 사라지므로
    /// [`shutdown`](Self::shutdown) 이 이 leader 들도 직접 끝낸다. reap 된 항목은 다음
    /// 추가 때 걸러 낸다. lock 순서: `sessions` → `closing`.
    #[cfg(target_os = "macos")]
    closing: Mutex<Vec<Arc<crate::platform::macos::ProcessScope>>>,
    /// 진행 중인 [`create`](Self::create). shutdown 이 시작된 뒤 끝난 스폰은 create 가
    /// 스스로 정리하는데, shutdown 이 그 정리를 기다리지 않고 반환하면 곧 올
    /// `process::exit` 가 정리를 끊는다.
    #[cfg(target_os = "macos")]
    spawns: SpawnsInFlight,
}

/// shutdown 이 진행 중인 스폰을 기다리는 상한. 글루의 스폰 마감(5s)에 create 자신의
/// HUP → grace(500ms) → KILL 정리를 더한 값을 덮는다. 넘기면 기록만 남기고 진행한다 —
/// 앱 종료를 무기한 막지 않는다.
#[cfg(target_os = "macos")]
const SPAWN_DRAIN_LIMIT: Duration = Duration::from_secs(6);

/// 진행 중인 `create()` 수와 그 수가 0 이 됐음을 알리는 condvar.
///
/// stopping 확인과 증가를 같은 lock 아래에서 한다. shutdown 은 stopping 을 세운 **뒤에**
/// 같은 lock 으로 수를 읽으므로, 입장한 create 는 shutdown 이 반드시 보고, shutdown 이
/// 수를 읽은 뒤 들어오려는 create 는 stopping 을 반드시 보고 거절된다.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct SpawnsInFlight {
    count: Mutex<usize>,
    idle: Condvar,
}

#[cfg(target_os = "macos")]
impl SpawnsInFlight {
    fn enter<'a>(&'a self, stopping: &AtomicBool) -> anyhow::Result<SpawnInFlight<'a>> {
        let mut count = self.count.lock().unwrap();
        ensure!(!stopping.load(Ordering::Acquire), "session manager is shutting down");
        *count += 1;
        Ok(SpawnInFlight(self))
    }

    /// 진행 중인 create 가 모두 끝날 때까지 `deadline` 까지만 기다린다. 다 끝났으면 true.
    fn wait_idle(&self, deadline: Instant) -> bool {
        let mut count = self.count.lock().unwrap();
        while *count > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            count = self.idle.wait_timeout(count, deadline - now).unwrap().0;
        }
        true
    }
}

/// create 가 끝날 때(성공·실패·정리 모두) 진행 중 수를 되돌리는 RAII guard.
#[cfg(target_os = "macos")]
struct SpawnInFlight<'a>(&'a SpawnsInFlight);

#[cfg(target_os = "macos")]
impl Drop for SpawnInFlight<'_> {
    fn drop(&mut self) {
        let mut count = self.0.count.lock().unwrap();
        *count -= 1;
        if *count == 0 {
            self.0.idle.notify_all();
        }
    }
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            stopping: Arc::new(AtomicBool::new(false)),
            next_id: Mutex::new(1),
            sessions: Mutex::new(HashMap::new()),
            #[cfg(target_os = "macos")]
            closing: Mutex::new(Vec::new()),
            #[cfg(target_os = "macos")]
            spawns: SpawnsInFlight::default(),
        }
    }

    /// 세션을 생성한다: id 를 먼저 발급하고, 그 id 로 `make_sink` 를 호출해 sink 를
    /// 만든 뒤 스폰·등록한다. sink 가 자기 세션의 id 를 알아야 하는 경우(이벤트에
    /// id 를 실어 보내는 글루)를 순환 없이 지원하기 위한 factory 시그니처다.
    ///
    /// 스폰이 실패하면 발급된 id 는 그대로 버려진다 — id 는 재사용하지 않는
    /// 휘발성 카운터라 구멍이 나도 무해하다.
    pub fn create(
        &self,
        spec: SpawnSpec,
        opts: SessionOptions,
        make_sink: impl FnOnce(SessionId) -> Box<dyn SessionSink>,
    ) -> anyhow::Result<SessionId> {
        ensure!(!self.stopping.load(Ordering::Acquire), "session manager is shutting down");
        // 함수가 끝날 때(아래 stopping 재검사 경로의 동기 정리까지 마친 뒤) 풀린다 —
        // 다른 지역 변수보다 먼저 선언해 가장 나중에 drop 되게 한다.
        #[cfg(target_os = "macos")]
        let _in_flight = self.spawns.enter(&self.stopping)?;
        let id = {
            let mut next = self.next_id.lock().unwrap();
            let id = *next;
            *next += 1;
            id
        };
        let sink = Box::new(ManagedSink {
            sink: make_sink(id), stopping: Arc::clone(&self.stopping),
        });
        let session = PtySession::spawn(spec, sink, opts)?;
        let mut sessions = self.sessions.lock().unwrap();
        if self.stopping.load(Ordering::Acquire) {
            drop(sessions);
            // shutdown 이 이미 레지스트리를 비운 뒤라 이 세션은 그쪽에서 보이지 않는다.
            // 곧 `process::exit` 가 올 수 있으므로 macOS 에서는 에스컬레이션을 스레드에
            // 맡기지 않고 여기서 HUP → grace → KILL 을 끝낸다.
            #[cfg(target_os = "macos")]
            {
                session.hang_up();
                crate::platform::macos::kill_unreaped_after_grace(&[Arc::clone(
                    &session.process_scope,
                )]);
            }
            #[cfg(not(target_os = "macos"))]
            session.kill();
            anyhow::bail!("session manager shut down during spawn");
        }
        sessions.insert(id, Arc::new(session));
        Ok(id)
    }

    /// 스폰을 더 받지 않고, 종료 콜백을 억제하고, 다른 컴포넌트가 아직 세션의 Arc 를
    /// 쥐고 있어도 소유한 모든 세션을 종료한다.
    ///
    /// macOS 에서는 동기로 끝낸다 — 호출 직후 `process::exit` 가 오므로 에스컬레이션
    /// 스레드에 맡기면 SIGKILL 이 영영 가지 않는다. 레지스트리의 모든 leader 와 탭 닫기로
    /// 빠졌지만 아직 reap 되지 않은 leader 에 SIGHUP 을 보내고, grace 를 전체에서 한 번만
    /// 기다린 뒤 아직 reap 되지 않은 leader 만 SIGKILL 한다. 이어서 shutdown 이 시작될 때
    /// 진행 중이던 스폰이 끝나기를 상한([`SPAWN_DRAIN_LIMIT`]) 안에서 기다린다 — 그 스폰은
    /// 끝난 뒤 stopping 을 보고 자기 leader 를 동기로 정리하므로, 반환할 때는 그 정리도
    /// 끝나 있다.
    pub fn shutdown(&self) {
        let sessions = {
            let mut guard = self.sessions.lock().unwrap();
            self.stopping.store(true, Ordering::Release);
            std::mem::take(&mut *guard)
        };
        #[cfg(target_os = "macos")]
        {
            let drain_deadline = Instant::now() + SPAWN_DRAIN_LIMIT;
            let mut scopes = std::mem::take(&mut *self.closing.lock().unwrap());
            for scope in &scopes {
                scope.hang_up();
            }
            for session in sessions.values() {
                session.hang_up();
                scopes.push(Arc::clone(&session.process_scope));
            }
            crate::platform::macos::kill_unreaped_after_grace(&scopes);
            if !self.spawns.wait_idle(drain_deadline) {
                eprintln!(
                    "[mast] shutdown: a shell spawn still running after {SPAWN_DRAIN_LIMIT:?}; \
                     exiting without its cleanup"
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        for session in sessions.into_values() { session.kill(); }
    }

    pub fn get(&self, id: SessionId) -> Option<Arc<PtySession>> {
        self.sessions.lock().unwrap().get(&id).cloned()
    }

    /// 세션을 레지스트리에서 제거하고 kill 한다. 존재했으면 true.
    pub fn remove(&self, id: SessionId) -> bool {
        // kill 은 sessions lock 을 놓은 뒤 수행한다 — sink 콜백·wait 지연이
        // 레지스트리 전체를 잡아두지 않게.
        let removed = {
            let mut sessions = self.sessions.lock().unwrap();
            let removed = sessions.remove(&id);
            // 레지스트리에서 빼는 것과 같은 임계구역에서 종료 대기 목록에 올린다 — 그 사이에
            // shutdown 이 끼어들어도 이 leader 는 둘 중 한 곳에서 반드시 보인다.
            #[cfg(target_os = "macos")]
            if let Some(session) = &removed {
                let mut closing = self.closing.lock().unwrap();
                closing.retain(|scope| scope.unreaped());
                closing.push(Arc::clone(&session.process_scope));
            }
            removed
        };
        match removed {
            Some(session) => {
                session.kill();
                true
            }
            None => false,
        }
    }

    /// 등록된 세션 id 목록 — 오름차순. 레지스트리 lock 하나만 잡고 곧바로 놓는다
    /// (세션 핸들을 만지지 않으므로 [`stats`](Self::stats) 와 달리 세션별 lock 이
    /// 끼지 않는다). 정합성 검사([`audit_registries`](crate::command::audit_registries))
    /// 가 **Dispatcher lock 아래에서** 레지스트리 스냅샷을 뜨는 데 쓴다 — 그 순서의
    /// 근거는 그쪽 rustdoc 에 있다.
    pub fn ids(&self) -> Vec<SessionId> {
        let mut ids: Vec<SessionId> = self.sessions.lock().unwrap().keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// 전체 세션의 (id, stats) 목록 — id 오름차순.
    pub fn stats(&self) -> Vec<(SessionId, SessionStats)> {
        // 세션별 stats lock 을 잡는 동안 레지스트리 lock 을 들고 있지 않도록
        // (id, 핸들) 쌍만 먼저 복사한다.
        let sessions: Vec<(SessionId, Arc<PtySession>)> = self
            .sessions
            .lock()
            .unwrap()
            .iter()
            .map(|(id, session)| (*id, Arc::clone(session)))
            .collect();
        let mut stats: Vec<(SessionId, SessionStats)> = sessions
            .into_iter()
            .map(|(id, session)| (id, session.stats()))
            .collect();
        stats.sort_by_key(|&(id, _)| id);
        stats
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc_summaries_carry_no_user_payload() {
        // stats 표시용 요약은 종류·대상만 싣는다 — 전송 텍스트와 회신 경로는
        // 사용자 데이터라 이 문자열(로그·stats 표면)에 흘리지 않는다.
        assert_eq!(
            summarize_osc(&OscEvent::Osc777Send {
                target: "build".into(),
                text_b64: "Y2FyZ28gdGVzdAo=".into(),
            }),
            "777-send:build"
        );
        let summary = summarize_osc(&OscEvent::Osc777Query {
            kind: "list-tabs".into(),
            reply_b64: "L3RtcC9tYXN0LXRhYnMtNDIuanNvbg==".into(),
        });
        assert_eq!(summary, "777-query:list-tabs");
        assert!(!summary.contains("tmp"), "회신 경로가 요약에 실렸다: {summary}");
        // 기존 종류의 요약 형태는 그대로다 (회귀 잠금).
        assert_eq!(
            summarize_osc(&OscEvent::Osc777Notify {
                title: "mast:idle".into(),
                body: "done".into(),
            }),
            "777:mast:idle"
        );
        assert_eq!(summarize_osc(&OscEvent::Osc0Title("t".into())), "0:t");
        // 색상 질의 — 코드만.
        assert_eq!(
            summarize_osc(&OscEvent::OscColorQuery { code: 11 }),
            "color-query:11"
        );
    }

    fn dec(modes: &[u16], set: bool) -> OscEvent {
        OscEvent::DecPrivateMode {
            modes: modes.to_vec(),
            set,
        }
    }

    fn preamble_after(events: &[OscEvent]) -> Vec<u8> {
        let mut modes = BTreeMap::new();
        for event in events {
            apply_mode_event(&mut modes, event);
        }
        dec_mode_preamble(&modes)
    }

    #[test]
    fn preamble_reasserts_last_value_per_mode_in_ascending_order() {
        // 같은 모드를 여러 번 건드리면 마지막 값만 남고, 순서는 모드 번호순이다.
        assert_eq!(
            preamble_after(&[
                dec(&[2004], true),
                dec(&[25], false),
                dec(&[1000, 1006], true),
                dec(&[1000], false),
            ]),
            b"\x1b[?25l\x1b[?1000l\x1b[?1006h\x1b[?2004h".to_vec()
        );
        assert!(preamble_after(&[]).is_empty());
    }

    #[test]
    fn transition_modes_are_never_tracked() {
        // 대체 화면·커서 저장·synchronized output 은 설정이 아니라 전이라서
        // preamble 로 다시 세우는 것 자체가 틀린 동작이다 (const 주석).
        for mode in UNTRACKED_DEC_MODES {
            assert!(
                preamble_after(&[dec(&[mode], true)]).is_empty(),
                "{mode} must not be tracked"
            );
            assert!(
                preamble_after(&[dec(&[mode], false)]).is_empty(),
                "{mode} must not be tracked"
            );
        }
        // 같은 시퀀스에 섞여 와도 나머지 모드만 남는다.
        assert_eq!(
            preamble_after(&[dec(&[1049, 25, 2026], true)]),
            b"\x1b[?25h".to_vec()
        );
    }

    #[test]
    fn a_hard_reset_clears_every_tracked_mode() {
        let reset = OscEvent::TerminalReset { soft: false };
        assert!(preamble_after(&[dec(&[1000, 2004], true), reset.clone()]).is_empty());
        // 리셋 이후에 세운 모드는 다시 추적된다.
        assert_eq!(
            preamble_after(&[dec(&[1000], true), reset, dec(&[25], false)]),
            b"\x1b[?25l".to_vec()
        );
    }

    #[test]
    fn a_soft_reset_clears_only_the_modes_decstr_resets() {
        // DECSTR 은 마우스 트래킹을 건드리지 않으므로 1000/1002/1006 은 살아남고,
        // bracketed paste(2004)·커서 표시(25)는 기본값으로 돌아간다 (const 주석).
        assert_eq!(
            preamble_after(&[
                dec(&[1000, 1002, 1006], true),
                dec(&[2004], true),
                dec(&[25], false),
                OscEvent::TerminalReset { soft: true },
            ]),
            b"\x1b[?1000h\x1b[?1002h\x1b[?1006h".to_vec()
        );
    }

    #[test]
    fn tracked_mode_count_is_capped_but_known_modes_keep_updating() {
        let mut modes = BTreeMap::new();
        for mode in 1..=(MAX_TRACKED_DEC_MODES as u16 + 10) {
            apply_mode_event(&mut modes, &dec(&[mode], true));
        }
        assert_eq!(modes.len(), MAX_TRACKED_DEC_MODES);
        // 상한에 걸린 뒤에도 이미 아는 모드의 값 갱신은 통과해야 한다 —
        // 그러지 않으면 추적 중인 모드가 옛 값으로 굳는다.
        apply_mode_event(&mut modes, &dec(&[1], false));
        assert_eq!(modes.get(&1), Some(&false));
        assert_eq!(modes.len(), MAX_TRACKED_DEC_MODES);
    }

    /// `screen_since(None)` 은 읽기만 한다 — 흐름 통계와 PTY 크기가 그대로이고, 실제 셸의 출력이
    /// 변환 함수로 줄이 된다 (`mast read` 의 경로와 같은 재료).
    #[cfg(unix)]
    mod read_snapshot {
        use std::time::{Duration, Instant};

        use crate::osc::OscEvent;
        use crate::screen_text::last_screen_lines;
        use crate::session::{Delivery, PtySession, SessionOptions, SessionSink, SpawnSpec};

        struct NullSink;

        impl SessionSink for NullSink {
            fn on_output(&self, _offset: u64, _bytes: &[u8]) -> Delivery {
                Delivery::Delivered
            }
            fn on_osc(&self, _event: &OscEvent) {}
            fn on_exit(&self, _code: Option<u32>) {}
        }

        fn spawn_printing(script: &str) -> PtySession {
            PtySession::spawn(
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), format!("{script}; sleep 30")],
                    cwd: None,
                    cols: 80,
                    rows: 24,
                },
                Box::new(NullSink),
                SessionOptions::default(),
            )
            .expect("failed to spawn sh in pty")
        }

        /// 출력이 보관 창에 들어올 때까지 기다린다 (최대 5초).
        fn wait_for_text(session: &PtySession, text: &str) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !session
                .screen_since(None)
                .bytes
                .windows(text.len())
                .any(|window| window == text.as_bytes())
            {
                assert!(Instant::now() < deadline, "셸 출력이 보관 창에 오지 않았다: {text}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        #[test]
        fn reading_the_screen_leaves_flow_stats_and_size_unchanged() {
            let session = spawn_printing("printf 'line one\\nline two\\n'");
            wait_for_text(&session, "line two");
            let stats = session.stats();
            let size = session.size();
            let _ = session.screen_since(None);
            assert_eq!(session.stats(), stats, "읽기가 흐름 상태를 바꾸었다");
            assert_eq!(session.size(), size, "읽기가 PTY 크기를 바꾸었다");
            session.kill();
        }

        #[test]
        fn a_live_shell_screen_becomes_text_lines() {
            let session = spawn_printing("printf 'line one\\nline two\\n'");
            wait_for_text(&session, "line two");
            let screen = session.screen_since(None);
            let deadline = Instant::now() + Duration::from_secs(60);
            let lines = last_screen_lines(&screen.bytes, screen.cols, screen.rows, 100, deadline)
                .expect("a minute is enough for a test input");
            assert_eq!(lines, ["line one", "line two"]);
            session.kill();
        }
    }

    /// 모바일 크기 소유권의 **실패 분기** — 라이브 PTY 의 `master.resize` 실패
    /// (ioctl 오류)는 재현할 방법이 없어 [`PtySession::inject_resize_failure`] 하나로
    /// 주입한다. integration 테스트는 crate 밖이라 `cfg(test)` 주입점을 볼 수 없어
    /// 여기(단위 테스트)에 둔다 — 실제 셸을 PTY 로 띄운 채 전이 규칙을 검증한다.
    #[cfg(unix)]
    mod mobile_size_ownership {
        use std::time::Duration;

        use crate::osc::OscEvent;
        use crate::session::{
            Delivery, LeaseRenewal, PtySession, SessionOptions, SessionSink, SizeOwner, SpawnSpec,
        };

        struct NullSink;

        impl SessionSink for NullSink {
            fn on_output(&self, _offset: u64, _bytes: &[u8]) -> Delivery {
                Delivery::Delivered
            }
            fn on_osc(&self, _event: &OscEvent) {}
            fn on_exit(&self, _code: Option<u32>) {}
        }

        fn spawn_quiet() -> PtySession {
            PtySession::spawn(
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30".into()],
                    cwd: None,
                    cols: 80,
                    rows: 24,
                },
                Box::new(NullSink),
                SessionOptions::default(),
            )
            .expect("failed to spawn sh in pty")
        }

        #[test]
        fn submitting_a_delivery_cannot_submit_intervening_input() {
            let session = spawn_quiet();
            let first = session.write_after(b"task", None).unwrap();
            session.write(b"other input").unwrap();
            assert!(session.write_after(b"\r", Some(first)).is_err());
            let second = session.write_after(b"next", None).unwrap();
            session.write_after(b"\r", Some(second)).unwrap();
            assert!(session.write_after(b"\r", Some(second)).is_err());
        }

        #[test]
        fn a_failed_mobile_claim_keeps_desktop_ownership_and_can_retry() {
            let session = spawn_quiet();
            let lease = Duration::from_secs(30);
            session.inject_resize_failure(true);

            assert!(
                session.resize_mobile(60, 20, lease).is_err(),
                "주입된 resize 실패를 성공으로 보고하면 안 된다"
            );

            // 소유권도 크기 기록도 옮겨가지 않았다 — 데스크톱 resize 가 계속 적용된다.
            let after = session.screen_since(None);
            assert_eq!(after.size_owner, SizeOwner::Desktop);
            assert_eq!((after.cols, after.rows), (80, 24));
            session.inject_resize_failure(false);
            session.resize(100, 40).expect("desktop resize still applies");
            assert_eq!(session.screen_since(None).cols, 100);

            // 재시도는 실제로 적용되고 그때 소유권이 넘어간다.
            session.resize_mobile(60, 20, lease).expect("retry applies");
            let owned = session.screen_since(None);
            assert_eq!((owned.cols, owned.rows), (60, 20));
            assert_eq!(owned.size_owner, SizeOwner::Mobile);
            session.kill();
        }

        #[test]
        fn a_failed_mobile_release_keeps_mobile_ownership_and_can_retry() {
            let session = spawn_quiet();
            let lease = Duration::from_secs(30);
            session.resize_mobile(60, 20, lease).expect("claim mobile size");
            // 폰 소유 중의 데스크톱 resize — 기록만 갱신된다.
            session.resize(120, 35).expect("desktop resize recorded");
            session.inject_resize_failure(true);

            assert!(
                session.release_mobile_size().is_err(),
                "주입된 resize 실패를 성공으로 보고하면 안 된다"
            );

            // 실패한 해제는 소유권을 넘기지 않는다 — 억제도 그대로다.
            let still = session.screen_since(None);
            assert_eq!(still.size_owner, SizeOwner::Mobile);
            assert_eq!((still.cols, still.rows), (60, 20));
            session.resize(140, 45).expect("desktop resize still suppressed");
            let suppressed = session.screen_since(None);
            assert_eq!((suppressed.cols, suppressed.rows), (60, 20));

            // 재시도가 그 시점의 데스크톱 크기(140x45)로 복원한다.
            session.inject_resize_failure(false);
            session.release_mobile_size().expect("retry restores");
            let restored = session.screen_since(None);
            assert_eq!(restored.size_owner, SizeOwner::Desktop);
            assert_eq!((restored.cols, restored.rows), (140, 45));
            session.kill();
        }

        #[test]
        fn a_failed_lapsed_restore_is_retried_by_the_next_heartbeat() {
            let session = spawn_quiet();
            session
                .resize_mobile(50, 15, Duration::from_millis(40))
                .expect("claim mobile size");
            session.resize(120, 30).expect("desktop resize recorded");
            std::thread::sleep(Duration::from_millis(120));

            session.inject_resize_failure(true);
            assert_eq!(
                session.renew_mobile_lease(Duration::from_secs(30)),
                LeaseRenewal::NotOwned
            );
            // 만료 기준 소유자 보고는 Desktop 이지만 PTY 는 아직 폰 크기다 — 기록을
            // 지우지 않아 다음 하트비트가 같은 복원을 다시 시도한다.
            let lapsed = session.screen_since(None);
            assert_eq!(lapsed.size_owner, SizeOwner::Desktop);
            assert_eq!((lapsed.cols, lapsed.rows), (50, 15));

            session.inject_resize_failure(false);
            assert_eq!(
                session.renew_mobile_lease(Duration::from_secs(30)),
                LeaseRenewal::Lapsed { cols: 120, rows: 30 }
            );
            let restored = session.screen_since(None);
            assert_eq!((restored.cols, restored.rows), (120, 30));
            assert_eq!(restored.size_owner, SizeOwner::Desktop);
            // 이미 복원했으니 다음 하트비트는 할 일이 없다.
            assert_eq!(
                session.renew_mobile_lease(Duration::from_secs(30)),
                LeaseRenewal::NotOwned
            );
            session.kill();
        }

        #[test]
        fn a_failed_desktop_resize_keeps_the_lapsed_lease_for_a_retry() {
            let session = spawn_quiet();
            session
                .resize_mobile(50, 15, Duration::from_millis(40))
                .expect("claim mobile size");
            std::thread::sleep(Duration::from_millis(120));

            session.inject_resize_failure(true);
            assert!(
                session.resize(120, 30).is_err(),
                "주입된 resize 실패를 성공으로 보고하면 안 된다"
            );

            // 실패한 적용은 만료 기록을 지우지 않는다 — 다음 하트비트(또는 해제)가
            // 같은 복원을 다시 시도한다.
            session.inject_resize_failure(false);
            assert_eq!(
                session.renew_mobile_lease(Duration::from_secs(30)),
                LeaseRenewal::Lapsed { cols: 120, rows: 30 }
            );
            assert_eq!(session.screen_since(None).cols, 120);
            session.kill();
        }
    }
}

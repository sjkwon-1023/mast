//! Windows 알림 전용 자식 프로세스.
//!
//! 승인 요청을 알리던 중 wpnapps.dll 에서 0xc0000005 로 앱 전체가 종료됐다.
//! 스레드를 옮기거나 Rust 패닉을 잡는 것으로는 PTY 를 보호할 수 없다. 첫 알림에
//! 같은 exe 를 한 번 띄우고, 부모가 stdin 을 닫을 때까지 클릭 콜백을 받는다.
//! 제목·본문은 명령행이나 로그에 싣지 않는다. 파이프에는 한 줄에 JSON 한 건이다.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::Duration;

use mast_core::model::TabId;
use serde::{Deserialize, Serialize};
use tauri::{async_runtime, AppHandle};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::{app_identity, commands, winlog, wintrace};

pub const HELPER_ARG: &str = "--mast-toast-helper";
const MAX_FRAME: u64 = 4096;
const SHOW_TIMEOUT: Duration = Duration::from_secs(10);

type Outcome = Result<(), String>;

#[derive(Serialize, Deserialize)]
struct Request {
    tab: TabId,
    title: String,
    body: String,
}

#[derive(Serialize, Deserialize)]
enum Event {
    Shown(Outcome),
    Activated(TabId),
}

// XML 1.0 에 금지된 문자는 걸러내고, UTF-8 문자 경계에서 자른다.
// 따옴표·역슬래시의 JSON 이스케이프까지 감안해도 한 요청이 MAX_FRAME 에 들어간다.
fn toast_text(value: &str) -> String {
    value
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .take(256)
        .collect()
}

fn read_frame<T: serde::de::DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    if input.take(MAX_FRAME).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

fn write_frame(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    if line.len() as u64 > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&line)?;
    output.flush()
}

// 자식. WebView 가 없으므로 직접 WinRT 를 초기화한다. MTA 에서는 stdin 을
// 기다리는 동안에도 클릭 콜백을 받을 수 있다. stdout 잠금은 한 프레임 동안만 잡는다.
pub fn run_helper() {
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

    let parent = std::env::args_os()
        .nth(2)
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|&pid| pid != 0 && pid != u32::MAX);
    let Some(parent) = parent else { return };
    // SAFETY: 웹뷰 부팅 전의 새 프로세스다. 성공한 초기화는 같은 스레드에서 해제한다.
    if let Err(err) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        let _ = emit(Event::Shown(Err(format!("cannot initialize WinRT: {err}"))));
        return;
    }
    let identity = app_identity::declare_process_identity();
    let mut input = io::stdin().lock();
    while let Ok(Some(request)) = read_frame(&mut input) {
        let result = identity.clone().and_then(|()| show_native(parent, request));
        if emit(Event::Shown(result)).is_err() {
            break;
        }
    }
    unsafe { RoUninitialize() };
}

fn show_native(parent: u32, request: Request) -> Outcome {
    use tauri_winrt_notification::{Error, Toast};
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    let Request { tab, title, body } = request;
    Toast::new(app_identity::APP_USER_MODEL_ID)
        .title(&title)
        .text1(&body)
        .on_activated(move |_| {
            // 클릭으로 자식이 받은 포커스 권한을 메인 창으로 넘긴다.
            // 권한 전달에 실패해도 탭 이동은 시도한다.
            let _ = unsafe { AllowSetForegroundWindow(parent) };
            let _ = emit(Event::Activated(tab));
            Ok(())
        })
        .show()
        // Windows 오류 설명에 원문이 들어갈 수 있어 코드만 남긴다.
        .map_err(|err| match err {
            Error::Os(e) => format!("cannot show the toast: HRESULT 0x{:08X}", e.code().0),
            Error::Io(e) => format!("cannot show the toast: {}", e.kind()),
        })
}

fn emit(event: Event) -> io::Result<()> {
    write_frame(&mut io::stdout().lock(), &event)
}

// 부모. 대기는 전용 스레드에서만 하고 발송 결과는 호출한 커맨드에 돌려준다.
// 동시에 딱 한 건만 답을 기다리므로 클릭과 발송 응답이 섞여도 요청 ID 가 필요 없다.
struct Job {
    request: Request,
    reply: async_runtime::Sender<Outcome>,
}

pub async fn show(app: &AppHandle, tab: TabId, title: String, body: String) -> Outcome {
    static QUEUE: OnceLock<Result<mpsc::SyncSender<Job>, String>> = OnceLock::new();
    let queue = QUEUE
        .get_or_init(|| start_queue(app.clone()))
        .as_ref()
        .map_err(Clone::clone)?;
    let (reply, mut result) = async_runtime::channel(1);
    let request = Request {
        tab,
        title: toast_text(&title),
        body: toast_text(&body),
    };
    queue
        .try_send(Job { request, reply })
        .map_err(|_| "toast queue full or unavailable")?;
    result.recv().await.ok_or("toast queue stopped")?
}

fn start_queue(app: AppHandle) -> Result<mpsc::SyncSender<Job>, String> {
    let (tx, rx) = mpsc::sync_channel::<Job>(32);
    thread::Builder::new()
        .name("mast-toast".into())
        .spawn(move || {
            let mut helper = None;
            for Job { request, reply } in rx {
                let result = deliver(&mut helper, &request, || {
                    let mut cmd = Command::new(std::env::current_exe()?);
                    cmd.arg(HELPER_ARG).arg(std::process::id().to_string());
                    let handle = app.clone();
                    Helper::spawn(cmd, move |tab| commands::on_toast_activated(&handle, tab))
                });
                let _ = reply.try_send(result);
            }
        })
        .map_err(|err| format!("cannot start toast queue: {err}"))?;
    Ok(tx)
}

fn deliver(
    slot: &mut Option<Helper>,
    request: &Request,
    launch: impl FnOnce() -> io::Result<Helper>,
) -> Outcome {
    if let Some(helper) = slot {
        if let Ok(Some(status)) = helper.child.try_wait() {
            winlog!("toast helper exited between notifications: {status}");
            *slot = None;
        }
    }
    if slot.is_none() {
        *slot = Some(launch().map_err(|err| format!("cannot start toast helper: {err}"))?);
    }
    let helper = slot.as_mut().unwrap();
    wintrace!(
        "toast: sending tab={} helper={}",
        request.tab.0,
        helper.child.id()
    );
    match helper.send(request) {
        Ok(result) => result,
        Err(err) => {
            // 이미 화면에 떴을 수 있으므로 같은 요청은 재전송하지 않는다.
            // 죽었거나 멎은 자식과 그 응답 채널을 모두 버리고 다음 요청에서 새로 시작한다.
            let status = helper.child.try_wait().ok().flatten();
            let detail = match status.and_then(|s| s.code()) {
                Some(code) => format!("exited with 0x{code:08X}"),
                None => err.to_string(),
            };
            *slot = None;
            Err(format!("toast helper failed: {detail}"))
        }
    }
}

struct Helper {
    child: Child,
    replies: mpsc::Receiver<Outcome>,
}

impl Helper {
    fn spawn(mut cmd: Command, on_click: impl Fn(TabId) + Send + 'static) -> io::Result<Self> {
        let mut child = cmd
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::sync_channel(1);
        let helper = Self { child, replies };
        thread::Builder::new()
            .name("mast-toast-events".into())
            .spawn(move || {
                while let Ok(Some(event)) = read_frame(&mut output) {
                    match event {
                        Event::Activated(tab) => on_click(tab),
                        Event::Shown(result) => {
                            if tx.try_send(result).is_err() {
                                break;
                            }
                        }
                    }
                }
                // 발송 중이면 송신자 drop 이 recv_timeout 을 즉시 깨운다.
                wintrace!("toast: helper event pipe closed");
            })?;
        Ok(helper)
    }

    fn send(&mut self, request: &Request) -> io::Result<Outcome> {
        write_frame(self.child.stdin.as_mut().unwrap(), request)?;
        self.replies
            .recv_timeout(SHOW_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut.into(),
                mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe.into(),
            })
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            tab: TabId(27),
            title: toast_text("mast — 터미널"),
            body: toast_text("mast ls"),
        }
    }

    #[test]
    fn one_frame_preserves_unicode_and_cannot_inject_an_event() {
        let mut req = request();
        req.title = toast_text(&"😀".repeat(1024));
        req.body = toast_text("a\0\u{ffff}\r\n{\"Activated\":3}\t한글");
        let mut output = Vec::new();
        write_frame(&mut output, &req).unwrap();
        let mut input = output.as_slice();
        let decoded = read_frame::<Request>(&mut input).unwrap().unwrap();
        assert_eq!(decoded.title, "😀".repeat(256));
        assert_eq!(decoded.body, "a{\"Activated\":3}한글");
        assert_eq!(decoded.tab, req.tab);
        assert!(read_frame::<Event>(&mut input).unwrap().is_none());
    }

    #[test]
    fn reject_truncated_oversized_and_invalid_events() {
        for frame in [
            br#"{"Activated":27}"#.to_vec(),
            vec![b' '; MAX_FRAME as usize + 1],
            b"{}\n".to_vec(),
        ] {
            assert!(read_frame::<Event>(&mut frame.as_slice()).is_err());
        }
    }

    // 실제 자식과 익명 파이프를 쓰되 CI 에는 토스트를 띄우지 않는다.
    fn fake_helper(script: &str) -> Command {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        cmd
    }

    #[test]
    fn child_exit_during_show_fails_once_then_next_notification_can_activate() {
        let mut slot = None;
        let req = request();
        let failure = deliver(&mut slot, &req, || {
            let crash = fake_helper("$null = [Console]::ReadLine(); exit -1073741819");
            Helper::spawn(crash, |_| {})
        });
        let error = failure.unwrap_err();
        assert!(error.contains("toast helper failed"));
        assert!(!error.contains(&req.body));
        assert!(slot.is_none());

        // 직전 토스트 클릭이 다음 발송의 응답보다 먼저 올 수 있다.
        let (tx, rx) = mpsc::channel();
        deliver(&mut slot, &req, || {
            let script = r#"
                $null = [Console]::ReadLine()
                [Console]::WriteLine('{"Activated":19}')
                [Console]::WriteLine('{"Shown":{"Ok":null}}')
                $null = [Console]::ReadLine()
                [Console]::WriteLine('{"Shown":{"Err":"refused"}}')
                $null = [Console]::ReadLine()
            "#;
            Helper::spawn(fake_helper(script), move |tab| tx.send(tab).unwrap())
        })
        .unwrap();
        assert_eq!(rx.try_recv().unwrap(), TabId(19));
        let refused = deliver(&mut slot, &req, || panic!("a live helper should be reused"));
        assert_eq!(refused, Err("refused".into()));
        assert!(slot.is_some());
    }
}

//! 에이전트 알림 인프라 자동 프로비저닝 — distro 별 1회.
//!
//! `scripts/wsl/claude-hook-example.md` 는 OSC 계약 문서이자 수동 배선 안내다.
//! 그 배선을 사용자가 손으로 하지 않아도 되게, 앱이 부팅 때 각 WSL distro 안에
//! 알림 스크립트와 훅 설정을 **멱등하게** 깐다.
//!
//! # 전달 방식
//!
//! `wsl.exe [-d <distro>] -- bash -s` 를 띄우고 설치 스크립트를 **stdin 파이프로
//! 흘린다.** Windows 쪽에서 WSL 홈의 UNC 경로(`\\wsl.localhost\...`)를 추측해
//! 파일을 쓰지 않는 이유가 여기 있다 — 경로 추측이 필요 없고, `automount`·
//! `interop` 을 끈 잠근 distro 에서도 그대로 동작한다.
//!
//! # 실패 규율
//!
//! 실패는 가리지 않고 stderr 에 크게 남기고, **마커를 만들지 않는다** — 다음
//! 부팅에서 자동 재시도된다. 프로비저닝 실패가 앱 부팅이나 첫 탭 스폰을 막지는
//! 않는다 (알림은 부가 기능이고 터미널 자체는 그것 없이도 온전하다).
//!
//! # 호출 지점
//!
//! `boot.rs` 의 부팅 웨이브(상태의 워크스페이스 distro 들 + 기본 distro)와
//! `commands.rs` 의 `dispatch` 성공 경로(CreateWorkspace 로 새 distro 가 들어올
//! 때)뿐이다. **스폰 핫패스(`host.rs`)는 건드리지 않는다** — 첫 탭 스폰을
//! wsl.exe 왕복만큼 늦추지 않기 위해서다.
//!
//! 두 호출 지점 모두 [`crate::wsl_health`] 의 진단을 인자로 받아, 진단이 끝나기
//! 전에는 `wsl.exe` 를 띄우지 않는다 — WSL 없는 PC 에서 부팅마다 같은 실패를 반복하지 않게.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use mast_core::wsl::WslHealth;
use tauri::AppHandle;
#[cfg(windows)]
use crate::winlog;

#[cfg(windows)]
mod script;
#[cfg(windows)]
use script::setup_script;

/// 프로세스 수명 캐시 — **해석된** distro 이름 기준으로 앱 실행당 1회만 스폰한다.
/// 기본 distro(None)는 claim 전에 실제 이름으로 해석된다:
/// `""` 키를 그대로 쓰면 기본 배포판이 어느 워크스페이스의 named distro 와 같은
/// 물리 distro 일 때 키가 갈려(`""` vs `"Ubuntu"`) 첫 부팅에서 설치 스크립트 두
/// 개가 동시에 돌고, settings.json read-modify-write 경합으로 훅이 중복 배선되거나
/// 한쪽 병합이 유실될 수 있다. 해석 실패 시에만 `""` 키로 남는다 — 그 경우
/// wsl.exe 자체가 없거나 배포판이 없어 run 도 곧 같은 이유로 실패한다.
/// 실패해도 **재claim 하지 않는다**: 실패는 마커를 남기지 않으므로 다음
/// 앱 실행에서 재시도되고, 같은 실행 안에서 워크스페이스를 만들 때마다 실패한
/// wsl.exe 를 다시 띄우는 쪽이 더 나쁘다.
fn claim(key: &str) -> bool {
    static PROVISIONED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PROVISIONED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap()
        .insert(key.to_owned())
}

/// 이 distro 에 알림 인프라가 깔려 있게 한다 (fire-and-forget).
///
/// 호출은 즉시 반환하고 실제 작업은 `spawn_blocking` 스레드에서 돈다 — wsl.exe
/// 스폰은 수십~수백 ms 블로킹이라 부팅 경로에서 기다릴 수 없다. `distro` 가 None
/// 이거나 빈 문자열이면 WSL 기본 배포판이 대상이다 (`host.rs::spawn_spec` 의 빈
/// 문자열 = 미설정 규율과 동일).
///
/// **진단 게이트**: 이 함수는 WSL 준비 상태 진단이 끝나기 전에는
/// `wsl.exe` 를 띄우지 않는다 — 첫 진단을 상한 안에서 기다린 뒤, 대상 distro 가
/// 준비된 경우에만 설치 스크립트를 흘린다. 준비되지 않았으면 로그만 남기고
/// 끝난다 (마커를 만들지 않으므로 다음 부팅·재검사 뒤에 다시 시도된다). 기본
/// distro 이름은 진단 목록의 첫 항목을 쓴다.
///
/// `_app` 은 호출부 대칭(모든 호출 지점이 `AppHandle` 을 쥐고 있다)을 위해 계약에
/// 남긴 인자다 — 현재 구현은 쓰지 않는다.
#[cfg(not(target_os = "macos"))]
pub fn ensure_provisioned(_app: &AppHandle, wsl: &Arc<WslHealth>, distro: Option<&str>) {
    // PowerShell 모드에는 설치할 배포판이 없다 — 설치 스크립트를 흘리지 않는다 (ADR-0037 결정 6).
    if crate::host::powershell_mode() {
        return;
    }
    let distro = distro.filter(|d| !d.is_empty()).map(str::to_owned);
    let target = distro.clone().unwrap_or_else(|| "default distro".to_owned());
    let wsl = Arc::clone(wsl);
    tauri::async_runtime::spawn_blocking(move || {
        let status = wsl.wait_for_first(crate::wsl_health::STATUS_WAIT);
        if let Some(reason) = mast_core::wsl::spawn_block_reason(&status, distro.as_deref()) {
            winlog!("provisioning skipped ({target}): {reason}");
            return;
        }
        // claim 이 해석된 키를 써야 위 rustdoc 의 이중 프로비저닝을 막는다. 캐시에
        // 걸러진 태스크는 즉시 반환하는 싼 태스크다.
        let resolved = match &distro {
            Some(name) => Some(name.clone()),
            None => status.default_distro().map(str::to_owned),
        };
        if !claim(resolved.as_deref().unwrap_or_default()) {
            return;
        }
        if let Err(err) = run(distro.as_deref()) {
            winlog!(
                "provisioning failed ({target}): {err}; \
                 agent notification hooks are not wired — see scripts/wsl/claude-hook-example.md \
                 for the manual path"
            );
        }
    });
}

#[cfg(windows)]
fn run(distro: Option<&str>) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut command = Command::new("wsl.exe");
    if let Some(distro) = distro {
        command.args(["-d", distro]);
    }
    let mut child = command
        .args(["--", "bash", "-s"])
        // 릴리스 빌드는 windows_subsystem="windows" 라 콘솔이 없다 — 이 플래그가
        // 없으면 프로비저닝마다 콘솔 창이 깜빡인다 (default_distro 질의와 같은 관례).
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("cannot run wsl.exe: {err}"))?;

    let script = setup_script();
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "wsl.exe stdin pipe missing".to_owned())?;
        // 마커가 있으면 스크립트는 앞 몇 줄만 읽고 끝나 파이프가 닫힌다. bash 는 파이프 stdin 을 필요한
        // 만큼만 읽으므로, 임베드 파일로 커진 나머지가 파이프 버퍼에 다 들어가지 못하면 BrokenPipe 가
        // 된다. 그 경우 성패는 아래 종료 코드가 판정한다.
        if let Err(err) = stdin.write_all(script.as_bytes()) {
            if err.kind() != std::io::ErrorKind::BrokenPipe {
                return Err(format!("cannot stream the setup script: {err}"));
            }
        }
        // drop = EOF. 이게 없으면 bash 가 stdin 을 계속 기다려 아래 wait 가 멈춘다.
    }

    // 스크립트 출력은 로그 몇 줄 뿐이라 파이프 버퍼가 찰 일이 없다 (교착 없음).
    let output = child
        .wait_with_output()
        .map_err(|err| format!("cannot wait for wsl.exe: {err}"))?;
    let stderr = decode_message(&output.stderr);
    let stderr = stderr.trim();
    if output.status.success() {
        // 성공했는데 할 말이 남은 경우 = 스크립트가 일부를 건너뛰고 마커 없이
        // 끝낸 경로(python3 부재 등). 조용히 버리면 그 경고가 사라지므로
        // 성공 경로에서도 그대로 흘려 준다.
        if !stderr.is_empty() {
            winlog!("provisioning notice: {stderr}");
        }
        return Ok(());
    }
    Err(format!(
        "'wsl.exe -- bash -s' exited with {}{}{}",
        output.status,
        if stderr.is_empty() { "" } else { ": " },
        stderr
    ))
}

/// **wsl.exe 자신이 내는 오류**(배포판 없음, WSL 미설치 등)는 UTF-16LE 이고
/// **설치 스크립트가 내는 메시지**는 UTF-8 이라, NUL 바이트가 섞여 있으면 전자로
/// 보고 디코드한다. 진단 문자열이라 lossy 로 충분하다
/// (`commands.rs::decode_utf16le` 와 같은 규율).
#[cfg(windows)]
fn decode_message(bytes: &[u8]) -> String {
    if bytes.contains(&0) {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// unix(개발 실행)에는 프로비저닝 대상이 없다 — WSL distro 개념이 없고, 개발자
/// 자신의 `~/.claude` 를 앱이 말없이 고치는 것은 원치 않는 부수효과다. 이 기능의
/// 실제 대상은 Windows 실행이다 (`host.rs::spawn_spec` 의 cfg 분기와 같은 대칭).
#[cfg(not(windows))]
fn run(_distro: Option<&str>) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::setup_script;

    #[test]
    fn setup_script_is_ready_for_bash() {
        let script = setup_script();
        assert!(!script.contains("@SETUP_VERSION@"));
        assert!(!script.contains("\r\n"));
    }
}

#[cfg(target_os = "macos")]
pub fn ensure_provisioned(_app: &AppHandle, _wsl: &Arc<WslHealth>, _distro: Option<&str>) {
    crate::platform::macos::provision();
}

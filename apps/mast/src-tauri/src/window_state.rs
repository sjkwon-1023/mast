//! 메인 창 크기·위치·최대화 상태의 Tauri 글루.
//!
//! 정책·파일 형식·모니터 보정·상태 추적은 전부 [`mast_core::window`] 에 두고, 여기는
//! OS 창 조회·복원 호출과 디바운스 샘플링 + 백그라운드 원자적 저장 스레드만 담당한다.
//!
//! # 왜 이벤트 핸들러에서 바로 읽지 않는가
//!
//! Windows 에서 최대화·최소화를 누르면 `WM_WINDOWPOSCHANGED`(`Moved`)가 `WM_SIZE`
//! (`WindowFlags::MAXIMIZED` 갱신)보다 먼저 온다 (`tao` 0.35.3 `windows/event_loop.rs`).
//! `Moved` 시점에 `outer_position()` 을 바로 일반 위치로 기록하면 최대화의 `(-8, -8)` 이나
//! 최소화의 `(-32000, -32000)` 이 일반 위치를 덮어쓴다. `Moved`·`Resized` 는 350 ms 뒤
//! 메인 스레드 샘플링만 예약해 메시지 폭주가 가라앉은 뒤 한 번에 일관된 상태를 읽고,
//! `CloseRequested`·`RunEvent::Exit` 에서만 즉시 동기 샘플링 + flush 한다.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use mast_core::window::{
    self, CoordinateUnit, RestorePlan, WindowGeometry, WindowGeometryTracker, WindowLoadOutcome,
    WindowObservation, WindowRect,
};
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize};
#[cfg(not(target_os = "macos"))]
use tauri::{PhysicalPosition, PhysicalSize};
use tauri::{AppHandle, Manager, Monitor, Position, Size, Window};

use crate::winlog;

/// 드래그·리사이즈 중 연속 이벤트를 합치고, 최대화·최소화 직후 OS 상태가 정착하기를
/// 기다리는 샘플링 디바운스 간격.
const SAMPLE_DEBOUNCE: Duration = Duration::from_millis(350);

#[cfg(target_os = "macos")]
const COORDINATE_UNIT: CoordinateUnit = CoordinateUnit::Logical;

#[cfg(not(target_os = "macos"))]
const COORDINATE_UNIT: CoordinateUnit = CoordinateUnit::Physical;

struct WorkerSlot {
    sample_at: Option<Instant>,
    pending_write: Option<WindowGeometry>,
    scheduled: u64,
    written: u64,
    closed: bool,
    worker_dead: bool,
}

struct WorkerShared {
    slot: Mutex<WorkerSlot>,
    cond: Condvar,
}

fn lock_slot(shared: &WorkerShared) -> MutexGuard<'_, WorkerSlot> {
    shared.slot.lock().unwrap_or_else(PoisonError::into_inner)
}

struct WorkerDeadGuard<'a> {
    shared: &'a WorkerShared,
}

impl Drop for WorkerDeadGuard<'_> {
    fn drop(&mut self) {
        lock_slot(self.shared).worker_dead = true;
        self.shared.cond.notify_all();
    }
}

/// Tauri managed state — 메인 창 기하의 추적·비동기 저장·종료 flush 를 맡는다.
pub struct WindowState {
    path: PathBuf,
    tracker: Mutex<WindowGeometryTracker>,
    shared: Arc<WorkerShared>,
    worker: Option<thread::JoinHandle<()>>,
}

impl WindowState {
    /// 워커 스레드를 띄워 managed state 를 만든다. 복원 적용과 창 표시는 `app.manage` 뒤
    /// [`Self::restore_and_show`] 에서 한다 (manage-first 불변식).
    pub fn spawn(app: AppHandle, path: PathBuf) -> Self {
        let shared = Arc::new(WorkerShared {
            slot: Mutex::new(WorkerSlot {
                sample_at: None,
                pending_write: None,
                scheduled: 0,
                written: 0,
                closed: false,
                worker_dead: false,
            }),
            cond: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let worker_path = path.clone();
        let worker = match thread::Builder::new()
            .name("mast-window-state".into())
            .spawn(move || worker_loop(app, worker_path, worker_shared))
        {
            Ok(handle) => Some(handle),
            Err(err) => {
                winlog!("window: state worker spawn failed: {err}");
                lock_slot(&shared).worker_dead = true;
                None
            }
        };
        Self {
            path,
            tracker: Mutex::new(WindowGeometryTracker::default()),
            shared,
            worker,
        }
    }

    /// 저장된 `window.json` 을 읽어 메인 창에 적용하고 창을 표시한다.
    ///
    /// 파일이 없거나 손상됐거나 적용 호출이 실패해도 `window.show()` 는 반드시 호출해
    /// `tauri.conf.json` 의 `"visible": false` 때문에 창이 숨겨진 채 남는 일을 막는다.
    pub fn restore_and_show(&self, app: &AppHandle) {
        let Some(window) = app.get_window("main") else {
            winlog!("window: main window not found during restore");
            return;
        };
        match window::load(&self.path, COORDINATE_UNIT) {
            WindowLoadOutcome::Restored(saved) => {
                let (monitors, primary) = read_monitors(&window);
                let plan = window::resolve_restore(&saved, &monitors, primary);
                let applied_normal = match plan.position {
                    Some((x, y)) => WindowRect {
                        x,
                        y,
                        width: plan.size.0,
                        height: plan.size.1,
                    },
                    None => WindowRect {
                        x: saved.rect.x,
                        y: saved.rect.y,
                        width: plan.size.0,
                        height: plan.size.1,
                    },
                };
                *self
                    .tracker
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) =
                    WindowGeometryTracker::from_restored(saved, applied_normal);
                apply_plan_and_show(&window, &plan);
            }
            WindowLoadOutcome::Missing => {
                show_window(&window);
                self.seed_fresh_tracker(&window);
            }
            WindowLoadOutcome::Ignored(reason) => {
                winlog!(
                    "window: ignoring saved geometry at {}: {reason}",
                    self.path.display()
                );
                show_window(&window);
                self.seed_fresh_tracker(&window);
            }
        }
    }

    /// `Moved`·`Resized` 이벤트에서 호출 — 350 ms 뒤 메인 스레드 샘플링을 예약한다.
    pub fn schedule_sample(&self) {
        let mut slot = lock_slot(&self.shared);
        if slot.worker_dead || slot.closed {
            return;
        }
        slot.sample_at = Some(Instant::now() + SAMPLE_DEBOUNCE);
        drop(slot);
        self.shared.cond.notify_all();
    }

    /// `CloseRequested`·`RunEvent::Exit` (메인 스레드)에서 즉시 상태를 읽어 저장을 예약한다.
    pub fn capture_now(&self, window: &Window) {
        {
            let mut slot = lock_slot(&self.shared);
            slot.sample_at = None;
        }
        self.capture_and_enqueue(window);
    }

    /// 디바운스 워커가 메인 스레드로 넘긴 샘플링 진입점.
    fn capture_from_sample(&self, window: &Window) {
        self.capture_and_enqueue(window);
    }

    /// 종료 직전 대기 중인 저장을 디스크에 동기 반영한다 (`persist::Saver::flush` 와 같은 규율).
    pub fn flush(&self) {
        let mut slot = lock_slot(&self.shared);
        if slot.worker_dead {
            return;
        }
        let target = slot.scheduled;
        if slot.written >= target {
            return;
        }
        self.shared.cond.notify_all();
        while slot.written < target {
            if slot.worker_dead {
                winlog!("window: state worker exited before flush completed");
                return;
            }
            slot = self
                .shared
                .cond
                .wait(slot)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn seed_fresh_tracker(&self, window: &Window) {
        let seed = read_observation(window).and_then(|obs| {
            if obs.minimized || obs.fullscreen || obs.maximized {
                None
            } else {
                Some(WindowRect {
                    x: obs.x,
                    y: obs.y,
                    width: obs.width,
                    height: obs.height,
                })
            }
        });
        *self
            .tracker
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = WindowGeometryTracker::new_fresh(seed);
    }

    fn capture_and_enqueue(&self, window: &Window) {
        let Some(obs) = read_observation(window) else {
            return;
        };
        let next = self
            .tracker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(obs);
        let Some(geometry) = next else {
            return;
        };
        let mut slot = lock_slot(&self.shared);
        if slot.worker_dead {
            winlog!("window: state worker is gone; save dropped");
            return;
        }
        slot.scheduled += 1;
        slot.pending_write = Some(geometry);
        drop(slot);
        self.shared.cond.notify_all();
    }
}

impl Drop for WindowState {
    fn drop(&mut self) {
        {
            let mut slot = lock_slot(&self.shared);
            slot.closed = true;
            slot.sample_at = None;
        }
        self.shared.cond.notify_all();
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                winlog!("window: state worker thread panicked");
            }
        }
    }
}

fn worker_loop(app: AppHandle, path: PathBuf, shared: Arc<WorkerShared>) {
    let _dead = WorkerDeadGuard { shared: &shared };
    let mut slot = lock_slot(&shared);
    loop {
        if let Some(geometry) = slot.pending_write.take() {
            let generation = slot.scheduled;
            drop(slot);
            if let Err(err) = window::save_atomic(&path, &geometry) {
                winlog!("window: failed to save {}: {err}", path.display());
            }
            slot = lock_slot(&shared);
            slot.written = generation;
            shared.cond.notify_all();
            continue;
        }
        if slot.closed {
            return;
        }
        if let Some(deadline) = slot.sample_at {
            let now = Instant::now();
            if now >= deadline {
                slot.sample_at = None;
                drop(slot);
                let app_for_main = app.clone();
                if let Err(err) = app.run_on_main_thread(move || {
                    if let (Some(window), Some(state)) = (
                        app_for_main.get_window("main"),
                        app_for_main.try_state::<WindowState>(),
                    ) {
                        state.capture_from_sample(&window);
                    }
                }) {
                    winlog!("window: failed to schedule main-thread sample: {err}");
                }
                slot = lock_slot(&shared);
                continue;
            }
            let timeout = deadline.saturating_duration_since(now);
            slot = shared
                .cond
                .wait_timeout(slot, timeout)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        } else {
            slot = shared
                .cond
                .wait(slot)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn show_window(window: &Window) {
    if let Err(err) = window.show() {
        winlog!("window: show failed: {err}");
    }
}

fn apply_plan_and_show(window: &Window, plan: &RestorePlan) {
    // macOS `NSWindow::setContentSize:` 는 아래쪽 모서리를 고정하고 위쪽을 움직이므로
    // 크기를 먼저 맞춘 뒤 `setFrameTopLeftPoint:`(`set_position`)로 상단 좌표를 놓는다.
    // Windows 는 반대로 `SetWindowPos` 가 좌상단을 고정하고 `set_size` 가 현재 모니터 DPI 의
    // 프레임 두께를 쓰므로 대상 모니터로 `set_position` 한 뒤 `set_size` 를 적용한다.
    #[cfg(target_os = "macos")]
    {
        let (width, height) = plan.size;
        if let Err(err) = window.set_size(Size::Logical(LogicalSize::new(
            f64::from(width),
            f64::from(height),
        ))) {
            winlog!("window: set_size({width}x{height}) failed: {err}");
        }
        if let Some((x, y)) = plan.position {
            if let Err(err) = window.set_position(Position::Logical(LogicalPosition::new(
                f64::from(x),
                f64::from(y),
            ))) {
                winlog!("window: set_position({x}, {y}) failed: {err}");
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Some((x, y)) = plan.position {
            if let Err(err) = window.set_position(Position::Physical(PhysicalPosition::new(x, y))) {
                winlog!("window: set_position({x}, {y}) failed: {err}");
            }
        }
        let (width, height) = plan.size;
        if let Err(err) = window.set_size(Size::Physical(PhysicalSize::new(width, height))) {
            winlog!("window: set_size({width}x{height}) failed: {err}");
        }
    }

    show_window(window);

    if plan.maximized {
        if let Err(err) = window.maximize() {
            winlog!("window: maximize failed: {err}");
        }
    }
}

fn monitor_key(monitor: &Monitor) -> (i32, i32, u32, u32) {
    let pos = monitor.position();
    let size = monitor.size();
    (pos.x, pos.y, size.width, size.height)
}

#[cfg(target_os = "macos")]
fn monitor_work_area(monitor: &Monitor) -> WindowRect {
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let scale = if scale.is_sign_positive() && scale.is_normal() {
        scale
    } else {
        1.0
    };
    let pos = area.position.to_logical::<f64>(scale);
    let size = area.size.to_logical::<f64>(scale);
    WindowRect {
        x: pos.x.round() as i32,
        y: pos.y.round() as i32,
        width: size.width.round().max(0.0) as u32,
        height: size.height.round().max(0.0) as u32,
    }
}

#[cfg(not(target_os = "macos"))]
fn monitor_work_area(monitor: &Monitor) -> WindowRect {
    let area = monitor.work_area();
    WindowRect {
        x: area.position.x,
        y: area.position.y,
        width: area.size.width,
        height: area.size.height,
    }
}

fn read_monitors(window: &Window) -> (Vec<WindowRect>, Option<usize>) {
    let monitors = match window.available_monitors() {
        Ok(monitors) => monitors,
        Err(err) => {
            winlog!("window: available_monitors failed: {err}");
            return (Vec::new(), None);
        }
    };
    let primary_key = window
        .primary_monitor()
        .ok()
        .flatten()
        .map(|monitor| monitor_key(&monitor));
    let primary_index = primary_key.and_then(|key| {
        monitors
            .iter()
            .position(|monitor| monitor_key(monitor) == key)
    });
    let rects = monitors.iter().map(monitor_work_area).collect();
    (rects, primary_index)
}

fn read_observation(window: &Window) -> Option<WindowObservation> {
    let minimized = window.is_minimized().ok()?;
    let fullscreen = window.is_fullscreen().ok()?;
    let maximized = window.is_maximized().ok()?;
    if minimized || fullscreen {
        return Some(WindowObservation {
            unit: COORDINATE_UNIT,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            maximized,
            minimized,
            fullscreen,
        });
    }
    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;

    #[cfg(target_os = "macos")]
    let (x, y, width, height) = {
        let scale = window.scale_factor().ok()?;
        if !scale.is_sign_positive() || !scale.is_normal() {
            return None;
        }
        let pos = pos.to_logical::<f64>(scale);
        let size = size.to_logical::<f64>(scale);
        (
            pos.x.round() as i32,
            pos.y.round() as i32,
            size.width.round().max(0.0) as u32,
            size.height.round().max(0.0) as u32,
        )
    };

    #[cfg(not(target_os = "macos"))]
    let (x, y, width, height) = (pos.x, pos.y, size.width, size.height);

    Some(WindowObservation {
        unit: COORDINATE_UNIT,
        x,
        y,
        width,
        height,
        maximized,
        minimized,
        fullscreen,
    })
}

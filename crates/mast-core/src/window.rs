//! 메인 창 크기·위치·최대화 상태의 영속화, 모니터 보정, 런타임 추적.
//!
//! `state.json`(`AppState`)과 분리된 `<app_data_dir>/window.json` 을 쓴다: 창 이동·리사이즈가
//! `Dispatcher` 락·스냅샷 `revision`·원격 표면에 영향을 주지 않게 하기 위해서다.
//!
//! # 좌표 단위
//!
//! - Windows 는 가상 데스크톱 전체가 물리 픽셀 좌표계이고 `tao` 의 `set_outer_position`·
//!   `set_inner_size` 가 `Physical` 입력을 `scale_factor` 변환 없이 그대로 통과시키므로
//!   [`CoordinateUnit::Physical`] 을 쓴다.
//! - macOS 는 AppKit 가상 데스크톱이 논리 포인트 좌표계이고 `tao` 가 `Logical` 입력을
//!   `scale_factor` 변환 없이 통과시키므로 [`CoordinateUnit::Logical`] 을 쓴다.
//!
//! 서로 다른 DPI 모니터 사이에서 복원할 때도 현재 창의 `scale_factor` 에 휘둘리지 않게
//! 파일에 단위를 함께 기록하고, 플랫폼이 기대하는 단위와 다르면 복원을 건너뛴다.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// 현재 `window.json` 포맷 버전.
pub const WINDOW_STATE_VERSION: u32 = 1;

/// 허용하는 최소·최대 클라이언트(inner) 크기.
///
/// 0×0(최소화)이나 비정상적으로 작거나 큰 손상 값을 걸러 낸다.
pub const MIN_WINDOW_WIDTH: u32 = 320;
pub const MIN_WINDOW_HEIGHT: u32 = 240;
pub const MAX_WINDOW_DIMENSION: u32 = 32_768;

/// 타이틀바를 마우스로 잡을 수 있다고 보는 최소 가시 폭·높이.
pub const MIN_VISIBLE_TITLEBAR_WIDTH: u32 = 100;
pub const MIN_VISIBLE_TITLEBAR_HEIGHT: u32 = 32;

/// 저장된 좌표·크기의 단위.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CoordinateUnit {
    Physical,
    Logical,
}

/// 사각형 기하 — 창(`outer_position` + `inner_size`)과 모니터 `work_area` 모두 이 타입을 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// 디스크에 저장하는 메인 창 기하.
///
/// `rect` 는 항상 **일반(비최대화·비최소화·비전체화면)** 상태의 위치·크기다. `maximized` 가
/// 참이면 부팅 시 `rect` 를 먼저 적용한 뒤 최대화해, 사용자가 최대화를 풀었을 때 원래 크기·
/// 위치로 돌아오게 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowGeometry {
    pub unit: CoordinateUnit,
    pub rect: WindowRect,
    pub maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedWindowGeometry {
    version: u32,
    unit: CoordinateUnit,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
}

/// [`load`] 의 결과.
///
/// `state.json` 과 달리 창 기하는 사용자 데이터가 아니므로 손상·미지원 파일을 별도 백업으로
/// 옮기지 않고 사유만 보고한 뒤 기본 크기로 시작한다. 다음 정상 저장이 파일을 덮어쓴다.
#[derive(Debug, PartialEq, Eq)]
pub enum WindowLoadOutcome {
    Restored(WindowGeometry),
    Missing,
    Ignored(String),
}

/// [`resolve_restore`] 가 산출한 복원 계획.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestorePlan {
    /// 적용할 `outer_position`. 모니터 목록을 얻지 못했을 때만 `None` (OS 기본 배치 유지).
    pub position: Option<(i32, i32)>,
    /// 적용할 `inner_size`.
    pub size: (u32, u32),
    pub maximized: bool,
}

/// OS 창에서 한 번 읽어 온 현재 상태 스냅샷.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowObservation {
    pub unit: CoordinateUnit,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub minimized: bool,
    pub fullscreen: bool,
}

/// 클라이언트 크기가 저장·복원에 유효한 범위인지 확인한다.
pub fn is_valid_size(width: u32, height: u32) -> bool {
    (MIN_WINDOW_WIDTH..=MAX_WINDOW_DIMENSION).contains(&width)
        && (MIN_WINDOW_HEIGHT..=MAX_WINDOW_DIMENSION).contains(&height)
}

/// `path` 에서 창 기하를 읽고 버전·좌표 단위·크기 범위를 검증한다.
pub fn load(path: &Path, expected_unit: CoordinateUnit) -> WindowLoadOutcome {
    sweep_stale_tmp(path);
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return WindowLoadOutcome::Missing,
        Err(err) => return WindowLoadOutcome::Ignored(format!("read failed: {err}")),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(err) => return WindowLoadOutcome::Ignored(format!("JSON parse failed: {err}")),
    };
    match value.get("version").and_then(|v| v.as_u64()) {
        None => {
            return WindowLoadOutcome::Ignored("missing or non-numeric `version` field".into());
        }
        Some(found) if found != u64::from(WINDOW_STATE_VERSION) => {
            return WindowLoadOutcome::Ignored(format!(
                "unsupported version {found} (expected {WINDOW_STATE_VERSION})"
            ));
        }
        Some(_) => {}
    }
    let persisted: PersistedWindowGeometry = match serde_json::from_value(value) {
        Ok(persisted) => persisted,
        Err(err) => return WindowLoadOutcome::Ignored(format!("deserialize failed: {err}")),
    };
    if persisted.unit != expected_unit {
        return WindowLoadOutcome::Ignored(format!(
            "coordinate unit mismatch (found {:?}, expected {:?})",
            persisted.unit, expected_unit
        ));
    }
    if !is_valid_size(persisted.width, persisted.height) {
        return WindowLoadOutcome::Ignored(format!(
            "window size {}x{} out of range ({MIN_WINDOW_WIDTH}..={MAX_WINDOW_DIMENSION} x {MIN_WINDOW_HEIGHT}..={MAX_WINDOW_DIMENSION})",
            persisted.width, persisted.height
        ));
    }
    WindowLoadOutcome::Restored(WindowGeometry {
        unit: persisted.unit,
        rect: WindowRect {
            x: persisted.x,
            y: persisted.y,
            width: persisted.width,
            height: persisted.height,
        },
        maximized: persisted.maximized,
    })
}

/// 창 기하를 `path` 에 원자적으로 저장한다 (같은 디렉터리 `.tmp-<pid>` + `sync_all` + `rename`).
pub fn save_atomic(path: &Path, geometry: &WindowGeometry) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let persisted = PersistedWindowGeometry {
        version: WINDOW_STATE_VERSION,
        unit: geometry.unit,
        x: geometry.rect.x,
        y: geometry.rect.y,
        width: geometry.rect.width,
        height: geometry.rect.height,
        maximized: geometry.maximized,
    };
    let json = serde_json::to_vec_pretty(&persisted)?;
    let mut tmp_name = path
        .file_name()
        .map(OsString::from)
        .unwrap_or_else(|| OsString::from("window.json"));
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

fn sweep_stale_tmp(path: &Path) {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let prefix = format!("{name}.tmp-");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let entry_name = entry.file_name();
        if entry_name.to_str().is_some_and(|n| n.starts_with(&prefix)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 저장된 기하를 현재 모니터의 `work_area` 목록에 맞춰 복원 계획으로 변환한다.
///
/// - `monitors` 는 `geometry.unit` 과 같은 단위의 모니터 작업 영역 목록이다.
/// - 타이틀바가 어느 모니터에서도 잡힐 수 있으면 원래 위치를 1px 도 건드리지 않는다
///   (Windows 에서 왼쪽 끝에 붙은 창의 그림자 여백 `x = -7..-8` 도 그대로 유지된다).
/// - 창이 대상 모니터보다 크면 그 모니터 작업 영역 크기로 줄이고, 축소 뒤에도 타이틀바가
///   보이지 않으면 가로 위치만 대상 모니터 안으로 당긴다.
/// - 어떤 모니터에서도 타이틀바를 잡을 수 없으면(보조 모니터 분리 등) 기본 모니터 작업
///   영역의 중앙에 배치한다.
/// - 유효한 모니터 정보가 없으면 저장된 크기만 적용하고 위치는 OS 기본에 맡긴다.
pub fn resolve_restore(
    geometry: &WindowGeometry,
    monitors: &[WindowRect],
    primary_index: Option<usize>,
) -> RestorePlan {
    let saved = geometry.rect;
    let valid_monitors: Vec<(usize, WindowRect)> = monitors
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, m)| m.width > 0 && m.height > 0)
        .collect();

    if valid_monitors.is_empty() {
        return RestorePlan {
            position: None,
            size: (saved.width, saved.height),
            maximized: geometry.maximized,
        };
    }

    let mut best: Option<(WindowRect, i64, i64)> = None;
    for &(_, monitor) in &valid_monitors {
        if !titlebar_visible_on(saved, monitor) {
            continue;
        }
        let overlap_x = axis_overlap(saved.x, saved.width, monitor.x, monitor.width);
        let overlap_y = axis_overlap(saved.y, saved.height, monitor.y, monitor.height);
        let area = overlap_x.saturating_mul(overlap_y);
        let better = match best {
            None => true,
            Some((_, best_area, best_x)) => (area, overlap_x) > (best_area, best_x),
        };
        if better {
            best = Some((monitor, area, overlap_x));
        }
    }

    if let Some((target, _, _)) = best {
        let width = saved.width.min(target.width);
        let height = saved.height.min(target.height);
        let resized = WindowRect {
            x: saved.x,
            y: saved.y,
            width,
            height,
        };
        let x = if titlebar_visible_on(resized, target) {
            saved.x
        } else {
            let max_x = i64::from(target.x) + i64::from(target.width - width);
            i64::from(saved.x)
                .clamp(i64::from(target.x), max_x)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        return RestorePlan {
            position: Some((x, saved.y)),
            size: (width, height),
            maximized: geometry.maximized,
        };
    }

    let fallback = primary_index
        .and_then(|idx| monitors.get(idx).copied())
        .filter(|m| m.width > 0 && m.height > 0)
        .unwrap_or(valid_monitors[0].1);
    let width = saved.width.min(fallback.width);
    let height = saved.height.min(fallback.height);
    let x = (i64::from(fallback.x) + i64::from(fallback.width - width) / 2)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let y = (i64::from(fallback.y) + i64::from(fallback.height - height) / 2)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    RestorePlan {
        position: Some((x, y)),
        size: (width, height),
        maximized: geometry.maximized,
    }
}

fn axis_overlap(a_start: i32, a_len: u32, b_start: i32, b_len: u32) -> i64 {
    let a0 = i64::from(a_start);
    let a1 = a0 + i64::from(a_len);
    let b0 = i64::from(b_start);
    let b1 = b0 + i64::from(b_len);
    (a1.min(b1) - a0.max(b0)).max(0)
}

fn titlebar_visible_on(rect: WindowRect, monitor: WindowRect) -> bool {
    let overlap_x = axis_overlap(rect.x, rect.width, monitor.x, monitor.width);
    let need_x = i64::from(
        rect.width
            .min(MIN_VISIBLE_TITLEBAR_WIDTH)
            .min(monitor.width),
    );
    let need_y = i64::from(MIN_VISIBLE_TITLEBAR_HEIGHT.min(monitor.height));
    let top = i64::from(rect.y);
    let mon_top = i64::from(monitor.y);
    let mon_bottom = mon_top + i64::from(monitor.height);
    overlap_x >= need_x && top >= mon_top && top <= mon_bottom - need_y
}

/// 런타임 창 상태 추적기.
///
/// 최소화·전체화면은 무시하고, 최대화 중에는 직전 일반 상태의 위치·크기를 보존하면서
/// `maximized` 플래그만 갱신한다. 마지막으로 디스크에 반영된(또는 디스크에서 읽은) 값과
/// 같으면 `None` 을 돌려 불필요한 디스크 쓰기를 막는다.
#[derive(Debug, Default)]
pub struct WindowGeometryTracker {
    normal: Option<WindowRect>,
    last_persisted: Option<WindowGeometry>,
}

impl WindowGeometryTracker {
    /// 디스크에서 복원한 상태로 추적기를 초기화한다.
    ///
    /// `applied_normal` 은 모니터 보정 뒤 실제로 창에 적용한 일반 사각형이다: 보정이 없었다면
    /// `persisted.rect` 와 같고, 오프스크린 보정이 일어났다면 다음 샘플링이 보정된 값을 디스크에
    /// 기록하도록 `last_persisted` 와 구분해 보관한다.
    pub fn from_restored(persisted: WindowGeometry, applied_normal: WindowRect) -> Self {
        Self {
            normal: is_valid_size(applied_normal.width, applied_normal.height)
                .then_some(applied_normal)
                .or(Some(persisted.rect)),
            last_persisted: Some(persisted),
        }
    }

    /// 저장 파일이 없거나 무시된 부팅의 추적기. 첫 최대화 전에 일반 크기를 잃지 않도록
    /// OS 가 배치한 초기 위치·크기를 `seed_normal` 로 넘길 수 있다.
    pub fn new_fresh(seed_normal: Option<WindowRect>) -> Self {
        Self {
            normal: seed_normal.filter(|r| is_valid_size(r.width, r.height)),
            last_persisted: None,
        }
    }

    /// 현재 창 관찰값을 반영하고, 디스크에 저장할 새 상태가 생겼을 때만 `Some` 을 반환한다.
    pub fn observe(&mut self, obs: WindowObservation) -> Option<WindowGeometry> {
        if obs.minimized || obs.fullscreen {
            return None;
        }
        let next = if obs.maximized {
            let rect = self.normal?;
            WindowGeometry {
                unit: obs.unit,
                rect,
                maximized: true,
            }
        } else {
            if !is_valid_size(obs.width, obs.height) {
                return None;
            }
            let rect = WindowRect {
                x: obs.x,
                y: obs.y,
                width: obs.width,
                height: obs.height,
            };
            self.normal = Some(rect);
            WindowGeometry {
                unit: obs.unit,
                rect,
                maximized: false,
            }
        };
        if self.last_persisted == Some(next) {
            return None;
        }
        self.last_persisted = Some(next);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> WindowRect {
        WindowRect {
            x,
            y,
            width,
            height,
        }
    }

    fn geom(unit: CoordinateUnit, r: WindowRect, maximized: bool) -> WindowGeometry {
        WindowGeometry {
            unit,
            rect: r,
            maximized,
        }
    }

    #[test]
    fn save_and_load_round_trips_both_units_and_negative_coordinates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/window.json");

        let windows = geom(CoordinateUnit::Physical, rect(-1400, 120, 1360, 880), true);
        save_atomic(&path, &windows).unwrap();
        assert_eq!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Restored(windows)
        );

        let macos = geom(CoordinateUnit::Logical, rect(40, 37, 1280, 800), false);
        save_atomic(&path, &macos).unwrap();
        assert_eq!(
            load(&path, CoordinateUnit::Logical),
            WindowLoadOutcome::Restored(macos)
        );
    }

    #[test]
    fn load_handles_missing_corrupt_version_unit_and_size_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");

        assert_eq!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Missing
        );

        fs::write(&path, "{not json").unwrap();
        assert!(matches!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Ignored(_)
        ));

        fs::write(
            &path,
            r#"{"version": 99, "unit": "physical", "x": 0, "y": 0, "width": 1150, "height": 780, "maximized": false}"#,
        )
        .unwrap();
        assert!(matches!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Ignored(msg) if msg.contains("unsupported version 99")
        ));

        fs::write(
            &path,
            r#"{"version": 1, "unit": "logical", "x": 0, "y": 0, "width": 1150, "height": 780, "maximized": false}"#,
        )
        .unwrap();
        assert!(matches!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Ignored(msg) if msg.contains("coordinate unit mismatch")
        ));

        for (w, h) in [(0, 0), (319, 780), (1150, 239), (40_000, 780)] {
            fs::write(
                &path,
                format!(
                    r#"{{"version": 1, "unit": "physical", "x": 0, "y": 0, "width": {w}, "height": {h}, "maximized": false}}"#
                ),
            )
            .unwrap();
            assert!(
                matches!(
                    load(&path, CoordinateUnit::Physical),
                    WindowLoadOutcome::Ignored(msg) if msg.contains("out of range")
                ),
                "size {w}x{h} should be rejected"
            );
        }
    }

    #[test]
    fn load_sweeps_stale_tmp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        let stale = dir.path().join("window.json.tmp-99999");
        let sibling = dir.path().join("state.json.tmp-99999");
        fs::write(&stale, "partial").unwrap();
        fs::write(&sibling, "keep").unwrap();

        assert_eq!(
            load(&path, CoordinateUnit::Physical),
            WindowLoadOutcome::Missing
        );
        assert!(!stale.exists());
        assert!(sibling.exists());
    }

    #[test]
    fn resolve_restore_keeps_exact_position_and_size_when_titlebar_is_visible() {
        let monitors = [rect(0, 0, 1920, 1040)];
        let saved = geom(CoordinateUnit::Physical, rect(120, 80, 1400, 900), false);
        assert_eq!(
            resolve_restore(&saved, &monitors, Some(0)),
            RestorePlan {
                position: Some((120, 80)),
                size: (1400, 900),
                maximized: false,
            }
        );

        // Windows 왼쪽 끝 그림자 여백(x = -8)도 밀어내지 않고 그대로 복원한다.
        let snapped_left = geom(CoordinateUnit::Physical, rect(-8, 0, 960, 1000), false);
        assert_eq!(
            resolve_restore(&snapped_left, &monitors, Some(0)),
            RestorePlan {
                position: Some((-8, 0)),
                size: (960, 1000),
                maximized: false,
            }
        );
    }

    #[test]
    fn resolve_restore_supports_negative_and_straddling_multi_monitor_positions() {
        let monitors = [rect(-1920, 0, 1920, 1040), rect(0, 0, 2560, 1400)];

        let on_left = geom(CoordinateUnit::Physical, rect(-1500, 100, 1200, 800), true);
        assert_eq!(
            resolve_restore(&on_left, &monitors, Some(1)),
            RestorePlan {
                position: Some((-1500, 100)),
                size: (1200, 800),
                maximized: true,
            }
        );

        let straddling = geom(CoordinateUnit::Physical, rect(-400, 60, 1000, 700), false);
        assert_eq!(
            resolve_restore(&straddling, &monitors, Some(1)),
            RestorePlan {
                position: Some((-400, 60)),
                size: (1000, 700),
                maximized: false,
            }
        );
    }

    #[test]
    fn resolve_restore_centers_offscreen_window_on_primary_monitor() {
        let monitors = [rect(-1920, 0, 1920, 1040), rect(0, 0, 1920, 1040)];
        // 분리된 오른쪽 세 번째 모니터에 있던 창
        let detached = geom(CoordinateUnit::Physical, rect(2100, 120, 1200, 800), false);
        assert_eq!(
            resolve_restore(&detached, &monitors, Some(1)),
            RestorePlan {
                position: Some((360, 120)),
                size: (1200, 800),
                maximized: false,
            }
        );

        // 메뉴바·상단 위로 타이틀바가 숨은 창
        let above_top = geom(CoordinateUnit::Logical, rect(100, 5, 1150, 780), false);
        let mac_monitors = [rect(0, 37, 1512, 945)];
        assert_eq!(
            resolve_restore(&above_top, &mac_monitors, Some(0)),
            RestorePlan {
                position: Some((181, 119)),
                size: (1150, 780),
                maximized: false,
            }
        );

        // 하단 작업표시줄 아래로 타이틀바가 내려간 창
        let below_bottom = geom(CoordinateUnit::Physical, rect(100, 1030, 1150, 780), false);
        assert_eq!(
            resolve_restore(&below_bottom, &[rect(0, 0, 1920, 1040)], Some(0)),
            RestorePlan {
                position: Some((385, 130)),
                size: (1150, 780),
                maximized: false,
            }
        );
    }

    #[test]
    fn resolve_restore_clamps_oversized_window_to_monitor_work_area() {
        let monitors = [rect(0, 0, 1920, 1040)];
        let huge = geom(CoordinateUnit::Physical, rect(40, 20, 2500, 1400), false);
        assert_eq!(
            resolve_restore(&huge, &monitors, Some(0)),
            RestorePlan {
                position: Some((40, 20)),
                size: (1920, 1040),
                maximized: false,
            }
        );

        // 크기를 줄인 뒤에는 왼쪽에 걸쳐 있던 창이 화면 밖으로 밀리지 않도록 x 도 보정한다.
        let huge_left = geom(CoordinateUnit::Physical, rect(-2000, 20, 2500, 1400), false);
        assert_eq!(
            resolve_restore(&huge_left, &monitors, Some(0)),
            RestorePlan {
                position: Some((0, 20)),
                size: (1920, 1040),
                maximized: false,
            }
        );
    }

    #[test]
    fn resolve_restore_falls_back_to_size_only_when_monitors_are_unavailable() {
        let saved = geom(CoordinateUnit::Physical, rect(100, 100, 1400, 900), true);
        assert_eq!(
            resolve_restore(&saved, &[], None),
            RestorePlan {
                position: None,
                size: (1400, 900),
                maximized: true,
            }
        );
    }

    #[test]
    fn tracker_preserves_normal_rect_across_maximize_minimize_and_fullscreen() {
        let mut tracker = WindowGeometryTracker::new_fresh(Some(rect(100, 80, 1150, 780)));

        // 일반 리사이즈
        let resized = tracker.observe(WindowObservation {
            unit: CoordinateUnit::Physical,
            x: 120,
            y: 90,
            width: 1440,
            height: 920,
            maximized: false,
            minimized: false,
            fullscreen: false,
        });
        assert_eq!(
            resized,
            Some(geom(
                CoordinateUnit::Physical,
                rect(120, 90, 1440, 920),
                false
            ))
        );

        // 같은 값 반복은 저장하지 않는다.
        assert_eq!(
            tracker.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: 120,
                y: 90,
                width: 1440,
                height: 920,
                maximized: false,
                minimized: false,
                fullscreen: false,
            }),
            None
        );

        // 최대화 시 모니터 전체 크기가 아니라 직전 일반 위치·크기를 유지한 채 maximized 만 true.
        let maximized = tracker.observe(WindowObservation {
            unit: CoordinateUnit::Physical,
            x: -8,
            y: -8,
            width: 1920,
            height: 1040,
            maximized: true,
            minimized: false,
            fullscreen: false,
        });
        assert_eq!(
            maximized,
            Some(geom(
                CoordinateUnit::Physical,
                rect(120, 90, 1440, 920),
                true
            ))
        );

        // 최소화(0x0, -32000)는 완전히 무시한다.
        assert_eq!(
            tracker.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: -32000,
                y: -32000,
                width: 0,
                height: 0,
                maximized: false,
                minimized: true,
                fullscreen: false,
            }),
            None
        );

        // 전체화면도 일반 기하를 덮어쓰지 않는다.
        assert_eq!(
            tracker.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                maximized: false,
                minimized: false,
                fullscreen: true,
            }),
            None
        );

        // 최대화 해제 시 일반 상태와 새 위치·크기를 저장한다.
        let unmaximized = tracker.observe(WindowObservation {
            unit: CoordinateUnit::Physical,
            x: 120,
            y: 90,
            width: 1440,
            height: 920,
            maximized: false,
            minimized: false,
            fullscreen: false,
        });
        assert_eq!(
            unmaximized,
            Some(geom(
                CoordinateUnit::Physical,
                rect(120, 90, 1440, 920),
                false
            ))
        );
    }

    #[test]
    fn tracker_from_restored_skips_redundant_writes_and_persists_clamped_normal() {
        let saved = geom(CoordinateUnit::Physical, rect(120, 90, 1440, 920), true);
        let mut exact = WindowGeometryTracker::from_restored(saved, saved.rect);
        assert_eq!(
            exact.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: -8,
                y: -8,
                width: 1920,
                height: 1040,
                maximized: true,
                minimized: false,
                fullscreen: false,
            }),
            None
        );

        // 오프스크린에서 보정되어 복원된 최대화 창은 보정된 일반 좌표를 기록한다.
        let offscreen = geom(CoordinateUnit::Physical, rect(2100, 90, 1440, 920), true);
        let clamped = rect(240, 60, 1440, 920);
        let mut adjusted = WindowGeometryTracker::from_restored(offscreen, clamped);
        assert_eq!(
            adjusted.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: -8,
                y: -8,
                width: 1920,
                height: 1040,
                maximized: true,
                minimized: false,
                fullscreen: false,
            }),
            Some(geom(CoordinateUnit::Physical, clamped, true))
        );
    }

    #[test]
    fn tracker_first_run_maximize_uses_seeded_default_normal_rect() {
        let seed = rect(200, 100, 1150, 780);
        let mut tracker = WindowGeometryTracker::new_fresh(Some(seed));
        assert_eq!(
            tracker.observe(WindowObservation {
                unit: CoordinateUnit::Physical,
                x: -8,
                y: -8,
                width: 1920,
                height: 1040,
                maximized: true,
                minimized: false,
                fullscreen: false,
            }),
            Some(geom(CoordinateUnit::Physical, seed, true))
        );
    }
}

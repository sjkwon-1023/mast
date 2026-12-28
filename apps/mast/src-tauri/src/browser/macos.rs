//! 내장 브라우저의 WKWebView 대응 — `windows.rs` 가 WebView2·CDP 로 하는 일을 WebKit 공개
//! API 로 채운다. 모든 WebKit 호출은 `with_webview` 로 메인 스레드에서 하고, 호출한 blocking
//! 스레드는 완료 블록의 응답을 상한 안에서 기다린다.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::mpsc::SyncSender;
use std::sync::{Mutex, MutexGuard, Once, OnceLock};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, NSObjectProtocol, Sel};
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventMask, NSEventModifierFlags,
    NSEventType, NSImage, NSView,
};
use objc2_foundation::{
    NSDataBase64EncodingOptions, NSDictionary, NSError, NSOperatingSystemVersion, NSPoint,
    NSProcessInfo, NSString,
};
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Webview};

use super::{activate_pane, error, event, native, unsupported_key, Result};
use crate::winlog;

const NATIVE_WAIT: Duration = Duration::from_secs(10);

/// `NSURLErrorCancelled` — 멈춤·새 탐색으로 앞선 탐색이 취소됐다.
const URL_ERROR_CANCELLED: isize = -999;
/// `WebKitErrorFrameLoadInterruptedByPolicyChange` — `on_navigation` 거부나 다운로드 전환이
/// 끊은 탐색. 그 경로가 이미 사용자 문구를 남겼다.
const FRAME_LOAD_INTERRUPTED: isize = 102;

static APP: OnceLock<AppHandle> = OnceLock::new();
static HOOKS: Once = Once::new();

/// 브라우저 WKWebView 포인터 → 탭. wry 의 탐색 델리게이트와 AppKit 키 모니터는 뷰
/// 포인터만 넘기므로 여기서 탭을 찾는다. 메인 UI 웹뷰는 등록하지 않는다.
fn views() -> MutexGuard<'static, HashMap<usize, u64>> {
    static VIEWS: OnceLock<Mutex<HashMap<usize, u64>>> = OnceLock::new();
    VIEWS.get_or_init(Default::default).lock().unwrap()
}

/// 영속 `WKWebsiteDataStore(forIdentifier:)` 는 macOS 14 부터다.
pub(super) fn persistent_stores_available() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
        majorVersion: 14,
        minorVersion: 0,
        patchVersion: 0,
    })
}

/// 워크스페이스 ID 에서 만든 고정 저장소 식별자 — 재시작해도 같은 워크스페이스는 같은
/// 쿠키·저장소를 다시 쓴다.
pub(super) fn data_store_id(workspace: u64) -> [u8; 16] {
    let mut id = [0; 16];
    id[..8].copy_from_slice(b"mastbrws");
    id[8..].copy_from_slice(&workspace.to_be_bytes());
    id
}

fn on_main<T: Send + 'static>(
    view: &Webview,
    what: &'static str,
    timeout: Duration,
    run: impl FnOnce(&WKWebView, SyncSender<Result<T>>) + Send + 'static,
) -> Result<T> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    view.with_webview(move |platform| {
        // SAFETY: with_webview 는 메인 스레드에서 살아 있는 WKWebView 를 넘긴다.
        let webview = unsafe { &*platform.inner().cast::<WKWebView>() };
        run(webview, tx);
    })
    .map_err(native)?;
    rx.recv_timeout(timeout)
        .map_err(|_| error("timeout", format!("WebKit did not respond to {what}")))?
}

/// WebKit 은 델리게이트를 붙이는 순간 응답하는 메서드를 캐시한다. 그래서 탐색 실패
/// 메서드는 첫 브라우저 웹뷰를 만들기 **전에**, 같은 델리게이트 클래스를 쓰는 메인
/// 웹뷰에서 추가한다.
pub(super) fn prepare(app: &AppHandle, timeout: Duration) -> Result<()> {
    let _ = APP.set(app.clone());
    if HOOKS.is_completed() {
        return Ok(());
    }
    let main = app
        .get_webview("main")
        .ok_or_else(|| error("not_found", "Main window is unavailable"))?;
    on_main(&main, "the browser setup", timeout, |webview, done| {
        HOOKS.call_once(|| install_hooks(webview));
        let _ = done.try_send(Ok(()));
    })
}

/// 메인 UI 페이지의 왼쪽 위가 창 콘텐츠 뷰에서 떨어진 거리 — 프론트 좌표를 자식 웹뷰
/// 좌표로 옮기는 보정값. macOS 26 은 메인 웹뷰가 타이틀바 밑까지 창 전체를 덮고, WebKit 이
/// 가려지는 높이를 `obscuredContentInsets` 로 잡아 페이지를 그만큼 내려 그린다. 이를 빼면
/// 페이지가 타이틀바 높이만큼 위로 올라가 툴바를 덮는다.
pub(super) fn ui_origin(app: &AppHandle, timeout: Duration) -> Result<(f64, f64)> {
    let main = app
        .get_webview("main")
        .ok_or_else(|| error("not_found", "Main window is unavailable"))?;
    on_main(&main, "the layout query", timeout, |webview, done| {
        let frame = webview.frame();
        // SAFETY: 메인 스레드에서 뷰 계층을 읽는다.
        let origin = match unsafe { webview.superview() } {
            Some(parent) if !parent.isFlipped() => (
                frame.origin.x,
                parent.frame().size.height - frame.origin.y - frame.size.height,
            ),
            _ => (frame.origin.x, frame.origin.y),
        };
        // macOS 26 에 생긴 메서드라 이전 OS 에서는 부르지 않는다(보낼 곳이 없으면 예외다).
        let (left, top) = if webview.respondsToSelector(sel!(obscuredContentInsets)) {
            // SAFETY: 메인 스레드이고 응답하는 것을 확인했다.
            let insets = unsafe { webview.obscuredContentInsets() };
            (insets.left, insets.top)
        } else {
            (0.0, 0.0)
        };
        let _ = done.try_send(Ok((origin.0 + left, origin.1 + top)));
    })
}

pub(super) fn configure(
    _app: &AppHandle,
    tab: u64,
    view: &Webview,
    timeout: Duration,
) -> Result<()> {
    on_main(view, "the browser setup", timeout, move |webview, done| {
        views().insert(webview as *const WKWebView as usize, tab);
        let _ = done.try_send(Ok(()));
    })
}

pub(super) fn release(view: &Webview) {
    let _ = view.with_webview(|platform| {
        views().remove(&(platform.inner() as usize));
    });
}

/// 숨긴 WKWebView 의 타이머·렌더링 억제는 WebKit 이 한다. WebView2 의 `TrySuspend` 같은
/// 공개 API 는 없다.
pub(super) fn suspend(_view: &Webview, _visible: bool) -> Result<()> {
    Ok(())
}

pub(super) fn set_surface_bounds(
    app: &AppHandle,
    view: &Webview,
    bounds: super::Bounds,
    timeout: Duration,
) -> Result<()> {
    let origin = ui_origin(app, timeout)?;
    // 위치와 크기를 한 번에 준다 — macOS 는 아래 모서리가 원점이라 위치와 크기를 나누면 프레임 계산이 흔들린다.
    view.set_bounds(tauri::Rect {
        position: tauri::LogicalPosition::new(bounds.x + origin.0, bounds.y + origin.1).into(),
        size: tauri::LogicalSize::new(bounds.width, bounds.height).into(),
    })
    .map_err(native)
}

pub(super) fn capture_resize(
    app: &AppHandle,
    view: &Webview,
    width: u32,
    height: u32,
    timeout: Duration,
) -> Result<()> {
    set_surface_bounds(
        app,
        view,
        super::Bounds {
            x: -20000.0,
            y: -20000.0,
            width: f64::from(width),
            height: f64::from(height),
        },
        timeout,
    )
}

pub(super) fn clear_capture_size(_view: &Webview, _timeout: Duration) -> Result<()> {
    Ok(())
}

pub(super) fn evaluate(view: &Webview, expression: &str, timeout: Duration) -> Result<Value> {
    let script = format!("JSON.stringify({expression})");
    let text = on_main(view, "a page script", timeout, move |webview, done| {
        let handler = RcBlock::new(move |result: *mut AnyObject, failure: *mut NSError| {
            // SAFETY: WebKit 이 완료 블록 동안 살아 있는 결과·오류를 넘긴다.
            let outcome = match unsafe { (result.as_ref(), failure.as_ref()) } {
                (_, Some(failure)) => Err(error(
                    "browser_error",
                    format!(
                        "Page script failed or navigation replaced its document ({})",
                        failure.localizedDescription()
                    ),
                )),
                (Some(result), None) => Ok(result.downcast_ref::<NSString>().map(|s| s.to_string())),
                (None, None) => Ok(None),
            };
            let _ = done.try_send(outcome);
        });
        // SAFETY: 메인 스레드이고 블록은 WebKit 이 복사해 보관한다.
        unsafe {
            webview.evaluateJavaScript_completionHandler(&NSString::from_str(&script), Some(&handler))
        };
    })?;
    match text {
        Some(text) => serde_json::from_str(&text).map_err(native),
        None => Ok(Value::Null),
    }
}

pub(super) fn evaluate_agent(
    view: &Webview,
    expression: &str,
    timeout: Duration,
    may_submit: impl Fn() -> bool + Send + 'static,
    completed: impl FnOnce() + Send + 'static,
) -> Result<Value> {
    use objc2_web_kit::WKContentWorld;

    let text = include_str!("../browser-eval.js")
        .replace("__MAST_EVAL_EXPRESSION__", &format!("\n{expression}\n"));
    let completed = std::sync::Arc::new(Mutex::new(Some(
        Box::new(completed) as Box<dyn FnOnce() + Send>
    )));
    on_main(
        view,
        "an agent page script",
        timeout,
        move |webview, done| {
            let finish_without_submission = || {
                let completed = completed.lock().unwrap().take();
                if let Some(completed) = completed {
                    completed();
                }
            };
            let selector =
                sel!(callAsyncJavaScript:arguments:inFrame:inContentWorld:completionHandler:);
            if !webview.respondsToSelector(selector) {
                finish_without_submission();
                let _ = done.try_send(Err(error(
                    "not_supported",
                    "JavaScript evaluation is unavailable on this macOS version",
                )));
                return;
            }
            let Some(mtm) = MainThreadMarker::new() else {
                finish_without_submission();
                let _ = done.try_send(Err(error(
                    "not_supported",
                    "JavaScript evaluation requires the main thread",
                )));
                return;
            };
            let callback_completed = completed.clone();
            let callback_done = done.clone();
            let handler = RcBlock::new(move |result: *mut AnyObject, failure: *mut NSError| {
                let completed = callback_completed.lock().unwrap().take();
                if let Some(completed) = completed {
                    completed();
                }
                // SAFETY: WebKit 이 완료 블록 동안 살아 있는 결과·오류를 넘긴다.
                let outcome = match unsafe { (result.as_ref(), failure.as_ref()) } {
                    (_, Some(failure)) => {
                        let key = NSString::from_str("WKJavaScriptExceptionMessage");
                        let message = failure
                            .userInfo()
                            .objectForKey(&key)
                            .and_then(|value| {
                                value.downcast_ref::<NSString>().map(NSString::to_string)
                            })
                            .unwrap_or_else(|| failure.localizedDescription().to_string());
                        Err(error("script_error", message))
                    }
                    (Some(result), None) => result
                        .downcast_ref::<NSString>()
                        .map(|text| super::parse_eval_envelope(&text.to_string()))
                        .unwrap_or_else(|| Err(native("WebKit returned no eval result"))),
                    (None, None) => Err(native("WebKit returned no eval result")),
                };
                let _ = callback_done.try_send(outcome);
            });
            let content_world = unsafe { WKContentWorld::pageWorld(mtm) };
            if !may_submit() {
                finish_without_submission();
                let _ = done.try_send(Err(error("timeout", "Browser eval deadline expired")));
                return;
            }
            // SAFETY: 메인 스레드이고 pageWorld 에서 최상위 문서의 함수 본문을 실행한다.
            unsafe {
                webview.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&text),
                    None,
                    None,
                    &content_world,
                    Some(&handler),
                );
            }
        },
    )
}

pub(super) fn stop(view: &Webview) -> Result<Value> {
    on_main(view, "stop", NATIVE_WAIT, |webview, done| {
        // SAFETY: 메인 스레드에서의 WKWebView 호출이다.
        unsafe { webview.stopLoading() };
        let _ = done.try_send(Ok(json!({})));
    })
}

pub(super) fn history(view: &Webview, back: bool) -> Result<Value> {
    on_main(
        view,
        "history navigation",
        NATIVE_WAIT,
        move |webview, done| {
            // SAFETY: 메인 스레드에서의 WKWebView 호출이다.
            let moved = unsafe {
                if back {
                    webview.canGoBack().then(|| webview.goBack())
                } else {
                    webview.canGoForward().then(|| webview.goForward())
                }
            };
            let _ = done.try_send(match moved {
                Some(_) => Ok(json!({})),
                None => Err(error("not_found", "No history entry")),
            });
        },
    )
}

pub(super) fn screenshot(view: &Webview) -> Result<Value> {
    screenshot_with_timeout(view, NATIVE_WAIT)
}

pub(super) fn screenshot_with_timeout(view: &Webview, timeout: Duration) -> Result<Value> {
    on_main(view, "the screenshot", timeout, |webview, done| {
        let handler = RcBlock::new(move |image: *mut NSImage, failure: *mut NSError| {
            // SAFETY: WebKit 이 완료 블록 동안 살아 있는 이미지·오류를 넘긴다.
            let _ = done.try_send(unsafe { png(image.as_ref(), failure.as_ref()) });
        });
        // SAFETY: 메인 스레드이고 블록은 WebKit 이 복사해 보관한다.
        unsafe { webview.takeSnapshotWithConfiguration_completionHandler(None, &handler) };
    })
}

fn png(image: Option<&NSImage>, failure: Option<&NSError>) -> Result<Value> {
    if let Some(failure) = failure {
        return Err(native(failure.localizedDescription()));
    }
    let image = image.ok_or_else(|| native("WebKit returned no screenshot"))?;
    let png = image
        .TIFFRepresentation()
        .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
        // SAFETY: 빈 속성 사전은 PNG 인코더가 받는 타입이다.
        .and_then(|rep| unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        })
        .ok_or_else(|| native("Cannot encode the screenshot as PNG"))?;
    Ok(json!({
        "data": png.base64EncodedStringWithOptions(NSDataBase64EncodingOptions::empty()).to_string()
    }))
}

/// 포커스를 옮기지 않고 키 이벤트를 웹뷰에 직접 준다 — 사용자가 다른 pane 에서 입력하던
/// 중에도 자동화가 키보드 포커스를 빼앗지 않게 한다 (Windows 의 CDP 입력과 같은 성질).
pub(super) fn press(view: &Webview, key: &str) -> Result<Value> {
    let (code, text): (u16, &'static str) = match key {
        "Enter" => (36, "\r"),
        "Tab" => (48, "\t"),
        "Escape" => (53, "\u{1b}"),
        "Backspace" => (51, "\u{7f}"),
        "ArrowLeft" => (123, "\u{f702}"),
        "ArrowUp" => (126, "\u{f700}"),
        "ArrowRight" => (124, "\u{f703}"),
        "ArrowDown" => (125, "\u{f701}"),
        _ => return Err(unsupported_key()),
    };
    on_main(view, "the key press", NATIVE_WAIT, move |webview, done| {
        let window = webview.window().map_or(0, |window| window.windowNumber());
        let text = NSString::from_str(text);
        let key_event = |kind| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::ZERO,
                NSEventModifierFlags::empty(),
                0.0,
                window,
                None,
                &text,
                &text,
                false,
                code,
            )
        };
        let _ = done.try_send(match (key_event(NSEventType::KeyDown), key_event(NSEventType::KeyUp)) {
            (Some(down), Some(up)) => {
                webview.keyDown(&down);
                webview.keyUp(&up);
                Ok(json!({}))
            }
            _ => Err(native("Cannot create the key event")),
        });
    })
}

/// 앱 전체에 한 번만 건다 (첫 브라우저 웹뷰를 만들기 전, 메인 스레드).
fn install_hooks(webview: &WKWebView) {
    // SAFETY: 메인 스레드에서 wry 가 붙인 델리게이트를 읽는다.
    match unsafe { webview.navigationDelegate() } {
        Some(delegate) => {
            let class = AsRef::<AnyObject>::as_ref(&*delegate).class();
            add_navigation_failure(class, sel!(webView:didFailProvisionalNavigation:withError:));
            add_navigation_failure(class, sel!(webView:didFailNavigation:withError:));
        }
        None => winlog!("browser: no navigation delegate; navigation failures stay unreported"),
    }
    let monitor = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent { forward_shortcut(event) });
    // SAFETY: 메인 스레드이고 AppKit 이 블록을 복사해 보관한다.
    match unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &monitor) } {
        // 앱 수명 동안 두는 모니터라 해제 토큰을 쓸 일이 없다.
        Some(token) => std::mem::forget(token),
        None => winlog!("browser: the shortcut monitor was not installed"),
    }
    let clicks = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        note_click(event);
        event.as_ptr()
    });
    let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
    // SAFETY: 메인 스레드이고 AppKit 이 블록을 복사해 보관한다.
    match unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &clicks) } {
        Some(token) => std::mem::forget(token),
        None => winlog!("browser: the click monitor was not installed"),
    }
}

fn note_click(event: NonNull<NSEvent>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    // SAFETY: AppKit 이 모니터 호출 동안 살아 있는 이벤트를 넘긴다.
    let event = unsafe { event.as_ref() };
    let hit = event
        .window(mtm)
        .and_then(|window| window.contentView())
        .and_then(|content| content.hitTest(event.locationInWindow()));
    if let (Some(tab), Some(app)) = (hit.and_then(browser_tab), APP.get()) {
        activate_pane(app, tab);
    }
}

/// wry 0.55 의 탐색 델리게이트는 실패 콜백을 구현하지 않아, 실패하면 로딩 표시가 풀리지
/// 않고 원인도 보이지 않는다. 클래스는 이름(모듈 경로와 wry 버전이 붙는다) 대신 실제
/// 델리게이트 객체에서 얻는다. 메인 UI 웹뷰도 같은 클래스를 쓰지만 핸들러는 등록된 브라우저
/// 뷰만 처리한다. wry 가 직접 구현하기 시작하면 덮지 않는다.
fn add_navigation_failure(class: &AnyClass, selector: Sel) {
    if class.instance_methods().iter().any(|method| method.name() == selector) {
        winlog!("browser: wry already implements {selector}; keeping its handler");
        return;
    }
    let handler: extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut AnyObject) =
        navigation_failed;
    // SAFETY: 타입 인코딩 "v@:@@@" 는 핸들러 시그니처(void, self, _cmd, webView, navigation,
    // error)와 일치하고, 호출 규약이 같은 함수 포인터끼리의 변환이다.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            selector,
            std::mem::transmute::<
                extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject, *mut AnyObject),
                Imp,
            >(handler),
            c"v@:@@@".as_ptr(),
        )
    };
    if !added.as_bool() {
        winlog!("browser: adding {selector} to WryNavigationDelegate failed");
    }
}

extern "C" fn navigation_failed(
    _this: *mut AnyObject,
    _cmd: Sel,
    webview: *mut AnyObject,
    _navigation: *mut AnyObject,
    failure: *mut AnyObject,
) {
    let Some(tab) = views().get(&(webview as usize)).copied() else {
        return;
    };
    let Some(app) = APP.get() else { return };
    // SAFETY: WebKit 이 콜백 동안 살아 있는 NSError 를 넘긴다.
    let failure = unsafe { failure.cast::<NSError>().as_ref() };
    let (code, reason) = failure.map_or((0, "unknown error".to_owned()), |failure| {
        (failure.code(), failure.localizedDescription().to_string())
    });
    let message = (code != URL_ERROR_CANCELLED && code != FRAME_LOAD_INTERRUPTED)
        .then(|| format!("Navigation failed: {reason} Check the URL, server and certificate."));
    event(app, tab, |p| {
        p.loading = false;
        if message.is_some() {
            p.error = message.clone();
        }
    });
}

/// 브라우저 웹뷰가 키보드를 가진 동안에도 Mast 단축키가 동작하게, 해당 조합만 메인 UI
/// 로 넘긴다. 나머지는 페이지 몫으로 그대로 흘린다.
fn forward_shortcut(event: NonNull<NSEvent>) -> *mut NSEvent {
    let pass = event.as_ptr();
    let Some(mtm) = MainThreadMarker::new() else { return pass };
    // SAFETY: AppKit 이 모니터 호출 동안 살아 있는 이벤트를 넘긴다.
    let event = unsafe { event.as_ref() };
    let Some(tab) = focused_browser(event, mtm) else { return pass };
    let Some(app) = APP.get() else { return pass };
    let Some(ui) = app.get_webview("main") else { return pass };
    let flags = event.modifierFlags();
    let cmd = flags.contains(NSEventModifierFlags::Command);
    let ctrl = flags.contains(NSEventModifierFlags::Control);
    let alt = flags.contains(NSEventModifierFlags::Option);
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let key = key_name(event);
    if cmd && !ctrl && !alt && !shift && key.eq_ignore_ascii_case("l") {
        let _ = ui.set_focus();
        let _ = app.emit_to("main", "browser-address-focus", tab);
        return std::ptr::null_mut();
    }
    if !is_mast_shortcut(&key, cmd, ctrl, alt, shift) {
        return pass;
    }
    // 반복 keydown 은 토글·대기 탭 이동 키만 소비한다 — 서랍의 흔들림과 탭 건너뛰기를 막는다.
    if is_repeat_consumed_key(&key, cmd, ctrl, alt, shift) && event.isARepeat() {
        return std::ptr::null_mut();
    }
    let _ = ui.set_focus();
    let _ = ui.eval(format!(
        "window.dispatchEvent(new KeyboardEvent('keydown', {{key:{},metaKey:{cmd},ctrlKey:{ctrl},altKey:{alt},shiftKey:{shift},bubbles:true}}))",
        json!(key)
    ));
    std::ptr::null_mut()
}

fn focused_browser(event: &NSEvent, mtm: MainThreadMarker) -> Option<u64> {
    let responder = event.window(mtm)?.firstResponder()?;
    browser_tab(responder.downcast::<NSView>().ok()?)
}

/// 뷰나 그 조상이 브라우저 웹뷰면 그 탭.
fn browser_tab(mut view: Retained<NSView>) -> Option<u64> {
    let views = views();
    loop {
        if let Some(tab) = views.get(&(Retained::as_ptr(&view) as usize)) {
            return Some(*tab);
        }
        // SAFETY: 메인 스레드에서 뷰 계층을 읽는다.
        view = unsafe { view.superview() }?;
    }
}

/// `KeyboardEvent.key` 와 같은 이름 — `shared/keys.ts` 가 이 값으로 판정한다.
fn key_name(event: &NSEvent) -> String {
    let code = event.keyCode();
    let chars = event
        .charactersIgnoringModifiers()
        .map(|chars| chars.to_string())
        .unwrap_or_default();
    named_key(code)
        .or_else(|| (!chars.is_ascii()).then(|| ansi_key(code)).flatten())
        .map_or(chars, str::to_owned)
}

fn named_key(code: u16) -> Option<&'static str> {
    Some(match code {
        36 => "Enter",
        48 => "Tab",
        123 => "ArrowLeft",
        124 => "ArrowRight",
        125 => "ArrowDown",
        126 => "ArrowUp",
        _ => return None,
    })
}

/// 한글 등 비 ASCII 입력 소스에서는 문자가 자모로 오므로, 단축키에 쓰는 키만 ANSI 배열의
/// 물리 키 위치로 읽는다. ASCII 입력 소스(Dvorak 포함)는 그 배열의 문자를 그대로 쓴다.
fn ansi_key(code: u16) -> Option<&'static str> {
    Some(match code {
        2 => "d",
        11 => "b",
        13 => "w",
        17 => "t",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        23 => "5",
        22 => "6",
        26 => "7",
        28 => "8",
        25 => "9",
        30 => "]",
        32 => "u",
        33 => "[",
        34 => "i",
        37 => "l",
        44 => "/",
        45 => "n",
        46 => "m",
        _ => return None,
    })
}

/// 프런트의 REPEAT_CONSUMED 와 맞춘다.
fn is_repeat_consumed_key(key: &str, cmd: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    let toggle = shift && ["m", "u", "i", "l", "Enter"].iter().any(|k| key.eq_ignore_ascii_case(k));
    let help = !shift && key == "/";
    let reopen = shift && key.eq_ignore_ascii_case("t");
    cmd && !ctrl && !alt && (toggle || help || reopen)
}

/// `shared/keys.ts::macKeyAction` 이 가로채는 조합 중 페이지 밖을 다루는 것 — pane 안 탭
/// 순환, pane 이동, 워크스페이스 전환, 분할, 대기 탭·직전 탭 이동, 대기 목록·패널 최대화·안내 창과 `MAC_KEYS` 표.
/// 확대(Cmd+=/-/0)와 찾기(`⌘F`, 활성 터미널 대상)는 페이지에 남긴다. 표를 바꾸면 여기도 함께 바꾼다.
fn is_mast_shortcut(key: &str, cmd: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    if cmd && !ctrl && !alt && shift && key.eq_ignore_ascii_case("t") {
        return true;
    }
    if ctrl && !cmd && !alt {
        return key == "Tab";
    }
    if !cmd || ctrl {
        return false;
    }
    if alt {
        return !shift && key.starts_with("Arrow");
    }
    if is_repeat_consumed_key(key, cmd, ctrl, alt, shift) {
        return true;
    }
    let key = key.to_lowercase();
    if shift {
        matches!(key.as_str(), "b" | "[" | "{" | "]" | "}" | "w" | "d")
    } else {
        matches!(key.as_str(), "w" | "t" | "n" | "d") || matches!(key.as_bytes(), [b'1'..=b'9'])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_is_command_shift_t_once() {
        assert!(is_mast_shortcut("T", true, false, false, true));
        assert!(is_repeat_consumed_key("T", true, false, false, true));
        assert!(!is_repeat_consumed_key("t", true, false, false, false));
        assert!(!is_mast_shortcut("t", false, true, false, true));
    }

    #[test]
    fn data_store_id_is_stable_and_distinct_per_workspace() {
        assert_eq!(data_store_id(7), data_store_id(7));
        assert_ne!(data_store_id(7), data_store_id(8));
        assert_eq!(&data_store_id(7)[..8], b"mastbrws");
    }

    #[test]
    fn shortcut_keys_are_read_by_physical_position_for_non_ascii_sources() {
        assert_eq!(ansi_key(17), Some("t"));
        assert_eq!(ansi_key(18), Some("1"));
        assert_eq!(ansi_key(33), Some("["));
        assert_eq!(ansi_key(34), Some("i"));
        assert_eq!(named_key(36), Some("Enter"));
        assert_eq!(ansi_key(37), Some("l"));
        assert_eq!(ansi_key(44), Some("/"));
        assert_eq!(ansi_key(46), Some("m"));
        assert_eq!(ansi_key(32), Some("u"));
        assert_eq!(ansi_key(12), None);
        assert_eq!(named_key(48), Some("Tab"));
    }

    #[test]
    fn only_toggles_and_waiting_tab_block_key_repeat() {
        assert!(is_repeat_consumed_key("m", true, false, false, true));
        assert!(is_repeat_consumed_key("M", true, false, false, true));
        assert!(is_repeat_consumed_key("u", true, false, false, true));
        assert!(is_repeat_consumed_key("U", true, false, false, true));
        assert!(is_repeat_consumed_key("/", true, false, false, false));
        assert!(!is_repeat_consumed_key("?", true, false, false, true));
        assert!(!is_repeat_consumed_key("/", true, true, false, false));
        assert!(!is_repeat_consumed_key("/", false, false, false, false));
        assert!(!is_repeat_consumed_key("m", true, false, false, false));
        assert!(!is_repeat_consumed_key("m", false, true, false, true));
        assert!(!is_repeat_consumed_key("m", true, false, true, true));
        assert!(!is_repeat_consumed_key("u", false, true, false, true));
        assert!(!is_repeat_consumed_key("d", true, false, false, true));
        assert!(!is_repeat_consumed_key("ArrowLeft", true, false, true, false));
    }

    #[test]
    fn only_mast_navigation_shortcuts_leave_the_page() {
        for key in ["I", "L", "Enter"] {
            assert!(is_mast_shortcut(key, true, false, false, true));
            assert!(is_repeat_consumed_key(key, true, false, false, true));
            assert!(!is_mast_shortcut(key, true, false, false, false));
        }
        assert!(is_mast_shortcut("Tab", false, true, false, false));
        assert!(is_mast_shortcut("Tab", false, true, false, true));
        assert!(is_mast_shortcut("3", true, false, false, false));
        assert!(is_mast_shortcut("w", true, false, false, false));
        assert!(is_mast_shortcut("W", true, false, false, true));
        assert!(is_mast_shortcut("{", true, false, false, true));
        assert!(is_mast_shortcut("ArrowLeft", true, false, true, false));
        assert!(is_mast_shortcut("M", true, false, false, true));
        assert!(is_mast_shortcut("U", true, false, false, true));
        assert!(is_mast_shortcut("/", true, false, false, false));

        assert!(!is_mast_shortcut("?", true, false, false, true));
        assert!(!is_mast_shortcut("/", false, true, false, false));
        assert!(!is_mast_shortcut("/", true, false, true, false));
        assert!(!is_mast_shortcut("u", true, false, false, false));
        assert!(!is_mast_shortcut("U", false, true, false, true));
        assert!(!is_mast_shortcut("c", true, false, false, false));
        assert!(!is_mast_shortcut("m", true, false, false, false));
        assert!(!is_mast_shortcut("v", true, false, false, false));
        assert!(!is_mast_shortcut("k", true, false, false, false));
        assert!(!is_mast_shortcut("=", true, false, false, false));
        assert!(!is_mast_shortcut("0", true, false, false, false));
        assert!(!is_mast_shortcut("a", false, true, false, false));
        assert!(!is_mast_shortcut("3", false, false, false, false));
    }
}

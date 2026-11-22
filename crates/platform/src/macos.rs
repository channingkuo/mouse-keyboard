use std::{
    ffi::c_void,
    ptr,
    sync::{mpsc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use core_foundation::{
    base::{kCFAllocatorDefault, TCFType},
    runloop::{
        kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext,
        CFRunLoopSourceCreate, CFRunLoopSourceSignal, CFRunLoopWakeUp,
    },
};
use core_graphics::{
    display::CGDisplay,
    event::{
        CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions,
        CGEventTapPlacement, CGEventType, CGMouseButton, CallbackResult, EventField,
        ScrollEventUnit,
    },
    event_source::{CGEventSource, CGEventSourceStateID},
    geometry::CGPoint,
};
use mouse_keyboard_core::input::{
    Button, Capture, CaptureGuard, Disposition, Hook, Injection, InputPlatform, Point, Screen, Size,
};

const EVENT_MARKER: i64 = 0x4D4B_5348;
const WHEEL_DELTA: i32 = 120;
const MIDDLE_BUTTON: i64 = 2;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGWarpMouseCursorPosition(position: CGPoint) -> i32;
}

#[derive(Default)]
pub struct NativeInput {
    injection: Mutex<InjectionState>,
}

impl NativeInput {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Default)]
struct InjectionState {
    pressed: u128,
    position: Option<Point>,
    scroll: Point,
    click: Option<Click>,
    button_events: [Option<Click>; 3],
    event_number: i64,
}

#[derive(Clone, Copy)]
struct Click {
    button: Button,
    at: Point,
    when: Instant,
    count: i64,
    number: i64,
}

impl Click {
    fn near(self, at: Point) -> bool {
        self.at.x.abs_diff(at.x) <= 4 && self.at.y.abs_diff(at.y) <= 4
    }

    fn apply(self, event: &CGEvent) {
        event.set_integer_value_field(EventField::MOUSE_EVENT_NUMBER, self.number);
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, self.count);
    }
}

impl InputPlatform for NativeInput {
    fn primary_screen(&self) -> Result<Screen, String> {
        let display = CGDisplay::main();
        let bounds = display.bounds();
        if bounds.size.width < 1.0 || bounds.size.height < 1.0 {
            return Err("无法读取 macOS 主屏幕尺寸".into());
        }
        let scale = display
            .display_mode()
            .filter(|mode| mode.width() != 0)
            .map(|mode| 100.0 * mode.pixel_width() as f64 / mode.width() as f64)
            .unwrap_or(100.0);
        Ok(Screen {
            id: display.id.to_string(),
            origin: from_quartz(bounds.origin),
            size: Size {
                width: bounds.size.width.round() as u32,
                height: bounds.size.height.round() as u32,
            },
            scale_percent: scale.round() as u32,
        })
    }

    fn check_injection(&self) -> Result<(), String> {
        if unsafe { CGPreflightPostEventAccess() } {
            Ok(())
        } else {
            Err("请在系统设置的「隐私与安全性 → 辅助功能」中允许 Mouse Keyboard".into())
        }
    }

    fn capture(&self, hook: Hook) -> Result<Box<dyn CaptureGuard>, String> {
        if !unsafe { CGPreflightListenEventAccess() } {
            return Err("请在系统设置的「隐私与安全性 → 输入监控」中允许 Mouse Keyboard".into());
        }
        self.check_injection()?;
        let (ready, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("macos-input-capture".into())
            .spawn(move || capture_worker(hook, ready))
            .map_err(|error| format!("无法启动 macOS 输入捕获线程：{error}"))?;
        match result.recv() {
            Ok(Ok((run_loop, stop))) => Ok(Box::new(MacCapture {
                run_loop,
                stop,
                worker: Some(worker),
            })),
            result => {
                let _ = worker.join();
                match result {
                    Ok(Err(error)) => Err(error),
                    _ => Err("macOS 输入捕获线程提前退出".into()),
                }
            }
        }
    }

    fn inject(&self, input: Injection) -> Result<(), String> {
        self.check_injection()?;
        let mut state = self
            .injection
            .lock()
            .map_err(|_| "macOS 输入状态不可用".to_owned())?;
        state.inject(input)
    }
}

// Only the Core Foundation signal operation is used from the owning thread.
// The source's callback runs on the worker and has no context data.
struct StopSource(CFRunLoopSource);

// SAFETY: Core Foundation supports signaling a run-loop source from another thread.
unsafe impl Send for StopSource {}

struct MacCapture {
    run_loop: CFRunLoop,
    stop: StopSource,
    worker: Option<JoinHandle<()>>,
}

impl CaptureGuard for MacCapture {}

impl Drop for MacCapture {
    fn drop(&mut self) {
        unsafe {
            CFRunLoopSourceSignal(self.stop.0.as_concrete_TypeRef());
            CFRunLoopWakeUp(self.run_loop.as_concrete_TypeRef());
        }
        if let Some(worker) = self.worker.take() {
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

fn capture_worker(hook: Hook, ready: mpsc::SyncSender<Result<(CFRunLoop, StopSource), String>>) {
    let events = vec![
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDragged,
        CGEventType::RightMouseDragged,
        CGEventType::OtherMouseDragged,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
        CGEventType::RightMouseDown,
        CGEventType::RightMouseUp,
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseUp,
        CGEventType::ScrollWheel,
        CGEventType::KeyDown,
        CGEventType::KeyUp,
        CGEventType::FlagsChanged,
    ];
    let tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::Default,
        events,
        move |_, kind, event| capture_event(&hook, kind, event),
    );
    let Ok(tap) = tap else {
        let _ = ready.send(Err("无法创建 macOS 输入事件监听".into()));
        return;
    };
    let Ok(input_source) = tap.mach_port().create_runloop_source(0) else {
        let _ = ready.send(Err("无法注册 macOS 输入事件监听".into()));
        return;
    };
    let Some(stop_source) = stop_source() else {
        let _ = ready.send(Err("无法初始化 macOS 输入线程的停止信号".into()));
        return;
    };
    let run_loop = CFRunLoop::get_current();
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(&input_source, mode);
    run_loop.add_source(&stop_source, mode);
    tap.enable();
    // A signaled source stays pending even if the guard is dropped before
    // CFRunLoopRun starts.
    if ready
        .send(Ok((run_loop.clone(), StopSource(stop_source.clone()))))
        .is_ok()
    {
        CFRunLoop::run_current();
    }
    run_loop.remove_source(&input_source, mode);
    run_loop.remove_source(&stop_source, mode);
}

fn stop_source() -> Option<CFRunLoopSource> {
    extern "C" fn stop(_: *const c_void) {
        CFRunLoop::get_current().stop();
    }

    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: stop,
    };
    // SAFETY: Core Foundation copies the context. The callback has no data pointer.
    let source = unsafe { CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &mut context) };
    (!source.is_null()).then(|| unsafe { CFRunLoopSource::wrap_under_create_rule(source) })
}

fn capture_event(hook: &Hook, kind: CGEventType, event: &CGEvent) -> CallbackResult {
    use CGEventType::*;

    if matches!(kind, TapDisabledByTimeout | TapDisabledByUserInput) {
        hook(Capture::Lost);
        CFRunLoop::get_current().stop();
        return CallbackResult::Keep;
    }
    if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == EVENT_MARKER
        || event.get_integer_value_field(EventField::EVENT_SOURCE_UNIX_PROCESS_ID) != 0
    {
        return CallbackResult::Keep;
    }

    let captured = match kind {
        MouseMoved | LeftMouseDragged | RightMouseDragged | OtherMouseDragged => Capture::Move {
            at: from_quartz(event.location()),
            delta: Point {
                x: event.get_integer_value_field(EventField::MOUSE_EVENT_DELTA_X) as i32,
                y: event.get_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y) as i32,
            },
        },
        LeftMouseDown | LeftMouseUp => Capture::Button {
            button: Button::Left,
            down: matches!(kind, LeftMouseDown),
        },
        RightMouseDown | RightMouseUp => Capture::Button {
            button: Button::Right,
            down: matches!(kind, RightMouseDown),
        },
        OtherMouseDown | OtherMouseUp
            if event.get_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER)
                == MIDDLE_BUTTON =>
        {
            Capture::Button {
                button: Button::Middle,
                down: matches!(kind, OtherMouseDown),
            }
        }
        ScrollWheel => Capture::Scroll {
            x: (event.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_2) as i32)
                .saturating_mul(WHEEL_DELTA),
            y: (event.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1) as i32)
                .saturating_mul(WHEEL_DELTA),
        },
        KeyDown | KeyUp | FlagsChanged => {
            let mac = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            let Some(code) = mac_to_vk(mac) else {
                return CallbackResult::Keep;
            };
            let down = if matches!(kind, FlagsChanged) {
                let Some((side, _)) = modifier(mac) else {
                    return CallbackResult::Keep;
                };
                event.get_flags().bits() & side != 0
            } else {
                matches!(kind, KeyDown)
            };
            Capture::Key {
                code,
                down,
                repeat: matches!(kind, KeyDown)
                    && event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0,
            }
        }
        _ => return CallbackResult::Keep,
    };

    match hook(captured) {
        Disposition::Pass => CallbackResult::Keep,
        Disposition::Suppress => CallbackResult::Drop,
        Disposition::Park(at) => {
            match event_source().and_then(|source| mouse_move(source, at, None)) {
                Ok(parked) if unsafe { CGWarpMouseCursorPosition(to_quartz(at)) } == 0 => {
                    mark(&parked);
                    CallbackResult::Replace(parked)
                }
                _ => {
                    hook(Capture::Lost);
                    CFRunLoop::get_current().stop();
                    CallbackResult::Keep
                }
            }
        }
    }
}

impl InjectionState {
    fn inject(&mut self, input: Injection) -> Result<(), String> {
        match input {
            Injection::Move { at, drag } => {
                let event = mouse_move(event_source()?, at, drag)?;
                if let Some(button) = drag {
                    if let Some(previous) = self.position {
                        event.set_integer_value_field(
                            EventField::MOUSE_EVENT_DELTA_X,
                            i64::from(at.x) - i64::from(previous.x),
                        );
                        event.set_integer_value_field(
                            EventField::MOUSE_EVENT_DELTA_Y,
                            i64::from(at.y) - i64::from(previous.y),
                        );
                    }
                    if let Some(click) = self.button_events[button_index(button)] {
                        click.apply(&event);
                        if !click.near(at) {
                            self.click = None;
                        }
                    }
                    event.set_double_value_field(EventField::MOUSE_EVENT_PRESSURE, 1.0);
                }
                self.post(event, 0);
                self.position = Some(at);
            }
            Injection::Button { button, down, at } => {
                use CGEventType::*;
                let kind = match (button, down) {
                    (Button::Left, true) => LeftMouseDown,
                    (Button::Left, false) => LeftMouseUp,
                    (Button::Right, true) => RightMouseDown,
                    (Button::Right, false) => RightMouseUp,
                    (Button::Middle, true) => OtherMouseDown,
                    (Button::Middle, false) => OtherMouseUp,
                };
                let event = mouse_event(event_source()?, at, kind, Some(button))?;
                let index = button_index(button);
                if down {
                    let when = Instant::now();
                    let count = self
                        .click
                        .filter(|click| {
                            click.button == button
                                && click.near(at)
                                && when.duration_since(click.when) <= Duration::from_millis(500)
                        })
                        .map_or(1, |click| (click.count + 1).min(3));
                    self.event_number = self.event_number.wrapping_add(1);
                    let click = Click {
                        button,
                        at,
                        when,
                        count,
                        number: self.event_number,
                    };
                    self.click = Some(click);
                    self.button_events[index] = Some(click);
                    event.set_double_value_field(EventField::MOUSE_EVENT_PRESSURE, 1.0);
                }
                if let Some(click) = self.button_events[index] {
                    click.apply(&event);
                }
                if !down {
                    self.button_events[index] = None;
                }
                self.post(event, 0);
                self.position = Some(at);
            }
            Injection::Key { code, down } => {
                let Some(mac) = vk_to_mac(code) else {
                    return Ok(());
                };
                let bit = 1_u128 << mac;
                let repeat = down && self.pressed & bit != 0;
                let event = CGEvent::new_keyboard_event(event_source()?, mac, down)
                    .map_err(|_| "无法创建 macOS 键盘事件".to_owned())?;
                let mut extra_flags = 0;
                if modifier(mac).is_some() {
                    event.set_type(CGEventType::FlagsChanged);
                } else {
                    event.set_integer_value_field(
                        EventField::KEYBOARD_EVENT_AUTOREPEAT,
                        repeat.into(),
                    );
                    extra_flags = match mac {
                        123..=126 => {
                            CGEventFlags::CGEventFlagSecondaryFn.bits()
                                | CGEventFlags::CGEventFlagNumericPad.bits()
                        }
                        114..=117 | 119 | 121 => CGEventFlags::CGEventFlagSecondaryFn.bits(),
                        65 | 67 | 69 | 75 | 78 | 82..=89 | 91 | 92 => {
                            CGEventFlags::CGEventFlagNumericPad.bits()
                        }
                        _ => 0,
                    };
                }
                if down {
                    self.pressed |= bit;
                } else {
                    self.pressed &= !bit;
                }
                self.post(event, extra_flags);
            }
            Injection::Scroll { x, y } => {
                let total = Point {
                    x: self.scroll.x.saturating_add(x),
                    y: self.scroll.y.saturating_add(y),
                };
                let x = total.x / WHEEL_DELTA;
                let y = total.y / WHEEL_DELTA;
                if x != 0 || y != 0 {
                    let event = CGEvent::new_scroll_event(
                        event_source()?,
                        ScrollEventUnit::LINE,
                        2,
                        y,
                        x,
                        0,
                    )
                    .map_err(|_| "无法创建 macOS 滚轮事件".to_owned())?;
                    self.post(event, 0);
                }
                self.scroll = Point {
                    x: total.x % WHEEL_DELTA,
                    y: total.y % WHEEL_DELTA,
                };
            }
        }
        Ok(())
    }

    fn post(&self, event: CGEvent, extra_flags: u64) {
        let mut flags = extra_flags;
        for mac in [54, 55, 56, 58, 59, 60, 61, 62] {
            if self.pressed & (1_u128 << mac) != 0 {
                if let Some((side, flag)) = modifier(mac) {
                    flags |= side | flag.bits();
                }
            }
        }
        event.set_flags(CGEventFlags::from_bits_retain(flags));
        mark(&event);
        event.post(CGEventTapLocation::HID);
    }
}

fn event_source() -> Result<CGEventSource, String> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| "无法创建 macOS 输入事件源".to_owned())
}

fn mouse_move(source: CGEventSource, at: Point, drag: Option<Button>) -> Result<CGEvent, String> {
    let kind = match drag {
        Some(Button::Left) => CGEventType::LeftMouseDragged,
        Some(Button::Right) => CGEventType::RightMouseDragged,
        Some(Button::Middle) => CGEventType::OtherMouseDragged,
        None => CGEventType::MouseMoved,
    };
    mouse_event(source, at, kind, drag)
}

fn button_index(button: Button) -> usize {
    match button {
        Button::Left => 0,
        Button::Right => 1,
        Button::Middle => 2,
    }
}

fn mouse_event(
    source: CGEventSource,
    at: Point,
    kind: CGEventType,
    button: Option<Button>,
) -> Result<CGEvent, String> {
    let button = match button {
        Some(Button::Right) => CGMouseButton::Right,
        Some(Button::Middle) => CGMouseButton::Center,
        _ => CGMouseButton::Left,
    };
    CGEvent::new_mouse_event(source, kind, to_quartz(at), button)
        .map_err(|_| "无法创建 macOS 鼠标事件".to_owned())
}

fn to_quartz(point: Point) -> CGPoint {
    CGPoint::new(f64::from(point.x), f64::from(point.y))
}

fn from_quartz(point: CGPoint) -> Point {
    Point {
        x: point.x.round() as i32,
        y: point.y.round() as i32,
    }
}

fn mark(event: &CGEvent) {
    event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, EVENT_MARKER);
}

fn modifier(mac: u16) -> Option<(u64, CGEventFlags)> {
    // Device-specific masks from IOKit/hidsystem/IOLLEvent.h distinguish
    // left and right transitions even while both modifiers are down.
    use CGEventFlags as Flags;
    Some(match mac {
        54 => (0x10, Flags::CGEventFlagCommand),
        55 => (0x08, Flags::CGEventFlagCommand),
        56 => (0x02, Flags::CGEventFlagShift),
        58 => (0x20, Flags::CGEventFlagAlternate),
        59 => (0x01, Flags::CGEventFlagControl),
        60 => (0x04, Flags::CGEventFlagShift),
        61 => (0x40, Flags::CGEventFlagAlternate),
        62 => (0x2000, Flags::CGEventFlagControl),
        _ => return None,
    })
}

fn mac_to_vk(mac: u16) -> Option<u16> {
    if mac == 76 {
        return Some(0x0D); // Keypad Enter shares VK_RETURN.
    }
    MAC_TO_VK
        .binary_search_by_key(&mac, |&(mac, _)| mac)
        .ok()
        .map(|index| MAC_TO_VK[index].1)
}

fn vk_to_mac(vk: u16) -> Option<u16> {
    let vk = match vk {
        0x10 => 0xA0,
        0x11 => 0xA2,
        0x12 => 0xA4,
        _ => vk,
    };
    MAC_TO_VK
        .iter()
        .find_map(|&(mac, code)| (vk == code).then_some(mac))
}

// Common ANSI, navigation, keypad and modifier mappings adapted from
// XxMinor/mykvm src-tauri/src/input.rs at 20e00a87615f049291b8821aafbedd7fe67e6e25.
// Copyright (c) 2026 mykvm contributors, MIT (see THIRD_PARTY_NOTICES.md).
const MAC_TO_VK: &[(u16, u16)] = &[
    (0, 0x41),
    (1, 0x53),
    (2, 0x44),
    (3, 0x46),
    (4, 0x48),
    (5, 0x47),
    (6, 0x5A),
    (7, 0x58),
    (8, 0x43),
    (9, 0x56),
    (11, 0x42),
    (12, 0x51),
    (13, 0x57),
    (14, 0x45),
    (15, 0x52),
    (16, 0x59),
    (17, 0x54),
    (18, 0x31),
    (19, 0x32),
    (20, 0x33),
    (21, 0x34),
    (22, 0x36),
    (23, 0x35),
    (24, 0xBB),
    (25, 0x39),
    (26, 0x37),
    (27, 0xBD),
    (28, 0x38),
    (29, 0x30),
    (30, 0xDD),
    (31, 0x4F),
    (32, 0x55),
    (33, 0xDB),
    (34, 0x49),
    (35, 0x50),
    (36, 0x0D),
    (37, 0x4C),
    (38, 0x4A),
    (39, 0xDE),
    (40, 0x4B),
    (41, 0xBA),
    (42, 0xDC),
    (43, 0xBC),
    (44, 0xBF),
    (45, 0x4E),
    (46, 0x4D),
    (47, 0xBE),
    (48, 0x09),
    (49, 0x20),
    (50, 0xC0),
    (51, 0x08),
    (53, 0x1B),
    (54, 0x5C),
    (55, 0x5B),
    (56, 0xA0),
    (58, 0xA4),
    (59, 0xA2),
    (60, 0xA1),
    (61, 0xA5),
    (62, 0xA3),
    (64, 0x80),
    (65, 0x6E),
    (67, 0x6A),
    (69, 0x6B),
    (75, 0x6F),
    (78, 0x6D),
    (82, 0x60),
    (83, 0x61),
    (84, 0x62),
    (85, 0x63),
    (86, 0x64),
    (87, 0x65),
    (88, 0x66),
    (89, 0x67),
    (91, 0x68),
    (92, 0x69),
    (96, 0x74),
    (97, 0x75),
    (98, 0x76),
    (99, 0x72),
    (100, 0x77),
    (101, 0x78),
    (103, 0x7A),
    (105, 0x7C),
    (106, 0x7F),
    (107, 0x7D),
    (109, 0x79),
    (111, 0x7B),
    (114, 0x2D),
    (115, 0x24),
    (116, 0x21),
    (117, 0x2E),
    (118, 0x73),
    (119, 0x23),
    (120, 0x71),
    (121, 0x22),
    (122, 0x70),
    (123, 0x25),
    (124, 0x27),
    (125, 0x28),
    (126, 0x26),
];

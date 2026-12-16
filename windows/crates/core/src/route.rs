use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::input::{Alignment, Button, Capture, Disposition, Edge, Injection, Point, Screen, Size};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Event {
    Move { x: u16, y: u16 },
    Button { button: Button, down: bool },
    Key { code: u16, down: bool },
    Scroll { x: i32, y: i32 },
    Release,
}

#[derive(Default)]
struct Held {
    keys: HashSet<u16>,
    buttons: HashSet<Button>,
}

impl Held {
    fn empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    fn key(&mut self, code: u16, down: bool) {
        if down {
            self.keys.insert(code);
        } else {
            self.keys.remove(&code);
        }
    }

    fn button(&mut self, button: Button, down: bool) {
        if down {
            self.buttons.insert(button);
        } else {
            self.buttons.remove(&button);
        }
    }

    fn emergency(&self, event: Capture) -> bool {
        matches!(
            event,
            Capture::Key {
                code: 0x1b,
                down: true,
                repeat: false
            }
        ) && [0x11, 0xa2, 0xa3].iter().any(|key| self.keys.contains(key))
            && [0x12, 0xa4, 0xa5].iter().any(|key| self.keys.contains(key))
    }
}

pub(crate) struct Router {
    local: Screen,
    remote: Size,
    edge: Edge,
    alignment: Alignment,
    events: Option<mpsc::Sender<Event>>,
    cursor: Option<Point>,
    held: Held,
    gate: bool,
    armed: bool,
    last_escape: Option<Instant>,
    suppress_escape: bool,
    fault: Option<&'static str>,
}

impl Router {
    pub fn new(
        local: Screen,
        remote: Size,
        edge: Edge,
        alignment: Alignment,
        events: mpsc::Sender<Event>,
    ) -> Self {
        Self {
            local,
            remote,
            edge,
            alignment,
            events: Some(events),
            cursor: None,
            held: Held::default(),
            gate: false,
            armed: false,
            last_escape: None,
            suppress_escape: false,
            fault: None,
        }
    }

    pub fn fault(&self) -> Option<&'static str> {
        self.fault
    }

    pub fn set_gate(&mut self, open: bool) {
        self.gate = open;
        if !open {
            self.cursor = None;
            self.armed = false;
            self.last_escape = None;
        }
    }

    fn send(&mut self, event: Event) -> bool {
        if self
            .events
            .as_ref()
            .is_some_and(|events| events.try_send(event).is_ok())
        {
            return true;
        }
        self.stop("输入通道繁忙或已断开，已归还本机控制。");
        false
    }

    fn stop(&mut self, reason: &'static str) {
        self.events = None;
        self.cursor = None;
        self.gate = false;
        self.last_escape = None;
        self.fault = Some(reason);
    }

    pub fn captured(&mut self, event: Capture) -> Disposition {
        self.captured_at(event, Instant::now())
    }

    fn captured_at(&mut self, event: Capture, now: Instant) -> Disposition {
        if event == Capture::Lost {
            self.stop("系统输入监听已停止，请重新开启共享。");
            return Disposition::Pass;
        }
        if self.held.emergency(event) && self.events.is_some() {
            self.send(Event::Release);
            self.stop("已使用 Ctrl + Alt + Esc 暂停共享。");
            return Disposition::Suppress;
        }

        if let Capture::Key {
            code: 0x1b,
            down,
            repeat,
        } = event
        {
            if self.suppress_escape {
                self.suppress_escape = down;
                return Disposition::Suppress;
            }
            if down {
                if self.gate && self.events.is_some() && !repeat && self.held.empty() {
                    if self.last_escape.take().is_some_and(|first| {
                        now.duration_since(first) <= Duration::from_millis(350)
                    }) {
                        let switched = if self.cursor.is_some() {
                            self.return_local(self.local.size.center())
                        } else {
                            self.enter_remote(self.remote.center())
                        };
                        self.suppress_escape = matches!(switched, Disposition::Park(_));
                        return switched;
                    }
                    self.last_escape = Some(now);
                } else {
                    self.last_escape = None;
                }
            }
        } else if matches!(event, Capture::Key { down: true, .. }) {
            self.last_escape = None;
        }

        // If the hook started after a physical press, its release still
        // belongs to the local desktop and must pass through.
        if self.cursor.is_some()
            && match event {
                Capture::Key {
                    code, down: false, ..
                }
                | Capture::Key {
                    code, repeat: true, ..
                } => !self.held.keys.contains(&code),
                Capture::Button {
                    button,
                    down: false,
                } => !self.held.buttons.contains(&button),
                _ => false,
            }
        {
            return Disposition::Pass;
        }
        match event {
            Capture::Key { code, down, .. } => self.held.key(code, down),
            Capture::Button { button, down } => self.held.button(button, down),
            _ => {}
        }
        if !self.gate || self.events.is_none() {
            return Disposition::Pass;
        }
        if self.cursor.is_none() {
            let Capture::Move { at, delta } = event else {
                return Disposition::Pass;
            };
            let relative = Point {
                x: at.x.saturating_sub(self.local.origin.x),
                y: at.y.saturating_sub(self.local.origin.y),
            };
            if !self.armed {
                self.armed = inset_contains(relative, self.local.size);
            }
            if !self.armed
                || !self.held.empty()
                || !outward(self.edge, relative, delta, self.local.size)
            {
                return Disposition::Pass;
            }
            let Some(anchor) = entered(
                self.edge,
                relative,
                self.local.size,
                self.remote,
                self.alignment,
            ) else {
                return Disposition::Pass;
            };
            return self.enter_remote(anchor);
        }

        let frame = match event {
            Capture::Move { delta, .. } => {
                let current = self.cursor.expect("active cursor");
                let proposed = Point {
                    x: current.x.saturating_add(delta.x.clamp(-2048, 2048)),
                    y: current.y.saturating_add(delta.y.clamp(-2048, 2048)),
                };
                let clamped = clamp(proposed, self.remote);
                // Return through the entry edge only after moving beyond it.
                if let Some(at) = returned(self.edge, proposed, self.remote)
                    .then(|| {
                        entered(
                            opposite(self.edge),
                            clamped,
                            self.remote,
                            self.local.size,
                            self.alignment,
                        )
                    })
                    .flatten()
                {
                    return self.return_local(at);
                }
                self.cursor = Some(clamped);
                motion(clamped, self.remote)
            }
            Capture::Button { button, down } => Event::Button { button, down },
            Capture::Key { code, down, .. } => Event::Key { code, down },
            Capture::Scroll { x, y } => Event::Scroll {
                x: x.clamp(-12000, 12000),
                y: y.clamp(-12000, 12000),
            },
            Capture::Lost => unreachable!(),
        };
        if self.send(frame) {
            Disposition::Suppress
        } else {
            Disposition::Pass
        }
    }

    fn enter_remote(&mut self, anchor: Point) -> Disposition {
        if !self.send(motion(anchor, self.remote)) {
            return Disposition::Pass;
        }
        self.last_escape = None;
        self.cursor = Some(anchor);
        Disposition::Park(global(self.local.size.center(), self.local.origin))
    }

    fn return_local(&mut self, at: Point) -> Disposition {
        self.cursor = None;
        self.armed = false;
        self.last_escape = None;
        if self.send(Event::Release) {
            Disposition::Park(global(at, self.local.origin))
        } else {
            Disposition::Pass
        }
    }
}

fn opposite(edge: Edge) -> Edge {
    match edge {
        Edge::Left => Edge::Right,
        Edge::Right => Edge::Left,
        Edge::Top => Edge::Bottom,
        Edge::Bottom => Edge::Top,
    }
}

fn clamp(p: Point, size: Size) -> Point {
    Point {
        x: p.x.clamp(0, size.width as i32 - 1),
        y: p.y.clamp(0, size.height as i32 - 1),
    }
}

fn inset_contains(at: Point, size: Size) -> bool {
    (12..size.width as i32 - 12).contains(&at.x) && (12..size.height as i32 - 12).contains(&at.y)
}

fn outward(edge: Edge, at: Point, delta: Point, size: Size) -> bool {
    // Only cross a near edge in the direction of motion. Reject synthetic
    // jumps from the middle and already-outside coordinates.
    let previous = Point {
        x: at.x.saturating_sub(delta.x),
        y: at.y.saturating_sub(delta.y),
    };
    let near = match edge {
        Edge::Right => {
            at.x >= size.width as i32 - 2 && previous.x >= size.width as i32 - 26 && delta.x > 0
        }
        Edge::Left => at.x <= 1 && previous.x <= 25 && delta.x < 0,
        Edge::Bottom => {
            at.y >= size.height as i32 - 2 && previous.y >= size.height as i32 - 26 && delta.y > 0
        }
        Edge::Top => at.y <= 1 && previous.y <= 25 && delta.y < 0,
    };
    let (parallel, across, length) = match edge {
        Edge::Left | Edge::Right => (at.y, delta.x, size.height),
        Edge::Top | Edge::Bottom => (at.x, delta.y, size.width),
    };
    near && across.unsigned_abs() <= 250
        && (0..length as i32).contains(&parallel)
        && at.x >= -8
        && at.y >= -8
        && at.x <= size.width as i32 + 7
        && at.y <= size.height as i32 + 7
}

fn entered(edge: Edge, point: Point, old: Size, new: Size, alignment: Alignment) -> Option<Point> {
    let at = clamp(point, old);
    let (value, source, destination) = match edge {
        Edge::Left | Edge::Right => (at.y, old.height, new.height),
        Edge::Top | Edge::Bottom => (at.x, old.width, new.width),
    };
    let mapped = match alignment {
        Alignment::Proportional => {
            (i64::from(value) * i64::from(destination - 1) / i64::from(source - 1)) as i32
        }
        Alignment::Start => value,
        Alignment::End => value + destination as i32 - source as i32,
    };
    if !(0..destination as i32).contains(&mapped) {
        return None;
    }
    Some(match edge {
        Edge::Left => Point {
            x: new.width as i32 - 9,
            y: mapped,
        },
        Edge::Right => Point { x: 8, y: mapped },
        Edge::Top => Point {
            x: mapped,
            y: new.height as i32 - 9,
        },
        Edge::Bottom => Point { x: mapped, y: 8 },
    })
}

fn returned(edge: Edge, position: Point, remote: Size) -> bool {
    match edge {
        Edge::Right => position.x < 0,
        Edge::Left => position.x >= remote.width as i32,
        Edge::Bottom => position.y < 0,
        Edge::Top => position.y >= remote.height as i32,
    }
}

fn global(p: Point, origin: Point) -> Point {
    Point {
        x: p.x + origin.x,
        y: p.y + origin.y,
    }
}

fn motion(p: Point, size: Size) -> Event {
    Event::Move {
        x: (i64::from(p.x) * 65535 / i64::from(size.width - 1)) as u16,
        y: (i64::from(p.y) * 65535 / i64::from(size.height - 1)) as u16,
    }
}

pub(crate) struct Receiver<'a> {
    platform: &'a dyn crate::input::InputPlatform,
    screen: Screen,
    held: Held,
    cursor: Option<Point>,
    pending: &'a std::sync::Mutex<Vec<Injection>>,
}

impl<'a> Receiver<'a> {
    pub fn new(
        platform: &'a dyn crate::input::InputPlatform,
        screen: Screen,
        pending: &'a std::sync::Mutex<Vec<Injection>>,
    ) -> Self {
        Self {
            platform,
            screen,
            held: Held::default(),
            cursor: None,
            pending,
        }
    }

    pub fn apply(&mut self, event: Event) -> crate::Result<()> {
        match event {
            Event::Release => self.release()?,
            Event::Move { x, y } => {
                let relative = Point {
                    x: (i64::from(x) * i64::from(self.screen.size.width - 1) / 65535) as i32,
                    y: (i64::from(y) * i64::from(self.screen.size.height - 1) / 65535) as i32,
                };
                let at = global(relative, self.screen.origin);
                let drag = [Button::Left, Button::Right, Button::Middle]
                    .into_iter()
                    .find(|button| self.held.buttons.contains(button));
                self.platform.inject(Injection::Move { at, drag })?;
                self.cursor = Some(at);
            }
            Event::Key { code, down }
                if self.cursor.is_some()
                    && (1..=0xfe).contains(&code)
                    && (down || self.held.keys.contains(&code)) =>
            {
                self.platform.inject(Injection::Key { code, down })?;
                self.held.key(code, down);
            }
            Event::Button { button, down } => {
                if let Some(at) = self.cursor {
                    if down || self.held.buttons.contains(&button) {
                        self.platform
                            .inject(Injection::Button { button, down, at })?;
                        self.held.button(button, down);
                    }
                }
            }
            Event::Scroll { x, y } if self.cursor.is_some() => {
                self.platform.inject(Injection::Scroll {
                    x: x.clamp(-12000, 12000),
                    y: y.clamp(-12000, 12000),
                })?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn release(&mut self) -> crate::Result<()> {
        let platform = self.platform;
        self.held.keys.retain(|&code| {
            platform
                .inject(Injection::Key { code, down: false })
                .is_err()
        });
        if let Some(at) = self.cursor {
            self.held.buttons.retain(|&button| {
                platform
                    .inject(Injection::Button {
                        button,
                        down: false,
                        at,
                    })
                    .is_err()
            });
        }
        if !self.held.empty() {
            return Err("系统暂不可用，正在重试释放远端输入。".into());
        }
        self.cursor = None;
        Ok(())
    }
}

impl Drop for Receiver<'_> {
    fn drop(&mut self) {
        if self.release().is_err() {
            let mut pending = self.pending.lock().unwrap();
            pending.extend(
                self.held
                    .keys
                    .drain()
                    .map(|code| Injection::Key { code, down: false }),
            );
            if let Some(at) = self.cursor {
                pending.extend(self.held.buttons.drain().map(|button| Injection::Button {
                    button,
                    down: false,
                    at,
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Screen {
        Screen {
            id: "local".into(),
            origin: Point::default(),
            size: Size {
                width: 1200,
                height: 800,
            },
            scale_percent: 100,
        }
    }

    #[test]
    fn alignment_limits_crossing_to_the_shared_segment() {
        let large = Size {
            width: 1920,
            height: 1080,
        };
        let small = Size {
            width: 1280,
            height: 720,
        };
        let at = Point { x: 100, y: 100 };
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            assert!(entered(edge, at, large, small, Alignment::End).is_none());
            assert!(entered(edge, at, large, small, Alignment::Start).is_some());
            let back = entered(opposite(edge), at, small, large, Alignment::End).unwrap();
            let roundtrip = entered(edge, back, large, small, Alignment::End).unwrap();
            assert_eq!(
                if matches!(edge, Edge::Left | Edge::Right) {
                    roundtrip.y
                } else {
                    roundtrip.x
                },
                100
            );
        }
    }

    #[test]
    fn a_deliberate_edge_crossing_enters_and_returns() {
        for (edge, at, delta) in [
            (Edge::Right, Point { x: 1199, y: 350 }, Point { x: 7, y: 0 }),
            (Edge::Left, Point { x: 0, y: 350 }, Point { x: -7, y: 0 }),
            (Edge::Top, Point { x: 600, y: 0 }, Point { x: 0, y: -7 }),
            (Edge::Bottom, Point { x: 600, y: 799 }, Point { x: 0, y: 7 }),
        ] {
            let (tx, mut rx) = mpsc::channel(8);
            let mut router = Router::new(
                screen(),
                Size {
                    width: 2560,
                    height: 1440,
                },
                edge,
                Alignment::Proportional,
                tx,
            );
            router.set_gate(true);
            router.captured(Capture::Move {
                at: Point { x: 600, y: 400 },
                delta,
            });
            assert!(matches!(
                router.captured(Capture::Move { at, delta }),
                Disposition::Park(_)
            ));
            assert!(matches!(rx.try_recv().unwrap(), Event::Move { .. }));
            assert_eq!(
                router.captured(Capture::Key {
                    code: 0x42,
                    down: true,
                    repeat: true
                }),
                Disposition::Pass
            );
            assert_eq!(
                router.captured(Capture::Key {
                    code: 0x42,
                    down: false,
                    repeat: false
                }),
                Disposition::Pass
            );

            assert_eq!(
                router.captured(Capture::Key {
                    code: 0x41,
                    down: true,
                    repeat: false
                }),
                Disposition::Suppress
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                Event::Key {
                    code: 0x41,
                    down: true
                }
            );
            assert!(matches!(
                router.captured(Capture::Move {
                    at,
                    delta: Point {
                        x: -3 * delta.x,
                        y: -3 * delta.y
                    }
                }),
                Disposition::Park(_)
            ));
            assert_eq!(rx.try_recv().unwrap(), Event::Release);
        }
    }

    #[test]
    fn double_escape_toggles_an_open_route() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut router = Router::new(
            screen(),
            screen().size,
            Edge::Right,
            Alignment::Proportional,
            tx,
        );
        let start = Instant::now();
        let esc = |down, repeat| Capture::Key {
            code: 0x1b,
            down,
            repeat,
        };
        let input = |router: &mut Router, ms, down, repeat| {
            router.captured_at(esc(down, repeat), start + Duration::from_millis(ms))
        };
        router.set_gate(true);
        assert_eq!(input(&mut router, 0, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 50, true, true), Disposition::Pass);
        assert_eq!(input(&mut router, 60, false, false), Disposition::Pass);
        assert_eq!(input(&mut router, 100, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 110, false, false), Disposition::Pass);
        assert_eq!(input(&mut router, 451, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 460, false, false), Disposition::Pass);
        router.set_gate(false);
        assert_eq!(input(&mut router, 470, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 480, false, false), Disposition::Pass);
        assert_eq!(input(&mut router, 485, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 486, false, false), Disposition::Pass);
        assert!(rx.try_recv().is_err());

        router.set_gate(true);
        assert_eq!(input(&mut router, 490, true, false), Disposition::Pass);
        assert_eq!(input(&mut router, 500, false, false), Disposition::Pass);
        assert_eq!(
            input(&mut router, 540, true, false),
            Disposition::Park(screen().size.center())
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            motion(screen().size.center(), screen().size)
        );
        assert_eq!(input(&mut router, 550, true, true), Disposition::Suppress);
        assert_eq!(input(&mut router, 560, false, false), Disposition::Suppress);
        assert!(rx.try_recv().is_err());

        assert_eq!(input(&mut router, 600, true, false), Disposition::Suppress);
        assert_eq!(input(&mut router, 610, false, false), Disposition::Suppress);
        assert_eq!(
            rx.try_recv().unwrap(),
            Event::Key {
                code: 0x1b,
                down: true
            }
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            Event::Key {
                code: 0x1b,
                down: false
            }
        );
        assert_eq!(
            input(&mut router, 650, true, false),
            Disposition::Park(screen().size.center())
        );
        assert_eq!(input(&mut router, 660, false, false), Disposition::Suppress);
        assert_eq!(rx.try_recv().unwrap(), Event::Release);
        assert!(router.cursor.is_none());

        for code in [0xa2, 0xa4] {
            assert_eq!(
                router.captured_at(
                    Capture::Key {
                        code,
                        down: true,
                        repeat: false
                    },
                    start + Duration::from_millis(700),
                ),
                Disposition::Pass
            );
        }
        assert_eq!(input(&mut router, 710, true, false), Disposition::Suppress);
        assert_eq!(rx.try_recv().unwrap(), Event::Release);
        assert!(router.fault().is_some());
    }

    #[test]
    fn overflow_cannot_keep_capturing_local_events() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut router = Router::new(
            screen(),
            screen().size,
            Edge::Right,
            Alignment::Proportional,
            tx,
        );
        router.set_gate(true);
        router.captured(Capture::Move {
            at: Point { x: 800, y: 400 },
            delta: Point { x: 5, y: 0 },
        });
        assert!(matches!(
            router.captured(Capture::Move {
                at: Point { x: 1199, y: 400 },
                delta: Point { x: 5, y: 0 }
            }),
            Disposition::Park(_)
        ));
        assert_eq!(
            router.captured(Capture::Key {
                code: 0x41,
                down: true,
                repeat: false
            }),
            Disposition::Pass
        );
        assert!(router.fault().is_some());
        assert!(rx.try_recv().is_ok());
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }
}

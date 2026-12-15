use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch, Notify},
    task::JoinHandle,
    time::{interval, sleep, timeout, MissedTickBehavior},
};
use uuid::Uuid;

use crate::{
    input::{Alignment, Disposition, Edge, Injection, InputPlatform, Screen, Size},
    route::{Event, Receiver, Router},
    share_transport as wire,
    store::Identity,
    Peer, Result, Role,
};

const PULSE: Duration = Duration::from_millis(250);
const LEASE: Duration = Duration::from_millis(900);
const HELLO: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SharingState {
    #[default]
    Off,
    Starting,
    AwaitingPeer,
    Listening,
    Connected {
        peer: String,
        remote_size: Option<Size>,
        paused: bool,
    },
    Failed(String),
    Emergency,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Focus {
    pub active: bool,
    pub revision: u64,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Desired {
    pub enabled: bool,
    pub role: Role,
    pub edge: Edge,
    pub alignment: Alignment,
    pub input_port: u16,
    pub target: Option<(Peer, SocketAddrV4)>,
    pub controller: Option<Peer>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Report {
    pub state: SharingState,
    pub screen: Option<Screen>,
    pub port: Option<u16>,
    generation: u64,
}

type Latest = Arc<Mutex<Report>>;

pub(crate) struct Sharing {
    desired: watch::Sender<(u64, Desired)>,
    report: Latest,
    worker: Option<thread::JoinHandle<()>>,
    pub changed: Arc<Notify>,
}

impl Sharing {
    pub fn start(
        platform: Arc<dyn InputPlatform>,
        identity: Arc<Identity>,
        ip: Ipv4Addr,
        focus: watch::Receiver<Focus>,
    ) -> std::io::Result<Self> {
        let (desired, incoming) = watch::channel((0, Desired::default()));
        let report = Arc::new(Mutex::new(Report::default()));
        let changed = Arc::new(Notify::new());
        let updater = Reporter {
            state: report.clone(),
            changed: changed.clone(),
            releases: Mutex::new(Vec::new()),
        };
        let worker = thread::Builder::new()
            .name("mouse-keyboard-input".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(run(incoming, platform, identity, ip, focus, &updater)),
                    Err(error) => updater
                        .update(|report| report.state = SharingState::Failed(error.to_string())),
                }
            })?;
        Ok(Self {
            desired,
            report,
            worker: Some(worker),
            changed,
        })
    }

    pub fn report(&self) -> Report {
        self.report.lock().unwrap().clone()
    }

    pub fn update(&self, next: Desired) {
        self.desired.send_if_modified(|(generation, desired)| {
            if desired == &next {
                return false;
            }
            *generation = generation.wrapping_add(1);
            *desired = next;
            true
        });
    }

    pub async fn stop(&self) -> Result<()> {
        self.update(Desired::default());
        let generation = self.desired.borrow().0;
        timeout(Duration::from_secs(2), async {
            loop {
                let changed = self.changed.notified();
                if self.report().generation == generation {
                    return;
                }
                changed.await;
            }
        })
        .await
        .map_err(|_| "输入服务正在停止，请稍后重试。")?;
        Ok(())
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        // Dropping the last sender wakes the select loop and drops its lease.
        let (replacement, _) = watch::channel((0, Desired::default()));
        drop(std::mem::replace(&mut self.desired, replacement));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Reporter {
    state: Latest,
    changed: Arc<Notify>,
    releases: Mutex<Vec<Injection>>,
}

impl Reporter {
    fn update(&self, update: impl FnOnce(&mut Report)) {
        let mut state = self.state.lock().unwrap();
        let before = state.clone();
        update(&mut state);
        if *state != before {
            self.changed.notify_one();
        }
    }

    fn retry_releases(&self, platform: &dyn InputPlatform) -> bool {
        let mut releases = self.releases.lock().unwrap();
        releases.retain(|&event| platform.inject(event).is_err());
        releases.is_empty()
    }

    fn phase(&self, state: SharingState) {
        self.update(|report| report.state = state);
    }
}

async fn run(
    mut commands: watch::Receiver<(u64, Desired)>,
    platform: Arc<dyn InputPlatform>,
    identity: Arc<Identity>,
    ip: Ipv4Addr,
    focus: watch::Receiver<Focus>,
    reporter: &Reporter,
) {
    loop {
        let (generation, desired) = commands.borrow_and_update().clone();
        let screen = platform.primary_screen().ok().filter(Screen::usable);
        reporter.update(|report| {
            *report = Report {
                state: if desired.enabled {
                    SharingState::Starting
                } else {
                    SharingState::Off
                },
                screen: screen.clone(),
                port: None,
                generation,
            }
        });
        if !reporter.retry_releases(&*platform) {
            reporter.phase(SharingState::Failed(
                "恢复系统输入权限后将继续释放远端按键。".into(),
            ));
            tokio::select! {
                result = commands.changed() => if result.is_err() { break; },
                _ = sleep(PULSE) => {},
            }
            continue;
        }
        if !desired.enabled {
            // Expose desktop geometry even while paused. No native hook is installed.
            tokio::select! {
                result = commands.changed() => if result.is_err() { break; },
                _ = sleep(Duration::from_secs(2)) => {},
            }
            continue;
        }
        let body = async {
            let screen = screen.ok_or("无法读取本机主屏。请确认显示器已连接。")?;
            match desired.role {
                Role::Server => match desired.target {
                    Some((peer, remote)) => {
                        let bound = SocketAddrV4::new(ip, 0);
                        let channel =
                            wire::dial(&identity, bound, remote, peer.fingerprint).await?;
                        control(
                            channel,
                            &*platform,
                            identity.id,
                            Controller {
                                peer,
                                screen,
                                edge: desired.edge,
                                alignment: desired.alignment,
                                focus: focus.clone(),
                                reporter,
                            },
                        )
                        .await
                    }
                    None => {
                        reporter.phase(SharingState::AwaitingPeer);
                        std::future::pending().await
                    }
                },
                Role::Client => match desired.controller {
                    Some(peer) => {
                        serve(
                            &*platform,
                            &identity,
                            SocketAddrV4::new(ip, desired.input_port),
                            screen,
                            peer,
                            focus.clone(),
                            reporter,
                        )
                        .await
                    }
                    None => {
                        reporter.phase(SharingState::AwaitingPeer);
                        std::future::pending().await
                    }
                },
                Role::Unselected => Err("请先选择本机角色。".into()),
            }
        };
        let result = tokio::select! {
            biased;
            change = commands.changed() => {
                if change.is_err() { break; }
                continue;
            }
            result = body => result,
        };
        if matches!(
            reporter.state.lock().unwrap().state,
            SharingState::Emergency
        ) {
            if commands.changed().await.is_err() {
                break;
            }
            continue;
        }
        reporter.update(|report| {
            report.port = None;
            report.state = SharingState::Failed(
                result
                    .err()
                    .map_or_else(|| "输入会话已结束。".into(), |e| e.to_string()),
            );
        });
        tokio::select! {
            change = commands.changed() => if change.is_err() { break; },
            _ = sleep(Duration::from_secs(2)) => {},
        }
    }
}

#[derive(Serialize, Deserialize)]
enum ToReceiver {
    Hello(Uuid),
    Input { epoch: u64, event: Event },
    Pulse,
}

#[derive(Serialize, Deserialize)]
enum ToController {
    Welcome { id: Uuid, size: Size, gate: Gate },
    Gate(Gate),
    Pulse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Gate {
    open: bool,
    epoch: u64,
}

impl From<Focus> for Gate {
    fn from(focus: Focus) -> Self {
        Self {
            open: !focus.active,
            epoch: focus.revision,
        }
    }
}

struct Pump<T> {
    frames: mpsc::Receiver<Result<T>>,
    task: JoinHandle<()>,
}

impl<T> Drop for Pump<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn pump<T: DeserializeOwned + Send + 'static>(mut recv: quinn::RecvStream) -> Pump<T> {
    let (tx, frames) = mpsc::channel(8);
    let task = tokio::spawn(async move {
        loop {
            let frame = wire::read(&mut recv).await;
            let failed = frame.is_err();
            if tx.send(frame).await.is_err() || failed {
                break;
            }
        }
    });
    Pump { frames, task }
}

fn ticker() -> tokio::time::Interval {
    let mut timer = interval(PULSE);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer
}

struct Controller<'a> {
    peer: Peer,
    screen: Screen,
    edge: Edge,
    alignment: Alignment,
    focus: watch::Receiver<Focus>,
    reporter: &'a Reporter,
}

async fn control(
    mut channel: wire::Channel,
    platform: &dyn InputPlatform,
    id: Uuid,
    controller: Controller<'_>,
) -> Result<()> {
    let Controller {
        peer,
        screen,
        edge,
        alignment,
        mut focus,
        reporter,
    } = controller;
    wire::write(&mut channel.send, &ToReceiver::Hello(id)).await?;
    let frame = timeout(HELLO, wire::read::<ToController>(&mut channel.recv)).await??;
    let ToController::Welcome {
        id: expected,
        size,
        gate: mut remote,
    } = frame
    else {
        return Err("对端未接受输入会话。".into());
    };
    if expected != peer.id || !size.usable() {
        return Err("接收端身份或主屏参数不匹配。".into());
    }
    let (tx, mut outgoing) = mpsc::channel(64);
    let router = Arc::new(Mutex::new(Router::new(
        screen.clone(),
        size,
        edge,
        alignment,
        tx,
    )));
    let router_for_hook = router.clone();
    let focus_for_hook = focus.clone();
    let gate_revision = Arc::new(std::sync::atomic::AtomicU64::new(focus.borrow().revision));
    let revision_for_hook = gate_revision.clone();
    let _hook = platform.capture(Arc::new(move |event| {
        let Ok(mut router) = router_for_hook.lock() else {
            return Disposition::Pass;
        };
        let focused = *focus_for_hook.borrow();
        if focused.active
            || focused.revision != revision_for_hook.load(std::sync::atomic::Ordering::Acquire)
        {
            router.set_gate(false);
        }
        router.captured(event)
    }))?;
    let mut incoming = pump::<ToController>(channel.recv);
    let mut heartbeat = ticker();
    let mut last_seen = tokio::time::Instant::now();
    let mut status = None;
    let mut previous_remote = remote;
    loop {
        let focused = *focus.borrow();
        let gate = remote.open && !focused.active;
        let local_changed =
            gate_revision.load(std::sync::atomic::Ordering::Acquire) != focused.revision;
        if local_changed || previous_remote != remote || (status == Some(true) && !gate) {
            router.lock().unwrap().set_gate(false);
            while outgoing.try_recv().is_ok() {}
            wire::write(
                &mut channel.send,
                &ToReceiver::Input {
                    epoch: remote.epoch,
                    event: Event::Release,
                },
            )
            .await?;
        }
        if focus.borrow().revision != focused.revision {
            continue;
        }
        if status != Some(gate) || local_changed || previous_remote != remote {
            gate_revision.store(focused.revision, std::sync::atomic::Ordering::Release);
            router.lock().unwrap().set_gate(gate);
            reporter.phase(SharingState::Connected {
                peer: peer.name.clone(),
                remote_size: Some(size),
                paused: !gate,
            });
            status = Some(gate);
            previous_remote = remote;
        }
        tokio::select! {
            biased;
            changed = focus.changed() => { changed?; }
            frame = incoming.frames.recv() => {
                match frame.ok_or("输入连接已结束。")?? {
                    ToController::Gate(gate) => remote = gate,
                    ToController::Pulse => {},
                    _ => return Err("对端发送了无效输入响应。".into()),
                }
                last_seen = tokio::time::Instant::now();
            }
            _ = heartbeat.tick() => {
                if last_seen.elapsed() >= LEASE { return Err("接收端无响应，已归还本机控制。".into()); }
                if platform.primary_screen().ok().as_ref() != Some(&screen) {
                    return Err("本机显示器已变化，已归还本机控制。".into());
                }
                wire::write(&mut channel.send, &ToReceiver::Pulse).await?;
            }
            event = outgoing.recv() => {
                let fault = router.lock().unwrap().fault();
                if let Some(reason) = fault {
                    let _ = wire::write(&mut channel.send, &ToReceiver::Input { epoch: remote.epoch, event: Event::Release }).await;
                    if reason.starts_with("已使用") { reporter.phase(SharingState::Emergency); }
                    return Err(reason.into());
                }
                let event = event.ok_or("本机输入已暂停。")?;
                if gate && focus.borrow().revision == focused.revision {
                    wire::write(&mut channel.send, &ToReceiver::Input { epoch: remote.epoch, event }).await?;
                }
            }
        }
    }
}

async fn serve(
    platform: &dyn InputPlatform,
    identity: &Identity,
    addr: SocketAddrV4,
    screen: Screen,
    peer: Peer,
    focus: watch::Receiver<Focus>,
    reporter: &Reporter,
) -> Result<()> {
    platform.check_injection()?;
    let endpoint = wire::listen(identity, addr, peer.fingerprint)?;
    reporter.update(|report| {
        report.state = SharingState::Listening;
        report.port = endpoint.local_addr().ok().map(|addr| addr.port());
    });
    loop {
        let channel = match wire::accept(&endpoint).await {
            Ok(channel) => channel,
            Err(_) => {
                sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        if let Err(error) = receive(
            channel,
            platform,
            screen.clone(),
            identity.id,
            &peer,
            focus.clone(),
            reporter,
        )
        .await
        {
            // Return to the listening state once old injected inputs have been released.
            reporter.phase(SharingState::Failed(error.to_string()));
            sleep(Duration::from_millis(200)).await;
        }
        if !reporter.retry_releases(platform) {
            return Err("系统暂不可用，正在重试释放远端输入。".into());
        }
        platform.check_injection()?;
        if platform.primary_screen().ok().as_ref() != Some(&screen) {
            return Err("接收端显示器已变化，正在刷新。".into());
        }
        reporter.phase(SharingState::Listening);
    }
}

async fn receive(
    mut channel: wire::Channel,
    platform: &dyn InputPlatform,
    screen: Screen,
    id: Uuid,
    peer: &Peer,
    mut focus: watch::Receiver<Focus>,
    reporter: &Reporter,
) -> Result<()> {
    let hello = timeout(HELLO, wire::read::<ToReceiver>(&mut channel.recv)).await??;
    if !matches!(hello, ToReceiver::Hello(expected) if expected == peer.id) {
        return Err("控制设备与现有配对不匹配。".into());
    }
    if platform.primary_screen().ok().as_ref() != Some(&screen) {
        return Err("接收端显示器已变化，正在刷新。".into());
    }
    let mut gate = Gate::from(*focus.borrow_and_update());
    wire::write(
        &mut channel.send,
        &ToController::Welcome {
            id,
            size: screen.size,
            gate,
        },
    )
    .await?;
    reporter.phase(SharingState::Connected {
        peer: peer.name.clone(),
        remote_size: None,
        paused: !gate.open,
    });
    let mut receiver = Receiver::new(platform, screen.clone(), &reporter.releases);
    let mut incoming = pump::<ToReceiver>(channel.recv);
    let mut heartbeat = ticker();
    let mut last_seen = tokio::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            changed = focus.changed() => {
                changed?;
                receiver.release()?;
                gate = Gate::from(*focus.borrow_and_update());
                wire::write(&mut channel.send, &ToController::Gate(gate)).await?;
                reporter.phase(SharingState::Connected { peer: peer.name.clone(), remote_size: None, paused: !gate.open });
            }
            _ = heartbeat.tick() => {
                if last_seen.elapsed() >= LEASE { return Err("主控端无响应，已释放远端输入。".into()); }
                platform.check_injection()?;
                if platform.primary_screen().ok().as_ref() != Some(&screen) {
                    return Err("接收端显示器已变化，已结束旧输入会话。".into());
                }
                wire::write(&mut channel.send, &ToController::Pulse).await?;
            }
            frame = incoming.frames.recv() => {
                match frame.ok_or("控制连接已结束。")?? {
                    ToReceiver::Pulse => {},
                    ToReceiver::Input { epoch, event }
                        if Gate::from(*focus.borrow()) == gate && gate.open && epoch == gate.epoch =>
                    {
                        receiver.apply(event)?;
                    }
                    ToReceiver::Input { .. } => {},
                    ToReceiver::Hello(_) => return Err("输入会话不允许重新声明身份。".into()),
                }
                last_seen = tokio::time::Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::{
        input::{Button, Injection},
        store::fingerprint,
        test_input::FakeInput,
    };

    #[tokio::test(flavor = "current_thread")]
    async fn receiver_watchdog_releases_keys_and_buttons_without_remote_close() {
        let controller = Identity::generate().unwrap();
        let receiver = Arc::new(Identity::generate().unwrap());
        let fake = Arc::new(FakeInput::default());
        *fake.refuse_ups.lock().unwrap() = 2;
        let (_focus, focus_rx) = watch::channel(Focus::default());
        let service = Sharing::start(
            fake.clone(),
            receiver.clone(),
            Ipv4Addr::LOCALHOST,
            focus_rx,
        )
        .unwrap();
        service.update(Desired {
            enabled: true,
            role: Role::Client,
            controller: Some(Peer {
                id: controller.id,
                name: "Controller".into(),
                role: Role::Server,
                fingerprint: fingerprint(controller.cert().as_ref()),
            }),
            ..Desired::default()
        });
        let port = timeout(HELLO, async {
            loop {
                if let Some(port) = service.report().port {
                    return port;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let target = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let mut session = wire::dial(
            &controller,
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            target,
            fingerprint(receiver.cert().as_ref()),
        )
        .await
        .unwrap();
        wire::write(&mut session.send, &ToReceiver::Hello(controller.id))
            .await
            .unwrap();
        assert!(matches!(
            wire::read::<ToController>(&mut session.recv).await.unwrap(),
            ToController::Welcome {
                gate: Gate { open: true, .. },
                ..
            }
        ));
        for input in [
            Event::Move { x: 20, y: 20 },
            Event::Key {
                code: 0x41,
                down: true,
            },
            Event::Button {
                button: Button::Left,
                down: true,
            },
        ] {
            wire::write(
                &mut session.send,
                &ToReceiver::Input {
                    epoch: 0,
                    event: input,
                },
            )
            .await
            .unwrap();
        }
        timeout(HELLO, async {
            loop {
                let inputs = fake.injected.lock().unwrap().clone();
                if inputs.contains(&Injection::Key {
                    code: 0x41,
                    down: false,
                }) {
                    assert!(inputs.contains(&Injection::Key {
                        code: 0x41,
                        down: true
                    }));
                    assert!(inputs.iter().any(|input| matches!(
                        input,
                        Injection::Button {
                            button: Button::Left,
                            down: false,
                            ..
                        }
                    )));
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // The sender did not release the inputs or close its stream.
        drop(session);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "../../../../protocol/interop.rs"]
mod interop;

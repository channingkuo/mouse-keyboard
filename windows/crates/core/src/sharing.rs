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
    clipboard::{
        self, ClipboardFilesStatus, ClipboardPlatform, ClipboardStatus, PreferenceReceiver,
    },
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
    pub clipboard: ClipboardStatus,
    pub clipboard_files: ClipboardFilesStatus,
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
        clipboard: Option<Arc<dyn ClipboardPlatform>>,
        (clipboard_enabled, clipboard_files_enabled): (PreferenceReceiver, PreferenceReceiver),
    ) -> std::io::Result<Self> {
        let (desired, incoming) = watch::channel((0, Desired::default()));
        let report = Arc::new(Mutex::new(Report::default()));
        let changed = Arc::new(Notify::new());
        let updater = Reporter {
            state: report.clone(),
            changed: changed.clone(),
            releases: Mutex::new(Vec::new()),
        };
        let clipboard = clipboard.map(|platform| {
            let report = report.clone();
            let changed = changed.clone();
            let mut service = clipboard::Service::new(
                platform,
                clipboard_enabled,
                Arc::new({
                    let report = report.clone();
                    let changed = changed.clone();
                    move |status| {
                        let mut report = report.lock().unwrap();
                        if report.clipboard != status {
                            report.clipboard = status;
                            changed.notify_one();
                        }
                    }
                }),
            );
            service.files_enabled = Some(clipboard_files_enabled);
            service.report_files = Some(Arc::new(move |status| {
                let mut report = report.lock().unwrap();
                if report.clipboard_files != status {
                    report.clipboard_files = status;
                    changed.notify_one();
                }
            }));
            service
        });
        let worker = thread::Builder::new()
            .name("mouse-keyboard-input".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(run(
                        incoming, platform, identity, ip, focus, &updater, clipboard,
                    )),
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
    clipboard: Option<clipboard::Service>,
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
                clipboard: if clipboard
                    .as_ref()
                    .is_some_and(|service| service.enabled.borrow().0)
                {
                    ClipboardStatus::Waiting
                } else {
                    ClipboardStatus::Off
                },
                clipboard_files: ClipboardFilesStatus::Off,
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
                        let mut channel =
                            wire::dial(&identity, bound, remote, peer.fingerprint).await?;
                        let file_capable = clipboard
                            .as_ref()
                            .is_some_and(|service| service.platform.supports_files());
                        let (mut size, mut gate, upgrade) =
                            hello(&mut channel, identity.id, peer.id, file_capable).await?;
                        if let Some(protocol) = upgrade.filter(|_| clipboard.is_some()) {
                            channel.connection.close(0_u8.into(), b"");
                            drop(channel);
                            channel = wire::dial_with_protocols(
                                &identity,
                                bound,
                                remote,
                                peer.fingerprint,
                                &[protocol],
                            )
                            .await?;
                            (size, gate, _) =
                                hello(&mut channel, identity.id, peer.id, file_capable).await?;
                        }
                        control(
                            channel,
                            (size, gate),
                            &*platform,
                            Controller {
                                peer,
                                screen,
                                edge: desired.edge,
                                alignment: desired.alignment,
                                focus: focus.clone(),
                                reporter,
                                clipboard: clipboard.as_ref(),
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
                            (reporter, clipboard.as_ref()),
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
            report.clipboard = if clipboard
                .as_ref()
                .is_some_and(|service| service.enabled.borrow().0)
            {
                ClipboardStatus::Waiting
            } else {
                ClipboardStatus::Off
            };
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
    Clipboard(clipboard::Message),
}

#[derive(Serialize, Deserialize)]
enum ToController {
    Welcome {
        id: Uuid,
        size: Size,
        gate: Gate,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "inputV2")]
        input_v2: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "inputV3")]
        input_v3: Option<bool>,
    },
    Gate(Gate),
    Pulse,
    Clipboard(clipboard::Message),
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
    clipboard: Option<&'a clipboard::Service>,
}

async fn hello(
    channel: &mut wire::Channel,
    id: Uuid,
    peer: Uuid,
    files: bool,
) -> Result<(Size, Gate, Option<&'static [u8]>)> {
    wire::write(&mut channel.send, &ToReceiver::Hello(id)).await?;
    let frame = timeout(HELLO, wire::read::<ToController>(&mut channel.recv)).await??;
    let ToController::Welcome {
        id: expected,
        size,
        gate,
        input_v2,
        input_v3,
    } = frame
    else {
        return Err("对端未接受输入会话。".into());
    };
    if expected != peer || !size.usable() {
        return Err("接收端身份或主屏参数不匹配。".into());
    }
    let upgrade = if channel.v2 {
        None
    } else if files && input_v3 == Some(true) && input_v2 == Some(true) {
        Some(wire::INPUT_V3)
    } else if input_v2 == Some(true) {
        Some(wire::INPUT_V2)
    } else {
        None
    };
    Ok((size, gate, upgrade))
}

fn attach_clipboard(
    channel: &wire::Channel,
    service: Option<&clipboard::Service>,
    controller: bool,
) -> Option<clipboard::Link> {
    let service = service?;
    if channel.v2 {
        Some(service.start_protocol(controller, channel.connection.clone(), channel.v3))
    } else {
        legacy_clipboard_status(service);
        None
    }
}

fn legacy_clipboard_status(service: &clipboard::Service) {
    let enabled = service.enabled.borrow().0;
    (service.report)(if enabled {
        ClipboardStatus::Unsupported
    } else {
        ClipboardStatus::Off
    });
    if let Some(report) = &service.report_files {
        report(
            if enabled
                && service
                    .files_enabled
                    .as_ref()
                    .is_some_and(|value| value.borrow().0)
            {
                ClipboardFilesStatus::Unsupported
            } else {
                ClipboardFilesStatus::Off
            },
        );
    }
}

async fn control(
    mut channel: wire::Channel,
    (size, mut remote): (Size, Gate),
    platform: &dyn InputPlatform,
    controller: Controller<'_>,
) -> Result<()> {
    let Controller {
        peer,
        screen,
        edge,
        alignment,
        mut focus,
        reporter,
        clipboard,
    } = controller;
    let mut link = attach_clipboard(&channel, clipboard, true);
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
                    ToController::Clipboard(message) if channel.v2 => {
                        if !clipboard::Link::forward(&mut link, message) {
                            reporter.update(|report| report.clipboard = ClipboardStatus::Failed);
                            wire::write(&mut channel.send, &ToReceiver::Clipboard(clipboard::Message::State(false))).await?;
                        }
                    }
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
                if !channel.v2 { if let Some(service) = clipboard { legacy_clipboard_status(service); } }
            }
            message = clipboard::Link::outgoing(&mut link) => {
                let message = message.unwrap_or_else(|| {
                    link = None;
                    reporter.update(|report| report.clipboard = ClipboardStatus::Failed);
                    clipboard::Message::State(false)
                });
                wire::write(&mut channel.send, &ToReceiver::Clipboard(message)).await?;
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
    (reporter, clipboard): (&Reporter, Option<&clipboard::Service>),
) -> Result<()> {
    platform.check_injection()?;
    let endpoint = if clipboard.is_some_and(|service| service.platform.supports_files()) {
        wire::listen_with_protocols(
            identity,
            addr,
            peer.fingerprint,
            &[wire::INPUT_V3, wire::INPUT_V2, wire::INPUT_V1],
        )?
    } else if clipboard.is_some() {
        wire::listen_with_protocols(
            identity,
            addr,
            peer.fingerprint,
            &[wire::INPUT_V2, wire::INPUT_V1],
        )?
    } else {
        wire::listen(identity, addr, peer.fingerprint)?
    };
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
            (reporter, clipboard),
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
        if let Some(service) = clipboard {
            (service.report)(if service.enabled.borrow().0 {
                ClipboardStatus::Waiting
            } else {
                ClipboardStatus::Off
            });
        }
    }
}

async fn receive(
    mut channel: wire::Channel,
    platform: &dyn InputPlatform,
    screen: Screen,
    id: Uuid,
    peer: &Peer,
    mut focus: watch::Receiver<Focus>,
    (reporter, clipboard): (&Reporter, Option<&clipboard::Service>),
) -> Result<()> {
    let hello = timeout(HELLO, wire::read::<ToReceiver>(&mut channel.recv)).await??;
    if !matches!(hello, ToReceiver::Hello(expected) if expected == peer.id) {
        return Err("控制设备与现有配对不匹配。".into());
    }
    if platform.primary_screen().ok().as_ref() != Some(&screen) {
        return Err("接收端显示器已变化，正在刷新。".into());
    }
    let mut waiting_for_upgrade = !channel.v2 && clipboard.is_some();
    let mut gate = Gate::from(*focus.borrow_and_update());
    wire::write(
        &mut channel.send,
        &ToController::Welcome {
            id,
            size: screen.size,
            gate,
            input_v2: waiting_for_upgrade.then_some(true),
            input_v3: (waiting_for_upgrade
                && clipboard.is_some_and(|service| service.platform.supports_files()))
            .then_some(true),
        },
    )
    .await?;
    reporter.phase(SharingState::Connected {
        peer: peer.name.clone(),
        remote_size: None,
        paused: !gate.open,
    });
    let mut link = attach_clipboard(&channel, clipboard, false);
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
                if !channel.v2 { if let Some(service) = clipboard { legacy_clipboard_status(service); } }
            }
            message = clipboard::Link::outgoing(&mut link) => {
                let message = message.unwrap_or_else(|| {
                    link = None;
                    reporter.update(|report| report.clipboard = ClipboardStatus::Failed);
                    clipboard::Message::State(false)
                });
                wire::write(&mut channel.send, &ToController::Clipboard(message)).await?;
            }
            frame = incoming.frames.recv() => {
                let frame = match frame.ok_or("控制连接已结束。")? {
                    Err(error) if waiting_for_upgrade && matches!(
                        error.downcast_ref::<quinn::ReadExactError>(),
                        Some(quinn::ReadExactError::FinishedEarly(0))
                    ) => return Ok(()),
                    result => result?,
                };
                waiting_for_upgrade = false;
                match frame {
                    ToReceiver::Pulse => {},
                    ToReceiver::Input { epoch, event }
                        if Gate::from(*focus.borrow()) == gate && gate.open && epoch == gate.epoch =>
                    {
                        receiver.apply(event)?;
                    }
                    ToReceiver::Input { .. } => {},
                    ToReceiver::Clipboard(message) if channel.v2 => {
                        if !clipboard::Link::forward(&mut link, message) {
                            reporter.update(|report| report.clipboard = ClipboardStatus::Failed);
                            wire::write(&mut channel.send, &ToController::Clipboard(clipboard::Message::State(false))).await?;
                        }
                    }
                    ToReceiver::Clipboard(_) => return Err("剪贴板消息需要 v2。".into()),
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
            None,
            (watch::channel((false, 0)).1, watch::channel((false, 0)).1),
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

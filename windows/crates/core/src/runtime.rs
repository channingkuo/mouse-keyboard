use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket as ProbeSocket},
    path::PathBuf,
    sync::{mpsc as response, Arc, RwLock},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use tokio::{
    net::UdpSocket,
    sync::{mpsc, oneshot, watch, Notify},
    task::JoinSet,
};
use uuid::Uuid;

use crate::{
    clipboard::{ClipboardFilesStatus, ClipboardPlatform, ClipboardStatus, PreferenceSender},
    discovery::{self, local_ip, Candidate, Device, Packet, Seen},
    input::{Alignment, Edge, InputPlatform, Layout, Screen},
    pairing::{self, Invitation, Target},
    sharing::{Desired, Focus, Sharing, SharingState},
    store::{fingerprint, valid_name, Config, Identity, Store},
    Language, Peer, Result, Role,
};

#[derive(Clone)]
pub enum Command {
    Rename(String),
    SetRole(Role),
    SetEdge(Edge),
    SetAlignment(Alignment),
    SetTarget(Uuid),
    SavePorts(Ports),
    CheckPorts,
    Scan,
    Arm,
    Pair(SocketAddrV4, Option<Uuid>),
    Decide { token: u64, approve: bool },
    Cancel,
    Remove(Uuid),
    ToggleSharing,
    SaveLanguage(Language),
    SetClipboardEnabled(bool),
    SetClipboardFilesEnabled(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ports {
    pub discovery: u16,
    pub pairing: u16,
    pub input: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            discovery: discovery::PORT,
            pairing: pairing::PORT,
            input: 47835,
        }
    }
}

impl Ports {
    pub fn valid(self) -> bool {
        self.discovery >= 1024
            && self.pairing >= 1024
            && self.input >= 1024
            && self.discovery != self.pairing
            && self.discovery != self.input
            && self.pairing != self.input
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PortIssue {
    pub port: u16,
    pub reason: String,
}

pub type CommandResult = std::result::Result<(), String>;
type Request = (Command, Option<response::Sender<CommandResult>>);

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Pairing {
    #[default]
    Idle,
    Listening,
    Connecting,
    Compare {
        token: u64,
        name: String,
        code: String,
    },
    Confirmed {
        token: u64,
    },
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub ready: bool,
    pub can_configure: bool,
    pub port_issues: Vec<PortIssue>,
    pub input_port: u16,
    pub name: String,
    pub role: Role,
    pub language: Language,
    pub port: u16,
    pub discovery_port: u16,
    pub addresses: Vec<Ipv4Addr>,
    pub candidates: Vec<Candidate>,
    pub peers: Vec<Peer>,
    pub pairing: Pairing,
    pub layout: Layout,
    pub sharing_enabled: bool,
    pub clipboard_enabled: bool,
    pub clipboard_files_enabled: bool,
    pub clipboard_files_status: ClipboardFilesStatus,
    pub clipboard_status: ClipboardStatus,
    pub sharing_state: SharingState,
    pub screen: Option<Screen>,
    pub error: Option<String>,
}

type Shared = Arc<RwLock<Snapshot>>;

pub struct Runtime {
    commands: mpsc::Sender<Request>,
    state: Shared,
    stop: Option<oneshot::Sender<()>>,
    focus: watch::Sender<Focus>,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    pub fn start(wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let path =
            directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join("mouse-keyboard"));
        Self::spawn(path, Ipv4Addr::UNSPECIFIED, None, None, None, wake)
    }

    pub fn start_with_input(
        platform: Arc<dyn InputPlatform>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let path =
            directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join("mouse-keyboard"));
        Self::spawn(
            path,
            Ipv4Addr::UNSPECIFIED,
            None,
            Some(platform),
            None,
            wake,
        )
    }

    pub fn start_with_clipboard(
        platform: Arc<dyn InputPlatform>,
        clipboard: Arc<dyn ClipboardPlatform>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let path =
            directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join("mouse-keyboard"));
        Self::spawn(
            path,
            Ipv4Addr::UNSPECIFIED,
            None,
            Some(platform),
            Some(clipboard),
            wake,
        )
    }

    pub fn set_configuration_focused(&self, focused: bool) {
        self.focus.send_if_modified(|current| {
            if current.active == focused {
                return false;
            }
            current.active = focused;
            current.revision = current.revision.wrapping_add(1);
            true
        });
    }

    fn spawn(
        path: Option<PathBuf>,
        ip: Ipv4Addr,
        ports: Option<(u16, u16)>,
        platform: Option<Arc<dyn InputPlatform>>,
        clipboard: Option<Arc<dyn ClipboardPlatform>>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (commands, rx) = mpsc::channel(16);
        let (stop, shutdown) = oneshot::channel();
        let (focus, focus_rx) = watch::channel(Focus::default());
        let state = Arc::new(RwLock::new(Snapshot::default()));
        let shared = state.clone();
        let worker = thread::Builder::new()
            .name("mouse-keyboard-runtime".into())
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let path = path.ok_or("找不到本机用户数据目录。")?;
                    let store = Store::open(path)?;
                    let name = std::env::var("COMPUTERNAME")
                        .ok()
                        .or_else(|| std::env::var("HOSTNAME").ok())
                        .filter(|name| valid_name(name))
                        .unwrap_or_else(|| "本机".into());
                    let (config, identity) = store.load(name)?;
                    let (udp, quic) = ports.unwrap_or((config.discovery_port, config.pairing_port));
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(async {
                            let identity = Arc::new(identity);
                            let (clipboard_preference, clipboard_rx) =
                                watch::channel((config.clipboard_enabled, 0));
                            let (clipboard_files_preference, clipboard_files_rx) =
                                watch::channel((config.clipboard_files_enabled, 0));
                            let sharing = platform
                                .map(|platform| {
                                    Sharing::start(
                                        platform,
                                        identity.clone(),
                                        ip,
                                        focus_rx,
                                        clipboard,
                                        (clipboard_rx, clipboard_files_rx),
                                    )
                                })
                                .transpose()?;
                            let mut state = Worker::new(
                                store,
                                config,
                                identity,
                                (ip, udp, quic),
                                sharing,
                                (clipboard_preference, clipboard_files_preference),
                            )?;
                            state.run(rx, shutdown, &shared, &wake).await
                        })
                })();
                if let Err(error) = result {
                    publish(
                        &shared,
                        Snapshot {
                            error: Some(error.to_string()),
                            ..Snapshot::default()
                        },
                        &wake,
                    );
                }
            })?;
        Ok(Self {
            commands,
            state,
            stop: Some(stop),
            focus,
            worker: Some(worker),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.read().unwrap().clone()
    }

    pub fn send(&self, command: Command) -> std::result::Result<(), &'static str> {
        self.queue(command, None)
    }

    pub fn submit(
        &self,
        command: Command,
    ) -> std::result::Result<response::Receiver<CommandResult>, &'static str> {
        let (tx, rx) = response::channel();
        self.queue(command, Some(tx))?;
        Ok(rx)
    }

    fn queue(
        &self,
        command: Command,
        completion: Option<response::Sender<CommandResult>>,
    ) -> std::result::Result<(), &'static str> {
        self.commands
            .try_send((command, completion))
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => "操作繁忙，请稍后重试。",
                mpsc::error::TrySendError::Closed(_) => "后台服务已停止。",
            })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn publish(state: &Shared, snapshot: Snapshot, wake: &impl Fn()) {
    {
        let mut current = state.write().unwrap();
        if *current == snapshot {
            return;
        }
        *current = snapshot;
    }
    wake();
}

struct Worker {
    store: Store,
    config: Config,
    device_id: Uuid,
    local_fingerprint: [u8; 32],
    ip: Ipv4Addr,
    identity: Arc<Identity>,
    udp: Option<UdpSocket>,
    port_issues: Vec<PortIssue>,
    discovery_port: u16,
    endpoint: Option<quinn::Endpoint>,
    reserve_pairing_port: bool,
    port: u16,
    addresses: Vec<Ipv4Addr>,
    candidates: HashMap<Uuid, Seen>,
    tasks: JoinSet<Result<Peer>>,
    invitation: Option<oneshot::Sender<bool>>,
    token: u64,
    armed_until: Option<Instant>,
    sharing: Option<Sharing>,
    clipboard_preference: PreferenceSender,
    clipboard_files_preference: PreferenceSender,
    sharing_enabled: bool,
    active_target: Option<(Peer, SocketAddrV4)>,
    pairing: Pairing,
    error: Option<String>,
}

impl Worker {
    fn new(
        store: Store,
        config: Config,
        identity: Arc<Identity>,
        ports: (Ipv4Addr, u16, u16),
        sharing: Option<Sharing>,
        (clipboard_preference, clipboard_files_preference): (PreferenceSender, PreferenceSender),
    ) -> Result<Self> {
        let (ip, mut discovery_port, mut port) = ports;
        let udp = bind_discovery(ip, discovery_port);
        if discovery_port == 0 {
            discovery_port = udp
                .as_ref()
                .map_err(|error| error.to_string())?
                .local_addr()?
                .port();
        }
        // Test runtimes keep the OS-assigned port bound for their lifetime.
        let reserve_pairing_port = port == 0;
        let endpoint = if reserve_pairing_port {
            let endpoint = pairing::endpoint(&identity, SocketAddrV4::new(ip, port))?;
            port = endpoint.local_addr()?.port();
            Some(endpoint)
        } else {
            None
        };
        let mut state = Self {
            store,
            config,
            device_id: identity.id,
            local_fingerprint: fingerprint(identity.cert().as_ref()),
            ip,
            identity,
            discovery_port,
            udp: udp.ok(),
            port_issues: Vec::new(),
            endpoint,
            reserve_pairing_port,
            port,
            addresses: Vec::new(),
            candidates: HashMap::new(),
            tasks: JoinSet::new(),
            invitation: None,
            token: 0,
            armed_until: None,
            sharing,
            clipboard_preference,
            clipboard_files_preference,
            sharing_enabled: false,
            active_target: None,
            pairing: Pairing::Idle,
            error: None,
        };
        state.check_ports();
        Ok(state)
    }

    fn check_ports(&mut self) {
        self.port_issues.clear();
        if self.udp.is_none() {
            match bind_discovery(self.ip, self.discovery_port) {
                Ok(socket) => self.udp = Some(socket),
                Err(error) => self.port_issues.push(PortIssue {
                    port: self.discovery_port,
                    reason: error.to_string(),
                }),
            }
        }
        for (port, owned) in [
            (self.port, self.endpoint.is_some()),
            (
                self.config.input_port,
                self.input_port() == Some(self.config.input_port),
            ),
        ] {
            if !owned {
                if let Err(error) = ProbeSocket::bind(SocketAddrV4::new(self.ip, port)) {
                    self.port_issues.push(PortIssue {
                        port,
                        reason: error.to_string(),
                    });
                }
            }
        }
    }

    fn device(&self) -> Device {
        Device {
            id: self.device_id,
            name: self.config.name.clone(),
            role: self.config.role,
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut candidates: Vec<_> = self
            .candidates
            .values()
            .map(|seen| seen.candidate.clone())
            .collect();
        candidates.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let report = self
            .sharing
            .as_ref()
            .map(Sharing::report)
            .unwrap_or_default();
        Snapshot {
            ready: self.udp.is_some(),
            can_configure: true,
            port_issues: self.port_issues.clone(),
            input_port: self.config.input_port,
            name: self.config.name.clone(),
            role: self.config.role,
            language: self.config.language,
            port: self.port,
            discovery_port: self.discovery_port,
            addresses: self.addresses.clone(),
            candidates,
            peers: self.config.peers.clone(),
            pairing: self.pairing.clone(),
            layout: self.config.layout,
            sharing_enabled: self.sharing_enabled,
            clipboard_enabled: self.config.clipboard_enabled,
            clipboard_files_enabled: self.config.clipboard_files_enabled,
            clipboard_files_status: if self.config.clipboard_enabled
                && self.config.clipboard_files_enabled
            {
                if !matches!(report.state, SharingState::Connected { .. })
                    || report.clipboard_files == ClipboardFilesStatus::Off
                {
                    ClipboardFilesStatus::Waiting
                } else {
                    report.clipboard_files
                }
            } else {
                ClipboardFilesStatus::Off
            },
            clipboard_status: if self.config.clipboard_enabled {
                report.clipboard
            } else {
                ClipboardStatus::Off
            },
            sharing_state: report.state,
            screen: report.screen,
            error: self.error.clone(),
        }
    }

    async fn run(
        &mut self,
        mut commands: mpsc::Receiver<Request>,
        mut shutdown: oneshot::Receiver<()>,
        state: &Shared,
        wake: &impl Fn(),
    ) -> Result<()> {
        let (events_tx, mut events) = mpsc::channel(1);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut next_scan = Instant::now();
        let mut bytes = [0; discovery::LIMIT + 1];
        let mut receive_again = Instant::now();
        let input_changed = self.sharing.as_ref().map_or_else(
            || Arc::new(Notify::new()),
            |sharing| sharing.changed.clone(),
        );
        let mut advertised = None;
        loop {
            self.refresh_sharing();
            publish(state, self.snapshot(), wake);
            tokio::select! {
                _ = &mut shutdown => break,
                _ = input_changed.notified() => {
                    let current = self.input_port();
                    if current != advertised {
                        advertised = current;
                        let _ = self.scan().await;
                    }
                }
                cmd = commands.recv() => {
                    let Some((cmd, completion)) = cmd else { break };
                    let result = self.command(cmd, &events_tx).await.map_err(|err| err.to_string());
                    if let Err(error) = &result {
                        self.error = Some(error.clone());
                    }
                    if let Some(completion) = completion {
                        publish(state, self.snapshot(), wake);
                        let _ = completion.send(result);
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    self.candidates.retain(|_, seen| seen.until > now);
                    if self.armed_until.is_some_and(|until| until <= now) {
                        self.cancel();
                        self.error = Some("等待配对超时，请重新开启接收。".into());
                    }
                    if now >= next_scan {
                        self.check_ports();
                        let _ = self.scan().await;
                        next_scan = now + Duration::from_secs(5);
                    }
                }
                received = async { self.udp.as_ref().unwrap().recv_from(&mut bytes).await }, if self.udp.is_some() && receive_again <= Instant::now() => {
                    // Windows can surface oversized UDP packets as WSAEMSGSIZE.
                    let (len, source) = match received {
                        Ok(packet) => packet,
                        Err(error) if matches!(error.raw_os_error(), Some(10040 | 10054)) => continue,
                        Err(error) => {
                            self.error = Some(format!("局域网发现暂时中断，正在重试。({error})"));
                            receive_again = Instant::now() + Duration::from_secs(1);
                            continue;
                        }
                    };
                    if let Some((packet, candidate)) = Packet::parse(&bytes[..len], source, self.device_id) {
                        if packet.query {
                            let reply = Packet::encode(self.device(), self.port, self.input_port(), false);
                            let _ = self.udp.as_ref().unwrap().send_to(&reply, source).await;
                        }
                        if self.candidates.len() < discovery::MAX_CANDIDATES || self.candidates.contains_key(&candidate.id) {
                            self.candidates.insert(candidate.id, Seen { candidate, until: Instant::now() + discovery::TTL });
                        }
                    }
                }
                incoming = async { self.endpoint.as_ref().unwrap().accept().await }, if self.endpoint.is_some() => {
                    let Some(incoming) = incoming else { continue };
                    let local = matches!(incoming.remote_address(), SocketAddr::V4(addr) if local_ip(*addr.ip()));
                    if local && self.armed_until.is_some_and(|until| until > Instant::now()) && self.tasks.is_empty() {
                        if incoming.remote_address_validated() {
                            self.begin(Target::Inbound(Box::new(incoming)), &events_tx);
                        } else {
                            let _ = incoming.retry();
                        }
                    } else {
                        incoming.refuse();
                    }
                }
                Some(invitation) = events.recv() => {
                    if !matches!(self.pairing, Pairing::Connecting) || invitation.generation != self.token { continue; }
                    if let Err(error) = self.config.allow_pair(&invitation.peer).and_then(|()| {
                        if invitation.peer.fingerprint == self.local_fingerprint {
                            Err("不能与本机身份配对。".into())
                        } else { Ok(()) }
                    }) {
                        self.cancel();
                        self.error = Some(error.to_string());
                    } else {
                        self.pairing = Pairing::Compare { token: self.token, name: invitation.peer.name, code: invitation.code };
                        self.invitation = Some(invitation.decision);
                    }
                }
                Some(result) = self.tasks.join_next(), if !self.tasks.is_empty() => {
                    self.invitation = None;
                    // Cancellation or revocation can race a completed task. Only
                    // the still-approved attempt may write to the trusted store.
                    if matches!(self.pairing, Pairing::Confirmed { .. }) {
                        if let Err(error) = result.map_err(Into::into).and_then(|p| p).and_then(|peer| self.add(peer)) {
                            self.error = Some(error.to_string());
                        }
                    } else if !matches!(self.pairing, Pairing::Idle) {
                        if let Err(error) = result.map_err(Into::into).and_then(|p| p) {
                            self.error = Some(error.to_string());
                        }
                    }
                    self.pairing = Pairing::Idle;
                    self.release_pairing_endpoint();
                }
            }
        }
        if let Some(endpoint) = &self.endpoint {
            endpoint.close(0_u8.into(), b"shutdown");
        }
        Ok(())
    }

    fn begin(&mut self, target: Target, events: &mpsc::Sender<Invitation>) {
        self.armed_until = None;
        self.pairing = Pairing::Connecting;
        self.error = None;
        // Reject queued invitations from any previous connection.
        self.token = self.token.wrapping_add(1);
        let local = self.device();
        let events = events.clone();
        self.tasks
            .spawn(pairing::pair(target, local, events, self.token));
    }

    fn cancel(&mut self) {
        self.armed_until = None;
        self.invitation = None;
        self.tasks.abort_all();
        self.release_pairing_endpoint();
        self.pairing = Pairing::Idle;
    }

    fn release_pairing_endpoint(&mut self) {
        if !self.reserve_pairing_port {
            self.endpoint = None;
        }
    }

    async fn scan(&mut self) -> Result<()> {
        let Some(socket) = &self.udp else {
            return Ok(());
        };
        let query = Packet::encode(self.device(), self.port, self.input_port(), true);
        self.addresses.clear();
        let mut broadcasts = Vec::new();
        if let Ok(interfaces) = if_addrs::get_if_addrs() {
            for interface in interfaces {
                if let if_addrs::IfAddr::V4(ip) = interface.addr {
                    if local_ip(ip.ip) && !ip.ip.is_loopback() {
                        self.addresses.push(ip.ip);
                        broadcasts.extend(ip.broadcast);
                    }
                }
            }
        }
        self.addresses.sort_unstable();
        self.addresses.dedup();
        broadcasts.push(Ipv4Addr::BROADCAST);
        broadcasts.sort_unstable();
        broadcasts.dedup();
        let mut sent = false;
        let mut error = None;
        for destination in broadcasts {
            let result = socket
                .send_to(&query, SocketAddrV4::new(destination, self.discovery_port))
                .await;
            match result {
                Ok(_) => sent = true,
                Err(err) => error = Some(err),
            }
        }
        if let Some(error) = error.filter(|_| !sent) {
            return Err(format!("无法发送局域网发现广播。({error})").into());
        }
        Ok(())
    }

    fn commit(&mut self, candidate: Config) -> Result<()> {
        self.store
            .save(&candidate)
            .map_err(|e| format!("无法保存配置。({e})"))?;
        self.config = candidate;
        Ok(())
    }

    fn add(&mut self, peer: Peer) -> Result<()> {
        self.config.allow_pair(&peer)?;
        let mut config = self.config.clone();
        config.peers.retain(|p| p.id != peer.id);
        config.peers.push(peer);
        self.commit(config)
    }

    async fn save_ports(&mut self, ports: Ports) -> Result<()> {
        if !ports.valid() {
            return Err(self
                .text(
                    "请输入三个不同的端口号（1024–65535）",
                    "Use three distinct ports from 1024 to 65535",
                )
                .into());
        }
        let current = Ports {
            discovery: self.discovery_port,
            pairing: self.port,
            input: self.config.input_port,
        };
        let replacement = if self.udp.is_none() || current.discovery != ports.discovery {
            Some(
                bind_discovery(self.ip, ports.discovery)
                    .map_err(|error| self.port_error(ports.discovery, error))?,
            )
        } else {
            None
        };
        for port in [ports.pairing, ports.input] {
            let owned = (port == current.discovery && self.udp.is_some())
                || (port == current.pairing && self.endpoint.is_some())
                || self.input_port() == Some(port);
            if !owned {
                ProbeSocket::bind(SocketAddrV4::new(self.ip, port))
                    .map_err(|error| self.port_error(port, error))?;
            }
        }
        if current != ports {
            self.stop_sharing().await?;
        }
        let mut config = self.config.clone();
        config.discovery_port = ports.discovery;
        config.pairing_port = ports.pairing;
        config.input_port = ports.input;
        self.commit(config)?;
        if current != ports {
            if current.pairing != ports.pairing {
                self.reserve_pairing_port = false;
            }
            self.cancel();
            self.candidates.clear();
            self.discovery_port = ports.discovery;
            self.port = ports.pairing;
        }
        if let Some(replacement) = replacement {
            self.udp = Some(replacement);
        }
        self.check_ports();
        let _ = self.scan().await;
        Ok(())
    }

    fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.config.language == Language::English {
            en
        } else {
            zh
        }
    }

    fn port_error(&self, port: u16, error: impl std::fmt::Display) -> String {
        format!("UDP {port} · {error}")
    }

    async fn command(&mut self, command: Command, events: &mpsc::Sender<Invitation>) -> Result<()> {
        if matches!(command, Command::CheckPorts) {
            let was_ready = self.udp.is_some();
            self.check_ports();
            if !was_ready && self.udp.is_some() {
                let _ = self.scan().await;
            }
            return Ok(());
        }
        self.error = None;
        match command {
            Command::CheckPorts => unreachable!(),
            Command::SavePorts(ports) => self.save_ports(ports).await?,
            Command::Rename(name) => {
                let name = name.trim();
                if !valid_name(name) {
                    return Err(self
                        .text("名称须为 1–32 个字符", "Use 1–32 characters")
                        .into());
                }
                let mut config = self.config.clone();
                config.name = name.into();
                config.uses_host_name = Some(false);
                self.commit(config)?;
                self.cancel();
                let _ = self.scan().await;
            }
            Command::SetRole(role) => {
                if self.config.role == role {
                    return Ok(());
                }
                let enabled = self.sharing_enabled;
                self.stop_sharing().await?;
                let mut config = self.config.clone();
                config.role = role;
                self.commit(config)?;
                self.cancel();
                self.sharing_enabled = enabled && self.selected_peer().is_some();
                let _ = self.scan().await;
            }
            Command::Remove(id) => {
                self.cancel();
                let enabled = self.sharing_enabled;
                self.stop_sharing().await?;
                let mut config = self.config.clone();
                config.peers.retain(|peer| peer.id != id);
                if config.layout.target == Some(id) {
                    config.layout.target = None;
                }
                self.commit(config)?;
                self.sharing_enabled = enabled && self.selected_peer().is_some();
            }
            Command::ToggleSharing => {
                if self.sharing_enabled {
                    self.stop_sharing().await?;
                } else {
                    if self.sharing.is_none() {
                        return Err("当前环境没有键鼠接口。".into());
                    }
                    if self.config.role == Role::Unselected {
                        return Err("请先选择本机角色。".into());
                    }
                    if self.selected_peer().is_none() {
                        return Err(self
                            .text("请先配对并选择设备", "Pair and select a device first")
                            .into());
                    }
                    self.sharing_enabled = true;
                }
            }
            Command::SetAlignment(_) | Command::SetEdge(_) | Command::SetTarget(_) => {
                let mut config = self.config.clone();
                match command {
                    Command::SetAlignment(alignment) => config.layout.alignment = alignment,
                    Command::SetEdge(edge) => config.layout.edge = edge,
                    Command::SetTarget(id) if config.peers.iter().any(|peer| peer.id == id) => {
                        config.layout.target = Some(id);
                    }
                    _ => {
                        return Err(self
                            .text("请先配对目标设备", "Pair the target device first")
                            .into())
                    }
                }
                let enabled = self.sharing_enabled;
                self.stop_sharing().await?;
                self.commit(config)?;
                self.sharing_enabled = enabled && self.selected_peer().is_some();
            }
            Command::SetClipboardEnabled(enabled) => {
                if self.config.clipboard_enabled != enabled {
                    let mut config = self.config.clone();
                    config.clipboard_enabled = enabled;
                    self.commit(config)?;
                    self.clipboard_preference.send_modify(|preference| {
                        preference.0 = enabled;
                        preference.1 = preference.1.wrapping_add(1);
                    });
                }
            }
            Command::SetClipboardFilesEnabled(enabled) => {
                if self.config.clipboard_files_enabled != enabled {
                    let mut config = self.config.clone();
                    config.clipboard_files_enabled = enabled;
                    self.commit(config)?;
                    self.clipboard_files_preference.send_modify(|preference| {
                        preference.0 = enabled;
                        preference.1 = preference.1.wrapping_add(1);
                    });
                }
            }
            Command::SaveLanguage(language) => {
                let mut config = self.config.clone();
                config.language = language;
                self.commit(config)?;
            }
            Command::Scan => self.scan().await?,
            Command::Arm => {
                self.ensure_pairable()?;
                if self.endpoint.is_none() {
                    self.endpoint = Some(
                        pairing::endpoint(&self.identity, SocketAddrV4::new(self.ip, self.port))
                            .map_err(|error| self.port_error(self.port, error))?,
                    );
                }
                self.armed_until = Some(Instant::now() + pairing::TIMEOUT);
                self.pairing = Pairing::Listening;
            }
            Command::Pair(addr, id) => {
                self.ensure_pairable()?;
                if !local_ip(*addr.ip()) || addr.port() < 1024 {
                    return Err(self
                        .text(
                            "请输入本地 IPv4 地址和可选端口",
                            "Enter a LAN IPv4 address and optional port",
                        )
                        .into());
                }
                let endpoint = pairing::endpoint(&self.identity, SocketAddrV4::new(self.ip, 0))?;
                self.begin(Target::Outbound(endpoint, addr, id), events);
            }
            Command::Decide { token, approve } => {
                if !matches!(self.pairing, Pairing::Compare { token: current, .. } if current == token)
                {
                    return Err("配对已失效，请重新发起。".into());
                }
                if let Some(decision) = self.invitation.take() {
                    decision
                        .send(approve)
                        .map_err(|_| "配对已结束，请重新发起。")?;
                    self.pairing = if approve {
                        Pairing::Confirmed { token }
                    } else {
                        Pairing::Idle
                    };
                }
            }
            Command::Cancel => self.cancel(),
        }
        Ok(())
    }

    fn input_port(&self) -> Option<u16> {
        self.sharing
            .as_ref()
            .and_then(|sharing| sharing.report().port)
    }

    async fn stop_sharing(&mut self) -> Result<()> {
        self.sharing_enabled = false;
        self.active_target = None;
        if let Some(sharing) = &self.sharing {
            sharing.stop().await?;
        }
        Ok(())
    }

    fn selected_peer(&self) -> Option<&Peer> {
        let peers = &self.config.peers;
        self.config
            .layout
            .target
            .and_then(|id| peers.iter().find(|peer| peer.id == id))
            .or_else(|| (peers.len() == 1).then(|| &peers[0]))
            .filter(|peer| {
                matches!(
                    (self.config.role, peer.role),
                    (Role::Server, Role::Client) | (Role::Client, Role::Server)
                )
            })
    }

    fn refresh_sharing(&mut self) {
        let Some(sharing) = &self.sharing else { return };
        let status = sharing.report().state;
        if status == SharingState::Emergency {
            self.sharing_enabled = false;
        }
        if !self.sharing_enabled {
            self.active_target = None;
            sharing.update(Desired::default());
            return;
        }
        let selected = self.selected_peer();
        let mut desired = Desired {
            enabled: true,
            role: self.config.role,
            edge: self.config.layout.edge,
            alignment: self.config.layout.alignment,
            input_port: self.config.input_port,
            ..Desired::default()
        };
        match self.config.role {
            Role::Server => {
                if !matches!(status, SharingState::Connected { .. }) {
                    self.active_target = selected.and_then(|peer| {
                        let candidate = &self.candidates.get(&peer.id)?.candidate;
                        if candidate.role != Role::Client {
                            return None;
                        }
                        Some((
                            peer.clone(),
                            SocketAddrV4::new(*candidate.address.ip(), candidate.input_port?),
                        ))
                    });
                }
                desired.target = self.active_target.clone();
            }
            Role::Client => {
                desired.controller = selected.cloned();
            }
            Role::Unselected => {}
        }
        sharing.update(desired);
    }

    fn ensure_pairable(&self) -> Result<()> {
        if self.config.role == Role::Unselected {
            return Err("请先在偏好设置中选择设备角色。".into());
        }
        if self.pairing != Pairing::Idle || !self.tasks.is_empty() {
            return Err("已有配对操作正在进行。".into());
        }
        Ok(())
    }
}

fn bind_discovery(ip: Ipv4Addr, port: u16) -> std::io::Result<UdpSocket> {
    let socket = ProbeSocket::bind(SocketAddrV4::new(ip, port))?;
    socket.set_nonblocking(true)?;
    socket.set_broadcast(true)?;
    UdpSocket::from_std(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(dir: &tempfile::TempDir) -> Runtime {
        Runtime::spawn(
            Some(dir.path().into()),
            Ipv4Addr::LOCALHOST,
            Some((0, 0)),
            None,
            None,
            || {},
        )
        .unwrap()
    }

    fn wait(runtime: &Runtime, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let state = runtime.snapshot();
            if predicate(&state) {
                return state;
            }
            assert!(
                Instant::now() < until,
                "runtime timeout: ready={}, pairing={:?}, error={:?}",
                state.ready,
                std::mem::discriminant(&state.pairing),
                state.error
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn set_role(runtime: &Runtime, name: &str, role: Role) -> Snapshot {
        wait(runtime, |s| s.ready);
        runtime.send(Command::Rename(name.into())).unwrap();
        runtime.send(Command::SetRole(role)).unwrap();
        wait(runtime, |s| s.role == role)
    }

    fn compare(runtime: &Runtime) -> (u64, String) {
        let s = wait(runtime, |s| matches!(s.pairing, Pairing::Compare { .. }));
        let Pairing::Compare { token, code, .. } = s.pairing else {
            unreachable!()
        };
        (token, code)
    }

    #[test]
    fn clipboard_preference_command_updates_snapshot_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = start(&dir);
        let initial = wait(&runtime, |snapshot| snapshot.ready);
        assert!(!initial.clipboard_enabled);
        assert!(!initial.clipboard_files_enabled);
        assert_eq!(initial.clipboard_status, ClipboardStatus::Off);
        runtime
            .submit(Command::SetClipboardEnabled(true))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let enabled = runtime.snapshot();
        assert!(enabled.clipboard_enabled);
        assert_eq!(enabled.sharing_enabled, initial.sharing_enabled);
        assert_eq!(enabled.port, initial.port);
        runtime
            .submit(Command::SetClipboardFilesEnabled(true))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(runtime.snapshot().clipboard_files_enabled);
        drop(runtime);

        let runtime = start(&dir);
        let restored = wait(&runtime, |snapshot| snapshot.ready);
        assert!(restored.clipboard_enabled);
        assert!(restored.clipboard_files_enabled);
        runtime
            .submit(Command::SetClipboardEnabled(false))
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let disabled = runtime.snapshot();
        assert!(!disabled.clipboard_enabled);
        assert!(disabled.clipboard_files_enabled);
        assert_eq!(disabled.clipboard_files_status, ClipboardFilesStatus::Off);
    }

    #[tokio::test]
    async fn cancelling_pairing_keeps_the_os_assigned_port_reserved() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        let (config, identity) = store.load("Studio".into()).unwrap();
        let mut worker = Worker::new(
            store,
            config,
            Arc::new(identity),
            (Ipv4Addr::LOCALHOST, 0, 0),
            None,
            (watch::channel((false, 0)).0, watch::channel((false, 0)).0),
        )
        .unwrap();
        let address = worker.endpoint.as_ref().unwrap().local_addr().unwrap();

        worker.cancel();

        assert!(worker.pairing == Pairing::Idle);
        assert!(worker.armed_until.is_none());
        assert_eq!(
            worker.endpoint.as_ref().and_then(|e| e.local_addr().ok()),
            Some(address)
        );
    }

    #[test]
    fn language_command_persists_without_cancelling_pairing_or_changing_profile() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = start(&dir);
        set_role(&runtime, "Studio", Role::Server);
        runtime.send(Command::Arm).unwrap();
        wait(&runtime, |s| s.pairing == Pairing::Listening);
        runtime
            .send(Command::SaveLanguage(Language::English))
            .unwrap();
        let state = wait(&runtime, |s| s.language == Language::English);
        assert_eq!(state.name, "Studio");
        assert_eq!(state.role, Role::Server);
        assert!(state.pairing == Pairing::Listening);
        assert!(state.error.is_none());
        drop(runtime);
        let runtime = start(&dir);
        let state = wait(&runtime, |s| s.ready);
        assert_eq!(state.language, Language::English);
        assert_eq!(state.name, "Studio");
    }

    #[test]
    fn two_runtimes_pair_over_quic_only_after_both_confirm_and_revoke_persists() {
        let a_dir = tempfile::tempdir().unwrap();
        let b_dir = tempfile::tempdir().unwrap();
        let a = start(&a_dir);
        let b = start(&b_dir);
        set_role(&a, "Studio", Role::Server);
        let b_state = set_role(&b, "Laptop", Role::Client);
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, b_state.port);

        // An unarmed device must refuse a connection.
        a.send(Command::Pair(address, None)).unwrap();
        wait(&a, |s| s.error.is_some() && s.pairing == Pairing::Idle);
        assert!(b.snapshot().peers.is_empty());

        b.send(Command::Arm).unwrap();
        wait(&b, |s| s.pairing == Pairing::Listening);
        a.send(Command::Pair(address, None)).unwrap();
        let (a_token, a_code) = compare(&a);
        let (b_token, b_code) = compare(&b);
        assert_eq!(a_code, b_code);
        a.send(Command::Decide {
            token: a_token,
            approve: true,
        })
        .unwrap();
        wait(&a, |s| matches!(s.pairing, Pairing::Confirmed { .. }));
        assert!(a.snapshot().peers.is_empty());
        assert!(b.snapshot().peers.is_empty());
        b.send(Command::Decide {
            token: b_token,
            approve: true,
        })
        .unwrap();
        let a_state = wait(&a, |s| s.peers.len() == 1);
        let b_state = wait(&b, |s| s.peers.len() == 1);
        assert_eq!(a_state.peers[0].name, "Laptop");
        assert_eq!(b_state.peers[0].name, "Studio");
        let switched = set_role(&a, "Studio", Role::Client);
        assert_eq!(switched.peers, a_state.peers);
        drop(a);
        drop(b);

        let a = start(&a_dir);
        let reloaded = wait(&a, |s| s.ready);
        assert_eq!(reloaded.peers, a_state.peers);
        assert_eq!(reloaded.role, Role::Client);
        a.send(Command::Remove(a_state.peers[0].id)).unwrap();
        wait(&a, |s| s.peers.is_empty());
        drop(a);
        assert!(wait(&start(&a_dir), |s| s.ready).peers.is_empty());
    }

    #[test]
    fn a_stale_approval_cannot_save_a_cancelled_attempt() {
        let a_dir = tempfile::tempdir().unwrap();
        let b_dir = tempfile::tempdir().unwrap();
        let a = start(&a_dir);
        let b = start(&b_dir);
        set_role(&a, "Studio", Role::Server);
        let remote = set_role(&b, "Laptop", Role::Client);
        b.send(Command::Arm).unwrap();
        wait(&b, |s| s.pairing == Pairing::Listening);
        a.send(Command::Pair(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, remote.port),
            None,
        ))
        .unwrap();
        let (a_token, _) = compare(&a);
        let (b_token, _) = compare(&b);
        a.send(Command::Cancel).unwrap();
        wait(&a, |s| s.pairing == Pairing::Idle);
        a.send(Command::Decide {
            token: a_token,
            approve: true,
        })
        .unwrap();
        b.send(Command::Decide {
            token: b_token,
            approve: true,
        })
        .unwrap();
        wait(&a, |s| s.error.is_some());
        wait(&b, |s| s.pairing == Pairing::Idle);
        assert!(a.snapshot().peers.is_empty());
        assert!(b.snapshot().peers.is_empty());
    }

    #[test]
    fn paired_runtimes_share_only_after_edge_entry_and_release_on_focus_and_stop() {
        use crate::{
            input::{Capture, Disposition, Injection, Point},
            test_input::FakeInput,
        };
        let a_dir = tempfile::tempdir().unwrap();
        let b_dir = tempfile::tempdir().unwrap();
        let fake_a = Arc::new(FakeInput::default());
        let fake_b = Arc::new(FakeInput::default());
        let start = |dir: &tempfile::TempDir, fake: Arc<FakeInput>| {
            Runtime::spawn(
                Some(dir.path().into()),
                Ipv4Addr::LOCALHOST,
                Some((0, 0)),
                Some(fake),
                None,
                || {},
            )
            .unwrap()
        };
        let a = start(&a_dir, fake_a.clone());
        let b = start(&b_dir, fake_b.clone());
        let a_state = set_role(&a, "Controller", Role::Server);
        let b_state = set_role(&b, "Receiver", Role::Client);
        b.send(Command::Arm).unwrap();
        wait(&b, |s| s.pairing == Pairing::Listening);
        a.send(Command::Pair(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, b_state.port),
            None,
        ))
        .unwrap();
        let (a_token, a_code) = compare(&a);
        let (b_token, b_code) = compare(&b);
        assert_eq!(a_code, b_code);
        a.send(Command::Decide {
            token: a_token,
            approve: true,
        })
        .unwrap();
        b.send(Command::Decide {
            token: b_token,
            approve: true,
        })
        .unwrap();
        wait(&a, |s| s.peers.len() == 1);
        wait(&b, |s| s.peers.len() == 1);

        a.send(Command::ToggleSharing).unwrap();
        wait(&a, |s| s.sharing_state == SharingState::AwaitingPeer);
        b.send(Command::ToggleSharing).unwrap();
        wait(&b, |s| s.sharing_state == SharingState::Listening);
        // Ask the production receiver's discovery socket for its actual
        // advertisement and deliver it to the controller on localhost.
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let probe = Device {
            id: Uuid::new_v4(),
            name: "Probe".into(),
            role: Role::Server,
        };
        socket
            .send_to(
                &Packet::encode(probe, 47834, None, true),
                (Ipv4Addr::LOCALHOST, b_state.discovery_port),
            )
            .unwrap();
        let mut bytes = [0; discovery::LIMIT];
        let len = socket.recv_from(&mut bytes).unwrap().0;
        socket
            .send_to(&bytes[..len], (Ipv4Addr::LOCALHOST, a_state.discovery_port))
            .unwrap();
        wait(&a, |s| {
            matches!(
                s.sharing_state,
                SharingState::Connected { paused: false, .. }
            )
        });
        assert_eq!(
            fake_a.capture_event(Capture::Key {
                code: 0x41,
                down: true,
                repeat: false
            }),
            Disposition::Pass
        );
        assert_eq!(
            fake_a.capture_event(Capture::Key {
                code: 0x41,
                down: false,
                repeat: false
            }),
            Disposition::Pass
        );
        let enter = || {
            let until = Instant::now() + Duration::from_secs(4);
            let delta = Point { x: 8, y: 0 };
            loop {
                fake_a.capture_event(Capture::Move {
                    at: Point { x: 600, y: 400 },
                    delta,
                });
                if matches!(
                    fake_a.capture_event(Capture::Move {
                        at: Point { x: 1199, y: 400 },
                        delta
                    }),
                    Disposition::Park(_)
                ) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "controller did not accept edge entry"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        let count = |event: Injection, minimum: usize| {
            let until = Instant::now() + Duration::from_secs(4);
            while fake_b
                .injected
                .lock()
                .unwrap()
                .iter()
                .filter(|&&item| item == event)
                .count()
                < minimum
            {
                assert!(Instant::now() < until, "missing injection");
                thread::sleep(Duration::from_millis(10));
            }
        };
        enter();
        let key = Capture::Key {
            code: 0xa2,
            down: true,
            repeat: false,
        };
        let down = Injection::Key {
            code: 0xa2,
            down: true,
        };
        let up = Injection::Key {
            code: 0xa2,
            down: false,
        };
        assert_eq!(fake_a.capture_event(key), Disposition::Suppress);
        count(down, 1);
        b.set_configuration_focused(true);
        count(up, 1);
        wait(&a, |s| {
            matches!(
                s.sharing_state,
                SharingState::Connected { paused: true, .. }
            )
        });
        assert_eq!(
            fake_a.capture_event(Capture::Key {
                code: 0xa2,
                down: false,
                repeat: false
            }),
            Disposition::Pass
        );
        b.set_configuration_focused(false);
        wait(&a, |s| {
            matches!(
                s.sharing_state,
                SharingState::Connected { paused: false, .. }
            )
        });
        enter();
        assert_eq!(fake_a.capture_event(key), Disposition::Suppress);
        count(down, 2);
        // Publish a short focus pulse without waiting for the receiver thread.
        b.set_configuration_focused(true);
        b.set_configuration_focused(false);
        count(up, 2);
        fake_a.capture_event(Capture::Key {
            code: 0xa2,
            down: false,
            repeat: false,
        });
        enter();
        assert_eq!(fake_a.capture_event(key), Disposition::Suppress);
        count(down, 3);
        drop(a);
        count(up, 3);
    }

    #[test]
    fn udp_query_gets_real_unicast_reply_with_active_quic_port() {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let service = start(&dir);
        let state = wait(&service, |s| s.ready);
        let port = state.discovery_port;
        let device = Device {
            id: Uuid::new_v4(),
            name: "Probe".into(),
            role: Role::Server,
        };
        socket
            .send_to(
                &Packet::encode(device.clone(), 47834, None, true),
                (Ipv4Addr::LOCALHOST, port),
            )
            .unwrap();
        let mut body = [0; discovery::LIMIT];
        let (len, source) = socket.recv_from(&mut body).unwrap();
        let (reply, _) = Packet::parse(&body[..len], source, device.id).unwrap();
        assert!(!reply.query);
        assert_eq!(reply.port, state.port);
        assert_eq!(
            wait(&service, |s| !s.candidates.is_empty()).candidates[0].name,
            "Probe"
        );
    }
}

import AppKit
import ApplicationServices
import Network

// The network callbacks, menu and event tap share the main dispatch queue.
// Authentication runs on the Security framework's verification queue.
final class Model {
  private(set) var state: Snapshot { didSet { updated?() } }
  var problem: String? { didSet { updated?() } }
  var updated: (() -> Void)?
  private(set) var portErrors = [String]() { didSet { updated?() } }
  var canConfigure: Bool { store != nil }
  private var profile = Profile()
  private var local: sec_identity_t?
  private var deviceID = ""
  private var store: Store?
  private var discovery: Discovery?
  private var seen = [String: Candidate]()
  private var pairListener, inputListener: NWListener?
  private var pairing: Pairing?
  private var session: Session?
  private var clipboard: ClipboardSync?
  private var outgoingTunnel: InputTunnel?
  private var pendingTunnels = [ObjectIdentifier: InputTunnel]()
  private let progress = ClipboardProgress()
  private let desktop = Desktop()
  private var clock: DispatchSourceTimer?
  private var focused = false
  private(set) var permissionFailure = false
  var hasAccess: Bool { controller ? AXIsProcessTrusted() : CGPreflightPostEventAccess() }

  func refreshPermissions() {
    if permissionFailure && hasAccess {
      permissionFailure = false
      problem = nil
      state.status = "off"
    }
  }
  private var advertised: UInt16?
  private var armDeadline = 0.0, retry = 0.0, scanAt = 0.0
  private var now: Double { ProcessInfo.processInfo.systemUptime }
  private var device: Device { Device(id: deviceID, name: profile.name, role: profile.role) }
  private var controller: Bool { profile.role == "Server" }

  init(state: Snapshot = Snapshot()) { self.state = state }

  func start() {
    DispatchQueue.global(qos: .userInitiated).async { [weak self] in
      do {
        let store = try Store()
        let (profile, identity) = try store.load()
        let credentials = try identity.credentials()
        DispatchQueue.main.async { [weak self] in
          guard let self else { return }
          self.local = credentials
          self.configure(store, profile, identity.id)
          self.launch()
        }
      } catch {
        DispatchQueue.main.async { [weak self] in self?.problem = error.localizedDescription }
      }
    }
  }
  func configure(_ store: Store, _ profile: Profile, _ id: String) {
    self.store = store
    self.profile = profile
    deviceID = id
    publish()
    checkPorts()
  }
  private func launch() {
    desktop.emergency = { [weak self] in
      self?.disable()
      self?.state.status = "emergency"
    }
    let timer = DispatchSource.makeTimerSource(queue: .main)
    timer.schedule(deadline: .now() + 0.25, repeating: 0.25)
    timer.setEventHandler { [weak self] in self?.tick() }
    clock = timer
    timer.resume()
  }

  // Only probe ports that aren't already held by our own listeners.
  func checkPorts() {
    guard canConfigure else { return }
    let ports = Ports(profile)
    var errors = [String]()
    if discovery == nil {
      do { install(try Discovery(ports.discovery)) } catch {
        errors.append(state.portError(error, port: ports.discovery, ports: ports))
      }
    }
    for (port, listener) in [(ports.pairing, pairListener), (ports.input, inputListener)]
    where listener == nil {
      do { try Discovery.checkAvailable(port) } catch {
        errors.append(state.portError(error, port: port, ports: ports))
      }
    }
    portErrors = errors
  }

  func savePorts(_ fields: [String]) throws {
    guard let store else { throw Failure("尚未启动") }
    guard let ports = Ports(fields: fields) else {
      throw Failure(
        state.t("请输入三个不同的端口号（1024–65535）", "Use three distinct ports from 1024 to 65535"))
    }
    let current = Ports(profile)
    var next = profile
    next.discoveryPort = ports.discovery
    next.pairingPort = ports.pairing
    next.inputPort = ports.input
    try next.validate(deviceID)
    // Reserve the new discovery socket before replacing the working configuration.
    let replacement: Discovery?
    do {
      replacement = discovery?.port == ports.discovery ? nil : try Discovery(ports.discovery)
    } catch { throw Failure(state.portError(error, port: ports.discovery, ports: ports)) }
    for port in [ports.pairing, ports.input] {
      if port == discovery?.port || (port == current.pairing && pairListener != nil)
        || (port == current.input && inputListener != nil)
      {
        continue
      }
      do { try Discovery.checkAvailable(port) } catch {
        throw Failure(state.portError(error, port: port, ports: ports))
      }
    }
    try store.save(next)
    problem = nil
    portErrors = []
    if current != ports {
      cancelPair()
      disable()
      seen.removeAll()
    }
    profile = next
    if let replacement { install(replacement) } else { scan() }
  }

  private func install(_ lan: Discovery) {
    discovery = lan
    lan.announce = { [weak self] query in
      guard let self else {
        return Announcement(device: Device(id: "", name: "", role: ""), port: 0, query: false)
      }
      return Announcement(
        device: self.device, port: self.profile.pairingPort, query: query,
        inputPort: self.advertised)
    }
    lan.discovered = { [weak self] c in
      guard let self, self.seen.count < 64 || self.seen[c.device.id] != nil else { return }
      self.seen[c.device.id] = c
      self.publish()
    }
    state.ready = true
    scan()
  }
  func stop() {
    clock?.cancel()
    cancelPair()
    disable()
    discovery = nil
    store = nil
  }
  func focus(_ value: Bool) {
    focused = value
    session?.focus(value)
  }
  private func publish() {
    var next = state
    next.ports = Ports(profile)
    next.name = profile.name
    next.role = profile.role
    next.language = profile.language ?? "Chinese"
    next.clipboardEnabled = profile.clipboardEnabled ?? false
    next.clipboardFilesEnabled = profile.clipboardFilesEnabled ?? false
    if !next.clipboardEnabled || !next.clipboardFilesEnabled { next.clipboardFilesStatus = .off }
    if !next.clipboardEnabled {
      next.clipboardStatus = .off
    } else if clipboard == nil {
      next.clipboardStatus = session?.connected == true ? .unsupported : .unavailable
    }
    next.layout = profile.layout ?? Layout()
    next.peers = profile.peers.map {
      Snapshot.Peer(id: $0.id, name: $0.name, role: $0.role, address: nil)
    }
    next.candidates = seen.values.map {
      Snapshot.Peer(
        id: $0.device.id, name: $0.device.name, role: $0.device.role,
        address: "\($0.host):\($0.port)")
    }.sorted { $0.id < $1.id }
    next.screen = Desktop.size
    next.addresses = (discovery?.addresses ?? []).map { "\($0):\(profile.pairingPort)" }
    state = next
  }
  private func scan() {
    scanAt = now + 5
    if local != nil { discovery?.scan() }
    publish()
  }
  private func tick() {
    if session == nil { desktop.release() }
    if state.pairing.phase == "listening" && now >= armDeadline {
      cancelPair()
      problem = "配对等待超时"
    }
    if now >= scanAt {
      seen = seen.filter { $0.value.expires > now }
      scan()
    }
    guard state.enabled else { return }
    do {
      guard hasAccess else {
        permissionFailure = true
        throw Failure(
          state.t(
            "请为当前应用开启辅助功能，授权后重新启用共享", "Allow Accessibility for this app, then enable sharing again")
        )
      }
      if let session, session.size != Desktop.size { throw Failure("显示器已变化，请重新开启共享") }
      if session == nil && outgoingTunnel == nil && inputListener == nil && now >= retry {
        try connect()
      }
    } catch {
      disable()
      state.status = "failed"
      problem = error.localizedDescription
    }
  }

  private func commit(_ next: Profile, restart: Bool = true) throws {
    guard let store else { throw Failure("尚未启动") }
    try next.validate(deviceID)
    try store.save(next)
    let resume = state.enabled && restart
    if restart { disable() }
    profile = next
    scan()
    if resume && profile.selected != nil {
      state.enabled = true
      tick()
    }
  }

  func send(_ action: String, _ value: String = "", token: UInt64 = 0) {
    permissionFailure = false
    problem = nil
    var next = profile
    do {
      guard state.ready, let local else { return }
      switch action {
      case "role":
        cancelPair()
        next.role = value
        try commit(next)
      case "rename":
        cancelPair()
        next.usesHostName = false
        next.name = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard validName(next.name) else {
          throw Failure(state.t("名称须为 1–32 个字符", "Use 1–32 characters"))
        }
        try commit(next, restart: false)
      case "alignment":
        next.layout?.alignment = Alignment(rawValue: value)
        try commit(next)
      case "edge":
        next.layout?.edge = value
        try commit(next)
      case "language":
        next.language = value
        try commit(next, restart: false)
      case "target":
        guard next.peers.contains(where: { $0.id == value }) else { return }
        next.layout?.target = value
        try commit(next)
      case "remove":
        cancelPair()
        next.peers.removeAll { $0.id == value }
        if next.layout?.target == value { next.layout?.target = nil }
        try commit(next)
      case "clipboard":
        next.clipboardEnabled = !(profile.clipboardEnabled ?? false)
        try commit(next, restart: false)
        clipboard?.setEnabled(next.clipboardEnabled ?? false)
      case "clipboardFiles":
        guard profile.clipboardEnabled == true else { return }
        next.clipboardFilesEnabled = !(profile.clipboardFilesEnabled ?? false)
        try commit(next, restart: false)
        clipboard?.setFilesEnabled(next.clipboardFilesEnabled ?? false)
      case "scan": scan()
      case "toggle":
        if state.enabled {
          disable()
        } else {
          guard profile.selected != nil else {
            throw Failure(state.t("请先配对并选择设备", "Pair and select a device first"))
          }
          if !hasAccess { Desktop.requestAccess(controller: controller) }
          state.enabled = true
          retry = 0
          tick()
        }
      case "arm":
        guard state.pairing.phase == "idle", profile.role != "Unselected" else { return }
        let listener = try NWListener(
          using: Service.pairing.parameters(local),
          on: NWEndpoint.Port(rawValue: profile.pairingPort)!)
        pairListener = listener
        armDeadline = now + 60
        state.pairing = .init(phase: "listening")
        listener.stateUpdateHandler = { [weak self, weak listener] status in
          guard let self, let listener, self.pairListener === listener else { return }
          if case .failed(let error) = status {
            self.cancelPair()
            self.problem = self.state.portError(
              error, port: self.profile.pairingPort, ports: self.state.ports)
          }
        }
        listener.newConnectionHandler = { [weak self, weak listener] c in
          acceptStream(c) { [weak self, weak listener] stream in
            guard let self, let listener, self.pairListener === listener,
              self.state.pairing.phase == "listening", self.now < self.armDeadline
            else {
              stream.cancel()
              return
            }
            self.begin(stream, false, nil)
          }
        }
        listener.start(queue: .main)
      case "pair", "address":
        guard state.pairing.phase == "idle", profile.role != "Unselected" else { return }
        let candidate = action == "pair" ? seen[value] : nil
        let parts = value.components(separatedBy: ":")
        let host = candidate?.host ?? parts[0].trimmingCharacters(in: .whitespacesAndNewlines)
        let port =
          candidate?.port ?? (parts.count == 1 ? profile.pairingPort : UInt16(parts[1]) ?? 0)
        guard action == "address" || candidate != nil, parts.count <= 2, localIP(host),
          port >= 1024, let ip = IPv4Address(host)
        else {
          throw Failure(state.t("请输入本地 IPv4 地址和可选端口", "Enter a LAN IPv4 address and optional port"))
        }
        begin(
          NWConnection(
            host: .ipv4(ip), port: NWEndpoint.Port(rawValue: port)!,
            using: Service.pairing.parameters(local)), true, candidate?.device.id)
      case "approve", "reject":
        guard let pairing, pairing.token == token, state.pairing.phase == "compare" else { return }
        if action == "reject" {
          self.pairing = nil
          state.pairing = .init()
          let listener = pairListener
          pairListener = nil
          pairing.complete = nil
          pairing.stream.send(Data([0]))
          pairing.stream.send(Data(), final: true)
          DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
            pairing.stream.cancel()
            listener?.cancel()
          }
        } else {
          state.pairing = .init(phase: "confirmed")
          pairing.approve()
        }
      case "cancel": cancelPair()
      default: break
      }
    } catch { problem = error.localizedDescription }
  }

  private func cancelPair() {
    pairListener?.cancel()
    pairListener = nil
    pairing?.stream.cancel()
    pairing = nil
    state.pairing = .init()
  }
  private func begin(_ c: NWConnection, _ outbound: Bool, _ expected: String?) {
    let p = Pairing(c, local: device, initiator: outbound, expected: expected)
    pairing = p
    state.pairing = .init(phase: "connecting")
    p.compare = { [weak self, weak p] peer, code in
      guard let self, let p, self.pairing === p else { throw Failure("请求已失效") }
      guard
        !self.profile.peers.contains(where: {
          ($0.id == peer.id) != ($0.fingerprint == peer.fingerprint)
        })
      else { throw Failure("设备证书已变化，请核实身份") }
      guard
        self.controller
          || !self.profile.peers.contains(where: { $0.role == "Server" && $0.id != peer.id })
      else { throw Failure("请先移除原主控设备") }
      guard
        self.profile.peers.count < 32 || self.profile.peers.contains(where: { $0.id == peer.id })
      else { throw Failure("已达到配对上限") }
      self.state.pairing = .init(phase: "compare", name: peer.name, code: code, token: p.token)
    }
    p.complete = { [weak self, weak p] result in
      guard let self, let p, self.pairing === p else { return }
      self.pairing = nil
      self.pairListener?.cancel()
      self.pairListener = nil
      self.state.pairing = .init()
      do {
        let peer = try result.get()
        var next = self.profile
        next.peers.removeAll { $0.id == peer.id }
        next.peers.append(peer)
        try self.commit(next)
      } catch { self.problem = error.localizedDescription }
    }
    p.start()
  }

  private func disable() {
    state.enabled = false
    desktop.stop()
    endSession()
    outgoingTunnel?.stop()
    outgoingTunnel = nil
    for tunnel in pendingTunnels.values { tunnel.stop() }
    pendingTunnels.removeAll()
    inputListener?.cancel()
    inputListener = nil
    state.status = "off"
    state.detail = nil
    if advertised != nil {
      advertised = nil
      scan()
    }
  }
  private func connect() throws {
    guard let peer = profile.selected, let local else {
      disable()
      return
    }
    if controller {
      guard let c = seen[peer.id], c.expires > now, c.device.role == "Client", let port = c.input
      else {
        if state.status != "waiting" { state.status = "waiting" }
        return
      }
      state.status = "starting"
      let endpoint = NWEndpoint.hostPort(
        host: .ipv4(IPv4Address(c.host)!), port: NWEndpoint.Port(rawValue: port)!)
      attach(
        NWConnection(to: endpoint, using: Service.input.parameters(local, pin: peer.fingerprint)),
        peer, endpoint: endpoint)
    } else {
      let port = Ports(profile).input
      let params = Service.input.parameters(
        local, pin: peer.fingerprint, protocols: [Service.inputV3.rawValue, Service.inputV2.rawValue, Service.input.rawValue])
      let l = try NWListener(using: params, on: NWEndpoint.Port(rawValue: port)!)
      inputListener = l
      l.stateUpdateHandler = { [weak self, weak l] status in
        guard let self, let l, self.inputListener === l else { return }
        if case .ready = status {
          self.state.status = "listening"
          self.advertised = port
          self.scan()
        }
        if case .failed(let e) = status {
          self.disable()
          self.problem = self.state.portError(e, port: port, ports: self.state.ports)
        }
      }
      l.newConnectionGroupHandler = { [weak self, weak l] group in
        guard let self, let l, self.inputListener === l, self.pendingTunnels.count < 4 else {
          group.cancel()
          return
        }
        let tunnel = InputTunnel(group, dial: false)
        let id = ObjectIdentifier(tunnel)
        self.pendingTunnels[id] = tunnel
        tunnel.control = { [weak self, weak tunnel] connection, service, prefix in
          guard let self, let tunnel, self.pendingTunnels.removeValue(forKey: id) != nil else {
            connection.cancel()
            return
          }
          if let current = self.session {
            guard current.service == .input, service.multiplexed else {
              tunnel.stop()
              return
            }
            self.desktop.stop()
            self.endSession()
          }
          self.attach(connection, peer, service: service, prefix: prefix, tunnel: tunnel)
        }
        tunnel.failed = { [weak self] _ in self?.pendingTunnels.removeValue(forKey: id)?.stop() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak self] in
          self?.pendingTunnels.removeValue(forKey: id)?.stop()
        }
        tunnel.start()
      }
      l.start(queue: .main)
    }
  }
  private func endSession() {
    clipboard?.stop()
    clipboard = nil
    session?.stop()
    session = nil
    state.clipboardStatus = state.clipboardEnabled ? .unavailable : .off
    state.clipboardFilesStatus = state.clipboardEnabled && state.clipboardFilesEnabled ? .waiting : .off
  }

  private func upgrade(_ endpoint: NWEndpoint, peer: Peer, service: Service) {
    guard let local, state.enabled else { return }
    endSession()
    let params = service.parameters(local, pin: peer.fingerprint)
    let tunnel = InputTunnel(
      NWConnectionGroup(with: NWMultiplexGroup(to: endpoint), using: params), dial: true, dialService: service)
    outgoingTunnel = tunnel
    tunnel.control = { [weak self, weak tunnel] c, service, prefix in
      guard let self, let tunnel, self.outgoingTunnel === tunnel else {
        c.cancel()
        return
      }
      self.outgoingTunnel = nil
      self.attach(c, peer, service: service, prefix: prefix, tunnel: tunnel)
    }
    let fail: (Error) -> Void = { [weak self, weak tunnel] error in
      guard let self, let tunnel, self.outgoingTunnel === tunnel else { return }
      self.outgoingTunnel = nil
      tunnel.stop()
      self.retry = self.now + 2
      self.state.status = "failed"
      self.state.detail = .error(error.localizedDescription)
    }
    tunnel.failed = fail
    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { fail(Failure("Input tunnel timed out")) }
    tunnel.start()
  }

  private func attach(
    _ connection: NWConnection, _ peer: Peer, endpoint: NWEndpoint? = nil,
    service: Service = .input, prefix: Data? = nil, tunnel: InputTunnel? = nil
  ) {
    let s = Session(
      connection, controller: controller, id: deviceID, peer: peer.id, size: Desktop.size,
      focused: focused, advertisesInputV2: !controller && service == .input, supportsInputV3: true,
      service: service, adopted: prefix, tunnel: tunnel)
    session = s
    tunnel?.failed = { [weak s] error in s?.fail(error) }
    if let endpoint {
      s.upgradesInput = { [weak self, weak s] service in
        guard let self, let s, self.session === s else { return }
        self.upgrade(endpoint, peer: peer, service: service)
      }
    }
    if service.multiplexed, let tunnel {
      let sync = ClipboardSync(
        session: s, tunnel: tunnel, enabled: state.clipboardEnabled,
        filesEnabled: state.clipboardFilesEnabled)
      sync.fileStatusChanged = { [weak self] status in
        guard let self, self.state.clipboardFilesStatus != status else { return }
        self.state.clipboardFilesStatus = status
      }
      clipboard = sync
      sync.statusChanged = { [weak self] status in
        guard let self, self.state.clipboardStatus != status else { return }
        self.state.clipboardStatus = status
      }
      sync.issue = { [weak self] description in self?.problem = description }
      sync.fileProgressChanged = { [weak self] fraction, cancel in
        guard let self else { return }
        DispatchQueue.main.async {
          self.progress.update(fraction, cancel: cancel, snapshot: self.state, files: true)
        }
      }
      sync.progressChanged = { [weak self] fraction, cancel in
        guard let self else { return }
        DispatchQueue.main.async {
          self.progress.update(fraction, cancel: cancel, snapshot: self.state)
        }
      }
    }
    s.changed = { [weak self, weak s] in
      guard let self, let s, self.session === s else { return }
      try self.desktop.configure(s, layout: self.state.layout)
      self.state.status = s.active ? "connected" : "paused"
      self.state.detail = .peer(peer.name)
      if self.state.clipboardEnabled && s.service == .input {
        self.state.clipboardStatus = .unsupported
        if self.state.clipboardFilesEnabled { self.state.clipboardFilesStatus = .unsupported }
      }
    }
    s.inject = { [weak self] event in try self?.desktop.apply(event) }
    s.failed = { [weak self, weak s] error in
      guard let self, let s, self.session === s else { return }
      self.desktop.stop()
      self.endSession()
      self.retry = self.now + 2
      self.state.status = self.controller ? "failed" : "listening"
      self.state.detail = .error(error.localizedDescription)
    }
    s.start()
  }
}

import AppKit
import Network

// Production v3 interoperability with a named pasteboard and the actual mounted files.
final class ClipboardFileInterop {
  private static var fixture: ClipboardFileInterop?
  private static let testBytes = 32 * 1024 * 1024
  private let local: Identity
  private let peer: String
  private let dial: Bool
  private let finderTest = ProcessInfo.processInfo.environment["MK_CLIPBOARD_FINDER_TEST"] != nil
  private lazy var pasteboard = finderTest ? NSPasteboard.general : NSPasteboard.withUniqueName()
  private let directory: URL
  private var listener: NWListener?
  private var tunnels: [ObjectIdentifier: InputTunnel] = [:]
  private var session: Session?
  private var clipboard: ClipboardSync?
  private var negotiated = false
  private var staged = false
  private var copied = false

  private init(_ local: Identity, peer: String, dial: Bool) throws {
    self.local = local
    self.peer = peer
    self.dial = dial
    directory = URL(fileURLWithPath: FileManager.default.currentDirectoryPath, isDirectory: true)
      .appendingPathComponent("mk-file-interop-\(UUID())", isDirectory: true)
    try FileManager.default.createDirectory(
      at: directory, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
  }

  static func start(_ args: [String]) throws {
    guard args.count == 4, ["dial", "listen"].contains(args[0]),
      let value = UInt16(args[1]), let port = NWEndpoint.Port(rawValue: value),
      validID(args[2]), args[3].count == 64
    else { throw Failure("Invalid file fixture options") }
    let pin = stride(from: 0, to: 64, by: 2).compactMap {
      UInt8(args[3].dropFirst($0).prefix(2), radix: 16)
    }
    guard pin.count == 32 else { throw Failure("Invalid file fixture pin") }
    let identity = try JSONDecoder().decode(
      Identity.self, from: FileHandle.standardInput.readDataToEndOfFile())
    let fixture = try ClipboardFileInterop(identity, peer: args[2], dial: args[0] == "dial")
    self.fixture = fixture
    let local = try identity.credentials()
    if fixture.dial {
      let endpoint = NWEndpoint.hostPort(host: .ipv4(IPv4Address("127.0.0.1")!), port: port)
      let bootstrap = Service.input.parameters(local, pin: pin)
      bootstrap.requiredInterfaceType = .loopback
      let session = Session(
        NWConnection(to: endpoint, using: bootstrap), controller: true, id: identity.id,
        peer: fixture.peer, size: Size(width: 1920, height: 1080), focused: false,
        supportsInputV3: true)
      fixture.session = session
      session.failed = { [weak fixture] error in fixture?.finish(error) }
      session.upgradesInput = { [weak fixture, weak session] service in
        guard let fixture, let session else { return }
        guard service == .inputV3 else { fixture.finish(Failure("v3 was not selected")); return }
        fixture.session = nil
        session.stop()
        let parameters = service.parameters(local, pin: pin)
        parameters.requiredInterfaceType = .loopback
        fixture.begin(NWConnectionGroup(with: NWMultiplexGroup(to: endpoint), using: parameters))
      }
      session.start()
    } else {
      let parameters = Service.input.parameters(
        local, pin: pin, protocols: [Service.inputV3.rawValue, Service.inputV2.rawValue, Service.input.rawValue])
      parameters.requiredInterfaceType = .loopback
      let listener = try NWListener(using: parameters, on: port)
      fixture.listener = listener
      listener.newConnectionGroupHandler = { fixture.begin($0) }
      listener.stateUpdateHandler = {
        if case .ready = $0 { output("ready") }
        if case .failed(let error) = $0 { fixture.finish(error) }
      }
      listener.start(queue: .main)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + (fixture.finderTest ? 120 : 24)) {
      fixture.finish(Failure("File clipboard fixture timed out"))
    }
  }

  private static func output(_ line: String) {
    print(line)
    fflush(stdout)
  }

  private func begin(_ group: NWConnectionGroup) {
    let tunnel = InputTunnel(group, dial: dial, dialService: .inputV3)
    let key = ObjectIdentifier(tunnel)
    tunnels[key] = tunnel
    tunnel.failed = { [weak self] _ in self?.tunnels.removeValue(forKey: key)?.stop() }
    tunnel.control = { [weak self, weak tunnel] connection, service, prefix in
      guard let self, let tunnel else { connection.cancel(); return }
      self.session?.stop()
      let session = Session(
        connection, controller: self.dial, id: self.local.id, peer: self.peer,
        size: Size(width: 1920, height: 1080), focused: false,
        advertisesInputV2: service == .input, supportsInputV3: true,
        service: service, adopted: prefix, tunnel: tunnel)
      self.session = session
      if service == .input {
        session.failed = { [weak self, weak session] _ in
          guard let self, self.session === session else { return }
          self.session = nil
          self.tunnels.removeValue(forKey: key)?.stop()
        }
      } else {
        guard service == .inputV3 else { self.finish(Failure("Unexpected file fixture ALPN")); return }
        session.failed = { [weak self] error in
          guard let self else { return }
          self.finish(self.copied ? nil : error)
        }
        let clipboard = ClipboardSync(
          session: session, tunnel: tunnel, enabled: false, pasteboard: self.pasteboard)
        self.clipboard = clipboard
        clipboard.fileStatusChanged = { [weak self] status in self?.update(status) }
        clipboard.issue = { [weak self] error in self?.finish(Failure(error)) }
        session.changed = { [weak clipboard] in
          DispatchQueue.main.async { clipboard?.setEnabled(true) }
        }
      }
      session.start()
    }
    tunnel.start()
  }

  private func update(_ status: ClipboardFilesStatus) {
    switch status {
    case .ready where !negotiated:
      negotiated = true
      Self.output("file-ready")
    case .paste where !staged:
      staged = true
      if finderTest {
        copied = true
        Self.output("finder-ready")
        return
      }
      do {
        guard let entries = pasteboard.pasteboardItems, entries.count == 2 else {
          throw Failure("Remote file items were not published")
        }
        let urls = entries.compactMap { $0.string(forType: .fileURL).flatMap(URL.init(string:)) }
        guard urls.count == 2 else { throw Failure("Missing Finder placeholder URLs") }
        Task { @MainActor in
          do {
            let directory = self.directory
            try await Task.detached {
              try Self.copyAndVerify(urls, into: directory.appendingPathComponent("paste-1"), measure: true)
              try Self.copyAndVerify(urls, into: directory.appendingPathComponent("paste-2"))
            }.value
            let source = self.directory.appendingPathComponent("原件.bin")
            var data = Self.pattern(multiplier: 3)
            data.append(0)
            try data.write(to: source)
            self.pasteboard.clearContents()
            guard self.pasteboard.writeObjects([source as NSURL]) else {
              throw Failure("Local file copy failed")
            }
            self.copied = true
            Self.output("pasted")
          } catch { self.finish(error) }
        }
      } catch {
        finish(error)
      }
    default: break
    }
  }

  private static func copyAndVerify(_ urls: [URL], into target: URL, measure: Bool = false) throws {
    try FileManager.default.createDirectory(at: target, withIntermediateDirectories: false)
    let start = ProcessInfo.processInfo.systemUptime
    for url in urls {
      try FileManager.default.copyItem(at: url, to: target.appendingPathComponent(url.lastPathComponent))
    }
    let elapsed = ProcessInfo.processInfo.systemUptime - start
    let expected = pattern(multiplier: 1)
    let payload = try Data(contentsOf: target.appendingPathComponent("图.bin"))
    let empty = try Data(contentsOf: target.appendingPathComponent("空.txt"))
    guard payload == expected, empty.isEmpty else {
      let difference = zip(payload, expected).enumerated().first { $0.element.0 != $0.element.1 }?.offset
      throw Failure("Pasted file did not match (\(payload.count)/\(expected.count) bytes, first differing offset \(String(describing: difference)), empty file \(empty.count) bytes)")
    }
    if measure {
      let rate = Double(payload.count) / (1024 * 1024) / elapsed
      fputs(String(format: "Rust → Swift WebDAV loopback %.1f MiB/s\n", rate), stderr)
    }
  }

  private static func pattern(multiplier: Int) -> Data {
    let block = Data((0..<(1024 * 1024)).map { UInt8(truncatingIfNeeded: $0 * multiplier) })
    var data = Data(capacity: testBytes)
    for _ in 0..<(testBytes / block.count) { data.append(block) }
    return data
  }

  private func finish(_ error: Error?) {
    clipboard?.stop()
    session?.stop()
    listener?.cancel()
    tunnels.values.forEach { $0.stop() }
    if !finderTest { pasteboard.releaseGlobally() }
    ClipboardDAVMount.waitForCleanup()
    try? FileManager.default.removeItem(at: directory)
    if let error {
      fputs("File clipboard interop failed: \(error.localizedDescription)\n", stderr)
      exit(EXIT_FAILURE)
    }
    Self.output("passed")
    exit(EXIT_SUCCESS)
  }
}

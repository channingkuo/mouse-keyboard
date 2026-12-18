import AppKit
import Network

// The cross-language fixture uses a private named pasteboard and an ephemeral identity.
final class ClipboardInterop {
  private static var fixture: ClipboardInterop?
  private let local: Identity
  private let peerID: String
  private let dial: Bool
  private let pasteboard = NSPasteboard.withUniqueName()
  private var listener: NWListener?
  private var tunnel: InputTunnel?
  private var session: Session?
  private var clipboard: ClipboardSync?
  private var pending: [ObjectIdentifier: InputTunnel] = [:]
  private var copied = false

  private init(local: Identity, peerID: String, dial: Bool) {
    self.local = local
    self.peerID = peerID
    self.dial = dial
  }

  static func start(_ args: [String]) throws {
    guard args.count == 4, ["dial", "listen"].contains(args[0]),
      let integer = UInt16(args[1]), let port = NWEndpoint.Port(rawValue: integer),
      validID(args[2]), args[3].count == 64
    else { throw Failure("Invalid clipboard fixture options") }
    let pin = stride(from: 0, to: 64, by: 2).compactMap {
      UInt8(args[3].dropFirst($0).prefix(2), radix: 16)
    }
    guard pin.count == 32 else { throw Failure("Invalid peer pin") }
    let identity = try JSONDecoder().decode(
      Identity.self, from: FileHandle.standardInput.readDataToEndOfFile())
    let fixture = ClipboardInterop(local: identity, peerID: args[2], dial: args[0] == "dial")
    self.fixture = fixture
    let local = try identity.credentials()
    if fixture.dial {
      let endpoint = NWEndpoint.hostPort(host: .ipv4(IPv4Address("127.0.0.1")!), port: port)
      let bootstrap = Service.input.parameters(local, pin: pin)
      bootstrap.requiredInterfaceType = .loopback
      let session = Session(
        NWConnection(to: endpoint, using: bootstrap), controller: true, id: identity.id,
        peer: fixture.peerID, size: Size(width: 1920, height: 1080), focused: false)
      fixture.session = session
      session.failed = { [weak fixture] error in fixture?.finish(error) }
      session.upgradesInput = { [weak fixture, weak session] service in
        guard let fixture, let session else { return }
        fixture.session = nil
        session.stop()
        let parameters = service.parameters(local, pin: pin)
        parameters.requiredInterfaceType = .loopback
        fixture.begin(NWConnectionGroup(with: NWMultiplexGroup(to: endpoint), using: parameters))
      }
      session.start()
    } else {
      let parameters = Service.input.parameters(
        local, pin: pin, protocols: [Service.inputV2.rawValue, Service.input.rawValue])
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
    DispatchQueue.main.asyncAfter(deadline: .now() + 20) {
      fixture.finish(Failure("Clipboard fixture timed out"))
    }
  }

  private static func output(_ value: String) {
    print(value)
    fflush(stdout)
  }

  private func begin(_ group: NWConnectionGroup) {
    let tunnel = InputTunnel(group, dial: dial)
    let key = ObjectIdentifier(tunnel)
    pending[key] = tunnel
    tunnel.failed = { [weak self, weak tunnel] error in
      guard let self, let tunnel else { return }
      self.pending.removeValue(forKey: key)
      if self.tunnel === tunnel && self.session?.service == .inputV2 {
        self.finish(error)
      } else {
        if self.tunnel === tunnel {
          self.session = nil
          self.tunnel = nil
        }
        tunnel.stop()
      }
    }
    tunnel.control = { [weak self, weak tunnel] connection, service, prefix in
      guard let self, let tunnel else {
        connection.cancel()
        return
      }
      self.pending.removeValue(forKey: key)
      if let previous = self.session {
        self.session = nil
        previous.stop()
      }
      self.tunnel = tunnel
      let session = Session(
        connection, controller: self.dial, id: self.local.id, peer: self.peerID,
        size: Size(width: 1920, height: 1080), focused: false,
        advertisesInputV2: service == .input,
        service: service, adopted: prefix, tunnel: tunnel)
      self.session = session
      if service == .input {
        session.failed = { [weak self, weak session] _ in
          if let self, self.session === session {
            self.session = nil
            self.tunnel = nil
          }
        }
      } else {
        let sync = ClipboardSync(
          session: session, tunnel: tunnel, enabled: true, pasteboard: self.pasteboard)
        self.clipboard = sync
        sync.statusChanged = { [weak self] status in
          guard status == .active else { return }
          Self.output("active")
          self?.check()
        }
        sync.issue = { [weak self] issue in self?.finish(Failure(issue)) }
        session.failed = { [weak self] error in self?.finish(error) }
      }
      session.start()
    }
    tunnel.start()
  }

  private func check() {
    guard !copied else { return }
    if pasteboard.string(forType: .string) == "Rust 文本\nclipboard",
      let png = pasteboard.data(forType: .png)
    {
      if !ClipboardPayload(png: png).valid {
        finish(Failure("Invalid received PNG"))
        return
      }
      let item = NSPasteboardItem()
      item.setString("Swift 文本\nclipboard", forType: .string)
      item.setData(png, forType: .png)
      pasteboard.clearContents()
      guard pasteboard.writeObjects([item]) else {
        finish(Failure("Fixture pasteboard write failed"))
        return
      }
      copied = true
      Self.output("copied")
    } else {
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.03) { [weak self] in self?.check() }
    }
  }

  private func finish(_ error: Error) {
    clipboard?.stop()
    pasteboard.releaseGlobally()
    if copied {
      Self.output("passed")
      exit(0)
    }
    fputs("Clipboard fixture: \(error)\n", stderr)
    exit(2)
  }
}

func checkClipboard() throws {
  let old = Data(
    #"{"schema":1,"name":"Mac","role":"Unselected","peers":[],"discovery_port":47833,"pairing_port":47834}"#
      .utf8)
  var profile = try JSONDecoder().decode(Profile.self, from: old)
  precondition(profile.clipboardEnabled != true)
  profile.clipboardEnabled = true
  let stored = try JSONEncoder().encode(profile)
  let reloaded = try JSONDecoder().decode(Profile.self, from: stored)
  precondition(reloaded.clipboardEnabled == true)
  let offer = ClipboardControl.Offer(.init(generation: 1, sequence: 2))
  let bytes = try JSONEncoder().encode(["Clipboard": offer])
  let decoded = try JSONDecoder().decode([String: ClipboardControl].self, from: bytes)
  guard case .Offer(let roundtrip) = decoded["Clipboard"] else {
    throw Failure("Clipboard codec failed")
  }
  precondition(roundtrip.generation == 1 && roundtrip.sequence == 2)
  precondition(ClipboardPayload(text: Data("测试".utf8)).valid)
  precondition(!ClipboardPayload(text: Data([0xff])).valid)
  precondition(!ClipboardPayload(png: Data([137, 80, 78, 71, 13, 10, 26, 10])).valid)

  // Finder stamps a copied file with its basename as plain text plus file URL types.
  let board = NSPasteboard.withUniqueName()
  defer { board.releaseGlobally() }
  let fileItem = NSPasteboardItem()
  fileItem.setString("photo.png", forType: .string)
  fileItem.setString("file:///tmp/photo.png", forType: .fileURL)
  board.clearContents()
  precondition(board.writeObjects([fileItem]))
  precondition(ClipboardSync.isFileCopy(board.types))
  precondition(ClipboardSync.isFileCopy([.string, NSPasteboard.PasteboardType("NSFilenamesPboardType")]))
  precondition(ClipboardSync.isFileCopy([NSPasteboard.PasteboardType("com.apple.pasteboard.promised-file-url")]))
  precondition(!ClipboardSync.isFileCopy([.string, .png]))
  precondition(!ClipboardSync.isFileCopy([]))
}

func checkClipboardFiles() throws {
  let revision = ClipboardFileRevision(generation: 1, fileGeneration: 2, version: 3)
  precondition(ClipboardFileWire.stream(revision, 4) == Data([
    0x46, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2,
    0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 4,
  ]))
  let encoded = try ClipboardFileWire.manifest([.init(name: "图", length: 7)])
  precondition(encoded == Data([0, 0, 0, 1, 0, 3, 0xe5, 0x9b, 0xbe, 0, 0, 0, 0, 0, 0, 0, 7]))
  let decoded = try ClipboardFileWire.decode(encoded)
  precondition(decoded.count == 1 && decoded[0].name == "图" && decoded[0].length == 7)
  precondition((try? ClipboardFileWire.decode(Data(encoded.dropLast()))) == nil)
  for name in ["../photo", "NUL.jpg", "file:stream", "COM².txt", "end."] {
    precondition((try? ClipboardFileWire.manifest([.init(name: name, length: 0)])) == nil)
  }

  let disk = FileManager.default
  guard let canonical = realpath(disk.temporaryDirectory.path, nil) else {
    throw Failure("Clipboard test directory unavailable")
  }
  defer { free(canonical) }
  let folder = URL(fileURLWithPath: String(cString: canonical), isDirectory: true)
    .appendingPathComponent("clipboard-file-check-\(UUID().uuidString)")
  try disk.createDirectory(at: folder, withIntermediateDirectories: false)
  defer { try? disk.removeItem(at: folder) }
  let original = folder.appendingPathComponent("照片.png")
  let link = folder.appendingPathComponent("link.png")
  try Data([0, 1, 2, 3]).write(to: original)
  try disk.createSymbolicLink(at: link, withDestinationURL: original)
  precondition((try? ClipboardLocalFile(link)) == nil)
  let source = try ClipboardLocalFile(original)
  precondition(source.checkMetadata() == nil)
  precondition(source.read(2, 2) == Data([0, 2, 3]))
  precondition(source.read(4, 1) == Data([1]))
  precondition(source.read(3, 2) == Data([2]))
  try Data([4, 5, 6, 7]).write(to: original, options: .atomic)
  precondition(source.checkMetadata() == 3)
  precondition(source.read(0, 1) == Data([3]))
}

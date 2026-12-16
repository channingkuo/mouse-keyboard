import Foundation
import Network

func selfTest() throws {
  let identity = try Identity.generate()
  _ = try identity.credentials()
  try checkDeviceName(identity)
  let encoder = JSONEncoder()
  let decoder = JSONDecoder()
  let event = Event.Move(x: 65535, y: 0)
  let message = try frame(["Input": Input(7, event)])
  let decoded = try decoder.decode([String: Input].self, from: message.dropFirst(2))
  precondition(decoded["Input"]?.event == event)
  let release = try encoder.encode(Input(7, nil))
  precondition(String(decoding: release, as: UTF8.self).contains("\"Release\""))
  let size = Size(width: 1920, height: 1080)
  let stream = Stream(NWConnection(host: "127.0.0.1", port: 47835, using: .udp))
  var frames = [Data]()
  stream.message = { frames.append($0) }
  try stream.consume(message.prefix(1))
  precondition(frames.isEmpty)
  try stream.consume(message.dropFirst() + message)
  precondition(frames == [Data(message.dropFirst(2)), Data(message.dropFirst(2))])
  do {
    try stream.consume(Data([4, 1]))
    preconditionFailure("Oversized frame accepted")
  } catch {}
  for (edge, x, y, dx, dy) in [
    ("Right", 1919, 300, 3, 0), ("Left", 0, 300, -3, 0), ("Top", 300, 0, 0, -3),
    ("Bottom", 300, 1079, 0, 3),
  ] {
    var router = Router(edge: edge, local: size, remote: Size(width: 1280, height: 720))
    let at = Point(x: x, y: y)
    let delta = Point(x: dx, y: dy)
    for alignment in [Alignment.start, .end] {
      let horizontal = dx != 0
      let offset = alignment == .start ? 0 : (horizontal ? 360 : 640)
      let outside = alignment == .start ? 1000 : 10
      func boundary(_ value: Int) -> Point {
        horizontal ? Point(x: x, y: value) : Point(x: value, y: y)
      }
      var aligned = Router(
        armed: true, edge: edge, local: size, remote: Size(width: 1280, height: 720),
        alignment: alignment)
      precondition(
        aligned.move(boundary(horizontal ? outside : (offset == 0 ? 1500 : 10)), delta, held: false)
          == nil)
      let entry = boundary(offset + 150)
      precondition(aligned.move(entry, delta, held: false) != nil)
      precondition((horizontal ? aligned.cursor?.y : aligned.cursor?.x) == 150)
      guard case .returnToLocal(let returned)? = aligned.move(
        entry, Point(x: -10 * dx, y: -10 * dy), held: false)
      else { preconditionFailure("Expected return to the aligned edge") }
      precondition((horizontal ? returned.y : returned.x) == offset + 150)
    }
    precondition(router.move(at, delta, held: false) == nil)
    _ = router.move(Point(x: 100, y: 100), Point(x: 1, y: 0), held: false)
    precondition(router.move(at, delta, held: true) == nil)
    guard case .enterRemote(let firstMove)? = router.move(at, delta, held: false) else {
      preconditionFailure("Expected handoff at the configured edge")
    }
    // Both axes map the 300-point crossing to 199 points on the smaller screen.
    let entered = router.cursor!
    precondition((dx != 0 ? entered.y : entered.x) == 199)

    // Once the Mac pointer is frozen, subsequent events all report the same location.
    // A large spurious delta must not relinquish control. Normal deltas still move the
    // Windows pointer, and moving back across the entry edge hands control to the Mac.
    let jump = router.move(at, Point(x: -950 * dx, y: -950 * dy), held: false)
    precondition(jump == .moveRemote(firstMove))
    guard case .moveRemote(let nextMove)? = router.move(at, delta, held: false) else {
      preconditionFailure("Expected movement at a fixed local cursor location")
    }
    precondition(nextMove != firstMove)
    precondition(router.cursor == Point(x: entered.x + dx, y: entered.y + dy))
    guard case .returnToLocal(let back)? = router.move(
      at, Point(x: -10 * dx, y: -10 * dy), held: false)
    else { preconditionFailure("Expected return to the Mac") }
    precondition(dx == 0 ? back.y == (dy > 0 ? size.height - 9 : 8)
                         : back.x == (dx > 0 ? size.width - 9 : 8))
    precondition((dx != 0 ? back.y : back.x) == 298)
    precondition(router.cursor == nil)
    precondition(router.move(at, delta, held: false) == nil)
    _ = router.move(Point(x: 100, y: 100), Point(x: 1, y: 0), held: false)
    precondition(router.move(at, delta, held: false) == .enterRemote(firstMove))
  }
  var shortcut = Router(edge: "Right", local: size, remote: Size(width: 1280, height: 720))
  precondition(shortcut.escapePress(at: 0, eligible: true) == nil)
  precondition(shortcut.escapePress(at: 50_000_000, eligible: false) == nil)
  precondition(shortcut.escapePress(at: 100_000_000, eligible: true) == nil)
  precondition(shortcut.escapePress(at: 451_000_000, eligible: true) == nil)
  guard case .enterRemote? = shortcut.escapePress(at: 500_000_000, eligible: true)
  else { preconditionFailure("Expected double Escape to enter the receiver") }
  precondition(shortcut.cursor == Point(x: 640, y: 360))
  precondition(shortcut.escapePress(at: 550_000_000, eligible: true) == nil)
  precondition(
    shortcut.escapePress(at: 600_000_000, eligible: true)
      == .returnToLocal(Point(x: 960, y: 540)))
  precondition(shortcut.cursor == nil)
  precondition(localIP("192.168.1.2") && !localIP("8.8.8.8"))
}

func checkPortSettings() throws {
  precondition(Ports().values == [47833, 47834, 47835])
  for invalid in ["1023", "65536", "abcd", "47834", ""] {
    precondition(Ports(fields: [invalid, "47834", "47835"]) == nil)
  }
  precondition(Ports(fields: ["1024", "47834", "65535"]) != nil)
  let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: dir) }
  let store = try Store(directory: dir)
  let model = Model()
  defer { model.stop() }
  // Allocate distinct ephemeral ports. No credentials, broadcasts or user files.
  var sockets = [Int32]()
  defer { for fd in sockets { close(fd) } }
  var ports = [UInt16]()
  for _ in 0..<6 {
    let fd = try Discovery.bindUDP(0)
    sockets.append(fd)
    var addr = sockaddr_in()
    var length = socklen_t(MemoryLayout<sockaddr_in>.size)
    let result = withUnsafeMutablePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(fd, $0, &length) }
    }
    precondition(result == 0)
    ports.append(UInt16(bigEndian: addr.sin_port))
  }
  var profile = Profile()
  profile.discoveryPort = ports[0]
  profile.pairingPort = ports[1]
  profile.inputPort = ports[2]
  try store.save(profile)
  model.configure(store, profile, UUID().uuidString.lowercased())
  precondition(!model.state.ready && model.canConfigure && model.portErrors.count == 3)
  for (error, port) in zip(model.portErrors, ports) {
    precondition(error.contains(String(port)) && error.contains("已被占用"))
  }
  let path = dir.appendingPathComponent("config.json")
  let original = try Data(contentsOf: path)
  let json = try JSONSerialization.jsonObject(with: original) as? [String: Any]
  for (key, port) in zip(["discovery_port", "pairing_port", "input_port"], ports) {
    precondition(json?[key] as? UInt16 == port)
  }
  do {
    try model.savePorts(ports.suffix(3).map(String.init))
    preconditionFailure("Busy port accepted")
  } catch is Failure {}
  let unchanged = try Data(contentsOf: path)
  precondition(unchanged == original)
  for _ in 0..<3 { close(sockets.removeLast()) }
  try model.savePorts(ports.suffix(3).map(String.init))
  model.checkPorts()
  let saved = try JSONDecoder().decode(Profile.self, from: Data(contentsOf: path))
  precondition(model.state.ready && model.portErrors.isEmpty)
  precondition(Ports(saved) == model.state.ports && Ports(saved).values == Array(ports.suffix(3)))
  close(sockets.removeLast())
  try model.savePorts([ports[2], ports[4], ports[5]].map(String.init))
  precondition(model.state.ports.discovery == ports[2])
}

private func checkDeviceName(_ identity: Identity) throws {
  let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: dir) }
  let store = try Store(directory: dir)
  try JSONEncoder().encode(identity).write(to: dir.appendingPathComponent("identity.json"))
  let (fresh, _) = try store.load()
  precondition(fresh.name == Profile.hostName && validName(fresh.name))
  precondition(Profile.deviceName(String(repeating: "机", count: 40)).unicodeScalars.count == 32)
  precondition(Profile.deviceName("  ") == "Mac")
  for old in ["本机", "Mac", "Studio"] {
    var legacy = fresh
    legacy.usesHostName = nil
    legacy.name = old
    legacy.discoveryPort = 47837
    try store.save(legacy)
    let (loaded, restored) = try store.load()
    precondition(loaded.name == (old == "Studio" ? old : Profile.hostName))
    precondition(loaded.discoveryPort == 47837 && restored.id == identity.id)
  }
  var manual = fresh
  manual.name = "本机"
  manual.usesHostName = false
  try store.save(manual)
  let (reloaded, _) = try store.load()
  precondition(reloaded.name == "本机")
}

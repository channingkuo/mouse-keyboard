import Foundation
import Network

struct Size: Codable, Equatable {
  let width, height: Int
  var valid: Bool { (64...32768).contains(width) && (64...32768).contains(height) }
}
struct Gate: Codable, Equatable {
  var open: Bool
  var epoch: UInt64
}
enum MouseButton: String, Codable { case Left, Right, Middle }
enum Event: Codable, Equatable {
  case Move(x: UInt16, y: UInt16)
  case Key(code: UInt16, down: Bool)
  case Button(button: MouseButton, down: Bool)
  case Scroll(x: Int32, y: Int32)
}
// Serde encodes unit variants as strings and named variants as single-key objects.
struct Input: Codable {
  let epoch: UInt64
  let event: Event?
  init(_ epoch: UInt64, _ event: Event?) {
    self.epoch = epoch
    self.event = event
  }
  enum Fields: String, CodingKey { case epoch, event }
  init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: Fields.self)
    epoch = try c.decode(UInt64.self, forKey: .epoch)
    if (try? c.decode(String.self, forKey: .event)) == "Release" {
      event = nil
    } else {
      event = try c.decode(Event.self, forKey: .event)
    }
  }
  func encode(to encoder: Encoder) throws {
    var c = encoder.container(keyedBy: Fields.self)
    try c.encode(epoch, forKey: .epoch)
    if let event {
      try c.encode(event, forKey: .event)
    } else {
      try c.encode("Release", forKey: .event)
    }
  }
}
struct Welcome: Codable {
  let id: String
  let size: Size
  let gate: Gate
  var inputV2: Bool? = nil
  var inputV3: Bool? = nil
}

enum ClipboardKind: String, Codable { case file }

struct ClipboardOffer: Codable {
  let generation, sequence: UInt64
  var kind: ClipboardKind? = nil
  var fileCount: Int? = nil
}
struct ClipboardAssignment: Codable, Equatable {
  let generation, sequence, version: UInt64
  let controller: Bool
  var kind: ClipboardKind? = nil
  var fileCount: Int? = nil
}
struct ClipboardCancellation: Codable {
  let generation, version: UInt64
}

// Rust serde uses externally tagged newtype variants.
enum ClipboardControl: Codable {
  case State(Bool)
  case Begin(UInt64)
  case Ready(UInt64)
  case FileState(Bool)
  case FileBegin(UInt64)
  case FileReady(UInt64)
  case Offer(ClipboardOffer)
  case Assign(ClipboardAssignment)
  case Cancel(ClipboardCancellation)

  private enum Key: String, CodingKey { case State, Begin, Ready, FileState, FileBegin, FileReady, Offer, Assign, Cancel }

  init(from decoder: Decoder) throws {
    let box = try decoder.container(keyedBy: Key.self)
    guard box.allKeys.count == 1, let key = box.allKeys.first else {
      throw Failure("Invalid clipboard control")
    }
    switch key {
    case .State: self = .State(try box.decode(Bool.self, forKey: key))
    case .Begin: self = .Begin(try box.decode(UInt64.self, forKey: key))
    case .Ready: self = .Ready(try box.decode(UInt64.self, forKey: key))
    case .FileState: self = .FileState(try box.decode(Bool.self, forKey: key))
    case .FileBegin: self = .FileBegin(try box.decode(UInt64.self, forKey: key))
    case .FileReady: self = .FileReady(try box.decode(UInt64.self, forKey: key))
    case .Offer: self = .Offer(try box.decode(ClipboardOffer.self, forKey: key))
    case .Assign: self = .Assign(try box.decode(ClipboardAssignment.self, forKey: key))
    case .Cancel: self = .Cancel(try box.decode(ClipboardCancellation.self, forKey: key))
    }
  }

  func encode(to encoder: Encoder) throws {
    var box = encoder.container(keyedBy: Key.self)
    switch self {
    case .State(let value): try box.encode(value, forKey: .State)
    case .Begin(let value): try box.encode(value, forKey: .Begin)
    case .Ready(let value): try box.encode(value, forKey: .Ready)
    case .FileState(let value): try box.encode(value, forKey: .FileState)
    case .FileBegin(let value): try box.encode(value, forKey: .FileBegin)
    case .FileReady(let value): try box.encode(value, forKey: .FileReady)
    case .Offer(let value): try box.encode(value, forKey: .Offer)
    case .Assign(let value): try box.encode(value, forKey: .Assign)
    case .Cancel(let value): try box.encode(value, forKey: .Cancel)
    }
  }
}

final class Session {
  let stream: Stream
  let controller: Bool
  let id: String
  let peer: String
  let size: Size
  private let advertisesInputV2: Bool
  private let supportsInputV3: Bool
  let service: Service
  private let adopted: Data?
  let tunnel: InputTunnel?
  var upgradesInput: ((Service) -> Void)?
  var clipboardReady: (() -> Void)?
  var clipboardControl: ((ClipboardControl) -> Void)?
  private(set) var remote: Size?
  private(set) var gate = Gate(open: false, epoch: 0)
  private(set) var connected = false
  private var stopped = false
  private var focused: Bool
  private var last = ProcessInfo.processInfo.systemUptime
  var active: Bool { connected && !focused && gate.open }
  var changed: (() throws -> Void)?
  var inject: ((Event?) throws -> Void)?
  var failed: ((Error) -> Void)?
  private var heartbeat: DispatchSourceTimer?
  private var onPulse: Data { Data([0, 7]) + Data("\"Pulse\"".utf8) }

  init(
    _ connection: NWConnection, controller: Bool, id: String, peer: String, size: Size,
    focused: Bool, advertisesInputV2: Bool = false, supportsInputV3: Bool = false,
    service: Service = .input,
    adopted: Data? = nil, tunnel: InputTunnel? = nil
  ) {
    stream = Stream(connection)
    self.controller = controller
    self.id = id
    self.peer = peer
    self.size = size
    self.focused = focused
    self.advertisesInputV2 = advertisesInputV2
    self.supportsInputV3 = supportsInputV3
    self.service = service
    self.adopted = adopted
    self.tunnel = tunnel
    if !controller { gate.open = !focused }
  }
  func start() {
    stream.ready = { [weak self] _ in
      guard let self else { return }
      if self.controller {
        let hello = try frame(["Hello": self.id])
        self.stream.send(self.service.multiplexed ? Data([0x49]) + hello : hello)
      }
    }
    stream.message = { [weak self] bytes in try self?.process(bytes) }
    stream.closed = { [weak self] error in self?.fail(error ?? Failure("连接已关闭")) }
    let timer = DispatchSource.makeTimerSource(queue: .main)
    timer.schedule(deadline: .now() + 0.25, repeating: 0.25)
    timer.setEventHandler { [weak self] in
      guard let self else { return }
      if self.stream.writeStalled
        || ProcessInfo.processInfo.systemUptime - self.last > (self.connected ? 0.9 : 3)
      {
        self.fail(Failure("连接超时"))
        return
      }
      if self.connected { self.stream.send(self.onPulse) }
    }
    heartbeat = timer
    timer.resume()
    stream.start(service, adopted: adopted)
  }
  func stop() {
    guard !stopped else { return }
    stopped = true
    heartbeat?.cancel()
    heartbeat = nil
    connected = false
    if let tunnel, service.multiplexed {
      stream.finish { [stream] in
        stream.cancel()
        tunnel.stop()
      }
    } else {
      stream.cancel()
      tunnel?.stop()
    }
  }
  func sendClipboard(_ control: ClipboardControl) {
    guard connected, service.multiplexed, let bytes = try? frame(["Clipboard": control])
    else { return }
    stream.send(bytes)
  }
  func fail(_ error: Error) {
    stop()
    failed?(error)
    failed = nil
  }
  func focus(_ value: Bool) {
    guard value != focused else { return }
    focused = value
    do {
      if !controller {
        gate = Gate(open: !focused, epoch: gate.epoch &+ 1)
        if connected {
          try inject?(nil)
          stream.send(try frame(["Gate": gate]))
        }
      } else if connected {
        try send(nil)
      }
      if connected { try changed?() }
    } catch { fail(error) }
  }
  func send(_ event: Event?) throws {
    guard controller, connected, event == nil || active else { return }
    stream.send(try frame(["Input": Input(gate.epoch, event)]))
  }
  func process(_ bytes: Data) throws {
    let decoder = JSONDecoder()
    let invalid = Failure("无效的输入会话消息")
    if !connected {
      if controller {
        guard let hello = try decoder.decode([String: Welcome].self, from: bytes)["Welcome"],
          hello.id == peer, hello.size.valid
        else { throw invalid }
        if service == .input && hello.inputV2 == true, let upgrade = upgradesInput {
          upgradesInput = nil
          upgrade(supportsInputV3 && hello.inputV3 == true ? .inputV3 : .inputV2)
          return
        }
        remote = hello.size
        gate = hello.gate
      } else {
        guard try decoder.decode([String: String].self, from: bytes)["Hello"] == peer else {
          throw invalid
        }
        let welcome = Welcome(
          id: id, size: size, gate: gate, inputV2: advertisesInputV2 ? true : nil,
          inputV3: advertisesInputV2 && supportsInputV3 ? true : nil)
        stream.send(try frame(["Welcome": welcome]))
      }
      connected = true
      try changed?()
      if service.multiplexed { clipboardReady?() }
    } else if service.multiplexed,
      let controls = try? decoder.decode([String: ClipboardControl].self, from: bytes),
      let control = controls["Clipboard"]
    {
      clipboardControl?(control)
    } else if bytes != Data("\"Pulse\"".utf8) {
      if controller {
        guard let updated = try decoder.decode([String: Gate].self, from: bytes)["Gate"] else {
          throw invalid
        }
        gate = updated
        try send(nil)
        try changed?()
      } else {
        guard let input = try decoder.decode([String: Input].self, from: bytes)["Input"] else {
          throw invalid
        }
        if active && input.epoch == gate.epoch { try inject?(input.event) }
      }
    }
    last = ProcessInfo.processInfo.systemUptime
  }
}

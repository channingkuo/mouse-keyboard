import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

struct Point: Equatable {
  var x, y: Int
  func bounded(_ size: Size) -> Point {
    Point(x: min(max(x, 0), size.width - 1), y: min(max(y, 0), size.height - 1))
  }
  var cg: CGPoint { CGPoint(x: x, y: y) }
}
struct Router {
  enum Motion: Equatable {
    case enterRemote(Event)
    case moveRemote(Event)
    case returnToLocal(Point)
  }

  var cursor: Point?
  var armed = false
  let edge: String
  let local, remote: Size
  var alignment: Alignment = .proportional
  var lastEscape: UInt64?
  private var horizontal: Bool { edge == "Left" || edge == "Right" }

  private func project(_ point: Point, from: Size, to: Size) -> Point? {
    let value = horizontal ? point.y : point.x
    let source = horizontal ? from.height : from.width
    let destination = horizontal ? to.height : to.width
    let mapped: Int
    switch alignment {
    case .proportional: mapped = value * (destination - 1) / (source - 1)
    case .start: mapped = value
    case .end: mapped = value + destination - source
    }
    guard (0..<destination).contains(mapped) else { return nil }
    return horizontal ? Point(x: 0, y: mapped) : Point(x: mapped, y: 0)
  }

  private func encode(_ point: Point) -> Event {
    .Move(
      x: UInt16(point.x * 65535 / (remote.width - 1)),
      y: UInt16(point.y * 65535 / (remote.height - 1)))
  }

  mutating func escapePress(at timestamp: UInt64, eligible: Bool) -> Motion? {
    let first = lastEscape
    lastEscape = nil
    guard eligible else { return nil }
    guard let first, timestamp >= first, timestamp - first <= 350_000_000 else {
      lastEscape = timestamp
      return nil
    }
    if cursor != nil {
      cursor = nil
      armed = false
      return .returnToLocal(Point(x: local.width / 2, y: local.height / 2))
    }
    let center = Point(x: remote.width / 2, y: remote.height / 2)
    cursor = center
    return .enterRemote(encode(center))
  }

  mutating func move(_ at: Point, _ delta: Point, held: Bool) -> Motion? {
    let positive = edge == "Right" || edge == "Bottom"
    if let cursor {
      // Keep a discontinuous local delta from immediately returning control.
      if abs(delta.x) > 250 || abs(delta.y) > 250 {
        return .moveRemote(encode(cursor))
      }
      let proposed = Point(
        x: cursor.x + min(2048, max(-2048, delta.x)), y: cursor.y + min(2048, max(-2048, delta.y)))
      let coordinate = horizontal ? proposed.x : proposed.y
      let limit = horizontal ? remote.width : remote.height
      let next = proposed.bounded(remote)
      if positive ? coordinate < 0 : coordinate >= limit,
        var target = project(next, from: remote, to: local)
      {
        self.cursor = nil
        lastEscape = nil
        armed = false
        if horizontal {
          target.x = positive ? local.width - 9 : 8
        } else {
          target.y = positive ? local.height - 9 : 8
        }
        return .returnToLocal(target)
      }
      self.cursor = next
      return .moveRemote(encode(next))
    } else {
      if (12..<local.width - 12).contains(at.x) && (12..<local.height - 12).contains(at.y) {
        armed = true
      }
      let d = horizontal ? delta.x : delta.y
      let c = horizontal ? at.x : at.y
      let limit = horizontal ? local.width : local.height
      guard armed, !held, abs(d) <= 250, (-8...limit + 7).contains(c),
        horizontal ? (0..<local.height).contains(at.y) : (0..<local.width).contains(at.x),
        positive ? c >= limit - 2 && d > 0 && c - d >= limit - 26 : c <= 1 && d < 0 && c - d <= 25
      else { return nil }
      guard var start = project(at, from: local, to: remote) else { return nil }
      if horizontal {
        start.x = positive ? 8 : remote.width - 9
      } else {
        start.y = positive ? 8 : remote.height - 9
      }
      lastEscape = nil
      cursor = start
      return .enterRemote(encode(start))
    }
  }
}

private let sides: [Int: (UInt64, CGEventFlags)] = [
  54: (16, .maskCommand), 55: (8, .maskCommand), 56: (2, .maskShift), 58: (32, .maskAlternate),
  59: (1, .maskControl), 60: (4, .maskShift), 61: (64, .maskAlternate), 62: (8192, .maskControl),
]
private let buttons: [MouseButton: (CGMouseButton, CGEventType, CGEventType, CGEventType)] = [
  .Left: (.left, .leftMouseDown, .leftMouseUp, .leftMouseDragged),
  .Right: (.right, .rightMouseDown, .rightMouseUp, .rightMouseDragged),
  .Middle: (.center, .otherMouseDown, .otherMouseUp, .otherMouseDragged),
]
private let marker: Int64 = 0x4d4b_5357

final class Desktop {
  private var tap: CFMachPort?
  private var router: Router?
  private var suppressEscape = false
  private var pressed = Set<Int>(), held = Set<MouseButton>()
  private var cursor: CGPoint?
  private var scroll = Point(x: 0, y: 0)
  private var associated = true
  private var cursorHidden = false
  private var backgroundCursorEnabled = false
  weak var session: Session?
  var emergency: (() -> Void)?
  static var size: Size {
    let rect = CGDisplayBounds(CGMainDisplayID())
    return Size(width: Int(rect.width), height: Int(rect.height))
  }
  static func requestAccess(controller: Bool) {
    if controller {
      let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
      _ = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
    } else {
      _ = CGRequestPostEventAccess()
    }
  }
  func stop() {
    router = nil
    suppressEscape = false
    if let tap {
      CFMachPortInvalidate(tap)
      self.tap = nil
      pressed = []
      held = []
    }
    release()
    do { try restoreControllerCursor() } catch { NSLog("%@", error.localizedDescription) }
    session = nil
  }
  // Disconnecting the cursor from the mouse freezes the local pointer: every event keeps
  // a constant absolute location and carries the device delta, which is what the remote
  // side needs. Suppressing events at the session tap alone does not hold the pointer.
  private func associate(_ value: Bool) throws {
    guard value != associated else { return }
    let result = CGAssociateMouseAndMouseCursorPosition(value ? 1 : 0)
    guard result == .success else {
      throw Failure("无法切换 Mac 光标控制 / Could not switch Mac cursor control (\(result.rawValue))")
    }
    associated = value
  }
  private func enableBackgroundCursor() throws {
    guard !backgroundCursorEnabled else { return }
    // Quartz may report success for a background hide without changing visibility.
    // Resolve the WindowServer SPI at runtime so an unavailable symbol does not prevent launch.
    typealias MainConnection = @convention(c) () -> Int32
    typealias SetProperty = @convention(c) (Int32, Int32, CFString, CFBoolean) -> Int32
    let defaultScope = UnsafeMutableRawPointer(bitPattern: -2) // RTLD_DEFAULT
    guard let main = dlsym(defaultScope, "CGSMainConnectionID"),
      let property = dlsym(defaultScope, "CGSSetConnectionProperty")
    else {
      throw Failure("无法在后台隐藏 Mac 光标 / Background cursor control is unavailable")
    }
    let connection = unsafeBitCast(main, to: MainConnection.self)()
    let result = unsafeBitCast(property, to: SetProperty.self)(
      connection, connection, "SetsCursorInBackground" as CFString, kCFBooleanTrue)
    guard result == 0 else {
      throw Failure("无法在后台隐藏 Mac 光标 / Could not enable background cursor control (\(result))")
    }
    backgroundCursorEnabled = true
  }
  private func setCursorHidden(_ value: Bool) throws {
    // Quartz keeps a hide count. Only undo a hide that this process performed.
    guard value != cursorHidden else { return }
    if value { try enableBackgroundCursor() }
    let display = CGMainDisplayID()
    let result = value ? CGDisplayHideCursor(display) : CGDisplayShowCursor(display)
    guard result == .success else {
      throw Failure("无法切换 Mac 光标显示 / Could not change Mac cursor visibility (\(result.rawValue))")
    }
    cursorHidden = value
  }
  private func restoreControllerCursor(at: Point? = nil) throws {
    let warp = at.map { CGWarpMouseCursorPosition($0.cg) } ?? .success
    // Restore visibility even if warping or reassociating the mouse fails.
    let association = Result { try associate(true) }
    try setCursorHidden(false)
    try association.get()
    guard warp == .success else {
      throw Failure("无法恢复 Mac 光标位置 / Could not restore Mac cursor position (\(warp.rawValue))")
    }
  }
  func configure(_ current: Session, layout: Layout) throws {
    if !current.active {
      stop()
      return
    }
    session = current
    guard current.controller, let remote = current.remote else { return }
    // A gate update resets the route even when the existing event tap can be reused.
    try restoreControllerCursor()
    router = Router(
      edge: layout.edge, local: current.size, remote: remote,
      alignment: layout.alignment ?? .proportional)
    if tap != nil { return }
    let types: [CGEventType] = [
      .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged, .leftMouseDown,
      .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp, .scrollWheel,
      .keyDown, .keyUp, .flagsChanged,
    ]
    guard
      let port = CGEvent.tapCreate(
        tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap,
        eventsOfInterest: types.reduce(CGEventMask(0)) { $0 | (1 << $1.rawValue) },
        callback: { _, type, event, ctx in
          let desktop = Unmanaged<Desktop>.fromOpaque(ctx!).takeUnretainedValue()
          return desktop.capture(type, event) ? nil : Unmanaged.passUnretained(event)
        }, userInfo: Unmanaged.passUnretained(self).toOpaque())
    else {
      throw Failure(
        "无法开启输入监听，请检查辅助功能和输入监控后重启应用 / Check Accessibility and Input Monitoring, then reopen the app"
      )
    }
    tap = port
    CFRunLoopAddSource(
      CFRunLoopGetMain(), CFMachPortCreateRunLoopSource(nil, port, 0), .commonModes)
    CGEvent.tapEnable(tap: port, enable: true)
  }
  private func route(_ motion: Router.Motion, in session: Session) throws {
    switch motion {
    case .enterRemote(let message):
      // Freeze the local pointer before sending input. Warping here can affect the next delta.
      try associate(false)
      try setCursorHidden(true)
      try session.send(message)
    case .moveRemote(let message):
      try session.send(message)
    case .returnToLocal(let at):
      try restoreControllerCursor(at: at)
      try session.send(nil)
    }
  }

  private func capture(_ type: CGEventType, _ event: CGEvent) -> Bool {
    guard let session, session.active, event.getIntegerValueField(.eventSourceUserData) != marker
    else { return false }
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
      session.fail(Failure("输入监听中断"))
      return false
    }
    let remote = router?.cursor != nil
    do {
      switch type {
      case .keyDown, .keyUp, .flagsChanged:
        let mac = Int(event.getIntegerValueField(.keyboardEventKeycode))
        if mac == 53 && type == .keyDown && event.flags.contains([.maskControl, .maskAlternate]) {
          emergency?()
          return true
        }
        guard let vk = mac == 76 ? 13 : virtualKeys[mac] else { return false }
        let down =
          type == .flagsChanged
          ? event.flags.rawValue & (sides[mac]?.0 ?? 0) != 0 : type == .keyDown
        let repeating = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
        if mac == 53 {
          if suppressEscape {
            suppressEscape = down
            return true
          }
          if down {
            let modifiers: CGEventFlags = [
              .maskCommand, .maskShift, .maskAlternate, .maskControl, .maskSecondaryFn,
            ]
            let eligible = !repeating && pressed.isEmpty && held.isEmpty
              && event.flags.intersection(modifiers).isEmpty
            if let motion = router?.escapePress(at: event.timestamp, eligible: eligible) {
              try route(motion, in: session)
              suppressEscape = true
              return true
            }
          }
        } else if down {
          router?.lastEscape = nil
        }
        if remote && !pressed.contains(mac) && (!down || repeating) {
          return false
        }
        if down { pressed.insert(mac) } else { pressed.remove(mac) }
        if remote { try session.send(.Key(code: UInt16(vk), down: down)) }
      case .scrollWheel:
        if remote {
          try session.send(
            .Scroll(
              x: Int32(clamping: event.getIntegerValueField(.scrollWheelEventDeltaAxis2) * 120),
              y: Int32(clamping: event.getIntegerValueField(.scrollWheelEventDeltaAxis1) * 120)))
        }
      case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
        let at = Point(x: Int(event.location.x.rounded()), y: Int(event.location.y.rounded()))
        let d = Point(
          x: Int(event.getIntegerValueField(.mouseEventDeltaX)),
          y: Int(event.getIntegerValueField(.mouseEventDeltaY)))
        guard let motion = router?.move(at, d, held: !pressed.isEmpty || !held.isEmpty)
        else { return false }
        try route(motion, in: session)
        return session.active
      default:
        guard
          let (button, info) = buttons.first(where: { $0.value.1 == type || $0.value.2 == type }),
          button != .Middle || event.getIntegerValueField(.mouseEventButtonNumber) == 2
        else { return false }
        let down = type == info.1
        if down { held.insert(button) } else if held.remove(button) == nil { return false }
        if remote { try session.send(.Button(button: button, down: down)) }
      }
      return remote && session.active
    } catch {
      session.fail(error)
      return false
    }
  }

  private func post(_ event: CGEvent?) throws {
    guard let event else { throw Failure("无法生成输入事件") }
    var flags = CGEventFlags()
    for key in pressed { if let side = sides[key] { flags.formUnion(side.1) } }
    event.flags = flags
    event.setIntegerValueField(.eventSourceUserData, value: marker)
    event.post(tap: .cghidEventTap)
  }
  func apply(_ value: Event?) throws {
    guard let value else {
      release()
      return
    }
    switch value {
    case .Move(let x, let y):
      let size = Self.size
      let at = CGPoint(x: Int(x) * (size.width - 1) / 65535, y: Int(y) * (size.height - 1) / 65535)
      let drag = held.first.flatMap { buttons[$0] }
      try post(
        CGEvent(
          mouseEventSource: nil, mouseType: drag?.3 ?? .mouseMoved, mouseCursorPosition: at,
          mouseButton: drag?.0 ?? .left))
      cursor = at
    case .Button(let b, let down):
      guard let at = cursor, let info = buttons[b], down || held.contains(b) else { return }
      try post(
        CGEvent(
          mouseEventSource: nil, mouseType: down ? info.1 : info.2, mouseCursorPosition: at,
          mouseButton: info.0))
      if down { held.insert(b) } else { held.remove(b) }
    case .Key(let code, let down):
      let vk = [16: 160, 17: 162, 18: 164][Int(code)] ?? Int(code)
      guard cursor != nil, let key = virtualKeys.first(where: { $0.value == vk })?.key,
        down || pressed.contains(key)
      else { return }
      try keyEvent(key, down)
    case .Scroll(let x, let y):
      guard cursor != nil else { return }
      scroll.x += max(-12000, min(12000, Int(x)))
      scroll.y += max(-12000, min(12000, Int(y)))
      if abs(scroll.x) >= 120 || abs(scroll.y) >= 120 {
        try post(
          CGEvent(
            scrollWheelEvent2Source: nil, units: .line, wheelCount: 2,
            wheel1: Int32(scroll.y / 120), wheel2: Int32(scroll.x / 120), wheel3: 0))
        scroll.x %= 120
        scroll.y %= 120
      }
    }
  }
  private func keyEvent(_ key: Int, _ down: Bool) throws {
    if down { pressed.insert(key) } else { pressed.remove(key) }
    do {
      try post(CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(key), keyDown: down))
    } catch {
      if !down { pressed.insert(key) }
      throw error
    }
  }
  func release() {
    guard cursor != nil else { return }
    for key in pressed { try? keyEvent(key, false) }
    for b in held { try? apply(.Button(button: b, down: false)) }
    if held.isEmpty && pressed.isEmpty {
      cursor = nil
      scroll = Point(x: 0, y: 0)
    }
  }
}

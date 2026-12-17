import Foundation
import Network

@main
enum Interop {
  static var discovery: Discovery?
  static var listener: NWListener?
  static var groups: [ObjectIdentifier: NWConnectionGroup] = [:]
  static var pairing: Pairing?
  static var input: Session?
  static func main() throws {
    let outgoing = CommandLine.arguments[1] == "dial"
    let legacy = try JSONDecoder().decode(
      Identity.self, from: FileHandle.standardInput.readDataToEndOfFile())
    let identity = outgoing ? try Identity.generate() : legacy
    let local = try identity.credentials()
    let port = NWEndpoint.Port(rawValue: UInt16(CommandLine.arguments[2])!)!
    let device = Device(id: identity.id, name: "Swift", role: outgoing ? "Server" : "Client")
    func begin(_ c: NWConnection) {
      let p = Pairing(c, local: device, initiator: outgoing)
      pairing = p
      p.compare = { peer, code in
        fputs("compare\n", stderr)
        print(code)
        fflush(stdout)
        p.approve()
      }
      p.complete = { result in
        do {
          let peer = try result.get()
          print("paired")
          fflush(stdout)
          let offerV2 = ProcessInfo.processInfo.environment["SWIFT_OFFER_INPUT_V2"] == "1"
          let supported = offerV2
            ? ["mouse-keyboard/input/2", Service.input.rawValue] : [Service.input.rawValue]
          let params = Service.input.parameters(local, pin: peer.fingerprint, protocols: supported)
          func connect(_ c: NWConnection) {
            let session = Session(
              c, controller: outgoing, id: identity.id, peer: peer.id,
              size: Size(width: 1920, height: 1080), focused: false,
              advertisesInputV2: offerV2)
            input = session
            var expected: [Event?] = [
              .Move(x: 65535, y: 123), .Key(code: 65, down: true),
              .Button(button: .Left, down: true), .Button(button: .Left, down: false),
              .Scroll(x: -120, y: 240), nil,
            ]
            func success() {
              print("input")
              fflush(stdout)
              DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { exit(0) }
            }
            session.failed = { error in
              fputs("session: \(error)\n", stderr)
              exit(2)
            }
            session.changed = {
              if outgoing {
                if session.active {
                  for event in expected { try session.send(event) }
                } else {
                  precondition(session.gate.epoch == 8)
                  success()
                }
              }
            }
            session.inject = { event in
              precondition(!expected.isEmpty && expected.removeFirst() == event)
              if expected.isEmpty { success() }
            }
            session.start()
          }
          let addr = NWEndpoint.Port(rawValue: UInt16(CommandLine.arguments[3])!)!
          if outgoing {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
              connect(NWConnection(host: "127.0.0.1", port: addr, using: params))
            }
          } else {
            try listen(addr, params, groupedInput: offerV2, connect)
          }
        } catch {
          fputs("pair: \(error)\n", stderr)
          exit(1)
        }
      }
      p.start()
    }
    let params = Service.pairing.parameters(local)
    let udp = try Discovery(UInt16(CommandLine.arguments[4])!)
    discovery = udp
    udp.announce = {
      Announcement(
        device: device, port: port.rawValue, query: $0,
        inputPort: UInt16(CommandLine.arguments[3])!)
    }
    udp.discovered = { candidate in
      precondition(candidate.device.name == "Rust" && candidate.port == port.rawValue)
      if outgoing {
        begin(NWConnection(host: "127.0.0.1", port: port, using: params))
      } else {
        try! listen(port, params, begin)
      }
    }
    print("udp")
    fflush(stdout)
    DispatchQueue.main.asyncAfter(deadline: .now() + 10) {
      fputs("Swift timeout\n", stderr)
      exit(3)
    }
    dispatchMain()
  }
  static func listen(
    _ port: NWEndpoint.Port, _ params: NWParameters, groupedInput: Bool = false,
    _ accept: @escaping (NWConnection) -> Void
  ) throws {
    let l = try NWListener(using: params, on: port)
    if groupedInput {
      l.newConnectionGroupHandler = { group in
        let id = ObjectIdentifier(group)
        groups[id] = group
        group.newConnectionHandler = { acceptStream($0, accept) }
        group.stateUpdateHandler = { state in
          switch state {
          case .cancelled, .failed:
            groups.removeValue(forKey: id)
          default:
            break
          }
        }
        group.start(queue: .main)
      }
    } else {
      l.newConnectionHandler = { acceptStream($0, accept) }
    }
    l.stateUpdateHandler = {
      if case .ready = $0 {
        print("ready")
        fflush(stdout)
      }
    }
    l.start(queue: .main)
    listener = l
  }
}

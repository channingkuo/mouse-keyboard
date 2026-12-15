import Foundation
import Network

// Two independent Swift peers with ephemeral credentials and no desktop input.
@main
enum NativeLoop {
  static var listener: NWListener?
  static var pairs = [Pairing]()
  static var sessions = [Session]()
  static var codes = [String]()
  static var approvals = 0
  static func main() throws {
    let a = try Identity.generate()
    let b = try Identity.generate()
    let client = try a.credentials()
    let server = try b.credentials()
    func exchange(_ c: NWConnection, _ outgoing: Bool) {
      let mine = outgoing ? a : b
      let other = outgoing ? b : a
      let device = Device(id: mine.id, name: "Mac", role: outgoing ? "Server" : "Client")
      let p = Pairing(c, local: device, initiator: outgoing, expected: other.id)
      pairs.append(p)
      p.compare = { peer, code in
        precondition(peer.fingerprint == other.pin)
        codes.append(code)
        if codes.count == 2 {
          precondition(codes[0] == codes[1])
          pairs.forEach { $0.approve() }
        }
      }
      p.complete = { result in
        if case .failure(let error) = result { fatalError("Native pair failed: \(error)") }
        approvals += 1
        if approvals == 2 {
          listener?.cancel()
          try! listen(.input)
        }
      }
      p.start()
    }
    func input(_ c: NWConnection, _ outgoing: Bool) {
      let s = Session(
        c, controller: outgoing, id: outgoing ? a.id : b.id, peer: outgoing ? b.id : a.id,
        size: Size(width: 1280, height: 720), focused: false)
      sessions.append(s)
      let event = Event.Move(x: 123, y: 456)
      s.failed = { _ in fatalError("Native input failed") }
      s.changed = {
        if outgoing && s.active { try s.send(event) }
      }
      s.inject = { e in
        if e == event {
          print("Swift ↔ Swift pair and input OK")
          exit(0)
        }
      }
      s.start()
    }
    func listen(_ service: Service) throws {
      let p = service.parameters(server, pin: a.pin)
      p.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
      let l = try NWListener(using: p)
      let handler = service == .pairing ? exchange : input
      l.newConnectionHandler = { c in acceptStream(c) { handler($0, false) } }
      l.stateUpdateHandler = { [weak l] state in
        if case .ready = state, let port = l?.port {
          handler(
            NWConnection(
              host: "127.0.0.1", port: port, using: service.parameters(client, pin: b.pin)), true)
        }
      }
      listener = l
      l.start(queue: .main)
    }
    try listen(.pairing)
    DispatchQueue.main.asyncAfter(deadline: .now() + 12) {
      fputs("Native loop timed out\n", stderr)
      exit(1)
    }
    dispatchMain()
  }
}

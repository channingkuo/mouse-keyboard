import CryptoKit
import Foundation
import Network
import Security

private let v1 = "mouse-keyboard/input/1"
private let v2 = "mouse-keyboard/input/2"
private let payloadSize = 32 * 1024 * 1024
private let chunk = Data((0..<16_384).map { UInt8(truncatingIfNeeded: $0) })
private let payloadDigest: SHA256.Digest = {
  var hash = SHA256()
  for _ in 0..<(payloadSize / chunk.count) { hash.update(data: chunk) }
  return hash.finalize()
}()
private let cancellationCode: UInt64 = 0x32

private func output(_ line: String) {
  print(line)
  fflush(stdout)
}

private func fail(_ message: String) -> Never {
  fputs("\(message)\n", stderr)
  exit(2)
}

private func metadata(_ connection: NWConnection) -> NWProtocolQUIC.Metadata {
  guard
    let value = connection.metadata(definition: NWProtocolQUIC.definition)
      as? NWProtocolQUIC.Metadata
  else { fail("missing QUIC metadata") }
  return value
}

private func send(_ connection: NWConnection, _ bytes: Data?, final: Bool = false) {
  connection.send(
    content: bytes, contentContext: final ? .finalMessage : .defaultMessage,
    isComplete: final,
    completion: .contentProcessed {
      if let error = $0 { fail("send failed: \(error)") }
    })
}

private func readByte(_ connection: NWConnection, _ completion: @escaping (UInt8) -> Void) {
  connection.receive(minimumIncompleteLength: 1, maximumLength: 1) { data, _, _, error in
    guard error == nil, let byte = data?.first else {
      fail("expected one byte: \(String(describing: error))")
    }
    completion(byte)
  }
}

private func cancelStream(_ connection: NWConnection) {
  metadata(connection).streamApplicationErrorCode = cancellationCode
  connection.cancel()
}

private final class Incoming {
  let connection: NWConnection
  var hash = SHA256()
  var count = 0

  init(_ connection: NWConnection) {
    self.connection = connection
  }

  func receivePayload(_ complete: @escaping () -> Void) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 16_384) {
      data, _, finished, error in
      guard error == nil else { fail("payload receive failed: \(String(describing: error))") }
      if let data {
        self.count += data.count
        guard self.count <= payloadSize else { fail("extra payload bytes") }
        self.hash.update(data: data)
      }
      if finished {
        guard self.count == payloadSize, self.hash.finalize() == payloadDigest else {
          fail("payload count or SHA-256 mismatch")
        }
        send(self.connection, Data([0x41]))
        self.connection.send(
          content: nil, contentContext: .finalMessage, isComplete: true,
          completion: .contentProcessed { error in
            if let error { fail("closing payload acknowledgment: \(error)") }
            // Let the final acknowledgment drain before releasing the stream.
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(20), execute: complete)
          })
      } else {
        self.receivePayload(complete)
      }
    }
  }
}

private final class Probe {
  let dial: Bool
  let selected: String
  var listener: NWListener?
  var group: NWConnectionGroup?
  var streams: [UInt64: NWConnection] = [:]
  var seenStreamIDs = Set<UInt64>()
  var incoming: Set<UInt8> = []
  var outgoing: Set<UInt8> = []
  var closing = false
  var awaitingPeerClose = false
  var parked: NWConnection?
  var parkedClosed = false
  var controlClosed = false
  var groupClosed = false

  init(dial: Bool, selected: String) {
    self.dial = dial
    self.selected = selected
  }

  func setup(_ group: NWConnectionGroup) {
    if self.group != nil {
      group.cancel()
      return
    }
    self.group = group
    group.newConnectionHandler = { stream in
      stream.start(queue: .main)
      readByte(stream) { first in
        let info = metadata(stream)
        guard info.negotiatedALPN == self.selected,
          self.seenStreamIDs.insert(info.streamIdentifier).inserted
        else { fail("unexpected stream metadata") }
        self.streams[info.streamIdentifier] = stream
        if first == 0x50 || first == 0x49 {
          self.control(stream, first: first)
        } else {
          self.receive(stream, type: first)
        }
      }
    }
    group.stateUpdateHandler = { state in
      switch state {
      case .ready:
        if self.dial { self.open(0x49) }
      case .waiting(let error):
        // The group can briefly report an unavailable path during a successful handshake.
        if self.awaitingPeerClose { self.groupDidClose(error) }
      case .failed(let error):
        if self.awaitingPeerClose {
          self.groupDidClose(error)
        } else {
          fail("QUIC group: \(error)")
        }
      case .cancelled:
        if self.awaitingPeerClose {
          self.groupDidClose(nil)
          return
        }
        if !self.closing { fail("unexpected group cancellation") }
      default: break
      }
    }
    group.start(queue: .main)
  }

  func open(_ type: UInt8) {
    guard let group, let stream = NWConnection(from: group) else {
      fail("failed to open sibling QUIC stream")
    }
    startStream(stream, type: type)
  }

  func startStream(_ connection: NWConnection, type: UInt8) {
    connection.stateUpdateHandler = { state in
      switch state {
      case .ready:
        let info = metadata(connection)
        guard info.negotiatedALPN == self.selected else {
          fail("unexpected ALPN: \(String(describing: info.negotiatedALPN))")
        }
        let streamID = info.streamIdentifier
        guard self.seenStreamIDs.insert(streamID).inserted else {
          fail("duplicate QUIC stream ID \(streamID)")
        }
        self.streams[streamID] = connection
        connection.stateUpdateHandler = nil
        if type == 0x49 {
          send(connection, Data([0x49]))
          self.control(connection)
        } else {
          self.transmit(connection, type: type)
        }
      case .waiting(let error), .failed(let error):
        fail("QUIC stream: \(error)")
      default: break
      }
    }
    connection.start(queue: .main)
  }

  func groupDidClose(_ error: NWError?) {
    groupClosed = true
    fputs("Swift observed peer QUIC group close: \(String(describing: error))\n", stderr)
    finishPeerClose()
  }

  func finishPeerClose() {
    guard !closing, parkedClosed, controlClosed, groupClosed else { return }
    closing = true
    output("passed")
    exit(0)
  }

  func requireCompletedStreams() {
    let expected: Set<UInt8> = [0x42, 0x43, 0x44]
    guard selected == v1 || (incoming == expected && outgoing == expected) else {
      fail("incomplete probe, incoming \(incoming), outgoing \(outgoing)")
    }
  }

  func control(_ connection: NWConnection, first: UInt8? = nil) {
    func process(_ byte: UInt8) {
      switch byte {
      case 0x49: break
      case 0x48:
        send(connection, Data([0x48]))
      case 0x50:
        send(connection, Data([0x51]))
      case 0x53:
        guard self.selected == v2 else { fail("v2 command on v1 stream") }
        self.open(0x44)
      case 0x54:
        let expected: Set<UInt8> = [0x42, 0x43, 0x44]
        if self.incoming == expected && self.outgoing == expected {
          send(connection, Data([0x41]))
        } else {
          send(connection, Data([0x4e]))
        }
      case 0x59:
        self.requireCompletedStreams()
        guard self.parked != nil else { fail("teardown probe has no parked stream") }
        self.awaitingPeerClose = true
        send(connection, Data([0x41]))
      case 0x58:
        self.requireCompletedStreams()
        guard let parked = self.parked else { fail("teardown probe has no parked stream") }
        self.closing = true
        cancelStream(parked)
        let appError = NWProtocolQUIC.ApplicationError(code: 0x53, reason: "probe finished")
        (self.group?.metadata(definition: NWProtocolQUIC.definition)
          as? NWProtocolQUIC.Metadata)?.applicationError = appError
        metadata(connection).applicationError = appError
        connection.send(
          content: nil, contentContext: .finalMessage, isComplete: true,
          completion: .contentProcessed { error in
            if let error { fail("closing control stream: \(error)") }
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) {
              for stream in self.streams.values where stream !== connection {
                stream.cancel()
              }
              self.group?.cancel()
              output("passed")
              exit(0)
            }
          })
        return
      default: fail("unknown control stream byte \(byte)")
      }
      self.control(connection)
    }
    if let first {
      process(first)
    } else {
      connection.receive(minimumIncompleteLength: 1, maximumLength: 1) { data, _, _, error in
        if let byte = data?.first, error == nil {
          process(byte)
        } else if self.awaitingPeerClose, error != nil {
          self.controlClosed = true
          fputs("Swift observed control close: \(String(describing: error))\n", stderr)
          self.finishPeerClose()
        } else {
          fail("expected control byte: \(String(describing: error))")
        }
      }
    }
  }

  func retire(_ connection: NWConnection, code: UInt64? = nil) {
    let info = metadata(connection)
    streams.removeValue(forKey: info.streamIdentifier)
    let peerInitiatorBit: UInt64 = dial ? 1 : 0
    if ProcessInfo.processInfo.environment["SWIFT_MULTISTREAM_EXPLICIT_CREDIT"] != "0",
      info.streamIdentifier & 1 == peerInitiatorBit
    {
      // Replenish the peer's credit after retiring one of its streams.
      info.localMaxStreamsBidirectional += 1
    }
    if let code { info.streamApplicationErrorCode = code }
    connection.cancel()
  }

  func receive(_ connection: NWConnection, type: UInt8) {
    switch type {
    case 0x4f:
      guard parked == nil else { fail("duplicate parked stream") }
      parked = connection
      connection.receive(minimumIncompleteLength: 1, maximumLength: 1) { data, _, _, error in
        if self.closing { return }
        guard self.awaitingPeerClose, error != nil, data?.isEmpty != false else {
          fail("unexpected parked-stream receive: \(String(describing: error))")
        }
        self.parkedClosed = true
        fputs("Swift observed sibling close: \(String(describing: error))\n", stderr)
        self.finishPeerClose()
      }
      send(connection, Data([0x41]))
    case 0x44:
      Incoming(connection).receivePayload {
        self.incoming.insert(type)
        self.retire(connection)
      }
    case 0x43:
      readByte(connection) { _ in
        self.incoming.insert(type)
        self.retire(connection, code: cancellationCode)
      }
    case 0x42:
      readByte(connection) { _ in
        send(connection, Data([0x41]))
        self.awaitCancellation(connection) { self.incoming.insert(type) }
      }
    default: fail("unknown data stream type \(type)")
    }
  }

  func awaitCancellation(_ connection: NWConnection, _ complete: @escaping () -> Void) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 1) { data, _, _, error in
      guard error != nil, data?.isEmpty != false,
        metadata(connection).streamApplicationErrorCode == cancellationCode
      else {
        fail(
          "expected peer stream reset with code \(cancellationCode): \(String(describing: error))")
      }
      self.retire(connection)
      complete()
    }
  }

  func transmit(_ connection: NWConnection, type: UInt8) {
    func finish() {
      outgoing.insert(type)
      switch type {
      case 0x44: open(0x43)
      case 0x43: open(0x42)
      default: break
      }
    }
    switch type {
    case 0x44:
      func writeChunk(_ remaining: Int) {
        if remaining == 0 {
          send(connection, nil, final: true)
          connection.receive(minimumIncompleteLength: 1, maximumLength: 1) {
            data, _, complete, error in
            guard data?.first == 0x41, error == nil else {
              fail("wrong payload acknowledgment")
            }
            func done() {
              self.retire(connection)
              finish()
            }
            if complete {
              done()
            } else {
              connection.receive(minimumIncompleteLength: 1, maximumLength: 1) {
                data, _, finished, error in
                guard finished, error == nil, data?.isEmpty != false else {
                  fail("expected FIN from payload recipient: \(String(describing: error))")
                }
                done()
              }
            }
          }
        } else {
          connection.send(
            content: chunk, contentContext: .defaultMessage, isComplete: true,
            completion: .contentProcessed { error in
              guard error == nil else { fail("sending payload: \(String(describing: error))") }
              DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(1)) {
                writeChunk(remaining - chunk.count)
              }
            })
        }
      }
      send(connection, Data([type]))
      writeChunk(payloadSize)
    case 0x43:
      send(connection, Data([type, 0]))
      awaitCancellation(connection, finish)
    case 0x42:
      send(connection, Data([type, 0]))
      readByte(connection) { byte in
        guard byte == 0x41 else { fail("wrong cancellation acknowledgment") }
        self.retire(connection, code: cancellationCode)
        finish()
      }
    default: fail("unknown outgoing data stream type \(type)")
    }
  }
}

@main
private enum Multistream {
  static func main() throws {
    let args = CommandLine.arguments
    guard args.count == 5, ["dial", "listen"].contains(args[1]),
      let portNumber = UInt16(args[2]), let port = NWEndpoint.Port(rawValue: portNumber),
      ["v1", "v2"].contains(args[3]), args[4].count == 64
    else { fail("usage: multistream dial|listen port v1|v2 peer-pin-hex (identity JSON on stdin)") }
    let pin = stride(from: 0, to: 64, by: 2).compactMap {
      UInt8(args[4].dropFirst($0).prefix(2), radix: 16)
    }
    guard pin.count == 32 else { fail("invalid peer pin") }

    let identity = try JSONDecoder().decode(
      Identity.self, from: FileHandle.standardInput.readDataToEndOfFile())
    let local = try identity.credentials()
    let selected = args[3] == "v2" ? v2 : v1
    let options = NWProtocolQUIC.Options(alpn: selected == v2 ? [v2, v1] : [v1])
    options.initialMaxStreamsBidirectional =
      ProcessInfo.processInfo.environment["SWIFT_MULTISTREAM_BIDI_LIMIT"].flatMap(Int.init) ?? 4
    options.initialMaxStreamsUnidirectional = 4
    options.initialMaxData = 512 * 1024
    options.initialMaxStreamDataBidirectionalLocal = 128 * 1024
    options.initialMaxStreamDataBidirectionalRemote = 128 * 1024
    options.idleTimeout = 5_000
    let tls = options.securityProtocolOptions
    sec_protocol_options_set_tls_server_name(tls, "mouse-keyboard.local")
    sec_protocol_options_set_local_identity(tls, local)
    sec_protocol_options_set_peer_authentication_required(tls, true)
    sec_protocol_options_set_tls_resumption_enabled(tls, false)
    sec_protocol_options_set_tls_tickets_enabled(tls, false)
    sec_protocol_options_set_challenge_block(tls, { _, done in done(local) }, .global())
    sec_protocol_options_set_verify_block(
      tls,
      { _, trust, done in
        guard
          let chain = SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue())
            as? [SecCertificate], chain.count == 1
        else {
          done(false)
          return
        }
        let der = SecCertificateCopyData(chain[0]) as Data
        done(der.count <= 4096 && Array(SHA256.hash(data: der)) == pin)
      }, .global())
    let parameters = NWParameters(quic: options)
    parameters.requiredInterfaceType = .loopback

    let dial = args[1] == "dial"
    let probe = Probe(dial: dial, selected: selected)
    if dial {
      probe.setup(
        NWConnectionGroup(
          with: NWMultiplexGroup(to: .hostPort(host: .ipv4(IPv4Address("127.0.0.1")!), port: port)),
          using: parameters))
    } else {
      let listener = try NWListener(using: parameters, on: port)
      probe.listener = listener
      listener.newConnectionGroupHandler = { probe.setup($0) }
      listener.stateUpdateHandler = { state in
        switch state {
        case .ready: output("ready")
        case .waiting(let error), .failed(let error): fail("listen: \(error)")
        default: break
        }
      }
      listener.start(queue: .main)
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 30) { fail("probe timed out") }
    dispatchMain()
  }
}

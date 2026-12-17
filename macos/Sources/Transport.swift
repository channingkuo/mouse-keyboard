import CryptoKit
import Foundation
import Network

func localIP(_ address: String) -> Bool {
  guard let ip = IPv4Address(address) else { return false }
  let b = ip.rawValue
  return b[0] == 10 || b[0] == 127 || (b[0] == 172 && (16...31).contains(b[1]))
    || (b[0] == 192 && b[1] == 168) || (b[0] == 169 && b[1] == 254)
}

enum Service: String {
  case pairing = "mouse-keyboard/pair/1"
  case input = "mouse-keyboard/input/1"

  func parameters(
    _ local: sec_identity_t, pin: [UInt8]? = nil, protocols: [String]? = nil
  ) -> NWParameters {
    let options = NWProtocolQUIC.Options(alpn: protocols ?? [rawValue])
    options.initialMaxStreamsBidirectional = 1
    options.initialMaxStreamsUnidirectional = 0
    options.idleTimeout = self == .pairing ? 60000 : 5000
    let tls = options.securityProtocolOptions
    sec_protocol_options_set_tls_server_name(tls, "mouse-keyboard.local")
    sec_protocol_options_set_local_identity(tls, local)
    sec_protocol_options_set_peer_authentication_required(tls, true)
    sec_protocol_options_set_tls_resumption_enabled(tls, false)
    sec_protocol_options_set_tls_tickets_enabled(tls, false)
    sec_protocol_options_set_challenge_block(tls, { _, complete in complete(local) }, .global())
    sec_protocol_options_set_verify_block(
      tls,
      { _, trust, complete in
        guard
          let chain = SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue())
            as? [SecCertificate], chain.count == 1
        else {
          complete(false)
          return
        }
        let bytes = SecCertificateCopyData(chain[0]) as Data
        let digest = Array(SHA256.hash(data: bytes))
        complete(bytes.count <= 4096 && (self == .pairing || pin == digest))
      }, .global())
    let p = NWParameters(quic: options)
    (p.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options)?.version = .v4
    return p
  }
}

func frame<T: Encodable>(_ message: T) throws -> Data {
  let bytes = try JSONEncoder().encode(message)
  guard bytes.count <= 1024 else { throw Failure("消息过长") }
  return Data([UInt8(bytes.count >> 8), UInt8(bytes.count & 255)]) + bytes
}

final class Stream {
  let connection: NWConnection
  var ready: ((sec_protocol_metadata_t) throws -> Void)?
  var message: ((Data) throws -> Void)?
  var closed: ((Error?) -> Void)?
  var raw = false
  var buffer = Data()
  private var pending = 0
  private var oldestWrite: Double?
  var writeStalled: Bool {
    guard let oldestWrite else { return false }
    return ProcessInfo.processInfo.systemUptime - oldestWrite > 0.25
  }
  private var stopped = false

  init(_ connection: NWConnection) { self.connection = connection }
  func start(_ service: Service) {
    let handle: (NWConnection.State) -> Void = { [weak self] state in
      guard let self, !self.stopped else { return }
      switch state {
      case .ready:
        do {
          guard case .hostPort(.ipv4(let ip), _) = self.connection.endpoint,
            localIP(ip.debugDescription.components(separatedBy: "%")[0]),
            let meta = self.connection.metadata(definition: NWProtocolQUIC.definition)
              as? NWProtocolQUIC.Metadata,
            let alpn = sec_protocol_metadata_get_negotiated_protocol(meta.securityProtocolMetadata),
            String(cString: alpn) == service.rawValue
          else { throw Failure("QUIC 协议或地址错误") }
          try self.ready?(meta.securityProtocolMetadata)
          self.read()
        } catch { self.end(error) }
      case .failed(let e), .waiting(let e): self.end(e)
      case .cancelled: self.end(Failure("连接取消"))
      default: break
      }
    }
    connection.stateUpdateHandler = handle
    if case .ready = connection.state { handle(.ready) } else { connection.start(queue: .main) }
  }
  func cancel() {
    stopped = true
    connection.cancel()
  }
  func end(_ error: Error?) {
    guard !stopped else { return }
    stopped = true
    closed?(error)
    if error != nil { connection.cancel() }
  }
  func send(_ bytes: Data, final: Bool = false, done: (() -> Void)? = nil) {
    guard !stopped else { return }
    guard pending < 64 else {
      end(Failure("输入通道繁忙"))
      return
    }
    if pending == 0 { oldestWrite = ProcessInfo.processInfo.systemUptime }
    pending += 1
    connection.send(
      content: bytes.isEmpty ? nil : bytes, contentContext: final ? .finalMessage : .defaultMessage,
      isComplete: final,
      completion: .contentProcessed { [weak self] error in
        guard let self else { return }
        self.pending -= 1
        self.oldestWrite = self.pending == 0 ? nil : ProcessInfo.processInfo.systemUptime
        if let error { self.end(error) } else { done?() }
      })
  }
  func consume(_ data: Data) throws {
    buffer.append(data)
    while !buffer.isEmpty && !stopped {
      if raw {
        let byte = buffer.removeFirst()
        try message?(Data([byte]))
        continue
      }
      guard buffer.count >= 2 else { return }
      let n = buffer.prefix(2).reduce(0) { $0 * 256 + Int($1) }
      guard (1...1024).contains(n) else { throw Failure("无效帧长度") }
      guard buffer.count >= n + 2 else { return }
      let body = Data(buffer.dropFirst(2).prefix(n))
      buffer.removeFirst(n + 2)
      try message?(body)
    }
  }
  private func read() {
    guard !stopped else { return }
    connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) {
      [weak self] data, _, finished, error in
      guard let self, !self.stopped else { return }
      do {
        if let data { try self.consume(data) }
        if let error { throw error }
        if finished { self.end(self.buffer.isEmpty ? nil : Failure("帧不完整")) } else { self.read() }
      } catch { self.end(error) }
    }
  }
}

// Network.framework may supply a server-initiated stream as well as stream 0.
// Only the first client-initiated bidirectional stream belongs to protocol v1.
func acceptStream(_ connection: NWConnection, _ accept: @escaping (NWConnection) -> Void) {
  connection.stateUpdateHandler = { state in
    switch state {
    case .ready:
      guard
        let meta = connection.metadata(definition: NWProtocolQUIC.definition)
          as? NWProtocolQUIC.Metadata, meta.streamIdentifier == 0
      else {
        connection.cancel()
        return
      }
      connection.stateUpdateHandler = nil
      accept(connection)
    case .failed, .waiting, .cancelled:
      connection.stateUpdateHandler = nil
      connection.cancel()
    default: break
    }
  }
  connection.start(queue: .main)
}

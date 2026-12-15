import CryptoKit
import Foundation
import Network

final class Pairing {
  let stream: Stream
  let token = UInt64.random(in: 1...UInt64.max)
  let initiator: Bool
  var compare: ((Peer, String) throws -> Void)?
  var complete: ((Result<Peer, Error>) -> Void)?
  private var peer: Peer?
  private var localOK = false, remoteOK = false, confirmed = false, sent = false, received = false
  private var pin = [UInt8]()
  private var code = ""

  init(_ connection: NWConnection, local: Device, initiator: Bool, expected: String? = nil) {
    self.initiator = initiator
    stream = Stream(connection)
    stream.ready = { [weak self] meta in
      guard let self else { return }
      var certs = [Data]()
      sec_protocol_metadata_access_peer_certificate_chain(meta) { cert in
        certs.append(
          SecCertificateCopyData(sec_certificate_copy_ref(cert).takeRetainedValue()) as Data)
      }
      let label = "EXPORTER-mouse-keyboard-pair-v1"
      guard certs.count == 1,
        let secret = sec_protocol_metadata_create_secret(meta, label.utf8.count, label, 8)
      else { throw Failure("无法生成配对码") }
      self.pin = Array(SHA256.hash(data: certs[0]))
      let bytes = Data(secret as DispatchData)
      guard bytes.count == 8 else { throw Failure("配对码无效") }
      self.code = stride(from: 0, to: 8, by: 2).map {
        String(format: "%02X%02X", bytes[$0], bytes[$0 + 1])
      }.joined(separator: " ")
      if initiator { self.stream.send(try frame(local)) }
    }
    stream.message = { [weak self] data in
      guard let self else { return }
      if !self.stream.raw {
        if !initiator { self.stream.send(try frame(local)) }
        let d = try JSONDecoder().decode(Device.self, from: data)
        guard d.valid, d.id != local.id, expected == nil || d.id == expected,
          (local.role == "Server" && d.role == "Client")
            || (local.role == "Client" && d.role == "Server")
        else { throw Failure("设备身份或角色不匹配") }
        let peer = Peer(id: d.id, name: d.name, role: d.role, fingerprint: self.pin)
        self.peer = peer
        self.stream.raw = true
        try self.compare?(peer, self.code)
      } else {
        guard let byte = data.first else { throw Failure("配对响应无效") }
        if !self.remoteOK && byte == 1 {
          self.remoteOK = true
          self.advance()
        } else if self.remoteOK && self.localOK && !self.confirmed && byte == (initiator ? 3 : 2) {
          self.confirmed = true
          if !initiator { self.stream.send(Data([3])) }
          self.stream.send(Data(), final: true) { [weak self] in
            self?.sent = true
            self?.finish()
          }
        } else {
          throw Failure("对方拒绝或配对顺序错误")
        }
      }
    }
    stream.closed = { [weak self] error in
      guard let self else { return }
      if let error {
        self.fail(error)
      } else if !self.confirmed {
        self.fail(Failure("对方中断配对"))
      } else {
        self.received = true
        self.finish()
      }
    }
  }
  func start() {
    stream.start(.pairing)
    DispatchQueue.main.asyncAfter(deadline: .now() + 60) { [weak self] in
      self?.fail(Failure("配对超时"))
    }
  }
  func approve() {
    guard peer != nil, !localOK else { return }
    localOK = true
    stream.send(Data([1]))
    advance()
  }
  private func advance() { if initiator && localOK && remoteOK { stream.send(Data([2])) } }
  func fail(_ error: Error) {
    stream.cancel()
    complete?(.failure(error))
    complete = nil
  }
  private func finish() {
    guard received, sent, let peer else { return }
    let connection = stream.connection
    DispatchQueue.main.asyncAfter(deadline: .now() + 5) { connection.cancel() }
    complete?(.success(peer))
    complete = nil
  }
}

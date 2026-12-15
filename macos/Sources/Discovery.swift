import Foundation
import Network

struct Announcement: Codable {
  enum CodingKeys: String, CodingKey {
    case `protocol`, device, port, query
    case inputPort = "input_port"
  }
  var `protocol` = "mouse-keyboard/discovery/1"
  var device: Device
  var port: UInt16
  var query: Bool
  var inputPort: UInt16?
}
struct Candidate {
  let device: Device, host: String, port: UInt16, input: UInt16?
  let expires = ProcessInfo.processInfo.systemUptime + 15
}

final class Discovery {
  let port: UInt16
  let source: DispatchSourceRead
  var announce: ((Bool) -> Announcement)?
  var discovered: ((Candidate) -> Void)?
  var addresses = [String]()
  init(_ port: UInt16) throws {
    self.port = port
    let fd = try Self.bindUDP(port)
    source = DispatchSource.makeReadSource(fileDescriptor: fd, queue: .main)
    source.setCancelHandler { close(fd) }
    source.setEventHandler { [weak self] in self?.read() }
    source.resume()
  }

  static func checkAvailable(_ port: UInt16) throws {
    close(try bindUDP(port))
  }

  static func bindUDP(_ port: UInt16) throws -> Int32 {
    let fd = socket(AF_INET, SOCK_DGRAM, 0)
    guard fd >= 0 else { throw Failure("无法创建发现套接字") }
    var yes: Int32 = 1
    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    guard setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &yes, 4) == 0,
      fcntl(fd, F_SETFL, O_NONBLOCK) == 0,
      withUnsafePointer(
        to: &addr,
        {
          $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
          }
        }) == 0
    else {
      let error = POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
      close(fd)
      throw error
    }
    return fd
  }
  deinit { source.cancel() }
  func scan() {
    var list: UnsafeMutablePointer<ifaddrs>?
    var broadcasts: Set<String> = ["255.255.255.255"]
    addresses = []
    if getifaddrs(&list) == 0, let first = list {
      defer { freeifaddrs(first) }
      for ptr in sequence(first: first, next: { $0.pointee.ifa_next }) {
        let i = ptr.pointee
        guard let addr = i.ifa_addr, addr.pointee.sa_family == AF_INET,
          i.ifa_flags & UInt32(IFF_UP | IFF_BROADCAST) == UInt32(IFF_UP | IFF_BROADCAST)
        else { continue }
        let ip = Self.ip(addr)
        if localIP(ip) {
          addresses.append(ip)
          if let dst = i.ifa_dstaddr { broadcasts.insert(Self.ip(dst)) }
        }
      }
    }
    for b in broadcasts { send(b, port, true) }
  }
  static func ip(_ a: UnsafeMutablePointer<sockaddr>) -> String {
    a.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
      String(cString: inet_ntoa($0.pointee.sin_addr))
    }
  }
  func send(_ ip: String, _ port: UInt16, _ query: Bool) {
    guard let packet = announce?(query), let bytes = try? JSONEncoder().encode(packet) else {
      return
    }
    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = port.bigEndian
    guard inet_pton(AF_INET, ip, &addr.sin_addr) == 1 else { return }
    _ = withUnsafePointer(to: &addr) { p in
      p.withMemoryRebound(to: sockaddr.self, capacity: 1) { a in
        bytes.withUnsafeBytes {
          sendto(
            Int32(source.handle), $0.baseAddress, $0.count, 0, a,
            socklen_t(MemoryLayout<sockaddr_in>.size))
        }
      }
    }
  }
  func read() {
    var bytes = [UInt8](repeating: 0, count: 1025)
    var addr = sockaddr_in()
    var len = socklen_t(MemoryLayout<sockaddr_in>.size)
    let count = withUnsafeMutablePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        recvfrom(Int32(source.handle), &bytes, 1025, 0, $0, &len)
      }
    }
    let host = String(cString: inet_ntoa(addr.sin_addr))
    guard (1...1024).contains(count), localIP(host),
      let msg = try? JSONDecoder().decode(Announcement.self, from: Data(bytes.prefix(count))),
      msg.protocol == "mouse-keyboard/discovery/1", msg.device.valid,
      msg.device.id != announce?(false).device.id, msg.port >= 1024
    else { return }
    if msg.query { send(host, UInt16(bigEndian: addr.sin_port), false) }
    discovered?(
      Candidate(
        device: msg.device, host: host, port: msg.port,
        input: msg.inputPort.flatMap { $0 >= 1024 ? $0 : nil }))
  }
}

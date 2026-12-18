import CryptoKit
import Foundation
import Security

struct Failure: LocalizedError {
  let errorDescription: String?
  init(_ message: String) { errorDescription = message }
}

struct Identity: Codable {
  var schema = 1
  var id = UUID().uuidString.lowercased()
  let cert: [UInt8]
  var key: [UInt8]?

  // A self-signed P-256 leaf. Trust comes from human comparison, then pinning.
  static func generate() throws -> Identity {
    let signer = P256.Signing.PrivateKey()
    func der(_ tag: UInt8, _ body: Data) -> Data {
      let n = body.count
      let length: [UInt8] =
        n < 128 ? [UInt8(n)] : n < 256 ? [129, UInt8(n)] : [130, UInt8(n >> 8), UInt8(n & 255)]
      return Data([tag] + length) + body
    }
    func seq(_ items: Data...) -> Data { der(48, items.reduce(Data(), +)) }
    let algorithm = seq(der(6, Data([42, 134, 72, 206, 61, 4, 3, 2])))
    let name = seq(
      der(49, seq(der(6, Data([85, 4, 3])), der(12, Data("mouse-keyboard.local".utf8)))))
    let dates = seq(der(23, Data("240101000000Z".utf8)), der(23, Data("491231235959Z".utf8)))
    let serial = Data([1]) + signer.publicKey.rawRepresentation.prefix(15)
    let tbs = seq(
      der(160, Data([2, 1, 2])), der(2, serial), algorithm, name, dates, name,
      signer.publicKey.derRepresentation)
    let signature = try signer.signature(for: tbs).derRepresentation
    return Identity(
      cert: Array(seq(tbs, algorithm, der(3, Data([0]) + signature))),
      key: Array(signer.derRepresentation))
  }

  var pin: [UInt8] { Array(SHA256.hash(data: Data(cert))) }

  private var query: [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "io.github.channingkuo.mouse-keyboard.identity",
      kSecAttrAccount as String: id,
    ]
  }
  mutating func persistKey() throws {
    guard let key else { return }
    var attrs = query
    attrs[kSecValueData as String] = Data(key)
    attrs[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
    guard SecItemAdd(attrs as CFDictionary, nil) == errSecSuccess else {
      throw Failure("无法保存身份到钥匙串")
    }
    self.key = nil
  }

  func credentials() throws -> sec_identity_t {
    let data: Data
    if let key {
      data = Data(key)
    } else {
      var attrs = query
      attrs[kSecReturnData as String] = true
      var result: CFTypeRef?
      guard SecItemCopyMatching(attrs as CFDictionary, &result) == errSecSuccess,
        let bytes = result as? Data
      else { throw Failure("无法读取钥匙串中的设备身份") }
      data = bytes
    }
    let signer = try P256.Signing.PrivateKey(derRepresentation: data)
    let attrs =
      [kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeyClass: kSecAttrKeyClassPrivate]
      as CFDictionary
    // Older SDKs omit the declaration of this Security.framework export.
    typealias CreateIdentity =
      @convention(c) (CFAllocator?, SecCertificate, SecKey) -> Unmanaged<SecIdentity>?
    guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "SecIdentityCreate") else {
      throw Failure("系统缺少 SecIdentityCreate")
    }
    let createIdentity = unsafeBitCast(symbol, to: CreateIdentity.self)
    guard schema == 1, validID(id),
      let certificate = SecCertificateCreateWithData(nil, Data(cert) as CFData),
      let privateKey = SecKeyCreateWithData(signer.x963Representation as CFData, attrs, nil),
      let identity = createIdentity(nil, certificate, privateKey)?.takeRetainedValue(),
      let local = sec_identity_create(identity)
    else { throw Failure("设备身份无效，请恢复备份") }
    return local
  }
}

func validID(_ id: String) -> Bool {
  UUID(uuidString: id) != nil && id != "00000000-0000-0000-0000-000000000000"
}
func validName(_ name: String) -> Bool {
  !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && name.unicodeScalars.count <= 32
    && name.rangeOfCharacter(from: .controlCharacters) == nil
}
struct Device: Codable {
  var id, name, role: String
  var valid: Bool {
    validID(id) && validName(name) && ["Server", "Client", "Unselected"].contains(role)
  }
}

struct Peer: Codable, Identifiable {
  var id, name, role: String
  var fingerprint: [UInt8]
}
enum Alignment: String, Codable { case proportional, start, end }
struct Layout: Codable {
  var alignment: Alignment?
  var target: String?
  var edge = "Right"
}
struct Profile: Codable {
  enum CodingKeys: String, CodingKey {
    case schema, name, role, language, peers, layout, usesHostName
    case discoveryPort = "discovery_port"
    case pairingPort = "pairing_port"
    case inputPort = "input_port"
    case clipboardEnabled = "clipboard_enabled"
    case clipboardFilesEnabled = "clipboard_files_enabled"
  }
  var schema = 1
  static let hostName = deviceName(ProcessInfo.processInfo.hostName)

  static func deviceName(_ host: String) -> String {
    let trimmed = host.trimmingCharacters(in: .whitespacesAndNewlines)
    let name = String(trimmed.unicodeScalars.prefix(32))
    return validName(name) ? name : "Mac"
  }

  var name = Profile.hostName, role = "Unselected"
  var usesHostName: Bool? = true
  var language: String? = "Chinese"
  var peers = [Peer]()
  var discoveryPort: UInt16 = 47833
  var pairingPort: UInt16 = 47834
  var inputPort: UInt16? = 47835
  var clipboardEnabled: Bool? = false
  var clipboardFilesEnabled: Bool? = false
  var layout: Layout? = Layout()
  var selected: Peer? {
    peers.first { $0.id == layout?.target } ?? (peers.count == 1 ? peers.first : nil)
  }

  func validate(_ id: String) throws {
    let ports: Set = [discoveryPort, pairingPort, inputPort ?? 47835]
    guard schema == 1, ports.count == 3, ports.allSatisfy({ $0 >= 1024 }),
      Device(id: id, name: name, role: role).valid,
      ["Chinese", "English"].contains(language ?? "Chinese"),
      ["Left", "Right", "Top", "Bottom"].contains(layout?.edge ?? "Right"),
      peers.count <= 32, Set(peers.map(\.id)).count == peers.count,
      Set(peers.map(\.fingerprint)).count == peers.count,
      peers.allSatisfy({
        $0.id != id && validID($0.id) && validName($0.name) && $0.fingerprint.count == 32
          && ["Server", "Client"].contains($0.role)
      })
    else { throw Failure("配置无效，请恢复备份") }
  }
}

final class Store {
  let dir: URL
  private var fd: Int32 = -1
  convenience init() throws {
    let directory = try FileManager.default.url(
      for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true
    ).appendingPathComponent("mouse-keyboard")
    try self.init(directory: directory)
  }
  init(directory: URL) throws {
    dir = directory
    try FileManager.default.createDirectory(
      at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    fd = open(dir.appendingPathComponent("instance.lock").path, O_CREAT | O_RDWR, 0o600)
    guard fd >= 0, flock(fd, LOCK_EX | LOCK_NB) == 0 else { throw Failure("请先退出已运行的实例") }
  }
  deinit { if fd >= 0 { close(fd) } }
  func load() throws -> (Profile, Identity) {
    let cfg = dir.appendingPathComponent("config.json")
    let ident = dir.appendingPathComponent("identity.json")
    let exists = FileManager.default.fileExists(atPath: cfg.path)
    var identity: Identity
    if FileManager.default.fileExists(atPath: ident.path) {
      identity = try JSONDecoder().decode(Identity.self, from: Data(contentsOf: ident))
    } else {
      guard !exists else { throw Failure("设备身份缺失，请恢复备份") }
      identity = try Identity.generate()
      try identity.persistKey()
      try JSONEncoder().encode(identity).write(to: ident, options: .atomic)
    }
    var profile =
      exists ? try JSONDecoder().decode(Profile.self, from: Data(contentsOf: cfg)) : Profile()
    if profile.layout == nil { profile.layout = Layout() }
    try profile.validate(identity.id)
    // Older profiles only stored the displayed name, without its source.
    let oldName = profile.name
    let legacy = profile.usesHostName == nil
    if legacy { profile.usesHostName = oldName == "本机" || oldName == "Mac" }
    if profile.usesHostName == true { profile.name = Profile.hostName }
    if !exists || legacy || oldName != profile.name { try save(profile) }
    return (profile, identity)
  }
  func save(_ profile: Profile) throws {
    try JSONEncoder().encode(profile).write(
      to: dir.appendingPathComponent("config.json"), options: .atomic)
  }
}

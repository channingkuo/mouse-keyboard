import Darwin
import Foundation
import Network

struct ClipboardFileRevision: Equatable {
  let generation, fileGeneration, version: UInt64
}

struct ClipboardFileDescription {
  let name: String
  let length: UInt64
}

enum ClipboardFileWire {
  static let maxCount = 128
  static let maxManifest = 64 * 1024
  static let maxRange = 256 * 1024
  static let readAheadRanges = 8
  static let maxBytes: UInt64 = 1024 * 1024 * 1024

  static func integer(_ data: Data, _ offset: Int, _ size: Int) -> UInt64 {
    data.dropFirst(offset).prefix(size).reduce(UInt64(0)) { $0 << 8 | UInt64($1) }
  }

  static func append(_ value: UInt64, _ size: Int, to data: inout Data) {
    for byte in (0..<size).reversed() {
      data.append(UInt8(truncatingIfNeeded: value >> (8 * byte)))
    }
  }

  static func stream(_ revision: ClipboardFileRevision, _ batch: UInt64) -> Data {
    var bytes = Data([0x46])
    for value in [revision.generation, revision.fileGeneration, revision.version, batch] {
      append(value, 8, to: &bytes)
    }
    return bytes
  }

  static func frame(_ sequence: UInt64, _ type: UInt8, _ payload: Data) -> Data {
    var result = Data()
    append(UInt64(9 + payload.count), 4, to: &result)
    append(sequence, 8, to: &result)
    result.append(type)
    result.append(payload)
    return result
  }

  static func manifest(_ entries: [ClipboardFileDescription]) throws -> Data {
    guard (1...maxCount).contains(entries.count) else { throw invalidManifest }
    var result = Data()
    append(UInt64(entries.count), 4, to: &result)
    var names = Set<String>()
    var total: UInt64 = 0
    let illegal = CharacterSet(charactersIn: "<>:\"/\\|?*").union(.controlCharacters)
    let devices = Set(["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"])
    let numbers = "123456789¹²³"
    for entry in entries {
      let bytes = Data(entry.name.utf8)
      let equivalent = entry.name.precomposedStringWithCanonicalMapping.uppercased()
      let stem = equivalent.components(separatedBy: ".")[0]
        .trimmingCharacters(in: CharacterSet(charactersIn: " "))
      let port = stem.hasPrefix("COM") || stem.hasPrefix("LPT")
      let suffix = stem.dropFirst(3)
      guard !bytes.isEmpty, bytes.count <= 255, entry.name.utf16.count <= 255,
        entry.name.last != ".", entry.name.last != " ",
        entry.name.rangeOfCharacter(from: illegal) == nil,
        !devices.contains(stem),
        !(port && suffix.count == 1 && numbers.contains(suffix)),
        names.insert(equivalent).inserted, entry.length <= maxBytes - total
      else { throw invalidManifest }
      total += entry.length
      append(UInt64(bytes.count), 2, to: &result)
      result.append(bytes)
      append(entry.length, 8, to: &result)
    }
    guard result.count <= maxManifest else { throw invalidManifest }
    return result
  }

  static func decode(_ bytes: Data) throws -> [ClipboardFileDescription] {
    guard (4...maxManifest).contains(bytes.count) else { throw invalidManifest }
    let count = Int(integer(bytes, 0, 4))
    guard (1...maxCount).contains(count) else { throw invalidManifest }
    var start = 4
    var entries: [ClipboardFileDescription] = []
    for _ in 0..<count {
      guard bytes.count - start >= 2 else { throw invalidManifest }
      let size = Int(integer(bytes, start, 2))
      start += 2
      guard bytes.count - start >= size + 8,
        let name = String(data: bytes.dropFirst(start).prefix(size), encoding: .utf8)
      else { throw invalidManifest }
      start += size
      entries.append(.init(name: name, length: integer(bytes, start, 8)))
      start += 8
    }
    guard start == bytes.count else { throw invalidManifest }
    _ = try manifest(entries)
    return entries
  }

  static let invalidManifest = Failure("Invalid clipboard file list")
}

struct ClipboardFileIdentity: Equatable, Hashable {
  let dev: dev_t
  let ino: ino_t
  let createdSeconds, createdNanos: Int

  init(_ value: stat) {
    dev = value.st_dev
    ino = value.st_ino
    createdSeconds = value.st_birthtimespec.tv_sec
    createdNanos = value.st_birthtimespec.tv_nsec
  }
}

func openClipboardDirectory(_ root: Int32, components: [String]) -> Int32 {
  var fd = dup(root)
  for component in components {
    guard fd >= 0 else { return -1 }
    guard !component.isEmpty, component != ".", component != ".." else {
      close(fd)
      return -1
    }
    let child = openat(fd, component, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
    close(fd)
    fd = child
  }
  return fd
}

struct ClipboardLocalFile {
  let description: ClipboardFileDescription
  private let parent: [String]
  private let identity: ClipboardFileIdentity
  private let mtime, mtimeNanos, ctime, ctimeNanos: Int

  init(_ url: URL) throws {
    guard url.isFileURL, url.host.map({ $0.isEmpty || $0 == "localhost" }) ?? true,
      let values = try? url.resourceValues(forKeys: [
        .isPackageKey, .isUbiquitousItemKey, .ubiquitousItemDownloadingStatusKey,
      ]),
      values.isPackage != true,
      values.isUbiquitousItem != true || values.ubiquitousItemDownloadingStatus == .current
        || values.ubiquitousItemDownloadingStatus == .downloaded
    else { throw Failure("Clipboard files must be local regular files") }
    let path = url.pathComponents
    guard path.first == "/", let name = path.last, path.count >= 2 else {
      throw Failure("Invalid clipboard file path")
    }
    parent = Array(path.dropFirst().dropLast())
    let fd = Self.open(parent, name)
    guard fd >= 0 else { throw Failure("Clipboard file cannot be opened") }
    defer { close(fd) }
    var info = stat()
    var filesystem = statfs()
    guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_size >= 0,
      fstatfs(fd, &filesystem) == 0, filesystem.f_flags & UInt32(MNT_LOCAL) != 0,
      info.st_flags & UInt32(SF_DATALESS) == 0
    else { throw Failure("Clipboard files must be local regular files") }
    description = .init(name: name, length: UInt64(info.st_size))
    identity = ClipboardFileIdentity(info)
    (mtime, mtimeNanos) = (info.st_mtimespec.tv_sec, info.st_mtimespec.tv_nsec)
    (ctime, ctimeNanos) = (info.st_ctimespec.tv_sec, info.st_ctimespec.tv_nsec)
  }

  private static func open(_ parent: [String], _ name: String) -> Int32 {
    let root = Darwin.open("/", O_RDONLY | O_DIRECTORY | O_CLOEXEC)
    guard root >= 0 else { return -1 }
    defer { close(root) }
    let directory = openClipboardDirectory(root, components: parent)
    guard directory >= 0 else { return -1 }
    defer { close(directory) }
    var before = stat()
    guard fstatat(directory, name, &before, AT_SYMLINK_NOFOLLOW) == 0 else { return -1 }
    guard before.st_mode & S_IFMT == S_IFREG, before.st_flags & UInt32(SF_DATALESS) == 0 else {
      errno = ELOOP
      return -1
    }
    return openat(directory, name, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)
  }

  private func current(_ fd: Int32) -> Bool {
    var value = stat()
    return fstat(fd, &value) == 0 && value.st_mode & S_IFMT == S_IFREG && value.st_size >= 0
      && value.st_flags & UInt32(SF_DATALESS) == 0
      && ClipboardFileIdentity(value) == identity && UInt64(value.st_size) == description.length
      && value.st_mtimespec.tv_sec == mtime && value.st_mtimespec.tv_nsec == mtimeNanos
      && value.st_ctimespec.tv_sec == ctime && value.st_ctimespec.tv_nsec == ctimeNanos
  }

  // Describe must verify even empty files, which need no subsequent body request.
  func checkMetadata() -> UInt8? {
    let fd = Self.open(parent, description.name)
    guard fd >= 0 else { return Self.openStatus }
    defer { close(fd) }
    return current(fd) ? nil : 3
  }

  private static var openStatus: UInt8 {
    errno == ENOENT || errno == ENOTDIR || errno == ELOOP ? 3 : 6
  }

  func read(_ offset: UInt64, _ length: Int) -> Data {
    guard length <= ClipboardFileWire.maxRange, offset <= description.length else { return Data([2]) }
    if offset == description.length && length > 0 { return Data([1]) }
    guard UInt64(length) <= description.length - offset else { return Data([2]) }
    let fd = Self.open(parent, description.name)
    guard fd >= 0 else { return Data([Self.openStatus]) }
    defer { close(fd) }
    guard current(fd) else { return Data([3]) }
    var data = Data(count: length)
    var received = 0
    while received < length {
      let count = data.withUnsafeMutableBytes {
        pread(fd, $0.baseAddress!.advanced(by: received), length - received, off_t(offset) + off_t(received))
      }
      if count < 0 && errno == EINTR { continue }
      guard count > 0 else { return Data([count == 0 ? 3 : 6]) }
      received += count
    }
    // Reopen the path so a rename/replacement also invalidates an already open handle.
    let check = Self.open(parent, description.name)
    guard check >= 0 else { return Data([3]) }
    defer { close(check) }
    guard current(fd), current(check) else { return Data([3]) }
    return Data([0]) + data
  }
}

final class ClipboardFileChannel {
  private let connection: NWConnection
  private let retire: (Bool) -> Void
  private let opening: Data?
  private var ready: CheckedContinuation<Void, Error>?
  private(set) var closed = false
  private let started = ProcessInfo.processInfo.systemUptime
  private var lastProgress = ProcessInfo.processInfo.systemUptime
  private var sequence: UInt64 = 0

  init(_ connection: NWConnection, opening: Data? = nil, retire: @escaping (Bool) -> Void) {
    self.connection = connection
    self.retire = retire
    self.opening = opening
  }

  @MainActor func start() async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      guard !closed else { continuation.resume(throwing: Failure("File read cancelled")); return }
      ready = continuation
      connection.stateUpdateHandler = { [weak self] state in
        guard let self else { return }
        switch state {
        case .ready:
          let ready = self.ready
          self.ready = nil
          ready?.resume()
        case .failed, .cancelled: self.close()
        default: break
        }
      }
      connection.start(queue: .main)
    }
    if let opening { try await send(opening) }
  }

  func checkTimeout(_ now: Double) {
    if now - started >= 1800 || now - lastProgress >= 30 { close() }
  }

  func close(graceful: Bool = false) {
    guard !closed else { return }
    closed = true
    connection.stateUpdateHandler = nil
    let ready = ready
    self.ready = nil
    ready?.resume(throwing: Failure("File read cancelled"))
    retire(!graceful)
  }

  @MainActor func send(_ bytes: Data) async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      guard !closed else { continuation.resume(throwing: Failure("File read cancelled")); return }
      connection.send(content: bytes, completion: .contentProcessed { error in
        if let error { continuation.resume(throwing: error) } else { continuation.resume() }
      })
    }
    lastProgress = ProcessInfo.processInfo.systemUptime
  }

  @MainActor func endSend() async throws {
    try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
      guard !closed else { continuation.resume(throwing: Failure("File read cancelled")); return }
      connection.send(
        content: nil, contentContext: .finalMessage, isComplete: true,
        completion: .contentProcessed { error in
          if let error { continuation.resume(throwing: error) } else { continuation.resume() }
        })
    }
  }

  private var eof = false
  @MainActor func receive(_ length: Int) async throws -> Data? {
    if length == 0 { return Data() }
    var result = Data()
    while result.count < length {
      if eof {
        if result.isEmpty { return nil }
        throw Failure("Truncated clipboard file stream")
      }
      let requested = length - result.count
      let fragment: (Data?, Bool) = try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<(Data?, Bool), Error>) in
        guard !closed else { continuation.resume(throwing: Failure("File read cancelled")); return }
        connection.receive(minimumIncompleteLength: 1, maximumLength: requested) {
          bytes, _, finished, error in
          if let error { continuation.resume(throwing: error) }
          else { continuation.resume(returning: (bytes, finished)) }
        }
      }
      if let bytes = fragment.0 {
        result.append(bytes)
        lastProgress = ProcessInfo.processInfo.systemUptime
      }
      eof = fragment.1
    }
    return result
  }

  @MainActor func frame(limit: Int) async throws -> (UInt64, UInt8, Data)? {
    guard let length = try await receive(4) else { return nil }
    let count = Int(ClipboardFileWire.integer(length, 0, 4))
    guard (9...(9 + limit)).contains(count), let bytes = try await receive(count),
      let type = bytes.dropFirst(8).first, type == 1 || type == 2
    else { throw Failure("Invalid clipboard file frame") }
    let number = ClipboardFileWire.integer(bytes, 0, 8)
    guard number > 0 else { throw Failure("Invalid clipboard file request sequence") }
    return (number, type, Data(bytes.dropFirst(9)))
  }

  @MainActor func request(_ type: UInt8, _ payload: Data, limit: Int) async throws -> Data {
    sequence += 1
    try await send(ClipboardFileWire.frame(sequence, type, payload))
    return try await reply(sequence, type: type, limit: limit)
  }

  @MainActor func readRanges(file: Int, offset: UInt64, length: Int) async throws -> Data {
    let block = ClipboardFileWire.maxRange
    precondition((1...(block * ClipboardFileWire.readAheadRanges)).contains(length))
    let first = sequence + 1
    var frames = Data()
    for start in stride(from: 0, to: length, by: block) {
      var payload = Data()
      ClipboardFileWire.append(UInt64(file), 4, to: &payload)
      ClipboardFileWire.append(offset + UInt64(start), 8, to: &payload)
      ClipboardFileWire.append(UInt64(min(block, length - start)), 4, to: &payload)
      sequence += 1
      frames.append(ClipboardFileWire.frame(sequence, 2, payload))
    }
    try await send(frames)
    var result = Data(capacity: length)
    for start in stride(from: 0, to: length, by: block) {
      let count = min(block, length - start)
      let data = try await reply(first + UInt64(start / block), type: 2, limit: count)
      guard data.count == count else { throw Failure("Incomplete clipboard file reply") }
      result.append(data)
    }
    return result
  }

  @MainActor private func reply(_ sequence: UInt64, type: UInt8, limit: Int) async throws -> Data {
    guard let (number, kind, data) = try await frame(limit: limit + 1),
      number == sequence, kind == type, let status = data.first, status <= 7
    else { throw Failure("Invalid clipboard file reply") }
    guard status == 0 else { throw Failure("Clipboard file read failed (\(status))") }
    return Data(data.dropFirst())
  }
}

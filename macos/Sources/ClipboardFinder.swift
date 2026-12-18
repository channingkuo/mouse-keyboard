import AppKit
import CoreServices
import Darwin

private struct ClipboardPasteMatch: Hashable {
  let name: String
  let file: ClipboardFileIdentity
}

private final class ClipboardPasteTarget {
  let fd: Int32
  let identity: ClipboardFileIdentity
  let created = ProcessInfo.processInfo.systemUptime
  var expires: Double { created + 2 }
  var queueExpires: Double { created + 30 }
  var placeholders: Set<ClipboardPasteMatch> = []

  init(_ fd: Int32, identity: ClipboardFileIdentity) {
    self.fd = fd
    self.identity = identity
  }

  deinit { close(fd) }

  func checkDirectory() throws {
    var info = stat()
    guard fstat(fd, &info) == 0, ClipboardFileIdentity(info) == identity else {
      throw Failure("Clipboard paste folder changed")
    }
  }

  func statMatches(_ match: ClipboardPasteMatch) -> Bool {
    var info = stat()
    return fstatat(fd, match.name, &info, AT_SYMLINK_NOFOLLOW) == 0
      && info.st_mode & S_IFMT == S_IFREG && info.st_size == 0
      && ClipboardFileIdentity(info) == match.file
  }

  func cleanupPlaceholders() {
    for match in placeholders where statMatches(match) { unlinkat(fd, match.name, 0) }
  }

  func prepare(_ list: [ClipboardFileDescription]) throws {
    try checkDirectory()
    guard placeholders.allSatisfy(statMatches) else {
      throw Failure("Clipboard paste placeholders changed")
    }
    for file in list {
      var info = stat()
      guard fstatat(fd, file.name, &info, AT_SYMLINK_NOFOLLOW) != 0, errno == ENOENT else {
        throw Failure("Clipboard file already exists in the paste folder")
      }
    }
    for match in placeholders {
      guard statMatches(match), unlinkat(fd, match.name, 0) == 0 else {
        throw Failure("Clipboard paste placeholder could not be removed")
      }
    }
  }
}

private final class ClipboardPastePermit {
  private let lock = NSLock()
  private var valid = true

  func revoke() {
    lock.lock()
    valid = false
    lock.unlock()
  }

  func rename(_ action: () -> Bool) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    return valid && action()
  }
}

private final class ClipboardPasteFile {
  let fd: Int32
  let target: ClipboardPasteTarget
  let name = ".mouse-keyboard-\(UUID().uuidString)"
  private let identity: ClipboardFileIdentity

  init(target: ClipboardPasteTarget) throws {
    self.target = target
    fd = openat(target.fd, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
    guard fd >= 0 else { throw Failure("Clipboard paste temporary file could not be created") }
    var info = stat()
    guard fstat(fd, &info) == 0 else {
      close(fd)
      unlinkat(target.fd, name, 0)
      throw Failure("Clipboard paste temporary file could not be verified")
    }
    identity = ClipboardFileIdentity(info)
  }

  deinit {
    close(fd)
    if ownsTemporary() { unlinkat(target.fd, name, 0) }
  }

  private func ownsTemporary() -> Bool {
    var info = stat()
    return fstatat(target.fd, name, &info, AT_SYMLINK_NOFOLLOW) == 0
      && ClipboardFileIdentity(info) == identity
  }

  func append(_ bytes: Data) throws {
    try bytes.withUnsafeBytes { raw in
      guard let pointer = raw.baseAddress else { return }
      var written = 0
      while written < raw.count {
        let count = write(fd, pointer.advanced(by: written), raw.count - written)
        if count < 0 && errno == EINTR { continue }
        guard count > 0 else { throw Failure("Clipboard file could not be written") }
        written += count
      }
    }
  }

  func commit(_ description: ClipboardFileDescription, permit: ClipboardPastePermit) throws {
    try target.checkDirectory()
    var info = stat()
    guard fstat(fd, &info) == 0, info.st_size >= 0, UInt64(info.st_size) == description.length,
      fsync(fd) == 0, ownsTemporary(),
      permit.rename({
        renameatx_np(target.fd, name, target.fd, description.name, UInt32(RENAME_EXCL)) == 0
      })
    else { throw Failure("Clipboard file could not be committed") }
  }
}

final class ClipboardFinder: NSObject, NSPasteboardItemDataProvider {
  private static let clipboardQueueKey: DispatchSpecificKey<UInt8> = {
    let key = DispatchSpecificKey<UInt8>()
    DispatchQueue.main.setSpecific(key: key, value: 1)
    return key
  }()
  private let pasteboard: NSPasteboard
  private let count: Int
  private let home: URL
  private let homeFD: Int32
  private let sourceDirectory: URL
  private var sourceItems: [ObjectIdentifier: String] = [:]
  private var placeholders: [String: ClipboardFileIdentity] = [:]
  private var seen: [ClipboardFileIdentity: Set<ClipboardPasteMatch>] = [:]
  private var observer: FSEventStreamRef?
  private(set) var version: Int?
  private var waiting: ClipboardPasteTarget?
  private var active: ClipboardPasteTarget?
  private var collectingActive = false
  private var matchingFailure: String?
  private var permit: ClipboardPastePermit?
  private var seenCount = 0
  private var inspecting = 0
  private let observerIO = DispatchQueue(label: "clipboard.finder-metadata")
  private var observationDeadline: Double?
  private let open: () -> ClipboardFileChannel?
  private let issue: (String) -> Void
  private let progress: (Double?, (() -> Void)?) -> Void
  private var channel: ClipboardFileChannel?

  init(
    pasteboard: NSPasteboard, count: Int, open: @escaping () -> ClipboardFileChannel?,
    issue: @escaping (String) -> Void, progress: @escaping (Double?, (() -> Void)?) -> Void
  ) throws {
    self.pasteboard = pasteboard
    self.count = count
    self.open = open
    self.issue = issue
    self.progress = progress
    home = FileManager.default.homeDirectoryForCurrentUser.resolvingSymlinksInPath()
    var template = Array(FileManager.default.temporaryDirectory
      .appendingPathComponent("mouse-keyboard-file.XXXXXX").path.utf8CString)
    guard mkdtemp(&template) != nil else { throw Failure("Clipboard file temp folder unavailable") }
    sourceDirectory = URL(fileURLWithPath: String(cString: template), isDirectory: true)
    homeFD = Darwin.open(home.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
    if homeFD < 0 {
      try? FileManager.default.removeItem(at: sourceDirectory)
      throw Failure("Clipboard paste folder unavailable")
    }
  }

  deinit { close(homeFD) }

  func publish(marker: NSPasteboard.PasteboardType, expected: Int) throws -> Int {
    _ = Self.clipboardQueueKey
    var context = FSEventStreamContext(
      version: 0, info: Unmanaged.passUnretained(self).toOpaque(),
      retain: nil, release: nil, copyDescription: nil)
    let flags = FSEventStreamCreateFlags(kFSEventStreamCreateFlagFileEvents
      | kFSEventStreamCreateFlagUseCFTypes | kFSEventStreamCreateFlagNoDefer)
    guard let stream = FSEventStreamCreate(
      nil, { _, opaque, count, paths, flags, _ in
        guard let opaque else { return }
        let finder = Unmanaged<ClipboardFinder>.fromOpaque(opaque).takeUnretainedValue()
        let paths = Unmanaged<NSArray>.fromOpaque(paths).takeUnretainedValue()
        for i in 0..<count {
          if let path = paths[i] as? String { finder.observe(path, flags: flags[i]) }
        }
      }, &context, [home.path] as CFArray, FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
      0.1, flags)
    else { throw Failure("Clipboard paste observation unavailable") }
    FSEventStreamSetDispatchQueue(stream, .main)
    guard FSEventStreamStart(stream) else {
      FSEventStreamInvalidate(stream)
      FSEventStreamRelease(stream)
      throw Failure("Clipboard paste observation unavailable")
    }
    observer = stream
    guard pasteboard.changeCount == expected else { throw Failure("Clipboard was replaced") }
    let items = (0..<count).map { _ in
      let item = NSPasteboardItem()
      sourceItems[ObjectIdentifier(item)] = "mouse-keyboard-\(UUID().uuidString)"
      item.setString("file", forType: marker)
      item.setDataProvider(self, forTypes: [.fileURL])
      return item
    }
    pasteboard.clearContents()
    version = pasteboard.changeCount
    guard pasteboard.writeObjects(items) else { throw Failure("Clipboard file list could not be published") }
    version = pasteboard.changeCount
    return pasteboard.changeCount
  }

  func pasteboard(
    _ pasteboard: NSPasteboard?, item: NSPasteboardItem, provideDataForType type: NSPasteboard.PasteboardType
  ) {
    if Thread.isMainThread || DispatchQueue.getSpecific(key: Self.clipboardQueueKey) != nil {
      provide(item, type)
    } else {
      DispatchQueue.main.sync { provide(item, type) }
    }
  }

  private func provide(_ item: NSPasteboardItem, _ type: NSPasteboard.PasteboardType) {
    guard observer != nil, pasteboard.changeCount == version, type == .fileURL,
      let name = sourceItems[ObjectIdentifier(item)]
    else { return }
    let url = sourceDirectory.appendingPathComponent(name)
    if placeholders[name] == nil {
      let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
      guard fd >= 0 else { return }
      defer { close(fd) }
      var info = stat()
      guard fstat(fd, &info) == 0 else { return }
      placeholders[name] = ClipboardFileIdentity(info)
    }
    observationDeadline = ProcessInfo.processInfo.systemUptime + 30
    item.setString(url.absoluteString, forType: .fileURL)
  }

  private func observe(_ path: String, flags: FSEventStreamEventFlags) {
    if flags & UInt32(kFSEventStreamEventFlagMustScanSubDirs) != 0 {
      let reason = "Clipboard paste observation lost events"
      rejectWaiting(reason)
      if collectingActive {
        matchingFailure = reason
        channel?.close()
      }
      return
    }
    guard pasteboard.changeCount == version, flags & UInt32(kFSEventStreamEventFlagItemCreated) != 0,
      path.hasPrefix(home.path + "/")
    else { return }
    var components = path.dropFirst(home.path.count + 1).split(separator: "/").map(String.init)
    guard let name = components.popLast(), let original = placeholders[name] else { return }
    guard inspecting < ClipboardFileWire.maxCount * 2 else { return }
    let root = dup(homeFD)
    guard root >= 0 else { return }
    inspecting += 1
    let parent = components
    observerIO.async { [weak self] in
      defer { close(root) }
      let candidate = Self.inspect(root: root, parent: parent, name: name, original: original)
      DispatchQueue.main.async { [weak self] in
        guard let self else { return }
        self.inspecting -= 1
        guard let candidate else { return }
        self.match(candidate)
      }
    }
  }

  private static func inspect(
    root: Int32, parent: [String], name: String, original: ClipboardFileIdentity
  ) -> ClipboardPasteTarget? {
    let fd = openClipboardDirectory(root, components: parent)
    guard fd >= 0 else { return nil }
    var directory = stat()
    var file = stat()
    var filesystem = statfs()
    guard fstat(fd, &directory) == 0, fstatfs(fd, &filesystem) == 0,
      filesystem.f_flags & UInt32(MNT_LOCAL) != 0,
      fstatat(fd, name, &file, AT_SYMLINK_NOFOLLOW) == 0,
      file.st_mode & S_IFMT == S_IFREG, file.st_size == 0, ClipboardFileIdentity(file) != original
    else { close(fd); return nil }
    let target = ClipboardPasteTarget(fd, identity: ClipboardFileIdentity(directory))
    target.placeholders.insert(ClipboardPasteMatch(name: name, file: ClipboardFileIdentity(file)))
    return target
  }

  private func match(_ target: ClipboardPasteTarget) {
    guard let match = target.placeholders.first else { return }
    let directory = target.identity
    guard observer != nil, pasteboard.changeCount == version else {
      observerIO.async { target.cleanupPlaceholders() }
      return
    }
    if seen[directory]?.contains(match) == true { return }
    guard seenCount < 4096 else {
      observerIO.async { target.cleanupPlaceholders() }
      issue("Clipboard paste observation limit reached")
      return
    }
    seen[directory, default: []].insert(match)
    seenCount += 1
    let now = ProcessInfo.processInfo.systemUptime
    expire(now)
    if collectingActive, let active, active.identity == directory, now < active.expires {
      active.placeholders.insert(match)
    } else if let waiting {
      guard waiting.identity == directory else {
        observerIO.async { target.cleanupPlaceholders() }
        issue("Clipboard file paste queue is full")
        return
      }
      waiting.placeholders.insert(match)
    } else {
      waiting = target
    }
    startNext()
  }

  private func startNext() {
    guard active == nil, let waiting else { return }
    guard let channel = open() else {
      rejectWaiting("Clipboard file session is unavailable")
      return
    }
    self.waiting = nil
    active = waiting
    collectingActive = true
    matchingFailure = nil
    let permit = ClipboardPastePermit()
    self.permit = permit
    self.channel = channel
    observationDeadline = nil
    Task { @MainActor [weak self] in
      guard let self else { return }
      var failure: Error?
      do {
        try await self.download(waiting, channel, permit)
      } catch {
        failure = error
      }
      self.collectingActive = false
      await Task.detached { waiting.cleanupPlaceholders() }.value
      if self.active === waiting {
        channel.close()
        self.channel = nil
        self.active = nil
        self.permit = nil
        self.progress(nil, nil)
        if self.observer != nil, let failure {
          self.issue(self.matchingFailure ?? failure.localizedDescription)
        }
        self.expire(ProcessInfo.processInfo.systemUptime)
        self.startNext()
      }
    }
  }

  @MainActor private func download(
    _ target: ClipboardPasteTarget, _ channel: ClipboardFileChannel, _ permit: ClipboardPastePermit
  ) async throws {
    try await channel.start()
    let manifest = try await channel.request(1, Data(), limit: ClipboardFileWire.maxManifest)
    let entries = try ClipboardFileWire.decode(manifest)
    guard entries.count == count else { throw ClipboardFileWire.invalidManifest }
    while Set(target.placeholders.map(\.name)).count < count, !channel.closed,
      ProcessInfo.processInfo.systemUptime < target.expires
    {
      try await Task.sleep(nanoseconds: 20_000_000)
    }
    collectingActive = false
    guard !channel.closed, Set(target.placeholders.map(\.name)).count == count else {
      throw Failure("Clipboard paste timed out waiting for file placeholders")
    }
    let start = ProcessInfo.processInfo.systemUptime
    let total = entries.reduce(UInt64(0)) { $0 + $1.length }
    var received: UInt64 = 0
    try await Task.detached { try target.prepare(entries) }.value
    for (index, entry) in entries.enumerated() {
      guard !channel.closed else { throw Failure("Clipboard file paste cancelled") }
      let file = try await Task.detached { try ClipboardPasteFile(target: target) }.value
      var offset: UInt64 = 0
      while offset < entry.length {
        let chunk = min(UInt64(ClipboardFileWire.maxRange), entry.length - offset)
        var request = Data()
        ClipboardFileWire.append(UInt64(index), 4, to: &request)
        ClipboardFileWire.append(offset, 8, to: &request)
        ClipboardFileWire.append(chunk, 4, to: &request)
        let data = try await channel.request(2, request, limit: Int(chunk))
        guard !channel.closed, data.count == Int(chunk) else {
          throw Failure("Incomplete clipboard file reply")
        }
        try await Task.detached { try file.append(data) }.value
        offset += chunk
        received += chunk
        if ProcessInfo.processInfo.systemUptime - start >= 0.3 {
          progress(Double(received) / Double(total), { [weak channel] in
            permit.revoke()
            channel?.close()
          })
        }
      }
      guard !channel.closed else { throw Failure("Clipboard file paste cancelled") }
      try await Task.detached { try file.commit(entry, permit: permit) }.value
    }
    try await channel.endSend()
    guard try await channel.receive(1) == nil else { throw Failure("Invalid clipboard file stream end") }
    channel.close(graceful: true)
  }

  private func rejectWaiting(_ reason: String) {
    guard let waiting else { return }
    self.waiting = nil
    observerIO.async { waiting.cleanupPlaceholders() }
    issue(reason)
  }

  private func expire(_ now: Double) {
    if let waiting {
      let complete = Set(waiting.placeholders.map(\.name)).count == count
      if (complete ? waiting.queueExpires : waiting.expires) <= now {
        rejectWaiting("Clipboard paste timed out waiting for file placeholders")
      }
    }
  }

  func tick(_ now: Double) {
    if let channel {
      channel.checkTimeout(now)
      if channel.closed { permit?.revoke() }
      if collectingActive, let active, active.expires <= now,
        Set(active.placeholders.map(\.name)).count < count
      {
        matchingFailure = "Clipboard paste timed out waiting for file placeholders"
        channel.close()
      }
    }
    expire(now)
    if let deadline = observationDeadline, deadline <= now {
      observationDeadline = nil
      issue("Paste clipboard files in a Finder folder in your home directory")
    }
  }

  func stop() {
    if let observer {
      self.observer = nil
      FSEventStreamStop(observer)
      FSEventStreamInvalidate(observer)
      FSEventStreamRelease(observer)
    }
    permit?.revoke()
    channel?.close()
    collectingActive = false
    if let waiting { observerIO.async { waiting.cleanupPlaceholders() } }
    active = nil
    waiting = nil
    progress(nil, nil)
    if pasteboard.changeCount == version { pasteboard.clearContents() }
    version = nil
    try? FileManager.default.removeItem(at: sourceDirectory)
  }
}

import AppKit
import CoreServices
import Darwin

private struct FileIdentity: Hashable {
    let device: dev_t
    let inode: ino_t
    let createdSeconds: Int
    let createdNanoseconds: Int

    init(_ info: stat) {
        device = info.st_dev
        inode = info.st_ino
        createdSeconds = info.st_birthtimespec.tv_sec
        createdNanoseconds = info.st_birthtimespec.tv_nsec
    }
}

private func temporaryDirectory(in parent: URL) throws -> URL {
    var template = Array(parent.appendingPathComponent("mk-file-probe.XXXXXX").path.utf8CString)
    guard mkdtemp(&template) != nil else {
        throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
    }
    return URL(fileURLWithPath: String(cString: template), isDirectory: true)
}

private final class FinderProbe: NSObject, NSPasteboardItemDataProvider {
    private struct Match: Hashable {
        let directory: FileIdentity
        let file: FileIdentity
        let name: String
    }

    private struct Collection {
        let started: TimeInterval
        var names: Set<String> = []
    }

    private let pasteboard: NSPasteboard
    private let home: URL
    private let homeFD: Int32
    private let source: URL
    private let names: [String]
    private var slots: [ObjectIdentifier: String] = [:]
    private var generated: [String: FileIdentity] = [:]
    private var matches: Set<Match> = []
    private var collecting: [FileIdentity: Collection] = [:]
    private var stream: FSEventStreamRef?
    private var observationDeadline: TimeInterval?
    private var pasteboardVersion: Int?
    private var timer: Timer?
    private(set) var completed = 0
    private(set) var expired = 0
    var placeholderCount: Int { generated.count }

    init(pasteboard: NSPasteboard, count: Int) throws {
        self.pasteboard = pasteboard
        home = FileManager.default.homeDirectoryForCurrentUser.resolvingSymlinksInPath()
        names = (0..<count).map { _ in "mk-file-probe-\(UUID().uuidString)" }
        source = try temporaryDirectory(in: FileManager.default.temporaryDirectory)
        homeFD = open(home.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        if homeFD < 0 {
            let error = POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
            try? FileManager.default.removeItem(at: source)
            throw error
        }
    }

    func start() -> Bool {
        var context = FSEventStreamContext(
            version: 0, info: Unmanaged.passUnretained(self).toOpaque(),
            retain: nil, release: nil, copyDescription: nil
        )
        let flags = FSEventStreamCreateFlags(kFSEventStreamCreateFlagFileEvents |
                                             kFSEventStreamCreateFlagUseCFTypes |
                                             kFSEventStreamCreateFlagNoDefer)
        guard let watcher = FSEventStreamCreate(
            nil, { _, opaque, count, paths, eventFlags, _ in
                guard let opaque else { return }
                let probe = Unmanaged<FinderProbe>.fromOpaque(opaque).takeUnretainedValue()
                let paths = Unmanaged<NSArray>.fromOpaque(paths).takeUnretainedValue()
                for index in 0..<count {
                    if let path = paths[index] as? String {
                        probe.observe(path: path, flags: eventFlags[index])
                    }
                }
            }, &context, [home.path] as CFArray, FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            0.1, flags
        ) else { return false }
        FSEventStreamSetDispatchQueue(watcher, .main)
        guard FSEventStreamStart(watcher) else {
            FSEventStreamInvalidate(watcher)
            FSEventStreamRelease(watcher)
            return false
        }
        stream = watcher

        let items = names.map { name in
            let item = NSPasteboardItem()
            slots[ObjectIdentifier(item)] = name
            item.setDataProvider(self, forTypes: [.fileURL])
            return item
        }
        pasteboard.clearContents()
        pasteboardVersion = pasteboard.changeCount
        guard pasteboard.writeObjects(items) else { return false }
        pasteboardVersion = pasteboard.changeCount
        timer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
            self?.tick()
        }
        print("published items=\(items.count) placeholders=\(placeholderCount) bodyBytes=0")
        return true
    }

    func pasteboard(_ pasteboard: NSPasteboard?, item: NSPasteboardItem, provideDataForType type: NSPasteboard.PasteboardType) {
        guard type == .fileURL, let name = slots[ObjectIdentifier(item)] else { return }
        let url = source.appendingPathComponent(name)
        if generated[name] == nil {
            let fd = open(url.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
            guard fd >= 0 else {
                print("placeholder-create-failed")
                return
            }
            defer { close(fd) }
            var info = stat()
            guard fstat(fd, &info) == 0 else { return }
            generated[name] = FileIdentity(info)
            print("provided item=\(generated.count)/\(names.count) bodyBytes=0")
        }
        observationDeadline = ProcessInfo.processInfo.systemUptime + 30
        item.setString(url.absoluteString, forType: .fileURL)
    }

    private func openDirectory(_ path: String) -> Int32 {
        let prefix = home.path + "/"
        guard path == home.path || path.hasPrefix(prefix) else { return -1 }
        var fd = dup(homeFD)
        if path == home.path { return fd }
        for component in path.dropFirst(prefix.count).split(separator: "/") {
            guard fd >= 0, component != ".", component != ".." else {
                if fd >= 0 { close(fd) }
                return -1
            }
            let next = openat(fd, String(component), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            close(fd)
            fd = next
        }
        return fd
    }

    private func observe(path: String, flags: FSEventStreamEventFlags) {
        if flags & UInt32(kFSEventStreamEventFlagMustScanSubDirs) != 0 {
            print("observer-event-gap")
            collecting.removeAll()
            return
        }
        guard pasteboard.changeCount == pasteboardVersion,
              flags & UInt32(kFSEventStreamEventFlagItemCreated) != 0 else { return }
        let url = URL(fileURLWithPath: path)
        let name = url.lastPathComponent
        guard let original = generated[name] else { return }
        let directory = openDirectory(url.deletingLastPathComponent().path)
        guard directory >= 0 else { return }
        defer { close(directory) }
        var parent = stat()
        var file = stat()
        guard fstat(directory, &parent) == 0,
              fstatat(directory, name, &file, AT_SYMLINK_NOFOLLOW) == 0,
              file.st_mode & S_IFMT == S_IFREG, file.st_size == 0 else { return }
        let match = Match(directory: FileIdentity(parent), file: FileIdentity(file), name: name)
        guard match.file != original, matches.insert(match).inserted else { return }

        let now = ProcessInfo.processInfo.systemUptime
        expireCollections(at: now)
        var collection = collecting.removeValue(forKey: match.directory) ?? Collection(started: now)
        collection.names.insert(name)
        let elapsed = Int((now - collection.started) * 1000)
        print("matched items=\(collection.names.count)/\(names.count) elapsedMs=\(elapsed)")
        if collection.names.count == names.count {
            observationDeadline = nil
            completed += 1
            print("paste-observed batch=\(completed) bodyBytes=0")
        } else {
            collecting[match.directory] = collection
        }
    }

    private func expireCollections(at now: TimeInterval) {
        for (directory, collection) in collecting where now - collection.started >= 2 {
            collecting.removeValue(forKey: directory)
            expired += 1
            print("paste-incomplete items=\(collection.names.count)/\(names.count) bodyBytes=0")
        }
    }

    private func tick() {
        guard pasteboard.changeCount == pasteboardVersion else {
            print("clipboard-replaced bodyBytes=0")
            stop()
            CFRunLoopStop(CFRunLoopGetMain())
            return
        }
        let now = ProcessInfo.processInfo.systemUptime
        expireCollections(at: now)
        if let deadline = observationDeadline, deadline <= now {
            observationDeadline = nil
            print("observe-timeout bodyBytes=0")
        }
    }

    func stop() {
        timer?.invalidate()
        if let stream {
            FSEventStreamStop(stream)
            FSEventStreamInvalidate(stream)
            FSEventStreamRelease(stream)
            self.stream = nil
        }
        if pasteboard.changeCount == pasteboardVersion { pasteboard.clearContents() }
        pasteboardVersion = nil
        try? FileManager.default.removeItem(at: source)
    }

    deinit { close(homeFD) }
}

private func waitUntil(_ condition: () -> Bool) -> Bool {
    let deadline = Date().addingTimeInterval(6)
    while !condition(), Date() < deadline {
        RunLoop.current.run(until: Date().addingTimeInterval(0.05))
    }
    return condition()
}

private func selfTest() throws -> Bool {
    let parent = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
    let destination = try temporaryDirectory(in: parent)
    defer { try? FileManager.default.removeItem(at: destination) }
    let board = NSPasteboard.withUniqueName()
    defer { board.releaseGlobally() }
    let probe = try FinderProbe(pasteboard: board, count: 2)
    defer { probe.stop() }
    guard probe.start(), probe.placeholderCount == 0,
          let items = board.pasteboardItems, items.count == 2,
          probe.placeholderCount == 0 else { return false }
    let sources = items.compactMap { $0.string(forType: .fileURL).flatMap(URL.init(string:)) }
    guard sources.count == 2, probe.placeholderCount == 2, probe.completed == 0 else { return false }

    for (index, count) in [1, 2, 2].enumerated() {
        let folder = destination.appendingPathComponent(String(index))
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        for source in sources.prefix(count) {
            try FileManager.default.copyItem(at: source, to: folder.appendingPathComponent(source.lastPathComponent))
        }
        if index == 0 {
            guard waitUntil({ probe.expired == 1 }), probe.completed == 0 else { return false }
        } else if !waitUntil({ probe.completed == index }) {
            return false
        }
    }
    return true
}

setlinebuf(stdout)
let arguments = Array(CommandLine.arguments.dropFirst())
do {
    if arguments == ["--self-test"] {
        exit(try selfTest() ? EXIT_SUCCESS : EXIT_FAILURE)
    }
    guard arguments == ["1"] || arguments == ["2"] else {
        fputs("usage: finder-probe 1|2|--self-test\n", stderr)
        exit(EXIT_FAILURE)
    }
    let probe = try FinderProbe(pasteboard: .general, count: arguments == ["1"] ? 1 : 2)
    defer { probe.stop() }
    guard probe.start() else { throw POSIXError(.EIO) }
    signal(SIGINT, SIG_IGN)
    let interrupt = DispatchSource.makeSignalSource(signal: SIGINT, queue: .main)
    interrupt.setEventHandler { CFRunLoopStop(CFRunLoopGetMain()) }
    interrupt.resume()
    CFRunLoopRun()
    interrupt.cancel()
} catch {
    fputs("finder-probe failed: \(error)\n", stderr)
    exit(EXIT_FAILURE)
}

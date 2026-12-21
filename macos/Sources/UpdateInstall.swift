import AppKit

@MainActor
enum MacUpdateInstall {
  private static let files = FileManager.default
  private static let identifier = "io.github.channingkuo.mouse-keyboard"

  private static func privateDirectory(in parent: URL) throws -> URL {
    let directory = parent.appendingPathComponent(".mouse-keyboard-update-\(UUID().uuidString)", isDirectory: true)
    try files.createDirectory(at: directory, withIntermediateDirectories: false,
      attributes: [.posixPermissions: 0o700])
    return directory
  }

  static func handoff(_ download: URL, asset: UpdateAsset, tag: String,
      manifest: Data, signature: Data
  ) throws -> Pipe {
    let current = Bundle.main.bundleURL.resolvingSymlinksInPath()
    guard current.pathExtension == "app", Bundle.main.bundleIdentifier == identifier,
      files.isWritableFile(atPath: current.deletingLastPathComponent().path),
      !current.path.hasPrefix("/Volumes/"), !current.path.contains("/AppTranslocation/")
    else { throw UpdateError("Install Mouse Keyboard to a writable Applications folder before updating") }
    let directory = try privateDirectory(in: files.temporaryDirectory)
    do {
      let helper = directory.appendingPathComponent("Update Helper.app")
      try files.copyItem(at: current, to: helper)
      let installer = directory.appendingPathComponent(asset.name)
      try files.moveItem(at: download, to: installer)
      try manifest.write(to: directory.appendingPathComponent("update-manifest.json"))
      try signature.write(to: directory.appendingPathComponent("update-manifest.json.sig"))
      let pipe = Pipe()
      let process = Process()
      process.executableURL = Bundle(url: helper)?.executableURL
      process.arguments = ["--apply-update", current.path, tag]
      process.standardInput = pipe
      try process.run()
      return pipe
    } catch {
      try? files.removeItem(at: directory)
      throw error
    }
  }

  static func run(target: String, tag: String) -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    Task {
      let current = URL(fileURLWithPath: target, isDirectory: true)
      let directory = Bundle.main.bundleURL.deletingLastPathComponent()
      let name = directory.lastPathComponent
      guard name.hasPrefix(".mouse-keyboard-update-"),
        directory.deletingLastPathComponent().resolvingSymlinksInPath().path
          == files.temporaryDirectory.resolvingSymlinksInPath().path
      else { exit(1) }
      // The updater starts before the old app exits. EOF arrives after its process releases the pipe.
      await Task.detached { _ = FileHandle.standardInput.readDataToEndOfFile() }.value
      var succeeded = false
      defer {
        try? files.removeItem(at: directory)
        exit(succeeded ? 0 : 1)
      }
      do {
        try await apply(to: current, from: directory, tag: tag)
        succeeded = true
      } catch {
        FileHandle.standardError.write(Data("Update failed: \(error.localizedDescription)\n".utf8))
        let alert = NSAlert()
        alert.messageText = "更新失败 / Update failed"
        alert.informativeText = error.localizedDescription
        alert.addButton(withTitle: "好 / OK")
        app.activate(ignoringOtherApps: true)
        alert.runModal()
      }
    }
    app.run()
    exit(1)
  }

  private static func command(_ executable: String, _ arguments: [String]) throws {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: executable)
    process.arguments = arguments
    process.standardOutput = FileHandle.nullDevice
    let errors = Pipe()
    process.standardError = errors
    try process.run()
    let diagnostics = errors.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    guard process.terminationStatus == 0 else {
      let detail = String(decoding: diagnostics.prefix(2048), as: UTF8.self)
      throw UpdateError("\(executable) exited with status \(process.terminationStatus): \(detail)")
    }
  }

  private static func apply(to target: URL, from directory: URL, tag: String) async throws {
    let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
    guard let installed, target.pathExtension == "app", Bundle(url: target)?.bundleIdentifier == identifier,
      try UpdateRelease(tagName: tag, draft: false, prerelease: false, body: nil, assets: []).newer(than: installed)
    else { throw UpdateError("Unexpected update destination or release version") }
    let manifest = try Data(contentsOf: directory.appendingPathComponent("update-manifest.json"))
    let signature = try Data(contentsOf: directory.appendingPathComponent("update-manifest.json.sig"))
    let asset = try UpdateManifest.asset(manifest, signature: signature, publicKey: UpdateManifest.publicKey(),
      tag: tag, arch: UpdateManifest.architecture())
    let installer = directory.appendingPathComponent(asset.name)
    try asset.verify(installer)
    let mount = try privateDirectory(in: directory)
    try command("/usr/bin/hdiutil", ["attach", installer.path, "-readonly", "-nobrowse", "-mountpoint", mount.path])
    defer { try? command("/usr/bin/hdiutil", ["detach", mount.path]) }
    let work = try privateDirectory(in: target.deletingLastPathComponent())
    let staged = work.appendingPathComponent("Mouse Keyboard.app")
    var preserveBackup = false
    defer { if !preserveBackup { try? files.removeItem(at: work) } }
    let source = mount.appendingPathComponent("Mouse Keyboard.app")
    let values = try source.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
    guard values.isDirectory == true, values.isSymbolicLink == false else {
      throw UpdateError("Missing application in the update image")
    }
    try command("/usr/bin/ditto", [source.path, staged.path])
    guard let bundle = Bundle(url: staged), bundle.bundleIdentifier == identifier,
      let incoming = bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
      tag == "v\(incoming)", bundle.executableURL != nil
    else { throw UpdateError("The application bundle does not match the update") }
    if let minimum = bundle.object(forInfoDictionaryKey: "LSMinimumSystemVersion") as? String {
      let parts = minimum.split(separator: ".").compactMap { Int($0) }
      guard (2...3).contains(parts.count),
        ProcessInfo.processInfo.isOperatingSystemAtLeast(
          OperatingSystemVersion(majorVersion: parts[0], minorVersion: parts[1],
            patchVersion: parts.count == 3 ? parts[2] : 0))
      else { throw UpdateError("This release requires macOS \(minimum)") }
    }
    let marker = directory.appendingPathComponent("ready")
    try await replace(target: target, staged: staged, preserveBackup: &preserveBackup) {
      let configuration = NSWorkspace.OpenConfiguration()
      configuration.activates = false
      configuration.createsNewApplicationInstance = true
      configuration.arguments = ["--update-ready", marker.path, tag]
      let launched = try await NSWorkspace.shared.openApplication(at: target, configuration: configuration)
      do {
        let until = ProcessInfo.processInfo.systemUptime + 20
        while ProcessInfo.processInfo.systemUptime < until, !launched.isTerminated {
          if (try? String(contentsOf: marker, encoding: .utf8)) == tag { return }
          try await Task.sleep(nanoseconds: 75_000_000)
        }
        throw UpdateError("The new application did not finish starting")
      } catch {
        if !launched.isTerminated {
          _ = launched.terminate()
          for _ in 0..<20 where !launched.isTerminated {
            try? await Task.sleep(nanoseconds: 75_000_000)
          }
          if !launched.isTerminated {
            _ = launched.forceTerminate()
            for _ in 0..<20 where !launched.isTerminated {
              try? await Task.sleep(nanoseconds: 75_000_000)
            }
          }
        }
        throw error
      }
    } restore: {
      let configuration = NSWorkspace.OpenConfiguration()
      configuration.activates = false
      _ = try? await NSWorkspace.shared.openApplication(at: target, configuration: configuration)
    }
  }

  static func markReady() {
    let args = CommandLine.arguments
    guard args.count == 4, args[1] == "--update-ready",
      let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
      args[3] == "v\(version)"
    else { return }
    let marker = URL(fileURLWithPath: args[2])
    guard marker.lastPathComponent == "ready",
      marker.deletingLastPathComponent().lastPathComponent.hasPrefix(".mouse-keyboard-update-"),
      marker.deletingLastPathComponent().deletingLastPathComponent().resolvingSymlinksInPath().path
        == files.temporaryDirectory.resolvingSymlinksInPath().path
    else { return }
    try? Data(args[3].utf8).write(to: marker, options: .atomic)
  }

  // The staged bundle is on the same volume. After an exchange it holds the previous version.
  private static func swap(_ first: URL, _ second: URL) throws {
    let result = first.withUnsafeFileSystemRepresentation { left in
      second.withUnsafeFileSystemRepresentation { right in
        renameatx_np(AT_FDCWD, left, AT_FDCWD, right, UInt32(RENAME_SWAP))
      }
    }
    if result != 0 { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
  }

  static func replace(
    target: URL, staged: URL, preserveBackup: inout Bool,
    start: () async throws -> Void, restore: () async -> Void
  ) async throws {
    try swap(target, staged)
    preserveBackup = true
    do {
      try await start()
      preserveBackup = false
    } catch let startupError {
      do {
        try swap(target, staged)
        preserveBackup = false
      } catch {
        throw UpdateError("\(startupError.localizedDescription). Recovery backup: \(staged.path). \(error.localizedDescription)")
      }
      await restore()
      throw startupError
    }
  }

  static func selfTest() async throws {
    let directory = try privateDirectory(in: files.temporaryDirectory)
    defer { try? files.removeItem(at: directory) }
    let target = directory.appendingPathComponent("old.app")
    let staged = directory.appendingPathComponent("staged.app")
    try files.createDirectory(at: target, withIntermediateDirectories: false)
    try files.createDirectory(at: staged, withIntermediateDirectories: false)
    let filename = "version"
    try Data("old".utf8).write(to: target.appendingPathComponent(filename))
    try Data("new".utf8).write(to: staged.appendingPathComponent(filename))
    var preserve = false
    var resumed = false
    do {
      try await replace(target: target, staged: staged, preserveBackup: &preserve) {
        try checkContents(target, filename, "new")
        throw UpdateError("Injected startup failure")
      } restore: {
        resumed = true
      }
      throw UpdateError("The installer accepted a failed launch")
    } catch let error as UpdateError where error.errorDescription == "Injected startup failure" {}
    try checkContents(target, filename, "old")
    guard resumed, !preserve else { throw UpdateError("Old application was not restored") }
    do {
      try await replace(target: target, staged: directory.appendingPathComponent("missing"),
        preserveBackup: &preserve) {
        throw UpdateError("The installer tried to launch a missing update")
      } restore: {}
      throw UpdateError("The installer accepted a missing update")
    } catch is POSIXError {}
    try checkContents(target, filename, "old")
    try await replace(target: target, staged: staged, preserveBackup: &preserve) {
      try checkContents(target, filename, "new")
    } restore: {}
    try checkContents(target, filename, "new")
  }

  private static func checkContents(_ root: URL, _ filename: String, _ value: String) throws {
    guard try String(contentsOf: root.appendingPathComponent(filename), encoding: .utf8) == value else {
      throw UpdateError("Unexpected installed application contents")
    }
  }
}

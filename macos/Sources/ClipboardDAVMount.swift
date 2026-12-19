import Darwin
import Foundation

final class ClipboardDAVMount {
  private static let cleanupGroup = DispatchGroup()

  static func waitForCleanup() {
    _ = cleanupGroup.wait(timeout: .now() + 1)
  }

  let directory: URL
  let mountPoint: URL
  private let process = Process()
  private var timeout: DispatchWorkItem?
  private var stopped = false

  init() throws {
    directory = FileManager.default.temporaryDirectory
      .appendingPathComponent("mouse-keyboard-dav-" + UUID().uuidString, isDirectory: true)
    mountPoint = directory.appendingPathComponent("files", isDirectory: true)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
      attributes: [.posixPermissions: 0o700])
    do {
      try FileManager.default.createDirectory(at: mountPoint, withIntermediateDirectories: false)
    } catch {
      _ = rmdir(directory.path)
      throw error
    }
  }

  func start(port: UInt16, prefix: String, completion: @escaping (Result<Void, Error>) -> Void) {
    process.executableURL = URL(fileURLWithPath: "/sbin/mount_webdav")
    process.arguments = ["-S", "-v", "Mouse Keyboard", "-o", "rdonly,nobrowse,nosuid,nodev,noexec",
      "http://127.0.0.1:\(port)\(prefix)/", mountPoint.path]
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    process.terminationHandler = { [weak self] process in
      let success = process.terminationStatus == 0
      DispatchQueue.main.async { [weak self] in
        self?.timeout?.cancel()
        self?.timeout = nil
        completion(success && self?.stopped == false
          ? .success(()) : .failure(Failure("Cannot mount clipboard file volume")))
      }
    }
    do {
      try process.run()
      let timeout = DispatchWorkItem { [weak self] in self?.stop() }
      self.timeout = timeout
      DispatchQueue.main.asyncAfter(deadline: .now() + 8, execute: timeout)
    } catch {
      process.terminationHandler = nil
      completion(.failure(error))
    }
  }

  func stop() {
    guard !stopped else { return }
    stopped = true
    timeout?.cancel()
    timeout = nil
    if process.isRunning { process.terminate() }
    let process = self.process
    let mount = mountPoint.path
    let root = directory.path
    Self.cleanupGroup.enter()
    DispatchQueue.global(qos: .utility).async {
      defer { Self.cleanupGroup.leave() }
      if process.isRunning { process.waitUntilExit() }
      _ = unmount(mount, MNT_FORCE)
      _ = rmdir(mount)
      _ = rmdir(root)
    }
  }
}

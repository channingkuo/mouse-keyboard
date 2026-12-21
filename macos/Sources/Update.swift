import AppKit
import CryptoKit

private let releaseHost = "https://github.com/channingkuo/mouse-keyboard/releases"
private let latestReleasePage = URL(string: "\(releaseHost)/latest")!
private let releaseAPI = URL(string: "https://api.github.com/repos/channingkuo/mouse-keyboard/releases/latest")!
private let installerLimit = 256 * 1024 * 1024

struct UpdateError: LocalizedError {
  let errorDescription: String?
  init(_ message: String) { errorDescription = message }
}

private struct UpdateRateLimit: LocalizedError {
  let errorDescription: String? = "GitHub's update API is rate limited. Try again later."
}

private struct StableVersion: Comparable {
  let components: [UInt64]

  init(_ version: String) throws {
    let parts = version.split(separator: ".", omittingEmptySubsequences: false)
    let numbers = parts.compactMap { part -> UInt64? in
      guard let number = UInt64(part), String(number) == part else { return nil }
      return number
    }
    guard parts.count == 3, numbers.count == 3 else { throw UpdateError("Invalid stable version") }
    components = numbers
  }

  static func < (lhs: Self, rhs: Self) -> Bool {
    lhs.components.lexicographicallyPrecedes(rhs.components)
  }
}

struct UpdateAsset: Decodable {
  let platform, arch, name, sha256: String
  let size: Int

  func verify(_ installer: URL) throws {
    let values = try installer.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
    guard values.isRegularFile == true, values.fileSize == size else {
      throw UpdateError("Installer size does not match the signed manifest")
    }
    let source = try FileHandle(forReadingFrom: installer)
    defer { try? source.close() }
    var hash = SHA256()
    while let bytes = try source.read(upToCount: 64 * 1024), !bytes.isEmpty {
      hash.update(data: bytes)
    }
    guard Data(hash.finalize()) == decodeHex(sha256, size: 32) else {
      throw UpdateError("Installer SHA-256 verification failed")
    }
  }
}

private func decodeHex(_ hex: String, size: Int) -> Data? {
  let bytes = Array(hex.utf8)
  guard bytes.count == size * 2 else { return nil }
  let pairs = stride(from: 0, to: bytes.count, by: 2).compactMap {
    UInt8(String(decoding: bytes[$0..<$0 + 2], as: UTF8.self), radix: 16)
  }
  return pairs.count == size ? Data(pairs) : nil
}

enum UpdateManifest {
  private struct Manifest: Decodable {
    let format: Int
    let tag: String
    let assets: [UpdateAsset]
  }

  static func asset(_ raw: Data, signature: Data, publicKey: Data, tag: String, arch: String) throws
    -> UpdateAsset
  {
    let key = try Curve25519.Signing.PublicKey(rawRepresentation: publicKey)
    guard key.isValidSignature(signature, for: raw) else {
      throw UpdateError("Update manifest signature verification failed")
    }
    let manifest = try JSONDecoder().decode(Manifest.self, from: raw)
    let matches = manifest.assets.filter { $0.platform == "macos" && $0.arch == arch }
    guard manifest.format == 1, manifest.tag == tag, matches.count == 1,
      let asset = matches.first, asset.name == "mouse-keyboard-\(tag)-macos-\(arch).dmg",
      (1...installerLimit).contains(asset.size), decodeHex(asset.sha256, size: 32) != nil
    else { throw UpdateError("Missing or invalid macOS update asset") }
    return asset
  }

  static func publicKey() throws -> Data {
    guard let value = Bundle.main.object(forInfoDictionaryKey: "MouseKeyboardUpdateKey") as? String,
      let bytes = decodeHex(value, size: 32)
    else { throw UpdateError("Update verification key is unavailable in this build") }
    return bytes
  }

  static func architecture() -> String {
    #if arch(arm64)
      return "arm64"
    #else
      var supported: Int32 = 0
      var size = MemoryLayout<Int32>.size
      if sysctlbyname("sysctl.proc_translated", &supported, &size, nil, 0) == 0 && supported == 1 {
        return "arm64"
      }
      if sysctlbyname("hw.optional.arm64", &supported, &size, nil, 0) == 0 && supported == 1 {
        return "arm64"
      }
      return "x86_64"
    #endif
  }
}

struct UpdateRelease: Decodable {
  struct Asset: Decodable {
    let name: String
    let size: Int
    let browserDownloadUrl: String
  }

  let tagName: String
  let draft, prerelease: Bool
  let body: String?
  let assets: [Asset]
  var fromPublicPage = false

  private enum CodingKeys: String, CodingKey {
    case tagName, draft, prerelease, body, assets
  }

  static func publicPageRedirect(_ response: URLResponse) throws -> Self {
    guard let http = response as? HTTPURLResponse, [301, 302, 303, 307, 308].contains(http.statusCode),
      let location = http.value(forHTTPHeaderField: "Location"),
      let url = URL(string: location, relativeTo: latestReleasePage)?.absoluteURL
    else { throw UpdateError("GitHub did not redirect to a public release") }
    let tag = url.lastPathComponent
    guard url.absoluteString == "\(releaseHost)/tag/\(tag)", tag.first == "v" else {
      throw UpdateError("GitHub redirected to an unexpected release")
    }
    _ = try StableVersion(String(tag.dropFirst()))
    return Self(tagName: tag, draft: false, prerelease: false, body: nil, assets: [], fromPublicPage: true)
  }

  func newer(than installed: String) throws -> Bool {
    guard !draft, !prerelease, tagName.first == "v" else {
      throw UpdateError("No valid stable release")
    }
    return try StableVersion(String(tagName.dropFirst())) > StableVersion(installed)
  }

  func url(_ name: String, size: Int? = nil) throws -> URL {
    let address = "\(releaseHost)/download/\(tagName)/\(name)"
    guard let url = URL(string: address) else { throw UpdateError("Invalid release asset URL") }
    // In this path asset identity and size come from the independently signed manifest.
    if fromPublicPage { return url }
    let matches = assets.filter { $0.name == name }
    guard matches.count == 1, let match = matches.first, match.browserDownloadUrl == address,
      size == nil || match.size == size
    else { throw UpdateError("Missing or unexpected release asset: \(name)") }
    return url
  }
}

final class UpdateRequests: NSObject, URLSessionDownloadDelegate {
  private let expectedBytes: Int64
  private let followRedirects: Bool
  private let progress: (Int64, Int64) -> Void

  init(expectedBytes: Int = 0, followRedirects: Bool = true,
    progress: @escaping (Int64, Int64) -> Void = { _, _ in }
  ) {
    self.expectedBytes = Int64(expectedBytes)
    self.followRedirects = followRedirects
    self.progress = progress
  }

  func urlSession(
    _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
  ) {
    let hosts = ["api.github.com", "github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"]
    guard followRedirects, let url = request.url, url.scheme == "https", let host = url.host, hosts.contains(host),
      url.user == nil, url.password == nil, url.port == nil || url.port == 443,
      task.countOfBytesReceived == 0
    else { completionHandler(nil); return }
    completionHandler(request)
  }

  func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
      didWriteData bytesWritten: Int64, totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64
  ) {
    if totalBytesWritten > expectedBytes { downloadTask.cancel() }
    progress(totalBytesWritten, expectedBytes)
  }

  func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
      didFinishDownloadingTo location: URL) {}

  static let session: URLSession = {
    let configuration = URLSessionConfiguration.ephemeral
    configuration.timeoutIntervalForRequest = 15
    configuration.timeoutIntervalForResource = 300
    configuration.httpAdditionalHeaders = ["User-Agent": "Mouse Keyboard Update"]
    return URLSession(configuration: configuration)
  }()

  static func check(_ response: URLResponse) throws {
    guard let http = response as? HTTPURLResponse else { throw UpdateError("Invalid GitHub response") }
    if http.statusCode == 429 || (http.statusCode == 403 &&
      (http.value(forHTTPHeaderField: "X-RateLimit-Remaining") == "0" ||
        http.value(forHTTPHeaderField: "Retry-After") != nil))
    {
      throw UpdateRateLimit()
    }
    guard http.statusCode == 200 else { throw UpdateError("GitHub HTTP \(http.statusCode)") }
  }

  static func latestRelease(using session: URLSession = UpdateRequests.session) async throws -> UpdateRelease {
    do {
      let decoder = JSONDecoder()
      decoder.keyDecodingStrategy = .convertFromSnakeCase
      let bytes = try await metadata(releaseAPI, limit: 1024 * 1024, using: session)
      return try decoder.decode(UpdateRelease.self, from: bytes)
    } catch is UpdateRateLimit {
      try Task.checkCancellation()
      var request = URLRequest(url: latestReleasePage, cachePolicy: .reloadIgnoringLocalCacheData)
      request.httpMethod = "HEAD"
      let (_, response) = try await session.data(for: request, delegate: UpdateRequests(followRedirects: false))
      try Task.checkCancellation()
      return try UpdateRelease.publicPageRedirect(response)
    }
  }

  static func metadata(_ url: URL, limit: Int, using session: URLSession = UpdateRequests.session) async throws -> Data {
    var request = URLRequest(url: url)
    if url == releaseAPI { request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept") }
    let (stream, response) = try await session.bytes(for: request, delegate: UpdateRequests())
    try check(response)
    var content = Data()
    for try await byte in stream {
      guard content.count < limit else { throw UpdateError("Release metadata exceeds size limit") }
      content.append(byte)
    }
    return content
  }
}

@MainActor
final class UpdateWindow: NSObject, NSWindowDelegate {
  private let window = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 370, height: 123),
    styleMask: [.titled, .closable, .utilityWindow], backing: .buffered, defer: false)
  private let status = NSTextField(wrappingLabelWithString: "")
  private let progress = NSProgressIndicator()
  private var task: Task<Void, Never>?
  private var helperPipe: Pipe?
  private var english = false

  private func t(_ zh: String, _ en: String) -> String { english ? en : zh }

  override init() {
    super.init()
    window.title = "Mouse Keyboard"
    window.delegate = self
    window.isReleasedWhenClosed = false
    status.frame = NSRect(x: 18, y: 72, width: 334, height: 33)
    progress.frame = NSRect(x: 18, y: 54, width: 334, height: 12)
    progress.maxValue = 1
    let cancel = NSButton(title: "", target: self, action: #selector(cancelUpdate))
    cancel.frame = NSRect(x: 255, y: 12, width: 100, height: 30)
    cancel.identifier = NSUserInterfaceItemIdentifier("cancel-update")
    [status, progress, cancel].forEach { window.contentView?.addSubview($0) }
  }

  func check(english: Bool) {
    if task != nil {
      window.makeKeyAndOrderFront(nil)
      return
    }
    self.english = english
    let button = window.contentView?.subviews.last as? NSButton
    button?.title = t("取消", "Cancel")
    status.stringValue = t("正在检查更新…", "Checking for updates…")
    progress.isIndeterminate = true
    progress.startAnimation(nil)
    window.center()
    window.makeKeyAndOrderFront(nil)
    NSApp.activate(ignoringOtherApps: true)
    task = Task {
      defer { task = nil; window.orderOut(nil) }
      do { try await runCheck() }
      catch {
        if !Task.isCancelled {
          window.orderOut(nil)
          alert(t("更新失败。可从菜单重试。", "Update failed. Retry from the menu."), error.localizedDescription,
            releasePage: true)
        }
      }
    }
  }

  @objc private func cancelUpdate() {
    task?.cancel()
    window.orderOut(nil)
  }

  func windowShouldClose(_ sender: NSWindow) -> Bool {
    cancelUpdate()
    return false
  }

  private func runCheck() async throws {
    guard let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String else {
      throw UpdateError("Run updates from an installed copy of Mouse Keyboard")
    }
    let key = try UpdateManifest.publicKey()
    let release = try await UpdateRequests.latestRelease()
    guard try release.newer(than: installed) else {
      window.orderOut(nil)
      alert(t("已是最新版本", "You're up to date"), "")
      return
    }
    try Task.checkCancellation()
    status.stringValue = t("正在下载 ", "Downloading ") + release.tagName
    let manifest = try await UpdateRequests.metadata(release.url("update-manifest.json"), limit: 64 * 1024)
    let signature = try await UpdateRequests.metadata(release.url("update-manifest.json.sig", size: 64), limit: 64)
    let asset = try UpdateManifest.asset(manifest, signature: signature, publicKey: key,
      tag: release.tagName, arch: UpdateManifest.architecture())
    let url = try release.url(asset.name, size: asset.size)
    progress.stopAnimation(nil)
    progress.isIndeterminate = false
    progress.doubleValue = 0
    let delegate = UpdateRequests(expectedBytes: asset.size) { [weak self] count, total in
      DispatchQueue.main.async { [weak self] in self?.progress.doubleValue = Double(count) / Double(total) }
    }
    let (download, response) = try await UpdateRequests.session.download(from: url, delegate: delegate)
    defer { try? FileManager.default.removeItem(at: download) }
    try UpdateRequests.check(response)
    status.stringValue = t("正在校验安装包…", "Verifying installer…")
    try await Task.detached { try asset.verify(download) }.value
    try Task.checkCancellation()
    window.orderOut(nil)
    let confirmation = NSAlert()
    confirmation.messageText = t("已校验更新 ", "Verified update ") + release.tagName
    let notes = NSTextView(frame: NSRect(x: 0, y: 0, width: 420, height: 170))
    notes.string = String((release.body ?? "").prefix(12_000))
    notes.isEditable = false
    notes.font = .systemFont(ofSize: 12)
    if release.fromPublicPage, let url = URL(string: "\(releaseHost)/tag/\(release.tagName)") {
      notes.textStorage?.setAttributedString(NSAttributedString(
        string: t("在 GitHub 阅读版本说明", "Read the release notes on GitHub"), attributes: [.link: url]))
    }
    let scroll = NSScrollView(frame: notes.frame)
    scroll.documentView = notes
    scroll.hasVerticalScroller = true
    confirmation.accessoryView = scroll
    confirmation.informativeText = t("安装前会结束当前共享会话。", "Installing will end the current sharing session.")
    confirmation.addButton(withTitle: t("退出并安装", "Quit and Install"))
    confirmation.addButton(withTitle: t("稍后", "Later"))
    guard confirmation.runModal() == .alertFirstButtonReturn else { return }
    helperPipe = try MacUpdateInstall.handoff(download, asset: asset, tag: release.tagName,
      manifest: manifest, signature: signature)
    NSApp.terminate(nil)
  }

  private func alert(_ title: String, _ text: String, releasePage: Bool = false) {
    let alert = NSAlert()
    alert.messageText = title
    alert.informativeText = text
    alert.addButton(withTitle: t("好", "OK"))
    if releasePage { alert.addButton(withTitle: t("打开发布页", "Open Release Page")) }
    if alert.runModal() == .alertSecondButtonReturn {
      NSWorkspace.shared.open(latestReleasePage)
    }
  }
}

func checkUpdateManifest() throws {
  let current = try StableVersion("0.5.9")
  let newer = try StableVersion("0.5.10")
  let invalid = try? StableVersion("0.5.010")
  guard newer > current, invalid == nil else { throw UpdateError("Stable version comparison failed") }
  let key = try Curve25519.Signing.PrivateKey(rawRepresentation: Data(repeating: 7, count: 32))
  let tag = "v0.5.10"
  let raw = Data("""
    {"format":1,"tag":"v0.5.10","assets":[{"platform":"macos","arch":"arm64",
    "name":"mouse-keyboard-v0.5.10-macos-arm64.dmg","size":3,
    "sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]}
    """.utf8)
  let signature = try key.signature(for: raw)
  let asset = try UpdateManifest.asset(raw, signature: signature, publicKey: key.publicKey.rawRepresentation,
    tag: tag, arch: "arm64")
  let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  defer { try? FileManager.default.removeItem(at: file) }
  try Data("abc".utf8).write(to: file)
  try asset.verify(file)
  try Data("abd".utf8).write(to: file)
  guard (try? asset.verify(file)) == nil,
    (try? UpdateManifest.asset(raw, signature: Data(repeating: 0, count: 64),
      publicKey: key.publicKey.rawRepresentation, tag: tag, arch: "arm64")) == nil
  else { throw UpdateError("Accepted unverified update bytes") }
}

private final class RateLimitedReleaseFixture: URLProtocol {
  override class func canInit(with request: URLRequest) -> Bool {
    request.url == releaseAPI || request.url == latestReleasePage
  }

  override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

  override func startLoading() {
    guard let url = request.url else { return }
    let status: Int
    let headers: [String: String]
    if url == releaseAPI, request.value(forHTTPHeaderField: "Accept") == "application/vnd.github+json" {
      status = 403
      headers = ["X-RateLimit-Remaining": "0"]
    } else if url == latestReleasePage, request.httpMethod == "HEAD" {
      status = 302
      headers = ["Location": "\(releaseHost)/tag/v0.5.3"]
    } else {
      status = 500
      headers = [:]
    }
    let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers)!
    client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
    client?.urlProtocolDidFinishLoading(self)
  }

  override func stopLoading() {}
}

func checkLatestReleaseFallback() async throws {
  let configuration = URLSessionConfiguration.ephemeral
  configuration.protocolClasses = [RateLimitedReleaseFixture.self]
  let session = URLSession(configuration: configuration)
  defer { session.invalidateAndCancel() }
  let release = try await UpdateRequests.latestRelease(using: session)
  let isNewer = try release.newer(than: "0.5.2")
  let isSame = try !release.newer(than: "0.5.3")
  let download = try release.url("update-manifest.json")
  guard release.fromPublicPage, isNewer, isSame,
    download.absoluteString == "\(releaseHost)/download/v0.5.3/update-manifest.json"
  else { throw UpdateError("Unexpected release after API rate limiting") }

  for location in ["https://example.com/releases/tag/v0.5.3", "\(releaseHost)/tag/v0.5.3-rc.1"] {
    let response = HTTPURLResponse(url: latestReleasePage, statusCode: 302, httpVersion: nil,
      headerFields: ["Location": location])!
    guard (try? UpdateRelease.publicPageRedirect(response)) == nil else {
      throw UpdateError("Accepted an unexpected public release redirect")
    }
  }
  let denied = HTTPURLResponse(url: releaseAPI, statusCode: 403, httpVersion: nil, headerFields: nil)!
  do {
    try UpdateRequests.check(denied)
    throw UpdateError("Accepted a denied GitHub request")
  } catch let error as UpdateError where error.errorDescription == "GitHub HTTP 403" {}
}

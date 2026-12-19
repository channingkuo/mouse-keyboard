import AppKit
import Network

private struct ClipboardDAVRequest {
  static let terminator = Data([13, 10, 13, 10])
  let method: String
  let path: String
  let range: String?
  let depth: String?

  init?(_ bytes: Data) {
    guard let lines = String(data: bytes, encoding: .utf8)?.components(separatedBy: "\r\n"),
      let first = lines.first else { return nil }
    let fields = first.split(separator: " ")
    guard fields.count == 3, fields[2].hasPrefix("HTTP/1."),
      let path = fields[1].removingPercentEncoding, path.first == "/" else { return nil }
    var headers: [String: String] = [:]
    for line in lines.dropFirst() {
      guard let colon = line.firstIndex(of: ":") else { return nil }
      let field = line[..<colon].lowercased()
      guard headers[field] == nil else { return nil }
      headers[field] = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
    }
    method = String(fields[0])
    self.path = path
    range = headers["range"]
    depth = headers["depth"]
  }

  func span(length: UInt64) -> Range<UInt64>? {
    guard let range else { return 0..<length }
    guard length > 0, range.hasPrefix("bytes=") else { return nil }
    let pair = range.dropFirst(6).split(separator: "-", omittingEmptySubsequences: false)
    guard pair.count == 2 else { return nil }
    if pair[0].isEmpty {
      guard let suffix = UInt64(pair[1]), suffix > 0 else { return nil }
      return (length - min(suffix, length))..<length
    }
    guard let start = UInt64(pair[0]), start < length else { return nil }
    if pair[1].isEmpty { return start..<length }
    guard let end = UInt64(pair[1]), end >= start else { return nil }
    return start..<(min(end, length - 1) + 1)
  }
}

private final class ClipboardDAVClient {
  let connection: NWConnection
  var reading = false
  var done = false
  private var header = Data()

  init(_ connection: NWConnection) { self.connection = connection }

  func receive(_ callback: @escaping (ClipboardDAVRequest?) -> Void) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 8192) {
      [weak self] data, _, complete, error in
      guard let self else { return }
      guard error == nil, let data else { callback(nil); return }
      self.header.append(data)
      if let end = self.header.range(of: ClipboardDAVRequest.terminator) {
        callback(ClipboardDAVRequest(Data(self.header[..<end.lowerBound])))
      } else if complete || self.header.count >= 8192 {
        callback(nil)
      } else {
        self.receive(callback)
      }
    }
  }

  // The mount client may send a PROPFIND body. Consume it while watching for
  // EOF during a long response, including while QUIC is waiting on the peer.
  func watchClose(_ callback: @escaping () -> Void) {
    connection.receive(minimumIncompleteLength: 1, maximumLength: 8192) {
      [weak self] _, _, complete, error in
      guard let self else { return }
      if complete || error != nil { callback() }
      else { self.watchClose(callback) }
    }
  }

  @MainActor func send(_ data: Data, final: Bool = false) async throws {
    try await withCheckedThrowingContinuation { (resume: CheckedContinuation<Void, Error>) in
      guard !done else { resume.resume(throwing: CancellationError()); return }
      connection.send(content: data, contentContext: final ? .finalMessage : .defaultMessage,
        isComplete: true, completion: .contentProcessed { error in
          if let error { resume.resume(throwing: error) } else { resume.resume() }
        })
    }
  }
}

/// A revision-scoped, read-only mount. The unguessable URL path is never put on
/// the clipboard. Finder gets ordinary file URLs inside the private mount.
// The IO queue owns HTTP connections and the main queue owns revision state.
final class ClipboardWebDAV: @unchecked Sendable {
  private let pasteboard: NSPasteboard
  private let mount: ClipboardDAVMount
  private let prefix = "/" + UUID().uuidString
  private let entries: [ClipboardFileDescription]
  private let created: String
  private let modified: String
  private let open: () -> ClipboardFileChannel?
  private let issue: (String) -> Void
  private let activity: (Bool) -> Void
  private var listener: NWListener?
  private var listening: CheckedContinuation<Void, Error>?
  // Pasteboard writes synchronously stat file URLs. Metadata must be served
  // independently of the main queue, which owns the QUIC channel.
  private let io = DispatchQueue(label: "clipboard-webdav")
  private var clients: [ObjectIdentifier: ClipboardDAVClient] = [:] // io
  private var ioOpen = true // io
  private var bodyClients: [ObjectIdentifier: ClipboardDAVClient] = [:] // main
  private var batch: ClipboardDAVRanges?
  private var closing: Task<Void, Never>?
  private var finishSoon: DispatchWorkItem?
  private var stopped = false
  private(set) var version: Int?

  init(pasteboard: NSPasteboard, entries: [ClipboardFileDescription],
    open: @escaping () -> ClipboardFileChannel?,
    issue: @escaping (String) -> Void, activity: @escaping (Bool) -> Void) throws
  {
    self.pasteboard = pasteboard
    self.entries = entries
    let now = Date()
    created = ISO8601DateFormatter().string(from: now)
    let httpDate = DateFormatter()
    httpDate.locale = Locale(identifier: "en_US_POSIX")
    httpDate.timeZone = TimeZone(secondsFromGMT: 0)
    httpDate.dateFormat = "EEE, dd MMM yyyy HH:mm:ss 'GMT'"
    modified = httpDate.string(from: now)
    self.open = open
    self.issue = issue
    self.activity = activity
    mount = try ClipboardDAVMount()
  }

  @MainActor func publish(marker: NSPasteboard.PasteboardType, expected: Int) async throws -> Int {
    let parameters = NWParameters.tcp
    parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(IPv4Address("127.0.0.1")!), port: .any)
    let listener = try NWListener(using: parameters)
    self.listener = listener
    listener.newConnectionHandler = { [weak self] connection in
      if let self { self.accept(connection) } else { connection.cancel() }
    }
    try await withCheckedThrowingContinuation { (resume: CheckedContinuation<Void, Error>) in
      listening = resume
      listener.stateUpdateHandler = { [weak self, weak listener] state in
        let port = listener?.port?.rawValue
        DispatchQueue.main.async { [weak self] in
          guard let self, let pending = self.listening else { return }
          switch state {
          case .ready:
            self.listening = nil
            guard !self.stopped, let port else {
              pending.resume(throwing: CancellationError())
              return
            }
            self.mount.start(port: port, prefix: self.prefix) { pending.resume(with: $0) }
          case .failed(let error):
            self.listening = nil
            pending.resume(throwing: error)
          case .cancelled:
            self.listening = nil
            pending.resume(throwing: CancellationError())
          default: break
          }
        }
      }
      listener.start(queue: io)
    }

    guard !stopped, pasteboard.changeCount == expected else { throw CancellationError() }
    let items = entries.map { entry in
      let item = NSPasteboardItem()
      let url = mount.mountPoint.appendingPathComponent(entry.name, isDirectory: false)
      item.setString(url.absoluteString, forType: .fileURL)
      item.setString("file", forType: marker)
      return item
    }
    pasteboard.clearContents()
    version = pasteboard.changeCount
    guard pasteboard.writeObjects(items) else { throw Failure("Cannot publish clipboard file URLs") }
    version = pasteboard.changeCount
    return pasteboard.changeCount
  }

  private func accept(_ connection: NWConnection) {
    guard ioOpen, clients.count < 24 else { connection.cancel(); return }
    let client = ClipboardDAVClient(connection)
    let id = ObjectIdentifier(client)
    clients[id] = client
    let deadline = DispatchWorkItem { [weak self, weak client] in
      if let client { self?.closeConnection(client) }
    }
    io.asyncAfter(deadline: .now() + 5, execute: deadline)
    connection.stateUpdateHandler = { [weak self, weak client] state in
      guard let self, let client else { return }
      switch state {
      case .failed, .cancelled:
        self.closeConnection(client)
        DispatchQueue.main.async { self.removeReader(client, interrupted: true) }
      default: break
      }
    }
    connection.start(queue: io)
    client.receive { [weak self, weak client] request in
      deadline.cancel()
      guard let self, let client, self.clients[id] != nil else { return }
      guard let request else {
        self.closeConnection(client)
        return
      }
      self.respond(request, to: client)
    }
  }

  private func closeConnection(_ client: ClipboardDAVClient) {
    clients.removeValue(forKey: ObjectIdentifier(client))
    client.connection.stateUpdateHandler = nil
    client.connection.cancel()
  }

  private func removeReader(_ client: ClipboardDAVClient, interrupted: Bool) {
    guard !client.done else { return }
    client.done = true
    bodyClients.removeValue(forKey: ObjectIdentifier(client))
    io.async { self.closeConnection(client) }
    guard client.reading, bodyClients.isEmpty else { return }
    if interrupted {
      finishSoon?.cancel()
      finishSoon = nil
      batch?.abort()
      batch = nil
      activity(false)
    } else {
      // Adjacent Finder range requests can start on a fresh TCP connection.
      let work = DispatchWorkItem { [weak self] in
        guard let self, let batch = self.batch else { return }
        self.batch = nil
        self.finishSoon = nil
        self.activity(false)
        self.closing = Task { @MainActor in await batch.finish() }
      }
      finishSoon = work
      DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(150), execute: work)
    }
  }

  private func respond(_ request: ClipboardDAVRequest, to client: ClipboardDAVClient) {
    let root = request.path == prefix || request.path == prefix + "/"
    let name = request.path.hasPrefix(prefix + "/") ? String(request.path.dropFirst(prefix.count + 1)) : ""
    let file = entries.firstIndex(where: { $0.name == name })
    guard root || file != nil else {
      reply(client, "404 Not Found")
      return
    }
    switch request.method {
    case "OPTIONS":
      reply(client, "200 OK", fields: "DAV: 1\r\nAllow: OPTIONS, PROPFIND, HEAD, GET\r\n")
    case "PROPFIND":
      let indices = root ? (request.depth == "0" ? [] : Array(entries.indices)) : file.map { [$0] } ?? []
      reply(client, "207 Multi-Status", fields: "Content-Type: application/xml\r\n",
        body: properties(root: root, files: indices))
    case "HEAD", "GET":
      guard let file else { reply(client, "405 Method Not Allowed"); return }
      respondFile(request, file: file, client: client)
    default:
      reply(client, "405 Method Not Allowed")
    }
  }

  private func reply(_ client: ClipboardDAVClient, _ status: String,
    fields: String = "", body: Data = Data())
  {
    var response = header(status, fields: fields, length: UInt64(body.count))
    response.append(body)
    reply(client, bytes: response)
  }

  private func reply(_ client: ClipboardDAVClient, bytes: Data) {
    client.connection.send(content: bytes, contentContext: .finalMessage, isComplete: true,
      completion: .contentProcessed { [weak self, weak client] _ in
        if let client { self?.closeConnection(client) }
      })
  }

  private func header(_ status: String, fields: String, length: UInt64) -> Data {
    Data("HTTP/1.1 \(status)\r\n\(fields)Content-Length: \(length)\r\nConnection: close\r\n\r\n".utf8)
  }

  private func respondFile(_ request: ClipboardDAVRequest, file: Int, client: ClipboardDAVClient) {
    let length = entries[file].length
    guard let span = request.span(length: length) else {
      reply(client, "416 Range Not Satisfiable", fields: "Content-Range: bytes */\(length)\r\n")
      return
    }
    let partial = request.range != nil
    var fields = "Content-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\n"
    fields += "ETag: \"1\"\r\nLast-Modified: \(modified)\r\n"
    if partial { fields += "Content-Range: bytes \(span.lowerBound)-\(span.upperBound - 1)/\(length)\r\n" }
    let response = header(partial ? "206 Partial Content" : "200 OK", fields: fields,
      length: span.upperBound - span.lowerBound)
    if request.method == "HEAD" || span.isEmpty {
      reply(client, bytes: response)
      return
    }
    client.watchClose { [weak self, weak client] in
      guard let self, let client else { return }
      DispatchQueue.main.async { self.removeReader(client, interrupted: true) }
    }
    Task { @MainActor in
      guard !client.done else { return }
      do {
        try await self.stream(file: file, span: span, header: response, to: client)
        self.removeReader(client, interrupted: false)
      } catch {
        // EOF/close is a normal result of Finder's Stop button.
        if !client.done, client.reading, !(error is NWError), !(error is CancellationError) {
          self.issue(error.localizedDescription)
        }
        self.removeReader(client, interrupted: true)
      }
    }
  }

  @MainActor private func stream(
    file: Int, span: Range<UInt64>, header: Data, to client: ClipboardDAVClient
  ) async throws {
    guard !stopped, version == pasteboard.changeCount else { throw CancellationError() }
    client.reading = true
    bodyClients[ObjectIdentifier(client)] = client
    finishSoon?.cancel()
    finishSoon = nil
    await closing?.value
    guard !stopped, !client.done, version == pasteboard.changeCount else { throw CancellationError() }
    if batch == nil {
      guard let channel = open() else { throw Failure("Clipboard file session unavailable") }
      do {
        let ranges = try ClipboardDAVRanges(channel: channel, entries: entries, directory: mount.directory)
        batch = ranges
        ranges.start()
      } catch {
        channel.close()
        throw error
      }
    }
    guard let batch else { throw CancellationError() }
    activity(true)
    try await client.send(header)
    var offset = span.lowerBound
    while offset < span.upperBound {
      guard !client.done, version == pasteboard.changeCount else { throw CancellationError() }
      let data = try await batch.read(file: file, offset: offset, end: span.upperBound)
      offset += UInt64(data.count)
      try await client.send(data, final: offset == span.upperBound)
    }
  }

  private func properties(root: Bool, files: [Int]) -> Data {
    func response(_ path: String, resource: String, length: UInt64) -> String {
      "<D:response><D:href>\(path)</D:href><D:propstat><D:prop>" +
      "<D:resourcetype>\(resource)</D:resourcetype><D:getcontentlength>\(length)</D:getcontentlength>" +
      "<D:getlastmodified>\(modified)</D:getlastmodified>" +
      "<D:creationdate>\(created)</D:creationdate><D:getetag>&quot;1&quot;</D:getetag>" +
      "</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    }

    var xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><D:multistatus xmlns:D=\"DAV:\">"
    if root { xml += response(prefix + "/", resource: "<D:collection/>", length: 0) }
    let segment = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
    for index in files {
      let entry = entries[index]
      let name = entry.name.addingPercentEncoding(withAllowedCharacters: segment)!
      xml += response(prefix + "/" + name, resource: "", length: entry.length)
    }
    return Data((xml + "</D:multistatus>").utf8)
  }

  func tick(_ now: Double) {
    batch?.tick(now)
  }

  func stop() {
    guard !stopped else { return }
    stopped = true
    listening?.resume(throwing: CancellationError())
    listening = nil
    listener?.cancel()
    listener = nil
    finishSoon?.cancel()
    finishSoon = nil
    for client in Array(bodyClients.values) { removeReader(client, interrupted: true) }
    io.async {
      self.ioOpen = false
      for client in Array(self.clients.values) { self.closeConnection(client) }
    }
    batch?.abort()
    batch = nil
    if version == pasteboard.changeCount { pasteboard.clearContents() }
    version = nil
    mount.stop()
  }
}

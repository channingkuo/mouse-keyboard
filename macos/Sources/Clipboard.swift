import AppKit
import ImageIO
import Network
import UniformTypeIdentifiers

private let textLimit = 256 * 1024
private let imageLimit = 32 * 1024 * 1024
private let remoteType = NSPasteboard.PasteboardType(
  "io.github.channingkuo.mouse-keyboard.clipboard")
private let pngSignature = Data([137, 80, 78, 71, 13, 10, 26, 10])

struct ClipboardPayload {
  var text = Data()
  var png = Data()

  var isEmpty: Bool { text.isEmpty && png.isEmpty }

  // Bound pixels before decoding, regardless of their encoded representation.
  private static func image(_ data: Data, pngOnly: Bool) -> CGImage? {
    guard !data.isEmpty, data.count <= imageLimit, !pngOnly || data.starts(with: pngSignature),
      let source = CGImageSourceCreateWithData(data as CFData, nil),
      let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
      let width = properties[kCGImagePropertyPixelWidth] as? Int,
      let height = properties[kCGImagePropertyPixelHeight] as? Int,
      (1...8192).contains(width), (1...8192).contains(height),
      (properties[kCGImagePropertyDepth] as? Int ?? 8) <= 8,
      width * height <= imageLimit / 4, CGImageSourceGetStatus(source) == .statusComplete
    else { return nil }
    let options = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
    return CGImageSourceCreateImageAtIndex(source, 0, options)
  }

  static func png(_ bytes: Data) -> Data? {
    guard let image = image(bytes, pngOnly: false) else { return nil }
    if bytes.starts(with: pngSignature) { return bytes }
    let output = NSMutableData()
    guard
      let encoder = CGImageDestinationCreateWithData(
        output, UTType.png.identifier as CFString, 1, nil)
    else { return nil }
    CGImageDestinationAddImage(encoder, image, nil)
    guard CGImageDestinationFinalize(encoder), output.length <= imageLimit else { return nil }
    return output as Data
  }

  var valid: Bool {
    !isEmpty && text.count <= textLimit && png.count <= imageLimit
      && (text.isEmpty || String(data: text, encoding: .utf8) != nil)
      && (png.isEmpty || Self.image(png, pngOnly: true) != nil)
  }
}

private struct ClipboardHeader {
  let generation, version: UInt64
  let textBytes, pngBytes: Int
  static let size = 24
  var length: Int { textBytes + pngBytes }

  init(_ generation: UInt64, _ version: UInt64, _ payload: ClipboardPayload) {
    self.generation = generation
    self.version = version
    textBytes = payload.text.count
    pngBytes = payload.png.count
  }

  init?(_ bytes: Data) {
    guard bytes.count == Self.size else { return nil }
    func number(_ from: Int, _ length: Int) -> UInt64 {
      bytes.dropFirst(from).prefix(length).reduce(UInt64(0)) { $0 << 8 | UInt64($1) }
    }
    generation = number(0, 8)
    version = number(8, 8)
    textBytes = Int(number(16, 4))
    pngBytes = Int(number(20, 4))
    guard generation > 0, version > 0, textBytes <= textLimit, pngBytes <= imageLimit, length > 0
    else { return nil }
  }

  var wire: Data {
    var result = Data([0x44])
    for (original, size) in [
      (generation, 8), (version, 8), (UInt64(textBytes), 4), (UInt64(pngBytes), 4),
    ] {
      for index in (0..<size).reversed() {
        result.append(UInt8(truncatingIfNeeded: original >> (index * 8)))
      }
    }
    return result
  }
}

private final class ClipboardTransfer {
  let connection: NWConnection
  var header: ClipboardHeader?
  var offset = 0
  var received = ClipboardPayload()
  var started = ProcessInfo.processInfo.systemUptime
  var open = true

  init(_ connection: NWConnection) { self.connection = connection }
}

enum ClipboardStatus {
  case off, unavailable, waiting, unsupported, active
}

// Called on the main dispatch queue by the Model and Session.
final class ClipboardSync {
  // Classify file references before reading any text or bitmap flavor.
  private static let filePasteboardTypes: Set<NSPasteboard.PasteboardType> = [
    .fileURL,
    NSPasteboard.PasteboardType("NSFilenamesPboardType"),
    NSPasteboard.PasteboardType("com.apple.pasteboard.promised-file-url"),
    NSPasteboard.PasteboardType("NSFilesPromisePboardType"),
  ]

  static func isFileCopy(_ types: [NSPasteboard.PasteboardType]?) -> Bool {
    guard let types else { return false }
    return types.contains(where: filePasteboardTypes.contains)
  }

  private let session: Session
  private let tunnel: InputTunnel
  private let pasteboard: NSPasteboard
  private let files: ClipboardFiles
  private let fileInspector = DispatchQueue(label: "clipboard.file-metadata")
  private let encoder = OperationQueue()
  private let decoder = OperationQueue()
  private var poll: DispatchSourceTimer?
  private var localOn: Bool
  private var remoteOn = false
  private var established = false
  private var generation = UInt64(0)
  private var newestGeneration = UInt64(0)
  private var armed = false
  private var version = UInt64(0)
  private var remoteSequence = UInt64(0)
  private var sequence = UInt64(0)
  private var baseline = 0
  private var pending: (sequence: UInt64, text: Data, image: Data?)?
  private var pendingFiles: (UInt64, [ClipboardLocalFile])?
  private var pendingRemoteFile: ClipboardAssignment?
  private var inspectingFileVersion: Int?
  var fileStatusChanged: ((ClipboardFilesStatus) -> Void)?
  private var announced: [ObjectIdentifier: ClipboardTransfer] = [:]
  private var waitingBody: ClipboardTransfer?
  private var receiving: ClipboardTransfer?
  private var startedRevision: UInt64 = 0
  private var sending: ClipboardTransfer?
  private var latest: ClipboardAssignment?
  private var readyPayload: (ClipboardHeader, ClipboardPayload)?
  private var cancelled = false
  private var preserveLocalThrough: UInt64 = 0
  private var lastChange = ProcessInfo.processInfo.systemUptime
  var statusChanged: ((ClipboardStatus) -> Void)?
  var issue: ((String) -> Void)?
  var progressChanged: ((Double?, (() -> Void)?) -> Void)?
  var fileProgressChanged: ((Double?, (() -> Void)?) -> Void)?

  init(
    session: Session, tunnel: InputTunnel, enabled: Bool, filesEnabled: Bool = false,
    pasteboard: NSPasteboard = .general
  ) {
    self.session = session
    self.tunnel = tunnel
    self.pasteboard = pasteboard
    files = ClipboardFiles(session, tunnel, pasteboard, enabled: filesEnabled)
    localOn = enabled
    for worker in [encoder, decoder] {
      worker.maxConcurrentOperationCount = 1
      worker.qualityOfService = .userInitiated
    }

    files.issue = { [weak self] in self?.issue?($0) }
    files.status = { [weak self] in self?.fileStatusChanged?($0) }
    files.progress = { [weak self] in self?.fileProgressChanged?($0, $1) }
    session.clipboardReady = { [weak self] in self?.connected() }
    session.clipboardControl = { [weak self] in self?.control($0) }
    tunnel.dataStream = { [weak self, weak tunnel] stream in
      if let self { self.receive(stream) } else { tunnel?.retire(stream, credit: true) }
    }
  }

  private func connected() {
    established = true
    session.sendClipboard(.State(localOn))
    files.connected()
    publish()
  }

  func setEnabled(_ value: Bool) {
    guard value != localOn else { return }
    localOn = value
    if !value { reset() }
    if established { session.sendClipboard(.State(value)) }
    reconcile()
  }

  func setFilesEnabled(_ value: Bool) {
    let owned = files.ownsVersion(pasteboard.changeCount)
    files.setEnabled(value)
    if !value { clearUnassignedFiles() }
    if owned { baseline = pasteboard.changeCount }
  }

  func stop() {
    established = false
    remoteOn = false
    reset()
    session.clipboardReady = nil
    session.clipboardControl = nil
    tunnel.dataStream = nil
    tunnel.fileStream = nil
    publish()
  }

  private func reset() {
    files.clipboardReset()
    clearUnassignedFiles()
    generation = 0
    version = 0
    startedRevision = 0
    preserveLocalThrough = 0
    remoteSequence = 0
    sequence = 0
    pending = nil
    latest = nil
    armed = false
    retireJobs()
    poll?.cancel()
    poll = nil
  }

  private func clearUnassignedFiles() {
    pendingFiles = nil
    pendingRemoteFile = nil
    inspectingFileVersion = nil
  }

  private func retireJobs() {
    encoder.cancelAllOperations()
    decoder.cancelAllOperations()
    for candidate in Array(announced.values) { retire(candidate, incoming: true) }
    if let waitingBody { retire(waitingBody, incoming: true) }
    if let receiving { retire(receiving, incoming: true) }
    if let sending { retire(sending, incoming: false) }
    readyPayload = nil
    cancelled = false
  }

  private func publish() {
    statusChanged?(localOn ? (armed ? .active : .waiting) : .off)
  }

  private func reconcile() {
    guard established, localOn, remoteOn else {
      if generation != 0 { reset() }
      publish()
      return
    }
    if session.controller && generation == 0 {
      newestGeneration += 1
      prepare(newestGeneration)
      session.sendClipboard(.Begin(generation))
    }
    publish()
  }

  private func prepare(_ value: UInt64) {
    reset()
    generation = value
    baseline = pasteboard.changeCount
    let timer = DispatchSource.makeTimerSource(queue: .main)
    timer.schedule(deadline: .now() + .milliseconds(50), repeating: .milliseconds(50))
    timer.setEventHandler { [weak self] in self?.tick() }
    poll = timer
    timer.resume()
  }

  private func arm() {
    guard !armed else { return }
    armed = true
    files.clipboardReady(generation)
    publish()
  }

  private func control(_ event: ClipboardControl) {
    guard established else { return }
    switch event {
    case .State(let value):
      remoteOn = value
      reconcile()
    case .Begin(let value):
      guard !session.controller, localOn, remoteOn, value > newestGeneration else { return }
      newestGeneration = value
      prepare(value)
      session.sendClipboard(.Ready(value))
    case .Ready(let value):
      guard generation != 0, generation == value, !armed else { return }
      if session.controller { session.sendClipboard(.Ready(value)) }
      arm()
    case .FileState, .FileBegin, .FileReady:
      let owned = files.ownsVersion(pasteboard.changeCount)
      files.control(event)
      if !files.ready { clearUnassignedFiles() }
      if owned && !files.ownsVersion(pasteboard.changeCount) { baseline = pasteboard.changeCount }
    case .Offer(let offer):
      guard session.controller, armed, offer.generation == generation,
        offer.sequence > remoteSequence, validFileKind(offer.kind, offer.fileCount)
      else { return }
      remoteSequence = offer.sequence
      assign(offer.sequence, controller: false, fileCount: offer.fileCount)
    case .Assign(let assignment):
      guard !session.controller, armed, validFileKind(assignment.kind, assignment.fileCount) else { return }
      assigned(assignment)
    case .Cancel(let cancellation):
      guard cancellation.generation == generation, cancellation.version == latest?.version
      else { return }
      invalidateRevision(cancellation.version)
    }
  }

  private func validFileKind(_ kind: ClipboardKind?, _ count: Int?) -> Bool {
    guard kind == .file else { return count == nil }
    return files.ready && count.map { (1...ClipboardFileWire.maxCount).contains($0) } == true
  }

  private func assign(_ originSequence: UInt64, controller: Bool, fileCount: Int? = nil) {
    let assignment = ClipboardAssignment(
      generation: generation, sequence: originSequence, version: version + 1,
      controller: controller, kind: fileCount == nil ? nil : .file, fileCount: fileCount)
    session.sendClipboard(.Assign(assignment))
    assigned(assignment)
  }

  private func assigned(_ assignment: ClipboardAssignment) {
    guard assignment.generation == generation, assignment.version > version else { return }
    let owned = files.ownsVersion(pasteboard.changeCount)
    files.revoke(preservePending: assignment.kind == .file && assignment.controller == session.controller)
    if owned { baseline = pasteboard.changeCount }
    pendingRemoteFile = nil
    version = assignment.version
    latest = assignment
    cancelled = false
    encoder.cancelAllOperations()
    if let sending { retire(sending, incoming: false) }
    if let receiving, let header = receiving.header, header.version < version {
      retire(receiving, incoming: true)
    }
    if let readyPayload, readyPayload.0.version < version { self.readyPayload = nil }
    if let waitingBody, let header = waitingBody.header {
      if header.version < version
        || (header.version == version && (assignment.controller == session.controller || assignment.kind == .file))
      {
        retire(waitingBody, incoming: true)
      } else if header.version == version {
        self.waitingBody = nil
        readBody(waitingBody, header: header)
      }
    }

    if let count = assignment.fileCount {
      if assignment.controller == session.controller {
        guard let (number, selected) = pendingFiles, number == assignment.sequence, selected.count == count
        else { cancel(assignment.version); return }
        pendingFiles = nil
        files.assignedSource(assignment.version, selected, systemVersion: baseline)
      } else {
        pendingRemoteFile = assignment
        applyFileReady()
      }
      return
    }
    if assignment.controller == session.controller {
      guard let snapshot = pending, snapshot.sequence == assignment.sequence else { return }
      pending = nil
      encoder.addOperation { [weak self] in
        let body = ClipboardPayload(
          text: snapshot.text, png: snapshot.image.flatMap(ClipboardPayload.png) ?? Data())
        DispatchQueue.main.async { [weak self] in
          guard let self, self.latest == assignment, !self.cancelled else { return }
          if body.isEmpty {
            self.cancel(assignment.version)
            self.issue?("Clipboard image is unsupported or too large")
          } else {
            self.transmit(body, for: assignment)
          }
        }
      }
    } else {
      applyReady()
    }
  }

  private func tick() {
    observe()
    let now = ProcessInfo.processInfo.systemUptime
    files.tick(now)
    applyFileReady()
    for candidate in Array(announced.values) where now - candidate.started > 5 {
      retire(candidate, incoming: true)
    }
    if let waitingBody, now - waitingBody.started > 5 { retire(waitingBody, incoming: true) }
    if let receiving, let header = receiving.header {
      if now - lastChange > 5 || now - receiving.started > 60 {
        cancel(header.version)
        issue?("Clipboard transfer timed out")
      } else if header.pngBytes > 0 && now - receiving.started >= 0.3 {
        let fraction = Double(receiving.offset) / Double(header.length)
        progressChanged?(fraction, { [weak self] in self?.cancel(header.version) })
      }
    }
    applyReady()
  }

  private func observe() {
    // A write by this adapter updates the baseline synchronously.
    guard armed, pasteboard.changeCount != baseline else { return }
    let observed = pasteboard.changeCount
    if files.ownsVersion(observed) { baseline = observed; return }
    if latest?.kind == .file { cancel(version) }
    pendingFiles = nil
    inspectingFileVersion = nil
    let types = pasteboard.types
    let fileCopy = Self.isFileCopy(types)
    if fileCopy, types?.contains(remoteType) != true, files.mayOffer(observed) {
      pending = nil
      baseline = observed
      preserveLocalThrough = version
      inspectFiles(observed, types: types ?? [])
      return
    }
    let text =
      fileCopy ? Data() : pasteboard.string(forType: .string).map { Data($0.utf8) } ?? Data()
    let jpeg = NSPasteboard.PasteboardType(UTType.jpeg.identifier)
    let image =
      fileCopy
      ? nil
      : pasteboard.data(forType: .png) ?? pasteboard.data(forType: .tiff)
        ?? pasteboard.data(forType: jpeg)
    guard pasteboard.changeCount == observed else { return }
    baseline = observed
    let allowedText = text.count <= textLimit ? text : Data()
    let allowedImage = image.flatMap { $0.count <= imageLimit ? $0 : nil }
    guard !allowedText.isEmpty || allowedImage != nil else {
      // A newer local copy without a supported format must not be overwritten by an older job.
      pending = nil
      preserveLocalThrough = version
      readyPayload = nil
      if let receiving, receiving.header?.version == version {
        retire(receiving, incoming: true)
      }
      if text.count > textLimit || (image?.count ?? 0) > imageLimit {
        issue?("Clipboard content is too large")
      }
      return
    }
    sequence += 1
    pending = (sequence, allowedText, allowedImage)
    if session.controller {
      assign(sequence, controller: true)
    } else {
      session.sendClipboard(.Offer(.init(generation: generation, sequence: sequence)))
    }
  }

  private func inspectFiles(_ observed: Int, types: [NSPasteboard.PasteboardType]) {
    guard !types.contains(where: { $0.rawValue.localizedCaseInsensitiveContains("promise") }),
      let items = pasteboard.pasteboardItems, (1...ClipboardFileWire.maxCount).contains(items.count)
    else { return }
    let urls = items.compactMap { $0.string(forType: .fileURL).flatMap(URL.init(string:)) }
    guard urls.count == items.count, pasteboard.changeCount == observed else { return }
    inspectingFileVersion = observed
    let clipboardGeneration = generation
    let fileGeneration = files.currentGeneration
    fileInspector.async { [weak self] in
      let selected = Result { () throws -> [ClipboardLocalFile] in
        let files = try urls.map(ClipboardLocalFile.init)
        _ = try ClipboardFileWire.manifest(files.map(\.description))
        return files
      }
      DispatchQueue.main.async { [weak self] in
        guard let self, self.inspectingFileVersion == observed else { return }
        self.inspectingFileVersion = nil
        guard self.armed, self.files.mayOffer(observed), self.generation == clipboardGeneration,
          self.files.currentGeneration == fileGeneration, self.pasteboard.changeCount == observed
        else { return }
        switch selected {
        case .failure(let error): self.files.failed(error.localizedDescription)
        case .success(let selected):
          self.sequence += 1
          self.pendingFiles = (self.sequence, selected)
          if self.session.controller {
            self.assign(self.sequence, controller: true, fileCount: selected.count)
          } else {
            self.session.sendClipboard(.Offer(.init(
              generation: self.generation, sequence: self.sequence, kind: .file,
              fileCount: selected.count)))
          }
        }
      }
    }
  }

  private func applyFileReady() {
    guard armed, !cancelled, pending == nil, pendingFiles == nil, inspectingFileVersion == nil,
      let entry = pendingRemoteFile,
      let count = entry.fileCount, entry == latest, entry.version > preserveLocalThrough,
      pasteboard.changeCount == baseline else { return }
    pendingRemoteFile = nil
    do {
      baseline = try files.publish(entry.version, count: count, marker: remoteType, baseline: baseline)
    } catch {
      files.failed(error.localizedDescription)
      cancel(entry.version)
    }
  }

  private func applyReady() {
    guard armed, !cancelled, pending == nil, pendingFiles == nil, inspectingFileVersion == nil,
      let latest, latest.kind == nil, latest.controller != session.controller,
      let (header, body) = readyPayload, header.version == latest.version,
      header.version > preserveLocalThrough, header.generation == generation,
      pasteboard.changeCount == baseline
    else { return }
    readyPayload = nil
    let item = NSPasteboardItem()
    if !body.text.isEmpty, let string = String(data: body.text, encoding: .utf8) {
      item.setString(string, forType: .string)
    }
    if !body.png.isEmpty { item.setData(body.png, forType: .png) }
    item.setString("\(header.generation)/\(header.version)", forType: remoteType)
    pasteboard.clearContents()
    if !pasteboard.writeObjects([item]) { issue?("Clipboard write failed") }
    baseline = pasteboard.changeCount
  }

  private func cancel(_ revision: UInt64) {
    guard generation != 0 else { return }
    session.sendClipboard(.Cancel(.init(generation: generation, version: revision)))
    invalidateRevision(revision)
  }

  private func invalidateRevision(_ revision: UInt64) {
    if let waitingBody, waitingBody.header?.version == revision {
      retire(waitingBody, incoming: true)
    }
    guard revision == latest?.version else { return }
    cancelled = true
    if latest?.kind == .file {
      let owned = files.ownsVersion(pasteboard.changeCount)
      files.revoke()
      if owned { baseline = pasteboard.changeCount }
      pendingRemoteFile = nil
    }
    encoder.cancelAllOperations()
    decoder.cancelAllOperations()
    if let receiving, receiving.header?.version == revision { retire(receiving, incoming: true) }
    if let sending, sending.header?.version == revision { retire(sending, incoming: false) }
    readyPayload = nil
  }

  private func retire(_ transfer: ClipboardTransfer, incoming: Bool, cancel: Bool = true) {
    guard transfer.open else { return }
    transfer.open = false
    transfer.connection.stateUpdateHandler = nil
    tunnel.retire(transfer.connection, credit: incoming, cancel: cancel)
    announced.removeValue(forKey: ObjectIdentifier(transfer))
    if waitingBody === transfer { waitingBody = nil }
    if incoming, receiving === transfer {
      receiving = nil
      progressChanged?(nil, nil)
    }
    if !incoming, sending === transfer { sending = nil }
  }

  private func receive(_ stream: NWConnection) {
    guard generation != 0, localOn, remoteOn, announced.count < 4 else {
      tunnel.retire(stream, credit: true)
      return
    }
    let transfer = ClipboardTransfer(stream)
    let id = ObjectIdentifier(transfer)
    announced[id] = transfer
    stream.receive(
      minimumIncompleteLength: ClipboardHeader.size, maximumLength: ClipboardHeader.size
    ) {
      [weak self, weak transfer] data, _, finished, error in
      guard let self, let transfer, transfer.open else { return }
      self.announced.removeValue(forKey: id)
      guard error == nil, !finished, let data, let header = ClipboardHeader(data),
        header.generation == self.generation, header.version >= self.version,
        header.version > self.startedRevision
      else {
        self.retire(transfer, incoming: true)
        return
      }
      transfer.header = header
      if self.armed, header.version == self.version,
        let latest = self.latest, latest.kind == nil, latest.controller != self.session.controller, !self.cancelled
      {
        self.readBody(transfer, header: header)
      } else if header.version > self.version,
        (self.waitingBody?.header?.version ?? 0) < header.version
      {
        if let waiting = self.waitingBody { self.retire(waiting, incoming: true) }
        self.waitingBody = transfer
      } else {
        self.retire(transfer, incoming: true)
      }
    }
  }

  private func readBody(_ transfer: ClipboardTransfer, header: ClipboardHeader) {
    if let receiving { retire(receiving, incoming: true) }
    startedRevision = header.version
    lastChange = ProcessInfo.processInfo.systemUptime
    receiving = transfer
    decoder.cancelAllOperations()
    read(transfer, header: header)
  }

  private func read(_ transfer: ClipboardTransfer, header: ClipboardHeader) {
    transfer.connection.receive(minimumIncompleteLength: 1, maximumLength: 16_384) {
      [weak self, weak transfer] data, _, finished, error in
      guard let self, let transfer, transfer.open else { return }
      if let data {
        guard transfer.offset + data.count <= header.length else {
          self.cancel(header.version)
          self.issue?("Clipboard data is invalid or too large")
          return
        }
        let textCount = min(data.count, max(0, header.textBytes - transfer.offset))
        transfer.received.text.append(contentsOf: data.prefix(textCount))
        transfer.received.png.append(contentsOf: data.dropFirst(textCount))
        transfer.offset += data.count
        self.lastChange = ProcessInfo.processInfo.systemUptime
      }
      if error != nil {
        self.retire(transfer, incoming: true)
      } else if finished {
        guard transfer.offset == header.length else {
          self.cancel(header.version)
          self.issue?("Clipboard transfer is incomplete")
          return
        }
        let body = transfer.received
        // Gracefully end the unused send half before retiring this data stream.
        transfer.connection.send(
          content: nil, contentContext: .finalMessage, isComplete: true,
          completion: .contentProcessed { [weak self, weak transfer] _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(20)) {
              if let self, let transfer { self.retire(transfer, incoming: true, cancel: false) }
            }
          })
        self.decoder.addOperation { [weak self] in
          let valid = body.valid
          DispatchQueue.main.async { [weak self] in
            guard let self, self.armed, !self.cancelled, header.generation == self.generation,
              header.version == self.version, header.version == self.startedRevision,
              header.version > self.preserveLocalThrough
            else { return }
            if valid {
              self.readyPayload = (header, body)
              self.observe()
              self.applyReady()
            } else {
              self.cancel(header.version)
              self.issue?("Clipboard data is invalid or too large")
            }
          }
        }
      } else {
        self.read(transfer, header: header)
      }
    }
  }

  private func transmit(_ payload: ClipboardPayload, for assignment: ClipboardAssignment) {
    guard let connection = tunnel.openData() else {
      cancel(assignment.version)
      return
    }
    let transfer = ClipboardTransfer(connection)
    transfer.header = ClipboardHeader(assignment.generation, assignment.version, payload)
    sending = transfer
    connection.stateUpdateHandler = { [weak self, weak transfer] state in
      guard let self, let transfer, transfer.open else { return }
      switch state {
      case .ready:
        connection.stateUpdateHandler = nil
        guard let header = transfer.header else { return }
        connection.send(
          content: header.wire,
          completion: .contentProcessed {
            [weak self, weak transfer] error in
            guard let self, let transfer else { return }
            if error == nil {
              self.write(transfer, payload: payload)
            } else {
              self.retire(transfer, incoming: false)
            }
          })
      case .failed, .cancelled:
        self.retire(transfer, incoming: false)
      default: break
      }
    }
    connection.start(queue: .main)
  }

  private func write(_ transfer: ClipboardTransfer, payload: ClipboardPayload) {
    guard transfer.open else { return }
    let textRemaining = payload.text.count - transfer.offset
    let part = textRemaining > 0 ? payload.text : payload.png
    let start = textRemaining > 0 ? transfer.offset : -textRemaining
    if start == part.count {
      transfer.connection.send(
        content: nil, contentContext: .finalMessage, isComplete: true,
        completion: .contentProcessed { [weak self, weak transfer] error in
          guard let self, let transfer, transfer.open else { return }
          if error != nil {
            self.retire(transfer, incoming: false)
            return
          }
          // The receiver has no body to send back. Wait for its FIN before releasing.
          transfer.connection.receive(minimumIncompleteLength: 1, maximumLength: 1) {
            [weak self, weak transfer] _, _, _, _ in
            if let self, let transfer { self.retire(transfer, incoming: false, cancel: false) }
          }
        })
      return
    }
    let end = min(start + 16_384, part.count)
    transfer.connection.send(
      content: part.subdata(in: start..<end), contentContext: .defaultMessage, isComplete: true,
      completion: .contentProcessed { [weak self, weak transfer] error in
        guard let self, let transfer, transfer.open else { return }
        if error != nil {
          self.retire(transfer, incoming: false)
          return
        }
        transfer.offset += end - start
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(1)) {
          [weak self, weak transfer] in
          if let self, let transfer { self.write(transfer, payload: payload) }
        }
      })
  }
}

// The nonactivating panel preserves the current application's focus.
final class ClipboardProgress: NSObject {
  private var panel: NSPanel?
  private var indicator: NSProgressIndicator?
  private var cancel: (() -> Void)?

  @MainActor func update(_ fraction: Double?, cancel: (() -> Void)?, snapshot: Snapshot, files: Bool = false) {
    self.cancel = cancel
    guard let fraction else {
      panel?.orderOut(nil)
      panel = nil
      indicator = nil
      return
    }
    if panel == nil {
      let panel = NSPanel(
        contentRect: NSRect(x: 0, y: 0, width: 284, height: 82),
        styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
      panel.title = files
        ? snapshot.t("接收剪贴板文件", "Receiving clipboard files")
        : snapshot.t("接收剪贴板图片", "Receiving clipboard image")
      panel.level = .floating
      panel.hidesOnDeactivate = false
      let indicator = NSProgressIndicator(frame: NSRect(x: 18, y: 46, width: 248, height: 16))
      indicator.isIndeterminate = false
      indicator.minValue = 0
      indicator.maxValue = 1
      let button = NSButton(
        title: snapshot.t("取消", "Cancel"), target: self, action: #selector(cancelTransfer))
      button.frame = NSRect(x: 176, y: 12, width: 90, height: 26)
      button.bezelStyle = .rounded
      panel.contentView?.addSubview(indicator)
      panel.contentView?.addSubview(button)
      panel.center()
      panel.orderFrontRegardless()
      self.panel = panel
      self.indicator = indicator
    }
    indicator?.doubleValue = fraction
  }

  @objc private func cancelTransfer() { cancel?() }
}

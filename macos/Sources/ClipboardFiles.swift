import AppKit
import Network

enum ClipboardFilesStatus {
  case off, waiting, unsupported, ready, paste, reading, failed
}

final class ClipboardFiles {
  private let session: Session
  private let tunnel: InputTunnel
  private let pasteboard: NSPasteboard
  private var local: Bool
  private var remote = false
  private var clipboardGeneration: UInt64 = 0
  private var generation: UInt64 = 0
  private var newestGeneration: UInt64 = 0
  private var lastIncomingBatch: UInt64 = 0
  private var lastOutgoingBatch: UInt64 = 0
  private var baseline: Int?
  private(set) var ready = false
  private var finder: ClipboardFinder?
  private var outgoingSource: (ClipboardFileRevision, [ClipboardLocalFile], Int)?
  private var servingRevision: ClipboardFileRevision?
  var currentGeneration: UInt64 { generation }
  private var serving: ClipboardFileChannel?
  private var receiveGeneration = UInt64(0)
  var issue: ((String) -> Void)?
  var status: ((ClipboardFilesStatus) -> Void)?
  var progress: ((Double?, (() -> Void)?) -> Void)?

  init(_ session: Session, _ tunnel: InputTunnel, _ pasteboard: NSPasteboard, enabled: Bool) {
    self.session = session
    self.tunnel = tunnel
    self.pasteboard = pasteboard
    self.local = enabled
    if session.service == .inputV3 {
      tunnel.fileStream = { [weak self, weak tunnel] stream in
        if let self { self.receive(stream) } else { tunnel?.retire(stream, credit: true) }
      }
    }
  }

  func connected() {
    if session.service == .inputV3 { session.sendClipboard(.FileState(local)) }
    publishAvailability()
  }

  func setEnabled(_ value: Bool) {
    guard local != value else { return }
    local = value
    if session.service == .inputV3 { session.sendClipboard(.FileState(value)) }
    if !value { resetFiles() }
    publishAvailability()
    reconcile()
  }

  func clipboardReady(_ value: UInt64) {
    clipboardGeneration = value
    publishAvailability()
    reconcile()
  }

  func clipboardReset() {
    clipboardGeneration = 0
    resetFiles()
    publishAvailability()
  }

  private func resetFiles() {
    ready = false
    generation = 0
    baseline = nil
    revoke()
    publishAvailability()
  }

  func revoke(preservePending: Bool = false) {
    receiveGeneration &+= 1
    outgoingSource = nil
    finder?.stop()
    finder = nil
    if !preservePending || servingRevision != nil {
      serving?.close()
      serving = nil
      servingRevision = nil
    }
    if ready { status?(.ready) }
  }

  func ownsVersion(_ version: Int) -> Bool { finder?.version == version }

  private func publishAvailability() {
    guard !ready else { return }
    if !local || clipboardGeneration == 0 { status?(.off) }
    else if session.service != .inputV3 { status?(.unsupported) }
    else { status?(.waiting) }
  }

  private func reconcile() {
    guard session.service == .inputV3, local, remote, clipboardGeneration != 0 else { return }
    if session.controller && generation == 0 {
      newestGeneration += 1
      generation = newestGeneration
      baseline = pasteboard.changeCount
      session.sendClipboard(.FileBegin(generation))
    }
  }

  func control(_ control: ClipboardControl) {
    guard session.service == .inputV3 else { return }
    switch control {
    case .FileState(let value):
      guard remote != value else { return }
      remote = value
      if !value { resetFiles() }
      reconcile()
    case .FileBegin(let value):
      guard local, remote, !session.controller, clipboardGeneration != 0, value > newestGeneration
      else { return }
      resetFiles()
      newestGeneration = value
      generation = value
      baseline = pasteboard.changeCount
      session.sendClipboard(.FileReady(value))
    case .FileReady(let value):
      guard local, remote, clipboardGeneration != 0, generation != 0, generation == value, !ready
      else { return }
      if session.controller { session.sendClipboard(.FileReady(value)) }
      ready = true
      status?(.ready)
    default: break
    }
  }

  func mayOffer(_ sequence: Int) -> Bool { ready && baseline != sequence }

  private func revision(_ version: UInt64) -> ClipboardFileRevision {
    .init(generation: clipboardGeneration, fileGeneration: generation, version: version)
  }

  func assignedSource(_ version: UInt64, _ files: [ClipboardLocalFile], systemVersion: Int) {
    guard ready else { return }
    outgoingSource = (revision(version), files, systemVersion)
  }

  func publish(_ version: UInt64, count: Int, marker: NSPasteboard.PasteboardType, baseline: Int) throws -> Int {
    guard ready else { throw Failure("Clipboard file session unavailable") }
    let revision = revision(version)
    let current = receiveGeneration
    let finder = try ClipboardFinder(
      pasteboard: pasteboard, count: count, open: { [weak self] in
        guard let self, self.ready, self.receiveGeneration == current,
          let connection = self.tunnel.openData()
        else { return nil }
        self.lastOutgoingBatch += 1
        return ClipboardFileChannel(connection, opening: ClipboardFileWire.stream(revision, self.lastOutgoingBatch)) {
          [weak self] reset in self?.tunnel.retire(connection, credit: false, cancel: reset)
        }
      }, issue: { [weak self] error in self?.failed(error) },
      progress: { [weak self] fraction, cancel in
        guard let self else { return }
        self.progress?(fraction, cancel)
        if fraction != nil { self.status?(.reading) }
        else if self.finder != nil { self.status?(.paste) }
      })
    do {
      let observed = try finder.publish(marker: marker, expected: baseline)
      self.finder = finder
      status?(.paste)
      return observed
    } catch {
      finder.stop()
      throw error
    }
  }

  func failed(_ message: String) {
    status?(.failed)
    issue?(message)
  }

  private func receive(_ stream: NWConnection) {
    guard ready, serving == nil else { tunnel.retire(stream, credit: true); return }
    let channel = ClipboardFileChannel(stream) { [weak self] reset in
      self?.tunnel.retire(stream, credit: true, cancel: reset)
    }
    serving = channel
    let limited = DispatchWorkItem { [weak channel] in channel?.close() }
    DispatchQueue.main.asyncAfter(deadline: .now() + 2, execute: limited)
    Task { @MainActor [weak self] in
      guard let self else { return }
      defer {
        limited.cancel()
        channel.close()
        if self.serving === channel {
          self.serving = nil
          self.servingRevision = nil
          if self.ready { self.status?(.ready) }
        }
      }
      do {
        guard let bytes = try await channel.receive(32) else { return }
        limited.cancel()
        let value = ClipboardFileRevision(
          generation: ClipboardFileWire.integer(bytes, 0, 8),
          fileGeneration: ClipboardFileWire.integer(bytes, 8, 8),
          version: ClipboardFileWire.integer(bytes, 16, 8))
        let batch = ClipboardFileWire.integer(bytes, 24, 8)
        guard value.generation == self.clipboardGeneration, value.fileGeneration == self.generation,
          value.version != 0, batch > self.lastIncomingBatch else { return }
        let until = ProcessInfo.processInfo.systemUptime + 2
        while !channel.closed, self.outgoingSource?.0 != value,
          ProcessInfo.processInfo.systemUptime < until
        {
          try await Task.sleep(nanoseconds: 20_000_000)
        }
        guard !channel.closed, let source = self.outgoingSource, source.0 == value else { return }
        self.lastIncomingBatch = batch
        self.servingRevision = value
        try await self.serve(channel, source.0, source.1)
      } catch {
        if !channel.closed { self.failed(error.localizedDescription) }
      }
    }
  }

  @MainActor private func serve(
    _ channel: ClipboardFileChannel, _ revision: ClipboardFileRevision, _ files: [ClipboardLocalFile]
  ) async throws {
    let manifest = try ClipboardFileWire.manifest(files.map(\.description))
    var sequence: UInt64 = 0
    var total: UInt64 = 0
    while let (next, kind, payload) = try await channel.frame(limit: 16) {
      guard outgoingSource?.0 == revision, outgoingSource?.2 == pasteboard.changeCount, !channel.closed, next > sequence else { return }
      sequence = next
      var response: Data
      switch (kind, payload.count) {
      case (1, 0):
        let unavailable = await Task.detached { () -> UInt8? in
          for file in files {
            if let status = file.checkMetadata() { return status }
          }
          return nil
        }.value
        response = unavailable.map { Data([$0]) } ?? (Data([0]) + manifest)
      case (2, 16):
        let index = Int(ClipboardFileWire.integer(payload, 0, 4))
        let offset = ClipboardFileWire.integer(payload, 4, 8)
        let count = Int(ClipboardFileWire.integer(payload, 12, 4))
        guard files.indices.contains(index), count <= ClipboardFileWire.maxRange else {
          try await channel.send(ClipboardFileWire.frame(sequence, kind, Data([2])))
          continue
        }
        guard UInt64(count) <= ClipboardFileWire.maxBytes * 4 - total else {
          try await channel.send(ClipboardFileWire.frame(sequence, kind, Data([7])))
          return
        }
        let file = files[index]
        response = await Task.detached { file.read(offset, count) }.value
        if response.first == 0, count > 0 {
          total += UInt64(count)
          status?(.reading)
          try await Task.sleep(nanoseconds: UInt64(count) * 1_000_000_000 / (16 * 1024 * 1024))
        }
      default:
        response = Data([5])
      }
      guard outgoingSource?.0 == revision, outgoingSource?.2 == pasteboard.changeCount, !channel.closed else { return }
      try await channel.send(ClipboardFileWire.frame(sequence, kind, response))
      if response.first.map({ $0 >= 3 }) == true { break }
    }
    try await channel.endSend()
    // The peer can open its next batch as soon as it observes this FIN.
    if serving === channel {
      serving = nil
      servingRevision = nil
      if ready { status?(.ready) }
    }
    try await Task.sleep(nanoseconds: 25_000_000)
    channel.close(graceful: true)
  }

  func tick(_ now: Double) {
    finder?.tick(now)
    serving?.checkTimeout(now)
  }
}

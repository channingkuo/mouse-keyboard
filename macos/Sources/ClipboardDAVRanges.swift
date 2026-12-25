import Darwin
import Foundation

/// One v3 file batch, with one sparse spool shared by all HTTP readers.
final class ClipboardDAVRanges {
  private struct Block: Hashable {
    let file: Int
    let offset: UInt64
  }

  private let channel: ClipboardFileChannel
  private let entries: [ClipboardFileDescription]
  private let starts: [UInt64]
  private let spool: FileHandle
  private struct Fetch {
    let start: UInt64
    let task: Task<Data, Error>
  }

  private var pending: [Block: Fetch] = [:]
  private var cached = Set<Block>()
  private var recent: (file: Int, offset: UInt64, data: Data)?
  private var tail: Task<Data, Error>?
  private var stopped = false

  init(channel: ClipboardFileChannel, entries: [ClipboardFileDescription], directory: URL) throws {
    self.channel = channel
    self.entries = entries
    var offset: UInt64 = 0
    starts = entries.map { entry in
      defer { offset += entry.length }
      return offset
    }
    let path = directory.appendingPathComponent(UUID().uuidString).path
    let fd = Darwin.open(path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
    guard fd >= 0 else { throw Failure("Cannot create clipboard file cache") }
    spool = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    guard unlink(path) == 0 else { throw Failure("Cannot unlink clipboard file cache") }
  }

  @MainActor func start() {
    tail = Task { @MainActor [channel] in
      try await channel.start()
      return Data()
    }
  }

  @MainActor func read(file: Int, offset: UInt64, end: UInt64) async throws -> Data {
    guard !stopped else { throw CancellationError() }
    let size = UInt64(ClipboardFileWire.maxRange)
    let aligned = offset / size * size
    let block = Block(file: file, offset: aligned)
    let length = Int(min(size, entries[file].length - aligned))
    let diskOffset = off_t(starts[file] + aligned)
    let data: Data
    if let fetch = pending[block] {
      let bytes = try await fetch.task.value
      let start = Int(aligned - fetch.start)
      data = bytes.subdata(in: start..<(start + length))
    } else if let recent, recent.file == file, aligned >= recent.offset,
      aligned - recent.offset < UInt64(recent.data.count)
    {
      let start = Int(aligned - recent.offset)
      data = recent.data.subdata(in: start..<(start + length))
    } else if cached.contains(block) {
      let spool = self.spool
      data = try await Task.detached {
        var result = Data(count: length)
        let count = result.withUnsafeMutableBytes {
          pread(spool.fileDescriptor, $0.baseAddress, length, diskOffset)
        }
        guard count == length else { throw Failure("Cannot read clipboard file cache") }
        return result
      }.value
    } else {
      // Read ahead inside the active HTTP span. Share any overlapping fetches.
      let limit = min(entries[file].length, aligned + size * UInt64(ClipboardFileWire.readAheadRanges))
      var blocks = [block]
      var next = aligned + size
      while next < min(limit, end) {
        let candidate = Block(file: file, offset: next)
        if pending[candidate] != nil || cached.contains(candidate) { break }
        blocks.append(candidate)
        next += size
      }
      let fetchLength = Int(min(next, entries[file].length) - aligned)
      let previous = tail
      let task = Task { @MainActor in
        defer { for block in blocks { self.pending.removeValue(forKey: block) } }
        _ = try await previous?.value
        guard !self.stopped, !self.channel.closed else { throw CancellationError() }
        let bytes = try await self.channel.readRanges(file: file, offset: aligned, length: fetchLength)
        let spool = self.spool
        try await Task.detached {
          let written = bytes.withUnsafeBytes {
            pwrite(spool.fileDescriptor, $0.baseAddress, fetchLength, diskOffset)
          }
          guard written == fetchLength else { throw Failure("Cannot write clipboard file cache") }
        }.value
        self.cached.formUnion(blocks)
        self.recent = (file, aligned, bytes)
        return bytes
      }
      for block in blocks { pending[block] = Fetch(start: aligned, task: task) }
      tail = task
      data = try await task.value.prefix(length)
    }
    guard !stopped else { throw CancellationError() }
    let first = Int(offset - aligned)
    let last = min(data.count, Int(end - aligned))
    return data.subdata(in: first..<last)
  }

  func abort() {
    stopped = true
    channel.close()
  }

  @MainActor func finish() async {
    stopped = true
    let limit = DispatchWorkItem { [channel] in channel.close() }
    DispatchQueue.main.asyncAfter(deadline: .now() + 2, execute: limit)
    defer {
      limit.cancel()
      channel.close()
    }
    do {
      _ = try await tail?.value
      try await channel.endSend()
      if try await channel.receive(1) == nil { channel.close(graceful: true) }
    } catch {}
  }

  func tick(_ now: Double) { channel.checkTimeout(now) }
}

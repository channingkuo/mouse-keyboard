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
  private var pending: [Block: Task<Data, Error>] = [:]
  private var cached = Set<Block>()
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
    if let task = pending[block] {
      data = try await task.value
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
      let previous = tail
      let task = Task { @MainActor in
        defer { self.pending.removeValue(forKey: block) }
        _ = try await previous?.value
        guard !self.stopped, !self.channel.closed else { throw CancellationError() }
        var request = Data()
        ClipboardFileWire.append(UInt64(file), 4, to: &request)
        ClipboardFileWire.append(aligned, 8, to: &request)
        ClipboardFileWire.append(UInt64(length), 4, to: &request)
        let bytes = try await self.channel.request(2, request, limit: length)
        guard bytes.count == length else { throw Failure("Incomplete clipboard file reply") }
        let spool = self.spool
        try await Task.detached {
          let written = bytes.withUnsafeBytes {
            pwrite(spool.fileDescriptor, $0.baseAddress, length, diskOffset)
          }
          guard written == length else { throw Failure("Cannot write clipboard file cache") }
        }.value
        self.cached.insert(block)
        return bytes
      }
      pending[block] = task
      tail = task
      data = try await task.value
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

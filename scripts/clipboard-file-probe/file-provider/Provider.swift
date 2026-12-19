import FileProvider
import Foundation
import OSLog
import UniformTypeIdentifiers

private let log = Logger(subsystem: "io.github.channingkuo.mk-file-provider-probe", category: "fetch")
private let itemID = NSFileProviderItemIdentifier("probe-file")
private let fileSize = 128 * 1024 * 1024
private let probeVersion = NSFileProviderItemVersion(
  contentVersion: Data([1]), metadataVersion: Data([1]))

private final class Item: NSObject, NSFileProviderItem {
  let itemIdentifier: NSFileProviderItemIdentifier
  init(_ identifier: NSFileProviderItemIdentifier) { itemIdentifier = identifier }

  var parentItemIdentifier: NSFileProviderItemIdentifier { .rootContainer }
  var filename: String {
    if itemIdentifier == .trashContainer { return ".Trash" }
    return itemIdentifier == itemID ? "Probe-128MiB.bin" : "Clipboard Probe"
  }
  var contentType: UTType { itemIdentifier == itemID ? .data : .folder }
  var itemVersion: NSFileProviderItemVersion { probeVersion }
  var capabilities: NSFileProviderItemCapabilities {
    itemIdentifier == itemID ? [.allowsReading] : [.allowsReading, .allowsContentEnumerating]
  }
  var documentSize: NSNumber? {
    itemIdentifier == itemID ? NSNumber(value: fileSize) : nil
  }
}

private final class Enumerator: NSObject, NSFileProviderEnumerator {
  let container: NSFileProviderItemIdentifier
  init(_ container: NSFileProviderItemIdentifier) { self.container = container }

  func invalidate() {}
  func enumerateItems(for observer: NSFileProviderEnumerationObserver, startingAt page: NSFileProviderPage) {
    if container == .rootContainer { observer.didEnumerate([Item(itemID)]) }
    observer.finishEnumerating(upTo: nil)
  }
  func enumerateChanges(for observer: NSFileProviderChangeObserver, from anchor: NSFileProviderSyncAnchor) {
    observer.finishEnumeratingChanges(upTo: anchor, moreComing: false)
  }
  func currentSyncAnchor(completionHandler: @escaping (NSFileProviderSyncAnchor?) -> Void) {
    completionHandler(NSFileProviderSyncAnchor(Data([1])))
  }
}

@objc(FileProviderProbe)
final class Provider: NSObject, NSFileProviderReplicatedExtension {
  private let domain: NSFileProviderDomain
  private let queue = DispatchQueue(label: "clipboard-file-provider-probe")

  required init(domain: NSFileProviderDomain) { self.domain = domain }
  func invalidate() {}

  func enumerator(
    for containerItemIdentifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest
  ) throws -> NSFileProviderEnumerator {
    guard [.rootContainer, .workingSet, .trashContainer].contains(containerItemIdentifier) else {
      throw NSFileProviderError(.noSuchItem)
    }
    return Enumerator(containerItemIdentifier)
  }

  func item(
    for identifier: NSFileProviderItemIdentifier, request: NSFileProviderRequest,
    completionHandler: @escaping (NSFileProviderItem?, Error?) -> Void
  ) -> Progress {
    if [.rootContainer, .trashContainer, itemID].contains(identifier) {
      completionHandler(Item(identifier), nil)
    } else {
      completionHandler(nil, NSFileProviderError(.noSuchItem))
    }
    return Progress(totalUnitCount: 0)
  }

  func fetchContents(
    for identifier: NSFileProviderItemIdentifier, version: NSFileProviderItemVersion?,
    request: NSFileProviderRequest,
    completionHandler: @escaping (URL?, NSFileProviderItem?, Error?) -> Void
  ) -> Progress {
    guard identifier == itemID else {
      completionHandler(nil, nil, NSFileProviderError(.noSuchItem))
      return Progress(totalUnitCount: 0)
    }
    let progress = Progress(totalUnitCount: Int64(fileSize))
    progress.isCancellable = true
    progress.cancellationHandler = { log.notice("Cancellation requested by File Provider") }
    queue.async { [domain] in
      log.notice("Fetch started")
      var partial: URL?
      do {
        guard version == nil || version == probeVersion else {
          if #available(macOS 12.3, *) { throw NSFileProviderError(.versionNoLongerAvailable) }
          throw CocoaError(.fileReadUnknown)
        }
        guard let manager = NSFileProviderManager(for: domain) else {
          throw CocoaError(.fileWriteUnknown)
        }
        let file = try manager.temporaryDirectoryURL().appendingPathComponent(UUID().uuidString)
        partial = file
        guard FileManager.default.createFile(atPath: file.path, contents: nil) else {
          throw CocoaError(.fileWriteUnknown)
        }
        let handle = try FileHandle(forWritingTo: file)
        do {
          defer { try? handle.close() }
          let chunk = Data(repeating: 0x53, count: 256 * 1024)
          while progress.completedUnitCount < progress.totalUnitCount {
            guard !progress.isCancelled else { throw CocoaError(.userCancelled) }
            try handle.write(contentsOf: chunk)
            progress.completedUnitCount += Int64(chunk.count)
            Thread.sleep(forTimeInterval: 0.075)
          }
          guard !progress.isCancelled else { throw CocoaError(.userCancelled) }
        }
        partial = nil
        log.notice("Fetch completed")
        completionHandler(file, Item(identifier), nil)
      } catch {
        if let partial { try? FileManager.default.removeItem(at: partial) }
        log.notice("Fetch ended: \(error.localizedDescription, privacy: .public)")
        completionHandler(nil, nil, error)
      }
    }
    return progress
  }

  func createItem(
    basedOn itemTemplate: NSFileProviderItem, fields: NSFileProviderItemFields, contents url: URL?,
    options: NSFileProviderCreateItemOptions, request: NSFileProviderRequest,
    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void
  ) -> Progress {
    completionHandler(nil, [], false, CocoaError(.fileWriteNoPermission))
    return Progress(totalUnitCount: 0)
  }

  func modifyItem(
    _ item: NSFileProviderItem, baseVersion version: NSFileProviderItemVersion,
    changedFields: NSFileProviderItemFields, contents newContents: URL?,
    options: NSFileProviderModifyItemOptions, request: NSFileProviderRequest,
    completionHandler: @escaping (NSFileProviderItem?, NSFileProviderItemFields, Bool, Error?) -> Void
  ) -> Progress {
    completionHandler(nil, [], false, CocoaError(.fileWriteNoPermission))
    return Progress(totalUnitCount: 0)
  }

  func deleteItem(
    identifier: NSFileProviderItemIdentifier, baseVersion: NSFileProviderItemVersion,
    options: NSFileProviderDeleteItemOptions, request: NSFileProviderRequest,
    completionHandler: @escaping (Error?) -> Void
  ) -> Progress {
    completionHandler(CocoaError(.fileWriteNoPermission))
    return Progress(totalUnitCount: 0)
  }
}

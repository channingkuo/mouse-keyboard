import AppKit
import FileProvider
import Foundation

@main struct Host {
  @MainActor static func main() async {
    let domain = NSFileProviderDomain(
      identifier: NSFileProviderDomainIdentifier("clipboard-probe"),
      displayName: "Mouse Keyboard File Provider Probe")
    do {
      switch CommandLine.arguments.dropFirst().first {
      case "add":
        try await NSFileProviderManager.add(domain)
        print("Probe domain added")
      case "copy":
        guard let manager = NSFileProviderManager(for: domain) else {
          throw CocoaError(.fileNoSuchFile)
        }
        let url = try await manager.getUserVisibleURL(for: NSFileProviderItemIdentifier("probe-file"))
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        guard pasteboard.writeObjects([url as NSURL]) else {
          throw CocoaError(.fileWriteUnknown)
        }
        print("Clipboard URL: \(url.path)")
      case "remove":
        try await NSFileProviderManager.remove(domain)
        print("Probe domain removed")
      default:
        print("Usage: ClipboardProviderProbe add | copy | remove")
        exit(2)
      }
    } catch {
      let failure = error as NSError
      print("\(failure.domain) \(failure.code): \(failure.localizedDescription)")
      exit(1)
    }
  }
}

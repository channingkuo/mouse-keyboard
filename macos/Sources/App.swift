import AppKit

struct Snapshot {
  struct Peer: Identifiable {
    let id, name, role: String
    let address: String?
  }
  struct PairState {
    var phase = "idle"
    var name, code: String?
    var token: UInt64?
  }
  enum Detail {
    case peer(String)
    case error(String)
  }
  var ports = Ports()
  var ready = false, enabled = false
  var name = "", role = "Unselected", language = "Chinese", status = "off"
  var detail: Detail?
  var clipboardEnabled = false
  var clipboardFilesStatus: ClipboardFilesStatus = .off
  var clipboardStatus = ClipboardStatus.off
  var addresses = [String]()
  var peers = [Peer](), candidates = [Peer]()
  var pairing = PairState()
  var layout = Layout()
  var screen: Size?

  func t(_ zh: String, _ en: String) -> String { language == "English" ? en : zh }
  var summary: String {
    if !ready { return t("服务未就绪", "Service unavailable") }
    switch status {
    case "starting": return t("正在连接", "Connecting")
    case "waiting": return t("等待设备上线", "Waiting for peer")
    case "listening": return t("等待主控端", "Waiting for controller")
    case "emergency": return t("快捷键已暂停共享", "Paused by shortcut")
    case "failed": return t("共享失败", "Sharing failed")
    case "connected": return t("已连接", "Connected")
    case "paused": return t("已连接 · 输入暂停", "Connected · Input paused")
    default: return t("共享已关闭", "Sharing off")
    }
  }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
  static let shared = AppDelegate()
  private lazy var item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
  private let model = Model()
  private lazy var updateWindow = UpdateWindow()
  private lazy var sharingMenu = SharingMenu(model: model) { [weak self] in
    guard let self else { return }
    self.updateWindow.check(english: self.model.state.language == "English")
  }
  private var tracking = false
  private let testing = CommandLine.arguments.contains("--menu-smoke")

  func applicationDidFinishLaunching(_ notification: Notification) {
    let statusMenu = NSMenu()
    statusMenu.delegate = self
    statusMenu.autoenablesItems = false
    item.menu = statusMenu
    // Accessory apps need an edit menu for standard text-field shortcuts.
    let menu = NSMenu()
    let edit = NSMenu(title: "Edit")
    for (label, selector, key) in [
      ("Cut", #selector(NSText.cut(_:)), "x"), ("Copy", #selector(NSText.copy(_:)), "c"),
      ("Paste", #selector(NSText.paste(_:)), "v"),
      ("Select All", #selector(NSText.selectAll(_:)), "a"),
    ] {
      edit.addItem(withTitle: label, action: selector, keyEquivalent: key)
    }
    menu.addItem(NSMenuItem())
    menu.addItem(NSMenuItem())
    menu.items[1].submenu = edit
    NSApp.mainMenu = menu
    if CommandLine.arguments.contains("--menu-smoke") {
      sharingMenu.checkErrorRows()
      SharingMenu.checkLANDevices()
      model.problem = String(repeating: "Unable to connect to the target device. ", count: 20)
      refresh()
      DispatchQueue.main.asyncAfter(deadline: .now() + 1) { self.smoke(20) }
      return
    }
    model.updated = { [weak self] in self?.refresh() }
    model.start(onReady: MacUpdateInstall.markReady)
    refresh()
  }

  // Exercise the real status item without opening sockets or loading user data.
  private func smoke(_ remaining: Int) {
    if remaining == 0 {
      print("Error rows, LAN devices, and 20 menu cycles OK")
      NSApp.terminate(nil)
      return
    }
    let timer = Timer(timeInterval: 0.1, repeats: false) { _ in
      MainActor.assumeIsolated {
        guard self.tracking, let menu = self.item.menu,
          menu.items.contains(where: { $0.title.contains("47833") }),
          menu.items.contains(where: { $0.view != nil })
        else { exit(1) }
        menu.cancelTracking()
      }
    }
    RunLoop.main.add(timer, forMode: .common)
    item.button?.performClick(nil)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
      guard !timer.isValid, !self.tracking else { exit(1) }
      self.smoke(remaining - 1)
    }
  }

  func menuNeedsUpdate(_ menu: NSMenu) {
    if !testing { model.checkPorts() }
    sharingMenu.populate(menu)
  }

  func menuWillOpen(_ menu: NSMenu) {
    tracking = true
    model.focus(true)
  }

  func menuDidClose(_ menu: NSMenu) {
    tracking = false
    DispatchQueue.main.async {
      if !self.tracking && NSApp.modalWindow == nil { self.model.focus(false) }
    }
  }

  private func refresh() {
    let s = model.state
    let attention =
      s.pairing.phase == "compare" || model.problem != nil || !model.portErrors.isEmpty
      || s.status == "failed"
    let icon = attention ? "exclamationmark.circle" : (s.enabled ? "keyboard.fill" : "keyboard")
    item.button?.image = NSImage(systemSymbolName: icon, accessibilityDescription: "Mouse Keyboard")
    item.button?.toolTip = "Mouse Keyboard · " + s.summary
  }

  func applicationWillTerminate(_ notification: Notification) {
    model.stop()
    ClipboardDAVMount.waitForCleanup()
  }
}

@main
struct Entry {
  @MainActor static func main() throws {
    let args = CommandLine.arguments
    if args.dropFirst().first == "--clipboard-interop" {
      try ClipboardInterop.start(Array(args.dropFirst(2)))
      dispatchMain()
    }
    if args.dropFirst().first == "--clipboard-file-interop" {
      try ClipboardFileInterop.start(Array(args.dropFirst(2)))
      CFRunLoopRun()
      return
    }
    if args.count == 4, args[1] == "--apply-update" {
      MacUpdateInstall.run(target: args[2], tag: args[3])
    }
    if args.contains("--update-self-test") {
      let app = NSApplication.shared
      app.setActivationPolicy(.prohibited)
      Task {
        do {
          try checkUpdateManifest()
          try await checkLatestReleaseFallback()
          try await MacUpdateInstall.selfTest()
          print("Update verification and rollback checks OK")
          exit(0)
        } catch {
          print(error.localizedDescription)
          exit(1)
        }
      }
      app.run()
      return
    }
    if args.contains("--self-test") {
      try selfTest()
      try checkPortSettings()
      try checkClipboard()
      try checkClipboardFiles()
      print("Native Swift checks OK")
      return
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    app.delegate = AppDelegate.shared
    app.run()
  }
}

import AppKit
import CoreText
import ServiceManagement

@MainActor
private final class Command: NSMenuItem {
  var handler: (() -> Void)?
  @objc func runCommand() { handler?() }
}

@MainActor
final class SharingMenu {
  private static let repository = URL(string: "https://github.com/channingkuo/mouse-keyboard")!
  private let menuWidth: CGFloat = 280
  let model: Model
  private let checkUpdate: () -> Void
  init(model: Model, checkUpdate: @escaping () -> Void = {}) {
    self.model = model
    self.checkUpdate = checkUpdate
  }
  private var s: Snapshot { model.state }
  private func t(_ zh: String, _ en: String) -> String { s.t(zh, en) }

  private func row(
    _ menu: NSMenu, _ title: String, checked: Bool = false,
    enabled: Bool = true, key: String = "", action: @escaping () -> Void
  ) {
    let item = Command(title: title, action: #selector(Command.runCommand), keyEquivalent: key)
    item.handler = action
    item.target = item
    item.state = checked ? .on : .off
    item.isEnabled = enabled
    menu.addItem(item)
  }

  private func label(_ menu: NSMenu, _ title: String) {
    let item = menu.addItem(withTitle: title, action: nil, keyEquivalent: "")
    item.isEnabled = false
  }

  // Measure word wrapping before replacing overflow with a literal three-dot suffix.
  private func errorPreview(_ message: String, width: CGFloat, font: NSFont) -> String {
    let source = message as NSString
    let attributes: [NSAttributedString.Key: Any] = [.font: font]
    let typesetter = CTTypesetterCreateWithAttributedString(
      NSAttributedString(string: message, attributes: attributes))
    var start = 0
    var lines = [String]()
    for _ in 0..<3 {
      let length = CTTypesetterSuggestLineBreak(typesetter, start, Double(width))
      if start + length >= source.length { return message }
      lines.append(source.substring(with: NSRange(location: start, length: length))
        .trimmingCharacters(in: .whitespacesAndNewlines))
      start += length
    }
    var last = lines.removeLast()
    while (last + "...").size(withAttributes: attributes).width > width {
      last.removeLast()
    }
    lines.append(last + "...")
    return lines.joined(separator: "\n")
  }

  private func errorRow(_ menu: NSMenu, _ message: String, pasteboard: NSPasteboard = .general) {
    let title = t("复制错误信息", "Copy error message")
    let item = Command(title: title, action: #selector(Command.runCommand), keyEquivalent: "")
    item.target = item
    item.handler = { [weak menu] in
      pasteboard.clearContents()
      pasteboard.setString(message, forType: .string)
      menu?.cancelTracking()
    }

    let button = NSButton(
      title: t("复制", "Copy"), target: item, action: #selector(Command.runCommand))
    button.bezelStyle = .rounded
    button.controlSize = .small
    button.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
    button.setAccessibilityLabel(title)
    let buttonSize = button.fittingSize
    let inset: CGFloat = 14
    let gap: CGFloat = 8
    let rowWidth = menuWidth - 2 * inset
    let textWidth = rowWidth - buttonSize.width - gap
    let font = NSFont.menuFont(ofSize: 0)
    let text = NSTextField(
      wrappingLabelWithString: errorPreview(message, width: textWidth - 6, font: font))
    text.font = font
    text.textColor = .systemRed
    text.maximumNumberOfLines = 3
    text.preferredMaxLayoutWidth = textWidth
    let textHeight = ceil(text.fittingSize.height)
    let height = max(textHeight, buttonSize.height) + 8
    text.frame = NSRect(x: inset, y: (height - textHeight) / 2, width: textWidth, height: textHeight)
    button.frame = NSRect(
      x: inset + textWidth + gap, y: (height - buttonSize.height) / 2,
      width: buttonSize.width, height: buttonSize.height)
    let view = NSView(frame: NSRect(x: 0, y: 0, width: menuWidth, height: height))
    view.autoresizingMask = [.width]
    button.autoresizingMask = [.minXMargin]
    view.addSubview(text)
    view.addSubview(button)
    item.view = view
    menu.addItem(item)
  }

  func checkErrorRows() {
    let menu = NSMenu()
    menu.autoenablesItems = false
    populate(menu)
    let normalWidth = menu.size.width
    precondition(normalWidth == menuWidth)
    let pasteboard = NSPasteboard.withUniqueName()
    defer { pasteboard.releaseGlobally() }
    let short = "Port in use"
    let threeLines = "第一行\n第二行\n第三行"
    let long = String(repeating: "无法连接到目标设备", count: 60)
    var heights = [CGFloat]()
    for (message, truncated) in [(short, false), (threeLines, false), (long, true)] {
      errorRow(menu, message, pasteboard: pasteboard)
      guard let view = menu.items.last?.view,
        let label = view.subviews.first as? NSTextField
      else { preconditionFailure("Missing error label") }
      if truncated {
        precondition(label.stringValue.hasSuffix("..."))
        precondition(label.stringValue.components(separatedBy: "\n").count == 3)
      } else {
        precondition(label.stringValue == message)
      }
      heights.append(view.frame.height)
      precondition(menu.size.width == normalWidth)
    }
    precondition(heights[0] < heights[1] && heights[1] == heights[2])
    label(menu, String(repeating: "Wide menu title ", count: 4))
    let wideWidth = menu.size.width
    precondition(wideWidth > normalWidth)
    for (item, message) in zip(menu.items.dropLast().suffix(3), [short, threeLines, long]) {
      guard let view = item.view, let button = view.subviews.last as? NSButton
      else { preconditionFailure("Missing copy button") }
      let rightInset = view.bounds.maxX - button.frame.maxX
      view.setFrameSize(NSSize(width: wideWidth, height: view.frame.height))
      precondition(abs(view.bounds.maxX - button.frame.maxX - rightInset) < 0.5)
      button.performClick(nil)
      precondition(pasteboard.string(forType: .string) == message)
    }
  }

  static func checkLANDevices() {
    var state = Snapshot()
    state.ready = true
    state.role = "Server"
    let roles = ["Client", "Server", "Unselected", "Client"]
    state.candidates = roles.enumerated().map { index, role in
      Snapshot.Peer(
        id: "device-\(index)", name: "Device \(index)", role: role,
        address: "192.0.2.\(index + 1):47834")
    }
    state.peers = [state.candidates[3]]
    for language in ["Chinese", "English"] {
      state.language = language
      let menu = NSMenu()
      menu.autoenablesItems = false
      SharingMenu(model: Model(state: state)).populate(menu)
      let entries = menu.items.filter { $0.title == state.t("局域网设备", "LAN Devices") }
      precondition(entries.count == 1 && entries[0].isEnabled)
      let devices = entries[0].submenu?.items ?? []
      precondition(devices.map(\.title) == [
        "Device 0 · 192.0.2.1:47834", "Device 1 · 192.0.2.2:47834", "Device 2 · 192.0.2.3:47834",
      ])
      precondition(devices.map(\.isEnabled) == [true, false, false])
      precondition(!menu.items.contains { $0.title.hasPrefix("Device ") })
      for title in [state.t("刷新局域网设备", "Scan local network"), state.t("按 IP 添加…", "Add by IP…")] {
        precondition(menu.item(withTitle: title)?.isEnabled == true)
      }
      let target = menu.item(withTitle: state.t("目标设备", "Target"))?.submenu
      precondition(target?.items.map(\.title) == ["Device 3"])
    }
  }

  private func submenu(_ menu: NSMenu, _ title: String, enabled: Bool = true) -> NSMenu {
    let child = NSMenu(title: title)
    child.autoenablesItems = false
    let parent = menu.addItem(withTitle: title, action: nil, keyEquivalent: "")
    parent.submenu = child
    parent.isEnabled = enabled
    return child
  }

  private func choice(
    _ menu: NSMenu, _ title: String, _ action: String,
    _ current: String, _ options: [(String, String)]
  ) {
    let child = submenu(menu, title, enabled: s.ready)
    for (key, name) in options {
      row(child, name, checked: key == current) { [model] in model.send(action, key) }
    }
  }

  func populate(_ menu: NSMenu) {
    model.refreshPermissions()
    menu.removeAllItems()
    menu.minimumWidth = menuWidth
    label(menu, s.name.isEmpty ? "Mouse Keyboard" : s.name)
    if case .peer(let name) = s.detail {
      label(menu, s.summary + " · " + name)
    } else {
      label(menu, s.summary)
    }
    if case .error(let message) = s.detail { errorRow(menu, message) }
    for message in model.portErrors + [model.problem].compactMap({ $0 }) {
      errorRow(menu, message)
    }
    row(
      menu, t("启用键鼠共享", "Enable sharing"), checked: s.enabled,
      enabled: s.ready && s.role != "Unselected"
    ) { [model] in model.send("toggle") }
    let clipboard = t("共享剪贴板", "Share Clipboard")
    row(menu, clipboard, checked: s.clipboardEnabled, enabled: s.ready) {
      [model] in model.send("clipboard")
    }
    if s.clipboardEnabled && s.clipboardStatus == .active {
      switch s.clipboardFilesStatus {
      case .off, .waiting:
        label(menu, t("文件共享 · 等待对端启用", "Clipboard files · Waiting for peer"))
      case .unsupported:
        label(menu, t("文件共享 · 对端版本不支持", "Clipboard files · Peer unsupported"))
      case .paste:
        label(menu, t("剪贴板文件可粘贴", "Clipboard files ready to paste"))
      case .reading:
        label(menu, t("正在传输剪贴板文件", "Transferring clipboard files"))
      case .failed:
        label(menu, t("剪贴板文件传输失败", "Clipboard file transfer failed"))
      case .ready: break
      }
    }
    if s.clipboardEnabled {
      switch s.clipboardStatus {
      case .off, .unavailable:
        label(menu, t("剪贴板 · 等待共享会话", "Clipboard · Waiting for session"))
      case .waiting:
        label(menu, t("剪贴板 · 等待对端启用", "Clipboard · Waiting for peer"))
      case .unsupported:
        label(menu, t("剪贴板 · 对端版本不支持", "Clipboard · Peer unsupported"))
      case .active:
        label(menu, t("剪贴板 · 自动同步复制内容", "Clipboard · Syncs new copies"))
      }
    }
    choice(
      menu, t("本机角色", "Role"), "role", s.role,
      [("Server", t("主控端", "Controller")), ("Client", t("接收端", "Receiver"))])
    if !s.peers.isEmpty {
      let target = s.layout.target ?? (s.peers.count == 1 ? s.peers[0].id : "")
      choice(
        menu, s.role == "Client" ? t("授权主控", "Controller") : t("目标设备", "Target"),
        "target", target, s.peers.map { ($0.id, $0.name) })
    }
    if s.role == "Server" {
      choice(
        menu, t("共享边缘", "Screen edge"), "edge", s.layout.edge,
        [
          ("Left", t("左侧", "Left")), ("Right", t("右侧", "Right")),
          ("Top", t("上方", "Top")), ("Bottom", t("下方", "Bottom")),
        ])
      let side = ["Left", "Right"].contains(s.layout.edge)
      choice(
        menu, t("屏幕对齐", "Screen alignment"), "alignment",
        (s.layout.alignment ?? .proportional).rawValue,
        [
          ("proportional", t("按比例", "Proportional")),
          ("start", side ? t("上对齐", "Top") : t("左对齐", "Left")),
          ("end", side ? t("下对齐", "Bottom") : t("右对齐", "Right")),
        ])
      if s.enabled { label(menu, t("紧急暂停", "Emergency pause") + "  ⌃⌥⎋") }
    }
    menu.addItem(.separator())
    connections(menu)
    menu.addItem(.separator())
    preferences(menu)
    let author = Bundle.main.object(forInfoDictionaryKey: "MouseKeyboardAuthor") as? String
      ?? "ChanningKuo"
    let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
    let versionLabel = version.map { t("版本", "Version") + " " + $0 }
      ?? t("开发构建", "Development build")
    let openError = t("无法打开 GitHub 仓库", "Could not open the GitHub repository")
    row(menu, versionLabel + " · " + author) { [model] in
      if !NSWorkspace.shared.open(Self.repository) { model.problem = openError }
    }
    row(menu, t("检查更新…", "Check for Updates…"), action: checkUpdate)
    menu.addItem(.separator())
    row(menu, t("退出 Mouse Keyboard", "Quit Mouse Keyboard"), key: "q") { NSApp.terminate(nil) }
  }

  private func connections(_ menu: NSMenu) {
    label(menu, t("设备与配对", "Devices & Pairing"))
    for ip in s.addresses { label(menu, ip) }
    guard s.ready else { return }
    if s.role == "Unselected" {
      label(menu, t("请先选择本机角色", "Select a role first"))
    } else if s.pairing.phase == "idle" {
      row(menu, t("允许对方发起配对", "Allow pairing")) { [model] in model.send("arm") }
      row(menu, t("刷新局域网设备", "Scan local network")) { [model] in model.send("scan") }
      let candidates = s.candidates.filter { peer in !s.peers.contains { $0.id == peer.id } }
      let devices = submenu(menu, t("局域网设备", "LAN Devices"), enabled: !candidates.isEmpty)
      for peer in candidates {
        row(
          devices, peer.name + " · " + (peer.address ?? ""),
          enabled: peer.role != s.role && peer.role != "Unselected"
        ) { [model] in model.send("pair", peer.id) }
      }
      editor(menu, "address", t("按 IP 添加…", "Add by IP…"))
    } else if let code = s.pairing.code, let token = s.pairing.token {
      label(menu, (s.pairing.name ?? "") + " · " + code)
      row(menu, t("两端短码一致，确认配对", "Codes match · Approve")) { [model] in
        model.send("approve", token: token)
      }
      row(menu, t("拒绝", "Reject")) { [model] in model.send("reject", token: token) }
    } else {
      label(
        menu,
        s.pairing.phase == "listening"
          ? t("等待配对请求…", "Waiting for request…")
          : s.pairing.phase == "confirmed"
            ? t("等待对方确认…", "Waiting for approval…") : t("正在连接…", "Connecting…"))
      row(menu, t("取消配对请求", "Cancel pairing")) { [model] in model.send("cancel") }
    }
    if !s.peers.isEmpty {
      let remove = submenu(menu, t("取消配对", "Unpair"))
      for peer in s.peers {
        let confirm = submenu(remove, peer.name + " · " + peer.id.prefix(6))
        row(confirm, t("确认移除", "Confirm removal")) { [model] in model.send("remove", peer.id) }
      }
    }
  }

  private func preferences(_ menu: NSMenu) {
    label(menu, t("偏好设置", "Preferences"))
    portSummary(menu)
    editor(menu, "ports", t("修改默认端口…", "Change default ports…"))
    editor(menu, "rename", t("更改设备名…", "Rename device…"))
    choice(
      menu, t("语言", "Language"), "language", s.language,
      [("Chinese", "简体中文"), ("English", "English")])
    let controller = s.role != "Client"
    let access = model.hasAccess
    let listen = CGPreflightListenEventAccess()
    func status(_ granted: Bool) -> String {
      granted ? t("已授权", "Granted") : t("未授权", "Not granted")
    }
    let permissions = submenu(
      menu, t("系统权限", "System permissions") + " · " + status(access && (!controller || listen)))
    for (title, pane, granted) in [
      (t("辅助功能", "Accessibility"), "Accessibility", access),
      (t("输入监控", "Input Monitoring"), "ListenEvent", listen),
    ] {
      row(permissions, title + " · " + status(granted), checked: granted) {
        if !granted {
          if pane == "ListenEvent" {
            _ = CGRequestListenEventAccess()
          } else {
            Desktop.requestAccess(controller: controller)
          }
        }
        if let url = URL(
          string: "x-apple.systempreferences:com.apple.preference.security?Privacy_\(pane)")
        {
          NSWorkspace.shared.open(url)
        }
      }
    }
    if #available(macOS 13, *), Bundle.main.bundleURL.pathExtension == "app" {
      let service = SMAppService.mainApp
      let needsApproval = service.status == .requiresApproval
      row(
        menu, needsApproval ? t("批准登录启动…", "Approve login item…") : t("登录时启动", "Open at login"),
        checked: service.status == .enabled
      ) { [model] in
        do {
          if needsApproval {
            SMAppService.openSystemSettingsLoginItems()
          } else if service.status == .enabled {
            try service.unregister()
          } else {
            try service.register()
          }
        } catch { model.problem = error.localizedDescription }
      }
    }
    if let screen = s.screen {
      label(menu, t("主屏幕", "Main display") + "  \(screen.width) × \(screen.height)")
    }
  }

  private func portSummary(_ menu: NSMenu) {
    let space = t("", " ")
    let ports = zip(s.portLabels, s.ports.values).map { "\($0)\(space)\($1)" }
      .joined(separator: t(" ·", " · "))
    let item = menu.addItem(withTitle: ports, action: nil, keyEquivalent: "")
    item.attributedTitle = NSAttributedString(
      string: ports, attributes: [.font: NSFont.menuFont(ofSize: NSFont.smallSystemFontSize)])
    item.isEnabled = false
  }

  private func editor(_ menu: NSMenu, _ key: String, _ title: String) {
    row(menu, title, enabled: key == "ports" ? model.canConfigure : s.ready) {
      self.edit(key, title)
    }
  }

  private func edit(_ key: String, _ title: String) {
    model.focus(true)
    defer { model.focus(false) }
    NSApp.activate(ignoringOtherApps: true)
    let alert = NSAlert()
    alert.messageText = title
    let ports = key == "ports"
    if ports {
      alert.informativeText = t(
        "两端发现端口须一致。更改端口会停止共享和当前配对请求。",
        "Use the same discovery port on both devices. Changes stop sharing and pending pairing.")
    }
    let labels = ports ? s.portLabels : [key == "rename" ? t("设备名", "Name") : "IPv4[:port]"]
    let values = ports ? s.ports.values.map(String.init) : [key == "rename" ? s.name : ""]
    let fields = values.map { NSTextField(string: $0) }
    let grid = NSGridView(
      views: zip(labels, fields).map { [NSTextField(labelWithString: $0), $1] })
    grid.column(at: 0).xPlacement = .trailing
    grid.column(at: 1).width = ports ? 146 : 190
    grid.yPlacement = .center
    grid.rowSpacing = 6
    // Reserve each control's full bezel before NSAlert sizes its accessory.
    for (index, field) in fields.enumerated() {
      grid.row(at: index).height = max(28, ceil(field.fittingSize.height))
    }
    grid.frame.size = grid.fittingSize
    let errorLabel = NSTextField(wrappingLabelWithString: "")
    errorLabel.textColor = .systemRed
    errorLabel.preferredMaxLayoutWidth = grid.fittingSize.width
    let form = NSStackView(views: [grid, errorLabel])
    form.orientation = .vertical
    form.alignment = .leading
    form.edgeInsets = NSEdgeInsets(top: 6, left: 6, bottom: 6, right: 6)
    errorLabel.isHidden = true
    form.frame.size = form.fittingSize
    alert.accessoryView = form
    alert.addButton(withTitle: t("确认", "OK"))
    alert.addButton(withTitle: t("取消", "Cancel"))
    alert.window.initialFirstResponder = fields[0]
    while alert.runModal() == .alertFirstButtonReturn {
      do {
        if ports {
          try model.savePorts(fields.map(\.stringValue))
        } else {
          model.send(key, fields[0].stringValue)
          if let problem = model.problem { throw Failure(problem) }
        }
        return
      } catch {
        errorLabel.stringValue = error.localizedDescription
        errorLabel.isHidden = false
        form.frame.size = form.fittingSize
        alert.layout()
      }
    }
  }
}

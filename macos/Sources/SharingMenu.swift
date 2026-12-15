import AppKit
import ServiceManagement

@MainActor
private final class Command: NSMenuItem {
  var handler: (() -> Void)?
  @objc func runCommand() { handler?() }
}

@MainActor
final class SharingMenu {
  let model: Model
  init(model: Model) { self.model = model }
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

  private func label(_ menu: NSMenu, _ title: String, error: Bool = false) {
    let item = menu.addItem(withTitle: title, action: nil, keyEquivalent: "")
    item.isEnabled = false
    if error {
      item.attributedTitle = NSAttributedString(
        string: title, attributes: [.foregroundColor: NSColor.systemRed])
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
    label(menu, s.name.isEmpty ? "Mouse Keyboard" : s.name)
    label(menu, [s.summary, s.detail].compactMap { $0 }.joined(separator: " · "))
    for message in model.portErrors + [model.problem].compactMap({ $0 }) {
      label(menu, message, error: true)
    }
    row(
      menu, t("启用键鼠共享", "Enable sharing"), checked: s.enabled,
      enabled: s.ready && s.role != "Unselected"
    ) { [model] in model.send("toggle") }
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
      for peer in s.candidates where !s.peers.contains(where: { $0.id == peer.id }) {
        row(
          menu, peer.name + " · " + (peer.address ?? ""),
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
    label(menu, zip(s.portLabels, s.ports.values).map { "\($0) \($1)" }.joined(separator: " · "))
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

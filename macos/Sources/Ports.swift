import Foundation

struct Ports: Equatable {
  var discovery: UInt16
  var pairing: UInt16
  var input: UInt16

  init(_ profile: Profile = Profile()) {
    discovery = profile.discoveryPort
    pairing = profile.pairingPort
    input = profile.inputPort ?? 47835
  }

  var values: [UInt16] { [discovery, pairing, input] }

  init?(fields: [String]) {
    let numbers = fields.compactMap { text -> UInt16? in
      let digits = text.trimmingCharacters(in: .whitespacesAndNewlines)
      guard digits.allSatisfy({ $0.isNumber }), let n = UInt16(digits), n >= 1024 else {
        return nil
      }
      return n
    }
    guard fields.count == 3, Set(numbers).count == 3 else { return nil }
    discovery = numbers[0]
    pairing = numbers[1]
    input = numbers[2]
  }
}

extension Snapshot {
  var portLabels: [String] {
    [t("发现", "Discovery"), t("配对", "Pairing"), t("输入", "Input")]
  }

  func portError(_ error: Error, port: UInt16, ports: Ports) -> String {
    let label = ports.values.firstIndex(of: port).map { portLabels[$0] } ?? "UDP"
    let reason =
      (error as? POSIXError)?.code == .EADDRINUSE
      ? t("已被占用", "in use") : error.localizedDescription
    return "\(label) UDP \(port) · \(reason)"
  }
}

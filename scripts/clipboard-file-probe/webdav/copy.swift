import AppKit

guard CommandLine.arguments.count == 2 else {
  fputs("Usage: copy FILE_PATH\n", stderr)
  exit(2)
}

let url = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: false)
let pasteboard = NSPasteboard.general
pasteboard.clearContents()
guard pasteboard.writeObjects([url as NSURL]) else { exit(1) }

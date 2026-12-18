# Mouse Keyboard

Share one keyboard and mouse between two computers on the same local network. Move the pointer across a configured screen edge to control the other computer, then move it back across the same boundary to return. Either computer can act as the controller.

## Features

- **Keyboard and mouse sharing.** Forward keystrokes, pointer movement, left/right/middle mouse buttons, and vertical or horizontal scrolling between macOS and Windows computers. Either platform can be the **Controller** or **Receiver**.
- **Two ways to switch.** Cross any configured edge of the primary display, with proportional mapping or alignment to a shared corner. Double-press **Esc** within 350 ms to switch directly and place the pointer at the center of the destination display. A macOS controller hides its pointer while you control the receiver and restores it when you return.
- **LAN pairing.** Discover devices on the same IPv4 LAN or add one by IP. Compare and approve the pairing code on both computers. Saved pairings let you select an authorized peer or remove it later. Sharing uses one active controller–receiver session and one primary display per computer.
- **Native menus and preferences.** Use the macOS menu bar or Windows system tray to check sharing status, rename the device, change UDP ports, switch between Simplified Chinese and English, and configure launch at login on supported systems. Select the version and author row to open the project repository.
- **Clipboard sharing.** When both computers enable **Share Clipboard** during an authorized sharing session, copying UTF-8 text or a bitmap on either computer writes the available formats to the other computer's system clipboard. Off by default. Text is limited to 256 KiB; PNG bitmaps are limited to 32 MiB encoded and 32 MiB decoded RGBA, with at most 8192 pixels per edge and 8,388,608 pixels total. Large image transfers show a non-activating progress panel with a Cancel button.
- **Clipboard files.** Enable **Share Clipboard** on both computers. File copies require a version that supports v3 on each computer. Copy one or more regular local files, then paste in Windows File Explorer or an accessible Finder folder in your home directory. File contents are fetched on demand. The limit is 128 files and 1 GiB per copy. Folder copies and drag-and-drop are outside this feature.
- **Pause and diagnostics.** Pause sharing from the menu or with the emergency shortcut. The app releases forwarded keys and buttons when sharing stops or the connection is lost. Select **Copy** next to an error to copy its complete text to the local clipboard.

To use clipboard sharing, select **Share Clipboard** in the menu on both computers after pairing and starting a sharing session. The menu reports whether clipboard sharing is waiting for the peer, syncing, or unsupported by the peer. Only copies made after synchronization starts are sent; content already on the clipboard is not replayed. Text and bitmap contents are sent when you copy. File copies publish a clipboard entry first and fetch the bytes during paste. A successful sync replaces the peer's existing system clipboard. Disabling the option on either computer, pausing sharing, or disconnecting stops new clipboard transfers. See the [Chinese user guide](docs/usage.md) for setup, clipboard details, screen alignment, and troubleshooting.

## Install

Get the installer for each computer from [GitHub Releases](https://github.com/channingkuo/mouse-keyboard/releases). Releases include a `SHA256SUMS.txt` file.

| Platform | Installer | Where to open the app |
| --- | --- | --- |
| macOS on Apple Silicon | `mouse-keyboard-v<version>-macos-arm64.dmg` | Drag **Mouse Keyboard** into Applications, launch it, and click the keyboard icon in the menu bar. |
| macOS on Intel | `mouse-keyboard-v<version>-macos-x86_64.dmg` | Drag **Mouse Keyboard** into Applications, launch it, and click the keyboard icon in the menu bar. |
| Windows x64 | `mouse-keyboard-v<version>-windows-x86_64-setup.exe` | Run the per-user installer, launch **Mouse Keyboard** from the Start menu, and open the keyboard icon in the system tray. |

The Swift package targets macOS 12. The minimum macOS version of each DMG comes from its packaged executable. **Open at login** is available in the installed macOS app on macOS 13 and later, and in the Windows tray menu. macOS installers are ad hoc signed and distributed without notarization. Windows installers are unsigned. The Windows installer identifies ChanningKuo as the publisher in the executable metadata and installed-app entry.

## Pair and share

1. Open Mouse Keyboard on both computers while they are on the same IPv4 LAN. The first-run menus use Simplified Chinese. Select **Language → English** in the preferences section to follow the labels below. The selection is saved.
2. Under **Role**, choose **Controller** on the computer whose keyboard and mouse you will use. Choose **Receiver** on the other computer.
3. On one computer, select **Allow pairing**. On the other, select **Scan local network**, then choose the device under **LAN Devices**. If discovery is unavailable, use **Add by IP…** and enter the other computer's IPv4 address and its pairing port if needed.
4. Compare the entire pairing code on both screens. If the codes match, select **Codes match · Approve** on both computers.
5. On the controller, select the paired computer under **Target**. On the receiver, select the paired controller under **Controller**. Set **Screen edge** and **Screen alignment** on the controller. **Proportional** maps the full edge. Top, bottom, left, or right alignment limits crossing to the overlapping part of the edge.
6. Select **Enable sharing** on both computers and close both menus. Move the controller's pointer past the configured screen edge, or press **Esc** twice within 350 ms on the controller to switch directly between the two computers. To pause sharing from the controller, press **Control + Option + Esc** on macOS or **Ctrl + Alt + Esc** on Windows.

## Permissions and connectivity

- **macOS.** Use **System permissions** to grant Accessibility on both roles and Input Monitoring on the controller. Reopen the menu to refresh permission status before trying sharing again.
- **Windows.** Use **System permissions** to open Windows Firewall settings. If discovery or pairing fails, check whether the firewall permits Mouse Keyboard on the active network.
- **Ports.** The default UDP ports are 47833 for discovery, 47834 for pairing, and 47835 for input. Both computers must use the same discovery port. Use **Change default ports…** to resolve conflicts. Choose three distinct ports between 1024 and 65535. Changing ports stops current sharing and pairing attempts and keeps saved pairings.
- **Temporary pause.** Close open Mouse Keyboard menus and edit dialogs before crossing the edge. Verify that both computers still have **Enable sharing** checked after closing the menus.

## Build and test

Run commands from the repository root.

### macOS

The app uses SwiftPM, AppKit, Network.framework, and CoreGraphics. Install Xcode or the Command Line Tools with Swift 5.9 or later. Building and packaging the macOS app requires only the Apple toolchain.

```sh
bash macos/build.sh
macos/.build/release/MouseKeyboard
```

The build script runs the native self-test. In an interactive desktop session, run `macos/.build/release/MouseKeyboard --menu-smoke` to exercise 20 menu open-and-close cycles.

### Windows

The app uses Rust and Win32. Build on Windows with the stable Rust MSVC toolchain, including rustfmt and Clippy, and the Visual Studio C++ build tools. The workspace declares Rust 1.89 as its minimum target. CI uses stable.

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
cargo run -p mouse-keyboard --release --locked
```

On an interactive Windows desktop, run `cargo run -p mouse-keyboard --release --locked -- --menu-smoke` to exercise 20 tray menu open-and-close cycles.

### Protocol and packaging

Run `bash protocol/test.sh` on a Mac with Swift and Rust installed to test pairing and input messages between the Swift and Rust implementations using loopback connections and synthetic input. `bash protocol/test_legacy.sh`, `bash protocol/test_multistream.sh`, `bash protocol/test_clipboard.sh`, and `bash protocol/test_clipboard_files.sh` cover frozen v1 compatibility, same-connection multistream cancellation, and production clipboard loopbacks for v2 and v3. Real keyboard, pointer, and clipboard behavior still needs an interactive two-computer test.

Pushes to `main` run the [build workflow](.github/workflows/build.yml), which executes the protocol and platform packaging checks without publishing a release.

Prepare [version-specific release notes](.github/release-notes/README.md) for the version in the root `Cargo.toml`. Open a pull request from `main` into `release`. Contributor pull requests require approval from the repository owner. The repository owner can merge their own release pull requests using the ruleset's pull-request bypass. After merging, the [release workflow](.github/workflows/ci.yml) runs the platform and protocol checks and publishes the macOS Apple Silicon and Intel DMGs, the Windows x64 NSIS installer, and SHA-256 checksums.

| Directory | Contents |
| --- | --- |
| [`macos/`](macos/) | Swift app and native macOS integration |
| [`windows/`](windows/) | Win32 app, Rust core, and Windows platform adapters |
| [`protocol/`](protocol/) | LAN protocol specification and interoperability tests |
| [`docs/`](docs/) | User guide, requirements, design records, and validation notes |

## License

Distributed under the [MIT License](LICENSE).

## Design acknowledgment

Mouse Keyboard draws on the design of [XxMinor/mykvm](https://github.com/XxMinor/mykvm) for LAN discovery, device pairing, and switching keyboard and mouse control at screen edges.

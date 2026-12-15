# mouse-keyboard

基于 [XxMinor/mykvm](https://github.com/XxMinor/mykvm) 逐步改造的独立键鼠共享项目。

目标：局域网通信，不增加额外硬件；macOS 使用 AppKit 系统菜单栏，Windows 使用托盘和 egui 设置窗口；手动切换 Client/Server；保留键鼠共享、配对、屏幕排列和文本/图片剪贴板。

## 当前状态

M3 已接入已配对设备间的键鼠共享。两端分别选主控端与接收端，设置共享边，两端各自开启共享，再从主控端推过对应边。首轮支持两台设备各一个主屏和单条活动控制会话。剪贴板同步将在 M4 接入。

偏好设置提供“简体中文 / English”语言选择，切换立即生效并在重启后保留；Windows 托盘菜单同步切换。

## 文档

- [文档索引](docs/README.md)
- [需求 001](docs/requirements/001-精简版键鼠共享.md)
- [技术方案 001](docs/architecture/001-托盘与egui技术方案.md)
- [已批准 Spec](docs/superpowers/specs/2026-11-22-mouse-keyboard-design.md)
- [M3 输入与屏幕审计](docs/upstream/003-M3输入与屏幕审计.md)
- [M3 实施计划](docs/superpowers/plans/2026-11-22-m3-input-sharing.md)
- [界面对齐与语言验证](docs/maintenance/005-界面对齐与语言验证.md)
- [M3 使用与验证](docs/maintenance/004-M3使用与验证.md)
- [M2 实施计划](docs/superpowers/plans/2026-11-22-m2-identity-discovery-pairing.md)
- [M2 验证、配对流程与数据恢复](docs/maintenance/003-M2验证与数据恢复.md)
- [M1 实施计划](docs/superpowers/plans/2026-11-22-m1-tray-egui.md)
- [M1 验证记录](docs/maintenance/002-M1验证记录.md)
- [上游来源与迁移记录](docs/upstream/001-来源与迁移记录.md)
- [阶段进展](.Codex/docs/progress.md)

## 结构

| 路径 | 职责 |
|---|---|
| [macos](macos/Package.swift) | 独立 SwiftPM 工程，AppKit 系统菜单、Network.framework 和 CoreGraphics |
| [windows](windows/Cargo.toml) | Rust 托盘与 egui 设置窗口，crates/core 和 crates/platform 实现通信及键鼠控制 |
| [protocol](protocol/README.md) | 局域网 v1 协议、Swift 与 Windows 核心互通测试 |

## 开发验证

### macOS 12 及以上

使用 Xcode 打开 `macos/Package.swift`，或安装 Swift 5.9 以上的 Command Line Tools 后从仓库根目录运行以下命令。Mac 构建、运行和打包均无需安装 Rust。

```sh
bash macos/build.sh
macos/.build/release/MouseKeyboard
```

菜单栏的「偏好设置」显示发现、配对和输入端口，默认依次为 UDP 47833、47834、47835。遇到红字提示可释放端口再打开菜单，或随时选择「修改默认端口…」。三个端口须互不相同，取值 1024–65535。更改后立即保存并停止当前共享和配对请求，保留已配对设备。局域网自动发现要求两端发现端口一致。

设备名称默认使用系统主机名，最多 32 个字符。旧版默认名「本机」和「Mac」会在升级后自动替换。通过「更改设备名…」手动命名后，名称不再跟随主机名变化。

点击键盘图标，在菜单内选择角色、改名和设置语言。先在一端允许配对，另一端刷新选择设备或输入 IPv4 地址和可选端口。两边核对短码后确认，主控端选择共享边缘，两端启用共享。菜单展开期间暂停输入，收起后恢复。主控端可用 Control + Option + Esc 紧急暂停。

`macos/.build/release/MouseKeyboard --menu-smoke` 在交互桌面执行 20 次菜单开关，不启动网络。打包使用 `bash packaging/macos.sh 0.3.0 "$(uname -m)"`，版本与根 Cargo.toml 保持一致。详见[原生菜单栏验收](docs/maintenance/006-原生菜单栏.md)。

新安装使用钥匙串保存私钥。旧版 Mac 从原有配置目录读取身份和配对，保留旧私钥文件。新身份恢复需要原钥匙串，仅复制 JSON 文件无法恢复。macOS 13 及以上的应用包可在菜单设置登录启动。

### Windows

Rust 最低目标版本 1.89；当前 CI 使用 stable。最低版本尚未单独验证。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```


`cargo run -p mouse-keyboard --release --locked` 无窗启动，从系统托盘打开设置或退出。关闭设置后后台继续运行。

可在交互式桌面手动运行原生生命周期 smoke：

```sh
cargo run -p mouse-keyboard --example lifecycle_smoke --release --locked
```

该程序复用生产 Host，自动注入三页打开和 20 次关闭事件后退出；实际菜单点击仍需平台操作验收。测试覆盖 app 生命周期、配置持久化以及本机 UDP/QUIC 双端配对。实机范围见 M2 验证记录。egui 依赖只存在于 Windows 应用；系统中文字体只读加载，不随程序分发。

### 跨语言验证

在同时安装 Swift 和 Rust 的 Mac 上运行 `bash protocol/test.sh`。测试使用随机本机端口、临时身份和合成输入，不访问真实键鼠。该任务独立于 Mac 安装包构建。

## 安装包与发布

[GitHub Releases](https://github.com/channingkuo/mouse-keyboard/releases) 提供 macOS Apple Silicon DMG、macOS Intel DMG 和 Windows x86_64 每用户安装 EXE。macOS 使用 ad hoc 签名，尚无 Developer ID 公证，Windows 安装包尚无 Authenticode 签名。

每次提交提高根 Cargo.toml 的 workspace 版本并同步 Cargo.lock。CI 检查推送到 main 的首父提交链版本逐次递增。Windows 四项 Rust 检查、Mac 原生自检、三份安装包及独立协议互通任务全部成功后，由推送的末尾提交创建 `v<version>` Release，附 SHA256SUMS。请逐次推送需要各自发布的版本。已有标签会导致发布失败，已发布资产保留。PR 和手动运行只生成 workflow artifacts。

应用主图标和托盘图形源于同一设计。可用 `bash scripts/make-icon.sh` 与 ImageMagick 更新生成素材。

## 来源与许可

新代码使用 MIT。上游固定参考提交为 `20e00a87615f049291b8821aafbedd7fe67e6e25`。M2 改写了配置、身份、发现和配对模块，保留上游版权与许可证，见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。本项目与原 MyKVM 使用独立身份和配置，不承诺协议互通。

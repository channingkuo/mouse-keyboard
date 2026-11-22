# mouse-keyboard

基于 [XxMinor/mykvm](https://github.com/XxMinor/mykvm) 逐步改造的独立 Rust 键鼠共享项目。

目标：局域网通信，不增加额外硬件；Windows/macOS 托盘常驻；egui 配置页面；手动切换 Client/Server；保留键鼠共享、配对、屏幕排列和文本/图片剪贴板。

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
| crates/core | 与 UI 无关的状态、会话、配置和布局 |
| crates/platform | Windows/macOS 平台适配 |
| crates/app | 托盘、egui 配置窗口及应用组装 |

## 开发验证

Rust 最低目标版本 1.89；当前 CI 使用 stable。最低版本尚未单独验证。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked
```

`cargo run -p mouse-keyboard --release --locked` 无窗启动；从菜单栏/系统托盘打开配置页或退出。macOS 使用 accessory，点菜单栏图标展开或收起设置面板，按 Escape 或切到其他应用也会收起。Windows 从系统托盘打开设置窗。收起或关闭设置后后台继续运行。

可在交互式桌面手动运行原生生命周期 smoke：

```sh
cargo run -p mouse-keyboard --example lifecycle_smoke --release --locked
```

该程序复用生产 Host，自动注入三页打开和 20 次关闭事件后退出；实际菜单点击仍需平台操作验收。测试覆盖 app 生命周期、配置持久化以及本机 UDP/QUIC 双端配对。实机范围见 M2 验证记录。GUI 依赖只存在于 app；系统中文字体只读加载，不随程序分发。

## 安装包与发布

[GitHub Releases](https://github.com/channingkuo/mouse-keyboard/releases) 提供 macOS Apple Silicon DMG、macOS Intel DMG 和 Windows x86_64 每用户安装 EXE。macOS 使用 ad hoc 签名，尚无 Developer ID 公证，Windows 安装包尚无 Authenticode 签名。

每次提交提高根 Cargo.toml 的 workspace 版本并同步 Cargo.lock。CI 检查推送到 main 的首父提交链版本逐次递增。三个目标全部通过四项检查和打包后，由推送的末尾提交创建 `v<version>` Release，附 SHA256SUMS。请逐次推送需要各自发布的版本。已有标签会导致发布失败，已发布资产保留。PR 和手动运行只生成 workflow artifacts。

应用主图标和托盘图形源于同一设计。可用 `bash scripts/make-icon.sh` 与 ImageMagick 更新生成素材。

## 来源与许可

新代码使用 MIT。上游固定参考提交为 `20e00a87615f049291b8821aafbedd7fe67e6e25`。M2 改写了配置、身份、发现和配对模块，保留上游版权与许可证，见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。本项目与原 MyKVM 使用独立身份和配置，不承诺协议互通。

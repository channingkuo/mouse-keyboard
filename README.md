# mouse-keyboard

基于 [XxMinor/mykvm](https://github.com/XxMinor/mykvm) 逐步改造的独立 Rust 键鼠共享项目。

目标：局域网通信，不增加额外硬件；Windows/macOS 托盘常驻；egui 配置页面；手动切换 Client/Server；保留键鼠共享、配对、屏幕排列和文本/图片剪贴板。

## 当前状态

M1：已实现无窗启动、原生托盘菜单和三页 egui 配置窗口；关闭配置页后继续后台运行。macOS 已验证真实菜单与关闭按钮连续 20 次开关和最小化恢复。**目前没有网络、配对或键鼠共享功能，配置页为明确标注的界面预览，功能操作暂不可用。** Windows 实机交互与休眠恢复尚未验证；完整证据见 M1 验证记录。

## 文档

- [文档索引](docs/README.md)
- [需求 001](docs/requirements/001-精简版键鼠共享.md)
- [技术方案 001](docs/architecture/001-托盘与egui技术方案.md)
- [已批准 Spec](docs/superpowers/specs/2026-11-22-mouse-keyboard-design.md)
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

`cargo run -p mouse-keyboard --release --locked` 无窗启动；从菜单栏/系统托盘打开配置页或退出。macOS 使用 accessory，不占 Dock；Windows 构建不创建控制台。三项配置入口复用同一窗口，关闭仅隐藏。

可在交互式桌面手动运行原生生命周期 smoke：

```sh
cargo run -p mouse-keyboard --example lifecycle_smoke --release --locked
```

该程序复用生产 Host，自动注入三页打开和 20 次关闭事件后退出；实际菜单点击仍需平台操作验收。12 项行为测试覆盖 app 生命周期，不代表输入共享通过测试。GUI 依赖只存在于 app；系统中文字体只读加载，不随程序分发。

## 来源与许可

新代码使用 MIT。上游固定参考提交为 `20e00a87615f049291b8821aafbedd7fe67e6e25`。当前尚未导入上游产品代码；后续迁移需保留原版权与许可证，见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。本项目与原 MyKVM 使用独立身份和配置，不承诺协议互通。

# mouse-keyboard

基于 [XxMinor/mykvm](https://github.com/XxMinor/mykvm) 逐步改造的独立 Rust 键鼠共享项目。

目标：局域网通信，不增加额外硬件；Windows/macOS 托盘常驻；egui 配置页面；手动切换 Client/Server；保留键鼠共享、配对、屏幕排列和文本/图片剪贴板。

## 当前状态

M0：设计已批准，独立 workspace 与 CI 骨架初始化。**目前没有托盘、egui、网络通信或输入共享功能，不是可用的 KVM 软件。** 下一阶段验证双平台托盘与配置窗口生命周期，再逐模块迁移上游核心。

## 文档

- [文档索引](docs/README.md)
- [需求 001](docs/requirements/001-精简版键鼠共享.md)
- [技术方案 001](docs/architecture/001-托盘与egui技术方案.md)
- [已批准 Spec](docs/superpowers/specs/2026-11-22-mouse-keyboard-design.md)
- [M0 初始化计划](docs/superpowers/plans/2026-11-22-m0-initialization.md)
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

`cargo run -p mouse-keyboard` 当前仅输出初始化提示并退出。现阶段没有行为测试；test 命令验证测试/文档构建链路，不代表共享行为通过测试。

## 来源与许可

新代码使用 MIT。上游固定参考提交为 `20e00a87615f049291b8821aafbedd7fe67e6e25`。当前尚未导入上游产品代码；后续迁移需保留原版权与许可证，见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。本项目与原 MyKVM 使用独立身份和配置，不承诺协议互通。

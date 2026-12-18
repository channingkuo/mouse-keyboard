# AGENTS.md — mouse-keyboard

## 项目信息

**目标**　在同一局域网内，用一套键鼠控制两台 macOS 或 Windows 电脑，并通过屏幕边缘切换控制。

**技术栈**　macOS 使用 SwiftPM、AppKit、Network.framework、CoreGraphics。Windows 使用 Rust 2021、Cargo workspace 和 Win32。

**初始化**　2026-11-22。

## 快速命令

从仓库根目录执行。

```bash
# macOS 构建、自检与启动
bash macos/build.sh
macos/.build/release/MouseKeyboard

# Windows Rust 工作区四项检查
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --release --locked

# 在 Windows 交互桌面启动
cargo run -p mouse-keyboard --release --locked

# 在装有 Swift 和 Rust 的 Mac 上验证两端协议互通
bash protocol/test.sh
```

## 架构概览

| 路径 | 职责 |
| --- | --- |
| `macos/` | 独立 Swift 应用，负责菜单栏、权限、设备身份、会话与键鼠控制。 |
| `windows/src/` | Win32 托盘、编辑对话框与运行时组装。 |
| `windows/crates/core/` | 配置、设备发现、配对、共享会话和输入路由。 |
| `windows/crates/platform/` | 实现 core 定义的输入捕获、注入及平台边界。 |
| `protocol/` | 两端共用的局域网 v1 协议和互通测试。 |

## 项目特有规范

- 默认中文沟通。源码注释和 Rust 文档注释使用英文。
- 修改功能前先读[需求 001](docs/requirements/001-精简版键鼠共享.md)、[已批准设计](docs/superpowers/specs/2026-11-22-mouse-keyboard-design.md)及当前进度。按 M0–M5 的阶段目标实施，阶段结束记录 checkpoint 和决策原因。
- Windows core 保持独立于 UI 和平台实现。platform 实现 core 的接口，app 负责组装。两端协议变更须同步更新并运行互通测试。
- 首版通信使用局域网，产品范围限于软件实现，沿用现有通信后端。
- 新行为先明确验收条件和必要测试。提交前运行 README 中的四项 Rust 检查及受影响端的检查。分别记录 CI 编译、回环测试与实机验证结果。
- GitHub 命令显式指定 `channingkuo/mouse-keyboard`，推送显式指定 `origin`。
- 提交使用 Conventional Commits。提交信息中不要添加 AI 协助者信息，例如 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。每次发布新版本时提高根 `Cargo.toml` 的 workspace 版本并同步 `Cargo.lock`。不是每次提交时提高根 `Cargo.toml` 的 workspace 版本并同步 `Cargo.lock`。
- 如果所有改动都不涉及源代码、不改变任何功能，提交信息中附加 `[skip ci]`，避免触发 GitHub Actions。
- 发布前按 [v0.3.3](https://github.com/channingkuo/mouse-keyboard/releases/tag/v0.3.3) 的结构准备[版本说明](.github/release-notes/README.md)，写明功能与修复的具体影响，注明贡献者并链接相关 PR 或 Issue。准备完毕后将 `main` 的待发布内容通过 PR 合并到受保护的 `release` 分支，沿用已准备的版本号。发布工作流在合并后验证、打包和发布。
- 项目当前无需 Node。新增 Node 工具时使用 pnpm。

全局规范见 `~/.Codex/AGENTS.md`。

## Memory 位置

- 当前快照 [`.Codex/docs/progress.md`](.Codex/docs/progress.md)
- 工作日志 [`.Codex/docs/memory/`](.Codex/docs/memory/)，按 `YYYY-MM-DD.md` 记录。
- 复盘记录使用 `.Codex/docs/postmortem/`。

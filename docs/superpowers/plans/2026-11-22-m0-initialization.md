# M0 Project Initialization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 初始化已批准的独立 Rust 工程，通过 gh 创建 private 仓库并推送可验证的首个提交。

**Architecture:** 单进程 app 组装 framework-independent core 和平台适配。M0 只建立 workspace，不引入 GUI、输入捕获或通信依赖；后续 M1–M5 按技术方案分阶段制定实现计划。

**Tech Stack:** Rust 2021、Cargo workspace、Git、gh、GitHub Actions。

**Spec:** [已批准设计](../specs/2026-11-22-mouse-keyboard-design.md)

## Global Constraints

- 使用局域网通信，不增加额外硬件。
- Windows/macOS；托盘常驻 + egui 配置页；手动切换 Client/Server。
- 保留键鼠共享、设备配对、屏幕排列、文本/图片剪贴板；M0 不实现这些行为。
- GitHub 仓库 channingkuo/mouse-keyboard 为 private，保留独立历史，不修改上游。
- Rust 最低目标版本 1.89，edition 2021；当前本机/CI stable 检查不替代 MSRV 验证。

## Review Focus

- 与上游同装：独立配置和应用身份由 M2 测试约束，M0 禁止复制上游运行时配置。
- 无窗常驻与重开：由 M1 实机验证，M0 不假冒可用 UI。
- 按住键时切角色/断线：由 M3 状态机和 watchdog 测试约束。
- 未配对与身份变化：由 M2 授权测试约束，M0 不迁移未审计协议。
- 多 Client 剪贴板路由：由 M4 会话切换/去环测试约束。

---

### Task 1: 确认设计与来源

**Files:** docs/requirements/001-精简版键鼠共享.md、docs/architecture/001-托盘与egui技术方案.md、docs/superpowers/specs/2026-11-22-mouse-keyboard-design.md、docs/upstream/001-来源与迁移记录.md、LICENSE、THIRD_PARTY_NOTICES.md。

**Interfaces:** 输入为用户批准的 spec、局域网和 private 决定；输出为已批准文档与固定 upstream commit。后续任务只引用该 spec，不扩展产品范围。

- [x] 标记 2026-11-22 批准，记录局域网和 private 选择，保留性能/平台未验证事项。
- [x] 保留上游 MIT 原文与固定来源，明确 M0 无上游代码导入。
- [x] 验证需求九章顺序、Markdown 相对链接和每个 docs 子目录 README 索引。

### Task 2: 建立最小 workspace

**Files:** Cargo.toml、Cargo.lock、crates/{core,platform,app}/Cargo.toml 与 src/{lib.rs,main.rs}、.gitignore、AGENTS.md、README.md。

**Interfaces:** crate 名为 mouse-keyboard-core、mouse-keyboard-platform、mouse-keyboard；core 无 UI 依赖；platform 依赖 core；app 依赖两者。M0 不定义或伪造运行时 API。

- [x] 建立三个成员与 workspace package 元数据，不添加未使用的外部依赖。
- [x] app main 只提示初始化并退出；源码明确未实现，Windows release 隐藏控制台。
- [x] 生成锁文件，cargo metadata --no-deps --format-version 1 核对成员和路径依赖。
- [x] 运行 cargo fmt --all --check、cargo clippy --workspace --all-targets --locked -- -D warnings、cargo test --workspace --locked、cargo build --workspace --release --locked。
- [x] 明确当前为零行为测试，不为占位代码添加镜像测试；新增实际行为时再走失败测试→实现→通过循环。

### Task 3: 验证与 CI

**Files:** .github/workflows/ci.yml、docs/maintenance/001-M0验证记录.md。

**Interfaces:** CI 接收 push/PR/manual，macos-latest 与 windows-latest 各执行四项检查；无发布和写仓库权限。

- [x] 编写双平台只读 CI；记录本机系统、工具版本与实际检查结果。
- [x] 用 git diff --check 检查格式，重复执行文档链接/索引校验。
- [x] 把 CI 和实机结果分开记录；尚未跑的 Windows/macOS GUI 测试不得写成通过。

### Task 4: 独立 Git 与 private remote

**Files:** .git/config（本地）、.Codex/docs/progress.md、.Codex/docs/memory/2026-11-22.md。

**Interfaces:** origin=https://github.com/channingkuo/mouse-keyboard.git；upstream=https://github.com/XxMinor/mykvm.git，仅 origin 用于推送。

- [ ] git init -b main；设置独立 upstream 只读抓取来源，不从上游创建本项目历史。
- [ ] 完成检查后创建 Conventional Commit：chore: 初始化 mouse-keyboard 独立工程。
- [ ] gh repo create channingkuo/mouse-keyboard --private --source=. --remote=origin --push。
- [ ] gh repo view --json url,visibility 验证 PRIVATE；对照本地 HEAD 与远端 main SHA。
- [ ] 查看首个 CI 直至完成，失败则修复初始化问题；保存 checkpoint，后续阶段保持未实现状态。

## 后续交接

M0 完成后停在独立工程基线。下一步先编写 M1 托盘/egui 技术验证计划，覆盖无窗启动、焦点暂停、主线程事件循环、连续开关 20 次与双平台构建，随后实现。M2–M5 的接口在迁移审计后制定，避免现在锁死未经验证的协议和平台 API。

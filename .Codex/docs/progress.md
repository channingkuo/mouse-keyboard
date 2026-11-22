# Progress — mouse-keyboard

最后更新：2026-11-22。

## 当前状态

M0 已完成：独立 Rust workspace、文档、private GitHub 仓库已建立并推送，Windows/macOS CI 通过。

## 已完成

- 用户确认局域网、不增加额外硬件和 private 仓库。
- core/platform/app 三个成员，仅初始化占位，无上游产品代码导入。
- 本机 format、clippy、test、release 构建及初始化提示验证通过；test 为 0 行为测试。

## 远端与验证

- 仓库：https://github.com/channingkuo/mouse-keyboard（PRIVATE）。
- 初始化代码提交：abca390f016a0859d3947905bd44738c85a860fe。
- CI：https://github.com/channingkuo/mouse-keyboard/actions/runs/44989026393（Windows/macOS 均成功）。
- 文档审查通过，无重要问题。

## 进行中

M1 实施中：实施计划和窗口生命周期已实现，4 项行为测试通过；待托盘/GUI 集成与实机验证。

## 待办

- M1：先制定托盘/egui 生命周期验证计划，再实现无窗启动、配置页开关与双平台构建。
- M2–M5：按已批准技术方案迁移配对、输入、布局、剪贴板并完成实机矩阵。

## 风险与限制

- GUI、输入和通信均未实现，不能作为可用 KVM 使用。
- 双平台 CI 不代替真实设备组合测试；平台基线、性能与签名仍需验证。

# Progress — mouse-keyboard

最后更新：2026-11-22。

## 当前状态

M1 本轮实现、本机验证与双平台 CI 已完成并推送；Windows 实机/最低系统/休眠等验收保留待办，不宣称全部平台验收完成。

## 已完成

- M0 独立 workspace、private GitHub 仓库与 Windows/macOS CI。
- M1 实施计划、原生托盘、无窗启动、三页 egui 配置壳、关闭隐藏与退出。
- 外层 winit 管理托盘和退出，首次 Open 才创建窗口；重开不依赖隐藏 HWND 的 WM_PAINT。
- 12 项行为测试、README 四项检查、原生 smoke 20 次关开与退出。
- macOS 真实菜单/关闭按钮 20 次循环、同一窗口复用、最小化恢复、accessory 无 Dock、真实菜单退出。
- 独立审查的四项 Important 已修正；完整单实例关窗 CPU/RSS 基线已记录。

## 远端与验证

- 仓库：https://github.com/channingkuo/mouse-keyboard（PRIVATE）。
- 生命周期提交：96c7253；托盘/窗口实现：2fe0770。
- 实现 CI：https://github.com/channingkuo/mouse-keyboard/actions/runs/44990802620（Windows/macOS 均通过）。
- 详细证据：docs/maintenance/002-M1验证记录.md。

## 进行中

无代码工作；最终文档 checkpoint 随本轮提交推送。

## 待办

- M1：Windows 实机菜单/隐窗唤醒/Explorer 重启/退出、Intel Mac、最低系统、休眠恢复和完整中文字形视觉验收。
- M2：配置、身份、发现与配对迁移审计及独立 runtime。
- M3–M5：按已批准设计迁移输入、布局、剪贴板并完成实机矩阵。

## 风险与限制

- M1 仅界面预览；角色/共享等功能禁用，不能作为可用 KVM。
- CI 编译不能替代平台交互；MSRV、最低 OS、签名/安装包仍未验证。
- 共享实现后需重新验证焦点暂停、关窗不重建会话及资源指标。

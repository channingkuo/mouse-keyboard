# 007 — Windows 界面按 macOS 版重制

日期：2026-12-15。范围：Windows 托盘界面与编辑对话框按 `macos/Sources/SharingMenu.swift` 逐项重制。

## 决策与实现

- 界面形态沿用原生托盘菜单：macOS 用 `NSMenu`，Windows 用 `TrackPopupMenuEx`，两边逐行对应，不引入第二套窗口界面。
- 托盘图标改为设备无关光栅器绘制，替代原系统的蓝色 `i` 与黄色叹号。三态与 SF Symbol 一一对应：空闲=镂空键盘（`keyboard`），共享中=实心键盘（`keyboard.fill`），需注意=感叹号圆（`exclamationmark.circle`）。再注意的判定条件与 macOS 一致：存在错误、端口冲突、配对比较阶段或共享失败。字形在 32 单位坐标系内定义，按 `SM_CXSMICON` 尺寸 4×4 超采样渲染，直出预乘 BGRA；亮/暗任务栏由 `AppsUseLightTheme` 决定笔画颜色，相当于 macOS 的 template image 自适应。
- 光栅器放在不依赖 Win32 的 `windows/src/glyph.rs`，因此几何与测试在 macOS 主机上即可运行，不必等 Windows 实机。
- 「系统权限」子菜单补右侧状态与勾选：标题显示 `系统权限 · 已开启/已关闭`，行内为 `Windows 防火墙 · 已开启/已关闭`，点击打开 Windows 防火墙设置。Windows 没有辅助功能/输入监控这类逐应用授权，因此只读取域/专用/公用三个 profile 的 `EnableFirewall`，任一被显式关闭即视为关闭，读取失败按系统默认（开启）处理。
- 编辑对话框改为运行时构建的对话框模板（名称、按 IP 添加、端口三项）。与 macOS 的 `NSAlert` 对齐：标签列、端口说明文字、行内红色错误、校验失败不关闭对话框并聚焦出错字段、按钮文字随语言切换。原先校验失败弹 MessageBox 并关闭对话框的行为取消。
- 主屏尺寸按逻辑点显示（物理像素 ÷ 系统缩放），与 macOS `CGDisplayBounds` 的口径一致；采集与注入仍使用设备像素，未改输入映射。
- 模块按 macOS 结构重排：`desktop.rs`（事件循环）、`menu.rs`（populate/connections/preferences）、`editor.rs`（编辑器）、`icon.rs`（三态图标）、`permissions.rs`、`registry.rs`、`glyph.rs`。旧 `tray.rs`、`dialog.rs` 与 `dialog.rc` 删除，`build.rs` 只保留图标资源。

## 与 macOS 的已知差异

- 退出项没有快捷键标注：托盘弹出菜单不处理加速键，标注 `Ctrl+Q` 会造成“显示但不生效”，故不显示。
- 急救暂停提示为 `Ctrl+Alt+Esc`（macOS 为 `⌃⌥⎋`），实际拦截由 core 的捕获路由实现，两端共用。
- core 的部分诊断文案只有中文，对话框行内会原样显示；已由应用侧本地化的校验（端口、IPv4、名称长度）中英文均可。

## 验证

README 四项检查（macOS 主机）通过：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`、`cargo build --workspace --release --locked`。

- 应用侧新增 6 项图标测试：位图尺寸与覆盖率、预乘 BGRA 通道顺序、镂空外壳内部为空、实心外壳键位镂空、感叹号环与竖点几何、左右对称。
- core 新增 3 项 `Screen::logical_size` 测试：100% 不变、150%/200% 整除、0 值兜底。
- 全 workspace 合计 26 项测试通过（应用 6，core 20；core 另 1 项忽略）。

Windows 代码在本机无法直接编译：`mouse-keyboard-core` 依赖的 `ring` 需要 Windows SDK 头文件，本机无 mingw/VC 工具链。为取得真实类型检查，本轮用临时桩 crate（同名 `mouse-keyboard-core` / `mouse-keyboard-platform`，只保留界面用到的公开类型）承载 `windows/src` 副本，对 `x86_64-pc-windows-msvc` 执行 `cargo check` 与 `cargo clippy -D warnings`，全部通过。该桩仅用于本机验证，未进入仓库。

## 验收限制

本轮未在 Windows 实机上运行：三态图标在亮/暗任务栏的实际观感、运行时对话框模板的排版（对话框单位换算、Tab 顺序、Enter/Esc）、托盘菜单新增状态行都需要实机确认。Windows CI 编译通过只证明类型与 lint，不证明界面正确。`--menu-smoke` 连续 20 次开关菜单仍需在 Windows 交互桌面执行。

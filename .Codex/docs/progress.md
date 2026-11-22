# Progress — mouse-keyboard

最后更新：2026-11-22。

## 当前状态

M3 已接入 M2 的配对与后台 runtime，本机验证已通过。三平台安装包由 GitHub Actions 测试、构建并发布。实机范围见 [M3 使用与验证](../../docs/maintenance/004-M3使用与验证.md)。

## 已完成

- M0–M2 独立 workspace、托盘生命周期、配置与设备身份、局域网发现、双端确认配对。
- 安装包与图标由 0.1.1 发布验证，涵盖 Apple Silicon DMG、Intel DMG、Windows x86_64 EXE 和 SHA256SUMS.txt。
- M3 审计固定版上游后逐模块引入 macOS/Windows 捕获与注入、主屏边缘切换、已配对设备选择和断线释放。
- macOS 菜单栏图标直接展开 egui 设置面板，支持图标与 Escape 收起，运行时继续常驻。Windows 保留系统托盘设置入口。
- 本机 26 项测试通过。macOS 原生面板实测以及 Quartz 事件监听和可恢复指针移动实测通过。

- 界面对齐与中英文语言偏好已实现；31 项测试、四项检查及原生 20 次开关 smoke 通过，原生截图与 Windows 验收待补。见 [界面验证](../../docs/maintenance/005-界面对齐与语言验证.md)。

## 决策

- 输入共享需要两端主动启用，并使用 M2 固定的设备 ID 与证书指纹。配对与输入共享使用独立 QUIC 端点。
- 有序传输保留按键与按钮状态。收包超时、暂停、取消配对或配置聚焦时撤销控制并释放输入，注入失败时重试释放。
- 发布从根 Cargo.toml 读取版本，main 的每个提交递增版本并由 CI 检查。已有标签与 Release 保留。

## 待办

- 物理双机局域网、Windows 桌面、混合 DPI、最低系统及休眠恢复实测。
- M4–M5 按设计迁移剪贴板、补齐实机矩阵与交付。

远端为 private 的 channingkuo/mouse-keyboard。所有 gh 仓库操作显式指定该仓库，推送显式指定 origin。

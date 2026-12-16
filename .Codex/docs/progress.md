# Progress — mouse-keyboard

最后更新：2026-12-16（0.4.5 安装信息与双端菜单仓库入口）。

## 当前状态

0.3.0 本地候选版。用户要求 Mac 完全移除 Rust，macos/ 现为纯 SwiftPM 应用。Windows 的 Rust 工程保留在 windows/。两端按 protocol/ 中的 v1 规范通信，独立协议测试用于防止各自演进造成不兼容。旧版 egui 和过渡桥接记录已被本次决策取代。

本机 Swift 自检、菜单 20 次开关、Swift 双端及 Swift 和 Windows Rust 核心双向回环、16 项核心测试与 Windows x64 目标 Clippy 通过。ARM 和 Intel 镜像校验通过。本地 Intel 包最低 macOS 13，尚未运行。Windows 安装包、双机键鼠和权限实测待验收。见[原生菜单栏](../../docs/maintenance/006-原生菜单栏.md)。

## 已完成

- 2026-12-16 安装信息和菜单 checkpoint。Windows 安装注册项和 EXE 属性显示发布者 ChanningKuo，并在 CI 静默安装时核对版本及发布者。macOS 使用 Finder 支持的版权字段和应用包版本。双端把作者和版本放在退出项上方。macOS 错误行的复制按钮随原生菜单宽度调整位置，保持右侧边距。Swift 自检、20 次菜单循环、ARM64 DMG 及包内字段、Rust 四项检查和 Swift/Rust 回环通过。当前 Mac 缺少 MSVC SDK 头文件，Windows 安装和桌面显示待验证。

- 2026-12-16 版本 0.4.5 checkpoint。双端将版本与作者行设为仓库入口，使用系统默认浏览器打开项目 GitHub 页面。保留单行布局，用户可以从版本信息直接找到对应源码与发布记录。Rust 四项检查及协议回环通过。Windows 安装注册项和 EXE 版本资源由发布 CI 的静默安装测试校验，Windows 桌面点击待实机验证。

- 2026-12-16 双击 Esc 切换 checkpoint（[#5](https://github.com/channingkuo/mouse-keyboard/issues/5)）。macOS 与 Windows 控制端在会话开放时识别 350 毫秒内的两次独立按下，光标落在目标主屏中央，以绕过边缘和布局对齐的限制。第一下保留正常 Esc 行为，触发切换的第二下及对应释放由控制端接管。复用原有输入会话和释放逻辑，局域网协议保持兼容。候选版本 0.4.4，双机实机验收待完成。

- 2026-12-16 局域网设备菜单 checkpoint（[#6](https://github.com/channingkuo/mouse-keyboard/issues/6)）。双端将未配对设备收进同一个子菜单，主菜单中的刷新和按 IP 添加保持可用。沿用现有配对命令和角色限制，列表为空时将子菜单置灰。macOS 发布构建、自检、原生菜单中英文回归及 20 次开关、Rust 四项检查、Windows x64 目标 Clippy 和协议回环通过。Windows 桌面及物理双机配对待实测。

- 2026-12-16 Windows 错误菜单 checkpoint（[#4](https://github.com/channingkuo/mouse-keyboard/issues/4)）。菜单使用 280 个逻辑像素作为宽度基准，端口行使用紧凑小字号。错误行按 Win32 菜单字体测量并在第三行末尾省略，选择右侧「复制」可将该行的完整原文写入 Windows 剪贴板。保留原生菜单命令分发，键盘也能激活复制。Rust 四项检查和 Windows x64 目标 Clippy 通过。新增换行测试覆盖短文、恰好三行、显式换行、无空格长文和 UTF-16 代理对。Windows 实机未验证菜单外观和剪贴板。

- 2026-12-16 macOS 菜单错误显示 checkpoint（[#4](https://github.com/channingkuo/mouse-keyboard/issues/4)）。顶部菜单以 280 pt 为基础宽度，端口行采用紧凑间距和系统小字号，避免端口信息撑宽菜单。错误使用定宽原生视图，预览最多三行，超出部分使用 `...`，复制按钮使用对应的原始错误文本。会话详情明确区分设备名和错误，覆盖接收端监听状态下的断线错误。示例截图实测宽 280 pt。Swift 发布构建、自检、原生菜单 20 次开关、错误行布局及隔离剪贴板复制检查、Rust 四项检查及协议回环通过。未手动点击实机菜单。

- 2026-12-15 M3 光标切换 checkpoint（[#2](https://github.com/channingkuo/mouse-keyboard/issues/2)）。Mac 主控切出时先冻结并隐藏光标，返回前先定位到本机屏幕内，恢复鼠标跟随并显示。暂停、断线和退出共用恢复逻辑。后台探针确认 Quartz 可返回隐藏成功但光标仍可见，因此运行时解析 WindowServer 的后台光标控制接口，并配对每次隐藏与显示。保留默认跨屏落点按边长比例映射，四方向自检覆盖不同屏幕尺寸和接收屏内相对位移。macOS 生产构建和自检、后台隐藏与返回/停止探针、Rust 四项检查、双向 Swift/Rust 及 Swift 双端协议回环通过。Mac 与 Windows 双机联动待实测。

- 2026-12-15 Windows CI 配对端口修复。Windows runner 的语言持久化测试在启用配对时报 UDP 10048。测试运行时原先在改名、切角色或取消配对时释放系统分配的临时端口，随后按旧端口号重新绑定。测试运行时现在保留已绑定的端口，直到退出或显式改配对端口，避免并行测试抢占。回归用例在旧实现失败；修复后 macOS 本机 Rust 四项检查及 5 轮运行时测试通过。Windows CI 待复验。

- 2026-12-15 文档 checkpoint。README 改为全英文，按两端当前原生菜单和局域网 v1 协议编写，方便用户对照实际界面操作。按初始化模板重建 AGENTS.md，集中记录架构、检查命令与发布约定。移除来源审计文档及实现注释中的来源说明，版权声明统一随 LICENSE 分发。 Markdown 链接、Rust 四项检查（26 项测试）、Swift 自检、双向协议回环及 Apple Silicon DMG 许可证校验通过。Windows 安装脚本文件引用已静态核对，未运行 Windows 安装器。

- 修正 0.3.5 的 macOS 主控切换时序。进入 Windows 时先把 Mac 光标冻结在共享边，再发送移动；返回时先定位到 Mac 边内，再恢复本机鼠标。原先的绑定参数写反，进入时 Mac 光标仍能移动，且会先跳到中央。Swift 四向切换自检、双向协议回环（含完整点击）、Rust 四项开发检查通过。后台进程在当前 Mac 上解除和恢复光标绑定均返回成功。实际双机点击仍待验证。

- 修复 mac 主控端推过共享边即被弹回：停靠指针改回旧实现的带标记合成事件，返回判定补 250 点跳跃门限。见 [008](../../docs/maintenance/008-跨屏边缘回弹修复.md)。

- Windows 托盘界面按 macOS `SharingMenu` 逐项重制（0.3.3）：三态键盘图标改为设备无关光栅绘制，系统权限子菜单补状态与勾选，编辑对话框改为运行时模板并支持行内错误，主屏尺寸改按逻辑点显示。见 [007](../../docs/maintenance/007-Windows界面按mac版重制.md)。

- M0–M2 独立 workspace、托盘生命周期、配置与设备身份、局域网发现、双端确认配对。
- 安装包与图标由 0.1.1 发布验证，涵盖 Apple Silicon DMG、Intel DMG、Windows x86_64 EXE 和 SHA256SUMS.txt。
- M3 实现 macOS/Windows 捕获与注入、主屏边缘切换、已配对设备选择和断线释放。
- macOS 菜单栏图标直接展开 egui 设置面板，支持图标与 Escape 收起，运行时继续常驻。Windows 保留系统托盘设置入口。
- 本机 26 项测试通过。macOS 原生面板实测以及 Quartz 事件监听和可恢复指针移动实测通过。

- 界面对齐与中英文语言偏好已实现；31 项测试、四项检查及原生 20 次开关 smoke 通过，原生截图与 Windows 验收待补。见 [界面验证](../../docs/maintenance/005-界面对齐与语言验证.md)。

## 决策

- 输入共享需要两端主动启用，并使用 M2 固定的设备 ID 与证书指纹。配对与输入共享使用独立 QUIC 端点。
- 有序传输保留按键与按钮状态。收包超时、暂停、取消配对或配置聚焦时撤销控制并释放输入，注入失败时重试释放。
- 发布从根 Cargo.toml 读取版本，main 的每个提交递增版本并由 CI 检查。已有标签与 Release 保留。

## 待办

- 双机实机验收修复后的跨屏：四方向推过边界、按住按钮拖拽跨屏、快速甩动。
- Windows 实机验收：三态图标在亮/暗任务栏观感、运行时对话框排版与 Tab 顺序、托盘菜单新状态行、`--menu-smoke` 20 次开关。
- 物理双机局域网、Windows 桌面、混合 DPI、最低系统及休眠恢复实测。
- M4–M5 按设计实现剪贴板、补齐实机矩阵与交付。

远端为 private 的 channingkuo/mouse-keyboard。所有 gh 仓库操作显式指定该仓库，推送显式指定 origin。

# Progress — mouse-keyboard

最后更新：2026-12-25（#16 Windows 检查更新）。

## 当前状态

当前工作区版本为 0.5.5。macOS 使用独立的 SwiftPM 应用和 AppKit 菜单栏，Windows 使用 Rust 和 Win32 托盘。两端兼容 protocol/ 中的 v1 键鼠协议，并通过已认证的能力声明启用 v2 剪贴板。旧版 egui 和过渡桥接记录保留作历史参考。

0.3.0 原生菜单栏改造的验证结果见[原生菜单栏](../../docs/maintenance/006-原生菜单栏.md)。后续版本的验证结果见下方各阶段记录。

## 已完成

- 2026-12-25 [#16](https://github.com/channingkuo/mouse-keyboard/issues/16) Windows 检查更新 checkpoint。用户确认 macOS 实机更新通过，在 Windows 托盘检查更新时遇到 WinHTTP 12002 超时。Windows 在 GitHub API 超时或返回 403/429 时改由同一仓库的公开发布页重定向获取稳定版本，随后按签名清单校验并下载安装包。失败提示保留具体环节，便于区分版本查询与资产下载。已核实公开入口返回 v0.5.5 重定向，本机 Rust 四项检查及 Windows x64 交叉 Clippy 通过。原 Windows 机器的超时环节及端到端升级待复测。

- 2026-12-21 [#15](https://github.com/channingkuo/mouse-keyboard/issues/15) 文件剪贴板吞吐 checkpoint。双端移除每方向 16 MiB/s 固定等待，沿用 v3 的 256 KiB 范围帧，在一个批次内预发最多 8 个请求，避免逐块等待往返；v3 的 QUIC 流／连接接收窗口设为 2／8 MiB，Quinn 文件流低于控制流优先级。Release 生产回环首次复制测得 Rust→Swift WebDAV 153–169 MiB/s、Swift→Rust core 222–234 MiB/s。当前及旧版 Swift 均复现挂载卷用 `FileManager.copyItem` 复制 32 MiB + 1 B 后得到 33 MiB 副本。双机网络、原生 Windows/Finder、带负载的输入 P95 和非整块文件待实测。测量路径与目标见[协议说明](../../protocol/README.md#局域网吞吐与输入响应)。

- 2026-12-21 [#16](https://github.com/channingkuo/mouse-keyboard/issues/16) 一键更新实现 checkpoint。发布 CI 生成并签署包含三种安装包名称、大小和 SHA-256 的同一份清单，双端内置同一项目公钥。安装交给独立更新进程，确保旧进程已清理共享会话，并在新版初始化成功前保留旧文件。macOS 同卷交换应用包，Windows 用 NSIS 静默暂存后替换已安装文件。Rust 四项检查、46 项本机测试、Windows x64 交叉 Clippy、Swift 自检和协议回环通过。macOS Apple Silicon 用临时签名 DMG 实测替换成功、DMG 缺少应用和新版启动即退出，失败后核对旧版文件及版本。Windows 原生桌面、Intel Mac 和最低 macOS 仍待验收，正式发布前需配置 GitHub Actions 项目签名密钥。

- 2026-12-19 [#14](https://github.com/channingkuo/mouse-keyboard/issues/14) macOS 正式接入阶段 checkpoint。使用仅监听回环地址的只读 WebDAV 卷，Finder 原生复制控制目标和取消。独立处理 WebDAV 元数据，避免 AppKit 在写剪贴板时同步检查文件 URL 而阻塞同一个线程。正文沿用 v3，重叠范围共用对齐块和每批次稀疏缓存。最后一个读连接中止时关闭相应 v3 流，Rust 源端停止，剪贴板条目仍可重新粘贴。在真实 Finder 和生产 Swift/Rust 回环中用 512 MiB 文件验证停止、目标清理和逐字节重贴。Rust 四项、Windows 交叉 Clippy 和 Swift/Rust 双向回环通过。真实 Windows 机器与 macOS 12 桌面仍待实测。

- 2026-12-19 [#14](https://github.com/channingkuo/mouse-keyboard/issues/14) macOS 第二轮原型 checkpoint。用只读回环 WebDAV 卷将文件 URL 发给 Finder，桥接和合成数据源独立运行。macOS 27.0.1 用 ⌘V 显示原生复制进度。点击停止后目标目录为空，主请求在发送 17039360 / 134217728 字节时中止，桥接和数据源在同一毫秒记录退出。用原剪贴板重贴并核对 SHA-256 通过。选用可关闭的文件系统读取来传递取消，避免 File Provider 在 Finder 停止后继续物化文件。正式接入需合并重叠范围并复用 v3 批次，真实 Windows 双机验证待完成。复测见 [WebDAV 原型](../../scripts/clipboard-file-probe/README.md)。

- 2026-12-19 [#14](https://github.com/channingkuo/mouse-keyboard/issues/14) 阶段 checkpoint。Windows 虚拟文件描述符请求 Shell 进度，OLE 异步操作在取消时立即唤醒当前批次的挂起读取。先停止发出新请求，再限时收尾已有文件流，使同一剪贴板条目可重贴并避免对端误报连接重置。Rust 四项检查、Windows x64 交叉 Clippy、Explorer 原型 C++ 交叉编译及 Swift/Rust v3 取消重贴回环通过。Windows 真实桌面的原生进度和取消回调待验证。

- macOS 27.0.1 的 [File Provider 原型](../../scripts/clipboard-file-probe/README.md) 覆盖 Finder 自身复制与应用发布 URL 两条路径。Finder 显示系统复制窗口及不定进度。停止后目标目录为空，后台下载仍完成。重贴并核对 SHA-256 通过。生产 macOS 接收路径继续使用当前可取消进度，直至原生路径能同时满足正文进度和取消。

- 2026-12-18 v0.5.2 发版准备 checkpoint。将 workspace 与锁文件版本升至 0.5.2，补充按需文件剪贴板、统一共享开关及图片文件复制修复的版本说明。发布 PR 合并后由发布工作流验证三平台打包并发布，随后关闭 #3 与 #12。

- 2026-12-18 双端合并剪贴板菜单开关。沿用原「共享剪贴板」偏好，双方支持 v3 时由同一开关启用文件复制。保留线上独立文件授权字段，以兼容双开关版本。Rust 四项检查、Windows x64 交叉 Clippy、macOS 发布构建与自检及 v2/v3 剪贴板回环通过。

- 2026-12-18 M4 文件复制正式接入 checkpoint（[#3](https://github.com/channingkuo/mouse-keyboard/issues/3)）。双端默认关闭的「共享剪贴板文件」已接入菜单和配置。使用认证 v3 会话、独立文件代次和有界读取流。Offer/Assign 只增加文件类型和数量，Finder 可据此创建延迟项，文件名与长度留在按需 Describe 中。macOS 用目录句柄核对占位、暂存和禁止覆盖提交；Windows 由独立 OLE STA 发布虚拟文件，文件资源管理器管理目的地。
- Rust 四项检查和 41 项本机测试、Windows x64 交叉 Clippy、macOS 发布构建和自检，以及 v1/v2 回归和 [v3 正式 Swift/Rust 双向回环](../../protocol/test_clipboard_files.sh)通过。v3 以隔离剪贴板和真实 FSEvents 模拟 Finder 创建事件，验证多选、空文件、重复粘贴和双向正文。待补实际 Finder 与 Windows 资源管理器、macOS 12、双机输入时延及文件来源属性验证。

- 2026-12-18 M4 文件复制原型 checkpoint（[#3](https://github.com/channingkuo/mouse-keyboard/issues/3)）。按[文件复制设计](../../docs/superpowers/specs/2026-12-18-m4-file-copy-design.md)先验证双端原生粘贴。复制时发布文件条目，目标确认粘贴或读取流正文时才取内容。独立原型便于先核实 Finder 占位事件和资源管理器的流生命周期，再接入正式 v3 会话。[原型与复测步骤](../../scripts/clipboard-file-probe/README.md)。
- Finder 原型在当前 macOS 通过隔离剪贴板自检，覆盖延迟生成、占位不齐超时及重复批次。Windows 原型通过 x64 交叉编译。Rust 四项检查、39 项本机测试、macOS 发布构建和自检、既有 v1/v2 互通回环均通过。待验证真实 Finder 和 Windows 资源管理器的标准粘贴，特别是多文件、取消及流释放。

- 2026-12-18 v0.5.1 发版准备 checkpoint。v0.5.0 的发布 PR 合并后在版本检查失败：合并提交版本未高于 `release` 上一提交。将 workspace 与锁文件版本升至 0.5.1，迁移版本说明并补记 Rust 1.100 Clippy 修复。本机 Rust 格式、Clippy 与 39 项测试通过，Windows 打包由发布工作流验证。

- 2026-12-18 v0.5.0 发版准备 checkpoint。同步 workspace 与锁文件版本，补齐版本说明。本机 Rust 四项检查（39 项测试）、macOS Swift 发布构建和自检、Swift/Rust 协议及 v1 兼容、多流与剪贴板回环通过。三平台安装包由发布工作流验证，实机跨设备剪贴板与输入时延仍待验收。

- 2026-12-18 M4 第 2–4 步 checkpoint（[#3](https://github.com/channingkuo/mouse-keyboard/issues/3)）。双端默认关闭、授权代次、文本和位图、独立数据流、可取消接收进度均已接入。本机 Rust 39 项、macOS 原生自检、Windows x64 交叉 Clippy 及 Swift/Rust 生产和新旧版回环通过。为避免过早发送 STOP_SENDING，接收端读完正文后结束反向半流。macOS 12、Windows 实际桌面及双机注入时延移到任务 5。详见 [009 验证记录](../../docs/maintenance/009-M4剪贴板传输验证.md)。

- 2026-12-17 M4 传输验证 checkpoint（[#3](https://github.com/channingkuo/mouse-keyboard/issues/3)）。本机验证 v2 同连接双向多流、独立取消及冻结 v1 混合版本。Swift v2 控制流按协议标记识别，正常关闭先结束控制流。最低 macOS 与 Windows 实机及真实输入延迟待验收。详见 [009 验证记录](../../docs/maintenance/009-M4剪贴板传输验证.md)。

- 2026-12-17 v0.4.9 发版准备 checkpoint。同步 workspace 与锁文件版本，补齐版本说明。本机 Rust 格式、Clippy、31 项测试和发布构建通过，macOS Swift 发布构建和自检通过，Swift/Rust 双向及 Swift 双端协议回环通过。三平台安装包由发布工作流验证，实机跨设备联动仍待验收。

- 2026-12-16 发布审批配置。GitHub 规则集要求 `release` 的变更通过 PR，开启一项审批和代码所有者审查。仓库所有者是唯一代码所有者，其绕过权限仅限 PR 内合并，独立维护时可以合并自己提出的发版 PR。

- 2026-12-16 发布分支 checkpoint。首次建分支时跳过发布任务。actionlint、版本说明预检、Rust 四项检查及 Swift/Rust 协议回环通过。三平台正式打包留待首个待发布版本。

- 2026-12-16 安装包版权字段 checkpoint。Windows 安装器及应用的版本资源、macOS 应用的 Finder 版权字段统一署名 ChanningKuo。安装包内的 MIT 许可证单独保留上游署名。Windows 打包的静默安装检查新增版权字段校验。本地 Apple Silicon DMG 已挂载核对版权字段，Rust 四项检查通过。

- 2026-12-16 功能文档 checkpoint。英文 README 保留安装和快速上手步骤，新增中文版[功能与使用指南](../../docs/usage.md)，集中记录现有菜单、权限、跨屏切换及故障排查。需求和设计指向当前指南，保留已批准方案及其历史记录。指南分别说明复制错误到本机剪贴板及仍在计划中的跨设备剪贴板同步。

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

- v0.4.9 是启用 `release` 分支审批后的首次正式发版。先通过受保护分支上的工作流发布并核验三套安装包和校验文件，再删除此前的 GitHub Release 记录，以确保切换期间有安装包可以下载。保留已有 Git 标签作为历史源码指针。
- 输入共享需要两端主动启用，并使用 M2 固定的设备 ID 与证书指纹。配对与输入共享使用独立 QUIC 端点。
- 有序传输保留按键与按钮状态。收包超时、暂停、取消配对或配置聚焦时撤销控制并释放输入，注入失败时重试释放。
- 发布从根 Cargo.toml 读取版本。只在已有远端 `release` 分支收到推送时执行验证、打包和发布，使日常合并可以独立于发版。工作流在打包前检查版本递增和该版本的说明文件，并把人工编写的详细改动与 GitHub 生成的 PR、作者、首次贡献者和版本对比合并进发布正文。

## 待办

- 双机实机验收修复后的跨屏：四方向推过边界、按住按钮拖拽跨屏、快速甩动。
- Windows 实机验收：三态图标在亮/暗任务栏观感、运行时对话框排版与 Tab 顺序、托盘菜单新状态行、`--menu-smoke` 20 次开关。
- 物理双机局域网、Windows 桌面、混合 DPI、最低系统及休眠恢复实测。
- M4 第 5 步待验收 macOS 12 和 Windows 双机输入时延、剪贴板粘贴和原生进度交互，再进入交付。

远端为 private 的 channingkuo/mouse-keyboard。所有 gh 仓库操作显式指定该仓库，推送显式指定 origin。

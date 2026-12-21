# LAN protocol

Windows 与 macOS 两端保持相同字段、端口和认证语义。只接受局域网 IPv4，发现数据不授予控制权。

- UDP 47833，UTF-8 JSON，最大 1024 字节。protocol = mouse-keyboard/discovery/1，device 包含 id、name、role，port 表示配对端口，input_port 仅在输入接收端可用时广播，query 为真则单播应答。15 秒过期。
- 两个 QUIC 端点均用 TLS 1.3 双向证书和一条双向流，SNI mouse-keyboard.local。JSON 前缀为两字节大端长度，正文 1–1024 字节。
- 47834，ALPN mouse-keyboard/pair/1。交换 device，核对 TLS exporter 标签 EXPORTER-mouse-keyboard-pair-v1、空上下文的 8 字节结果。双方发送单字节 1 同意或 0 拒绝。发起端再发 2，接收端回 3，双方 FIN 后保存对端 UUID 和证书 DER 的 SHA-256。60 秒超时。
- 47835，ALPN mouse-keyboard/input/1。双方锁定指纹，主控发 Hello，接收端回 Welcome，包含 id、size 和 gate。Gate 变更使旧 epoch 失效。Pulse 周期 250 ms，租约 900 ms。Input 事件包括 Move（0–65535）、Key（Windows VK）、Button、Scroll（120 单位）、Release。
- 验收覆盖跨语言双向 QUIC、短码相等、错误指纹拒绝、会话帧及断连释放。实机另测屏幕方向、权限与多机互通。

## 输入 v2 与剪贴板

端口、SNI、配对身份和证书指纹检查沿用 v1。控制端先以 v1 建连。只有已校验身份的 Welcome 含可选字段 `inputV2: true` 时，支持 v2 的控制端才关闭初始连接并在同一端口以 ALPN `mouse-keyboard/input/2` 建连。v1 对端继续使用原输入消息及流 0。无 v2 能力声明时维持 v1。证书或身份错误终止连接。

v2 的首条应用控制流以单字节 `0x49` 标识，随后是原输入有界 JSON 帧。接收方按标识分流，兼容占用低流编号但无应用数据的 Swift QUIC 组流。Hello/Welcome 仍验证 UUID，键鼠与心跳语义沿用 v1。这一版剪贴板控制帧在 v2 和 v3 发送，形如 `{"Clipboard":{"State":true}}`。

| 消息 | 值 |
| --- | --- |
| `State` | 本地开关，布尔值 |
| `Begin` | 控制端分配的新启用代次，正整数 |
| `Ready` | 已建立基线的代次，接收端先发送，控制端确认 |
| `Offer` | `generation`、`sequence`。接收端提出新复制 |
| `Assign` | `generation`、`sequence`、`version` 及布尔值 `controller`。控制端按提议到达顺序分配版本 |
| `Cancel` | `generation`、`version`。结束同一条目 |

剪贴板启用取决于双方开关与当前认证会话，输入焦点 Gate 只控制键鼠。关闭、暂停或断线立即撤销代次，重新启用时取新基线。剪贴板数据使用独立 QUIC 双向流，一次传一个条目。头部依次为一字节 `0x44`、8 字节代次、8 字节版本、4 字节文本长度、4 字节 PNG 长度，整数为大端。UTF-8 文本和 PNG 依序连接，发送端写完后发 FIN。接收端读完并校验长度后再结束反向半流，发送端等待反向结束。取消时单独终止数据流。长度为 0 表示该格式缺席，两种格式不能同时缺席。接收端在匹配排序版本后才分配正文，丢弃截断、超长和过期内容。文本上限 256 KiB，PNG 上限 32 MiB，解码尺寸上限为 RGBA 32 MiB、单边 8192 像素。

## 输入 v3 与按需文件

接收端可在通过身份校验的 v1 Welcome 同时声明 `inputV2: true` 和 `inputV3: true`。支持 v3 的控制端一次重连同一端口的 `mouse-keyboard/input/3` 并重新校验指纹和 UUID。只有共同支持 v2 时用 `mouse-keyboard/input/2`，其余维持 v1。v3 沿用 `0x49` 控制流、`0x44` 文本与位图流、输入事件和心跳租约。

- `FileState` 是文件开关的布尔值。在双方开启剪贴板与文件两个开关且剪贴板代次已就绪时，控制端作为 `FileBegin` 发送新文件代次。接收端记录新剪贴板基线后回 `FileReady`（相同代次），控制端回复确认。关闭文件开关撤销文件代次；关闭剪贴板、暂停、断连或切目标同时撤销两种代次。
- 文件版 `Offer` 和 `Assign` 在原字段上增加 `kind: "file"` 和 `fileCount`（1–128）。控制端按相同顺序为文本、位图和文件编号。新条目撤销旧条目的读取权限。文件发布阶段只同步条目类型和数量。
- 读取方每批打开一条独立 QUIC 双向流。33 字节头为 `0x46`、剪贴板代次、文件代次、条目版本和非零批次 ID，后四项为大端 `u64`。读取方在连接内递增批次 ID。源端校验当前条目和全部代次，每方向最多一个活跃批次。
- 请求与响应都用大端 `u32` 帧长、`u64` 请求序号、`u8` 类型及负载。帧长包含后面三项。请求序号在批次内递增，响应复用请求序号和类型。类型 1 `Describe` 无请求负载。类型 2 `Read` 负载为 `u32` 文件序号（从 0 开始）、`u64` 偏移、`u32` 长度。每次最多读 256 KiB，描述查询不读取正文。
- 响应首字节为状态。0 成功，1 EOF，2 越界，3 源文件变化，4 未授权或过期，5 帧或清单非法，6 I/O 失败，7 忙或超限。成功的描述后跟 `u32` 项数，再逐项写入 `u16` UTF-8 基本名字节数、名称和 `u64` 长度。清单上限 64 KiB，文件合计上限 1 GiB。成功的范围响应必须恰好包含请求的正文长度。所有定宽整数均为大端。
- 读取无进展 30 秒或达到批次最长 30 分钟时结束。v3 文件正文由 QUIC 拥塞控制、流控和消费进度调节。读取方可在同一批次先发最多 8 个现有 `Read` 帧（共 2 MiB 正文），再按序收取响应。单帧上限和线格式兼容现有 v3。正常批次通过双向 FIN 收尾，仍有效的条目可再次粘贴。取消、过期或不匹配时终止对应文件流。

### 局域网吞吐与输入响应

支持协商 v3 的端点使用 2 MiB 每流接收窗口、8 MiB 连接接收窗口，Quinn 的连接发送窗口为 8 MiB。控制和心跳走独立流，Quinn 优先调度控制流。文件端按需读取，磁盘 I/O 在控制循环外执行，每方向保留一个活跃文件批次。macOS 对当前 HTTP 请求范围内的连续块预读，重叠读取共用稀疏缓存。Windows 将原生读取拆为有界连续范围，`CopyTo` 每次最多读取 2 MiB。

2.5 Gb/s 链路在 RTT 5 ms 时的带宽时延积约为 1.49 MiB。2 MiB 窗口可覆盖这个量级，但流控信用需要及时补充，且组间等待、磁盘和本机网络栈仍可造成空转。若实测吞吐不足，先看 Finder HTTP Range 和 Windows `IStream::Read` 的实际请求大小，再区分是组间等待、流控阻塞、磁盘／缓存或 CPU 饱和。若确认组间等待是主要瓶颈，将批量读改为滑动窗口，收到一个范围便补一个，并在 Windows 小块顺序读取路径复用同一批次的有限预读缓存。若输入延迟升高，优先缩减文件流在途量和发送排队，按负载重新测量。[RFC 9000 流控性能](https://www.rfc-editor.org/rfc/rfc9000.html#section-4.3) · [Quinn 窗口配置](https://docs.rs/quinn/latest/quinn/struct.TransportConfig.html)

实机验收时，以同一对机器和网口分别测量 1GbE、可用时的 2.5GbE。用 `iperf3` 分别测两个方向的单流基线，用顺序读写测源盘、目标盘和 macOS 缓存所在盘。每个方向用原生粘贴重复传输至少三次 512 MiB 文件，记录正文 MiB/s、CPU、RTT 和源目标 SHA-256。初始吞吐目标为单流网络与磁盘实测瓶颈的 90%；同时发送键鼠事件，比较空闲和负载下的捕获至注入 P95，有线 RTT ≤ 5 ms 时以 P95 ≤ 20 ms 且心跳无超时为验收条件。用同步时钟或校准后的时间戳测单程时延，另测双向同时传输、停止后重贴、文件变更与断连。

本机 Release 回环中，32 MiB 文件首次从 Rust 经 WebDAV 拷到 macOS 约为 153–169 MiB/s，从 Swift 读到 Rust core 约为 222–234 MiB/s。两个连接角色均逐字节核对通过。本机现有和优化前的 Swift（`dd57178`）均观察到同一现象：`FileManager.copyItem` 从挂载卷复制 32 MiB + 1 B 文件，副本长度变为 33 MiB。该表现待在 Finder 双机实测中复核，吞吐数据使用完整的 32 MiB 文件，Rust 接收方向另覆盖 1 B 尾块。

## 本机验收

在同时安装 Swift 和 Rust 的 Mac 上运行 `bash protocol/test.sh`。Interop.swift 与 interop.rs 使用进程管道比对临时会话的短码，NativeLoop.swift 使用两套 Swift 凭证在本机配对。两个测试只处理合成数据。测试程序不参与 macOS 应用链接。

使用 `bash protocol/test_legacy.sh` 比对冻结 v1，`bash protocol/test_multistream.sh` 验证同连接多流与取消，`bash protocol/test_clipboard.sh` 使用原生 Swift 和 Rust 会话在两个方向执行 v1 引导与 v2 剪贴板回环。生产回环用合成中文文本及 PNG，macOS 使用隔离命名剪贴板。Windows 的真实桌面剪贴板和双机时延另测。

使用 `bash protocol/test_clipboard_files.sh` 在两个拨号方向验证正式 v3 会话、隔离剪贴板、实际只读 WebDAV 挂载和双向按需文件读取。macOS 用 Finder 可读取的文件 URL 发布条目，通过回环卷读取正文。每次粘贴使用一个 v3 批次，重复和重叠范围共用同一份缓存，最后一个正文请求取消时终止对应文件流。可通过 [Finder 桌面回环步骤](../scripts/clipboard-file-probe/README.md) 验证系统停止和重贴。

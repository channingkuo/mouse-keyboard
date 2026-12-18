# LAN protocol

Windows 与 macOS 两端保持相同字段、端口和认证语义。只接受局域网 IPv4，发现数据不授予控制权。

- UDP 47833，UTF-8 JSON，最大 1024 字节。protocol = mouse-keyboard/discovery/1，device 包含 id、name、role，port 表示配对端口，input_port 仅在输入接收端可用时广播，query 为真则单播应答。15 秒过期。
- 两个 QUIC 端点均用 TLS 1.3 双向证书和一条双向流，SNI mouse-keyboard.local。JSON 前缀为两字节大端长度，正文 1–1024 字节。
- 47834，ALPN mouse-keyboard/pair/1。交换 device，核对 TLS exporter 标签 EXPORTER-mouse-keyboard-pair-v1、空上下文的 8 字节结果。双方发送单字节 1 同意或 0 拒绝。发起端再发 2，接收端回 3，双方 FIN 后保存对端 UUID 和证书 DER 的 SHA-256。60 秒超时。
- 47835，ALPN mouse-keyboard/input/1。双方锁定指纹，主控发 Hello，接收端回 Welcome，包含 id、size 和 gate。Gate 变更使旧 epoch 失效。Pulse 周期 250 ms，租约 900 ms。Input 事件包括 Move（0–65535）、Key（Windows VK）、Button、Scroll（120 单位）、Release。
- 验收覆盖跨语言双向 QUIC、短码相等、错误指纹拒绝、会话帧及断连释放。实机另测屏幕方向、权限与多机互通。

## 输入 v2 与剪贴板

端口、SNI、配对身份和证书指纹检查沿用 v1。控制端先以 v1 建连。只有已校验身份的 Welcome 含可选字段 `inputV2: true` 时，支持 v2 的控制端才关闭初始连接并在同一端口以 ALPN `mouse-keyboard/input/2` 建连。v1 对端继续使用原输入消息及流 0。无 v2 能力声明时维持 v1。证书或身份错误终止连接。

v2 的首条应用控制流以单字节 `0x49` 标识，随后是原输入有界 JSON 帧。接收方按标识分流，兼容占用低流编号但无应用数据的 Swift QUIC 组流。Hello/Welcome 仍验证 UUID，键鼠与心跳语义沿用 v1。剪贴板控制帧仅在 v2 发送，形如 `{"Clipboard":{"State":true}}`。

| 消息 | 值 |
| --- | --- |
| `State` | 本地开关，布尔值 |
| `Begin` | 控制端分配的新启用代次，正整数 |
| `Ready` | 已建立基线的代次，接收端先发送，控制端确认 |
| `Offer` | `generation`、`sequence`。接收端提出新复制 |
| `Assign` | `generation`、`sequence`、`version` 及布尔值 `controller`。控制端按提议到达顺序分配版本 |
| `Cancel` | `generation`、`version`。结束同一条目 |

剪贴板启用取决于双方开关与当前认证会话，输入焦点 Gate 只控制键鼠。关闭、暂停或断线立即撤销代次，重新启用时取新基线。剪贴板数据使用独立 QUIC 双向流，一次传一个条目。头部依次为一字节 `0x44`、8 字节代次、8 字节版本、4 字节文本长度、4 字节 PNG 长度，整数为大端。UTF-8 文本和 PNG 依序连接，发送端写完后发 FIN。接收端读完并校验长度后再结束反向半流，发送端等待反向结束。取消时单独终止数据流。长度为 0 表示该格式缺席，两种格式不能同时缺席。接收端在匹配排序版本后才分配正文，丢弃截断、超长和过期内容。文本上限 256 KiB，PNG 上限 32 MiB，解码尺寸上限为 RGBA 32 MiB、单边 8192 像素。

## 本机验收

在同时安装 Swift 和 Rust 的 Mac 上运行 `bash protocol/test.sh`。Interop.swift 与 interop.rs 使用进程管道比对临时会话的短码，NativeLoop.swift 使用两套 Swift 凭证在本机配对。两个测试只处理合成数据。测试程序不参与 macOS 应用链接。

使用 `bash protocol/test_legacy.sh` 比对冻结 v1，`bash protocol/test_multistream.sh` 验证同连接多流与取消，`bash protocol/test_clipboard.sh` 使用原生 Swift 和 Rust 会话在两个方向执行 v1 引导与 v2 剪贴板回环。生产回环用合成中文文本及 PNG，macOS 使用隔离命名剪贴板。Windows 的真实桌面剪贴板和双机时延另测。

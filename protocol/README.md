# LAN protocol v1

Windows 与 macOS 两端保持相同字段、端口和认证语义。只接受局域网 IPv4，发现数据不授予控制权。

- UDP 47833，UTF-8 JSON，最大 1024 字节。protocol = mouse-keyboard/discovery/1，device 包含 id、name、role，port 表示配对端口，input_port 仅在输入接收端可用时广播，query 为真则单播应答。15 秒过期。
- 两个 QUIC 端点均用 TLS 1.3 双向证书和一条双向流，SNI mouse-keyboard.local。JSON 前缀为两字节大端长度，正文 1–1024 字节。
- 47834，ALPN mouse-keyboard/pair/1。交换 device，核对 TLS exporter 标签 EXPORTER-mouse-keyboard-pair-v1、空上下文的 8 字节结果。双方发送单字节 1 同意或 0 拒绝。发起端再发 2，接收端回 3，双方 FIN 后保存对端 UUID 和证书 DER 的 SHA-256。60 秒超时。
- 47835，ALPN mouse-keyboard/input/1。双方锁定指纹，主控发 Hello，接收端回 Welcome，包含 id、size 和 gate。Gate 变更使旧 epoch 失效。Pulse 周期 250 ms，租约 900 ms。Input 事件包括 Move（0–65535）、Key（Windows VK）、Button、Scroll（120 单位）、Release。
- 验收覆盖跨语言双向 QUIC、短码相等、错误指纹拒绝、会话帧及断连释放。实机另测屏幕方向、权限与多机互通。

## 本机验收

在同时安装 Swift 和 Rust 的 Mac 上运行 `bash protocol/test.sh`。Interop.swift 与 interop.rs 使用进程管道比对临时会话的短码，NativeLoop.swift 使用两套 Swift 凭证在本机配对。两个测试只处理合成数据。测试程序不参与 macOS 应用链接。

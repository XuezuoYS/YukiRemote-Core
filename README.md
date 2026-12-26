# YukiRemote Core

可裁剪的 Rust 远控 SDK。负责会话、网络、媒体和输入协议，供图形客户端和无界面服务复用。

SDK 面向桌面串流、安卓模拟器直控和无界面运维，目前处于早期开发阶段。

[核心模块与会话约定](docs/architecture.md)

## 模块与测试

默认只提供会话能力协商，无第三方依赖。可通过 Cargo features 启用以下模块。

| 功能 | 用途 |
| --- | --- |
| `network` | 在 Tokio 运行时建立 WebRTC 控制和移动通道，支持完整或增量 ICE 信令、STUN、TURN 和强制中继 |
| `turn-tls` | 包含 `network`，额外支持 TURN/TLS。使用 `turns:` 时指定 TCP 传输，并通过 `turnRoots` 提供 DER 格式的 CA 证书 |
| `media` | 根据各阶段已知上限计算目标帧率 |

```sh
cargo test --no-default-features
cargo test --all-features --all-targets
cargo clippy --all-targets --all-features -- -D warnings
```

## 本机验证网络连接

启用 IPv6 回环后运行 [loopback 示例](examples/loopback.rs)。两个端点通过本机 IPv4 TCP 交换信令，关闭信令连接，再通过 IPv6 UDP 互发 ping 和 pong。示例打印实际选中的 ICE 路径，不需要外部服务器。

```sh
cargo run --features network --example loopback
cargo test --features network --test weakNetwork -- --nocapture
```

[弱网测试](tests/weakNetwork.rs) 让两个端点通过本机 UDP 转发器通信，模拟延迟、抖动、丢包、短时中断和持续断网。测试不修改系统网络设置，也不依赖公网。

## 接入流程

1. 发起端调用 `NetworkConfig::offer`，保留待连接对象，发送 `Offer`。应答端调用 `NetworkConfig::answer`，先把 `Answer` 发回去。两份 SDP 都包含本轮收集的 ICE 候选。
2. 发起端调用 `connect(answer)`，应答端调用 `connect()`。双方分别等待通道打开。调用方负责限制信令传递时间，SDK 分别限制本地协商和建连时间。
3. 连接后用 `send` 和 `receive` 可靠有序地收发 1 至 16384 字节的二进制控制消息。用 `selectedPath` 查询实际路径，`stats` 查询当前候选对的 ICE 往返时间、收发流量和本地发送丢弃数。后者不能直接换算成网络丢包率。
4. 结束时调用 `close`。失联后停止处理旧会话，释放输入，重新确认设备和权限，再创建新连接。

生产环境需通过已认证的信令服务绑定设备、会话和 SDP，不要记录完整 SDP 或 TURN 凭据。通道建立成功只表示传输可用，执行控制操作前仍须检查会话权限。

### 增量信令

两端改用 `offerTrickle` 和 `answerTrickle` 即可提前发送 SDP。通过返回的 `Trickle` 对象并行转发候选和等待连接。每次调用 `nextLocal` 取一条候选，传给对端的 `addRemote`，直到返回 `None` 或连接建立。应答到达前的候选可提前入队。每次重连都要更换会话标识，拒收上一轮的信令。

双栈增量协商默认给 IPv6 UDP 直连 50 毫秒的优先检查时间，最长为建连时限的四分之一。可用 `ipv6HeadStart` 调整。单栈和强制中继不等待。完整 SDP 模式由 ICE 自行排序。候选类型不足以确认双方在同一局域网。

### 输入和重连

双方协商后同时设置 `motion = true`，用 `trySendMotion` 和 `receiveMotion` 发送可覆盖的位置或累计位移。该通道无序、零重传，发送队列满时返回 `false`。两条通道之间没有顺序保证。上层须检查触点代次和序号，按下、释放和取消仍走可靠通道。

输入保护应有独立的超时机制。ICE 检测失联可能需要数秒。失联后可调用 `ReconnectPolicy::connect`，每次尝试都由调用方重新校验设备并创建新连接。授权失败返回 `AccessDenied`，立即停止重试。取消等待即可停止重连。

## 许可

Copyright 2026 xuezuoys

本仓库原创内容采用 [Apache-2.0](LICENSE)，见 [NOTICE](NOTICE)。第三方组件遵循各自的许可。

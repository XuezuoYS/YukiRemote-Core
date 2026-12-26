# YukiRemote Core

可裁剪的 Rust 远控 SDK。负责会话、网络、媒体和输入协议，供图形客户端和无界面服务复用。

SDK 面向桌面串流、安卓模拟器直控和无界面运维，目前处于早期开发阶段。

[核心模块与会话约定](docs/architecture.md)

## 模块与测试

默认只提供会话能力协商，无第三方依赖。可通过 Cargo features 启用以下模块。

| 功能 | 用途 |
| --- | --- |
| `network` | 在 Tokio 运行时建立 WebRTC 可靠有序数据通道，支持配置 STUN、TURN 和强制中继 |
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
```

## 接入流程

1. 发起端调用 `NetworkConfig::offer`，保留待连接对象，发送 `Offer`。应答端调用 `NetworkConfig::answer`，先把 `Answer` 发回去。两份 SDP 都包含本轮收集的 ICE 候选。
2. 发起端调用 `connect(answer)`，应答端调用 `connect()`。双方分别等待通道打开。调用方负责限制信令传递时间，SDK 分别限制本地协商和建连时间。
3. 连接后用 `send` 和 `receive` 收发 1 至 16384 字节的二进制控制消息。用 `selectedPath` 查询当前实际路径。默认由 ICE 选择候选对，尚未实现自定义路径排序。
4. 结束时调用 `close`。失联后停止处理旧会话，释放输入，重新确认设备和权限，再创建新连接。

生产环境需通过已认证的信令服务绑定设备、会话和 SDP，不要记录完整 SDP 或 TURN 凭据。通道建立成功只表示传输可用，执行控制操作前仍须检查会话权限。

## 许可

Copyright 2026 xuezuoys

本仓库原创内容采用 [Apache-2.0](LICENSE)，见 [NOTICE](NOTICE)。第三方组件遵循各自的许可。

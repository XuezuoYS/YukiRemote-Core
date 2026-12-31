# YukiRemote Core

可裁剪的 Rust 远控 SDK。服务端可单独复用会话和信令，端点按需接入 WebRTC、音视频和输入。账号认证、授权存储及平台输入注入由接入方实现。

- [核心模块与会话约定](docs/architecture.md) 划分模块职责，约定连接、输入和帧率行为。
- [会话与信令](docs/signaling.md) 说明账号、认证、配对、会话生命周期及 Server 轻量接入。
- [网络层接入约定](docs/network.md) 包含可运行的建连示例、信令流程、中继配置、输入保护与故障处理。
- [媒体层接入与分发](docs/media.md) 说明硬件、帧格式、调度、反馈和安装包依赖。Windows 使用的 [FFmpeg 对应源码](https://github.com/XuezuoYS/YukiRemote-Core/releases/tag/dependency-ffmpeg-n8.1.4-49-gaa9f7a5289-20261226) 由 Core [独立发布](docs/media.md#ffmpeg-源码发布)。
- [输入控制](docs/input.md) 说明能力协商、键鼠、触控、安卓三键、手柄、自定义映射、拥塞保护和状态恢复。
- [联合复测](docs/media.md#音视频与输入联合复测) 在同一条 WebRTC 连接上验证音视频和反向高频输入。

## 选择功能

默认提供会话状态、权限协商、身份和信令消息类型，无第三方运行依赖。被控端可选 `temporary-password` 生成临时密码，格式见[临时访问](docs/signaling.md#设备与临时访问)。

| Cargo feature | 提供的能力 |
| --- | --- |
| `json` | 共享信令 JSON 编解码，服务端可单独启用 |
| `input` | 输入能力协商、调度、映射和状态机，搭配 `network` 提供 WebRTC 收发、快速副本和自动释放 |
| `network` | Tokio 上的 WebRTC 数据通道、完整与增量 ICE、STUN、TURN、路径统计和输入保护 |
| `turn-tls` | 包含 `network`，增加 TURN/TLS 和仅 TCP 模式 |
| `media` | 按各阶段上限调度最新帧，按反馈控制码率 |
| `streaming` | 包含 `media` 和 `network`，提供 WebRTC 音视频轨道与 RTCP 反馈 |
| `ffmpeg` | 包含 `media`，接入 FFmpeg 8 动态库及硬件编解码 |

## 本机验证

Server 接入先跑[信令内存测试](docs/signaling.md#离线复测)。下面的网络示例和测试会使用本机回环端口。

```sh
cargo run --locked --features network --example loopback
```

[回环示例](examples/loopback.rs) 通过 IPv4 TCP 交换信令，关闭信令连接后通过 IPv6 UDP 互发 ping 和 pong。需要系统启用 IPv6 回环。

| 测试 | 覆盖范围 |
| --- | --- |
| [会话](tests/session.rs)与 [JSON](tests/signalingJson.rs) | 身份消息、授权、信令顺序和三方转发 |
| [输入](tests/inputNetwork.rs)、[调度](tests/inputSchedule.rs)和[恢复](tests/inputRecovery.rs) | 能力协商、拥塞、乱序、快照和释放 |
| [连接与输入](tests/network.rs) | 双栈连接、候选交换、消息边界、超时、授权与重连 |
| [网络穿透](tests/traversal/main.rs) | 本机 STUN、TURN/UDP、[NAT 模拟](tests/traversal/nat.rs) 和 [TURN/TLS 回退](tests/traversal/tls.rs) |
| [弱网](tests/weakNetwork.rs) | 延迟、抖动、丢包、断网和独立输入释放 |

测试使用回环套接字和临时证书，不依赖公网，不修改防火墙或系统证书。跨运营商打洞、真实局域网和外部中继的兼容性仍需在目标网络实测。

全功能构建先按[媒体层说明](docs/media.md)准备 SDK。只验证网络和轨道可以单独启用 `streaming`。

```sh
cargo test --locked --no-default-features
cargo test --locked --features json --lib --test session --test signalingJson
cargo test --locked --features network,input
cargo test --locked --all-features --all-targets
cargo test --locked --all-features --doc
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo fmt --check
```

Windows 的[桌面回环示例](examples/desktop.rs) 可验证 D3D11 采集、硬件编解码、WebRTC 传输、窗口呈现、WASAPI 系统音频和音画同步。可选游戏低延迟模式或影音同步模式。默认使用合成图案。[运行方式和测试口径](docs/media.md#windows-桌面回环)包含真实桌面、动态画质、弱网及长测参数。

## 许可

Copyright 2026 xuezuoys

本仓库原创内容采用 [Apache-2.0](LICENSE)，见 [NOTICE](NOTICE)。第三方组件遵循各自的许可。

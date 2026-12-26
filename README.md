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
cargo test --features network --test traversal -- --nocapture
cargo test --features turn-tls --test traversal tls:: -- --nocapture
cargo test --features network --test weakNetwork -- --nocapture
```

[弱网测试](tests/weakNetwork.rs) 让两个端点通过本机 UDP 转发器通信，模拟延迟、抖动、丢包、短时中断和持续断网。测试不修改系统网络设置，也不依赖公网。

[穿透测试](tests/traversal/main.rs) 在回环地址启动 STUN 和 TURN/UDP 服务，使用临时端口验证认证、分配与双向转发。[NAT 模拟](tests/traversal/nat.rs) 隐藏本机地址候选，分别在提供和不提供 TURN 的情况下验证端口受限打洞与严格过滤。配置 TURN 后，ICE 可在同一次协商中选择直连或中继。测试服务只供本机使用。

[TURN/TLS 测试](tests/traversal/tls.rs) 每次生成临时 CA 和服务端证书，用真实 TCP 连接传递信令和 TLS 数据。服务端将 TLS 流拆成 TURN 消息，再交给本机 TURN 后端。测试不安装系统证书，也不修改防火墙。

## 接入流程

1. 发起端调用 `NetworkConfig::offer`，保留待连接对象，发送 `Offer`。应答端调用 `NetworkConfig::answer`，先把 `Answer` 发回去。两份 SDP 都包含本轮收集的 ICE 候选。
2. 发起端调用 `connect(answer)`，应答端调用 `connect()`。双方分别等待通道打开。调用方负责限制信令传递时间，SDK 分别限制本地协商和建连时间。
3. 连接后用 `send` 和 `receive` 可靠有序地收发 1 至 16384 字节的二进制控制消息。用 `selectedPath` 查询实际路径，`stats` 查询当前候选对的 ICE 往返时间、收发流量和本地发送丢弃数。后者不能直接换算成网络丢包率。
4. 结束时调用 `close`。失联后停止处理旧会话，释放输入，重新确认设备和权限，再创建新连接。

生产环境需通过已认证的信令服务绑定设备、会话和 SDP，不要记录完整 SDP 或 TURN 凭据。通道建立成功只表示传输可用，执行控制操作前仍须检查会话权限。

### 增量信令

两端改用 `offerTrickle` 和 `answerTrickle` 即可提前发送 SDP。通过返回的 `Trickle` 对象并行转发候选和等待连接。每次调用 `nextLocal` 取一条候选，传给对端的 `addRemote`，直到返回 `None` 或连接建立。应答到达前的候选可提前入队。每次重连都要更换会话标识，拒收上一轮的信令。

双栈增量协商默认给 IPv6 UDP 直连 50 毫秒的优先检查时间，最长为建连时限的四分之一。可用 `ipv6HeadStart` 调整。单栈和强制中继不等待。完整 SDP 模式由 ICE 自行排序。候选类型不足以确认双方在同一局域网。

### TURN/TLS 和仅 TCP 网络

启用 `turn-tls`，在 `NetworkConfig.servers` 中提供 `turns:turn.example.com:5349?transport=tcp`、用户名和短期凭据。替换为实际服务地址，证书应覆盖该域名或 IP。将签发服务端证书的 CA 放入 `turnRoots`，每项是一张 DER 证书。SDK 不自动读取系统根证书。

| 配置 | 建连行为 |
| --- | --- |
| 默认模式，已配置 TURN/TLS | ICE 同时检查直连与中继。直连 UDP 和 TURN/UDP 都受阻时可选 TLS。若 UDP 端点初始化失败，SDK 会尝试仅 TCP 模式 |
| `relayOnly = true` | 只使用配置的中继，可能经 UDP、TCP 或 TLS 访问 TURN |
| `tcpOnly = true` | 只保留 `turns:` 服务，不绑定 UDP，忽略 `bind`。仅在回环地址绑定驱动所需的 TCP 监听端口。缺少可信 TLS 服务时建连失败 |

受限网络建议使用增量信令，避免等失联的 UDP 服务完成全部重试。双方可各自配置网络模式。仅 TCP 模式下信令服务也必须能通过 TCP 访问。出站端口受限时需要把 TURN/TLS 部署在允许访问的端口，普通 HTTPS 代理未必支持 TURN。

自动回退发生在建连阶段。已建立的路径失效后，需要通过会话层重新交换信令，不能保证原连接无缝迁移。即使通过 TLS 访问中继，移动消息也可能因底层 TCP 重传而延迟。

### 识别连接路径

`selectedPath().await` 返回当前候选对。任一侧通过 TURN 时，`kind` 为 `Relay`。两端均使用本机地址候选时，回环通信记为 `Loopback`，匹配本机活动网卡前缀的其他设备记为 `Lan`。其余非中继路径统一为 `Direct`。网卡信息不可用时不推断局域网。虚拟网卡可能有相同前缀，路径判断仅用于诊断，不作为信任依据。

`protocol` 表示 ICE 候选的协议，`localRelay` 表示本端到 TURN 服务器的传输方式。两端显示 `localRelay = Some(Tls)` 且 `protocol = "udp"` 时，两端均通过 TCP 上的 TLS 访问中继，中继端口间仍使用 UDP。仅对端使用中继时，本端的 `localRelay` 为空。

### 输入和重连

双方协商后同时设置 `motion = true`，用 `trySendMotion` 和 `receiveMotion` 发送可覆盖的位置或累计位移。该通道无序、零重传，发送队列满时返回 `false`。两条通道之间没有顺序保证。上层须检查触点代次和序号，按下、释放和取消仍走可靠通道。

被控端获得输入权限后调用 `Connection::guardInput`，传入授权、超时时间和释放全部按键、按钮及触点的回调。保留返回的 `InputGuard`，让输入投递和释放使用同一个有序队列。

- 可靠输入通过 `apply` 投递，输入心跳通过 `heartbeat` 续期。两者共用严格递增的序号。控制端需在输入授权有效期间定期发送心跳，例如每 80 毫秒一次，超时可从 250 毫秒起按网络情况调整。
- 通过 `applyMotion` 投递已校验的移动事件。移动、重复序号和其他网络流量都不续期。
- 失焦、切换目标或撤销权限时调用 `stop`。超时、连接关闭或保护对象销毁也会触发释放。一个保护对象只释放一次，过期后拒绝所有输入。恢复时重新确认授权并切换输入代次，避免旧消息进入新对象。

失联后可调用 `ReconnectPolicy::connect`，每次尝试都由调用方重新校验设备并创建新连接。授权失败返回 `AccessDenied`，立即停止重试。取消等待即可停止重连。

## 许可

Copyright 2026 xuezuoys

本仓库原创内容采用 [Apache-2.0](LICENSE)，见 [NOTICE](NOTICE)。第三方组件遵循各自的许可。

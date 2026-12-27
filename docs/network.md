# 网络层接入约定

启用 `network`，在支持网络和计时器的 Tokio 运行时中使用。Core 负责建立 WebRTC 连接、收发二进制消息和报告路径。调用方负责信令传递、设备身份校验、权限和平台输入。

**连接成功只表示对端可通信。** 每轮协商都要绑定目标设备、会话标识与 SDP，拒绝上一轮的信令和输入。不要记录完整 SDP、候选地址列表或 TURN 凭据。

## 建立连接

接入 Server 时先按[会话与信令](signaling.md)绑定目标和授权。以下示例省略了身份校验和信令转发，只演示端点接口。

下面的例子在同一进程内传递信令，用两个 IPv4 回环端点完成一次往返。生产环境通过已认证的信令服务转交 `Offer` 和 `Answer`。

```rust
use std::time::Duration;
use yuki_remote_core::network::NetworkConfig;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = NetworkConfig {
        bind: vec!["127.0.0.1:0".parse()?],
        ..Default::default()
    };
    let (caller, offer) = config.clone().offer().await?;
    let (callee, answer) = config.answer(offer).await?;
    let (client, host) = tokio::try_join!(caller.connect(answer), callee.connect())?;

    let exchange = async {
        client.send(b"ping").await?;
        assert_eq!(host.receive().await?, b"ping");
        host.send(b"pong").await?;
        client.receive().await
    };
    let reply = tokio::time::timeout(Duration::from_secs(5), exchange).await;
    tokio::try_join!(client.close(), host.close())?;
    assert_eq!(reply??, b"pong");
    Ok(())
}
```

应答端先发出 `Answer` 再等待 `connect()`。同一进程内要并发等待两端，顺序等待可能让握手超时。每个待连接对象只能使用一次。

| 信令方式 | 发起端 | 应答端 | 候选传递 |
| --- | --- | --- | --- |
| 完整 SDP | `offer()` | `answer(offer)` | 各自等候选收集完成后再发 SDP |
| 增量 ICE | `offerTrickle()` | `answerTrickle(offer)` | 先发 SDP，再通过各自的 `Trickle` 对象逐条转发候选 |

增量模式下，候选转发和 `connect` 应同时进行。受限网络优先用这种方式，避免等待失联的 UDP 服务重试完毕。

1. 从 `nextLocal()` 取出候选行，原样发送给对端。返回 `None` 后只停止本地候选发送，继续接收远端候选。整轮没有本地候选时返回 `NoCandidates`。
2. 用 `addRemote(line)` 接收同一轮的远端候选。发起端在 Answer 之前收到的候选会排队。应答端尚未收到 Offer 时，由信令层按会话暂存。
3. 建连完成、失败或取消时，停止交换并丢弃本轮对象。每份 SDP 最多 128 KiB。每端每轮最多收发各 128 条增量候选，接收的每条候选最多 2048 字节，不能夹带换行或空字符。

`NetworkConfig.timeout` 分别限制本地协商与建连，默认各 15 秒。等待信令、转发候选和业务收发的总时限由调用方管理。

## 选择网络模式

默认从双栈网卡收集 UDP 候选，不访问外部服务。信令和数据可以使用不同地址族。只要双方能访问 IPv4 信令服务且彼此 IPv6 可达，就可以用 IPv4 交换 IPv6 候选。纯 IPv6 设备需要能访问的信令入口或地址转换服务。

| 场景 | 配置与行为 |
| --- | --- |
| 局域网或公网直连 | 默认配置。需要发现 NAT 映射时，在 `servers` 加入 STUN |
| 允许自动回退 | 同时配置直连和 TURN。ICE 检查可达性，在建连时选出候选对 |
| 强制本端中继 | `relayOnly = true`，必须配置 TURN。可经 UDP、TCP 或 TLS 访问中继 |
| 本端只允许 TCP | `tcpOnly = true` 优先于其他模式。只保留 TURN/TLS，不绑定 UDP，忽略 `bind`。驱动只在回环地址监听 TCP |

双栈增量协商默认给 IPv6 UDP 直连 50 毫秒的优先检查时间，最多为建连时限的四分之一。将 `ipv6HeadStart` 设为零可取消等待。单栈、强制中继和完整 SDP 模式不使用这段等待。候选的最终选择由 ICE 决定，不能保证特定网卡或固定的路径顺序。

### TURN/TLS

启用 `turn-tls`，在 `IceServer.urls` 中填入类似 `turns:turn.example.com:5349?transport=tcp` 的地址。每组 URL 共用一组短期用户名和凭据。服务器证书须覆盖地址中的域名或 IP，`turnRoots` 每项提供一张可信 CA 的 DER 证书。SDK 不自动读取系统根证书。

配置可信 TURN/TLS 后，直连 UDP 和 TURN/UDP 均受阻时，ICE 可以在同一轮协商中选用 TLS。若本地 UDP 端点初始化失败，SDK 会尝试重建仅 TCP 端点。仅 TCP 模式缺少可信中继时建连失败，不降级到明文 TURN。双方独立配置，信令也要能通过各自网络访问。仅放行 HTTPS 代理的环境不一定允许 TURN/TLS。

## 数据通道与输入

同时启用 `input` 时，按[输入控制约定](input.md)完成能力协商。输入独占通道时可用 `Receiver::receiveNext` 同时读取两条通道。v3 快速副本借用移动通道传递，收发器负责校验和去重。下文的 `guardInput` 供自定义协议使用，`Receiver` 已内置该保护。

两条通道都接收 1 至 16384 字节的二进制消息。每条通道安排一个接收任务。音视频应使用媒体轨道。

| 通道 | 接口 | 约定 |
| --- | --- | --- |
| 可靠控制 | `send`、`receive` | 有序传递按下、释放、取消和输入心跳。发送队列满时等待 |
| 连续移动 | `trySendMotion`、`receiveMotion` | 双方约定后同时开启 `motion`。无序、零重传。返回 `Ok(false)` 时丢弃本次位置，下次发送最新位置或累计位移 |

两条通道间没有顺序保证。移动事件要带触点代次和序号，上层丢弃已结束触点的消息，释放事件携带最终位置。经 TLS 中继时，底层 TCP 重传仍可能延迟移动消息。

被控端先确认输入权限，再调用 `guardInput`。每轮输入授权保留一个 `InputGuard`。回调应快速返回，输入投递和释放操作共用一个有序队列，不能在回调内再次调用同一个保护对象。

- `apply` 投递可靠输入，`heartbeat` 续期。两者共用严格递增的序号。控制端在授权有效期内定期发心跳，即使长按期间没有新动作。
- `applyMotion` 只投递上层已校验的移动。移动、重复序号和其他网络流量不续期。返回 `false` 表示本次事件未投递。
- 失焦、切换目标或撤权时调用 `stop`。超时、连接关闭或对象销毁也触发释放。每个保护对象只释放一次，过期后不接受新输入。恢复前重核权限并更换输入代次。

## 路径和统计

`selectedPath()` 返回当前选中的候选对。任一侧使用中继时，`kind` 为 `Relay`。两侧均为 host 候选时，回环记作 `Loopback`，匹配本地活动网卡前缀的其他设备记作 `Lan`。其余直连统一为 `Direct`。虚拟网卡和重叠网段可能影响判断，分类只用于诊断。

`protocol` 描述 ICE 候选协议，`localRelay` 描述本端到 TURN 的传输方式。两端均显示 `Some(Tls)` 和 `protocol = "udp"` 时，两端通过 TCP 上的 TLS 访问中继，中继端口之间仍使用 UDP。仅对端使用中继时，本端 `localRelay` 为空。

`stats()` 提供当前候选对的 ICE 往返时间、累计包数、字节数和本地发送丢弃数。路径变化后重新取基准。本地丢弃数不能直接换算成网络丢包率。路径、统计或往返时间暂不可用时保留 `None`，不要填零。

## 关闭与重连

正常结束时调用 `close()`。失联后先停止旧输入、关闭旧连接，再重新协商。已建立的连接不会无缝迁移到新路径。

| 错误 | 处理 |
| --- | --- |
| `Timeout`、`Disconnected`、`NoCandidates` | 可用 `ReconnectPolicy::connect` 有限重试。无候选时检查绑定地址、中继凭据和 CA |
| `AccessDenied` | 立即停止，重新确认设备身份和授权 |
| `InvalidConfig`、`MotionDisabled` | 核对功能开关、网络配置和双方协商结果 |
| `InvalidDescription`、`InvalidCandidate`、`Protocol` | 终止本轮，核对会话归属、信令格式和数据通道约定 |
| `InvalidSize` | 校验消息长度，避免原样重发 |
| `Transport` | 检查底层错误，清除敏感信息后再记录 |

重连默认最多尝试 3 次，包含首次立即尝试。每次回调都要复核目标和权限、生成新信令。单次默认限时 20 秒，包含整个回调。失败后从 250 毫秒开始加倍等待，间隔上限 2 秒。取消等待即可停止后续重试。

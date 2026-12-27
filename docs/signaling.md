# 会话与信令

Core 提供消息、校验和单轮会话状态。Server 管理账号、设备、配对记录、在线连接和授权。Client 负责确认授权、接入 WebRTC、停止输入和释放设备。传输协议由接入方选择。

## 依赖与入口

同级仓库开发时，Server 只需引入以下依赖。

```toml
[dependencies]
yuki-remote-core = { path = "../YukiRemote-Core", default-features = false, features = ["json"] }
```

| 入口 | 用途 |
| --- | --- |
| `session::SessionAccess` | 求请求、本机支持和已授权能力的交集 |
| `session::Session` | 绑定双方设备、会话编号、权限上限和本地截止时刻 |
| `signaling::identity` | 账号登录、设备认证、配对、撤销和退出 |
| `signaling::Envelope`、`Signal` | 在同一会话中传递邀请、SDP、候选和状态 |
| `signaling::json::Message` | 开启 `json` 后用 `encode` 和 `decode` 收发一条完整消息 |

默认构建不需要 Serde。端点启用 `network` 后，原来的 `network::Offer` 和 `network::Answer` 与信令模块使用同一类型。

## JSON v1

每条消息都是一个完整的 UTF-8 JSON 对象。传输层先限制帧长，再解码并核对消息方向。不要把底层 Serde 反序列化成功当成校验通过。当前版本拒绝未知字段、无效编号、重复权限和空权限列表。

```json
{
  "version": 1,
  "body": {
    "session": {
      "session": "00000000000000000000000000000001",
      "from": "00000000000000000000000000000002",
      "to": "00000000000000000000000000000003",
      "sequence": 1,
      "signal": { "invite": ["video", "input"] }
    }
  }
}
```

- 账号、设备、请求和会话编号分别使用不同类型，均为非零的 32 位小写十六进制字符串。编号本身不证明身份。
- 每个方向的序号从 1 开始，逐条加 1，小于 2 的 53 次方。传输层须保证每个方向可靠有序。
- JSON 整帧上限 800 KiB，身份消息上限 40 KiB。解码后的 SDP 上限 128 KiB。每个方向最多 128 条增量候选，每条最多 2048 字节。
- 生产环境使用受保护的连接。禁止把认证材料、消息正文、SDP、候选地址或中继凭据写入日志。

## 账号、设备和配对

身份消息以 `identity.request` 或 `identity.response` 区分方向。请求含 `id` 和 `action`，响应含同一 `id` 和 `result`。Server 只接受请求。Client 只接受已认证服务端的响应。

1. 用户登录用 `Login`，已登记设备认证用 `Authenticate`。服务端返回 `Challenge`，客户端以同一请求号提交 `Prove`。认证实现负责校验证明、时限和一次性使用，成功后返回 `Authenticated`。Core 不验证凭据。
2. 控制端发 `Pair`，服务端从已认证连接确定控制设备，向目标设备发 `PairPrompt`。只有指定被控端可以在有效期内回复 `ApprovePair` 或 `RejectPair`。服务端核对请求号、账号、双方设备和当前策略。用 `Grant::permits` 检查范围，无人值守必须单独同意。
3. 保存授权成功后通知双方 `Paired`。失败用 `Failed`，不回传内部错误详情。账号登录不能代替配对。
4. `RevokeDevice` 经校验后撤销设备，通知相关端 `DeviceRevoked`，结束关联会话。退出使用 `Logout` 和 `LoggedOut`。凭据、挑战和配对请求的存储与过期清理由 Server 负责。

## 单轮会话

1. 双方使用同一个全新会话编号。按控制端、被控端的固定顺序创建 `Session`。调用方核对当前授权，限制最大时长并安排定时检查。Server 需要防止重建已结束的会话编号。
2. 本端发送用 `outgoing`，接收或中转用 `apply`。发送方身份来自已验证的连接或可信转发端。不要用消息里的 `from` 自证身份。中转端只转交已通过检查的原消息。
3. 控制端发 `Invite`，被控端发 `Accept` 或 `Reject`。确认权限不得超出请求和本地上限。通过 `accepted` 获取协商结果，用于配置轨道。
4. 双方事先约定由哪一端发 `Offer`，另一端回 `Answer`。每端发出自己的 SDP 后才可发送 `Candidate`，用 `CandidatesDone` 结束本方向的候选交换。完整 SDP 可跳过增量候选。中转不按信令连接的地址族过滤候选。
5. 本地 WebRTC 建连成功后各发一次 `Connected`。双方确认后才能从 `active` 取得操作权限。执行每种操作还要核对对应的 `Capability`。
6. 任一端可发 `Close`，被控端可发 `Revoke`。本地断线、管理员撤销等情况调用 `end`。到期时调用 `phase(now)` 触发过期。状态机不自带计时线程，结束时调用方须同时停止输入、媒体和连接。
7. 发送失败、序号缺失或连接丢失时结束本轮。重连须重新核对权限、更换会话编号和输入代次，不能复用旧的 SDP、候选或输入快照。

## 离线复测

```sh
cargo test --locked --features json --lib --test session --test signalingJson
cargo test --locked --features json,network --test signalingJson
```

[会话测试](../tests/session.rs)覆盖状态顺序和授权边界。[JSON 测试](../tests/signalingJson.rs)在内存中模拟控制端、转发端和被控端，无需启动服务。

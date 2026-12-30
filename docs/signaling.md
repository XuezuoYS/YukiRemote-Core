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

一帧一个 UTF-8 JSON 对象。传输层先限制帧长，再用 `Message::decode` 检查版本、字段和负载。直接用 Serde 会跳过部分检查。解码成功后还要核对身份、消息方向和会话状态。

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

- 账号、设备、请求和会话编号分别使用不同类型，均用 32 个小写十六进制字符，表示非零的 128 位整数。
- 每个会话的两个方向独立计数，序号从 1 开始，逐条加 1，小于 2 的 53 次方。传输层须保证每个方向可靠有序。
- JSON 整帧上限 800 KiB，身份消息上限 40 KiB。解码后的 SDP 上限 128 KiB。每个方向最多 128 条增量候选，每条最多 2048 字节。
- 权限名为 `video`、`audio`、`input`、`files`、`terminal`。权限列表不能为空或重复。无人值守由配对授权的 `unattended` 单独表示。
- 生产环境使用经过身份验证的加密连接。禁止把认证材料、消息正文、SDP、候选地址或中继凭据写入日志。

## 账号、设备和配对

身份消息放在 `body.identity` 中。Server 只接收 `request`，Client 只接收可信服务端的 `response`。请求含 `id`、`action`，响应含 `id`、`result`。请求号用于关联同一次操作。配对提示和撤销通知可能由服务端主动发出。

| 操作 | 请求 | 响应 |
| --- | --- | --- |
| 账号登录、设备认证 | `login`、`authenticate`、`prove` | `challenge`、`authenticated` |
| 在线设备 | `heartbeat`、`updateDevice`、`listDevices` | `heartbeatAck`、`deviceUpdated`、`devices` |
| 同账号授权 | `setGrant`、`removeGrant` | `paired`、`grantRemoved` |
| 配对 | `pair`、`approvePair`、`rejectPair` | `pairPrompt`、`paired`、`pairRejected`、`temporaryPaired` |
| 访客与临时入口 | `guest`、`openTemporary`、`closeTemporary` | `guestReady`、`temporaryOpened`、`temporaryClosed` |
| 临时申请 | `accessTemporary` | `temporaryPrompt`、`temporaryPaired`、`pairRejected` |
| 用户配置 | `settings` | `settings` |
| 会话 ICE 配置 | `iceConfig` | `iceConfig` |
| 会话预留与结束通知 | `prepareSession` | `sessionReady`、`sessionEnded` |
| 撤销设备、退出 | `revokeDevice`、`logout` | `deviceRevoked`、`loggedOut` |
| 失败 | — | `failed`，原因见 [Failure](../src/signaling/identity.rs) |

```json
{"version":1,"body":{"identity":{"request":{"id":"00000000000000000000000000000001","action":{"login":{"account":"alice","device":"ffffffffffffffffffffffffffffffff"}}}}}}
```

`account` 登录名上限 256 字节，`method` 上限 64 字节，`challenge` 上限 4096 字节，`proof` 上限 16 KiB。以上文本不能全为空白或包含控制字符。挑战和配对提示的 `expiresInSeconds` 必须大于零。

- 认证服务把挑战绑定到连接、设备和请求号，校验证明、时限和一次性使用。Core 只验证格式。
- 配对时从已认证连接确定控制设备。只接受指定被控端在有效期内的答复。核对请求号、账号、设备和策略，用 `requested.permits(&approved)` 限制授权范围。长期授权持久化成功后再通知双方。临时授权仅在当前连接有效。
- 设备撤销后拒绝新会话，通知在线端并结束相关会话。服务端清理失效凭据、挑战和配对请求。失败响应不应包含内部错误详情。

### 设备与临时访问

- `updateDevice` 只设置当前设备的 name 和 platform，分别最多 96 和 48 个 UTF-8 字节。`listDevices` 以 after 为排他游标，返回按设备编号升序排列的 items 和 more，每页最多 32 台。outgoing 表示本机控制对方的授权，incoming 表示对方控制本机的授权。lastSeen 为 Unix 秒。
- `setGrant` 和 `removeGrant` 的 host 取自当前连接。控制端用 `pair` 提交 host 和 requested。申请免确认时显式设置 unattended。需要人工确认时，服务端另分配提示编号。被控端按提示编号答复，控制端按原请求号接收结果。
- `guest` 取得临时身份。`openTemporary` 提交 approved 和可选 verifier，返回 9 位数字字符串 code，保留前导零。控制端通过 `accessTemporary` 提交 code、requested 和可选 password。省略 password 时逐次确认。临时申请、权限上限和批准结果的 unattended 必须为 false。
- 被控端可启用 `temporary-password` 特性，调用 `signaling::proof::temporaryPassword()` 生成 16 位随机大小写字母和数字。每次生成新密码，使用 16 字节随机盐计算 Argon2id v19，内存 19456 KiB、迭代 2 次、并行度 1、输出 32 字节。verifier 使用标准 PHC 字符串，参数顺序为 `m=19456,t=2,p=1`。只有控制端在加密连接内提交原密码。禁止记录或同步密码、临时代码和校验值。
- 身份消息仍使用 JSON v1。旧实现不能解码新增操作，客户端与服务端应配套升级。配对提示、授权变化和撤销可能异步到达，按消息类型及关联编号分发。

### 账号与设备证明 v1

[proof 模块](../src/signaling/proof.rs)提供方法名和 LoginProof。沿用现有 Challenge 和 Prove，外层 JSON 版本仍是 1。只在已验证服务端证书的加密连接内提交密码。禁止用 TLS 早期数据发送登录请求。

1. 首次登录用 Login 提交登录名和新的随机设备编号。后续可用 Authenticate 提交已绑定的设备编号。
2. 对应方法为 `password-ed25519-v1` 和 `ed25519-v1`。服务端生成挑战字符串 `YukiRemote/identity/v1/<方法名>/<随机值>`，随机值为 32 字节的无填充 Base64URL。客户端核对方法、前缀和请求号，用专属设备私钥对整个挑战字符串的 UTF-8 字节做 Ed25519 签名。
3. Login 的 proof 是 LoginProof 序列化出的 JSON 字符串，包含 password、publicKey 和 signature。Authenticate 的 proof 直接使用签名字符串。32 字节公钥和 64 字节签名均采用无填充 Base64URL。密码不超过 512 字节。
4. 服务端只在发起连接上接受相同请求号的证明。挑战 30 秒有效，一次验证即消耗。设备编号与公钥各自唯一。登录不允许替换已有密钥、跨账号绑定或恢复被撤销的设备。
5. 登录态绑定当前连接。Logout 结束登录，重连重新验证。不要将设备私钥放入偏好同步或日志。

## 用户配置

启用 json 后使用 [settings](../src/signaling/settings.rs) 的 Operation 和 Reply。外层沿用身份请求号。以下为 action 部分的保存示例。

```json
{"settings":{"save":{"scope":"account","base":0,"contents":{"preferences":{"theme":"system","fullscreen":false,"volume":70,"showStats":false}}}}}
```

| 操作 | 参数 | 正常结果 |
| --- | --- | --- |
| history | scope、kind | history 按版本倒序返回 version、savedAt 和可选 restoredFrom |
| read | scope、kind、可选 version | snapshot 含版本和完整正文，省略版本读取最新值 |
| save | scope、base、contents | changed 含范围、类别和新版本号 |
| restore | scope、kind、base、version | changed，旧快照复制为新版本 |

范围为 account 或 device，分别表示账号共享和当前设备专属。各类别独立计数。无快照时 base 为 0，之后使用最新版本号。版本不匹配返回 conflict 和 current，查不到目标版本返回 missing。共享变更还会通过登录请求号通知其他在线设备。通知只用来提示重新读取，不能替代重连后的主动同步。

- preferences 保存主题、全屏、音量和状态显示。音量范围 0 至 100。
- quality 保存宽高、帧率、码率、编码偏好和低延迟选项。宽高各 1 至 8192，帧率 1 至 480，码率 1 至 1000000 Kbps。实际参数仍需协商。
- keyMap 最多 128 条，每个来源对应 1 至 8 个有序目标。空列表清空全部映射。使用 bindings 的 Source 和 Target，与 input::mapping 共用校验。应用新映射前释放旧按键状态。
- emulator 保存原生画面与输入偏好、导航栏、旋转角度和是否记住实例。旋转允许 0、90、180、270 度。实例地址、命令和凭据不参与同步。

每版正文按紧凑 JSON 计最多 24 KiB，保留最近 20 版。仅使用明确声明的字段，不接受任意 JSON 补丁。配置不改变身份和权限，禁止记录配置正文。

## 单轮会话

1. 每轮先从 Server 取得全新会话编号。控制端用 `prepareSession` 提交 host 和 requested，收到 `sessionReady` 后须在 expiresInSeconds 内发出邀请。单次授权在预留成功时消耗。按控制端、被控端的固定顺序创建 `Session`。调用方核对当前授权，限制最大时长并安排定时检查。Server 需要防止重建已结束的会话编号。
2. 端点发送用 `outgoing`，接收或中转用 `apply`。两者都会推进本地状态，同一消息在同一实例只处理一次。发送方身份来自已验证的连接或可信转发端。不要用消息里的 `from` 自证身份。中转端只转交已通过检查的原消息。
3. 控制端发 `Invite`，被控端发 `Accept` 或 `Reject`。邀请至少有一项能力符合本地策略。被控端通过 `Accept` 确认的每项权限都必须在请求和本地策略内。通过 `accepted` 获取协商结果，用于配置轨道。
4. 双方事先约定由哪一端发 `Offer`，另一端回 `Answer`。每端发出自己的 SDP 后才可发送 `Candidate`，用 `CandidatesDone` 结束本方向的候选交换。完整 SDP 可跳过增量候选。中转不按信令连接的地址族过滤候选。
5. 交换完 Offer 和 Answer 后，本地 WebRTC 建连成功的端点各发一次 `Connected`。发出确认后本端停止发送候选。双方确认后才能从 `active` 取得操作权限。执行每种操作还要核对对应的 `Capability`。
6. 任一端可发 `Close`，被控端可发 `Revoke`。收到 `sessionEnded` 时按 session 查找本轮并调用 `end(reason)`。通知由服务端发出，不占端点的消息序号。信令断线时主动结束本地会话。到期时调用 `phase(now)` 触发过期。状态机不自带计时线程，结束时调用方须同时停止输入、媒体和连接。
7. 发送失败、序号缺失或连接丢失时结束本轮。重连须重新核对权限、更换会话编号和输入代次，不能复用旧的 SDP、候选或输入快照。

### 会话 ICE 服务

双方在 Accept 后各自提交含 session 的 `iceConfig`。服务端未开启时返回 unavailable。核对响应的 session 和请求号。stun 与 turn 分别为 URL 列表。为 STUN 建立无凭据的 IceServer，为 TURN 使用返回的 username 和 credential。expiresInSeconds 表示可新建分配的剩余秒数。不要记录这些内容或跨设备复用。

按端点实际能力筛选 URL。使用 turns 时启用 turn-tls 并设置可信根。仅 TCP 时启用 tcpOnly。内置中继需要两端均收集中继候选。转发路径只能连接本轮另一端，不要尝试从第三台设备访问中继候选。

### 接入边界

- 会话阶段依次为 `New → Invited → Accepted → Offered → Connecting → Active`，结束后进入 `Ended`。拒绝、关闭、过期、撤销和断线分别保留首次结束原因。
- 信令版本、输入能力版本和媒体格式是三件独立的事。现有 JSON 消息没有携带编码偏好或输入代次。端点需另行约定，扩展协议时同步更新 Core 和兼容测试。
- 身份消息的 `id` 用于关联请求，不提供去重或防重放。`DeviceRevoked` 作用于设备，`Signal::Revoke` 只结束对应会话。

## 主控配置兼容性

登录前可以发送一次 `settingsSupport`。收到同一请求号的 `settingsSupported` 即可继续在这条连接上登录。旧服务端可能直接断开，新客户端需重新建立连接，按旧流程登录并停用新版同步。该查询不建立身份，也不给访客读取配置的权利。

原有 `quality`、`keyMap` 内容保持原样。新增的 `streamQuality` 复用桌面 Quality，以 fps 配合 resolution 或 bitrate。新增的 `layouts` 按 app 和 aspect 唯一标识方案，最多 64 套，每套沿用单套键位校验，仅允许 Android 导航键和触点目标。空数组可清除全部方案，整份内容仍限 24 KiB。

## 离线复测

```sh
cargo test --locked --features json --lib --test session --test signalingJson
cargo test --locked --features json,network --test signalingJson
```

[会话测试](../tests/session.rs)覆盖状态顺序和授权边界。[JSON 测试](../tests/signalingJson.rs)在内存中模拟控制端、转发端和被控端，无需启动服务。

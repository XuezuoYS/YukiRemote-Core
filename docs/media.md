# 媒体层接入与分发

## 安装包

Windows x64 完整版把动态库和使用它们的程序放在同一目录。用户无需安装 FFmpeg、修改 PATH 或下载命令行工具。硬件编解码仍需兼容的显卡驱动。只做终端或信令时关闭 `ffmpeg`。启用原生编解码的程序启动前必须备齐 DLL。

开发者使用 FFmpeg 8 共享版 SDK，设置 `FFMPEG_DIR` 指向含 include、lib、bin 的目录。Windows 也可以把 [FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases) 的 Win64 LGPL shared 8.1 压缩包放进 runtime，解压后保留原目录名。构建时不自动联网。

```powershell
$env:FFMPEG_DIR = (Resolve-Path runtime/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1).Path
cargo build --locked --features ffmpeg,streaming
./scripts/prepareMedia.ps1 -Destination dist/media
```

打包脚本只接受指定 SHA-256 的压缩包，将 avcodec-62、avutil-60、swresample-6 三个 DLL、许可证和校验清单放入新目录。上游同名资产会更新，发布时保存确切版本。升级时一起核对头文件、导入库、动态依赖、来源和许可，再更新脚本。自选 SDK 要单独核查依赖。

公开分发前按 [FFmpeg 官方清单](https://ffmpeg.org/legal.html) 检查构建参数，禁用 GPL 和 nonfree，核对外部库、专利及目标地区要求。在下载页与应用中注明使用 FFmpeg，附齐对应许可文本、可获取的匹配源码、修改和构建说明，允许用户替换兼容动态库并调试修改。脚本只负责准备运行文件。

## 一次会话

1. 双方先协商能力和同一种视频格式。用 `Tracks::new(&access, video, audio)` 设置 `NetworkConfig.tracks` 后再发起或应答。默认关闭。重连时重新授权并重建编解码器和反馈状态。
2. 采集方用单调时钟记录采集时间。把原始帧送入 `FrameScheduler::offer`，定期用 `update` 提交各阶段可持续上限，用 `take` 取未过期的新帧。降帧立即生效，恢复时每秒最多增加 5 FPS。避免积压，也不补重复帧。
3. 在独立媒体线程上创建并使用同步的 `Codec` 或 `AdaptiveEncoder`。每次 push 可能返回零到多个结果，依次发送。结束时用 finish 排空。音频和视频分开收发，避免阻塞控制消息。
4. `sendVideo` 和 `sendAudio` 每次提交一个完整编码单元。RTP 时间戳取同一采集时间轴换算后的低 32 位，接收端按轨道处理回绕。每个连接按轨道持续读取，视频重排和丢包检测由 `receiveVideo` 驱动。
5. 发送端定期调用 `videoFeedback(queue)`，传入实测排队时长。有新 RTCP 报告时将结果交给 `AdaptiveEncoder::adapt`，按丢包、排队和相对基线的 ICE 往返延迟调整目标。没有新报告就维持原值。`adapt` 返回的尾包要在下一帧前发完。

| 轨道 | 原始输入 | 编码单元 | 时钟 |
| --- | --- | --- | --- |
| 视频 | 紧密排列的 8 位 NV12，宽高为偶数 | H.264 或 HEVC Annex B，AV1 低开销 OBU，上限 8 MiB | 90 kHz |
| 音频 | 双声道交错 S16，每声道 960 个样本 | Opus，20 ms，最多 1275 字节 | 48 kHz |

Windows 的 NVIDIA 路径使用 NVENC 和 CUDA，AMD 使用 AMF 和 D3D11VA。为避免部分驱动改变画面尺寸，AMD AV1 暂要求宽为 64 的倍数、高为 16 的倍数。1920×1080 可协商 HEVC 或 H.264。没有可用设备时返回错误，不自动切换软解。
## GPU 帧和调码

- 主存输入使用 `Codec::videoEncoder` 或 `AdaptiveEncoder::new`。硬解后要直接转码时，用 `GpuDecoder::push` 取得 `GpuFrame`。首帧用于创建 `Codec::surfaceEncoder` 或 `AdaptiveEncoder::fromSurface`，随后将首帧和后续帧都交给 `pushSurface`。结束时依次排空解码器和编码器。
- 表面直传要求同一硬件帧池、NV12 和相同画面尺寸。提交后尽快释放帧，避免耗尽解码表面。解码器或帧池更换后重建编码器。此路径不把原始像素下载到主存，仍有压缩包复制，也不保证驱动内部完全没有设备间复制。桌面采集和显示尚未接入。
- 表面调码使用 `adaptSurface` 并传入当前帧，随后仍要提交该帧。NVENC 在同一编码上下文更新目标，实际码率随画面复杂度变化。AMF 先尝试创建新编码器，成功后切换并排空旧编码器，短时间内需要两份编码资源。创建失败时原编码器仍可用。

## 视频丢包恢复

首包建立序号基准。正常到达的包立即组帧。缺包时最多等待 6 ms，窗口上限 64 包，忽略重复包和已经跳过的迟到包。超时或超窗后跳过缺口，放弃受影响的帧，自动发送 RTCP PLI。解码器丢失参考帧时也可调用 `requestKeyframe`。两种请求共用 250 ms 的最短间隔。

发送端在准备好下一帧时调用 `takeKeyframeRequest`，把返回值传给 `push` 或 `pushSurface` 的 key 参数。多个未处理请求合并一次。若读取后丢弃源帧，调用方应保留请求到下一次实际编码。

## 验证

[轨道测试](../tests/streaming.rs) 演示授权、回环、收发与调码。[编解码测试](../tests/codec.rs) 检查像素、时间戳和合成帧吞吐。双显卡测试要求两套驱动均可用，单卡可用测试名筛选，例如 nvidiaHevc。

```sh
cargo test --locked --features streaming --test streaming
cargo test --locked --all-features --test codec --test streaming -- --include-ignored --test-threads=1 --nocapture
```

合成帧吞吐不包含桌面采集、网络传输或实际显示。最终帧率按[会话约定](architecture.md)验收。

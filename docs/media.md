# 媒体层接入与分发

| 需求 | Cargo 功能 |
| --- | --- |
| 帧率调度、码率控制、播放策略 | `media` |
| WebRTC 轨道和 RTCP 反馈 | `streaming` |
| 原生编解码与 Windows 采集设备 | `ffmpeg` |
| Windows 端到端回环 | `streaming,ffmpeg`，联合输入时另加 `input` |

## 安装包

Windows x64 发布包应把运行库放在程序同一目录，用户无需自行安装 FFmpeg。硬件编解码仍需兼容的显卡驱动。只做终端或信令时关闭 `ffmpeg`。启用原生编解码的程序启动前必须备齐 DLL。

开发时可用 FFmpeg 8 共享版 SDK，设置 `FFMPEG_DIR` 指向含 include、lib、bin 的目录。Windows 发行包固定使用 [2026-12-26 的 Win64 LGPL shared 8.1 构建](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-12-26-12-40)。上游 latest 会变，使用下表固定版本。Client 日常打包只需 SDK 和 Core 仓库随附的许可文本。后两份归档和外部库缓存仅在 Core 维护源码包时需要。文件按表中名称放在 Core 的 runtime 下。

| 本地文件 | 下载内容 |
| --- | --- |
| [sdk-20261226.zip](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-26-12-40/ffmpeg-n8.1.4-49-gaa9f7a5289-win64-lgpl-shared-8.1.zip) | SDK，解压到 runtime 并保留顶层目录 |
| [ffmpeg-20261226.tar.gz](https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/aa9f7a5289e6f597d472ac07999080a699975ce7) | FFmpeg 源码 |
| [recipes-20261226.tar.gz](https://codeload.github.com/FFmpeg-Builds/FFmpeg-Builds/tar.gz/a205323295fe2ab7b3b7c459c73cd5b025fdce48) | 上游构建脚本和补丁 |

在 Core 根目录用 Python 3.11 或更高版本操作。以下命令核对 SDK，提取三个 DLL 和 LGPLv3 文本，附上 GPLv3 全文、外部库声明、构建说明、源码链接和 DLL 摘要。目标目录需为新目录。

```powershell
$env:FFMPEG_DIR = (Resolve-Path runtime/ffmpeg-n8.1.4-49-gaa9f7a5289-win64-lgpl-shared-8.1).Path
python scripts/cargoBuild.py build --locked --features ffmpeg,streaming
./scripts/prepareMedia.ps1 -Destination dist/testing/media
python scripts/mediaDistribution.py dist/testing/media --verify
```

Client 调用同一份[分发脚本](../scripts/mediaDistribution.py)。默认路径只读取 DLL、SDK 许可和 [Core 保存的许可文本](../licenses/ffmpeg)，无需联网或生成源码 ZIP。允许用户替换兼容动态库并调试修改。

## FFmpeg 源码发布

当前版本的 [FFmpeg-source.zip](https://github.com/XuezuoYS/YukiRemote-Core/releases/download/dependency-ffmpeg-n8.1.4-49-gaa9f7a5289-20261226/FFmpeg-source.zip) 和 SHA256SUMS 由 [Core 依赖 Release](https://github.com/XuezuoYS/YukiRemote-Core/releases/tag/dependency-ffmpeg-n8.1.4-49-gaa9f7a5289-20261226) 提供。下载附件，GitHub 自动生成的 Source code 仅含 Core 快照。所有使用相同 DLL 的 Client 版本共用这份归档，发布页应在安装包旁明确给出源码链接。

仅在首次发布、依赖升级或复核源码时执行以下步骤。

1. 准备上表三个文件。已有本版 ZIP 时，可从中取出两份 tar.gz，并用 `python scripts/mediaSources.py --restore 路径/FFmpeg-source.zip` 恢复 `runtime/external/`。首次从上游获取时，在 Python 虚拟环境安装 `dulwich==1.2.22`，运行 `python scripts/mediaSources.py --fetch`。摘要不符时先核查来源。
2. 已有上一步的运行库目录时，执行以下两条命令。也可以直接用 `./scripts/prepareMedia.ps1 -Destination 新目录 -Sources` 一次生成运行库和源码包。

```powershell
python scripts/mediaDistribution.py dist/testing/media --sources
python scripts/mediaDistribution.py dist/testing/media --sources --verify
```

3. 脚本按固定摘要核对上游归档、外部库和 Rust 依赖，从源码复核许可文本，再逐项检查 ZIP。输出位于 `dist/dependencies/dependency-ffmpeg-n8.1.4-49-gaa9f7a5289-20261226/`。将 `FFmpeg-source.zip` 和 `SHA256SUMS` 作为同名标签的 Release 附件上传，确认公开下载和 SHA-256 一致后再发布 Client。保留旧版附件。
4. 升级时按[各库核对记录](mediaLibraries.md)复核 DLL、补丁、配置、编译器及外部依赖。更新脚本中的版本、摘要和许可文本，同步修改 Client 关于页和发布说明里的链接。不要用新归档覆盖旧版本。

公开分发前按 [FFmpeg 官方清单](https://ffmpeg.org/legal.html) 核对许可和专利要求。包内 DEPENDENCIES.tsv 也列出未启用的组件，external/ 保留外部源码与运行库声明，来源见 mediaSources.tsv 和 Rust.tsv。

## 一次会话

1. 轨道默认关闭。按[会话约定](signaling.md)确认权限。使用视频时另行约定格式。用 `Tracks::new(access, video, audio)` 配置 `NetworkConfig.tracks` 后再发起或应答，`access` 为 `&SessionAccess`。重连时重新授权并重建编解码器和反馈状态。
2. 采集方用单调时钟记录采集时间。把原始帧送入 `FrameScheduler::offer`，定期用 `update` 提交各阶段可持续上限，用 `take` 取未过期的新帧。降帧立即生效，恢复时每秒最多增加 5 FPS。避免积压，也不补重复帧。
3. 在独立媒体线程上创建并使用同步的 `Codec` 或 `AdaptiveEncoder`。每次 push 可能返回零到多个结果，依次发送。结束时用 finish 排空。音频和视频分开收发，避免阻塞控制消息。
4. `sendVideo` 和 `sendAudio` 每次提交一个完整编码单元。RTP 时间戳取同一采集时间轴换算后的低 32 位，接收端按轨道处理回绕。每个连接按轨道持续读取，视频重排和丢包检测由 `receiveVideo` 驱动。
5. 调用 `videoFeedback(queue)` 传入实测排队时间。有新报告时交给 `AdaptiveEncoder::adapt` 或 `adaptSurface`，下一帧前发完返回的尾包。没有新报告时维持原值。

| 轨道 | 原始输入 | 编码单元 | 时钟 |
| --- | --- | --- | --- |
| 视频 | 紧密排列的 8 位 NV12，宽高为偶数 | H.264 或 HEVC Annex B，AV1 低开销 OBU，上限 8 MiB | 90 kHz |
| 音频 | 双声道交错 S16，每声道 960 个样本 | Opus，20 ms，最多 1275 字节 | 48 kHz |

普通硬件编解码路径使用 NVIDIA NVENC/CUDA 或 AMD AMF/D3D11VA。Windows 桌面回环两种显卡都用 D3D11VA 解码。为避免部分驱动改变画面尺寸，AMD AV1 暂要求宽为 64 的倍数、高为 16 的倍数。1920×1080 可协商 HEVC 或 H.264。没有可用设备时返回错误，不自动切换软解。

## GPU 帧和调码

- 主存输入使用 `Codec::videoEncoder` 或 `AdaptiveEncoder::new`。硬解后要直接转码时，用 `GpuDecoder::push` 取得 `GpuFrame`。首帧用于创建 `Codec::surfaceEncoder` 或 `AdaptiveEncoder::fromSurface`，随后将首帧和后续帧都交给 `pushSurface`。结束时依次排空解码器和编码器。
- 表面直传要求同一硬件帧池、NV12 和相同画面尺寸。提交后尽快释放帧，避免耗尽解码表面。解码器或帧池更换后重建编码器。此路径不把原始像素下载到主存，仍有压缩包复制，也不保证驱动内部完全没有设备间复制。Windows 桌面路径也可直接使用 D3D11 表面。
- 表面调码使用 `adaptSurface` 并传入当前帧，用帧取得表面池。同一帧只提交一次。NVENC 在同一编码上下文更新目标，实际码率随画面复杂度变化。AMF 先尝试创建新编码器，成功后切换并排空旧编码器，短时间内需要两份编码资源。创建失败时原编码器仍可用。

[码率控制器](../src/media/pacing.rs)每 500 ms 最多调整一次。关键帧请求至少 2 次、丢包率达到 3%、排队达到 30 ms 或 ICE 往返时间比基线增加至少 60 ms，任一条件满足即下调约 25%。连续三个低丢包、低延迟且没有关键帧请求的窗口后上调约 10%，始终受配置上下限约束。

## 视频丢包恢复

首包建立序号基准。正常到达的包立即组帧。缺包时最多等待 6 ms，窗口上限 64 包，忽略重复包和已经跳过的迟到包。超时或超窗后跳过缺口，放弃受影响的帧，自动发送 RTCP PLI。解码器丢失参考帧时也可调用 `requestKeyframe`。两种请求共用 250 ms 的最短间隔。

双方在建连前可用 `Tracks::withRetransmission()` 启用视频 NACK。此时首包先等 6 ms，允许关键帧头部迟到。每个缺包最多请求两次重传，最多等 45 ms，窗口为 256 包。超出等待预算仍走 PLI。适用于往返延迟较低、偶尔丢包的路径，代价是部分帧延迟增加。

发送端在准备好下一帧时调用 `takeKeyframeRequest`，把返回值传给 `push` 或 `pushSurface` 的 key 参数。多个未处理请求合并一次。若读取后丢弃源帧，调用方应保留请求到下一次实际编码。

## 验证

[轨道测试](../tests/streaming.rs) 演示授权、回环、收发与调码。[编解码测试](../tests/codec.rs) 检查像素、时间戳和合成帧吞吐。双显卡测试要求两套驱动均可用，单卡可按测试名筛选。下面第二条命令含短暂的低电平音频播放。

```sh
cargo test --locked --features streaming --test streaming
cargo test --locked --all-features --test codec --test streaming --test desktop -- --include-ignored --test-threads=1 --nocapture
```

[GPU 图案测试](../tests/desktop.rs) 读回图像，检查分辨率、时间戳和像素变化。单测编解码吞吐不含桌面采集、网络传输或实际显示。最终帧率按[会话约定](architecture.md)验收。

## Windows 桌面回环

[桌面示例](../examples/desktop.rs) 在两个本机 WebRTC 端点之间传输 H.264，不保存画面。默认使用 GPU 生成的 2560×1440 动态图案，只有显式传入 `--desktop` 才采集桌面。运行时会显示预览窗口，注意桌面中的敏感内容。

```powershell
cargo run --locked --release --features streaming,ffmpeg --example desktop
cargo run --locked --release --features streaming,ffmpeg --example desktop -- --desktop --weak
```

- 默认 NVIDIA，`--amd` 选择 AMD。桌面模式按显卡的 DXGI 输出编号选屏，默认第一个，`--second` 选第二个。没有直连显示器的显卡无法复制桌面。仅支持横向无旋转、偶数宽高的 SDR 输出。显示模式变化或桌面切换导致 DXGI 访问丢失时，关闭旧会话并重新打开。
- `media::windows::Run` 的采集和渲染分别在两个 Tokio 阻塞线程运行。DXGI Desktop Duplication 只提交有桌面更新的帧，忽略纯指针更新。D3D11 视频处理器将 BGRA 转成 NV12。硬编码、WebRTC 收发后，D3D11VA 在接收端解码，视频处理器将纹理转入与解码画面等大的交换链，预览窗口按比例缩放。
- `--weak` 通过应用内 UDP 转发器给双向数据报各增加 10 至 13 ms 延迟，每 200 个丢 1 个，同时启用 NACK。它不限制带宽，也不修改系统网络配置。
- 默认每轮 8 秒，稳态帧率按去掉首秒后的有效时间计算，只统计不同时间戳的成功呈现提交。延迟从采集调用开始计到 Present 返回。它包含编码、回环、解码和渲染提交，未测量合成器丢帧或屏幕扫描。静止桌面、受刷新率限制的显示器和合成图案分别记录。

## 动态画质

`Run::sendWith` 在采集线程读取最新的 `Target`。`Target::fit` 接受宽高各 2 到 8192 像素、1 到 480 FPS、10,000 到 500,000,000 bit/s。硬件可能有更严格的限制。客户端可通过 `tokio::sync::watch` 传递用户选择，回调只读当前值，避免阻塞采集。原有 `Run::send` 沿用初始设置。

- 宽高是画面边界。保持源比例，取偶数尺寸，不放大。2560×1440 的上限遇到 1920×1080 桌面时，实际编码为 1920×1080。尺寸变化时在 GPU 上缩放，替换表面池和编码器，接收端调整交换链，不重连。
- 帧率是每秒最多采集的帧数。调整帧率会更新调度周期和编码器参数。需要重建时在采集间隔准备新编码器，先排空旧包再发送新帧。静态桌面要等下一次画面变化才能看到效果。
- 码率单位为 bit/s。只改码率时保持画面尺寸和调度周期，重设自适应上限。NVENC 就地更新码率，AMF 需要重建编码器，异步队列深度设为 1。拥塞反馈在送出当前帧后处理，从后续帧起降低目标。用相邻统计的字节增量乘 8 再除以秒数，可以得到编码输出码率。

手动验证可以在终端运行下列命令。启动后输入 `1280x720@60,8000000` 并回车，随后可继续输入新参数。合成图案的源尺寸固定为 2560×1440。

```powershell
cargo run --locked --release --features streaming,ffmpeg --example desktop -- --seconds=120 --interactive --target=1920x1080@75,16000000
```

## Windows 声音和同步

1. 双方协商 Audio 能力并开启 Opus 轨道。使用同一发送会话的起点生成音视频时间戳。音频和视频分别运行在独立阻塞线程上。
2. `Run::sendAudio` 使用 `AudioSource::System` 从默认播放端点采集系统混音。WASAPI 共享模式转换为 48 kHz 双声道 S16，每 20 ms 编码一次。无数据时补静音，不访问麦克风。`AudioSource::Process` 通过 Windows 进程回环只包含指定非零 PID 及其子进程。调用方负责验证实例和进程的对应关系。系统不支持或激活失败时返回错误，不改用默认播放端点。
3. 异机播放用 `Run::playAudio` 和 `AudioSink::Speakers`。同机回环用 `SilentProbe`，先解码再将输出清零，防止回授。两种模式都会向设备提交采样。不要在同一播放设备上同时采集并回放系统音。
4. 收到首包后按播放模式短暂缓冲。按时间戳放回乱序包，丢弃迟到包。缺包时衰减上一块，连续三块缺失且队列为空时重新定位播放时间。设备失效或切换后需在新端点重新打开。
5. 接收端给 `Run::playAudioWithMode` 和 `Run::renderWithMode` 传入相同的 `PlaybackMode`，共用一个 `AudioClock`。原有 `playAudio` 和 `renderSynced` 默认采用影音模式。

| 模式 | 示例参数 | 首包缓冲 | 视频早到时 |
| --- | --- | ---: | --- |
| 游戏 `Game` | `--mode=game` | 6 ms | 立即显示，画面可能领先声音 |
| 影音 `Cinema` | `--mode=cinema` | 12 ms | 等待音频，最长 80 ms |

两种模式都用设备排队采样数估算播放时刻。视频落后超过 90 ms 时只解码、不显示。音频时钟超过 150 ms 未更新或没有音轨时，视频独立运行。音画偏差取估算播放时刻与 Present 返回时刻之差的绝对值，未计入扬声器和屏幕响应。

## 音频和变档复测

```powershell
cargo test --locked --features ffmpeg --test audio -- --ignored --nocapture
cargo run --locked --release --features streaming,ffmpeg --example desktop -- --system-audio --seconds=12
cargo run --locked --release --features streaming,ffmpeg --example desktop -- --audio --weak --vary --seconds=600
```

第一条命令会短暂播放低电平测试音并在内存中检查系统回环。第二条采集真实系统混音。第三条只用合成音视频。桌面示例的播放端采用静音探测。`--seconds` 接受 4 到 3600 秒。`--vary` 每段秒数取总秒数除以 4 后向下取整，最长 30 秒，循环切换下列四档，不能与手动设置同时使用。

| 目标画面 | FPS | 码率 |
| --- | ---: | ---: |
| 2560×1440 | 90 | 32 Mbps |
| 1280×720 | 60 | 8 Mbps |
| 1280×720 | 60 | 5 Mbps |
| 1920×1080 | 75 | 16 Mbps |

固定 90 FPS 吞吐测试应关闭 `--vary`。变档测试另查尺寸变化、音频补偿、同步偏差和进程资源。

## 回归验证

- 在同一设备、相近负载下，分别用两种模式跑固定画质和动态画质。示例参数为 `--amd --audio --weak --mode=game --seconds=16`。去掉 `--amd` 测 NVIDIA，加上 `--vary` 测变档。记录显卡、驱动、后台负载和网络条件。
- 预览窗口会提前显示黑帧，统计从首个视频帧开始。首帧时间以会话起点为准。稳态延迟排除首秒采集的帧。对照采集、发送、接收、解码、呈现计数，区分采集不足、传输丢失和同步丢帧。
- `maxSwitchUs` 记录发送端显式变档的最长处理时间。每次变档后按采集时间取一秒，分别查看最长呈现间隔和最高延迟。两项包含重传及接收端等待，不能直接当成编码器耗时。
- 回环覆盖本机链路。发布前还要用真实桌面跨设备验证公网直连和中继，复测持续拥塞、音频端点切换、显示器变化与长时间运行。

## 音视频与输入联合复测

```powershell
cargo run --locked --release --features input,streaming,ffmpeg --example desktop -- --input --audio --weak --mode=game --seconds=16
```

`--input` 在同一连接中反向发送合成的键鼠事件。可加 `--amd` 或 `--vary`。默认用合成画面和静音探测，接收端只核对按键、累计位移和最终位置，不注入系统输入。

每毫秒生成一个合成位置，按实际调度时间批量补齐，按 8 ms 目标节拍处理。可靠延迟从发送调用开始，移动延迟从最新样本的模拟采集时刻开始，都计算到接收处理完成。仅统计生效的事件。采样数、发送数和生效数分别统计，不能把合并或乱序过滤都算成网络丢包。

## Windows 嵌入式播放

保留定时预览接口。嵌入 GUI 时用 `Run::renderFrames` 指定 DXGI 适配器序号，回调在解码线程借用 GPU 帧。`SharedVideo::convert` 输出 BGRA 的 D3D11 纹理指针，调用方跨回调持有时必须增加 COM 引用，用完释放。纹理池轮换复用，不要把指针当成永久不变的帧内容。

`Monitor::enumerate` 返回未旋转的活动屏幕、编码硬件和跨卡提示。`Source::Monitor` 打开前核对显卡、屏幕名和桌面坐标。显示器和编码设备不在同一显卡时，经暂存纹理读回并上传。切屏时先取消旧任务，再启动新任务。视频发送用 `sendUntil`，音频用 `sendAudioUntil` 和 `playAudioUntil`，取消回调需能快速返回。

启用 json 后可用 `desktop::Control` 交换桌面控制信息。消息限 4096 字节，首部为 YD 和版本字节 1。仅在已授权的活跃会话内处理。视频、系统声和输入分别检查权限。画质的两种预算互斥，接收端调用 `Quality::estimate` 验证档位并计算初始编码目标。

## 外部 RGBA 帧

Windows 端用 `Run::sendRgbaUntil` 接收 `RgbaSource`。启动时提供固定宽高，宽高为偶数且像素总数不超过 16777216。按从下往上的顺序写入紧密排列的 RGBA 数据，写满一帧返回 true，跳过重复帧返回 false。源尺寸改变时结束本次调用并释放输入。调用方负责决定是否重新打开源。

上传线程写动态纹理，复制到默认 D3D11 纹理后交给视频处理器，沿用桌面编码的画质切换、反馈和关键帧逻辑。Core 不加载模拟器组件。桌面控制消息只交换授权后的实例编号、原始尺寸和可用输入能力，不接受本机路径。

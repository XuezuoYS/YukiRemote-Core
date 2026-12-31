# Windows FFmpeg 外部库核对

仅适用于 n8.1.4-49-gaa9f7a5289-20261226 的 Win64 LGPL shared 版本。DLL 摘要见随包的 FFmpeg-SHA256.txt。源码、版本、来源和逐项核对依据见 [mediaSources.tsv](../scripts/mediaSources.tsv)。

## 怎么核对的

- 用 MSVC 的 `dumpbin /dependents` 分别检查三个 DLL。avcodec 导入 avutil 和 swresample，swresample 导入 avutil，其余直接导入为 Windows 的系统组件和运行库。没有独立导入的第三方编解码 DLL。
- 从这份 avcodec 调用 `av_codec_iterate`，用 `av_codec_is_encoder` 和 `av_codec_is_decoder` 区分方向。共发现 20 个以 lib 开头的编码器和 15 个解码器。下表省略 lib 前缀。注册可用不代表 YukiRemote 会用到每个编码器。
- 排除三个 DLL 共有的 configure 参数，再查库名、报错、源码路径等特征。清单中 codec、util、swr 分别对应三个 DLL。特征可以定位相关代码，不能单独证明静态链接的具体版本。版本来自同批构建脚本，源码摘要另行固定。上游没有提供完整链接映射。
- 只有 headers 或 recipe 标记的项目按构建输入保留。运行时可能加载的显卡驱动和系统 DLL 由设备环境提供，不随包复制。

## avcodec 注册的外部编解码器

| 方向 | 注册名 | 对应源码 |
| --- | --- | --- |
| 编解码 | aom-av1、jxl、jxl_anim、openh264 | aom、libjxl、openh264 |
| 编解码 | opencore_amrnb、opus、vorbis | opencore-amr、libopus、libvorbis |
| 编解码 | vpx、vpx-vp9 | libvpx |
| 仅编码 | kvazaar、mp3lame、oapv、openjpeg | kvazaar、libmp3lame、openapv、openjpeg |
| 仅编码 | rav1e、svtav1、theora、twolame、vvenc | rav1e、svtav1、libtheora、twolame、vvenc |
| 仅编码 | webp、webp_anim | libwebp |
| 仅解码 | aribb24、aribcaption、dav1d | libaribb24、libaribcaption、dav1d |
| 仅解码 | opencore_amrwb、rsvg、uavs3d | opencore-amr、librsvg、uavs3d |

## 其他核对结果

| 范围 | 对应源码或材料 |
| --- | --- |
| avcodec 的图像、字体和文本处理 | brotli、cairo、fontconfig、freetype、glib、harfbuzz、lcms2、libffi、libiconv、libpng、libxml2、pango、pcre2、pixman |
| avcodec 的视频与压缩功能 | lcevcdec、snappy、vmaf、xz、zimg、graphengine |
| avcodec 内 GLib 的数据库读取 | gvdb |
| avcodec 与 avutil | libva、onevpl、zlib |
| avutil 的设备接口 | opencl-loader、vulkan-loader。后者以 vulkan-1.dll 加载线索和上游构建脚本为依据 |
| swresample | soxr，另有 GCC libgomp 的源码路径 |
| 三个 DLL 的运行库 | MinGW-w64。随附 GCC 16.2.0 的 GPLv3 和运行库例外文本，另附 Rust 工具链许可 |
| 头文件 | AMF、ffnvcodec、OpenCL、Vulkan-Headers。AMF 仅取上游实际安装的 public/include 和许可 |
| 额外构建输入及可选子模块 | pango 的 FriBidi、libiconv 的 gnulib、libjxl 的 Highway、libvorbis 的 libogg、FreeType 的 dlg、PCRE2 的 sljit、VMAF 的 pthread-win32 |
| Rust | avcodec 中有 86 个可匹配版本的依赖路径。rav1e 和 librsvg 两份 Cargo.lock 合并后共 586 个注册表包，另 500 个只按锁文件收录 |

例如 shaderc 的启用参数在三个 DLL 中都能找到，去掉参数后只在 SDK 的 avfilter 和 swscale 中找到明确的 shaderc 和 glslang 实现特征。这两个 DLL 不随客户端分发。[Core 独立发布的 FFmpeg-source.zip](https://github.com/XuezuoYS/YukiRemote-Core/releases/tag/dependency-ffmpeg-n8.1.4-49-gaa9f7a5289-20261226) 内的 DEPENDENCIES.tsv 还包括其他平台、未启用和未分发的构建选项。

## 交付与复核

FFmpeg-THIRD-PARTY.txt 收录外部组件声明，包括 LAME、FreeType 署名，LCEVCdec 的 COPYING 和 LICENSE.md，以及上游随附的专利声明。源码包内的 external/ 保留原始许可文件。上游构建脚本和补丁见 recipes-20261226.tar.gz，Rust 依赖对照见 Rust.tsv。

升级任一 DLL 后，重新核对导入表、注册列表、运行库和构建脚本。对静态依赖有争议时应向构建方索取链接映射或自行构建复核。特别留意外部库的修改、可替换性及专利要求。源码归档和摘要校验不表示已获专利授权。

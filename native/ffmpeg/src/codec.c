#include <stdio.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <string.h>

#if LIBAVCODEC_VERSION_MAJOR != 62
#error This adapter targets the FFmpeg 8 ABI
#endif

typedef struct {
    AVCodecContext *ctx;
    AVPacket *packet;
    AVFrame *frame, *download;
    int encode, audio, amd;
    uint8_t *pixels;
    unsigned capacity;
} Codec;

typedef struct {
    const uint8_t *data;
    int size, width, height, key;
    int64_t pts;
} Output;

void yukiClose(Codec *s) {
    if (!s) return;
    av_packet_free(&s->packet);
    av_frame_free(&s->frame);
    av_frame_free(&s->download);
    avcodec_free_context(&s->ctx);
    av_free(s->pixels);
    av_free(s);
}

// Require the configured hardware format. A software fallback would hide failures.
static enum AVPixelFormat chooseSurface(AVCodecContext *ctx, const enum AVPixelFormat *formats) {
    const AVHWDeviceContext *dev = (const AVHWDeviceContext *)ctx->hw_device_ctx->data;
    enum AVPixelFormat target = dev->type == AV_HWDEVICE_TYPE_CUDA ? AV_PIX_FMT_CUDA : AV_PIX_FMT_D3D11;
    for (; *formats != AV_PIX_FMT_NONE; ++formats) if (*formats == target) return target;
    return AV_PIX_FMT_NONE;
}

static int openHardware(AVCodecContext *ctx, int amd, int d3d, int adapter) {
    AVDictionary *options = NULL;
    char index[16];
    if (adapter >= 0) {
        snprintf(index,sizeof(index),"%d",adapter);
    } else if (amd || d3d) {
        int result = av_dict_set(&options,"vendor_id",amd ? "0x1002" : "0x10de",0);
        if (result < 0) return result;
    }
    int result = av_hwdevice_ctx_create(&ctx->hw_device_ctx,
        (amd || d3d) ? AV_HWDEVICE_TYPE_D3D11VA : AV_HWDEVICE_TYPE_CUDA, adapter >= 0 ? index : NULL,options,0);
    av_dict_free(&options);
    if (result >= 0) ctx->get_format = chooseSurface;
    return result;
}

int yukiOpen(Codec **out, int format, int amd, int mode, int width, int height, int fps, int bitrate, const AVFrame *source, int adapter) {
    const int encode = mode == 1;
    static const char *names[][3] = {
        {"h264","h264_nvenc","h264_amf"},
        {"hevc","hevc_nvenc","hevc_amf"},
        {"av1","av1_nvenc","av1_amf"},
        {"libopus","libopus","libopus"}
    };
    if (format < 0 || format > 3) return AVERROR(EINVAL);
    const char *name=names[format][encode ? (amd ? 2 : 1) : 0];
    const AVCodec *codec=encode ? avcodec_find_encoder_by_name(name) : avcodec_find_decoder_by_name(name);
    if (!codec) return encode ? AVERROR_ENCODER_NOT_FOUND : AVERROR_DECODER_NOT_FOUND;
    Codec *s=av_mallocz(sizeof(*s));
    if (!s) return AVERROR(ENOMEM);
    s->encode=encode;
    s->amd=amd;
    s->audio=format==3;
    s->packet=av_packet_alloc();
    s->frame=av_frame_alloc();
    s->download=av_frame_alloc();
    AVCodecContext *ctx=s->ctx=avcodec_alloc_context3(codec);
    int result=AVERROR(ENOMEM);
    if (!ctx || !s->packet || !s->frame || !s->download) goto fail;
    // A missing low latency option must not silently change the codec contract.
#define SET_OPTION(name, value) do { \
    result = av_opt_set(ctx->priv_data, name, value, 0); \
    if (result < 0) goto fail; \
} while (0)
    ctx->thread_count=1;
    ctx->pkt_timebase=ctx->time_base=(AVRational){1,s->audio ? 48000 : 90000};
    if (encode) ctx->bit_rate=bitrate;
    if (s->audio) {
        ctx->sample_rate=48000;
        av_channel_layout_default(&ctx->ch_layout,2);
        ctx->sample_fmt=ctx->request_sample_fmt=AV_SAMPLE_FMT_S16;
        if (encode) SET_OPTION("application", "lowdelay");
    } else if (encode) {
        ctx->width=width;
        ctx->height=height;
        ctx->pix_fmt=AV_PIX_FMT_NV12;
        if (source) {
            result=AVERROR(EINVAL);
            if (!source->hw_frames_ctx || source->width!=width || source->height!=height ||
                (source->format!=AV_PIX_FMT_D3D11 && (amd || source->format!=AV_PIX_FMT_CUDA))) goto fail;
            AVHWFramesContext *frames=(AVHWFramesContext *)source->hw_frames_ctx->data;
            if (frames->sw_format!=AV_PIX_FMT_NV12) goto fail;
            ctx->colorspace=source->colorspace;
            ctx->color_range=source->color_range;
            ctx->pix_fmt=source->format;
            ctx->hw_frames_ctx=av_buffer_ref(source->hw_frames_ctx);
            result=AVERROR(ENOMEM);
            if (!ctx->hw_frames_ctx) goto fail;
        }
        ctx->framerate=(AVRational){fps,1};
        ctx->gop_size=fps*2;
        ctx->max_b_frames=0;
        ctx->flags|=AV_CODEC_FLAG_LOW_DELAY;
        ctx->rc_max_rate=bitrate;
        ctx->rc_buffer_size=bitrate/fps*2;
        if (amd) {
            SET_OPTION("usage", "ultralowlatency");
            SET_OPTION("quality", "speed");
            SET_OPTION("forced_idr", "1");
            SET_OPTION("async_depth", "1");
        } else {
            SET_OPTION("preset", "p2");
            SET_OPTION("tune", "ull");
            SET_OPTION("zerolatency", "1");
            SET_OPTION("delay", "0");
            SET_OPTION("forced-idr", "1");
        }
        SET_OPTION("rc", "cbr");
    } else {
        ctx->max_pixels=8192LL*8192;
        ctx->flags|=AV_CODEC_FLAG_LOW_DELAY;
        result=openHardware(ctx,amd,mode==2,adapter);
        if (result<0) goto fail;
    }
#undef SET_OPTION
    result=avcodec_open2(ctx,codec,NULL);
    if (result<0) goto fail;
    *out=s;
    return 0;
fail:
    yukiClose(s);
    return result;
}

// Input is borrowed for this call only. Packets need FFmpeg's zero padding.
int yukiSend(Codec *s, const uint8_t *data, int size, int64_t pts, int key) {
    AVCodecContext *ctx=s->ctx;
    if (!data) return s->encode ? avcodec_send_frame(ctx,NULL) : avcodec_send_packet(ctx,NULL);
    if (!s->encode) {
        av_packet_unref(s->packet);
        int result=av_new_packet(s->packet,size);
        if (result<0) return result;
        memcpy(s->packet->data,data,size);
        s->packet->pts=s->packet->dts=pts;
        return avcodec_send_packet(ctx,s->packet);
    }
    if (ctx->hw_frames_ctx) return AVERROR(EINVAL);
    AVFrame *f=s->frame;
    av_frame_unref(f);
    f->pts=pts;
    if (s->audio) {
        if (size!=ctx->frame_size*4 || ctx->sample_fmt!=AV_SAMPLE_FMT_S16) return AVERROR(EINVAL);
        f->format=ctx->sample_fmt;
        f->sample_rate=48000;
        f->nb_samples=ctx->frame_size;
        av_channel_layout_default(&f->ch_layout,2);
    } else {
        if (size!=ctx->width*ctx->height*3/2) return AVERROR(EINVAL);
        f->format=ctx->pix_fmt;
        f->width=ctx->width;
        f->height=ctx->height;
        if (key) f->pict_type=AV_PICTURE_TYPE_I;
    }
    int result=av_frame_get_buffer(f,32);
    if (result<0) return result;
    if (s->audio) memcpy(f->data[0],data,size);
    else {
        av_image_copy_plane(f->data[0],f->linesize[0],data,f->width,f->width,f->height);
        av_image_copy_plane(f->data[1],f->linesize[1],data+f->width*f->height,f->width,f->width,f->height/2);
    }
    return avcodec_send_frame(ctx,f);
}

// The output is valid until the next call. Return 0 when the queue is drained.
int yukiReceive(Codec *s,Output *out) {
    int result=s->encode ? avcodec_receive_packet(s->ctx,s->packet) : avcodec_receive_frame(s->ctx,s->frame);
    if (result==AVERROR(EAGAIN) || result==AVERROR_EOF) return 0;
    if (result<0) return result;
    if (s->encode) {
        out->data=s->packet->data;
        out->size=s->packet->size;
        out->key=!!(s->packet->flags&AV_PKT_FLAG_KEY);
        out->pts=s->packet->pts;
    } else {
        AVFrame *f=s->frame;
        out->pts=f->pts;
        if (s->audio) {
            if (f->format!=AV_SAMPLE_FMT_S16 || f->ch_layout.nb_channels!=2) return AVERROR(EINVAL);
            out->data=f->data[0];
            out->size=f->nb_samples*4;
        } else {
            if (!f->hw_frames_ctx) return AVERROR(EINVAL);
            AVFrame *cpu=s->download;
            av_frame_unref(cpu);
            result=av_hwframe_transfer_data(cpu,f,0);
            if (result<0) return result;
            if (cpu->format!=AV_PIX_FMT_NV12) return AVERROR(ENOSYS);
            out->width=f->width;
            out->height=f->height;
            int size=av_image_get_buffer_size(AV_PIX_FMT_NV12,f->width,f->height,1);
            if (size<0) return size;
            av_fast_malloc(&s->pixels,&s->capacity,size);
            if (!s->pixels) return AVERROR(ENOMEM);
            result=av_image_copy_to_buffer(s->pixels,size,(const uint8_t * const *)cpu->data,cpu->linesize,
                AV_PIX_FMT_NV12,f->width,f->height,1);
            if (result<0) return result;
            out->data=s->pixels;
            out->size=result;
        }
    }
    return 1;
}

// Keep decoder surfaces ref-counted. No av_hwframe_transfer_data on this path.
int yukiSurface(Codec *s, AVFrame **out) {
    if (s->encode || s->audio) return AVERROR(EINVAL);
    int rc=avcodec_receive_frame(s->ctx,s->frame);
    if (rc==AVERROR(EAGAIN) || rc==AVERROR_EOF) return 0;
    if (rc<0) return rc;
    if (!s->frame->hw_frames_ctx) return AVERROR(EINVAL);
    *out=av_frame_clone(s->frame);
    return *out ? 1 : AVERROR(ENOMEM);
}

void yukiRelease(AVFrame *frame) { av_frame_free(&frame); }

int yukiSubmitSurface(Codec *s, const AVFrame *frame, int key) {
    AVCodecContext *ctx=s->ctx;
    if (!s->encode || !ctx->hw_frames_ctx || !frame->hw_frames_ctx ||
        ctx->hw_frames_ctx->data!=frame->hw_frames_ctx->data ||
        ctx->width!=frame->width || ctx->height!=frame->height ||
        frame->format!=ctx->pix_fmt) return AVERROR(EINVAL);
    av_frame_unref(s->frame);
    int rc=av_frame_ref(s->frame,frame);
    if (rc<0) return rc;
    s->frame->pict_type=key ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    s->frame->flags &= ~AV_FRAME_FLAG_KEY;
    return avcodec_send_frame(ctx,s->frame);
}

// NVENC checks these fields on the next submission. AMF needs a new context.
int yukiRate(Codec *s, int bitrate) {
    if (!s->encode || s->audio) return AVERROR(EINVAL);
    if (s->amd) return 0;
    s->ctx->bit_rate=s->ctx->rc_max_rate=bitrate;
    s->ctx->rc_buffer_size=bitrate/s->ctx->framerate.num*2;
    return 1;
}

int64_t yukiPts(const AVFrame *frame) { return frame->pts; }
void yukiDimensions(const AVFrame *frame,int *w,int *h){
    *w=frame->width;
    *h=frame->height;
}
#ifdef _WIN32
// Borrowed for preview initialization only.
void *yukiVideoDevice(Codec *s){
    if(s->encode || s->audio || !s->ctx->hw_device_ctx) return NULL;
    AVHWDeviceContext *hw=(AVHWDeviceContext *)s->ctx->hw_device_ctx->data;
    return hw->type==AV_HWDEVICE_TYPE_D3D11VA ? hw->hwctx : NULL;
}
#endif

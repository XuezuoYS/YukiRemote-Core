// Windows-only. All COM objects and the window stay on their creating thread.
#define NOMINMAX
#include <windows.h>
#include <d3d11_1.h>
#include <dxgi1_2.h>
#include <wrl/client.h>
#include <memory>
#include <new>
extern "C" {
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
}

using Microsoft::WRL::ComPtr;
#define CHECK(call) do { HRESULT hr_ = (call); if (FAILED(hr_)) return hr_; } while (0)

struct Processor {
    ComPtr<ID3D11VideoDevice> device;
    ComPtr<ID3D11VideoContext> context;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    ComPtr<ID3D11VideoProcessor> processor;
    UINT width=0, height=0;

    HRESULT init(ID3D11Device *gpu, UINT w, UINT h, bool encode, UINT outW=0, UINT outH=0) {
        width=w;
        height=h;
        ComPtr<ID3D11DeviceContext> immediate;
        gpu->GetImmediateContext(&immediate);
        CHECK(gpu->QueryInterface(IID_PPV_ARGS(&device)));
        CHECK(immediate.As(&context));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc={};
        desc.InputFrameFormat=D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputFrameRate=desc.OutputFrameRate={90,1};
        desc.InputWidth=w;
        desc.InputHeight=h;
        desc.OutputWidth=outW?outW:w;
        desc.OutputHeight=outH?outH:h;
        desc.Usage=D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        CHECK(device->CreateVideoProcessorEnumerator(&desc,&formats));
        CHECK(device->CreateVideoProcessor(formats.Get(),0,&processor));
        context->VideoProcessorSetStreamAutoProcessingMode(processor.Get(),0,FALSE);
        RECT rect={0,0,(LONG)w,(LONG)h};
        context->VideoProcessorSetStreamSourceRect(processor.Get(),0,TRUE,&rect);
        rect.right=desc.OutputWidth;
        rect.bottom=desc.OutputHeight;
        context->VideoProcessorSetStreamDestRect(processor.Get(),0,TRUE,&rect);
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE rgb={}, yuv={};
        yuv.YCbCr_Matrix=1; // BT.709
        yuv.Nominal_Range=D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_16_235;
        rgb.Nominal_Range=D3D11_VIDEO_PROCESSOR_NOMINAL_RANGE_0_255;
        context->VideoProcessorSetStreamColorSpace(processor.Get(),0,encode?&rgb:&yuv);
        context->VideoProcessorSetOutputColorSpace(processor.Get(),encode?&yuv:&rgb);
        return S_OK;
    }
    HRESULT convert(ID3D11Texture2D *from, UINT slice, ID3D11Texture2D *to) {
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in={};
        in.ViewDimension=D3D11_VPIV_DIMENSION_TEXTURE2D;
        in.Texture2D.ArraySlice=slice;
        ComPtr<ID3D11VideoProcessorInputView> input;
        CHECK(device->CreateVideoProcessorInputView(from,formats.Get(),&in,&input));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out={};
        out.ViewDimension=D3D11_VPOV_DIMENSION_TEXTURE2D;
        ComPtr<ID3D11VideoProcessorOutputView> output;
        CHECK(device->CreateVideoProcessorOutputView(to,formats.Get(),&out,&output));
        D3D11_VIDEO_PROCESSOR_STREAM stream={};
        stream.Enable=TRUE;
        stream.pInputSurface=input.Get();
        return context->VideoProcessorBlt(processor.Get(),output.Get(),0,1,&stream);
    }
};

struct Source {
    AVBufferRef *device=nullptr, *pool=nullptr;
    Processor vp;
    ComPtr<IDXGIOutputDuplication> duplication;
    ComPtr<ID3D11Texture2D> pattern;
    ComPtr<ID3D11RenderTargetView> target;
    ComPtr<ID3D11DeviceContext1> paint;
    ~Source(){ av_buffer_unref(&pool); av_buffer_unref(&device); }

    HRESULT open(int amd,int output,UINT w,UINT h){
        AVDictionary *options=nullptr;
        if(av_dict_set(&options,"vendor_id",amd?"0x1002":"0x10de",0)<0) return E_OUTOFMEMORY;
        int rc=av_hwdevice_ctx_create(&device,AV_HWDEVICE_TYPE_D3D11VA,nullptr,options,0);
        av_dict_free(&options);
        if(rc<0) return DXGI_ERROR_UNSUPPORTED;
        auto *hw=(AVD3D11VADeviceContext*)((AVHWDeviceContext*)device->data)->hwctx;
        auto *gpu=hw->device;
        if(output>=0){
            ComPtr<IDXGIDevice> dxgi;
            ComPtr<IDXGIAdapter> adapter;
            ComPtr<IDXGIOutput> display;
            ComPtr<IDXGIOutput1> desktop;
            CHECK(gpu->QueryInterface(IID_PPV_ARGS(&dxgi)));
            CHECK(dxgi->GetAdapter(&adapter));
            CHECK(adapter->EnumOutputs(output,&display));
            CHECK(display.As(&desktop));
            CHECK(desktop->DuplicateOutput(gpu,&duplication));
            DXGI_OUTDUPL_DESC desc={};
            duplication->GetDesc(&desc);
            if(desc.Rotation!=DXGI_MODE_ROTATION_IDENTITY) return DXGI_ERROR_UNSUPPORTED;
            w=desc.ModeDesc.Width;
            h=desc.ModeDesc.Height;
        }else{
            D3D11_TEXTURE2D_DESC desc={};
            desc.Width=w;
            desc.Height=h;
            desc.Format=DXGI_FORMAT_B8G8R8A8_UNORM;
            desc.ArraySize=desc.MipLevels=desc.SampleDesc.Count=1;
            desc.BindFlags=D3D11_BIND_RENDER_TARGET;
            CHECK(gpu->CreateTexture2D(&desc,nullptr,&pattern));
            CHECK(gpu->CreateRenderTargetView(pattern.Get(),nullptr,&target));
            CHECK(hw->device_context->QueryInterface(IID_PPV_ARGS(&paint)));
        }
        if(w<2||h<2||w>8192||h>8192||(w|h)&1) return E_INVALIDARG;
        return resize(w,h,w,h);
    }
    HRESULT resize(UINT srcW,UINT srcH,UINT w,UINT h){
        if(w<2||h<2||w>srcW||h>srcH||((w|h)&1)) return E_INVALIDARG;
        auto *hw=(AVD3D11VADeviceContext*)((AVHWDeviceContext*)device->data)->hwctx;
        Processor next;
        CHECK(next.init(hw->device,srcW,srcH,true,w,h));
        auto *newPool=av_hwframe_ctx_alloc(device);
        if(!newPool) return E_OUTOFMEMORY;
        auto *frames=(AVHWFramesContext*)newPool->data;
        frames->format=AV_PIX_FMT_D3D11;
        frames->sw_format=AV_PIX_FMT_NV12;
        frames->width=w;
        frames->height=h;
        ((AVD3D11VAFramesContext*)frames->hwctx)->BindFlags=D3D11_BIND_RENDER_TARGET;
        if(av_hwframe_ctx_init(newPool)<0){
            av_buffer_unref(&newPool);
            return DXGI_ERROR_UNSUPPORTED;
        }
        vp=std::move(next);
        av_buffer_unref(&pool);
        pool=newPool;
        return S_OK;
    }

    void draw(UINT tick){
        const float bg[]={0.03f,0.06f,0.12f,1};
        paint->ClearRenderTargetView(target.Get(),bg);
        for(UINT i=0;i<96;i++){
            LONG x=(i*157+tick*(2+i%9))%vp.width;
            LONG y=(i*83+tick*(1+i%5))%vp.height;
            RECT rect={x,y,x+100,y+60};
            float color[]={float(i%7)/7,0.35f+float(i%5)/10,0.9f,1};
            paint->ClearView(target.Get(),color,&rect,1);
        }
    }
    HRESULT next(UINT wait,int64_t pts,AVFrame **out){
        struct Lease{
            IDXGIOutputDuplication *owner=nullptr;
            ~Lease(){if(owner) owner->ReleaseFrame();}
        } lease;
        ComPtr<ID3D11Texture2D> texture;
        if(duplication){
            DXGI_OUTDUPL_FRAME_INFO info={};
            ComPtr<IDXGIResource> resource;
            HRESULT hr=duplication->AcquireNextFrame(wait,&info,&resource);
            if(hr==DXGI_ERROR_WAIT_TIMEOUT) return S_FALSE;
            CHECK(hr);
            lease.owner=duplication.Get();
            if(!info.LastPresentTime.QuadPart) return S_FALSE;
            CHECK(resource.As(&texture));
        }else{
            draw((UINT)(pts/1000));
            texture=pattern;
        }
        AVFrame *frame=av_frame_alloc();
        if(!frame) return E_OUTOFMEMORY;
        if(av_hwframe_get_buffer(pool,frame,0)<0){
            av_frame_free(&frame);
            return E_OUTOFMEMORY;
        }
        HRESULT hr=vp.convert(texture.Get(),0,(ID3D11Texture2D*)frame->data[0]);
        if(FAILED(hr)){av_frame_free(&frame);return hr;}
        frame->pts=pts;
        frame->colorspace=AVCOL_SPC_BT709;
        frame->color_range=AVCOL_RANGE_MPEG;
        *out=frame;
        return S_OK;
    }
};

extern "C" HRESULT yukiSource(Source **out,int amd,int output,UINT *w,UINT *h){
    std::unique_ptr<Source> source(new(std::nothrow) Source());
    if(!source) return E_OUTOFMEMORY;
    CHECK(source->open(amd,output,*w,*h));
    *w=source->vp.width;
    *h=source->vp.height;
    *out=source.release();
    return S_OK;
}
extern "C" HRESULT yukiCapture(Source *s,UINT wait,int64_t pts,AVFrame **out){
    return s->next(wait,pts,out);
}
extern "C" HRESULT yukiResize(Source *s,UINT w,UINT h){
    return s->resize(s->vp.width,s->vp.height,w,h);
}
// Encoder setup only needs the pool and its format, not a captured desktop.
extern "C" HRESULT yukiPoolFrame(Source *s,AVFrame **out){
    AVFrame *f=av_frame_alloc();
    if(!f) return E_OUTOFMEMORY;
    auto *frames=(AVHWFramesContext*)s->pool->data;
    f->hw_frames_ctx=av_buffer_ref(s->pool);
    if(!f->hw_frames_ctx){av_frame_free(&f);return E_OUTOFMEMORY;}
    f->width=frames->width;
    f->height=frames->height;
    f->format=frames->format;
    f->colorspace=AVCOL_SPC_BT709;
    f->color_range=AVCOL_RANGE_MPEG;
    *out=f;
    return S_OK;
}
extern "C" void yukiEndSource(Source *s){delete s;}

struct Preview{
    HWND window=nullptr;
    Processor vp;
    ComPtr<ID3D11Device> gpu;
    ComPtr<IDXGISwapChain1> swap;
    ~Preview(){swap.Reset();if(window && IsWindow(window)) DestroyWindow(window);}
    HRESULT open(ID3D11Device *device,UINT w,UINT h){
        gpu=device;
        CHECK(vp.init(device,w,h,false));
        ComPtr<IDXGIDevice> dxgi;
        ComPtr<IDXGIAdapter> adapter;
        ComPtr<IDXGIFactory2> factory;
        CHECK(device->QueryInterface(IID_PPV_ARGS(&dxgi)));
        CHECK(dxgi->GetAdapter(&adapter));
        CHECK(adapter->GetParent(IID_PPV_ARGS(&factory)));
        window=CreateWindowExW(WS_EX_NOACTIVATE,L"STATIC",L"YukiRemote | D3D11",
            WS_CAPTION|WS_SYSMENU|WS_POPUP,40,40,720,32+720*h/w,nullptr,nullptr,GetModuleHandleW(nullptr),nullptr);
        if(!window) return E_FAIL;
        DXGI_SWAP_CHAIN_DESC1 desc={};
        desc.Width=w;
        desc.Height=h;
        desc.Format=DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.SampleDesc.Count=1;
        desc.BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT;
        desc.BufferCount=2;
        desc.SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD;
        CHECK(factory->CreateSwapChainForHwnd(device,window,&desc,nullptr,nullptr,&swap));
        ShowWindow(window,SW_SHOWNOACTIVATE);
        return S_OK;
    }
    HRESULT pump(){
        if(!window || !IsWindow(window)) return E_ABORT;
        MSG msg;
        while(PeekMessageW(&msg,window,0,0,PM_REMOVE)){
            if(msg.message==WM_CLOSE || msg.message==WM_QUIT) return E_ABORT;
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if(!IsWindow(window)){window=nullptr;return E_ABORT;}
        }
        return S_OK;
    }
    HRESULT present(const AVFrame *f){
        if(f->format!=AV_PIX_FMT_D3D11 || !f->hw_frames_ctx || f->width<=0 || f->height<=0) return E_INVALIDARG;
        auto *texture=(ID3D11Texture2D*)f->data[0];
        ComPtr<ID3D11Device> device;
        texture->GetDevice(&device);
        if(!swap) CHECK(open(device.Get(),f->width,f->height));
        if(device.Get()!=gpu.Get()) return E_INVALIDARG;
        if((UINT)f->width!=vp.width || (UINT)f->height!=vp.height){
            Processor next;
            CHECK(next.init(gpu.Get(),f->width,f->height,false));
            CHECK(swap->ResizeBuffers(0,f->width,f->height,DXGI_FORMAT_UNKNOWN,0));
            vp=std::move(next);
            SetWindowPos(window,nullptr,0,0,720,32+720*f->height/f->width,SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE);
        }
        CHECK(pump());
        ComPtr<ID3D11Texture2D> back;
        CHECK(swap->GetBuffer(0,IID_PPV_ARGS(&back)));
        CHECK(vp.convert(texture,(UINT)(uintptr_t)f->data[1],back.Get()));
        return swap->Present(0,0);
    }
};
extern "C" HRESULT yukiPrepare(Preview **out,AVD3D11VADeviceContext *hw,UINT width,UINT height){
    if(!hw || width<2 || height<2 || width>8192 || height>8192) return E_INVALIDARG;
    std::unique_ptr<Preview> p(new(std::nothrow) Preview());
    if(!p) return E_OUTOFMEMORY;
    CHECK(p->open(hw->device,width,height));
    ComPtr<ID3D11Texture2D> back;
    ComPtr<ID3D11RenderTargetView> view;
    CHECK(p->swap->GetBuffer(0,IID_PPV_ARGS(&back)));
    CHECK(hw->device->CreateRenderTargetView(back.Get(),nullptr,&view));
    const float black[]={0,0,0,1};
    hw->device_context->ClearRenderTargetView(view.Get(),black);
    CHECK(p->swap->Present(0,0));
    *out=p.release();
    return S_OK;
}
extern "C" HRESULT yukiPresent(Preview **preview,const AVFrame *frame){
    if(!*preview) *preview=new(std::nothrow) Preview();
    if(!*preview) return E_OUTOFMEMORY;
    HRESULT hr=(*preview)->present(frame);
    if(FAILED(hr)){delete *preview;*preview=nullptr;}
    return hr;
}
extern "C" HRESULT yukiPump(Preview *p){return p ? p->pump() : S_OK;}
extern "C" void yukiEndPreview(Preview *p){delete p;}

#define NOMINMAX
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <wrl/client.h>
#include <memory>
#include <new>
using Microsoft::WRL::ComPtr;
#define CHECK(call) do { HRESULT hr_=(call); if(FAILED(hr_)) return hr_; } while(0)

// The COM apartment outlives all interfaces and is released on the creating thread.
struct Apartment {
    HRESULT hr=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    ~Apartment(){if(SUCCEEDED(hr)) CoUninitialize();}
};
struct Audio {
    Apartment apartment;
    ComPtr<IAudioClient> client;
    ComPtr<IAudioCaptureClient> input;
    ComPtr<IAudioRenderClient> output;
    UINT32 capacity=0;
    bool started=false;
    ~Audio(){if(started) client->Stop();}
    HRESULT open(bool capture){
        CHECK(apartment.hr);
        ComPtr<IMMDeviceEnumerator> devices;
        ComPtr<IMMDevice> endpoint;
        CHECK(CoCreateInstance(__uuidof(MMDeviceEnumerator),nullptr,CLSCTX_ALL,IID_PPV_ARGS(&devices)));
        CHECK(devices->GetDefaultAudioEndpoint(eRender,eConsole,&endpoint));
        CHECK(endpoint->Activate(__uuidof(IAudioClient),CLSCTX_ALL,nullptr,(void**)client.GetAddressOf()));
        WAVEFORMATEX fmt={WAVE_FORMAT_PCM,2,48000,192000,4,16,0};
        DWORD flags=AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM|AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if(capture) flags|=AUDCLNT_STREAMFLAGS_LOOPBACK;
        CHECK(client->Initialize(AUDCLNT_SHAREMODE_SHARED,flags,400000,0,&fmt,nullptr));
        CHECK(client->GetBufferSize(&capacity));
        if(!capture) return client->GetService(IID_PPV_ARGS(&output));
        CHECK(client->GetService(IID_PPV_ARGS(&input)));
        CHECK(client->Start());
        started=true;
        return S_OK;
    }
};
extern "C" HRESULT yukiAudioOpen(Audio **out,int capture){
    std::unique_ptr<Audio> audio(new(std::nothrow) Audio());
    if(!audio) return E_OUTOFMEMORY;
    CHECK(audio->open(capture!=0));
    *out=audio.release();
    return S_OK;
}
extern "C" void yukiAudioClose(Audio *s){delete s;}
extern "C" HRESULT yukiAudioRead(Audio *s,BYTE *dst,UINT32 maxFrames,UINT32 *frames,DWORD *flags){
    if(!s->input) return E_INVALIDARG;
    BYTE *data=nullptr;
    HRESULT hr=s->input->GetBuffer(&data,frames,flags,nullptr,nullptr);
    if(hr==AUDCLNT_S_BUFFER_EMPTY){*frames=0;return S_OK;}
    CHECK(hr);
    if(*frames>maxFrames){s->input->ReleaseBuffer(*frames);return E_BOUNDS;}
    if(*flags&AUDCLNT_BUFFERFLAGS_SILENT) memset(dst,0,*frames*4);
    else memcpy(dst,data,*frames*4);
    return s->input->ReleaseBuffer(*frames);
}
extern "C" HRESULT yukiAudioWrite(Audio *s,const BYTE *src,UINT32 frames,UINT32 *queued){
    if(!s->output || frames>s->capacity) return E_INVALIDARG;
    CHECK(s->client->GetCurrentPadding(queued));
    if(*queued+frames>s->capacity || *queued>720) return S_FALSE;
    BYTE *dst=nullptr;
    CHECK(s->output->GetBuffer(frames,&dst));
    memcpy(dst,src,frames*4);
    CHECK(s->output->ReleaseBuffer(frames,0));
    if(!s->started){CHECK(s->client->Start());s->started=true;}
    return S_OK;
}

//! Safe ownership boundary for one FFmpeg 8 codec context per session.
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod desktop;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr::NonNull,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hardware {
    Nvidia,
    Amd,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoConfig {
    pub codec: VideoCodec,
    pub hardware: Hardware,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate: u32,
}

#[derive(Debug)]
pub struct Output {
    pub data: Vec<u8>,
    pub pts: i64,
    pub key: bool,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Default)]
struct RawOutput {
    data: *const u8,
    size: c_int,
    width: c_int,
    height: c_int,
    key: c_int,
    pts: i64,
}

unsafe extern "C" {
    fn yukiOpen(
        out: *mut *mut c_void,
        format: c_int,
        amd: c_int,
        mode: c_int,
        width: c_int,
        height: c_int,
        fps: c_int,
        bitrate: c_int,
        source: *const c_void,
        adapter: c_int,
    ) -> c_int;
    fn yukiSurface(ctx: *mut c_void, out: *mut *mut c_void) -> c_int;
    fn yukiDimensions(frame: *const c_void, width: *mut i32, height: *mut i32);
    fn yukiPts(frame: *const c_void) -> i64;
    fn yukiRelease(frame: *mut c_void);
    fn yukiSubmitSurface(ctx: *mut c_void, frame: *const c_void, key: c_int) -> c_int;
    fn yukiRate(ctx: *mut c_void, bitrate: c_int) -> c_int;
    fn yukiSend(ctx: *mut c_void, data: *const u8, size: c_int, pts: i64, key: c_int) -> c_int;
    fn yukiReceive(ctx: *mut c_void, out: *mut RawOutput) -> c_int;
    fn yukiClose(ctx: *mut c_void);
    fn av_strerror(code: c_int, buf: *mut c_char, size: usize) -> c_int;
}

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    Finished,
    Native(i32),
    #[cfg(windows)]
    Windows(i32),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(windows)]
            Self::Windows(hr) => write!(f, "Windows graphics error {hr:#010x}"),
            Self::Native(code) => {
                let mut buf = [0; 256];
                // SAFETY: FFmpeg writes a terminated string into the bounded buffer on success.
                if unsafe { av_strerror(*code, buf.as_mut_ptr(), buf.len()) } == 0 {
                    write!(
                        f,
                        "FFmpeg {code}: {}",
                        unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy()
                    )
                } else {
                    write!(f, "FFmpeg {code}")
                }
            }
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for Error {}
fn check(code: i32) -> Result<i32, Error> {
    if code < 0 {
        Err(Error::Native(code))
    } else {
        Ok(code)
    }
}

/// A single owner. Calls are synchronous and must be serialized on a media worker.
pub struct Codec {
    ctx: NonNull<c_void>,
    finished: bool,
}
#[repr(i32)]
enum Mode {
    Decode,
    Encode,
    #[cfg(windows)]
    DecodeD3d11,
}
impl Codec {
    pub fn videoEncoder(cfg: VideoConfig) -> Result<Self, Error> {
        Self::encoder(cfg, None)
    }
    pub fn surfaceEncoder(cfg: VideoConfig, source: &GpuFrame) -> Result<Self, Error> {
        Self::encoder(cfg, Some(source))
    }
    fn encoder(cfg: VideoConfig, source: Option<&GpuFrame>) -> Result<Self, Error> {
        if !(2..=8192).contains(&cfg.width)
            || !(2..=8192).contains(&cfg.height)
            || !cfg.width.is_multiple_of(2)
            || !cfg.height.is_multiple_of(2)
            // AMF can silently change the coded height, even with align=1080p.
            || (cfg.hardware==Hardware::Amd && cfg.codec==VideoCodec::Av1 &&
                (!cfg.width.is_multiple_of(64) || !cfg.height.is_multiple_of(16)))
            || !(1..=480).contains(&cfg.fps)
            || !(10000..=500_000_000).contains(&cfg.bitrate)
        {
            return Err(Error::InvalidInput);
        }
        Self::open(
            cfg.codec as i32,
            cfg.hardware,
            Mode::Encode,
            [
                cfg.width as i32,
                cfg.height as i32,
                cfg.fps as i32,
                cfg.bitrate as i32,
            ],
            source,
        )
    }
    pub fn videoDecoder(codec: VideoCodec, hardware: Hardware) -> Result<Self, Error> {
        Self::open(codec as i32, hardware, Mode::Decode, [0; 4], None)
    }
    pub fn opusEncoder(bitrate: u32) -> Result<Self, Error> {
        if !(6000..=510000).contains(&bitrate) {
            return Err(Error::InvalidInput);
        }
        Self::open(
            3,
            Hardware::Nvidia,
            Mode::Encode,
            [0, 0, 0, bitrate as i32],
            None,
        )
    }
    pub fn opusDecoder() -> Result<Self, Error> {
        Self::open(3, Hardware::Nvidia, Mode::Decode, [0; 4], None)
    }

    fn open(
        format: i32,
        hardware: Hardware,
        mode: Mode,
        [width, height, fps, bitrate]: [i32; 4],
        source: Option<&GpuFrame>,
    ) -> Result<Self, Error> {
        Self::openAdapter(
            format,
            hardware,
            mode,
            [width, height, fps, bitrate],
            source,
            -1,
        )
    }
    fn openAdapter(
        format: i32,
        hardware: Hardware,
        mode: Mode,
        [width, height, fps, bitrate]: [i32; 4],
        source: Option<&GpuFrame>,
        adapter: i32,
    ) -> Result<Self, Error> {
        let mut ptr = std::ptr::null_mut();
        // SAFETY: yukiOpen returns a unique owned context only on success.
        check(unsafe {
            yukiOpen(
                &mut ptr,
                format,
                (hardware == Hardware::Amd) as i32,
                mode as i32,
                width,
                height,
                fps,
                bitrate,
                source.map_or(std::ptr::null(), |f| f.0.as_ptr()),
                adapter,
            )
        })?;
        Ok(Self {
            ctx: NonNull::new(ptr).ok_or(Error::InvalidInput)?,
            finished: false,
        })
    }

    /// NV12 or encoded video in 90 kHz ticks. Stereo s16 PCM or Opus in 48 kHz ticks.
    pub fn push(&mut self, data: &[u8], pts: i64, key: bool) -> Result<Vec<Output>, Error> {
        if data.is_empty() || data.len() > 128 * 1024 * 1024 || pts == i64::MIN {
            return Err(Error::InvalidInput);
        }
        self.submit(Some(data), pts, key)
    }
    pub fn finish(&mut self) -> Result<Vec<Output>, Error> {
        self.submit(None, 0, false)
    }
    fn submit(&mut self, data: Option<&[u8]>, pts: i64, key: bool) -> Result<Vec<Output>, Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        let (ptr, len) = data.map_or((std::ptr::null(), 0), |d| (d.as_ptr(), d.len() as i32));
        // SAFETY: the slice remains alive for the call. Null is exclusively the flush sentinel.
        check(unsafe { yukiSend(self.ctx.as_ptr(), ptr, len, pts, key as i32) })?;
        self.finished = data.is_none();
        self.drain()
    }
    /// Returns false when a replacement encoder is required.
    pub fn trySetBitrate(&mut self, bitrate: u32) -> Result<bool, Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        if !(10000..=500_000_000).contains(&bitrate) {
            return Err(Error::InvalidInput);
        }
        // SAFETY: exclusive live codec, validated integer.
        Ok(check(unsafe { yukiRate(self.ctx.as_ptr(), bitrate as i32) })? != 0)
    }
    pub fn pushSurface(&mut self, frame: &GpuFrame, key: bool) -> Result<Vec<Output>, Error> {
        if self.finished {
            return Err(Error::Finished);
        }
        // SAFETY: both objects are live and the adapter retains its own frame reference.
        check(unsafe { yukiSubmitSurface(self.ctx.as_ptr(), frame.0.as_ptr(), key as i32) })?;
        self.drain()
    }
    fn drain(&mut self) -> Result<Vec<Output>, Error> {
        let mut outputs = Vec::new();
        loop {
            let mut raw = RawOutput::default();
            // SAFETY: the context is exclusively borrowed and the output lives until the next call.
            if check(unsafe { yukiReceive(self.ctx.as_ptr(), &mut raw) })? == 0 {
                break;
            }
            if raw.data.is_null() || raw.size <= 0 {
                return Err(Error::InvalidInput);
            }
            // SAFETY: the C adapter returns an initialized contiguous buffer. Copy before re-entry.
            let data = unsafe { std::slice::from_raw_parts(raw.data, raw.size as usize) }.to_vec();
            outputs.push(Output {
                data,
                pts: raw.pts,
                key: raw.key != 0,
                width: raw.width as u32,
                height: raw.height as u32,
            });
        }
        Ok(outputs)
    }
}
impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: the context was allocated by yukiOpen and is not shared.
        unsafe { yukiClose(self.ctx.as_ptr()) }
    }
}

/// Owned decoder surface. Release promptly to avoid exhausting the hardware pool.
pub struct GpuFrame(NonNull<c_void>);
impl GpuFrame {
    pub fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0, 0);
        // SAFETY: live frame and two writable output slots.
        unsafe { yukiDimensions(self.0.as_ptr(), &mut w, &mut h) };
        (w as u32, h as u32)
    }
    pub fn pts(&self) -> i64 {
        // SAFETY: the owned frame is live throughout the read.
        unsafe { yukiPts(self.0.as_ptr()) }
    }
}
impl Drop for GpuFrame {
    fn drop(&mut self) {
        // SAFETY: sole owner of the cloned AVFrame.
        unsafe { yukiRelease(self.0.as_ptr()) }
    }
}
pub struct GpuDecoder(Codec);
impl GpuDecoder {
    #[cfg(windows)]
    pub fn onAdapter(codec: VideoCodec, index: u16) -> Result<Self, Error> {
        Codec::openAdapter(
            codec as i32,
            Hardware::Nvidia,
            Mode::DecodeD3d11,
            [0; 4],
            None,
            index.into(),
        )
        .map(Self)
    }
    #[cfg(windows)]
    pub fn d3d11(codec: VideoCodec, hardware: Hardware) -> Result<Self, Error> {
        Codec::open(codec as i32, hardware, Mode::DecodeD3d11, [0; 4], None).map(Self)
    }
    pub fn new(codec: VideoCodec, hardware: Hardware) -> Result<Self, Error> {
        Codec::videoDecoder(codec, hardware).map(Self)
    }
    pub fn push(&mut self, data: &[u8], pts: i64) -> Result<Vec<GpuFrame>, Error> {
        if data.is_empty() || data.len() > 128 * 1024 * 1024 || pts == i64::MIN {
            return Err(Error::InvalidInput);
        }
        self.submit(Some(data), pts)
    }
    pub fn finish(&mut self) -> Result<Vec<GpuFrame>, Error> {
        self.submit(None, 0)
    }
    fn submit(&mut self, data: Option<&[u8]>, pts: i64) -> Result<Vec<GpuFrame>, Error> {
        if self.0.finished {
            return Err(Error::Finished);
        }
        let ctx = self.0.ctx.as_ptr();
        let (p, n) = data.map_or((std::ptr::null(), 0), |d| (d.as_ptr(), d.len() as i32));
        // SAFETY: borrowed bytes are copied synchronously, null flushes the decoder.
        check(unsafe { yukiSend(ctx, p, n, pts, 0) })?;
        self.0.finished = data.is_none();
        let mut frames = vec![];
        loop {
            let mut ptr = std::ptr::null_mut();
            // SAFETY: success transfers exactly one owned AVFrame to the caller.
            if check(unsafe { yukiSurface(ctx, &mut ptr) })? == 0 {
                return Ok(frames);
            }
            frames.push(GpuFrame(NonNull::new(ptr).ok_or(Error::InvalidInput)?));
        }
    }
}

//! Safe ownership boundary for one FFmpeg 8 codec context per session.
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
        encode: c_int,
        width: c_int,
        height: c_int,
        fps: c_int,
        bitrate: c_int,
    ) -> c_int;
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
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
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
impl Codec {
    pub fn videoEncoder(cfg: VideoConfig) -> Result<Self, Error> {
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
            true,
            [
                cfg.width as i32,
                cfg.height as i32,
                cfg.fps as i32,
                cfg.bitrate as i32,
            ],
        )
    }
    pub fn videoDecoder(codec: VideoCodec, hardware: Hardware) -> Result<Self, Error> {
        Self::open(codec as i32, hardware, false, [0; 4])
    }
    pub fn opusEncoder(bitrate: u32) -> Result<Self, Error> {
        if !(6000..=510000).contains(&bitrate) {
            return Err(Error::InvalidInput);
        }
        Self::open(3, Hardware::Nvidia, true, [0, 0, 0, bitrate as i32])
    }
    pub fn opusDecoder() -> Result<Self, Error> {
        Self::open(3, Hardware::Nvidia, false, [0; 4])
    }

    fn open(
        format: i32,
        hardware: Hardware,
        encode: bool,
        [width, height, fps, bitrate]: [i32; 4],
    ) -> Result<Self, Error> {
        let mut ptr = std::ptr::null_mut();
        // SAFETY: yukiOpen returns a unique owned context only on success.
        check(unsafe {
            yukiOpen(
                &mut ptr,
                format,
                (hardware == Hardware::Amd) as i32,
                encode as i32,
                width,
                height,
                fps,
                bitrate,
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

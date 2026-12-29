//! Thread-affine Windows capture and presentation. No desktop is accessed on import.
use super::{Codec, Error, GpuDecoder, GpuFrame, Hardware, VideoConfig};
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    luid: [u32; 2],
    vendor: u32,
    index: u32,
    pub rect: [i32; 4],
    name: [u16; 32],
}
impl Monitor {
    pub fn primary(self) -> bool {
        self.rect[0] == 0 && self.rect[1] == 0
    }
    pub fn enumerate() -> Result<Vec<(Self, Hardware, bool)>, Error> {
        let mut items = [Self::default(); 32];
        let mut count = 32;
        let mut encoders = 0;
        // SAFETY: the native routine fills at most count entries with the same C layout.
        status(unsafe { yukiMonitors(items.as_mut_ptr(), &mut count, &mut encoders) })?;
        if encoders == 0 {
            return Err(Error::InvalidInput);
        }
        Ok(items[..count as usize]
            .iter()
            .map(|&m| {
                let hw = if m.vendor == 0x1002 || encoders & 1 == 0 {
                    Hardware::Amd
                } else {
                    Hardware::Nvidia
                };
                (m, hw, !matches!(m.vendor, 0x1002 | 0x10de))
            })
            .collect())
    }
}
unsafe extern "C" {
    fn yukiMonitors(items: *mut Monitor, count: *mut u32, encoders: *mut u32) -> i32;
    fn yukiShare(slot: *mut *mut c_void, frame: *const c_void, out: *mut *mut c_void) -> i32;
    fn yukiDropShared(slot: *mut c_void);
    fn yukiSource(
        out: *mut *mut c_void,
        amd: i32,
        index: i32,
        width: *mut u32,
        height: *mut u32,
        monitor: *const Monitor,
    ) -> i32;
    fn yukiUploadBottomUp(source: *mut c_void, bytes: *const u8, len: usize) -> i32;
    fn yukiCapture(source: *mut c_void, wait: u32, pts: i64, out: *mut *mut c_void) -> i32;
    fn yukiResize(source: *mut c_void, w: u32, h: u32) -> i32;
    fn yukiPoolFrame(source: *mut c_void, out: *mut *mut c_void) -> i32;
    fn yukiVideoDevice(codec: *mut c_void) -> *mut c_void;
    fn yukiPrepare(preview: *mut *mut c_void, device: *mut c_void, w: u32, h: u32) -> i32;
    fn yukiEndSource(source: *mut c_void);
    fn yukiPresent(preview: *mut *mut c_void, frame: *const c_void) -> i32;
    fn yukiPump(preview: *mut c_void) -> i32;
    fn yukiEndPreview(preview: *mut c_void);
}
fn status(hr: i32) -> Result<bool, Error> {
    if hr < 0 {
        Err(Error::Windows(hr))
    } else {
        Ok(hr == 0)
    }
}
pub struct Desktop {
    source: NonNull<c_void>,
    size: (u16, u16),
}
impl Desktop {
    /// Index is relative to the selected adapter. Reopen after DXGI access loss.
    pub fn open(hardware: Hardware, index: u16) -> Result<Self, Error> {
        Self::create(hardware, index.into(), 0, 0, None)
    }
    /// Deterministic GPU test pattern, never reads the desktop.
    pub fn pattern(hardware: Hardware, width: u16, height: u16) -> Result<Self, Error> {
        if !(2..=8192).contains(&width) || !(2..=8192).contains(&height) {
            return Err(Error::InvalidInput);
        }
        Self::create(hardware, -1, width.into(), height.into(), None)
    }
    pub fn rgba(hardware: Hardware, width: u16, height: u16) -> Result<Self, Error> {
        if !(2..=8192).contains(&width)
            || !(2..=8192).contains(&height)
            || (width | height) & 1 != 0
        {
            return Err(Error::InvalidInput);
        }
        Self::create(hardware, -2, width.into(), height.into(), None)
    }
    pub fn uploadBottomUp(&mut self, rgba: &[u8]) -> Result<(), Error> {
        // SAFETY: native side checks the length and copies synchronously into the mapped texture.
        status(unsafe { yukiUploadBottomUp(self.source.as_ptr(), rgba.as_ptr(), rgba.len()) })?;
        Ok(())
    }
    pub fn monitor(hardware: Hardware, m: Monitor) -> Result<Self, Error> {
        Self::create(hardware, m.index as i32, 0, 0, Some(&m))
    }
    fn create(
        hardware: Hardware,
        index: i32,
        mut width: u32,
        mut height: u32,
        monitor: Option<&Monitor>,
    ) -> Result<Self, Error> {
        let mut raw = ptr::null_mut();
        // SAFETY: the three output slots are live, success transfers one unique owner.
        status(unsafe {
            yukiSource(
                &mut raw,
                (hardware == Hardware::Amd) as i32,
                index,
                &mut width,
                &mut height,
                monitor.map_or(ptr::null(), ptr::from_ref),
            )
        })?;
        Ok(Self {
            source: NonNull::new(raw).ok_or(Error::InvalidInput)?,
            size: (width as u16, height as u16),
        })
    }
    /// Change the output pool without reopening duplication. size() remains the source size.
    pub fn resize(&mut self, w: u16, h: u16) -> Result<(), Error> {
        // SAFETY: exclusive source. Existing frames retain their old pool via AVBufferRef.
        status(unsafe { yukiResize(self.source.as_ptr(), w.into(), h.into()) })?;
        Ok(())
    }
    /// Open against the active output pool without waiting for a desktop update.
    pub fn encoder(&self, config: VideoConfig) -> Result<Codec, Error> {
        let mut raw = ptr::null_mut();
        // SAFETY: receives an owned AVFrame carrying pool metadata only. Never submit it.
        status(unsafe { yukiPoolFrame(self.source.as_ptr(), &mut raw) })?;
        let info = GpuFrame(NonNull::new(raw).ok_or(Error::InvalidInput)?);
        Codec::surfaceEncoder(config, &info)
    }
    pub fn size(&self) -> (u16, u16) {
        self.size
    }
    /// 90 kHz PTS. A timeout or cursor-only change yields None.
    pub fn capture(&mut self, waitMs: u16, pts: i64) -> Result<Option<GpuFrame>, Error> {
        if pts == i64::MIN {
            return Err(Error::InvalidInput);
        }
        let mut raw = ptr::null_mut();
        // SAFETY: the source stays live and the adapter returns an owned AVFrame on S_OK.
        if !status(unsafe { yukiCapture(self.source.as_ptr(), waitMs.into(), pts, &mut raw) })? {
            return Ok(None);
        }
        Ok(Some(GpuFrame(
            NonNull::new(raw).ok_or(Error::InvalidInput)?,
        )))
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: unique source, released once on its creating thread.
        unsafe { yukiEndSource(self.source.as_ptr()) }
    }
}
#[derive(Default)]
pub struct Preview {
    raw: *mut c_void,
}
impl Preview {
    /// Allocate the swap chain on the decoder device and present black before media starts.
    pub fn prepare(decoder: &GpuDecoder, width: u16, height: u16) -> Result<Self, Error> {
        let mut preview = Self::default();
        // SAFETY: decoder outlives initialization. Preview keeps its own COM references.
        status(unsafe {
            yukiPrepare(
                &mut preview.raw,
                yukiVideoDevice(decoder.0.ctx.as_ptr()),
                width.into(),
                height.into(),
            )
        })?;
        Ok(preview)
    }
    /// Dispatch window messages during static scenes.
    pub fn pump(&mut self) -> Result<(), Error> {
        // SAFETY: null means no window yet. The live handle remains on its owning thread.
        status(unsafe { yukiPump(self.raw) })?;
        Ok(())
    }
    /// Opens a local preview on first use. True means DXGI accepted the present.
    pub fn present(&mut self, frame: &GpuFrame) -> Result<bool, Error> {
        // SAFETY: frame remains borrowed through submission. Preview owns the returned pointer.
        status(unsafe { yukiPresent(&mut self.raw, frame.0.as_ptr()) })
    }
}
impl Drop for Preview {
    fn drop(&mut self) {
        // SAFETY: delete accepts null or the unique pointer created by yukiPresent.
        unsafe { yukiEndPreview(self.raw) }
    }
}
/// Thread-affine BGRA texture pool. Consumers retaining a texture must AddRef it.
#[derive(Default)]
pub struct SharedVideo(*mut c_void);
impl SharedVideo {
    pub fn convert(&mut self, frame: &GpuFrame) -> Result<NonNull<c_void>, Error> {
        let mut ptr = ptr::null_mut();
        // SAFETY: the frame is borrowed and this pool is exclusively owned.
        status(unsafe { yukiShare(&mut self.0, frame.0.as_ptr(), &mut ptr) })?;
        NonNull::new(ptr).ok_or(Error::InvalidInput)
    }
}
impl Drop for SharedVideo {
    fn drop(&mut self) {
        // SAFETY: the unique pointer or null is accepted.
        unsafe { yukiDropShared(self.0) }
    }
}

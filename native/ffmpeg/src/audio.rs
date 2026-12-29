//! Default render endpoint or isolated process capture. A frame is two interleaved 48 kHz S16 samples.
use super::{Error, NonNull, c_void};
unsafe extern "C" {
    fn yukiAudioOpen(out: *mut *mut c_void, capture: i32, pid: u32) -> i32;
    fn yukiAudioClose(ctx: *mut c_void);
    fn yukiAudioRead(
        ctx: *mut c_void,
        dst: *mut u8,
        max: u32,
        frames: *mut u32,
        flags: *mut u32,
    ) -> i32;
    fn yukiAudioWrite(ctx: *mut c_void, src: *const u8, frames: u32, queued: *mut u32) -> i32;
}
fn check(hr: i32) -> Result<bool, Error> {
    if hr < 0 {
        Err(Error::Windows(hr))
    } else {
        Ok(hr == 0)
    }
}
struct Device(NonNull<c_void>);
impl Device {
    fn open(capture: bool, pid: u32) -> Result<Self, Error> {
        let mut p = std::ptr::null_mut();
        // SAFETY: the output slot is live. Success transfers ownership to this thread.
        check(unsafe { yukiAudioOpen(&mut p, capture as i32, pid) })?;
        Ok(Self(NonNull::new(p).ok_or(Error::InvalidInput)?))
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: sole thread-affine owner, released once.
        unsafe { yukiAudioClose(self.0.as_ptr()) }
    }
}
pub struct Loopback(Device);
impl Loopback {
    pub fn open() -> Result<Self, Error> {
        Device::open(true, 0).map(Self)
    }
    pub fn process(pid: std::num::NonZeroU32) -> Result<Self, Error> {
        Device::open(true, pid.get()).map(Self)
    }
    /// Returns bytes written and the driver discontinuity flag.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<(usize, bool), Error> {
        let mut frames = 0;
        let mut flags = 0;
        // SAFETY: writable capacity passed in 4-byte frames. The adapter checks before copying.
        check(unsafe {
            yukiAudioRead(
                self.0.0.as_ptr(),
                buffer.as_mut_ptr(),
                (buffer.len() / 4) as u32,
                &mut frames,
                &mut flags,
            )
        })?;
        Ok((frames as usize * 4, flags & 1 != 0))
    }
}
pub struct Playback(Device);
impl Playback {
    pub fn open() -> Result<Self, Error> {
        Device::open(false, 0).map(Self)
    }
    /// None means retry. Otherwise returns frames queued ahead of this block.
    pub fn write(&mut self, pcm: &[u8]) -> Result<Option<u32>, Error> {
        if pcm.is_empty() || pcm.len() > 3840 || !pcm.len().is_multiple_of(4) {
            return Err(Error::InvalidInput);
        }
        let mut queued = 0;
        // SAFETY: a whole number of stereo frames, copied before returning.
        Ok(check(unsafe {
            yukiAudioWrite(
                self.0.0.as_ptr(),
                pcm.as_ptr(),
                (pcm.len() / 4) as u32,
                &mut queued,
            )
        })?
        .then_some(queued))
    }
}

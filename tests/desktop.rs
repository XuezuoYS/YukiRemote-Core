#![cfg(all(windows, feature = "ffmpeg"))]
use yuki_remote_core::media::ffmpeg::{
    Codec, Error, Hardware, VideoCodec, VideoConfig, desktop::Desktop,
};
#[test]
fn rejectsInvalidPatternBeforeOpeningDevice() {
    assert!(matches!(
        Desktop::pattern(Hardware::Nvidia, 0, 1440),
        Err(Error::InvalidInput)
    ));
}
#[test]
#[ignore = "requires both Windows GPUs, no desktop access"]
fn movingD3d11Pattern() -> Result<(), Error> {
    for hardware in [Hardware::Nvidia, Hardware::Amd] {
        let cfg = VideoConfig {
            codec: VideoCodec::H264,
            hardware,
            width: 2560,
            height: 1440,
            fps: 90,
            bitrate: 32_000_000,
        };
        let mut source = Desktop::pattern(hardware, cfg.width, cfg.height)?;
        let first = source.capture(0, 0)?.unwrap();
        let mut enc = Codec::surfaceEncoder(cfg, &first)?;
        let mut dec = Codec::videoDecoder(cfg.codec, hardware)?;
        let mut packets = vec![];
        for frame in [first, source.capture(0, 1000)?.unwrap()] {
            packets.extend(enc.pushSurface(&frame, false)?);
        }
        packets.extend(enc.finish()?);
        let mut decoded = vec![];
        for p in packets {
            decoded.extend(dec.push(&p.data, p.pts, false)?);
        }
        decoded.extend(dec.finish()?);
        assert_eq!(decoded.len(), 2);
        let mut images = vec![];
        for (i, out) in decoded.into_iter().enumerate() {
            assert_eq!(
                (out.width, out.height, out.pts),
                (2560, 1440, i as i64 * 1000)
            );
            images.push(out.data);
        }
        let changed = images[0][..2560 * 1440]
            .iter()
            .zip(&images[1])
            .filter(|(x, y)| x.abs_diff(**y) > 25)
            .count();
        assert!(
            changed > 1000,
            "{hardware:?} motion missing, {changed} changed pixels"
        );
    }
    Ok(())
}

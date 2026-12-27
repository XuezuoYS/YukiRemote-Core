#![cfg(feature = "ffmpeg")]
use yuki_remote_core::media::ffmpeg::{Codec, Error, Hardware, VideoCodec, VideoConfig};

#[test]
fn stereoOpus() {
    let mut enc = Codec::opusEncoder(96000).unwrap();
    let mut dec = Codec::opusDecoder().unwrap();
    let pcm: Vec<_> = (0..960)
        .flat_map(|i| {
            let s = ((i as f32 * 0.0576).sin() * 16000.0) as i16;
            [s, s].into_iter().flat_map(i16::to_le_bytes)
        })
        .collect();
    assert!(enc.push(&pcm[..200], 0, false).is_err());
    let packet = enc.push(&pcm, 0, false).unwrap().remove(0);
    let frame = dec.push(&packet.data, 0, false).unwrap().remove(0);
    assert_eq!(frame.data.len(), 3840);
    assert!(frame.data.iter().any(|x| *x != 0));
    enc.finish().unwrap();
    assert!(matches!(enc.push(&pcm, 960, false), Err(Error::Finished)));
}

fn roundTrip(hardware: Hardware, codec: VideoCodec) -> Result<(), Error> {
    let mut enc = Codec::videoEncoder(VideoConfig {
        codec,
        hardware,
        width: 640,
        height: 368,
        fps: 60,
        bitrate: 2_000_000,
    })?;
    let mut dec = Codec::videoDecoder(codec, hardware)?;
    let mut packets = vec![];
    for i in 0..12 {
        let mut frame = vec![128; 640 * 368 * 3 / 2];
        frame[..640 * 368].fill(40 + i * 10);
        packets.extend(enc.push(&frame, i as i64 * 1500, i == 0)?);
    }
    let beforeFlush = packets.len();
    packets.extend(enc.finish()?);
    assert_eq!(packets.len(), 12);
    assert!(packets[0].key);
    let mut images = vec![];
    for packet in packets {
        images.extend(dec.push(&packet.data, packet.pts, false)?);
    }
    let decoded = images.len();
    images.extend(dec.finish()?);
    assert_eq!(images.len(), 12);
    for (i, f) in images.iter().enumerate() {
        assert_eq!(f.pts, i as i64 * 1500);
        assert_eq!(
            (f.width, f.height, f.data.len()),
            (640, 368, 640 * 368 * 3 / 2)
        );
        assert!((f.data[1000] as i32 - (40 + i as i32 * 10)).abs() < 10);
    }
    println!("{hardware:?} {codec:?} before flush: encoded {beforeFlush}, decoded {decoded}");
    Ok(())
}

macro_rules! hardwareTest {
    ($name:ident,$gpu:ident,$codec:ident) => {
        #[test]
        #[ignore = "requires the selected GPU and driver"]
        fn $name() -> Result<(), Error> {
            roundTrip(Hardware::$gpu, VideoCodec::$codec)
        }
    };
}
hardwareTest!(nvidiaH264, Nvidia, H264);
hardwareTest!(nvidiaHevc, Nvidia, Hevc);
hardwareTest!(nvidiaAv1, Nvidia, Av1);
hardwareTest!(amdH264, Amd, H264);
hardwareTest!(amdHevc, Amd, Hevc);
hardwareTest!(amdAv1, Amd, Av1);
#[test]
fn rejectMisalignedAmfAv1() {
    assert!(matches!(
        Codec::videoEncoder(VideoConfig {
            codec: VideoCodec::Av1,
            hardware: Hardware::Amd,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 2_000_000
        }),
        Err(Error::InvalidInput)
    ));
}
#[test]
#[ignore = "requires both GPUs"]
fn qhd() -> Result<(), Error> {
    for hardware in [Hardware::Nvidia, Hardware::Amd] {
        for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
            let mut enc = Codec::videoEncoder(VideoConfig {
                codec,
                hardware,
                width: 2560,
                height: 1440,
                fps: 90,
                bitrate: 32_000_000,
            })?;
            let mut dec = Codec::videoDecoder(codec, hardware)?;
            let mut image = vec![128; 2560 * 1440 * 3 / 2];
            let mut count = 0;
            let start = std::time::Instant::now();
            for i in 0..90 {
                image[..2560 * 1440].fill(30 + i as u8);
                for packet in enc.push(&image, i * 1000, false)? {
                    for out in dec.push(&packet.data, packet.pts, false)? {
                        assert_eq!((out.width, out.height, out.pts), (2560, 1440, count * 1000));
                        count += 1;
                    }
                }
            }
            println!(
                "{hardware:?} {codec:?}: {count} frames in {:?}",
                start.elapsed()
            );
            assert_eq!(count, 90);
        }
    }
    Ok(())
}

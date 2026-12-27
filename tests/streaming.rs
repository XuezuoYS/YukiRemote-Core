#![cfg(feature = "streaming")]
use tokio::time::{Duration, timeout};
use yuki_remote_core::{
    network::{
        Connection, NetworkConfig, NetworkError,
        tracks::{Tracks, VideoFormat},
    },
    session::{Capability::*, SessionAccess},
};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
async fn pair(format: VideoFormat) -> Result<(Connection, Connection)> {
    let caps = [Video, Audio];
    let access = SessionAccess::negotiate(&caps, &caps, &caps).unwrap();
    let config = NetworkConfig {
        bind: vec!["127.0.0.1:0".parse()?],
        tracks: Tracks::new(&access, Some(format), true)?,
        motion: true,
        ..Default::default()
    };
    let (caller, offer) = config.clone().offer().await?;
    let (callee, answer) = config.answer(offer).await?;
    Ok(tokio::try_join!(caller.connect(answer), callee.connect())?)
}
#[test]
fn requireAccess() {
    let access = SessionAccess::negotiate(&[Audio], &[Audio], &[Audio]).unwrap();
    assert!(matches!(
        Tracks::new(&access, Some(VideoFormat::Av1), false),
        Err(NetworkError::AccessDenied)
    ));
}
#[tokio::test]
async fn simultaneousTracks() -> Result {
    timeout(Duration::from_secs(20), async {
        for format in [VideoFormat::H264, VideoFormat::Hevc, VideoFormat::Av1] {
            let (a, b) = pair(format).await?;
            let mut data = match format {
                VideoFormat::H264 => vec![0, 0, 0, 1, 0x65],
                VideoFormat::Hevc => vec![0, 0, 0, 1, 40, 1],
                VideoFormat::Av1 => vec![0x32, 0xa0, 0x1f],
            };
            data.extend([12; 4000]);
            a.sendVideo(9000, &data).await?;
            a.sendAudio(4800, &[248, 255, 254]).await?;
            b.send(b"control").await?;
            assert_eq!(a.receive().await?, b"control");
            let audio = b.receiveAudio().await?;
            assert_eq!((audio.timestamp, audio.data), (4800, vec![248, 255, 254]));
            let video = b.receiveVideo().await?;
            assert_eq!(video.timestamp, 9000);
            assert_eq!(video.data, data);
            tokio::try_join!(a.close(), b.close())?;
        }
        Ok(())
    })
    .await?
}
#[cfg(feature = "ffmpeg")]
#[tokio::test]
#[ignore = "requires both GPUs"]
async fn hardwareTracks() -> Result {
    use yuki_remote_core::media::ffmpeg::*;
    timeout(Duration::from_secs(60), async {
        for hardware in [Hardware::Nvidia, Hardware::Amd] {
            for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
                println!("{hardware:?} {codec:?}");
                let (a, b) = pair(codec.into()).await?;
                use yuki_remote_core::media::{AdaptiveEncoder, Feedback};
                let mut enc = AdaptiveEncoder::new(
                    VideoConfig {
                        hardware,
                        codec,
                        width: 640,
                        height: 368,
                        bitrate: 6_000_000,
                        fps: 90,
                    },
                    1_000_000,
                    8_000_000,
                )?;
                let mut dec = Codec::videoDecoder(codec, hardware)?;
                let mut image = vec![128; 640 * 368 * 3 / 2];
                let mut audio = Codec::opusEncoder(96000)?;
                let mut opus = Codec::opusDecoder()?;
                let mut decoded = vec![];
                let mut expected = vec![];
                for i in 0..4 {
                    for (j, x) in image[..640 * 368].iter_mut().enumerate() {
                        *x = (j / 32 % 160) as u8 + 25 + i * 8;
                    }
                    expected.push(image[5000]);
                    let mut packets = vec![];
                    if i == 2 {
                        packets.extend(enc.adapt(
                            Duration::from_secs(1),
                            Feedback {
                                lossPermille: 50,
                                ..Default::default()
                            },
                        )?);
                        assert_eq!(enc.bitrate(), 4_500_000);
                    }
                    if i == 3 {
                        b.requestKeyframe().await?;
                    }
                    let key = if i == 3 {
                        timeout(Duration::from_secs(2), async {
                            loop {
                                if a.takeKeyframeRequest().await? {
                                    break Ok::<_, NetworkError>(true);
                                }
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        })
                        .await??
                    } else {
                        a.takeKeyframeRequest().await?
                    };
                    packets.extend(enc.push(&image, i as i64 * 1000, key)?);
                    if i == 3 {
                        packets.extend(enc.finish()?);
                    }
                    for packet in packets {
                        if packet.pts == 3000 {
                            assert!(packet.key);
                            decoded.extend(dec.finish()?);
                            dec = Codec::videoDecoder(codec, hardware)?;
                        }
                        if packet.pts == 2000 && hardware == Hardware::Amd {
                            assert!(packet.key);
                        }
                        a.sendVideo(packet.pts as u32, &packet.data).await?;
                        let frame = b.receiveVideo().await?;
                        decoded.extend(dec.push(&frame.data, frame.timestamp as i64, false)?);
                    }
                    let packet = audio.push(&[0; 3840], i as i64 * 960, false)?.remove(0);
                    a.sendAudio(i as u32 * 960, &packet.data).await?;
                    let frame = b.receiveAudio().await?;
                    assert_eq!(
                        opus.push(&frame.data, frame.timestamp as i64, false)?[0]
                            .data
                            .len(),
                        3840
                    );
                }
                decoded.extend(dec.finish()?);
                assert_eq!(decoded.len(), 4);
                for (i, out) in decoded.iter().enumerate() {
                    assert_eq!(
                        (out.width, out.height, out.pts),
                        (640, 368, i as i64 * 1000)
                    );
                    assert!(out.data[5000].abs_diff(expected[i]) < 10);
                }
                audio.finish()?;
                tokio::try_join!(a.close(), b.close())?;
            }
        }
        Ok(())
    })
    .await?
}
#[tokio::test]
async fn receiverReports() -> Result {
    timeout(Duration::from_secs(8), async {
        let (a, b) = pair(VideoFormat::H264).await?;
        for i in 0..100 {
            a.sendVideo(i * 9000, &[0, 0, 0, 1, 0x65, 1, 2, 3]).await?;
            b.receiveVideo().await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(stats) = a.videoFeedback(Duration::ZERO).await? {
                assert_eq!(stats.lossPermille, 0);
                assert!(a.videoFeedback(Duration::ZERO).await?.is_none());
                tokio::try_join!(a.close(), b.close())?;
                return Ok(());
            }
        }
        Err("no report".into())
    })
    .await?
}
#[cfg(all(windows, feature = "ffmpeg"))]
#[tokio::test]
#[ignore = "needs a Windows playback endpoint, writes silence"]
async fn opusReorderAndResume() -> Result {
    use std::{sync::Arc, time::Instant};
    use yuki_remote_core::media::{
        ffmpeg::{Hardware, VideoCodec, VideoConfig},
        windows::{
            Run,
            audio::{AudioClock, AudioSink},
        },
    };
    let (a, b) = pair(VideoFormat::H264).await?;
    let b = Arc::new(b);
    let receiver = b.clone();
    let run = Run {
        epoch: Instant::now(),
        duration: Duration::from_millis(500),
        config: VideoConfig {
            codec: VideoCodec::H264,
            hardware: Hardware::Nvidia,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 8_000_000,
        },
    };
    let task = tokio::task::spawn_blocking(move || {
        run.playAudio(&receiver, AudioSink::SilentProbe, &AudioClock::default())
    });
    // Opus 20 ms silence. The second and third packets arrive out of order.
    for index in [0, 2, 1, 1] {
        a.sendAudio(index * 960, &[248, 255, 254]).await?;
    }
    tokio::time::sleep(Duration::from_millis(230)).await;
    for index in 11..16 {
        a.sendAudio(index * 960, &[248, 255, 254]).await?;
    }
    let stats = timeout(Duration::from_secs(3), task)
        .await??
        .map_err(|e| e.to_string())?;
    println!("{stats:?}");
    assert_eq!(stats.packets, 9);
    assert!(stats.missing >= 3 && stats.resets >= 1);
    assert!(stats.blocks >= 8);
    tokio::try_join!(a.close(), b.close())?;
    Ok(())
}

#[cfg(all(windows, feature = "ffmpeg"))]
#[tokio::test]
#[ignore = "plays 240 ms of low-level Opus over loopback and checks the playback clock"]
async fn audibleOpusPath() -> Result {
    use std::{sync::Arc, time::Instant};
    use yuki_remote_core::media::{
        ffmpeg::{Codec, Hardware, VideoCodec, VideoConfig},
        windows::{
            Run,
            audio::{AudioClock, AudioSink},
        },
    };
    let (a, b) = pair(VideoFormat::H264).await?;
    let b = Arc::new(b);
    let receiver = b.clone();

    let mut encoder = Codec::opusEncoder(96000)?;
    let pcm: Vec<_> = (0..960)
        .flat_map(|i| {
            let x = ((i as f32 * std::f32::consts::TAU / 48.).sin() * 32.) as i16;
            [x, x].into_iter().flat_map(i16::to_le_bytes)
        })
        .collect();
    let epoch = Instant::now() + Duration::from_millis(100);
    let run = Run {
        epoch,
        duration: Duration::from_millis(240),
        config: VideoConfig {
            codec: VideoCodec::H264,
            hardware: Hardware::Nvidia,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate: 8_000_000,
        },
    };
    let clock = Arc::new(AudioClock::default());
    let renderClock = clock.clone();
    let task = tokio::task::spawn_blocking(move || {
        run.playAudio(&receiver, AudioSink::Speakers, &renderClock)
    });
    let mut tick = 0;
    let mut detected = None;

    while Instant::now() < epoch + Duration::from_millis(400) {
        if tick < 12 && Instant::now() >= epoch + Duration::from_millis(20 * (tick + 1)) {
            let packet = encoder.push(&pcm, (tick * 960) as i64, false)?.remove(0);
            a.sendAudio((tick * 960) as u32, &packet.data).await?;
            tick += 1;
        }
        if detected.is_none() && tick > 0 {
            detected = clock
                .videoDue(0, Instant::now())
                .map(|at| at.saturating_duration_since(epoch));
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    encoder.finish()?;
    let stats = task.await?.map_err(|e| e.to_string())?;
    tokio::try_join!(a.close(), b.close())?;
    println!("estimated first block playout including packetization {detected:?}, {stats:?}");
    assert!(detected.is_some());
    assert_eq!(stats.blocks, 12);
    assert_eq!(stats.missing, 0);
    Ok(())
}

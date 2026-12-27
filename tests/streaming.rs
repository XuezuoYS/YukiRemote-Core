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
                for i in 0..4 {
                    for (j, x) in image[..640 * 368].iter_mut().enumerate() {
                        *x = (j / 32 % 160) as u8 + 25 + i * 8;
                    }
                    if i == 2 {
                        assert!(
                            enc.adapt(
                                Duration::from_secs(1),
                                Feedback {
                                    lossPermille: 50,
                                    ..Default::default()
                                }
                            )?
                            .is_empty()
                        );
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
                    let packet = enc.push(&image, i as i64 * 1000, key)?.remove(0);
                    if i == 3 {
                        assert!(packet.key);
                        dec = Codec::videoDecoder(codec, hardware)?;
                    }
                    if i == 2 && hardware == Hardware::Amd {
                        assert!(packet.key);
                    }
                    a.sendVideo(packet.pts as u32, &packet.data).await?;
                    let frame = b.receiveVideo().await?;
                    let out = dec
                        .push(&frame.data, frame.timestamp as i64, false)?
                        .remove(0);
                    assert_eq!(
                        (out.width, out.height, out.pts),
                        (640, 368, i as i64 * 1000)
                    );
                    assert!(out.data[5000].abs_diff(image[5000]) < 10);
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

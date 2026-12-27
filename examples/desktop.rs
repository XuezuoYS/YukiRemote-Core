#[cfg(all(windows, feature = "input"))]
#[path = "desktop/input.rs"]
mod inputProbe;

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> desktop::Result<()> {
    desktop::run().await
}

#[cfg(windows)]
mod desktop {
    use std::{
        net::SocketAddr,
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::{net::UdpSocket, task::spawn_blocking, time::sleep};
    use yuki_remote_core::{
        media::{
            PlaybackMode,
            ffmpeg::{Hardware, VideoCodec, VideoConfig},
            windows::{
                Run, Source, Target,
                audio::{AudioClock, AudioSink, AudioSource},
            },
        },
        network::{NetworkConfig, Trickle, tracks::Tracks},
        session::{
            Capability::{Audio, Video},
            SessionAccess,
        },
    };
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
    async fn redirect(
        sender: &mut Trickle,
        receiver: &mut Trickle,
        proxy: SocketAddr,
    ) -> Result<SocketAddr> {
        let candidate = sender.nextLocal().await?.ok_or("missing local candidate")?;
        let mut fields: Vec<_> = candidate.split_ascii_whitespace().collect();
        if fields.get(4) != Some(&"127.0.0.1") {
            return Err("loopback only".into());
        }
        let endpoint = SocketAddr::new(proxy.ip(), fields[5].parse()?);
        let port = proxy.port().to_string();
        fields[5] = &port;
        receiver.addRemote(fields.join(" "))?;
        Ok(endpoint)
    }
    async fn relay(socket: Arc<UdpSocket>, a: SocketAddr, b: SocketAddr, start: Option<Instant>) {
        let mut buf = [0; 65535];
        let mut seq = 0u64;
        loop {
            let Ok((len, from)) = socket.recv_from(&mut buf).await else {
                break;
            };
            let to = if from == a {
                b
            } else if from == b {
                a
            } else {
                continue;
            };
            seq += 1;
            let weak = start.is_some_and(|at| Instant::now() >= at);
            if weak && seq.is_multiple_of(200) {
                continue;
            }
            if !weak {
                socket.send_to(&buf[..len], to).await.unwrap();
                continue;
            }
            let delay = 10 + seq * 7 % 4;
            let data = buf[..len].to_vec();
            let sock = socket.clone();
            tokio::spawn(async move {
                sleep(Duration::from_millis(delay)).await;
                let _ = sock.send_to(&data, to).await;
            });
        }
    }
    fn parseTarget(value: &str) -> Result<Target> {
        let (size, rest) = value
            .split_once('@')
            .ok_or("expected WIDTHxHEIGHT@FPS,BPS")?;
        let (w, h) = size.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
        let (fps, rate) = rest.split_once(',').ok_or("expected FPS,BPS")?;
        let target = Target {
            width: w.parse()?,
            height: h.parse()?,
            fps: fps.parse()?,
            bitrate: rate.parse()?,
        };
        target.fit((target.width, target.height))?;
        Ok(target)
    }
    #[cfg(test)]
    #[test]
    fn manualTargets() {
        let target = parseTarget("1600x900@75,12000000").unwrap();
        assert_eq!(
            (target.width, target.height, target.fps, target.bitrate),
            (1600, 900, 75, 12_000_000)
        );
        assert!(parseTarget("0x0@90,10000000").is_err());
        assert!(parseTarget("1920x1080@90").is_err());
    }
    pub async fn run() -> Result<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let has = |name: &str| args.iter().any(|s| s == name);
        let source = if has("--desktop") {
            Source::Display(if has("--second") { 1 } else { 0 })
        } else {
            Source::Pattern
        };
        let weak = has("--weak");
        let mode = match args
            .iter()
            .find_map(|s| s.strip_prefix("--mode="))
            .unwrap_or("cinema")
        {
            "game" => PlaybackMode::Game,
            "cinema" => PlaybackMode::Cinema,
            _ => return Err("choose --mode=game or --mode=cinema".into()),
        };
        let seconds = args
            .iter()
            .find_map(|s| s.strip_prefix("--seconds="))
            .unwrap_or("8")
            .parse::<u64>()?;
        if !(4..=3600).contains(&seconds) {
            return Err("seconds must be 4..3600".into());
        }
        let duration = Duration::from_secs(seconds);
        let vary = has("--vary");
        let system = has("--system-audio");
        let audio = has("--audio") || system;
        let config = VideoConfig {
            hardware: if has("--amd") {
                Hardware::Amd
            } else {
                Hardware::Nvidia
            },
            codec: VideoCodec::H264,
            width: 2560,
            height: 1440,
            fps: 90,
            bitrate: 32_000_000,
        };
        let initial = args
            .iter()
            .find_map(|s| s.strip_prefix("--target="))
            .map(parseTarget)
            .transpose()?;
        if vary && (has("--interactive") || initial.is_some()) {
            return Err("choose manual or scripted targets".into());
        }
        let (control, requested) = tokio::sync::watch::channel(initial.unwrap_or(config.into()));
        if has("--interactive") {
            eprintln!("Enter WIDTHxHEIGHT@FPS,BPS to change the live stream.");
            std::thread::spawn(move || {
                for line in std::io::stdin().lines().map_while(std::result::Result::ok) {
                    match parseTarget(line.trim()) {
                        Ok(value) => {
                            if control.send(value).is_err() {
                                break;
                            }
                        }
                        Err(error) => eprintln!("ignored invalid target: {error}"),
                    }
                }
            });
        }
        let probe = has("--input");
        if probe && !cfg!(feature = "input") {
            return Err("enable feature input".into());
        }
        let mut caps = vec![Video, Audio];
        if probe {
            caps.push(yuki_remote_core::session::Capability::Input);
        }
        let access = SessionAccess::negotiate(&caps, &caps, &caps).unwrap();
        let tracks = Tracks::new(&access, Some(config.codec.into()), audio)?;
        let cfg = NetworkConfig {
            motion: probe,
            bind: vec!["127.0.0.1:0".parse()?],
            tracks: if weak {
                tracks.withRetransmission()
            } else {
                tracks
            },
            ..Default::default()
        };
        let (caller, offer, mut left) = cfg.clone().offerTrickle().await?;
        let (callee, answer, mut right) = cfg.answerTrickle(offer).await?;
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let proxy = socket.local_addr()?;
        let a = redirect(&mut left, &mut right, proxy).await?;
        let b = redirect(&mut right, &mut left, proxy).await?;
        let epoch = Instant::now() + Duration::from_secs(2);
        let task = tokio::spawn(relay(socket, a, b, weak.then_some(epoch)));
        let (sender, receiver) = tokio::try_join!(caller.connect(answer), callee.connect())?;
        for peer in [&sender, &receiver] {
            if peer.selectedPath().await?.ok_or("no path")?.remote != proxy {
                return Err("unexpected path".into());
            }
        }

        let run = Arc::new(Run {
            epoch,
            duration,
            config,
        });
        let sendRun = run.clone();
        let tx = Arc::new(sender);
        let rx = Arc::new(receiver);
        #[cfg(feature = "input")]
        let inputs = probe.then(|| {
            tokio::spawn(super::inputProbe::run(
                rx.clone(),
                tx.clone(),
                access,
                epoch,
                duration,
            ))
        });
        let host = tx.clone();
        let client = rx.clone();
        let clock = Arc::new(AudioClock::default());
        let audioTx = tx.clone();
        let audioRx = rx.clone();
        let audioRun = run.clone();
        let playbackRun = run.clone();
        let playbackClock = clock.clone();
        let sound = spawn_blocking(move || {
            audio
                .then(|| {
                    audioRun.sendAudio(
                        &audioTx,
                        if system {
                            AudioSource::System
                        } else {
                            AudioSource::Pattern
                        },
                    )
                })
                .transpose()
        });
        let play = spawn_blocking(move || {
            audio
                .then(|| {
                    playbackRun.playAudioWithMode(
                        &audioRx,
                        AudioSink::SilentProbe,
                        &playbackClock,
                        mode,
                    )
                })
                .transpose()
        });
        let send = spawn_blocking(move || {
            let mut last = u64::MAX;
            let mut previous = None;
            let period = (seconds / 4).clamp(1, 30);
            sendRun.sendWith(&host, source, |elapsed, stats| {
                let i = elapsed.as_secs() / period;
                let target = match if vary { i % 4 } else { 0 } {
                    1 => Target {
                        width: 1280,
                        height: 720,
                        fps: 60,
                        bitrate: 8_000_000,
                    },
                    2 => Target {
                        width: 1280,
                        height: 720,
                        fps: 60,
                        bitrate: 5_000_000,
                    },
                    3 => Target {
                        width: 1920,
                        height: 1080,
                        fps: 75,
                        bitrate: 16_000_000,
                    },
                    _ => *requested.borrow(),
                };
                if i != last || previous != Some(target) {
                    previous = Some(target);
                    println!(
                        "t={} sent={} bytes={} current={} next={target:?}",
                        elapsed.as_secs(),
                        stats.sent,
                        stats.bytes,
                        stats.bitrate
                    );
                    last = i;
                }
                target
            })
        });
        let render = spawn_blocking(move || {
            let mut samples = vec![];
            let stats = run.renderWithMode(
                &client,
                audio.then_some(clock.as_ref()),
                mode,
                |pts, now| {
                    let time = now.duration_since(epoch).as_secs_f64();
                    samples.push((pts as f64 / 90000., time));
                },
            )?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((stats, samples))
        });
        let (sent, received, sound, play) = tokio::join!(send, render, sound, play);
        #[cfg(feature = "input")]
        let inputResult = if let Some(inputs) = inputs {
            inputs.await?
        } else {
            Ok(())
        };
        task.abort();
        tokio::try_join!(tx.close(), rx.close())?;
        #[cfg(feature = "input")]
        inputResult?;
        if let (Some(input), Some(output)) = (sound??, play??) {
            println!("capture {input:?} playback {output:?}");
            if input.packets == 0 || output.packets == 0 || output.blocks == 0 {
                return Err("audio stalled".into());
            }
        }
        let sent = sent??;
        println!("mode={mode:?} weak={weak} {sent:?}");
        let (stats, samples) = received??;
        println!("{stats:?}");
        if audio {
            if stats.synced == 0 {
                return Err("audio clock unavailable".into());
            }
            println!(
                "mean absolute A/V skew {:.2} ms",
                stats.absSkewUs as f64 / stats.synced as f64 / 1000.
            );
        }
        if vary && (sent.switches < 3 || stats.resizes < 2) {
            return Err("target changes did not reach renderer".into());
        }
        let mut latency: Vec<_> = samples
            .iter()
            .filter(|(src, _)| *src >= 1.)
            .map(|(src, dst)| (dst - src) * 1000.)
            .collect();
        if latency.is_empty() {
            return Err("no steady-state presents".into());
        }
        let first = samples.first().unwrap();
        println!(
            "first present {:.2} ms, first frame latency {:.2} ms",
            first.1 * 1000.,
            (first.1 - first.0) * 1000.
        );
        latency.sort_by(f64::total_cmp);
        let mut peakGap = 0f64;
        let period = (seconds / 4).clamp(1, 30) as f64;
        for pair in samples.windows(2) {
            let (pts, now) = pair[1];
            if pts < 1. {
                continue;
            }
            let gap = (now - pair[0].1) * 1000.;
            peakGap = peakGap.max(gap);
        }
        println!(
            "max present gap {peakGap:.2} ms, peak latency {:.2} ms",
            latency.last().unwrap()
        );
        if vary {
            for slot in 1..=(seconds as f64 / period).ceil() as u64 - 1 {
                let at = slot as f64 * period;
                let mut gap: Option<f64> = None;
                let mut peak = 0f64;
                for pair in samples.windows(2) {
                    let (pts, now) = pair[1];
                    if pts >= at && pts < at + 1. {
                        gap = Some(gap.unwrap_or_default().max((now - pair[0].1) * 1000.));
                        peak = peak.max((now - pts) * 1000.);
                    }
                }
                if let Some(gap) = gap {
                    println!("switch t={at:.0} gap={gap:.2} ms latency={peak:.2} ms");
                } else {
                    println!("switch t={at:.0} no present pair in window");
                }
            }
        }
        let fps = samples
            .iter()
            .filter(|(_, t)| *t >= 1. && *t < seconds as f64)
            .count() as f64
            / (seconds - 1) as f64;
        println!(
            "steady present {fps:.2} fps, capture-to-Present median {:.2} ms p95 {:.2} ms",
            latency[latency.len() / 2],
            latency[latency.len() * 95 / 100]
        );
        Ok(())
    }
}

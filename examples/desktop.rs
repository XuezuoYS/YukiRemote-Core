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
            ffmpeg::{Hardware, VideoCodec, VideoConfig},
            windows::{Run, Source},
        },
        network::{NetworkConfig, Trickle, tracks::Tracks},
        session::{Capability::Video, SessionAccess},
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
    async fn relay(socket: Arc<UdpSocket>, a: SocketAddr, b: SocketAddr, start: Instant) {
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
            let weak = Instant::now() >= start;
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
    pub async fn run() -> Result<()> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let has = |name: &str| args.iter().any(|s| s == name);
        let source = if has("--desktop") {
            Source::Display(if has("--second") { 1 } else { 0 })
        } else {
            Source::Pattern
        };
        let weak = has("--weak");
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
        let caps = [Video];
        let access = SessionAccess::negotiate(&caps, &caps, &caps).unwrap();
        let tracks = Tracks::new(&access, Some(config.codec.into()), false)?;
        let cfg = NetworkConfig {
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
        let task = tokio::spawn(relay(
            socket,
            a,
            b,
            if weak {
                epoch
            } else {
                epoch + Duration::from_secs(60)
            },
        ));
        let (sender, receiver) = tokio::try_join!(caller.connect(answer), callee.connect())?;
        for peer in [&sender, &receiver] {
            if peer.selectedPath().await?.ok_or("no path")?.remote != proxy {
                return Err("unexpected path".into());
            }
        }
        let duration = Duration::from_secs(8);
        let run = Arc::new(Run {
            epoch,
            duration,
            config,
        });
        let sendRun = run.clone();
        let tx = Arc::new(sender);
        let rx = Arc::new(receiver);
        let host = tx.clone();
        let client = rx.clone();
        let send = spawn_blocking(move || sendRun.send(&host, source));
        let render = spawn_blocking(move || {
            let mut samples = vec![];
            let stats = run.render(&client, |pts, now| {
                let time = now.duration_since(epoch).as_secs_f64();
                samples.push((pts as f64 / 90000., time));
            })?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((stats, samples))
        });
        let (sent, received) = tokio::join!(send, render);
        task.abort();
        tokio::try_join!(tx.close(), rx.close())?;
        let sent = sent??;
        println!("weak={weak} {sent:?}");
        let (stats, samples) = received??;
        println!("{stats:?}");
        let mut latency: Vec<_> = samples
            .iter()
            .filter(|(src, _)| *src >= 1.)
            .map(|(src, dst)| (dst - src) * 1000.)
            .collect();
        if latency.is_empty() {
            return Err("no steady-state presents".into());
        }
        latency.sort_by(f64::total_cmp);
        let fps = samples.iter().filter(|(_, t)| *t >= 1. && *t < 8.).count() as f64 / 7.;
        println!(
            "steady present {fps:.2} fps, capture-to-Present median {:.2} ms p95 {:.2} ms",
            latency[latency.len() / 2],
            latency[latency.len() * 95 / 100]
        );
        Ok(())
    }
}

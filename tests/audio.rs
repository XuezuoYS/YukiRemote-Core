#![cfg(all(windows, feature = "ffmpeg"))]
use yuki_remote_core::media::ffmpeg::{
    Error,
    audio::{Loopback, Playback},
};
#[test]
#[ignore = "plays a short low-level signal and checks the default Windows loopback in memory"]
fn endpoint() -> Result<(), Error> {
    use std::time::{Duration, Instant};
    let mut capture = Loopback::open()?;
    let mut player = Playback::open()?;
    let wave: Vec<_> = (0..480)
        .flat_map(|i| {
            let x = ((i as f32 * std::f32::consts::TAU / 48.).sin() * 32.) as i16;
            [x, x].into_iter().flat_map(i16::to_le_bytes)
        })
        .collect();
    let mut buffer = [0; 19200];
    let mut frames = 0;
    let mut written = 0;
    let mut maxQueue = 0;
    let mut signal = 0f64;
    let mut quadrature = 0f64;
    let mut offset = 0;
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until && (written < 40 || frames < 18000) {
        if written < 40
            && let Some(q) = player.write(&wave)?
        {
            written += 1;
            maxQueue = maxQueue.max(q)
        }
        let (n, _) = capture.read(&mut buffer)?;
        frames += n / 4;
        for b in buffer[..n].as_chunks::<4>().0 {
            let x = i16::from_le_bytes([b[0], b[1]]) as f64;
            signal += x * (offset as f64 * std::f64::consts::TAU / 48.).sin();
            quadrature += x * (offset as f64 * std::f64::consts::TAU / 48.).cos();
            offset += 1;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!(
        "WASAPI frames={frames}, written={written}, peak padding={maxQueue}, correlation={}",
        signal.hypot(quadrature) / frames.max(1) as f64
    );
    assert_eq!(written, 40);
    assert!(frames >= 18000);
    assert!(maxQueue <= 720);
    Ok(())
}

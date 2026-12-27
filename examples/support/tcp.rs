//! 仅供同机示例和测试。每个方向只传一份 SDP，写完后半关闭。
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
pub async fn exchange(
    sender: &mut TcpStream,
    receiver: &mut TcpStream,
    sdp: String,
) -> std::io::Result<String> {
    let mut text = String::new();
    let mut limited = receiver.take(yuki_remote_core::signaling::MAX_SDP as u64 + 1);
    tokio::try_join!(
        async {
            sender.write_all(sdp.as_bytes()).await?;
            sender.shutdown().await
        },
        limited.read_to_string(&mut text),
    )?;
    Ok(text)
}

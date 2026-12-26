//! 只在本机通过 IPv4 TCP 交换 SDP，随后关闭信令连接，通过 IPv6 UDP 收发消息。
//! 生产环境应由已认证的信令服务传递 SDP。
use std::{net::Ipv6Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use yuki_remote_core::network::{Answer, NetworkConfig, Offer};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn exchange(sender: &mut TcpStream, receiver: &mut TcpStream, sdp: String) -> Result<String> {
    let mut text = String::new();
    let mut limited = receiver.take(128 * 1024 + 1);
    tokio::try_join!(
        async {
            sender.write_all(sdp.as_bytes()).await?;
            sender.shutdown().await
        },
        limited.read_to_string(&mut text),
    )?;
    Ok(text)
}

async fn run() -> Result<()> {
    let config = NetworkConfig {
        bind: vec![(Ipv6Addr::LOCALHOST, 0).into()],
        ..Default::default()
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (mut a, (mut b, _)) = tokio::try_join!(
        TcpStream::connect(listener.local_addr()?),
        listener.accept()
    )?;
    drop(listener);
    let (caller, offer) = config.clone().offer().await?;
    let offer = Offer(exchange(&mut a, &mut b, offer.0).await?);
    let (callee, answer) = config.answer(offer).await?;
    let answer = Answer(exchange(&mut b, &mut a, answer.0).await?);
    drop((a, b));

    let (client, host) = tokio::try_join!(caller.connect(answer), callee.connect())?;
    let path = client.selectedPath().await?.ok_or("missing ICE pair")?;
    assert!(path.local.is_ipv6() && path.remote.is_ipv6() && !path.relayed);
    assert!(path.protocol.eq_ignore_ascii_case("udp"));
    client.send(b"ping").await?;
    assert_eq!(host.receive().await?, b"ping");
    host.send(b"pong").await?;
    assert_eq!(client.receive().await?, b"pong");
    println!("IPv4 TCP signaling closed. {path:?} ping/pong OK");
    tokio::try_join!(client.close(), host.close())?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    timeout(Duration::from_secs(20), run()).await?
}

#[test]
fn ipv4SignalingWithIpv6Data() -> Result<()> {
    main()
}
